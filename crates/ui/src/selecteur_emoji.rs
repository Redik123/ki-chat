//! Le sélecteur d'emoji : un bouton sourire, et au-dessus un panneau — une
//! recherche (en français ou en anglais), les récents, les catégories, la
//! grille en couleur et le nom de l'emoji survolé. Plus besoin d'ouvrir
//! celui de Windows.
//!
//! La liste vient d'Unicode (le crate `emojis`, ses noms anglais et ses
//! codes courts `:joy:`) ; les emoji courants ont en plus leurs mots
//! français, plus bas. Les récents et la teinte de peau se retiennent d'une
//! session à l'autre.

use std::sync::OnceLock;

use egui::{Align2, CornerRadius, FontId, Id, Key, ScrollArea, Sense, Ui, Vec2};
use emojis::{Emoji, Group, SkinTone};

use crate::composants as c;
use crate::icones::Icon;
use crate::jetons::{couleur, espace, rayon, texte};

/// Combien d'emoji par rangée.
const COLONNES: usize = 9;
/// Le côté d'une case.
const CASE: f32 = 36.0;
/// La hauteur de la grille, en rangées.
const RANGEES_VISIBLES: f32 = 7.0;
/// Combien de récents on garde : deux rangées.
const RECENTS: usize = 2 * COLONNES;
/// La largeur du panneau : à qui veut le loger dans son propre cadre.
pub const LARGEUR: f32 = COLONNES as f32 * CASE;
/// Combien de résultats de recherche on montre au plus.
const RESULTATS: usize = 12 * COLONNES;

/// Le bouton sourire et son panneau, ouvert au-dessus de lui : rend l'emoji
/// choisi. Le panneau se ferme au choix — Maj le garde ouvert —, d'un clic
/// ailleurs ou d'Échap.
pub fn bouton(ui: &mut Ui, bulle: &str) -> Option<String> {
    let reponse = c::Bouton::icone_seule(Icon::Sourire).bulle(bulle).show(ui);
    let mut choisi = None;
    egui::Popup::from_toggle_button_response(&reponse)
        .align(egui::RectAlign::TOP_END)
        .gap(espace::S)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            choisi = panneau(ui);
            if choisi.is_some() && !ui.input(|i| i.modifiers.shift) {
                ui.close();
            }
        });
    choisi
}

/// Ce qui se retient d'une session à l'autre.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Memoire {
    /// Les derniers choisis, le plus récent d'abord, teinte comprise.
    recents: Vec<String>,
    /// La teinte de peau : 0 (par défaut) à 5 (foncée).
    teinte: u8,
}

/// Ce qui ne dure que le temps d'ouvrir le panneau.
#[derive(Clone, Default)]
struct Etat {
    recherche: String,
    /// La rangée des teintes est-elle dépliée ?
    teintes: bool,
    /// La rangée où défiler (un onglet de catégorie cliqué).
    aller_a: Option<usize>,
    /// La dernière image où le panneau s'est montré : s'il ne s'est pas
    /// montré à la précédente, il vient de s'ouvrir.
    derniere_image: u64,
    survol: Option<&'static Emoji>,
}

/// Le panneau seul : rend l'emoji choisi.
pub fn panneau(ui: &mut Ui) -> Option<String> {
    let id = Id::unique("ki-ui-selecteur-emoji");
    let mut memoire = ui.data_mut(|d| d.get_persisted_mut_or_default::<Memoire>(id).clone());
    let mut etat = ui.data_mut(|d| d.get_temp_mut_or_default::<Etat>(id).clone());
    let image = ui.ctx().cumulative_frame_nr();
    let vient_de_s_ouvrir = etat.derniere_image + 1 < image;
    if vient_de_s_ouvrir {
        etat.recherche.clear();
        etat.teintes = false;
    }
    etat.derniere_image = image;
    let teinte = teinte_de(memoire.teinte);
    let largeur = LARGEUR;
    ui.set_width(largeur);
    ui.spacing_mut().item_spacing = Vec2::new(espace::S, espace::S);
    let mut choisi: Option<&'static Emoji> = None;

    // La recherche, et la teinte de peau à côté.
    ui.horizontal(|ui| {
        let champ = ui.add(
            c::champ(&mut etat.recherche, "Chercher un emoji")
                .desired_width(largeur - CASE - espace::S),
        );
        if vient_de_s_ouvrir {
            champ.request_focus();
        }
        // Entrée : le premier résultat.
        if champ.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            choisi = chercher(&plier(etat.recherche.trim())).first().map(|&e| avec_teinte(e, teinte));
        }
        let main = emojis::get("✋").map(|e| avec_teinte(e, teinte));
        if let Some(main) = main {
            if case(ui, main.as_str()).on_hover_text("Teinte de peau").clicked() {
                etat.teintes = !etat.teintes;
            }
        }
    });
    if etat.teintes {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for n in 0..6 {
                let Some(main) = emojis::get("✋").map(|e| avec_teinte(e, teinte_de(n))) else { continue };
                if case(ui, main.as_str()).clicked() {
                    memoire.teinte = n;
                    etat.teintes = false;
                }
            }
        });
    }

    let requete = plier(etat.recherche.trim());
    let catalogue = catalogue();
    // Les onglets des catégories : un clic y défile.
    if requete.is_empty() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for &(groupe, ligne) in &catalogue.debuts {
                let (nom, icone) = groupe_fr(groupe);
                if case(ui, icone).on_hover_text(nom).clicked() {
                    let decalage = usize::from(!memoire.recents.is_empty()) * (1 + memoire.recents.len().div_ceil(COLONNES));
                    etat.aller_a = Some(decalage + ligne);
                }
            }
        });
    }
    c::hairline(ui);

    // La grille : les récents puis les catégories, ou les résultats.
    let recents: Vec<&'static Emoji> = memoire.recents.iter().filter_map(|r| emojis::get(r)).collect();
    let resultats;
    let mut lignes: Vec<Ligne<'_>> = Vec::new();
    if requete.is_empty() {
        if !recents.is_empty() {
            lignes.push(Ligne::Titre("Récents"));
            lignes.extend(recents.chunks(COLONNES).map(|r| Ligne::Emoji(r, false)));
        }
        lignes.extend(catalogue.lignes.iter().cloned());
    } else {
        resultats = chercher(&requete);
        lignes.extend(resultats.chunks(COLONNES).map(|r| Ligne::Emoji(r, true)));
    }
    // Une hauteur fixe : posée dans une zone qui défile déjà, une grille
    // prendrait sinon la place qui reste à l'écran, une rangée parfois.
    let mut zone = ScrollArea::vertical()
        .id_salt("ki-ui-selecteur-emoji-grille")
        .max_height(RANGEES_VISIBLES * CASE)
        .min_scrolled_height(RANGEES_VISIBLES * CASE)
        .auto_shrink([false, true]);
    if let Some(n) = etat.aller_a.take() {
        zone = zone.vertical_scroll_offset(n as f32 * CASE);
    }
    if lignes.is_empty() {
        ui.add_space(espace::M);
        c::hint(ui, "Aucun emoji ne s'appelle comme ça.");
        ui.add_space(espace::M);
    } else {
        // Des rangées collées : show_rows compte leur hauteur, espacement
        // compris.
        ui.spacing_mut().item_spacing.y = 0.0;
        zone.show_rows(ui, CASE, lignes.len(), |ui, rangees| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            for ligne in &lignes[rangees] {
                match ligne {
                    Ligne::Titre(titre) => {
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(largeur, CASE), Sense::hover());
                        ui.painter().text(
                            rect.left_center() + Vec2::new(espace::XS, 0.0),
                            Align2::LEFT_CENTER,
                            *titre,
                            FontId::proportional(texte::PETIT),
                            couleur::TEXT_DIM(),
                        );
                    }
                    Ligne::Emoji(rangee, teinter) => {
                        ui.horizontal(|ui| {
                            for &e in *rangee {
                                let e = if *teinter { avec_teinte(e, teinte) } else { e };
                                let reponse = case(ui, e.as_str());
                                if reponse.hovered() {
                                    etat.survol = Some(e);
                                }
                                if reponse.clicked() {
                                    choisi = Some(e);
                                }
                            }
                        });
                    }
                }
            }
        });
    }

    // Le pied : l'emoji survolé, son nom et son code court.
    ui.spacing_mut().item_spacing.y = espace::S;
    c::hairline(ui);
    let (pied, _) = ui.allocate_exact_size(Vec2::new(largeur, 32.0), Sense::hover());
    if let Some(e) = etat.survol {
        let vignette = egui::Rect::from_min_size(pied.min, Vec2::splat(pied.height()));
        if !crate::emoji::peindre_vignette(ui.painter(), vignette.shrink(2.0), e.as_str()) {
            ui.painter().text(vignette.center(), Align2::CENTER_CENTER, e.as_str(), FontId::proportional(22.0), couleur::TEXT());
        }
        let x = vignette.right() + espace::S;
        let nom = ki_emoji_noms::nom(e);
        let code = e.shortcode().map(|s| format!("  :{s}:")).unwrap_or_default();
        let mut job = egui::text::LayoutJob::default();
        job.append(nom, 0.0, egui::TextFormat::simple(FontId::proportional(texte::COURANT), couleur::TEXT()));
        job.append(&code, 0.0, egui::TextFormat::simple(FontId::proportional(texte::PETIT), couleur::TEXT_FAINT()));
        job.wrap.max_width = pied.right() - x;
        job.wrap.max_rows = 1;
        let galley = ui.painter().layout_job(job);
        let y = pied.center().y - galley.size().y / 2.0;
        ui.painter().galley(egui::pos2(x, y), galley, couleur::TEXT());
    } else {
        ui.painter().text(
            pied.left_center(),
            Align2::LEFT_CENTER,
            "Survole un emoji pour voir son nom",
            FontId::proportional(texte::PETIT),
            couleur::TEXT_FAINT(),
        );
    }

    if let Some(e) = choisi {
        let e = e.as_str().to_owned();
        memoire.recents.retain(|r| *r != e);
        memoire.recents.insert(0, e.clone());
        memoire.recents.truncate(RECENTS);
        ui.data_mut(|d| {
            *d.get_persisted_mut_or_default::<Memoire>(id) = memoire;
            *d.get_temp_mut_or_default::<Etat>(id) = etat;
        });
        return Some(e);
    }
    ui.data_mut(|d| {
        *d.get_persisted_mut_or_default::<Memoire>(id) = memoire;
        *d.get_temp_mut_or_default::<Etat>(id) = etat;
    });
    None
}

/// Une case de la grille : l'emoji en vignette couleur (ou en texte, sans
/// police emoji), surligné au survol.
fn case(ui: &mut Ui, emoji: &str) -> egui::Response {
    let (rect, reponse) = ui.allocate_exact_size(Vec2::splat(CASE), Sense::click());
    if ui.is_rect_visible(rect) {
        if reponse.hovered() {
            ui.painter().rect_filled(rect.shrink(1.0), CornerRadius::same(rayon::M), couleur::BG_HOVER());
        }
        if !crate::emoji::peindre_vignette(ui.painter(), rect.shrink(6.0), emoji) {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, emoji, FontId::proportional(22.0), couleur::TEXT());
        }
    }
    reponse
}

/// Une rangée de la grille. `bool` : l'emoji prend-il la teinte choisie
/// (les récents gardent la leur).
#[derive(Clone)]
enum Ligne<'a> {
    Titre(&'static str),
    Emoji(&'a [&'static Emoji], bool),
}

// ---------------------------------------------------------------------
// Le catalogue
// ---------------------------------------------------------------------

struct Catalogue {
    /// Les rangées : le titre de chaque catégorie, puis ses emoji.
    lignes: Vec<Ligne<'static>>,
    /// La rangée où commence chaque catégorie.
    debuts: Vec<(Group, usize)>,
}

/// Le catalogue, fait une fois : sur une machine qui peint les emoji en
/// couleur, ceux que sa police ne connaît pas en sont écartés (plus récents
/// qu'elle, ou les drapeaux, que Windows ne dessine pas).
fn catalogue() -> &'static Catalogue {
    static CATALOGUE: OnceLock<Catalogue> = OnceLock::new();
    CATALOGUE.get_or_init(|| {
        let mut lignes = Vec::new();
        let mut debuts = Vec::new();
        for groupe in Group::iter() {
            let membres: Vec<&'static Emoji> = groupe.emojis().filter(|e| peignable(e)).collect();
            if membres.is_empty() {
                continue;
            }
            debuts.push((groupe, lignes.len()));
            lignes.push(Ligne::Titre(groupe_fr(groupe).0));
            let membres: &'static [&'static Emoji] = Box::leak(membres.into_boxed_slice());
            lignes.extend(membres.chunks(COLONNES).map(|r| Ligne::Emoji(r, true)));
        }
        Catalogue { lignes, debuts }
    })
}

/// Sur une machine qui peint les emoji en couleur, ceux que sa police ne
/// connaît pas sont écartés (plus récents qu'elle, ou les drapeaux, que
/// Windows ne dessine pas).
fn peignable(emoji: &Emoji) -> bool {
    static COULEUR: OnceLock<bool> = OnceLock::new();
    !*COULEUR.get_or_init(|| crate::emoji::police().is_some()) || crate::emoji::peignable(emoji.as_str())
}

/// Les emoji qui répondent à `requete`, en français comme en anglais, les
/// meilleurs d'abord : l'emoji et son nom. Pour chercher sans ouvrir le
/// sélecteur ; seulement ceux que ce PC sait peindre.
pub fn rechercher(requete: &str, max: usize) -> Vec<(&'static str, String)> {
    ki_emoji_noms::rechercher_si(requete, max, peignable)
}

/// Les emoji qui répondent à `requete` (déjà pliée) : voir
/// [`ki_emoji_noms::chercher`].
fn chercher(requete: &str) -> Vec<&'static Emoji> {
    ki_emoji_noms::chercher(requete, RESULTATS, peignable)
}

fn teinte_de(n: u8) -> SkinTone {
    match n {
        1 => SkinTone::Light,
        2 => SkinTone::MediumLight,
        3 => SkinTone::Medium,
        4 => SkinTone::MediumDark,
        5 => SkinTone::Dark,
        _ => SkinTone::Default,
    }
}

fn avec_teinte(emoji: &'static Emoji, teinte: SkinTone) -> &'static Emoji {
    if teinte == SkinTone::Default {
        return emoji;
    }
    emoji.with_skin_tone(teinte).unwrap_or(emoji)
}

fn groupe_fr(groupe: Group) -> (&'static str, &'static str) {
    match groupe {
        Group::SmileysAndEmotion => ("Smileys et émotions", "😀"),
        Group::PeopleAndBody => ("Personnes", "👋"),
        Group::AnimalsAndNature => ("Animaux et nature", "🐻"),
        Group::FoodAndDrink => ("Nourriture et boissons", "🍔"),
        Group::TravelAndPlaces => ("Voyages et lieux", "🚗"),
        Group::Activities => ("Activités", "⚽"),
        Group::Objects => ("Objets", "💡"),
        Group::Symbols => ("Symboles", "🔣"),
        Group::Flags => ("Drapeaux", "🏁"),
    }
}

/// En minuscules, sans accents : « Cœur » et « coeur » se trouvent pareil.
pub use ki_emoji_noms::plier;

#[cfg(test)]
mod tests {
    use super::*;

    /// La recherche du sélecteur passe par ki-emoji-noms.
    #[test]
    fn chercher_trouve_le_feu() {
        assert_eq!(chercher(&plier("feu")).first().map(|e| e.as_str()), Some("🔥"));
        assert_eq!(rechercher("fire", 1)[0].0, "🔥");
    }

    #[test]
    fn le_catalogue_a_ses_categories() {
        let catalogue = catalogue();
        assert!(catalogue.debuts.len() >= 8, "{} catégories", catalogue.debuts.len());
        let emoji: usize = catalogue.lignes.iter().map(|l| if let Ligne::Emoji(r, _) = l { r.len() } else { 0 }).sum();
        assert!(emoji > 1000, "{emoji} emoji");
        for &(_, ligne) in &catalogue.debuts {
            assert!(matches!(catalogue.lignes[ligne], Ligne::Titre(_)));
        }
    }

    #[test]
    fn une_teinte_s_applique_a_qui_en_a() {
        let pouce = emojis::get("👍").unwrap();
        assert_eq!(avec_teinte(pouce, SkinTone::Medium).as_str(), "👍🏽");
        let feu = emojis::get("🔥").unwrap();
        assert_eq!(avec_teinte(feu, SkinTone::Medium).as_str(), "🔥");
    }
}
