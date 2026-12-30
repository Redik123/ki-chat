//! Les streams regardés dans leur propre fenêtre système, à poser sur un
//! second écran ou à mettre en plein écran. Un seul la remplit ; plusieurs y
//! font leur mosaïque ([`crate::mosaique`]).
//!
//! Une fenêtre « différée » d'egui : elle a ses propres images, au rythme
//! du stream, sans repeindre la fenêtre principale à chacune — celle-ci peut
//! être réduite dans la zone de notification pendant ce temps (et eframe,
//! depuis 0.34, ne la réveille plus alors qu'au dixième de seconde). Le
//! décodeur la réveille directement (`partage::Regard::detache`) ; l'image,
//! elle la charge elle-même.
//!
//! Ses commandes — quitter, rattacher, plein écran, volume —, elle les
//! laisse à l'application : des demandes que celle-ci lit à sa prochaine
//! image, et pour lesquelles la fenêtre la réveille.
//!
//! L'image remplit la fenêtre, noir autour ; la barre de commandes se
//! montre au mouvement de la souris et s'efface deux secondes après. Échap
//! sort du plein écran, puis rattache ; F11 et le double-clic basculent le
//! plein écran ; la croix quitte le visionnage, comme dans ki-chat.

use ki_ui::typo::Texte;
use ki_ui::jetons::{espace, texte};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Sense, Vec2};

use crate::icons::Icon;
use crate::mosaique::{self, Geste, Tuile};
use crate::place::{Place, Rendu};
use crate::regards::{volume_du_jeu, Vue};
use crate::theme::{self, TEXT_DIM};
use crate::ui;

/// La barre de commandes, en bas de l'image.
const HAUTEUR_BARRE: f32 = 46.0;

/// La fenêtre du stream détaché, pour qui veut la réveiller.
pub fn id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("regard-detache")
}

/// Ce que la fenêtre demande à l'application.
#[derive(Default)]
pub struct Demandes {
    pub quitter: bool,
    pub rattacher: bool,
    pub basculer_plein: bool,
    pub gestes: Vec<Geste>,
}

/// Un stream à montrer, avec ce que l'application a décidé de son son.
pub(crate) struct Montre {
    pub(crate) vue: Vue,
    pub(crate) volume: f32,
    pub(crate) audible: bool,
    pub(crate) meme_machine: bool,
}

/// La fenêtre détachée : vit tant que le stream est détaché.
pub struct Fenetre {
    etat: Arc<Mutex<Etat>>,
    icone: Arc<egui::IconData>,
}

/// Ce que la fenêtre et l'application se partagent. Les deux tournent sur
/// le même fil, l'une après l'autre : le verrou n'est jamais disputé.
struct Etat {
    // De l'application vers la fenêtre, à chaque image de l'application.
    plein_voulu: bool,
    montres: Vec<Montre>,
    agrandi: Option<u32>,
    // À la fenêtre.
    /// Sa barre de titre a été passée en sombre — une fois par naissance
    /// de la fenêtre.
    barre_sombre: bool,
    /// Le dernier mouvement de souris : la barre de commandes s'efface peu
    /// après.
    souris: Instant,
    /// Ce qu'il reste à rendre de la place retenue la dernière fois : la
    /// position, puis la taille (voir `place`).
    place_a_rendre: Option<Rendu>,
    // De la fenêtre vers l'application.
    demandes: Demandes,
    /// Sa place, tant qu'elle est ordinaire — ni plein écran, ni maximisée,
    /// ni minimisée : ce que l'application retiendra pour la prochaine fois.
    place: Option<Place>,
}

impl Fenetre {
    /// `place` : celle qu'avait la fenêtre la dernière fois ; rendue si elle
    /// touche encore un écran, sa taille seule sinon.
    pub fn new(place: Option<Place>) -> Self {
        // Un essai hors de l'écran y reste.
        let place = place.filter(|_| !crate::essai::hors_ecran());
        let etat = Etat {
            plein_voulu: false,
            montres: Vec::new(),
            agrandi: None,
            barre_sombre: false,
            souris: Instant::now(),
            place_a_rendre: place.map(|p| Rendu::depuis(p, p.sur_un_ecran())),
            demandes: Demandes::default(),
            place,
        };
        Self { etat: Arc::new(Mutex::new(etat)), icone: Arc::new(theme::app_icon()) }
    }

    /// Ce que la fenêtre demande depuis la dernière fois. À suivre avant de
    /// la montrer à nouveau : elle prendra alors ce qu'il en est résulté.
    pub fn demandes(&self) -> Demandes {
        std::mem::take(&mut self.etat.lock().unwrap().demandes)
    }

    /// La place de la fenêtre, à retenir pour la prochaine fois.
    pub fn place(&self) -> Option<Place> {
        self.etat.lock().unwrap().place
    }

    /// À chaque image de l'application, tant que les streams sont détachés :
    /// ce qu'il faut montrer, et comment. Sans cet appel, egui ferme la
    /// fenêtre.
    pub fn montrer(
        &self,
        ctx: &egui::Context,
        titre: &str,
        montres: Vec<Montre>,
        agrandi: Option<u32>,
        plein_voulu: bool,
    ) {
        {
            let mut e = self.etat.lock().unwrap();
            let change = e.agrandi != agrandi || e.montres.len() != montres.len() || e.plein_voulu != plein_voulu;
            (e.montres, e.agrandi, e.plein_voulu) = (montres, agrandi, plein_voulu);
            if change {
                ctx.request_repaint_of(id());
            }
        }
        let builder = egui::ViewportBuilder::default()
            .with_title(format!("{titre} — ki-chat"))
            .with_inner_size([1280.0, 720.0])
            .with_min_inner_size([320.0, 180.0])
            .with_icon(self.icone.clone());
        let builder =
            if crate::essai::hors_ecran() { builder.with_position([-12000.0, -10000.0]).with_taskbar(false).with_active(false) } else { builder };
        let etat = self.etat.clone();
        ctx.show_viewport_deferred(id(), builder, move |ui, _classe| {
            // Une image sur du noir : la barre reste sombre, quel que soit
            // le thème.
            ki_ui::theme::ui_toujours_sombre(ui, |ui| etat.lock().unwrap().dessiner(ui));
        });
    }
}

impl Etat {
    /// La place de cette fenêtre : rendue à sa naissance, image après image,
    /// puis relevée tant qu'elle est ordinaire. En plein écran — voulu ou
    /// déjà là — on ne rend ni ne relève rien : ce serait retenir la taille
    /// de l'écran.
    fn tenir_la_place(&mut self, ctx: &egui::Context, plein: bool) {
        let (dehors, dedans, minimisee, maximisee) = ctx.input(|i| {
            let v = i.viewport();
            (v.outer_rect, v.inner_rect, v.minimized == Some(true), v.maximized == Some(true))
        });
        if plein || self.plein_voulu || minimisee {
            return;
        }
        let pixels_par_point = ctx.pixels_per_point();
        if let Some(rendu) = self.place_a_rendre.take() {
            let (commande, suite) = rendu.avancer(pixels_par_point);
            if let Some(commande) = commande {
                ctx.send_viewport_cmd(commande);
            }
            self.place_a_rendre = suite;
            ctx.request_repaint();
            return;
        }
        if maximisee {
            return;
        }
        if let Some(place) = dehors.zip(dedans).and_then(|(dehors, dedans)| Place::relevee(dehors, dedans, pixels_par_point)) {
            self.place = Some(place);
        }
    }

    fn dessiner(&mut self, ui: &mut egui::Ui) {
        let ctx = &ui.ctx().clone();
        let seul = self.montres.len() == 1;
        let tuiles: Vec<Tuile> = self
            .montres
            .iter()
            .map(|m| Tuile {
                id: m.vue.id,
                nom: m.vue.nom.clone(),
                texture: m.vue.texture(ctx),
                etat: m.vue.etat(!seul && self.agrandi != Some(m.vue.id)),
                volume: m.volume,
                audible: m.audible,
                meme_machine: m.meme_machine,
            })
            .collect();

        if !self.barre_sombre {
            self.barre_sombre = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Dark));
        }
        // Le plein écran suit ce qu'on veut, dès que la fenêtre existe.
        let plein = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        if plein != self.plein_voulu {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.plein_voulu));
        }
        self.tenir_la_place(ctx, plein);
        let mut d = Demandes::default();
        if ctx.input(|i| i.viewport().close_requested()) {
            d.quitter = true;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if plein {
                d.basculer_plein = true;
            } else {
                d.rattacher = true;
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            d.basculer_plein = true;
        }
        if ctx.input(|i| i.pointer.delta() != Vec2::ZERO || i.pointer.any_down()) {
            self.souris = Instant::now();
            // Pour effacer la barre à l'heure, même si rien d'autre ne
            // repeint d'ici là.
            ctx.request_repaint_after(Duration::from_millis(2600));
        }
        let barre_visible = self.souris.elapsed() < Duration::from_millis(2500);

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::BLACK))
            .show(ui, |ui| {
                let dispo = ui.max_rect();
                let toile = ui.interact(dispo, egui::Id::unique("regard-toile"), Sense::click());
                if toile.double_clicked() {
                    d.basculer_plein = true;
                }
                match tuiles.as_slice() {
                    [Tuile { texture: Some(tex), .. }] => {
                        let taille = tex.size_vec2();
                        ui.painter().image(
                            tex.id(),
                            mosaique::caler(dispo, taille.x / taille.y),
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    // Plusieurs : la place de la barre reste libre. Elle ne
                    // couvre pas les commandes des images, et la mosaïque ne
                    // bouge pas quand elle se montre.
                    [_, _, ..] => {
                        let zone = dispo.with_max_y(dispo.bottom() - HAUTEUR_BARRE);
                        d.gestes = mosaique::dessiner(ui, zone, &tuiles, self.agrandi);
                    }
                    _ => {
                        ui.painter().text(
                            dispo.center(),
                            egui::Align2::CENTER_CENTER,
                            "en attente de la première image…",
                            egui::FontId::proportional(texte::TITRE),
                            TEXT_DIM(),
                        );
                    }
                }
                if !barre_visible {
                    return;
                }
                let barre = egui::Rect::from_min_max(egui::pos2(dispo.left(), dispo.bottom() - HAUTEUR_BARRE), dispo.max);
                ui.painter().rect_filled(barre, 0.0, theme::alpha(Color32::BLACK, 175));
                let mut ligne = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(barre.shrink2(Vec2::new(12.0, 7.0)))
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                let quitter = if seul { "Quitter" } else { "Tout fermer" };
                if ui::Bouton::new(quitter).icone(Icon::Close).show(&mut ligne).clicked() {
                    d.quitter = true;
                }
                if ui::Bouton::new("Rattacher").icone(Icon::ChevronLeft).show(&mut ligne)
                    .on_hover_text("revenir dans la fenêtre de ki-chat (Échap)")
                    .clicked()
                {
                    d.rattacher = true;
                }
                let mot = if plein { "Quitter le plein écran" } else { "Plein écran" };
                if ui::Bouton::new(mot).icone(Icon::Screen).show(&mut ligne)
                    .on_hover_text(if seul { "F11, ou double-clic sur l'image" } else { "F11" })
                    .clicked()
                {
                    d.basculer_plein = true;
                }
                // À plusieurs, chaque image a ses commandes.
                let [t] = tuiles.as_slice() else { return };
                ligne.add_space(espace::M);
                if let Some(volume) = volume_du_jeu(&mut ligne, t.volume, t.meme_machine) {
                    d.gestes.push(Geste::Volume(t.id, volume));
                }
                if !t.etat.is_empty() {
                    ligne.label(Texte::Aide.riche(ui, &t.etat).monospace());
                }
            });

        // Prises en compte ici sans attendre l'application : un curseur ne
        // revient pas en arrière sous la souris.
        for geste in &d.gestes {
            match *geste {
                Geste::Agrandir(qui) => self.agrandi = qui,
                Geste::Volume(id, volume) => {
                    if let Some(m) = self.montres.iter_mut().find(|m| m.vue.id == id) {
                        m.volume = volume;
                    }
                }
                Geste::Fermer(_) | Geste::Son(..) => {}
            }
        }

        // Les demandes s'ajoutent à celles que l'application n'a pas encore
        // lues, et la réveillent : réduite, elle ne repeint pas d'elle-même.
        let rien = !d.quitter && !d.rattacher && !d.basculer_plein && d.gestes.is_empty();
        if !rien {
            let en_cours = &mut self.demandes;
            en_cours.quitter |= d.quitter;
            en_cours.rattacher |= d.rattacher;
            en_cours.basculer_plein ^= d.basculer_plein;
            en_cours.gestes.append(&mut d.gestes);
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }
}

/// La ligne d'état d'un stream regardé : sa taille, sa cadence, et ce qui
/// pourrait passer pour une panne — la qualité basse (sa connexion ne
/// suivait pas la haute), les sauts (son PC ne décode pas assez vite,
/// l'image saute pour rester à l'heure ; dit pendant dix secondes).
pub fn ligne_etat(tex: Option<&egui::TextureHandle>, fps: f32, basse: bool, saut_ms: u64) -> String {
    let Some(tex) = tex else { return String::new() };
    let [w, h] = tex.size();
    let mut base = format!("{w}x{h} · {fps:.0} i/s");
    if basse {
        base.push_str(" · qualité réduite pour ta connexion");
    }
    let maintenant = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    if saut_ms > 0 && maintenant.saturating_sub(saut_ms) < 10_000 {
        base.push_str(" · ton PC ne suit pas : l'image saute pour rester à l'heure");
    }
    base
}
