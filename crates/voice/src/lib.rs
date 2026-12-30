//! Moteur audio client ki-chat.
//!
//! Pipeline émission : micro (cpal) -> mono -> rééchantillonnage 48 kHz
//!   -> trames 20 ms -> encodage Opus -> UDP vers le serveur.
//! Pipeline réception : UDP -> jitter buffer par émetteur -> décodage Opus
//!   (avec dissimulation de perte) -> mixage -> rééchantillonnage -> sortie.
//!
//! Tout est en threads std : aucun runtime async requis, le moteur est
//! indépendant du reste du client.

/// Le premier mot entier, quand le micro s'ouvre à la voix.
pub mod amorce;
pub mod changeur;
pub mod docteur;
pub mod dynamique;
pub mod egaliseur;
pub mod hauteur;
pub mod imitation;
pub mod effects;
// `jitter` et `resample` sont l'intérieur du moteur, et le resteraient
// volontiers — mais un banc criterion est un crate EXTÉRIEUR : il ne voit que
// l'API publique. Les mesurer depuis `benches/` demande donc de les exposer.
//
// Le coût est nul ici : ce crate n'a d'autres consommateurs que les binaires
// de cet espace de travail. Et sans mesure, « optimiser » le mixage ou le
// rééchantillonnage reviendrait à parier — c'est précisément ce que les bancs
// existent pour empêcher.
/// L'essai sans carte son : ni micro ouvert, ni son joué.
pub mod coupe;
pub mod jitter;
pub mod g8;
pub mod materiel;
pub mod medias;
/// La décision de prise de parole : hystérésis, veto de proximité, maintien.
pub mod parole;
/// La voix d'à côté : ne garder que la voix proche du micro.
pub mod proximite;
pub mod resample;
/// Détection de parole neuronale (Silero VAD, par tract).
pub mod silero;
/// Le gain automatique de sa voix.
pub mod agc;
pub mod spectre;
pub mod timbre;
#[cfg(windows)]
mod wasapi;
#[cfg(target_os = "android")]
mod android;
/// Le son du jeu dans le stream : capture en boucle (Windows) et lecteur
/// (partout).
pub mod jeu;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use agc::Agc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use chacha20poly1305::aead::{Aead, KeyInit};
use ki_opus as opus;
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ki_protocol::{
    parse_voice_packet, write_voice_header, DATAGRAMME_SUR, VOICE_HEADER_LEN, VOICE_MAX_PACKET,
};

use jitter::Receiver;
use resample::CubicResampler;

/// Fréquence interne du moteur (celle d'Opus).
pub const SAMPLE_RATE: u32 = 48_000;
/// Trames de 20 ms.
pub const FRAME_SAMPLES: usize = 960;

/// Queue du filtre d'annulation d'écho : 200 ms couvrent le tampon de
/// sortie, le trajet acoustique de la pièce et les files entre fils.
const AEC_TAIL: usize = SAMPLE_RATE as usize / 5;
/// Encours maximal du signal « lointain » (ce que la sortie a joué) en
/// attente de la capture : 500 ms. Au-delà, le plus ancien est jeté — les
/// horloges des cartes d'entrée et de sortie dérivent l'une de l'autre.
const AEC_FAR_MAX: usize = SAMPLE_RATE as usize / 2;

// ---------------------------------------------------------------------------
// Journal audio
// ---------------------------------------------------------------------------

/// Nombre d'événements conservés dans le journal audio.
const JOURNAL_CAP: usize = 200;

/// Journal des événements audio, en mémoire, hors de tout moteur : les
/// symptômes « le micro a bugué quand le jeu s'est lancé » varient d'un
/// utilisateur à l'autre, et le moteur est recréé à chaque changement de
/// périphérique — un journal porté par le moteur ne raconterait que la fin
/// de l'histoire. Celui-ci couvre la session entière, et les réglages
/// l'affichent : on se fait envoyer le journal au lieu de deviner.
static JOURNAL: Mutex<std::collections::VecDeque<(u64, String)>> =
    Mutex::new(std::collections::VecDeque::new());

/// Dernier message passé par `journal_if_new` : sa mémoire de déduplication.
/// Vidée par tout événement normal — seules les répétitions *immédiates*
/// sont avalées.
static LAST_DEDUP: Mutex<String> = Mutex::new(String::new());

/// Consigne un événement audio, horodaté (epoch millis). Les appels doublent
/// une trace `tracing` : le journal parle à l'utilisateur, la trace au
/// développeur.
pub fn journal(msg: String) {
    LAST_DEDUP.lock().unwrap().clear();
    journal_raw(msg);
}

/// Comme `journal`, mais avale les répétitions immédiates : les échecs
/// réessayés à la seconde (micro débranché, moteur natif indisponible)
/// rempliraient sinon le journal à eux seuls et en évinceraient l'histoire.
///
/// Ses appelants sont tous du côté WASAPI : ailleurs, elle attend.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn journal_if_new(msg: String) {
    let mut last = LAST_DEDUP.lock().unwrap();
    if *last == msg {
        return;
    }
    *last = msg.clone();
    drop(last);
    journal_raw(msg);
}

fn journal_raw(msg: String) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut j = JOURNAL.lock().unwrap();
    j.push_back((now, msg));
    while j.len() > JOURNAL_CAP {
        j.pop_front();
    }
}

/// Les derniers événements audio : (epoch millis, message), du plus ancien au
/// plus récent.
pub fn journal_snapshot() -> Vec<(u64, String)> {
    JOURNAL.lock().unwrap().iter().cloned().collect()
}

/// Émetteur de datagrammes voix : le moteur est indépendant du transport
/// (QUIC aujourd'hui, autre chose demain). L'appel ne doit jamais bloquer.
/// Il rend vrai si le datagramme est parti : une trame refusée par le
/// transport n'est pas comptée comme envoyée.
pub type DatagramSend = std::sync::Arc<dyn Fn(&[u8]) -> bool + Send + Sync>;

/// Un robinet sur le son du moteur : reçoit des trames mono 48 kHz de
/// 20 ms, sur un fil temps réel — il doit se contenter de les ranger.
/// C'est ainsi que l'enregistreur de clips prend le micro et les voix des
/// copains (PLAN-CLIPS.md, C1).
pub type Robinet = std::sync::Arc<dyn Fn(&[f32]) + Send + Sync>;

/// La touche push-to-talk vue du moteur : vrai tant qu'elle est tenue
/// (maintien après relâchement compris). Lue à chaque trame par le fil du
/// micro : elle doit répondre tout de suite, sans rien attendre.
pub type SourcePtt = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

pub struct VoiceConfig {
    /// Notre identité (en-tête des paquets + nonce de chiffrement).
    pub user_id: u64,
    /// Clé de session XChaCha20-Poly1305 remise par le serveur dans Welcome.
    pub key: [u8; 32],
    /// Débit Opus en bits/s (64 000 = très bonne qualité voix).
    pub bitrate: i32,
    /// Périphérique d'entrée à utiliser (nom cpal), None = défaut système.
    pub input_device: Option<String>,
    /// Périphérique de sortie à utiliser (nom cpal), None = défaut système.
    pub output_device: Option<String>,
    /// Moteur audio Windows natif (WASAPI direct) : conversion de format par
    /// Windows, notifications, mode brut. Son défaut est, comme celui de
    /// cpal, le périphérique par défaut de Windows — pas celui de
    /// communication (voir `wasapi::pick`). Sans effet hors Windows, et
    /// retombe sur cpal à la moindre erreur d'ouverture.
    pub native_audio: bool,
    /// Mode brut du micro : demande à Windows de court-circuiter les effets
    /// tiers (Sonar, Nahimic…). Moteur natif seulement.
    pub raw_mic: bool,
    /// Micro en catégorie « communications » : partage la voie de traitement
    /// avec la voix intégrée des jeux (nécessaire quand elle affame notre
    /// capture), au prix de l'« appel permanent » côté Windows — volume des
    /// autres sons réduit chez qui n'a pas réglé « Ne rien faire ». Faux par
    /// défaut ; le moteur le propose (fenêtre) s'il détecte la famine.
    pub comms_mic: bool,
    /// Sortie robuste : tampon de lecture trois fois plus profond (cible
    /// 100 ms au lieu de 30) pour les machines saturées par un jeu et les
    /// cartes son USB fragiles, au prix de ~70 ms de latence en plus. Moteur
    /// natif seulement.
    pub robust_output: bool,
    /// Annulation d'écho acoustique : soustrait du micro ce que la sortie
    /// joue — l'écho des haut-parleurs. Sans objet au casque, indispensable
    /// sans ; active par défaut, l'adaptation est neutre quand il n'y a pas
    /// d'écho à enlever.
    pub aec: bool,
    /// Mode de suppression de bruit (NOISE_OFF / NOISE_RNNOISE / NOISE_DEEP).
    pub noise_mode: u8,
    /// Ne garder que la voix proche du micro (`proximite`) : la décision
    /// d'émission, le gain automatique et un expanseur s'alignent sur le
    /// niveau appris de sa propre voix.
    pub proximite: proximite::ReglagesProximite,
    /// Volumes par émetteur (user_id -> gain, 1.0 = 100 %), appliqués au mixage.
    pub volumes: HashMap<u64, f32>,
    /// Gain d'entrée micro (1.0 = 100 %).
    pub input_gain: f32,
    /// Volume de sortie global (1.0 = 100 %).
    pub output_gain: f32,
    /// Seuil d'activation vocale (0.0 = désactivé, sinon niveau crête 0..1).
    pub vad_threshold: f32,
    /// Maintien d'émission après la dernière voix détectée (VAD), en ms.
    pub vad_hangover_ms: u32,
    /// Activation vocale par le réseau de neurones (Silero) plutôt que par
    /// le seuil d'amplitude : un clavier n'est plus une voix.
    pub vad_neural: bool,
    /// Probabilité de parole à partir de laquelle le réseau ouvre le micro.
    pub vad_sensitivity: f32,
    /// Garde de niveau pour le réseau : il n'ouvre le micro que si la crête,
    /// avant le gain automatique, passe aussi `vad_threshold`. Sans elle,
    /// Silero, qui juge après ce gain, ouvrait au moindre petit bruit — et
    /// au reste d'un écho, sur le haut-parleur d'un téléphone.
    pub vad_garde: bool,
    /// Gain automatique (AGC) : normalise le niveau micro tout seul.
    pub agc: bool,
    /// Niveau crête cible de l'AGC (0..1).
    pub agc_target: f32,
    /// Porte de bruit : en-dessous de ce niveau, le micro est atténué
    /// progressivement (0.0 = désactivée).
    pub gate_threshold: f32,
    /// Compression de sa voix à l'émission (`dynamique::COMPRESSION_*`).
    pub compression: u8,
    /// Adoucir les cris des autres : un compresseur par personne entendue.
    pub adoucir_cris: bool,
    /// Ramener les voix des autres au même volume, une par une.
    pub voix_egales: bool,
    /// Retour de sa voix dans le casque (« sidetone ») : le micro brut,
    /// joué au plus court, pour s'entendre parler sous un casque fermé.
    pub retour_voix: bool,
    /// Volume de ce retour (1.0 = le micro tel quel).
    pub retour_voix_gain: f32,
    /// L'égaliseur des voix reçues : ses bandes (vide : à plat).
    pub egaliseur: Vec<egaliseur::Bande>,
    /// L'égaliseur de sa propre voix, sur ce qui part (ki-chat et le micro
    /// pour les jeux).
    pub egaliseur_micro: Vec<egaliseur::Bande>,
    /// La chaîne studio de sa voix : porte, de-esser, compresseur
    /// personnalisé, chaleur, plafond du limiteur. Par défaut, exactement la
    /// chaîne d'avant.
    pub studio: dynamique::ReglagesStudio,
    /// Le changeur de voix (`None` : coupé), et où part la voix changée
    /// (`changeur::VERS_*`).
    pub changeur: Option<changeur::ReglagesChangeur>,
    pub changeur_vers: u8,
    /// La voix IA qui passe devant le changeur, chargée.
    pub voix_ia: Option<changeur::VoixIa>,
    /// Le micro pour les jeux : la sortie (un câble virtuel, VB-Cable) où
    /// part la voix traitée, pour qu'un jeu la prenne comme micro. `None` :
    /// désactivé.
    pub micro_jeux: Option<String>,
    /// Taille de tampon de gigue imposée en trames (0 = adaptatif).
    pub jitter_frames: usize,
    /// Mode test : émet une sinusoïde 440 Hz au lieu du micro.
    pub tone: bool,
    /// Mode test : ne lit pas l'audio reçu (compte seulement les paquets).
    pub no_playback: bool,
    /// La file « médias » (le son d'une vidéo lue dans ki-chat), partagée
    /// avec l'application : le moteur la joue quand il est là — voir
    /// `medias.rs`. Absente, il s'en crée une que personne ne remplit.
    pub medias: Option<std::sync::Arc<medias::File>>,
}

impl VoiceConfig {
    pub fn new(user_id: u64, key: [u8; 32]) -> Self {
        Self {
            user_id,
            key,
            bitrate: 64_000,
            input_device: None,
            output_device: None,
            // Android : le micro AAudio en mode « communication » (android.rs).
            native_audio: cfg!(windows) || cfg!(target_os = "android"),
            raw_mic: false,
            comms_mic: false,
            robust_output: false,
            aec: true,
            noise_mode: NOISE_RNNOISE,
            proximite: proximite::ReglagesProximite::default(),
            volumes: HashMap::new(),
            input_gain: 1.0,
            output_gain: 1.0,
            vad_threshold: 0.0,
            vad_hangover_ms: 400,
            vad_neural: true,
            vad_sensitivity: 0.5,
            vad_garde: false,
            agc: true,
            agc_target: agc::CIBLE,
            gate_threshold: 0.0,
            compression: dynamique::COMPRESSION_DOUCE,
            adoucir_cris: true,
            voix_egales: true,
            retour_voix: false,
            retour_voix_gain: 0.5,
            egaliseur: Vec::new(),
            egaliseur_micro: Vec::new(),
            studio: dynamique::ReglagesStudio::default(),
            changeur: None,
            changeur_vers: changeur::VERS_TOUT,
            voix_ia: None,
            micro_jeux: None,
            jitter_frames: 0,
            tone: false,
            no_playback: false,
            medias: None,
        }
    }
}

/// Ce que la page Casque peut regarder en spectre : rien, sa voix telle
/// qu'elle part (après son égaliseur), ou les voix reçues (après le leur).
pub const ANALYSE_AUCUNE: u8 = 0;
pub const ANALYSE_MICRO: u8 = 1;
pub const ANALYSE_VOIX: u8 = 2;
/// La file d'analyse : un peu plus que la fenêtre du spectre (4 096).
const ANALYSE_MAX: usize = 8_192;

/// Valeur DRED « activé » à passer à set_dred : ~1 s de passé re-transmis
/// dans chaque paquet (unités du CTL opus).
pub const DRED_DEFAULT: i32 = 100;

/// Modes de suppression de bruit.
pub const NOISE_OFF: u8 = 0;
pub const NOISE_RNNOISE: u8 = 1;
/// DeepFilterNet3 : qualité studio, ajoute ~30 ms de latence (lookahead).
pub const NOISE_DEEP: u8 = 2;

/// Où en est le réseau de détection de parole (`VoiceStats::silero_etat`).
/// Inactif : pas demandé (push-to-talk, micro ouvert, détection par seuil).
pub const SILERO_INACTIF: u8 = 0;
pub const SILERO_CHARGEMENT: u8 = 1;
pub const SILERO_PRET: u8 = 2;
/// Le modèle n'a pas pu se charger : le seuil d'amplitude tient la place.
pub const SILERO_ECHEC: u8 = 3;

/// Combien de trames `VoiceEngine::proximite_recents` peut rendre (5 s).
pub const PROX_RECENTS_MAX: usize = 250;

/// Le nom du micro par défaut de Windows — celui que ki-chat ouvre en
/// « défaut système ». `None` hors Windows ou sans micro.
pub fn micro_par_defaut() -> Option<String> {
    #[cfg(windows)]
    {
        wasapi::default_endpoint_name(true)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Le nom d'un périphérique, celui que l'utilisateur choisit et que ses réglages
/// retiennent. Sous Windows, c'est le « FriendlyName » de l'ancien `Device::name()`
/// de cpal : les noms déjà enregistrés restent reconnus.
fn nom_peripherique(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|d| d.name().to_string())
}

/// Noms des périphériques audio disponibles : (entrées, sorties).
pub fn list_devices() -> (Vec<String>, Vec<String>) {
    fn names(devs: Option<impl Iterator<Item = cpal::Device>>) -> Vec<String> {
        devs.map(|d| d.filter_map(|dev| nom_peripherique(&dev)).collect())
            .unwrap_or_default()
    }
    let host = cpal::default_host();
    (
        names(host.input_devices().ok()),
        names(host.output_devices().ok()),
    )
}

/// Nom « stable » d'un périphérique : Windows préfixe d'un compteur le nom
/// d'un périphérique ré-énuméré — « Microphone (2- HyperX QuadCast) » —
/// typiquement quand un jeu au lancement secoue l'USB. Même matériel, nouveau
/// nom : sans cette normalisation, le nom réglé ne correspondait plus et l'on
/// se repliait en silence sur le défaut (souvent le micro de la webcam),
/// jusqu'à la fin de la session.
fn normalized_device_name(name: &str) -> String {
    /// « 2- Casque » -> « Casque », en début de nom ou juste après « ( ».
    fn strip_counter(s: &str) -> &str {
        let digits = s.bytes().take_while(u8::is_ascii_digit).count();
        match s[digits..].strip_prefix("- ") {
            Some(rest) if digits > 0 => rest,
            _ => s,
        }
    }
    let mut out = String::with_capacity(name.len());
    let mut rest = strip_counter(name.trim());
    while let Some(i) = rest.find('(') {
        out.push_str(&rest[..=i]);
        rest = strip_counter(&rest[i + 1..]);
    }
    out.push_str(rest);
    out
}

/// Trouve un périphérique par nom : exact d'abord — deux exemplaires du même
/// casque réellement branchés restent distincts — puis débarrassé du compteur
/// de ré-énumération.
fn find_by_name(host: &cpal::Host, name: &str, input: bool) -> Option<cpal::Device> {
    let devices = |host: &cpal::Host| {
        if input { host.input_devices().ok() } else { host.output_devices().ok() }
    };
    if let Some(d) = devices(host)?.find(|d| nom_peripherique(d).is_some_and(|n| n == name)) {
        return Some(d);
    }
    let want = normalized_device_name(name);
    devices(host)?.find(|d| nom_peripherique(d).is_some_and(|n| normalized_device_name(&n) == want))
}

/// Le périphérique demandé est-il présent ?
///
/// Sert à savoir quand un casque rebranché est de retour : tant qu'on tourne
/// sur un repli, il faut bien reposer la question de temps en temps.
fn device_present(host: &cpal::Host, name: &str, input: bool) -> bool {
    find_by_name(host, name, input).is_some()
}

/// Le périphérique demandé, ou le défaut à défaut.
///
/// Le second membre dit s'il a fallu se rabattre : l'appelant s'en sert pour
/// prévenir l'utilisateur, et surtout pour reposer la question plus tard.
/// Aucune trace ici : la sonde périodique passe aussi par là, et
/// journaliserait la même absence toutes les 3 secondes.
fn pick_device(
    host: &cpal::Host,
    name: Option<&str>,
    input: bool,
) -> (Option<cpal::Device>, bool) {
    if let Some(name) = name {
        if let Some(d) = find_by_name(host, name, input) {
            return (Some(d), false);
        }
        let fallback =
            if input { host.default_input_device() } else { host.default_output_device() };
        return (fallback, true);
    }
    let d = if input { host.default_input_device() } else { host.default_output_device() };
    (d, false)
}

/// Le mode exclusif est-il autorisé sur le périphérique par défaut ?
///
/// `None` = on n'a pas pu le lire, et c'est un résultat comme un autre : la
/// valeur est absente tant que personne n'a touché au réglage, et son format
/// n'est garanti par aucune documentation. **Mieux vaut ne rien dire que dire
/// faux** — le docteur conseille, et un conseil fondé sur une lecture
/// hasardeuse ferait perdre du temps.
///
/// Lecture seule, et rien d'autre. Écrire ici demanderait des droits
/// d'administrateur, toucherait une configuration qui ne nous appartient pas,
/// et casserait en silence les logiciels qui dépendent du mode exclusif — une
/// station audionumérique, un pilote ASIO.
#[cfg(windows)]
fn exclusif_autorise(input: bool) -> Option<bool> {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegGetValueW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_DWORD,
    };
    use windows::Win32::System::Registry::RegOpenKeyExW;

    /// Windows range le réglage des cases « mode exclusif » sous l'entrée du
    /// périphérique, dans une valeur dont le nom est un identifiant de
    /// propriété. Le bit 0 porte « autoriser les applications à prendre le
    /// contrôle exclusif », le bit 1 « leur donner la priorité ».
    const PROPRIETE: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},3";

    // L'identifiant du périphérique courant nous vient du moteur natif : sans
    // lui on ne saurait pas quelle sous-clé lire, et parcourir toutes les
    // entrées rendrait un verdict sur un périphérique dont on ne se sert pas.
    let id = wasapi::default_endpoint_id(input)?;
    let flux = if input { "Capture" } else { "Render" };
    let chemin = wide(&format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\{flux}\{id}\Properties"
    ));
    let propriete = wide(PROPRIETE);

    // SAFETY: chemins et noms sont des chaînes larges terminées par un zéro,
    // construites juste au-dessus ; la clé ouverte est refermée sur tous les
    // chemins de sortie.
    unsafe {
        let mut cle = HKEY::default();
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            windows::core::PCWSTR(chemin.as_ptr()),
            None,
            KEY_READ,
            &mut cle,
        )
        .ok()
        .ok()?;

        let mut valeur: u32 = 0;
        let mut taille = std::mem::size_of::<u32>() as u32;
        let lu = RegGetValueW(
            cle,
            None,
            windows::core::PCWSTR(propriete.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut valeur as *mut u32 as *mut _),
            Some(&mut taille),
        );
        let _ = RegCloseKey(cle);
        lu.ok().ok()?;
        Some(valeur & 1 != 0)
    }
}

/// Une chaîne large terminée par un zéro, comme les fonctions Win32 les
/// attendent.
#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Le réglage Windows « Lorsque Windows détecte une activité de
/// communication » (Panneau son → onglet Communications), tel que
/// l'utilisateur l'a laissé : 0 = couper les autres sons, 1 = réduire de
/// 80 %, 2 = réduire de 50 %, 3 = ne rien faire. `None` = jamais réglé —
/// Windows applique alors « réduire de 80 % ». C'est LE réglage qui baisse
/// le volume des jeux quand le micro passe en catégorie communications.
/// Lecture seule, comme tout ce que consulte le docteur.
#[cfg(windows)]
fn attenuation_communications() -> Option<u32> {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    let chemin = wide(r"Software\Microsoft\Multimedia\Audio");
    let valeur_nom = wide("UserDuckingPreference");
    // SAFETY: chemins et noms sont des chaînes larges terminées par un zéro,
    // construites juste au-dessus ; RegGetValueW avec sous-chemin n'ouvre
    // aucune clé à refermer.
    unsafe {
        let mut valeur: u32 = 0;
        let mut taille = std::mem::size_of::<u32>() as u32;
        let lu = RegGetValueW(
            HKEY_CURRENT_USER,
            windows::core::PCWSTR(chemin.as_ptr()),
            windows::core::PCWSTR(valeur_nom.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut valeur as *mut u32 as *mut _),
            Some(&mut taille),
        );
        lu.ok().ok()?;
        Some(valeur)
    }
}

#[cfg(not(windows))]
fn attenuation_communications() -> Option<u32> {
    // L'atténuation « communications » est une notion Windows.
    None
}

/// Le nom du périphérique par défaut de Windows — celui que prend « défaut
/// système ».
#[cfg(windows)]
fn peripherique_par_defaut(input: bool) -> Option<String> {
    wasapi::default_endpoint_name(input)
}

#[cfg(not(windows))]
fn peripherique_par_defaut(_input: bool) -> Option<String> {
    None
}

/// Les deux défauts de Windows quand ils diffèrent : (celui que suit
/// ki-chat, celui que suit Discord). Voir `wasapi::defauts_divergents`.
#[cfg(windows)]
fn defauts_divergents(input: bool) -> Option<(String, String)> {
    wasapi::defauts_divergents(input)
}

#[cfg(not(windows))]
fn defauts_divergents(_input: bool) -> Option<(String, String)> {
    // Le rôle « communication » est une notion Windows : un seul défaut
    // ailleurs.
    None
}

#[cfg(not(windows))]
fn exclusif_autorise(_input: bool) -> Option<bool> {
    // Le mode exclusif est une notion propre à WASAPI : ailleurs, la question
    // ne se pose pas.
    None
}

/// Nonce XChaCha20 (24 octets) dérivé de l'émetteur et du compteur de paquet.
/// Unique par clé : les user_id sont uniques et le compteur ne se répète pas.
fn nonce_for(user_id: u64, counter: u64) -> XNonce {
    let mut n = [0u8; 24];
    n[..8].copy_from_slice(&user_id.to_le_bytes());
    n[8..16].copy_from_slice(&counter.to_le_bytes());
    XNonce::from(n)
}

#[derive(Debug, Default, Clone)]
pub struct VoiceStats {
    pub packets_sent: u64,
    pub packets_received: u64,
    pub packets_lost: u64,
    /// Trames perdues reconstruites grâce au FEC.
    pub packets_recovered: u64,
    /// Paquets dont le déchiffrement a échoué (corruption ou intrusion).
    pub packets_rejected: u64,
    pub active_senders: usize,
    /// Niveau crête du micro sur le dernier bloc capturé (0.0 = silence).
    pub mic_peak: f32,
    /// Probabilité de parole du réseau de neurones (0 si désactivé).
    pub vad_prob: f32,
    /// La décision d'émission est ouverte : une prise de parole proche est
    /// en cours ou dans son maintien. C'est ce qui ouvre réellement le micro
    /// en mode « à la voix » — pas la jauge de probabilité seule.
    pub vad_ouvert: bool,
    /// La crête de la trame au point où le seuil d'amplitude la juge : après
    /// débruitage et égaliseur, **avant** le gain automatique.
    pub niveau_decision: f32,
    /// Où en est le réseau Silero (`SILERO_*`).
    pub silero_etat: u8,
    /// La proximité : niveau brut de la dernière trame (dBFS efficace), la
    /// référence apprise de sa voix et le seuil d'ouverture s'il y en a, le
    /// verdict, l'état de l'apprentissage (`proximite::Etat`, rangé en code :
    /// 0 écoute, 1 apprentissage, 2 ancrée), et le gain de l'expanseur.
    pub prox_niveau_db: f32,
    pub prox_reference_db: Option<f32>,
    pub prox_seuil_db: Option<f32>,
    pub prox_proche: bool,
    pub prox_etat: u8,
    pub prox_gain: f32,
    /// L'ancre que l'apprentissage vient de poser tout seul : à ranger par
    /// l'application pour ce micro, puis à lui rendre dans les réglages.
    pub prox_ancre_apprise: Option<f32>,
    /// Échantillons de voix distante réellement mixés vers la sortie.
    pub samples_played: u64,
    /// Pire gigue réseau mesurée parmi les locuteurs actifs, en ms.
    pub worst_jitter_ms: f32,
    /// Trames incomplètes parties vers la carte son depuis le démarrage du
    /// moteur : chacune est un trou audible dans la voix d'un locuteur, dont
    /// les paquets sont arrivés trop tard alors qu'il parlait encore — les
    /// fins de phrase n'en sont pas (voir `jitter::Playout`). Zéro est la
    /// seule bonne valeur ; c'est la cible chiffrée de P4.
    pub underruns: u64,
    /// Réveils du fil de rendu natif qui ont trouvé la carte son à court
    /// pendant qu'elle jouait : le craquement vient de la machine, pas du
    /// réseau. Toujours 0 sur le moteur de secours, qui ne le mesure pas.
    pub sortie_a_sec: u64,
    /// Trames où le micro arrivait déjà écrêté, avant tout traitement : le
    /// niveau du micro (Windows, casque) est trop haut, et aucun réglage de
    /// ki-chat ne rend ce que la carte son a coupé.
    pub saturations: u64,
    /// Le micro a saturé dans les deux dernières secondes (l'interface
    /// l'affiche à côté du vumètre).
    pub micro_sature: bool,
    /// Crête du micro **brut**, tel que la carte son le livre, sur la
    /// dernière trame : avant le gain, le débruitage et le gain automatique.
    /// C'est la marge restante avant la saturation — ce que règlent les gains
    /// de la carte son (page Casque).
    pub crete_brute: f32,
    /// Le micro pour les jeux tourne : la sortie vers le câble virtuel est
    /// ouverte et réclame la voix.
    pub micro_jeux_actif: bool,
    /// Les aiguilles de la chaîne studio, sur la dernière trame : le gain de
    /// la porte (1 : ouverte), la réduction du de-esser et celle du
    /// compresseur, en dB (0 : rien, négatif : réduit).
    pub porte_gain: f32,
    /// La porte est ouverte ou dans son maintien (l'état du détecteur : le
    /// gain seul ne le dit pas quand la profondeur est douce).
    pub porte_ouverte: bool,
    pub reduction_deesser_db: f32,
    pub reduction_compresseur_db: f32,
}

#[derive(Default)]
struct Counters {
    sent: AtomicU64,
    received: AtomicU64,
    lost: AtomicU64,
    recovered: AtomicU64,
    rejected: AtomicU64,
    mic_peak_bits: std::sync::atomic::AtomicU32,
    vad_prob_bits: std::sync::atomic::AtomicU32,
    /// La décision d'émission (voir `VoiceStats::vad_ouvert`) et la crête
    /// qu'elle juge en mode seuil (bits f32).
    vad_ouvert: AtomicBool,
    niveau_decision_bits: std::sync::atomic::AtomicU32,
    silero_etat: std::sync::atomic::AtomicU8,
    /// La proximité (voir `VoiceStats::prox_*`). Les dB sont des bits f32 ;
    /// une référence ou une ancre absente est un NaN.
    prox_niveau_bits: std::sync::atomic::AtomicU32,
    prox_reference_bits: std::sync::atomic::AtomicU32,
    prox_seuil_bits: std::sync::atomic::AtomicU32,
    prox_proche: AtomicBool,
    prox_etat: std::sync::atomic::AtomicU8,
    prox_gain_bits: std::sync::atomic::AtomicU32,
    prox_ancre_bits: std::sync::atomic::AtomicU32,
    played: AtomicU64,
    /// Trames incomplètes parties vers la carte son : la sortie a réclamé
    /// des échantillons qu'aucun tampon de lecture n'avait, en pleine parole.
    /// C'est la mesure du trou dans la voix, ramassée par le rappel de sortie.
    underruns: AtomicU64,
    /// La carte son trouvée à court par le fil de rendu natif (voir
    /// `VoiceStats::sortie_a_sec`). Partagé avec ce fil, d'où l'`Arc`.
    sortie_a_sec: Arc<AtomicU64>,
    /// Trames arrivées écrêtées du micro (voir `VoiceStats::saturations`).
    saturations: AtomicU64,
    /// Quand, en ms depuis `Shared::depart`, le micro a saturé pour la
    /// dernière fois (0 : jamais).
    derniere_saturation_ms: AtomicU64,
    /// Crête brute de la dernière trame (bits f32, voir
    /// `VoiceStats::crete_brute`).
    crete_brute_bits: std::sync::atomic::AtomicU32,
    /// La plus haute crête brute depuis la dernière lecture de
    /// `VoiceEngine::crete_brute_max` — le calibrage des gains ne doit rater
    /// aucune trame, même quand l'interface ne dessine pas à 50 images/s.
    /// Une crête est positive : l'ordre de ses bits est celui des valeurs, et
    /// `fetch_max` sur les bits suffit.
    crete_brute_max_bits: std::sync::atomic::AtomicU32,
    /// Les aiguilles de la chaîne studio (bits f32, voir `VoiceStats`).
    porte_gain_bits: std::sync::atomic::AtomicU32,
    porte_ouverte: AtomicBool,
    deesser_bits: std::sync::atomic::AtomicU32,
    compresseur_bits: std::sync::atomic::AtomicU32,
    /// Le moteur qui tient **réellement** le micro, d'après la dernière
    /// tentative d'ouverture (`docteur::Moteur`, rangé en code).
    ///
    /// Distinct du réglage `native_audio`, qui dit ce qu'on a demandé : toute
    /// erreur d'ouverture fait retomber sur cpal, silencieusement et par
    /// conception. Le docteur doit rapporter ce qui tourne, pas ce qu'on
    /// espérait — et « pas encore essayé » n'est pas « secours ».
    input_engine: std::sync::atomic::AtomicU8,
    /// Ouvertures du micro qui n'ont livré **aucun** bloc.
    ///
    /// La signature du micro affamé : le flux s'ouvre sans erreur, mais rien
    /// n'en sort — l'appareil est éteint derrière un récepteur resté branché,
    /// ou un autre logiciel tient la voie de capture. La boucle de capture
    /// s'en sert pour proposer la catégorie communications ; le docteur
    /// audio pour le dire.
    starved_opens: AtomicU64,
    /// Le micro tourne en catégorie « communications » (réglage, ou escalade
    /// anti-famine). Aux yeux de Windows c'est un appel permanent : son
    /// réglage « activité de communication » baisse alors les autres sons —
    /// LA cause du « volume du jeu qui chute » que le docteur doit nommer.
    comms_capture: AtomicBool,
}

use std::sync::atomic::{AtomicI32, AtomicU32};

/// Plafond de la file du soundboard, en échantillons (30 s) : un son en
/// est un, pas un morceau.
const SOUNDBOARD_CAP: usize = SAMPLE_RATE as usize * 30;

/// Atomic pour un f32 (stocké en bits).
fn store_f32(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed);
}
fn load_f32(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}

struct Shared {
    cipher: XChaCha20Poly1305,
    /// Micro « armé » par l'application (mute/PTT/mode).
    transmitting: AtomicBool,
    /// Émission réellement en cours (armé ET seuil vocal franchi).
    sending: AtomicBool,
    /// Mode de suppression de bruit (NOISE_*).
    noise_mode: std::sync::atomic::AtomicU8,
    shutdown: AtomicBool,
    /// Gain d'entrée micro (bits f32).
    input_gain: AtomicU32,
    /// Volume de sortie global (bits f32).
    output_gain: AtomicU32,
    /// Seuil d'activation vocale (bits f32, 0.0 = désactivé).
    vad_threshold: AtomicU32,
    /// Gain automatique actif.
    agc: AtomicBool,
    /// Niveau crête cible de l'AGC (bits f32).
    agc_target: AtomicU32,
    /// Porte de bruit (bits f32, 0.0 = désactivée).
    gate_threshold: AtomicU32,
    /// Compression à l'émission (`dynamique::COMPRESSION_*`).
    compression: std::sync::atomic::AtomicU8,
    /// Un compresseur par personne entendue (sauf le bot musique).
    adoucir_cris: AtomicBool,
    voix_egales: AtomicBool,
    /// L'origine des horodatages du moteur (dernière saturation du micro).
    depart: Instant,
    /// Maintien VAD en ms.
    vad_hangover_ms: AtomicU32,
    vad_neural: AtomicBool,
    vad_sens: AtomicU32,
    vad_garde: AtomicBool,
    /// La proximité : ses réglages et leur génération (relus par la capture
    /// quand elle bouge).
    proximite: Mutex<proximite::ReglagesProximite>,
    proximite_gen: AtomicU64,
    /// Les derniers (niveau brut dBFS, probabilité de parole), 5 s : de quoi
    /// étalonner « ma voix » et « la voix d'à côté » depuis l'interface.
    prox_recents: Mutex<std::collections::VecDeque<(f32, f32)>>,
    /// L'interface regarde la jauge de parole (réglages ouverts, essai) : la
    /// décision tourne alors même micro désarmé — sans rien émettre.
    decision_demandee: AtomicBool,
    /// Tampon de gigue imposé en trames (0 = adaptatif).
    jitter_override: std::sync::atomic::AtomicUsize,
    /// Débit Opus demandé (appliqué à chaud par le thread de capture).
    bitrate: AtomicI32,
    /// Durée de redondance neuronale DRED demandée (0 = désactivé),
    /// dans les unités du CTL opus. Appliquée à chaud.
    dred: AtomicI32,
    /// Retour local du micro (« s'écouter ») actif.
    loopback: AtomicBool,
    /// Échantillons locaux à mixer dans la sortie (test micro / son de test).
    loopback_buf: Mutex<std::collections::VecDeque<f32>>,
    /// « Enregistrer et réécouter » : les deux versions de l'essai.
    essai: Mutex<Essai>,
    /// Enregistrement d'essai en cours — lu à chaque trame sans verrou.
    essai_actif: AtomicBool,
    /// Retour de sa voix dans le casque (« sidetone »), et son volume (bits
    /// f32). Rien à voir avec « M'écouter » : pas de codec, pas de trame
    /// d'avance, le micro brut au plus court — pour s'entendre parler sous un
    /// casque fermé, pas pour juger ce que les autres entendent.
    retour_voix: AtomicBool,
    retour_voix_gain: AtomicU32,
    /// Le micro brut en attente du rappel de sortie, à 48 kHz. Déposé par
    /// blocs de capture (~10 ms), tiré par blocs de rendu : quelques
    /// millisecondes d'encours, jamais plus (voir `output_writer`).
    retour_voix_buf: Mutex<std::collections::VecDeque<f32>>,
    /// Le retour est nourri par trames de 20 ms (la voix changée, ou un micro
    /// rééchantillonné) plutôt que par blocs de capture : la sortie prend
    /// alors deux trames d'avance, sans quoi elle tomberait à sec entre deux.
    retour_par_trames: AtomicBool,
    /// L'égaliseur des voix reçues (gains en dB) et sa génération : le
    /// rappel de sortie ne reprend le verrou que quand elle a bougé.
    egaliseur: Mutex<Vec<egaliseur::Bande>>,
    egaliseur_gen: AtomicU64,
    /// L'égaliseur de sa propre voix, et sa génération (même principe, côté
    /// capture).
    egaliseur_micro: Mutex<Vec<egaliseur::Bande>>,
    egaliseur_micro_gen: AtomicU64,
    /// Le changeur de voix, sa génération, et où part la voix changée.
    changeur: Mutex<Option<changeur::ReglagesChangeur>>,
    changeur_gen: AtomicU64,
    /// La voix IA choisie : même génération que le changeur.
    voix_ia: Mutex<Option<changeur::VoixIa>>,
    /// La part du temps réel qu'elle prend, et si elle a été lâchée parce
    /// que l'ordinateur ne suivait plus.
    voix_ia_charge: AtomicU32,
    voix_ia_lachee: AtomicBool,
    changeur_vers: std::sync::atomic::AtomicU8,
    /// La chaîne studio de sa voix, et sa génération (relue par la capture
    /// quand elle bouge).
    studio: Mutex<dynamique::ReglagesStudio>,
    studio_gen: AtomicU64,
    /// De quoi dessiner le spectre de la page Casque : les derniers
    /// échantillons de la source choisie (`ANALYSE_*`), déposés seulement
    /// quand l'interface les regarde.
    analyse: Mutex<std::collections::VecDeque<f32>>,
    analyse_source: std::sync::atomic::AtomicU8,
    /// Le micro pour les jeux : la voix traitée en attente du câble virtuel
    /// (48 kHz mono), et le drapeau posé tant que sa sortie est ouverte —
    /// sans lectrice, la capture n'y dépose rien.
    micro_jeux_buf: Mutex<std::collections::VecDeque<f32>>,
    micro_jeux_actif: AtomicBool,
    /// Effets sonores en attente de lecture. File séparée du loopback :
    /// celui-ci est vidé dès qu'on coupe le retour local, et le fil de
    /// capture le rogne à 250 ms tant qu'il est actif — une notification
    /// d'une seconde y serait tronquée ou effacée.
    effects_buf: Mutex<std::collections::VecDeque<f32>>,
    /// Volume des effets sonores (bits f32), indépendant des voix.
    effects_gain: AtomicU32,
    /// Les sons du soundboard en attente de **départ** : mixés à la voix
    /// dans ce qui part sur le réseau — ou envoyés seuls si le micro est
    /// fermé —, et joués ici par la file des effets. Déjà au bon volume.
    soundboard_buf: Mutex<std::collections::VecDeque<f32>>,
    /// Le périphérique d'entrée a disparu et l'on tente de le rouvrir.
    /// Débrancher un micro USB, ou un casque sans fil qui s'endort, coupe le
    /// flux cpal sans que rien ne le relance : ces drapeaux permettent de le
    /// dire à l'utilisateur au lieu de le laisser parler dans le vide.
    /// Génération de réinitialisation audio : quand elle change, les boucles
    /// capture et lecture ferment et rouvrent leur périphérique — l'effet
    /// d'un débranchement/rebranchement, sans toucher au câble.
    audio_reset: std::sync::atomic::AtomicU64,
    /// Annulation d'écho active (réglage, à chaud).
    aec: AtomicBool,
    /// Le signal « lointain » de l'annulateur d'écho : ce que la sortie
    /// vient de jouer, en attente d'être soustrait de la capture. Déposé par
    /// le fournisseur d'échantillons de la sortie, consommé trame à trame
    /// par le fil de capture — même famille que `loopback_buf`, mêmes
    /// précautions (verrou bref, encours borné).
    aec_far: Mutex<std::collections::VecDeque<f32>>,
    /// Le son du jeu d'un stream que l'on regarde : mono 48 kHz déposé par
    /// le lecteur (fil du spectateur), mixé par le rappel de sortie comme
    /// les effets — avant le volume général et le limiteur, et dans le
    /// signal « lointain » de l'annulateur d'écho.
    aux_buf: Mutex<std::collections::VecDeque<f32>>,
    /// Son volume (bits f32), réglé par le spectateur.
    aux_gain: AtomicU32,
    /// Le son d'une vidéo lue dans ki-chat : mixé comme les effets, quand
    /// l'application nous désigne consommateur (voir `medias.rs`).
    medias: std::sync::Arc<medias::File>,
    /// Les robinets de l'enregistreur de clips : le micro traité (ce qui
    /// partirait sur le réseau, armé ou non) et le mélange des copains.
    robinet_micro: Mutex<Option<Robinet>>,
    robinet_copains: Mutex<Option<Robinet>>,
    /// La touche push-to-talk, quand le mode l'exige (voir `brancher_ptt`).
    ptt: Mutex<Option<SourcePtt>>,
    /// Micro affamé : la bascule en catégorie « communications » est
    /// **proposée** à l'utilisateur, jamais imposée — c'est elle qui peut
    /// faire baisser le volume de ses autres sons, à lui de choisir.
    comms_proposed: AtomicBool,
    /// Sa réponse : 0 = en attente, 1 = acceptée, 2 = refusée (et l'on
    /// n'insiste plus de la session — il règle son casque lui-même).
    comms_decision: std::sync::atomic::AtomicU8,
    input_lost: AtomicBool,
    /// On capte, mais sur un périphérique de repli : celui qui est réglé n'a
    /// pas été trouvé. C'est un état distinct de la perte — le son passe.
    input_fallback: AtomicBool,
    /// Idem pour la sortie.
    output_lost: AtomicBool,
    /// Idem pour la sortie.
    output_fallback: AtomicBool,
    /// Les périphériques réglés pour ce moteur (`None` = défaut système).
    /// Fixes : changer de périphérique redémarre le moteur.
    input_choice: Option<String>,
    output_choice: Option<String>,
    /// Le micro réellement ouvert à la dernière ouverture réussie, et s'il
    /// l'a été comme défaut de Windows (défaut système, ou repli). C'est lui
    /// qu'on nomme quand il ne livre rien : « ton micro ne capte rien » ne
    /// dit pas qu'il s'agit d'une manette que Windows a prise par défaut.
    input_device: Mutex<Option<(String, bool)>>,
    /// État de décodage par locuteur : fil réseau, et lectures d'information
    /// depuis l'interface. **Jamais** le rappel de sortie.
    receivers: Mutex<HashMap<u64, Receiver>>,
    /// Tampons de lecture par locuteur, tenus à part de `receivers`.
    ///
    /// C'est la carte que consulte le rappel de sortie, et lui seul la partage
    /// avec le fil réseau — qui n'y dépose que des échantillons déjà décodés.
    /// Les faire cohabiter dans `receivers` mettait le décodage (masquage de
    /// perte neuronal, reconstruction DRED) sur le chemin du fil temps réel.
    playouts: Mutex<HashMap<u64, Arc<Mutex<crate::jitter::Playout>>>>,
    /// user_id -> gain de mixage (1.0 = 100 %). Absent = 1.0.
    volumes: Mutex<HashMap<u64, f32>>,
    counters: Counters,
}

pub struct VoiceEngine {
    shared: Arc<Shared>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl VoiceEngine {
    /// Démarre le moteur. `send` émet un datagramme voix (sans bloquer),
    /// `incoming` reçoit les datagrammes voix entrants — le transport
    /// (QUIC) vit ailleurs, le moteur n'en sait rien.
    pub fn start(
        cfg: VoiceConfig,
        send: DatagramSend,
        incoming: std::sync::mpsc::Receiver<bytes::Bytes>,
    ) -> anyhow::Result<Self> {
        let shared = Arc::new(Shared {
            cipher: XChaCha20Poly1305::new(&cfg.key.into()),
            transmitting: AtomicBool::new(false),
            sending: AtomicBool::new(false),
            noise_mode: std::sync::atomic::AtomicU8::new(cfg.noise_mode),
            shutdown: AtomicBool::new(false),
            input_gain: AtomicU32::new(cfg.input_gain.to_bits()),
            output_gain: AtomicU32::new(cfg.output_gain.to_bits()),
            vad_threshold: AtomicU32::new(cfg.vad_threshold.to_bits()),
            agc: AtomicBool::new(cfg.agc),
            agc_target: AtomicU32::new(cfg.agc_target.to_bits()),
            gate_threshold: AtomicU32::new(cfg.gate_threshold.to_bits()),
            compression: std::sync::atomic::AtomicU8::new(cfg.compression),
            adoucir_cris: AtomicBool::new(cfg.adoucir_cris),
            voix_egales: AtomicBool::new(cfg.voix_egales),
            depart: Instant::now(),
            vad_hangover_ms: AtomicU32::new(cfg.vad_hangover_ms.clamp(50, 2000)),
            vad_neural: AtomicBool::new(cfg.vad_neural),
            vad_garde: AtomicBool::new(cfg.vad_garde),
            vad_sens: AtomicU32::new(cfg.vad_sensitivity.clamp(0.1, 0.95).to_bits()),
            proximite: Mutex::new(cfg.proximite.bornes()),
            proximite_gen: AtomicU64::new(1),
            prox_recents: Mutex::new(std::collections::VecDeque::with_capacity(PROX_RECENTS_MAX)),
            decision_demandee: AtomicBool::new(false),
            jitter_override: std::sync::atomic::AtomicUsize::new(cfg.jitter_frames),
            bitrate: AtomicI32::new(cfg.bitrate),
            dred: AtomicI32::new(0),
            loopback: AtomicBool::new(false),
            loopback_buf: Mutex::new(std::collections::VecDeque::new()),
            essai: Mutex::new(Essai::default()),
            essai_actif: AtomicBool::new(false),
            retour_voix: AtomicBool::new(cfg.retour_voix),
            retour_voix_gain: AtomicU32::new(cfg.retour_voix_gain.clamp(0.0, 2.0).to_bits()),
            retour_voix_buf: Mutex::new(std::collections::VecDeque::new()),
            retour_par_trames: AtomicBool::new(false),
            egaliseur: Mutex::new(cfg.egaliseur.clone()),
            egaliseur_gen: AtomicU64::new(1),
            egaliseur_micro: Mutex::new(cfg.egaliseur_micro.clone()),
            egaliseur_micro_gen: AtomicU64::new(1),
            changeur: Mutex::new(cfg.changeur),
            changeur_gen: AtomicU64::new(1),
            voix_ia: Mutex::new(cfg.voix_ia.clone()),
            voix_ia_charge: AtomicU32::new(0),
            voix_ia_lachee: AtomicBool::new(false),
            changeur_vers: std::sync::atomic::AtomicU8::new(cfg.changeur_vers),
            studio: Mutex::new(cfg.studio),
            studio_gen: AtomicU64::new(1),
            analyse: Mutex::new(std::collections::VecDeque::new()),
            analyse_source: std::sync::atomic::AtomicU8::new(ANALYSE_AUCUNE),
            micro_jeux_buf: Mutex::new(std::collections::VecDeque::new()),
            micro_jeux_actif: AtomicBool::new(false),
            effects_buf: Mutex::new(std::collections::VecDeque::new()),
            effects_gain: AtomicU32::new(1.0f32.to_bits()),
            soundboard_buf: Mutex::new(std::collections::VecDeque::new()),
            audio_reset: std::sync::atomic::AtomicU64::new(0),
            aec: AtomicBool::new(cfg.aec),
            aec_far: Mutex::new(std::collections::VecDeque::new()),
            aux_buf: Mutex::new(std::collections::VecDeque::new()),
            aux_gain: AtomicU32::new(1.0f32.to_bits()),
            medias: cfg.medias.clone().unwrap_or_default(),
            robinet_micro: Mutex::new(None),
            robinet_copains: Mutex::new(None),
            ptt: Mutex::new(None),
            comms_proposed: AtomicBool::new(false),
            comms_decision: std::sync::atomic::AtomicU8::new(0),
            input_lost: AtomicBool::new(false),
            input_fallback: AtomicBool::new(false),
            output_lost: AtomicBool::new(false),
            output_fallback: AtomicBool::new(false),
            input_choice: cfg.input_device.clone(),
            output_choice: cfg.output_device.clone(),
            input_device: Mutex::new(None),
            receivers: Mutex::new(HashMap::new()),
            playouts: Mutex::new(HashMap::new()),
            volumes: Mutex::new(cfg.volumes.clone()),
            counters: Counters::default(),
        });

        // Le ki-chat de test (`coupe`) : le moteur reçoit et compte les
        // paquets, mais rien de ce qui suit n'approche la carte son.
        let sans_carte = coupe::est_coupee();
        journal(if sans_carte { "moteur vocal démarré sans carte son".into() } else { "moteur vocal démarré".into() });
        let mut threads = Vec::new();

        // --- Réception réseau (datagrammes remontés par le transport) ---
        {
            let sh = shared.clone();
            threads.push(std::thread::spawn(move || recv_loop(sh, incoming)));
        }

        // --- Émission : micro réel ou sinusoïde de test ---
        {
            let sh = shared.clone();
            let user_id = cfg.user_id;
            let bitrate = cfg.bitrate;
            let input_device = cfg.input_device.clone();
            let native = cfg.native_audio;
            let raw = cfg.raw_mic;
            let comms = cfg.comms_mic;
            let send = send.clone();
            if cfg.tone {
                threads.push(std::thread::spawn(move || tone_loop(sh, user_id, bitrate, send)));
            } else if !sans_carte {
                threads.push(std::thread::spawn(move || {
                    if let Err(e) =
                        capture_loop(sh, user_id, bitrate, input_device, native, raw, comms, send)
                    {
                        tracing::error!("capture micro : {e:#}");
                    }
                }));
            }
        }

        // --- Lecture ---
        if !cfg.no_playback && !sans_carte {
            let sh = shared.clone();
            let output_device = cfg.output_device.clone();
            let native = cfg.native_audio;
            let robust = cfg.robust_output;
            threads.push(std::thread::spawn(move || {
                if let Err(e) = playback_loop(sh, output_device, native, robust) {
                    tracing::error!("sortie audio : {e:#}");
                }
            }));
        }

        // --- Micro pour les jeux : la voix traitée vers un câble virtuel ---
        if let Some(cable) = cfg.micro_jeux.clone().filter(|_| !sans_carte) {
            let sh = shared.clone();
            let native = cfg.native_audio;
            threads.push(std::thread::spawn(move || boucle_micro_jeux(sh, cable, native)));
        }

        Ok(Self { shared, threads })
    }

    /// Le son du jeu d'un stream que l'on regarde : du mono 48 kHz, mixé
    /// dans la sortie au fil de l'eau. L'avance est bornée à 300 ms : les
    /// horloges audio des deux machines ne battent pas exactement pareil,
    /// et sans borne le retard grandirait sans fin — les échantillons les
    /// plus vieux sautent, personne ne l'entend.
    ///
    /// `pcm` est **stéréo entrelacé** (gauche, droite) : le son du jeu
    /// arrive en stéréo et ressort en stéréo — la voix, elle, reste au
    /// milieu.
    pub fn aux_push(&self, pcm: &[f32]) {
        // 300 ms de trames stéréo.
        const AVANCE_MAX: usize = (SAMPLE_RATE as usize) * 3 / 10 * 2;
        let mut aux = self.shared.aux_buf.lock().unwrap();
        aux.extend(pcm.iter().copied());
        let trop = aux.len().saturating_sub(AVANCE_MAX);
        // Toujours par paires : jamais une gauche orpheline.
        let trop = trop - trop % 2;
        if trop > 0 {
            aux.drain(..trop);
        }
    }

    /// Saute `trames` trames du son du jeu en attente, les plus anciennes :
    /// un retard à rattraper. Le raccord est fondu sur 5 ms — sans quoi il
    /// claque.
    pub(crate) fn aux_sauter(&self, trames: usize) {
        jeu::sauter(&mut self.shared.aux_buf.lock().unwrap(), trames);
    }

    /// Échantillons de son du jeu en attente de lecture : c'est l'avance du
    /// son sur la sortie, ce dont le spectateur retarde l'image pour que
    /// les deux tombent ensemble.
    pub fn aux_pending(&self) -> usize {
        // En trames : la file est stéréo entrelacée.
        self.shared.aux_buf.lock().unwrap().len() / 2
    }

    /// Volume du son du jeu reçu (1.0 = 100 %).
    pub fn set_aux_gain(&self, gain: f32) {
        self.shared.aux_gain.store(gain.to_bits(), Ordering::Relaxed);
    }

    /// Plus de stream à écouter : ce qui restait à jouer est jeté.
    pub fn aux_clear(&self) {
        self.shared.aux_buf.lock().unwrap().clear();
    }

    /// Branche (ou débranche) le robinet du micro traité : chaque trame de
    /// 20 ms lui est remise, que l'on émette ou non.
    pub fn brancher_micro(&self, robinet: Option<Robinet>) {
        *self.shared.robinet_micro.lock().unwrap() = robinet;
    }

    /// Branche (ou débranche) le robinet des copains : leur mélange, avant
    /// les effets, le son du jeu et le volume général.
    pub fn brancher_copains(&self, robinet: Option<Robinet>) {
        *self.shared.robinet_copains.lock().unwrap() = robinet;
    }

    /// Active/coupe l'émission micro. Avec une touche push-to-talk branchée,
    /// il faut en plus qu'elle soit tenue.
    pub fn set_transmit(&self, on: bool) {
        self.shared.transmitting.store(on, Ordering::Relaxed);
    }

    /// Branche (ou débranche) la touche push-to-talk. Le fil du micro la lit
    /// à chaque trame : la prise de parole ne dépend plus du réveil de
    /// l'interface, qu'eframe espace d'au moins 100 ms quand la fenêtre est
    /// réduite — le début de chaque phrase y passait.
    pub fn brancher_ptt(&self, source: Option<SourcePtt>) {
        *self.shared.ptt.lock().unwrap() = source;
    }

    /// Une touche push-to-talk est-elle branchée ?
    pub fn ptt_branche(&self) -> bool {
        self.shared.ptt.lock().unwrap().is_some()
    }

    /// Change le mode de suppression de bruit (NOISE_*), à chaud.
    pub fn set_noise_mode(&self, mode: u8) {
        self.shared.noise_mode.store(mode, Ordering::Relaxed);
    }

    /// Niveau crête cible de l'AGC, à chaud.
    pub fn set_agc_target(&self, target: f32) {
        store_f32(&self.shared.agc_target, target.clamp(0.05, 0.8));
    }

    /// Porte de bruit (0.0 = désactivée), à chaud.
    pub fn set_gate_threshold(&self, threshold: f32) {
        store_f32(&self.shared.gate_threshold, threshold.clamp(0.0, 0.5));
    }

    /// Compression de sa voix (`dynamique::COMPRESSION_*`), à chaud.
    pub fn set_compression(&self, niveau: u8) {
        self.shared.compression.store(niveau.min(dynamique::COMPRESSION_PERSO), Ordering::Relaxed);
    }

    /// Le changeur de voix (`None` : coupé) et où part la voix changée, à
    /// chaud.
    pub fn set_changeur(&self, reglages: Option<changeur::ReglagesChangeur>, vers: u8) {
        self.shared.changeur_vers.store(vers.min(changeur::VERS_KICHAT), Ordering::Relaxed);
        let mut actuels = self.shared.changeur.lock().unwrap();
        if *actuels != reglages {
            *actuels = reglages;
            self.shared.changeur_gen.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// La voix IA devant le changeur (`None` : aucune), à chaud. En choisir
    /// une redonne sa chance à l'ordinateur.
    pub fn set_voix_ia(&self, voix: Option<changeur::VoixIa>) {
        let mut actuelle = self.shared.voix_ia.lock().unwrap();
        if *actuelle != voix {
            *actuelle = voix;
            self.shared.voix_ia_lachee.store(false, Ordering::Relaxed);
            self.shared.changeur_gen.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// La part du temps réel que prend la voix IA (0 : elle ne sert pas), et
    /// si elle a été lâchée parce que l'ordinateur ne suivait plus.
    pub fn voix_ia_etat(&self) -> (f32, bool) {
        (load_f32(&self.shared.voix_ia_charge), self.shared.voix_ia_lachee.load(Ordering::Relaxed))
    }

    /// La chaîne studio de sa voix, à chaud.
    pub fn set_studio(&self, reglages: dynamique::ReglagesStudio) {
        let mut actuels = self.shared.studio.lock().unwrap();
        if *actuels != reglages {
            *actuels = reglages;
            self.shared.studio_gen.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Adoucir les cris des autres, à chaud.
    pub fn set_adoucir_cris(&self, on: bool) {
        self.shared.adoucir_cris.store(on, Ordering::Relaxed);
    }

    /// Mettre les voix des autres au même volume, à chaud.
    pub fn set_voix_egales(&self, on: bool) {
        self.shared.voix_egales.store(on, Ordering::Relaxed);
    }

    /// Le retour de sa voix dans le casque, et son volume, à chaud.
    pub fn set_retour_voix(&self, on: bool, gain: f32) {
        store_f32(&self.shared.retour_voix_gain, gain.clamp(0.0, 2.0));
        // À chaque bascule, un tampon vide : pas de reste d'avant au rallumage.
        if self.shared.retour_voix.swap(on, Ordering::Relaxed) != on {
            self.shared.retour_voix_buf.lock().unwrap().clear();
        }
    }

    /// L'égaliseur des voix reçues, à chaud.
    pub fn set_egaliseur(&self, bandes: &[egaliseur::Bande]) {
        let mut actuelles = self.shared.egaliseur.lock().unwrap();
        if actuelles.as_slice() != bandes {
            *actuelles = bandes.to_vec();
            self.shared.egaliseur_gen.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Ce que l'interface veut voir en spectre (`ANALYSE_*`) ; la file
    /// repart vide à chaque changement.
    pub fn set_analyse(&self, source: u8) {
        if self.shared.analyse_source.swap(source, Ordering::Relaxed) != source {
            self.shared.analyse.lock().unwrap().clear();
        }
    }

    /// Les `n` derniers échantillons de la source d'analyse (moins s'il n'y
    /// en a pas encore autant).
    pub fn analyse(&self, n: usize) -> Vec<f32> {
        let file = self.shared.analyse.lock().unwrap();
        file.iter().skip(file.len().saturating_sub(n)).copied().collect()
    }

    /// L'égaliseur de sa propre voix, à chaud.
    pub fn set_egaliseur_micro(&self, bandes: &[egaliseur::Bande]) {
        let mut actuelles = self.shared.egaliseur_micro.lock().unwrap();
        if actuelles.as_slice() != bandes {
            *actuelles = bandes.to_vec();
            self.shared.egaliseur_micro_gen.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// La plus haute crête du micro brut depuis le dernier appel, remise à
    /// zéro : le calibrage des gains de la carte son la relève à chaque image
    /// et garde le maximum, sans rater les trames tombées entre deux.
    pub fn crete_brute_max(&self) -> f32 {
        f32::from_bits(self.shared.counters.crete_brute_max_bits.swap(0, Ordering::Relaxed))
    }

    /// Maintien d'émission VAD en ms, à chaud.
    pub fn set_vad_hangover_ms(&self, ms: u32) {
        self.shared.vad_hangover_ms.store(ms.clamp(50, 2000), Ordering::Relaxed);
    }

    /// Activation vocale neuronale (Silero) ou par seuil d'amplitude.
    pub fn set_vad_neural(&self, on: bool) {
        self.shared.vad_neural.store(on, Ordering::Relaxed);
    }

    /// La garde de niveau du réseau (voir `VoiceConfig::vad_garde`), à chaud.
    pub fn set_vad_garde(&self, on: bool) {
        self.shared.vad_garde.store(on, Ordering::Relaxed);
    }

    /// La proximité (« ne garder que ma voix »), à chaud. Une ancre
    /// différente de la précédente remplace la référence apprise.
    pub fn set_proximite(&self, reglages: proximite::ReglagesProximite) {
        let reglages = reglages.bornes();
        let mut r = self.shared.proximite.lock().unwrap();
        if *r != reglages {
            *r = reglages;
            self.shared.proximite_gen.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Les réglages de proximité en vigueur.
    pub fn proximite(&self) -> proximite::ReglagesProximite {
        *self.shared.proximite.lock().unwrap()
    }

    /// Les cinq dernières secondes de (niveau brut dBFS, probabilité de
    /// parole), la plus ancienne d'abord : l'interface en tire le niveau de
    /// « ma voix » (parle 5 s) ou de « la voix d'à côté » (elle parle 5 s).
    pub fn proximite_recents(&self) -> Vec<(f32, f32)> {
        self.shared.prox_recents.lock().unwrap().iter().copied().collect()
    }

    /// L'interface regarde la jauge de parole : la décision d'émission (et
    /// Silero) tournent même micro désarmé, sans rien envoyer. À poser
    /// pendant que les réglages audio sont ouverts.
    pub fn set_decision_demandee(&self, on: bool) {
        self.shared.decision_demandee.store(on, Ordering::Relaxed);
    }

    /// Probabilité de parole qui ouvre le micro en mode neuronal.
    pub fn set_vad_sensitivity(&self, p: f32) {
        store_f32(&self.shared.vad_sens, p.clamp(0.1, 0.95));
    }

    /// Impose une taille de tampon de gigue en trames (0 = adaptatif), à chaud.
    pub fn set_jitter_frames(&self, frames: usize) {
        self.shared.jitter_override.store(frames, Ordering::Relaxed);
        let over = if frames == 0 { None } else { Some(frames) };
        let mut receivers = self.shared.receivers.lock().unwrap();
        for rx in receivers.values_mut() {
            rx.set_jitter_override(over);
        }
    }

    /// Règle le volume d'un émetteur (1.0 = 100 %), appliqué au mixage.
    pub fn set_user_volume(&self, user_id: u64, gain: f32) {
        let mut volumes = self.shared.volumes.lock().unwrap();
        if (gain - 1.0).abs() < 0.001 {
            volumes.remove(&user_id);
        } else {
            volumes.insert(user_id, gain.clamp(0.0, 4.0));
        }
    }

    /// Gain d'entrée micro (1.0 = 100 %), à chaud.
    pub fn set_input_gain(&self, gain: f32) {
        store_f32(&self.shared.input_gain, gain.clamp(0.0, 4.0));
    }

    /// Volume de sortie global (1.0 = 100 %), à chaud.
    pub fn set_output_gain(&self, gain: f32) {
        store_f32(&self.shared.output_gain, gain.clamp(0.0, 4.0));
    }

    /// Seuil d'activation vocale (0.0 = désactivé), à chaud.
    pub fn set_vad_threshold(&self, threshold: f32) {
        store_f32(&self.shared.vad_threshold, threshold.clamp(0.0, 1.0));
    }

    /// Débit Opus en bits/s, appliqué à chaud.
    pub fn set_bitrate(&self, bitrate: i32) {
        self.shared.bitrate.store(bitrate.clamp(8_000, 256_000), Ordering::Relaxed);
    }

    /// Redondance neuronale DRED : durée de passé re-transmis dans chaque
    /// paquet (unités du CTL opus, 0 = désactivé), à chaud.
    pub fn set_dred(&self, value: i32) {
        self.shared.dred.store(value.max(0), Ordering::Relaxed);
    }

    /// Active/coupe le retour local du micro (« s'écouter »).
    /// Ferme et rouvre le micro ET la sortie — l'effet d'un débranchement/
    /// rebranchement du casque, sans toucher au câble. Pour les pilotes
    /// (Razer & co) qui laissent un flux zombie après le passage d'un jeu.
    pub fn reset_audio_devices(&self) {
        self.shared.audio_reset.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_loopback(&self, on: bool) {
        // Rappelé à chaque réglage appliqué : sans changement, rien à faire —
        // surtout pas vider le tampon, qui rejoue peut-être un essai.
        if self.shared.loopback.swap(on, Ordering::Relaxed) == on {
            return;
        }
        // Le tampon est commun : « M'écouter » prend la place d'un essai.
        self.shared.essai.lock().unwrap().lecture = None;
        if !on {
            self.shared.loopback_buf.lock().unwrap().clear();
        }
    }

    /// Enregistre [`ESSAI_SECONDES`] de sa voix en deux versions à la fois
    /// — le micro tel que la carte le livre, et ce qui part vers les autres
    /// (toute la chaîne, puis un aller-retour par le codec) —, puis rejoue
    /// d'office la seconde. Privé comme « M'écouter » : rien ne part vers le
    /// salon pendant l'enregistrement.
    pub fn enregistrer_essai(&self) {
        static NUMEROS: AtomicU64 = AtomicU64::new(0);
        let numero = NUMEROS.fetch_add(1, Ordering::Relaxed) + 1;
        let egaliseur = self.shared.egaliseur_micro.lock().unwrap().clone();
        let gain_auto = self
            .shared
            .agc
            .load(Ordering::Relaxed)
            .then(|| load_f32(&self.shared.agc_target));
        self.shared.essai.lock().unwrap().commencer(numero, egaliseur, gain_auto);
        self.shared.loopback_buf.lock().unwrap().clear();
        self.shared.essai_actif.store(true, Ordering::Relaxed);
    }

    /// Le spectre des deux versions de l'essai, calculé une fois (quelques
    /// millisecondes) à la première demande. `None` tant qu'il n'y a pas
    /// d'essai complet.
    pub fn essai_analyse(&self) -> Option<AnalyseEssai> {
        let mut e = self.shared.essai.lock().unwrap();
        if self.shared.essai_actif.load(Ordering::Relaxed) || e.envoyee.len() < ESSAI_ECHANTILLONS {
            return None;
        }
        if e.analyse.is_none() {
            e.analyse = Some(AnalyseEssai {
                brute: spectre::analyser(&e.brute),
                envoyee: spectre::analyser(&e.envoyee),
                egaliseur: e.egaliseur.clone(),
                gain_auto: e.gain_auto,
            });
        }
        e.analyse.clone()
    }

    /// Les deux versions de l'essai complet (micro brut, ce qui part), pour
    /// les garder en fichiers.
    pub fn essai_pcm(&self) -> Option<(Vec<f32>, Vec<f32>)> {
        let e = self.shared.essai.lock().unwrap();
        if self.shared.essai_actif.load(Ordering::Relaxed) || e.envoyee.len() < ESSAI_ECHANTILLONS {
            return None;
        }
        Some((e.brute.clone(), e.envoyee.clone()))
    }

    /// Rejoue une version de l'essai enregistré, d'une traite : sans le
    /// retard ni l'écho de « M'écouter », qui fait paraître sa voix plus
    /// creuse qu'elle ne l'est.
    pub fn rejouer_essai(&self, version: VersionEssai) {
        if !self.shared.essai_actif.load(Ordering::Relaxed) {
            rejouer_essai(&self.shared, version);
        }
    }

    /// Arrête l'essai, qu'il enregistre ou qu'il joue.
    pub fn arreter_essai(&self) {
        let mut e = self.shared.essai.lock().unwrap();
        if self.shared.essai_actif.swap(false, Ordering::Relaxed) {
            // Un enregistrement interrompu ne vaut rien.
            *e = Essai::default();
        }
        if e.lecture.take().is_some() {
            self.shared.loopback_buf.lock().unwrap().clear();
        }
    }

    /// Où en est l'essai.
    pub fn essai(&self) -> EtatEssai {
        let mut e = self.shared.essai.lock().unwrap();
        if self.shared.essai_actif.load(Ordering::Relaxed) {
            return EtatEssai::Enregistre(e.envoyee.len() as f32 / ESSAI_ECHANTILLONS as f32);
        }
        if e.envoyee.is_empty() {
            return EtatEssai::Vide;
        }
        // Mesuré une fois, à la première demande : l'interface redemande à
        // chaque image.
        let ecart_db = match e.ecart_db {
            Some(v) => v,
            None => {
                let v = ecart_au_defaut_db(&e.envoyee);
                e.ecart_db = Some(v);
                v
            }
        };
        let reste = self.shared.loopback_buf.lock().unwrap().len();
        let lecture = e
            .lecture
            .filter(|_| reste > 0)
            .map(|v| (v, 1.0 - reste as f32 / e.envoyee.len().max(1) as f32));
        EtatEssai::Pret { lecture, ecart_db, numero: e.numero }
    }

    /// Joue un effet sonore (PCM mono 48 kHz, cf. `effects::load_wav`).
    /// Le son est mixé à ce qui reste en file : deux événements rapprochés
    /// se superposent au lieu que le second coupe le premier.
    pub fn play_effect(&self, pcm: &[f32], gain: f32) {
        let mut buf = self.shared.effects_buf.lock().unwrap();
        effects::queue(&mut buf, pcm, gain.clamp(0.0, 2.0));
    }

    /// Un son du soundboard : il part vers le salon — mixé à la voix, ou
    /// seul si le micro est fermé — et se joue ici comme un effet, au même
    /// volume. Deux sons rapprochés se superposent. Trente secondes en
    /// attente au plus : au-delà, tronqué.
    pub fn soundboard_push(&self, pcm: &[f32], gain: f32) {
        let gain = gain.clamp(0.0, 2.0);
        effects::queue_avec_plafond(
            &mut self.shared.soundboard_buf.lock().unwrap(),
            pcm,
            gain,
            SOUNDBOARD_CAP,
        );
        effects::queue_avec_plafond(
            &mut self.shared.effects_buf.lock().unwrap(),
            pcm,
            gain,
            SOUNDBOARD_CAP,
        );
    }

    /// Coupe ce que le soundboard a en attente, ici comme chez les autres.
    pub fn soundboard_clear(&self) {
        self.shared.soundboard_buf.lock().unwrap().clear();
        self.shared.effects_buf.lock().unwrap().clear();
    }

    /// Ce qu'il reste à envoyer du soundboard, en échantillons.
    pub fn soundboard_pending(&self) -> usize {
        self.shared.soundboard_buf.lock().unwrap().len()
    }

    /// Volume des effets sonores (1.0 = 100 %), à chaud. S'applique à la
    /// lecture, donc aussi aux sons déjà en file.
    pub fn set_effects_gain(&self, gain: f32) {
        store_f32(&self.shared.effects_gain, gain.clamp(0.0, 2.0));
    }

    /// Joue une tonalité de test (~0,5 s) sur la sortie.
    pub fn play_test_tone(&self) {
        let step = 2.0 * std::f32::consts::PI * 440.0 / SAMPLE_RATE as f32;
        let n = SAMPLE_RATE as usize / 2;
        let tone: Vec<f32> = (0..n)
            .map(|i| {
                // Petite enveloppe pour éviter les clics au début/à la fin.
                let env = (i.min(n - i) as f32 / 2400.0).min(1.0);
                (i as f32 * step).sin() * 0.25 * env
            })
            .collect();
        self.play_effect(&tone, 1.0);
    }

    /// Périphériques perdus : (micro, sortie). Vrai tant que la réouverture
    /// n'a pas abouti — un casque débranché, ou qui sort de veille.
    pub fn device_trouble(&self) -> (bool, bool) {
        (
            self.shared.input_lost.load(Ordering::Relaxed),
            self.shared.output_lost.load(Ordering::Relaxed),
        )
    }

    /// Périphériques de repli en service : (micro, sortie). Le son passe, mais
    /// pas par celui qui est réglé — typiquement un casque resté à la maison.
    pub fn device_fallback(&self) -> (bool, bool) {
        (
            self.shared.input_fallback.load(Ordering::Relaxed),
            self.shared.output_fallback.load(Ordering::Relaxed),
        )
    }

    /// Vrai quand de la voix part réellement sur le réseau (après VAD).
    pub fn is_sending(&self) -> bool {
        self.shared.sending.load(Ordering::Relaxed)
    }

    /// Gain automatique (AGC), à chaud.
    pub fn set_agc(&self, on: bool) {
        self.shared.agc.store(on, Ordering::Relaxed);
    }

    /// Annulation d'écho, à chaud. La coupure libère l'annulateur et vide la
    /// file du signal lointain ; la réactivation repart d'un filtre neuf.
    pub fn set_aec(&self, on: bool) {
        self.shared.aec.store(on, Ordering::Relaxed);
    }

    /// Niveau crête récent de chaque locuteur distant (pour les vumètres).
    pub fn user_levels(&self) -> Vec<(u64, f32)> {
        // Le niveau est mesuré au mixage : il vit avec le tampon de lecture.
        //
        // Les poignées sont copiées puis le verrou de la carte est relâché
        // avant de lire les tampons un à un. Tenir la carte pendant ces
        // lectures, depuis le fil de l'interface appelé à chaque image,
        // ferait attendre le rappel de sortie derrière elle.
        let handles: Vec<(u64, Arc<Mutex<crate::jitter::Playout>>)> = {
            let playouts = self.shared.playouts.lock().unwrap();
            playouts.iter().map(|(id, p)| (*id, p.clone())).collect()
        };
        handles
            .into_iter()
            .map(|(id, p)| (id, p.lock().unwrap().level()))
            .collect()
    }

    pub fn transmitting(&self) -> bool {
        self.shared.transmitting.load(Ordering::Relaxed)
    }

    pub fn stats(&self) -> VoiceStats {
        let (active_senders, worst_jitter_ms) = {
            let receivers = self.shared.receivers.lock().unwrap();
            let worst = receivers.values().map(|r| r.jitter_ms()).fold(0f32, f32::max);
            (receivers.len(), worst)
        };
        let c = &self.shared.counters;
        // Un dB absent est un NaN — ou zéro, tant que rien n'a été écrit.
        let db_option = |a: &std::sync::atomic::AtomicU32| {
            let bits = a.load(Ordering::Relaxed);
            let v = f32::from_bits(bits);
            (bits != 0 && v.is_finite()).then_some(v)
        };
        VoiceStats {
            packets_sent: c.sent.load(Ordering::Relaxed),
            packets_received: c.received.load(Ordering::Relaxed),
            packets_lost: c.lost.load(Ordering::Relaxed),
            packets_recovered: c.recovered.load(Ordering::Relaxed),
            packets_rejected: c.rejected.load(Ordering::Relaxed),
            active_senders,
            mic_peak: f32::from_bits(c.mic_peak_bits.load(Ordering::Relaxed)),
            vad_prob: f32::from_bits(c.vad_prob_bits.load(Ordering::Relaxed)),
            vad_ouvert: c.vad_ouvert.load(Ordering::Relaxed),
            niveau_decision: f32::from_bits(c.niveau_decision_bits.load(Ordering::Relaxed)),
            silero_etat: c.silero_etat.load(Ordering::Relaxed),
            prox_niveau_db: db_option(&c.prox_niveau_bits).unwrap_or(-90.0),
            prox_reference_db: db_option(&c.prox_reference_bits),
            prox_seuil_db: db_option(&c.prox_seuil_bits),
            prox_proche: c.prox_proche.load(Ordering::Relaxed),
            prox_etat: c.prox_etat.load(Ordering::Relaxed),
            prox_gain: {
                let g = f32::from_bits(c.prox_gain_bits.load(Ordering::Relaxed));
                if g.is_finite() && g > 0.0 { g } else { 1.0 }
            },
            prox_ancre_apprise: db_option(&c.prox_ancre_bits),
            samples_played: c.played.load(Ordering::Relaxed),
            worst_jitter_ms,
            underruns: self.shared.counters.underruns.load(Ordering::Relaxed),
            sortie_a_sec: self.shared.counters.sortie_a_sec.load(Ordering::Relaxed),
            saturations: self.shared.counters.saturations.load(Ordering::Relaxed),
            micro_sature: {
                let derniere = self.shared.counters.derniere_saturation_ms.load(Ordering::Relaxed);
                derniere != 0
                    && (self.shared.depart.elapsed().as_millis() as u64).saturating_sub(derniere) < 2_000
            },
            crete_brute: f32::from_bits(self.shared.counters.crete_brute_bits.load(Ordering::Relaxed)),
            micro_jeux_actif: self.shared.micro_jeux_actif.load(Ordering::Relaxed),
            porte_gain: f32::from_bits(self.shared.counters.porte_gain_bits.load(Ordering::Relaxed)),
            porte_ouverte: self.shared.counters.porte_ouverte.load(Ordering::Relaxed),
            reduction_deesser_db: f32::from_bits(self.shared.counters.deesser_bits.load(Ordering::Relaxed)),
            reduction_compresseur_db: f32::from_bits(self.shared.counters.compresseur_bits.load(Ordering::Relaxed)),
        }
    }

    /// Le diagnostic audio complet : ce qui s'interpose, ce que Windows
    /// autorise, et ce que le moteur a vécu.
    ///
    /// Coûteux — il énumère les processus et interroge le registre — donc
    /// appelé à la demande, jamais sur un chemin chaud.
    pub fn docteur(&self) -> docteur::Diagnostic {
        let sh = &self.shared;
        // Le micro tel que le moteur l'a ouvert ; avant la première
        // ouverture, tel qu'il le sera — le choisi, ou le défaut Windows.
        let ouvert = sh.input_device.lock().unwrap().clone();
        let (peripherique_micro, micro_suit_defaut) = match ouvert {
            Some((nom, suit_defaut)) => (Some(nom), suit_defaut),
            None => match &sh.input_choice {
                Some(nom) => (Some(nom.clone()), false),
                None => (peripherique_par_defaut(true), true),
            },
        };
        // La sortie telle qu'elle est réglée : le défaut Windows en « défaut
        // système » ou en repli, sinon celle qui est choisie.
        let sortie_suit_defaut =
            sh.output_choice.is_none() || sh.output_fallback.load(Ordering::Relaxed);
        let peripherique_sortie = if sortie_suit_defaut {
            peripherique_par_defaut(false)
        } else {
            sh.output_choice.clone()
        };
        docteur::Diagnostic {
            suites: docteur::suites_en_cours(),
            exclusif_micro: exclusif_autorise(true),
            exclusif_sortie: exclusif_autorise(false),
            peripherique_micro,
            peripherique_sortie,
            micro_suit_defaut,
            sortie_suit_defaut,
            micro_defauts: defauts_divergents(true),
            sortie_defauts: defauts_divergents(false),
            ouvertures_affamees: sh.counters.starved_opens.load(Ordering::Relaxed) as u32,
            trames_incompletes: sh.counters.underruns.load(Ordering::Relaxed),
            sortie_a_sec: sh.counters.sortie_a_sec.load(Ordering::Relaxed),
            saturations_micro: sh.counters.saturations.load(Ordering::Relaxed),
            moteur: docteur::Moteur::depuis_code(sh.counters.input_engine.load(Ordering::Relaxed)),
            micro_communications: sh.counters.comms_capture.load(Ordering::Relaxed),
            attenuation_windows: attenuation_communications(),
        }
    }

    /// Le docteur a-t-il de quoi parler ? Vrai dès la première tentative
    /// d'ouverture du micro, réussie ou non. Avant, son rapport décrirait un
    /// micro que personne n'a encore essayé d'ouvrir — « moteur de secours »,
    /// zéro famine : la moitié des rapports partagés disaient ça.
    pub fn docteur_pret(&self) -> bool {
        docteur::Moteur::depuis_code(self.shared.counters.input_engine.load(Ordering::Relaxed))
            != docteur::Moteur::PasEncore
    }

    /// Le micro que tient le moteur : son nom Windows, et s'il est pris comme
    /// défaut de Windows (« défaut système », ou repli faute du micro choisi).
    /// `None` avant la première ouverture réussie.
    pub fn micro_en_service(&self) -> Option<(String, bool)> {
        self.shared.input_device.lock().unwrap().clone()
    }

    /// Une bascule du micro en catégorie « communications » attend-elle la
    /// réponse de l'utilisateur ? (Micro affamé détecté ; l'interface
    /// affiche alors la demande et répond par `resolve_comms`.)
    pub fn comms_proposal(&self) -> bool {
        self.shared.comms_proposed.load(Ordering::Relaxed)
            && self.shared.comms_decision.load(Ordering::Relaxed) == 0
    }

    /// La réponse de l'utilisateur à la proposition de bascule. Un refus
    /// vaut pour la session : on ne redemande pas.
    pub fn resolve_comms(&self, accept: bool) {
        self.shared
            .comms_decision
            .store(if accept { 1 } else { 2 }, Ordering::Relaxed);
    }

    pub fn shutdown(mut self) {
        journal("moteur vocal arrêté".into());
        self.shared.shutdown.store(true, Ordering::Relaxed);
        // Les fils sont retirés plutôt que déplacés : le `Drop` ci-dessous
        // les voit alors déjà pris en charge, et n'a plus rien à faire.
        for t in std::mem::take(&mut self.threads) {
            let _ = t.join();
        }
    }
}

/// Un moteur abandonné s'arrête, au lieu de continuer à tourner.
///
/// Ses fils de capture et de lecture détiennent chacun un `Arc<Shared>` : rien
/// ne les arrête tant que le drapeau d'arrêt n'est pas levé, et lâcher le
/// `VoiceEngine` ne suffisait pas à le lever. Le moteur remplacé — un second
/// `Welcome`, deux changements de périphérique coup sur coup — gardait donc
/// son micro ouvert et continuait d'encoder et d'émettre indéfiniment : on
/// s'entendait en double, et la charge ne redescendait plus.
///
/// `shutdown` reste la voie normale, qui attend la fin des fils ; ici on lève
/// seulement le drapeau, sans joindre — un `Drop` ne doit pas bloquer, et les
/// fils s'arrêtent d'eux-mêmes au tour suivant.
impl Drop for VoiceEngine {
    fn drop(&mut self) {
        if !self.threads.is_empty() {
            tracing::debug!("moteur vocal abandonné sans arrêt explicite : on l'arrête");
            self.shared.shutdown.store(true, Ordering::Relaxed);
        }
    }
}

/// Le micro a-t-il le droit d'émettre : armé par l'application, et la
/// touche push-to-talk tenue si elle est branchée.
fn arme(sh: &Shared) -> bool {
    sh.transmitting.load(Ordering::Relaxed) && sh.ptt.lock().unwrap().as_ref().is_none_or(|tenue| tenue())
}

fn is_shutdown(sh: &Shared) -> bool {
    sh.shutdown.load(Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Réseau
// ---------------------------------------------------------------------------

fn recv_loop(sh: Arc<Shared>, incoming: std::sync::mpsc::Receiver<bytes::Bytes>) {
    let mut last_prune = Instant::now();
    // Un locuteur au moins a des paquets en attente derrière un trou — peut-
    // être la fin d'une phrase, que plus aucun paquet ne viendra pousser (voir
    // `Receiver::liberer_la_queue`). On se réveille alors assez souvent pour
    // la jouer à temps, et l'on y regarde à chaque tour, paquets des autres
    // compris : un copain qui parle ne doit pas retenir la fin de phrase d'un
    // autre.
    let mut queue_en_attente = false;
    loop {
        let delai = Duration::from_millis(if queue_en_attente { 20 } else { 200 });
        let dat = match incoming.recv_timeout(delai) {
            Ok(d) => Some(d),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        };
        if is_shutdown(&sh) {
            return;
        }
        if queue_en_attente {
            queue_en_attente = liberer_les_queues(&sh);
        }
        // Purge les émetteurs silencieux depuis > 5 s. Faite avant de
        // regarder le paquet, pour tourner aussi quand plus rien n'arrive :
        // sinon les décodeurs des derniers locuteurs resteraient en mémoire,
        // et mixés à vide, tant que le salon se tait.
        if last_prune.elapsed() > Duration::from_secs(5) {
            let mut receivers = sh.receivers.lock().unwrap();
            receivers.retain(|_, r| r.last_activity().elapsed() < Duration::from_secs(5));
            // Les deux cartes restent alignées : un tampon oublié ici
            // continuerait d'être mixé alors que son locuteur est parti.
            let mut playouts = sh.playouts.lock().unwrap();
            playouts.retain(|id, _| receivers.contains_key(id));
            last_prune = Instant::now();
        }
        let Some(dat) = dat else { continue };
        let Some(pkt) = parse_voice_packet(&dat) else { continue };
        if pkt.payload.is_empty() {
            continue;
        }
        // Déchiffrement : le nonce dérive de (émetteur, compteur), donc un
        // paquet forgé ou altéré échoue ici et est simplement compté.
        let plain = match sh.cipher.decrypt(&nonce_for(pkt.id, pkt.counter), pkt.payload) {
            Ok(p) => p,
            Err(_) => {
                sh.counters.rejected.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        };
        sh.counters.received.fetch_add(1, Ordering::Relaxed);

        let mut receivers = sh.receivers.lock().unwrap();
        let mut fresh = None;
        let rx = receivers.entry(pkt.id).or_insert_with(|| {
            let mut r = Receiver::new();
            let over = sh.jitter_override.load(Ordering::Relaxed);
            r.set_jitter_override(if over == 0 { None } else { Some(over) });
            // Un locuteur qui apparaît doit être audible : son tampon de
            // lecture rejoint la carte que consulte le rappel de sortie.
            fresh = Some(r.playout());
            r
        });
        let (lost, recovered) = rx.push(pkt.counter as u16, &plain);
        queue_en_attente |= rx.a_une_queue();
        if lost > 0 {
            sh.counters.lost.fetch_add(lost, Ordering::Relaxed);
        }
        if recovered > 0 {
            sh.counters.recovered.fetch_add(recovered, Ordering::Relaxed);
        }
        if let Some(playout) = fresh {
            sh.playouts.lock().unwrap().insert(pkt.id, playout);
        }
    }
}

/// Joue les fins de phrase restées en attente derrière un trou, chez tous
/// les locuteurs. Rend vrai s'il en reste à surveiller.
fn liberer_les_queues(sh: &Shared) -> bool {
    let mut receivers = sh.receivers.lock().unwrap();
    let mut reste = false;
    for rx in receivers.values_mut() {
        let (lost, recovered) = rx.liberer_la_queue();
        if lost > 0 {
            sh.counters.lost.fetch_add(lost, Ordering::Relaxed);
        }
        if recovered > 0 {
            sh.counters.recovered.fetch_add(recovered, Ordering::Relaxed);
        }
        reste |= rx.a_une_queue();
    }
    reste
}

// ---------------------------------------------------------------------------
// Émission
// ---------------------------------------------------------------------------

/// Encode, chiffre et émet une trame de FRAME_SAMPLES échantillons
/// 48 kHz mono via le transport fourni.
struct Sender {
    encoder: opus::Encoder,
    /// Compteur strictement croissant : numéro de séquence ET nonce.
    counter: u64,
    user_id: u64,
    bitrate: i32,
    dred: i32,
    /// La perte annoncée à l'encodeur, en % (voir [`perte_annoncee`]).
    perte: i32,
    send: DatagramSend,
    opus_buf: [u8; VOICE_MAX_PACKET],
    out: [u8; VOICE_MAX_PACKET],
}

/// Le débit à partir duquel la voix part en **pleine fidélité**.
///
/// La FEC intra-bande n'existe que dans SILK : tant que l'encodeur s'entend
/// annoncer des pertes, Opus garde la voix en hybride — SILK, un codeur de
/// parole, jusqu'à 8 kHz, et CELT seulement au-dessus — à **tous** les
/// débits. Monter à 128 kbit/s n'y changeait presque rien. Sans perte
/// annoncée, dès 96 kbit/s, il passe en CELT, qui code toute la bande comme
/// de la musique. Mesuré sur une vraie voix (`examples/banc-opus.rs`) :
/// l'écart de spectre trame par trame avec l'original tombe de 0,8 dB sous
/// 4 kHz et 1,5 à 1,8 dB au-dessus (hybride à 96 et 128 kbit/s) à 0,2 -
/// 0,3 dB partout (CELT).
///
/// Le prix : plus de FEC intra-bande tant que le réseau ne perd rien. Dès
/// que le serveur mesure des pertes, la protection DRED s'engage (réglage
/// Auto), la perte annoncée remonte, et la voix repasse en hybride protégé
/// le temps qu'elles durent.
pub const DEBIT_FIDELE: i32 = 96_000;

/// La perte que l'émetteur annonce à l'encodeur, en %. Elle décide du mode
/// d'Opus (voir [`DEBIT_FIDELE`]) et du budget de la redondance : DRED
/// engagé, donc des pertes réellement mesurées, 30 % pour un budget
/// généreux ; en pleine fidélité, aucune ; sinon 10 %, qui fait vivre la
/// FEC intra-bande.
fn perte_annoncee(bitrate: i32, dred: i32) -> i32 {
    if dred > 0 {
        30
    } else if bitrate >= DEBIT_FIDELE {
        0
    } else {
        10
    }
}

impl Sender {
    /// Applique un nouveau débit Opus si différent de l'actuel.
    fn apply_bitrate(&mut self, bitrate: i32) {
        if bitrate != self.bitrate
            && self.encoder.set_bitrate(opus::Bitrate::Bits(bitrate)).is_ok()
        {
            tracing::info!("débit Opus : {} kbps", bitrate / 1000);
            self.bitrate = bitrate;
            self.annoncer_perte();
        }
    }

    /// Applique une nouvelle durée de redondance DRED si différente.
    /// Le budget DRED (en VBR) suit la perte annoncée à l'encodeur : quand
    /// la protection s'engage — donc quand des pertes sont réellement
    /// mesurées — on annonce une perte élevée pour un budget généreux.
    fn apply_dred(&mut self, dred: i32) {
        if dred != self.dred {
            match self.encoder.set_dred_duration(dred) {
                Ok(()) => {
                    tracing::info!(
                        "DRED {}",
                        if dred > 0 { "activé (protection contre les pertes)" } else { "désactivé" }
                    );
                }
                Err(e) => tracing::warn!("DRED indisponible : {e}"),
            }
            // Même en erreur : ne pas réessayer à chaque trame.
            self.dred = dred;
            self.annoncer_perte();
        }
    }

    /// La perte annoncée suit le débit et la protection.
    fn annoncer_perte(&mut self) {
        let perte = perte_annoncee(self.bitrate, self.dred);
        if perte != self.perte && self.encoder.set_packet_loss_perc(perte).is_ok() {
            if (perte == 0) != (self.perte == 0) {
                tracing::info!(
                    "voix {}",
                    if perte == 0 { "en pleine fidélité (CELT)" } else { "protégée (hybride, FEC)" }
                );
            }
            self.perte = perte;
        }
    }

    fn new(user_id: u64, bitrate: i32, send: DatagramSend) -> anyhow::Result<Self> {
        let mut encoder =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip)?;
        encoder.set_bitrate(opus::Bitrate::Bits(bitrate))?;
        // FEC intra-bande : le décodeur peut reconstruire une trame perdue
        // à partir de la suivante. Précieux en Wi-Fi.
        encoder.set_inband_fec(true)?;
        let perte = perte_annoncee(bitrate, 0);
        encoder.set_packet_loss_perc(perte)?;
        Ok(Self {
            encoder,
            // Départ **aléatoire**, et non 1.
            //
            // Le compteur est le nonce : la paire (émetteur, compteur) doit
            // rester unique pour une clé donnée. Or la clé ne change qu'au
            // redémarrage du serveur, tandis que ce moteur est recréé bien
            // plus souvent — à chaque changement de micro ou de casque, à
            // chaque reconnexion, à chaque relance de l'application. Repartir
            // de 1 réutilisait donc des nonces déjà employés sous la même
            // clé, ce qui casse le chiffrement : deux flux se retrouvent
            // chiffrés avec le même flot, et la clé d'authentification à usage
            // unique se retrouve exposée.
            //
            // Le tirage est borné à 48 bits pour laisser au compteur toute la
            // place de monter sans jamais déborder — une session de mille ans
            // n'en consommerait pas le millième. Deux sessions se recouvrent
            // avec une probabilité de l'ordre de 10⁻⁸, là où la collision
            // était certaine.
            counter: {
                use rand::RngExt as _;
                rand::rng().random::<u64>() >> 16
            },
            user_id,
            bitrate,
            dred: 0,
            perte,
            send,
            opus_buf: [0; VOICE_MAX_PACKET],
            out: [0; VOICE_MAX_PACKET],
        })
    }

    fn send_frame(&mut self, sh: &Shared, frame: &[f32]) {
        // L'encodeur reçoit le budget **réellement transmissible**, et non la
        // taille du tampon : il reste l'en-tête et le tag d'authentification à
        // loger dans le paquet. Lui annoncer plus le laissait produire des
        // trames qu'on ne pouvait plus envoyer — jetées plus bas, sans trou de
        // séquence, donc sans que le récepteur ne dissimule quoi que ce soit :
        // 20 ms de voix disparaissaient dans un silence que rien ne signalait.
        // Et transmissible veut dire : qui tient dans un datagramme au MTU
        // initial de QUIC (`DATAGRAMME_SUR`), pas seulement dans le tampon.
        const OVERHEAD: usize = VOICE_HEADER_LEN + 16;
        let budget = DATAGRAMME_SUR - OVERHEAD;
        // Toute sortie prématurée fait quand même avancer le compteur : une
        // trame escamotée sans trou de séquence ne serait pas dissimulée à
        // l'autre bout, et produirait une soudure audible plutôt qu'une perte
        // traitée comme telle.
        let Ok(n) = self.encoder.encode_float(frame, &mut self.opus_buf[..budget]) else {
            self.counter += 1;
            return;
        };
        // Chiffrement de la charge : le transport (QUIC/TLS) protège déjà le
        // trajet, et cette couche fait que le relais ne manipule que des
        // octets opaques. Ce n'est pas du bout en bout au sens strict — la
        // clé est distribuée par le serveur, qui pourrait donc déchiffrer —
        // mais elle borne ce qu'un relais compromis après coup peut relire.
        let Ok(sealed) = sh
            .cipher
            .encrypt(&nonce_for(self.user_id, self.counter), &self.opus_buf[..n])
        else {
            self.counter += 1;
            return;
        };
        let total = VOICE_HEADER_LEN + sealed.len();
        if total > VOICE_MAX_PACKET {
            // Ne devrait plus arriver, le budget étant annoncé à l'encodeur.
            // Le compteur avance quand même : un trou de séquence fait au
            // moins dissimuler la perte à l'autre bout, là où une trame
            // escamotée en silence produit une soudure audible.
            self.counter += 1;
            return;
        }
        write_voice_header(&mut self.out, self.user_id, self.counter);
        self.out[VOICE_HEADER_LEN..total].copy_from_slice(&sealed);
        self.counter += 1;
        if (self.send)(&self.out[..total]) {
            sh.counters.sent.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Durée de zéros stricts avant de rouvrir un micro qui a déjà porté du
/// signal. Large : quinze secondes de zéros *exacts* ne ressemblent à aucun
/// silence réel — un micro capte toujours un fond — mais un pilote qui
///« gate » numériquement sa sortie pourrait les produire ; on ne veut pas
/// rouvrir à chaque blanc de conversation.
const ZERO_WEDGE: Duration = Duration::from_secs(15);

/// Capture micro réelle via cpal.
#[allow(clippy::too_many_arguments)]
fn capture_loop(
    sh: Arc<Shared>,
    user_id: u64,
    bitrate: i32,
    device_name: Option<String>,
    native: bool,
    raw: bool,
    comms_pref: bool,
    send: DatagramSend,
) -> anyhow::Result<()> {
    // Les notifications de périphériques accélèrent la sonde d'empreinte.
    // Une seule écoute pour le processus ; l'appel est idempotent.
    #[cfg(windows)]
    wasapi::ensure_notifications();
    // Le compteur de paquets sert de nonce : il doit vivre plus longtemps
    // que le périphérique. Le recréer à chaque rebranchement réutiliserait
    // des nonces déjà employés avec la même clé — ce qui casserait le
    // chiffrement. Il est donc construit ici, une seule fois.
    let mut sender = Sender::new(user_id, bitrate, send)?;
    let mut frame = [0f32; FRAME_SAMPLES];
    let mut denoiser = Denoiser::new();
    let mut deep = LazyDeep::default();
    let mut agc = Agc::new();
    // Le changeur de voix, refait quand l'interface le change.
    // Une voix IA lâchée (l'ordinateur ne suivait plus) ne revient pas avec
    // le micro rouvert : il faut la rechoisir.
    let voix_ia_choisie = || {
        let lachee = sh.voix_ia_lachee.load(Ordering::Relaxed);
        if lachee { None } else { sh.voix_ia.lock().unwrap().clone() }
    };
    let mut changeur_gen = sh.changeur_gen.load(Ordering::Relaxed);
    let mut changeur_voix =
        (*sh.changeur.lock().unwrap()).map(|r| changeur::Chaine::new(r, voix_ia_choisie().as_ref()));
    // La chaîne studio : relue quand l'interface la change.
    let mut studio = *sh.studio.lock().unwrap();
    let mut studio_gen = sh.studio_gen.load(Ordering::Relaxed);
    let mut porte = dynamique::Porte::new(studio.porte);
    let mut deesser = studio.deesser.map(dynamique::Deesser::new);
    let mut saturation = dynamique::Saturation::new(studio.chaleur);
    // La dynamique de fin de chaîne : le compresseur du réglage (reconstruit
    // quand il change), et le limiteur, toujours là.
    let mut compresseur: Option<dynamique::Compresseur> = None;
    let mut compression_en_place = u8::MAX;
    let mut limiteur = dynamique::Limiteur::avec_plafond(studio.plafond_db);
    // L'égaliseur de sa voix, refait quand l'interface change ses gains.
    let mut egaliseur_micro = egaliseur::Egaliseur::new(&sh.egaliseur_micro.lock().unwrap());
    let mut egaliseur_micro_gen = sh.egaliseur_micro_gen.load(Ordering::Relaxed);
    // Le réseau de détection de parole, chargé à la première trame qui en a
    // besoin (mode activation vocale, micro armé) : ~1 Mo de modèle qu'on
    // ne paie pas en push-to-talk. En arrière-plan, comme DeepFilterNet.
    let mut silero: EnFond<silero::Silero> = EnFond::Jamais;
    // La décision de prise de parole (hystérésis, veto de proximité,
    // maintien), et l'état d'armement de la trame d'avant : au réarmement,
    // elle repart de zéro, Silero aussi — sinon la probabilité et le maintien
    // d'avant la coupure rouvraient le micro ~200 ms sur rien.
    let mut decision = parole::Decision::new();
    let mut etait_actif = false;
    // Le début du mot, que la décision arrive trop tard pour laisser passer :
    // une amorce pour le salon, une pour le micro des jeux.
    let mut amorce = amorce::Amorce::new();
    let mut amorce_jeux = amorce::Amorce::new();
    // La proximité : le niveau brut de la trame face à celui de sa voix.
    let mut proximite = proximite::Proximite::new(*sh.proximite.lock().unwrap());
    let mut proximite_gen = sh.proximite_gen.load(Ordering::Relaxed);
    // La dernière probabilité de parole rendue par Silero sur la trame
    // d'avant : c'est elle qui dit à la proximité quelles trames apprendre.
    let mut p_precedente: Option<f32> = None;
    // Échantillons non finis reçus du micro : journalisés une fois.
    let mut non_finis_signales = false;
    let mut monitor: Option<Monitor> = None;
    let mut moniteur_essai: Option<Monitor> = None;
    // Zombie à zéros : armé dès qu'un échantillon non nul passe, désarmé par
    // la réouverture qu'il déclenche. Une seule réouverture par épisode : un
    // casque coupé par son bouton mute matériel livre aussi des zéros
    // stricts, et rouvrir en boucle ne lui rendrait pas la parole.
    let mut zero_reopen_armed = false;
    // Ouvertures consécutives où pas un seul bloc n'est arrivé : la signature
    // du micro affamé — il s'ouvre sans erreur, mais un autre logiciel tient
    // la voie de capture et la nôtre n'est jamais servie. Compté pour le
    // nommer dans le journal, et surtout pour escalader.
    let mut starved_opens = 0u32;
    // Catégorie « communications » du micro : celle du réglage, puis escaladée
    // d'elle-même à la famine — la voix intégrée d'un jeu qui tient la voie
    // de traitement ne la partage qu'avec un flux de la même catégorie.
    let mut comms = comms_pref;
    sh.counters.comms_capture.store(comms, Ordering::Relaxed);
    // DeepFilterNet ne peut pas se charger sur un autre fil (voir `EnFond`) :
    // si le mode est déjà choisi, il se charge ici, micro encore fermé. Le
    // temps qu'il coûte retarde l'ouverture au lieu de jeter la voix que le
    // micro aurait captée pendant ce temps.
    if sh.noise_mode.load(Ordering::Relaxed) == NOISE_DEEP {
        let _ = deep.get_or_init();
    }

    // Boucle de surveillance : le périphérique peut disparaître à tout
    // moment (débranchement, casque sans fil qui s'endort). On le rouvre
    // alors sans relancer le moteur, donc sans perdre l'encodeur ni le
    // compteur de nonces.
    'device: while !is_shutdown(&sh) {
        // La bascule « communications » proposée a-t-elle été acceptée
        // depuis ? Elle s'applique à cette réouverture — pendant une famine,
        // il y en a une toutes les quelques secondes. La réponse seule fait
        // foi : la proposition peut avoir été retirée (le son revenu) à
        // l'instant même où l'utilisateur acceptait.
        if native && !comms && sh.comms_decision.load(Ordering::Relaxed) == 1 {
            comms = true;
            sh.counters.comms_capture.store(true, Ordering::Relaxed);
            journal(
                "bascule acceptée — micro en catégorie communications (voie \
                 partagée avec la voix du jeu). Si le volume de tes autres sons \
                 chute : Panneau son Windows → Communications → « Ne rien faire »"
                    .into(),
            );
        }
        let opened = open_input(device_name.as_deref(), native, raw, comms);
        let OpenedInput { stream, chunks, rate: in_rate, alive, fallback, name } = match opened {
            Ok(parts) => {
                // Le repli est signalé — sans quoi débrancher son micro pour
                // le rebrancher laissait capter celui de la webcam en silence,
                // pour toute la session — mais comme un repli, pas comme une
                // perte : on capte, et annoncer « micro perdu » serait faux.
                sh.input_lost.store(false, Ordering::Relaxed);
                sh.input_fallback.store(parts.fallback, Ordering::Relaxed);
                // Ce qui s'est réellement ouvert, et non ce qu'on a demandé.
                #[cfg(windows)]
                let natif = matches!(parts.stream, InputStream::Native(_));
                #[cfg(target_os = "android")]
                let natif = matches!(parts.stream, InputStream::Android(_));
                #[cfg(not(any(windows, target_os = "android")))]
                let natif = false;
                let moteur = if natif { docteur::Moteur::Natif } else { docteur::Moteur::Secours };
                sh.counters.input_engine.store(moteur.code(), Ordering::Relaxed);
                *sh.input_device.lock().unwrap() =
                    Some((parts.name.clone(), device_name.is_none() || parts.fallback));
                parts
            }
            Err(e) => {
                sh.counters
                    .input_engine
                    .store(docteur::Moteur::Aucun.code(), Ordering::Relaxed);
                // Le micro n'est pas là : on le signale et on réessaie.
                // Rien d'autre à faire — il reviendra peut-être.
                if !sh.input_lost.swap(true, Ordering::Relaxed) {
                    tracing::warn!("micro indisponible : {e:#} — nouvelle tentative en cours");
                    journal(format!("micro indisponible : {e:#} — tentatives en cours"));
                }
                sh.sending.store(false, Ordering::Relaxed);
                sleep_unless_shutdown(&sh, Duration::from_millis(1000));
                continue 'device;
            }
        };
        let mut resampler = CubicResampler::new(in_rate as f64 / SAMPLE_RATE as f64);
        let mut last_chunk = Instant::now();
        let mut got_any_chunk = false;
        // Arrivée du premier bloc de ce flux : mesure depuis quand le son
        // est revenu.
        let mut first_chunk_at = Instant::now();
        let mut last_probe = Instant::now();
        // L'état du monde au moment de l'ouverture : générations de reset et
        // empreinte du périphérique. Toute divergence ultérieure = réouverture.
        let my_epoch = sh.audio_reset.load(Ordering::Relaxed);
        let my_signature = device_signature(device_name.as_deref(), true, native);
        let mut my_gen = native_generation();
        // Début de l'épisode de zéros stricts en cours, s'il y en a un.
        let mut zero_since: Option<Instant> = None;
        // L'annulateur d'écho de CE flux : recréé à chaque réouverture — un
        // autre périphérique, c'est un autre trajet acoustique, le filtre
        // repart de zéro et converge en une seconde ou deux. Double Option :
        // None = jamais tenté, Some(None) = refusé une fois pour toutes (on
        // ne réessaie pas à chaque trame). Sa création est instantanée, elle
        // n'a pas besoin du chargement en arrière-plan des modèles.
        let mut aec: Option<Option<ki_aec::Aec>> = None;
        // Le recalage du lointain sur l'écho, recréé avec l'annulateur : sur
        // un téléphone, l'écho revient 170 à 260 ms après le son joué, au-delà
        // de la queue du filtre (voir ki_aec::Recaleur). Sur PC, où il tient
        // dedans, rien ne change pour l'instant.
        let recaler = cfg!(target_os = "android");
        // Et le haut-parleur d'un téléphone y revient plus fort que la bouche :
        // le filtre seul laisse un écho au niveau de la voix, l'étage de
        // suppression de résidu l'efface (voir ki_aec::Aec::avec_residu).
        let nouvel_annulateur = || {
            if recaler {
                ki_aec::Aec::avec_residu(FRAME_SAMPLES, AEC_TAIL, SAMPLE_RATE)
            } else {
                ki_aec::Aec::new(FRAME_SAMPLES, AEC_TAIL, SAMPLE_RATE)
            }
        };
        let mut recaleur: Option<ki_aec::Recaleur> = None;
        // Et la garde d'écho : au haut-parleur d'un téléphone poussé à fond,
        // ce que le filtre laisse passe encore le seuil de volume. Pendant
        // que le haut-parleur joue, le micro n'ouvre que nettement au-dessus
        // de l'écho attendu (voir ki_aec::GardeEcho).
        let mut garde_echo: Option<ki_aec::GardeEcho> = None;
        // Ce que la file du lointain n'avait pas quand la capture l'a
        // demandé, à rattraper. La sortie la remplit par rafales (33 ms sur
        // un téléphone), la capture la vide trame par trame : un creux la
        // laissait à court, la trame était complétée de silence, et la suite
        // du lointain arrivait d'autant plus tard face au micro. Le retard
        // de l'écho changeait à chaque creux, et l'annulateur ne retirait
        // plus rien. En sautant ensuite ce qui manquait, chaque trame du
        // micro reste face au même instant du lointain.
        let mut manque_lointain = 0usize;
        // Le lointain accumulé pendant que le micro était fermé date d'avant
        // lui : on n'en garde qu'une demi-queue de filtre, pour que le
        // « maintenant » des deux signaux coïncide à peu près.
        {
            let mut far = sh.aec_far.lock().unwrap();
            while far.len() > AEC_TAIL / 2 {
                far.pop_front();
            }
        }

    while !is_shutdown(&sh) {
        // Réinitialisation demandée (bouton « Réinitialiser l'audio ») :
        // l'équivalent logiciel du débranchement/rebranchement du casque.
        if sh.audio_reset.load(Ordering::Relaxed) != my_epoch {
            tracing::info!("réinitialisation audio demandée — réouverture du micro");
            journal("réinitialisation demandée — réouverture du micro".into());
            drop(stream);
            continue 'device;
        }
        // Sonde d'empreinte : toutes les 3 s en croisière, et dès ~300 ms
        // après un événement de périphériques signalé par Windows — sans
        // sonder à chaque rappel, un glissement de volume en émet des
        // dizaines par seconde.
        let gen_now = native_generation();
        let probe_after = if gen_now != my_gen {
            Duration::from_millis(300)
        } else {
            Duration::from_secs(3)
        };
        if last_probe.elapsed() > probe_after {
            last_probe = Instant::now();
            my_gen = gen_now;
            // Sur un repli, on guette le retour du périphérique demandé. Sans
            // cette veille, un casque rebranché n'était jamais repris : le
            // repli fonctionnant, plus rien ne provoquait de réouverture.
            if fallback {
                if let Some(wanted) = device_name.as_deref() {
                    if device_present(&cpal::default_host(), wanted, true) {
                        tracing::info!("micro « {wanted} » de retour — reprise");
                        journal(format!("micro « {wanted} » de retour — reprise"));
                        drop(stream);
                        continue 'device;
                    }
                }
            }
            // Le périphérique ou son format a changé sous nos pieds (un jeu
            // qui se lance, Synapse qui rebrasse…) : le flux en cours peut
            // être un zombie qui capte dans le vide. On le rouvre.
            let now_sig = device_signature(device_name.as_deref(), true, native);
            if now_sig != my_signature {
                tracing::warn!(
                    "micro : périphérique ou format modifié ({:?} -> {:?}) — réouverture",
                    my_signature,
                    now_sig
                );
                journal(format!(
                    "micro : périphérique ou format modifié ({} -> {}) — réouverture",
                    my_signature.as_deref().unwrap_or("absent"),
                    now_sig.as_deref().unwrap_or("absent"),
                ));
                drop(stream);
                continue 'device;
            }
        }
        let chunk = match chunks.recv_timeout(Duration::from_millis(200)) {
            Ok(c) => {
                last_chunk = Instant::now();
                if !got_any_chunk {
                    got_any_chunk = true;
                    starved_opens = 0;
                    first_chunk_at = last_chunk;
                }
                // Le son est revenu, et tient depuis deux secondes — pas un
                // bloc isolé : une bascule proposée et restée sans réponse n'a
                // plus d'objet, la fenêtre se ferme d'elle-même. Rallumer son
                // casque ne doit pas laisser à l'écran une question dont la
                // réponse la plus tentante baisserait le son du jeu.
                if sh.comms_proposed.load(Ordering::Relaxed)
                    && sh.comms_decision.load(Ordering::Relaxed) == 0
                    && first_chunk_at.elapsed() > Duration::from_secs(2)
                    && sh.comms_proposed.swap(false, Ordering::Relaxed)
                {
                    journal(format!(
                        "le micro « {name} » livre de nouveau — bascule proposée retirée"
                    ));
                }
                c
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // La capture tourne en continu, micro coupé ou non : un
                // silence prolongé n'est pas un utilisateur qui se tait,
                // c'est un périphérique parti. Certains pilotes ne signalent
                // d'ailleurs aucune erreur — ils cessent juste de livrer,
                // d'où ce garde-fou en plus du rappel d'erreur.
                let dead = !alive.load(Ordering::Relaxed)
                    || last_chunk.elapsed() > Duration::from_secs(2);
                if !dead {
                    continue;
                }
                // Une seule ligne par disparition : un périphérique
                // durablement muet ferait sinon défiler le journal.
                if !sh.input_lost.swap(true, Ordering::Relaxed) {
                    tracing::warn!("micro perdu — réouverture");
                    journal("micro perdu (le flux ne livre plus) — réouverture".into());
                }
                // Trois ouvertures d'affilée sans le moindre bloc : ce n'est
                // plus un accident, c'est un micro affamé — le flux s'ouvre,
                // mais rien n'en sort. Le plus souvent l'appareil est éteint
                // derrière un récepteur resté branché (casque sans fil,
                // manette endormie : vu sur le terrain) ; sinon un autre
                // logiciel tient la voie de capture, et pour ce cas-là on
                // propose la catégorie « communications » — la même voie que
                // lui, donc partagée. Nommé une fois par épisode, pas égrené.
                if !got_any_chunk {
                    starved_opens += 1;
                    sh.counters.starved_opens.fetch_add(1, Ordering::Relaxed);
                    if starved_opens == 3 {
                        tracing::warn!("micro affamé : 3 ouvertures sans un seul bloc");
                        journal(format!(
                            "le micro « {name} » s'ouvre mais ne livre rien (3 fois de \
                             suite) — appareil éteint ou en veille derrière son récepteur \
                             (casque sans fil, manette), ou voie de capture tenue par un \
                             autre logiciel (voix intégrée d'un jeu)"
                        ));
                        // La bascule n'est plus imposée : elle est PROPOSÉE.
                        // C'est elle qui peut faire baisser le volume des
                        // autres sons chez l'utilisateur — à lui de choisir,
                        // en connaissance, via la fenêtre que l'interface
                        // affiche tant que la question est ouverte. Un refus
                        // vaut pour la session.
                        if native
                            && !comms
                            && sh.comms_decision.load(Ordering::Relaxed) == 0
                            && !sh.comms_proposed.swap(true, Ordering::Relaxed)
                        {
                            journal(
                                "bascule du micro en catégorie communications proposée \
                                 — en attente de ta réponse (fenêtre à l'écran)"
                                    .into(),
                            );
                        }
                    }
                }
                sh.sending.store(false, Ordering::Relaxed);
                drop(stream);
                // Si même l'escalade n'a rien donné (matériel défaillant —
                // un casque abîmé livre exactement ça), on continue d'essayer
                // mais au pas : rouvrir toutes les demi-secondes ne ramène
                // rien et noie le journal.
                let nap = if starved_opens >= 6 {
                    Duration::from_secs(5)
                } else {
                    Duration::from_millis(500)
                };
                sleep_unless_shutdown(&sh, nap);
                continue 'device;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                // Le fournisseur est mort en emportant l'émetteur — en natif,
                // c'est ce qui arrive quand le flux tombe en erreur : le fil
                // de capture s'arrête et lâche `tx`. Ce n'est PAS un arrêt du
                // moteur : traité comme une perte de périphérique, sinon le
                // micro restait mort jusqu'au redémarrage de l'application.
                if !sh.input_lost.swap(true, Ordering::Relaxed) {
                    tracing::warn!("capture interrompue (fil mort) — réouverture");
                    journal("capture interrompue (fil de capture mort) — réouverture".into());
                }
                sh.sending.store(false, Ordering::Relaxed);
                drop(stream);
                sleep_unless_shutdown(&sh, Duration::from_millis(500));
                continue 'device;
            }
        };
        // Zombie à zéros : après le passage d'un jeu, certains pilotes USB
        // continuent de livrer des trames à l'heure — mais toutes à zéro
        // strict, ce qu'aucun micro réel ne produit. Ni le rappel d'erreur
        // ni le garde-fou de livraison ne voient rien : seul le contenu
        // trahit la panne. Après du signal puis ZERO_WEDGE de zéros, on
        // rouvre — une fois (voir zero_reopen_armed).
        if chunk.iter().any(|&s| s != 0.0) {
            zero_since = None;
            zero_reopen_armed = true;
        } else if zero_reopen_armed
            && zero_since.get_or_insert_with(Instant::now).elapsed() > ZERO_WEDGE
        {
            tracing::warn!(
                "micro muet ({} s de zéros stricts) — réouverture préventive",
                ZERO_WEDGE.as_secs()
            );
            journal(format!(
                "micro muet ({} s de zéros stricts après du signal) — réouverture",
                ZERO_WEDGE.as_secs()
            ));
            zero_reopen_armed = false;
            drop(stream);
            continue 'device;
        }
        // Le retour de sa voix : le micro brut, au bloc près, sans attendre
        // la trame de 20 ms — la latence fait tout un bon retour. À 48 kHz
        // (le moteur natif fait convertir Windows), le bloc part tel quel ; à
        // une autre fréquence, c'est la trame rééchantillonnée qui s'y colle.
        //
        // Changeur allumé, c'est la voix changée qu'on s'entend dire — plus
        // bas, trame par trame, avec son retard : on veut entendre son
        // personnage, pas son micro brut.
        let retour = sh.retour_voix.load(Ordering::Relaxed);
        let retour_brut = retour && changeur_voix.is_none();
        let par_trames = retour && (changeur_voix.is_some() || in_rate != SAMPLE_RATE);
        if sh.retour_par_trames.swap(par_trames, Ordering::Relaxed) != par_trames {
            // La source change : rien de l'ancienne ne doit traîner.
            sh.retour_voix_buf.lock().unwrap().clear();
        }
        if retour_brut && in_rate == SAMPLE_RATE {
            pousser_retour(&sh, &chunk, false);
        }
        resampler.push(&chunk);
        // Le tampon repart aussitôt au rappel de capture, qui le reprendra au
        // lieu d'en allouer un : c'est ce qui rend le chemin temps réel muet
        // vis-à-vis de l'allocateur.
        chunks.recycle(chunk);
        while resampler.can_pull(FRAME_SAMPLES) {
            resampler.pull(&mut frame);
            // Un NaN ou un infini livré par un pilote empoisonnerait pour de
            // bon les filtres récursifs de la chaîne (RNNoise, porte,
            // compresseur, Silero) : assaini ici, une fois pour toutes.
            if frame.iter().any(|s| !s.is_finite()) {
                for s in frame.iter_mut() {
                    if !s.is_finite() {
                        *s = 0.0;
                    }
                }
                if !non_finis_signales {
                    non_finis_signales = true;
                    journal("le micro a livré des échantillons invalides (NaN) — remis à zéro".into());
                }
            }
            if retour_brut && in_rate != SAMPLE_RATE {
                pousser_retour(&sh, &frame, true);
            }
            // L'essai « enregistrer et réécouter » : le micro tel que la
            // carte le livre, gardé jusqu'à ce que la trame traitée le
            // rejoigne plus bas.
            let brute_essai = sh.essai_actif.load(Ordering::Relaxed).then_some(frame);

            // La marge du micro brut, avant tout traitement : ce que règlent
            // les gains de la carte son (page Casque, et son calibrage).
            let crete_brute = frame.iter().fold(0f32, |m, s| m.max(s.abs()));
            sh.counters.crete_brute_bits.store(crete_brute.to_bits(), Ordering::Relaxed);
            sh.counters.crete_brute_max_bits.fetch_max(crete_brute.to_bits(), Ordering::Relaxed);

            // Le micro tel que la carte son le livre : écrêté ici, c'est
            // que son niveau est trop haut à la source — rien plus loin ne
            // rendra ce qui a été coupé. Compté, et daté pour l'interface.
            if dynamique::trame_saturee(&frame) {
                sh.counters.saturations.fetch_add(1, Ordering::Relaxed);
                let depuis = (sh.depart.elapsed().as_millis() as u64).max(1);
                sh.counters.derniere_saturation_ms.store(depuis, Ordering::Relaxed);
            }

            // La crête du lointain de cette trame, tel que donné à
            // l'annulateur : la garde d'écho s'en sert plus bas.
            let mut crete_lointain = 0f32;
            // 0. Annulation d'écho : soustrait ce que la sortie vient de
            // jouer (l'écho des haut-parleurs revenu dans le micro), AVANT
            // tout le reste — le filtre veut la capture telle quelle, et la
            // chaîne préfère une trame déjà débarrassée de la voix des
            // autres. La file manquante est complétée de silence : pas de
            // lointain = rien à soustraire.
            if sh.aec.load(Ordering::Relaxed) {
                let canceller = aec
                    .get_or_insert_with(|| match nouvel_annulateur() {
                        Some(c) => {
                            journal("annulation d'écho active (queue 200 ms)".into());
                            Some(c)
                        }
                        None => {
                            tracing::error!("annulateur d'écho indisponible");
                            None
                        }
                    })
                    .as_mut();
                if let Some(canceller) = canceller {
                    let mut far = [0f32; FRAME_SAMPLES];
                    {
                        let mut q = sh.aec_far.lock().unwrap();
                        // L'arriéré d'abord : ces échantillons-là appartenaient
                        // à des trames déjà passées.
                        let rattrape = manque_lointain.min(q.len());
                        q.drain(..rattrape);
                        manque_lointain -= rattrape;
                        let mut pris = 0;
                        for slot in far.iter_mut() {
                            match q.pop_front() {
                                Some(s) => {
                                    *slot = s;
                                    pris += 1;
                                }
                                None => break,
                            }
                        }
                        if pris < FRAME_SAMPLES {
                            // Borné : une sortie durablement en retard ne se
                            // rattrape pas, le recalage remesurera.
                            manque_lointain = (manque_lointain + FRAME_SAMPLES - pris).min(AEC_FAR_MAX);
                        }
                    }
                    if recaler {
                        let r = recaleur.get_or_insert_with(|| ki_aec::Recaleur::new(FRAME_SAMPLES, SAMPLE_RATE));
                        let mut cale = [0f32; FRAME_SAMPLES];
                        // Le recalage a changé : le filtre avait appris
                        // l'ancien, il repart de zéro sur le nouveau.
                        if r.recaler(&frame, &far, &mut cale) {
                            if let Some(neuf) = nouvel_annulateur() {
                                *canceller = neuf;
                            }
                            if let Some(ms) = r.retard_ms() {
                                tracing::info!("annulation d'écho recalée : l'écho revient {ms:.0} ms après le son");
                                journal(format!("annulation d'écho recalée : l'écho revient {ms:.0} ms après le son"));
                            }
                        }
                        crete_lointain = cale.iter().fold(0f32, |m, s| m.max(s.abs()));
                        canceller.process(&mut frame, &cale);
                    } else {
                        canceller.process(&mut frame, &far);
                    }
                }
            } else if aec.is_some() {
                // Coupé à chaud : l'état part, la file aussi — une
                // réactivation repartira d'un filtre neuf et aligné.
                aec = None;
                recaleur = None;
                garde_echo = None;
                manque_lointain = 0;
                sh.aec_far.lock().unwrap().clear();
            }

            // 0 bis. Proximité : le niveau de la trame telle que la carte la
            // livre, avant tout gain — face au niveau appris de sa voix.
            // C'est le seul indice qui sépare sa bouche, à trois centimètres
            // de la perche, de la personne assise à un mètre. Le verdict
            // sert plus bas : à l'expanseur, au gain automatique, à la
            // décision d'émission.
            let gen = sh.proximite_gen.load(Ordering::Relaxed);
            if gen != proximite_gen {
                proximite_gen = gen;
                proximite.regler(*sh.proximite.lock().unwrap());
            }
            let verdict = proximite.mesurer(&frame, p_precedente);
            {
                let mut r = sh.prox_recents.lock().unwrap();
                if r.len() == PROX_RECENTS_MAX {
                    r.pop_front();
                }
                r.push_back((verdict.niveau_db, p_precedente.unwrap_or(0.0)));
            }

            // 1. Gain d'entrée. Sans écrêtage ici : au-delà de 100 %, une
            // voix forte était coupée net à la pleine échelle — c'est le
            // limiteur de fin de chaîne qui borne, en douceur.
            let gain = load_f32(&sh.input_gain);
            if (gain - 1.0).abs() > 0.001 {
                for s in frame.iter_mut() {
                    *s *= gain;
                }
            }
            // 2. Débruitage — en continu (même micro coupé) pour que le
            // modèle garde son estimation du bruit ambiant à jour.
            match sh.noise_mode.load(Ordering::Relaxed) {
                NOISE_RNNOISE => denoiser.process(&mut frame),
                NOISE_DEEP => match deep.get_or_init() {
                    Some(d) => d.process(&mut frame),
                    // Modèle indisponible : repli silencieux sur RNNoise.
                    None => denoiser.process(&mut frame),
                },
                _ => {}
            }
            // 2 bis. L'expanseur de proximité : une trame lointaine descend à
            // sa profondeur, derrière le débruiteur (qui a besoin du signal
            // entier pour tenir son estimation du bruit) et devant la porte.
            proximite.attenuer(&mut frame);
            // La chaîne studio a-t-elle changé ?
            let gen = sh.studio_gen.load(Ordering::Relaxed);
            if gen != studio_gen {
                studio_gen = gen;
                let nouveau = *sh.studio.lock().unwrap();
                if nouveau.porte != studio.porte {
                    porte.regler(nouveau.porte);
                }
                if nouveau.deesser != studio.deesser {
                    deesser = nouveau.deesser.map(dynamique::Deesser::new);
                }
                if nouveau.chaleur != studio.chaleur {
                    saturation = dynamique::Saturation::new(nouveau.chaleur);
                }
                if nouveau.plafond_db != studio.plafond_db {
                    limiteur = dynamique::Limiteur::avec_plafond(nouveau.plafond_db);
                }
                if nouveau.compresseur != studio.compresseur {
                    // Reconstruit au passage du compresseur, s'il est personnalisé.
                    compression_en_place = u8::MAX;
                }
                studio = nouveau;
            }
            // 3. Porte de bruit : coupe (ou baisse, selon sa profondeur) le
            // résidu sous le seuil choisi.
            porte.traiter_trame(&mut frame, load_f32(&sh.gate_threshold));
            // L'égaliseur de sa voix : après le débruitage (qui travaille
            // mieux sur le son brut), avant le gain automatique et la
            // compression, qui règlent le niveau de la voix corrigée. Un
            // micro à perche collé à la bouche gonfle les graves : c'est ici
            // qu'on les retire, pour ki-chat comme pour le micro des jeux.
            let gen = sh.egaliseur_micro_gen.load(Ordering::Relaxed);
            if gen != egaliseur_micro_gen {
                egaliseur_micro_gen = gen;
                egaliseur_micro.regler(&sh.egaliseur_micro.lock().unwrap());
            }
            egaliseur_micro.traiter_trame(&mut frame);
            if sh.analyse_source.load(Ordering::Relaxed) == ANALYSE_MICRO {
                pousser_borne(&sh.analyse, &frame, ANALYSE_MAX);
            }
            // La crête que juge le seuil d'amplitude : avant le gain
            // automatique, qui ramènerait toute voix — même lointaine — au
            // même niveau et rendrait le seuil aveugle.
            let crete_decision = frame.iter().fold(0f32, |m, s| m.max(s.abs()));
            let garde_lointain = if recaler && sh.aec.load(Ordering::Relaxed) {
                garde_echo.get_or_insert_with(ki_aec::GardeEcho::new).trame(crete_lointain, crete_decision)
            } else {
                0.0
            };
            sh.counters.niveau_decision_bits.store(crete_decision.to_bits(), Ordering::Relaxed);
            // 4. Gain automatique : normalise le niveau de la voix — et ne
            // s'adapte que sur une trame proche : une voix lointaine ne doit
            // pas être remontée au niveau de la sienne.
            if sh.agc.load(Ordering::Relaxed) {
                let adaptation = if !verdict.proche {
                    agc::Adaptation::Non
                } else if verdict.sur {
                    agc::Adaptation::Sure
                } else {
                    agc::Adaptation::Proche
                };
                agc.process(&mut frame, load_f32(&sh.agc_target), adaptation);
            }
            // Le de-esser, sur une voix déjà mise à niveau : son seuil garde
            // son sens qu'on parle doucement ou fort.
            if let Some(d) = deesser.as_mut() {
                d.traiter_trame(&mut frame);
            }
            // 5. Dynamique : la compression choisie contient les éclats de
            // voix, puis le limiteur garantit qu'aucun échantillon ne passe
            // la pleine échelle — ni un cri, ni l'attaque d'une phrase forte
            // que le gain automatique n'a pas encore rattrapée.
            let niveau = sh.compression.load(Ordering::Relaxed);
            if niveau != compression_en_place {
                compresseur = if niveau == dynamique::COMPRESSION_PERSO {
                    Some(dynamique::Compresseur::depuis(&studio.compresseur))
                } else {
                    dynamique::Compresseur::emission(niveau)
                };
                compression_en_place = niveau;
            }
            if let Some(c) = compresseur.as_mut() {
                c.traiter_trame(&mut frame);
            }
            saturation.traiter_trame(&mut frame);
            limiteur.traiter_trame(&mut frame);
            // Les aiguilles de la page Casque.
            let compteurs = &sh.counters;
            compteurs.porte_gain_bits.store(porte.gain().to_bits(), Ordering::Relaxed);
            compteurs.porte_ouverte.store(porte.ouverte(), Ordering::Relaxed);
            let red_deesser = deesser.as_mut().map_or(0.0, |d| d.reduction_db());
            compteurs.deesser_bits.store(red_deesser.to_bits(), Ordering::Relaxed);
            let red_comp = compresseur.as_mut().map_or(0.0, |c| c.reduction_db());
            compteurs.compresseur_bits.store(red_comp.to_bits(), Ordering::Relaxed);
            // Le changeur de voix, sur une copie : la vraie voix reste pour
            // la détection de parole et le vumètre — une voix de robot
            // n'ouvrirait plus le micro en mode « à la voix ».
            let gen = sh.changeur_gen.load(Ordering::Relaxed);
            if gen != changeur_gen {
                changeur_gen = gen;
                let reglages = *sh.changeur.lock().unwrap();
                match (reglages, changeur_voix.as_mut()) {
                    (Some(r), Some(c)) => c.regler(r, voix_ia_choisie().as_ref()),
                    (Some(r), None) => changeur_voix = Some(changeur::Chaine::new(r, voix_ia_choisie().as_ref())),
                    (None, _) => {
                        changeur_voix = None;
                        store_f32(&sh.voix_ia_charge, 0.0);
                    }
                }
            }
            let changee = changeur_voix.as_mut().map(|c| {
                let mut copie = frame;
                let (charge, lachee) = c.traiter_trame(&mut copie);
                store_f32(&sh.voix_ia_charge, charge);
                if lachee {
                    sh.voix_ia_lachee.store(true, Ordering::Relaxed);
                    tracing::warn!("voix IA coupée : {:.0} % du temps réel, l'ordinateur ne suit plus", charge * 100.0);
                }
                copie
            });
            let vers = sh.changeur_vers.load(Ordering::Relaxed);
            if retour {
                if let Some(c) = &changee {
                    pousser_retour(&sh, c, true);
                }
            }
            // Ce qui part vers ki-chat.
            let mut envoi = match changee {
                Some(c) if vers != changeur::VERS_JEUX => c,
                _ => frame,
            };
            // L'essai : ce qui part, passé par le codec comme chez les
            // autres, rangé avec le brut de la même trame. Complet, il se
            // rejoue d'office.
            if let Some(brute) = brute_essai {
                let mon = moniteur_essai
                    .get_or_insert_with(|| Monitor::new(sh.bitrate.load(Ordering::Relaxed)));
                let mut entendu = [0f32; FRAME_SAMPLES];
                mon.process(&envoi, sh.bitrate.load(Ordering::Relaxed), &mut entendu);
                let fini = {
                    let mut e = sh.essai.lock().unwrap();
                    // Arrêté entre-temps : la trame n'a plus où aller.
                    let fini = sh.essai_actif.load(Ordering::Relaxed) && e.ajouter(&brute, &entendu);
                    if fini {
                        sh.essai_actif.store(false, Ordering::Relaxed);
                    }
                    fini
                };
                if fini {
                    rejouer_essai(&sh, VersionEssai::Envoyee);
                }
            } else {
                moniteur_essai = None;
            }
            // 6. Vumètre : niveau après toute la chaîne (= ce qui part).
            let peak = frame.iter().fold(0f32, |m, s| m.max(s.abs()));
            sh.counters.mic_peak_bits.store(peak.to_bits(), Ordering::Relaxed);
            // Le robinet de l'enregistreur de clips, s'il est branché : la
            // voix telle qu'elle partirait, armée ou non. Verrou bref.
            if let Some(r) = sh.robinet_micro.lock().unwrap().as_ref() {
                r(&envoi);
            }

            // 7. Décision d'émission : armé + activation vocale éventuelle.
            let armed = arme(&sh);
            let threshold = load_f32(&sh.vad_threshold);
            // La décision tourne micro armé — et aussi quand l'interface
            // regarde la jauge, ou que le micro des jeux la suit : sans
            // elle, rien ne part de toute façon.
            let actif = armed
                || sh.decision_demandee.load(Ordering::Relaxed)
                || sh.micro_jeux_actif.load(Ordering::Relaxed);
            if actif && !etait_actif {
                decision.reinitialiser();
                if let EnFond::Pret(vad) = &mut silero {
                    vad.reinitialiser();
                }
            }
            etait_actif = actif;
            // Activation vocale : par le réseau de neurones si demandé (et
            // s'il se charge), sinon par le seuil d'amplitude, jugé sur la
            // crête d'AVANT le gain automatique.
            let neuronal = threshold > 0.0 && actif && sh.vad_neural.load(Ordering::Relaxed);
            p_precedente = None;
            let parole = if threshold <= 0.0 {
                sh.counters.vad_prob_bits.store(0, Ordering::Relaxed);
                sh.counters.silero_etat.store(SILERO_INACTIF, Ordering::Relaxed);
                parole::Parole::Toujours
            } else if neuronal {
                let vad = match silero.obtenir("silero", silero::Silero::new) {
                    Ok(vad) => vad,
                    Err(e) => {
                        journal(format!(
                            "détection de parole neuronale indisponible ({e}) — retour au seuil d'amplitude"
                        ));
                        None
                    }
                };
                // Pas encore chargé : le seuil d'amplitude tient la place.
                match vad {
                    Some(vad) => {
                        let _ = vad.traiter(&frame);
                        let p = vad.derniere();
                        p_precedente = Some(p);
                        sh.counters.vad_prob_bits.store(p.to_bits(), Ordering::Relaxed);
                        sh.counters.silero_etat.store(SILERO_PRET, Ordering::Relaxed);
                        parole::Parole::Neuronale {
                            p,
                            sens: load_f32(&sh.vad_sens),
                            niveau: crete_decision,
                            garde: if sh.vad_garde.load(Ordering::Relaxed) { threshold } else { 0.0 }
                                .max(garde_lointain),
                        }
                    }
                    None => {
                        let etat = if matches!(silero, EnFond::Echec) {
                            SILERO_ECHEC
                        } else {
                            SILERO_CHARGEMENT
                        };
                        sh.counters.silero_etat.store(etat, Ordering::Relaxed);
                        parole::Parole::Seuil { niveau: crete_decision, seuil: threshold.max(garde_lointain) }
                    }
                }
            } else {
                sh.counters.vad_prob_bits.store(0, Ordering::Relaxed);
                sh.counters.silero_etat.store(SILERO_INACTIF, Ordering::Relaxed);
                parole::Parole::Seuil { niveau: crete_decision, seuil: threshold.max(garde_lointain) }
            };
            let maintien = parole::maintien_trames(sh.vad_hangover_ms.load(Ordering::Relaxed));
            let voix_recente = if actif { decision.trame(parole, verdict.proche, maintien) } else { false };
            sh.counters.vad_ouvert.store(voix_recente, Ordering::Relaxed);
            // Les aiguilles de la proximité.
            {
                let c = &sh.counters;
                c.prox_niveau_bits.store(verdict.niveau_db.to_bits(), Ordering::Relaxed);
                c.prox_reference_bits
                    .store(verdict.reference_db.unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
                c.prox_seuil_bits
                    .store(proximite.seuil_db().unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
                c.prox_proche.store(verdict.proche, Ordering::Relaxed);
                c.prox_etat.store(
                    match proximite.etat() {
                        proximite::Etat::Ecoute => 0,
                        proximite::Etat::Apprentissage => 1,
                        proximite::Etat::Ancree => 2,
                    },
                    Ordering::Relaxed,
                );
                c.prox_gain_bits.store(proximite.gain().to_bits(), Ordering::Relaxed);
                c.prox_ancre_bits
                    .store(proximite.ancre_apprise().unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
            }
            // Le micro pour les jeux : la voix traitée, telle qu'elle part —
            // sans le soundboard, mêlé plus loin, qui n'a rien à faire dans
            // le vocal d'un jeu. En mode « à la voix », il suit la décision
            // (du silence quand elle est fermée — du silence, pas rien, pour
            // que le câble ne tombe pas à sec) ; la coupure du micro dans
            // ki-chat, elle, ne le concerne pas : le jeu a la sienne. Rien
            // n'est déposé sans sortie qui le lise.
            if sh.micro_jeux_actif.load(Ordering::Relaxed) {
                let mut pour_jeux = match changee {
                    Some(c) if vers != changeur::VERS_KICHAT => c,
                    _ => frame,
                };
                if !amorce_jeux.trame(&mut pour_jeux, threshold <= 0.0 || voix_recente) {
                    pour_jeux.fill(0.0);
                }
                pousser_borne(&sh.micro_jeux_buf, &pour_jeux, MICRO_JEUX_MAX);
            } else {
                amorce_jeux.vider();
            }
            let essai_prive = sh.loopback.load(Ordering::Relaxed) || brute_essai.is_some();
            // Le retour local, plus bas, veut la trame du direct.
            let direct = envoi;
            let micro = if armed && !essai_prive {
                // L'amorce peut avoir encore la fin d'un mot à donner quand la
                // décision retombe.
                amorce.trame(&mut envoi, micro_ouvert(armed, essai_prive, voix_recente))
            } else {
                // Coupé, touche relâchée, ou essai privé : ce qui se dit là
                // ne partira jamais, même après.
                amorce.vider();
                false
            };
            // Le soundboard : ce qui en attend part vers le salon, mixé à
            // la voix — ou seul, micro fermé : un micro que l'on n'a pas
            // ouvert ne part pas avec le son. Écrêté en douceur avec la
            // voix, comme la sortie.
            let planche = {
                let mut b = sh.soundboard_buf.lock().unwrap();
                if b.is_empty() {
                    false
                } else {
                    if !micro {
                        envoi.fill(0.0);
                    }
                    for s in envoi.iter_mut() {
                        match b.pop_front() {
                            Some(v) => *s = soft_clip(*s + v),
                            None => break,
                        }
                    }
                    true
                }
            };
            let send = micro || planche;
            sh.sending.store(send, Ordering::Relaxed);
            if send {
                sender.apply_bitrate(sh.bitrate.load(Ordering::Relaxed));
                sender.apply_dred(sh.dred.load(Ordering::Relaxed));
                sender.send_frame(&sh, &envoi);
            }
            // 8. Retour local (« s'écouter ») : la trame passe par un VRAI
            // aller-retour Opus (encodage + décodage au débit courant) —
            // tu entends exactement ce que les autres entendent, artéfacts
            // du codec compris. Tampon borné à ~250 ms (anti-dérive).
            if sh.loopback.load(Ordering::Relaxed) {
                let mon = monitor.get_or_insert_with(|| {
                    Monitor::new(sh.bitrate.load(Ordering::Relaxed))
                });
                // Le changeur s'entend dès qu'il est allumé, même réservé
                // aux jeux : c'est ici qu'on essaie son personnage.
                let ecoute = changee.unwrap_or(direct);
                let mut heard = [0f32; FRAME_SAMPLES];
                mon.process(&ecoute, sh.bitrate.load(Ordering::Relaxed), &mut heard);
                const LOOPBACK_CAP: usize = SAMPLE_RATE as usize / 4;
                let mut buf = sh.loopback_buf.lock().unwrap();
                buf.extend(heard.iter());
                while buf.len() > LOOPBACK_CAP {
                    buf.pop_front();
                }
            } else {
                monitor = None;
            }
        }
    }
        // Sortie de la boucle interne sans perte de périphérique : c'est un
        // arrêt du moteur.
        break 'device;
    }
    sh.sending.store(false, Ordering::Relaxed);
    sh.input_lost.store(false, Ordering::Relaxed);
    Ok(())
}

/// Flux d'entrée, quel que soit le moteur. Les valeurs ne sont jamais
/// *lues* : elles sont *tenues* — les lâcher ferme le flux, c'est tout leur
/// rôle. D'où l'allow.
#[allow(dead_code)]
enum InputStream {
    Cpal(cpal::Stream),
    #[cfg(windows)]
    Native(wasapi::NativeStream),
    /// Le micro d'Android, ouvert par AAudio en préréglage « generic » : celui
    /// où l'annulateur d'écho du moteur fait son travail (voir android.rs).
    #[cfg(target_os = "android")]
    Android(android::MicroAndroid),
}

/// Flux de sortie, quel que soit le moteur. Même contrat de simple tenue.
#[allow(dead_code)]
enum OutputStream {
    Cpal(cpal::Stream),
    #[cfg(windows)]
    Native(wasapi::NativeStream),
}

/// Ouvre le micro et rend de quoi le lire, plus un drapeau que le rappel
/// d'erreur abaisse si le flux tombe.
/// Le dernier membre dit qu'on tourne sur un périphérique de repli, le
/// périphérique demandé étant absent.
/// Datagrammes voix en attente de décodage. Au-delà, le transport jette :
/// une trame qui attend derrière deux secondes d'arriéré ne vaut plus rien, et
/// une file non bornée finit par coûter la mémoire — elle ne l'était pas.
pub const VOICE_QUEUE: usize = 128;

/// Blocs capturés en attente de traitement. Au-delà, on jette le plus récent
/// plutôt que de laisser la file grandir : un bloc de micro en retard ne vaut
/// rien, et une file non bornée finit par coûter la mémoire — c'était le cas.
///
/// Seize blocs, c'est déjà entre 160 et 500 ms selon la carte : bien plus que
/// tout retard normal du fil de capture.
const CAPTURE_QUEUE: usize = 16;

/// Le bout producteur du chemin de capture : ce que tient le rappel temps
/// réel.
///
/// Les tampons **font l'aller-retour**. Le rappel en reprenait un neuf à
/// chaque bloc — deux, même, la conversion et le repli mono en produisant
/// chacun un — soit deux prises du verrou de tas de Windows par bloc, cent
/// fois par seconde, sur un fil qui n'a pas le droit d'attendre. Le
/// consommateur les rend maintenant après usage, et le rappel les reprend :
/// en régime établi, plus une seule allocation.
///
/// C'est le patron du recyclage de trames de `ki-video`, appliqué à l'audio.
pub(crate) struct ChunkTx {
    out: std::sync::mpsc::SyncSender<Vec<f32>>,
    back: std::sync::mpsc::Receiver<Vec<f32>>,
}

/// Le bout consommateur, tenu par `capture_loop`.
pub(crate) struct ChunkRx {
    inbox: std::sync::mpsc::Receiver<Vec<f32>>,
    back: std::sync::mpsc::Sender<Vec<f32>>,
}

pub(crate) fn chunk_channel() -> (ChunkTx, ChunkRx) {
    let (out, inbox) = std::sync::mpsc::sync_channel(CAPTURE_QUEUE);
    let (back_tx, back_rx) = std::sync::mpsc::channel();
    (ChunkTx { out, back: back_rx }, ChunkRx { inbox, back: back_tx })
}

impl ChunkTx {
    /// Un tampon vide d'au moins `n` échantillons, recyclé si possible.
    pub(crate) fn take(&self, n: usize) -> Vec<f32> {
        let mut buf = self.back.try_recv().unwrap_or_default();
        buf.clear();
        if buf.capacity() < n {
            buf.reserve(n - buf.len());
        }
        buf
    }

    /// Livre un bloc. `Err` = le consommateur est parti, il faut s'arrêter.
    ///
    /// Une file pleine n'est **pas** une erreur : c'est un bloc qu'on jette,
    /// et son tampon repart aussitôt dans le circuit de recyclage.
    pub(crate) fn send(&self, buf: Vec<f32>) -> Result<(), ()> {
        use std::sync::mpsc::TrySendError;
        match self.out.try_send(buf) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Ok(()),
            Err(TrySendError::Disconnected(_)) => Err(()),
        }
    }
}

impl ChunkRx {
    pub(crate) fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> Result<Vec<f32>, std::sync::mpsc::RecvTimeoutError> {
        self.inbox.recv_timeout(timeout)
    }

    /// Rend un tampon au producteur. Sans effet s'il est déjà parti.
    pub(crate) fn recycle(&self, buf: Vec<f32>) {
        let _ = self.back.send(buf);
    }
}

/// Ce que rend l'ouverture d'un micro.
///
/// Une structure et non un n-uplet : à cinq membres il fallait déjà relire la
/// définition pour savoir lequel était lequel, et il en faut six désormais.
pub(crate) struct OpenedInput {
    /// Tenu, jamais lu : le lâcher ferme le flux, c'est tout son rôle.
    stream: InputStream,
    chunks: ChunkRx,
    rate: u32,
    /// Abaissé par le rappel d'erreur quand le flux tombe.
    alive: Arc<AtomicBool>,
    /// Vrai si l'on tourne sur un périphérique de repli, le demandé étant
    /// absent.
    fallback: bool,
    /// Le nom Windows du micro ouvert : celui qu'on nomme s'il ne livre rien.
    name: String,
}

/// Génération du parc de périphériques signalée par Windows. Hors Windows,
/// constante : la sonde périodique reste le seul déclencheur.
#[cfg(windows)]
fn native_generation() -> u64 {
    wasapi::device_generation()
}
#[cfg(not(windows))]
fn native_generation() -> u64 {
    0
}

/// Empreinte du périphérique tel qu'il se présenterait si on l'ouvrait
/// maintenant : identité + format par défaut. Quand elle diverge de celle du
/// flux en cours, c'est qu'un logiciel (Synapse, un jeu…) a rebrassé les
/// périphériques ou changé le format — le flux ouvert peut alors être un
/// zombie : il tourne, mais le son ne passe plus. On rouvre.
///
/// L'empreinte suit le moteur : le natif voit l'identifiant d'endpoint (qui
/// change à la ré-énumération USB), cpal le nom ; tous deux prennent le
/// défaut console. Comparer des empreintes d'un même moteur suffit — elles
/// ne se croisent jamais.
fn device_signature(device_name: Option<&str>, input: bool, native: bool) -> Option<String> {
    #[cfg(windows)]
    if native {
        return wasapi::device_signature(device_name, input);
    }
    #[cfg(not(windows))]
    let _ = native;
    let host = cpal::default_host();
    let (device, fallback) = pick_device(&host, device_name, input);
    let device = device?;
    let cfg = if input {
        device.default_input_config().ok()?
    } else {
        device.default_output_config().ok()?
    };
    Some(format!(
        "{}|{}|{}|{}",
        nom_peripherique(&device).unwrap_or_default(),
        cfg.sample_rate(),
        cfg.channels(),
        fallback,
    ))
}

fn open_input(
    device_name: Option<&str>,
    native: bool,
    raw: bool,
    comms: bool,
) -> anyhow::Result<OpenedInput> {
    // Moteur natif d'abord, s'il est demandé ; toute erreur fait retomber
    // sur cpal dans la foulée — au pire, on se comporte comme avant.
    #[cfg(windows)]
    if native {
        let (tx, chunks) = chunk_channel();
        let alive = Arc::new(AtomicBool::new(true));
        match wasapi::open_input(device_name, raw, comms, tx, alive.clone()) {
            Ok((stream, in_rate, fallback, name)) => {
                return Ok(OpenedInput {
                    stream: InputStream::Native(stream),
                    chunks,
                    rate: in_rate,
                    alive,
                    fallback,
                    name,
                });
            }
            Err(e) => {
                tracing::warn!("micro natif indisponible : {e:#} — repli sur cpal");
                journal_if_new(format!("moteur natif indisponible (micro) : {e:#} — repli cpal"));
            }
        }
    }
    #[cfg(target_os = "android")]
    if native {
        let (tx, chunks) = chunk_channel();
        let alive = Arc::new(AtomicBool::new(true));
        match android::ouvrir_micro(tx, alive.clone()) {
            Ok((micro, rate)) => {
                tracing::info!("micro : AAudio ({rate} Hz, mono, préréglage generic)");
                journal(format!("micro ouvert : AAudio ({rate} Hz, mono, préréglage generic)"));
                return Ok(OpenedInput {
                    stream: InputStream::Android(micro),
                    chunks,
                    rate,
                    alive,
                    fallback: false,
                    name: "micro du téléphone".into(),
                });
            }
            Err(e) => {
                tracing::warn!("micro AAudio indisponible : {e:#} — repli sur cpal");
                journal_if_new(format!("micro AAudio indisponible : {e:#} — repli cpal"));
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (native, raw, comms);
    // L'hôte est ré-interrogé à chaque tentative : c'est ce qui permet de
    // voir réapparaître un périphérique rebranché.
    let host = cpal::default_host();
    let (device, fallback) = pick_device(&host, device_name, true);
    if fallback {
        if let Some(name) = device_name {
            tracing::warn!("micro « {name} » introuvable, retour au défaut");
        }
    }
    let device = device.context("aucun périphérique d'entrée (micro) trouvé")?;
    let supported = device.default_input_config().context("config micro")?;
    let in_rate = supported.sample_rate();
    let channels = supported.channels() as usize;
    tracing::info!(
        "micro : {} ({} Hz, {} canaux)",
        nom_peripherique(&device).unwrap_or_default(),
        in_rate,
        channels
    );
    journal(format!(
        "micro ouvert : {} ({} Hz, {} canaux){}",
        nom_peripherique(&device).unwrap_or_default(),
        in_rate,
        channels,
        if fallback { " — repli, le périphérique réglé est introuvable" } else { "" },
    ));

    let (tx, chunks) = chunk_channel();
    let alive = Arc::new(AtomicBool::new(true));
    // Le callback cpal ne fait que convertir en mono et transmettre : tout
    // le travail (rééchantillonnage, encodage, envoi) se fait dans le thread
    // de capture, hors du chemin temps réel.
    let stream = build_input_stream(&device, &supported, channels, tx, alive.clone())?;
    stream.play()?;
    Ok(OpenedInput {
        stream: InputStream::Cpal(stream),
        chunks,
        rate: in_rate,
        alive,
        fallback,
        name: nom_peripherique(&device).unwrap_or_default(),
    })
}

/// Attend, en écourtant si le moteur s'arrête entre-temps.
fn sleep_unless_shutdown(sh: &Arc<Shared>, total: Duration) {
    let step = Duration::from_millis(50);
    let mut left = total;
    while left > Duration::ZERO && !is_shutdown(sh) {
        let nap = step.min(left);
        std::thread::sleep(nap);
        left -= nap;
    }
}

/// Durée de l'essai « enregistrer et réécouter », en secondes.
pub const ESSAI_SECONDES: usize = 5;
const ESSAI_ECHANTILLONS: usize = ESSAI_SECONDES * SAMPLE_RATE as usize;

/// Les deux versions d'un essai enregistré.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionEssai {
    /// Ce qui part vers les autres : toute la chaîne, puis le codec.
    Envoyee,
    /// Le micro tel que la carte son le livre, remis au volume de l'autre
    /// pour comparer à l'oreille.
    Brute,
}

/// Où en est l'essai.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EtatEssai {
    /// Rien d'enregistré.
    Vide,
    /// Enregistrement en cours ; avancement de 0 à 1.
    Enregistre(f32),
    /// Enregistré.
    Pret {
        /// La version en lecture et son avancement, s'il y en a une.
        lecture: Option<(VersionEssai, f32)>,
        /// Le volume de sa voix chez les autres, en dB au-dessus de celui
        /// d'une voix réglée par défaut ([`NIVEAU_VOIX_DEFAUT`]).
        ecart_db: f32,
        /// Le numéro de l'essai : un nouveau numéro, un nouvel essai.
        numero: u64,
    },
}

/// Le spectre des deux versions d'un essai, et l'égaliseur qu'il avait :
/// de quoi dire si la voix est étouffée, et qui en retire les aigus — le
/// micro, l'égaliseur, ou le reste de la chaîne (débruitage, codec).
#[derive(Clone, Debug, PartialEq)]
pub struct AnalyseEssai {
    /// Le micro brut. `None` : pas assez de voix pour conclure.
    pub brute: Option<spectre::SpectreVoix>,
    /// Ce qui part vers les autres.
    pub envoyee: Option<spectre::SpectreVoix>,
    /// L'égaliseur de sa voix pendant l'enregistrement.
    pub egaliseur: Vec<egaliseur::Bande>,
    /// Le niveau que visait le gain automatique pendant l'enregistrement ;
    /// `None` : il était coupé.
    pub gain_auto: Option<f32>,
}

/// La crête de voix que vise le gain automatique réglé par défaut : le
/// niveau de la plupart des voix du salon.
pub const NIVEAU_VOIX_DEFAUT: f32 = 0.30;

/// Les deux versions de l'essai, prises trame par trame par le fil de
/// capture.
#[derive(Default)]
struct Essai {
    numero: u64,
    brute: Vec<f32>,
    envoyee: Vec<f32>,
    lecture: Option<VersionEssai>,
    /// Le volume mesuré (voir [`EtatEssai::Pret`]), une fois demandé.
    ecart_db: Option<f32>,
    /// L'égaliseur de sa voix au départ de l'enregistrement.
    egaliseur: Vec<egaliseur::Bande>,
    /// Le gain automatique au départ de l'enregistrement (son niveau visé).
    gain_auto: Option<f32>,
    /// Le spectre des deux versions, une fois demandé.
    analyse: Option<AnalyseEssai>,
}

impl Essai {
    /// Repart à vide, la place réservée d'avance : le fil de capture
    /// n'alloue rien en enregistrant.
    fn commencer(&mut self, numero: u64, egaliseur: Vec<egaliseur::Bande>, gain_auto: Option<f32>) {
        *self = Essai {
            numero,
            brute: Vec::with_capacity(ESSAI_ECHANTILLONS),
            envoyee: Vec::with_capacity(ESSAI_ECHANTILLONS),
            egaliseur,
            gain_auto,
            ..Essai::default()
        };
    }

    /// Ajoute une trame de chaque version ; vrai quand l'essai est complet.
    fn ajouter(&mut self, brute: &[f32], envoyee: &[f32]) -> bool {
        let place = ESSAI_ECHANTILLONS.saturating_sub(self.envoyee.len());
        self.brute.extend_from_slice(&brute[..brute.len().min(place)]);
        self.envoyee.extend_from_slice(&envoyee[..envoyee.len().min(place)]);
        self.envoyee.len() >= ESSAI_ECHANTILLONS
    }
}

/// Met une version de l'essai en lecture par le tampon de « M'écouter » :
/// mixée comme une voix, au volume des voix — pas à celui des
/// notifications, qu'on a pu baisser.
fn rejouer_essai(sh: &Shared, version: VersionEssai) {
    let mut e = sh.essai.lock().unwrap();
    if e.envoyee.is_empty() {
        return;
    }
    let pcm = match version {
        VersionEssai::Envoyee => e.envoyee.clone(),
        VersionEssai::Brute => au_meme_volume(&e.brute, &e.envoyee),
    };
    e.lecture = Some(version);
    let mut buf = sh.loopback_buf.lock().unwrap();
    buf.clear();
    buf.extend(pcm);
}

/// Le volume de sa voix dans l'essai, en dB au-dessus de celui d'une voix
/// réglée par défaut. Mesuré comme le gain automatique le mesure — la crête
/// de chaque trame — sur la voix : la trame au rang du quart le plus fort,
/// pour que les silences entre les phrases ne tirent pas la mesure vers le
/// bas.
fn ecart_au_defaut_db(x: &[f32]) -> f32 {
    let mut cretes: Vec<f32> =
        x.chunks(FRAME_SAMPLES).map(|t| t.iter().fold(0f32, |m, s| m.max(s.abs()))).collect();
    if cretes.is_empty() {
        return -120.0;
    }
    cretes.sort_by(|a, b| b.total_cmp(a));
    let voix = cretes[cretes.len() / 4];
    20.0 * (voix.max(1e-6) / NIVEAU_VOIX_DEFAUT).log10()
}

/// Le micro brut remis au volume de ce qui part. À l'oreille, le plus fort
/// paraît toujours le meilleur : la comparaison se fait à volume égal.
/// Mesuré sur la voix — la moitié la plus forte des trames —, pas sur les
/// silences, que la chaîne nettoie et que le brut garde.
fn au_meme_volume(brute: &[f32], reference: &[f32]) -> Vec<f32> {
    fn niveau_voix(x: &[f32]) -> f32 {
        let mut energies: Vec<f32> = x
            .chunks(FRAME_SAMPLES)
            .map(|t| t.iter().map(|s| s * s).sum::<f32>() / t.len() as f32)
            .collect();
        if energies.is_empty() {
            return 0.0;
        }
        energies.sort_by(|a, b| b.total_cmp(a));
        let fortes = &energies[..energies.len().div_ceil(2)];
        (fortes.iter().sum::<f32>() / fortes.len() as f32).sqrt()
    }
    let (b, r) = (niveau_voix(brute), niveau_voix(reference));
    let gain = if b > 1e-5 { (r / b).clamp(0.1, 30.0) } else { 1.0 };
    brute.iter().map(|s| soft_clip(s * gain)).collect()
}

/// Moniteur « s'écouter » : un aller-retour complet par le codec Opus,
/// indépendant du flux réseau, pour entendre le rendu réel.
struct Monitor {
    encoder: opus::Encoder,
    decoder: opus::Decoder,
    bitrate: i32,
    buf: [u8; VOICE_MAX_PACKET],
}

impl Monitor {
    fn new(bitrate: i32) -> Self {
        let mut encoder =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip)
                .expect("encodeur moniteur");
        let _ = encoder.set_bitrate(opus::Bitrate::Bits(bitrate));
        // Réglé comme l'émetteur (`Sender::new`) : la FEC intra-bande et la
        // perte annoncée poussent Opus vers SILK et l'hybride, là où il
        // aurait pris CELT — sans elles, on s'entendait avec un autre rendu
        // que celui qui part. Hors DRED, que le moniteur n'embarque pas.
        let _ = encoder.set_inband_fec(true);
        let _ = encoder.set_packet_loss_perc(perte_annoncee(bitrate, 0));
        let decoder =
            opus::Decoder::new(SAMPLE_RATE, opus::Channels::Mono).expect("décodeur moniteur");
        Self { encoder, decoder, bitrate, buf: [0; VOICE_MAX_PACKET] }
    }

    fn process(&mut self, frame: &[f32], bitrate: i32, out: &mut [f32; FRAME_SAMPLES]) {
        if bitrate != self.bitrate
            && self.encoder.set_bitrate(opus::Bitrate::Bits(bitrate)).is_ok()
        {
            self.bitrate = bitrate;
            let _ = self.encoder.set_packet_loss_perc(perte_annoncee(bitrate, 0));
        }
        let ok = self
            .encoder
            .encode_float(frame, &mut self.buf)
            .ok()
            .and_then(|n| self.decoder.decode_float(&self.buf[..n], out, false).ok())
            .is_some();
        if !ok {
            out.copy_from_slice(frame);
        }
    }
}

/// Écrêtage doux du mix : linéaire jusqu'à 85 %, compression progressive
/// au-delà — plusieurs voix fortes saturent en douceur au lieu de craquer.
fn soft_clip(x: f32) -> f32 {
    const KNEE: f32 = 0.85;
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        let over = (a - KNEE) / (1.0 - KNEE);
        x.signum() * (KNEE + (1.0 - KNEE) * over / (1.0 + over))
    }
}

/// Débruitage DeepFilterNet3 : réseau de neurones (inférence tract, pur
/// Rust), blocs de 480 échantillons à 48 kHz. Qualité très supérieure à
/// RNNoise, au prix de ~30 ms de lookahead et ~1 ms de CPU par bloc.
struct DeepDenoiser {
    model: df::tract::DfTract,
    /// Le modèle tel qu'au chargement : de quoi repartir d'un état propre
    /// sans tout recharger (voir `process`).
    vierge: df::tract::DfTract,
    inp: ndarray::Array2<f32>,
    out: ndarray::Array2<f32>,
    /// Une sortie invalide a déjà été journalisée : une fois suffit.
    invalide_signale: bool,
}

impl DeepDenoiser {
    fn new() -> anyhow::Result<Self> {
        let params = df::tract::RuntimeParams::default_with_ch(1);
        let model = df::tract::DfTract::new(df::tract::DfParams::default(), &params)
            .map_err(|e| anyhow::anyhow!("chargement DeepFilterNet : {e}"))?;
        anyhow::ensure!(model.sr as u32 == SAMPLE_RATE, "DeepFilterNet attend 48 kHz");
        let hop = model.hop_size;
        anyhow::ensure!(FRAME_SAMPLES.is_multiple_of(hop), "hop DeepFilterNet incompatible");
        Ok(Self {
            vierge: model.clone(),
            model,
            inp: ndarray::Array2::zeros((1, hop)),
            out: ndarray::Array2::zeros((1, hop)),
            invalide_signale: false,
        })
    }

    fn process(&mut self, frame: &mut [f32; FRAME_SAMPLES]) {
        let hop = self.inp.shape()[1];
        for block in frame.chunks_exact_mut(hop) {
            self.inp
                .row_mut(0)
                .as_slice_mut()
                .expect("layout contigu")
                .copy_from_slice(block);
            if self.model.process(self.inp.view(), self.out.view_mut()).is_err() {
                continue;
            }
            let sortie = self.out.row(0);
            let sortie = sortie.as_slice().expect("layout contigu");
            if sortie.iter().all(|s| s.is_finite()) {
                // Bornée, par sécurité, loin au-dessus de la pleine échelle :
                // le gain d'entrée peut y porter la voix, et c'est le limiteur
                // de fin de chaîne qui la ramène, en douceur — écrêter ici
                // couperait net ce qu'il sait arrondir.
                for (s, &d) in block.iter_mut().zip(sortie) {
                    *s = d.clamp(-4.0, 4.0);
                }
            } else {
                // Un NaN dans la sortie d'un réseau récurrent est aussi dans
                // son état : chaque bloc suivant en sortirait empoisonné, et
                // la voix partirait en bruit — ou en silence, selon ce qu'en
                // fait l'encodeur. Ce bloc passe tel qu'il est entré, et le
                // modèle repart de son état de chargement.
                self.model = self.vierge.clone();
                if !self.invalide_signale {
                    self.invalide_signale = true;
                    journal("débruitage DeepFilterNet : sortie invalide, modèle réinitialisé".into());
                }
            }
        }
    }
}

/// Un modèle neuronal chargé sur un fil à part, au premier besoin.
///
/// Le chargement (lecture du modèle, optimisation tract) prend de 160 à
/// 500 ms. Fait sur le fil de capture, comme jusqu'à la 0.1.51, il bloquait
/// la boucle pendant que le micro continuait de remplir sa file bornée : la
/// voix de ce temps-là partait à la poubelle, à chaque activation du mode.
/// Ici, la capture ne l'attend jamais — elle fait sans (le seuil
/// d'amplitude) jusqu'à ce qu'il soit prêt. Un échec n'est tenté qu'une fois.
///
/// Pour Silero seulement : DeepFilterNet garde des `Rc` dans son état (tract
/// n'en fait pas un type `Send`), il ne peut pas changer de fil. Lui est
/// chargé avant l'ouverture du micro (voir `capture_loop`).
enum EnFond<T> {
    Jamais,
    EnCours(std::sync::mpsc::Receiver<anyhow::Result<T>>),
    Pret(T),
    Echec,
}

impl<T: Send + 'static> EnFond<T> {
    /// Le modèle, s'il est prêt. Le premier appel lance le chargement ; les
    /// suivants rendent `Ok(None)` jusqu'à ce qu'il aboutisse. Un échec est
    /// rendu une fois (`Err`), puis c'est `Ok(None)` pour de bon.
    fn obtenir(
        &mut self,
        nom: &str,
        charger: fn() -> anyhow::Result<T>,
    ) -> anyhow::Result<Option<&mut T>> {
        if let EnFond::Jamais = self {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let lance = std::thread::Builder::new()
                .name(format!("ki-{nom}"))
                .spawn(move || {
                    let _ = tx.send(charger());
                });
            match lance {
                Ok(_) => *self = EnFond::EnCours(rx),
                Err(e) => {
                    *self = EnFond::Echec;
                    return Err(anyhow::anyhow!("fil de chargement : {e}"));
                }
            }
        }
        if let EnFond::EnCours(rx) = self {
            match rx.try_recv() {
                Ok(Ok(modele)) => *self = EnFond::Pret(modele),
                Ok(Err(e)) => {
                    *self = EnFond::Echec;
                    return Err(e);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(None),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    *self = EnFond::Echec;
                    return Err(anyhow::anyhow!("le chargement s'est interrompu"));
                }
            }
        }
        match self {
            EnFond::Pret(modele) => Ok(Some(modele)),
            _ => Ok(None),
        }
    }
}

/// Chargement paresseux de DeepFilterNet : le modèle (~2 Mo, planification
/// tract comprise) n'est chargé que si le mode est activé. En cas d'échec,
/// on n'essaie qu'une fois — RNNoise tient alors la place.
///
/// Sur le fil de capture, faute de pouvoir le déplacer (voir `EnFond`) :
/// c'est pourquoi `capture_loop` l'appelle AVANT d'ouvrir le micro quand le
/// mode est déjà choisi. Seule une bascule en pleine session le charge micro
/// ouvert, et y laisse une fois une fraction de seconde de voix.
#[derive(Default)]
struct LazyDeep {
    state: Option<Option<Box<DeepDenoiser>>>,
}

impl LazyDeep {
    fn get_or_init(&mut self) -> Option<&mut DeepDenoiser> {
        self.state
            .get_or_insert_with(|| match DeepDenoiser::new() {
                Ok(d) => {
                    tracing::info!("DeepFilterNet3 chargé (débruitage studio)");
                    Some(Box::new(d))
                }
                Err(e) => {
                    tracing::error!("{e:#} — repli sur RNNoise");
                    None
                }
            })
            .as_deref_mut()
    }
}

/// Taille de bloc RNNoise : 10 ms à 48 kHz.
const RN_FRAME: usize = 480;

/// Suppression de bruit RNNoise sur des trames de 20 ms à 48 kHz.
/// RNNoise travaille par blocs de 10 ms (480 échantillons) et attend des
/// amplitudes à l'échelle i16 — d'où les conversions.
struct Denoiser {
    state: Box<nnnoiseless::DenoiseState<'static>>,
    scaled: [f32; RN_FRAME],
    out: [f32; RN_FRAME],
}

impl Denoiser {
    fn new() -> Self {
        assert_eq!(nnnoiseless::DenoiseState::FRAME_SIZE, RN_FRAME);
        Self {
            state: nnnoiseless::DenoiseState::new(),
            scaled: [0.0; RN_FRAME],
            out: [0.0; RN_FRAME],
        }
    }

    fn process(&mut self, frame: &mut [f32; FRAME_SAMPLES]) {
        // `as_chunks_mut` et non `chunks_exact_mut` : la taille étant connue à
        // la compilation, chaque moitié arrive comme un tableau de taille
        // fixe plutôt qu'une tranche. Le compilateur n'a donc plus de borne à
        // vérifier, et le reste — vide ici, `FRAME_SAMPLES` étant un multiple
        // de `RN_FRAME` — est rendu séparément au lieu d'être silencieusement
        // ignoré.
        let (moities, _reste) = frame.as_chunks_mut::<RN_FRAME>();
        for half in moities {
            for (dst, &src) in self.scaled.iter_mut().zip(half.iter()) {
                *dst = src * 32767.0;
            }
            self.state.process_frame(&mut self.out, &self.scaled);
            // Bornée loin au-dessus de la pleine échelle, comme DeepFilterNet :
            // le gain d'entrée peut y porter la voix, et c'est le limiteur de
            // fin de chaîne qui la ramène en douceur — écrêter ici à ±1
            // coupait net les syllabes fortes d'un micro chaud.
            for (dst, &src) in half.iter_mut().zip(self.out.iter()) {
                *dst = (src / 32767.0).clamp(-4.0, 4.0);
            }
        }
    }
}

/// Le micro part-il vers les autres pour cette trame ?
///
/// Armé (push-to-talk tenu, mode ouvert, ou activation vocale), et — en
/// activation vocale — une voix entendue depuis moins que le maintien.
///
/// Et jamais pendant « M'écouter » : c'est un essai privé. Le retour sort
/// des oreillettes, et le micro le reprend — d'autant plus qu'il est
/// amplifié : les autres entendaient chaque phrase revenir en écho, et
/// l'écho se reprenait lui-même dans le retour, en cascade. L'annulateur
/// d'écho n'y peut rien : cet écho-là tombe toujours pendant qu'on parle,
/// le seul moment où il n'apprend pas.
fn micro_ouvert(arme: bool, essai_prive: bool, voix_recente: bool) -> bool {
    arme && !essai_prive && voix_recente
}

/// Mode test : sinusoïde 440 Hz, cadencée à 20 ms, sans matériel audio.
fn tone_loop(sh: Arc<Shared>, user_id: u64, bitrate: i32, send: DatagramSend) {
    let Ok(mut sender) = Sender::new(user_id, bitrate, send) else {
        tracing::error!("création encodeur Opus impossible");
        return;
    };
    let mut phase = 0f32;
    let step = 2.0 * std::f32::consts::PI * 440.0 / SAMPLE_RATE as f32;
    let mut frame = [0f32; FRAME_SAMPLES];
    let start = Instant::now();
    let mut sent_frames = 0u64;

    while !is_shutdown(&sh) {
        let armed = arme(&sh);
        sh.sending.store(armed, Ordering::Relaxed);
        if armed {
            for s in frame.iter_mut() {
                *s = phase.sin() * 0.2;
                phase = (phase + step) % (2.0 * std::f32::consts::PI);
            }
            sender.send_frame(&sh, &frame);
        }
        // Cadence exacte : la (n+1)-ième trame part à start + n*20 ms.
        sent_frames += 1;
        let next = start + Duration::from_millis(20 * sent_frames);
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
}

/// Replie en mono, en allouant. Réservé aux chemins **froids** — le
/// chargement des effets sonores, une fois au démarrage. Le chemin temps réel
/// passe par `fold_mono_into`, qui n'alloue pas.
pub(crate) fn to_mono(data: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return data.to_vec();
    }
    data.chunks_exact(channels)
        .map(|c| c.iter().sum::<f32>() / channels as f32)
        .collect()
}

/// Convertit et replie en mono **dans un tampon fourni**, en une passe.
///
/// C'étaient deux fonctions et deux allocations : une pour convertir en f32,
/// une pour replier. Sur le fil temps réel de la capture, cent fois par
/// seconde. Ici, ni l'une ni l'autre — le tampon vient du recyclage.
fn fold_mono_into<T>(data: &[T], channels: usize, out: &mut Vec<f32>)
where
    T: cpal::SizedSample + dasp_sample::ToSample<f32>,
{
    out.clear();
    if channels <= 1 {
        out.extend(data.iter().map(|s| s.to_sample::<f32>()));
        return;
    }
    out.extend(
        data.chunks_exact(channels)
            .map(|c| c.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / channels as f32),
    );
}

/// Construit le flux d'entrée quel que soit le format d'échantillons du
/// périphérique, en convertissant vers f32.
fn build_input_stream(
    device: &cpal::Device,
    supported: &cpal::SupportedStreamConfig,
    channels: usize,
    tx: ChunkTx,
    alive: Arc<AtomicBool>,
) -> anyhow::Result<cpal::Stream> {
    coupe::permise()?;
    fn build<T>(
        device: &cpal::Device,
        config: &cpal::StreamConfig,
        channels: usize,
        tx: ChunkTx,
        alive: Arc<AtomicBool>,
    ) -> anyhow::Result<cpal::Stream>
    where
        T: cpal::SizedSample + dasp_sample::ToSample<f32>,
    {
        let stream = device.build_input_stream(
            *config,
            move |data: &[T], _: &_| {
                let mut buf = tx.take(data.len() / channels.max(1));
                fold_mono_into(data, channels, &mut buf);
                let _ = tx.send(buf);
            },
            // Signaler la panne, et pas seulement l'écrire : sans ce
            // drapeau, débrancher le micro le laissait mort jusqu'au
            // redémarrage de l'application. Une seule entrée de journal par
            // panne — le rappel peut se répéter tant que le flux agonise.
            move |e| {
                if alive.swap(false, Ordering::Relaxed) {
                    tracing::warn!("erreur flux micro : {e}");
                    journal(format!("erreur du flux micro : {e}"));
                }
            },
            None,
        )?;
        Ok(stream)
    }

    use cpal::SampleFormat as SF;
    let config = supported.config();
    let a = alive;
    match supported.sample_format() {
        SF::F32 => build::<f32>(device, &config, channels, tx, a),
        SF::I16 => build::<i16>(device, &config, channels, tx, a),
        SF::I32 => build::<i32>(device, &config, channels, tx, a),
        SF::I24 => build::<cpal::I24>(device, &config, channels, tx, a),
        SF::U16 => build::<u16>(device, &config, channels, tx, a),
        SF::F64 => build::<f64>(device, &config, channels, tx, a),
        SF::I8 => build::<i8>(device, &config, channels, tx, a),
        SF::U8 => build::<u8>(device, &config, channels, tx, a),
        fmt => bail!("format micro non géré : {fmt:?}"),
    }
}

// ---------------------------------------------------------------------------
// Lecture
// ---------------------------------------------------------------------------

fn playback_loop(
    sh: Arc<Shared>,
    device_name: Option<String>,
    native: bool,
    robust: bool,
) -> anyhow::Result<()> {
    #[cfg(windows)]
    wasapi::ensure_notifications();
    // Même surveillance qu'à la capture : un casque débranché, ou qui sort
    // de veille, emporte le flux de sortie sans que rien ne le relance —
    // on n'entendait alors plus personne jusqu'au redémarrage.
    'device: while !is_shutdown(&sh) {
        let opened = open_output(&sh, device_name.as_deref(), native, robust);
        let (stream, alive, ticks, fallback) = match opened {
            Ok(parts) => {
                // Comme au micro : un repli est signalé, sinon le son sortait
                // des haut-parleurs du portable sans que rien ne l'explique.
                sh.output_lost.store(false, Ordering::Relaxed);
                sh.output_fallback.store(parts.3, Ordering::Relaxed);
                parts
            }
            Err(e) => {
                if !sh.output_lost.swap(true, Ordering::Relaxed) {
                    tracing::warn!("sortie audio indisponible : {e:#} — nouvelle tentative");
                    journal(format!("sortie indisponible : {e:#} — tentatives en cours"));
                }
                sleep_unless_shutdown(&sh, Duration::from_millis(1000));
                continue 'device;
            }
        };

        // Le flux vit tant que la carte son réclame des échantillons. On
        // surveille ces demandes : un pilote peut cesser d'appeler sans
        // jamais signaler d'erreur.
        let mut last_seen = ticks.load(Ordering::Relaxed);
        let mut idle_rounds = 0u32;
        let mut last_probe = Instant::now();
        let my_epoch = sh.audio_reset.load(Ordering::Relaxed);
        let my_signature = device_signature(device_name.as_deref(), false, native);
        let mut my_gen = native_generation();
        while !is_shutdown(&sh) {
            // Écourtée à l'arrêt : sinon quitter le vocal attendrait jusqu'à
            // une demi-seconde derrière cette surveillance.
            sleep_unless_shutdown(&sh, Duration::from_millis(500));
            // Réinitialisation demandée : rouvrir, comme un rebranchement.
            if sh.audio_reset.load(Ordering::Relaxed) != my_epoch {
                tracing::info!("réinitialisation audio demandée — réouverture de la sortie");
                journal("réinitialisation demandée — réouverture de la sortie".into());
                drop(stream);
                continue 'device;
            }
            // Comme à la capture : sonde accélérée après un événement de
            // périphériques signalé par Windows.
            let gen_now = native_generation();
            let probe_after = if gen_now != my_gen {
                Duration::from_millis(300)
            } else {
                Duration::from_secs(3)
            };
            if last_probe.elapsed() > probe_after {
                last_probe = Instant::now();
                my_gen = gen_now;
                // Retour du casque demandé : on le reprend, le repli n'étant
                // qu'un pis-aller que rien d'autre ne viendrait interrompre.
                if fallback {
                    if let Some(wanted) = device_name.as_deref() {
                        if device_present(&cpal::default_host(), wanted, false) {
                            tracing::info!("sortie « {wanted} » de retour — reprise");
                            journal(format!("sortie « {wanted} » de retour — reprise"));
                            drop(stream);
                            continue 'device;
                        }
                    }
                }
                // Périphérique ou format modifié (jeu qui se lance ou se
                // ferme, Synapse qui rebrasse) : le flux peut jouer dans le
                // vide sans une erreur — le zombie qui obligeait à
                // débrancher/rebrancher le casque. On rouvre nous-mêmes.
                let now_sig = device_signature(device_name.as_deref(), false, native);
                if now_sig != my_signature {
                    tracing::warn!(
                        "sortie : périphérique ou format modifié ({:?} -> {:?}) — réouverture",
                        my_signature,
                        now_sig
                    );
                    journal(format!(
                        "sortie : périphérique ou format modifié ({} -> {}) — réouverture",
                        my_signature.as_deref().unwrap_or("absent"),
                        now_sig.as_deref().unwrap_or("absent"),
                    ));
                    drop(stream);
                    continue 'device;
                }
            }
            let now = ticks.load(Ordering::Relaxed);
            idle_rounds = if now == last_seen { idle_rounds + 1 } else { 0 };
            last_seen = now;
            if !alive.load(Ordering::Relaxed) || idle_rounds >= 4 {
                if !sh.output_lost.swap(true, Ordering::Relaxed) {
                    tracing::warn!("sortie audio perdue — réouverture");
                    journal("sortie perdue (la carte ne réclame plus) — réouverture".into());
                }
                drop(stream);
                sleep_unless_shutdown(&sh, Duration::from_millis(500));
                continue 'device;
            }
        }
        break 'device;
    }
    sh.output_lost.store(false, Ordering::Relaxed);
    Ok(())
}

/// Encours maximal de la voix vers les jeux : au-delà, les plus vieux
/// échantillons partent. Les horloges du micro et du câble virtuel ne battent
/// pas pareil ; sans borne, le retard grandirait sans fin.
const MICRO_JEUX_MAX: usize = SAMPLE_RATE as usize * 120 / 1000;
/// L'avance avant de jouer : la capture dépose par trames de 20 ms, la sortie
/// tire par dizaines de millisecondes — deux trames d'avance absorbent le
/// décalage sans hacher.
const MICRO_JEUX_AVANCE: usize = 2 * FRAME_SAMPLES;

/// Le micro pour les jeux : la voix traitée (débruitage, gain automatique,
/// compression, limiteur) envoyée dans un câble virtuel — VB-Cable — qu'un
/// jeu prend pour micro. Valorant n'a pas de réduction de bruit ; ki-chat si.
///
/// Surveillé comme la sortie casque, en plus simple : un câble perdu (pilote
/// désinstallé, périphérique désactivé) est réessayé toutes les 3 s. Et
/// **jamais de repli** : un câble introuvable n'ouvre rien — retomber sur la
/// sortie par défaut enverrait sa propre voix dans son casque.
fn boucle_micro_jeux(sh: Arc<Shared>, cable: String, native: bool) {
    let mut deja_dit = false;
    'cable: while !is_shutdown(&sh) {
        let ticks = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (flux, vivant) = match ouvrir_micro_jeux(&sh, &cable, native, ticks.clone()) {
            Ok(parts) => parts,
            Err(e) => {
                if !deja_dit {
                    tracing::warn!("micro pour les jeux : {e:#}");
                    journal(format!("micro pour les jeux indisponible : {e:#} — nouvelles tentatives"));
                    deja_dit = true;
                }
                sleep_unless_shutdown(&sh, Duration::from_secs(3));
                continue 'cable;
            }
        };
        deja_dit = false;
        sh.micro_jeux_buf.lock().unwrap().clear();
        sh.micro_jeux_actif.store(true, Ordering::Relaxed);
        journal(format!("micro pour les jeux : la voix part vers « {cable} »"));
        let mut vu = ticks.load(Ordering::Relaxed);
        let mut immobile = 0u32;
        while !is_shutdown(&sh) {
            sleep_unless_shutdown(&sh, Duration::from_millis(500));
            let maintenant = ticks.load(Ordering::Relaxed);
            immobile = if maintenant == vu { immobile + 1 } else { 0 };
            vu = maintenant;
            if !vivant.load(Ordering::Relaxed) || immobile >= 4 {
                journal(format!("micro pour les jeux : « {cable} » ne répond plus — réouverture"));
                sh.micro_jeux_actif.store(false, Ordering::Relaxed);
                drop(flux);
                sleep_unless_shutdown(&sh, Duration::from_secs(1));
                continue 'cable;
            }
        }
        drop(flux);
        break;
    }
    sh.micro_jeux_actif.store(false, Ordering::Relaxed);
}

/// Ouvre la sortie vers le câble virtuel, sans repli (voir
/// `boucle_micro_jeux`). Rend le flux et son drapeau de vie.
fn ouvrir_micro_jeux(
    sh: &Arc<Shared>,
    cable: &str,
    native: bool,
    ticks: Arc<std::sync::atomic::AtomicU64>,
) -> anyhow::Result<(OutputStream, Arc<AtomicBool>)> {
    #[cfg(windows)]
    if native {
        let alive = Arc::new(AtomicBool::new(true));
        let (sh_w, ticks_w) = (sh.clone(), ticks.clone());
        match wasapi::open_output(
            Some(cable),
            move |rate| writer_micro_jeux(sh_w, ticks_w, rate),
            alive.clone(),
            false,
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
        ) {
            // Un repli a ouvert la sortie par défaut : refermée aussitôt, et
            // sans avoir rien joué — la file reste vide tant que le drapeau
            // d'activité n'est pas posé.
            Ok((_, true)) => anyhow::bail!("« {cable} » introuvable"),
            Ok((flux, false)) => return Ok((OutputStream::Native(flux), alive)),
            Err(e) => {
                tracing::warn!("micro pour les jeux natif indisponible : {e:#} — repli sur cpal");
            }
        }
    }
    #[cfg(not(windows))]
    let _ = native;
    let host = cpal::default_host();
    let (device, repli) = pick_device(&host, Some(cable), false);
    anyhow::ensure!(!repli, "« {cable} » introuvable");
    let device = device.context("aucune sortie")?;
    let supported = device.default_output_config().context("configuration du câble")?;
    let rate = supported.sample_rate();
    let channels = supported.channels() as usize;
    let alive = Arc::new(AtomicBool::new(true));
    let stream = build_output_stream(
        &device,
        &supported,
        channels,
        writer_micro_jeux(sh.clone(), ticks, rate),
        alive.clone(),
    )?;
    stream.play()?;
    Ok((OutputStream::Cpal(stream), alive))
}

/// Le fournisseur de la sortie du câble : la voix traitée, au milieu des deux
/// canaux, et rien d'autre.
fn writer_micro_jeux(
    sh: Arc<Shared>,
    ticks: Arc<std::sync::atomic::AtomicU64>,
    rate: u32,
) -> impl FnMut(&mut [f32]) + Send + 'static {
    let mut lecteur = RetourVoix::avec_avance(rate, MICRO_JEUX_AVANCE);
    move |out: &mut [f32]| {
        ticks.fetch_add(1, Ordering::Relaxed);
        out.fill(0.0);
        let (paires, _) = out.as_chunks_mut::<2>();
        let mut buf = sh.micro_jeux_buf.lock().unwrap();
        lecteur.jouer(&mut buf, paires, 1.0);
    }
}

/// Ouvre la sortie audio. Rend le flux, le drapeau de vie posé par le
/// rappel d'erreur, et un compteur d'appels du rappel de données.
/// Le dernier membre dit qu'on tourne sur un périphérique de repli.
type OpenedOutput =
    (OutputStream, Arc<AtomicBool>, Arc<std::sync::atomic::AtomicU64>, bool);

fn open_output(
    sh: &Arc<Shared>,
    device_name: Option<&str>,
    native: bool,
    robust: bool,
) -> anyhow::Result<OpenedOutput> {
    let sh = sh.clone();
    // Compteur d'appels du fournisseur d'échantillons : c'est lui qui révèle
    // un pilote devenu muet sans le dire.
    let ticks = Arc::new(std::sync::atomic::AtomicU64::new(0));

    // Moteur natif d'abord, s'il est demandé ; toute erreur fait retomber
    // sur cpal dans la foulée — au pire, on se comporte comme avant.
    #[cfg(windows)]
    if native {
        let alive = Arc::new(AtomicBool::new(true));
        let sh_w = sh.clone();
        let ticks_w = ticks.clone();
        match wasapi::open_output(
            device_name,
            move |rate| output_writer(sh_w, ticks_w, rate),
            alive.clone(),
            robust,
            sh.counters.sortie_a_sec.clone(),
        ) {
            Ok((stream, fallback)) => {
                return Ok((OutputStream::Native(stream), alive, ticks, fallback));
            }
            Err(e) => {
                tracing::warn!("sortie native indisponible : {e:#} — repli sur cpal");
                journal_if_new(format!(
                    "moteur natif indisponible (sortie) : {e:#} — repli cpal"
                ));
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (native, robust);
    let host = cpal::default_host();
    let (device, fallback) = pick_device(&host, device_name, false);
    if fallback {
        if let Some(name) = device_name {
            tracing::warn!("sortie « {name} » introuvable, retour au défaut");
        }
    }
    let device = device.context("aucun périphérique de sortie audio trouvé")?;
    let supported = device.default_output_config().context("config sortie")?;
    let out_rate = supported.sample_rate();
    let channels = supported.channels() as usize;
    tracing::info!(
        "sortie : {} ({} Hz, {} canaux)",
        nom_peripherique(&device).unwrap_or_default(),
        out_rate,
        channels
    );
    journal(format!(
        "sortie ouverte : {} ({} Hz, {} canaux){}",
        nom_peripherique(&device).unwrap_or_default(),
        out_rate,
        channels,
        if fallback { " — repli, le périphérique réglé est introuvable" } else { "" },
    ));

    let write_frames = output_writer(sh.clone(), ticks.clone(), out_rate);
    let alive = Arc::new(AtomicBool::new(true));
    let stream =
        build_output_stream(&device, &supported, channels, write_frames, alive.clone())?;
    stream.play()?;
    Ok((OutputStream::Cpal(stream), alive, ticks, fallback))
}

/// Fabrique le fournisseur d'échantillons de la sortie : `n` échantillons
/// mono, tirés du mix 48 kHz puis rééchantillonnés vers `out_rate`. Une
/// fabrique, et non une fermeture toute prête : la fréquence réelle du flux
/// n'est connue qu'une fois le périphérique ouvert, quel que soit le moteur.
/// Fabrique le producteur du mix de sortie.
///
/// Il **écrit dans un tampon fourni** et n'en rend aucun. Il rendait un
/// `Vec` : une allocation par rappel, donc une prise du verrou de tas de
/// Windows sur un fil temps réel, que se disputent l'interface, le réseau et
/// la capture. Ce n'est pas le temps de l'allocation qui coûte — c'est
/// l'attente possible derrière quelqu'un d'autre, et une attente sur le fil
/// de sortie s'entend.
/// Le mélangeur de sortie. Il rend des trames **stéréo entrelacées** (deux
/// f32 par trame) : la voix, les effets, la vidéo sont mono et vont au
/// milieu ; le son du jeu d'un stream, lui, arrive en stéréo et garde ses
/// deux côtés — c'est ce qui manquait au spectateur (PLAN-STREAM.md, S4).
fn output_writer(
    sh_cb: Arc<Shared>,
    ticks_cb: Arc<std::sync::atomic::AtomicU64>,
    out_rate: u32,
) -> impl FnMut(&mut [f32]) + Send + 'static {
    // Rééchantillonne le mix 48 kHz vers la fréquence du périphérique : un
    // rééchantillonneur par canal, nourris à l'identique, ils rendent le
    // même nombre d'échantillons.
    let ratio = SAMPLE_RATE as f64 / out_rate as f64;
    let mut res_gauche = CubicResampler::new(ratio);
    let mut res_droite = CubicResampler::new(ratio);
    // Tampons de travail alloués une fois : ce chemin est temps réel.
    let mut gauche: Vec<f32> = Vec::new();
    let mut droite: Vec<f32> = Vec::new();
    // Le retour local (« s'écouter ») a pris son avance (voir plus bas).
    let mut retour_amorce = false;
    // Le retour de sa voix (sidetone), lu au rythme de la carte son.
    let mut retour = RetourVoix::new(out_rate);
    let mut retour_par_trames = false;
    // L'égaliseur des voix, refait quand l'interface change ses gains.
    let mut egaliseur = egaliseur::Egaliseur::new(&sh_cb.egaliseur.lock().unwrap());
    let mut egaliseur_gen = sh_cb.egaliseur_gen.load(Ordering::Relaxed);
    move |out: &mut [f32]| {
        let frames = out.len() / 2;
        ticks_cb.fetch_add(1, Ordering::Relaxed);
        // Tire du 48 kHz mixé tant que le rééchantillonneur en réclame.
        while !res_gauche.can_pull(frames) {
            let mut mix = [0f32; FRAME_SAMPLES];
            let mut any = false;
            let mut trous = 0u64;
            {
                // Fil temps réel : on ne touche qu'aux tampons déjà décodés.
                // Le verrou de la carte n'est tenu que le temps de la
                // parcourir, et celui de chaque tampon que le temps d'y puiser
                // des échantillons — jamais derrière un décodage.
                let volumes = sh_cb.volumes.lock().unwrap();
                let playouts = sh_cb.playouts.lock().unwrap();
                // Le même volume pour tous, les cris adoucis : voix par voix
                // — jamais sur le bot musique, dont un traitement de voix
                // écraserait la musique.
                let voix = jitter::Ecoute {
                    egaliser: sh_cb.voix_egales.load(Ordering::Relaxed),
                    adoucir: sh_cb.adoucir_cris.load(Ordering::Relaxed),
                };
                for (id, playout) in playouts.iter() {
                    let gain = volumes.get(id).copied().unwrap_or(1.0);
                    let ecoute = if *id == ki_protocol::MUSIQUE_ID { Default::default() } else { voix };
                    // Le verrou est déjà tenu pour mixer : on relève les
                    // trous dans la foulée, sans second verrouillage sur le
                    // chemin temps réel.
                    let mut p = playout.lock().unwrap();
                    any |= p.mix_into(&mut mix, gain, ecoute);
                    trous += p.take_starvations();
                }
            }
            // Le robinet de l'enregistreur de clips : les copains seuls,
            // avant les effets, le son du jeu, la vidéo et le volume.
            if any {
                if let Some(r) = sh_cb.robinet_copains.lock().unwrap().as_ref() {
                    r(&mix);
                }
            }
            // L'égaliseur, sur les voix seules : ni « M'écouter » (ce qu'on
            // s'entend dire doit rester ce que les autres entendent), ni les
            // effets. Sans voix, la trame reste à zéro strict — la veille de
            // la sortie en dépend, et des filtres qui s'éteignent n'y arrivent
            // jamais — et les filtres repartent de zéro.
            let gen = sh_cb.egaliseur_gen.load(Ordering::Relaxed);
            if gen != egaliseur_gen {
                egaliseur_gen = gen;
                egaliseur.regler(&sh_cb.egaliseur.lock().unwrap());
            }
            if any {
                egaliseur.traiter_trame(&mut mix);
                if sh_cb.analyse_source.load(Ordering::Relaxed) == ANALYSE_VOIX {
                    pousser_borne(&sh_cb.analyse, &mix, ANALYSE_MAX);
                }
            } else {
                egaliseur.reinitialiser();
            }
            // Retour local : test micro (« s'écouter ») et son de test.
            //
            // Amorcé comme une voix reçue : deux trames d'avance avant de
            // jouer, et de nouveau après un trou. Il se jouait au fil de
            // l'eau, et quand la sortie réclamait sa trame juste avant que
            // la capture ne livre la sienne, la trame partait à moitié
            // vide : « s'écouter » craquait, alors que la voix émise était
            // propre — le test trompait sur ce que les autres entendent.
            {
                let mut loopback = sh_cb.loopback_buf.lock().unwrap();
                if !retour_amorce && loopback.len() >= 2 * FRAME_SAMPLES {
                    retour_amorce = true;
                }
                if retour_amorce {
                    for o in mix.iter_mut() {
                        match loopback.pop_front() {
                            Some(s) => *o += s,
                            None => {
                                retour_amorce = false;
                                break;
                            }
                        }
                    }
                }
            }
            // Effets sonores (notifications, tonalité de test) : mixés avant
            // le volume général, pour que baisser le son baisse aussi les
            // notifications — et écrêtés avec le reste plutôt qu'après.
            {
                let mut fx = sh_cb.effects_buf.lock().unwrap();
                if !fx.is_empty() {
                    let gain = load_f32(&sh_cb.effects_gain);
                    for o in mix.iter_mut() {
                        match fx.pop_front() {
                            Some(s) => *o += s * gain,
                            None => break,
                        }
                    }
                }
            }
            // Le son du jeu d'un stream que l'on regarde : même traitement
            // que les effets, avant le volume général et le limiteur — mais
            // en stéréo, chaque côté à sa place.
            let mut jeu_gauche = [0f32; FRAME_SAMPLES];
            let mut jeu_droite = [0f32; FRAME_SAMPLES];
            {
                let mut aux = sh_cb.aux_buf.lock().unwrap();
                if !aux.is_empty() {
                    let gain = load_f32(&sh_cb.aux_gain);
                    for (g, d) in jeu_gauche.iter_mut().zip(jeu_droite.iter_mut()) {
                        let (Some(sg), Some(sd)) = (aux.pop_front(), aux.pop_front()) else {
                            break;
                        };
                        *g = sg * gain;
                        *d = sd * gain;
                    }
                }
            }
            // Le son d'une vidéo de la visionneuse : même place que les
            // effets et le son du jeu — avant le volume général et le
            // limiteur, et vu par l'annulateur d'écho.
            sh_cb.medias.mixer_dans(&mut mix, medias::Consommateur::Moteur);
            // Volume de sortie global + limiteur doux (anti-saturation quand
            // plusieurs voix fortes se superposent), par canal.
            let out_gain = load_f32(&sh_cb.output_gain);
            let mut g = [0f32; FRAME_SAMPLES];
            let mut d = [0f32; FRAME_SAMPLES];
            for i in 0..FRAME_SAMPLES {
                g[i] = soft_clip((mix[i] + jeu_gauche[i]) * out_gain);
                d[i] = soft_clip((mix[i] + jeu_droite[i]) * out_gain);
            }
            // Copie pour l'annulateur d'écho : ce qui part aux haut-parleurs,
            // ramené en mono — le « lointain » que la capture va soustraire.
            // Y compris le silence : le filtre vit de la continuité du
            // signal, pas seulement de ses pics.
            if sh_cb.aec.load(Ordering::Relaxed) {
                let mut far = sh_cb.aec_far.lock().unwrap();
                far.extend(g.iter().zip(d.iter()).map(|(a, b)| (a + b) * 0.5));
                while far.len() > AEC_FAR_MAX {
                    far.pop_front();
                }
            }
            if any {
                // De la voix distante part réellement vers la carte son.
                sh_cb.counters.played.fetch_add(FRAME_SAMPLES as u64, Ordering::Relaxed);
            }
            // Une seule écriture atomique par trame, et seulement s'il y a
            // eu quelque chose à dire : le chemin propre ne paie rien.
            if trous > 0 {
                sh_cb.counters.underruns.fetch_add(trous, Ordering::Relaxed);
            }
            res_gauche.push(&g);
            res_droite.push(&d);
        }
        if gauche.len() < frames {
            gauche.resize(frames, 0.0);
            droite.resize(frames, 0.0);
        }
        res_gauche.pull(&mut gauche[..frames]);
        res_droite.pull(&mut droite[..frames]);
        let (paires, _) = out.as_chunks_mut::<2>();
        for (i, paire) in paires.iter_mut().enumerate() {
            paire[0] = gauche[i];
            paire[1] = droite[i];
        }
        // Le retour de sa voix, ajouté en tout dernier, au rythme de la carte
        // son : ni trame de 20 ms ni rééchantillonneur du mix entre le micro
        // et l'oreille — tout l'écart avec « M'écouter ». Hors du signal
        // « lointain » de l'annulateur d'écho, qui n'a rien à en apprendre :
        // ce retour ne se joue qu'au casque.
        if sh_cb.retour_voix.load(Ordering::Relaxed) {
            let par_trames = sh_cb.retour_par_trames.load(Ordering::Relaxed);
            if par_trames != retour_par_trames {
                retour_par_trames = par_trames;
                let avance = if par_trames { 2 * FRAME_SAMPLES } else { RETOUR_AMORCE };
                retour = RetourVoix::avec_avance(out_rate, avance);
            }
            let gain = load_f32(&sh_cb.retour_voix_gain);
            let mut buf = sh_cb.retour_voix_buf.lock().unwrap();
            retour.jouer(&mut buf, paires, gain);
        } else {
            retour = RetourVoix::new(out_rate);
            retour_par_trames = false;
        }
    }
}

/// Encours maximal du retour de voix : au-delà, les plus vieux échantillons
/// partent. Le retour ne doit jamais accumuler de latence, quitte à sauter
/// quelques millisecondes quand micro et sortie dérivent l'un de l'autre.
const RETOUR_MAX: usize = SAMPLE_RATE as usize * 40 / 1000;
/// Ce qu'il faut d'avance avant de jouer : un bloc de capture, pour ne pas
/// tomber à sec à chaque rappel quand les deux horloges se croisent.
const RETOUR_AMORCE: usize = SAMPLE_RATE as usize * 10 / 1000;

/// Dépose de l'audio 48 kHz dans une file lue par une sortie, encours borné
/// à `max` : au-delà, les plus vieux échantillons partent.
fn pousser_borne(file: &Mutex<std::collections::VecDeque<f32>>, bloc: &[f32], max: usize) {
    let mut buf = file.lock().unwrap();
    buf.extend(bloc.iter().copied());
    let exces = buf.len().saturating_sub(max);
    if exces > 0 {
        buf.drain(..exces);
    }
}

/// Dépose de la voix (48 kHz) pour le retour. Par trames, l'encours doit
/// en tenir plus d'une : deux d'avance, deux de marge.
fn pousser_retour(sh: &Shared, bloc: &[f32], par_trames: bool) {
    let max = if par_trames { 4 * FRAME_SAMPLES } else { RETOUR_MAX };
    pousser_borne(&sh.retour_voix_buf, bloc, max);
}

/// La lecture d'une file de voix 48 kHz côté sortie — le retour de voix, le
/// micro pour les jeux : lue à la fréquence de la carte son (interpolation
/// linéaire — c'est de la voix, pas de la musique), réamorcée après chaque
/// famine.
struct RetourVoix {
    /// Pas de lecture, en échantillons 48 kHz par échantillon de sortie.
    pas: f64,
    /// Position fractionnaire dans le tampon.
    position: f64,
    amorce: bool,
    /// L'avance à prendre avant de jouer (et après une famine).
    avance: usize,
}

impl RetourVoix {
    fn new(out_rate: u32) -> Self {
        Self::avec_avance(out_rate, RETOUR_AMORCE)
    }

    fn avec_avance(out_rate: u32, avance: usize) -> Self {
        Self { pas: SAMPLE_RATE as f64 / out_rate.max(1) as f64, position: 0.0, amorce: false, avance }
    }

    /// Ajoute le retour à des paires stéréo, au milieu, puis rend au tampon
    /// ce qui a été lu.
    fn jouer(&mut self, buf: &mut std::collections::VecDeque<f32>, paires: &mut [[f32; 2]], gain: f32) {
        if !self.amorce {
            if buf.len() < self.avance {
                return;
            }
            self.amorce = true;
            self.position = 0.0;
        }
        for paire in paires.iter_mut() {
            let i = self.position as usize;
            if i + 1 >= buf.len() {
                // À sec : on attendra la prochaine avance plutôt que de
                // hacher chaque rappel.
                self.amorce = false;
                break;
            }
            let frac = (self.position - i as f64) as f32;
            let s = (buf[i] + (buf[i + 1] - buf[i]) * frac) * gain;
            paire[0] = (paire[0] + s).clamp(-1.0, 1.0);
            paire[1] = (paire[1] + s).clamp(-1.0, 1.0);
            self.position += self.pas;
        }
        let lus = (self.position as usize).min(buf.len());
        buf.drain(..lus);
        self.position -= lus as f64;
    }
}

/// L'échantillon de la voie `c` d'un périphérique à `channels` voies, pour
/// la trame `frame` d'un bloc stéréo entrelacé : gauche et droite sur les
/// deux premières voies, leur moyenne partout ailleurs — et sur une sortie
/// mono.
pub(crate) fn canal(stereo: &[f32], frame: usize, c: usize, channels: usize) -> f32 {
    let (g, d) = (stereo[2 * frame], stereo[2 * frame + 1]);
    match (channels, c) {
        (1, _) => (g + d) * 0.5,
        (_, 0) => g,
        (_, 1) => d,
        _ => (g + d) * 0.5,
    }
}

/// Construit le flux de sortie quel que soit le format d'échantillons du
/// périphérique. `write_frames` remplit des trames **stéréo entrelacées**
/// (deux f32 par trame) ; la répartition sur les voies du périphérique se
/// fait ici (voir [`canal`]).
fn build_output_stream(
    device: &cpal::Device,
    supported: &cpal::SupportedStreamConfig,
    channels: usize,
    write_frames: impl FnMut(&mut [f32]) + Send + 'static,
    alive: Arc<AtomicBool>,
) -> anyhow::Result<cpal::Stream> {
    coupe::permise()?;
    fn build<T>(
        device: &cpal::Device,
        config: &cpal::StreamConfig,
        channels: usize,
        mut wf: impl FnMut(&mut [f32]) + Send + 'static,
        alive: Arc<AtomicBool>,
    ) -> anyhow::Result<cpal::Stream>
    where
        T: cpal::SizedSample + dasp_sample::FromSample<f32>,
    {
        // Tampon de travail alloué une fois, ici, et réutilisé à chaque
        // rappel. cpal ne garantit pas une taille de bloc constante : on ne
        // grandit que si l'on n'a pas assez, ce qui n'arrive qu'aux premiers
        // rappels puis plus jamais.
        let mut stereo: Vec<f32> = Vec::new();
        let stream = device.build_output_stream(
            *config,
            move |data: &mut [T], _: &_| {
                let frames = data.len() / channels;
                if stereo.len() < frames * 2 {
                    stereo.resize(frames * 2, 0.0);
                }
                let stereo = &mut stereo[..frames * 2];
                wf(stereo);
                for (i, frame) in data.chunks_exact_mut(channels).enumerate() {
                    for (c, s) in frame.iter_mut().enumerate() {
                        *s = T::from_sample_(canal(stereo, i, c, channels).clamp(-1.0, 1.0));
                    }
                }
            },
            // Comme pour le micro : signaler, pas seulement tracer — et une
            // seule entrée de journal par panne.
            move |e| {
                if alive.swap(false, Ordering::Relaxed) {
                    tracing::warn!("erreur flux sortie : {e}");
                    journal(format!("erreur du flux de sortie : {e}"));
                }
            },
            None,
        )?;
        Ok(stream)
    }

    use cpal::SampleFormat as SF;
    let config = supported.config();
    let a = alive;
    match supported.sample_format() {
        SF::F32 => build::<f32>(device, &config, channels, write_frames, a),
        SF::I16 => build::<i16>(device, &config, channels, write_frames, a),
        SF::I32 => build::<i32>(device, &config, channels, write_frames, a),
        SF::I24 => build::<cpal::I24>(device, &config, channels, write_frames, a),
        SF::U16 => build::<u16>(device, &config, channels, write_frames, a),
        SF::F64 => build::<f64>(device, &config, channels, write_frames, a),
        SF::I8 => build::<i8>(device, &config, channels, write_frames, a),
        SF::U8 => build::<u8>(device, &config, channels, write_frames, a),
        fmt => bail!("format sortie non géré : {fmt:?}"),
    }
}

/// Enregistre le micro tel que le moteur le reçoit : même ouverture que
/// `capture_loop` (moteur natif et mode brut au choix), ramené à 48 kHz mono,
/// sans rien traiter. Pour les sondes de `examples/` : mesurer ce que la carte
/// son livre, avant toute la chaîne.
///
/// `suivre` reçoit chaque trame de 20 ms avec le nombre d'échantillons déjà
/// pris, et rend faux pour arrêter. Rend le signal et le nom du micro ouvert.
pub fn capturer_micro(
    device_name: Option<&str>,
    native: bool,
    raw: bool,
    mut suivre: impl FnMut(usize, &[f32; FRAME_SAMPLES]) -> bool,
) -> anyhow::Result<(Vec<f32>, String)> {
    let OpenedInput { stream: _stream, chunks, rate, alive, name, .. } =
        open_input(device_name, native, raw, false)?;
    let mut resampler = CubicResampler::new(rate as f64 / SAMPLE_RATE as f64);
    let mut frame = [0f32; FRAME_SAMPLES];
    let mut pcm = Vec::new();
    loop {
        match chunks.recv_timeout(Duration::from_secs(2)) {
            Ok(chunk) => {
                resampler.push(&chunk);
                chunks.recycle(chunk);
            }
            Err(_) => bail!("le micro « {name} » ne livre rien"),
        }
        if !alive.load(Ordering::Relaxed) {
            bail!("le flux du micro « {name} » est tombé");
        }
        while resampler.can_pull(FRAME_SAMPLES) {
            resampler.pull(&mut frame);
            pcm.extend_from_slice(&frame);
            if !suivre(pcm.len(), &frame) {
                return Ok((pcm, name));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La touche push-to-talk branchée, le moteur émet tant qu'elle est
    /// tenue — et rien que l'application n'ait à faire entre-temps : c'est
    /// le fil du micro qui la lit.
    #[test]
    fn la_touche_ptt_branchee_suffit_a_emettre() {
        let envoyes = Arc::new(AtomicU32::new(0));
        let send: DatagramSend = {
            let envoyes = envoyes.clone();
            Arc::new(move |_| {
                envoyes.fetch_add(1, Ordering::Relaxed);
                true
            })
        };
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut cfg = VoiceConfig::new(7, [0; 32]);
        cfg.tone = true;
        cfg.no_playback = true;
        let engine = VoiceEngine::start(cfg, send, rx).expect("moteur");
        let tenue = Arc::new(AtomicBool::new(false));
        engine.brancher_ptt(Some({
            let tenue = tenue.clone();
            Arc::new(move || tenue.load(Ordering::Relaxed))
        }));
        assert!(engine.ptt_branche());
        engine.set_transmit(true);

        // Armé, mais la touche n'est pas tenue : rien ne part.
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(envoyes.load(Ordering::Relaxed), 0);

        // Tenue : ça part, sans autre appel au moteur.
        tenue.store(true, Ordering::Relaxed);
        let depart = Instant::now();
        while envoyes.load(Ordering::Relaxed) == 0 && depart.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(envoyes.load(Ordering::Relaxed) > 0, "rien n'est parti, touche tenue");

        // Relâchée : ça s'arrête.
        tenue.store(false, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(60));
        let arret = envoyes.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(envoyes.load(Ordering::Relaxed), arret);
        engine.shutdown();
    }

    #[test]
    fn une_trame_stereo_se_repartit_sur_les_voies() {
        // Deux trames : (gauche 0,2 · droite −0,6), (gauche 1,0 · droite 0,0).
        let stereo = [0.2, -0.6, 1.0, 0.0];
        // Stéréo : chacun sa voie.
        assert_eq!(canal(&stereo, 0, 0, 2), 0.2);
        assert_eq!(canal(&stereo, 0, 1, 2), -0.6);
        assert_eq!(canal(&stereo, 1, 0, 2), 1.0);
        // Mono : la moyenne.
        assert!((canal(&stereo, 0, 0, 1) + 0.2).abs() < 1e-6);
        assert_eq!(canal(&stereo, 1, 0, 1), 0.5);
        // 5.1 : gauche, droite, puis la moyenne sur le reste.
        assert_eq!(canal(&stereo, 0, 0, 6), 0.2);
        assert_eq!(canal(&stereo, 0, 1, 6), -0.6);
        assert!((canal(&stereo, 0, 4, 6) + 0.2).abs() < 1e-6);
    }

    /// Le compteur sert de nonce, et la clé de chiffrement ne change qu'au
    /// redémarrage du serveur : deux moteurs successifs — un changement de
    /// micro, une reconnexion — ne doivent pas repartir du même point, sous
    /// peine de rejouer des nonces déjà employés sous la même clé.
    #[test]
    fn two_senders_never_start_from_the_same_counter() {
        let noop: DatagramSend = Arc::new(|_: &[u8]| true);
        let starts: Vec<u64> = (0..8)
            .map(|_| Sender::new(42, 32_000, noop.clone()).unwrap().counter)
            .collect();

        // Aucun départ commun, et surtout jamais la valeur fixe d'avant.
        for (i, a) in starts.iter().enumerate() {
            assert_ne!(*a, 1, "un départ fixe rejouerait les nonces");
            for b in &starts[i + 1..] {
                assert_ne!(a, b, "deux moteurs sont partis du même compteur");
            }
        }
        // Borné à 48 bits : le compteur a toute la place de monter sans
        // jamais déborder, même sur une session interminable.
        assert!(starts.iter().all(|c| *c < 1 << 48));
    }

    /// Windows préfixe « N- » un périphérique ré-énuméré (lancement de jeu
    /// qui secoue l'USB) : le même casque doit être reconnu sous son nouveau
    /// nom, sans confondre pour autant des noms réellement différents.
    #[test]
    fn device_names_survive_usb_renumbering() {
        assert_eq!(
            normalized_device_name("Microphone (2- HyperX QuadCast S)"),
            "Microphone (HyperX QuadCast S)"
        );
        assert_eq!(normalized_device_name("2- USB Audio Device"), "USB Audio Device");
        assert_eq!(
            normalized_device_name("Micro (12- Foo (3- Bar))"),
            "Micro (Foo (Bar))"
        );
        // Sans compteur, rien ne bouge.
        assert_eq!(
            normalized_device_name("Casque (Arctis Nova 7)"),
            "Casque (Arctis Nova 7)"
        );
        // Un tiret sans chiffres, ou des chiffres sans « -  », restent tels
        // quels : « 7.1 » n'est pas un compteur de ré-énumération.
        assert_eq!(normalized_device_name("Micro (A- B)"), "Micro (A- B)");
        assert_eq!(
            normalized_device_name("Haut-parleurs (7.1 Surround)"),
            "Haut-parleurs (7.1 Surround)"
        );
    }

    #[test]
    fn journal_keeps_recent_events_bounded() {
        for i in 0..(JOURNAL_CAP + 50) {
            journal(format!("évt {i}"));
        }
        let snap = journal_snapshot();
        assert_eq!(snap.len(), JOURNAL_CAP);
        // Les plus anciens sont tombés, le plus récent est là.
        assert_eq!(snap.last().unwrap().1, format!("évt {}", JOURNAL_CAP + 49));
    }

    /// Une trame bâtie comme une voix : sa crête 10 dB au-dessus de son
    /// énergie. Un signal constant n'a pas cet écart, et passerait pour bien
    /// plus fort qu'une voix de même crête.
    fn trame_de_voix(crete: f32) -> [f32; FRAME_SAMPLES] {
        std::array::from_fn(|i| if i % 10 == 9 { crete } else { 0.0 })
    }

    #[test]
    fn agc_tames_loud_and_boosts_quiet() {
        let mut agc = Agc::new();
        // Signal fort : le gain doit descendre vite sous 1.
        for _ in 0..10 {
            let mut frame = trame_de_voix(0.9);
            agc.process(&mut frame, 0.30, agc::Adaptation::Sure);
        }
        let mut frame = trame_de_voix(0.9);
        agc.process(&mut frame, 0.30, agc::Adaptation::Sure);
        let peak = frame.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak < 0.5, "voix forte non atténuée : {peak}");

        // Signal faible mais VIVANT — des salves et des respirations, comme
        // une voix : le gain remonte au-dessus de 1. Un signal faible et
        // constant serait du bruit, et n'est plus amplifié (voir
        // agc_stops_pumping_steady_noise) : les respirations remettent le
        // plancher de bruit en place entre les salves.
        let mut agc = Agc::new();
        for _ in 0..12 {
            for _ in 0..20 {
                let mut frame = trame_de_voix(0.05);
                agc.process(&mut frame, 0.30, agc::Adaptation::Sure);
            }
            for _ in 0..5 {
                let mut frame = trame_de_voix(0.001);
                agc.process(&mut frame, 0.30, agc::Adaptation::Sure);
            }
        }
        let mut frame = trame_de_voix(0.05);
        agc.process(&mut frame, 0.30, agc::Adaptation::Sure);
        let peak = frame.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.15, "voix faible non amplifiée : {peak}");

        // Silence : le gain ne doit pas pomper le bruit.
        let mut agc = Agc::new();
        for _ in 0..300 {
            let mut frame = trame_de_voix(0.001);
            agc.process(&mut frame, 0.30, agc::Adaptation::Sure);
        }
        assert!((agc.gain() - 1.0).abs() < 0.01, "l'AGC a pompé le silence");
    }

    /// Le bug du « souffle montant » : l'ancien AGC prenait un bruit de fond
    /// constant au-dessus de son seuil pour de la voix et le gonflait ×8
    /// entre les phrases. Le plancher glissant doit le reclasser en bruit et
    /// ramener le gain au neutre — puis traiter la vraie voix normalement.
    #[test]
    fn agc_stops_pumping_steady_noise() {
        let mut agc = Agc::new();
        for _ in 0..800 {
            let mut frame = trame_de_voix(0.03);
            agc.process(&mut frame, 0.30, agc::Adaptation::Sure);
        }
        assert!(agc.gain() < 2.0, "l'AGC pompe encore le bruit : gain {}", agc.gain());
        // La voix qui suit domine le plancher : elle est bien normalisée.
        for _ in 0..20 {
            let mut frame = trame_de_voix(0.3);
            agc.process(&mut frame, 0.30, agc::Adaptation::Sure);
        }
        let mut frame = trame_de_voix(0.3);
        agc.process(&mut frame, 0.30, agc::Adaptation::Sure);
        let peak = frame.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!((0.2..=0.5).contains(&peak), "voix mal normalisée après bruit : {peak}");
    }

    /// La porte de la chaîne, réglée par défaut, tient le contrat de
    /// l'ancienne : fermée sur le fond, rouverte vite par la voix,
    /// transparente sans seuil.
    #[test]
    fn noise_gate_closes_on_silence_opens_on_voice() {
        let mut gate = PorteDeTest(dynamique::Porte::new(Default::default()));
        // Bruit résiduel faible : la porte doit se fermer.
        for _ in 0..100 {
            let mut frame = [0.01f32; FRAME_SAMPLES];
            gate.process(&mut frame, 0.05);
        }
        let mut frame = [0.01f32; FRAME_SAMPLES];
        gate.process(&mut frame, 0.05);
        assert!(frame[0].abs() < 0.002, "porte pas fermée : {}", frame[0]);
        // La voix rouvre la porte rapidement.
        for _ in 0..5 {
            let mut frame = [0.3f32; FRAME_SAMPLES];
            gate.process(&mut frame, 0.05);
        }
        let mut frame = [0.3f32; FRAME_SAMPLES];
        gate.process(&mut frame, 0.05);
        assert!(frame[0].abs() > 0.25, "porte pas rouverte : {}", frame[0]);
        // Seuil à zéro = transparente.
        let mut gate = PorteDeTest(dynamique::Porte::new(Default::default()));
        let mut frame = [0.01f32; FRAME_SAMPLES];
        gate.process(&mut frame, 0.0);
        assert_eq!(frame[0], 0.01);
    }

    /// L'ancienne porte avait `process(trame, seuil)` : même geste, pour que
    /// son test garde sa lettre.
    struct PorteDeTest(dynamique::Porte);
    impl PorteDeTest {
        fn process(&mut self, trame: &mut [f32], seuil: f32) {
            self.0.traiter_trame(trame, seuil);
        }
    }

    /// Un NaN entré dans DeepFilterNet ne l'empoisonne pas pour la suite.
    /// Il reste dans l'état du réseau : sans réinitialisation, chaque bloc
    /// suivant ressortait NaN (vérifié : 20 sur 20). Le modèle repart donc de
    /// son état de chargement, et débruite de nouveau dès les trames
    /// suivantes — ne plus rien sortir d'invalide ne suffirait pas, laisser
    /// passer le bruit tel quel le ferait aussi.
    #[test]
    fn deepfilternet_se_remet_d_une_sortie_invalide() {
        let mut deep = DeepDenoiser::new().expect("chargement du modèle DeepFilterNet3");
        let mut frame = [f32::NAN; FRAME_SAMPLES];
        deep.process(&mut frame);
        let mut x = 0x9E3779B9u32;
        let (mut bruit, mut apres) = (0f32, 0f32);
        for n in 0..10 {
            let mut frame = [0f32; FRAME_SAMPLES];
            for s in frame.iter_mut() {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                *s = (x as f32 / u32::MAX as f32 - 0.5) * 0.2;
            }
            bruit = frame.iter().fold(0f32, |m, s| m.max(s.abs()));
            deep.process(&mut frame);
            assert!(
                frame.iter().all(|s| s.is_finite() && s.abs() <= 1.0),
                "trame {n} : sortie invalide après le NaN"
            );
            apres = frame.iter().fold(0f32, |m, s| m.max(s.abs()));
        }
        assert!(apres < bruit * 0.5, "le débruitage n'est pas revenu : {bruit} -> {apres}");
    }

    #[test]
    fn deepfilternet_loads_and_processes() {
        let mut deep = DeepDenoiser::new().expect("chargement du modèle DeepFilterNet3");
        let mut frame = [0f32; FRAME_SAMPLES];
        // Bruit blanc pseudo-aléatoire : DFN3 doit l'atténuer fortement.
        let mut x = 0x12345678u32;
        for s in frame.iter_mut() {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            *s = (x as f32 / u32::MAX as f32 - 0.5) * 0.2;
        }
        let noisy_peak = frame.iter().fold(0f32, |m, s| m.max(s.abs()));
        for _ in 0..10 {
            deep.process(&mut frame);
        }
        let clean_peak = frame.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(
            clean_peak < noisy_peak * 0.5,
            "bruit blanc pas assez atténué : {noisy_peak} -> {clean_peak}"
        );
    }

    #[test]
    fn monitor_roundtrips_through_codec() {
        let mut monitor = Monitor::new(64_000);
        let mut input = [0f32; FRAME_SAMPLES];
        for (i, s) in input.iter_mut().enumerate() {
            *s = (i as f32 * 0.05).sin() * 0.3;
        }
        let mut out = [0f32; FRAME_SAMPLES];
        // Plusieurs trames : le codec a besoin d'un peu d'historique.
        for _ in 0..5 {
            monitor.process(&input, 64_000, &mut out);
        }
        // Le signal décodé doit exister et rester borné.
        let peak = out.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.05 && peak <= 1.0, "aller-retour codec suspect : {peak}");
    }

    /// La part des trames qu'Opus code en CELT seul (configurations 16 à 31
    /// du premier octet, RFC 6716), réglé comme l'émetteur à ce débit.
    fn part_celt(bitrate: i32) -> f32 {
        let mut enc =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
        enc.set_bitrate(opus::Bitrate::Bits(bitrate)).unwrap();
        enc.set_inband_fec(true).unwrap();
        enc.set_packet_loss_perc(perte_annoncee(bitrate, 0)).unwrap();
        let mut buf = [0u8; VOICE_MAX_PACKET];
        let mut frame = [0f32; FRAME_SAMPLES];
        let (mut celt, mut t) = (0, 0usize);
        for n in 0..50 {
            // Une voix grossière : des harmoniques de 120 Hz, en syllabes.
            let enveloppe = 0.3 * (0.5 + 0.5 * (n as f32 * 0.6).sin());
            for (i, s) in frame.iter_mut().enumerate() {
                let x = (t + i) as f32 * 2.0 * std::f32::consts::PI * 120.0 / SAMPLE_RATE as f32;
                *s = enveloppe * (1..=12).map(|h| (x * h as f32).sin() / h as f32).sum::<f32>();
            }
            t += FRAME_SAMPLES;
            let n = enc.encode_float(&frame, &mut buf).unwrap();
            if n > 0 && buf[0] >> 3 >= 16 {
                celt += 1;
            }
        }
        celt as f32 / 50.0
    }

    /// Le débit des salons HD n'était qu'un chiffre : avec des pertes
    /// annoncées d'office, Opus restait en hybride à 128 kbit/s. Dès
    /// `DEBIT_FIDELE`, plus rien n'est annoncé, et la voix passe en CELT ;
    /// en dessous, la protection d'avant reste.
    #[test]
    fn la_voix_passe_en_celt_des_le_debit_fidele() {
        assert_eq!(perte_annoncee(64_000, 0), 10);
        assert_eq!(perte_annoncee(DEBIT_FIDELE, 0), 0);
        assert_eq!(perte_annoncee(128_000, DRED_DEFAULT), 30, "des pertes mesurées : protégée");
        assert!(part_celt(64_000) < 0.1, "64 kbit/s reste protégé (hybride)");
        assert!(part_celt(128_000) > 0.9, "128 kbit/s part en CELT");
    }

    /// « Quand je parle trop fort, ça part en couille » : une phrase douce
    /// fait monter le gain automatique, puis une phrase forte arrive. Ses
    /// premières trames repartaient multipliées par le gain d'avant, puis
    /// écrêtées pendant 60 à 80 ms. Gain automatique, compression douce et
    /// limiteur les tiennent désormais sous la pleine échelle, sans plateau
    /// d'écrêtage.
    #[test]
    fn une_phrase_forte_apres_une_douce_ne_sature_plus() {
        let mut agc = Agc::new();
        let mut comp = dynamique::Compresseur::emission(dynamique::COMPRESSION_DOUCE).unwrap();
        let mut lim = dynamique::Limiteur::new();
        let mut phase = 0f32;
        let mut trame = |amplitude: f32| {
            let mut f = [0f32; FRAME_SAMPLES];
            for s in f.iter_mut() {
                phase += 2.0 * std::f32::consts::PI * 220.0 / SAMPLE_RATE as f32;
                *s = amplitude * phase.sin();
            }
            f
        };
        let mut chaine = |f: &mut [f32; FRAME_SAMPLES]| {
            agc.process(f, 0.30, agc::Adaptation::Sure);
            comp.traiter_trame(f);
            lim.traiter_trame(f);
        };
        // Une seconde de voix douce : le gain monte.
        for _ in 0..50 {
            let mut f = trame(0.04);
            chaine(&mut f);
        }
        // Puis on parle fort.
        let (mut crete, mut colles, mut total) = (0f32, 0usize, 0usize);
        for _ in 0..10 {
            let mut f = trame(0.8);
            chaine(&mut f);
            crete = f.iter().fold(crete, |m, s| m.max(s.abs()));
            colles += f.iter().filter(|s| s.abs() > 0.88).count();
            total += f.len();
        }
        assert!(crete <= dynamique::Limiteur::PLAFOND + 1e-6, "crête {crete}");
        assert!(colles * 100 < total, "{colles} échantillons collés au plafond sur {total}");
    }

    /// Le retour de voix attend son avance, rejoue le micro au milieu et au
    /// volume demandé, rend au tampon ce qu'il a lu, et s'arrête net à sec
    /// plutôt que d'inventer.
    #[test]
    fn le_retour_de_voix_rejoue_le_micro() {
        let mut r = RetourVoix::new(SAMPLE_RATE);
        let mut buf = std::collections::VecDeque::new();
        let mut paires = [[0f32; 2]; 480];
        // Pas encore assez d'avance : rien.
        buf.extend(std::iter::repeat_n(0.5f32, RETOUR_AMORCE - 1));
        r.jouer(&mut buf, &mut paires, 1.0);
        assert!(paires.iter().all(|p| *p == [0.0, 0.0]));
        // Assez : le micro revient, au volume demandé, des deux côtés.
        buf.extend(std::iter::repeat_n(0.5f32, 1000));
        r.jouer(&mut buf, &mut paires, 0.5);
        assert!(paires.iter().all(|p| (p[0] - 0.25).abs() < 1e-6 && p[0] == p[1]));
        assert_eq!(buf.len(), RETOUR_AMORCE - 1 + 1000 - 480);
        // Presque à sec : il joue ce qu'il a, puis se tait et se réamorcera.
        buf.truncate(100);
        let mut paires = [[0f32; 2]; 480];
        r.jouer(&mut buf, &mut paires, 1.0);
        let joues = paires.iter().filter(|p| p[0] != 0.0).count();
        assert!((90..100).contains(&joues), "{joues} échantillons joués");
        assert!(!r.amorce);
    }

    /// Le micro pour les jeux : la capture dépose par trames de 20 ms, le
    /// câble tire par blocs de 10 ms. Deux trames d'avance : pas un trou une
    /// fois amorcé — et si le micro bat un peu plus vite que le câble,
    /// l'encours plafonne au lieu de grandir.
    #[test]
    fn le_micro_pour_les_jeux_coule_sans_trou() {
        let file = Mutex::new(std::collections::VecDeque::new());
        let mut lecteur = RetourVoix::avec_avance(SAMPLE_RATE, MICRO_JEUX_AVANCE);
        let trame = [0.5f32; FRAME_SAMPLES];
        let mut trous = 0;
        for pas in 0..400 {
            if pas % 2 == 0 {
                pousser_borne(&file, &trame, MICRO_JEUX_MAX);
            }
            let mut paires = [[0f32; 2]; FRAME_SAMPLES / 2];
            lecteur.jouer(&mut file.lock().unwrap(), &mut paires, 1.0);
            if pas > 4 && paires.iter().any(|p| p[0] == 0.0) {
                trous += 1;
            }
        }
        assert_eq!(trous, 0, "des trous dans la voix envoyée au jeu");
        // Un micro plus rapide que le câble : une trame de trop à chaque tour.
        for _ in 0..200 {
            pousser_borne(&file, &trame, MICRO_JEUX_MAX);
            pousser_borne(&file, &trame, MICRO_JEUX_MAX);
            let mut paires = [[0f32; 2]; FRAME_SAMPLES];
            lecteur.jouer(&mut file.lock().unwrap(), &mut paires, 1.0);
        }
        assert!(file.lock().unwrap().len() <= MICRO_JEUX_MAX);
    }

    /// Changeur allumé, le retour dans le casque joue la voix changée, qui
    /// arrive par trames de 20 ms : avec ses deux trames d'avance et son
    /// encours de quatre, il coule sans trou et ne s'allonge pas.
    #[test]
    fn le_retour_de_la_voix_changee_coule_sans_trou() {
        let file = Mutex::new(std::collections::VecDeque::new());
        let mut lecteur = RetourVoix::avec_avance(SAMPLE_RATE, 2 * FRAME_SAMPLES);
        let trame = [0.5f32; FRAME_SAMPLES];
        let mut trous = 0;
        for pas in 0..400 {
            if pas % 2 == 0 {
                pousser_borne(&file, &trame, 4 * FRAME_SAMPLES);
            }
            let mut paires = [[0f32; 2]; FRAME_SAMPLES / 2];
            lecteur.jouer(&mut file.lock().unwrap(), &mut paires, 1.0);
            if pas > 4 && paires.iter().any(|p| p[0] == 0.0) {
                trous += 1;
            }
            assert!(file.lock().unwrap().len() <= 4 * FRAME_SAMPLES);
        }
        assert_eq!(trous, 0, "des trous dans le retour de la voix changée");
    }

    /// « M'écouter » marchait « un peu trop » : les autres entendaient aussi,
    /// le retour repris par le micro. Pendant l'essai, rien ne part.
    #[test]
    fn m_ecouter_reste_prive() {
        // Micro ouvert ou push-to-talk tenu, voix récente : la voix part…
        assert!(micro_ouvert(true, false, true));
        // … sauf pendant l'essai.
        assert!(!micro_ouvert(true, true, true));
        // Sans prise de parole récente (activation vocale) : rien.
        assert!(!micro_ouvert(true, false, false));
        // Désarmé : rien, évidemment.
        assert!(!micro_ouvert(false, false, true));
    }

    /// Le gain automatique ne s'adapte que sur SA voix : une voix lointaine
    /// (verdict de proximité négatif) n'est pas remontée, même vivante.
    #[test]
    fn l_agc_ne_remonte_pas_une_voix_lointaine() {
        let mut agc = Agc::new();
        // Lui, à 0,3 : le gain s'établit autour de 1.
        for _ in 0..50 {
            let mut frame = [0.3f32; FRAME_SAMPLES];
            agc.process(&mut frame, 0.30, agc::Adaptation::Sure);
        }
        // Elle, 25 dB plus bas, par salves, mais « lointaine ».
        let elle = 0.3 * 10f32.powf(-25.0 / 20.0);
        let mut crete = 0f32;
        for _ in 0..12 {
            for _ in 0..20 {
                let mut frame = [elle; FRAME_SAMPLES];
                agc.process(&mut frame, 0.30, agc::Adaptation::Non);
                crete = crete.max(frame.iter().fold(0f32, |m, s| m.max(s.abs())));
            }
            for _ in 0..5 {
                let mut frame = [0.001f32; FRAME_SAMPLES];
                agc.process(&mut frame, 0.30, agc::Adaptation::Non);
            }
        }
        assert!(crete < elle * 1.3, "voix lointaine remontée : {crete} pour {elle}");
    }

    #[test]
    fn l_essai_s_arrete_a_cinq_secondes() {
        let mut e = Essai::default();
        e.commencer(1, Vec::new(), None);
        let (brute, envoyee) = ([0.1f32; FRAME_SAMPLES], [0.2f32; FRAME_SAMPLES]);
        let trames = ESSAI_ECHANTILLONS / FRAME_SAMPLES;
        for n in 1..trames {
            assert!(!e.ajouter(&brute, &envoyee), "complet trop tôt, trame {n}");
        }
        assert!(e.ajouter(&brute, &envoyee));
        assert_eq!(e.envoyee.len(), ESSAI_ECHANTILLONS);
        assert_eq!(e.brute.len(), ESSAI_ECHANTILLONS);
        // Au-delà, rien ne déborde.
        assert!(e.ajouter(&brute, &envoyee));
        assert_eq!(e.envoyee.len(), ESSAI_ECHANTILLONS);
        assert_eq!(e.brute.len(), ESSAI_ECHANTILLONS);
    }

    #[test]
    fn le_volume_de_l_essai_se_mesure_sur_la_voix() {
        // Parler un tiers du temps, à la crête que vise le gain automatique
        // par défaut : 0 dB, malgré les silences.
        let phrase = |crete: f32| -> Vec<f32> {
            (0..ESSAI_ECHANTILLONS)
                .map(|i| {
                    let t = i as f32 / SAMPLE_RATE as f32;
                    let parle = (i / FRAME_SAMPLES).is_multiple_of(3);
                    if parle {
                        crete * (2.0 * std::f32::consts::PI * 180.0 * t).sin()
                    } else {
                        0.001
                    }
                })
                .collect()
        };
        assert!(ecart_au_defaut_db(&phrase(NIVEAU_VOIX_DEFAUT)).abs() < 0.5);
        // Quatre fois plus bas : -12 dB.
        let bas = ecart_au_defaut_db(&phrase(NIVEAU_VOIX_DEFAUT / 4.0));
        assert!((bas + 12.04).abs() < 0.5, "{bas:.2} dB");
        // Rien dit : très loin dessous, sans infini.
        let rien = ecart_au_defaut_db(&vec![0f32; ESSAI_ECHANTILLONS]);
        assert!(rien.is_finite() && rien < -60.0);
        assert!(ecart_au_defaut_db(&[]) < -60.0);
    }

    #[test]
    fn le_brut_se_compare_a_volume_egal() {
        // Une voix : deux secondes de sinus, puis une de silence bruité.
        let voix = |amplitude: f32, bruit: f32| -> Vec<f32> {
            (0..3 * SAMPLE_RATE as usize)
                .map(|i| {
                    let t = i as f32 / SAMPLE_RATE as f32;
                    if i < 2 * SAMPLE_RATE as usize {
                        amplitude * (2.0 * std::f32::consts::PI * 200.0 * t).sin()
                    } else {
                        bruit * if i % 2 == 0 { 1.0 } else { -1.0 }
                    }
                })
                .collect()
        };
        let efficace = |x: &[f32]| {
            let voix = &x[..2 * SAMPLE_RATE as usize];
            (voix.iter().map(|s| s * s).sum::<f32>() / voix.len() as f32).sqrt()
        };
        // Le brut quatre fois plus bas, et plus bruité entre les mots : il
        // revient au niveau de la voix envoyée, sans se caler sur le bruit.
        let envoyee = voix(0.4, 0.0);
        let brute = voix(0.1, 0.02);
        let rendu = au_meme_volume(&brute, &envoyee);
        let ecart_db = 20.0 * (efficace(&rendu) / efficace(&envoyee)).log10();
        assert!(ecart_db.abs() < 0.5, "écart {ecart_db:.2} dB");
        // Un micro muet ne se gonfle pas à l'infini.
        let muet = vec![0f32; envoyee.len()];
        assert!(au_meme_volume(&muet, &envoyee).iter().all(|s| *s == 0.0));
        // Et rien ne dépasse la pleine échelle.
        let fort = au_meme_volume(&voix(0.03, 0.0), &voix(0.99, 0.0));
        assert!(fort.iter().all(|s| s.abs() < 1.0));
    }

    #[test]
    fn soft_clip_is_transparent_then_bounded() {
        // Transparent sous le genou.
        assert_eq!(soft_clip(0.5), 0.5);
        assert_eq!(soft_clip(-0.5), -0.5);
        // Borné et monotone au-dessus.
        assert!(soft_clip(1.5) < 1.0);
        assert!(soft_clip(10.0) < 1.0);
        assert!(soft_clip(1.0) < soft_clip(2.0));
        assert_eq!(soft_clip(-3.0), -soft_clip(3.0));
    }

    #[test]
    fn encrypt_decrypt_roundtrip_and_tamper_rejected() {
        let key = [7u8; 32];
        let cipher = XChaCha20Poly1305::new(&key.into());
        let payload = b"trame opus factice";

        let sealed = cipher.encrypt(&nonce_for(42, 1), payload.as_ref()).unwrap();
        assert_eq!(sealed.len(), payload.len() + 16); // + tag Poly1305

        // Déchiffrement correct.
        let plain = cipher.decrypt(&nonce_for(42, 1), sealed.as_ref()).unwrap();
        assert_eq!(plain, payload);

        // Mauvais émetteur ou mauvais compteur -> nonce différent -> rejet.
        assert!(cipher.decrypt(&nonce_for(43, 1), sealed.as_ref()).is_err());
        assert!(cipher.decrypt(&nonce_for(42, 2), sealed.as_ref()).is_err());

        // Charge altérée -> rejet.
        let mut tampered = sealed.clone();
        tampered[0] ^= 1;
        assert!(cipher.decrypt(&nonce_for(42, 1), tampered.as_ref()).is_err());
    }
}
