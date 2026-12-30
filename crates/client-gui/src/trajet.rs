//! Le trajet du son : la scène que partagent les pages Micro, Casque et Ma
//! voix, et leurs briques.
//!
//! Des objets dessinés, reliés par un câble où passe le vrai signal. On
//! clique sur l'un d'eux, ses réglages s'ouvrent dessous, un seul à la fois :
//! une étape de plus est un dessin de plus, pas une page plus longue. Vert :
//! la voix des autres ; bleu : la tienne. Au silence, rien ne bouge.

use std::fmt::Debug;
use std::hash::Hash;
use std::ops::RangeInclusive;

use eframe::egui::{self, Align2, Color32, CornerRadius, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Vec2};
use ki_ui::jetons::{espace, marge, rayon, texte};
use ki_ui::typo::Texte;

use crate::icons::{self, Icon};
use crate::theme::{self, ACCENT, TEXT, TEXT_DIM, TEXT_FAINT};
use crate::ui;

/// La hauteur de la scène, et la place des dessins dedans.
const SCENE: f32 = 236.0;
const DESSINS: f32 = 158.0;
/// En dessous, les deux colonnes d'un panneau s'empilent.
pub(crate) const DEUX_COLONNES: f32 = 540.0;

/// Une étape de la scène : ce qui la désigne, son nom, son état en deux mots,
/// et la demi-largeur de son dessin — là où le câble s'y branche.
pub(crate) struct Etape<T> {
    pub(crate) cle: T,
    pub(crate) nom: String,
    pub(crate) etat: String,
    pub(crate) ton: Color32,
    pub(crate) demi: f32,
}

/// Un signal qui court entre l'étape `apres` et la suivante.
pub(crate) struct Brin {
    apres: usize,
    couleur: Color32,
    niveau: f32,
    retour: bool,
}

impl Brin {
    pub(crate) fn vers_la_droite(apres: usize, couleur: Color32, niveau: f32) -> Self {
        Self { apres, couleur, niveau, retour: false }
    }

    /// Le brin du dessous, dans l'autre sens.
    pub(crate) fn vers_la_gauche(apres: usize, couleur: Color32, niveau: f32) -> Self {
        Self { apres, couleur, niveau, retour: true }
    }
}

/// Une valeur qui suit la vraie sans sauter.
pub(crate) fn anime(ui: &egui::Ui, nom: &str, v: f32) -> f32 {
    ui.ctx().animate_value_with_time(ui.scope_id().with(nom), v, 0.12)
}

/// Le cadre de la page : la scène en haut, le panneau dessous.
pub(crate) fn carte(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(theme::BG_RAISED())
        .stroke(Stroke::new(1.0_f32, theme::BORDER_SOFT()))
        .corner_radius(CornerRadius::same(rayon::XL))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    ui.add_space(espace::L);
}

/// Les réglages de l'étape choisie.
pub(crate) fn panneau(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE.inner_margin(marge::egale(espace::XL)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

/// La scène. `dessin` peint une étape autour d'un centre, à une échelle ; il
/// passe après les clics de la scène, et peut donc poser les siens dessus.
pub(crate) fn scene<T: Copy + PartialEq + Hash + Debug>(
    ui: &mut egui::Ui,
    etapes: &[Etape<T>],
    choisi: &mut T,
    brins: &[Brin],
    mut dessin: impl FnMut(&mut egui::Ui, T, Pos2, f32),
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), SCENE), Sense::hover());
    if !ui.is_rect_visible(rect) || etapes.is_empty() {
        return;
    }
    let coins = CornerRadius { nw: rayon::XL, ne: rayon::XL, sw: 0, se: 0 };
    ui.painter().rect_filled(rect, coins, theme::BG_DEEP());
    let pas = rect.width() / etapes.len() as f32;
    let echelle = (pas / 235.0).clamp(0.5, 1.0);
    let axe = rect.top() + espace::M + DESSINS * 0.5;
    let centre = |i: usize| Pos2::new(rect.left() + pas * (i as f32 + 0.5), axe);

    // Les clics d'abord : le survol éclaire l'étape qu'on va dessiner.
    let mut survol = None;
    for (i, e) in etapes.iter().enumerate() {
        let zone = Rect::from_min_size(Pos2::new(rect.left() + pas * i as f32, rect.top()), Vec2::new(pas, SCENE));
        let r = ui.interact(zone, ui.scope_id().with(("etape", e.cle)), Sense::click());
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, *choisi == e.cle, e.nom.as_str()));
        if r.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            survol = Some(e.cle);
        }
        if r.has_focus() {
            ui.painter().rect_stroke(
                zone.shrink(espace::XS),
                CornerRadius::same(rayon::L),
                Stroke::new(1.5_f32, theme::alpha(ACCENT(), 160)),
                StrokeKind::Inside,
            );
        }
        if r.clicked() {
            *choisi = e.cle;
        }
    }

    // Le câble passe derrière les dessins.
    let temps = ui.input(|i| i.time) as f32;
    for brin in brins {
        let (Some(avant), Some(apres)) = (etapes.get(brin.apres), etapes.get(brin.apres + 1)) else { continue };
        let a = centre(brin.apres) + Vec2::new(avant.demi, 14.0) * echelle;
        let b = centre(brin.apres + 1) + Vec2::new(-apres.demi, 14.0) * echelle;
        let phase = temps * 0.55 + (brin.apres + 1) as f32 * 0.37;
        if brin.retour {
            cable(ui.painter(), b, a, 9.0 * echelle, brin.couleur, brin.niveau, phase);
        } else {
            cable(ui.painter(), a, b, 0.0, brin.couleur, brin.niveau, phase);
        }
    }

    for (i, e) in etapes.iter().enumerate() {
        let c = centre(i);
        if e.cle == *choisi {
            ui::glow(ui.painter(), c, 118.0 * echelle, theme::alpha(ACCENT(), 16));
        }
        dessin(ui, e.cle, c, echelle);
        // Le nom, et l'état dessous.
        let allume = e.cle == *choisi || survol == Some(e.cle);
        let y = rect.top() + espace::M + DESSINS + espace::XS;
        let place = pas - espace::L;
        let nom = une_ligne(ui, &e.nom, Texte::TitreSection.police(ui.ctx()), place);
        let bas = une_ligne(ui, &e.etat, Texte::Aide.police(ui.ctx()), place);
        let p = ui.painter();
        let x = |g: &egui::Galley| c.x - g.size().x * 0.5;
        p.galley_with_override_text_color(Pos2::new(x(&nom), y), nom.clone(), if allume { TEXT() } else { TEXT_DIM() });
        p.galley_with_override_text_color(Pos2::new(x(&bas), y + 21.0), bas.clone(), e.ton);
    }

    // L'encoche : le panneau du dessous pointe l'étape dont il parle.
    if let Some(i) = etapes.iter().position(|e| e.cle == *choisi) {
        let x = ui.ctx().animate_value_with_time(ui.scope_id().with("encoche"), centre(i).x - rect.left(), 0.16) + rect.left();
        let (bas, l, h) = (rect.bottom() + 1.0, 13.0, 11.0);
        ui.painter().add(Shape::convex_polygon(
            vec![Pos2::new(x - l, bas), Pos2::new(x, bas - h), Pos2::new(x + l, bas)],
            theme::BG_RAISED(),
            Stroke::NONE,
        ));
    }
}

// ---------------------------------------------------------------------
// Les briques
// ---------------------------------------------------------------------

pub(crate) fn titre(ui: &mut egui::Ui, t: &str) {
    titre_explique(ui, t, "");
}

/// Un titre et son explication, au survol.
pub(crate) fn titre_explique(ui: &mut egui::Ui, t: &str, aide: &str) {
    ui.horizontal(|ui| {
        ui.label(Texte::TitreSection.riche(ui, t));
        aide_au_survol(ui, aide);
    });
    ui.add_space(espace::M);
}

/// Deux colonnes quand la place le permet, l'une sous l'autre sinon.
pub(crate) fn en_colonnes(ui: &mut egui::Ui, mut colonne: impl FnMut(&mut egui::Ui, usize)) {
    if ui.available_width() < DEUX_COLONNES {
        for i in 0..2 {
            ui.push_id(i, |ui| colonne(ui, i));
            ui.add_space(espace::M);
        }
        return;
    }
    // Pas `ui.columns` : un contenu trop large y élargit toutes les colonnes,
    // et la page avec.
    const ECART: f32 = 40.0;
    let largeur = (ui.available_width() - ECART) * 0.5;
    let ecart = ui.spacing().item_spacing.x;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for i in 0..2 {
            ui.allocate_ui_with_layout(Vec2::new(largeur, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.spacing_mut().item_spacing.x = ecart;
                ui.set_width(largeur);
                colonne(ui, i);
            });
            if i == 0 {
                ui.add_space(ECART);
            }
        }
    });
}

/// L'explication d'un réglage, au survol : la page montre les réglages, pas
/// leur mode d'emploi.
pub(crate) fn aide_au_survol(ui: &mut egui::Ui, aide: &str) {
    if aide.is_empty() {
        return;
    }
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
    let couleur = if r.hovered() { TEXT() } else { TEXT_FAINT() };
    icons::draw(ui.painter(), rect.shrink(1.0), Icon::Info, couleur);
    r.on_hover_text(aide);
}

/// Un interrupteur et son explication. Rend vrai quand on l'a basculé.
pub(crate) fn bascule(ui: &mut egui::Ui, on: &mut bool, libelle: &str, aide: &str) -> bool {
    let change = interrupteur_explique(ui, on, libelle, aide);
    ui.add_space(espace::L);
    change
}

/// Le même, sans rien dessous : pour une rangée d'interrupteurs.
pub(crate) fn interrupteur_explique(ui: &mut egui::Ui, on: &mut bool, libelle: &str, aide: &str) -> bool {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = espace::M;
        let change = ui::interrupteur(ui, on, libelle).changed();
        aide_au_survol(ui, aide);
        change
    })
    .inner
}

/// Un réglage qui se glisse : son nom à gauche, sa valeur à droite, la piste
/// dessous sur toute la largeur.
pub(crate) struct Reglette<'a> {
    pub(crate) libelle: &'a str,
    pub(crate) aide: &'a str,
    pub(crate) plage: RangeInclusive<f32>,
    /// Le plus petit écart qu'un geste peut faire.
    pub(crate) pas: f32,
    /// Où revient un double-clic.
    pub(crate) repos: Option<f32>,
    /// D'où part la partie remplie de la piste.
    pub(crate) origine: f32,
    pub(crate) valeur: fn(f32) -> String,
}

impl<'a> Reglette<'a> {
    pub(crate) fn pour_cent(libelle: &'a str, max: f32) -> Self {
        Self {
            libelle,
            aide: "",
            plage: 0.0..=max,
            pas: 1.0,
            repos: None,
            origine: 0.0,
            valeur: |v| format!("{v:.0} %"),
        }
    }

    /// Rend vrai quand l'utilisateur l'a bougée.
    pub(crate) fn show(&self, ui: &mut egui::Ui, v: &mut f32) -> bool {
        self.monter(ui, None, v).1
    }

    /// Avec un interrupteur devant le nom : éteinte, elle se replie, et la
    /// page ne montre que ce qui joue.
    /// Rend (basculé, bougé).
    pub(crate) fn avec_interrupteur(&self, ui: &mut egui::Ui, on: &mut bool, v: &mut f32) -> (bool, bool) {
        self.monter(ui, Some(on), v)
    }

    fn monter(&self, ui: &mut egui::Ui, on: Option<&mut bool>, v: &mut f32) -> (bool, bool) {
        let mut allumee = true;
        let mut change = false;
        ui.horizontal(|ui| {
            match on {
                Some(on) => {
                    change = ui::interrupteur(ui, on, self.libelle).changed();
                    allumee = *on;
                }
                None => {
                    ui.label(Texte::Corps.riche(ui, self.libelle));
                }
            }
            aide_au_survol(ui, self.aide);
            if allumee {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new((self.valeur)(*v)).size(texte::COURANT).color(TEXT()));
                });
            }
        });
        let bouge = allumee && ui.push_id(self.libelle, |ui| self.piste(ui, v)).inner;
        ui.add_space(espace::L);
        (change, bouge)
    }

    fn piste(&self, ui: &mut egui::Ui, v: &mut f32) -> bool {
        const BOUTON: f32 = 7.0;
        let (min, max) = (*self.plage.start(), *self.plage.end());
        let active = ui.is_enabled();
        let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 18.0), Sense::click_and_drag());
        let avant = *v;
        let (gauche, course) = (rect.left() + BOUTON, rect.width() - 2.0 * BOUTON);
        // Seul un geste compte : une valeur venue d'ailleurs ne doit jamais
        // repartir arrondie vers la carte (voir `ki_ui::curseur`).
        if active {
            if let Some(p) = r.interact_pointer_pos().filter(|_| r.dragged() || r.clicked()) {
                let voulu = min + (p.x - gauche) / course * (max - min);
                *v = ((voulu / self.pas).round() * self.pas).clamp(min, max);
            }
            if r.double_clicked() {
                if let Some(repos) = self.repos {
                    *v = repos;
                }
            }
            if r.has_focus() {
                ui.memory_mut(|m| {
                    m.set_focus_lock_filter(r.id, egui::EventFilter { horizontal_arrows: true, ..Default::default() });
                });
                let pas = ui.input(|i| {
                    i.num_presses(egui::Key::ArrowRight) as f32 - i.num_presses(egui::Key::ArrowLeft) as f32
                });
                if pas != 0.0 {
                    *v = (((*v / self.pas).round() + pas) * self.pas).clamp(min, max);
                }
            }
        }
        r.widget_info(|| egui::WidgetInfo::slider(active, *v as f64, self.libelle));
        if ui.is_rect_visible(rect) {
            let x = |v: f32| gauche + ((v - min) / (max - min)).clamp(0.0, 1.0) * course;
            let y = rect.center().y;
            let p = ui.painter();
            let piste = |a: f32, b: f32| Rect::from_min_max(Pos2::new(a, y - 2.0), Pos2::new(b, y + 2.0));
            p.rect_filled(piste(gauche, gauche + course), CornerRadius::same(2), ki_ui::theme::neutre());
            let (a, b) = (x(self.origine), x(*v));
            p.rect_filled(piste(a.min(b), a.max(b)), CornerRadius::same(2), if active { ACCENT() } else { TEXT_FAINT() });
            if active && (r.hovered() || r.dragged() || r.has_focus()) {
                p.circle_filled(Pos2::new(b, y), BOUTON + 4.0, theme::alpha(ACCENT(), 50));
            }
            p.circle_filled(Pos2::new(b, y), BOUTON, TEXT());
        }
        *v != avant
    }
}

pub(crate) fn une_ligne(ui: &egui::Ui, t: &str, police: egui::FontId, largeur: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(t.to_owned(), police, TEXT());
    job.wrap = egui::text::TextWrapping::truncate_at_width(largeur);
    ui.fonts_mut(|f| f.layout_job(job))
}

// ---------------------------------------------------------------------
// Les dessins communs
// ---------------------------------------------------------------------

/// Quelqu'un du salon vocal.
pub(crate) struct Tete {
    pub(crate) nom: String,
    pub(crate) parle: bool,
    pub(crate) photo: Option<egui::TextureHandle>,
}

/// Un brin du câble, de `a` à `b`. Le signal y court quand il y en a un :
/// au silence, rien ne bouge.
fn cable(p: &egui::Painter, a: Pos2, b: Pos2, plus_bas: f32, couleur: Color32, niveau: f32, temps: f32) {
    const POINTS: usize = 32;
    let bas = Vec2::new(0.0, plus_bas);
    let (a, b) = (a + bas, b + bas);
    let mou = Vec2::new(0.0, ((b.x - a.x).abs() * 0.22).clamp(4.0, 22.0));
    let (c1, c2) = (a + (b - a) * 0.3 + mou, a + (b - a) * 0.7 + mou);
    let point = |t: f32| {
        let u = 1.0 - t;
        let v = a.to_vec2() * (u * u * u) + c1.to_vec2() * (3.0 * u * u * t) + c2.to_vec2() * (3.0 * u * t * t) + b.to_vec2() * (t * t * t);
        v.to_pos2()
    };
    let trace: Vec<Pos2> = (0..=POINTS).map(|i| point(i as f32 / POINTS as f32)).collect();
    p.add(Shape::line(trace.clone(), Stroke::new(3.0_f32, theme::BG_ACTIVE())));
    if niveau < 0.03 {
        return;
    }
    p.add(Shape::line(trace, Stroke::new(1.5_f32, theme::alpha(couleur, (40.0 + 90.0 * niveau) as u8))));
    for k in 0..3 {
        let t = (temps + k as f32 / 3.0).rem_euclid(1.0);
        // Un grain naît et s'éteint aux bouts, au lieu d'y surgir.
        let fondu = (t * std::f32::consts::PI).sin();
        p.circle_filled(point(t), 2.0 + 2.5 * niveau, theme::alpha(couleur, (235.0 * fondu) as u8));
    }
}

/// Les gens qu'on entend : trois têtes au plus, le reste compté. Personne :
/// trois places vides.
pub(crate) fn dessiner_voix(p: &egui::Painter, c: Pos2, s: f32, gens: &[Tete]) {
    let grand = 33.0 * s;
    let petit = 25.0 * s;
    let places = [(Vec2::new(-36.0, 10.0) * s, petit), (Vec2::new(36.0, 10.0) * s, petit), (Vec2::new(0.0, -8.0) * s, grand)];
    // Ceux qui parlent d'abord : ce sont eux qu'on entend.
    let mut ordre: Vec<&Tete> = gens.iter().collect();
    ordre.sort_by_key(|t| !t.parle);
    for (i, (d, r)) in places.iter().enumerate() {
        let centre = c + *d;
        // La grande place, au milieu et peinte en dernier, revient au premier.
        let qui = ordre.get((i + 1) % 3);
        p.circle_filled(centre, r + 3.0, theme::BG_DEEP());
        match qui {
            Some(t) => ui::paint_avatar(
                p,
                Rect::from_center_size(centre, Vec2::splat(r * 2.0)),
                &t.nom,
                t.parle,
                t.photo.as_ref(),
                theme::BG_DEEP(),
            ),
            None => {
                p.circle(centre, *r, theme::BG_SIDE(), Stroke::new(1.5_f32, theme::BG_ACTIVE()));
                let tete = centre - Vec2::new(0.0, r * 0.22);
                p.circle_filled(tete, r * 0.26, theme::BG_ACTIVE());
                let epaules = Rect::from_center_size(centre + Vec2::new(0.0, r * 0.42), Vec2::new(r * 0.95, r * 0.42));
                p.rect_filled(epaules, CornerRadius::same((r * 0.21) as u8), theme::BG_ACTIVE());
            }
        }
    }
    if ordre.len() > 3 {
        let texte_ = format!("+{}", ordre.len() - 3);
        p.text(c + Vec2::new(0.0, 46.0) * s, Align2::CENTER_CENTER, texte_, egui::FontId::proportional(texte::COURANT), TEXT_DIM());
    }
}

/// Un polygone convexe aux coins arrondis. Un côté court arrondit moins : ses
/// deux coins se croiseraient.
pub(crate) fn coins_ronds(points: &[Pos2], r: f32) -> Vec<Pos2> {
    let n = points.len();
    let mut v = Vec::with_capacity(n * 6);
    for i in 0..n {
        let (avant, ici, apres) = (points[(i + n - 1) % n], points[i], points[(i + 1) % n]);
        let coin = |vers: Pos2| ici + (vers - ici).normalized() * r.min(ici.distance(vers) * 0.5);
        let (a, b) = (coin(avant), coin(apres));
        for k in 0..=5 {
            let t = k as f32 / 5.0;
            let u = 1.0 - t;
            v.push((a.to_vec2() * (u * u) + ici.to_vec2() * (2.0 * u * t) + b.to_vec2() * (t * t)).to_pos2());
        }
    }
    v
}
