//! La page Micro des réglages : ce que les autres reçoivent de toi.
//!
//! Rangée comme le son circule : ton micro, son niveau, quand il s'ouvre, ce
//! que ta voix traverse avant de partir. En tête, le réglage conseillé, d'un
//! geste ; ce qui ne sert qu'au dépannage attend, replié, en bas. Ce qu'on
//! entend vit dans la page Casque, ce qui change la voix dans « Ma voix ».

use ki_ui::typo::Texte;
use ki_ui::jetons::{espace, texte};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, RichText, Stroke, Vec2};

use crate::icons::Icon;
use crate::audio::ReglagesAudio;
use crate::ptt::PttKey;
use crate::theme::{self, ACCENT, DANGER, INFO, SPEAK, TEXT, TEXT_DIM, TEXT_FAINT, WARN};
use crate::ui::{self, Ton};
use crate::{KiApp, MicMode, VoiceSnapshot};
use ki_voice::dynamique::{COMPRESSION_AUCUNE, COMPRESSION_DOUCE, COMPRESSION_FORTE, COMPRESSION_PERSO};
use ki_voice::egaliseur;
use ki_voice::spectre::{self, NB_TIERS, TIERS};
use ki_voice::{EtatEssai, VersionEssai, ESSAI_SECONDES};

/// La présence (écart moyen à une voix moyenne sur 1,25 à 6,3 kHz) en
/// dessous de laquelle la voix n'est plus « claire », puis plus seulement
/// « un peu sourde ». Et le grondement (100 à 160 Hz) qui fait
/// « caverneux ». La correction ne se propose qu'au-delà : en deçà, elle ne
/// ferait que courir après la position du micro d'un essai à l'autre.
const CLAIRE_DB: f32 = -5.0;
const SOURDE_DB: f32 = -10.0;
const GRONDEMENT_DB: f32 = 6.0;

/// Au-delà de ce seuil (-30 dBFS), la porte mord sur une voix douce : à
/// -24 dBFS, elle fermait sur une trame parlée sur six.
const PORTE_HAUTE: f32 = 0.0316;
/// Où le réglage conseillé ramène une porte trop haute (-36 dBFS).
const PORTE_DOUCE: f32 = 0.016;

/// Combien de temps l'alerte de saturation reste affichée après la dernière
/// trame saturée : assez pour la lire, et qu'elle ne clignote pas entre deux
/// phrases.
const ALERTE_SATURATION: Duration = Duration::from_secs(12);

/// Les mêmes réglages, le micro mis comme on le conseille. « Légère » suffit :
/// un clavier ou des mains qui claquent n'ouvrent pas le micro, et elle ne
/// retarde presque pas la voix. Qui a choisi Studio le garde.
fn conseil(r: &ReglagesAudio) -> ReglagesAudio {
    ReglagesAudio {
        noise_mode: r.noise_mode.max(ki_voice::NOISE_RNNOISE),
        agc: true,
        agc_target: ki_voice::agc::CIBLE,
        input_gain: 1.0,
        gate_threshold: if r.gate_threshold > PORTE_HAUTE { PORTE_DOUCE } else { r.gate_threshold },
        compression: COMPRESSION_DOUCE,
        vad_neural: true,
        vad_sens: r.vad_sens.max(0.5),
        ..r.clone()
    }
}

/// Reprend de `de` ce que le conseil touche, et rien d'autre.
fn poser_le_micro(r: &mut ReglagesAudio, de: &ReglagesAudio) {
    r.noise_mode = de.noise_mode;
    r.agc = de.agc;
    r.agc_target = de.agc_target;
    r.input_gain = de.input_gain;
    r.gate_threshold = de.gate_threshold;
    r.compression = de.compression;
    r.vad_neural = de.vad_neural;
    r.vad_sens = de.vad_sens;
}

/// Ce que le réglage conseillé changerait, en mots. « Ton volume » à
/// quelques points près n'en est pas un écart : c'est un goût.
fn ecarts_au_conseil(r: &ReglagesAudio) -> Vec<&'static str> {
    let c = conseil(r);
    [
        (r.noise_mode != c.noise_mode, "la suppression de bruit passe en Légère"),
        (!r.agc, "le gain automatique s'allume"),
        ((r.agc_target - c.agc_target).abs() > 0.05, "« Ton volume » revient à 30 %"),
        ((r.input_gain - 1.0).abs() > 0.1, "le pré-ampli revient à 100 %"),
        (r.gate_threshold != c.gate_threshold, "la porte de bruit baisse"),
        (r.compression != c.compression, "la compression passe en Douce"),
        (r.mode == MicMode::Vad && !r.vad_neural, "la détection de la voix devient neuronale"),
        (r.mode == MicMode::Vad && r.vad_sens < c.vad_sens, "le micro s'ouvre moins facilement au bruit"),
    ]
    .into_iter()
    .filter_map(|(ecart, mots)| ecart.then_some(mots))
    .collect()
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
        let engine_up = voice.engine_up;
        let stats = &voice.stats;
        if stats.micro_sature {
            self.vocal.alerte_saturation = Some(Instant::now());
        }

        self.conseil_ui(ui, apply);

        // --- Micro ----------------------------------------------------
        ui::section(
            ui,
            Icon::Mic,
            "Micro",
            Some("Ce que capte ton micro, et comment tu t'entends."),
            |ui| {
                ui::ligne(ui, "Périphérique", |ui| {
                    ui.horizontal(|ui| {
                        let devices = self.input_devices.clone();
                        *restart |= combo_peripherique(ui, "input_dev", &devices, &mut self.audio.pref_input);
                        self.bouton_actualiser(ui);
                    });
                    if self.audio.pref_input.is_none() {
                        ui::precision(
                            ui,
                            "Le défaut de Windows — pas celui de communication, que suit \
                             Discord. Choisis ton casque pour que ki-chat le prenne quoi que \
                             Windows désigne.",
                        );
                    }
                });

                ui::ligne(ui, "Niveau", |ui| {
                    ui.horizontal(|ui| {
                        // En activation vocale, c'est la décision du moteur
                        // (hystérésis et maintien compris) qui allume le
                        // voyant — pas la probabilité seule : le micro peut
                        // encore émettre quand la jauge est repassée sous le
                        // repère.
                        let parle = if self.audio.mode == MicMode::Vad {
                            stats.vad_ouvert
                        } else {
                            stats.mic_peak > 0.01
                        };
                        let couleur = if !engine_up {
                            theme::BG_ACTIVE
                        } else if stats.micro_sature {
                            DANGER
                        } else if parle {
                            SPEAK
                        } else {
                            TEXT_DIM
                        };
                        // En détection par seuil, le repère est le seuil, et
                        // la jauge montre le niveau que le seuil juge (avant
                        // le gain automatique) ; en détection neuronale, le
                        // repère est sur la jauge de parole.
                        let par_seuil = self.audio.mode == MicMode::Vad && !self.audio.vad_neural;
                        let repere = par_seuil.then(|| (self.audio.vad_threshold * 3.0).min(1.0));
                        let niveau = if par_seuil { stats.niveau_decision } else { stats.mic_peak };
                        let largeur = (ui.available_width() - 80.0).clamp(120.0, 300.0);
                        ui::meter_with_threshold(
                            ui,
                            (niveau * 3.0).min(1.0),
                            repere,
                            Vec2::new(largeur, 10.0),
                            couleur,
                        );
                        if !engine_up {
                            ui.label(Texte::Aide.riche_ton(ui, Ton::Alerte, "vocal inactif"));
                        } else if stats.micro_sature {
                            ui.label(Texte::Aide.gras_ton(ui, Ton::Danger, "saturé"));
                        }
                    });
                });

                // Le micro qui sature à la source : ce que sa carte son a
                // coupé ne se rattrape plus, ni par la compression, ni par le
                // gain. Dit clairement, avec le chemin du remède.
                if self.vocal.alerte_saturation.is_some_and(|t| t.elapsed() < ALERTE_SATURATION) {
                    ui::bandeau(
                        ui,
                        Ton::Alerte,
                        "Ton micro sature avant même d'arriver dans ki-chat : quand tu parles fort, sa carte \
                         son coupe le haut de ta voix. Baisse son niveau dans Windows (ou sa molette sur le \
                         casque) jusqu'à ce que « saturé » ne s'allume plus — le gain automatique remontera \
                         le reste.",
                    );
                    if cfg!(windows) {
                        ui.add_space(espace::S);
                        if ui::Bouton::new("Ouvrir le réglage du micro dans Windows").icone(Icon::Gear).show(ui)
                            .clicked()
                        {
                            ouvrir_reglage_micro_windows();
                        }
                    }
                    ui.add_space(espace::L);
                }

                ui::ligne(ui, "Tester", |ui| {
                    if ui::interrupteur(ui, &mut self.vocal.loopback, "M'écouter").changed() {
                        *apply = true;
                        if self.vocal.loopback {
                            // Même tampon de lecture : l'un chasse l'autre.
                            if let Some(e) = self.link.engine.lock().unwrap().as_ref() {
                                e.arreter_essai();
                            }
                        }
                    }
                    if self.vocal.loopback {
                        ui.label(
                            Texte::Aide.riche_ton(ui, Ton::Alerte, "les autres ne t'entendent pas pendant l'essai"),
                        );
                    }
                    ui::precision(
                        ui,
                        "En direct, traitement et codec compris — avec un peu de retard. Sous \
                         un casque fermé, ta voix t'arrive aussi par les os du crâne : ce \
                         retard la double et la fait paraître plus creuse qu'elle n'est. L'essai \
                         est privé — rien ne part vers le salon tant qu'il tourne.",
                    );
                    ui.add_space(espace::M);
                    self.essai_voix_ui(ui, engine_up);
                });
            },
        );

        self.niveau_du_micro(ui, voice, apply);

        // --- Prise de parole ------------------------------------------
        ui::section(
            ui,
            Icon::Chat,
            "Prise de parole",
            Some("Quand ton micro s'ouvre pour les autres."),
            |ui| {
                ui::ligne(ui, "Mode", |ui| {
                    if ui::segmente(
                        ui,
                        &mut self.audio.mode,
                        &[
                            (MicMode::Open, "Ouvert"),
                            (MicMode::Ptt, "Push-to-talk"),
                            (MicMode::Vad, "À la voix"),
                        ],
                    ) {
                        *apply = true;
                    }
                    ui::precision(
                        ui,
                        match self.audio.mode {
                            MicMode::Open => "Ton micro émet en permanence.",
                            MicMode::Ptt => "Ton micro s'ouvre tant que tu tiens la touche.",
                            MicMode::Vad => "Ton micro s'ouvre quand tu parles.",
                        },
                    );
                });
                match self.audio.mode {
                    MicMode::Ptt => {
                        ui::ligne(ui, "Touche", |ui| {
                            egui::ComboBox::from_id_salt("reglages_ptt_key")
                                .width(160.0)
                                .selected_text(RichText::new(self.audio.ptt_key.label()).color(TEXT))
                                .show_ui(ui, |ui| {
                                    for key in PttKey::ALL {
                                        ui.selectable_value(&mut self.audio.ptt_key, key, key.label());
                                    }
                                });
                        });
                        ui::ligne(ui, "Relâchement", |ui| {
                            let mut ms = self.audio.ptt_release_ms as f32;
                            if curseur(ui, &mut ms, 0.0..=500.0, " ms", Some(25.0)) {
                                self.audio.ptt_release_ms = ms as u32;
                            }
                            ui::precision(ui, "Le micro reste ouvert un instant après la touche.");
                        });
                    }
                    MicMode::Vad => {
                        ui::ligne(ui, "Détection", |ui| {
                            if ui::interrupteur(ui, &mut self.audio.vad_neural, "Neuronale (Silero)")
                                .changed()
                            {
                                *apply = true;
                            }
                            ui::precision(
                                ui,
                                "Un clavier, une respiration ou un souffle ne sont plus pris \
                                 pour une voix. Elle reconnaît de la parole, pas la tienne : \
                                 quelqu'un qui parle près de ton micro l'ouvre aussi — c'est le \
                                 rôle de « Voix d'à côté », plus bas.",
                            );
                            match stats.silero_etat {
                                ki_voice::SILERO_ECHEC if self.audio.vad_neural => {
                                    ui::bandeau(
                                        ui,
                                        Ton::Alerte,
                                        "Le réseau Silero n'a pas pu se charger : la détection se fait au \
                                         seuil d'amplitude (voir le journal audio, onglet Aide).",
                                    );
                                }
                                ki_voice::SILERO_CHARGEMENT if self.audio.vad_neural => {
                                    ui.label(Texte::Aide.riche_ton(ui, Ton::Discret, "chargement du réseau…"));
                                }
                                _ => {}
                            }
                        });
                        if self.audio.vad_neural {
                            ui::ligne(ui, "Seuil de parole", |ui| {
                                let mut pct = self.audio.vad_sens * 100.0;
                                if curseur(ui, &mut pct, 20.0..=90.0, " %", Some(1.0)) {
                                    self.audio.vad_sens = pct / 100.0;
                                    *apply = true;
                                }
                                ui.add_space(espace::XS);
                                let prob = stats.vad_prob;
                                let largeur = (ui.available_width() - 80.0).clamp(120.0, 300.0);
                                ui.horizontal(|ui| {
                                    ui::meter_with_threshold(
                                        ui,
                                        prob,
                                        Some(self.audio.vad_sens),
                                        Vec2::new(largeur, 8.0),
                                        if engine_up && stats.vad_ouvert { SPEAK } else { TEXT_DIM },
                                    );
                                    if engine_up {
                                        let (texte, couleur) =
                                            if stats.vad_ouvert { ("micro ouvert", SPEAK) } else { ("fermé", TEXT_DIM) };
                                        ui.label(RichText::new(texte).color(couleur).size(texte::PETIT));
                                    }
                                });
                                ui::precision(
                                    ui,
                                    &format!(
                                        "Plus haut : il faut une parole plus nette pour ouvrir — ça \
                                         n'écarte pas une autre personne. Ouvert, le micro tient \
                                         jusqu'à {:.0} %, puis le maintien.",
                                        ki_voice::parole::Decision::seuil_fermeture(self.audio.vad_sens) * 100.0
                                    ),
                                );
                            });
                        } else {
                            ui::ligne(ui, "Seuil", |ui| {
                                let mut pct = self.audio.vad_threshold * 100.0;
                                if curseur(ui, &mut pct, 0.5..=25.0, " %", None) {
                                    self.audio.vad_threshold = pct / 100.0;
                                    *apply = true;
                                }
                                ui::precision(ui, "Le repère orange sur la jauge du micro.");
                            });
                        }
                        ui::ligne(ui, "Maintien", |ui| {
                            let mut ms = self.audio.vad_hangover_ms as f32;
                            if curseur(ui, &mut ms, 100.0..=1000.0, " ms", Some(50.0)) {
                                self.audio.vad_hangover_ms = ms as u32;
                                *apply = true;
                            }
                            ui::precision(ui, "Le micro reste ouvert après ta dernière syllabe.");
                        });
                    }
                    MicMode::Open => {}
                }
                ui::ligne(ui, "Voix d'à côté", |ui| {
                    self.voisine_ui(ui, voice, apply);
                });
                ui::ligne(ui, "Raccourcis", |ui| {
                    let touche_ptt = (self.audio.mode == MicMode::Ptt).then_some(self.audio.ptt_key);
                    for (intitule, salt, choix) in [
                        ("Couper le micro", "hotkey_micro", &mut self.audio.hotkey_micro),
                        ("Me rendre sourd", "hotkey_sourd", &mut self.audio.hotkey_sourd),
                    ] {
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(
                                Vec2::new(118.0, 22.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.set_min_width(118.0);
                                    ui.label(Texte::Libelle.riche_ton(ui, Ton::Neutre, intitule));
                                },
                            );
                            let actuel = choix.map(|k| k.label()).unwrap_or("aucun");
                            egui::ComboBox::from_id_salt(salt)
                                .width(120.0)
                                .selected_text(RichText::new(actuel).color(TEXT))
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(choix, None, "aucun");
                                    for key in PttKey::ALL {
                                        ui.selectable_value(choix, Some(key), key.label());
                                    }
                                });
                            if choix.is_some() && *choix == touche_ptt {
                                ui.label(
                                    Texte::Aide.riche_ton(ui, Ton::Alerte, "c'est la touche du push-to-talk"),
                                );
                            }
                        });
                        ui.add_space(espace::XS);
                    }
                    ui::precision(
                        ui,
                        "Ils marchent même en jeu, fenêtre au second plan : une pression \
                         bascule.",
                    );
                });
            },
        );

        // --- Traitement de la voix ------------------------------------
        ui::section(
            ui,
            Icon::Sliders,
            "Traitement de la voix",
            Some(
                "Ce que ta voix traverse avant de partir — dans l'ordre réel : écho, pré-ampli, \
                 suppression de bruit, voix d'à côté, porte, égaliseur, gain automatique, \
                 compression. En bout de chaîne, un limiteur, toujours là, empêche toute \
                 saturation.",
            ),
            |ui| {
                ui::ligne(ui, "Suppression de bruit", |ui| {
                    if ui::segmente(
                        ui,
                        &mut self.audio.noise_mode,
                        &[
                            (ki_voice::NOISE_OFF, "Aucune"),
                            (ki_voice::NOISE_RNNOISE, "Légère"),
                            (ki_voice::NOISE_DEEP, "Studio"),
                        ],
                    ) {
                        *apply = true;
                    }
                    ui::precision(
                        ui,
                        match self.audio.noise_mode {
                            ki_voice::NOISE_DEEP => {
                                "DeepFilterNet3 : clavier, ventilo et bruits de fond effacés, \
                                 100 % local, 30 ms de plus et environ 10 % d'un cœur du \
                                 processeur. Les voix autour de toi ne sont pas retirées : \
                                 c'est « Voix d'à côté », plus haut."
                            }
                            ki_voice::NOISE_OFF => "Ta voix telle que le micro la capte.",
                            _ => {
                                "RNNoise : sans retard ni charge. En mode « À la voix », un \
                                 clavier seul n'ouvre pas le micro. S'il s'entend pendant que \
                                 tu parles, essaie Studio. Les voix autour de toi ne sont pas \
                                 retirées : c'est « Voix d'à côté », plus haut."
                            }
                        },
                    );
                });

                ui::ligne(ui, "Compression", |ui| {
                    if ui::segmente(
                        ui,
                        &mut self.audio.compression,
                        &[
                            (COMPRESSION_AUCUNE, "Aucune"),
                            (COMPRESSION_DOUCE, "Douce"),
                            (COMPRESSION_FORTE, "Forte"),
                            (COMPRESSION_PERSO, "Perso"),
                        ],
                    ) {
                        *apply = true;
                    }
                    ui::precision(
                        ui,
                        match self.audio.compression {
                            COMPRESSION_FORTE => {
                                "Tient toute ta voix : pour qui parle fort ou crie souvent."
                            }
                            COMPRESSION_PERSO => {
                                "Réglée au chiffre près dans la page Ma voix, mode studio."
                            }
                            COMPRESSION_AUCUNE => {
                                "Ta voix garde toute sa dynamique ; le limiteur empêche quand \
                                 même la saturation."
                            }
                            _ => {
                                "Ne touche qu'aux éclats : quand tu cries, ta voix reste propre \
                                 chez les autres."
                            }
                        },
                    );
                });

                ui::ligne(ui, "Gain automatique", |ui| {
                    if ui::interrupteur(ui, &mut self.audio.agc, "Garder ma voix au même volume").changed() {
                        *apply = true;
                    }
                    ui::precision(
                        ui,
                        "Que tu parles doucement ou fort, les autres t'entendent pareil — au volume \
                         choisi dans « Ton volume », plus haut.",
                    );
                });

                ui::ligne(ui, "Porte de bruit", |ui| {
                    let mut pct = self.audio.gate_threshold * 100.0;
                    if curseur(ui, &mut pct, 0.0..=10.0, " %", None) {
                        self.audio.gate_threshold = pct / 100.0;
                        *apply = true;
                    }
                    let profondeur = self.audio.studio.porte.profondeur_db;
                    if profondeur > -79.0 {
                        ui::precision(
                            ui,
                            &format!(
                                "Sous ce niveau, le son baisse de {:.0} dB (profondeur réglée en mode \
                                 Studio, page Ma voix) ; 0 % la désactive. Mesuré avant le gain \
                                 automatique.",
                                -profondeur
                            ),
                        );
                    } else {
                        ui::precision(
                            ui,
                            "Coupe ce qui reste sous ce niveau, mesuré avant le gain automatique ; \
                             0 % la désactive.",
                        );
                    }
                    if self.audio.gate_threshold > PORTE_HAUTE {
                        ui.add_space(espace::XS);
                        ui::bandeau(
                            ui,
                            Ton::Alerte,
                            "Ta porte est réglée haut : quand tu parles doucement, elle coupe aussi ta \
                             voix. Vise 1 à 2 %.",
                        );
                    }
                    ui.add_space(espace::XS);
                    self.calibration_ui(ui, engine_up);
                });

                ui::ligne(ui, "Écho", |ui| {
                    if ui::interrupteur(ui, &mut self.audio.aec_on, "Annulation d'écho").changed() {
                        *apply = true;
                    }
                    ui::precision(
                        ui,
                        "Indispensable sur haut-parleurs : les autres ne s'entendent plus \
                         revenir. Sans effet notable au casque.",
                    );
                });
            },
        );

        // --- Avancé ---------------------------------------------------
        egui::CollapsingHeader::new(
            Texte::Corps.riche_ton(ui, Ton::Discret, "Avancé — moteur et dépannage"),
        )
        .id_salt("reglages_audio_avance")
        .default_open(false)
        .show(ui, |ui| {
            ui.add_space(espace::S);
            if ui::Bouton::new("Réinitialiser l'audio").icone(Icon::Refresh).show(ui).clicked() {
                if let Some(engine) = self.link.engine.lock().unwrap().as_ref() {
                    engine.reset_audio_devices();
                    self.info = Some(
                        "micro et sortie rouverts — comme un débranchement/rebranchement du \
                         casque"
                            .into(),
                    );
                }
            }
            ui::precision(
                ui,
                "Si le son part en vrille quand un jeu se lance ou se ferme : rouvre tout, \
                 sans toucher au câble.",
            );
            if cfg!(windows) {
                ui.add_space(espace::L);
                if ui::interrupteur(ui, &mut self.audio.native_audio, "Moteur audio natif (recommandé)")
                    .changed()
                {
                    *restart = true;
                }
                ui::precision(
                    ui,
                    "Parle à Windows sans intermédiaire : survit aux jeux qui changent le \
                     format audio. À décocher seulement si le son se comporte moins bien \
                     qu'avant.",
                );
                if self.audio.native_audio {
                    ui.add_space(espace::L);
                    if ui::interrupteur(ui, &mut self.audio.raw_mic, "Micro brut").changed() {
                        *restart = true;
                    }
                    ui::precision(
                        ui,
                        "Court-circuite les effets du casque (Sonar, Nahimic, Synapse…) sur \
                         le micro. À essayer si le micro bugue quand un jeu se lance.",
                    );
                    ui.add_space(espace::L);
                    if ui::interrupteur(ui, &mut self.audio.comms_mic, "Partager le micro avec la voix du jeu")
                        .changed()
                    {
                        *restart = true;
                    }
                    ui::precision(
                        ui,
                        "Nécessaire quand la voix intégrée d'un jeu affame le micro. Revers : \
                         Windows peut baisser les autres sons pendant le vocal (Panneau son → \
                         Communications → « Ne rien faire »).",
                    );
                    ui.add_space(espace::L);
                    if ui::interrupteur(ui, &mut self.audio.robust_output, "Sortie audio robuste")
                        .changed()
                    {
                        *restart = true;
                    }
                    ui::precision(
                        ui,
                        "Plus de marge, 70 ms de latence en plus : seulement si le docteur \
                         audio trouve la carte son à sec.",
                    );
                }
            }
        });
    }

    /// Le réglage conseillé : ce qui s'en écarte, et de quoi y revenir — ou
    /// en repartir.
    fn conseil_ui(&mut self, ui: &mut egui::Ui, apply: &mut bool) {
        let ecarts = ecarts_au_conseil(&self.audio);
        if ecarts.is_empty() && self.vocal.avant_conseil.is_none() {
            return;
        }
        ui::section(
            ui,
            Icon::Check,
            "Réglage conseillé",
            Some("Celui qui va à presque tous les micros, d'un seul geste."),
            |ui| {
                if ecarts.is_empty() {
                    ui.label(Texte::Libelle.riche_ton(ui, Ton::Accent, "Ton micro est au réglage conseillé."));
                    ui.add_space(espace::S);
                    if ui::Bouton::new("Reprendre mes réglages d'avant").icone(Icon::Refresh).show(ui).clicked() {
                        if let Some(avant) = self.vocal.avant_conseil.take() {
                            poser_le_micro(&mut self.audio, &avant);
                            *apply = true;
                        }
                    }
                    return;
                }
                if ui::Bouton::new("Mettre le réglage conseillé").icone(Icon::Check).principal().show(ui).clicked() {
                    self.vocal.avant_conseil = Some(Box::new(self.audio.clone()));
                    let conseil = conseil(&self.audio);
                    poser_le_micro(&mut self.audio, &conseil);
                    *apply = true;
                }
                ui::precision(
                    ui,
                    &format!(
                        "Ce qui changerait : {}. Ton égaliseur et ton changeur de voix ne bougent \
                         pas, et tu pourras revenir en arrière.",
                        ecarts.join(", ")
                    ),
                );
            },
        );
    }

    /// Le bouton qui relit la liste des périphériques.
    pub(crate) fn bouton_actualiser(&mut self, ui: &mut egui::Ui) {
        if ui::Bouton::icone_seule(Icon::Refresh).bulle("Actualiser la liste des périphériques").show(ui).clicked() {
            let (inputs, outputs) = ki_voice::list_devices();
            self.input_devices = inputs;
            self.output_devices = outputs;
        }
    }

    /// « Enregistrer et réécouter » : quelques secondes de sa voix, rejouées
    /// d'une traite — ce que les autres reçoivent, puis son micro brut au
    /// même volume. Sans le retard de « M'écouter », on juge sa voix telle
    /// qu'elle est.
    pub(crate) fn essai_voix_ui(&mut self, ui: &mut egui::Ui, engine_up: bool) {
        enum Geste {
            Enregistrer,
            Rejouer(VersionEssai),
            Arreter,
        }
        let etat = if engine_up {
            self.link.engine.lock().unwrap().as_ref().map(|e| e.essai())
        } else {
            None
        };
        let Some(etat) = etat else {
            ui::precision(ui, "L'enregistrement d'essai se fait connecté à un serveur.");
            return;
        };
        let mut geste = None;
        match etat {
            EtatEssai::Vide => {
                if ui::Bouton::new(&format!("Enregistrer {ESSAI_SECONDES} s et réécouter")).icone(Icon::Mic).show(ui)
                    .clicked()
                {
                    geste = Some(Geste::Enregistrer);
                }
            }
            EtatEssai::Enregistre(avancement) => {
                ui.ctx().request_repaint_after(Duration::from_millis(50));
                ui.horizontal(|ui| {
                    ui::meter(ui, avancement, Vec2::new(150.0, 8.0), DANGER);
                    let reste = ((1.0 - avancement) * ESSAI_SECONDES as f32).ceil().max(1.0);
                    ui.label(
                        Texte::Libelle.riche(ui, format!("parle comme en partie… {reste:.0} s")),
                    );
                    if ui::Bouton::icone_seule(Icon::Close).bulle("Annuler").show(ui).clicked() {
                        geste = Some(Geste::Arreter);
                    }
                });
            }
            EtatEssai::Pret { lecture, ecart_db, numero } => {
                if lecture.is_some() {
                    ui.ctx().request_repaint_after(Duration::from_millis(50));
                }
                ui.horizontal_wrapped(|ui| {
                    for (version, libelle) in [
                        (VersionEssai::Envoyee, "Ce que les autres entendent"),
                        (VersionEssai::Brute, "Ton micro brut"),
                    ] {
                        match lecture {
                            Some((v, avancement)) if v == version => {
                                if ui::Bouton::new(libelle).icone(Icon::Pause).show(ui).clicked() {
                                    geste = Some(Geste::Arreter);
                                }
                                ui::meter(ui, avancement, Vec2::new(60.0, 6.0), ACCENT);
                            }
                            _ => {
                                if ui::Bouton::new(libelle).icone(Icon::Play).show(ui).clicked() {
                                    geste = Some(Geste::Rejouer(version));
                                }
                            }
                        }
                    }
                    if ui::Bouton::icone_seule(Icon::Repeat).bulle("Recommencer l'enregistrement").show(ui).clicked() {
                        geste = Some(Geste::Enregistrer);
                    }
                });
                self.volume_de_l_essai(ui, ecart_db);
                self.clarte_de_l_essai(ui, numero);
            }
        }
        ui::precision(
            ui,
            &format!(
                "Parle {ESSAI_SECONDES} s comme en partie : ki-chat te rejoue ce que les autres \
                 reçoivent, sans retard. Puis compare à ton micro brut, remis au même volume — \
                 ce qui sonne creux dans le premier et pas dans le second vient des réglages. \
                 Personne ne t'entend dans ki-chat pendant l'enregistrement{}."
                , if self.audio.micro_jeux { " (le micro des jeux, lui, continue)" } else { "" }
            ),
        );
        match geste {
            Some(Geste::Enregistrer) => {
                if self.vocal.loopback {
                    self.vocal.loopback = false;
                    self.apply_audio_settings();
                }
                if let Some(e) = self.link.engine.lock().unwrap().as_ref() {
                    e.enregistrer_essai();
                }
            }
            Some(Geste::Rejouer(version)) => {
                // « M'écouter » rogne le même tampon à 250 ms : on n'entendrait
                // que la fin de l'essai.
                if self.vocal.loopback {
                    self.vocal.loopback = false;
                    self.apply_audio_settings();
                }
                if let Some(e) = self.link.engine.lock().unwrap().as_ref() {
                    e.rejouer_essai(version);
                }
            }
            Some(Geste::Arreter) => {
                if let Some(e) = self.link.engine.lock().unwrap().as_ref() {
                    e.arreter_essai();
                }
            }
            None => {}
        }
    }

    /// La clarté de sa voix d'après l'essai : ses aigus et ses graves face à
    /// une voix moyenne, bruts et envoyés, ce qui retire les aigus — le
    /// micro, l'égaliseur, ou le reste de la chaîne —, et de quoi corriger.
    /// L'essai est gardé en WAV au passage.
    fn clarte_de_l_essai(&mut self, ui: &mut egui::Ui, numero: u64) {
        let (analyse, pcm) = {
            let moteur = self.link.engine.lock().unwrap();
            let Some(e) = moteur.as_ref() else { return };
            let pcm = if numero != self.vocal.essai_garde { e.essai_pcm() } else { None };
            (e.essai_analyse(), pcm)
        };
        if let Some((brute, envoyee)) = pcm {
            self.vocal.essai_garde = numero;
            self.garder_essai(brute, envoyee);
        }
        let Some(analyse) = analyse else { return };
        let (Some(brute), Some(envoyee)) = (&analyse.brute, &analyse.envoyee) else {
            ui::precision(ui, "Pas assez de voix pour juger de ta clarté : parle pendant les 5 secondes.");
            return;
        };
        ui.add_space(espace::S);
        courbe_de_voix(ui, &brute.ecarts_db(), &envoyee.ecarts_db());
        let (presence, graves) = (envoyee.presence_db(), envoyee.graves_db());
        let (mot, couleur) = if presence >= CLAIRE_DB {
            ("claire", SPEAK)
        } else if presence >= SOURDE_DB {
            ("un peu sourde", WARN)
        } else {
            ("étouffée", DANGER)
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(Texte::Libelle.riche(ui, "Ta voix chez les autres :"));
            ui.label(Texte::Libelle.gras(ui, mot).color(couleur));
            ui.label(
                Texte::Libelle.riche(ui, format!(
                    "aigus {presence:+.0} dB, graves {graves:+.0} dB par rapport à une voix moyenne"
                )),
            );
        });
        // Qui retire les aigus : le micro, l'égaliseur, ou le reste.
        let avant_eq = brute.presence_db();
        let apres_eq = brute.filtre(|f| egaliseur::reponse_db(&analyse.egaliseur, f)).presence_db();
        let (par_eq, par_chaine) = (apres_eq - avant_eq, presence - apres_eq);
        if presence < CLAIRE_DB {
            if avant_eq < CLAIRE_DB {
                ui::precision(
                    ui,
                    &format!(
                        "Ton micro capte déjà peu d'aigus ({avant_eq:+.0} dB) : ça se joue avant \
                         ki-chat — sa position (la capsule au coin de la bouche, pas sous le \
                         menton), sa mousse, ou l'entrée micro de ta carte son."
                    ),
                );
            }
            if par_eq < -1.5 {
                ui::precision(ui, &format!("Ton égaliseur en retire {:.0} dB.", -par_eq));
            }
            if par_chaine < -3.0 {
                ui::precision(
                    ui,
                    &format!(
                        "Le débruitage ou le codec en retirent {:.0} dB de plus : essaie un autre \
                         débruitage, section Traitement.",
                        -par_chaine
                    ),
                );
            }
        }
        // Le grondement, de 100 à 160 Hz : l'effet de proximité d'un micro
        // tout près de la bouche.
        let grondement = envoyee.ecarts_db()[..3].iter().fold(f32::MIN, |m, e| m.max(*e));
        if grondement > GRONDEMENT_DB {
            ui::precision(
                ui,
                &format!("Du grondement ({grondement:+.0} dB vers 100 Hz) : c'est ce qui fait « caverneux »."),
            );
        }
        // La correction : réglée sur ce qui part, l'égaliseur actuel ôté —
        // elle compense aussi ce que le débruitage et le codec retirent.
        let sans_eq = envoyee.filtre(|f| -egaliseur::reponse_db(&analyse.egaliseur, f));
        let correctif = spectre::egaliseur_correctif(&sans_eq);
        let a_corriger = correctif.iter().any(|b| b.forme != egaliseur::Forme::PasseHaut)
            && (presence < CLAIRE_DB || grondement > GRONDEMENT_DB);
        if self.audio.egaliseur_micro == correctif {
            ui::precision(
                ui,
                "L'égaliseur de ta voix est réglé sur cette mesure : refais un essai pour \
                 l'entendre.",
            );
        } else if a_corriger {
            ui.add_space(espace::XS);
            if ui::Bouton::new("Corriger ma voix").icone(Icon::Sliders).show(ui)
                .on_hover_text(
                    "règle l'égaliseur de ta voix sur cette mesure, à la place du réglage actuel",
                )
                .clicked()
            {
                self.audio.egaliseur_micro = correctif.clone();
                self.apply_audio_settings();
            }
            ui::precision(ui, &format!("L'égaliseur de ta voix deviendra : {}.", decrire(&correctif)));
        }
        if let Some(dossier) = self.vocal.essai_dossier.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    Texte::Aide.riche(ui, "Les deux versions sont gardées en WAV, remplacées au prochain essai."),
                );
                if ui::Bouton::icone_seule(Icon::Download).bulle("Ouvrir le dossier").show(ui).clicked() {
                    crate::soundboard::ouvrir_dossier(&dossier);
                }
            });
        }
    }

    /// Garde les deux versions de l'essai en WAV dans le dossier de ki-chat,
    /// sur un fil : quelques mégaoctets à écrire, rien pour l'interface.
    fn garder_essai(&mut self, brute: Vec<f32>, envoyee: Vec<f32>) {
        let Some(dossier) = eframe::storage_dir("ki-chat").map(|d| d.join("essais")) else { return };
        self.vocal.essai_dossier = Some(dossier.clone());
        std::thread::spawn(move || {
            let ecrire = || -> anyhow::Result<()> {
                std::fs::create_dir_all(&dossier)?;
                ki_voice::effects::ecrire_wav(dossier.join("essai-brut.wav"), &brute)?;
                ki_voice::effects::ecrire_wav(dossier.join("essai-envoye.wav"), &envoyee)?;
                Ok(())
            };
            if let Err(e) = ecrire() {
                tracing::warn!("essai non gardé en WAV : {e:#}");
            }
        });
    }

    /// La calibration de la porte (et du seuil d'activation) sur le bruit de
    /// la pièce : le bouton, ou sa progression.
    fn calibration_ui(&mut self, ui: &mut egui::Ui, engine_up: bool) {
        match self.vocal.calibrating {
            None => {
                if engine_up
                    && ui::Bouton::new("Régler sur le bruit de la pièce (5 s)").icone(Icon::Target).show(ui)
                        .on_hover_text(
                            "reste silencieux : la porte (et le seuil d'activation) se posent \
                             juste au-dessus du bruit ambiant",
                        )
                        .clicked()
                {
                    self.start_calibration();
                }
            }
            Some((start, peak)) => {
                let progression = (start.elapsed().as_secs_f32() / 5.0).min(1.0);
                ui.horizontal(|ui| {
                    ui::meter(ui, progression, Vec2::new(150.0, 8.0), ACCENT);
                    ui.label(
                        Texte::Libelle.riche(ui, format!("chut… ambiance {:.1} %", peak * 100.0)),
                    );
                    if ui::Bouton::icone_seule(Icon::Close).bulle("Annuler").show(ui).clicked() {
                        self.vocal.calibrating = None;
                        self.apply_audio_settings();
                    }
                });
            }
        }
    }
}

/// Le timbre de sa voix face à une voix moyenne (la ligne du milieu) : le
/// micro brut en bleu, ce qui part en vert. Les aigus — la zone qui dit si
/// la voix est claire ou étouffée — en fond.
fn courbe_de_voix(ui: &mut egui::Ui, brute: &[f32; NB_TIERS], envoyee: &[f32; NB_TIERS]) {
    let largeur = ui.available_width().min(420.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(largeur, 110.0), egui::Sense::hover());
    let p = ui.painter_at(rect);
    let (fmin, fmax) = (80f32.log10(), 16_000f32.log10());
    let (dmin, dmax) = (-24.0f32, 12.0f32);
    let x = |f: f32| rect.left() + (f.log10() - fmin) / (fmax - fmin) * rect.width();
    let y = |db: f32| rect.bottom() - (db.clamp(dmin, dmax) - dmin) / (dmax - dmin) * rect.height();
    p.rect_filled(rect, 8.0, theme::BG_DEEP);
    let police = egui::FontId::proportional(texte::MINUSCULE);
    p.rect_filled(
        egui::Rect::from_x_y_ranges(x(2_000.0)..=x(6_300.0), rect.y_range()),
        0.0,
        theme::alpha(ACCENT, 12),
    );
    p.text(
        Pos2::new((x(2_000.0) + x(6_300.0)) / 2.0, rect.top() + 3.0),
        egui::Align2::CENTER_TOP,
        "aigus",
        police.clone(),
        TEXT_FAINT,
    );
    let grille = theme::alpha(Color32::WHITE, 14);
    for (f, texte) in [(100.0, "100"), (1_000.0, "1k"), (10_000.0, "10k")] {
        p.line_segment([Pos2::new(x(f), rect.top()), Pos2::new(x(f), rect.bottom())], Stroke::new(1.0_f32, grille));
        p.text(Pos2::new(x(f) + 3.0, rect.bottom() - 3.0), egui::Align2::LEFT_BOTTOM, texte, police.clone(), TEXT_FAINT);
    }
    for db in [-12.0f32, 6.0] {
        p.line_segment([Pos2::new(rect.left(), y(db)), Pos2::new(rect.right(), y(db))], Stroke::new(1.0_f32, grille));
        p.text(Pos2::new(rect.left() + 4.0, y(db) - 1.0), egui::Align2::LEFT_BOTTOM, format!("{db:+.0}"), police.clone(), TEXT_FAINT);
    }
    p.line_segment(
        [Pos2::new(rect.left(), y(0.0)), Pos2::new(rect.right(), y(0.0))],
        Stroke::new(1.0_f32, theme::alpha(Color32::WHITE, 50)),
    );
    p.text(Pos2::new(rect.right() - 4.0, y(0.0) - 1.0), egui::Align2::RIGHT_BOTTOM, "voix moyenne", police, TEXT_FAINT);
    let points = |ecarts: &[f32; NB_TIERS]| -> Vec<Pos2> {
        TIERS.iter().zip(ecarts).map(|(&f, &db)| Pos2::new(x(f), y(db))).collect()
    };
    p.add(egui::Shape::line(points(brute), Stroke::new(1.5_f32, theme::alpha(INFO, 200))));
    p.add(egui::Shape::line(points(envoyee), Stroke::new(2.0_f32, ACCENT)));
    ui.horizontal_wrapped(|ui| {
        ui.label(Texte::Aide.riche_ton(ui, Ton::Info, "— ton micro brut"));
        ui.label(Texte::Aide.riche_ton(ui, Ton::Accent, "— ce que les autres entendent"));
    });
}

/// Un égaliseur en quelques mots : « coupe sous 80 Hz, grondement -4 dB,
/// +12 dB à 2 kHz ».
fn decrire(bandes: &[egaliseur::Bande]) -> String {
    bandes
        .iter()
        .map(|b| match b.forme {
            egaliseur::Forme::PasseHaut => format!("coupe sous {:.0} Hz", b.frequence),
            egaliseur::Forme::Cloche if b.frequence < 500.0 => format!("grondement {:+.0} dB", b.gain_db),
            _ => format!("{:+.0} dB à {}", b.gain_db, crate::egaliseur_ui::frequence_texte(b.frequence)),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl KiApp {
    /// Le volume de sa voix dans l'essai, comparé à une voix réglée par
    /// défaut — ce que les autres entendent de lui à côté des autres —, et
    /// de quoi le régler en un clic : le gain automatique, au niveau des
    /// voix réglées par défaut.
    fn volume_de_l_essai(&mut self, ui: &mut egui::Ui, ecart_db: f32) {
        volume_en_mots(ui, ecart_db);
        if !(-30.0..-5.0).contains(&ecart_db) {
            return;
        }
        let defaut = ki_voice::NIVEAU_VOIX_DEFAUT;
        let pendant = self
            .link
            .engine
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|e| e.essai_analyse())
            .map(|a| a.gain_auto);
        let regle = self.audio.agc && self.audio.agc_target >= defaut - 0.005;
        match pendant {
            // Enregistré gain automatique réglé au niveau des autres, et
            // pourtant bas : il plafonne, le micro livre trop peu.
            Some(Some(cible)) if cible >= defaut - 0.005 => ui::precision(
                ui,
                "Même le gain automatique ne te remonte pas assez : ton micro livre trop \
                 peu. Monte son niveau avec « Régler mon micro ».",
            ),
            _ if regle => ui::precision(
                ui,
                "Le gain automatique est réglé au niveau des autres : refais un essai pour \
                 l'entendre.",
            ),
            _ => {
                ui.add_space(espace::XS);
                let libelle = if self.audio.agc { "Mettre ma voix au niveau des autres" } else { "Rallumer le gain automatique" };
                if ui::Bouton::new(libelle).icone(Icon::Volume).show(ui)
                    .on_hover_text(
                        "il règle ta voix sur le niveau des voix réglées par défaut, quelle que \
                         soit ta carte son",
                    )
                    .clicked()
                {
                    self.audio.agc = true;
                    self.audio.agc_target = defaut;
                    // Un pré-ampli monté pour « parler plus fort » sans gain
                    // automatique ne sert plus à rien avec lui — il ne fait
                    // qu'abaisser le seuil où les bruits et les voix d'à côté
                    // passent pour de la voix.
                    if self.audio.input_gain > 1.0 {
                        self.audio.input_gain = 1.0;
                    }
                    self.apply_audio_settings();
                }
                if self.audio.input_gain > 1.0 {
                    ui::precision(ui, "Le pré-ampli sera remis à 100 % : avec le gain automatique il ne sert plus.");
                }
            }
        }
    }
}

/// Le volume de sa voix dans l'essai, en mots, et ce qu'il y a à savoir.
fn volume_en_mots(ui: &mut egui::Ui, ecart_db: f32) {
    let (mot, couleur) = if ecart_db < -30.0 {
        ("presque rien", DANGER)
    } else if ecart_db < -12.0 {
        ("très bas", DANGER)
    } else if ecart_db < -5.0 {
        ("un peu bas", WARN)
    } else if ecart_db <= 4.0 {
        ("bon", SPEAK)
    } else {
        ("fort", WARN)
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(Texte::Libelle.riche(ui, "Le volume de ta voix chez les autres :"));
        ui.label(Texte::Libelle.gras(ui, mot).color(couleur));
        if (-30.0..=-5.0).contains(&ecart_db) || ecart_db > 4.0 {
            ui.label(
                Texte::Libelle.riche(ui, format!("{ecart_db:+.0} dB par rapport à une voix réglée par défaut")),
            );
        }
    });
    if ecart_db < -30.0 {
        ui::precision(
            ui,
            "Ton micro n'a presque rien capté : vérifie qu'il est branché, et choisi dans \
             « Périphérique » juste au-dessus.",
        );
    } else if ecart_db > 4.0 {
        ui::precision(ui, "Baisse « Ton volume ».");
    }
}

/// Le choix d'un périphérique : « défaut du système » ou un nom. Rend vrai
/// au changement.
pub(crate) fn combo_peripherique(
    ui: &mut egui::Ui,
    id: &str,
    devices: &[String],
    choix: &mut Option<String>,
) -> bool {
    let mut change = false;
    let largeur = (ui.available_width() - 40.0).clamp(140.0, 320.0);
    egui::ComboBox::from_id_salt(id)
        .width(largeur)
        .selected_text(
            RichText::new(choix.clone().unwrap_or_else(|| "Défaut du système".into())).color(TEXT),
        )
        .show_ui(ui, |ui| {
            if ui.selectable_label(choix.is_none(), "Défaut du système").clicked() {
                change |= choix.is_some();
                *choix = None;
            }
            for d in devices {
                let actif = choix.as_deref() == Some(d.as_str());
                if ui.selectable_label(actif, d).clicked() && !actif {
                    *choix = Some(d.clone());
                    change = true;
                }
            }
        });
    change
}

/// Un curseur à la largeur de la colonne : celui de ki-ui, sous le nom
/// que les réglages lui connaissent.
pub(crate) use crate::ui::curseur;

/// Le panneau « Enregistrement » de Windows : c'est là que se règle le
/// niveau du micro, celui qui sature avant ki-chat.
fn ouvrir_reglage_micro_windows() {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("rundll32.exe")
            .args(["shell32.dll,Control_RunDLL", "mmsys.cpl,,1"])
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_conseil_corrige_le_micro_et_se_defait() {
        let mut r = ReglagesAudio::load(|_, defaut| defaut.to_string());
        assert!(ecarts_au_conseil(&r).is_empty(), "les réglages d'origine sont le conseil");
        // Les réglages de drion du 23/12.
        r.mode = MicMode::Vad;
        r.agc_target = 0.32;
        r.input_gain = 1.06;
        r.gate_threshold = 0.063;
        r.compression = COMPRESSION_AUCUNE;
        r.vad_sens = 0.31;
        r.egaliseur_micro = egaliseur::lire("0,3,0,0,0");
        assert_eq!(ecarts_au_conseil(&r).len(), 3);
        assert_eq!(conseil(&r).noise_mode, ki_voice::NOISE_RNNOISE);

        let avant = r.clone();
        let voulu = conseil(&r);
        poser_le_micro(&mut r, &voulu);
        assert!(ecarts_au_conseil(&r).is_empty());
        assert_eq!(r, voulu, "tout ce que le conseil change est posé");
        assert_eq!(r.egaliseur_micro, avant.egaliseur_micro);
        poser_le_micro(&mut r, &avant);
        assert_eq!(r, avant);
    }
}
