//! Le décor des thèmes de fête : la neige et la guirlande de Noël, les
//! étincelles et le feu d'artifice du Nouvel an.
//!
//! Trois règles. Le décor se peint **sous** le texte, dans les seules
//! colonnes des salons et des membres : le fil reste nu. Il ne prend ni clic
//! ni touche — rien ici n'est un widget. Et il ne bouge que fenêtre au
//! premier plan : derrière un jeu ou réduite, il ne demande pas une image,
//! et « Réduire les animations » le coupe.
//!
//! Rien n'est simulé ni retenu : la place de chaque flocon se calcule depuis
//! l'heure du décor et son rang.

use std::f32::consts::TAU;
use std::time::Duration;

use eframe::egui::{self, pos2, vec2, Align2, Color32, CornerRadius, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2};
use ki_ui::jetons::{police, rayon, texte};
use ki_ui::theme::Theme;

use crate::theme;

/// Entre deux images du décor : lent, il n'a pas besoin de plus.
const CADENCE: Duration = Duration::from_millis(100);
/// Entre deux images du feu d'artifice, qui ne dure pas.
const CADENCE_FEU: Duration = Duration::from_millis(33);
/// La durée du feu d'artifice, en secondes.
const DUREE_FEU: f32 = 13.0;

/// Un nombre de 0 à 1 tiré de `graine`, toujours le même.
fn hasard(graine: u32) -> f32 {
    let mut x = graine.wrapping_mul(0x9e37_79b9) ^ 0x5bd1_e995;
    x ^= x >> 15;
    x = x.wrapping_mul(0x85eb_ca6b);
    x ^= x >> 13;
    x = x.wrapping_mul(0xc2b2_ae35);
    x ^= x >> 16;
    (x % 10_000) as f32 / 10_000.0
}

struct Feu {
    annee: i32,
    /// Depuis combien de secondes il est parti.
    age: f32,
}

/// Le décor de la fenêtre principale.
#[derive(Default)]
pub(crate) struct Decor {
    theme: Theme,
    /// L'heure du décor : elle n'avance que lorsqu'il bouge, pour qu'il
    /// reprenne où il en était.
    temps: f64,
    feu: Option<Feu>,
}

impl Decor {
    /// Au début de chaque image dessinée. `devant` : la fenêtre a le focus.
    pub(crate) fn tenir(&mut self, ctx: &egui::Context, theme: Theme, devant: bool) {
        self.theme = theme;
        let reduit = ki_ui::mouvement::reduit();
        if !devant || reduit {
            // Passé derrière un jeu : le feu ne reprendra pas au retour.
            self.feu = None;
            return;
        }
        // Une longue pause ne fait pas sauter les flocons.
        let dt = ctx.input(|i| i.unstable_dt).min(0.2);
        if let Some(feu) = &mut self.feu {
            feu.age += dt;
            // N'importe quel clic l'arrête — et va où il devait aller.
            let clic = feu.age > 0.4 && ctx.input(|i| i.pointer.any_pressed());
            if clic || feu.age > DUREE_FEU {
                self.feu = None;
            } else {
                ctx.request_repaint_after(CADENCE_FEU);
            }
        }
        if matches!(theme, Theme::Noel | Theme::NouvelAn) {
            self.temps += f64::from(dt);
            ctx.request_repaint_after(CADENCE);
        }
    }

    /// Lance le feu d'artifice.
    pub(crate) fn tirer(&mut self, annee: i32) {
        self.feu = Some(Feu { annee, age: 0.0 });
    }

    /// Le décor d'une colonne, à peindre avant ce qu'elle contient.
    pub(crate) fn fond(&self, p: &Painter, zone: Rect) {
        if ki_ui::mouvement::reduit() {
            return;
        }
        let p = &p.with_clip_rect(p.clip_rect().intersect(zone));
        match self.theme {
            Theme::Noel => neige(p, zone, self.temps),
            Theme::NouvelAn => etincelles(p, zone, self.temps),
            Theme::Sombre | Theme::Clair => {}
        }
    }

    /// Ce qui pend en haut de la colonne des salons.
    pub(crate) fn fronton(&self, p: &Painter, zone: Rect) {
        match self.theme {
            Theme::Noel => guirlande(p, zone, if ki_ui::mouvement::reduit() { None } else { Some(self.temps) }),
            Theme::NouvelAn => {
                // Un liseré d'or, qui s'efface vers les bords.
                let or = theme::ACCENT();
                let (y, m) = (zone.top() + 1.0, zone.center().x);
                let mut trait_ = egui::Mesh::default();
                for (x, a) in [(zone.left(), 0), (m, 170), (zone.right(), 0)] {
                    trait_.colored_vertex(pos2(x, y - 1.0), theme::alpha(or, a));
                    trait_.colored_vertex(pos2(x, y + 1.0), theme::alpha(or, a));
                }
                for i in [0, 2] {
                    trait_.add_triangle(i, i + 1, i + 2);
                    trait_.add_triangle(i + 1, i + 2, i + 3);
                }
                p.add(egui::Shape::mesh(trait_));
            }
            Theme::Sombre | Theme::Clair => {}
        }
    }

    /// Le feu d'artifice, par-dessus tout : à la fin de l'image.
    pub(crate) fn au_dessus(&self, ctx: &egui::Context) {
        let Some(feu) = &self.feu else { return };
        // Un calque où l'on peint seulement : aucune zone n'y est posée, les
        // clics et la souris vont à ce qui est dessous.
        let calque = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("feu-d-artifice"));
        feu_d_artifice(&ctx.layer_painter(calque), ctx.content_rect(), feu.age, feu.annee);
    }
}

/// De la neige fine : un flocon pour un carré de 70 points de côté, qui met
/// une minute ou deux à traverser la colonne.
fn neige(p: &Painter, zone: Rect, temps: f64) {
    let n = (zone.area() / 4900.0).min(120.0) as u32;
    // Un peu plus haut et plus bas que la zone : ils entrent et sortent
    // sans apparaître d'un coup.
    let hauteur = zone.height() + 8.0;
    for i in 0..n {
        let h = |k: u32| hasard(i * 7 + k);
        let vitesse = 5.0 + 7.0 * h(0);
        let y = (f64::from(h(1) * hauteur) + temps * f64::from(vitesse)).rem_euclid(f64::from(hauteur)) as f32;
        let balance = (temps as f32 * (0.25 + 0.3 * h(2)) + TAU * h(3)).sin() * 7.0;
        let centre = pos2(zone.left() + h(4) * zone.width() + balance, zone.top() - 4.0 + y);
        let r = 0.8 + 1.1 * h(5);
        p.circle_filled(centre, r, theme::alpha(theme::TEXT(), 40 + (70.0 * h(6)) as u8));
    }
}

/// Des étincelles rares : chacune s'allume une seconde et demie, puis
/// attend dix à vingt secondes et revient ailleurs.
fn etincelles(p: &Painter, zone: Rect, temps: f64) {
    const VIE: f64 = 1.6;
    let n = (zone.area() / 9000.0).min(60.0) as u32;
    for i in 0..n {
        let periode = 10.0 + 10.0 * f64::from(hasard(i * 5));
        let t = temps + periode * f64::from(hasard(i * 5 + 1));
        let age = t.rem_euclid(periode);
        if age > VIE {
            continue;
        }
        let tour = (t / periode) as u32;
        let h = |k: u32| hasard(i.wrapping_mul(977).wrapping_add(tour.wrapping_mul(31)).wrapping_add(k));
        let eclat = (age / VIE * std::f64::consts::PI).sin() as f32;
        etoile(p, zone.min + vec2(h(0) * zone.width(), h(1) * zone.height()), 1.6 + 2.6 * h(2), eclat * 0.7);
    }
}

/// Une étoile à quatre branches, d'or.
fn etoile(p: &Painter, centre: Pos2, taille: f32, eclat: f32) {
    let r = taille * (0.5 + 0.5 * eclat);
    let trait_ = Stroke::new(1.0_f32, theme::ACCENT().gamma_multiply(eclat));
    p.line_segment([centre - vec2(r * 1.6, 0.0), centre + vec2(r * 1.6, 0.0)], trait_);
    p.line_segment([centre - vec2(0.0, r * 1.6), centre + vec2(0.0, r * 1.6)], trait_);
    p.circle_filled(centre, r * 0.42, theme::TEXT().gamma_multiply(eclat));
}

/// Une guirlande en haut de la colonne, et ses ampoules qui respirent.
fn guirlande(p: &Painter, zone: Rect, temps: Option<f64>) {
    /// D'une attache à l'autre, et le creux du fil.
    const PAS: f32 = 62.0;
    const CREUX: f32 = 6.0;
    let arches = (zone.width() / PAS).round().max(1.0);
    let pas = zone.width() / arches;
    let hauteur = |x: f32| {
        let u = (x / pas).fract();
        zone.top() + 1.0 + CREUX * 4.0 * u * (1.0 - u)
    };
    let fil: Vec<Pos2> = (0..=(arches as usize * 10))
        .map(|i| {
            let x = i as f32 * pas / 10.0;
            // Au bout, `fract` retombe à zéro comme à chaque attache.
            pos2(zone.left() + x, hauteur(x))
        })
        .collect();
    p.add(egui::Shape::line(fil, Stroke::new(1.0_f32, theme::BORDER_STRONG())));
    let teintes = [theme::DANGER(), theme::ACCENT(), theme::SPEAK(), theme::INFO()];
    let n = arches as usize * 3;
    for i in 0..n {
        let x = (i as f32 + 0.5) * pas / 3.0;
        let centre = pos2(zone.left() + x, hauteur(x) + 2.8);
        let teinte = teintes[i % teintes.len()];
        let eclat = match temps {
            Some(t) => 0.72 + 0.28 * ((t as f32) * 0.9 + TAU * hasard(i as u32)).sin(),
            None => 0.9,
        };
        p.circle_filled(centre, 5.0, teinte.gamma_multiply(0.16 * eclat));
        p.circle_filled(centre, 2.2, teinte.gamma_multiply(eclat));
    }
}

/// Une fusée : quand elle part, où elle éclate (en part de l'écran), sa
/// taille, et le rang de ses deux teintes.
const FUSEES: [(f32, f32, f32, f32, usize); 11] = [
    (0.1, 0.24, 0.30, 0.9, 0),
    (0.7, 0.74, 0.24, 1.0, 1),
    (1.8, 0.50, 0.38, 0.8, 2),
    (2.6, 0.15, 0.42, 0.9, 3),
    (3.3, 0.86, 0.36, 0.9, 0),
    (4.4, 0.34, 0.22, 1.1, 1),
    (5.3, 0.65, 0.40, 0.8, 3),
    (6.4, 0.20, 0.26, 1.0, 2),
    (7.6, 0.50, 0.22, 1.2, 0),
    (7.9, 0.24, 0.36, 1.0, 1),
    (8.2, 0.78, 0.32, 1.1, 2),
];
/// Le temps qu'une fusée met à monter, puis à s'éteindre.
const MONTEE: f32 = 0.8;
const ECLAT: f32 = 2.2;

fn feu_d_artifice(p: &Painter, ecran: Rect, age: f32, annee: i32) {
    let teintes = [theme::ACCENT(), theme::INFO(), theme::DANGER(), theme::SPEAK()];
    let base = ecran.width().min(ecran.height()) * 0.2;
    for (rang, (depart, x, y, taille, teinte)) in FUSEES.into_iter().enumerate() {
        let t = age - depart;
        if !(0.0..MONTEE + ECLAT).contains(&t) {
            continue;
        }
        let sommet = ecran.min + ecran.size() * vec2(x, y);
        let (premiere, seconde) = (teintes[teinte], teintes[(teinte + 1) % teintes.len()]);
        if t < MONTEE {
            let place = |t: f32| {
                let u = 1.0 - (1.0 - (t / MONTEE).clamp(0.0, 1.0)).powi(2);
                pos2(sommet.x, ecran.bottom() + (sommet.y - ecran.bottom()) * u)
            };
            p.line_segment([place(t - 0.07), place(t)], Stroke::new(2.0_f32, premiere.gamma_multiply(0.8)));
            continue;
        }
        let t = t - MONTEE;
        let r = base * taille;
        // Un éclair au départ.
        if t < 0.18 {
            ki_ui::composants::glow(p, sommet, r * 0.7, theme::TEXT().gamma_multiply(0.5 * (1.0 - t / 0.18)));
        }
        let force = (1.0 - t / ECLAT).powf(1.4);
        for i in 0..56_u32 {
            let h = |k: u32| hasard(rang as u32 * 1009 + i * 13 + k);
            let angle = TAU * (i as f32 + 0.6 * h(0)) / 56.0;
            // Deux couronnes, l'une dans l'autre.
            let dedans = i % 3 == 0;
            let portee = r * if dedans { 0.55 } else { 0.86 + 0.2 * h(1) };
            let place = |t: f32| {
                let t = t.max(0.0);
                sommet + Vec2::angled(angle) * portee * (1.0 - (-2.6 * t).exp()) + vec2(0.0, 16.0 * t * t)
            };
            // Vers la fin, elles crépitent.
            let crepite = if t > 1.1 { 0.45 + 0.55 * (t * 26.0 + TAU * h(2)).sin().abs() } else { 1.0 };
            let couleur = if dedans { seconde } else { premiere }.gamma_multiply(force * crepite);
            p.line_segment([place(t - 0.17), place(t)], Stroke::new(2.0_f32, couleur));
            p.circle_filled(place(t), 1.5, couleur);
        }
    }
    carton(p, ecran, age, annee);
}

/// « Bonne année », sur un fond plein : lisible quoi qu'il y ait dessous.
fn carton(p: &Painter, ecran: Rect, age: f32, annee: i32) {
    let force = ((age - 0.9) / 0.5).min((DUREE_FEU - age) / 0.8).clamp(0.0, 1.0);
    if force <= 0.0 {
        return;
    }
    let peindre = |c: Color32| c.gamma_multiply(force);
    let titre = p.layout_no_wrap(format!("Bonne année {annee} !"), police::moyenne(p.ctx(), texte::KPI), theme::ACCENT());
    let aide = p.layout_no_wrap("un clic pour fermer".into(), egui::FontId::proportional(texte::PETIT), theme::TEXT_FAINT());
    let taille = vec2(titre.size().x + 56.0, titre.size().y + aide.size().y + 30.0);
    let cadre = Rect::from_center_size(pos2(ecran.center().x, ecran.top() + ecran.height() * 0.56), taille);
    p.rect(
        cadre,
        CornerRadius::same(rayon::XL),
        peindre(theme::BG_RAISED()),
        Stroke::new(1.0_f32, peindre(theme::mix(theme::BORDER(), theme::ACCENT(), 0.6))),
        StrokeKind::Inside,
    );
    let y = cadre.top() + 12.0;
    p.galley_with_override_text_color(Align2::CENTER_TOP.pos_in_rect(&cadre.with_min_y(y)) - vec2(titre.size().x / 2.0, 0.0), titre.clone(), peindre(theme::ACCENT()));
    let y = y + titre.size().y + 6.0;
    p.galley_with_override_text_color(pos2(cadre.center().x - aide.size().x / 2.0, y), aide, peindre(theme::TEXT_FAINT()));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fait tourner une image et rend les zones cliquables et ce qui est peint.
    fn image(ctx: &egui::Context, decor: &mut Decor, evenements: Vec<egui::Event>, devant: bool) -> usize {
        let entree = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0))),
            predicted_dt: 0.1,
            events: evenements,
            ..Default::default()
        };
        let mut formes = 0;
        let sortie = ctx.run_ui(entree, |ui| {
            let ctx = ui.ctx().clone();
            decor.tenir(&ctx, Theme::NouvelAn, devant);
            decor.au_dessus(&ctx);
            assert!(ctx.layer_id_at(pos2(500.0, 390.0)).is_none_or(|l| l.order != egui::Order::Foreground));
        });
        for forme in &sortie.shapes {
            if !matches!(forme.shape, egui::Shape::Noop) {
                formes += 1;
            }
        }
        sortie.drop_without_applying_deltas();
        formes
    }

    fn clic() -> Vec<egui::Event> {
        let pos = pos2(500.0, 390.0);
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    /// Le feu ne pose aucune zone (les clics le traversent), s'arrête au
    /// clic, et ne reprend pas après un passage derrière un jeu.
    #[test]
    fn le_feu_s_arrete_au_clic_et_ne_capture_rien() {
        let ctx = egui::Context::default();
        ki_ui::style::installer(&ctx);
        let mut decor = Decor::default();
        assert_eq!(image(&ctx, &mut decor, vec![], true), 0, "rien tant qu'il n'est pas tiré");

        decor.tirer(2027);
        for _ in 0..10 {
            image(&ctx, &mut decor, vec![], true);
        }
        assert!(image(&ctx, &mut decor, vec![], true) > 0);
        image(&ctx, &mut decor, clic(), true);
        assert!(decor.feu.is_none(), "un clic l'arrête");

        decor.tirer(2027);
        image(&ctx, &mut decor, vec![], true);
        image(&ctx, &mut decor, vec![], false);
        assert!(decor.feu.is_none(), "la fenêtre est passée derrière");
    }

    /// Le décor ne vieillit que fenêtre devant.
    #[test]
    fn le_decor_dort_derriere_un_jeu() {
        let ctx = egui::Context::default();
        let mut decor = Decor::default();
        image(&ctx, &mut decor, vec![], true);
        let avant = decor.temps;
        assert!(avant > 0.0);
        image(&ctx, &mut decor, vec![], false);
        assert_eq!(decor.temps, avant);
    }

    #[test]
    fn le_hasard_reste_dans_ses_bornes_et_se_repartit() {
        let tires: Vec<f32> = (0..4000).map(hasard).collect();
        assert!(tires.iter().all(|x| (0.0..1.0).contains(x)));
        let moyenne = tires.iter().sum::<f32>() / 4000.0;
        assert!((moyenne - 0.5).abs() < 0.03, "{moyenne}");
    }
}
