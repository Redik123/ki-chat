//! Le partage d'écran côté interface : diffuser le sien. Regarder celui des
//! autres est dans [`crate::regards`].
//!
//! Les tuyaux (capture, encodeur, décodeur) sont dans [`crate::partage`] ; ici vit
//! ce que l'interface en retient ([`MaDiffusion`]) et les fenêtres qui vont avec.

use ki_ui::typo::Texte;
use std::collections::HashMap;

use eframe::egui::{self, RichText};
use ki_protocol::{ClientMsg, Member, UserId};
use ki_ui::jetons::espace;

use crate::{partage, secours, ui, KiApp};
use crate::icons::Icon;
use crate::net::EmissionVideo as _;
use crate::theme::TEXT_DIM;
use crate::ui::Ton;

/// Ma diffusion d'écran : ses réglages, le flux en cours, ce que le serveur en demande.
pub(crate) struct MaDiffusion {
    /// Les réglages de diffusion (source, résolution, cadence, débit…).
    pub(crate) reglages: partage::Reglages,
    /// Écrans et fenêtres capturables, relevés à l'ouverture du sélecteur.
    pub(crate) sources: partage::Sources,
    /// Le sélecteur « Diffuser mon écran » est ouvert.
    pub(crate) ouverte: bool,
    /// Ma diffusion d'écran en cours.
    pub(crate) live: Option<partage::GoLive>,
    /// Clé générée, en attente du StreamGranted du serveur.
    pub(crate) attente: Option<[u8; 32]>,
    /// L'aperçu de ce que j'émets.
    pub(crate) texture: Option<egui::TextureHandle>,
    /// Le palier de débit que le serveur demande (un spectateur ne suit
    /// pas) ; `None` = le réglage.
    pub(crate) palier: Option<u32>,
    /// Ce palier vient de ma propre connexion (mes trames arrivent en
    /// retard au serveur), pas d'un spectateur.
    pub(crate) montant: bool,
    /// La qualité basse que le serveur fait encoder en plus, pour les
    /// connexions lentes (kbit/s).
    pub(crate) basse: Option<u32>,
    /// L'encodeur qui se règle tout seul : cadence puis hauteur, quand il
    /// ne suit pas.
    pub(crate) regulateur: partage::Regulateur,
    /// Qui regarde chaque stream (le mien compris), tel que le serveur
    /// l'annonce au salon vocal. Vide face à un serveur d'avant.
    pub(crate) spectateurs: HashMap<u32, Vec<UserId>>,
    /// La cadence instantanée de ce que j'émets.
    pub(crate) cadence: partage::Cadence,
    /// Dernière ligne de stats de diffusion consignée au journal.
    pub(crate) journal_flux: std::time::Instant,
    /// L'avertissement « pilote NVIDIA trop ancien pour NVENC » a été
    /// montré (une fois par session).
    pub(crate) pilote_averti: bool,
    /// « Arrêter la diffusion ? » est posé : la croix de « Tu diffuses »,
    /// Échap ou le bouton de la barre l'ont demandé, sans le geste franc du
    /// bouton « Arrêter ».
    pub(crate) confirmer_arret: bool,
}

impl KiApp {
    /// Une fois par session : si la précédente est morte en pleine
    /// diffusion, le dire au journal (donc aux diagnostics partagés) et à la
    /// personne — et passer l'encodeur en logiciel pour la prochaine fois,
    /// puisqu'un écran bleu au lancement d'un stream désigne d'abord le
    /// pilote de la carte. Elle remet NVENC dans les réglages si elle veut.
    pub(crate) fn verifier_diffusion_precedente(&mut self) {
        if self.demarrage_verifie {
            return;
        }
        self.demarrage_verifie = true;
        // L'enregistreur de clips : la session précédente est-elle morte
        // avec lui en marche ? Alors il reste éteint ce coup-ci, et on le dit.
        if secours::clips_interrompus() {
            ki_voice::journal(
                "la session précédente s'est terminée brutalement l'enregistreur de clips en marche"
                    .to_string(),
            );
            self.info = Some(
                "la dernière session s'est terminée brutalement avec l'enregistreur de clips en \
                 marche : il reste éteint ce coup-ci — relance-le depuis Clips si tu veux"
                    .into(),
            );
        } else if self.clips.reglages.au_demarrage {
            self.demarrer_clips();
        }
        let Some(encodeur) = secours::diffusion_interrompue() else { return };
        ki_voice::journal(format!(
            "la session précédente s'est terminée brutalement pendant une diffusion \
             (encodeur {encodeur}) : ki-chat tué ou machine tombée"
        ));
        let mut message = "la dernière diffusion s'est terminée brutalement (ki-chat fermé de \
                           force, ou le PC tombé)"
            .to_string();
        if encodeur != "Logiciel" && self.diffusion.reglages.encodeur != ki_video::EncoderChoice::Logiciel {
            self.diffusion.reglages.encodeur = ki_video::EncoderChoice::Logiciel;
            message.push_str(
                " : l'encodeur passe en logiciel pour la prochaine — remets NVENC dans les \
                 réglages de diffusion si tu veux réessayer",
            );
        }
        self.info = Some(message);
    }

    /// Demande à diffuser : génère la clé du stream, l'envoie au serveur, et
    /// attend son StreamGranted pour démarrer la capture.
    pub(crate) fn demarrer_diffusion(&mut self) {
        if self.diffusion.live.is_some() || self.diffusion.attente.is_some() {
            return;
        }
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).expect("hasard du système indisponible");
        self.diffusion.attente = Some(key);
        self.diffusion.regulateur = partage::Regulateur::new();
        self.diffusion.ouverte = false;
        let r = &self.diffusion.reglages;
        ki_voice::journal(format!(
            "diffusion demandée : {:?}, plafond {}p, {} i/s, {} kbit/s, encodeur {:?}, curseur {}, \
             aperçu {}",
            r.source, r.max_height, r.fps, r.kbps, r.encodeur, r.cursor, r.preview
        ));
        self.send(ClientMsg::StreamStart {
            meta: self.diffusion.reglages.meta(&key),
            stream_key: ki_protocol::hex_encode(&key),
            couches: true,
        });
    }

    /// Le serveur a accordé le stream : la capture démarre, l'émission aussi.
    pub(crate) fn diffusion_accordee(&mut self, stream_id: u32) {
        let Some(key) = self.diffusion.attente.take() else { return };
        let Some(conn) = &self.session.conn else { return };
        let force_idr = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cadence = std::sync::Arc::new(std::sync::Mutex::new(self.diffusion.reglages.meta(&key)));
        let stats = std::sync::Arc::new(ki_video::StageStats::default());
        // Les deux qualités : la basse, que le serveur demandera pour les
        // connexions lentes, et la haute, suspendue quand plus personne ne
        // la regarde.
        let qualites = std::sync::Arc::new(ki_video::Qualites::default());
        let Some(emit) = conn.video_emit(
            stream_id,
            key,
            force_idr.clone(),
            cadence.clone(),
            stats.clone(),
            qualites.clone(),
        ) else {
            self.info = Some("diffusion impossible : pas de connexion".into());
            return;
        };
        // Les vignettes de ce que je diffuse, prises au passage.
        let commandes = conn.commandes();
        let emit = crate::vignettes::brancher(emit, qualites.clone(), move |m| {
            let _ = commandes.send(crate::net::Cmd::Send(m));
        });
        let apercu: std::sync::Arc<std::sync::Mutex<Option<egui::ColorImage>>> =
            Default::default();
        let sink: ki_video::FrameSink = {
            let (apercu, ctx) = (apercu.clone(), self.app_ctx.clone());
            std::sync::Arc::new(move |frame: ki_video::RgbaFrame| {
                // Converti ici, sur le fil vidéo : le fil d'interface n'a
                // plus que la texture à pousser.
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [frame.width, frame.height],
                    &frame.rgba,
                );
                *apercu.lock().unwrap() = Some(image);
                ctx.request_repaint();
            })
        };
        let reglages = self.diffusion.reglages.clone();
        // L'instant zéro des horodatages, partagé par l'image et le son.
        let origine = std::time::Instant::now();
        match ki_video::StreamerLoop::start(
            stats.clone(),
            sink.clone(),
            emit.clone(),
            reglages.config(),
            force_idr.clone(),
            origine,
            Some(qualites.clone()),
        ) {
            Ok(boucle) => {
                let avec_son = reglages.son;
                let seq_audio = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
                self.diffusion.live = Some(partage::GoLive {
                    boucle,
                    stats,
                    stream_id,
                    apercu,
                    emit,
                    sink,
                    force_idr,
                    cadence,
                    reglages,
                    key,
                    seq_audio: seq_audio.clone(),
                    audio: None,
                    origine,
                    qualites,
                });
                self.diffusion.cadence = partage::Cadence::new();
                self.diffusion.journal_flux = std::time::Instant::now();
                ki_voice::journal(format!("diffusion démarrée (stream {stream_id})"));
                secours::marquer_diffusion(&format!("{:?}", self.diffusion.reglages.encodeur));
                self.info = Some("tu diffuses ton écran".into());
                if avec_son {
                    let audio = self.demarrer_son_du_jeu(stream_id, key, seq_audio, origine);
                    if let Some(g) = &mut self.diffusion.live {
                        g.audio = audio;
                    }
                }
            }
            Err(e) => {
                ki_voice::journal(format!("diffusion impossible : {e:#}"));
                self.info = Some(format!("capture impossible : {e:#}"));
                self.send(ClientMsg::StreamStop);
            }
        }
    }

    /// Le son du jeu : la boucle de tout le système sauf ki-chat, en Opus
    /// stéréo, chiffré avec la clé du stream. Un échec (Windows trop
    /// ancien, refus du système) n'empêche pas la vidéo — il se dit.
    pub(crate) fn demarrer_son_du_jeu(
        &mut self,
        stream_id: u32,
        key: [u8; 32],
        seq: std::sync::Arc<std::sync::atomic::AtomicU64>,
        origine: std::time::Instant,
    ) -> Option<ki_voice::jeu::GameAudio> {
        let emit = self.session.conn.as_ref()?.game_audio_emit(stream_id, key, seq);
        match ki_voice::jeu::GameAudio::start(96_000, emit, origine) {
            Ok(a) => Some(a),
            Err(e) => {
                ki_voice::journal(format!("son du jeu indisponible : {e:#}"));
                self.info = Some(format!("son du jeu indisponible : {e:#}"));
                None
            }
        }
    }

    /// Les réglages ont changé pendant une diffusion : la capture repart
    /// avec les nouveaux, le stream continue — même clé, même séquence, les
    /// spectateurs ne voient qu'une trame clé de plus.
    /// Les réglages de diffusion en vigueur : les siens, le débit plafonné
    /// au palier que le serveur demande quand un spectateur ne suit pas.
    pub(crate) fn reglages_effectifs(&self) -> partage::Reglages {
        let mut r = self.diffusion.reglages.clone();
        if let Some(p) = self.diffusion.palier {
            r.kbps = r.kbps.min(p.max(450));
            // La résolution et la cadence suivent le débit : à 1,5 Mbit/s,
            // du 720p30 net vaut mieux que du 1080p60 en bouillie — c'est
            // ce qui rendait la vidéo « infâme mais fluide ».
            if let Some((hauteur, fps)) = ki_video::qualite_pour_debit(r.kbps) {
                r.max_height = partage::plafonner_hauteur(r.max_height, hauteur);
                r.fps = r.fps.min(fps);
            }
        }
        if let Some((hauteur, fps)) = self.diffusion.regulateur.cran_actuel() {
            r.max_height = partage::plafonner_hauteur(r.max_height, hauteur);
            r.fps = r.fps.min(fps);
        }
        r
    }

    /// Le budget que le serveur demande pour ma diffusion : le palier de la
    /// haute (0 : plus personne ne la regarde, elle ne part plus), la basse
    /// à encoder en plus pour les connexions lentes, et d'où vient la
    /// contrainte.
    pub(crate) fn budget_de_diffusion(&mut self, kbps: u32, basse: Option<u32>, montant: bool) {
        let Some(g) = &self.diffusion.live else { return };
        // La haute suspendue : l'aperçu continue, rien ne part ; elle repart
        // d'une trame clé.
        if kbps == 0 {
            if g.qualites.suspendre_haute(true) {
                ki_voice::journal("diffusion : personne ne regarde la qualité haute — elle ne part plus".to_string());
            }
        } else if g.qualites.suspendre_haute(false) {
            g.force_idr.store(true, std::sync::atomic::Ordering::Relaxed);
            ki_voice::journal("diffusion : la qualité haute repart".to_string());
        }
        // La basse : réglée à chaud, sans relancer la capture.
        if g.qualites.basse() != basse {
            g.qualites.regler_basse(basse);
            ki_voice::journal(match basse {
                Some(k) => {
                    let (h, f) = ki_video::qualite_basse(k, g.stats.dims().1.max(360), g.reglages.fps);
                    format!("diffusion : qualité basse {h}p{f} à {k} kbit/s pour les connexions lentes")
                }
                None => "diffusion : plus personne en qualité basse".to_string(),
            });
        }
        self.diffusion.basse = basse;
        if kbps == 0 {
            return;
        }
        // Le palier de la haute, comme avant — la cause en plus.
        let palier = (kbps < self.diffusion.reglages.kbps).then_some(kbps);
        self.diffusion.montant = montant && palier.is_some();
        if palier != self.diffusion.palier {
            ki_voice::journal(match palier {
                Some(p) if montant => format!("diffusion : palier {p} kbit/s — ta connexion montante ne suit pas"),
                Some(p) => format!("diffusion : palier {p} kbit/s — un spectateur ne suit pas"),
                None => "diffusion : le palier revient au réglage".to_string(),
            });
            self.diffusion.palier = palier;
            self.rediffuser();
        }
    }

    pub(crate) fn rediffuser(&mut self) {
        let Some(g) = self.diffusion.live.take() else { return };
        let effectifs = self.reglages_effectifs();
        if g.reglages == effectifs {
            self.diffusion.live = Some(g);
            return;
        }
        match g.reconfigurer(&effectifs) {
            Ok(mut g) => {
                // Le son du jeu suit sa case, sans toucher à la vidéo.
                if !effectifs.son {
                    g.audio = None;
                } else if g.audio.is_none() {
                    // La séquence de la diffusion, pas une neuve : voir
                    // `GoLive::seq_audio`.
                    g.audio =
                        self.demarrer_son_du_jeu(g.stream_id, g.key, g.seq_audio.clone(), g.origine);
                }
                // Cadence et débit changent tout de suite ; les dimensions,
                // la couche réseau les annoncera d'elle-même à la première
                // trame si elles bougent.
                let mut meta = effectifs.meta(&g.key);
                // Le réglage reste le réglage : `effectifs` porte le débit
                // réduit par un palier, que le serveur prenait pour le
                // nouveau plafond — la qualité ne remontait plus jamais.
                meta.reglage = self.diffusion.reglages.kbps;
                let (w, h) = g.stats.dims();
                meta.width = w as u16;
                meta.height = h as u16;
                *g.cadence.lock().unwrap() = meta;
                self.send(ClientMsg::StreamMetaUpdate { meta });
                self.diffusion.texture = None;
                self.diffusion.live = Some(g);
            }
            Err(e) => {
                ki_voice::journal(format!("diffusion interrompue au changement de réglages : {e:#}"));
                self.info = Some(format!("diffusion interrompue : {e:#}"));
                self.diffusion.texture = None;
                // Arrêtée proprement, même en échec : le marqueur tombe.
                secours::lever_diffusion();
                self.send(ClientMsg::StreamStop);
            }
        }
    }

    /// Arrête sa propre diffusion, côté capture ET côté serveur.
    pub(crate) fn arreter_diffusion(&mut self) {
        self.diffusion.palier = None;
        self.diffusion.montant = false;
        self.diffusion.basse = None;
        self.diffusion.regulateur = partage::Regulateur::new();
        secours::lever_diffusion();
        if let Some(g) = self.diffusion.live.take() {
            ki_voice::journal(format!(
                "diffusion arrêtée (stream {}) : {} trames encodées, sautées capture {} / \
                 encodeur {} / réseau {}",
                g.stream_id,
                g.stats.encoded.load(std::sync::atomic::Ordering::Relaxed),
                g.stats.skipped.load(std::sync::atomic::Ordering::Relaxed),
                g.stats.enc_skipped.load(std::sync::atomic::Ordering::Relaxed),
                g.stats.net_dropped.load(std::sync::atomic::Ordering::Relaxed),
            ));
            g.arreter();
        }
        self.diffusion.attente = None;
        self.diffusion.texture = None;
        self.diffusion.confirmer_arret = false;
        self.send(ClientMsg::StreamStop);
    }

    /// Le sélecteur « Diffuser mon écran » : la source, les réglages, et le
    /// bouton qui lance. Pendant une diffusion, les mêmes réglages
    /// s'appliquent à chaud.
    pub(crate) fn diffusion_window(&mut self, ctx: &egui::Context) {
        if !self.diffusion.ouverte {
            return;
        }
        let en_direct = self.diffusion.live.is_some();
        let in_voice = self.session.voice_channel.is_some();
        let mut ouvert = true;
        let mut lancer = false;
        let mut arreter = false;
        let mut change = false;
        let titre = if en_direct { "Réglages de la diffusion" } else { "Diffuser mon écran" };
        ki_ui::fenetre::Fenetre::new("diffuser", titre)
            .ouverte(&mut ouvert)
            .fixe()
            .largeur(360.0)
            .ancree(egui::Align2::CENTER_CENTER, [0.0, -20.0])
            .show(ctx, |ui| {
                if self.diffusion.sources.perimees() {
                    self.diffusion.sources.rafraichir();
                }
                change = partage::reglages_ui(ui, &mut self.diffusion.reglages, &mut self.diffusion.sources);
                ui.add_space(espace::L);
                ui.horizontal(|ui| {
                    if en_direct {
                        if ui::Bouton::new("Arrêter la diffusion").icone(Icon::Close).teinte(Ton::Danger).show(ui)
                            .clicked()
                        {
                            arreter = true;
                        }
                    } else if in_voice {
                        if ui::Bouton::new("Démarrer la diffusion").icone(Icon::Screen).principal().show(ui)
                            .clicked()
                        {
                            lancer = true;
                        }
                    } else {
                        ui.label(
                            Texte::Libelle.riche(ui, "rejoins un salon vocal pour diffuser"),
                        );
                    }
                });
            });
        if change {
            // De nouveaux réglages : le régulateur repart de zéro.
            self.diffusion.regulateur = partage::Regulateur::new();
            self.rediffuser();
        }
        if lancer {
            self.demarrer_diffusion();
        }
        if arreter {
            self.arreter_diffusion();
            self.diffusion.ouverte = false;
        }
        if !ouvert {
            self.diffusion.ouverte = false;
        }
    }

    /// Les fenêtres du partage d'écran : l'aperçu du streamer, et la vue du
    /// spectateur. Chaque image décodée arrive par un slot partagé ; elle
    /// devient texture ici, sur le fil UI — jamais ailleurs.
    pub(crate) fn partage_windows(&mut self, ctx: &egui::Context) {
        // --- Mon aperçu ---
        // La source peut s'évanouir sous nos pieds (la fenêtre diffusée se
        // ferme) : la diffusion s'arrête proprement plutôt que de figer.
        if self.diffusion.live.as_ref().is_some_and(|g| g.boucle.source_closed()) {
            ki_voice::journal("la fenêtre diffusée a été fermée : diffusion arrêtée".into());
            self.arreter_diffusion();
            self.info = Some("la fenêtre diffusée a été fermée : diffusion arrêtée".into());
        } else if self.diffusion.live.as_ref().is_some_and(|g| g.boucle.en_panne()) {
            // La capture ou l'encodeur a lâché, source toujours ouverte : plus
            // rien ne part. On conclut comme pour une fenêtre fermée, avec la
            // raison que le fil vidéo a laissée — l'arrêt l'emporterait.
            let raison = self.diffusion
                .live
                .as_ref()
                .and_then(|g| g.stats.prendre_avis())
                .unwrap_or_else(|| "la capture ou l'encodeur a lâché".into());
            ki_voice::journal(format!("diffusion arrêtée : {raison}"));
            self.arreter_diffusion();
            self.info = Some(format!("diffusion arrêtée : {raison}"));
        }
        if let Some(g) = &self.diffusion.live {
            let frame = g.apercu.lock().unwrap().take();
            if let Some(image) = frame {
                crate::images::poser_trame(ctx, &mut self.diffusion.texture, "go-live-apercu", image);
            }
            use std::sync::atomic::Ordering::Relaxed;
            self.diffusion.cadence.relever(
                g.stats.encoded.load(Relaxed),
                g.stats.encoded_bytes.load(Relaxed),
            );
            let (w, h) = g.stats.dims();
            let moteur = if g.stats.materiel.load(Relaxed) { "NVENC" } else { "CPU" };
            let etat = format!(
                "{moteur} · {w}x{h} · {:.0} i/s · {:.0} kbit/s · encodage {:.1} ms · sautées : \
                 capture {}, encodeur {}, réseau {}",
                self.diffusion.cadence.fps,
                self.diffusion.cadence.kbps,
                g.stats.encode_ms.get(),
                g.stats.skipped.load(Relaxed),
                g.stats.enc_skipped.load(Relaxed),
                g.stats.net_dropped.load(Relaxed),
            );
            let etat = match self.diffusion.palier {
                Some(p) if self.diffusion.montant => format!("{etat} · palier {p} kbit/s (ta connexion ne suit pas)"),
                Some(p) => format!("{etat} · palier {p} kbit/s (un spectateur ne suit pas)"),
                None => etat,
            };
            // La qualité basse, pour les connexions lentes ; la haute que
            // plus personne ne regarde.
            let etat = match g.stats.basse_dims() {
                (w, h) if h > 0 => format!(
                    "{etat} · qualité basse {w}x{h} à {} kbit/s (connexions lentes)",
                    self.diffusion.basse.unwrap_or(0)
                ),
                _ => etat,
            };
            let etat = if g.qualites.haute_suspendue() {
                format!("{etat} · qualité haute suspendue (personne ne la regarde)")
            } else {
                etat
            };
            // L'encodeur qui ne suit pas : un cran plus bas, et on le dit.
            let regle = self.diffusion.regulateur.tick(&g.stats, g.reglages.fps, g.reglages.preview);
            let etat = match self.diffusion.regulateur.cran_actuel() {
                Some((h, f)) => format!("{etat} · encodeur : {h}p{f} (il ne suivait pas au réglage)"),
                None => etat,
            };
            // La même ligne au journal toutes les dix secondes : c'est elle
            // qui dira, à distance, où une diffusion a coincé.
            if self.diffusion.journal_flux.elapsed() >= std::time::Duration::from_secs(10) {
                self.diffusion.journal_flux = std::time::Instant::now();
                ki_voice::journal(format!("diffusion : {etat}"));
            }
            // Ce que le fil vidéo a à dire à la personne qui diffuse : un
            // encodeur qui n'a pas pu s'ouvrir, un repli.
            if let Some(avis) = g.stats.prendre_avis() {
                ki_voice::journal(format!("diffusion : {avis}"));
                self.info = Some(avis);
            }
            // Qui regarde, d'après la dernière annonce du serveur — rien
            // face à un serveur d'avant, qui n'en dit rien.
            let qui_regarde = self.diffusion.spectateurs.get(&g.stream_id).map(|ids| {
                let noms: Vec<&str> = ids
                    .iter()
                    .filter_map(|id| self.session.members.iter().find(|m| m.user_id == *id))
                    .map(|m| m.username.as_str())
                    .collect();
                match noms.as_slice() {
                    [] => "personne ne regarde encore".to_string(),
                    [seul] => format!("1 spectateur : {seul}"),
                    _ => format!("{} spectateurs : {}", noms.len(), noms.join(", ")),
                }
            });
            let mut arreter = false;
            let mut reglages = false;
            let mut ouvert = true;
            let avec_apercu = g.reglages.preview;
            // La croix de la barre de titre arrête la diffusion : cette
            // fenêtre est son tableau de bord, la fermer c'est finir.
            ki_ui::fenetre::Fenetre::new("ma_diffusion", "Tu diffuses ton écran")
                .ouverte(&mut ouvert)
                .largeur(380.0)
                .show(ctx, |ui| {
                    if let Some(tex) = &self.diffusion.texture {
                        let dispo = ui.available_size();
                        let taille = tex.size_vec2();
                        // L'image garde toujours la place de la ligne de
                        // stats et des boutons sous elle.
                        let hauteur = (dispo.y - 64.0).max(60.0);
                        let echelle = (dispo.x / taille.x).min(hauteur / taille.y).min(1.0);
                        ui.image((tex.id(), taille * echelle.max(0.05)));
                    } else if avec_apercu {
                        ui.label(RichText::new("démarrage de la capture…").color(TEXT_DIM()));
                    } else {
                        ui.label(
                            RichText::new("aperçu désactivé — la diffusion tourne")
                                .color(TEXT_DIM()),
                        );
                    }
                    ui.add_space(espace::XS);
                    if let Some(qui) = &qui_regarde {
                        ui.label(Texte::Libelle.riche_ton(ui, Ton::Neutre, qui));
                    }
                    ui.label(Texte::Aide.riche(ui, etat).monospace());
                    ui.add_space(espace::S);
                    ui.horizontal(|ui| {
                        if ui::Bouton::new("Arrêter").icone(Icon::Close).show(ui).clicked() {
                            arreter = true;
                        }
                        if ui::Bouton::new("Réglages").icone(Icon::Sliders).show(ui).clicked() {
                            reglages = true;
                        }
                    });
                });
            if arreter {
                self.arreter_diffusion();
            } else if !ouvert {
                // La croix ou Échap : on peut fermer par mégarde, on demande.
                self.diffusion.confirmer_arret = true;
            }
            if self.diffusion.confirmer_arret && self.diffusion.live.is_some() {
                let mut decision: Option<bool> = None;
                let boite = ki_ui::fenetre::Modale::new("arreter_diffusion", "Arrêter la diffusion ?")
                    .largeur(360.0)
                    .show(ctx, |ui| {
                        ui::hint(ui, qui_regarde.as_deref().unwrap_or("ton écran n'est plus partagé au salon"));
                        ui.add_space(espace::M);
                        ui.horizontal(|ui| {
                            if ui::Bouton::new("Arrêter").icone(Icon::Close).teinte(Ton::Danger).show(ui).clicked() {
                                decision = Some(true);
                            }
                            if ui::Bouton::new("Continuer").show(ui).clicked() {
                                decision = Some(false);
                            }
                        });
                    });
                match decision {
                    Some(true) => self.arreter_diffusion(),
                    Some(false) => self.diffusion.confirmer_arret = false,
                    None if boite.fermee => self.diffusion.confirmer_arret = false,
                    None => {}
                }
            }
            if reglages {
                self.diffusion.ouverte = true;
                self.diffusion.sources.rafraichir();
            }
            if let Some(mot) = regle {
                ki_voice::journal(format!("diffusion : {mot}"));
                self.info = Some(mot);
                self.rediffuser();
            }
        }

        // --- Ce que je regarde ---
        self.regard_windows(ctx);
    }

    /// Combien regardent le stream de `m`, s'il diffuse — selon la
    /// dernière annonce du serveur (rien face à un serveur d'avant).
    pub(crate) fn nb_spectateurs(&self, m: &Member) -> usize {
        m.streaming.and_then(|s| self.diffusion.spectateurs.get(&s)).map_or(0, Vec::len)
    }
}
