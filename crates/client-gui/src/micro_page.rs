//! La page Micro : le trajet de ta voix, du micro aux autres.
//!
//! Ton micro, la porte qui l'ouvre, le nettoyage, et ce que les autres
//! reçoivent. Le signal du câble est le vrai : porte fermée, il s'arrête
//! devant elle. Au-dessus, le réglage conseillé, d'un geste ; dessous,
//! replié, ce qui ne sert qu'au dépannage. Ce qu'on entend vit dans la page
//! Casque, ce qui change la voix dans « Ma voix ».

use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, RichText, Shape, Stroke, StrokeKind, Vec2};
use ki_ui::jetons::espace;
use ki_ui::typo::Texte;
use ki_voice::dynamique::{COMPRESSION_AUCUNE, COMPRESSION_DOUCE, COMPRESSION_FORTE, COMPRESSION_PERSO};
use ki_voice::g8::{BRUIT_MICRO, G8};
use ki_voice::materiel::{EtatMateriel, Materiel, Ordre};

use crate::icons::{self, Icon};
use crate::ptt::PttKey;
use crate::reglages_audio::{combo_peripherique, ouvrir_reglage_micro_windows, PORTE_HAUTE};
use crate::reglages_casque::{en_db, CIBLE_DB, GAIN_TROP_DB, NIVEAU_AU_MAX, RETENUE_MARGE};
use crate::theme::{self, ACCENT, DANGER, INFO, SPEAK, TEXT, TEXT_DIM, TEXT_FAINT, WARN};
use crate::trajet::{
    self, aide_au_survol, bascule, coins_ronds, dessiner_voix, en_colonnes, titre, titre_explique, une_ligne, Brin,
    Etape, Reglette,
};
use crate::ui::{self, Ton};
use crate::{KiApp, MicMode, VoiceSnapshot};

/// L'étape de la scène dont les réglages sont ouverts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum EtapeMicro {
    #[default]
    Micro,
    Parole,
    Nettoyage,
    Autres,
}

/// Combien de temps l'alerte de saturation reste affichée après la dernière
/// trame saturée : assez pour la lire, et qu'elle ne clignote pas entre deux
/// phrases.
const ALERTE_SATURATION: Duration = Duration::from_secs(12);
/// Au-delà, la réduction de bruit de la G8 prend de la voix avec.
const BRUIT_G8_FORT: f32 = 0.8;

/// Ce que montre la touche de la prise de parole.
enum Face<'a> {
    Touche(&'a str),
    /// À la voix : des barres, hautes comme la parole est sûre.
    Voix(f32),
    Ouvert,
}

impl KiApp {
    /// Le contenu de l'onglet. `apply` : un réglage du moteur a changé ;
    /// `restart` : il faut rouvrir les périphériques.
    pub(crate) fn onglet_micro(
        &mut self,
        ui: &mut egui::Ui,
        voice: &VoiceSnapshot,
        apply: &mut bool,
        restart: &mut bool,
    ) {
        if voice.stats.micro_sature {
            self.vocal.alerte_saturation = Some(Instant::now());
        }
        let etat = self.materiel_de_la_page(ui, voice);
        G8::globale().tenir_eveillee();
        self.conseil_ui(ui, apply);
        trajet::carte(ui, |ui| {
            self.scene_micro(ui, voice, &etat);
            trajet::panneau(ui, |ui| match self.vocal.micro_etape {
                EtapeMicro::Micro => self.panneau_micro(ui, voice, &etat, apply, restart),
                EtapeMicro::Parole => self.panneau_parole(ui, voice, apply),
                EtapeMicro::Nettoyage => self.panneau_nettoyage(ui, voice, &etat, apply),
                EtapeMicro::Autres => self.panneau_autres(ui, voice, apply),
            });
        });
        self.depannage_ui(ui, restart);
    }

    // --- La scène ------------------------------------------------------

    fn scene_micro(&mut self, ui: &mut egui::Ui, voice: &VoiceSnapshot, etat: &EtatMateriel) {
        let stats = &voice.stats;
        let coupe = self.vocal.muted || self.vocal.sourd;
        let niveau = trajet::anime(ui, "niveau", if voice.engine_up { (stats.mic_peak * 3.0).min(1.0) } else { 0.0 });
        let part = self.vocal.transmitting && !coupe;
        // Ta voix part : le câble vit, si doucement que tu parles. Micro
        // toujours ouvert, il ne vit que quand il y a du son.
        let plancher = if part && self.audio.mode != MicMode::Open { 0.35 } else { 0.0 };
        let envoi = trajet::anime(ui, "envoi", if part { niveau.max(plancher) } else { 0.0 });
        let gens = self.gens_du_vocal();

        let sature = self.vocal.alerte_saturation.is_some_and(|t| t.elapsed() < ALERTE_SATURATION);
        let (micro, ton_micro) = if !voice.engine_up {
            ("vocal inactif".to_string(), TEXT_DIM)
        } else if sature {
            ("il sature".into(), DANGER)
        } else {
            match etat.entree.as_ref().filter(|_| etat.disponible) {
                Some(v) => (format!("gain {:.0} %", v.scalaire * 100.0), TEXT_DIM),
                None => ("prêt".into(), TEXT_DIM),
            }
        };
        let (parole, ton_parole) = if coupe {
            ("micro coupé", WARN)
        } else if self.session.voice_channel.is_none() {
            ("pas en vocal", TEXT_DIM)
        } else if part {
            ("ouvert", SPEAK)
        } else {
            ("fermé", TEXT_DIM)
        };
        let nettoyage = match self.audio.noise_mode {
            ki_voice::NOISE_OFF => "bruit laissé tel quel",
            ki_voice::NOISE_DEEP => "bruit : Studio",
            _ => "bruit : Légère",
        };
        let autres = match gens.len() {
            _ if self.vocal.loopback => "l'essai est privé".to_string(),
            0 => "personne pour l'instant".into(),
            1 => "1 personne t'écoute".into(),
            n => format!("{n} personnes t'écoutent"),
        };
        let etape = |cle, nom: &str, etat: String, ton, demi| Etape { cle, nom: nom.into(), etat, ton, demi };
        let etapes = [
            etape(EtapeMicro::Micro, "Ton micro", micro, ton_micro, 40.0),
            etape(EtapeMicro::Parole, "Prise de parole", parole.into(), ton_parole, 66.0),
            etape(EtapeMicro::Nettoyage, "Nettoyage", nettoyage.into(), TEXT_DIM, 78.0),
            etape(EtapeMicro::Autres, "Les autres", autres, TEXT_DIM, 62.0),
        ];
        let brins = [
            Brin::vers_la_droite(0, INFO, if coupe { 0.0 } else { niveau }),
            Brin::vers_la_droite(1, INFO, envoi),
            Brin::vers_la_droite(2, INFO, envoi),
        ];
        let temps = ui.input(|i| i.time) as f32;
        let (mode, touche, bruit) = (self.audio.mode, self.audio.ptt_key.label(), self.audio.noise_mode);
        let mut choisie = self.vocal.micro_etape;
        trajet::scene(ui, &etapes, &mut choisie, &brins, |ui, cle, c, s| match cle {
            EtapeMicro::Micro => dessiner_micro(ui.painter(), c, s, niveau, stats.micro_sature, coupe),
            EtapeMicro::Parole => {
                let face = match mode {
                    MicMode::Ptt => Face::Touche(touche),
                    MicMode::Vad if self.audio.vad_neural => Face::Voix(stats.vad_prob),
                    MicMode::Vad => Face::Voix(niveau),
                    MicMode::Open => Face::Ouvert,
                };
                dessiner_touche(ui, c, s, face, part);
            }
            EtapeMicro::Nettoyage => dessiner_filtre(ui.painter(), c, s, bruit, envoi, temps),
            EtapeMicro::Autres => dessiner_voix(ui.painter(), c, s, &gens),
        });
        self.vocal.micro_etape = choisie;
    }

    // --- Ton micro -----------------------------------------------------

    /// Lequel, ce qu'il capte, et les gains de sa carte son.
    fn panneau_micro(
        &mut self,
        ui: &mut egui::Ui,
        voice: &VoiceSnapshot,
        etat: &EtatMateriel,
        apply: &mut bool,
        restart: &mut bool,
    ) {
        // Le micro qui sature à la source : ce que sa carte son a coupé ne se
        // rattrape plus, ni par la compression, ni par le gain.
        if self.vocal.alerte_saturation.is_some_and(|t| t.elapsed() < ALERTE_SATURATION) {
            ui::bandeau(
                ui,
                Ton::Alerte,
                "Ton micro sature avant même d'arriver dans ki-chat : quand tu parles fort, sa carte son coupe \
                 le haut de ta voix. Baisse son gain, ou clique « Régler mon micro ».",
            );
            ui.add_space(espace::L);
        }
        if etat.entree_repli {
            let nom = etat.entree_nom.as_deref().unwrap_or("?");
            ui::bandeau(
                ui,
                Ton::Alerte,
                &format!("Ton micro réglé est introuvable : ces gains sont ceux de « {nom} », le micro par défaut de Windows."),
            );
            ui.add_space(espace::L);
        }
        if let Some(e) = &etat.derniere_erreur {
            ui::bandeau(ui, Ton::Alerte, e);
            ui.add_space(espace::L);
        }
        en_colonnes(ui, |ui, colonne| {
            if colonne == 0 {
                titre_explique(
                    ui,
                    "Lequel",
                    "« Défaut du système » suit le micro par défaut de Windows — pas celui de communication, que \
                     prend Discord. Choisis ton casque pour que ki-chat le garde quoi que Windows désigne.",
                );
                ui.horizontal(|ui| {
                    let micros = self.input_devices.clone();
                    *restart |= combo_peripherique(ui, "input_dev", &micros, &mut self.audio.pref_input);
                    self.bouton_actualiser(ui);
                });
                ui.add_space(espace::XL);
                self.marge_ui(ui, voice);
            } else {
                self.gains_ui(ui, voice, etat, apply);
            }
        });
    }

    /// Ce que la carte son livre, et la place qui reste avant la saturation.
    fn marge_ui(&mut self, ui: &mut egui::Ui, voice: &VoiceSnapshot) {
        titre_explique(
            ui,
            "Ce qu'il capte",
            "Ton micro tel que la carte son le livre. Parle fort : la barre doit s'arrêter avant le repère. Tout au \
             bout, c'est la saturation.",
        );
        // La page dessine toutes les 33 ms, le moteur mesure toutes les
        // 20 ms : sans retenue, un cri court échappait à la jauge une fois
        // sur deux.
        let maintenant = Instant::now();
        let crete = match self.vocal.marge_crete {
            Some((c, quand)) if c >= voice.stats.crete_brute && maintenant - quand < RETENUE_MARGE => c,
            _ => {
                self.vocal.marge_crete = Some((voice.stats.crete_brute, maintenant));
                voice.stats.crete_brute
            }
        };
        let crete_db = en_db(crete);
        let (couleur, mot) = if !voice.engine_up {
            (theme::BG_ACTIVE, "vocal inactif".to_string())
        } else if crete >= 0.985 || voice.stats.micro_sature {
            (DANGER, "saturé".into())
        } else if crete < 0.001 {
            (SPEAK, "silence".into())
        } else {
            (if crete_db > CIBLE_DB { WARN } else { SPEAK }, format!("{crete_db:+.0} dB"))
        };
        ui.horizontal(|ui| {
            let largeur = (ui.available_width() - 90.0).max(100.0);
            ui::meter_with_threshold(
                ui,
                ((crete_db + 60.0) / 60.0).clamp(0.0, 1.0),
                Some((CIBLE_DB + 60.0) / 60.0),
                Vec2::new(largeur, 10.0),
                couleur,
            );
            ui.label(Texte::Aide.riche(ui, mot));
        });
        ui.add_space(espace::L);
    }

    fn gains_ui(&mut self, ui: &mut egui::Ui, voice: &VoiceSnapshot, etat: &EtatMateriel, apply: &mut bool) {
        let materiel = Materiel::global();
        titre_explique(
            ui,
            "Son gain",
            "Il règle ta marge avant la saturation, et ce qui franchit la porte de bruit. Pas ton volume chez les \
             autres : le gain automatique le compense. Pour être plus fort, va dans « Les autres ».",
        );
        let Some(niveau) = etat.entree.clone().filter(|_| etat.disponible) else {
            let mot = if !cfg!(windows) {
                "Les gains de la carte son se règlent depuis Windows seulement."
            } else if !etat.disponible {
                "Lecture des gains de la carte son…"
            } else if etat.entree_nom.is_none() {
                "Micro introuvable : rien à régler tant qu'il n'est pas branché."
            } else {
                "Les gains de ce micro ne se règlent pas d'ici."
            };
            ui.add(egui::Label::new(Texte::Aide.riche(ui, mot)).wrap());
            if cfg!(windows) && etat.disponible {
                ui.add_space(espace::M);
                if ui::Bouton::new("Ouvrir les réglages de Windows").icone(Icon::Gear).show(ui).clicked() {
                    ouvrir_reglage_micro_windows();
                }
            }
            return;
        };
        // La position dans la plage de la carte : c'est elle qui dit « au
        // maximum », pas le chiffre en dB.
        let etendue = niveau.max_db - niveau.min_db;
        let position = if etendue > 0.0 { ((niveau.db - niveau.min_db) / etendue).clamp(0.0, 1.0) } else { 0.0 };
        let amplis_db: f32 = etat.amplis.iter().map(|g| g.db).sum();
        let total = niveau.db + amplis_db;

        let mut pct = niveau.scalaire * 100.0;
        let aide = format!("{:+.1} dB sur la carte. C'est le volume du micro dans Windows.", niveau.db);
        if (Reglette { aide: &aide, ..Reglette::pour_cent("Gain du micro", 100.0) }).show(ui, &mut pct) {
            materiel.ordonner(Ordre::NiveauMicro(pct / 100.0));
            if self.audio.niveau_micro_garde.is_some() {
                self.audio.niveau_micro_garde = Some(pct / 100.0);
            }
        }
        for g in &etat.amplis {
            let mut v = g.db;
            let aide = format!("« {} » : un gain en plus, caché dans le panneau de Windows.", g.nom);
            let reglette = Reglette {
                libelle: "Amplification",
                aide: &aide,
                plage: g.min_db..=g.max_db,
                pas: if g.pas_db > 0.0 { g.pas_db } else { 1.0 },
                repos: None,
                origine: g.min_db,
                valeur: |v| format!("{v:+.0} dB"),
            };
            if ui.push_id(&g.id, |ui| reglette.show(ui, &mut v)).inner {
                materiel.ordonner(Ordre::Ampli { id: g.id.clone(), db: v });
            }
        }
        // Le pré-ampli s'ajoute au gain de la carte avant la porte et les
        // seuils ; caché quand le gain automatique est allumé, il n'en
        // agissait pas moins.
        if self.audio.agc && (self.audio.input_gain - 1.0).abs() > 0.01 {
            let mut pct = self.audio.input_gain * 100.0;
            let aide = "Un gain dans ki-chat, avant la porte et la « voix d'à côté ». Avec le gain automatique il ne \
                        te rend pas plus fort : 100 % est la bonne valeur.";
            if (Reglette { aide, repos: Some(100.0), ..Reglette::pour_cent("Pré-ampli", 200.0) }).show(ui, &mut pct) {
                self.audio.input_gain = pct / 100.0;
                *apply = true;
            }
        }
        let mut garder = self.audio.niveau_micro_garde.is_some();
        if bascule(
            ui,
            &mut garder,
            "Garder ce gain",
            "Si un autre programme le change — la voix d'un jeu, le logiciel de la carte son, un appel dans le \
             navigateur —, ki-chat le remet aussitôt. Pour le changer, utilise le curseur d'ici.",
        ) {
            self.audio.niveau_micro_garde = garder.then_some(niveau.scalaire);
        }
        // Le piège : monter ces gains pour « parler plus fort ».
        if amplis_db > GAIN_TROP_DB || position >= NIVEAU_AU_MAX {
            let constat = if amplis_db > GAIN_TROP_DB {
                format!("{total:+.0} dB de gain, c'est beaucoup")
            } else {
                "Le gain est au maximum de la carte".to_string()
            };
            ui::bandeau(
                ui,
                Ton::Alerte,
                &format!("{constat} : ta voix sature dès que tu hausses le ton, et le fond de la pièce monte avec elle."),
            );
            ui.add_space(espace::M);
        }
        self.calibrage_ui(ui, voice, total, etat.topologie_lue);
    }

    // --- La prise de parole --------------------------------------------

    /// Quand le micro s'ouvre pour les autres.
    fn panneau_parole(&mut self, ui: &mut egui::Ui, voice: &VoiceSnapshot, apply: &mut bool) {
        en_colonnes(ui, |ui, colonne| {
            if colonne == 0 {
                titre(ui, "Ton micro s'ouvre");
                let modes = [
                    (MicMode::Ptt, "Push-to-talk"),
                    (MicMode::Vad, "À la voix"),
                    (MicMode::Open, "Toujours ouvert"),
                ];
                *apply |= ui::pastilles(ui, &mut self.audio.mode, &modes);
                ui.add_space(espace::L);
                match self.audio.mode {
                    MicMode::Ptt => self.reglages_touche(ui),
                    MicMode::Vad => self.reglages_a_la_voix(ui, voice, apply),
                    MicMode::Open => {
                        ui.label(Texte::Aide.riche(ui, "Les autres t'entendent en permanence."));
                    }
                }
            } else {
                titre_explique(
                    ui,
                    "Raccourcis",
                    "Ils marchent même en jeu, fenêtre au second plan : une pression bascule.",
                );
                let touche_ptt = (self.audio.mode == MicMode::Ptt).then_some(self.audio.ptt_key);
                for (nom, id, choix) in [
                    ("Couper le micro", "hotkey_micro", &mut self.audio.hotkey_micro),
                    ("Me rendre sourd", "hotkey_sourd", &mut self.audio.hotkey_sourd),
                ] {
                    choix_de_touche(ui, id, nom, choix);
                    if choix.is_some() && *choix == touche_ptt {
                        ui.label(Texte::Aide.riche_ton(ui, Ton::Alerte, "C'est la touche qui ouvre déjà ton micro."));
                    }
                    ui.add_space(espace::M);
                }
            }
        });
        ui.add_space(espace::L);
        titre_explique(
            ui,
            "Voix d'à côté",
            "La personne assise près de toi n'ouvre plus ton micro, et le gain automatique ne la remonte plus.",
        );
        self.voisine_ui(ui, voice, apply);
    }

    fn reglages_touche(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(Texte::Corps.riche(ui, "Touche"));
            egui::ComboBox::from_id_salt("reglages_ptt_key")
                .width(160.0)
                .selected_text(RichText::new(self.audio.ptt_key.label()).color(TEXT))
                .show_ui(ui, |ui| {
                    for key in PttKey::ALL {
                        ui.selectable_value(&mut self.audio.ptt_key, key, key.label());
                    }
                });
        });
        ui.add_space(espace::L);
        let mut ms = self.audio.ptt_release_ms as f32;
        if (Reglette {
            pas: 25.0,
            valeur: |v| format!("{v:.0} ms"),
            aide: "Le micro reste ouvert un instant après la touche : la fin de tes mots passe.",
            ..Reglette::pour_cent("Relâchement", 500.0)
        })
        .show(ui, &mut ms)
        {
            self.audio.ptt_release_ms = ms as u32;
        }
    }

    fn reglages_a_la_voix(&mut self, ui: &mut egui::Ui, voice: &VoiceSnapshot, apply: &mut bool) {
        let stats = &voice.stats;
        *apply |= bascule(
            ui,
            &mut self.audio.vad_neural,
            "Reconnaître la parole",
            "Un réseau de neurones (Silero) : un clavier, une respiration ou un souffle ne sont plus pris pour une \
             voix. Il reconnaît de la parole, pas la tienne : pour quelqu'un près de toi, c'est « Voix d'à côté ».",
        );
        match stats.silero_etat {
            ki_voice::SILERO_ECHEC if self.audio.vad_neural => {
                ui::bandeau(
                    ui,
                    Ton::Alerte,
                    "Le réseau Silero n'a pas pu se charger : ton micro s'ouvre au volume (voir le journal audio, \
                     onglet Aide).",
                );
                ui.add_space(espace::M);
            }
            ki_voice::SILERO_CHARGEMENT if self.audio.vad_neural => {
                ui.label(Texte::Aide.riche_ton(ui, Ton::Discret, "chargement du réseau…"));
            }
            _ => {}
        }
        // La jauge montre ce que le réglage juge, et le repère où il est :
        // on glisse l'un en regardant l'autre.
        let (jauge, repere) = if self.audio.vad_neural {
            let fermeture = ki_voice::parole::Decision::seuil_fermeture(self.audio.vad_sens) * 100.0;
            let aide = format!(
                "Plus haut : il faut une parole plus nette. Ouvert, le micro tient jusqu'à {fermeture:.0} %, puis le \
                 maintien."
            );
            let mut pct = self.audio.vad_sens * 100.0;
            if (Reglette { aide: &aide, plage: 20.0..=90.0, origine: 20.0, ..Reglette::pour_cent("Seuil", 90.0) })
                .show(ui, &mut pct)
            {
                self.audio.vad_sens = pct / 100.0;
                *apply = true;
            }
            (stats.vad_prob, self.audio.vad_sens)
        } else {
            let mut pct = self.audio.vad_threshold * 100.0;
            if (Reglette {
                aide: "Le volume à partir duquel ton micro s'ouvre.",
                plage: 0.5..=25.0,
                origine: 0.5,
                pas: 0.1,
                valeur: |v| format!("{v:.1} %"),
                ..Reglette::pour_cent("Seuil", 25.0)
            })
            .show(ui, &mut pct)
            {
                self.audio.vad_threshold = pct / 100.0;
                *apply = true;
            }
            ((stats.niveau_decision * 3.0).min(1.0), (self.audio.vad_threshold * 3.0).min(1.0))
        };
        ui.horizontal(|ui| {
            let ouvert = voice.engine_up && stats.vad_ouvert;
            let largeur = (ui.available_width() - 60.0).max(100.0);
            ui::meter_with_threshold(ui, jauge, Some(repere), Vec2::new(largeur, 8.0), if ouvert { SPEAK } else { TEXT_DIM });
            let (mot, couleur) = if ouvert { ("ouvert", SPEAK) } else { ("fermé", TEXT_DIM) };
            ui.label(Texte::Aide.riche(ui, mot).color(couleur));
        });
        ui.add_space(espace::L);
        let mut ms = self.audio.vad_hangover_ms as f32;
        if (Reglette {
            aide: "Le micro reste ouvert après ta dernière syllabe.",
            plage: 100.0..=1000.0,
            origine: 100.0,
            pas: 50.0,
            valeur: |v| format!("{v:.0} ms"),
            ..Reglette::pour_cent("Maintien", 1000.0)
        })
        .show(ui, &mut ms)
        {
            self.audio.vad_hangover_ms = ms as u32;
            *apply = true;
        }
    }

    // --- Le nettoyage --------------------------------------------------

    /// Ce que ta voix traverse avant de partir.
    fn panneau_nettoyage(&mut self, ui: &mut egui::Ui, voice: &VoiceSnapshot, etat: &EtatMateriel, apply: &mut bool) {
        self.bruit_de_la_g8(ui, etat);
        en_colonnes(ui, |ui, colonne| {
            if colonne == 0 {
                titre_explique(
                    ui,
                    "Le bruit autour de toi",
                    "Le clavier, le ventilateur, la rue. Les voix des gens autour de toi ne sont pas retirées : \
                     c'est « Voix d'à côté », dans Prise de parole.",
                );
                let modes = [
                    (ki_voice::NOISE_OFF, "Laissé"),
                    (ki_voice::NOISE_RNNOISE, "Légère"),
                    (ki_voice::NOISE_DEEP, "Studio"),
                ];
                *apply |= ui::pastilles(ui, &mut self.audio.noise_mode, &modes);
                ui.add_space(espace::S);
                let mot = match self.audio.noise_mode {
                    ki_voice::NOISE_DEEP => {
                        "Efface aussi le clavier pendant que tu parles. 30 ms de retard, environ 10 % d'un cœur."
                    }
                    ki_voice::NOISE_OFF => "Ta voix telle que le micro la capte.",
                    _ => "Sans retard ni charge. Si ton clavier s'entend pendant que tu parles, essaie Studio.",
                };
                ui.add(egui::Label::new(Texte::Aide.riche(ui, mot)).wrap());
                ui.add_space(espace::XL);

                let profondeur = -self.audio.studio.porte.profondeur_db;
                let mut aide = "Sous ce niveau, le son est coupé. 0 % : pas de porte.".to_string();
                if profondeur < 79.0 {
                    aide = format!("Sous ce niveau, le son baisse de {profondeur:.0} dB (réglé dans Ma voix, Studio). 0 % : pas de porte.");
                }
                let mut pct = self.audio.gate_threshold * 100.0;
                if (Reglette {
                    aide: &aide,
                    pas: 0.1,
                    valeur: |v| if v < 0.05 { "éteinte".into() } else { format!("{v:.1} %") },
                    ..Reglette::pour_cent("Porte de bruit", 10.0)
                })
                .show(ui, &mut pct)
                {
                    self.audio.gate_threshold = pct / 100.0;
                    *apply = true;
                }
                if self.audio.gate_threshold > PORTE_HAUTE {
                    ui::bandeau(ui, Ton::Alerte, "Ta porte est haute : elle coupe aussi ta voix quand tu parles doucement. Vise 1 à 2 %.");
                    ui.add_space(espace::M);
                }
                self.calibration_ui(ui, voice.engine_up);
            } else {
                titre(ui, "Ta voix");
                *apply |= bascule(
                    ui,
                    &mut self.audio.agc,
                    "Même volume tout le temps",
                    "Le gain automatique : que tu parles doucement ou fort, les autres t'entendent pareil, au volume \
                     choisi dans « Les autres ».",
                );
                *apply |= bascule(
                    ui,
                    &mut self.audio.aec_on,
                    "Annuler l'écho",
                    "Indispensable sur haut-parleurs : les autres ne s'entendent plus revenir. Inutile au casque.",
                );
                ui.add_space(espace::S);
                titre_explique(
                    ui,
                    "Quand tu cries",
                    "La compression retient tes éclats de voix. Après elle, un limiteur empêche toujours la \
                     saturation.",
                );
                let modes = [
                    (COMPRESSION_AUCUNE, "Aucune"),
                    (COMPRESSION_DOUCE, "Douce"),
                    (COMPRESSION_FORTE, "Forte"),
                    (COMPRESSION_PERSO, "Perso"),
                ];
                *apply |= ui::pastilles(ui, &mut self.audio.compression, &modes);
                ui.add_space(espace::S);
                let mot = match self.audio.compression {
                    COMPRESSION_FORTE => "Tient toute ta voix : pour qui parle fort ou crie souvent.",
                    COMPRESSION_PERSO => "Réglée au chiffre près dans Ma voix, mode Studio.",
                    COMPRESSION_AUCUNE => "Ta voix garde tous ses écarts.",
                    _ => "Ne touche qu'aux éclats : tes cris restent propres chez les autres.",
                };
                ui.add(egui::Label::new(Texte::Aide.riche(ui, mot)).wrap());
            }
        });
    }

    /// La G8 nettoie déjà, et fort, avant ki-chat : le dire là où on cherche
    /// pourquoi sa voix est étouffée.
    fn bruit_de_la_g8(&mut self, ui: &mut egui::Ui, etat: &EtatMateriel) {
        let carte = G8::globale().etat();
        let par_elle = etat.entree_nom.as_deref().is_some_and(|n| n.contains(crate::casque_page::NOM_G8));
        let force = BRUIT_MICRO.force.and_then(|r| carte.valeur(r)).unwrap_or(0.0);
        if !par_elle || !carte.presente || !carte.allume(BRUIT_MICRO.marche) || force < BRUIT_G8_FORT {
            return;
        }
        ui::bandeau(
            ui,
            Ton::Alerte,
            &format!(
                "Ta Sound Blaster G8 réduit déjà le bruit, à {:.0} %, avant ki-chat : ta voix peut en sortir étouffée.",
                force * 100.0
            ),
        );
        ui.add_space(espace::S);
        if ui::Bouton::new("Régler la G8").icone(Icon::Headphones).show(ui).clicked() {
            self.vocal.casque_objet = crate::casque_page::Objet::G8;
            self.reglages_onglet = crate::reglages_ui::Onglet::Casque;
        }
        ui.add_space(espace::XL);
    }

    // --- Les autres ----------------------------------------------------

    /// Ton volume chez eux, et de quoi t'entendre comme eux.
    fn panneau_autres(&mut self, ui: &mut egui::Ui, voice: &VoiceSnapshot, apply: &mut bool) {
        en_colonnes(ui, |ui, colonne| {
            if colonne == 0 {
                titre(ui, "Ton volume chez eux");
                if self.audio.agc {
                    let mut pct = self.audio.agc_target * 100.0;
                    let normal = ki_voice::agc::CIBLE * 100.0;
                    if (Reglette {
                        aide: "Pour être plus fort, c'est ici, pas dans le gain du micro. Double-clic pour revenir à la \
                               valeur conseillée.",
                        plage: 15.0..=50.0,
                        origine: 15.0,
                        repos: Some(normal.round()),
                        ..Reglette::pour_cent("Volume", 50.0)
                    })
                    .show(ui, &mut pct)
                    {
                        self.audio.agc_target = pct / 100.0;
                        *apply = true;
                    }
                } else {
                    let mut pct = self.audio.input_gain * 100.0;
                    if (Reglette {
                        aide: "Le gain automatique est coupé : ton volume suit ce gain, et celui de ton micro.",
                        repos: Some(100.0),
                        ..Reglette::pour_cent("Volume", 200.0)
                    })
                    .show(ui, &mut pct)
                    {
                        self.audio.input_gain = pct / 100.0;
                        *apply = true;
                    }
                }
                if bascule(
                    ui,
                    &mut self.vocal.loopback,
                    "M'écouter en direct",
                    "Ce que les autres reçoivent, avec un peu de retard. Sous un casque fermé, ta voix t'arrive aussi \
                     par les os du crâne : ce retard la double, et la fait paraître plus creuse qu'elle n'est. Rien ne \
                     part vers le salon tant que c'est allumé.",
                ) {
                    *apply = true;
                    if self.vocal.loopback {
                        // Même tampon de lecture : l'un chasse l'autre.
                        if let Some(e) = self.link.engine.lock().unwrap().as_ref() {
                            e.arreter_essai();
                        }
                    }
                }
                if self.vocal.loopback {
                    ui.label(Texte::Aide.riche_ton(ui, Ton::Alerte, "Les autres ne t'entendent pas pendant l'essai."));
                }
            } else {
                titre(ui, "T'entendre comme eux");
                self.essai_voix_ui(ui, voice.engine_up);
            }
        });
    }

    // --- Le dépannage --------------------------------------------------

    fn depannage_ui(&mut self, ui: &mut egui::Ui, restart: &mut bool) {
        egui::CollapsingHeader::new(Texte::Corps.riche_ton(ui, Ton::Discret, "Dépannage"))
            .id_salt("reglages_audio_avance")
            .default_open(false)
            .show(ui, |ui| {
                ui.add_space(espace::M);
                ui.horizontal(|ui| {
                    if ui::Bouton::new("Réinitialiser l'audio").icone(Icon::Refresh).show(ui).clicked() {
                        if let Some(engine) = self.link.engine.lock().unwrap().as_ref() {
                            engine.reset_audio_devices();
                            self.info = Some(
                                "micro et sortie rouverts — comme un débranchement/rebranchement du casque".into(),
                            );
                        }
                    }
                    aide_au_survol(
                        ui,
                        "Si le son part en vrille quand un jeu se lance ou se ferme : rouvre tout, sans toucher au câble.",
                    );
                });
                ui.add_space(espace::L);
                if !cfg!(windows) {
                    return;
                }
                *restart |= bascule(
                    ui,
                    &mut self.audio.native_audio,
                    "Moteur audio natif (recommandé)",
                    "Parle à Windows sans intermédiaire : survit aux jeux qui changent le format audio. À éteindre \
                     seulement si le son se comporte moins bien qu'avant.",
                );
                if !self.audio.native_audio {
                    return;
                }
                *restart |= bascule(
                    ui,
                    &mut self.audio.raw_mic,
                    "Micro brut",
                    "Court-circuite les effets du casque (Sonar, Nahimic, Synapse…) sur le micro. À essayer si le \
                     micro bugue quand un jeu se lance.",
                );
                *restart |= bascule(
                    ui,
                    &mut self.audio.comms_mic,
                    "Partager le micro avec la voix du jeu",
                    "Nécessaire quand la voix intégrée d'un jeu affame le micro. Revers : Windows peut baisser les \
                     autres sons pendant le vocal (Panneau son → Communications → « Ne rien faire »).",
                );
                *restart |= bascule(
                    ui,
                    &mut self.audio.robust_output,
                    "Sortie audio robuste",
                    "Plus de marge, 70 ms de latence en plus : seulement si le docteur audio trouve la carte son à sec.",
                );
            });
    }
}

/// Une touche à choisir, ou aucune.
pub(crate) fn choix_de_touche(ui: &mut egui::Ui, id: &str, nom: &str, choix: &mut Option<PttKey>) {
    ui.horizontal(|ui| {
        ui.label(Texte::Corps.riche(ui, nom));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::ComboBox::from_id_salt(id)
                .width(120.0)
                .selected_text(RichText::new(choix.map(|k| k.label()).unwrap_or("aucune")).color(TEXT))
                .show_ui(ui, |ui| {
                    ui.selectable_value(choix, None, "aucune");
                    for key in PttKey::ALL {
                        ui.selectable_value(choix, Some(key), key.label());
                    }
                });
        });
    });
}

// ---------------------------------------------------------------------
// Les dessins
// ---------------------------------------------------------------------

/// Un micro sur son pied. La grille se remplit avec ta voix : bleue, rouge
/// quand la carte sature ; barrée quand tu es coupé.
fn dessiner_micro(p: &egui::Painter, c: Pos2, s: f32, niveau: f32, sature: bool, coupe: bool) {
    let pt = |x: f32, y: f32| c + Vec2::new(x, y) * s;
    let couleur = if sature { DANGER } else { INFO };
    // Le pied, puis l'étrier.
    p.line_segment([pt(0.0, 36.0), pt(0.0, 58.0)], Stroke::new(5.0 * s, theme::BG_ACTIVE));
    let base = Rect::from_center_size(pt(0.0, 61.0), Vec2::new(58.0, 9.0) * s);
    p.rect_filled(base, CornerRadius::same((4.5 * s) as u8), theme::BG_ACTIVE);
    let etrier: Vec<Pos2> = (0..=24)
        .map(|i| {
            let a = std::f32::consts::PI * i as f32 / 24.0;
            pt(38.0 * a.cos(), 2.0 + 34.0 * a.sin())
        })
        .collect();
    p.add(Shape::line(etrier, Stroke::new(4.0 * s, theme::BORDER_STRONG)));
    // La capsule.
    let capsule = Rect::from_center_size(pt(0.0, -18.0), Vec2::new(54.0, 88.0) * s);
    let rond = CornerRadius::same((27.0 * s) as u8);
    if niveau > 0.03 && !coupe {
        ui::glow(p, capsule.center(), (62.0 + 26.0 * niveau) * s, theme::alpha(couleur, (30.0 + 70.0 * niveau) as u8));
    }
    p.rect_filled(capsule, rond, theme::BG_ACTIVE);
    if niveau > 0.02 && !coupe {
        let plein = Rect::from_min_max(Pos2::new(capsule.left(), capsule.bottom() - capsule.height() * niveau), capsule.max);
        p.with_clip_rect(plein.intersect(p.clip_rect())).rect_filled(capsule, rond, theme::alpha(couleur, 150));
    }
    // La grille : des fentes, plus courtes vers le haut arrondi.
    for i in 0..6 {
        let y = -48.0 + 9.0 * i as f32;
        let demi = if i == 0 { 13.0 } else { 18.0 };
        p.line_segment([pt(-demi, y), pt(demi, y)], Stroke::new(2.0 * s, theme::alpha(theme::BG_DEEP, 190)));
    }
    p.rect_stroke(capsule, rond, Stroke::new(1.0_f32, theme::BORDER_STRONG), StrokeKind::Inside);
    p.line_segment([pt(-27.0, 6.0), pt(27.0, 6.0)], Stroke::new(1.5 * s, theme::BORDER_STRONG));
    p.circle_filled(pt(0.0, 15.0), 2.5 * s, if coupe { DANGER } else { couleur });
    if coupe {
        p.line_segment([pt(-36.0, -58.0), pt(36.0, 24.0)], Stroke::new(8.0 * s, theme::BG_DEEP));
        p.line_segment([pt(-36.0, -58.0), pt(36.0, 24.0)], Stroke::new(4.0 * s, DANGER));
    }
}

/// La prise de parole : une grosse touche. Enfoncée, ta voix passe.
fn dessiner_touche(ui: &egui::Ui, c: Pos2, s: f32, face: Face, ouverte: bool) {
    let enfonce = ui.ctx().animate_bool_with_time(ui.scope_id().with("touche"), ouverte, 0.08);
    let p = ui.painter();
    let couleur = if ouverte { SPEAK } else { TEXT_DIM };
    if enfonce > 0.0 {
        ui::glow(p, c, 96.0 * s, theme::alpha(SPEAK, (56.0 * enfonce) as u8));
    }
    let rond = |r: f32| CornerRadius::same((r * s) as u8);
    let socle = Rect::from_center_size(c + Vec2::new(0.0, 10.0) * s, Vec2::new(132.0, 100.0) * s);
    p.rect_filled(socle, rond(18.0), theme::BG_HOVER);
    let haut = c + Vec2::new(0.0, -6.0 + 9.0 * enfonce) * s;
    let cote = Rect::from_center_size(haut + Vec2::new(0.0, 6.0) * s, Vec2::new(118.0, 92.0) * s);
    p.rect(cote, rond(15.0), theme::BG_ACTIVE, Stroke::new(1.0_f32, theme::BORDER_STRONG), StrokeKind::Inside);
    let dessus = Rect::from_center_size(haut, Vec2::new(98.0, 72.0) * s);
    p.rect_filled(dessus, rond(11.0), theme::melanger(theme::BG_ACTIVE, Color32::WHITE, 0.06));
    match face {
        Face::Touche(nom) => {
            let g = une_ligne(ui, nom, egui::FontId::proportional(17.0 * s), dessus.width() - 8.0);
            let p = ui.painter();
            p.galley_with_override_text_color(haut - g.size() * 0.5, g, couleur);
        }
        Face::Voix(v) => {
            for (i, forme) in [0.45, 0.8, 1.0, 0.7, 0.4].into_iter().enumerate() {
                let h = (6.0 + 40.0 * v.clamp(0.0, 1.0) * forme) * s;
                let barre = Rect::from_center_size(haut + Vec2::new((i as f32 - 2.0) * 13.0 * s, 0.0), Vec2::new(6.0 * s, h));
                p.rect_filled(barre, rond(3.0), couleur);
            }
        }
        Face::Ouvert => {
            icons::draw(p, Rect::from_center_size(haut, Vec2::splat(34.0 * s)), Icon::Mic, couleur);
        }
    }
}

/// Le nettoyage : le son entre plein de bruit à gauche, il ressort propre à
/// droite — autant que le réglage le permet.
fn dessiner_filtre(p: &egui::Painter, c: Pos2, s: f32, bruit: u8, niveau: f32, temps: f32) {
    let pt = |x: f32, y: f32| c + Vec2::new(x, y) * s;
    let pied = [pt(-52.0, 44.0), pt(52.0, 44.0), pt(60.0, 58.0), pt(-60.0, 58.0)];
    p.add(Shape::convex_polygon(coins_ronds(&pied, 5.0 * s), theme::BG_HOVER, Stroke::NONE));
    let boitier = Rect::from_center_size(pt(0.0, -4.0), Vec2::new(156.0, 100.0) * s);
    let rond = |r: f32| CornerRadius::same((r * s) as u8);
    p.rect(boitier, rond(14.0), theme::BG_ACTIVE, Stroke::new(1.0_f32, theme::BORDER_STRONG), StrokeKind::Inside);
    let ecran = boitier.shrink(9.0 * s);
    p.rect_filled(ecran, rond(8.0), theme::BG_DEEP);

    let reste = match bruit {
        ki_voice::NOISE_OFF => 1.0,
        ki_voice::NOISE_DEEP => 0.0,
        _ => 0.3,
    };
    // Au silence, l'image est fixe : elle montre le réglage, pas du son.
    let vif = niveau > 0.03;
    let phase = if vif { temps * 5.0 } else { 0.0 };
    let amplitude = ecran.height() * if vif { 0.16 + 0.14 * niveau } else { 0.16 };
    let trace = |de: usize, a: usize, sale: f32| -> Vec<Pos2> {
        (de..=a)
            .map(|i| {
                let t = i as f32 / 90.0;
                let voix = (t * 19.0 - phase).sin() * (0.65 + 0.35 * (t * 5.0 - phase * 0.4).sin());
                let grain = ((i as f32 * 12.9898).sin() * 43_758.547).fract();
                let y = ecran.center().y + voix * amplitude + grain * sale * ecran.height() * 0.17;
                Pos2::new(ecran.left() + ecran.width() * (0.04 + 0.92 * t), y)
            })
            .collect()
    };
    p.add(Shape::line(trace(0, 45, 1.0), Stroke::new(1.5_f32, TEXT_FAINT)));
    p.add(Shape::line(trace(45, 90, reste), Stroke::new(2.0_f32, if reste < 1.0 { INFO } else { TEXT_FAINT })));
    let milieu = ecran.center().x;
    let trait_ = if reste < 1.0 { theme::alpha(ACCENT, 170) } else { theme::BORDER_STRONG };
    p.line_segment([Pos2::new(milieu, ecran.top()), Pos2::new(milieu, ecran.bottom())], Stroke::new(1.5_f32, trait_));
}
