//! Couche réseau du client : connexion QUIC (contrôle + datagrammes voix)
//! pilotée par un thread dédié avec son propre runtime tokio, commandes et
//! événements échangés par canaux avec le thread de l'interface.
//!
//! Sans interface : le client PC (egui) et l'appli mobile (Tauri) s'en
//! servent tous les deux. L'interface se fait réveiller par un [`Reveil`] à
//! chaque événement, et l'émission vidéo du partage d'écran, propre au PC,
//! vit dans client-gui (elle passe par [`NetHandle::connexion`],
//! [`NetHandle::runtime`] et [`NetHandle::commandes`]).

use std::sync::atomic::{AtomicU64, Ordering as AtomOrd};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use ki_client_quic::{quinn, QuicClient};
use ki_protocol::{ClientMsg, ServerMsg};
use ki_voice::{VoiceConfig, VoiceEngine};
use tokio::sync::mpsc as tokio_mpsc;

/// Le jeton de session HTTP (`x-ki-token`) et l'adresse du serveur qui l'a
/// délivré. Les fils d'envoi le relisent à chaque requête — une reconnexion
/// en tire un nouveau —, mais ne le prennent que pour **leur** serveur :
/// changer de serveur en plein envoi faisait partir le jeton du second
/// vers le premier.
#[derive(Default, Clone)]
pub struct JetonHttp {
    pub base: String,
    pub jeton: String,
}

impl JetonHttp {
    /// Le jeton, s'il a été délivré par le serveur `base` ; vide sinon — la
    /// requête sera refusée, et c'est ce qu'il faut.
    pub fn pour(&self, base: &str) -> String {
        if self.base == base {
            self.jeton.clone()
        } else {
            String::new()
        }
    }
}

/// Réveille l'interface quand un événement l'attend (`request_repaint` pour
/// egui, un signal pour l'appli mobile). Appelé depuis le fil réseau.
pub type Reveil = Arc<dyn Fn() + Send + Sync>;

// Un message du serveur est bien plus gros qu'une erreur ou une empreinte ;
// le mettre en boîte coûterait une allocation par message pour rien.
#[allow(clippy::large_enum_variant)]
pub enum Event {
    Msg(ServerMsg),
    ConnectFailed(String),
    Disconnected,
    /// Le serveur a mis fin à la session en disant pourquoi (expulsion,
    /// bannissement, mot de passe réinitialisé) : pas de reconnexion
    /// automatique, et ce message à montrer.
    Congedie(String),
    /// Empreinte du certificat présentée par le serveur, à retenir.
    Fingerprint(String),
}

/// L'échec d'une connexion vient-il d'un certificat qui n'est plus celui
/// retenu ? Le serveur a été réinstallé, ou quelqu'un s'interpose : c'est le
/// seul échec où l'utilisateur a une décision à prendre, et se reconnecter
/// tout seul n'y changerait rien.
pub fn identite_changee(erreur: &str) -> bool {
    erreur.contains("ApplicationVerificationFailure") || erreur.contains("invalid peer certificate")
}

/// Le serveur refuse ces identifiants : un mot de passe retenu ne vaut plus
/// rien. Les textes sont ceux de `Accounts::authenticate` côté serveur, et
/// de [`motif_de_conge`] pour une réinitialisation.
///
/// Un serveur occupé, un limiteur d'essais, une expulsion ou un
/// bannissement ne disent rien du mot de passe : l'oublier pour si peu
/// obligeait à le retaper.
pub fn refus_d_identifiants(raison: &str) -> bool {
    raison.starts_with("mot de passe incorrect")
        || raison.starts_with("compte inconnu")
        || raison.starts_with("ton mot de passe a été réinitialisé")
        || raison.starts_with("ton mot de passe a été changé")
}

/// Un refus d'accueil qui passera tout seul : le serveur est occupé, ou trop
/// de connexions arrivent de la même adresse. Une connexion automatique peut
/// réessayer un peu plus tard.
pub fn refus_passager(raison: &str) -> bool {
    raison.starts_with("serveur occupé") || raison.starts_with("trop de connexions en cours")
}

pub enum Cmd {
    Send(ClientMsg),
    Quit,
}

/// Préférences audio appliquées au moteur voix.
#[derive(Clone)]
pub struct VoicePrefs {
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// Moteur audio Windows natif (WASAPI direct) — cpal sinon.
    pub native_audio: bool,
    /// Mode brut du micro (effets tiers court-circuités). Natif seulement.
    pub raw_mic: bool,
    /// Micro en catégorie « communications » dès l'ouverture (partage de la
    /// voie de traitement avec la voix des jeux). Le moteur le propose en cas
    /// de micro affamé ; la case rend le choix permanent.
    pub comms_mic: bool,
    /// Sortie robuste : tampon de lecture profond pour les machines saturées
    /// et les cartes son USB fragiles (+70 ms de latence). Natif seulement.
    pub robust_output: bool,
    /// Mode de suppression de bruit (ki_voice::NOISE_*).
    pub noise_mode: u8,
    /// Volumes par utilisateur (user_id -> gain, 1.0 = 100 %).
    pub volumes: std::collections::HashMap<u64, f32>,
    /// Gain d'entrée micro (1.0 = 100 %).
    pub input_gain: f32,
    /// Volume de sortie global (1.0 = 100 %).
    pub output_gain: f32,
    /// Seuil d'activation vocale (0.0 = désactivé).
    pub vad_threshold: f32,
    /// Maintien VAD en ms.
    pub vad_hangover_ms: u32,
    /// Activation vocale neuronale (Silero) et sa sensibilité.
    pub vad_neural: bool,
    pub vad_sensitivity: f32,
    /// Le seuil d'amplitude sert aussi de garde au réseau (voir
    /// `ki_voice::VoiceConfig::vad_garde`).
    pub vad_garde: bool,
    /// Débit Opus en bits/s.
    pub bitrate: i32,
    /// La file « médias » de la visionneuse : le moteur la joue quand il
    /// est là (voir `ki_voice::medias`).
    pub medias: std::sync::Arc<ki_voice::medias::File>,
    /// Gain automatique (AGC).
    pub agc: bool,
    /// Annulation d'écho acoustique.
    pub aec: bool,
    /// Niveau cible de l'AGC (0..1).
    pub agc_target: f32,
    /// Porte de bruit (0.0 = désactivée).
    pub gate_threshold: f32,
    /// La voix d'à côté : ne garder que la voix proche du micro.
    pub proximite: ki_voice::proximite::ReglagesProximite,
    /// Compression de sa voix (`ki_voice::dynamique::COMPRESSION_*`).
    pub compression: u8,
    /// Adoucir les cris des autres.
    pub adoucir_cris: bool,
    pub voix_egales: bool,
    /// Retour de sa voix dans le casque, et son volume.
    pub retour_voix: bool,
    pub retour_voix_gain: f32,
    /// L'égaliseur des voix reçues.
    pub egaliseur: Vec<ki_voice::egaliseur::Bande>,
    /// L'égaliseur de sa propre voix.
    pub egaliseur_micro: Vec<ki_voice::egaliseur::Bande>,
    /// La chaîne studio de sa voix.
    pub studio: ki_voice::dynamique::ReglagesStudio,
    /// Le changeur de voix (`None` : coupé), et où part la voix changée.
    pub changeur: Option<ki_voice::changeur::ReglagesChangeur>,
    pub changeur_vers: u8,
    /// La voix IA devant le changeur, chargée.
    pub voix_ia: Option<ki_voice::changeur::VoixIa>,
    /// Le câble virtuel où envoyer la voix pour les jeux (`None` : non).
    pub micro_jeux: Option<String>,
    /// Tampon de gigue imposé en trames (0 = adaptatif).
    pub jitter_frames: usize,
    /// Redondance neuronale DRED (0 = désactivée, sinon valeur du CTL).
    pub dred: i32,
    /// Le moteur ne démarre pas tout seul à l'accueil : l'application le
    /// lance quand elle en a besoin ([`VoiceLink::restart_voice`]) et l'arrête
    /// ensuite ([`VoiceLink::suspendre`]). Sur téléphone, un micro ouvert hors
    /// de tout vocal allume le témoin d'Android et inquiète à juste titre ;
    /// sur PC, le moteur reste debout pour traverser coupures et jeux.
    pub moteur_a_la_demande: bool,
}

impl VoicePrefs {
    /// Les réglages par défaut du moteur, tels que `VoiceConfig::new` les
    /// pose : de quoi démarrer sans panneau de réglages (l'appli mobile).
    pub fn par_defaut() -> Self {
        let c = VoiceConfig::new(0, [0; 32]);
        Self {
            input_device: c.input_device,
            output_device: c.output_device,
            native_audio: c.native_audio,
            raw_mic: c.raw_mic,
            comms_mic: c.comms_mic,
            robust_output: c.robust_output,
            noise_mode: c.noise_mode,
            volumes: c.volumes,
            input_gain: c.input_gain,
            output_gain: c.output_gain,
            vad_threshold: c.vad_threshold,
            vad_hangover_ms: c.vad_hangover_ms,
            vad_neural: c.vad_neural,
            vad_sensitivity: c.vad_sensitivity,
            vad_garde: c.vad_garde,
            bitrate: c.bitrate,
            medias: ki_voice::medias::File::new(),
            agc: c.agc,
            aec: c.aec,
            agc_target: c.agc_target,
            gate_threshold: c.gate_threshold,
            proximite: c.proximite,
            compression: c.compression,
            adoucir_cris: c.adoucir_cris,
            voix_egales: c.voix_egales,
            retour_voix: c.retour_voix,
            retour_voix_gain: c.retour_voix_gain,
            egaliseur: c.egaliseur,
            egaliseur_micro: c.egaliseur_micro,
            studio: c.studio,
            changeur: c.changeur,
            changeur_vers: c.changeur_vers,
            voix_ia: c.voix_ia,
            micro_jeux: c.micro_jeux,
            jitter_frames: c.jitter_frames,
            dred: ki_voice::DRED_DEFAULT,
            moteur_a_la_demande: false,
        }
    }
}

/// Identité voix reçue du serveur, conservée pour redémarrer le moteur
/// (changement de périphérique) sans se reconnecter.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct VoiceParams {
    pub user_id: u64,
    pub key: [u8; 32],
}

pub struct Credentials {
    pub username: String,
    pub password: String,
    pub invite: Option<String>,
    /// Empreinte du certificat retenue lors des connexions précédentes.
    /// Vide = on ne connaît pas encore ce serveur.
    pub fingerprint: String,
    /// D'où l'on se connecte : un compte peut l'être à la fois depuis un PC
    /// et depuis un téléphone.
    pub appareil: ki_protocol::Appareil,
    /// La version de l'appli, dite au serveur (`Auth::version`).
    pub version: String,
}

/// Ce qui doit **survivre à une coupure** : le moteur voix et ses attaches.
///
/// Tout cela appartenait au `NetHandle`, c'est-à-dire à la connexion. Fermer
/// l'une emportait l'autre : chaque hoquet du réseau refermait le micro et la
/// sortie, puis les rouvrait — et si un jeu s'était emparé du périphérique
/// entre-temps, en mode exclusif, Windows ne le rendait plus. La reprise
/// automatique, en rendant les coupures routinières, aurait transformé ce
/// risque rare en risque régulier.
///
/// Le lien appartient donc à l'application, qui le prête aux connexions
/// successives. Une connexion qui meurt ne prend plus le son avec elle.
#[derive(Clone, Default)]
pub struct VoiceLink {
    /// Le moteur audio lui-même. Il tient les périphériques ouverts.
    pub engine: Arc<Mutex<Option<VoiceEngine>>>,
    /// Identité et clé voix du serveur, telles qu'annoncées au dernier
    /// `Welcome`. Comparées au suivant : identiques, le moteur en place
    /// convient, et l'on ne rouvre rien.
    pub params: Arc<Mutex<Option<VoiceParams>>>,
    /// La connexion QUIC **du moment**. L'émetteur de datagrammes du moteur
    /// lit cet emplacement à chaque trame : c'est par là qu'il suit les
    /// reconnexions sans être reconstruit.
    pub conn: Arc<Mutex<Option<quinn::Connection>>>,
    /// Où aiguiller les datagrammes voix entrants. Remplacé à chaque
    /// redémarrage du moteur, et **conservé** d'une connexion à l'autre.
    pub feed: Arc<Mutex<Option<std_mpsc::SyncSender<bytes::Bytes>>>>,
    /// Jeton de génération des (re)démarrages du moteur. Chaque redémarrage
    /// en prend un ; seul le porteur du plus récent a le droit d'installer le
    /// sien. Sans ce jeton, deux changements de périphérique rapprochés
    /// pouvaient laisser l'aiguillage branché sur un moteur déjà arrêté :
    /// surdité totale.
    gen: Arc<std::sync::atomic::AtomicU64>,
}

impl VoiceLink {
    /// Arrête le moteur et relâche les périphériques.
    ///
    /// Appelé aux seules sorties **définitives** : on quitte, on se
    /// déconnecte soi-même, on a été expulsé. Une coupure subie ne passe
    /// jamais par là — c'est tout l'objet de ce découpage.
    pub fn arreter(&self) {
        use std::sync::atomic::Ordering;
        // Invalider d'abord les redémarrages en vol, sans quoi l'un d'eux
        // réinstallerait un moteur juste après l'arrêt.
        self.gen.fetch_add(1, Ordering::SeqCst);
        *self.params.lock().unwrap() = None;
        *self.feed.lock().unwrap() = None;
        *self.conn.lock().unwrap() = None;
        let old = self.engine.lock().unwrap().take();
        if let Some(e) = old {
            e.shutdown();
        }
    }

    /// Arrête le moteur et relâche le micro, mais garde l'identité voix et la
    /// connexion : [`restart_voice`](Self::restart_voice) le relance sans
    /// se reconnecter. Pour un moteur « à la demande ».
    pub fn suspendre(&self) {
        use std::sync::atomic::Ordering;
        self.gen.fetch_add(1, Ordering::SeqCst);
        *self.feed.lock().unwrap() = None;
        let ancien = self.engine.lock().unwrap().take();
        if let Some(e) = ancien {
            e.shutdown();
        }
    }

    /// L'identité voix est connue : le moteur peut démarrer.
    pub fn pret(&self) -> bool {
        self.params.lock().unwrap().is_some()
    }

    /// Redémarre le moteur voix avec de nouvelles préférences (périphérique,
    /// débruitage...). Fait dans un thread : l'arrêt peut prendre ~200 ms.
    ///
    /// Sérialisé par jeton : deux redémarrages rapprochés (deux réglages coup
    /// sur coup) lançaient deux fils sans ordre — le perdant pouvait
    /// réinstaller les ANCIENNES préférences, ou laisser l'aiguillage des
    /// datagrammes branché sur un moteur déjà arrêté : surdité totale. Seul
    /// le porteur du jeton le plus récent va au bout ; les autres renoncent
    /// au premier point de contrôle, et leur moteur éventuel part au Drop.
    ///
    /// Ne demande **plus** de connexion vivante : changer de micro pendant
    /// une coupure fonctionne, et le moteur repart aussitôt.
    pub fn restart_voice(&self, prefs: VoicePrefs) {
        use std::sync::atomic::Ordering;
        let engine_slot = self.engine.clone();
        let params_slot = self.params.clone();
        let conn_slot = self.conn.clone();
        let feed_slot = self.feed.clone();
        let gen_slot = self.gen.clone();
        let gen = gen_slot.fetch_add(1, Ordering::SeqCst) + 1;
        std::thread::spawn(move || {
            let Some(params) = *params_slot.lock().unwrap() else { return };
            // Le verrou est relâché **avant** l'arrêt : `shutdown` attend la
            // fin des fils audio, et le fil de l'interface prend ce même
            // verrou à chaque image — le tenir pendant l'attente figeait
            // l'affichage le temps du changement de périphérique.
            let old = {
                let mut slot = engine_slot.lock().unwrap();
                if gen_slot.load(Ordering::SeqCst) != gen {
                    return; // un redémarrage plus récent est déjà passé
                }
                slot.take()
            };
            if let Some(old) = old {
                old.shutdown();
            }
            // L'attente de shutdown (~200 ms) laisse tout le temps à un
            // redémarrage plus récent d'arriver : on revérifie.
            if gen_slot.load(Ordering::SeqCst) != gen {
                return;
            }
            let (tx, rx) = std_mpsc::sync_channel(ki_voice::VOICE_QUEUE);
            match start_engine(params, &prefs, &conn_slot, rx) {
                Ok(engine) => {
                    let mut slot = engine_slot.lock().unwrap();
                    if gen_slot.load(Ordering::SeqCst) == gen {
                        // L'aiguillage et le moteur s'installent ensemble,
                        // sous le même verrou de moteur : plus de fenêtre où
                        // les datagrammes partent vers un moteur mort.
                        *feed_slot.lock().unwrap() = Some(tx);
                        *slot = Some(engine);
                    }
                    // Sinon : moteur obsolète, son Drop l'arrête.
                }
                Err(e) => tracing::error!("redémarrage vocal impossible : {e:#}"),
            }
        });
    }
}

/// Où vont les trames et le son d'un stream regardé.
struct FluxRecu {
    video: std_mpsc::SyncSender<Vec<u8>>,
    son: std_mpsc::SyncSender<bytes::Bytes>,
}

/// L'aiguillage des streams reçus, d'après le numéro que porte chaque
/// en-tête : un par stream regardé sur PC. Le téléphone, qui n'en regarde
/// qu'un, pose ses files sans numéro ([`NetHandle::set_video_feed`]) : elles
/// prennent ce qui n'a pas la sienne.
#[derive(Default)]
struct Aiguillage {
    par_stream: Mutex<std::collections::HashMap<u32, FluxRecu>>,
    video: Mutex<Option<std_mpsc::SyncSender<Vec<u8>>>>,
    son: Mutex<Option<std_mpsc::SyncSender<bytes::Bytes>>>,
}

impl Aiguillage {
    /// Une trame reçue. File pleine : le décodeur a trois secondes de retard,
    /// il sautera à la prochaine trame clé.
    fn trame(&self, octets: Vec<u8>) {
        if let Some(h) = ki_protocol::parse_media_header(&octets) {
            if let Some(flux) = self.par_stream.lock().unwrap().get(&h.stream_id) {
                let _ = flux.video.try_send(octets);
                return;
            }
        }
        if let Some(tx) = self.video.lock().unwrap().as_ref() {
            let _ = tx.try_send(octets);
        }
    }

    /// Un paquet de son du jeu. File pleine : le lecteur a trois secondes de
    /// retard, ce paquet ne servirait plus.
    fn son(&self, paquet: bytes::Bytes) {
        if let Some(h) = ki_protocol::parse_audio_header(&paquet) {
            if let Some(flux) = self.par_stream.lock().unwrap().get(&h.stream_id) {
                let _ = flux.son.try_send(paquet);
                return;
            }
        }
        if let Some(tx) = self.son.lock().unwrap().as_ref() {
            let _ = tx.try_send(paquet);
        }
    }
}

pub struct NetHandle {
    cmd_tx: tokio_mpsc::UnboundedSender<Cmd>,
    pub events: std_mpsc::Receiver<Event>,
    /// Le lien audio, **prêté** par l'application. La connexion s'en sert,
    /// elle ne le possède pas : sa fin ne l'emporte pas.
    link: VoiceLink,
    /// Où aiguiller les trames vidéo (un flux QUIC par trame) et le son du jeu
    /// entrants : posé quand on regarde un stream, vidé sinon — le motif de la
    /// voix. Contrairement au lien audio, rien ici ne survit à la connexion :
    /// une coupure met fin au stream côté serveur de toute façon.
    aiguillage: Arc<Aiguillage>,
    /// Poignée du runtime réseau, pour lancer la tâche d'émission vidéo
    /// depuis le fil de l'interface.
    rt: Arc<Mutex<Option<tokio::runtime::Handle>>>,
    /// Fil réseau, pour pouvoir attendre qu'il ait vraiment fermé la
    /// connexion avant que le processus ne s'arrête.
    worker: Option<std::thread::JoinHandle<()>>,
}

impl NetHandle {
    pub fn send(&self, msg: ClientMsg) {
        let _ = self.cmd_tx.send(Cmd::Send(msg));
    }

    /// Ferme la connexion **et attend** que ce soit fait.
    ///
    /// Poster l'ordre sans attendre ne suffisait pas : le processus
    /// s'arrêtait avant que le fil réseau ne se réveille, la trame de
    /// fermeture QUIC ne partait jamais, et le serveur gardait la session
    /// ouverte jusqu'à son expiration d'inactivité — trente secondes pendant
    /// lesquelles on ne pouvait pas se reconnecter, et pendant lesquelles les
    /// autres continuaient de nous voir dans la liste.
    pub fn quit(&mut self) {
        let _ = self.cmd_tx.send(Cmd::Quit);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }

    /// Comme [`quit`](Self::quit), mais sans attendre plus de `max` — à la
    /// fermeture de ki-chat, où rien ne suit. Une connexion en cours
    /// d'établissement vers un serveur injoignable ne voit l'ordre qu'au
    /// bout de sa poignée de main, quinze secondes plus tard : elle ne
    /// retient plus la fermeture. (Ailleurs, `quit` attend : le fil suivant
    /// ne doit pas démarrer avant que l'ancien ait rendu son aiguillage.)
    pub fn quitter_borne(&mut self, max: std::time::Duration) {
        let _ = self.cmd_tx.send(Cmd::Quit);
        let Some(worker) = self.worker.take() else { return };
        let depart = std::time::Instant::now();
        while !worker.is_finished() && depart.elapsed() < max {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if worker.is_finished() {
            let _ = worker.join();
        } else {
            tracing::warn!(
                "fermeture : la connexion ne s'est pas fermée en {} ms — on n'attend plus",
                max.as_millis()
            );
        }
    }

    /// RTT QUIC mesuré, en ms.
    pub fn rtt_ms(&self) -> Option<u32> {
        self.link
            .conn
            .lock()
            .unwrap()
            .as_ref()
            .map(|c| c.rtt().as_millis() as u32)
    }

    /// Pose (ou retire) l'aiguillage des trames vidéo entrantes : le fil
    /// décodeur du spectateur en est l'autre bout.
    pub fn set_video_feed(&self, tx: Option<std_mpsc::SyncSender<Vec<u8>>>) {
        *self.aiguillage.video.lock().unwrap() = tx;
    }

    /// Pose (ou retire) l'aiguillage du son du jeu entrant.
    pub fn set_game_audio_feed(&self, tx: Option<std_mpsc::SyncSender<bytes::Bytes>>) {
        *self.aiguillage.son.lock().unwrap() = tx;
    }

    /// Pose l'aiguillage d'un stream parmi d'autres : ses trames et son son à
    /// lui, quels que soient les autres streams regardés.
    pub fn brancher_flux(
        &self,
        stream_id: u32,
        video: std_mpsc::SyncSender<Vec<u8>>,
        son: std_mpsc::SyncSender<bytes::Bytes>,
    ) {
        self.aiguillage.par_stream.lock().unwrap().insert(stream_id, FluxRecu { video, son });
    }

    /// Retire l'aiguillage d'un stream.
    pub fn debrancher_flux(&self, stream_id: u32) {
        self.aiguillage.par_stream.lock().unwrap().remove(&stream_id);
    }

    /// Prépare l'émission du son du jeu : rend le rappel à donner à la
    /// capture. Chaque paquet Opus est chiffré (clé du stream, en-tête en
    /// AAD, domaine de nonce 2) et part en datagramme — jamais bloquant, et
    /// un paquet que la connexion ne peut pas prendre est simplement perdu,
    /// comme la voix.
    ///
    /// `seq` appartient à la diffusion, pas à l'émetteur : un émetteur
    /// recréé (case « son du jeu » décochée puis recochée) reprend là où le
    /// précédent s'était arrêté — un nonce ne sert jamais deux fois.
    pub fn game_audio_emit(
        &self,
        stream_id: u32,
        key: [u8; 32],
        seq: Arc<AtomicU64>,
    ) -> ki_voice::jeu::PaquetAudio {
        let conn_slot = self.link.conn.clone();
        let cipher = XChaCha20Poly1305::new(&key.into());
        Arc::new(move |opus: &[u8], pts_us: u64| {
            let s = seq.fetch_add(1, AtomOrd::Relaxed);
            let mut head = [0u8; ki_protocol::AUDIO_HEADER_LEN];
            ki_protocol::write_audio_header(
                &mut head,
                &ki_protocol::AudioHeader { stream_id, seq: s, pts_us },
            );
            let nonce =
                ki_protocol::nonce_for_media(ki_protocol::MEDIA_DOMAIN_GAME_AUDIO, stream_id, s);
            let Ok(sealed) =
                cipher.encrypt(&XNonce::from(nonce), Payload { msg: opus, aad: &head })
            else {
                return;
            };
            let mut bytes = Vec::with_capacity(head.len() + sealed.len());
            bytes.extend_from_slice(&head);
            bytes.extend_from_slice(&sealed);
            if let Some(c) = conn_slot.lock().unwrap().as_ref() {
                let _ = c.send_datagram(bytes::Bytes::from(bytes));
            }
        })
    }

    /// La connexion QUIC du moment, s'il y en a une.
    pub fn connexion(&self) -> Option<quinn::Connection> {
        self.link.conn.lock().unwrap().clone()
    }

    /// Poignée du runtime réseau, pour y lancer des tâches d'émission.
    pub fn runtime(&self) -> Option<tokio::runtime::Handle> {
        self.rt.lock().unwrap().clone()
    }

    /// La file des ordres vers le fil réseau, pour qui doit envoyer depuis un
    /// autre fil (l'émetteur vidéo annonce ses changements de dimensions).
    pub fn commandes(&self) -> tokio_mpsc::UnboundedSender<Cmd> {
        self.cmd_tx.clone()
    }
}

fn start_engine(
    params: VoiceParams,
    prefs: &VoicePrefs,
    conn: &Arc<Mutex<Option<quinn::Connection>>>,
    rx: std_mpsc::Receiver<bytes::Bytes>,
) -> anyhow::Result<VoiceEngine> {
    let mut cfg = VoiceConfig::new(params.user_id, params.key);
    cfg.input_device = prefs.input_device.clone();
    cfg.output_device = prefs.output_device.clone();
    cfg.native_audio = prefs.native_audio;
    cfg.raw_mic = prefs.raw_mic;
    cfg.comms_mic = prefs.comms_mic;
    cfg.robust_output = prefs.robust_output;
    cfg.noise_mode = prefs.noise_mode;
    cfg.volumes = prefs.volumes.clone();
    cfg.input_gain = prefs.input_gain;
    cfg.output_gain = prefs.output_gain;
    cfg.vad_threshold = prefs.vad_threshold;
    cfg.vad_hangover_ms = prefs.vad_hangover_ms;
    cfg.vad_neural = prefs.vad_neural;
    cfg.vad_sensitivity = prefs.vad_sensitivity;
    cfg.vad_garde = prefs.vad_garde;
    cfg.bitrate = prefs.bitrate;
    cfg.agc = prefs.agc;
    cfg.aec = prefs.aec;
    cfg.agc_target = prefs.agc_target;
    cfg.gate_threshold = prefs.gate_threshold;
    cfg.proximite = prefs.proximite;
    cfg.compression = prefs.compression;
    cfg.adoucir_cris = prefs.adoucir_cris;
    cfg.voix_egales = prefs.voix_egales;
    cfg.retour_voix = prefs.retour_voix;
    cfg.retour_voix_gain = prefs.retour_voix_gain;
    cfg.egaliseur = prefs.egaliseur.clone();
    cfg.egaliseur_micro = prefs.egaliseur_micro.clone();
    cfg.studio = prefs.studio;
    cfg.changeur = prefs.changeur;
    cfg.changeur_vers = prefs.changeur_vers;
    cfg.voix_ia = prefs.voix_ia.clone();
    cfg.micro_jeux = prefs.micro_jeux.clone();
    cfg.jitter_frames = prefs.jitter_frames;
    cfg.medias = Some(prefs.medias.clone());
    // L'émetteur suit l'**emplacement** de connexion, pas une connexion :
    // c'est ce qui laisse ce moteur traverser une reconnexion intact.
    let engine =
        VoiceEngine::start(cfg, ki_client_quic::datagram_sender_slot(conn.clone()), rx)?;
    engine.set_dred(prefs.dred);
    Ok(engine)
}

/// Ouvre une connexion, en lui **prêtant** le lien audio de l'application.
///
/// Le lien n'est pas créé ici : il vit plus longtemps qu'une connexion, et
/// c'est précisément ce qui permet à une reconnexion de ne pas rouvrir les
/// périphériques.
pub fn connect(
    url: String,
    creds: Credentials,
    prefs: VoicePrefs,
    link: VoiceLink,
    reveil: Reveil,
) -> NetHandle {
    let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();
    let (event_tx, event_rx) = std_mpsc::channel();
    let aiguillage = Arc::new(Aiguillage::default());
    let rt_slot: Arc<Mutex<Option<tokio::runtime::Handle>>> = Arc::new(Mutex::new(None));

    let worker = std::thread::spawn({
        let link = link.clone();
        let (aiguillage, rt_slot) = (aiguillage.clone(), rt_slot.clone());
        move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = event_tx.send(Event::ConnectFailed(format!("runtime : {e}")));
                    reveil();
                    return;
                }
            };
            *rt_slot.lock().unwrap() = Some(rt.handle().clone());
            rt.block_on(run(
                url, creds, prefs, cmd_rx, event_tx, link, aiguillage, reveil,
            ));
            // Sans attendre une résolution DNS abandonnée en route : la
            // fermeture ordinaire du moteur attendrait qu'elle finisse, et
            // `quit` avec elle.
            rt.shutdown_background();
        }
    });

    NetHandle {
        cmd_tx,
        events: event_rx,
        link,
        aiguillage,
        rt: rt_slot,
        worker: Some(worker),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    url: String,
    creds: Credentials,
    prefs: VoicePrefs,
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<Cmd>,
    event_tx: std_mpsc::Sender<Event>,
    link: VoiceLink,
    aiguillage: Arc<Aiguillage>,
    reveil: Reveil,
) {
    use std::sync::atomic::Ordering;
    let VoiceLink {
        engine: engine_slot,
        params: params_slot,
        conn: conn_slot,
        feed: feed_slot,
        gen: restart_gen,
    } = link;
    let emit = |e: Event| {
        let _ = event_tx.send(e);
        reveil();
    };

    let known = (!creds.fingerprint.is_empty()).then_some(creds.fingerprint.as_str());
    // Les ordres restent écoutés pendant la poignée de main. Ils ne l'étaient
    // qu'après : « Annuler » pendant « Connexion… » vers un serveur
    // injoignable attendait la fin de la poignée de main — quinze secondes
    // d'interface figée, puisque `quit` attend ce fil. Un message posté
    // entre-temps attend son tour ; un abandon part tout de suite, sans rien
    // à défaire : l'emplacement de connexion n'est pas encore posé.
    let mut en_attente: Vec<ClientMsg> = Vec::new();
    let connexion = QuicClient::connect_mobile(
        &url,
        known,
        creds.appareil == ki_protocol::Appareil::Mobile,
    );
    tokio::pin!(connexion);
    let mut client = loop {
        tokio::select! {
            resultat = &mut connexion => match resultat {
                Ok(c) => break c,
                Err(e) => {
                    emit(Event::ConnectFailed(format!("{e:#}")));
                    return;
                }
            },
            cmd = cmd_rx.recv() => match cmd {
                Some(Cmd::Send(msg)) => en_attente.push(msg),
                Some(Cmd::Quit) | None => return,
            },
        }
    };
    // Première connexion : l'empreinte est retenue pour les suivantes.
    emit(Event::Fingerprint(client.fingerprint.clone()));
    let auth = ClientMsg::Auth {
        username: creds.username,
        password: creds.password,
        invite: creds.invite,
        protocole: ki_protocol::PROTOCOLE,
        appareil: creds.appareil,
        version: creds.version,
    };
    if client.send_msg(&auth).await.is_err() {
        emit(Event::ConnectFailed("échec de l'authentification".into()));
        return;
    }
    let (mut writer, mut reader) = client.split();
    *conn_slot.lock().unwrap() = Some(writer.conn.clone());
    // Ce qui a été posté pendant la poignée de main part maintenant, derrière
    // l'authentification.
    for msg in en_attente {
        if writer.send_msg(&msg).await.is_err() {
            break;
        }
    }

    // Datagrammes entrants : le son du jeu vers le lecteur du spectateur,
    // la voix vers le moteur audio (via l'aiguillage).
    {
        let conn = writer.conn.clone();
        let feed = feed_slot.clone();
        let aiguillage = aiguillage.clone();
        tokio::spawn(async move {
            while let Ok(dat) = conn.read_datagram().await {
                if ki_protocol::is_audio_datagram(&dat) {
                    aiguillage.son(dat);
                    continue;
                }
                let feed = feed.lock().unwrap();
                if let Some(tx) = feed.as_ref() {
                    // `dat` est un `Bytes` : le transmettre ne copie rien, là
                    // où `to_vec()` recopiait chaque paquet. Et `try_send` ne
                    // bloque jamais la pompe de datagrammes — file pleine, on
                    // jette : une trame qui attendrait derrière deux secondes
                    // d'arriéré ne vaut plus rien de toute façon.
                    let _ = tx.try_send(dat);
                }
            }
        });
    }

    // Trames vidéo entrantes : chaque flux unidirectionnel porte une trame.
    // Une sous-tâche par flux : une grosse trame clé en cours de lecture ne
    // retient pas les petites qui arrivent derrière — c'est le fil décodeur
    // qui remettra tout en ordre par numéro de séquence.
    {
        let conn = writer.conn.clone();
        tokio::spawn(async move {
            while let Ok(mut uni) = conn.accept_uni().await {
                let aiguillage = aiguillage.clone();
                tokio::spawn(async move {
                    let lu = tokio::time::timeout(
                        std::time::Duration::from_secs(2),
                        uni.read_to_end(
                            ki_protocol::MEDIA_HEADER_LEN + ki_protocol::MEDIA_MAX_FRAME,
                        ),
                    )
                    .await;
                    let Ok(Ok(bytes)) = lu else { return };
                    aiguillage.trame(bytes);
                });
            }
        });
    }

    // Fin de cette connexion — et **rien d'autre**. On repose la connexion,
    // le moteur reste debout avec ses périphériques.
    //
    // C'est le renversement de R2. Ce démontage arrêtait le moteur : la
    // connexion possédait le son, et le perdre coûtait le micro. Il
    // appartient désormais à l'application, seule à décider de l'arrêter
    // (`VoiceLink::arreter`), et seulement pour de bon.
    //
    // Les paramètres et l'aiguillage restent en place à dessein : ils
    // permettent de changer de périphérique **pendant** la coupure, et de
    // reconnaître au prochain `Welcome` que le moteur en cours convient.
    let cleanup = || {
        *conn_slot.lock().unwrap() = None;
    };

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => match cmd {
                Some(Cmd::Send(msg)) => {
                    if writer.send_msg(&msg).await.is_err() {
                        cleanup();
                        emit(Event::Disconnected);
                        return;
                    }
                }
                Some(Cmd::Quit) | None => {
                    cleanup();
                    writer.close_gracefully().await;
                    return;
                }
            },
            msg = reader.next_msg() => match msg {
                Some(msg) => {
                    if let ServerMsg::Welcome { user_id, voice_key, .. } = &msg {
                        let key: Option<[u8; 32]> = ki_protocol::hex_decode(voice_key)
                            .and_then(|v| v.try_into().ok());
                        match key {
                            Some(key) => {
                                let params = VoiceParams { user_id: *user_id, key };
                                // Le moteur en place convient-il ?
                                //
                                // L'identifiant est celui du **compte** : il
                                // ne bouge pas d'une connexion à l'autre. La
                                // clé voix, elle, est retirée au sort à
                                // chaque démarrage du **processus** serveur.
                                // Donc : un hoquet du réseau les laisse
                                // identiques, et le moteur qui tourne fait
                                // parfaitement l'affaire — on ne rouvre ni le
                                // micro ni la sortie. Un vrai redémarrage du
                                // serveur change la clé, et là il faut bien
                                // le refaire : c'est rare, et ça ne tombe pas
                                // au milieu d'une partie.
                                //
                                // Les deux verrous se prennent l'un après
                                // l'autre, jamais imbriqués : c'est gratuit
                                // ici, et ça évite d'avoir à démontrer que
                                // l'ordre est le même partout ailleurs.
                                let memes = *params_slot.lock().unwrap() == Some(params);
                                let inchange =
                                    memes && engine_slot.lock().unwrap().is_some();
                                if inchange {
                                    tracing::info!(
                                        "reconnexion : le moteur voix en place est conservé"
                                    );
                                } else {
                                    *params_slot.lock().unwrap() = Some(params);
                                    // Invalide tout redémarrage encore en vol
                                    // (d'avant une reconnexion) : le moteur du
                                    // Welcome fait foi.
                                    restart_gen.fetch_add(1, Ordering::SeqCst);
                                    // L'ancien moteur sort du verrou **avant**
                                    // d'être arrêté. Son arrêt attend la fin
                                    // des fils audio — deux cents
                                    // millisecondes — et l'interface prend ce
                                    // même verrou à chaque image : le tenir
                                    // pendant l'attente figerait l'affichage,
                                    // et bloquerait au passage la boucle
                                    // réseau qui exécute ceci. Le cas
                                    // n'existait pas avant R2, le moteur
                                    // partant à la déconnexion ; il existe
                                    // depuis qu'il lui survit.
                                    let ancien = engine_slot.lock().unwrap().take();
                                    let tournait = ancien.is_some();
                                    if let Some(ancien) = ancien {
                                        ancien.shutdown();
                                    }
                                    // À la demande : l'identité est retenue, le
                                    // moteur attend qu'on le demande — sauf s'il
                                    // tournait déjà, qu'on remplace.
                                    if prefs.moteur_a_la_demande && !tournait {
                                        emit(Event::Msg(msg));
                                        continue;
                                    }
                                    let (tx, rx) =
                                        std_mpsc::sync_channel(ki_voice::VOICE_QUEUE);
                                    match start_engine(params, &prefs, &conn_slot, rx) {
                                        Ok(engine) => {
                                            let mut slot = engine_slot.lock().unwrap();
                                            *feed_slot.lock().unwrap() = Some(tx);
                                            *slot = Some(engine);
                                        }
                                        Err(e) => {
                                            tracing::error!("vocal indisponible : {e:#}")
                                        }
                                    }
                                }
                            }
                            None => tracing::error!("clé voix invalide reçue du serveur"),
                        }
                    }
                    emit(Event::Msg(msg));
                }
                None => {
                    // Le serveur a-t-il dit pourquoi il raccroche ? Une
                    // expulsion, un bannissement, un mot de passe
                    // réinitialisé ne sont pas des coupures : on ne s'y
                    // reconnecte pas tout seul.
                    let conge = ki_client_quic::fermeture(&writer.conn)
                        .and_then(|(code, motif)| motif_de_conge(code, &motif));
                    cleanup();
                    emit(match conge {
                        Some(message) => Event::Congedie(message),
                        None => Event::Disconnected,
                    });
                    return;
                }
            },
        }
    }
}

/// Le message d'une fin de session décidée par le serveur, d'après son code
/// de fermeture ; `None` pour une fermeture ordinaire.
fn motif_de_conge(code: u64, motif: &str) -> Option<String> {
    let avec = |debut: &str| {
        if motif.is_empty() {
            debut.to_string()
        } else {
            format!("{debut} : {motif}")
        }
    };
    if code == u64::from(ki_protocol::FERMETURE_EXPULSE) {
        Some(format!(
            "{} — tu pourras revenir dans {} min",
            avec("tu as été expulsé"),
            ki_protocol::EXPULSION_S / 60
        ))
    } else if code == u64::from(ki_protocol::FERMETURE_BANNI) {
        Some(avec("ton compte a été banni"))
    } else if code == u64::from(ki_protocol::FERMETURE_MOT_DE_PASSE) {
        Some(if motif == ki_protocol::MOTIF_MOT_DE_PASSE_CHANGE {
            "ton mot de passe a été changé depuis un autre appareil — reconnecte-toi avec le nouveau".into()
        } else {
            "ton mot de passe a été réinitialisé par un modérateur — reconnecte-toi avec le nouveau".into()
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chaque stream a ses files ; ce qui n'a pas la sienne va à celles sans
    /// numéro (le téléphone), et rien ne passe d'un stream à l'autre.
    #[test]
    fn chaque_stream_a_son_aiguillage() {
        let trame = |stream_id| {
            let mut b = vec![0u8; ki_protocol::MEDIA_HEADER_LEN];
            let h = ki_protocol::MediaHeader {
                idr: true,
                basse: false,
                stream_id,
                seq: 0,
                pts_us: 0,
                group_id: 0,
                width: 2,
                height: 2,
            };
            ki_protocol::write_media_header(&mut b, &h);
            b
        };
        let son = |stream_id| {
            let mut b = vec![0u8; ki_protocol::AUDIO_HEADER_LEN];
            ki_protocol::write_audio_header(&mut b, &ki_protocol::AudioHeader { stream_id, seq: 0, pts_us: 0 });
            bytes::Bytes::from(b)
        };
        let a = Aiguillage::default();
        let mut sorties = Vec::new();
        for id in [3, 7] {
            let (video, v) = std_mpsc::sync_channel(4);
            let (son, s) = std_mpsc::sync_channel(4);
            a.par_stream.lock().unwrap().insert(id, FluxRecu { video, son });
            sorties.push((v, s));
        }
        // Un stream que personne n'attend : perdu, sans bruit.
        a.trame(trame(9));
        a.son(son(9));
        let (video, reste) = std_mpsc::sync_channel(4);
        *a.video.lock().unwrap() = Some(video);
        for id in [3, 7, 7, 9] {
            a.trame(trame(id));
            a.son(son(id));
        }
        assert_eq!((sorties[0].0.try_iter().count(), sorties[0].1.try_iter().count()), (1, 1));
        assert_eq!((sorties[1].0.try_iter().count(), sorties[1].1.try_iter().count()), (2, 2));
        assert_eq!(reste.try_iter().count(), 1);
    }

    /// Valeur calculée avec chacha20poly1305 0.10 : un client à jour et un
    /// client d'avant la montée doivent se comprendre, sans quoi plus de voix.
    #[test]
    fn le_chiffrement_reste_celui_d_avant_la_montee() {
        let c = XChaCha20Poly1305::new(&[1u8; 32].into());
        let nonce = XNonce::from([2u8; 24]);
        let scelle = c.encrypt(&nonce, Payload { msg: b"trame opus", aad: b"en-tete" }).unwrap();
        let hex: String = scelle.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "b8145782cf57933dd512aee5a7e17c21e9a085ef960b0d4af9d0");
        let clair = c.decrypt(&nonce, Payload { msg: &scelle, aad: b"en-tete" }).unwrap();
        assert_eq!(clair, b"trame opus");
    }

    /// Seul un refus du mot de passe le fait oublier : les textes du serveur,
    /// tels qu'ils arrivent (`Accounts::authenticate`, `Refus::message`).
    #[test]
    fn seul_un_refus_du_mot_de_passe_le_fait_oublier() {
        assert!(refus_d_identifiants("mot de passe incorrect"));
        assert!(refus_d_identifiants("compte inconnu"));
        assert!(refus_d_identifiants("compte inconnu — code d'invitation requis pour en créer un"));
        let reinitialise =
            motif_de_conge(u64::from(ki_protocol::FERMETURE_MOT_DE_PASSE), "").unwrap();
        assert!(refus_d_identifiants(&reinitialise));
        // Changé par soi-même depuis un autre appareil : même effet, autre
        // phrase — ce n'est pas un modérateur.
        let change = motif_de_conge(
            u64::from(ki_protocol::FERMETURE_MOT_DE_PASSE),
            ki_protocol::MOTIF_MOT_DE_PASSE_CHANGE,
        )
        .unwrap();
        assert!(change.contains("autre appareil") && refus_d_identifiants(&change), "{change}");

        for passe in [
            "serveur occupé — réessaie dans un instant",
            "trop de tentatives — réessaie dans 30 s",
            "trop de connexions en cours depuis ton adresse — réessaie dans un instant",
            "compte bloqué par un admin",
            "expulsé — tu pourras revenir dans 5 min",
            "délai de connexion dépassé",
        ] {
            assert!(!refus_d_identifiants(passe), "{passe}");
        }
        let expulse = motif_de_conge(u64::from(ki_protocol::FERMETURE_EXPULSE), "spam").unwrap();
        assert!(!refus_d_identifiants(&expulse));
    }

    #[test]
    fn un_serveur_occupe_se_reessaie_un_refus_non() {
        assert!(refus_passager("serveur occupé — réessaie dans un instant"));
        assert!(refus_passager(
            "trop de connexions en cours depuis ton adresse — réessaie dans un instant"
        ));
        // Le limiteur d'essais : réessayer tout seul prolongerait l'attente.
        assert!(!refus_passager("trop de tentatives — réessaie dans 30 s"));
        assert!(!refus_passager("mot de passe incorrect"));
    }

    #[test]
    fn un_certificat_change_se_reconnait() {
        assert!(identite_changee(
            "connexion : invalid peer certificate: ApplicationVerificationFailure"
        ));
        assert!(!identite_changee("délai de connexion dépassé"));
    }
}
