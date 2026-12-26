//! La page Casque : le trajet du son.
//!
//! Les voix, la carte son, le casque, dessinés et reliés par un câble où
//! passe le vrai signal — les voix vers la droite, ton micro vers la gauche.
//! On clique sur un objet, ses réglages s'ouvrent dessous, un seul à la
//! fois : un appareil de plus est un dessin de plus, pas une page plus
//! longue.
//!
//! C'est la page pilote d'un nouveau dessin des réglages : ses briques
//! ([`reglette`], [`bascule`], [`en_colonnes`]) restent ici tant qu'aucune
//! autre page ne s'en sert.

use std::ops::RangeInclusive;

use eframe::egui::{self, Align2, Color32, CornerRadius, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Vec2};
use ki_ui::jetons::{espace, marge, rayon, texte};
use ki_ui::typo::Texte;
use ki_voice::g8::{self, Effet, EtatG8, Prise, G8};
use ki_voice::materiel::{scinder_nom, EtatMateriel, Materiel, Ordre};

use crate::icons::{self, Icon};
use crate::theme::{self, ACCENT, DANGER, INFO, SPEAK, TEXT, TEXT_DIM, TEXT_FAINT, WARN};
use crate::ui::{self, Ton};
use crate::{KiApp, VoiceSnapshot};

/// L'objet de la scène dont les réglages sont ouverts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum Objet {
    Voix,
    G8,
    #[default]
    Casque,
}

/// La hauteur de la scène, et la place des dessins dedans.
const SCENE: f32 = 236.0;
const DESSINS: f32 = 158.0;
/// En dessous, les deux colonnes d'un panneau s'empilent.
const DEUX_COLONNES: f32 = 540.0;
/// Le nom que Windows donne à la carte.
const NOM_G8: &str = "Sound Blaster G8";
/// Au-delà, la réduction de bruit de la carte prend de la voix avec.
const BRUIT_FORT: f32 = 0.8;

/// Les égaliseurs de la G8 : ceux que le logiciel de Creative vend sous ces
/// noms, relevés sur la carte.
const PREREGLAGES_G8: [(&str, [f32; 10]); 5] = [
    ("Plat", [0.0; 10]),
    ("Valorant", [0.0, -3.0, 4.0, 3.0, 0.0, 0.0, 0.0, -2.0, 3.0, 0.0]),
    ("Plus de basses", [3.0, 5.0, 3.0, -1.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Moins de basses", [-3.0, -5.0, -5.0, -1.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Plus d'aigus", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0, 4.0, 4.0]),
];

/// Ce que la scène montre d'un objet : lequel, son nom, son état en deux mots.
struct Etiquette {
    objet: Objet,
    nom: String,
    etat: String,
    ton: Color32,
}

impl KiApp {
    /// La page Casque. `apply` : un réglage du moteur a changé ; `restart` :
    /// il faut relancer le moteur.
    pub(crate) fn onglet_casque(
        &mut self,
        ui: &mut egui::Ui,
        voice: &VoiceSnapshot,
        apply: &mut bool,
        restart: &mut bool,
    ) {
        let etat = self.materiel_de_la_page(ui, voice);
        G8::globale().tenir_eveillee();
        let carte = G8::globale().etat();
        if !carte.presente && self.vocal.casque_objet == Objet::G8 {
            self.vocal.casque_objet = Objet::Casque;
        }
        egui::Frame::NONE
            .fill(theme::BG_RAISED)
            .stroke(Stroke::new(1.0_f32, theme::BORDER_SOFT))
            .corner_radius(CornerRadius::same(rayon::XL))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.scene(ui, voice, &etat, &carte);
                egui::Frame::NONE.inner_margin(marge::egale(espace::XL)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    match self.vocal.casque_objet {
                        Objet::Voix => self.panneau_voix(ui, voice, apply),
                        Objet::G8 => self.panneau_g8(ui, &etat, &carte),
                        Objet::Casque => self.panneau_casque(ui, voice, &etat, apply, restart),
                    }
                });
            });
        ui.add_space(espace::L);
    }

    // --- La scène ------------------------------------------------------

    fn scene(&mut self, ui: &mut egui::Ui, voice: &VoiceSnapshot, etat: &EtatMateriel, carte: &EtatG8) {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), SCENE), Sense::hover());
        if !ui.is_rect_visible(rect) {
            return;
        }
        let coins = CornerRadius { nw: rayon::XL, ne: rayon::XL, sw: 0, se: 0 };
        ui.painter().rect_filled(rect, coins, theme::BG_DEEP);

        let coupe = self.vocal.muted || self.vocal.sourd;
        let gens = self.gens_du_vocal();
        // Quelqu'un parle : le câble vit, si bas soit-il.
        let plancher = if gens.iter().any(|t| t.parle) && !self.vocal.sourd { 0.35 } else { 0.0 };
        let voix = ui.ctx().animate_value_with_time(
            ui.scope_id().with("niveau-voix"),
            (voice.levels.values().fold(0f32, |m, &l| m.max(l)) * 3.0).clamp(plancher, 1.0),
            0.12,
        );
        let micro = ui.ctx().animate_value_with_time(
            ui.scope_id().with("niveau-micro"),
            if coupe || !voice.engine_up { 0.0 } else { (voice.stats.mic_peak * 3.0).min(1.0) },
            0.12,
        );

        let etiquettes = self.etiquettes(voice, etat, carte, gens.len(), coupe);
        let pas = rect.width() / etiquettes.len() as f32;
        let echelle = (pas / 235.0).clamp(0.5, 1.0);
        let axe = rect.top() + espace::M + DESSINS * 0.5;
        let centre = |i: usize| Pos2::new(rect.left() + pas * (i as f32 + 0.5), axe);

        // Les clics d'abord : le survol éclaire l'objet qu'on va dessiner.
        let mut survol = None;
        for (i, e) in etiquettes.iter().enumerate() {
            let zone = Rect::from_min_size(Pos2::new(rect.left() + pas * i as f32, rect.top()), Vec2::new(pas, SCENE));
            let r = ui.interact(zone, ui.scope_id().with(("objet", e.objet)), Sense::click());
            r.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, true, self.vocal.casque_objet == e.objet, e.nom.as_str())
            });
            if r.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                survol = Some(e.objet);
            }
            if r.has_focus() {
                ui.painter().rect_stroke(
                    zone.shrink(espace::XS),
                    CornerRadius::same(rayon::L),
                    Stroke::new(1.5_f32, theme::alpha(ACCENT, 160)),
                    StrokeKind::Inside,
                );
            }
            if r.clicked() {
                self.vocal.casque_objet = e.objet;
            }
        }
        let choisi = self.vocal.casque_objet;

        // Le câble passe derrière les objets.
        let temps = ui.input(|i| i.time) as f32;
        let demi = |o: Objet| match o {
            Objet::Voix => 62.0 * echelle,
            Objet::G8 => 88.0 * echelle,
            Objet::Casque => 74.0 * echelle,
        };
        for i in 1..etiquettes.len() {
            let a = centre(i - 1) + Vec2::new(demi(etiquettes[i - 1].objet), 14.0 * echelle);
            let b = centre(i) + Vec2::new(-demi(etiquettes[i].objet), 14.0 * echelle);
            let decalage = i as f32 * 0.37;
            cable(ui.painter(), a, b, 0.0, ACCENT, voix, temps * 0.55 + decalage);
            cable(ui.painter(), b, a, 9.0 * echelle, INFO, micro, temps * 0.55 + decalage);
        }

        for (i, e) in etiquettes.iter().enumerate() {
            let c = centre(i);
            if e.objet == choisi {
                ui::glow(ui.painter(), c, 118.0 * echelle, theme::alpha(ACCENT, 16));
            }
            match e.objet {
                Objet::Voix => dessiner_voix(ui.painter(), c, echelle, &gens),
                Objet::G8 => self.dessiner_g8(ui, c, echelle, etat, carte),
                Objet::Casque => {
                    let taille = Vec2::new(196.0, 156.0) * echelle;
                    dessiner_casque(
                        ui.painter(),
                        Rect::from_center_size(c, taille),
                        voix,
                        micro,
                        voice.stats.micro_sature,
                        coupe,
                    );
                }
            }
            // Le nom, et l'état dessous.
            let allume = e.objet == choisi || survol == Some(e.objet);
            let y = rect.top() + espace::M + DESSINS + espace::XS;
            let place = pas - espace::L;
            let nom = une_ligne(ui, &e.nom, Texte::TitreSection.police(ui.ctx()), place);
            let bas = une_ligne(ui, &e.etat, Texte::Aide.police(ui.ctx()), place);
            let p = ui.painter();
            let x = |g: &egui::Galley| c.x - g.size().x * 0.5;
            p.galley_with_override_text_color(Pos2::new(x(&nom), y), nom.clone(), if allume { TEXT } else { TEXT_DIM });
            p.galley_with_override_text_color(Pos2::new(x(&bas), y + 21.0), bas.clone(), e.ton);
        }

        // L'encoche : le panneau du dessous pointe l'objet dont il parle.
        if let Some(i) = etiquettes.iter().position(|e| e.objet == choisi) {
            let x = ui.ctx().animate_value_with_time(ui.scope_id().with("encoche"), centre(i).x - rect.left(), 0.16) + rect.left();
            let (bas, l, h) = (rect.bottom() + 1.0, 13.0, 11.0);
            ui.painter().add(Shape::convex_polygon(
                vec![Pos2::new(x - l, bas), Pos2::new(x, bas - h), Pos2::new(x + l, bas)],
                theme::BG_RAISED,
                Stroke::NONE,
            ));
        }
    }

    /// Les gens du salon vocal où l'on est, soi et le bot musique à part.
    fn gens_du_vocal(&self) -> Vec<Tete> {
        let Some(salon) = self.session.voice_channel else { return Vec::new() };
        self.session
            .members
            .iter()
            .filter(|m| m.voice == Some(salon) && Some(m.user_id) != self.session.my_id && m.user_id != ki_protocol::MUSIQUE_ID)
            .map(|m| Tete { nom: m.username.clone(), parle: m.speaking, photo: self.avatar_of(m.user_id).cloned() })
            .collect()
    }

    fn etiquettes(
        &self,
        voice: &VoiceSnapshot,
        etat: &EtatMateriel,
        carte: &EtatG8,
        n: usize,
        coupe: bool,
    ) -> Vec<Etiquette> {
        let mut v = vec![Etiquette {
            objet: Objet::Voix,
            nom: "Les voix".into(),
            etat: match n {
                0 if self.session.voice_channel.is_some() => "tu es seul en vocal".into(),
                0 => "pas en vocal".into(),
                1 => "1 personne avec toi".into(),
                n => format!("{n} personnes avec toi"),
            },
            ton: TEXT_DIM,
        }];
        if carte.presente {
            let effets = [g8::SURROUND, g8::CRYSTALIZER, g8::BASSES, g8::VOLUME_AUTO, g8::DIALOGUES]
                .iter()
                .filter(|e| carte.allume(e.marche))
                .count()
                + carte.allume(g8::EGALISEUR) as usize;
            let (etat, ton) = if carte.redemarre {
                ("redémarre…".into(), WARN)
            } else if carte.direct == Some(true) {
                ("son direct, sans effet".into(), TEXT_DIM)
            } else {
                match effets {
                    0 => ("aucun effet".into(), TEXT_DIM),
                    1 => ("1 effet allumé".into(), TEXT_DIM),
                    n => (format!("{n} effets allumés"), TEXT_DIM),
                }
            };
            v.push(Etiquette { objet: Objet::G8, nom: NOM_G8.into(), etat, ton });
        }
        let nom = if self.audio.casque_nom.trim().is_empty() { "Mon casque" } else { self.audio.casque_nom.trim() };
        let (etat, ton) = if !voice.engine_up {
            match etat.sortie.as_ref().filter(|_| etat.disponible) {
                Some(s) => (format!("volume {:.0} %", s.scalaire * 100.0), TEXT_DIM),
                None => ("vocal inactif".into(), TEXT_DIM),
            }
        } else if coupe {
            ("micro coupé".into(), WARN)
        } else if voice.stats.micro_sature {
            ("ton micro sature".into(), DANGER)
        } else if voice.stats.mic_peak > 0.02 {
            ("tu parles".into(), SPEAK)
        } else {
            ("prêt".into(), TEXT_DIM)
        };
        v.push(Etiquette { objet: Objet::Casque, nom: nom.into(), etat, ton });
        v
    }

    /// La G8 : son boîtier, ses deux molettes, ses voyants. La grande molette
    /// est la vraie — on la tourne, le volume de Windows suit.
    fn dessiner_g8(&self, ui: &mut egui::Ui, c: Pos2, s: f32, etat: &EtatMateriel, carte: &EtatG8) {
        let volume = etat.sortie.as_ref().filter(|_| etat.disponible && passe_par_g8(&etat.sortie_nom));
        let molette = c + Vec2::new(30.0, -22.0) * s;
        let r = 31.0 * s;

        let mut tournee = false;
        if let Some(v) = volume {
            let rep = ui
                .interact(Rect::from_center_size(molette, Vec2::splat(r * 2.6)), ui.scope_id().with("molette"), Sense::click_and_drag())
                .on_hover_text("Fais glisser pour régler le volume de Windows");
            rep.widget_info(|| egui::WidgetInfo::slider(true, v.scalaire as f64 * 100.0, "Volume de Windows"));
            tournee = rep.hovered() || rep.dragged();
            if tournee {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
            let d = rep.drag_delta();
            if d != Vec2::ZERO {
                let voulu = (v.scalaire + (d.x - d.y) / 180.0).clamp(0.0, 1.0);
                Materiel::global().ordonner(Ordre::VolumeSortie(voulu));
            }
        }

        let p = ui.painter();
        let pt = |x: f32, y: f32| c + Vec2::new(x, y) * s;
        // Le dessus, puis la face avant.
        let dessus = [pt(-76.0, -46.0), pt(76.0, -46.0), pt(90.0, 26.0), pt(-90.0, 26.0)];
        let face = [pt(-90.0, 24.0), pt(90.0, 24.0), pt(84.0, 52.0), pt(-84.0, 52.0)];
        p.add(Shape::convex_polygon(coins_ronds(&face, 9.0 * s), theme::BG_HOVER, Stroke::NONE));
        p.add(Shape::convex_polygon(
            coins_ronds(&dessus, 12.0 * s),
            theme::BG_ACTIVE,
            Stroke::new(1.0_f32, theme::BORDER_STRONG),
        ));
        // Les deux prises : le micro, le casque.
        for x in [-44.0, -20.0] {
            p.circle_filled(pt(x, 39.0), 5.5 * s, theme::INVITE);
            p.circle_filled(pt(x, 39.0), 3.0 * s, theme::BG_DEEP);
        }
        // La petite molette : l'équilibre jeu et voix, toute analogique.
        p.circle_filled(pt(-48.0, -20.0), 14.0 * s, theme::BG_DEEP);
        p.circle_filled(pt(-48.0, -21.5), 12.0 * s, theme::BORDER_STRONG);
        p.line_segment([pt(-48.0, -24.0), pt(-48.0, -31.0)], Stroke::new(1.5_f32, TEXT_DIM));
        // Les voyants : les effets, Direct Mode, la prise.
        let direct = carte.direct == Some(true);
        for (x, on, couleur) in [
            (6.0, !direct && carte.allume(g8::SURROUND.marche), INFO),
            (30.0, direct, ACCENT),
            (54.0, carte.prise == Some(Prise::Enceintes), WARN),
        ] {
            let voyant = Rect::from_center_size(pt(x, 17.0), Vec2::new(14.0, 3.0) * s);
            p.rect_filled(voyant, CornerRadius::same(1), if on { couleur } else { theme::BG_DEEP });
        }
        // La grande molette, et le volume autour.
        let debut = std::f32::consts::PI * 0.75;
        let tour = std::f32::consts::PI * 1.5;
        let arc = |rayon: f32, part: f32| -> Vec<Pos2> {
            (0..=40).map(|i| molette + Vec2::angled(debut + tour * part * i as f32 / 40.0) * rayon).collect()
        };
        p.circle_filled(molette + Vec2::new(0.0, 3.0) * s, r, theme::BG_DEEP);
        let fond = if tournee { TEXT_FAINT } else { theme::BORDER_STRONG };
        p.circle_filled(molette, r * 0.86, fond);
        p.circle_filled(molette - Vec2::new(0.0, 1.5) * s, r * 0.76, theme::melanger(fond, Color32::WHITE, 0.08));
        p.add(Shape::line(arc(r * 1.12, 1.0), Stroke::new(3.0 * s, theme::BG_DEEP)));
        if let Some(v) = volume {
            let part = v.scalaire.clamp(0.0, 1.0);
            p.add(Shape::line(arc(r * 1.12, part.max(0.002)), Stroke::new(3.0 * s, ACCENT)));
            let dir = Vec2::angled(debut + tour * part);
            p.line_segment([molette + dir * r * 0.42, molette + dir * r * 0.7], Stroke::new(2.5 * s, TEXT));
            if tournee {
                p.text(
                    molette - Vec2::new(0.0, r * 1.5),
                    Align2::CENTER_BOTTOM,
                    format!("{:.0} %", part * 100.0),
                    egui::FontId::proportional(texte::CORPS),
                    TEXT,
                );
            }
        }
    }

    // --- Les panneaux --------------------------------------------------

    /// La sortie : où, à quel volume, et le retour de sa voix.
    fn panneau_casque(
        &mut self,
        ui: &mut egui::Ui,
        voice: &VoiceSnapshot,
        etat: &EtatMateriel,
        apply: &mut bool,
        restart: &mut bool,
    ) {
        if let Some(e) = &etat.derniere_erreur {
            ui::bandeau(ui, Ton::Alerte, e);
            ui.add_space(espace::M);
        }
        en_colonnes(ui, |ui, colonne| {
            if colonne == 0 {
                self.volumes_du_casque(ui, voice, etat, apply);
            } else {
                titre(ui, "Où sort le son");
                ui.horizontal(|ui| {
                    let sorties = self.output_devices.clone();
                    *restart |= crate::reglages_audio::combo_peripherique(ui, "output_dev", &sorties, &mut self.audio.pref_output);
                    self.bouton_actualiser(ui);
                });
                ui.add_space(espace::S);
                if let Some(carte) = etat.sortie_nom.as_deref().and_then(|n| scinder_nom(n).1) {
                    ui.label(Texte::Aide.riche(ui, format!("Branché sur {carte}")));
                }
                ui.add_space(espace::L);
                if ui::Bouton::new("Jouer un son de test").icone(Icon::Play).show(ui).clicked() {
                    if let Some(engine) = self.link.engine.lock().unwrap().as_ref() {
                        engine.play_test_tone();
                    }
                }
                ui.add_space(espace::XL);
                titre(ui, "Son nom");
                ui.add(
                    ui::champ(&mut self.audio.casque_nom, "Mon casque")
                        .desired_width(ui.available_width().min(280.0)),
                );
            }
        });
    }

    fn volumes_du_casque(&mut self, ui: &mut egui::Ui, voice: &VoiceSnapshot, etat: &EtatMateriel, apply: &mut bool) {
        let materiel = Materiel::global();
        titre(ui, "Volumes");
        match etat.sortie.clone().filter(|_| etat.disponible) {
            Some(v) => {
                let mut pct = v.scalaire * 100.0;
                if (Reglette { aide: "Le volume de la sortie dans Windows : celui des jeux aussi.", ..Reglette::pour_cent("Tout le PC", 100.0) })
                    .show(ui, &mut pct)
                {
                    materiel.ordonner(Ordre::VolumeSortie(pct / 100.0));
                }
            }
            None if cfg!(windows) => {
                ui.label(Texte::Aide.riche(ui, "Le volume de cette sortie ne se règle pas d'ici."));
                ui.add_space(espace::L);
            }
            None => {}
        }
        let mut pct = self.audio.output_gain * 100.0;
        if (Reglette {
            aide: "Les voix et les sons de ki-chat seulement. Double-clic pour revenir à 100 %.",
            repos: Some(100.0),
            ..Reglette::pour_cent("ki-chat", 200.0)
        })
        .show(ui, &mut pct)
        {
            self.audio.output_gain = pct / 100.0;
            *apply = true;
        }
        if let Some(b) = etat.sortie.as_ref().filter(|_| etat.disponible).and_then(|v| v.balance) {
            let mut pct = b * 100.0;
            if (Reglette {
                aide: "Double-clic pour recentrer.",
                plage: -100.0..=100.0,
                repos: Some(0.0),
                origine: 0.0,
                valeur: |v| {
                    if v.abs() < 0.5 {
                        "au centre".into()
                    } else {
                        format!("{:.0} % à {}", v.abs(), if v < 0.0 { "gauche" } else { "droite" })
                    }
                },
                ..Reglette::pour_cent("Balance", 100.0)
            })
            .show(ui, &mut pct)
            {
                materiel.ordonner(Ordre::Balance(pct / 100.0));
            }
        }
        let mut pct = self.audio.retour_voix_volume * 100.0;
        let (bascule, bouge) = Reglette {
            aide: "Un casque fermé t'isole de ta voix, et on parle plus fort sans s'en rendre compte. \
                   Ton micro revient ici, brut. Au casque seulement : sur des enceintes, il sifflerait. \
                   Pour entendre ce que reçoivent les autres, c'est « M'écouter », page Micro.",
            ..Reglette::pour_cent("T'entendre toi-même", 150.0)
        }
        .avec_interrupteur(ui, &mut self.audio.retour_voix, &mut pct);
        if bouge {
            self.audio.retour_voix_volume = pct / 100.0;
        }
        *apply |= bascule || bouge;
        if self.audio.retour_voix && !voice.engine_up {
            ui.label(Texte::Aide.riche_ton(ui, Ton::Alerte, "Actif dès que tu es connecté à un serveur."));
        }
    }

    /// Les voix des autres : au même volume, et leur égaliseur.
    fn panneau_voix(&mut self, ui: &mut egui::Ui, voice: &VoiceSnapshot, apply: &mut bool) {
        en_colonnes(ui, |ui, colonne| {
            if colonne == 0 {
                titre(ui, "Leur volume");
                *apply |= bascule(
                    ui,
                    &mut self.audio.voix_egales,
                    "Même volume pour tous",
                    "Celui dont le micro est faible monte, celui qui sature descend. Le volume choisi pour \
                     quelqu'un (clic droit sur son nom) s'ajoute par-dessus.",
                );
                *apply |= bascule(
                    ui,
                    &mut self.audio.adoucir_cris,
                    "Adoucir les cris",
                    "Celui qui hurle dans son micro redescend, les autres ne bougent pas. La musique du bot \
                     n'est pas touchée.",
                );
            } else {
                let regles = self.volumes_a_la_main();
                if regles.is_empty() {
                    return;
                }
                let n = regles.len();
                let commun = crate::reglages_casque::volume_commun(&regles);
                titre(ui, if n == 1 { "1 volume réglé à la main" } else { "Volumes réglés à la main" });
                let libelle = format!("Mettre tout le monde à {:.0} %", commun * 100.0);
                if ui::Bouton::new(&libelle).icone(Icon::Refresh).show(ui).clicked() {
                    for (id, _) in &regles {
                        self.set_volume(*id, commun);
                    }
                    self.audio.voix_egales = true;
                    *apply = true;
                }
                ui.add_space(espace::S);
                let quoi = if n == 1 { "Il rattrapait un écart".to_string() } else { format!("Tu en as {n}. Ils rattrapaient les écarts") };
                ui.add(egui::Label::new(Texte::Aide.riche(ui, format!("{quoi} : avec le même volume pour tous, on n'en a plus besoin."))).wrap());
            }
        });
        ui.add_space(espace::L);
        titre(ui, "Égaliseur des voix");
        self.choix_du_mode(ui);
        self.corps_egaliseur(ui, voice, false, apply);
    }

    /// La Sound Blaster G8, sans le logiciel de Creative.
    fn panneau_g8(&mut self, ui: &mut egui::Ui, etat: &EtatMateriel, carte: &EtatG8) {
        let g8 = G8::globale();
        if carte.redemarre {
            ui::bandeau(ui, Ton::Info, "La G8 redémarre pour changer de mode. Le son revient dans quelques secondes.");
            return;
        }
        if !carte.lue() {
            ui.label(Texte::Aide.riche(ui, "Lecture des réglages de la carte…"));
            return;
        }
        if let Some(e) = &carte.erreur {
            ui::bandeau(ui, Ton::Alerte, e);
            ui.add_space(espace::M);
        }
        if etat.sortie_nom.is_some() && !passe_par_g8(&etat.sortie_nom) && !passe_par_g8(&etat.entree_nom) {
            ui::bandeau(ui, Ton::Info, "ki-chat n'utilise pas la G8 en ce moment : ces réglages valent pour les autres programmes.");
            ui.add_space(espace::M);
        }
        let direct = carte.direct == Some(true);
        let prise = |ui: &mut egui::Ui| {
            let mut prise = carte.prise;
            let choix = [(Some(Prise::Casque), "Casque"), (Some(Prise::Enceintes), "Enceintes")];
            let change = ui
                .allocate_ui(Vec2::new(168.0, 30.0), |ui| ui::segmente(ui, &mut prise, &choix))
                .inner;
            if let Some(p) = prise.filter(|_| change) {
                g8.ordonner(g8::Ordre::Prise(p));
            }
        };
        let modes = |ui: &mut egui::Ui| {
            let mut on = direct;
            let aide = "Le son passe sans aucun effet. La carte redémarre : le son coupe quelques secondes.";
            if interrupteur_explique(ui, &mut on, "Direct Mode", aide) {
                g8.ordonner(g8::Ordre::Direct(on));
            }
            let mut on = carte.scout == Some(true);
            let aide = "Fait ressortir les pas et les petits bruits, avec ses propres effets : les tiens reviennent \
                        quand tu l'éteins. La carte ne dit pas s'il est déjà allumé : ki-chat ne le sait qu'une \
                        fois que tu l'as réglé d'ici.";
            let nom = if carte.scout.is_none() { "Scout Mode (inconnu)" } else { "Scout Mode" };
            if interrupteur_explique(ui, &mut on, nom, aide) {
                g8.ordonner(g8::Ordre::Scout(on));
            }
        };
        // Deux rangées quand une seule déborderait : une rangée trop large
        // élargit toute la page.
        let large = ui.available_width() >= DEUX_COLONNES;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = espace::XL;
            prise(ui);
            if large {
                modes(ui);
            }
        });
        if !large {
            ui.add_space(espace::M);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = espace::XL;
                modes(ui);
            });
        }
        ui.add_space(espace::XL);
        en_colonnes(ui, |ui, colonne| {
            if colonne == 0 {
                titre(ui, "Ce que tu entends");
                ui.add_enabled_ui(!direct, |ui| {
                    for (effet, nom, aide) in [
                        (g8::SURROUND, "Surround", "Élargit le son autour de toi. En jeu compétitif, il brouille d'où viennent les pas."),
                        (g8::CRYSTALIZER, "Crystalizer", "Redonne du mordant aux sons compressés : la musique en ligne, les vidéos."),
                        (g8::BASSES, "Basses", "Renforce le grave."),
                        (g8::VOLUME_AUTO, "Volume régulier", "Remonte ce qui est faible, retient ce qui est fort (« Smart Volume » chez Creative)."),
                        (g8::DIALOGUES, "Dialogues", "Fait ressortir les voix dans un film (« Dialog+ » chez Creative)."),
                    ] {
                        effet_ui(ui, g8, carte, effet, nom, aide);
                    }
                });
            } else {
                titre(ui, "Ton micro");
                effet_ui(
                    ui,
                    g8,
                    carte,
                    g8::BRUIT_MICRO,
                    "Réduction de bruit",
                    "Faite par la carte, avant ki-chat et les jeux. Elle s'ajoute à celle de ki-chat.",
                );
                if carte.allume(g8::BRUIT_MICRO.marche) && force(carte, g8::BRUIT_MICRO) >= BRUIT_FORT {
                    ui.add(
                        egui::Label::new(Texte::Aide.riche_ton(
                            ui,
                            Ton::Alerte,
                            "À ce niveau, elle peut étouffer ta voix. Essaie autour de 30 %, ou éteins-la si ki-chat réduit déjà le bruit.",
                        ))
                        .wrap(),
                    );
                    ui.add_space(espace::L);
                }
                effet_ui(ui, g8, carte, g8::VOLUME_AUTO_MICRO, "Volume régulier", "Garde ta voix au même niveau. Le gain automatique de ki-chat le fait déjà.");
                effet_ui(ui, g8, carte, g8::ECHO_MICRO, "Anti-écho", "Retire de ton micro le son des enceintes. Inutile avec un casque.");

            }
        });

        ui.add_space(espace::M);
        ui.add_enabled_ui(!direct, |ui| {
            let mut on = carte.allume(g8::EGALISEUR);
            if bascule(ui, &mut on, "Égaliseur", "Il s'applique à tout ce que joue la carte, les jeux compris. Double-clic sur un point pour le remettre à zéro.") {
                g8.ordonner(g8::Ordre::Regler(g8::EGALISEUR, on as u8 as f32));
            }
            if on {
                let bandes: [f32; 10] = std::array::from_fn(|i| carte.valeur(g8::bande(i)).unwrap_or(0.0));
                let mut choix = PREREGLAGES_G8
                    .iter()
                    .position(|(_, p)| p.iter().zip(&bandes).all(|(a, b)| (a - b).abs() < 0.05))
                    .unwrap_or(usize::MAX);
                let options: Vec<(usize, &str)> = PREREGLAGES_G8.iter().enumerate().map(|(i, (nom, _))| (i, *nom)).collect();
                if ui::pastilles(ui, &mut choix, &options) {
                    for (i, v) in PREREGLAGES_G8[choix].1.iter().enumerate() {
                        g8.ordonner(g8::Ordre::Regler(g8::bande(i), *v));
                    }
                }
                ui.add_space(espace::M);
                if let Some((i, v)) = courbe(ui, &bandes, !direct) {
                    g8.ordonner(g8::Ordre::Regler(g8::bande(i), v));
                }
            }
        });
        if direct {
            ui.label(Texte::Aide.riche(ui, "Direct Mode est allumé : les effets et l'égaliseur de la carte ne jouent pas."));
        }
    }
}

fn passe_par_g8(nom: &Option<String>) -> bool {
    nom.as_deref().is_some_and(|n| n.contains(NOM_G8))
}

fn force(carte: &EtatG8, effet: Effet) -> f32 {
    effet.force.and_then(|r| carte.valeur(r)).unwrap_or(0.0)
}

/// Un effet de la carte : son interrupteur, et sa force s'il en a une.
fn effet_ui(ui: &mut egui::Ui, g8: &G8, carte: &EtatG8, effet: Effet, nom: &str, aide: &str) {
    let mut on = carte.allume(effet.marche);
    let bascule_ = match effet.force {
        None => bascule(ui, &mut on, nom, aide),
        Some(r) => {
            let mut pct = force(carte, effet) * 100.0;
            let (b, bouge) = Reglette { aide, ..Reglette::pour_cent(nom, 100.0) }.avec_interrupteur(ui, &mut on, &mut pct);
            if bouge {
                g8.ordonner(g8::Ordre::Regler(r, pct / 100.0));
            }
            b
        }
    };
    if bascule_ {
        g8.ordonner(g8::Ordre::Regler(effet.marche, on as u8 as f32));
    }
}

// ---------------------------------------------------------------------
// Les briques
// ---------------------------------------------------------------------

fn titre(ui: &mut egui::Ui, t: &str) {
    ui.label(Texte::TitreSection.riche(ui, t));
    ui.add_space(espace::M);
}

/// Deux colonnes quand la place le permet, l'une sous l'autre sinon.
fn en_colonnes(ui: &mut egui::Ui, mut colonne: impl FnMut(&mut egui::Ui, usize)) {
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
fn aide_au_survol(ui: &mut egui::Ui, aide: &str) {
    if aide.is_empty() {
        return;
    }
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
    let couleur = if r.hovered() { TEXT } else { TEXT_FAINT };
    icons::draw(ui.painter(), rect.shrink(1.0), Icon::Info, couleur);
    r.on_hover_text(aide);
}

/// Un interrupteur et son explication. Rend vrai quand on l'a basculé.
fn bascule(ui: &mut egui::Ui, on: &mut bool, libelle: &str, aide: &str) -> bool {
    let change = interrupteur_explique(ui, on, libelle, aide);
    ui.add_space(espace::L);
    change
}

/// Le même, sans rien dessous : pour une rangée d'interrupteurs.
fn interrupteur_explique(ui: &mut egui::Ui, on: &mut bool, libelle: &str, aide: &str) -> bool {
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
struct Reglette<'a> {
    libelle: &'a str,
    aide: &'a str,
    plage: RangeInclusive<f32>,
    /// Où revient un double-clic.
    repos: Option<f32>,
    /// D'où part la partie remplie de la piste.
    origine: f32,
    valeur: fn(f32) -> String,
}

impl<'a> Reglette<'a> {
    fn pour_cent(libelle: &'a str, max: f32) -> Self {
        Self {
            libelle,
            aide: "",
            plage: 0.0..=max,
            repos: None,
            origine: 0.0,
            valeur: |v| format!("{v:.0} %"),
        }
    }

    /// Rend vrai quand l'utilisateur l'a bougée.
    fn show(&self, ui: &mut egui::Ui, v: &mut f32) -> bool {
        self.monter(ui, None, v).1
    }

    /// Avec un interrupteur devant le nom : éteinte, elle se replie, et la
    /// page ne montre que ce qui joue.
    /// Rend (basculé, bougé).
    fn avec_interrupteur(&self, ui: &mut egui::Ui, on: &mut bool, v: &mut f32) -> (bool, bool) {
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
                    ui.label(RichText::new((self.valeur)(*v)).size(texte::COURANT).color(TEXT));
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
                *v = (min + (p.x - gauche) / course * (max - min)).round().clamp(min, max);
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
                    *v = (v.round() + pas).clamp(min, max);
                }
            }
        }
        r.widget_info(|| egui::WidgetInfo::slider(active, *v as f64, self.libelle));
        if ui.is_rect_visible(rect) {
            let x = |v: f32| gauche + ((v - min) / (max - min)).clamp(0.0, 1.0) * course;
            let y = rect.center().y;
            let p = ui.painter();
            let piste = |a: f32, b: f32| Rect::from_min_max(Pos2::new(a, y - 2.0), Pos2::new(b, y + 2.0));
            p.rect_filled(piste(gauche, gauche + course), CornerRadius::same(2), theme::BG_ACTIVE);
            let (a, b) = (x(self.origine), x(*v));
            p.rect_filled(piste(a.min(b), a.max(b)), CornerRadius::same(2), if active { ACCENT } else { TEXT_FAINT });
            if active && (r.hovered() || r.dragged() || r.has_focus()) {
                p.circle_filled(Pos2::new(b, y), BOUTON + 4.0, theme::alpha(ACCENT, 50));
            }
            p.circle_filled(Pos2::new(b, y), BOUTON, TEXT);
        }
        *v != avant
    }
}

/// L'égaliseur de la carte : dix points à glisser, la courbe qui les relie.
/// Rend la bande touchée et sa valeur.
fn courbe(ui: &mut egui::Ui, bandes: &[f32; 10], active: bool) -> Option<(usize, f32)> {
    const HAUTEUR: f32 = 150.0;
    const LEGENDE: f32 = 18.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), HAUTEUR + LEGENDE), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let cadre = Rect::from_min_size(rect.min, Vec2::new(rect.width(), HAUTEUR));
    let max = g8::BANDE_MAX_DB;
    let pas = cadre.width() / bandes.len() as f32;
    let demi = HAUTEUR * 0.5 - 14.0;
    let y = |db: f32| cadre.center().y - db / max * demi;
    let x = |i: usize| cadre.left() + pas * (i as f32 + 0.5);

    let mut valeurs = *bandes;
    let mut touchee = None;
    let mut vive = None;
    if active {
        for (i, v) in valeurs.iter_mut().enumerate() {
            let zone = Rect::from_center_size(Pos2::new(x(i), cadre.center().y), Vec2::new(pas, HAUTEUR));
            let r = ui.interact(zone, ui.scope_id().with(("bande", i)), Sense::click_and_drag());
            r.widget_info(|| egui::WidgetInfo::slider(true, *v as f64, format!("Égaliseur {}", frequence(i))));
            let avant = *v;
            if let Some(p) = r.interact_pointer_pos().filter(|_| r.dragged() || r.clicked()) {
                let db = (cadre.center().y - p.y) / demi * max;
                *v = ((db * 2.0).round() / 2.0).clamp(-max, max);
            }
            if r.double_clicked() {
                *v = 0.0;
            }
            if r.has_focus() {
                ui.memory_mut(|m| {
                    m.set_focus_lock_filter(r.id, egui::EventFilter { vertical_arrows: true, ..Default::default() });
                });
                let d = ui.input(|e| e.num_presses(egui::Key::ArrowUp) as f32 - e.num_presses(egui::Key::ArrowDown) as f32);
                if d != 0.0 {
                    *v = (*v + d * 0.5).clamp(-max, max);
                }
            }
            if *v != avant {
                touchee = Some((i, *v));
            }
            if r.hovered() || r.dragged() || r.has_focus() {
                vive = Some(i);
            }
        }
    }

    let p = ui.painter();
    p.rect_filled(cadre, CornerRadius::same(rayon::L), theme::BG_DEEP);
    for db in [-6.0, 0.0, 6.0] {
        let trait_ = Stroke::new(1.0_f32, if db == 0.0 { theme::BORDER_STRONG } else { theme::BORDER_SOFT });
        p.hline(cadre.x_range().shrink(espace::M), y(db), trait_);
    }
    let couleur = if active { ACCENT } else { TEXT_FAINT };
    let ligne = lisser(&valeurs, 12, |i, db| Pos2::new(cadre.left() + pas * (i + 0.5), y(db.clamp(-max, max))));
    let mut nappe = egui::Mesh::default();
    for q in &ligne {
        nappe.colored_vertex(*q, theme::alpha(couleur, 46));
        nappe.colored_vertex(Pos2::new(q.x, y(0.0)), theme::alpha(couleur, 8));
    }
    for i in 0..ligne.len().saturating_sub(1) as u32 {
        nappe.add_triangle(2 * i, 2 * i + 1, 2 * i + 2);
        nappe.add_triangle(2 * i + 1, 2 * i + 2, 2 * i + 3);
    }
    p.add(Shape::mesh(nappe));
    p.add(Shape::line(ligne, Stroke::new(2.0_f32, couleur)));
    for (i, v) in valeurs.iter().enumerate() {
        let c = Pos2::new(x(i), y(*v));
        if vive == Some(i) {
            p.circle_filled(c, 11.0, theme::alpha(ACCENT, 50));
            let (ancre, dy) = if *v > max * 0.6 { (Align2::CENTER_TOP, 12.0) } else { (Align2::CENTER_BOTTOM, -12.0) };
            p.text(c + Vec2::new(0.0, dy), ancre, format!("{v:+} dB"), egui::FontId::proportional(texte::COURANT), TEXT);
        }
        p.circle_filled(c, if active { 6.0 } else { 4.0 }, if active { TEXT } else { TEXT_FAINT });
        p.text(
            Pos2::new(x(i), rect.bottom()),
            Align2::CENTER_BOTTOM,
            frequence(i),
            egui::FontId::proportional(texte::MINUSCULE),
            if vive == Some(i) { TEXT } else { TEXT_DIM },
        );
    }
    touchee
}

/// « 125 Hz », « 4 kHz ».
fn frequence(i: usize) -> String {
    let f = g8::FREQUENCES[i];
    if f >= 1000.0 {
        format!("{:.0} kHz", f / 1000.0)
    } else {
        format!("{f:.0} Hz")
    }
}

/// Une courbe douce par tous les points, qui ne les dépasse pas : entre deux
/// points, un simple fondu en cosinus.
fn lisser(valeurs: &[f32], pas: usize, place: impl Fn(f32, f32) -> Pos2) -> Vec<Pos2> {
    let mut v = Vec::with_capacity(valeurs.len() * pas);
    for (i, w) in valeurs.windows(2).enumerate() {
        for k in 0..pas {
            let t = k as f32 / pas as f32;
            let doux = (1.0 - (t * std::f32::consts::PI).cos()) * 0.5;
            v.push(place(i as f32 + t, w[0] + (w[1] - w[0]) * doux));
        }
    }
    if let Some(d) = valeurs.last() {
        v.push(place(valeurs.len() as f32 - 1.0, *d));
    }
    v
}

fn une_ligne(ui: &egui::Ui, t: &str, police: egui::FontId, largeur: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(t.to_owned(), police, TEXT);
    job.wrap = egui::text::TextWrapping::truncate_at_width(largeur);
    ui.fonts_mut(|f| f.layout_job(job))
}

// ---------------------------------------------------------------------
// Les dessins
// ---------------------------------------------------------------------

/// Quelqu'un du salon vocal.
struct Tete {
    nom: String,
    parle: bool,
    photo: Option<egui::TextureHandle>,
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
    p.add(Shape::line(trace.clone(), Stroke::new(3.0_f32, theme::BG_ACTIVE)));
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
fn dessiner_voix(p: &egui::Painter, c: Pos2, s: f32, gens: &[Tete]) {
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
        p.circle_filled(centre, r + 3.0, theme::BG_DEEP);
        match qui {
            Some(t) => ui::paint_avatar(
                p,
                Rect::from_center_size(centre, Vec2::splat(r * 2.0)),
                &t.nom,
                t.parle,
                t.photo.as_ref(),
                theme::BG_DEEP,
            ),
            None => {
                p.circle(centre, *r, theme::BG_SIDE, Stroke::new(1.5_f32, theme::BG_ACTIVE));
                let tete = centre - Vec2::new(0.0, r * 0.22);
                p.circle_filled(tete, r * 0.26, theme::BG_ACTIVE);
                let epaules = Rect::from_center_size(centre + Vec2::new(0.0, r * 0.42), Vec2::new(r * 0.95, r * 0.42));
                p.rect_filled(epaules, CornerRadius::same((r * 0.21) as u8), theme::BG_ACTIVE);
            }
        }
    }
    if ordre.len() > 3 {
        let texte_ = format!("+{}", ordre.len() - 3);
        p.text(c + Vec2::new(0.0, 46.0) * s, Align2::CENTER_CENTER, texte_, egui::FontId::proportional(texte::COURANT), TEXT_DIM);
    }
}

/// Un polygone convexe aux coins arrondis.
fn coins_ronds(points: &[Pos2], r: f32) -> Vec<Pos2> {
    let n = points.len();
    let mut v = Vec::with_capacity(n * 6);
    for i in 0..n {
        let (avant, ici, apres) = (points[(i + n - 1) % n], points[i], points[(i + 1) % n]);
        let a = ici + (avant - ici).normalized() * r;
        let b = ici + (apres - ici).normalized() * r;
        for k in 0..=5 {
            let t = k as f32 / 5.0;
            let u = 1.0 - t;
            v.push((a.to_vec2() * (u * u) + ici.to_vec2() * (2.0 * u * t) + b.to_vec2() * (t * t)).to_pos2());
        }
    }
    v
}

/// Le casque dessiné : arceau, oreillettes, perche du micro. Les oreillettes
/// s'allument avec les voix qu'on entend, la capsule du micro avec la sienne
/// — verte quand on parle, rouge quand la carte sature, barrée quand on est
/// coupé. Un dessin à nous : pas la photo ni le logo d'une marque.
fn dessiner_casque(p: &egui::Painter, rect: Rect, voix: f32, micro: f32, sature: bool, coupe: bool) {
    let (w, h) = (rect.width(), rect.height());
    let cx = rect.center().x;
    let coque = theme::BG_ACTIVE;
    let arete = theme::BORDER_STRONG;
    let creux = theme::BG_DEEP;
    let reflet = theme::alpha(Color32::WHITE, 24);

    // L'arceau : un arc au-dessus des oreillettes, son coussin, son reflet.
    let centre_arc = Pos2::new(cx, rect.top() + h * 0.60);
    let r = w * 0.34;
    let arc = |rayon: f32, marge: f32| -> Vec<Pos2> {
        (0..=48)
            .map(|i| {
                let a = std::f32::consts::PI + marge + (std::f32::consts::PI - 2.0 * marge) * i as f32 / 48.0;
                centre_arc + Vec2::new(a.cos(), a.sin()) * rayon
            })
            .collect()
    };
    p.add(Shape::line(arc(r, 0.12), Stroke::new(w * 0.06, coque)));
    p.add(Shape::line(arc(r - w * 0.034, 0.34), Stroke::new(w * 0.028, creux)));
    p.add(Shape::line(arc(r + w * 0.026, 0.16), Stroke::new(1.2_f32, reflet)));

    // Les oreillettes, et les étriers qui les pendent à l'arceau.
    let taille_ore = Vec2::new(w * 0.19, h * 0.44);
    let y_ore = centre_arc.y + h * 0.04;
    for cote in [-1.0f32, 1.0] {
        let c = Pos2::new(cx + cote * r, y_ore);
        let bout_arc = centre_arc + Vec2::new(cote * r * 0.12f32.cos(), -r * 0.12f32.sin());
        p.line_segment([bout_arc, c - Vec2::new(0.0, taille_ore.y * 0.45)], Stroke::new(w * 0.03, coque));
        if voix > 0.02 {
            ui::glow(p, c, taille_ore.y * (0.55 + 0.45 * voix), theme::alpha(ACCENT, (30.0 + 80.0 * voix) as u8));
        }
        let coquille = Rect::from_center_size(c, taille_ore);
        let rond = CornerRadius::same((taille_ore.x * 0.5).min(255.0) as u8);
        p.rect_filled(coquille, rond, coque);
        p.rect_stroke(coquille, rond, Stroke::new(1.0_f32, arete), egui::StrokeKind::Inside);
        // Le coussin, côté tête.
        let coussin = Rect::from_center_size(
            c + Vec2::new(-cote * taille_ore.x * 0.22, 0.0),
            Vec2::new(taille_ore.x * 0.5, taille_ore.y * 0.84),
        );
        p.rect_filled(coussin, CornerRadius::same((coussin.width() * 0.5).min(255.0) as u8), creux);
        // Le liseré, côté extérieur : il s'allume avec les voix.
        let lisere = Rect::from_center_size(
            c + Vec2::new(cote * taille_ore.x * 0.24, 0.0),
            Vec2::new(2.5, taille_ore.y * 0.5),
        );
        p.rect_filled(lisere, CornerRadius::same(1), theme::alpha(ACCENT, (50.0 + 200.0 * voix) as u8));
    }

    // La perche du micro, de l'oreillette gauche vers la bouche.
    let gauche = Pos2::new(cx - r, y_ore);
    let depart = gauche + Vec2::new(taille_ore.x * 0.1, taille_ore.y * 0.32);
    let bout = Pos2::new(cx - w * 0.06, rect.bottom() - h * 0.07);
    let controle = Pos2::new(gauche.x + w * 0.02, rect.bottom() - h * 0.01);
    let perche: Vec<Pos2> = (0..=24)
        .map(|i| {
            let t = i as f32 / 24.0;
            let u = 1.0 - t;
            Pos2::new(
                u * u * depart.x + 2.0 * u * t * controle.x + t * t * bout.x,
                u * u * depart.y + 2.0 * u * t * controle.y + t * t * bout.y,
            )
        })
        .collect();
    p.add(Shape::line(perche.clone(), Stroke::new(4.0_f32, coque)));
    p.add(Shape::line(perche, Stroke::new(1.0_f32, reflet)));
    let couleur = if coupe {
        TEXT_FAINT
    } else if sature {
        DANGER
    } else if micro > 0.05 {
        SPEAK
    } else {
        TEXT_DIM
    };
    if !coupe && (sature || micro > 0.05) {
        ui::glow(p, bout, w * (0.06 + 0.08 * micro), theme::alpha(couleur, 110));
    }
    p.circle_filled(bout, w * 0.036, creux);
    p.circle_filled(bout, w * 0.022, couleur);
    if coupe {
        let d = w * 0.045;
        p.line_segment([bout + Vec2::new(-d, -d), bout + Vec2::new(d, d)], Stroke::new(2.0_f32, DANGER));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La courbe passe par chaque point et ne dépasse jamais les plus hauts :
    /// ce qu'on voit est ce que la carte joue.
    #[test]
    fn la_courbe_passe_par_ses_points() {
        let v = [0.0, -3.0, 4.0, 3.0, 0.0];
        let l = lisser(&v, 8, Pos2::new);
        for (i, db) in v.iter().enumerate() {
            assert!(l.iter().any(|q| q.x == i as f32 && (q.y - db).abs() < 1e-4), "point {i}");
        }
        assert!(l.iter().all(|q| (-3.0001..=4.0001).contains(&q.y)));
    }

    #[test]
    fn les_frequences_se_lisent() {
        assert_eq!(frequence(0), "31 Hz");
        assert_eq!(frequence(5), "1 kHz");
        assert_eq!(frequence(9), "16 kHz");
    }

    #[test]
    fn la_g8_se_reconnait_au_nom_de_windows() {
        assert!(passe_par_g8(&Some("Haut-parleurs (Sound Blaster G8 USB-1)".into())));
        assert!(!passe_par_g8(&Some("Casque (Realtek USB Audio)".into())));
        assert!(!passe_par_g8(&None));
    }
}
