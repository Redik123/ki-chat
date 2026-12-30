//! L'interface de l'aide à distance : « Demander de l'aide » dans le menu
//! d'un dépanneur, la fenêtre de la personne aidée, celle du dépanneur, et
//! les messages du serveur. La mécanique est dans `aide.rs`.

use eframe::egui::{self, Align2};
use ki_protocol::{perm, Member, ServerMsg};
use ki_ui::jetons::espace;
use ki_ui::typo::Texte;

use crate::aide::{self, Demande};
use crate::icons::Icon;
use crate::modules::Travail;
use crate::rustdesk;
use crate::ui::{self, Ton};
use crate::KiApp;

/// Le module qui fait l'aide à distance.
const MODULE: &str = "rustdesk";

impl KiApp {
    /// Ce membre peut-il dépanner ? D'après ses rôles, comme le serveur le
    /// vérifiera.
    pub(crate) fn peut_depanner(&self, m: &Member) -> bool {
        let perms = self
            .session
            .roles
            .iter()
            .filter(|r| r.id == ki_protocol::ROLE_EVERYONE || m.roles.contains(&r.id))
            .fold(0, |acc, r| acc | r.perms);
        m.admin || perm::has(perms, perm::DEPANNER)
    }

    /// Les messages de l'aide à distance.
    pub(crate) fn recu_aide(&mut self, msg: ServerMsg) {
        match msg {
            ServerMsg::AideEnvoyee { session, .. } => {
                if let Some(fin) = self.aide.sur_envoyee(session) {
                    self.send(fin);
                }
            }
            ServerMsg::AideRefusee { raison } => self.aide.sur_refusee(ki_protocol::safe_display(&raison, 300)),
            ServerMsg::AideDemandee { session, de: _, nom, admin } => {
                // Quelqu'un attend : un appel personnel, comme un poke.
                let nom = ki_protocol::safe_display(&nom, 64);
                self.play_sfx(crate::sfx::POKE);
                self.wants_attention = true;
                self.attention_critique = true;
                self.overlay.annoncer(format!("{nom} demande ton aide"));
                self.aide.sur_demandee(session, nom, admin);
            }
            ServerMsg::AidePrise { session } => {
                self.aide.sur_prise(session);
                if matches!(self.aide.demande, Demande::Prise { .. }) {
                    self.wants_attention = true;
                }
            }
            ServerMsg::AideConnecter { session, id_rustdesk } => {
                if let Some(id) = self.aide.sur_connecter(session, id_rustdesk).map(|e| e.id_rustdesk.clone()) {
                    self.connecter_rustdesk(&id);
                }
            }
            ServerMsg::AideFinie { session, raison } => {
                let raison = ki_protocol::safe_display(&raison, 200);
                match self.aide.sur_finie(session, &raison) {
                    Some(texte) => self.info = Some(texte),
                    None => self.wants_attention |= matches!(self.aide.demande, Demande::Fini { .. }),
                }
            }
            // L'aiguillage de `handle_server_msg` n'envoie ici que ce qui précède.
            _ => {}
        }
    }

    /// Dans la boucle, même fenêtre cachée : le lancement de RustDesk,
    /// l'expiration, RustDesk fermé par la personne aidée.
    pub(crate) fn tick_aide(&mut self, ctx: &egui::Context) {
        if let Some(message) = self.aide.tick() {
            self.send(message);
        }
        // RustDesk ne bouge pas sous une aide en cours.
        self.modules.en_session = self.aide.demande_active();
        if self.aide.a_surveiller() {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
    }

    /// Côté dépanneur : RustDesk vers la personne aidée.
    fn connecter_rustdesk(&mut self, id: &str) {
        let resultat = match (self.modules.executable(MODULE), &self.aide.config) {
            (Some(module), Some(config)) => rustdesk::connecter(&module, config, id).map_err(|e| format!("{e:#}")),
            (None, _) => Err("RustDesk n'est pas installé sur ce PC : installe-le, puis « Rouvrir RustDesk ».".into()),
            (_, None) => Err("ce serveur n'a pas de serveur RustDesk".into()),
        };
        if let Err(e) = resultat {
            tracing::warn!("aide à distance : {e}");
            self.aide.erreur = Some(e);
        }
    }

    /// Les fenêtres de l'aide à distance, des deux côtés.
    pub(crate) fn fenetres_aide(&mut self, ctx: &egui::Context) {
        self.fenetre_demande_aide(ctx);
        self.fenetre_depanneur(ctx);
    }

    /// RustDesk n'est pas installé : de quoi l'installer sans quitter la
    /// fenêtre. Rend vrai s'il est installé.
    fn rustdesk_pret(&mut self, ui: &mut egui::Ui) -> bool {
        if self.modules.executable(MODULE).is_some() {
            return true;
        }
        let ctx = ui.ctx().clone();
        match self.modules.travail() {
            Travail::EnCours { quoi, fait, total, .. } => {
                ui::hint(ui, quoi);
                if total > 0 {
                    let largeur = ui.available_width();
                    ui::meter(ui, fait as f32 / total as f32, egui::vec2(largeur, 8.0), crate::theme::ACCENT());
                }
            }
            travail => {
                if let Travail::Fini { resultat: Err(e), .. } = travail {
                    ui::bandeau(ui, Ton::Danger, &e);
                    ui.add_space(espace::S);
                }
                if self.modules.propose(MODULE).is_some() {
                    ui::bandeau(ui, Ton::Alerte, "Le RustDesk de ki-chat n'est pas encore installé.");
                    ui.add_space(espace::S);
                    if ui::Bouton::new("Installer RustDesk").icone(Icon::Download).principal().show(ui).clicked() {
                        self.modules.installer(MODULE, &ctx);
                    }
                } else {
                    ui::bandeau(ui, Ton::Alerte, "Le RustDesk de ki-chat n'est pas installé, et ce serveur ne le propose pas.");
                }
            }
        }
        ui.add_space(espace::M);
        false
    }

    /// La fenêtre de la personne aidée, de la demande à la fin.
    fn fenetre_demande_aide(&mut self, ctx: &egui::Context) {
        let mut a_envoyer = None;
        match &self.aide.demande {
            Demande::Rien => {}
            Demande::Choix { .. } | Demande::Fini { .. } => {
                let mut ouverte = true;
                ki_ui::fenetre::Fenetre::new("aide_demande", "Aide à distance")
                    .ouverte(&mut ouverte)
                    .fixe()
                    .largeur(420.0)
                    .ancree(Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        if matches!(self.aide.demande, Demande::Choix { .. }) {
                            self.contenu_choix(ui);
                        } else if let Demande::Fini { message, echec } = &self.aide.demande {
                            let ton = if *echec { Ton::Danger } else { Ton::Info };
                            ui::bandeau(ui, ton, message);
                            ui.add_space(espace::L);
                            if ui::Bouton::new("Fermer").show(ui).clicked() {
                                self.aide.demande = Demande::Rien;
                            }
                        }
                    });
                if !ouverte {
                    a_envoyer = self.aide.terminer();
                }
            }
            Demande::Lancement { nom, .. } | Demande::Envoyee { nom, .. } | Demande::Prise { nom, .. } => {
                let nom = nom.clone();
                ki_ui::fenetre::Fenetre::new("aide_en_cours", "Aide à distance")
                    .fixe()
                    .largeur(340.0)
                    .ancree(Align2::RIGHT_TOP, [-16.0, 56.0])
                    .show(ctx, |ui| {
                        let (titre, explication, bouton) = match &self.aide.demande {
                            Demande::Lancement { .. } => (
                                "RustDesk se lance…".to_string(),
                                format!("La demande partira vers {nom} dès qu'il sera prêt."),
                                "Annuler",
                            ),
                            Demande::Envoyee { depuis, .. } => {
                                let reste = aide::EXPIRATION.saturating_sub(depuis.elapsed()).as_secs();
                                (
                                    format!("Demande envoyée à {nom}"),
                                    format!(
                                        "Quand {nom} prendra la main, RustDesk te demandera d'accepter : \
                                         clique « Accepter ». Sans réponse, la demande s'arrête dans {}:{:02}.",
                                        reste / 60,
                                        reste % 60
                                    ),
                                    "Annuler la demande",
                                )
                            }
                            _ => (
                                format!("{nom} prend la main"),
                                "Accepte dans la fenêtre de RustDesk. Pour tout arrêter : ce bouton, ou fermer RustDesk."
                                    .to_string(),
                                "Terminer l'aide",
                            ),
                        };
                        ui.label(Texte::TitreSection.riche(ui, titre));
                        ui.add_space(espace::XS);
                        ui.label(Texte::Corps.riche(ui, explication));
                        ui.add_space(espace::L);
                        if ui::Bouton::new(bouton).icone(Icon::Close).teinte(Ton::Danger).show(ui).clicked() {
                            a_envoyer = self.aide.terminer();
                        }
                    });
            }
        }
        if let Some(message) = a_envoyer {
            self.send(message);
        }
    }

    /// Le choix avant la demande : à qui, avec ou sans élévation.
    fn contenu_choix(&mut self, ui: &mut egui::Ui) {
        let Demande::Choix { nom, admin, erreur, .. } = &mut self.aide.demande else { return };
        let nom = nom.clone();
        ui.label(Texte::TitreSection.riche(ui, format!("Demander de l'aide à {nom}")));
        ui.add_space(espace::XS);
        ui.label(Texte::Corps.riche(
            ui,
            format!(
                "ki-chat ouvre RustDesk, et {nom} pourra voir ton écran et prendre la main sur ton PC — \
                 après ton accord, dans RustDesk. Tu pourras tout arrêter à tout moment."
            ),
        ));
        ui.add_space(espace::M);
        ui::interrupteur(ui, admin, "Autoriser les actions administrateur");
        ui::hint(
            ui,
            "Windows te demandera de confirmer au lancement. Sans ça, il ne pourra pas cliquer dans les \
             fenêtres qui demandent les droits d'administrateur (installations, Gestionnaire des tâches…).",
        );
        if *admin && rustdesk::rustdesk_installe().is_some() {
            ui.add_space(espace::S);
            ui::bandeau(
                ui,
                Ton::Alerte,
                "Un RustDesk est installé dans les programmes de ce PC : il empêche l'élévation, les actions \
                 administrateur ne marcheront pas.",
            );
        }
        if let Some(e) = erreur {
            ui.add_space(espace::S);
            ui::bandeau(ui, Ton::Danger, e);
        }
        ui.add_space(espace::L);
        let pret = self.rustdesk_pret(ui);
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            if ui::Bouton::new("Demander l'aide")
                .icone(Icon::Screen)
                .principal()
                .actif(pret && !self.modules.occupe())
                .show(ui)
                .clicked()
            {
                let module = self.modules.executable(MODULE);
                self.aide.demander(module, &ctx);
            }
            if ui::Bouton::new("Annuler").show(ui).clicked() {
                self.aide.demande = Demande::Rien;
            }
        });
    }

    /// La fenêtre du dépanneur : les demandes reçues, les prises en main en
    /// cours, ce qui n'a pas marché.
    fn fenetre_depanneur(&mut self, ctx: &egui::Context) {
        if self.aide.recues.is_empty() && self.aide.en_main.is_empty() && self.aide.erreur.is_none() {
            return;
        }
        let mut a_envoyer = Vec::new();
        let mut rouvrir = None;
        ki_ui::fenetre::Fenetre::new("aide_depanneur", "Aide à distance")
            .fixe()
            .largeur(380.0)
            .ancree(Align2::CENTER_TOP, [0.0, 56.0])
            .show(ctx, |ui| {
                let pret = self.rustdesk_pret(ui);
                // Un RustDesk réglé sur un autre serveur prendrait la
                // connexion pour lui, et la raterait.
                if let (Some(regle), Some(config)) = (rustdesk::serveur_regle(), &self.aide.config) {
                    if rustdesk::hote(&regle) != rustdesk::hote(&config.hote) {
                        ui::bandeau(
                            ui,
                            Ton::Alerte,
                            &format!(
                                "Ton RustDesk est réglé sur {regle}, pas sur {} : la connexion ne passera pas. \
                                 Change son serveur, ou retire-le de ses réglages.",
                                config.hote
                            ),
                        );
                        ui.add_space(espace::S);
                    }
                }
                let attente = self.aide.prise_demandee;
                for recue in &self.aide.recues {
                    ui.label(Texte::TitreSection.riche(ui, format!("{} demande ton aide", recue.nom)));
                    let depuis = recue.recue.elapsed().as_secs();
                    let quand = if depuis < 60 { "à l'instant".to_string() } else { format!("il y a {} min", depuis / 60) };
                    let admin = if recue.admin { " — avec les actions administrateur autorisées" } else { "" };
                    ui::hint(ui, format!("{quand}{admin}"));
                    ui.add_space(espace::S);
                    ui.horizontal(|ui| {
                        if ui::Bouton::new("Prendre la main")
                            .icone(Icon::Screen)
                            .principal()
                            .actif(pret && attente.is_none())
                            .en_charge(attente == Some(recue.session))
                            .show(ui)
                            .clicked()
                        {
                            a_envoyer.push(Action::Prendre(recue.session));
                        }
                        if ui::Bouton::new("Refuser").icone(Icon::Close).show(ui).clicked() {
                            a_envoyer.push(Action::Refuser(recue.session));
                        }
                    });
                    ui.add_space(espace::M);
                }
                for en_main in &self.aide.en_main {
                    ui.label(Texte::TitreSection.riche(ui, format!("Tu as la main chez {}", en_main.nom)));
                    ui::hint(ui, "La fenêtre de RustDesk est à toi ; la personne peut tout arrêter de son côté.");
                    ui.add_space(espace::S);
                    ui.horizontal(|ui| {
                        if ui::Bouton::new("Rouvrir RustDesk").icone(Icon::Repeat).actif(pret).show(ui).clicked() {
                            rouvrir = Some(en_main.id_rustdesk.clone());
                        }
                        if ui::Bouton::new("Terminer").icone(Icon::Close).teinte(Ton::Danger).show(ui).clicked() {
                            a_envoyer.push(Action::Terminer(en_main.session));
                        }
                    });
                    ui.add_space(espace::M);
                }
                if let Some(e) = &self.aide.erreur {
                    if ui::bandeau_fermable(ui, Ton::Danger, e) {
                        a_envoyer.push(Action::OublierErreur);
                    }
                }
            });
        if let Some(id) = rouvrir {
            self.aide.erreur = None;
            self.connecter_rustdesk(&id);
        }
        for action in a_envoyer {
            let message = match action {
                Action::Prendre(session) => self.aide.prendre(session),
                Action::Refuser(session) => Some(self.aide.refuser(session)),
                Action::Terminer(session) => Some(self.aide.terminer_en_main(session)),
                Action::OublierErreur => {
                    self.aide.erreur = None;
                    None
                }
            };
            if let Some(message) = message {
                self.send(message);
            }
        }
    }
}

/// Ce que le dépanneur a cliqué, fait une fois la fenêtre dessinée.
enum Action {
    Prendre(u64),
    Refuser(u64),
    Terminer(u64),
    OublierErreur,
}
