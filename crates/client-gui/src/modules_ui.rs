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
use crate::modules::{self, EtatCatalogue, Genre, Travail};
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
        ui::hint(
            ui,
            "Des programmes à installer en un clic, choisis par le propriétaire du serveur et signés : \
             ki-chat vérifie chaque fichier avant de l'installer, dans ton profil, sans droits \
             d'administrateur. Les mises à jour sont proposées, jamais imposées.",
        );
        ui.add_space(espace::L);
        self.programmes_du_catalogue(ui);
        pages_web(ui);
    }

    /// Les programmes du catalogue signé de ce serveur, et leurs gestes.
    fn programmes_du_catalogue(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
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
        self.modules.rafraichir();
        let travail = self.modules.travail();
        let occupe = self.modules.occupe();
        let horizon = self.modules.horizon_present();
        let cable = self.modules.cable_present();
        for module in self.modules.a_montrer() {
            let installe = self.modules.installe(module.id).cloned();
            let propose = self.modules.propose(module.id).cloned();
            let icone = match module.genre {
                Genre::Application => Icon::Headphones,
                Genre::Installateur => Icon::Play,
                Genre::Outil | Genre::PackHorizon => Icon::Download,
                Genre::Pilote => Icon::Mic,
                Genre::Donnees => Icon::Star,
            };
            ui::section(ui, icone, module.nom, Some(module.description), |ui| {
                // Où en est-on.
                let etat = match (module.genre, &installe, &propose) {
                    (Genre::Installateur, ..) if horizon => "Installé sur ce PC : il se met à jour tout seul.".into(),
                    (Genre::Pilote, None, _) if cable => "Déjà installé sur ce PC, sans ki-chat : rien à faire.".into(),
                    (Genre::Pilote, Some(i), _) if !cable => {
                        format!("Paquet {} téléchargé, mais le pilote n'est pas installé.", i.version)
                    }
                    (_, Some(i), Some(p)) if i.version == p.version => format!("Installé : {} (à jour)", i.version),
                    (_, Some(i), Some(p)) => format!("Installé : {} — le serveur propose la {}", i.version, p.version),
                    (_, Some(i), None) => format!("Installé : {} — ce serveur ne le propose plus", i.version),
                    // La liste seule pèse quelques octets : les mods se
                    // téléchargent avec elle.
                    (Genre::PackHorizon, None, Some(p)) => format!("Pas installé — version {}", p.version),
                    (_, None, Some(p)) => format!("Pas installé — version {}, {:.1} Mo", p.version, megabytes(p.taille)),
                    (_, None, None) => String::new(),
                };
                ui.label(Texte::Corps.riche(ui, etat));
                if module.genre == Genre::PackHorizon {
                    let pose = match (self.modules.pack_applique(), &installe) {
                        (Some(a), Some(i)) if a.version == i.version => {
                            Some(format!("Posé dans Horizon : {} mods, dans son instance à part.", a.mods.len()))
                        }
                        (Some(a), _) => Some(format!("Dans Horizon, c'est encore la version {} du pack.", a.version)),
                        (None, Some(_)) => Some("Pas encore posé dans Horizon.".into()),
                        (None, None) => None,
                    };
                    if let Some(pose) = pose {
                        ui::hint(ui, pose);
                    }
                    if !horizon {
                        ui.add_space(espace::S);
                        ui::bandeau(ui, Ton::Discret, "Installe d'abord Horizon : le pack se pose dans son lanceur.");
                    }
                }
                if module.genre == Genre::Pilote && !(cable && installe.is_none()) {
                    ui::hint(
                        ui,
                        "C'est un pilote : ki-chat ouvre le programme de VB-Audio, Windows te demande ton \
                         accord, et il faut redémarrer le PC après l'installation comme après la désinstallation.",
                    );
                }
                if module.genre == Genre::Installateur && horizon {
                    ui::hint(
                        ui,
                        "La première fois, Horizon te demande ton compte Microsoft et prépare le jeu \
                         depuis ton Minecraft.",
                    );
                }
                ui.add_space(espace::M);

                // Le travail en cours sur ce module, ou son résultat.
                match &travail {
                    Travail::EnCours { module: m, quoi, fait, total } if *m == module.id => {
                        ui.label(Texte::Aide.riche(ui, quoi.as_str()));
                        if *total > 0 {
                            let ratio = *fait as f32 / *total as f32;
                            ui::meter(ui, ratio, Vec2::new(ui.available_width(), 8.0), theme::ACCENT());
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
                    if module.genre == Genre::Installateur {
                        self.boutons_installateur(ui, module, propose.as_ref(), occupe, &ctx);
                        return;
                    }
                    // Le pack ne s'installe que dans un Horizon déjà là.
                    let possible = !occupe && (module.genre != Genre::PackHorizon || horizon);
                    match (&installe, &propose) {
                        // Déjà là sans nous : rien à installer.
                        (None, Some(_)) if module.genre == Genre::Pilote && cable => {}
                        // Le paquet est là, pas le pilote : rouvrir le
                        // programme de VB-Audio, sans retélécharger.
                        (Some(i), Some(p)) if module.genre == Genre::Pilote && !cable && i.version == p.version => {
                            if ui::Bouton::new("Installer le pilote").icone(Icon::Download).principal().actif(possible).show(ui).clicked() {
                                self.modules.installer(module.id, &ctx);
                            }
                        }
                        (None, Some(p)) => {
                            let libelle = format!("Installer {}", p.version);
                            if ui::Bouton::new(&libelle).icone(Icon::Download).principal().actif(possible).show(ui).clicked() {
                                self.modules.installer(module.id, &ctx);
                            }
                        }
                        (Some(i), Some(p)) if i.version != p.version => {
                            let libelle = format!("Passer à la {}", p.version);
                            if ui::Bouton::new(&libelle).icone(Icon::ArrowDown).principal().actif(possible).show(ui).clicked() {
                                self.modules.installer(module.id, &ctx);
                            }
                        }
                        _ => {}
                    }
                    if module.genre == Genre::Application
                        && installe.is_some()
                        && ui::Bouton::new(&format!("Ouvrir {}", module.nom)).icone(Icon::Play).show(ui).clicked()
                    {
                        if let Err(e) = self.modules.ouvrir(module.id) {
                            self.info = Some(e);
                        }
                    }
                    if module.genre == Genre::PackHorizon && installe.is_some() && horizon {
                        let a_poser = self.modules.pack_a_appliquer().is_some();
                        let bouton = if a_poser {
                            ui::Bouton::new("Poser dans Horizon").icone(Icon::ArrowDown).principal()
                        } else {
                            ui::Bouton::new("Reposer dans Horizon")
                                .icone(Icon::Refresh)
                                .bulle("remet les mods, la version du jeu et le serveur, si quelque chose a bougé")
                        };
                        if bouton.actif(!occupe).show(ui).clicked() {
                            self.modules.appliquer(&ctx);
                        }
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
                    let libelle = if module.genre == Genre::PackHorizon { "Retirer le pack" } else { "Désinstaller" };
                    if installe.is_some()
                        && ui::Bouton::new(libelle).icone(Icon::Trash).teinte(Ton::Danger).actif(!occupe).show(ui).clicked()
                    {
                        self.modules.desinstaller(module.id, &ctx);
                    }
                });
            });
        }
    }

    /// Les gestes d'un logiciel qui s'installe par son propre programme
    /// (Horizon) : l'installer s'il n'est pas là, sinon l'ouvrir, ou ouvrir
    /// sa désinstallation.
    fn boutons_installateur(
        &mut self,
        ui: &mut egui::Ui,
        module: &modules::ModuleConnu,
        propose: Option<&ki_modules::Entree>,
        occupe: bool,
        ctx: &egui::Context,
    ) {
        if !self.modules.horizon_present() {
            if let Some(p) = propose {
                let libelle = format!("Installer {}", p.version);
                if ui::Bouton::new(&libelle).icone(Icon::Download).principal().actif(!occupe).show(ui).clicked() {
                    self.modules.installer(module.id, ctx);
                }
            }
            return;
        }
        if ui::Bouton::new(&format!("Ouvrir {}", module.nom)).icone(Icon::Play).principal().show(ui).clicked() {
            if let Err(e) = self.modules.ouvrir(module.id) {
                self.info = Some(e);
            }
        }
        if ui::Bouton::new("Désinstaller…")
            .icone(Icon::Trash)
            .teinte(Ton::Danger)
            .actif(!occupe)
            .bulle("ouvre la désinstallation d'Horizon ; tes mondes restent")
            .show(ui)
            .clicked()
        {
            self.modules.desinstaller(module.id, ctx);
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

/// Les pages web du groupe ([`modules::PAGES`]), sous les programmes : un
/// bouton les ouvre dans le navigateur, sur tous les systèmes.
fn pages_web(ui: &mut egui::Ui) {
    for page in modules::PAGES {
        ui::section(ui, Icon::Send, page.nom, Some(page.description), |ui| {
            let libelle = format!("Ouvrir {}", page.nom);
            if ui::Bouton::new(&libelle).icone(Icon::Play).principal().bulle(page.adresse).show(ui).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(page.adresse));
            }
            ui.add_space(espace::S);
            let adresse = page.adresse.trim_start_matches("https://").trim_end_matches('/');
            ui::hint(ui, format!("Sur ton téléphone, ouvre {adresse} dans le navigateur."));
        });
    }
}

/// Le sélecteur de fichiers du système. Le ki-chat de test (`--mcp`), qui
/// ne pilote pas les fenêtres du système, prend à la place le fichier que
/// désigne `KI_ESSAI_CATALOGUE`.
fn choisir_catalogue() -> Option<std::path::PathBuf> {
    #[cfg(all(debug_assertions, windows))]
    if crate::essai::actif() {
        if let Some(chemin) = std::env::var_os("KI_ESSAI_CATALOGUE") {
            return Some(chemin.into());
        }
    }
    rfd::FileDialog::new().add_filter("Catalogue des modules", &["txt"]).pick_file()
}
