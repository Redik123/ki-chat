//! Les voix IA du changeur : le module « Voix IA » (un fichier de poids,
//! `crates/voix-ia` fait le calcul), son chargement sur un fil, ce qu'il
//! coûte sur ce PC, et sa place dans la section du changeur.
//!
//! Rien ne se télécharge ni ne se charge sans l'avoir demandé : le module
//! s'installe d'ici ou de l'onglet Modules, et ne prend de mémoire que
//! lorsqu'une voix est choisie.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;

use eframe::egui;
use ki_ui::jetons::espace;
use ki_ui::typo::{Texte, Ton};
use ki_voice::changeur::VoixIa;

use crate::icons::Icon;
use crate::modules::Travail;
use crate::theme::ACCENT;
use crate::ui;
use crate::KiApp;

/// Le module, dans le catalogue et dans le dossier des modules.
pub(crate) const MODULE: &str = "voix-ia";
pub(crate) const FICHIER: &str = "voix.kiv";
/// Ce par quoi commence un fichier de voix.
pub(crate) const ENTETE: &[u8] = b"KIVX";

/// Ce que le PC doit garder de marge : au-delà, on prévient.
const LOURD: f32 = 0.35;

/// Un fichier de voix en mémoire.
pub(crate) struct Chargees {
    version: String,
    voix: Vec<VoixIa>,
    /// La part d'un cœur que prend une voix, mesurée au chargement.
    cout: f32,
}

#[derive(Default)]
pub(crate) struct EtatVoixIa {
    chargees: Option<Chargees>,
    en_cours: Option<(String, Receiver<Result<Chargees, String>>)>,
    /// La version qu'on n'a pas su lire, et pourquoi : on n'y revient pas.
    echec: Option<(String, String)>,
}

fn charger(chemin: &std::path::Path, version: String) -> Result<Chargees, String> {
    let octets = std::fs::read(chemin).map_err(|e| e.to_string())?;
    let poids = ki_voix_ia::Poids::lire(&octets)?;
    let modele = Arc::new(ki_voix_ia::Modele::lire(&poids)?);
    let voix = poids
        .voix
        .iter()
        .map(|nom| {
            Ok(VoixIa { nom: nom.clone(), modele: modele.clone(), voix: Arc::new(modele.voix(&poids, nom)?) })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let premiere = voix.first().ok_or("le fichier ne contient aucune voix")?;
    let cout = ki_voix_ia::mesurer(&modele, &premiere.voix);
    tracing::info!("voix IA {version} : {} voix, {:.0} % d'un cœur", voix.len(), cout * 100.0);
    Ok(Chargees { version, voix, cout })
}

/// Le verdict du PC, en une phrase.
fn verdict(cout: f32) -> (Ton, String) {
    let pct = (cout * 100.0).round();
    if cout < LOURD {
        (Ton::Accent, format!("Ton PC tient : une voix IA prend environ {pct:.0} % d'un cœur du processeur."))
    } else if cout < 0.7 {
        (
            Ton::Alerte,
            format!("Ça risque de faire laguer : une voix IA prend environ {pct:.0} % d'un cœur du processeur, en plus de ton jeu."),
        )
    } else {
        (Ton::Danger, "Ton PC est trop juste pour les voix IA : elles se couperaient d'elles-mêmes.".into())
    }
}

impl KiApp {
    /// La voix IA à donner au moteur : choisie, chargée, changeur allumé.
    pub(crate) fn voix_ia_effective(&self) -> Option<VoixIa> {
        if !self.audio.changeur_actif || self.audio.voix_ia.is_empty() {
            return None;
        }
        let chargees = self.vocal.voix_ia.chargees.as_ref()?;
        chargees.voix.iter().find(|v| v.nom == self.audio.voix_ia).cloned()
    }

    /// Charge les voix quand il en faut une, et les oublie quand il n'en
    /// faut plus. À chaque image ; presque toujours, rien à faire.
    pub(crate) fn suivre_voix_ia(&mut self, ctx: &egui::Context) {
        let installee = self.modules.installe(MODULE).map(|i| i.version.clone());
        let etat = &mut self.vocal.voix_ia;
        let mut change = false;
        if let Some((version, rx)) = &etat.en_cours {
            match rx.try_recv() {
                Ok(Ok(chargees)) => {
                    etat.chargees = Some(chargees);
                    etat.en_cours = None;
                    change = true;
                }
                Ok(Err(e)) => {
                    tracing::warn!("voix IA {version} : {e}");
                    etat.echec = Some((version.clone(), e));
                    etat.en_cours = None;
                }
                Err(TryRecvError::Disconnected) => {
                    etat.echec = Some((version.clone(), "le chargement s'est interrompu".into()));
                    etat.en_cours = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        // Une autre version, ou plus de module, ou plus besoin : on libère.
        let voulue = installee.filter(|_| !self.audio.voix_ia.is_empty());
        if etat.chargees.as_ref().is_some_and(|c| voulue.as_ref() != Some(&c.version)) {
            etat.chargees = None;
            change = true;
        }
        if let Some(version) = voulue {
            let refusee = etat.echec.as_ref().is_some_and(|(v, _)| *v == version);
            if etat.chargees.is_none() && etat.en_cours.is_none() && !refusee {
                if let Some(chemin) = self.modules.executable(MODULE) {
                    let (tx, rx) = std::sync::mpsc::channel();
                    etat.en_cours = Some((version.clone(), rx));
                    let ctx = ctx.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(charger(&chemin, version));
                        ctx.request_repaint();
                    });
                }
            }
        }
        if change {
            self.apply_audio_settings();
        }
    }

    /// La ligne « Voix IA » de la section du changeur.
    pub(crate) fn voix_ia_ui(&mut self, ui: &mut egui::Ui, apply: &mut bool) {
        let installee = self.modules.installe(MODULE).is_some();
        let proposee = self.modules.propose(MODULE).cloned();
        // Ni là, ni proposé par ce serveur : rien à montrer.
        if !crate::modules::PRIS_EN_CHARGE || (!installee && proposee.is_none()) {
            return;
        }
        let ctx = ui.ctx().clone();
        ui::ligne(ui, "Voix IA", |ui| {
            match self.modules.travail() {
                Travail::EnCours { module, quoi, fait, total } if module == MODULE => {
                    ui.label(Texte::Aide.riche(ui, quoi.as_str()));
                    if total > 0 {
                        ui::meter(ui, fait as f32 / total as f32, egui::vec2(220.0, 8.0), ACCENT());
                    }
                    ctx.request_repaint_after(std::time::Duration::from_millis(200));
                    return;
                }
                Travail::Fini { module, resultat: Err(e) } if module == MODULE => {
                    let lu = ui::bandeau_fermable(ui, Ton::Danger, &e);
                    if lu {
                        self.modules.effacer_resultat();
                    }
                }
                _ => {}
            }
            if !installee {
                let Some(entree) = proposee else { return };
                let libelle = format!("Télécharger les voix IA ({:.0} Mo)", entree.taille as f64 / 1e6);
                if ui::Bouton::new(&libelle).icone(Icon::Download).actif(!self.modules.occupe()).show(ui).clicked() {
                    self.modules.installer(MODULE, &ctx);
                }
                ui::precision(
                    ui,
                    "Une vraie autre voix, refaite par un réseau de neurones sur ton PC : rien ne part sur \
                     internet. Ça demande du processeur et peut faire laguer un PC modeste : ki-chat mesure \
                     le tien, et tu peux la couper ou la désinstaller quand tu veux.",
                );
                return;
            }

            let mut choix = self.audio.voix_ia.clone();
            let noms: Vec<String> = match &self.vocal.voix_ia.chargees {
                Some(c) => c.voix.iter().map(|v| v.nom.clone()).collect(),
                None => Vec::new(),
            };
            if noms.is_empty() {
                // Pas encore chargées : on ne connaît pas leurs noms, un
                // seul bouton les réveille.
                let mut actif = !choix.is_empty();
                if ui::interrupteur(ui, &mut actif, "Utiliser une voix IA").changed() {
                    self.audio.voix_ia = if actif { "?".into() } else { String::new() };
                    *apply = true;
                }
            } else {
                // Un nom qu'on ne connaît pas (le premier réveil, ou une
                // version qui a changé de voix) : la première.
                if !noms.contains(&choix) {
                    choix = noms[0].clone();
                    self.audio.voix_ia = choix.clone();
                    self.audio.changeur_actif = true;
                    *apply = true;
                }
                let mut rang = noms.iter().position(|n| *n == choix).map_or(0, |i| i + 1);
                let options: Vec<(usize, &str)> =
                    std::iter::once("Aucune").chain(noms.iter().map(String::as_str)).enumerate().collect();
                if ui::pastilles(ui, &mut rang, &options) {
                    self.audio.voix_ia = rang.checked_sub(1).map(|i| noms[i].clone()).unwrap_or_default();
                    self.audio.changeur_actif |= rang > 0;
                    *apply = true;
                }
            }

            let etat = &self.vocal.voix_ia;
            if etat.en_cours.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(Texte::Aide.riche(ui, "chargement, et mesure de ton PC…"));
                });
            }
            if let Some((_, e)) = &etat.echec {
                ui.label(Texte::Aide.riche_ton(ui, Ton::Alerte, format!("Voix IA illisibles : {e}. Désinstalle le module et réinstalle-le.")));
            }
            if let Some(c) = &etat.chargees {
                let (ton, texte) = verdict(c.cout);
                ui.label(Texte::Aide.riche_ton(ui, ton, texte));
            }
            let direct = self.link.engine.lock().unwrap().as_ref().map(|e| e.voix_ia_etat());
            if let Some((charge, lachee)) = direct {
                if lachee {
                    ui.add_space(espace::XS);
                    ui::bandeau(
                        ui,
                        Ton::Alerte,
                        "Ton PC ne suivait plus : la voix IA s'est coupée, le changeur continue sans elle. \
                         Rechoisis « Aucune » puis une voix pour réessayer.",
                    );
                } else if charge > 0.0 {
                    ui::hint(ui, format!("En ce moment : {:.0} % d'un cœur.", charge * 100.0));
                }
            }
            ui::precision(
                ui,
                "La voix IA remplace ta voix ; le personnage n'y ajoute que ses effets (écho, robot…). \
                 Hauteur et Timbre, en mode studio, la déplacent. Elle ajoute environ 30 ms de retard.",
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_verdict_previent() {
        assert_eq!(verdict(0.17).0, Ton::Accent);
        assert_eq!(verdict(0.5).0, Ton::Alerte);
        assert_eq!(verdict(0.9).0, Ton::Danger);
    }

    #[test]
    fn un_fichier_qui_n_est_pas_une_voix_est_refuse() {
        let chemin = std::env::temp_dir().join(format!("ki-voix-{}.kiv", std::process::id()));
        std::fs::write(&chemin, b"rien du tout").unwrap();
        let erreur = charger(&chemin, "1".into()).err();
        let _ = std::fs::remove_file(&chemin);
        assert!(erreur.is_some_and(|e| e.contains("fichier de voix")));
    }
}
