//! Un graphique dans un message : le bloc de code ` ```graphique ` que Claude
//! écrit quand une tendance ou un écart se lit mieux dessinés (voir
//! [`markup::graphique`]). Des barres groupées pour comparer, une courbe pour
//! une évolution ; une seule échelle, la légende dès deux séries, les valeurs
//! au survol, et de quoi copier les données pour un tableur.
//!
//! Ailleurs — l'appli Android, la page des invités —, le même bloc se lit en
//! tableau ([`ki_protocol::rendu_html`]).

use eframe::egui::{self, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use ki_core::markup::{self, GenreGraphique, Graphique};
use ki_ui::jetons::{espace, marge, rayon, texte};
use ki_ui::typo::Texte;

use crate::theme::{self, TEXT_DIM, TEXT_FAINT};
use crate::ui::Ton;

/// Les couleurs des séries, toujours dans cet ordre : la première série est
/// bleue, la deuxième orange… Vérifiées sur le fond du fil (`BG_BASE`) pour
/// le contraste et pour les daltonismes ; le survol et la légende disent le
/// nom, la couleur ne le porte jamais seule.
const SERIES: [Color32; markup::SERIES_MAX] = [
    Color32::from_rgb(0x39, 0x87, 0xe5),
    Color32::from_rgb(0xd9, 0x59, 0x26),
    Color32::from_rgb(0x19, 0x9e, 0x70),
    Color32::from_rgb(0xc9, 0x85, 0x00),
    Color32::from_rgb(0xd5, 0x51, 0x81),
    Color32::from_rgb(0x90, 0x85, 0xe9),
];

/// La couleur de la série `s`, foncée ce qu'il faut sur un thème clair.
fn serie_en_couleur(s: usize) -> Color32 {
    ki_ui::theme::adapter(SERIES[s])
}

/// Ce qu'un graphique prend au plus de large, et la hauteur de son tracé.
const LARGEUR_MAX: f32 = 560.0;
const HAUTEUR: f32 = 180.0;
/// Une barre ne s'élargit pas au-delà : trois barres sur 560 pixels
/// resteraient des barres, pas des pavés.
const BARRE_MAX: f32 = 36.0;
/// Le vide entre deux barres d'un même groupe.
const ECART: f32 = 2.0;
/// L'arrondi du bout d'une barre — le bout qui porte la valeur.
const BOUT: u8 = 4;

/// Le graphique de `g`, à sa place dans le message. `cle` : de quoi le
/// retrouver d'une image à l'autre.
pub(crate) fn dessiner(ui: &mut egui::Ui, g: &Graphique, cle: impl std::hash::Hash + std::fmt::Debug) {
    let id = egui::Id::unique(("graphique", cle));
    ui.add_space(espace::XS);
    let cadre = egui::Frame::NONE
        .stroke(Stroke::new(1.0_f32, theme::BORDER()))
        .corner_radius(CornerRadius::same(rayon::M))
        .inner_margin(marge::symetrique(espace::M, espace::S))
        .show(ui, |ui| {
            let largeur = (ui.available_width().min(LARGEUR_MAX) - 2.0 * espace::M).max(160.0);
            ui.set_width(largeur);
            ui.spacing_mut().item_spacing.y = espace::XS;
            entete(ui, g);
            if g.series.len() >= 2 {
                legende(ui, g);
            }
            trace(ui, g, largeur);
        })
        .response
        .rect;
    crate::fil::copier_au_survol(ui, cadre, id.with("copie"), "Copier les données", || pour_un_tableur(g));
    ui.add_space(espace::XS);
}

/// Le titre, et l'unité en plus discret.
fn entete(ui: &mut egui::Ui, g: &Graphique) {
    if g.titre.is_empty() && g.unite.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = espace::S;
        if !g.titre.is_empty() {
            ki_ui::emoji::label(ui, Texte::Corps.gras(ui, &g.titre));
        }
        if !g.unite.is_empty() {
            ui.label(Texte::Aide.riche_ton(ui, Ton::Discret, format!("({})", g.unite)));
        }
    });
}

/// Une pastille de la couleur de chaque série, puis son nom.
fn legende(ui: &mut egui::Ui, g: &Graphique) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = espace::M;
        for (s, serie) in g.series.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = espace::XS;
                pastille(ui, g.genre, serie_en_couleur(s));
                ui.label(Texte::Aide.riche_ton(ui, Ton::Discret, &serie.nom));
            });
        }
    });
}

/// La marque d'une série : un carré pour des barres, un trait et son point
/// pour une courbe.
fn pastille(ui: &mut egui::Ui, genre: GenreGraphique, couleur: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(16.0, 12.0), Sense::hover());
    let p = ui.painter();
    match genre {
        GenreGraphique::Barres => {
            p.rect_filled(Rect::from_center_size(rect.center(), Vec2::splat(10.0)), CornerRadius::same(2), couleur);
        }
        GenreGraphique::Courbe => {
            p.line_segment([rect.left_center(), rect.right_center()], Stroke::new(2.0, couleur));
            p.circle_filled(rect.center(), 3.5, couleur);
        }
    }
}

/// L'échelle des valeurs : ses bornes et l'écart de ses repères, ronds
/// — 1, 2, 2,5 ou 5 fois une puissance de dix.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Echelle {
    bas: f64,
    haut: f64,
    pas: f64,
}

impl Echelle {
    /// Des barres partent de zéro : une barre deux fois plus haute vaut deux
    /// fois plus. Une courbe se resserre sur ses valeurs.
    fn pour(g: &Graphique) -> Self {
        let valeurs = g.series.iter().flat_map(|s| s.valeurs.iter().copied());
        let (mut bas, mut haut) = valeurs.fold((f64::INFINITY, f64::NEG_INFINITY), |(b, h), v| (b.min(v), h.max(v)));
        if g.genre == GenreGraphique::Barres {
            bas = bas.min(0.0);
            haut = haut.max(0.0);
        }
        if haut <= bas {
            // Des valeurs toutes égales : de quoi les poser au milieu — ou,
            // pour des barres toutes à zéro, une échelle de 0 à 1.
            match g.genre {
                GenreGraphique::Barres => haut = bas + 1.0,
                GenreGraphique::Courbe => {
                    let marge = if haut == 0.0 { 1.0 } else { haut.abs() / 2.0 };
                    bas -= marge;
                    haut += marge;
                }
            }
        }
        let brut = (haut - bas) / 4.0;
        let puissance = 10f64.powf(brut.log10().floor());
        let pas = [1.0, 2.0, 2.5, 5.0, 10.0]
            .iter()
            .map(|m| m * puissance)
            .find(|p| *p >= brut)
            .unwrap_or(10.0 * puissance);
        Self { bas: (bas / pas).floor() * pas, haut: (haut / pas).ceil() * pas, pas }
    }

    fn reperes(self) -> impl Iterator<Item = f64> {
        let n = ((self.haut - self.bas) / self.pas).round() as i64;
        (0..=n).map(move |k| self.bas + k as f64 * self.pas)
    }

    /// La hauteur à l'écran d'une valeur, entre `haut` et `bas` (en pixels,
    /// le haut de l'écran plus petit).
    fn y(self, v: f64, zone: Rect) -> f32 {
        let t = ((v - self.bas) / (self.haut - self.bas)) as f32;
        zone.bottom() - t * zone.height()
    }
}

/// Le tracé : les repères à gauche, les étiquettes dessous, les barres ou
/// la courbe, et ce que dit le survol.
fn trace(ui: &mut egui::Ui, g: &Graphique, largeur: f32) {
    let petit = FontId::proportional(texte::PETIT);
    let echelle = Echelle::pour(g);
    let reperes: Vec<(f64, String)> = echelle.reperes().map(|v| (v, markup::nombre_lisible(v))).collect();
    let marge_gauche = reperes
        .iter()
        .map(|(_, t)| ui.painter().layout_no_wrap(t.clone(), petit.clone(), TEXT_FAINT()).size().x)
        .fold(0.0, f32::max)
        + espace::S;
    let hauteur_etiquettes = ui.painter().layout_no_wrap("Ag".into(), petit.clone(), TEXT_FAINT()).size().y + espace::XS;
    let (rect, reponse) = ui.allocate_exact_size(Vec2::new(largeur, HAUTEUR + hauteur_etiquettes), Sense::hover());
    // Un demi-repère au-dessus : l'étiquette du plus haut ne se coupe pas.
    let zone = Rect::from_min_max(
        Pos2::new(rect.left() + marge_gauche, rect.top() + 6.0),
        Pos2::new(rect.right(), rect.top() + HAUTEUR),
    );
    let p = ui.painter_at(rect);

    // Les repères : discrets, la ligne du zéro un peu plus marquée.
    for (v, t) in &reperes {
        let y = echelle.y(*v, zone);
        let trait_ = if *v == 0.0 { theme::BORDER_STRONG() } else { theme::BORDER_SOFT() };
        p.line_segment([Pos2::new(zone.left(), y), Pos2::new(zone.right(), y)], Stroke::new(1.0, trait_));
        p.text(Pos2::new(zone.left() - espace::S, y), egui::Align2::RIGHT_CENTER, t, petit.clone(), TEXT_FAINT());
    }

    let n = g.x.len();
    let case = zone.width() / n as f32;
    let centre = |i: usize| zone.left() + case * (i as f32 + 0.5);

    // Les étiquettes : une sur `saut` quand elles ne tiennent pas toutes.
    let plus_large = g
        .x
        .iter()
        .map(|e| ui.painter().layout_no_wrap(e.clone(), petit.clone(), TEXT_FAINT()).size().x)
        .fold(0.0, f32::max);
    let saut = ((plus_large.min(120.0) + espace::S) / case).ceil().max(1.0) as usize;
    for i in (0..n).step_by(saut) {
        let place = case * saut as f32 - espace::XS;
        let mut job = egui::text::LayoutJob::single_section(g.x[i].clone(), egui::TextFormat::simple(petit.clone(), TEXT_DIM()));
        job.wrap = egui::text::TextWrapping::truncate_at_width(place);
        let galet = ui.painter().layout_job(job);
        let pos = Pos2::new(centre(i) - galet.size().x / 2.0, zone.bottom() + espace::XS);
        p.galley(pos.max(Pos2::new(rect.left(), pos.y)), galet, TEXT_DIM());
    }

    // La colonne sous la souris.
    let survol = reponse
        .hover_pos()
        .filter(|pos| zone.x_range().contains(pos.x))
        .map(|pos| (((pos.x - zone.left()) / case) as usize).min(n - 1));

    match g.genre {
        GenreGraphique::Barres => barres(&p, g, echelle, zone, case, survol),
        GenreGraphique::Courbe => courbes(&p, g, echelle, zone, &centre, survol),
    }

    if let Some(i) = survol {
        reponse.on_hover_ui_at_pointer(|ui| bulle(ui, g, i));
    }
}

/// Des barres groupées : une par série, côte à côte, collées à la ligne du
/// zéro, le bout arrondi.
fn barres(p: &egui::Painter, g: &Graphique, echelle: Echelle, zone: Rect, case: f32, survol: Option<usize>) {
    let series = g.series.len() as f32;
    let groupe = case * 0.72;
    let barre = ((groupe - ECART * (series - 1.0)) / series).clamp(2.0, BARRE_MAX);
    let large = barre * series + ECART * (series - 1.0);
    let zero = echelle.y(0.0_f64.clamp(echelle.bas, echelle.haut), zone);
    for i in 0..g.x.len() {
        let gauche = zone.left() + case * i as f32 + (case - large) / 2.0;
        if survol == Some(i) {
            let fond = Rect::from_min_max(Pos2::new(zone.left() + case * i as f32, zone.top()), Pos2::new(zone.left() + case * (i + 1) as f32, zone.bottom()));
            p.rect_filled(fond, CornerRadius::same(2), theme::BG_HOVER());
        }
        for (s, serie) in g.series.iter().enumerate() {
            let x = gauche + s as f32 * (barre + ECART);
            let y = echelle.y(serie.valeurs[i], zone);
            let (haut, bas) = if y <= zero { (y, zero) } else { (zero, y) };
            if bas - haut < 0.5 {
                continue;
            }
            let bout = BOUT.min(((bas - haut) as u8).min((barre / 2.0) as u8));
            // L'arrondi du côté de la valeur, l'autre bout à plat sur le zéro.
            let coins = if y <= zero {
                CornerRadius { nw: bout, ne: bout, sw: 0, se: 0 }
            } else {
                CornerRadius { nw: 0, ne: 0, sw: bout, se: bout }
            };
            p.rect_filled(Rect::from_min_max(Pos2::new(x, haut), Pos2::new(x + barre, bas)), coins, serie_en_couleur(s));
        }
    }
}

/// Une courbe par série, en traits de deux pixels ; les points quand il y en
/// a peu, et toujours celui qu'on survole, avec un trait vertical pour le
/// repérer.
fn courbes(p: &egui::Painter, g: &Graphique, echelle: Echelle, zone: Rect, centre: &dyn Fn(usize) -> f32, survol: Option<usize>) {
    if let Some(i) = survol {
        p.line_segment([Pos2::new(centre(i), zone.top()), Pos2::new(centre(i), zone.bottom())], Stroke::new(1.0, theme::BORDER_STRONG()));
    }
    let avec_points = g.x.len() <= 24;
    for (s, serie) in g.series.iter().enumerate() {
        let points: Vec<Pos2> = serie.valeurs.iter().enumerate().map(|(i, v)| Pos2::new(centre(i), echelle.y(*v, zone))).collect();
        p.add(egui::Shape::line(points.clone(), Stroke::new(2.0, serie_en_couleur(s))));
        for (i, point) in points.iter().enumerate() {
            if avec_points || survol == Some(i) {
                // Un anneau du fond autour du point : deux courbes qui se
                // croisent gardent chacune le sien.
                let rayon = if survol == Some(i) { 5.0 } else { 4.0 };
                p.circle(*point, rayon, serie_en_couleur(s), Stroke::new(2.0, theme::BG_BASE()));
            }
        }
    }
}

/// Ce que dit le survol : l'étiquette, puis chaque série et sa valeur.
fn bulle(ui: &mut egui::Ui, g: &Graphique, i: usize) {
    ki_ui::emoji::label(ui, Texte::Corps.gras(ui, &g.x[i]));
    for (s, serie) in g.series.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = espace::XS;
            pastille(ui, g.genre, serie_en_couleur(s));
            let valeur = markup::nombre_lisible(serie.valeurs[i]);
            let valeur = if g.unite.is_empty() { valeur } else { format!("{valeur} {}", g.unite) };
            if serie.nom.is_empty() {
                ui.label(Texte::Corps.riche(ui, valeur));
            } else {
                ui.label(Texte::Corps.riche_ton(ui, Ton::Discret, format!("{} :", serie.nom)));
                ui.label(Texte::Corps.riche(ui, valeur));
            }
        });
    }
}

/// Les données en colonnes séparées par des tabulations : collées dans un
/// tableur, elles retrouvent leurs cases.
fn pour_un_tableur(g: &Graphique) -> String {
    let nettoyer = |t: &str| t.replace(['\t', '\n', '\r'], " ");
    let mut sortie = String::new();
    sortie.push_str(&nettoyer(&g.titre));
    for serie in &g.series {
        sortie.push('\t');
        sortie.push_str(&nettoyer(&serie.nom));
    }
    for (i, x) in g.x.iter().enumerate() {
        sortie.push('\n');
        sortie.push_str(&nettoyer(x));
        for serie in &g.series {
            sortie.push('\t');
            sortie.push_str(&markup::nombre_lisible(serie.valeurs[i]));
        }
    }
    sortie
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graphique(genre: &str, valeurs: &str) -> Graphique {
        let json = format!(r#"{{"type": "{genre}", "titre": "Essai", "x": ["a", "b", "c"], "series": [{{"nom": "s", "valeurs": {valeurs}}}]}}"#);
        markup::graphique(&json).expect("un graphique bien formé")
    }

    /// Des barres partent de zéro et s'arrêtent sur un repère rond.
    #[test]
    fn l_echelle_des_barres_part_de_zero() {
        let e = Echelle::pour(&graphique("barres", "[12, 37, 8]"));
        assert_eq!((e.bas, e.haut, e.pas), (0.0, 40.0, 10.0));
        assert_eq!(e.reperes().count(), 5);
        // Des valeurs négatives : le zéro reste dans l'échelle.
        let e = Echelle::pour(&graphique("barres", "[-3, 4, 1]"));
        assert!(e.bas <= -3.0 && e.haut >= 4.0 && e.reperes().any(|v| v == 0.0), "{e:?}");
    }

    /// Une courbe se resserre sur ses valeurs : 1 410 à 1 480 de RR ne
    /// s'écrase pas en haut d'une échelle qui part de zéro.
    #[test]
    fn l_echelle_d_une_courbe_se_resserre() {
        let e = Echelle::pour(&graphique("courbe", "[1410, 1452, 1480]"));
        assert!(e.bas >= 1400.0 && e.bas <= 1410.0 && e.haut >= 1480.0 && e.haut <= 1500.0, "{e:?}");
    }

    /// Des valeurs toutes égales ne font pas une échelle vide.
    #[test]
    fn une_seule_valeur_a_une_echelle() {
        for (genre, v) in [("barres", "[5, 5, 5]"), ("courbe", "[5, 5, 5]"), ("barres", "[0, 0, 0]"), ("courbe", "[-2, -2, -2]")] {
            let e = Echelle::pour(&graphique(genre, v));
            assert!(e.haut > e.bas && e.pas > 0.0, "{genre} {v} : {e:?}");
            let zone = Rect::from_min_size(Pos2::ZERO, Vec2::new(100.0, 100.0));
            let y = e.y(if v.contains('-') { -2.0 } else if v.contains('5') { 5.0 } else { 0.0 }, zone);
            assert!((0.0..=100.0).contains(&y), "{genre} {v} : {y}");
        }
    }

    #[test]
    fn les_donnees_se_collent_dans_un_tableur() {
        let g = markup::graphique(r#"{"type": "barres", "titre": "Kills", "x": ["drion", "Kevin"], "series": [{"nom": "lundi", "valeurs": [12, 3.5]}, {"nom": "mardi", "valeurs": [8, 0]}]}"#).unwrap();
        assert_eq!(pour_un_tableur(&g), "Kills\tlundi\tmardi\ndrion\t12\t8\nKevin\t3,5\t0");
    }
}
