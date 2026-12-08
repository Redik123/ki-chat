//! « Quoi de neuf » : ce qu'une version apporte, montré une fois, au premier
//! lancement après la mise à jour.
//!
//! Les nouveautés d'une grosse version ne se devinent pas — un spoiler, un
//! raccourci, un bouton « détacher » dans un coin. Les notes de version, peu
//! les lisent. Cette fenêtre les dit au moment où l'on rouvre ki-chat, et
//! chaque ligne qui se lance d'un geste a son bouton « Essayer ».
//!
//! Elle ne s'ouvre qu'à qui avait déjà ki-chat : une première installation
//! n'a rien à comparer. Ce qui a été vu se retient (`nouveautes_vues`) ;
//! la palette des commandes la rouvre quand on veut.

use eframe::egui;
use ki_ui::jetons::espace;
use ki_ui::typo::Texte;

use crate::registre::Action;
use crate::ui::{self, Taille, Ton};
use crate::KiApp;

/// La version que ces nouveautés décrivent.
pub(crate) const VERSION: &str = "0.2.2";

/// La clé des réglages : la dernière version dont on a vu les nouveautés.
pub(crate) const CLE: &str = "nouveautes_vues";

const LARGEUR: f32 = 560.0;
/// La place laissée à la barre de défilement.
const BARRE: f32 = 14.0;

/// Une nouveauté : ce qu'elle est, en deux mots, puis en une phrase — et le
/// geste qui la montre, s'il y en a un.
struct Ligne {
    titre: &'static str,
    texte: &'static str,
    essayer: Option<Action>,
}

const fn ligne(titre: &'static str, texte: &'static str) -> Ligne {
    Ligne { titre, texte, essayer: None }
}

const fn a_essayer(titre: &'static str, texte: &'static str, action: Action) -> Ligne {
    Ligne { titre, texte, essayer: Some(action) }
}

/// Ce que la 0.2.2 apporte, par familles. (Celles de la 0.2.0 — mise en
/// forme des messages, clavier, réglages en page, fenêtres détachables —
/// sont dans l'historique du dépôt.)
const NOUVEAUTES: &[(&str, &[Ligne])] = &[
    (
        "Une fenêtre plus étroite",
        &[ligne(
            "ki-chat tient sur une moitié d'écran",
            "Jusqu'à 480 points de large : sous 900, les membres passent dans un tiroir ; sous 640, les salons \
             aussi. Un bouton en haut de la conversation les ouvre par-dessus, Échap ou un clic à côté les \
             referme. La barre du bas, les réglages et la page VALORANT se resserrent avec.",
        )],
    ),
    (
        "VALORANT",
        &[a_essayer(
            "La maîtrise des agents et l'équipe Premier",
            "Sur le profil, les niveaux de maîtrise de tes agents, d'après Riot, et ton équipe Premier : son \
             bilan de la saison, ses points, sa division, et qui du groupe y joue.",
            Action::Valorant,
        )],
    ),
    (
        "Et aussi",
        &[
            ligne(
                "Les mises à jour arrivent de la forge du groupe",
                "Elles ne dépendent plus de GitHub. Claude te prévient quand une version plus récente t'attend, \
                 avec le lien pour l'installer.",
            ),
            ligne(
                "Des invités qui trouvent ki-chat",
                "« Lui offrir ki-chat », sur la porte d'un invité, donne le bon lien de téléchargement.",
            ),
        ],
    ),
];

/// Faut-il montrer les nouveautés en ouvrant ki-chat ?
///
/// `appli` : cette version-ci. `vues` : la dernière dont on a vu les
/// nouveautés (vide si jamais). `deja_utilise` : ki-chat avait déjà des
/// réglages — sinon c'est une première installation, tout y est nouveau.
pub(crate) fn a_montrer(appli: &str, vues: &str, deja_utilise: bool) -> bool {
    deja_utilise && !crate::update::plus_recente(VERSION, appli) && crate::update::plus_recente(VERSION, vues)
}

/// L'état de la fenêtre.
pub(crate) struct Nouveautes {
    pub(crate) ouverte: bool,
    /// La dernière version dont les nouveautés ont été vues : ce que les
    /// réglages retiennent.
    pub(crate) vues: String,
}

impl Nouveautes {
    /// Au démarrage, d'après les réglages.
    pub(crate) fn au_demarrage(appli: &str, vues: String, deja_utilise: bool) -> Self {
        let ouverte = a_montrer(appli, &vues, deja_utilise);
        // Une première installation n'a rien à rattraper : ces nouveautés-ci
        // sont tenues pour vues, les suivantes se montreront.
        let vues = if deja_utilise || !vues.is_empty() { vues } else { VERSION.to_string() };
        Self { ouverte, vues }
    }

    pub(crate) fn basculer(&mut self) {
        if self.ouverte {
            self.fermer();
        } else {
            self.ouverte = true;
        }
    }

    /// Refermée, de quelque façon que ce soit : elle a été vue.
    pub(crate) fn fermer(&mut self) {
        self.ouverte = false;
        if crate::update::plus_recente(VERSION, &self.vues) {
            self.vues = VERSION.to_string();
        }
    }
}

impl KiApp {
    /// La fenêtre « Quoi de neuf », tant qu'elle est ouverte.
    pub(crate) fn nouveautes_window(&mut self, ctx: &egui::Context) {
        if !self.nouveautes.ouverte {
            return;
        }
        let mut ouverte = true;
        let mut essayer = None;
        let mut compris = false;
        let registre = &self.registre;
        ki_ui::fenetre::Fenetre::new("nouveautes", format!("Quoi de neuf dans ki-chat {VERSION}"))
            .ouverte(&mut ouverte)
            .largeur(LARGEUR)
            .taille_min(400.0, 300.0)
            .haute()
            .centree()
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.set_width(ui.available_width() - BARRE);
                    // La palette, avec la combinaison du moment — changée,
                    // ou écrite Cmd sur Mac.
                    let palette = registre.libelle(Action::Palette).map_or(String::new(), |c| format!(" ({c})"));
                    ui::hint(
                        ui,
                        format!("Ce qui a changé depuis ta dernière version. Ce mot ne revient pas ; la palette des commandes{palette} le rouvre."),
                    );
                    for (famille, lignes) in NOUVEAUTES {
                        ui.add_space(espace::L);
                        ui::section_label(ui, famille);
                        for l in *lignes {
                            ui.add_space(espace::S);
                            ui.horizontal_top(|ui| {
                                // Le bouton à droite garde sa place ; le texte
                                // prend le reste et revient à la ligne.
                                let bouton = if l.essayer.is_some() { 150.0 } else { 0.0 };
                                ui.allocate_ui(egui::vec2(ui.available_width() - bouton, 0.0), |ui| {
                                    ui.vertical(|ui| {
                                        ui.label(Texte::Corps.gras(ui, l.titre));
                                        ui.label(Texte::Libelle.riche_ton(ui, Ton::Discret, l.texte));
                                    });
                                });
                                if let Some(action) = l.essayer {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                        let libelle = match registre.libelle(action) {
                                            Some(touches) => format!("Essayer · {touches}"),
                                            None => "Essayer".to_string(),
                                        };
                                        if ui::Bouton::new(&libelle).taille(Taille::S).show(ui).clicked() {
                                            essayer = Some(action);
                                        }
                                    });
                                }
                            });
                        }
                    }
                    ui.add_space(espace::XL);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        compris = ui::Bouton::new("C'est noté").principal().show(ui).clicked();
                    });
                });
            });
        if !ouverte || compris || essayer.is_some() {
            self.nouveautes.fermer();
        }
        if let Some(action) = essayer {
            self.faire(ctx, action);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn les_nouveautes_se_montrent_une_fois_a_qui_met_a_jour() {
        // Une 0.2.0 ou 0.2.1 qui passe en 0.2.2 : oui.
        assert!(a_montrer("0.2.2", "0.2.0", true));
        assert!(a_montrer("0.2.2", "", true));
        assert!(a_montrer("0.2.5", "0.1.71", true), "même en sautant des versions");
        // Déjà vues, ou une version d'avant : non.
        assert!(!a_montrer("0.2.2", "0.2.2", true));
        assert!(!a_montrer("0.2.3", "0.2.2", true));
        assert!(!a_montrer("0.2.1", "0.2.0", true), "ces nouveautés ne sont pas encore là");
        // Une première installation : non.
        assert!(!a_montrer("0.2.2", "", false));
    }

    #[test]
    fn refermer_les_tient_pour_vues() {
        let mut n = Nouveautes::au_demarrage("0.2.2", String::new(), true);
        assert!(n.ouverte);
        n.fermer();
        assert!(!n.ouverte);
        assert_eq!(n.vues, VERSION);
        // Rouvertes par la palette puis refermées : rien ne recule.
        let mut n = Nouveautes { ouverte: true, vues: "0.3.0".into() };
        n.fermer();
        assert_eq!(n.vues, "0.3.0");
    }

    #[test]
    fn une_premiere_installation_n_a_rien_a_rattraper() {
        let n = Nouveautes::au_demarrage("0.2.2", String::new(), false);
        assert!(!n.ouverte);
        assert_eq!(n.vues, VERSION, "les suivantes se compareront à celle-ci");
    }
}
