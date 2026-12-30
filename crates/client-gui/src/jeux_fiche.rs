//! La fiche d'invitation à une partie, dans le fil d'un salon textuel.
//!
//! C'est un message ordinaire, avec un champ en plus : qui ne connaît pas les
//! jeux lit son texte. Ici, une fiche le remplace — l'image du jeu, qui
//! l'héberge, qui y joue, et de quoi le rejoindre. Le message ne sait que le
//! numéro de la partie et le nom du jeu ; tout le reste vit avec ce que dit le
//! serveur, et l'image vient de **ma** liste des jeux, jamais du message.
//!
//! Comme la page (`jeux_page.rs`), elle dessine un état qu'on lui prépare et
//! rend ce qu'on lui demande : le banc la montre dans tous ses états.

use eframe::egui::{self, vec2, CornerRadius, Sense, Stroke, Ui};
use ki_ui::composants::{self as ui, Ton};
use ki_ui::jetons::{couleur as c, espace, marge, rayon};
use ki_ui::typo::Texte;

use crate::jeux_page::{a_rejoindre, boutons_rejoindre, compte, etat_en_mots, peindre_image, visages, Partie};
use crate::parties::Acces;

/// La fiche ne s'étale pas dans un fil large.
const LARGEUR: f32 = 500.0;
/// En dessous, l'image passe au-dessus du texte.
const EMPILEE: f32 = 380.0;

/// Où en est la partie d'une fiche.
#[derive(Clone)]
pub enum Etat {
    /// Le serveur ne l'a pas encore dit.
    Attente,
    Finie,
    /// Les jeux ne s'ouvrent pas depuis ce ki-chat.
    PasIci,
    EnCours(Box<Partie>),
}

/// Une fiche, prête à dessiner.
#[derive(Clone)]
pub struct Fiche {
    pub jeu: String,
    pub nom: String,
    pub image: Option<egui::TextureHandle>,
    pub etat: Etat,
}

/// Dessine la fiche ; rend « rejoindre », avec ou sans le vocal.
pub fn dessiner(ui: &mut Ui, fiche: &Fiche) -> Option<bool> {
    // Un fil étroit va jusqu'au bord de la fenêtre, pas la fiche.
    let largeur = (ui.available_width() - espace::L).min(LARGEUR);
    let finie = matches!(fiche.etat, Etat::Finie);
    let vive = matches!(&fiche.etat, Etat::EnCours(p) if a_rejoindre(p));
    let bord = if vive { c::translucide(c::ACCENT(), 110) } else { c::BORDER_SOFT() };
    let mut choix = None;
    ui.add_space(espace::XXS);
    egui::Frame::NONE
        .fill(c::BG_RAISED())
        .stroke(Stroke::new(1.0_f32, bord))
        .corner_radius(CornerRadius::same(rayon::XL))
        .inner_margin(marge::egale(espace::L))
        .show(ui, |ui| {
            let dedans = largeur - 2.0 * espace::L - 2.0;
            ui.set_width(dedans);
            let image = |ui: &mut Ui, cote: f32| {
                let (rect, _) = ui.allocate_exact_size(vec2(cote, (cote * 9.0 / 16.0).round()), Sense::hover());
                if ui.is_rect_visible(rect) {
                    let coins = CornerRadius::same(rayon::L);
                    peindre_image(ui, rect, &fiche.jeu, &fiche.nom, fiche.image.as_ref(), coins);
                    // Finie, elle s'efface.
                    if finie {
                        ui.painter().rect_filled(rect, coins, c::translucide(c::BG_RAISED(), 170));
                    }
                }
            };
            if dedans < EMPILEE {
                image(ui, dedans);
                ui.add_space(espace::M);
                ui.vertical(|ui| choix = texte(ui, fiche));
            } else {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = espace::L;
                    image(ui, 168.0);
                    ui.vertical(|ui| choix = texte(ui, fiche));
                });
            }
        });
    ui.add_space(espace::XXS);
    choix
}

fn texte(ui: &mut Ui, fiche: &Fiche) -> Option<bool> {
    ui.spacing_mut().item_spacing.y = espace::XXS;
    let ton = if matches!(fiche.etat, Etat::Finie) { Ton::Discret } else { Ton::Neutre };
    ui.add(egui::Label::new(Texte::TitreSection.riche_ton(ui, ton, &fiche.nom)).wrap());
    let phrase = |ui: &mut Ui, mots: &str| {
        ki_ui::emoji::label_avec(ui, Texte::Libelle.riche(ui, mots), |l| l.wrap());
    };
    let partie = match &fiche.etat {
        Etat::Attente => {
            phrase(ui, "…");
            return None;
        }
        Etat::Finie => {
            phrase(ui, "La partie est finie");
            return None;
        }
        Etat::PasIci => {
            phrase(ui, "Les jeux s'ouvrent depuis ki-chat sous Windows");
            return None;
        }
        Etat::EnCours(partie) => partie,
    };
    let qui = format!("Chez {}", partie.hote.nom);
    phrase(ui, &if partie.dedans.is_empty() { qui } else { format!("{qui} · {}", compte(partie)) });
    if !partie.dedans.is_empty() {
        ui.add_space(espace::XS);
        visages(ui, &partie.dedans);
    }
    // Le jeu s'installe : il n'y a plus qu'à attendre.
    if let (Some(etat), Some((_, part)), true) = (etat_en_mots(partie), partie.avance, partie.en_route) {
        ui.add_space(espace::S);
        ui::meter(ui, part.unwrap_or(0.0), vec2(ui.available_width().min(260.0), 6.0), c::ACCENT());
        ui.add_space(espace::XXS);
        phrase(ui, &format!("{etat}, puis le jeu s'ouvre"));
        return None;
    }
    if let Some(etat) = etat_en_mots(partie) {
        ui.add_space(espace::XS);
        phrase(ui, &etat);
    }
    if !a_rejoindre(partie) && !matches!(partie.acces, Acces::Dedans { d_ici: false }) {
        return None;
    }
    ui.add_space(espace::S);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(espace::L, espace::S);
        boutons_rejoindre(ui, partie)
    })
    .inner
}
