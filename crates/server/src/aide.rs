//! L'aide à distance : un membre demande de l'aide, un dépanneur (un
//! membre qui a `perm::DEPANNER`) prend la main avec RustDesk.
//!
//! - **Le serveur RustDesk vient de la stack** : `KI_RUSTDESK_HOST` (ex.
//!   `ts.baws.fun`) et `KI_RUSTDESK_KEY` (sa clé publique). Vides : pas de
//!   dépannage, rien d'autre ne change. Les clients connectés la reçoivent
//!   dans l'accueil, et configurent RustDesk avec.
//! - **C'est toujours la personne aidée qui demande.** Son ki-chat lance
//!   RustDesk, en attente, puis envoie la demande avec l'identifiant
//!   RustDesk. L'identifiant ne va qu'au dépanneur qui prend la main, et
//!   n'est jamais écrit : il vit le temps de la session, en mémoire.
//! - **Une demande à la fois** par personne aidée ; sans réponse, elle
//!   expire (`EXPIRATION`) et ne peut plus être prise.
//! - Tout passe au journal d'audit : la demande, la prise en main, la fin.
//!
//! Ce module tient les sessions et leurs règles, sans réseau : `quic.rs` y
//! branche les messages.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ki_protocol::{ConfigDepannage, UserId};

/// Une demande sans réponse ne se prend plus au-delà : le client de la
/// personne aidée arrête RustDesk au même terme.
pub const EXPIRATION: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone)]
pub struct Session {
    pub aide: UserId,
    pub aide_nom: String,
    pub depanneur: UserId,
    pub depanneur_nom: String,
    /// L'identifiant RustDesk de la personne aidée : en mémoire seulement.
    pub id_rustdesk: String,
    pub creee: Instant,
    pub prise: bool,
}

impl Session {
    /// Ce que l'autre lit quand `qui` met fin à la session.
    pub fn raison_de_fin(&self, qui: UserId) -> String {
        match (self.prise, qui == self.depanneur) {
            (false, true) => format!("{} ne peut pas t'aider pour l'instant", self.depanneur_nom),
            (false, false) => format!("{} a annulé sa demande d'aide", self.aide_nom),
            (true, true) => format!("{} a terminé la prise en main", self.depanneur_nom),
            (true, false) => format!("{} a terminé la prise en main", self.aide_nom),
        }
    }
}

pub struct Depannage {
    config: Option<ConfigDepannage>,
    sessions: Mutex<Sessions>,
}

#[derive(Default)]
struct Sessions {
    suivante: u64,
    actives: HashMap<u64, Session>,
}

impl Depannage {
    /// Lu dans l'environnement : les deux variables, ou rien.
    pub fn charger() -> Self {
        let lire = |nom: &str| std::env::var(nom).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let config = match (lire("KI_RUSTDESK_HOST"), lire("KI_RUSTDESK_KEY")) {
            (Some(hote), Some(cle)) => {
                let config = ConfigDepannage { hote, cle };
                if config.valide() {
                    tracing::info!("aide à distance : serveur RustDesk {}", config.hote);
                    Some(config)
                } else {
                    tracing::warn!("aide à distance coupée : KI_RUSTDESK_HOST ou KI_RUSTDESK_KEY illisible");
                    None
                }
            }
            (None, None) => None,
            _ => {
                tracing::warn!("aide à distance coupée : il faut KI_RUSTDESK_HOST et KI_RUSTDESK_KEY, les deux");
                None
            }
        };
        Self::avec(config)
    }

    pub fn avec(config: Option<ConfigDepannage>) -> Self {
        Self { config, sessions: Mutex::new(Sessions { suivante: 1, ..Default::default() }) }
    }

    pub fn config(&self) -> Option<ConfigDepannage> {
        self.config.clone()
    }

    /// Ouvre une session. Les droits du dépanneur et sa présence sont
    /// vérifiés avant, par l'appelant, qui tient la liste des connectés.
    pub fn ouvrir(&self, s: Session) -> Result<u64, String> {
        if self.config.is_none() {
            return Err("l'aide à distance n'est pas configurée sur ce serveur".into());
        }
        if s.aide == s.depanneur {
            return Err("on ne se dépanne pas soi-même".into());
        }
        if !ki_protocol::id_rustdesk_valide(&s.id_rustdesk) {
            return Err("identifiant RustDesk illisible".into());
        }
        let mut sessions = self.sessions.lock().unwrap();
        // Une demande expirée ne compte plus : elle laisse la place.
        sessions.actives.retain(|_, x| x.prise || x.creee.elapsed() < EXPIRATION);
        if sessions.actives.values().any(|x| x.aide == s.aide) {
            return Err("tu as déjà une demande d'aide en cours".into());
        }
        let id = sessions.suivante;
        sessions.suivante += 1;
        sessions.actives.insert(id, s);
        Ok(id)
    }

    /// Le dépanneur prend la main : la session devient la sienne.
    pub fn prendre(&self, session: u64, depanneur: UserId) -> Result<Session, String> {
        let mut sessions = self.sessions.lock().unwrap();
        let Some(s) = sessions.actives.get_mut(&session) else {
            return Err("cette demande d'aide n'existe plus".into());
        };
        if s.depanneur != depanneur {
            return Err("cette demande d'aide ne t'est pas adressée".into());
        }
        if s.prise {
            return Err("tu as déjà pris la main sur cette demande".into());
        }
        if s.creee.elapsed() >= EXPIRATION {
            sessions.actives.remove(&session);
            return Err("cette demande d'aide a expiré".into());
        }
        s.prise = true;
        Ok(s.clone())
    }

    /// Met fin à une session, si `qui` en est l'un des deux membres.
    pub fn finir(&self, session: u64, qui: UserId) -> Option<Session> {
        let mut sessions = self.sessions.lock().unwrap();
        let s = sessions.actives.get(&session)?;
        if s.aide != qui && s.depanneur != qui {
            return None;
        }
        sessions.actives.remove(&session)
    }

    /// `qui` vient de partir (son dernier appareil) : ses demandes d'aide
    /// finissent, et celles qu'on lui adressait sans qu'il les ait prises.
    /// Une session prise survit au départ du dépanneur — RustDesk ne passe
    /// pas par ki-chat — : la personne aidée la termine elle-même.
    pub fn sur_depart(&self, qui: UserId) -> Vec<(u64, Session)> {
        let mut sessions = self.sessions.lock().unwrap();
        let finies: Vec<u64> = sessions
            .actives
            .iter()
            .filter(|(_, s)| s.aide == qui || (s.depanneur == qui && !s.prise))
            .map(|(id, _)| *id)
            .collect();
        finies.into_iter().filter_map(|id| sessions.actives.remove(&id).map(|s| (id, s))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Option<ConfigDepannage> {
        Some(ConfigDepannage { hote: "ts.baws.fun".into(), cle: "OeVuKk5nlHiXp+APNn0Y3pC1Iwpwn44JGqrQCsWqmBw=".into() })
    }

    fn demande(aide: UserId, depanneur: UserId) -> Session {
        Session {
            aide,
            aide_nom: format!("membre{aide}"),
            depanneur,
            depanneur_nom: format!("membre{depanneur}"),
            id_rustdesk: "123456789".into(),
            creee: Instant::now(),
            prise: false,
        }
    }

    #[test]
    fn sans_serveur_rustdesk_rien_ne_s_ouvre() {
        let d = Depannage::avec(None);
        assert!(d.ouvrir(demande(1, 2)).is_err());
    }

    #[test]
    fn une_demande_a_la_fois_et_au_bon_depanneur() {
        let d = Depannage::avec(config());
        assert!(d.ouvrir(demande(1, 1)).is_err(), "soi-même");
        assert!(d.ouvrir(Session { id_rustdesk: "12 34".into(), ..demande(1, 2) }).is_err());
        let s = d.ouvrir(demande(1, 2)).unwrap();
        assert!(d.ouvrir(demande(1, 3)).is_err(), "déjà une demande en cours");
        assert!(d.prendre(s, 3).is_err(), "pas adressée à 3");
        let prise = d.prendre(s, 2).unwrap();
        assert_eq!(prise.id_rustdesk, "123456789");
        assert!(d.prendre(s, 2).is_err(), "déjà prise");
        // Seuls les deux membres la terminent.
        assert!(d.finir(s, 3).is_none());
        let finie = d.finir(s, 1).unwrap();
        assert_eq!(finie.raison_de_fin(1), "membre1 a terminé la prise en main");
        // La place est libre.
        assert!(d.ouvrir(demande(1, 2)).is_ok());
    }

    #[test]
    fn une_demande_expiree_ne_se_prend_plus() {
        let d = Depannage::avec(config());
        let vieille = Instant::now().checked_sub(EXPIRATION + Duration::from_secs(1));
        let Some(creee) = vieille else { return };
        let s = d.ouvrir(Session { creee, ..demande(1, 2) }).unwrap();
        assert_eq!(d.prendre(s, 2).unwrap_err(), "cette demande d'aide a expiré");
        // Et elle ne bloque plus une nouvelle demande.
        assert!(d.ouvrir(demande(1, 2)).is_ok());
    }

    #[test]
    fn un_depart_ferme_ce_qui_attendait() {
        let d = Depannage::avec(config());
        let a = d.ouvrir(demande(1, 9)).unwrap();
        let b = d.ouvrir(demande(2, 9)).unwrap();
        d.prendre(b, 9).unwrap();
        // Le dépanneur part : la demande en attente finit, la prise reste.
        let finies = d.sur_depart(9);
        assert_eq!(finies.iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![a]);
        assert_eq!(finies[0].1.raison_de_fin(9), "membre9 ne peut pas t'aider pour l'instant");
        // La personne aidée part : sa session finit.
        assert_eq!(d.sur_depart(2).len(), 1);
        assert!(d.finir(b, 2).is_none());
    }
}
