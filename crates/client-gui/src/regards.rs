//! Regarder les écrans des autres : jusqu'à quatre streams à la fois.
//!
//! Chaque stream regardé est un [`Flux`] : ses fils (réseau, décodeur, son —
//! [`crate::partage::Regard`]), son volume, et sa [`Vue`], ce que les fenêtres
//! en montrent. Un seul remplit la fenêtre ; plusieurs font une mosaïque
//! ([`crate::mosaique`]), dans ki-chat, dans la scène du salon vocal ou dans
//! la fenêtre détachée — à un seul de ces endroits à la fois.
//!
//! À plusieurs, ce qui ne se voit pas ne coûte rien : le serveur apprend ce
//! qui s'affiche en petit (la qualité basse suffit) et ce que personne ne
//! voit (plus une image ne part, le son continue).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use ki_protocol::{ClientMsg, Member};
use ki_ui::jetons::{espace, marge, rayon};
use ki_ui::typo::Texte;

use crate::icons::Icon;
use crate::mosaique::{self, Geste, Tuile};
use crate::partage::{self, Cadence};
use crate::theme::{self, TEXT_DIM};
use crate::vignettes::{self, Vignettes};
use crate::{regard_detache, ui, KiApp};

/// Les streams regardés à la fois, au plus.
const MAX: usize = ki_protocol::STREAMS_PAR_SALON;
/// Hors de vue depuis ce temps, les images cessent d'arriver : un simple
/// passage devant la fenêtre ne les coupe pas.
const CACHE_APRES: Duration = Duration::from_secs(3);

/// Ce que les fenêtres montrent d'un stream. Se clone : la fenêtre détachée
/// dessine à son rythme, hors de l'application.
#[derive(Clone)]
pub(crate) struct Vue {
    pub(crate) id: u32,
    pub(crate) nom: String,
    /// La dernière image décodée, pas encore montée en texture.
    image: Arc<Mutex<Option<egui::ColorImage>>>,
    images: Arc<AtomicU64>,
    basse: Arc<AtomicBool>,
    saut: Arc<AtomicU64>,
    ecran: Arc<Mutex<(Option<egui::TextureHandle>, Cadence)>>,
}

impl Vue {
    fn new(r: &partage::Regard) -> Self {
        Self {
            id: r.stream_id,
            nom: r.streamer.clone(),
            image: r.image.clone(),
            images: r.images.clone(),
            basse: r.basse.clone(),
            saut: r.saut.clone(),
            ecran: Arc::new(Mutex::new((None, Cadence::new()))),
        }
    }

    /// La dernière image, montée en texture s'il en est arrivé une.
    pub(crate) fn texture(&self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        let ecran = &mut *self.ecran.lock().unwrap();
        if let Some(image) = self.image.lock().unwrap().take() {
            crate::images::poser_trame(ctx, &mut ecran.0, "regard", image);
        }
        ecran.1.relever(self.images.load(Relaxed), 0);
        ecran.0.clone()
    }

    /// Sa ligne d'état. `petit` : la qualité basse est voulue, elle ne dit
    /// rien de la connexion.
    pub(crate) fn etat(&self, petit: bool) -> String {
        let ecran = self.ecran.lock().unwrap();
        let basse = self.basse.load(Relaxed) && !petit;
        regard_detache::ligne_etat(ecran.0.as_ref(), ecran.1.fps, basse, self.saut.load(Relaxed))
    }
}

/// Un stream que je regarde.
pub(crate) struct Flux {
    regard: partage::Regard,
    vue: Vue,
    /// Volume de son son du jeu (1.0 = 100 %).
    volume: f32,
    /// Le streamer est sur ce PC (un second ki-chat) : son son du jeu est
    /// coupé chez nous, sinon sa capture nous recapturerait sans fin.
    meme_machine: bool,
    /// L'entendre ou non, si son haut-parleur en a décidé.
    son: Option<bool>,
    /// Ce que le serveur sait de son affichage : (en petit, caché).
    dit: (bool, bool),
}

/// Les streams que je regarde, et la fenêtre qui les montre.
pub(crate) struct MonRegard {
    pub(crate) flux: Vec<Flux>,
    /// Celui qu'on a agrandi ; les autres sont en bande.
    agrandi: Option<u32>,
    /// Le dernier volume choisi pour un stream regardé seul : le prochain
    /// commence là.
    pub(crate) volume: f32,
    /// Dans leur propre fenêtre système — à poser sur un second écran —, et
    /// en plein écran.
    detache: bool,
    plein_ecran: bool,
    /// Cette fenêtre, tant qu'ils sont détachés.
    fenetre: Option<regard_detache::Fenetre>,
    /// La place de cette fenêtre la dernière fois, retenue d'un stream à
    /// l'autre et d'un lancement à l'autre.
    pub(crate) place_detachee: Option<crate::place::Place>,
    /// L'image d'egui où ils ont été dessinés en dernier : la scène du salon
    /// vocal et la fenêtre de ki-chat ne les dessinent pas tous les deux.
    dessine: Option<u64>,
    /// Depuis quand personne ne peut les voir.
    hors_de_vue: Option<Instant>,
    /// Ce serveur comprend `RegardAffichage` et tient des vignettes.
    servi: bool,
    pub(crate) vignettes: Vignettes,
}

/// Ce que demandent les commandes sous les images.
#[derive(Default)]
struct Commandes {
    quitter: bool,
    detacher: bool,
    plein_ecran: bool,
    gestes: Vec<Geste>,
}

impl MonRegard {
    pub(crate) fn charger(get: &impl Fn(&str, &str) -> String) -> Self {
        Self {
            flux: Vec::new(),
            agrandi: None,
            volume: get("regard_volume", "1")
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite())
                .map_or(1.0, |v| v.clamp(0.0, 2.0)),
            detache: false,
            plein_ecran: false,
            fenetre: None,
            place_detachee: crate::place::Place::lire(&get("fenetre_stream", "")),
            dessine: None,
            hors_de_vue: None,
            servi: false,
            vignettes: Vignettes::default(),
        }
    }

    pub(crate) fn sur_bienvenue(&mut self, servi: bool) {
        self.servi = servi;
    }

    /// Je regarde ce stream.
    pub(crate) fn suit(&self, stream_id: u32) -> bool {
        self.flux.iter().any(|f| f.vue.id == stream_id)
    }

    /// Les streams sont dans leur propre fenêtre.
    #[cfg(all(debug_assertions, windows))]
    pub(crate) fn a_sa_fenetre(&self) -> bool {
        self.fenetre.is_some()
    }

    /// Une fenêtre au moins s'anime au rythme des streams.
    pub(crate) fn anime(&self) -> bool {
        self.flux.iter().any(|f| self.detache || !f.dit.1)
    }

    /// Affiché en petit, parmi d'autres.
    fn petit(&self, stream_id: u32) -> bool {
        self.flux.len() > 1 && self.agrandi != Some(stream_id)
    }

    /// Ceux qu'on entend, dans l'ordre.
    fn audibles(&self) -> Vec<bool> {
        let choix: Vec<Option<bool>> = self.flux.iter().map(|f| f.son).collect();
        let principal = self.agrandi.and_then(|id| self.flux.iter().position(|f| f.vue.id == id));
        let mut audibles = mosaique::audibles(&choix, principal.unwrap_or(0));
        for (a, f) in audibles.iter_mut().zip(&self.flux) {
            *a &= !f.meme_machine;
        }
        audibles
    }

    /// De quoi dessiner la mosaïque.
    fn tuiles(&self, ctx: &egui::Context) -> Vec<Tuile> {
        let audibles = self.audibles();
        self.flux
            .iter()
            .zip(audibles)
            .map(|(f, audible)| Tuile {
                id: f.vue.id,
                nom: f.vue.nom.clone(),
                texture: f.vue.texture(ctx),
                etat: f.vue.etat(self.petit(f.vue.id)),
                volume: f.volume,
                audible,
                meme_machine: f.meme_machine,
            })
            .collect()
    }

    /// Un stream de moins : s'il était agrandi, la grille revient ; s'il n'en
    /// reste qu'un, les haut-parleurs n'ont plus rien à dire.
    fn apres_un_depart(&mut self) {
        if self.agrandi.is_some_and(|id| !self.suit(id)) || self.flux.len() < 2 {
            self.agrandi = None;
        }
        if let [seul] = self.flux.as_mut_slice() {
            seul.son = None;
        }
    }
}

impl KiApp {
    /// Regarder le stream de `m` — si l'on partage son salon vocal, la seule
    /// condition que le serveur accepte. Un second clic ferme.
    pub(crate) fn regarder(&mut self, m: &Member) {
        let Some(stream_id) = m.streaming else { return };
        if Some(m.user_id) == self.session.my_id {
            return;
        }
        if self.regard.suit(stream_id) {
            self.fermer_flux(stream_id, true);
            return;
        }
        if m.voice.is_none() || m.voice != self.session.voice_channel {
            self.info = Some(format!(
                "rejoins le salon vocal de {} pour regarder son écran",
                m.username
            ));
            return;
        }
        if self.regard.flux.len() >= MAX {
            self.info = Some("quatre streams à la fois, au plus : ferme-en un d'abord".into());
            return;
        }
        self.send(ClientMsg::Watch { stream_id, couches: true });
    }

    /// WatchAccepted : la clé est là, le fil décodeur démarre.
    /// `meme_machine` : le streamer est ce PC (un second ki-chat) — son son
    /// du jeu est coupé chez nous, sinon sa capture nous recapturerait sans
    /// fin.
    pub(crate) fn regard_accepte(&mut self, stream_id: u32, key_hex: &str, meme_machine: bool) {
        // Deux clics d'affilée : on le regarde déjà.
        if self.regard.suit(stream_id) {
            return;
        }
        let Some(key) = ki_protocol::hex_decode(key_hex).and_then(|v| <[u8; 32]>::try_from(v).ok())
        else {
            self.info = Some("clé de stream invalide".into());
            return;
        };
        if self.regard.flux.len() >= MAX {
            self.send(ClientMsg::Unwatch { stream_id });
            return;
        }
        if meme_machine {
            ki_voice::journal("visionnage : streamer sur cette machine, son du jeu coupé ici".into());
        }
        // Bornés : un spectateur dont le décodage ne suit pas ne doit pas
        // entasser le retard en mémoire (voir `partage::FILE_TRAMES_MAX`).
        let (tx, rx) = std::sync::mpsc::sync_channel(partage::FILE_TRAMES_MAX);
        let (audio_tx, audio_rx) = std::sync::mpsc::sync_channel(partage::FILE_SON_MAX);
        if let Some(conn) = &self.session.conn {
            conn.brancher_flux(stream_id, tx, audio_tx);
        }
        let streamer = self.session
            .members
            .iter()
            .find(|m| m.streaming == Some(stream_id))
            .map(|m| m.username.clone())
            .unwrap_or_else(|| "?".into());
        let regard = partage::Regard::demarrer(
            stream_id,
            streamer,
            key,
            rx,
            audio_rx,
            self.link.engine.clone(),
            self.app_ctx.clone(),
        );
        regard.detache.store(self.regard.detache, Relaxed);
        self.regard.flux.push(Flux {
            vue: Vue::new(&regard),
            regard,
            volume: self.regard.volume,
            meme_machine,
            son: None,
            dit: (false, false),
        });
        self.regler_les_flux();
    }

    /// Ferme un des streams regardés. `prevenir` : envoyer Unwatch au serveur
    /// (inutile quand c'est lui qui vient d'annoncer la fin du stream).
    pub(crate) fn fermer_flux(&mut self, stream_id: u32, prevenir: bool) {
        let Some(i) = self.regard.flux.iter().position(|f| f.vue.id == stream_id) else { return };
        let flux = self.regard.flux.remove(i);
        if prevenir {
            self.send(ClientMsg::Unwatch { stream_id });
        }
        if let Some(conn) = &self.session.conn {
            conn.debrancher_flux(stream_id);
        }
        flux.regard.arreter();
        // Ce qui restait de son du jeu à jouer ne se joue pas.
        if let Some(engine) = self.link.engine.lock().unwrap().as_ref() {
            engine.aux_clear(stream_id);
        }
        self.regard.apres_un_depart();
        if self.regard.flux.is_empty() {
            self.regard.fenetre = None;
            self.regard.detache = false;
            self.regard.plein_ecran = false;
            self.regard.hors_de_vue = None;
        }
        self.regler_les_flux();
    }

    /// Ferme tout ce que je regarde.
    pub(crate) fn fermer_regard(&mut self, prevenir: bool) {
        self.regard.flux.iter().for_each(|f| f.regard.prevenir_arret());
        while let Some(id) = self.regard.flux.last().map(|f| f.vue.id) {
            self.fermer_flux(id, prevenir);
        }
    }

    /// ki-chat se ferme : le serveur est prévenu, et les fils à arrêter
    /// rendus à l'appelant.
    pub(crate) fn quitter_les_flux(&mut self) -> Vec<partage::Regard> {
        let flux = std::mem::take(&mut self.regard.flux);
        for f in &flux {
            self.send(ClientMsg::Unwatch { stream_id: f.vue.id });
        }
        flux.into_iter().map(|f| f.regard).collect()
    }

    /// Le volume de chaque stream, tel que le moteur le mixe — zéro pour ceux
    /// qu'on n'écoute pas —, et le rythme des réveils. Redit à chaque tour :
    /// un moteur relancé ne les connaît pas.
    fn regler_les_flux(&self) {
        let r = &self.regard;
        if r.flux.is_empty() {
            return;
        }
        if let Some(engine) = self.link.engine.lock().unwrap().as_ref() {
            for (f, audible) in r.flux.iter().zip(r.audibles()) {
                engine.set_aux_gain(f.vue.id, if audible { f.volume } else { 0.0 });
            }
        }
        for f in &r.flux {
            f.regard.plusieurs.store(r.flux.len() > 1, Relaxed);
        }
    }

    /// À chaque tour, fenêtre cachée comprise : les volumes, ce que le
    /// serveur doit savoir de l'affichage, les vignettes.
    pub(crate) fn tick_streams(&mut self, ctx: &egui::Context) {
        self.regler_les_flux();
        if !self.session.welcomed || !self.regard.servi {
            return;
        }
        if !self.regard.flux.is_empty() {
            let cachee = if self.regard.detache {
                ctx.input(|i| i.raw.viewports.get(&regard_detache::id()).is_some_and(|v| v.minimized == Some(true)))
            } else {
                self.zone.hors_de_vue()
            };
            let depuis = self.regard.hors_de_vue.filter(|_| cachee).or(cachee.then(Instant::now));
            self.regard.hors_de_vue = depuis;
            // Seul, un stream arrive toujours, comme il l'a toujours fait.
            let plusieurs = self.regard.flux.len() > 1;
            let cache = plusieurs && depuis.is_some_and(|t| t.elapsed() >= CACHE_APRES);
            let mut a_dire = Vec::new();
            for i in 0..self.regard.flux.len() {
                let stream_id = self.regard.flux[i].vue.id;
                let petit = self.regard.petit(stream_id);
                if std::mem::replace(&mut self.regard.flux[i].dit, (petit, cache)) != (petit, cache) {
                    a_dire.push(ClientMsg::RegardAffichage { stream_id, petit, cache });
                }
            }
            a_dire.into_iter().for_each(|m| self.send(m));
        }

        // Les vignettes des autres : celles de mon salon vocal seulement.
        let salon = self.session.voice_channel;
        let du_salon = || self.session.members.iter().filter(|m| salon.is_some() && m.voice == salon);
        let presents: Vec<u32> = du_salon().filter_map(|m| m.streaming).collect();
        let accompagne = du_salon().any(|m| Some(m.user_id) != self.session.my_id);
        for m in self.regard.vignettes.tick(ctx, &presents) {
            self.send(m);
        }
        // Et la mienne, s'il y a quelqu'un pour la voir.
        let mienne = &mut self.regard.vignettes.mienne;
        match &self.diffusion.live {
            Some(g) if accompagne && mienne.is_none_or(|t| t.elapsed() >= vignettes::PAS) => {
                *mienne = Some(Instant::now());
                // Personne ne regarde : l'encodeur dort, il lui faut une
                // image exprès. Sinon une trame clé passe toutes les deux
                // secondes.
                if g.qualites.haute_suspendue() {
                    g.force_idr.store(true, Relaxed);
                }
                g.qualites.demander_vignette();
            }
            Some(_) => {}
            None => *mienne = None,
        }
    }

    fn appliquer_gestes(&mut self, gestes: Vec<Geste>) {
        for geste in gestes {
            match geste {
                Geste::Agrandir(qui) => self.regard.agrandi = qui,
                Geste::Fermer(id) => self.fermer_flux(id, true),
                Geste::Son(id, oui) => self.pour_le_flux(id, |f| f.son = Some(oui)),
                Geste::Volume(id, volume) => {
                    let seul = self.regard.flux.len() == 1;
                    self.pour_le_flux(id, |f| {
                        f.volume = volume;
                        // Toucher au volume, c'est vouloir l'entendre.
                        f.son = if seul { None } else { Some(true) };
                    });
                    if seul {
                        self.regard.volume = volume;
                    }
                }
            }
        }
        self.regler_les_flux();
    }

    fn pour_le_flux(&mut self, id: u32, agir: impl FnOnce(&mut Flux)) {
        if let Some(f) = self.regard.flux.iter_mut().find(|f| f.vue.id == id) {
            agir(f);
        }
    }

    /// Les streams regardés dans la scène du salon vocal, commandes
    /// comprises. Faux s'il n'y a rien à y mettre.
    pub(crate) fn streams_dans(&mut self, ui: &mut egui::Ui) -> bool {
        let passe = ui.ctx().cumulative_pass_nr();
        if self.regard.flux.is_empty() || self.regard.detache || self.regard.dessine == Some(passe) {
            return false;
        }
        self.regard.dessine = Some(passe);
        let c = self.dessiner_les_streams(ui, f32::INFINITY);
        self.suivre_les_commandes(c);
        true
    }

    /// La vue du spectateur : la fenêtre dans ki-chat, ou la fenêtre à part
    /// quand on l'a détachée. Rien si la scène vient de les dessiner.
    pub(crate) fn regard_windows(&mut self, ctx: &egui::Context) {
        if self.regard.detache {
            self.regard_fenetre_detachee(ctx);
            return;
        }
        let passe = ctx.cumulative_pass_nr();
        if self.regard.flux.is_empty() || self.regard.dessine == Some(passe) {
            return;
        }
        self.regard.dessine = Some(passe);
        let mut c = Commandes::default();
        let mut ouvert = true;
        // La croix de la barre de titre quitte le visionnage, comme le
        // bouton en bas — que l'on ne voit plus quand la fenêtre est
        // agrandie au-delà de l'écran.
        ki_ui::fenetre::Fenetre::new("regard", self.titre_du_regard())
            .ouverte(&mut ouvert)
            .largeur(900.0)
            .show(ctx, |ui| c = self.dessiner_les_streams(ui, 2.0));
        c.quitter |= !ouvert;
        self.suivre_les_commandes(c);
    }

    fn titre_du_regard(&self) -> String {
        match self.regard.flux.as_slice() {
            [seul] => format!("Écran de {}", seul.vue.nom),
            plusieurs => format!("{} streams", plusieurs.len()),
        }
    }

    fn suivre_les_commandes(&mut self, c: Commandes) {
        self.appliquer_gestes(c.gestes);
        if c.quitter {
            self.fermer_regard(true);
        } else if (c.detacher || c.plein_ecran) && !self.regard.flux.is_empty() {
            self.regard.detache = true;
            self.regard.plein_ecran = c.plein_ecran;
        }
    }

    /// Les images et la ligne de commandes. `echelle_max` : de combien une
    /// image seule peut être agrandie.
    fn dessiner_les_streams(&self, ui: &mut egui::Ui, echelle_max: f32) -> Commandes {
        let mut c = Commandes::default();
        let ctx = &ui.ctx().clone();
        let dispo = ui.available_size();
        // Les images laissent toujours la place de la ligne du bas : boutons
        // et cadence restent visibles.
        let hauteur = (dispo.y - 44.0).max(60.0);
        let seul = match self.regard.flux.as_slice() {
            [seul] => Some(seul),
            _ => None,
        };
        if let Some(f) = seul {
            if let Some(tex) = f.vue.texture(ctx) {
                let taille = tex.size_vec2();
                let echelle = (dispo.x / taille.x).min(hauteur / taille.y).min(echelle_max);
                // Centrée : plus étroite que la fenêtre — bornée par la
                // hauteur, ou un 360p qu'on n'agrandit pas plus de deux
                // fois —, elle restait collée à gauche, une bande vide à
                // droite.
                ui.vertical_centered(|ui| ui.image((tex.id(), taille * echelle.max(0.05))));
            } else {
                ui.label(egui::RichText::new("en attente de la première image…").color(TEXT_DIM()));
            }
        } else {
            let tuiles = self.regard.tuiles(ctx);
            // Dans sa fenêtre, plus large que haute ; dans la scène, toute la
            // place donnée.
            let libre = echelle_max.is_infinite() && hauteur.is_finite();
            let max = if libre { hauteur } else { hauteur.min(dispo.x * 0.75) };
            let h = mosaique::hauteur(dispo.x, max, &tuiles, self.regard.agrandi);
            let (zone, _) = ui.allocate_exact_size(egui::vec2(dispo.x, h), egui::Sense::hover());
            c.gestes = mosaique::dessiner(ui, zone, &tuiles, self.regard.agrandi);
        }
        ui.add_space(espace::S);
        ui.horizontal_wrapped(|ui| {
            let quitter = if seul.is_some() { "Quitter le visionnage" } else { "Tout fermer" };
            c.quitter = ui::Bouton::new(quitter).icone(Icon::Close).show(ui).clicked();
            // Sa propre fenêtre : sur le second écran, ou en plein écran —
            // là où un stream se regarde vraiment.
            c.detacher = ui::Bouton::new("Détacher").icone(Icon::Screen).show(ui)
                .on_hover_text("dans sa propre fenêtre, à poser sur un second écran")
                .clicked();
            c.plein_ecran = ui::Bouton::new("Plein écran").icone(Icon::Screen).show(ui)
                .on_hover_text(if seul.is_some() {
                    "Échap pour en sortir, F11 ou double-clic pour y revenir"
                } else {
                    "Échap pour en sortir, F11 pour y revenir"
                })
                .clicked();
            let Some(f) = seul else {
                ui.add_space(espace::M);
                let mot = if self.regard.agrandi.is_some() {
                    "clique sur l'image pour revenir à la mosaïque"
                } else {
                    "clique sur une image pour l'agrandir"
                };
                ui.label(Texte::Aide.riche(ui, mot));
                return;
            };
            ui.add_space(espace::M);
            // Le fond de la scène a la couleur du rail : une carte dessous,
            // que la moitié vide se voie.
            let change = if echelle_max.is_infinite() {
                let carte = egui::Frame::NONE.fill(theme::BG_RAISED()).corner_radius(rayon::M);
                carte
                    .inner_margin(marge::symetrique(espace::M, 0.0))
                    .show(ui, |ui| ui.horizontal(|ui| volume_du_jeu(ui, f.volume, f.meme_machine)).inner)
                    .inner
            } else {
                volume_du_jeu(ui, f.volume, f.meme_machine)
            };
            if let Some(volume) = change {
                c.gestes.push(Geste::Volume(f.vue.id, volume));
            }
            let etat = f.vue.etat(false);
            if !etat.is_empty() {
                ui.label(Texte::Aide.riche(ui, &etat).monospace());
            }
        });
        c
    }

    /// Les streams dans leur propre fenêtre système (`regard_detache`) : elle
    /// se dessine seule, au rythme des images ; on lui dit ce qu'on veut,
    /// elle nous dit ce qu'on lui a demandé.
    fn regard_fenetre_detachee(&mut self, ctx: &egui::Context) {
        let demandes = self.regard.fenetre.as_ref().map(regard_detache::Fenetre::demandes).unwrap_or_default();
        self.appliquer_gestes(demandes.gestes);
        if demandes.basculer_plein {
            self.regard.plein_ecran = !self.regard.plein_ecran;
        }
        if demandes.quitter {
            self.fermer_regard(true);
        }
        if self.regard.flux.is_empty() {
            return;
        }
        if demandes.rattacher {
            self.rattacher_regard(ctx);
            return;
        }
        let audibles = self.regard.audibles();
        let montres = self
            .regard
            .flux
            .iter()
            .zip(audibles)
            .map(|(f, audible)| {
                f.regard.detache.store(true, Relaxed);
                regard_detache::Montre {
                    vue: f.vue.clone(),
                    volume: f.volume,
                    audible,
                    meme_machine: f.meme_machine,
                }
            })
            .collect();
        let titre = self.titre_du_regard();
        let place = self.regard.place_detachee;
        let fenetre = self.regard.fenetre.get_or_insert_with(|| regard_detache::Fenetre::new(place));
        fenetre.montrer(ctx, &titre, montres, self.regard.agrandi, self.regard.plein_ecran);
        // Retenue à chaque image : la fenêtre peut disparaître de bien des
        // façons (quitter, rattacher, fin du stream, fermeture de ki-chat).
        if let Some(place) = fenetre.place() {
            self.regard.place_detachee = Some(place);
        }
    }

    /// Les streams reviennent dans la fenêtre principale.
    fn rattacher_regard(&mut self, ctx: &egui::Context) {
        self.regard.detache = false;
        self.regard.plein_ecran = false;
        self.regard.fenetre = None;
        for f in &self.regard.flux {
            f.regard.detache.store(false, Relaxed);
        }
        // Si elle est réduite dans la zone, le stream disparaîtrait de
        // l'écran tout en continuant d'être décodé et mixé — on la rouvre
        // avec lui.
        if self.zone.reduite() {
            self.rouvrir_depuis_zone(ctx);
        }
    }

    /// L'image du stream `stream_id` : celle qu'on regarde, la mienne si
    /// c'est moi qui diffuse ; à défaut, sa vignette.
    pub(crate) fn image_du_stream(&self, stream_id: u32) -> Option<egui::TextureHandle> {
        let regardee = self.regard.flux.iter().find(|f| f.vue.id == stream_id);
        let mienne = self.diffusion.live.as_ref().filter(|g| g.stream_id == stream_id);
        regardee
            .and_then(|f| f.vue.texture(&self.app_ctx))
            .or_else(|| mienne.and(self.diffusion.texture.clone()))
            .or_else(|| self.regard.vignettes.montrer(stream_id))
    }
}

/// Le volume du son du jeu d'un stream regardé seul, à son volume à soi —
/// mixé par le moteur vocal, il suit aussi le volume général et la mise en
/// sourdine. Rend le volume s'il vient de changer.
pub(crate) fn volume_du_jeu(ui: &mut egui::Ui, volume: f32, meme_machine: bool) -> Option<f32> {
    if meme_machine {
        ui.label(Texte::Aide.riche(ui, "son du jeu coupé : le streamer est sur ce PC")).on_hover_text(
            "sa capture exclut son propre ki-chat, pas celui-ci : \
             rejouer son son ici le lui renverrait en boucle",
        );
        return None;
    }
    let mut pct = volume * 100.0;
    ui.add(egui::Slider::new(&mut pct, 0.0..=200.0).text("son du jeu").suffix(" %").integer())
        .on_hover_text("le son du stream est ramené au niveau des voix : 100 %, c'est ce niveau ; ce curseur l'ajuste")
        .changed()
        .then_some(pct / 100.0)
}
