//! Changer de thème à chaud. Un programme à part, et un seul test : le thème
//! posé vaut pour tout le programme.

use egui::Color32;
use ki_ui::jetons::en_egui;
use ki_ui::theme::{self, courantes, Accent, Theme};
use ki_ui::{egui, mouvement, style};

/// L'allure d'egui dans ce contexte, et le thème qu'il croit avoir.
fn allure(ctx: &egui::Context) -> (egui::Theme, egui::Visuals) {
    let mut vu = None;
    ctx.run_ui(egui::RawInput::default(), |ui| {
        vu = Some((ui.ctx().theme(), ui.ctx().global_style().visuals.clone()));
    })
    .drop_without_applying_deltas();
    vu.unwrap()
}

#[test]
fn un_theme_se_pose_partout_et_se_retire() {
    let ctx = egui::Context::default();
    style::installer(&ctx);
    let origine = allure(&ctx);

    for choisi in Theme::TOUS {
        let palette = choisi.palette(Accent::Violet);
        theme::poser(&ctx, &palette);
        assert_eq!(courantes::NOMMEES(), palette.nommees().map(|(n, c)| (n, en_egui(c))));
        assert_eq!(courantes::PSEUDOS(), palette.pseudos.map(en_egui));
        assert_eq!(courantes::SERIES(), palette.series().map(en_egui));
        assert_eq!(theme::fond_exigeant(), en_egui(palette.fond_exigeant()));
        assert_eq!(theme::est_clair(), palette.clair);
        // Les widgets d'egui et la barre de titre suivent.
        let (vu, visuals) = allure(&ctx);
        assert_eq!(vu == egui::Theme::Light, palette.clair);
        assert_eq!(visuals.dark_mode, !palette.clair);

        // Ce qui reste sombre le reste, menus compris, et tout revient après.
        theme::contexte_toujours_sombre(&ctx, || {
            assert_eq!(courantes::BG_RAISED(), en_egui(theme::SOMBRE.bg_raised));
            assert!(!theme::est_clair() && ctx.global_style().visuals.dark_mode);
            theme::contexte_toujours_sombre(&ctx, || assert!(!theme::est_clair()));
            assert!(!theme::est_clair(), "le plus petit des deux n'éteint pas l'autre");
        });
        assert_eq!(courantes::BG_RAISED(), en_egui(palette.bg_raised));
        assert_eq!(ctx.global_style().visuals.dark_mode, !palette.clair);
    }

    // En clair, un voile assombrit et une couleur vive fonce.
    theme::poser(&ctx, &Theme::Clair.palette(Accent::Vert));
    let jaune = Color32::from_rgb(0xff, 0xf2, 0x9a);
    assert_eq!(theme::voile(40), Color32::from_black_alpha(40));
    assert_ne!(theme::adapter(jaune), jaune);
    assert_eq!(theme::toujours_sombre(|| theme::adapter(jaune)), jaune);

    // Sans animation, les transitions arrivent tout de suite.
    mouvement::regler(&ctx, true);
    assert!(mouvement::reduit());
    assert_eq!(ctx.global_style().animation_time, 0.0);
    mouvement::regler(&ctx, false);
    assert!(ctx.global_style().animation_time > 0.0);

    // Revenu au sombre d'origine, il ne reste rien du voyage.
    theme::poser(&ctx, &Theme::default().palette(Accent::default()));
    assert_eq!(allure(&ctx), origine);
    assert_eq!(theme::voile(40), Color32::from_white_alpha(40));
}
