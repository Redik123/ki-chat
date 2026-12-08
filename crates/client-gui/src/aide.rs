//! L'aide à distance, côté client (PLAN.md, étape 3) : la mécanique, sans
//! interface (elle est dans `aide_ui.rs`).
//!
//! - **La personne aidée** choisit un dépanneur, et coche ou non « Autoriser
//!   les actions administrateur ». Son ki-chat lance RustDesk (le module),
//!   réglé sur le serveur RustDesk du groupe, avec la validation par clic ;
//!   puis il envoie la demande, avec l'identifiant RustDesk. RustDesk
//!   s'arrête à la fin de la session, si personne ne répond dans les 5
//!   minutes, si la connexion au serveur tombe, si ki-chat se ferme — et
//!   ses réglages d'avant sont remis.
//! - **Le dépanneur** voit la demande, prend la main (le serveur lui donne
//!   alors l'identifiant, à lui seul) ou la refuse. Son RustDesk se
//!   connecte, et la personne aidée accepte dans RustDesk.
//!
//! Les messages à envoyer au serveur sont rendus à l'appelant : l'état ne
//! tient pas la connexion.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ki_protocol::{ClientMsg, ConfigDepannage, UserId};

use crate::rustdesk;

/// Comme le serveur : une demande sans réponse s'arrête au bout de 5 min.
pub(crate) const EXPIRATION: Duration = Duration::from_secs(5 * 60);
/// Le temps laissé à RustDesk, tout juste lancé, pour donner son identifiant.
const PATIENCE_ID: Duration = Duration::from_secs(25);
/// Le temps laissé à RustDesk pour s'arrêter avant de remettre ses réglages.
const PATIENCE_ARRET: Duration = Duration::from_secs(5);
/// RustDesk tourne-t-il encore ? Pas à chaque image : deux fois par seconde.
const CONTROLE: Duration = Duration::from_millis(500);

/// Ce qu'on dit à qui a déjà un RustDesk ouvert.
pub(crate) const QUITTER_LE_SIEN: &str = "Un RustDesk est déjà ouvert sur ce PC : quitte-le le temps de l'aide \
     (clic droit sur son icône près de l'horloge, puis « Quitter » ou « Arrêter le service »), puis réessaie. \
     Tes réglages de RustDesk seront remis tels quels après.";

/// Où ki-chat garde les réglages de RustDesk d'avant la session : à côté
/// des modules, pas dedans (leur nettoyage efface ce qu'il ne connaît pas).
fn garde() -> Option<PathBuf> {
    Some(crate::modules::racine()?.parent()?.join("aide-a-distance"))
}

type Lance = Result<(rustdesk::Lancement, String), String>;
/// Le résultat d'un lancement, posé par son fil.
type Fil = Arc<Mutex<Option<Lance>>>;

/// Côté personne aidée : où en est sa demande.
pub(crate) enum Demande {
    Rien,
    /// La fenêtre de demande est ouverte.
    Choix { depanneur: UserId, nom: String, admin: bool, erreur: Option<String> },
    /// RustDesk se lance, sur un fil.
    Lancement { depanneur: UserId, nom: String, admin: bool, fil: Fil },
    /// La demande est partie ; le serveur rend son numéro.
    Envoyee { nom: String, session: Option<u64>, depuis: Instant },
    /// Le dépanneur a pris la main.
    Prise { nom: String, session: u64 },
    /// C'est fini : ce qu'il faut en lire.
    Fini { message: String, echec: bool },
}

/// Côté dépanneur : une demande reçue, pas encore prise.
pub(crate) struct Recue {
    pub(crate) session: u64,
    pub(crate) nom: String,
    pub(crate) admin: bool,
    pub(crate) recue: Instant,
}

/// Côté dépanneur : une session où il a pris la main.
pub(crate) struct EnMain {
    pub(crate) session: u64,
    pub(crate) nom: String,
    /// Gardé pour relancer RustDesk si sa fenêtre a été fermée.
    pub(crate) id_rustdesk: String,
}

pub(crate) struct Aide {
    /// Le serveur RustDesk du groupe, donné par l'accueil. Sans lui, pas
    /// d'aide à distance.
    pub(crate) config: Option<ConfigDepannage>,
    pub(crate) demande: Demande,
    /// Le RustDesk lancé pour la demande en cours.
    lancement: Option<rustdesk::Lancement>,
    /// Des lancements abandonnés en route : leur RustDesk s'arrête dès
    /// qu'il est là.
    abandonnes: Vec<Fil>,
    dernier_controle: Option<Instant>,
    pub(crate) recues: Vec<Recue>,
    pub(crate) en_main: Vec<EnMain>,
    /// La prise de main envoyée, en attente de l'identifiant.
    pub(crate) prise_demandee: Option<u64>,
    /// Ce qui n'a pas marché côté dépanneur.
    pub(crate) erreur: Option<String>,
}

impl Aide {
    /// Au démarrage : une session interrompue (ki-chat arrêté net, PC
    /// éteint) a pu laisser les réglages de RustDesk à ceux de l'aide. Ils
    /// sont remis, sur un fil, si aucun RustDesk ne tourne.
    pub(crate) fn nouvelle() -> Self {
        if crate::modules::PRIS_EN_CHARGE {
            std::thread::spawn(|| {
                if let Some(garde) = garde() {
                    if garde.exists() && !rustdesk::rustdesk_en_marche() {
                        rustdesk::restaurer_options(&garde);
                    }
                }
            });
        }
        Self {
            config: None,
            demande: Demande::Rien,
            lancement: None,
            abandonnes: Vec::new(),
            dernier_controle: None,
            recues: Vec::new(),
            en_main: Vec::new(),
            prise_demandee: None,
            erreur: None,
        }
    }

    /// Ce serveur et ce ki-chat savent-ils faire de l'aide à distance ?
    pub(crate) fn disponible(&self) -> bool {
        crate::modules::PRIS_EN_CHARGE && self.config.is_some()
    }

    /// Une demande est-elle en cours chez nous (RustDesk lancé, ou qui se
    /// lance) ?
    pub(crate) fn demande_active(&self) -> bool {
        matches!(self.demande, Demande::Lancement { .. } | Demande::Envoyee { .. } | Demande::Prise { .. })
    }

    /// Quelque chose à surveiller : il faut repasser bientôt.
    pub(crate) fn a_surveiller(&self) -> bool {
        self.demande_active() || !self.abandonnes.is_empty() || !self.recues.is_empty()
    }

    pub(crate) fn sur_bienvenue(&mut self, config: Option<ConfigDepannage>) {
        self.config = config.filter(ConfigDepannage::valide);
    }

    /// La connexion au serveur est perdue : il a fini nos sessions de son
    /// côté, on les finit du nôtre.
    pub(crate) fn sur_deconnexion(&mut self) {
        if self.demande_active() {
            self.finir_ici("La connexion au serveur est coupée : l'aide à distance s'arrête, et RustDesk avec.", true);
        } else if matches!(self.demande, Demande::Choix { .. }) {
            self.demande = Demande::Rien;
        }
        self.config = None;
        self.recues.clear();
        self.en_main.clear();
        self.prise_demandee = None;
        self.erreur = None;
    }

    /// ki-chat se ferme : RustDesk s'arrête et ses réglages sont remis, tout
    /// de suite. Rend la fin à dire au serveur.
    pub(crate) fn a_la_fermeture(&mut self) -> Option<ClientMsg> {
        let session = self.session_en_cours();
        if let Some(lancement) = self.lancement.take() {
            drop(lancement);
            if let Some(garde) = garde() {
                remettre(&garde, Duration::from_secs(2));
            }
        }
        session.map(|session| ClientMsg::FinAide { session })
    }

    fn session_en_cours(&self) -> Option<u64> {
        match &self.demande {
            Demande::Envoyee { session, .. } => *session,
            Demande::Prise { session, .. } => Some(*session),
            _ => None,
        }
    }

    // -----------------------------------------------------------------
    // Côté personne aidée.
    // -----------------------------------------------------------------

    /// Ouvre la fenêtre de demande, vers ce dépanneur.
    pub(crate) fn ouvrir(&mut self, depanneur: UserId, nom: String) {
        if !self.demande_active() {
            self.demande = Demande::Choix { depanneur, nom, admin: false, erreur: None };
        }
    }

    /// « Demander » : RustDesk se lance sur un fil, la demande partira avec
    /// son identifiant. `module` : le RustDesk installé, s'il l'est.
    pub(crate) fn demander(&mut self, module: Option<PathBuf>, ctx: &eframe::egui::Context) {
        let Demande::Choix { depanneur, nom, admin, erreur } = &mut self.demande else { return };
        let pret = match (&self.config, module, garde()) {
            (None, _, _) => Err("ce serveur n'a pas de serveur RustDesk"),
            (_, None, _) => Err("installe d'abord RustDesk"),
            (_, _, None) => Err("dossier du profil introuvable"),
            (Some(config), Some(module), Some(garde)) => Ok((config.clone(), module, garde)),
        };
        let (config, module, garde) = match pret {
            Ok(pret) => pret,
            Err(e) => {
                *erreur = Some(e.into());
                return;
            }
        };
        // Le nôtre ne se lancerait pas à côté : son lancement montrerait
        // l'autre fenêtre, réglée sur un autre serveur.
        if rustdesk::rustdesk_en_marche() {
            *erreur = Some(QUITTER_LE_SIEN.into());
            return;
        }
        let fil: Fil = Arc::default();
        let (sortie, ctx, avec_admin) = (fil.clone(), ctx.clone(), *admin);
        std::thread::spawn(move || {
            let lance = lancer(&garde, &module, &config, avec_admin);
            match &lance {
                Ok((_, id)) => tracing::info!("aide à distance : RustDesk lancé, identifiant {id}"),
                Err(e) => tracing::warn!("aide à distance : {e}"),
            }
            *sortie.lock().unwrap() = Some(lance);
            ctx.request_repaint();
        });
        self.demande = Demande::Lancement { depanneur: *depanneur, nom: nom.clone(), admin: *admin, fil };
    }

    /// « Annuler » ou « Terminer », par la personne aidée — ou la fenêtre
    /// de demande ou de fin, simplement fermée.
    pub(crate) fn terminer(&mut self) -> Option<ClientMsg> {
        let session = self.session_en_cours();
        if self.demande_active() {
            self.finir_ici("", false);
        }
        self.demande = Demande::Rien;
        session.map(|session| ClientMsg::FinAide { session })
    }

    /// Arrête tout chez nous — RustDesk, puis ses réglages —, et laisse un
    /// message à lire.
    fn finir_ici(&mut self, message: impl Into<String>, echec: bool) {
        let avant = std::mem::replace(&mut self.demande, Demande::Fini { message: message.into(), echec });
        match avant {
            // Le fil n'a pas fini : son RustDesk s'arrêtera en arrivant.
            Demande::Lancement { fil, .. } => self.abandonnes.push(fil),
            _ => arreter(self.lancement.take()),
        }
    }

    fn rustdesk_ouvert(&self) -> bool {
        self.lancement.as_ref().is_some_and(rustdesk::Lancement::en_marche)
    }

    /// À chaque tour de la boucle : le lancement fini, l'expiration,
    /// RustDesk fermé par la personne, les demandes reçues trop vieilles.
    /// Rend ce qu'il faut envoyer au serveur.
    pub(crate) fn tick(&mut self) -> Option<ClientMsg> {
        self.abandonnes.retain(|fil| match fil.lock().unwrap().take() {
            Some(Ok((lancement, _))) => {
                arreter(Some(lancement));
                false
            }
            // Le fil a déjà tout remis en ordre.
            Some(Err(_)) => false,
            None => true,
        });
        self.recues.retain(|r| r.recue.elapsed() < EXPIRATION);

        if let Demande::Lancement { depanneur, nom, admin, fil } = &self.demande {
            let fini = fil.lock().unwrap().take();
            return match fini {
                None => None,
                Some(Ok((lancement, id_rustdesk))) => {
                    let message = ClientMsg::DemanderAide { depanneur: *depanneur, id_rustdesk, admin: *admin };
                    self.demande = Demande::Envoyee { nom: nom.clone(), session: None, depuis: Instant::now() };
                    self.lancement = Some(lancement);
                    Some(message)
                }
                Some(Err(e)) => {
                    self.demande = Demande::Fini { message: e, echec: true };
                    None
                }
            };
        }

        // Le reste ne se regarde que deux fois par seconde.
        if self.dernier_controle.is_some_and(|d| d.elapsed() < CONTROLE) {
            return None;
        }
        self.dernier_controle = Some(Instant::now());
        let session = self.session_en_cours();
        match &self.demande {
            Demande::Envoyee { depuis, .. } if depuis.elapsed() >= EXPIRATION => {
                self.finir_ici("Personne n'a pris la main à temps : la demande a expiré, et RustDesk est arrêté.", true);
            }
            Demande::Envoyee { .. } if !self.rustdesk_ouvert() => {
                self.finir_ici("RustDesk a été fermé : la demande d'aide est annulée.", false);
            }
            Demande::Prise { .. } if !self.rustdesk_ouvert() => {
                self.finir_ici("RustDesk a été fermé : l'aide à distance est terminée.", false);
            }
            _ => return None,
        }
        session.map(|session| ClientMsg::FinAide { session })
    }

    /// `AideEnvoyee` : la demande est partie, voici son numéro.
    pub(crate) fn sur_envoyee(&mut self, session: u64) -> Option<ClientMsg> {
        match &mut self.demande {
            Demande::Envoyee { session: numero @ None, .. } => {
                *numero = Some(session);
                None
            }
            // Annulée entre-temps : le serveur l'apprend.
            _ => Some(ClientMsg::FinAide { session }),
        }
    }

    /// `AideRefusee` : la demande n'est pas partie — ou, chez le dépanneur,
    /// la prise de main n'a pas abouti.
    pub(crate) fn sur_refusee(&mut self, raison: String) {
        if matches!(self.demande, Demande::Envoyee { session: None, .. }) {
            self.finir_ici(format!("La demande n'est pas partie : {raison}."), true);
        } else {
            self.prise_demandee = None;
            self.erreur = Some(raison);
        }
    }

    /// `AidePrise` : chez la personne aidée, le dépanneur arrive ; chez le
    /// dépanneur, la demande quitte la liste — prise ici, ou sur un autre
    /// de ses appareils.
    pub(crate) fn sur_prise(&mut self, session: u64) {
        if let Demande::Envoyee { nom, session: Some(s), .. } = &self.demande {
            if *s == session {
                self.demande = Demande::Prise { nom: nom.clone(), session };
            }
        }
        self.recues.retain(|r| r.session != session);
    }

    /// `AideFinie` : la session est finie, par l'autre ou par le serveur.
    /// Rend ce qu'il faut dire au dépanneur, s'il la suivait.
    pub(crate) fn sur_finie(&mut self, session: u64, raison: &str) -> Option<String> {
        if self.session_en_cours() == Some(session) {
            self.finir_ici(format!("{raison}. RustDesk est arrêté."), false);
            return None;
        }
        let avant = self.recues.len() + self.en_main.len();
        self.recues.retain(|r| r.session != session);
        self.en_main.retain(|e| e.session != session);
        if self.prise_demandee == Some(session) {
            self.prise_demandee = None;
        }
        (self.recues.len() + self.en_main.len() < avant).then(|| raison.to_string())
    }

    // -----------------------------------------------------------------
    // Côté dépanneur.
    // -----------------------------------------------------------------

    /// `AideDemandee` : quelqu'un demande notre aide.
    pub(crate) fn sur_demandee(&mut self, session: u64, nom: String, admin: bool) {
        self.recues.retain(|r| r.session != session);
        self.recues.push(Recue { session, nom, admin, recue: Instant::now() });
    }

    /// « Prendre la main » : le serveur rendra l'identifiant.
    pub(crate) fn prendre(&mut self, session: u64) -> Option<ClientMsg> {
        if self.prise_demandee.is_some() {
            return None;
        }
        self.erreur = None;
        self.prise_demandee = Some(session);
        Some(ClientMsg::PrendreLaMain { session })
    }

    /// « Refuser » une demande reçue.
    pub(crate) fn refuser(&mut self, session: u64) -> ClientMsg {
        self.recues.retain(|r| r.session != session);
        ClientMsg::FinAide { session }
    }

    /// `AideConnecter` : l'identifiant de la personne aidée, pour cet
    /// appareil. Rend la session à ouvrir dans RustDesk.
    pub(crate) fn sur_connecter(&mut self, session: u64, id_rustdesk: String) -> Option<&EnMain> {
        self.prise_demandee = None;
        if !ki_protocol::id_rustdesk_valide(&id_rustdesk) {
            self.erreur = Some("identifiant RustDesk illisible".into());
            return None;
        }
        let nom = self.recues.iter().find(|r| r.session == session).map_or_else(String::new, |r| r.nom.clone());
        self.recues.retain(|r| r.session != session);
        self.en_main.retain(|e| e.session != session);
        self.en_main.push(EnMain { session, nom, id_rustdesk });
        self.en_main.last()
    }

    /// « Terminer » côté dépanneur.
    pub(crate) fn terminer_en_main(&mut self, session: u64) -> ClientMsg {
        self.en_main.retain(|e| e.session != session);
        ClientMsg::FinAide { session }
    }
}

/// Sur le fil du lancement : les réglages, RustDesk, son identifiant. Un
/// échec remet tout en ordre avant de rendre la main.
fn lancer(garde: &Path, module: &Path, config: &ConfigDepannage, admin: bool) -> Lance {
    rustdesk::preparer_options(garde, config)
        .map_err(|e| format!("Les réglages de RustDesk n'ont pas pu être posés : {e:#}."))?;
    let lance = rustdesk::Lancement::lancer(module, config, admin).and_then(|lancement| {
        let id = lancement.identifiant(PATIENCE_ID)?;
        Ok((lancement, id))
    });
    lance.map_err(|e| {
        // Le RustDesk lancé, s'il y en a un, est déjà arrêté (le job
        // s'est fermé avec lui).
        remettre(garde, PATIENCE_ARRET);
        format!("RustDesk n'a pas pu se lancer : {e:#}.")
    })
}

/// Arrête RustDesk (son job se ferme) puis remet ses réglages, sur un fil :
/// il faut attendre qu'il se soit arrêté. Sans lancement, rien à faire : les
/// réglages ne sont posés que par un lancement, qui les remet s'il échoue.
fn arreter(lancement: Option<rustdesk::Lancement>) {
    let Some(lancement) = lancement else { return };
    std::thread::spawn(move || {
        drop(lancement);
        if let Some(garde) = garde() {
            remettre(&garde, PATIENCE_ARRET);
        }
    });
}

/// Remet les réglages de RustDesk d'avant la session, une fois RustDesk
/// arrêté — ou au bout de `patience` : ce qui tournerait encore n'est pas
/// à nous (le RustDesk de la personne, relancé entre-temps), ou tourne avec
/// d'autres droits et d'autres réglages (le service de l'élévation).
fn remettre(garde: &Path, patience: Duration) {
    let fin = Instant::now() + patience;
    while rustdesk::rustdesk_en_marche() && Instant::now() < fin {
        std::thread::sleep(Duration::from_millis(200));
    }
    if rustdesk::rustdesk_en_marche() {
        tracing::warn!("aide à distance : un RustDesk tourne encore, ses réglages sont remis quand même");
    }
    rustdesk::restaurer_options(garde);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aide() -> Aide {
        Aide {
            config: None,
            demande: Demande::Rien,
            lancement: None,
            abandonnes: Vec::new(),
            dernier_controle: None,
            recues: Vec::new(),
            en_main: Vec::new(),
            prise_demandee: None,
            erreur: None,
        }
    }

    #[test]
    fn le_depanneur_suit_ses_demandes() {
        let mut a = aide();
        a.sur_demandee(7, "lina".into(), true);
        a.sur_demandee(8, "bob".into(), false);
        assert!(matches!(a.prendre(7), Some(ClientMsg::PrendreLaMain { session: 7 })));
        // Une seule prise à la fois.
        assert!(a.prendre(8).is_none());
        let en_main = a.sur_connecter(7, "123456789".into()).expect("identifiant valide");
        assert_eq!((en_main.session, en_main.nom.as_str()), (7, "lina"));
        a.sur_prise(7);
        assert_eq!(a.recues.len(), 1);
        // Bob annule : on le dit ; une fin que j'ai voulue, non.
        assert_eq!(a.sur_finie(8, "bob a annulé sa demande d'aide").as_deref(), Some("bob a annulé sa demande d'aide"));
        assert!(matches!(a.terminer_en_main(7), ClientMsg::FinAide { session: 7 }));
        assert!(a.sur_finie(7, "fini").is_none());
        assert!(a.recues.is_empty() && a.en_main.is_empty());
    }

    #[test]
    fn un_identifiant_illisible_n_ouvre_rien() {
        let mut a = aide();
        a.sur_demandee(3, "lina".into(), false);
        a.prendre(3);
        assert!(a.sur_connecter(3, "12 34; rm".into()).is_none());
        assert!(a.erreur.is_some() && a.en_main.is_empty() && a.prise_demandee.is_none());
    }

    #[test]
    fn une_demande_annulee_avant_son_numero_se_finit_au_serveur() {
        let mut a = aide();
        a.demande = Demande::Envoyee { nom: "drion".into(), session: None, depuis: Instant::now() };
        assert!(a.terminer().is_none(), "pas encore de numéro");
        assert!(matches!(a.sur_envoyee(4), Some(ClientMsg::FinAide { session: 4 })));
    }

    #[test]
    fn la_personne_aidee_suit_sa_demande() {
        let mut a = aide();
        a.demande = Demande::Envoyee { nom: "drion".into(), session: None, depuis: Instant::now() };
        assert!(a.sur_envoyee(5).is_none());
        a.sur_prise(5);
        assert!(matches!(a.demande, Demande::Prise { session: 5, .. }));
        assert!(a.sur_finie(5, "drion a terminé la prise en main").is_none());
        assert!(matches!(&a.demande, Demande::Fini { message, echec: false } if message.starts_with("drion a terminé")));
    }

    #[test]
    fn un_refus_va_a_qui_l_attend() {
        let mut a = aide();
        a.demande = Demande::Envoyee { nom: "drion".into(), session: None, depuis: Instant::now() };
        a.sur_refusee("ce membre ne peut pas dépanner".into());
        assert!(matches!(&a.demande, Demande::Fini { echec: true, .. }));
        // Côté dépanneur : la prise de main refusée.
        a.demande = Demande::Rien;
        a.prise_demandee = Some(9);
        a.sur_refusee("cette demande d'aide a expiré".into());
        assert_eq!((a.prise_demandee, a.erreur.as_deref()), (None, Some("cette demande d'aide a expiré")));
    }
}
