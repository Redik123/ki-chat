//! La page VALORANT à la place du chat — V9 de PLAN-VALORANT-2.md, dans
//! ⚙ → Bêta d'abord. Une barre d'onglets (Accueil · Classement · Matchs ·
//! Profil · Carte tactique · Esport · Boutique), et sous elle l'onglet
//! choisi ; les salons, les membres et la barre vocale restent autour.
//!
//! L'accueil, le classement, les matchs et le profil sont les pages
//! neuves ; l'esport et la boutique reprennent ceux de la fenêtre.

use ki_ui::typo::Texte;
use ki_ui::jetons::police;

use super::*;
use crate::icons::Icon;

/// Les onglets de la page au centre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OngletCentre {
    Accueil,
    Classement,
    Matchs,
    Profil,
    Tactique,
    Esport,
    Boutique,
}

impl OngletCentre {
    pub(super) const TOUS: [(OngletCentre, &'static str); 7] = [
        (OngletCentre::Accueil, "Accueil"),
        (OngletCentre::Classement, "Classement"),
        (OngletCentre::Matchs, "Matchs"),
        (OngletCentre::Profil, "Profil"),
        (OngletCentre::Tactique, "Carte tactique"),
        (OngletCentre::Esport, "Esport"),
        (OngletCentre::Boutique, "Boutique"),
    ];

    /// Le nom sous lequel l'onglet se range d'un lancement à l'autre.
    pub(super) fn cle(self) -> &'static str {
        match self {
            OngletCentre::Accueil => "accueil",
            OngletCentre::Classement => "classement",
            OngletCentre::Matchs => "matchs",
            OngletCentre::Profil => "profil",
            OngletCentre::Tactique => "tactique",
            OngletCentre::Esport => "esport",
            OngletCentre::Boutique => "boutique",
        }
    }

    /// L'onglet rangé sous `cle` ; l'accueil pour une clé inconnue, et pour
    /// la carte tactique, qui n'est pas une page mais une fenêtre.
    pub(super) fn depuis(cle: &str) -> Self {
        Self::TOUS
            .into_iter()
            .map(|(o, _)| o)
            .find(|o| o.cle() == cle && *o != OngletCentre::Tactique)
            .unwrap_or(OngletCentre::Accueil)
    }
}

impl PageValo {
    /// L'accueil : le bouton VALORANT de la barre, la page déjà ouverte.
    pub fn vers_accueil(&mut self) {
        self.onglet_centre = OngletCentre::Accueil;
        self.retour = None;
    }

    /// Le profil, en ouvrant une fiche. L'onglet d'où l'on vient se
    /// retient : Échap y ramène.
    pub fn vers_profil(&mut self) {
        if self.onglet_centre != OngletCentre::Profil {
            self.retour = Some(self.onglet_centre);
        }
        self.onglet_centre = OngletCentre::Profil;
    }

    /// La fiche se quitte : l'onglet d'où elle avait été ouverte revient
    /// devant — tout de suite si la page reste, à sa prochaine ouverture
    /// sinon.
    pub fn quitter_la_fiche(&mut self) {
        if let Some(onglet) = self.retour.take() {
            self.onglet_centre = onglet;
        }
        self.fermer_fiche();
    }

    /// Échap sur la page. Une fiche ouverte depuis un autre onglet se
    /// referme et rend la place à cet onglet : vrai, la page reste. Sinon
    /// faux : c'est la page qui se ferme.
    pub fn echap(&mut self) -> bool {
        let revient = self.ouvert && self.onglet_centre == OngletCentre::Profil && self.retour.is_some();
        if revient {
            self.quitter_la_fiche();
        }
        revient
    }

    /// L'onglet à retrouver au prochain lancement : celui qu'on a choisi,
    /// pas le profil qu'une fiche ouverte en passant a mis devant.
    pub(super) fn onglet_a_garder(&self) -> OngletCentre {
        self.retour.unwrap_or(self.onglet_centre)
    }

    /// L'accueil se montre : le fil de la soirée doit être frais.
    pub fn sur_l_accueil(&self) -> bool {
        self.onglet_centre == OngletCentre::Accueil
    }

    /// L'onglet devant, par sa clé : ce que l'outil de test rapporte.
    #[cfg(all(debug_assertions, windows))]
    pub fn onglet_devant(&self) -> &'static str {
        self.onglet_centre.cle()
    }

    /// L'onglet Matchs se montre : les parties du groupe doivent être lues.
    pub fn sur_les_matchs(&self) -> bool {
        self.ouvert && self.onglet_centre == OngletCentre::Matchs
    }

    /// La page entière, dans toute la place qu'on lui donne. Rend si elle
    /// reste ouverte (« Fermer » ou Échap la referment) et ce qu'elle
    /// demande à l'application.
    pub fn centre(
        &mut self,
        ui: &mut Ui,
        cx: &Contexte<'_>,
        fiche: Option<&FicheOuverte>,
        boutique: &mut boutique::Lecteur,
    ) -> (bool, Vec<Demande>) {
        let mut ouvert = true;
        let mut demandes = Vec::new();
        // Une page étroite (demi-écran de portable) : les boutons de
        // l'en-tête se réduisent à leur icône, leur nom passe en bulle.
        let serree = ui.available_width() < 560.0;
        // Un bouton de l'en-tête, avec son libellé ou réduit à son icône.
        let bouton = |libelle: &'static str, icone: Icon| {
            if serree {
                ui::Bouton::icone_seule(icone).bulle(libelle)
            } else {
                ui::Bouton::new(libelle).icone(icone)
            }
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new("VALORANT").font(police::moyenne(ui.ctx(), texte::TITRE_PAGE)).color(TEXT()));
            let n = cx.stats.len();
            if n > 0 && !serree {
                let s = if n > 1 { "s" } else { "" };
                ui::hint(ui, format!("{n} joueur{s} lié{s}"));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let fermer = if self.detachee { "ferme cette fenêtre" } else { "retour au chat (Échap)" };
                if ui::Bouton::new("Fermer").icone(Icon::Close).show(ui).on_hover_text(fermer).clicked() {
                    ouvert = false;
                }
                // Dans sa propre fenêtre, sur un second écran — ou de
                // retour à la place du chat.
                if self.detachee {
                    if bouton("Rattacher", Icon::ChevronLeft)
                        .show(ui)
                        .on_hover_text("revient dans la fenêtre de ki-chat, à la place du chat")
                        .clicked()
                    {
                        demandes.push(Demande::Rattacher);
                    }
                } else if bouton("Détacher", Icon::Screen)
                    .show(ui)
                    .on_hover_text("dans sa propre fenêtre, à poser sur un second écran")
                    .clicked()
                {
                    demandes.push(Demande::Detacher);
                }
                // Pendant que la réponse arrive, le bouton tourne et ne
                // redemande pas ; les chiffres d'avant restent à l'écran.
                let en_vol = cx.chargement == crate::valo_donnees::Chargement::EnCours;
                if bouton("Actualiser", Icon::Refresh).en_charge(en_vol).show(ui).clicked() && !en_vol {
                    demandes.push(Demande::Actualiser);
                }
            });
        });
        ui.add_space(espace::S);
        // À la ligne quand ils ne tiennent pas : sur une rangée, ils
        // élargissaient la page au-delà de la fenêtre.
        ui.horizontal_wrapped(|ui| {
            for (onglet, nom) in OngletCentre::TOUS {
                if ui::onglet(ui, self.onglet_centre == onglet, nom).clicked() {
                    match onglet {
                        // La carte vit dans sa propre fenêtre, partagée avec
                        // le salon vocal : l'onglet l'ouvre.
                        OngletCentre::Tactique => demandes.push(Demande::OuvrirTactique),
                        o => {
                            self.onglet_centre = o;
                            self.retour = None;
                        }
                    }
                }
            }
        });
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) && !ui.ctx().egui_wants_keyboard_input() {
            if !self.detachee {
                ouvert = false;
            } else if self.echap() {
                // Dans sa fenêtre, Échap ramène d'un profil à l'onglet d'où
                // il vient, et s'arrête là : une fenêtre posée sur un autre
                // écran ne se ferme pas d'une touche.
                demandes.push(Demande::FermerLaFiche);
            }
        }
        ui.add_space(espace::L);

        let maintenant = maintenant_ms();
        let (lignes, local) = lignes_du_groupe(cx.stats, maintenant);
        let noms = Annuaire::new(cx.stats, cx.membres);
        match self.onglet_centre {
            OngletCentre::Profil => match fiche {
                Some(ouverte) => self.profil_contenu(ui, ouverte, cx, &mut demandes),
                None => {
                    // Sans fiche ouverte, la sienne.
                    match cx.moi.and_then(|moi| cx.stats.iter().find(|f| f.user_id == moi)) {
                        Some(f) => demandes.push(Demande::OuvrirFiche(f.user_id, f.username.clone())),
                        None => {
                            profil::choix_du_membre(ui, None, cx, &mut demandes);
                            ui::hint(ui, "Lie ton compte Riot dans ⚙ → Jeu pour avoir ta fiche.");
                        }
                    }
                }
            },
            onglet => {
                egui::ScrollArea::vertical().id_salt("valo_centre").auto_shrink([false, false]).show(ui, |ui| {
                    let besoin_des_fiches = matches!(onglet, OngletCentre::Accueil | OngletCentre::Classement | OngletCentre::Matchs);
                    if besoin_des_fiches && local {
                        ui::hint(ui, "serveur d'avant : statistiques sur les cinq derniers matchs");
                        ui.add_space(espace::XS);
                    }
                    match onglet {
                        OngletCentre::Accueil => self.accueil(ui, cx, &lignes, &noms, &mut demandes),
                        OngletCentre::Classement | OngletCentre::Matchs if !cx.recu => {
                            super::attente_des_fiches(ui, cx, &mut demandes);
                        }
                        OngletCentre::Classement => self.onglet_classement(ui, cx, &lignes, &noms, &mut demandes),
                        OngletCentre::Matchs => self.matchs_du_groupe(ui, &lignes, &noms, cx, maintenant, &mut demandes),
                        OngletCentre::Esport => esport::esports_ui(ui, cx.esports),
                        OngletCentre::Boutique => {
                            ui.label(Texte::Corps.gras(ui, "Ma boutique du jour"));
                            ui::hint(
                                ui,
                                "lue dans ton client Riot, sur ce PC, pour toi seul — rien ne part vers le \
                                 serveur ; il faut VALORANT ouvert",
                            );
                            ui.add_space(espace::XS);
                            boutique.ui(ui);
                        }
                        OngletCentre::Profil | OngletCentre::Tactique => {}
                    }
                });
            }
        }
        (ouvert, demandes)
    }

    /// L'onglet Classement : la période, le tableau et les douze médailles
    /// du groupe, puis les records.
    fn onglet_classement(&mut self, ui: &mut Ui, cx: &Contexte<'_>, lignes: &[Ligne], noms: &Annuaire, demandes: &mut Vec<Demande>) {
        let aide = format!(
            "sur {} · un clic sur un en-tête change le tri, sur une ligne ouvre la fiche · coche deux lignes pour les comparer",
            self.periode.titre()
        );
        ui::section(ui, Icon::Crown, "Classement", Some(&aide), |ui| {
            self.choix_de_periode(ui);
            ui.add_space(espace::S);
            self.classement_tableau(ui, lignes, noms, cx, demandes);
            medailles::du_groupe(ui, lignes, noms, cx, demandes);
        });
        let aide = format!("sur {}, {ASSEZ} classés au moins", self.periode.titre());
        ui::section(ui, Icon::Star, "Les records", Some(&aide), |ui| records(ui, lignes, self.periode, cx.rangs));
    }

    /// La période des agrégats du groupe : 7 ou 30 jours.
    pub(super) fn choix_de_periode(&mut self, ui: &mut Ui) {
        let periodes = Periode::TOUTES.map(|p| (p, p.label()));
        ui::pastilles(ui, &mut self.periode, &periodes);
    }
}
