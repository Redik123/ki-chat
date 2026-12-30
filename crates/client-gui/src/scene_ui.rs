//! La scène du salon vocal dans l'application : quand elle s'ouvre, l'état
//! qu'elle montre, et ce qu'elle demande. Le dessin est dans
//! `scene_vocale.rs`.

use std::time::Duration;

use eframe::egui;
use ki_protocol::{ChannelId, JeuEtat, JeuStatut, Member};
use ki_ui::jetons::{espace, marge};
use ki_ui::typo::Texte;

use crate::icons::Icon;
use crate::membres::{couleur_de_membre, est_bot, est_invite_membre};
use crate::mise_en_page::{Colonne, Rupture};
use crate::scene_vocale::{Action, Coupure, Genre, Jeu, Personne, Scene, Stream};
use crate::ui::Ton;
use crate::{theme, ui, valo_catalogue, KiApp, VoiceSnapshot, SPEAK_LEVEL};

/// Entre deux images quand une voix bouge : assez pour une onde souple, et
/// loin de ce que donnerait un écran à 240 Hz.
const CADENCE: Duration = Duration::from_millis(33);

/// La ligne d'une partie sans son score, que la tuile montre à part.
fn jeu_de(j: &JeuStatut) -> Jeu {
    let ligne = valo_catalogue::ligne(j);
    let marque = format!(" · {}-{}", j.score_allie, j.score_adverse);
    if j.est_valorant() && j.etat == JeuEtat::EnJeu && ligne.contains(&marque) {
        Jeu { ligne: ligne.replacen(&marque, "", 1), score: Some((j.score_allie, j.score_adverse)) }
    } else {
        Jeu { ligne, score: None }
    }
}

impl KiApp {
    /// La scène tient la place du fil.
    pub(crate) fn scene_au_centre(&self) -> bool {
        self.scene.ouverte && self.session.voice_channel.is_some()
    }

    pub(crate) fn ouvrir_la_scene(&mut self) {
        if self.session.voice_channel.is_none() {
            return;
        }
        self.retour_au_chat();
        // Les réglages en page passeraient devant.
        if self.reglages.en_page {
            self.show_settings = false;
        }
        self.scene.ouverte = true;
    }

    pub(crate) fn fermer_la_scene(&mut self) {
        self.scene.ouverte = false;
        self.focus_input = true;
    }

    /// Dans l'en-tête du fil, en vocal : le chemin vers la scène.
    pub(crate) fn bouton_de_la_scene(&mut self, ui: &mut egui::Ui) {
        if self.session.voice_channel.is_none() {
            return;
        }
        let bulle = "ton salon vocal en grand : tout le monde, et les écrans partagés";
        let bouton = if ui.available_width() >= 420.0 {
            ui::Bouton::new("Voir le vocal").icone(Icon::Volume).taille(ui::Taille::S).teinte(Ton::Accent).bulle(bulle)
        } else {
            ui::Bouton::icone_seule(Icon::Volume).cote(24.0).couleur(theme::ACCENT()).bulle(bulle)
        };
        if bouton.show(ui).clicked() {
            self.ouvrir_la_scene();
        }
    }

    /// Le salon vocal à la place du fil.
    pub(crate) fn scene_panel(&mut self, ui: &mut egui::Ui, voice: &VoiceSnapshot) {
        let Some(salon) = self.session.voice_channel else { return };
        // Le fil n'est pas sous les yeux : ce qui y arrive reste à lire.
        self.fil_en_bas = false;
        let personnes = self.personnes_du_vocal(salon, voice);
        // Le seul endroit qui décide si la scène bouge.
        self.scene.anime = !ki_ui::mouvement::reduit();
        let dt = ui.input(|i| i.unstable_dt);
        self.scene.suivre(&personnes, dt);

        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(theme::BG_BASE())).show(ui, |ui| {
            egui::Panel::top("scene_tete")
                .frame(egui::Frame::NONE.fill(theme::BG_BASE()).inner_margin(marge::symetrique(espace::XL, espace::L)))
                .show(ui, |ui| self.tete_de_la_scene(ui, salon, personnes.len()));
            // Le bot joue ici : ses commandes, comme au-dessus du fil.
            if self.musique.etat.salon == Some(salon) {
                egui::Panel::top("scene_musique")
                    .frame(egui::Frame::NONE.fill(theme::BG_RAISED()).inner_margin(marge::symetrique(espace::XL, espace::M)))
                    .show(ui, |ui| self.bandeau_musique(ui));
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(theme::BG_DEEP()).inner_margin(marge::egale(espace::L)))
                .show(ui, |ui| self.corps_de_la_scene(ui, &personnes));
        });
    }

    fn tete_de_la_scene(&mut self, ui: &mut egui::Ui, salon: ChannelId, combien: usize) {
        let nom = self.session.channels.iter().find(|c| c.id == salon).map(|c| c.name.clone()).unwrap_or_default();
        ui.horizontal(|ui| {
            self.bouton_de_colonne(ui, Colonne::Salons);
            ui::glyph(ui, Icon::Volume, 17.0, theme::ACCENT());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.bouton_de_colonne(ui, Colonne::Membres);
                // Ce qui s'écrit pendant ce temps : le nombre, sur le retour.
                let a_lire = self.session.current.and_then(|c| self.session.non_lus.get(&c)).map_or(0, |n| n.nb);
                let etroite = self.rupture == Rupture::Compacte;
                let libelle = match (etroite, a_lire) {
                    (false, 0) => "Revenir au fil".to_string(),
                    (false, n) => format!("Revenir au fil · {}", n.min(99)),
                    (true, 0) => "Le fil".to_string(),
                    (true, n) => format!("Le fil · {}", n.min(99)),
                };
                let bouton = ui::Bouton::new(&libelle).icone(Icon::Chat).taille(ui::Taille::S).bulle("Échap");
                let bouton = if a_lire > 0 { bouton.teinte(Ton::Accent) } else { bouton };
                if bouton.show(ui).clicked() {
                    self.fermer_la_scene();
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(Texte::TitreSection.riche(ui, &nom)).truncate());
                    if combien > 1 {
                        ui.add(egui::Label::new(Texte::Libelle.riche(ui, format!("{combien} personnes"))).truncate());
                    }
                });
            });
        });
        // Les mêmes avis qu'au-dessus du fil : on peut rester ici longtemps.
        if let Some(err) = self.error.clone() {
            ui.add_space(espace::M);
            if ui::bandeau_fermable(ui, Ton::Alerte, &err) {
                self.error = None;
            }
        }
        if let Some(nom) = self.poke_en_cours() {
            ui.add_space(espace::M);
            if ui::bandeau_fermable(ui, Ton::Accent, &format!("{nom} te poke")) {
                self.poke_recu = None;
            }
        }
        let portes = self.portes.bannieres(ui);
        self.appliquer_portes(portes);
    }

    /// Les personnes en grille ; ou, dès qu'on regarde un stream, les
    /// streams en grand et les personnes en bande dessous.
    fn corps_de_la_scene(&mut self, ui: &mut egui::Ui, personnes: &[Personne]) {
        let place = ui.available_rect_before_wrap();
        let bande = egui::Rect::from_min_max(egui::pos2(place.left(), place.bottom() - Scene::HAUTEUR_BANDE), place.max);
        let haut = egui::Rect::from_min_max(place.min, egui::pos2(place.right(), bande.top() - espace::L));
        let streams = ui.scope_builder(egui::UiBuilder::new().max_rect(haut).id_salt("scene-streams"), |ui| self.mosaique_des_streams(ui)).inner;
        let ou = if streams { bande } else { place };
        let scene = &self.scene;
        let sortie = ui
            .scope_builder(egui::UiBuilder::new().max_rect(ou).id_salt("scene-personnes"), |ui| {
                if streams { scene.bande(ui, personnes) } else { scene.grille(ui, personnes) }
            })
            .inner;

        // Fenêtre réduite ou derrière un jeu, personne ne regarde : le rythme
        // ordinaire du vocal suffit.
        if sortie.vivante && !self.zone.hors_de_vue() {
            ui.ctx().request_repaint_after(CADENCE);
        }
        for action in sortie.actions {
            match action {
                Action::Volume(qui, v) => self.set_volume(qui, v),
                Action::Regarder(qui) => {
                    if let Some(m) = self.session.members.iter().find(|m| m.user_id == qui).cloned() {
                        self.regarder(&m);
                    }
                }
            }
        }
        for (qui, reponse) in sortie.tuiles {
            if let Some(m) = self.session.members.iter().find(|m| m.user_id == qui).cloned() {
                let moi = self.session.my_id == Some(qui);
                self.member_menu(reponse, &m, moi);
            }
        }
    }

    /// Qui est dans `salon`, et moi : le serveur ne m'y a peut-être pas
    /// encore mis.
    fn personnes_du_vocal(&self, salon: ChannelId, voice: &VoiceSnapshot) -> Vec<Personne> {
        self.session
            .members
            .iter()
            .filter(|m| m.voice == Some(salon) || Some(m.user_id) == self.session.my_id)
            .map(|m| self.personne_du_vocal(m, voice))
            .collect()
    }

    /// Les mêmes règles que la colonne des salons (`voice_occupants`) : pour
    /// soi, l'état d'ici fait foi ; pour les autres, le serveur ou le niveau
    /// reçu.
    fn personne_du_vocal(&self, m: &Member, voice: &VoiceSnapshot) -> Personne {
        let moi = Some(m.user_id) == self.session.my_id;
        let niveau = if moi { voice.stats.mic_peak } else { voice.levels.get(&m.user_id).copied().unwrap_or(0.0) };
        let genre = if est_bot(m.user_id) {
            Genre::Bot
        } else if est_invite_membre(m) {
            Genre::Invite
        } else {
            Genre::Membre
        };
        Personne {
            id: m.user_id,
            nom: ki_protocol::safe_display(&m.username, 32),
            couleur: if genre == Genre::Bot { theme::ACCENT() } else { couleur_de_membre(m) },
            photo: self.avatar_of(m.user_id).cloned(),
            genre,
            moi,
            mobile: m.mobile,
            parle: if moi { self.vocal.transmitting } else { m.speaking || niveau > SPEAK_LEVEL },
            niveau,
            micro: Coupure::de(if moi { self.vocal.muted } else { m.muted }, m.force_muted),
            // Le serveur ne dit pas qui s'est rendu sourd de lui-même : des
            // autres, on ne voit que leur micro coupé.
            sourd: Coupure::de(moi && self.vocal.sourd, m.force_deafened),
            jeu: m.jeu.as_ref().map(jeu_de),
            volume: self.volume_of(m.user_id),
            stream: m.streaming.map(|id| Stream {
                apercu: self.apercu_du_stream(id),
                spectateurs: self.nb_spectateurs(m),
                regarde: self.je_regarde(id),
            }),
        }
    }

    fn je_regarde(&self, stream_id: u32) -> bool {
        self.regard.flux.as_ref().is_some_and(|r| r.stream_id == stream_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_score_se_montre_a_part_de_la_partie() {
        let partie: JeuStatut = serde_json::from_value(serde_json::json!({
            "etat": "en_jeu", "file": "competitive", "carte": "Ascent", "score_allie": 7, "score_adverse": 5
        }))
        .unwrap();
        let jeu = jeu_de(&partie);
        assert_eq!(jeu.score, Some((7, 5)));
        assert!(jeu.ligne.contains("Ascent") && !jeu.ligne.contains("7-5"), "{}", jeu.ligne);

        let menu = JeuStatut { etat: JeuEtat::Menus, ..partie.clone() };
        assert_eq!(jeu_de(&menu).score, None);
        let autre = JeuStatut { nom: "Rocket League".into(), ..partie };
        assert_eq!(jeu_de(&autre), Jeu { ligne: "joue à Rocket League".into(), score: None });
    }
}
