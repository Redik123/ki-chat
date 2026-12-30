//! La page « Ma voix » : ce qui la change, et la porte dans les jeux.
//!
//! L'égaliseur, le changeur, les jeux, sur le même câble. En mode Studio une
//! étape s'ajoute : la chaîne, bloc par bloc. De quoi s'enregistrer reste
//! sous le panneau, quelle que soit l'étape : on règle, on s'écoute.

use std::time::Duration;

use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};
use ki_ui::jetons::espace;
use ki_voice::changeur::PERSONNAGES;
use ki_voice::dynamique::COMPRESSION_AUCUNE;
use ki_voice::egaliseur::{self, Bande, PREREGLAGES_VOIX};
use ki_voice::VoiceStats;

use crate::theme::{self, ACCENT, INFO, SPEAK, TEXT, TEXT_DIM, TEXT_FAINT, WARN};
use crate::trajet::{self, coins_ronds, titre_explique, Brin, Etape};
use crate::ui;
use crate::{KiApp, VoiceSnapshot};

/// L'étape de la scène dont les réglages sont ouverts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum EtapeVoix {
    #[default]
    Egaliseur,
    Chaine,
    Changeur,
    Jeux,
}

impl KiApp {
    pub(crate) fn onglet_ma_voix(
        &mut self,
        ui: &mut egui::Ui,
        voice: &VoiceSnapshot,
        apply: &mut bool,
        restart: &mut bool,
    ) {
        ui.ctx().request_repaint_after(Duration::from_millis(33));
        if !self.audio.mode_studio && self.vocal.voix_etape == EtapeVoix::Chaine {
            self.vocal.voix_etape = EtapeVoix::Egaliseur;
        }
        self.choix_du_mode(ui);
        trajet::carte(ui, |ui| {
            self.scene_ma_voix(ui, voice);
            trajet::panneau(ui, |ui| {
                match self.vocal.voix_etape {
                    EtapeVoix::Egaliseur => {
                        titre_explique(
                            ui,
                            "Égaliseur",
                            "Ta voix telle qu'elle part, dans ki-chat comme dans les jeux. « Micro-casque » coupe sous \
                             la voix — le grondement, l'effet de proximité — sans toucher à son corps.",
                        );
                        self.corps_egaliseur(ui, true, apply);
                    }
                    EtapeVoix::Chaine => self.chaine_studio_ui(ui, voice, apply),
                    EtapeVoix::Changeur => self.changeur_ui(ui, apply),
                    EtapeVoix::Jeux => {
                        self.micro_jeux_ui(ui, voice, restart);
                        return;
                    }
                }
                ui.add_space(espace::XL);
                trajet::titre(ui, "T'écouter");
                self.essai_voix_ui(ui, voice.engine_up);
            });
        });
    }

    fn scene_ma_voix(&mut self, ui: &mut egui::Ui, voice: &VoiceSnapshot) {
        let stats = &voice.stats;
        let coupe = self.vocal.muted || self.vocal.sourd;
        let niveau = trajet::anime(
            ui,
            "niveau",
            if voice.engine_up && !coupe { (stats.mic_peak * 3.0).min(1.0) } else { 0.0 },
        );
        let bandes = self.audio.egaliseur_micro.clone();
        let nom_eq = PREREGLAGES_VOIX.iter().find(|(_, f)| f() == bandes).map_or("réglage personnel", |(nom, _)| *nom);
        let changeur = self.audio.changeur_actif;
        let nom_changeur = if !changeur {
            "éteint".to_string()
        } else if let Some(v) = self.voix_ia_effective() {
            format!("{} (IA)", v.nom)
        } else {
            crate::changeur_ui::personnage_de(&self.audio.changeur).map_or("réglage perso", |i| PERSONNAGES[i].0).into()
        };
        let (jeux, ton_jeux) = if !self.audio.micro_jeux {
            ("éteint", TEXT_DIM())
        } else if stats.micro_jeux_actif {
            ("ta voix y part", SPEAK())
        } else if voice.engine_up {
            ("en attente du câble", WARN())
        } else {
            ("vocal inactif", TEXT_DIM())
        };

        let etape = |cle, nom: &str, etat: String, ton, demi| Etape { cle, nom: nom.into(), etat, ton, demi };
        let mut etapes = vec![etape(EtapeVoix::Egaliseur, "Égaliseur", nom_eq.into(), TEXT_DIM(), 78.0)];
        if self.audio.mode_studio {
            let s = &self.audio.studio;
            let n = [
                self.audio.gate_threshold > 0.0,
                self.audio.agc,
                s.deesser.is_some(),
                self.audio.compression != COMPRESSION_AUCUNE,
                s.chaleur > 0.0,
            ]
            .into_iter()
            .filter(|on| *on)
            .count();
            let etat = format!("{n} bloc{} allumé{}", if n > 1 { "s" } else { "" }, if n > 1 { "s" } else { "" });
            etapes.push(etape(EtapeVoix::Chaine, "Chaîne studio", etat, TEXT_DIM(), 72.0));
        }
        etapes.push(etape(EtapeVoix::Changeur, "Changeur", nom_changeur, if changeur { SPEAK() } else { TEXT_DIM() }, 54.0));
        etapes.push(etape(EtapeVoix::Jeux, "Les jeux", jeux.into(), ton_jeux, 74.0));

        // Le dernier brin va aux jeux : il ne vit que si ta voix y part.
        let dernier = etapes.len() - 2;
        let brins: Vec<Brin> = (0..=dernier)
            .map(|i| Brin::vers_la_droite(i, INFO(), if i == dernier && !stats.micro_jeux_actif { 0.0 } else { niveau }))
            .collect();
        let mut choisie = self.vocal.voix_etape;
        let vers_les_jeux = self.audio.micro_jeux;
        trajet::scene(ui, &etapes, &mut choisie, &brins, |ui, cle, c, s| match cle {
            EtapeVoix::Egaliseur => dessiner_egaliseur(ui.painter(), c, s, &bandes),
            EtapeVoix::Chaine => dessiner_rack(ui.painter(), c, s, stats, voice.engine_up),
            EtapeVoix::Changeur => dessiner_masque(ui.painter(), c, s, changeur),
            EtapeVoix::Jeux => dessiner_manette(ui.painter(), c, s, vers_les_jeux),
        });
        self.vocal.voix_etape = choisie;
    }
}

// ---------------------------------------------------------------------
// Les dessins
// ---------------------------------------------------------------------

fn coin(r: f32) -> CornerRadius {
    CornerRadius::same(r.clamp(0.0, 255.0) as u8)
}

/// Cinq tirettes, à la hauteur de la vraie courbe.
fn dessiner_egaliseur(p: &egui::Painter, c: Pos2, s: f32, bandes: &[Bande]) {
    let boitier = Rect::from_center_size(c, Vec2::new(156.0, 112.0) * s);
    p.rect(boitier, coin(14.0 * s), theme::BG_ACTIVE(), Stroke::new(1.0_f32, theme::BORDER_STRONG()), StrokeKind::Inside);
    for (i, f) in [90.0, 300.0, 1_000.0, 3_500.0, 10_000.0].into_iter().enumerate() {
        let x = boitier.left() + (26.0 + 26.0 * i as f32) * s;
        let (haut, bas) = (boitier.top() + 18.0 * s, boitier.bottom() - 18.0 * s);
        p.line_segment([Pos2::new(x, haut), Pos2::new(x, bas)], Stroke::new(4.0 * s, theme::BG_DEEP()));
        let db = egaliseur::reponse_db(bandes, f).clamp(-12.0, 12.0);
        let milieu = (haut + bas) * 0.5;
        let y = milieu - db / 12.0 * (bas - haut) * 0.5;
        if db.abs() > 0.5 {
            p.line_segment([Pos2::new(x, milieu), Pos2::new(x, y)], Stroke::new(4.0 * s, ACCENT()));
        }
        let bouton = Rect::from_center_size(Pos2::new(x, y), Vec2::new(18.0, 10.0) * s);
        p.rect_filled(bouton, coin(3.0 * s), if db.abs() > 0.5 { TEXT() } else { TEXT_DIM() });
    }
}

/// Trois appareils empilés — porte, de-esser, compresseur — et leurs vraies
/// aiguilles.
fn dessiner_rack(p: &egui::Painter, c: Pos2, s: f32, stats: &VoiceStats, actif: bool) {
    let part = |db: f32, max: f32| if actif { (-db.min(0.0) / max).min(1.0) } else { 0.0 };
    let aiguilles = [
        (if actif && stats.porte_ouverte { stats.porte_gain.clamp(0.0, 1.0) } else { 0.0 }, SPEAK()),
        (part(stats.reduction_deesser_db, 20.0), WARN()),
        (part(stats.reduction_compresseur_db, 24.0), ACCENT()),
    ];
    for (i, (v, couleur)) in aiguilles.into_iter().enumerate() {
        let boite = Rect::from_center_size(c + Vec2::new(0.0, (i as f32 - 1.0) * 38.0) * s, Vec2::new(144.0, 34.0) * s);
        p.rect(boite, coin(6.0 * s), theme::BG_ACTIVE(), Stroke::new(1.0_f32, theme::BORDER_STRONG()), StrokeKind::Inside);
        let bouton = boite.left_center() + Vec2::new(20.0 * s, 0.0);
        p.circle_filled(bouton, 9.0 * s, theme::BG_DEEP());
        p.circle_filled(bouton, 7.0 * s, theme::BORDER_STRONG());
        p.line_segment([bouton, bouton + Vec2::new(0.0, -6.0 * s)], Stroke::new(1.5 * s, TEXT_DIM()));
        for k in 0..8 {
            let voyant = Rect::from_center_size(
                boite.left_center() + Vec2::new((46.0 + 11.5 * k as f32) * s, 0.0),
                Vec2::new(8.0, 12.0) * s,
            );
            let allume = v * 8.0 > k as f32 + 0.5;
            p.rect_filled(voyant, coin(2.0 * s), if allume { couleur } else { theme::BG_DEEP() });
        }
    }
}

/// Deux masques de théâtre : allumé, celui de devant prend vie.
fn dessiner_masque(p: &egui::Painter, c: Pos2, s: f32, allume: bool) {
    let masque = |centre: Pos2, penche: f32, fond: Color32, trait_: Color32, sourire: f32| {
        let rot = egui::emath::Rot2::from_angle(penche);
        let pt = |x: f32, y: f32| centre + rot * (Vec2::new(x, y) * s);
        // Large en haut, le menton étroit.
        let bord = [pt(-34.0, -40.0), pt(34.0, -40.0), pt(34.0, 4.0), pt(14.0, 42.0), pt(-14.0, 42.0), pt(-34.0, 4.0)];
        p.add(Shape::convex_polygon(coins_ronds(&bord, 13.0 * s), fond, Stroke::new(1.5_f32, trait_)));
        for x in [-15.0f32, 15.0] {
            let oeil: Vec<Pos2> = (0..20)
                .map(|i| {
                    let a = i as f32 / 20.0 * std::f32::consts::TAU;
                    pt(x + 8.5 * a.cos(), -14.0 + 5.0 * a.sin())
                })
                .collect();
            p.add(Shape::convex_polygon(oeil, theme::BG_DEEP(), Stroke::NONE));
        }
        let bouche: Vec<Pos2> = (0..=16)
            .map(|i| {
                let t = i as f32 / 8.0 - 1.0;
                pt(16.0 * t, 14.0 + sourire * (1.0 - t * t))
            })
            .collect();
        p.add(Shape::line(bouche, Stroke::new(4.0 * s, theme::BG_DEEP())));
    };
    masque(c + Vec2::new(20.0, 8.0) * s, 0.22, theme::BG_HOVER(), theme::BORDER_STRONG(), -8.0);
    let (fond, trait_) = if allume {
        ui::glow(p, c, 84.0 * s, theme::alpha(ACCENT(), 60));
        (ACCENT(), theme::alpha(Color32::WHITE, 60))
    } else {
        (theme::BG_ACTIVE(), theme::BORDER_STRONG())
    };
    masque(c + Vec2::new(-14.0, -6.0) * s, -0.14, fond, trait_, 10.0);
}

/// Une manette : ses voyants s'allument quand ta voix part aux jeux.
fn dessiner_manette(p: &egui::Painter, c: Pos2, s: f32, allumee: bool) {
    let pt = |x: f32, y: f32| c + Vec2::new(x, y) * s;
    if allumee {
        ui::glow(p, c, 92.0 * s, theme::alpha(ACCENT(), 34));
    }
    // Les deux poignées, puis le corps qui les couvre.
    for cote in [-1.0f32, 1.0] {
        let poignee = [pt(cote * 74.0, -18.0), pt(cote * 82.0, 40.0), pt(cote * 56.0, 48.0), pt(cote * 26.0, 14.0), pt(cote * 36.0, -28.0)];
        p.add(Shape::convex_polygon(coins_ronds(&poignee, 11.0 * s), theme::BG_ACTIVE(), Stroke::NONE));
    }
    let corps = Rect::from_center_size(pt(0.0, -8.0), Vec2::new(136.0, 58.0) * s);
    p.rect_filled(corps, coin(27.0 * s), theme::BG_ACTIVE());
    // La croix, les quatre boutons, les deux sticks.
    let croix = pt(-42.0, -14.0);
    for t in [Vec2::new(24.0, 8.0), Vec2::new(8.0, 24.0)] {
        p.rect_filled(Rect::from_center_size(croix, t * s), coin(2.0 * s), theme::BG_DEEP());
    }
    let boutons = pt(42.0, -14.0);
    for (i, d) in [Vec2::new(0.0, -10.0), Vec2::new(10.0, 0.0), Vec2::new(0.0, 10.0), Vec2::new(-10.0, 0.0)].into_iter().enumerate() {
        let couleur = match (allumee, i) {
            (true, 2) => ACCENT(),
            (true, _) => TEXT_DIM(),
            _ => theme::BG_DEEP(),
        };
        p.circle_filled(boutons + d * s, 4.5 * s, couleur);
    }
    for x in [-20.0, 20.0] {
        p.circle_filled(pt(x, 8.0), 11.0 * s, theme::BG_DEEP());
        p.circle_filled(pt(x, 7.0), 8.0 * s, theme::BORDER_STRONG());
    }
    let voyant = Rect::from_center_size(pt(0.0, -24.0), Vec2::new(22.0, 4.0) * s);
    p.rect_filled(voyant, coin(2.0 * s), if allumee { ACCENT() } else { TEXT_FAINT() });
}
