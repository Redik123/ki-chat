//! L'interface des modules : l'onglet « Modules » des réglages, l'onglet du
//! propriétaire dans l'administration (publier le catalogue de son
//! serveur), et la fenêtre qui propose une mise à jour. Le gestionnaire
//! lui-même vit dans `modules.rs`.

use eframe::egui::{self, Vec2};
use ki_protocol::{CatalogueSigne, ClientMsg};
use ki_ui::jetons::espace;
use ki_ui::typo::Texte;

use crate::formats::megabytes;
use crate::icons::Icon;
use crate::modules::{self, EtatCatalogue, Travail};
use crate::theme;
use crate::ui::{self, Ton};
use crate::KiApp;

impl KiApp {
    /// Le catalogue que le serveur vient d'envoyer : à la demande, ou en
    /// réponse à la publication du propriétaire.
    pub(crate) fn recu_catalogue_modules(&mut self, catalogue: Option<CatalogueSigne>) {
        let publie = self.modules.publication.envoye;
        self.modules.sur_catalogue(&self.url, catalogue);
        if publie {
            self.info = Some(match &self.modules.catalogue {
                EtatCatalogue::Pret(lu) => format!("catalogue publié sur ce serveur — {}", lu.resume()),
                EtatCatalogue::Refuse(e) => format!("catalogue publié, mais ce ki-chat le refuse : {e}"),
                _ => "catalogue publié".into(),
            });
        }
    }

    /// L'onglet « Modules » des réglages : ce que le serveur propose, ce qui
    /// est installé, et les gestes pour passer de l'un à l'autre.
    pub(crate) fn onglet_modules(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui::hint(
            ui,
            "Des programmes à installer en un clic, choisis par le propriétaire du serveur et signés : \
             ki-chat vérifie chaque fichier avant de l'installer, dans ton profil, sans droits \
             d'administrateur. Les mises à jour sont proposées, jamais imposées.",
        );
        ui.add_space(espace::L);

        if !modules::PRIS_EN_CHARGE {
            ui::bandeau(ui, Ton::Discret, "Les modules arrivent d'abord sous Windows.");
            return;
        }
        match &self.modules.catalogue {
            EtatCatalogue::NonServi => {
                ui::bandeau(ui, Ton::Discret, "Connecte-toi à un serveur à jour pour voir ses modules.");
            }
            EtatCatalogue::Attente => ui::hint(ui, "catalogue demandé au serveur…"),
            EtatCatalogue::Aucun => ui::bandeau(ui, Ton::Discret, "Ce serveur ne propose pas encore de modules."),
            EtatCatalogue::Refuse(e) => {
                let texte = format!("Le catalogue de ce serveur est refusé : {e}. Rien n'en sera installé.");
                ui::bandeau(ui, Ton::Danger, &texte);
            }
            EtatCatalogue::Pret(lu) => {
                ui::hint(ui, format!("Catalogue de ce serveur : série {}, signature vérifiée.", lu.serie));
            }
        }
        ui.add_space(espace::L);

        if self.modules.en_session {
            ui::bandeau(ui, Ton::Info, "Une aide à distance est en cours : RustDesk reste tel quel jusqu'à la fin.");
            ui.add_space(espace::L);
        }
        let travail = self.modules.travail();
        let occupe = self.modules.occupe();
        for module in self.modules.a_montrer() {
            let installe = self.modules.installe(module.id).cloned();
            let propose = self.modules.propose(module.id).cloned();
            ui::section(ui, Icon::Download, module.nom, Some(module.description), |ui| {
                // Où en est-on.
                let etat = match (&installe, &propose) {
                    (Some(i), Some(p)) if i.version == p.version => format!("Installé : {} (à jour)", i.version),
                    (Some(i), Some(p)) => format!("Installé : {} — le serveur propose la {}", i.version, p.version),
                    (Some(i), None) => format!("Installé : {} — ce serveur ne le propose plus", i.version),
                    (None, Some(p)) => format!("Pas installé — version {}, {:.1} Mo", p.version, megabytes(p.taille)),
                    (None, None) => String::new(),
                };
                ui.label(Texte::Corps.riche(ui, etat));
                ui.add_space(espace::M);

                // Le travail en cours sur ce module, ou son résultat.
                match &travail {
                    Travail::EnCours { module: m, quoi, fait, total } if *m == module.id => {
                        ui.label(Texte::Aide.riche(ui, quoi.as_str()));
                        if *total > 0 {
                            let ratio = *fait as f32 / *total as f32;
                            ui::meter(ui, ratio, Vec2::new(ui.available_width(), 8.0), theme::ACCENT);
                            ui::hint(ui, format!("{:.1} Mo sur {:.1} Mo", megabytes(*fait), megabytes(*total)));
                        }
                        ui.add_space(espace::M);
                    }
                    Travail::Fini { module: m, resultat } if *m == module.id => {
                        let (ton, texte) = match resultat {
                            Ok(t) => (Ton::Accent, t.clone()),
                            Err(e) => (Ton::Danger, e.clone()),
                        };
                        if ui::bandeau_fermable(ui, ton, &texte) {
                            self.modules.effacer_resultat();
                        }
                        ui.add_space(espace::M);
                    }
                    _ => {}
                }

                ui.horizontal_wrapped(|ui| {
                    match (&installe, &propose) {
                        (None, Some(p)) => {
                            let libelle = format!("Installer {}", p.version);
                            if ui::Bouton::new(&libelle).icone(Icon::Download).principal().actif(!occupe).show(ui).clicked() {
                                self.modules.installer(module.id, &ctx);
                            }
                        }
                        (Some(i), Some(p)) if i.version != p.version => {
                            let libelle = format!("Passer à la {}", p.version);
                            if ui::Bouton::new(&libelle).icone(Icon::ArrowDown).principal().actif(!occupe).show(ui).clicked() {
                                self.modules.installer(module.id, &ctx);
                            }
                        }
                        _ => {}
                    }
                    if let Some(precedente) = self.modules.retour_possible(module.id) {
                        let libelle = format!("Revenir à la {precedente}");
                        if ui::Bouton::new(&libelle)
                            .icone(Icon::Repeat)
                            .actif(!occupe)
                            .bulle("la version d'avant est gardée sur ce PC")
                            .show(ui)
                            .clicked()
                        {
                            self.modules.revenir(module.id, &ctx);
                        }
                    }
                    if installe.is_some()
                        && ui::Bouton::new("Désinstaller").icone(Icon::Trash).teinte(Ton::Danger).actif(!occupe).show(ui).clicked()
                    {
                        self.modules.desinstaller(module.id, &ctx);
                    }
                });
            });
        }
    }

    /// Une mise à jour de module à proposer : comme celle de ki-chat,
    /// proposée, jamais imposée, et un refus vaut pour la version.
    pub(crate) fn fenetre_proposition_module(&mut self, ctx: &egui::Context) {
        let Some((module, entree, installee)) = self.modules.proposition() else { return };
        let mut ouverte = true;
        ki_ui::fenetre::Fenetre::new("proposition_module", "Mise à jour d'un module")
            .ouverte(&mut ouverte)
            .fixe()
            .largeur(380.0)
            .ancree(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(Texte::TitreSection.riche(ui, format!("{} {} disponible", module.nom, entree.version)));
                ui::hint(ui, format!("Version installée : {installee} — {:.1} Mo à télécharger", megabytes(entree.taille)));
                ui.add_space(espace::L);
                ui.horizontal(|ui| {
                    if ui::Bouton::new("Mettre à jour").icone(Icon::ArrowDown).principal().show(ui).clicked() {
                        self.modules.installer(module.id, ctx);
                        // Le suivi se lit dans l'onglet Modules.
                        if !self.show_settings {
                            self.basculer_les_reglages();
                        }
                        self.reglages_onglet = crate::reglages_ui::Onglet::Modules;
                    }
                    // Le même mot que pour ki-chat : le refus est mémorisé.
                    if ui::Bouton::new("Ignorer cette version").icone(Icon::Close).show(ui).clicked() {
                        self.modules.refuser(module.id, &entree.version);
                    }
                });
                ui::hint(ui, "La version installée reste là : tu pourras y revenir depuis les réglages.");
            });
        if !ouverte {
            // Fermée sans répondre : on en reparlera à la prochaine connexion.
            self.modules.proposition_fermee = true;
        }
    }

    /// L'onglet « Modules » de l'administration, au propriétaire seul :
    /// publier sur ce serveur un catalogue signé par la chaîne de
    /// publication.
    pub(crate) fn admin_modules_tab(&mut self, ui: &mut egui::Ui, to_send: &mut Vec<ClientMsg>) {
        ui::group_title(ui, Icon::Download, "Catalogue des modules");
        ui::hint(
            ui,
            "Le catalogue dit quels programmes les membres peuvent installer depuis ki-chat. \
             Il est signé par le workflow « Catalogue des modules » de GitHub, après ton accord ; \
             le publier ici est le second verrou : un dépôt piraté peut signer, pas publier.",
        );
        ui.add_space(espace::L);

        // Ce que le serveur sert aujourd'hui.
        let actuel = match &self.modules.catalogue {
            EtatCatalogue::Pret(lu) => format!("Publié : {}", lu.resume()),
            EtatCatalogue::Aucun => "Rien n'est publié sur ce serveur.".into(),
            EtatCatalogue::Refuse(e) => format!("Le catalogue publié est refusé par ce ki-chat : {e}"),
            EtatCatalogue::Attente => "catalogue demandé au serveur…".into(),
            EtatCatalogue::NonServi => "Ce serveur ne connaît pas encore les modules.".into(),
        };
        ui.label(Texte::Corps.riche(ui, actuel));
        ui.add_space(espace::L);

        if ui::Bouton::new("Choisir un catalogue signé…").icone(Icon::Paperclip).show(ui).clicked() {
            if let Some(chemin) = choisir_catalogue() {
                self.modules.choisir_a_publier(&chemin);
            }
        }
        ui::hint(ui, "Le fichier catalogue.txt, avec catalogue.txt.sig dans le même dossier.");

        let mut publier = None;
        match &self.modules.publication.choisi {
            None => {}
            Some(Err(e)) => {
                ui.add_space(espace::M);
                ui::bandeau(ui, Ton::Danger, &format!("Refusé : {e}"));
            }
            Some(Ok((signe, lu))) => {
                ui.add_space(espace::M);
                ui.label(Texte::TitreSection.riche(ui, format!("Série {} — signature vérifiée", lu.serie)));
                ui.add_space(espace::S);
                if lu.entrees.is_empty() {
                    ui::hint(ui, "Aucun module : publier ce catalogue retire tous les modules de ce serveur.");
                }
                // Tout ce que les membres vont télécharger, en clair : c'est
                // ici qu'un lien qui n'a rien à faire là se voit.
                for e in &lu.entrees {
                    ui.label(Texte::Corps.riche(ui, format!("{} {} ({}) — {:.1} Mo", e.module, e.version, e.plateforme, megabytes(e.taille))));
                    ui.label(Texte::Aide.riche(ui, e.url.as_str()));
                    ui.add_space(espace::S);
                }
                ui.add_space(espace::M);
                let envoye = self.modules.publication.envoye;
                if ui::Bouton::new("Publier sur ce serveur")
                    .icone(Icon::Send)
                    .principal()
                    .actif(!envoye && !matches!(self.modules.catalogue, EtatCatalogue::NonServi))
                    .en_charge(envoye)
                    .show(ui)
                    .clicked()
                {
                    publier = Some(signe.clone());
                }
                if let Some(raison) = &self.modules.publication.refus {
                    ui.add_space(espace::M);
                    ui::bandeau(ui, Ton::Danger, &format!("Le serveur n'a pas publié ce catalogue : {raison}"));
                }
            }
        }
        if let Some(catalogue) = publier {
            self.modules.publication.envoye = true;
            self.modules.publication.refus = None;
            to_send.push(ClientMsg::PublierCatalogue { catalogue });
        }
    }
}

/// Le sélecteur de fichiers du système. Le ki-chat de test (`--mcp`), qui
/// ne pilote pas les fenêtres du système, prend à la place le fichier que
/// désigne `KI_ESSAI_CATALOGUE`.
fn choisir_catalogue() -> Option<std::path::PathBuf> {
    #[cfg(all(debug_assertions, windows))]
    if crate::mcp::demande() {
        if let Some(chemin) = std::env::var_os("KI_ESSAI_CATALOGUE") {
            return Some(chemin.into());
        }
    }
    rfd::FileDialog::new().add_filter("Catalogue des modules", &["txt"]).pick_file()
}
