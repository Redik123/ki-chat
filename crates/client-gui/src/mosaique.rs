//! La mosaïque des streams regardés : où va chaque image, et ce qu'on peut
//! faire dessus.
//!
//! Tout se passe sur l'image elle-même. Un clic l'agrandit, les autres
//! passent en bande à côté ; un second clic revient. Son haut-parleur dit si
//! on l'entend, et change d'avis d'un clic ; son volume, sa croix et sa
//! ligne d'état se montrent sous la souris.
//!
//! Rien ici ne connaît les tuyaux : on reçoit de quoi dessiner ([`Tuile`]),
//! on rend ce qui a été demandé ([`Geste`]). La scène du salon vocal, la
//! fenêtre de ki-chat et la fenêtre détachée dessinent donc la même.

use eframe::egui::{self, pos2, vec2, Color32, Rect, Sense, Ui, Vec2};
use ki_ui::jetons::{espace, rayon, texte};

use crate::icons::{self, Icon};
use crate::theme;

/// L'écart entre deux images.
const ECART: f32 = espace::S;
/// La bande des autres streams prend cette part de la place, entre ces bornes.
const BANDE: f32 = 0.22;
const BANDE_LARGE: (f32, f32) = (120.0, 300.0);
const BANDE_HAUTE: (f32, f32) = (68.0, 170.0);
/// Les boutons posés sur une image.
const BOUTON: f32 = 26.0;
/// En dessous de cette largeur, une image ne montre pas de curseur de volume :
/// il couvrirait le nom.
const LARGEUR_CURSEUR: f32 = 300.0;

/// Un stream, prêt à dessiner.
pub(crate) struct Tuile {
    pub(crate) id: u32,
    pub(crate) nom: String,
    pub(crate) texture: Option<egui::TextureHandle>,
    /// Taille, cadence, et ce qui cloche.
    pub(crate) etat: String,
    pub(crate) volume: f32,
    /// On l'entend en ce moment.
    pub(crate) audible: bool,
    /// Le streamer est sur ce PC : son son reste coupé.
    pub(crate) meme_machine: bool,
}

/// Ce qu'on a demandé sur la mosaïque.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Geste {
    /// Agrandir ce stream, ou revenir à la grille.
    Agrandir(Option<u32>),
    Fermer(u32),
    /// L'entendre, ou plus.
    Son(u32, bool),
    Volume(u32, f32),
}

/// Les proportions d'une image ; 16/9 tant qu'elle n'est pas là.
fn proportion(t: &Tuile) -> f32 {
    t.texture.as_ref().map_or(16.0 / 9.0, |t| (t.size_vec2().x / t.size_vec2().y.max(1.0)).clamp(0.2, 8.0))
}

/// La plus grande image de proportions `ratio` qui tient dans `zone`, au
/// milieu.
pub(crate) fn caler(zone: Rect, ratio: f32) -> Rect {
    let largeur = zone.width().min(zone.height() * ratio).max(0.0);
    Rect::from_center_size(zone.center(), vec2(largeur, largeur / ratio))
}

/// Où va chaque image dans `zone`, proportions gardées. `agrandi` : son rang.
pub(crate) fn disposer(zone: Rect, ratios: &[f32], agrandi: Option<usize>) -> Vec<Rect> {
    match agrandi.filter(|i| *i < ratios.len() && ratios.len() > 1) {
        Some(i) => avec_bande(zone, ratios, i),
        None => en_grille(zone, ratios),
    }
}

/// En grille : des rangées serrées, dont les images ont la même hauteur, avec
/// autant de colonnes qu'il en faut pour qu'elles prennent le plus de place.
/// Le tout au milieu de la zone.
fn en_grille(zone: Rect, ratios: &[f32]) -> Vec<Rect> {
    let avec = |colonnes: usize| -> Vec<Rect> {
        // La hauteur qui fait remplir la largeur à chaque rangée. Une rangée
        // incomplète, ou une image toute en hauteur, ne dépasse guère les
        // autres.
        let pleines: Vec<f32> = ratios
            .chunks(colonnes)
            .map(|r| (zone.width() - ECART * (r.len() - 1) as f32).max(0.0) / r.iter().sum::<f32>())
            .collect();
        let max = 1.25 * pleines.iter().copied().fold(f32::INFINITY, f32::min);
        let incomplete = !ratios.len().is_multiple_of(colonnes);
        let mut hauteurs: Vec<f32> = pleines.iter().map(|h| h.min(max)).collect();
        if let (true, [reste @ .., derniere]) = (incomplete, &mut hauteurs[..]) {
            *derniere = reste.iter().copied().fold(*derniere, f32::min);
        }
        let ecarts = ECART * (hauteurs.len() - 1) as f32;
        let echelle = ((zone.height() - ecarts).max(0.0) / hauteurs.iter().sum::<f32>()).min(1.0);
        let total = hauteurs.iter().sum::<f32>() * echelle + ecarts;
        let mut y = zone.center().y - total / 2.0;
        let mut rects = Vec::with_capacity(ratios.len());
        for (rangee, h) in ratios.chunks(colonnes).zip(hauteurs) {
            let h = h * echelle;
            let large = rangee.iter().sum::<f32>() * h + ECART * (rangee.len() - 1) as f32;
            let mut x = zone.center().x - large / 2.0;
            for ratio in rangee {
                rects.push(Rect::from_min_size(pos2(x, y), vec2(ratio * h, h)));
                x += ratio * h + ECART;
            }
            y += h + ECART;
        }
        rects
    };
    // À surface presque égale, côte à côte plutôt que l'un sous l'autre.
    let note = |rects: &[Rect], colonnes: usize| {
        let rangees = ratios.len().div_ceil(colonnes);
        rects.iter().map(|r| r.area()).sum::<f32>() * (1.0 - 0.06 * (rangees - 1) as f32)
    };
    (1..=ratios.len())
        .map(|c| (avec(c), c))
        .max_by(|(a, i), (b, j)| note(a, *i).total_cmp(&note(b, *j)))
        .map_or(Vec::new(), |(rects, _)| rects)
}

/// Un stream agrandi, les autres en bande à droite ou dessous — là où il
/// reste le plus grand.
fn avec_bande(zone: Rect, ratios: &[f32], agrandi: usize) -> Vec<Rect> {
    let autres = (ratios.len() - 1) as f32;
    let entre = |x: f32, (min, max): (f32, f32), limite: f32| x.clamp(min, max).min(limite / 2.0);
    let large = entre(zone.width() * BANDE, BANDE_LARGE, zone.width());
    let haute = entre(zone.height() * BANDE, BANDE_HAUTE, zone.height());
    let a_droite = caler(zone.with_max_x(zone.right() - large - ECART), ratios[agrandi]);
    let dessous = caler(zone.with_max_y(zone.bottom() - haute - ECART), ratios[agrandi]);
    let droite = a_droite.area() >= dessous.area();

    // La case de chacun des autres, dans la bande.
    let case = if droite {
        vec2(large, (zone.height() - ECART * (autres - 1.0)) / autres)
    } else {
        vec2((zone.width() - ECART * (autres - 1.0)) / autres, haute)
    };
    let tailles: Vec<Vec2> = ratios.iter().map(|r| caler(Rect::from_min_size(zone.min, case), *r).size()).collect();
    let bande = |mesure: fn(&Vec2) -> f32| {
        let total: f32 = tailles.iter().enumerate().filter(|(i, _)| *i != agrandi).map(|(_, t)| mesure(t)).sum();
        total + ECART * (autres - 1.0)
    };
    // L'image et sa bande se centrent ensemble, serrées l'une contre l'autre.
    let grande = if droite { a_droite.size() } else { dessous.size() };
    let grande = if droite {
        let x = zone.center().x - (grande.x + ECART + large) / 2.0;
        Rect::from_min_size(pos2(x, zone.center().y - grande.y / 2.0), grande)
    } else {
        let y = zone.center().y - (grande.y + ECART + haute) / 2.0;
        Rect::from_min_size(pos2(zone.center().x - grande.x / 2.0, y), grande)
    };
    let mut curseur = if droite {
        pos2(grande.right() + ECART, zone.center().y - bande(|t| t.y) / 2.0)
    } else {
        pos2(zone.center().x - bande(|t| t.x) / 2.0, grande.bottom() + ECART)
    };
    (0..ratios.len())
        .map(|i| {
            if i == agrandi {
                return grande;
            }
            let r = Rect::from_min_size(curseur, tailles[i]);
            if droite {
                curseur.y += tailles[i].y + ECART;
            } else {
                curseur.x += tailles[i].x + ECART;
            }
            r
        })
        .collect()
}

/// La hauteur que prend la mosaïque à cette largeur, sans dépasser `max` :
/// de quoi ne pas laisser de vide sous elle.
pub(crate) fn hauteur(largeur: f32, max: f32, tuiles: &[Tuile], agrandi: Option<u32>) -> f32 {
    let ratios: Vec<f32> = tuiles.iter().map(proportion).collect();
    let zone = Rect::from_min_size(egui::Pos2::ZERO, vec2(largeur, max));
    let rects = disposer(zone, &ratios, rang(tuiles, agrandi));
    rects.iter().copied().reduce(|a, b| a.union(b)).map_or(0.0, |r| r.height())
}

fn rang(tuiles: &[Tuile], agrandi: Option<u32>) -> Option<usize> {
    agrandi.and_then(|id| tuiles.iter().position(|t| t.id == id))
}

/// Dessine la mosaïque dans `zone` et rend ce qu'on y a demandé.
pub(crate) fn dessiner(ui: &mut Ui, zone: Rect, tuiles: &[Tuile], agrandi: Option<u32>) -> Vec<Geste> {
    let ratios: Vec<f32> = tuiles.iter().map(proportion).collect();
    let mut gestes = Vec::new();
    // Ce qui est posé sur une vidéo reste sombre, quel que soit le thème.
    ki_ui::theme::ui_toujours_sombre(ui, |ui| {
        for (t, rect) in tuiles.iter().zip(disposer(zone, &ratios, rang(tuiles, agrandi))) {
            dessiner_tuile(ui, rect, t, agrandi == Some(t.id), &mut gestes);
        }
    });
    gestes
}

fn dessiner_tuile(ui: &mut Ui, rect: Rect, t: &Tuile, agrandie: bool, gestes: &mut Vec<Geste>) {
    let coins = egui::CornerRadius::same(rayon::M);
    let toile = ui
        .interact(rect, ui.scope_id().with(("stream", t.id)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let mot = if agrandie { format!("Revenir à la mosaïque ({})", t.nom) } else { format!("Agrandir {}", t.nom) };
    toile.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &mot));
    if toile.clicked() {
        gestes.push(Geste::Agrandir((!agrandie).then_some(t.id)));
    }
    let survol = ui.rect_contains_pointer(rect);
    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));

    match &t.texture {
        Some(tex) => {
            let entiere = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            p.add(egui::epaint::RectShape::filled(rect, coins, Color32::WHITE).with_texture(tex.id(), entiere));
        }
        None => {
            p.rect_filled(rect, coins, Color32::BLACK);
            p.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "en attente de l'image…",
                egui::FontId::proportional(texte::PETIT),
                theme::alpha(Color32::WHITE, 150),
            );
        }
    }
    if survol {
        p.rect_stroke(rect, coins, egui::Stroke::new(1.5, theme::alpha(Color32::WHITE, 90)), egui::StrokeKind::Inside);
    }

    // En bas à gauche : le haut-parleur, puis le nom.
    let marge = espace::S;
    let haut_parleur = Rect::from_min_size(
        pos2(rect.left() + marge, rect.bottom() - marge - BOUTON),
        Vec2::splat(BOUTON),
    );
    let bulle = match (t.meme_machine, t.audible) {
        (true, _) => "son coupé : ce stream vient de ce PC",
        (false, true) => "couper le son de ce stream",
        (false, false) => "écouter aussi ce stream",
    };
    if bouton(ui, haut_parleur, (t.id, "son"), Icon::Volume, !t.audible, bulle) && !t.meme_machine {
        gestes.push(Geste::Son(t.id, !t.audible));
    }
    let avec_curseur = survol && !t.meme_machine && rect.width() >= LARGEUR_CURSEUR;
    let place_du_curseur = if avec_curseur { 150.0 } else { 0.0 };
    let largeur = rect.right() - haut_parleur.right() - 2.0 * marge - place_du_curseur;
    pastille(&p, haut_parleur.right_center() + vec2(espace::XS, 0.0), &t.nom, texte::CORPS, largeur);

    if !survol {
        return;
    }
    // Sous la souris : la croix, le volume, l'état.
    let croix = Rect::from_min_size(pos2(rect.right() - marge - BOUTON, rect.top() + marge), Vec2::splat(BOUTON));
    if bouton(ui, croix, (t.id, "fermer"), Icon::Close, false, "ne plus regarder ce stream") {
        gestes.push(Geste::Fermer(t.id));
    }
    if !t.etat.is_empty() {
        let y = croix.center().y;
        pastille(&p, pos2(rect.left() + marge, y), &t.etat, texte::PETIT, croix.left() - rect.left() - 2.0 * marge);
    }
    if avec_curseur {
        let zone = Rect::from_min_max(
            pos2(rect.right() - marge - place_du_curseur, haut_parleur.top()),
            pos2(rect.right() - marge, haut_parleur.bottom()),
        );
        p.rect_filled(zone, BOUTON / 2.0, theme::alpha(Color32::BLACK, 165));
        let mut pct = t.volume * 100.0;
        let mut ligne = ui.new_child(
            egui::UiBuilder::new()
                .id_salt((t.id, "volume"))
                .max_rect(zone.shrink2(vec2(espace::M, 0.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        ligne.spacing_mut().slider_width = zone.width() - 2.0 * espace::M;
        if ligne
            .add(egui::Slider::new(&mut pct, 0.0..=200.0).show_value(false).integer())
            .on_hover_text(format!("volume : {pct:.0} %"))
            .changed()
        {
            gestes.push(Geste::Volume(t.id, pct / 100.0));
        }
    }
}

/// Un bouton rond posé sur une image. `barre` : l'icône barrée d'un trait.
fn bouton(ui: &mut Ui, rect: Rect, id: (u32, &str), icone: Icon, barre: bool, bulle: &str) -> bool {
    let r = ui.interact(rect, ui.scope_id().with(("stream-bouton", id)), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, bulle));
    let fond = if r.hovered() { 225 } else { 165 };
    let encre = if barre { theme::alpha(Color32::WHITE, 150) } else { Color32::WHITE };
    let p = ui.painter();
    p.circle_filled(rect.center(), rect.width() / 2.0, theme::alpha(Color32::BLACK, fond));
    let dessin = rect.shrink(rect.width() * 0.24);
    icons::draw(p, dessin, icone, encre);
    if barre {
        p.line_segment([dessin.left_top(), dessin.right_bottom()], egui::Stroke::new(1.6, encre));
    }
    r.on_hover_text(bulle).clicked()
}

/// Un mot sur une image, sur fond sombre, coupé s'il ne tient pas. `gauche` :
/// le milieu de son bord gauche.
fn pastille(p: &egui::Painter, gauche: egui::Pos2, mot: &str, taille: f32, largeur: f32) {
    let marge = vec2(espace::S, espace::XS);
    if largeur < 40.0 {
        return;
    }
    let mut mise_en_page =
        egui::text::LayoutJob::simple_singleline(mot.to_owned(), egui::FontId::proportional(taille), Color32::WHITE);
    mise_en_page.wrap = egui::text::TextWrapping::truncate_at_width(largeur - 2.0 * marge.x);
    let galere = p.layout_job(mise_en_page);
    let taille = galere.size() + 2.0 * marge;
    let fond = Rect::from_min_size(gauche - vec2(0.0, taille.y / 2.0), taille);
    p.rect_filled(fond, rayon::S, theme::alpha(Color32::BLACK, 165));
    p.galley(fond.min + marge, galere, Color32::WHITE);
}

/// Ceux qu'on entend, dans l'ordre des streams. Seul, un stream s'entend
/// toujours ; à plusieurs, seul le principal — l'agrandi, sinon le premier —,
/// sauf là où un haut-parleur en a décidé autrement.
pub(crate) fn audibles(choix: &[Option<bool>], principal: usize) -> Vec<bool> {
    if choix.len() == 1 {
        return vec![true];
    }
    choix.iter().enumerate().map(|(i, c)| c.unwrap_or(i == principal)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LARGE: f32 = 16.0 / 9.0;

    fn zone(l: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(10.0, 20.0), vec2(l, h))
    }

    /// Quelles que soient la place et les images : rien ne dépasse, rien ne se
    /// chevauche, les proportions sont gardées.
    #[test]
    fn rien_ne_deborde_ni_ne_se_chevauche() {
        let ratios = [LARGE, 21.0 / 9.0, 4.0 / 3.0, 9.0 / 16.0];
        for (l, h) in [(1280.0, 720.0), (900.0, 300.0), (360.0, 800.0), (2560.0, 1080.0), (320.0, 180.0)] {
            for n in 1..=ratios.len() {
                for agrandi in std::iter::once(None).chain((0..n).map(Some)) {
                    let z = zone(l, h);
                    let r = disposer(z, &ratios[..n], agrandi);
                    assert_eq!(r.len(), n);
                    for (i, a) in r.iter().enumerate() {
                        let cas = format!("{l}x{h}, {n} streams, agrandi {agrandi:?}, le {i} : {a:?}");
                        assert!(z.expand(0.5).contains_rect(*a), "dépasse : {cas}");
                        assert!(a.width() > 1.0 && (a.width() / a.height() - ratios[i]).abs() < 0.01, "{cas}");
                        for b in &r[i + 1..] {
                            assert!(!a.shrink(0.5).intersects(b.shrink(0.5)), "se chevauchent : {cas}, {b:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn la_grille_suit_la_place() {
        // Seul : toute la place.
        let r = disposer(zone(1600.0, 900.0), &[LARGE], None);
        assert!((r[0].width() - 1600.0).abs() < 0.5);
        // Quatre dans du 16/9 : deux par deux.
        let r = disposer(zone(1600.0, 900.0), &[LARGE; 4], None);
        assert!((r[0].top() - r[1].top()).abs() < 0.5 && r[2].top() > r[0].bottom());
        // Deux : côte à côte dans une place large, l'un sous l'autre sinon.
        let r = disposer(zone(1600.0, 500.0), &[LARGE; 2], None);
        assert!((r[0].top() - r[1].top()).abs() < 0.5);
        let r = disposer(zone(500.0, 900.0), &[LARGE; 2], None);
        assert!((r[0].left() - r[1].left()).abs() < 0.5);
        // Une place où les deux se valent : côte à côte.
        let r = disposer(zone(868.0, 520.0), &[LARGE; 2], None);
        assert!((r[0].top() - r[1].top()).abs() < 0.5);
        // Trois : le dernier au milieu de sa rangée, et rien que l'écart
        // entre les images, même si l'une est plus large.
        for trois in [[LARGE; 3], [LARGE, LARGE, 21.0 / 9.0]] {
            let z = zone(868.0, 520.0);
            let r = disposer(z, &trois, None);
            assert!((r[2].center().x - z.center().x).abs() < 0.5);
            assert!((r[1].left() - r[0].right() - ECART).abs() < 0.5);
            assert!((r[2].top() - r[0].bottom() - ECART).abs() < 0.5);
        }
    }

    #[test]
    fn l_agrandi_prend_l_essentiel_de_la_place() {
        for n in 2..=4 {
            let z = zone(1280.0, 720.0);
            let r = disposer(z, &[LARGE; 4][..n], Some(1));
            assert!(r[1].area() > 0.55 * z.area(), "{n} : {:?}", r[1]);
            for (i, a) in r.iter().enumerate().filter(|(i, _)| *i != 1) {
                assert!(a.area() < 0.2 * r[1].area(), "{n}, le {i} : {a:?}");
            }
        }
        // Un rang qui n'existe pas, ou un seul stream : la grille.
        assert_eq!(disposer(zone(800.0, 450.0), &[LARGE], Some(0)), disposer(zone(800.0, 450.0), &[LARGE], None));
        assert_eq!(disposer(zone(800.0, 450.0), &[LARGE; 2], Some(7)), disposer(zone(800.0, 450.0), &[LARGE; 2], None));
    }

    #[test]
    fn a_plusieurs_on_n_entend_que_le_principal() {
        // Seul, toujours — même coupé du temps où il y en avait d'autres.
        assert_eq!(audibles(&[Some(false)], 0), [true]);
        assert_eq!(audibles(&[None, None, None], 0), [true, false, false]);
        assert_eq!(audibles(&[None, None, None], 2), [false, false, true]);
        // Les haut-parleurs l'emportent, dans les deux sens.
        assert_eq!(audibles(&[Some(false), None, Some(true)], 0), [false, false, true]);
        assert_eq!(audibles(&[], 0), [false; 0]);
    }
}
