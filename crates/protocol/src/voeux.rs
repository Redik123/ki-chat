//! Les vœux du Nouvel an : le message que ki-chat poste lui-même à minuit.
//!
//! Le serveur l'écrit, le client le reconnaît et le remplace par une carte.
//! Le texte vit donc ici, une seule fois. C'est un message ordinaire : une
//! version qui ne connaît pas la carte, et le téléphone, le lisent tel quel.

use crate::UserId;

/// Le pseudo sous lequel ki-chat parle de lui-même.
pub const PSEUDO: &str = "ki-chat";

const DEBUT: &str = "# 🎆 Bonne année ";

/// Le message de l'année qui commence.
pub fn message(annee: i32) -> String {
    format!(
        "{DEBUT}{annee} !\n\
         Il est minuit : **joyeux nouvel an à tout le monde** 🥂\n\
         Plein de bonnes choses, de fous rires en vocal et de parties gagnées. 🎉"
    )
}

/// L'année que fête un message, si c'est bien ki-chat qui l'a posté :
/// l'identifiant 0 n'appartient à aucun compte, personne ne peut l'imiter.
pub fn annee(user_id: UserId, pseudo: &str, texte: &str) -> Option<i32> {
    if user_id != 0 || pseudo != PSEUDO {
        return None;
    }
    let annee = texte.strip_prefix(DEBUT)?.split_whitespace().next()?.parse().ok()?;
    (2000..=9999).contains(&annee).then_some(annee)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_client_reconnait_ce_que_le_serveur_ecrit() {
        assert_eq!(annee(0, PSEUDO, &message(2027)), Some(2027));
    }

    #[test]
    fn un_membre_ne_peut_pas_imiter_la_carte() {
        assert_eq!(annee(12, PSEUDO, &message(2027)), None);
        assert_eq!(annee(0, "VALORANT", &message(2027)), None);
        assert_eq!(annee(0, PSEUDO, "Bonne année 2027 !"), None);
        assert_eq!(annee(0, PSEUDO, "# 🎆 Bonne année 99999999999 !"), None);
    }
}
