//! Les messages privés : des conversations à deux, que le serveur ne porte
//! qu'à leurs deux membres et qu'il efface au bout de quarante-huit heures.
//!
//! Sans interface, comme [`crate::etat`] : [`Prives::appliquer`] tient les
//! conversations à jour d'après ce que dit le serveur, les gestes passent par
//! les méthodes de [`Prives`], qui rendent les messages à lui envoyer. Ce qui
//! se lit (messages, non-lus) prend l'heure de l'appelant : un message qui a
//! fait son temps cesse de se montrer sans attendre que le serveur le dise.
//!
//! Les règles reprennent celles du client PC (`prives_ui` de client-gui), qui
//! n'utilise pas encore ce module.

use std::collections::HashMap;

use ki_protocol::{ClientMsg, MessagePrive, ServerMsg, UserId, PRIVE_DUREE_MS};

/// Une conversation avec un membre, telle que ce client la connaît.
#[derive(Debug, Clone, Default)]
struct Conversation {
    messages: Vec<MessagePrive>,
    /// Ce qu'on n'y a pas lu.
    non_lus: u32,
    /// L'heure de son dernier message.
    dernier_ts: u64,
    /// Demandée au serveur depuis cette connexion.
    demandee: bool,
}

/// Ce que le client retient des messages privés, pour une connexion.
#[derive(Debug, Clone, Default)]
pub struct Prives {
    /// Le serveur porte les messages privés (`Welcome.prives`).
    pub servi: bool,
    /// La conversation à l'écran.
    pub ouvert: Option<UserId>,
    /// L'interface montre la conversation ouverte, à jour : ce qui y arrive
    /// est lu. Tenu par l'interface.
    pub regarde: bool,
    conversations: HashMap<UserId, Conversation>,
}

/// Ce qu'un message du serveur a changé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Suite {
    /// Rien qui concerne les messages privés.
    Rien,
    /// Les conversations ont changé : à redessiner.
    Change,
    /// Un message de ce membre est arrivé sans qu'on l'ait sous les yeux : à
    /// redessiner, et de quoi prévenir.
    Prevenir(UserId),
}

fn vivant(ts: u64, maintenant: u64) -> bool {
    maintenant.saturating_sub(ts) < PRIVE_DUREE_MS
}

/// Ce qu'il reste à vivre à un message, en clair : « 47 h », « 12 min ».
pub fn reste(ts: u64, maintenant: u64) -> String {
    let ms = ts.saturating_add(PRIVE_DUREE_MS).saturating_sub(maintenant);
    match ms / 60_000 {
        0 => "moins d'une minute".into(),
        m @ 1..=59 => format!("{m} min"),
        m => format!("{} h", m / 60),
    }
}

impl Prives {
    /// Une connexion neuve : ce qui venait du serveur s'oublie, la
    /// conversation ouverte reste — l'accueil la redemandera.
    pub fn pour_une_connexion(&self) -> Self {
        Self { ouvert: self.ouvert, regarde: self.regarde, ..Self::default() }
    }

    /// Tient les conversations à jour d'après un message du serveur. `moi` :
    /// mon identifiant, pour distinguer mes messages. Les messages à envoyer
    /// en retour (relire la conversation ouverte, la dire lue) vont dans
    /// `a_envoyer`.
    pub fn appliquer(&mut self, msg: &ServerMsg, moi: Option<UserId>, a_envoyer: &mut Vec<ClientMsg>) -> Suite {
        match msg {
            ServerMsg::Welcome { prives, .. } => {
                self.servi = *prives;
                if let Some(avec) = self.ouvert.filter(|_| self.servi) {
                    self.conversations.entry(avec).or_default().demandee = true;
                    a_envoyer.push(ClientMsg::PriveHistorique { avec });
                }
                Suite::Change
            }
            ServerMsg::PriveApercus { conversations } => {
                // Ce que le serveur compte remplace ce qu'on croyait.
                for c in self.conversations.values_mut() {
                    c.non_lus = 0;
                }
                for a in conversations {
                    let c = self.conversations.entry(a.avec).or_default();
                    c.non_lus = a.non_lus;
                    c.dernier_ts = c.dernier_ts.max(a.dernier_ts);
                }
                a_envoyer.extend(self.lire_l_ouvert());
                Suite::Change
            }
            ServerMsg::PriveMessage { avec, message } => {
                let lue = self.ouvert == Some(*avec) && self.regarde;
                let c = self.conversations.entry(*avec).or_default();
                if c.messages.iter().any(|m| m.ts == message.ts) {
                    return Suite::Rien;
                }
                let de_l_autre = Some(message.de) != moi;
                c.dernier_ts = c.dernier_ts.max(message.ts);
                c.messages.push(propre(message.clone()));
                if !de_l_autre {
                    return Suite::Change;
                }
                if lue {
                    a_envoyer.push(ClientMsg::PriveLu { avec: *avec, ts: message.ts });
                    return Suite::Change;
                }
                c.non_lus = c.non_lus.saturating_add(1);
                Suite::Prevenir(*avec)
            }
            ServerMsg::PriveConversation { avec, messages } => {
                let c = self.conversations.entry(*avec).or_default();
                c.messages = messages.iter().cloned().map(propre).collect();
                c.dernier_ts = c.messages.last().map_or(0, |m| m.ts);
                if c.messages.is_empty() {
                    c.non_lus = 0;
                }
                a_envoyer.extend(self.lire_l_ouvert());
                Suite::Change
            }
            _ => Suite::Rien,
        }
    }

    /// Ouvre la conversation avec ce membre : la demande au serveur la
    /// première fois. Rien si le serveur ne porte pas les messages privés, ni
    /// pour soi-même ou un bot.
    pub fn ouvrir(&mut self, avec: UserId, moi: Option<UserId>) -> Vec<ClientMsg> {
        if !self.servi || Some(avec) == moi || crate::etat::est_bot(avec) {
            return Vec::new();
        }
        self.ouvert = Some(avec);
        let c = self.conversations.entry(avec).or_default();
        let mut a_envoyer = Vec::new();
        if !std::mem::replace(&mut c.demandee, true) {
            a_envoyer.push(ClientMsg::PriveHistorique { avec });
        }
        a_envoyer.extend(self.lire_l_ouvert());
        a_envoyer
    }

    /// Quitte la conversation ouverte.
    pub fn fermer(&mut self) {
        self.ouvert = None;
    }

    /// L'interface dit si elle montre la conversation ouverte. La regarder,
    /// c'est la lire : rend de quoi le dire au serveur.
    pub fn regarder(&mut self, oui: bool) -> Option<ClientMsg> {
        self.regarde = oui;
        self.lire_l_ouvert()
    }

    /// La conversation ouverte et regardée est lue, ici et sur nos autres
    /// appareils.
    fn lire_l_ouvert(&mut self) -> Option<ClientMsg> {
        let avec = self.ouvert.filter(|_| self.regarde)?;
        let c = self.conversations.get_mut(&avec)?;
        if c.non_lus == 0 {
            return None;
        }
        c.non_lus = 0;
        Some(ClientMsg::PriveLu { avec, ts: c.dernier_ts })
    }

    /// Les messages encore en vie d'une conversation, du plus ancien au plus
    /// récent.
    pub fn messages(&self, avec: UserId, maintenant: u64) -> impl Iterator<Item = &MessagePrive> {
        self.conversations
            .get(&avec)
            .into_iter()
            .flat_map(|c| c.messages.iter())
            .filter(move |m| vivant(m.ts, maintenant))
    }

    /// Ce qu'on n'a pas lu de ce membre : le chiffre de sa pastille. Rien
    /// pour des messages expirés.
    pub fn non_lus(&self, avec: UserId, maintenant: u64) -> u32 {
        self.conversations.get(&avec).filter(|c| vivant(c.dernier_ts, maintenant)).map_or(0, |c| c.non_lus)
    }

    /// Ce qu'on n'a pas lu en tout.
    pub fn a_lire(&self, maintenant: u64) -> u32 {
        self.conversations
            .values()
            .filter(|c| vivant(c.dernier_ts, maintenant))
            .fold(0, |total, c| total.saturating_add(c.non_lus))
    }
}

fn propre(mut message: MessagePrive) -> MessagePrive {
    message.texte = ki_protocol::safe_display(&message.texte, ki_protocol::MAX_CHAT_TEXT);
    message
}

#[cfg(test)]
mod tests {
    use ki_protocol::ApercuPrive;

    use super::*;

    const T: u64 = 1_000_000_000_000;

    fn recu(avec: UserId, de: UserId, ts: u64) -> ServerMsg {
        ServerMsg::PriveMessage { avec, message: MessagePrive { de, texte: "x".into(), ts } }
    }

    fn servi() -> Prives {
        Prives { servi: true, ..Prives::default() }
    }

    /// Un message de l'autre compte comme non lu et prévient, sauf dans la
    /// conversation qu'on regarde, où il est dit lu au serveur ; le sien ne
    /// compte jamais, un doublon non plus.
    #[test]
    fn les_non_lus_ne_comptent_que_ce_qu_on_n_a_pas_vu() {
        let mut p = servi();
        let mut envois = Vec::new();
        assert_eq!(p.appliquer(&recu(2, 2, T), Some(1), &mut envois), Suite::Prevenir(2));
        assert_eq!(p.appliquer(&recu(2, 2, T), Some(1), &mut envois), Suite::Rien, "le même deux fois");
        assert_eq!(p.appliquer(&recu(2, 1, T + 1), Some(1), &mut envois), Suite::Change, "le sien");
        assert_eq!((p.non_lus(2, T), p.a_lire(T)), (1, 1));
        assert!(envois.is_empty());

        // On l'ouvre sans la regarder encore (appli en arrière-plan) : elle
        // est demandée, pas lue.
        let envois = p.ouvrir(2, Some(1));
        assert!(matches!(envois[..], [ClientMsg::PriveHistorique { avec: 2 }]));
        assert_eq!(p.non_lus(2, T), 1);
        // La regarder la lit, jusqu'au dernier message.
        assert!(matches!(p.regarder(true), Some(ClientMsg::PriveLu { avec: 2, ts }) if ts == T + 1));
        assert_eq!(p.a_lire(T), 0);
        // Ce qui y arrive ensuite est lu d'office, et le serveur l'apprend.
        let mut envois = Vec::new();
        assert_eq!(p.appliquer(&recu(2, 2, T + 2), Some(1), &mut envois), Suite::Change);
        assert!(matches!(envois[..], [ClientMsg::PriveLu { avec: 2, .. }]));
        // Celui d'un autre membre, lui, attend.
        assert_eq!(p.appliquer(&recu(3, 3, T + 3), Some(1), &mut envois), Suite::Prevenir(3));
        assert_eq!((p.non_lus(2, T), p.non_lus(3, T)), (0, 1));
        // La rouvrir ne la redemande pas.
        assert!(p.ouvrir(2, Some(1)).is_empty());
    }

    /// Ni à soi-même, ni à un bot, ni sur un serveur qui ne les porte pas.
    #[test]
    fn on_n_ouvre_pas_n_importe_quoi() {
        let mut p = servi();
        assert!(p.ouvrir(1, Some(1)).is_empty());
        assert!(p.ouvrir(0, Some(1)).is_empty());
        assert!(p.ouvrir(ki_protocol::MUSIQUE_ID, Some(1)).is_empty());
        assert_eq!(p.ouvert, None);
        let mut ancien = Prives::default();
        assert!(ancien.ouvrir(2, Some(1)).is_empty());
        assert_eq!(ancien.ouvert, None);
    }

    /// Un message qui a fait son temps ne se montre plus et ne réclame plus
    /// rien, sans attendre le serveur.
    #[test]
    fn un_message_expire_quitte_l_ecran() {
        let mut p = servi();
        let mut envois = Vec::new();
        let conversation = ServerMsg::PriveConversation {
            avec: 7,
            messages: vec![
                MessagePrive { de: 7, texte: "vieux".into(), ts: T - PRIVE_DUREE_MS - 1000 },
                MessagePrive { de: 7, texte: "neuf".into(), ts: T - 1000 },
            ],
        };
        p.appliquer(&conversation, Some(1), &mut envois);
        let apercus = ServerMsg::PriveApercus {
            conversations: vec![
                ApercuPrive { avec: 7, dernier_ts: T - 1000, non_lus: 1 },
                ApercuPrive { avec: 8, dernier_ts: T - PRIVE_DUREE_MS - 1, non_lus: 4 },
            ],
        };
        p.appliquer(&apercus, Some(1), &mut envois);
        assert_eq!(p.messages(7, T).map(|m| m.texte.as_str()).collect::<Vec<_>>(), ["neuf"]);
        assert_eq!((p.non_lus(7, T), p.non_lus(8, T), p.a_lire(T)), (1, 0, 1));
        // Deux jours plus tard, plus rien.
        let plus_tard = T + PRIVE_DUREE_MS;
        assert_eq!(p.messages(7, plus_tard).count(), 0);
        assert_eq!(p.a_lire(plus_tard), 0);
    }

    /// Une reconnexion garde la conversation ouverte et la redemande à
    /// l'accueil ; un serveur qui ne porte pas les messages privés, non.
    #[test]
    fn la_conversation_ouverte_survit_a_une_reconnexion() {
        let mut p = servi();
        p.ouvrir(2, Some(1));
        let mut p = p.pour_une_connexion();
        assert!(!p.servi);
        let accueil = |prives: bool| -> ServerMsg {
            serde_json::from_value(serde_json::json!({
                "type": "welcome", "user_id": 1, "voice_token": 255, "udp_port": 0,
                "voice_key": "00", "channels": [], "server": {}, "prives": prives,
            }))
            .unwrap_or_else(|err| panic!("Welcome de test : {err}"))
        };
        let mut envois = Vec::new();
        p.appliquer(&accueil(true), Some(1), &mut envois);
        assert!(matches!(envois[..], [ClientMsg::PriveHistorique { avec: 2 }]));
        let mut envois = Vec::new();
        let mut q = p.pour_une_connexion();
        q.appliquer(&accueil(false), Some(1), &mut envois);
        assert!(envois.is_empty());
    }

    #[test]
    fn le_reste_a_vivre_se_lit() {
        assert_eq!(reste(0, 0), "48 h");
        assert_eq!(reste(0, PRIVE_DUREE_MS - 30 * 60_000), "30 min");
        assert_eq!(reste(0, PRIVE_DUREE_MS + 5), "moins d'une minute");
    }
}
