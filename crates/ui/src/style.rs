//! L'allure des applis ki-* : polices, palette, tailles de texte,
//! espacements, thème en cours, appliqués au contexte egui en un appel —
//! `ki_ui::style::installer(ctx)` à la création de la fenêtre.

use std::sync::Arc;

use crate::jetons::{espace, marge, ombre, police, rayon, texte};
use egui::{
    style::{HandleShape, Selection},
    CornerRadius, FontFamily, FontId, Stroke, TextStyle, Vec2,
};

use crate::jetons::couleur::*;

// ---------------------------------------------------------------------
// Installation
// ---------------------------------------------------------------------

/// Applique polices, couleurs et espacements au contexte egui.
pub fn installer(ctx: &egui::Context) {
    install_fonts(ctx);

    let mut style = (*ctx.global_style()).clone();
    style.visuals = allure();
    style.text_styles = text_styles();

    let s = &mut style.spacing;
    s.item_spacing = Vec2::new(espace::M, espace::S);
    // Pas d'élastique au bord des listes (activé par défaut depuis egui 0.37) :
    // le fil virtualisé raisonne sur un décalage qui reste dans ses bornes.
    s.scroll.kinetic.rubber_band = false;
    s.button_padding = Vec2::new(espace::L, espace::S);
    s.window_margin = marge::egale(espace::XL);
    s.menu_margin = marge::egale(espace::M);
    s.interact_size = Vec2::new(40.0, 26.0);
    s.slider_width = 170.0;
    s.slider_rail_height = 6.0;
    s.combo_width = 150.0;
    s.icon_width = 18.0;
    s.icon_width_inner = 11.0;
    s.menu_spacing = 4.0;
    s.tooltip_width = 320.0;
    s.scroll.bar_width = 9.0;
    s.scroll.floating = true;
    s.scroll.floating_width = 5.0;
    s.scroll.floating_allocated_width = 0.0;
    s.scroll.dormant_handle_opacity = 0.0;
    s.scroll.active_handle_opacity = 0.5;
    s.scroll.interact_handle_opacity = 0.85;

    style.interaction.tooltip_delay = 0.35;
    style.interaction.selectable_labels = true;
    style.animation_time = duree_des_transitions();

    // Depuis egui 0.34, Ctrl+Q ferme l'application. Pas ici : c'est une
    // touche qu'on frôle en écrivant, et ki-chat se quitte par sa croix ou
    // par le menu de son icône. (Sous macOS, le menu natif garde Cmd+Q.)
    ctx.options_mut(|o| o.quit_shortcuts.clear());

    // C'est `crate::theme` qui commande, pas Windows. Or egui suit par
    // défaut le thème du système, et `set_style` ne règle que le thème
    // courant — chez qui a Windows en clair, les widgets passaient en clair
    // pendant que les tuiles, les tableaux et les graphiques gardaient leurs
    // couleurs sombres : du texte blanc sur du blanc. On impose donc le
    // nôtre, et l'on remplit les deux cases pour ne dépendre d'aucun ordre.
    ctx.set_theme(preference());
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
}

/// Remet l'allure d'egui d'accord avec le thème et le réglage des animations
/// du moment, sans toucher au reste du style (la taille du texte de la
/// barre, les espacements). [`crate::theme::poser`] s'en charge.
pub fn rafraichir(ctx: &egui::Context) {
    ctx.set_theme(preference());
    ctx.all_styles_mut(|style| {
        style.visuals = allure();
        style.animation_time = duree_des_transitions();
    });
}

/// Clair ou sombre, pour egui : il en déduit la barre de titre de chacune
/// des fenêtres.
fn preference() -> egui::ThemePreference {
    if crate::theme::est_clair() {
        egui::ThemePreference::Light
    } else {
        egui::ThemePreference::Dark
    }
}

/// egui 0.35 a doublé la durée de ses animations (0,2 s) : on garde la
/// vivacité d'avant. Sans animation, on arrive tout de suite.
fn duree_des_transitions() -> f32 {
    if crate::mouvement::reduit() {
        0.0
    } else {
        0.1
    }
}

/// Ajoute Hack à la famille proportionnelle.
///
/// Par défaut egui n'y met que Ubuntu-Light + les deux polices emoji : les
/// symboles géométriques (`●`, `↑`, `↓`…) n'y existent pas et s'affichaient
/// donc en carrés « tofu ». Hack les couvre — filet de sécurité pour tout
/// caractère un peu exotique qui traverserait l'interface.
/// Ubuntu Medium, de la famille d'Ubuntu Light qu'egui embarque, sous la
/// même licence (UFL 1.0, `polices/UFL.txt`) : 340 Ko pour des chiffres et
/// des titres qui pèsent.
const UBUNTU_MEDIUM: &[u8] = include_bytes!("../polices/Ubuntu-Medium.ttf");

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
        family.push("Hack".to_owned());
    }
    // La famille moyenne : Ubuntu Medium, puis tout le corps pour ce
    // qu'elle n'a pas (symboles, emoji).
    fonts.font_data.insert("Ubuntu-Medium".to_owned(), Arc::new(egui::FontData::from_static(UBUNTU_MEDIUM)));
    let mut moyenne = vec!["Ubuntu-Medium".to_owned()];
    moyenne.extend(fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(FontFamily::Name(police::MOYENNE.into()), moyenne);
    // Les emoji en couleur : la police emoji du système, dans sa famille.
    crate::emoji::installer(&mut fonts);
    ctx.set_fonts(fonts);
}

fn text_styles() -> std::collections::BTreeMap<TextStyle, FontId> {
    use FontFamily::{Monospace, Proportional};
    [
        (TextStyle::Heading, FontId::new(texte::GRAND, Proportional)),
        (TextStyle::Body, FontId::new(texte::CORPS, Proportional)),
        (TextStyle::Button, FontId::new(texte::CORPS, Proportional)),
        (TextStyle::Small, FontId::new(texte::PETIT, Proportional)),
        (TextStyle::Monospace, FontId::new(texte::COURANT, Monospace)),
    ]
    .into()
}

/// Les couleurs d'egui dans le thème en cours.
pub fn allure() -> egui::Visuals {
    let mut v = if crate::theme::est_clair() { egui::Visuals::light() } else { egui::Visuals::dark() };

    v.panel_fill = BG_BASE();
    v.window_fill = BG_RAISED();
    v.extreme_bg_color = BG_DEEP();
    v.text_edit_bg_color = Some(BG_DEEP());
    v.faint_bg_color = BG_GHOST();
    v.code_bg_color = BG_DEEP();

    v.window_stroke = Stroke::new(1.0_f32, BORDER());
    v.window_corner_radius = CornerRadius::same(rayon::XL);
    v.menu_corner_radius = CornerRadius::same(rayon::XL);
    v.window_shadow = ombre::LEVEE();
    v.popup_shadow = ombre::MENU();

    // Sert au surlignage du texte, au remplissage des curseurs, et au
    // contour du champ de saisie qui a le focus — d'où l'accent.
    // La ligne choisie d'une liste s'écrit en accent sur ce fond-là : plus
    // léger hors du sombre d'origine, elle s'y lit mieux.
    let d_origine = BG_BASE() == crate::jetons::en_egui(crate::theme::SOMBRE.bg_base);
    v.selection = Selection {
        bg_fill: translucide(ACCENT(), if d_origine { 105 } else { 62 }),
        stroke: Stroke::new(1.0_f32, ACCENT()),
    };
    v.hyperlink_color = INFO();
    v.error_fg_color = DANGER();
    v.warn_fg_color = WARN();
    v.weak_text_color = Some(TEXT_FAINT());
    v.slider_trailing_fill = true;
    v.handle_shape = HandleShape::Circle;
    v.striped = false;

    // Deux fonds distincts, et c'est important :
    //   `bg_fill`      → creux imposés (rail de curseur, case à cocher) ;
    //   `weak_bg_fill` → surfaces optionnelles (boutons, listes déroulantes).
    // Les confondre rendait le rail des curseurs invisible sur la fenêtre.
    let radius = CornerRadius::same(rayon::M);

    // Texte et traits « non interactifs » : labels, séparateurs.
    let w = &mut v.widgets.noninteractive;
    w.bg_fill = BG_DEEP();
    w.weak_bg_fill = BG_BASE();
    w.bg_stroke = Stroke::new(1.0_f32, BORDER_SOFT());
    w.fg_stroke = Stroke::new(1.0_f32, TEXT());
    w.corner_radius = radius;
    w.expansion = 0.0;

    // Boutons, combos, champs au repos.
    let w = &mut v.widgets.inactive;
    w.bg_fill = crate::theme::creux();
    w.weak_bg_fill = BG_RAISED();
    w.bg_stroke = Stroke::new(1.0_f32, BORDER());
    w.fg_stroke = Stroke::new(1.6_f32, TEXT_DIM());
    w.corner_radius = radius;
    w.expansion = 0.0;

    let w = &mut v.widgets.hovered;
    w.bg_fill = BG_ACTIVE();
    w.weak_bg_fill = BG_HOVER();
    w.bg_stroke = Stroke::new(1.0_f32, melanger(BORDER(), ACCENT(), 0.35));
    w.fg_stroke = Stroke::new(1.8_f32, TEXT());
    w.corner_radius = radius;
    w.expansion = 1.0;

    let w = &mut v.widgets.active;
    w.bg_fill = BG_ACTIVE();
    w.weak_bg_fill = BG_ACTIVE();
    w.bg_stroke = Stroke::new(1.0_f32, ACCENT());
    w.fg_stroke = Stroke::new(1.8_f32, TEXT());
    w.corner_radius = radius;
    w.expansion = 0.0;

    let w = &mut v.widgets.open;
    w.bg_fill = BG_DEEP();
    w.weak_bg_fill = BG_HOVER();
    w.bg_stroke = Stroke::new(1.0_f32, BORDER());
    w.fg_stroke = Stroke::new(1.0_f32, TEXT());
    w.corner_radius = radius;

    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Le thème du système ne commande pas : un contexte qui se croit en
    /// clair prend quand même nos couleurs, les widgets comme le reste.
    #[test]
    fn pas_d_elastique_au_bord_des_listes() {
        // Avec l'élastique d'egui, un décalage imposé au-delà du fond de l'image
        // d'avant est ramené en arrière : « aller en bas » du fil ne tient plus.
        let ctx = egui::Context::default();
        installer(&ctx);
        assert!(!ctx.global_style().spacing.scroll.kinetic.rubber_band);
    }

    #[test]
    fn le_theme_sombre_s_impose_meme_a_un_systeme_en_clair() {
        let ctx = egui::Context::default();
        ctx.set_theme(egui::ThemePreference::Light);
        installer(&ctx);
        let entree = egui::RawInput { system_theme: Some(egui::Theme::Light), ..Default::default() };
        ctx.run_ui(entree, |ui| {
            let ctx = ui.ctx();
            assert_eq!(ctx.theme(), egui::Theme::Dark);
            assert_eq!(ctx.global_style().visuals.window_fill, BG_RAISED());
            assert!(ctx.global_style().visuals.dark_mode);
        }).drop_without_applying_deltas();
        // Et même la case « clair » porte nos couleurs, au cas où.
        assert_eq!(ctx.style_of(egui::Theme::Light).visuals.window_fill, BG_RAISED());
    }
}
