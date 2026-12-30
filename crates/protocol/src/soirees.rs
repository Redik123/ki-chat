//! Les soirées prévues : « On joue ce soir ? », dans le fil d'un salon.
//!
//! Une soirée est un message ordinaire avec un champ en plus
//! ([`ChatRecord::soiree`](crate::ChatRecord::soiree)) : qui ne la connaît pas
//! lit son texte, qui dit la même chose. ki-chat en fait une carte où chacun
//! répond d'un clic ; la soirée passée, la même carte en devient le résumé.
//!
//! Tout son état est au serveur. Une soirée se désigne par le salon et la clé
//! de son message. Rien à voir avec [`ServerMsg::Soiree`](crate::ServerMsg),
//! qui raconte les parties VALORANT du jour.

use serde::{Deserialize, Serialize};

use crate::{ChannelId, MsgRef, PartieSoiree, UserId};

/// Ce à quoi on joue, au plus, en caractères.
pub const SOIREE_JEU_MAX: usize = 40;
/// Le mot qui l'accompagne, au plus, en caractères.
pub const SOIREE_MOT_MAX: usize = 140;
/// Une soirée se prévoit au plus huit jours à l'avance : « un jour proche »,
/// et de la marge pour la fin du dernier.
pub const SOIREE_AVANCE_MAX_MS: u64 = 8 * 24 * 3_600_000;
/// Le premier rappel part ce temps-là avant l'heure ; le second, à l'heure.
pub const SOIREE_RAPPEL_MS: u64 = 15 * 60_000;
/// Les réponses d'une soirée, au plus.
pub const SOIREE_REPONSES_MAX: usize = 100;
/// Ce qu'un résumé retient, au plus : des gens, des clips, des parties.
pub const SOIREE_PRESENTS_MAX: usize = 40;
pub const SOIREE_CLIPS_MAX: usize = 12;
pub const SOIREE_MATCHS_MAX: usize = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseSoiree {
    /// À venir, ou en cours : l'heure le dit.
    #[default]
    Prevue,
    Annulee,
    /// Finie ; [`SoireePrevue::resume`] la raconte, s'il y a de quoi.
    Passee,
    #[serde(other)]
    Inconnue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReponseSoiree {
    Oui,
    PeutEtre,
    Non,
    /// Reprendre sa réponse.
    Aucune,
    #[serde(other)]
    Inconnue,
}

/// Une soirée, telle que tous les lecteurs de son salon la voient.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SoireePrevue {
    /// Le jeu, en toutes lettres.
    pub jeu: String,
    /// L'heure, en millisecondes Unix : chacun la lit à la sienne.
    pub quand: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mot: String,
    /// Qui vient, qui vient peut-être, qui ne vient pas, dans l'ordre des
    /// réponses. Personne n'est dans deux listes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oui: Vec<UserId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peut_etre: Vec<UserId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub non: Vec<UserId>,
    #[serde(default)]
    pub phase: PhaseSoiree,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<ResumeSoiree>,
}

impl SoireePrevue {
    pub fn reponse_de(&self, qui: UserId) -> Option<ReponseSoiree> {
        if self.oui.contains(&qui) {
            Some(ReponseSoiree::Oui)
        } else if self.peut_etre.contains(&qui) {
            Some(ReponseSoiree::PeutEtre)
        } else if self.non.contains(&qui) {
            Some(ReponseSoiree::Non)
        } else {
            None
        }
    }

    /// Range la réponse de `qui`. Vrai si elle a changé quelque chose.
    pub fn repondre(&mut self, qui: UserId, reponse: ReponseSoiree) -> bool {
        let avant = self.reponse_de(qui);
        let apres = match reponse {
            ReponseSoiree::Inconnue => return false,
            ReponseSoiree::Aucune => None,
            r => Some(r),
        };
        let combien = self.oui.len() + self.peut_etre.len() + self.non.len();
        if avant == apres || (avant.is_none() && combien >= SOIREE_REPONSES_MAX) {
            return false;
        }
        for liste in [&mut self.oui, &mut self.peut_etre, &mut self.non] {
            liste.retain(|u| *u != qui);
        }
        match apres {
            Some(ReponseSoiree::Oui) => self.oui.push(qui),
            Some(ReponseSoiree::PeutEtre) => self.peut_etre.push(qui),
            Some(ReponseSoiree::Non) => self.non.push(qui),
            _ => {}
        }
        true
    }

    /// Ceux qu'on attend : « je viens » et « peut-être ».
    pub fn attendus(&self) -> impl Iterator<Item = UserId> + '_ {
        self.oui.iter().chain(&self.peut_etre).copied()
    }
}

/// Ce qui s'est passé pendant la soirée. Rien que ce que tous les lecteurs du
/// salon pouvaient déjà voir : le serveur ne compte ni les salons vocaux
/// qu'ils ne voient pas tous, ni ceux qu'un mot de passe ferme, ni les parties
/// de qui ne garde pas l'historique des siennes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResumeSoiree {
    /// La première arrivée et le dernier départ, en millisecondes Unix.
    pub debut: u64,
    pub fin: u64,
    /// Le plus longtemps là d'abord.
    #[serde(default)]
    pub presents: Vec<PresentSoiree>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<ClipSoiree>,
    /// Leurs parties VALORANT, de la plus récente à la plus ancienne, sans
    /// médailles ni détail des manches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parties: Vec<PartieSoiree>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentSoiree {
    pub user_id: UserId,
    /// Son temps en vocal avec les autres.
    pub secondes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipSoiree {
    /// Le message qui le partage : effacé, le clip quitte le résumé.
    pub message: MsgRef,
    pub titre: String,
    pub url: String,
}

/// Une soirée et sa place : le salon, et le message qui la porte.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoireeDuSalon {
    pub salon: ChannelId,
    pub message: MsgRef,
    pub soiree: SoireePrevue,
}

/// Un geste sur une soirée.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ActionSoiree {
    /// Proposer une soirée dans un salon textuel où je peux écrire.
    Creer {
        salon: ChannelId,
        jeu: String,
        quand: u64,
        #[serde(default)]
        mot: String,
        /// Les minutes à ajouter à l'heure UTC pour tomber sur la mienne ce
        /// jour-là : le serveur écrit l'heure dans le texte du message, celui
        /// que lisent un téléphone et un invité.
        #[serde(default)]
        decalage_min: i32,
    },
    Repondre { salon: ChannelId, message: MsgRef, reponse: ReponseSoiree },
    /// La changer : à qui l'a proposée, ou peut supprimer des messages.
    Modifier {
        salon: ChannelId,
        message: MsgRef,
        jeu: String,
        quand: u64,
        #[serde(default)]
        mot: String,
        #[serde(default)]
        decalage_min: i32,
    },
    /// L'annuler, aux mêmes conditions. La carte reste, et le dit.
    Annuler {
        salon: ChannelId,
        message: MsgRef,
        #[serde(default)]
        decalage_min: i32,
    },
    /// Un geste d'une version plus récente.
    #[serde(other)]
    Inconnu,
}

/// Pourquoi on prévient ceux qui ont dit oui ou peut-être.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotifSoiree {
    /// Elle commence dans moins d'un quart d'heure.
    Bientot,
    /// C'est l'heure.
    Maintenant,
    /// Son heure a changé.
    Deplacee,
    Annulee,
    #[serde(other)]
    Inconnu,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChatRecord, ClientMsg, ServerMsg};

    fn soiree() -> SoireePrevue {
        SoireePrevue { jeu: "Meules et Merveilles".into(), quand: 1_800_000_000_000, ..Default::default() }
    }

    #[test]
    fn chacun_n_a_qu_une_reponse() {
        let mut s = soiree();
        assert!(s.repondre(1, ReponseSoiree::Oui) && s.repondre(2, ReponseSoiree::PeutEtre));
        assert!(!s.repondre(1, ReponseSoiree::Oui), "déjà dit");
        assert!(s.repondre(1, ReponseSoiree::Non));
        assert_eq!((s.oui.len(), s.peut_etre.len(), s.non.len()), (0, 1, 1));
        assert!(!s.repondre(1, ReponseSoiree::Inconnue));
        assert!(s.repondre(1, ReponseSoiree::Aucune) && s.reponse_de(1).is_none());
        assert_eq!(s.attendus().collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn les_reponses_sont_bornees() {
        let mut s = soiree();
        for qui in 0..SOIREE_REPONSES_MAX as u64 {
            assert!(s.repondre(qui, ReponseSoiree::Oui));
        }
        assert!(!s.repondre(9_999, ReponseSoiree::Oui), "pleine");
        assert!(s.repondre(3, ReponseSoiree::Non), "mais on change encore d'avis");
    }

    #[test]
    fn une_soiree_reste_un_message_pour_un_ancien_client() {
        // Ce que lisait un client d'avant : ces champs-là, et le reste ignoré.
        #[derive(Deserialize)]
        struct Avant {
            text: String,
        }
        let message = ChatRecord {
            user_id: 3,
            username: "Ana".into(),
            text: "On joue à Meules et Merveilles ?".into(),
            ts: 10,
            soiree: Some(Box::new(soiree())),
            ..Default::default()
        };
        let json = serde_json::to_string(&message).unwrap();
        assert_eq!(serde_json::from_str::<Avant>(&json).unwrap().text, message.text);
        assert_eq!(serde_json::from_str::<ChatRecord>(&json).unwrap().soiree, message.soiree);
        // Et un message ordinaire n'écrit pas le champ.
        let avant: ChatRecord = serde_json::from_str(r#"{"user_id":3,"username":"Ana","text":"salut","ts":9}"#).unwrap();
        assert!(avant.soiree.is_none() && !serde_json::to_string(&avant).unwrap().contains("soiree"));
    }

    #[test]
    fn ce_qui_vient_d_une_version_plus_recente_se_lit() {
        let geste: ClientMsg = serde_json::from_str(r#"{"type":"soiree_prevue","action":{"op":"danser"}}"#).unwrap();
        assert!(matches!(geste, ClientMsg::SoireePrevue { action: ActionSoiree::Inconnu }));
        let geste = r#"{"type":"soiree_prevue","action":{"op":"repondre","salon":1,"message":{"user_id":1,"ts":2},"reponse":"en_retard"}}"#;
        assert!(matches!(
            serde_json::from_str(geste).unwrap(),
            ClientMsg::SoireePrevue { action: ActionSoiree::Repondre { reponse: ReponseSoiree::Inconnue, .. } }
        ));
        let s: SoireePrevue = serde_json::from_str(r#"{"jeu":"x","quand":5,"phase":"en_pause","neuf":1}"#).unwrap();
        assert_eq!(s.phase, PhaseSoiree::Inconnue);
        let rappel = r#"{"type":"soiree_rappel","salon":1,"message":{"user_id":1,"ts":2},"jeu":"x","quand":5,"motif":"demain"}"#;
        assert!(matches!(
            serde_json::from_str(rappel).unwrap(),
            ServerMsg::SoireeRappel { motif: MotifSoiree::Inconnu, .. }
        ));
    }
}
