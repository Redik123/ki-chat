//! Changer de thème à chaud. Un programme à part, et un seul test : le thème
//! posé vaut pour tout le programme.

use egui::Color32;
use ki_ui::jetons::{couleur, en_egui};
use ki_ui::theme::{self, courantes, Accent, Theme};
use ki_ui::{egui, mouvement, style};
use ki_ui_base::Couleur;

/// L'allure d'egui dans ce contexte, et le thème qu'il croit avoir.
fn allure(ctx: &egui::Context) -> (egui::Theme, egui::Visuals) {
    let mut vu = None;
    ctx.run_ui(egui::RawInput::default(), |ui| {
        vu = Some((ui.ctx().theme(), ui.ctx().global_style().visuals.clone()));
    })
    .drop_without_applying_deltas();
    vu.unwrap()
}

/// Ce que les écrans calculent à partir du thème : la ligne choisie d'une
/// liste, l'insigne d'un serveur, une couleur venue d'ailleurs.
fn les_teintes_calculees_se_lisent(choisi: Theme, visuals: &egui::Visuals) {
    let base = |c: Color32| Couleur::rgb(c.r(), c.g(), c.b());
    let contraste = |encre: Color32, fond: Color32| base(encre).contraste(base(fond));
    if choisi != Theme::Sombre {
        let choisie = courantes::BG_RAISED().blend(visuals.selection.bg_fill);
        let c = contraste(visuals.selection.stroke.color, choisie);
        assert!(c >= 4.4, "{choisi:?} : la ligne choisie à {c:.2}");
    }
    for graine in ["a", "b", "salon", "127.0.0.1", "Chez nous", "zz"] {
        let encre = couleur::d_insigne(graine);
        let c = contraste(encre, couleur::melanger(courantes::BG_RAISED(), encre, 0.20));
        assert!(c >= 3.0, "{choisi:?} : l'insigne « {graine} » à {c:.2}");
    }
    for vive in [0xfff29a, 0x4ae8c5, 0xffffff, 0xb489c4, 0x59a9b6, 0xeeb5e8] {
        let encre = theme::adapter(Color32::from_rgb((vive >> 16) as u8, (vive >> 8) as u8, vive as u8));
        for fond in [courantes::BG_BASE(), courantes::BG_RAISED(), courantes::BG_SIDE()] {
            let c = contraste(encre, fond);
            assert!(c >= 4.4, "{choisi:?} : {vive:06x} à {c:.2}");
        }
    }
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
        les_teintes_calculees_se_lisent(choisi, &visuals);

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
