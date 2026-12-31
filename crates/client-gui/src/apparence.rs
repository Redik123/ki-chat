//! L'apparence de ki-chat : le thème, sa couleur d'accent, les animations —
//! le réglage, ce qui l'applique, et l'onglet « Apparence ».
//!
//! Le thème ne change que d'un clic, jamais tout seul. Une exception :
//! l'administrateur du serveur peut en mettre un pour tout le monde ; le
//! choix de chacun est gardé, et revient quand il le retire.

use std::time::Duration;

use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, FontId, Painter, Rect, Sense, Stroke, StrokeKind};
use ki_ui::jetons::{espace, marge, rayon, texte};
use ki_ui::theme::{egui_de, Accent, Palette, Theme};
use ki_ui::typo::Texte;

use crate::decor::Decor;
use crate::fetes::{self, Passage};
use crate::icons::{self, Icon};
use crate::{theme, ui, KiApp};

/// Ce que l'on choisit, et ce qui en découle.
pub(crate) struct Apparence {
    pub(crate) theme: Theme,
    /// L'accent des thèmes Sombre et Clair.
    pub(crate) accent: Accent,
    /// « Réduire les animations », coché ici ; Windows peut le demander
    /// aussi (`systeme_reduit`).
    pub(crate) reduire: bool,
    /// Celui que le serveur met pour tout le monde, tant qu'on y est
    /// connecté. Jamais retenu d'un lancement à l'autre.
    impose: Option<Theme>,
    /// L'année du dernier feu d'artifice.
    feu_tire: i32,

    pub(crate) decor: Decor,
    /// Ce que l'écran montre : on ne pose un thème que s'il change.
    pose: Option<(Theme, Accent, bool)>,
    systeme_reduit: bool,
    devant: bool,
}

impl Apparence {
    pub(crate) fn load(get: impl Fn(&str, &str) -> String) -> Self {
        Self {
            theme: Theme::depuis(&get("theme", "")),
            accent: Accent::depuis(&get("theme_accent", "")),
            reduire: get("animations_reduites", "off") == "on",
            impose: None,
            feu_tire: get("feu_tire", "0").parse().unwrap_or(0),
            decor: Decor::default(),
            pose: None,
            systeme_reduit: false,
            devant: false,
        }
    }

    pub(crate) fn save(&self, storage: &mut dyn eframe::Storage) {
        let on_off = |vrai| if vrai { "on" } else { "off" }.to_string();
        storage.set_string("theme", self.theme.cle().into());
        storage.set_string("theme_accent", self.accent.cle().into());
        storage.set_string("animations_reduites", on_off(self.reduire));
        storage.set_string("feu_tire", self.feu_tire.to_string());
    }

    /// Le thème à l'écran : celui du serveur, sinon le sien.
    pub(crate) fn en_cours(&self) -> Theme {
        self.impose.unwrap_or(self.theme)
    }

    /// Au début de chaque image, avant que rien ne se dessine : pose le
    /// thème voulu s'il a changé. `devant` : la fenêtre a le focus.
    /// `impose` : la clé du thème que le serveur met pour tout le monde.
    pub(crate) fn appliquer(&mut self, ctx: &egui::Context, devant: bool, impose: Option<&str>) {
        self.impose = theme_impose(impose);
        // Relu quand on revient : c'est ailleurs qu'on l'aura changé.
        if self.pose.is_none() || (devant && !self.devant) {
            // Pas dans les tests : la réponse vaut pour tout le programme, et
            // elle change d'une machine à l'autre.
            self.systeme_reduit = !cfg!(test) && animations_coupees_par_windows();
        }
        self.devant = devant;
        let voulu = (self.en_cours(), self.accent, self.reduire || self.systeme_reduit);
        if self.pose == Some(voulu) {
            return;
        }
        let avant = self.pose.replace(voulu);
        // Au premier passage, le sombre d'origine est déjà là.
        if avant.map(|a| (a.0, a.1)).unwrap_or_default() != (voulu.0, voulu.1) {
            ki_ui::theme::poser(ctx, &voulu.0.palette(self.accent));
        }
        if avant.is_some_and(|a| a.2) != voulu.2 {
            ki_ui::mouvement::regler(ctx, voulu.2);
        }
    }

    /// À chaque image dessinée : le décor avance, et minuit sonne.
    pub(crate) fn animer(&mut self, ctx: &egui::Context) {
        if self.en_cours() == Theme::NouvelAn && self.devant {
            let passage = fetes::passage(fetes::maintenant());
            if let Some(annee) = fetes::feu_a_tirer(passage, self.feu_tire) {
                self.feu_tire = annee;
                self.decor.tirer(annee);
            }
        }
        self.decor.tenir(ctx, self.en_cours(), self.devant);
    }

    /// La ligne de fête, en haut de la colonne des salons : le compte à
    /// rebours du 31 décembre, dans le thème du Nouvel an. Rien le reste du
    /// temps.
    pub(crate) fn ligne_de_fete(&mut self, ui: &mut egui::Ui) {
        if self.en_cours() != Theme::NouvelAn {
            return;
        }
        match fetes::passage(fetes::maintenant()) {
            Passage::Attente { annee, secondes } => {
                compte_a_rebours(ui, &format!("{annee} dans"), &fetes::reste_en_mots(secondes));
                // Derrière un jeu, il attend qu'on revienne.
                if self.devant {
                    ui.ctx().request_repaint_after(fetes::prochain_changement(secondes));
                }
            }
            Passage::Passe { annee, .. } => compte_a_rebours(ui, "Bonne année", &format!("{annee} !")),
            Passage::Loin => {}
        }
    }
}

/// Le thème que le serveur impose, d'après sa clé. Une clé qu'on ne connaît
/// pas (un thème d'une version plus récente) n'impose rien.
fn theme_impose(cle: Option<&str>) -> Option<Theme> {
    Theme::TOUS.into_iter().find(|t| cle == Some(t.cle()))
}

/// « Effets d'animation » coupés dans l'accessibilité de Windows.
#[cfg(windows)]
fn animations_coupees_par_windows() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut animees = windows::core::BOOL(1);
    // SAFETY: SPI_GETCLIENTAREAANIMATION écrit un BOOL à l'adresse donnée,
    // qui vit jusqu'après l'appel.
    let lu = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut animees).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    lu.is_ok() && !animees.as_bool()
}

#[cfg(not(windows))]
fn animations_coupees_par_windows() -> bool {
    false
}

/// Une ligne discrète, bordée d'or.
fn compte_a_rebours(ui: &mut egui::Ui, avant: &str, valeur: &str) {
    egui::Frame::NONE
        .fill(theme::BG_RAISED())
        .stroke(Stroke::new(1.0_f32, theme::mix(theme::BORDER(), theme::ACCENT(), 0.4)))
        .corner_radius(CornerRadius::same(rayon::L))
        .inner_margin(marge::symetrique(espace::L, espace::M))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui::glyph(ui, Icon::Star, 14.0, theme::ACCENT());
                ui.label(Texte::Libelle.riche(ui, avant));
                ui.label(Texte::Corps.gras_ton(ui, ui::Ton::Accent, valeur));
            });
        });
    ui.add_space(espace::S);
}

/// La hauteur de l'aperçu d'un thème, et de la vignette entière.
const APERCU: f32 = 104.0;
const VIGNETTE: f32 = APERCU + 34.0;

/// Une vignette : ki-chat en miniature aux couleurs du thème, et son nom.
fn vignette(ui: &mut egui::Ui, t: Theme, accent: Accent, choisi: bool, largeur: f32) -> egui::Response {
    let (rect, reponse) = ui.allocate_exact_size(vec2(largeur, VIGNETTE), Sense::click());
    reponse.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, choisi, t.nom()));
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let coins = CornerRadius::same(rayon::XL);
        let fond = if reponse.hovered() || choisi { theme::BG_HOVER() } else { theme::BG_DEEP() };
        p.rect_filled(rect, coins, fond);
        let ecran = Rect::from_min_size(rect.min, vec2(largeur, APERCU)).shrink(6.0);
        apercu(&p.with_clip_rect(ecran.intersect(p.clip_rect())), ecran, t, &t.palette(accent));
        p.rect_stroke(ecran, CornerRadius::same(rayon::M), Stroke::new(1.0_f32, theme::BORDER()), StrokeKind::Outside);
        let milieu = rect.top() + APERCU + (VIGNETTE - APERCU) / 2.0 - 3.0;
        let couleur = if choisi || reponse.hovered() { theme::TEXT() } else { theme::TEXT_DIM() };
        p.text(pos2(rect.left() + 12.0, milieu), egui::Align2::LEFT_CENTER, t.nom(), FontId::proportional(texte::CORPS), couleur);
        if choisi {
            let case = Rect::from_center_size(pos2(rect.right() - 18.0, milieu), vec2(14.0, 14.0));
            icons::draw(p, case, Icon::Check, theme::ACCENT());
        }
        let bord = if choisi || reponse.has_focus() {
            Stroke::new(1.5_f32, theme::ACCENT())
        } else {
            Stroke::new(1.0_f32, theme::BORDER())
        };
        p.rect_stroke(rect, coins, bord, StrokeKind::Inside);
    }
    reponse.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// ki-chat en tout petit : les salons, le fil, les membres.
fn apercu(p: &Painter, r: Rect, t: Theme, palette: &Palette) {
    let c = |c| egui_de(c);
    let pseudo = |i: usize| c(palette.pseudos[i]);
    let trait_ = |x: f32, y: f32, l: f32, h: f32, couleur: Color32| {
        p.rect_filled(Rect::from_min_size(pos2(x, y), vec2(l, h)), CornerRadius::same(2), couleur);
    };
    p.rect_filled(r, CornerRadius::same(rayon::M), c(palette.bg_deep));
    let colonne = (r.width() * 0.29).min(56.0);
    let gauche = Rect::from_min_size(r.min, vec2(colonne, r.height()));
    let droite = Rect::from_min_max(pos2(r.right() - colonne * 0.62, r.top()), r.max);
    p.rect_filled(gauche, CornerRadius { nw: rayon::M, sw: rayon::M, ne: 0, se: 0 }, c(palette.bg_side));
    p.rect_filled(droite, CornerRadius { ne: rayon::M, se: rayon::M, nw: 0, sw: 0 }, c(palette.bg_side));

    // Les salons : le deuxième est ouvert.
    let x = gauche.left() + 7.0;
    trait_(x, r.top() + 9.0, colonne * 0.5, 4.0, c(palette.text));
    for i in 0..4 {
        let y = r.top() + 24.0 + i as f32 * 12.0;
        if i == 1 {
            let ligne = Rect::from_min_size(pos2(gauche.left() + 3.0, y - 4.0), vec2(colonne - 6.0, 11.0));
            p.rect_filled(ligne, CornerRadius::same(3), theme::mix(c(palette.bg_side), c(palette.accent), 0.14));
            trait_(ligne.left(), ligne.top() + 2.0, 1.5, 7.0, c(palette.accent));
        }
        let couleur = if i == 1 { palette.text } else { palette.text_faint };
        trait_(x + 2.0, y, colonne * [0.46, 0.58, 0.38, 0.5][i], 3.0, c(couleur));
    }

    // Le fil : trois messages, et la saisie.
    let x = gauche.right() + 9.0;
    let large = droite.left() - x - 8.0;
    for (i, (qui, part)) in [(4, 0.86), (0, 0.6), (3, 0.74)].into_iter().enumerate() {
        let y = r.top() + 9.0 + i as f32 * 20.0;
        p.circle_filled(pos2(x + 4.0, y + 5.0), 4.0, theme::mix(c(palette.bg_raised), pseudo(qui), 0.55));
        trait_(x + 12.0, y, large * 0.24, 3.0, pseudo(qui));
        trait_(x + 12.0, y + 7.0, (large - 12.0) * part, 3.0, c(palette.text_dim));
    }
    let saisie = Rect::from_min_max(pos2(x, r.bottom() - 18.0), pos2(droite.left() - 8.0, r.bottom() - 7.0));
    p.rect(saisie, CornerRadius::same(4), c(palette.bg_raised), Stroke::new(1.0_f32, c(palette.border)), StrokeKind::Inside);
    let envoi = Rect::from_min_max(pos2(saisie.right() - 13.0, saisie.top() + 2.0), saisie.max - vec2(2.0, 2.0));
    p.rect_filled(envoi, CornerRadius::same(3), c(palette.accent));

    // Les membres : le premier parle.
    for (i, qui) in [4, 0, 3, 1].into_iter().enumerate() {
        let centre = pos2(droite.center().x, r.top() + 13.0 + i as f32 * 15.0);
        p.circle_filled(centre, 4.5, theme::mix(c(palette.bg_raised), pseudo(qui), 0.55));
        if i == 0 {
            p.circle_stroke(centre, 6.0, Stroke::new(1.2_f32, c(palette.speak)));
        }
    }

    // Un mot de son décor, immobile.
    let or = c(palette.accent);
    match t {
        Theme::Noel => {
            for (i, (u, v)) in [(0.12, 0.8), (0.24, 0.55), (0.08, 0.35), (0.2, 0.93), (0.93, 0.8), (0.86, 0.9), (0.97, 0.62)].iter().enumerate() {
                let centre = pos2(r.left() + u * r.width(), r.top() + v * r.height());
                p.circle_filled(centre, 0.9 + 0.3 * (i % 3) as f32, theme::alpha(c(palette.text), 130));
            }
            for (i, teinte) in [palette.danger, palette.accent, palette.speak, palette.danger, palette.accent].iter().enumerate() {
                let x = r.left() + colonne * (i as f32 + 0.5) / 5.0;
                p.circle_filled(pos2(x, r.top() + 2.5), 1.6, c(*teinte));
            }
        }
        Theme::NouvelAn => {
            for (u, v, s) in [(0.2, 0.78, 3.4), (0.09, 0.92, 2.2), (0.94, 0.86, 3.0)] {
                let o = pos2(r.left() + u * r.width(), r.top() + v * r.height());
                p.line_segment([o - vec2(s, 0.0), o + vec2(s, 0.0)], Stroke::new(1.0_f32, or));
                p.line_segment([o - vec2(0.0, s), o + vec2(0.0, s)], Stroke::new(1.0_f32, or));
            }
        }
        Theme::Sombre | Theme::Clair => {}
    }
}

/// Les accents, en pastilles rondes : la couleur, et son nom au survol.
fn accents_ui(ui: &mut egui::Ui, choisi: &mut Accent, clair: bool) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = espace::S;
        for accent in Accent::TOUS {
            let (rect, reponse) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
            let actif = *choisi == accent;
            reponse.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, actif, accent.nom()));
            let couleur = egui_de(accent.couleur(clair));
            let p = ui.painter();
            p.circle_filled(rect.center(), 11.0, couleur);
            if actif {
                p.circle_stroke(rect.center(), 14.5, Stroke::new(2.0_f32, couleur));
            } else if reponse.hovered() || reponse.has_focus() {
                p.circle_stroke(rect.center(), 14.5, Stroke::new(1.0_f32, theme::TEXT_DIM()));
            }
            if reponse.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(accent.nom()).clicked() {
                *choisi = accent;
            }
        }
        ui.add_space(espace::S);
        ui.label(Texte::Libelle.riche(ui, choisi.nom()));
    });
}

impl KiApp {
    pub(crate) fn onglet_apparence(&mut self, ui: &mut egui::Ui) {
        let a = &mut self.apparence;
        ui::section(ui, Icon::Palette, "Thème", Some("Un clic l'applique, dans toutes les fenêtres de ki-chat."), |ui| {
            if let Some(impose) = a.impose {
                ui::bandeau(
                    ui,
                    ui::Ton::Info,
                    &format!(
                        "Le thème {} est mis pour tout le monde en ce moment. \
                         Celui que tu choisis ici reviendra après.",
                        impose.nom()
                    ),
                );
                ui.add_space(espace::M);
            }
            // Quatre de front, ou deux par rang quand la page est étroite.
            let par_rang = if ui.available_width() >= 560.0 { 4 } else { 2 };
            let largeur = ((ui.available_width() - espace::L * (par_rang - 1) as f32) / par_rang as f32).floor();
            for rang in Theme::TOUS.chunks(par_rang) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = espace::L;
                    for t in rang {
                        if vignette(ui, *t, a.accent, a.theme == *t, largeur).clicked() {
                            a.theme = *t;
                        }
                    }
                });
                ui.add_space(espace::M);
            }
            ui.add_space(espace::S);
            ui::ligne(ui, "Couleur d'accent", |ui| {
                if a.theme.accent_au_choix() {
                    accents_ui(ui, &mut a.accent, a.theme == Theme::Clair);
                } else {
                    ui::precision(ui, "Ce thème a la sienne : l'or. La tienne revient avec Sombre et Clair.");
                }
            });
        });

        ui::section(ui, Icon::Sliders, "Mouvement", None, |ui| {
            ui::ligne(ui, "Animations", |ui| {
                ui::interrupteur(ui, &mut a.reduire, "Réduire les animations");
                let aide = if a.systeme_reduit {
                    "Windows le demande déjà (Accessibilité → Effets visuels) : ki-chat suit."
                } else {
                    "Plus de neige, d'étincelles ni de transitions. Ce qui bouge pour informer — qui parle, \
                     une attente — reste."
                };
                ui::precision(ui, aide);
            });
            if a.en_cours() == Theme::NouvelAn && !ki_ui::mouvement::reduit() {
                ui::ligne(ui, "Feu d'artifice", |ui| {
                    let voir = ui::Bouton::new("Le voir maintenant").icone(Icon::Play);
                    if voir.show(ui).clicked() {
                        let annee = match fetes::passage(fetes::maintenant()) {
                            Passage::Passe { annee, .. } => annee,
                            _ => chrono::Datelike::year(&(fetes::maintenant() + Duration::from_secs(180 * 86_400))),
                        };
                        a.decor.tirer(annee);
                    }
                    ui::precision(ui, "Il part tout seul à minuit, le 31 décembre, sans un bruit. Un clic le ferme.");
                });
            }
        });

        ui::section(ui, Icon::Screen, "Taille et place", None, |ui| {
            ui::ligne(ui, "Taille de l'interface", |ui| {
                let libelles: Vec<String> = crate::reglages::ECHELLES.iter().map(|e| format!("{e} %")).collect();
                let choix: Vec<(u32, &str)> =
                    crate::reglages::ECHELLES.iter().copied().zip(libelles.iter().map(String::as_str)).collect();
                ui::pastilles(ui, &mut self.reglages.echelle, &choix);
                ui::precision(
                    ui,
                    "Ctrl + et Ctrl − la changent aussi d'un cran, Ctrl 0 revient à 100 %. Sur un petit écran, \
                     les plus grandes tailles ne sont pas retenues : la fenêtre n'y tiendrait plus.",
                );
            });
            ui::ligne(ui, "Les réglages s'ouvrent", |ui| {
                ui::pastilles(ui, &mut self.reglages.en_page, &[(true, "en page"), (false, "dans une fenêtre")]);
                ui::precision(ui, "En page, à la place du chat ; dans une fenêtre, posés par-dessus.");
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[derive(Default)]
    struct EnMemoire(BTreeMap<String, String>);

    impl eframe::Storage for EnMemoire {
        fn get_string(&self, cle: &str) -> Option<String> {
            self.0.get(cle).cloned()
        }
        fn set_string(&mut self, cle: &str, valeur: String) {
            self.0.insert(cle.to_string(), valeur);
        }
        fn remove_string(&mut self, cle: &str) {
            self.0.remove(cle);
        }
        fn flush(&mut self) {}
    }

    fn lire(m: &EnMemoire) -> Apparence {
        Apparence::load(|cle, defaut| m.0.get(cle).cloned().unwrap_or_else(|| defaut.to_string()))
    }

    /// Une installation d'avant garde exactement son allure.
    #[test]
    fn sans_reglage_c_est_le_sombre_d_origine() {
        let a = lire(&EnMemoire::default());
        assert_eq!((a.theme, a.accent, a.reduire), (Theme::Sombre, Accent::Vert, false));
        assert_eq!(a.theme.palette(a.accent), ki_ui::theme::SOMBRE);
    }

    #[test]
    fn ce_qui_se_sauve_se_relit() {
        let mut a = lire(&EnMemoire::default());
        let mut origine = EnMemoire::default();
        a.save(&mut origine);
        a.theme = Theme::Clair;
        a.accent = Accent::Violet;
        a.reduire = true;
        a.feu_tire = 2027;
        let mut m = EnMemoire::default();
        a.save(&mut m);
        for (cle, valeur) in &m.0 {
            assert_ne!(Some(valeur), origine.0.get(cle), "« {cle} » n'a pas été changée par ce test");
        }
        let mut relu = EnMemoire::default();
        lire(&m).save(&mut relu);
        assert_eq!(relu.0, m.0);
    }

    /// Le thème du serveur passe devant sans toucher au choix personnel, qui
    /// revient dès qu'il est retiré. Une clé inconnue n'impose rien.
    #[test]
    fn le_theme_du_serveur_passe_devant_et_s_en_va() {
        let ctx = egui::Context::default();
        let mut a = lire(&EnMemoire::default());
        a.theme = Theme::Sombre;
        a.appliquer(&ctx, false, None);
        a.appliquer(&ctx, false, Some("noel"));
        assert_eq!((a.en_cours(), a.theme), (Theme::Noel, Theme::Sombre));
        assert_eq!(a.pose.map(|p| p.0), Some(Theme::Noel));
        let mut m = EnMemoire::default();
        a.save(&mut m);
        assert_eq!(m.0["theme"], "sombre", "seul le choix personnel se retient");
        for sans_effet in [Some("paques"), Some(""), None] {
            a.appliquer(&ctx, false, sans_effet);
            assert_eq!(a.en_cours(), Theme::Sombre, "{sans_effet:?}");
        }
    }
}
