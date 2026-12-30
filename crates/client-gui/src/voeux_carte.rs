//! La carte de vœux du Nouvel an, dans le fil : une nuit d'hiver, des
//! montagnes, un feu d'artifice et l'année qui commence.
//!
//! Elle remplace le message que ki-chat poste à minuit (`ki_protocol::voeux`).
//! Le feu d'artifice bouge les premières minutes, puis sous la souris ; le
//! reste du temps c'est une image arrêtée, qui ne coûte rien.
//!
//! Ses couleurs sont à elle : c'est la nuit, quel que soit le thème.

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, FontId, Mesh, Pos2, Rect, Sense, Shape, Stroke, Ui,
};
use ki_ui::jetons::{espace, police, rayon};

const LARGEUR: f32 = 500.0;
const HAUTEUR: f32 = 230.0;
/// Le temps que le feu d'artifice dure après minuit.
const FETE_MS: u64 = 5 * 60 * 1000;
/// Une fusée monte, éclate et s'éteint en ce temps-là.
const FUSEE: f32 = 2.6;

const OR: Color32 = Color32::from_rgb(255, 214, 122);
const NEIGE: Color32 = Color32::from_rgb(226, 234, 250);

/// Les bouquets : où ils éclatent, leur taille, leur décalage, leur couleur.
const BOUQUETS: [(f32, f32, f32, f32, Color32); 6] = [
    (0.14, 0.33, 62.0, 0.00, Color32::from_rgb(255, 96, 120)),
    (0.87, 0.30, 66.0, 0.14, Color32::from_rgb(96, 190, 255)),
    (0.30, 0.15, 40.0, 0.45, Color32::from_rgb(255, 206, 96)),
    (0.71, 0.14, 42.0, 0.58, Color32::from_rgb(196, 140, 255)),
    (0.03, 0.66, 38.0, 0.72, Color32::from_rgb(110, 240, 170)),
    (0.98, 0.68, 40.0, 0.82, Color32::from_rgb(255, 156, 70)),
];

/// Un hasard toujours le même : la carte ne change pas d'une image à l'autre.
fn hasard(graine: u32) -> f32 {
    let mut x = graine.wrapping_mul(0x9E37_79B9) ^ 0x5bd1_e995;
    x ^= x >> 15;
    x = x.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 13;
    (x % 10_000) as f32 / 10_000.0
}

fn teinte(couleur: Color32, force: f32) -> Color32 {
    couleur.gamma_multiply(force.clamp(0.0, 1.0))
}

/// Dessine la carte. `age_ms` : depuis quand le message est posté ; `calme` :
/// « Réduire les animations » est coché.
pub fn dessiner(ui: &mut Ui, annee: i32, age_ms: u64, calme: bool) {
    let largeur = (ui.available_width() - espace::L).clamp(200.0, LARGEUR);
    ui.add_space(espace::XXS);
    let (rect, reponse) = ui.allocate_exact_size(vec2(largeur, HAUTEUR), Sense::hover());
    ui.add_space(espace::XXS);
    if !ui.is_rect_visible(rect) {
        return;
    }
    reponse.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, true, format!("Bonne année {annee} ! Joyeux nouvel an à tout le monde"))
    });
    let anime = !calme && (age_ms < FETE_MS || reponse.hovered());
    let temps = if anime {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        Some((ui.input(|i| i.time) % 3600.0) as f32)
    } else {
        None
    };

    let peintre = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    ciel(&peintre, rect);
    for (i, bouquet) in BOUQUETS.iter().enumerate() {
        // Arrêtée, l'image a tous ses bouquets ouverts.
        let phase = match temps {
            Some(t) => (t / FUSEE + bouquet.3).fract(),
            None => 0.36 + 0.16 * hasard(i as u32 + 7),
        };
        feu(&peintre, rect, i as u32, *bouquet, phase);
    }
    montagnes(&peintre, rect);
    mots(&peintre, rect, annee);
    peintre.rect_stroke(
        rect,
        CornerRadius::same(rayon::XL),
        Stroke::new(1.0_f32, teinte(OR, 0.35)),
        egui::StrokeKind::Inside,
    );
}

fn ciel(peintre: &egui::Painter, rect: Rect) {
    // Le fond arrondi, puis le dégradé entre les deux bandes des coins : une
    // couleur unie en haut et en bas, comme le début et la fin du dégradé.
    let (haut, bas) = (Color32::from_rgb(13, 17, 44), Color32::from_rgb(64, 42, 98));
    let coin = f32::from(rayon::XL);
    let r = CornerRadius::same(rayon::XL);
    peintre.rect_filled(rect.with_max_y(rect.top() + 2.0 * coin), r, haut);
    let mut degrade = Mesh::default();
    let zone = Rect::from_min_max(pos2(rect.left(), rect.top() + coin), pos2(rect.right(), rect.bottom() - coin));
    degrade.colored_vertex(zone.left_top(), haut);
    degrade.colored_vertex(zone.right_top(), haut);
    degrade.colored_vertex(zone.right_bottom(), bas);
    degrade.colored_vertex(zone.left_bottom(), bas);
    degrade.add_triangle(0, 1, 2);
    degrade.add_triangle(0, 2, 3);
    peintre.add(Shape::mesh(degrade));
    for i in 0..70 {
        let p = pos2(
            rect.left() + coin + hasard(i * 3 + 1) * (rect.width() - 2.0 * coin),
            rect.top() + 6.0 + hasard(i * 3 + 2) * rect.height() * 0.62,
        );
        let eclat = 0.15 + 0.5 * hasard(i * 3 + 3);
        peintre.circle_filled(p, 0.5 + 0.7 * hasard(i + 900), teinte(NEIGE, eclat));
    }
}

/// Un bouquet : la fusée monte, éclate en branches qui retombent, s'éteint.
fn feu(peintre: &egui::Painter, rect: Rect, n: u32, (x, y, taille, _, couleur): (f32, f32, f32, f32, Color32), phase: f32) {
    let centre = pos2(rect.left() + x * rect.width(), rect.top() + y * rect.height());
    // Une carte étroite a des bouquets plus petits.
    let taille = taille * (rect.width() / LARGEUR).clamp(0.55, 1.0);
    const MONTEE: f32 = 0.22;
    if phase < MONTEE {
        let p = phase / MONTEE;
        let sol = rect.bottom() - 30.0;
        let tete = sol + (centre.y - sol) * (1.0 - (1.0 - p).powi(2));
        peintre.line_segment(
            [pos2(centre.x, tete), pos2(centre.x, (tete + 16.0).min(sol))],
            Stroke::new(1.5_f32, teinte(couleur, 0.7)),
        );
        return;
    }
    let p = (phase - MONTEE) / (1.0 - MONTEE);
    let etale = |p: f32| 1.0 - (1.0 - p).powi(3);
    // Vif longtemps, puis il s'éteint d'un coup.
    let force = 1.0 - p.powi(3);
    for halo in 1..=4 {
        peintre.circle_filled(centre, taille * 0.32 * halo as f32, teinte(couleur, 0.045 * force));
    }
    // Deux couronnes : la grande, et une petite plus claire au milieu.
    let clair = couleur.lerp_to_gamma(Color32::WHITE, 0.55);
    for (couronne, (branches, part, encre)) in [(26_u32, 1.0, couleur), (13, 0.52, clair)].into_iter().enumerate() {
        for b in 0..branches {
            let graine = n * 100 + couronne as u32 * 1000 + b;
            let angle = std::f32::consts::TAU * (b as f32 + 0.4 * hasard(graine)) / branches as f32;
            let portee = taille * part * (0.78 + 0.22 * hasard(graine + 50));
            let a = |p: f32| -> Pos2 {
                centre + vec2(angle.cos(), angle.sin()) * portee * etale(p) + vec2(0.0, 18.0 * p * p)
            };
            // La traîne, de plus en plus pâle vers le centre.
            let mut de = a(p);
            for pas in 1..=4 {
                let vers = a((p - 0.07 * pas as f32).max(0.0));
                peintre.line_segment([de, vers], Stroke::new(1.8_f32, teinte(encre, force * (1.0 - 0.22 * pas as f32))));
                de = vers;
            }
            peintre.circle_filled(a(p), 1.7, teinte(clair, force));
        }
    }
}

/// Deux rangs de montagnes, la neige sur les sommets du premier.
fn montagnes(peintre: &egui::Painter, rect: Rect) {
    let rang = |sommets: &[(f32, f32)], couleur: Color32, neige: bool| {
        let point = |(x, h): (f32, f32)| pos2(rect.left() + x * rect.width(), rect.bottom() - h);
        for deux in sommets.windows(2) {
            let (a, b) = (point(deux[0]), point(deux[1]));
            let mut pan = Mesh::default();
            for p in [a, b, pos2(b.x, rect.bottom()), pos2(a.x, rect.bottom())] {
                // Le bas de la carte est arrondi : le rang s'arrête au-dessus,
                // le socle (plus bas) fait les coins.
                pan.colored_vertex(pos2(p.x, p.y.min(rect.bottom() - f32::from(rayon::XL))), couleur);
            }
            pan.add_triangle(0, 1, 2);
            pan.add_triangle(0, 2, 3);
            peintre.add(Shape::mesh(pan));
        }
        if neige {
            for trois in sommets.windows(3) {
                if trois[1].1 <= trois[0].1 || trois[1].1 <= trois[2].1 {
                    continue;
                }
                let (g, s, d) = (point(trois[0]), point(trois[1]), point(trois[2]));
                let bout = |vers: Pos2, part: f32| s + (vers - s) * part;
                peintre.add(Shape::convex_polygon(
                    vec![s, bout(d, 0.34), bout(d, 0.17) + vec2(-3.0, 6.0), bout(g, 0.30)],
                    teinte(NEIGE, 0.85),
                    Stroke::NONE,
                ));
            }
        }
    };
    let devant = Color32::from_rgb(20, 20, 46);
    let r = rayon::XL;
    peintre.rect_filled(
        rect.with_min_y(rect.bottom() - 2.0 * f32::from(r)),
        CornerRadius { nw: 0, ne: 0, sw: r, se: r },
        devant,
    );
    rang(
        &[(0.0, 52.0), (0.10, 74.0), (0.22, 50.0), (0.36, 66.0), (0.52, 44.0), (0.66, 70.0), (0.80, 48.0), (0.91, 78.0), (1.0, 56.0)],
        Color32::from_rgb(44, 34, 78),
        false,
    );
    rang(
        &[(0.0, 34.0), (0.07, 28.0), (0.19, 58.0), (0.31, 26.0), (0.45, 36.0), (0.58, 24.0), (0.77, 60.0), (0.90, 28.0), (1.0, 38.0)],
        devant,
        true,
    );
}

fn mots(peintre: &egui::Painter, rect: Rect, annee: i32) {
    let centre = rect.center().x;
    let ecrire = |y: f32, police: FontId, couleur: Color32, texte: &str| {
        let p = pos2(centre, rect.top() + y);
        // Une ombre : les étoiles et les branches passent derrière les mots.
        peintre.text(p + vec2(0.0, 2.0), Align2::CENTER_CENTER, texte, police.clone(), Color32::from_black_alpha(150));
        peintre.text(p, Align2::CENTER_CENTER, texte, police, couleur);
    };
    ecrire(40.0, police::moyenne(peintre.ctx(), 21.0), Color32::WHITE, "Bonne année !");
    ecrire(92.0, police::moyenne(peintre.ctx(), 72.0), OR, &annee.to_string());
    ecrire(146.0, FontId::proportional(15.0), NEIGE, "Joyeux nouvel an à tout le monde");
}
