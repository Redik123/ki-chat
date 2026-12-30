//! Pour les bancs d'images (la vitrine, `banc_cartes`, `banc_jeux`…) : le thème
//! où les photographier, et une fenêtre qui ne gêne personne.

/// Pose le thème que dit `BANC_THEME` : `clair`, `noel`, `nouvel-an`, avec un
/// accent au choix (`clair/violet`). Sans lui, le sombre.
pub fn poser_le_theme(ctx: &egui::Context) {
    if let Ok(voulu) = std::env::var("BANC_THEME") {
        let (theme, accent) = voulu.split_once('/').unwrap_or((&voulu, ""));
        let palette = crate::theme::Theme::depuis(theme).palette(crate::theme::Accent::depuis(accent));
        crate::theme::poser(ctx, &palette);
    }
}

/// Une fenêtre qui se photographie toute seule : loin des écrans, sans prendre
/// le clavier.
pub fn hors_ecran(fenetre: egui::ViewportBuilder) -> egui::ViewportBuilder {
    fenetre.with_position([-12000.0, -12000.0]).with_taskbar(false).with_active(false)
}
