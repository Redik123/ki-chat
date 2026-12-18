//! Les messages privés : une conversation par paire de membres, que le
//! serveur efface au bout de quarante-huit heures.
//!
//! Ce ne sont pas des salons. Un salon se voit de quiconque gère les salons,
//! se cherche, s'exporte, se sauvegarde et se lit par les outils de Claude ;
//! une conversation privée ne passe par aucun de ces chemins. Elle vit ici,
//! dans `data/prives/<a>-<b>.json`, un dossier que les sauvegardes ne
//! prennent pas, et ne part qu'à ses deux membres.
//!
//! Le serveur la lit en clair : c'est lui qui la porte à un membre absent.
//! Qui a la main sur la machine du serveur peut donc la lire sur le disque
//! pendant ces quarante-huit heures ; personne ne le peut depuis l'appli.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use ki_protocol::{ApercuPrive, MessagePrive, UserId, PRIVE_DUREE_MS};
use serde::{Deserialize, Serialize};

/// Les messages gardés par conversation : au-delà, les plus anciens partent
/// avant l'heure. Cinq cents messages de la longueur maximale tiennent dans
/// un fichier de quelques mégaoctets.
const MESSAGES_MAX: usize = 500;

/// Les deux membres d'une conversation, le plus petit identifiant d'abord.
type Paire = (UserId, UserId);

fn paire(a: UserId, b: UserId) -> Paire {
    (a.min(b), a.max(b))
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Conversation {
    messages: Vec<MessagePrive>,
    /// Jusqu'où chacun a lu, dans l'ordre de la paire.
    #[serde(default)]
    lus: [u64; 2],
}

impl Conversation {
    /// Retire ce qui a fait son temps ; vrai si quelque chose est parti.
    fn purger(&mut self, maintenant: u64) -> bool {
        let avant = self.messages.len();
        self.messages.retain(|m| !expire(m.ts, maintenant));
        self.messages.len() != avant
    }
}

/// Ce message a-t-il fait son temps ?
fn expire(ts: u64, maintenant: u64) -> bool {
    maintenant.saturating_sub(ts) >= PRIVE_DUREE_MS
}

pub struct Prives {
    dossier: PathBuf,
    inner: Mutex<HashMap<Paire, Conversation>>,
}

impl Prives {
    /// Relit les conversations du disque, sans ce qui a expiré pendant que
    /// le serveur était arrêté.
    pub fn open(data_dir: &str, maintenant: u64) -> Self {
        let dossier = PathBuf::from(data_dir).join("prives");
        let prives = Self { dossier, inner: Mutex::new(HashMap::new()) };
        let mut lues = HashMap::new();
        for entree in std::fs::read_dir(&prives.dossier).into_iter().flatten().flatten() {
            let nom = entree.file_name().to_string_lossy().into_owned();
            let cle = nom.strip_suffix(".json").and_then(|n| n.split_once('-')).and_then(|(a, b)| {
                let (a, b) = (a.parse::<UserId>().ok()?, b.parse::<UserId>().ok()?);
                (a < b).then_some((a, b))
            });
            let Some(cle) = cle else { continue };
            let conversation = std::fs::read(entree.path())
                .ok()
                .and_then(|o| serde_json::from_slice::<Conversation>(&o).ok());
            match conversation {
                Some(c) => {
                    lues.insert(cle, c);
                }
                // Illisible : rien à en tirer, et rien à garder d'un message
                // censé disparaître.
                None => {
                    tracing::warn!("messages privés : {nom} illisible, effacé");
                    let _ = std::fs::remove_file(entree.path());
                }
            }
        }
        *prives.inner.lock().unwrap() = lues;
        prives.purger(maintenant);
        prives
    }

    fn chemin(&self, (a, b): Paire) -> PathBuf {
        self.dossier.join(format!("{a}-{b}.json"))
    }

    /// Écrit la conversation, ou retire son fichier si elle est vide.
    fn ranger(&self, cle: Paire, conversation: &Conversation) {
        let chemin = self.chemin(cle);
        if conversation.messages.is_empty() {
            if let Err(e) = std::fs::remove_file(&chemin) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!("messages privés : {} non effacé : {e}", chemin.display());
                }
            }
            return;
        }
        let _ = std::fs::create_dir_all(&self.dossier);
        match serde_json::to_vec(conversation) {
            Ok(octets) => {
                if let Err(e) = crate::store::write_atomic_prive(&chemin, &octets) {
                    tracing::warn!("messages privés : conversation non sauvée : {e}");
                }
            }
            Err(e) => tracing::warn!("messages privés : conversation non sauvée : {e}"),
        }
    }

    /// Retient un message de `de` pour `a`, et le rend tel qu'il part aux
    /// deux. Son heure est unique dans la conversation : c'est sa clé.
    pub fn envoyer(&self, de: UserId, a: UserId, texte: String, maintenant: u64) -> MessagePrive {
        let cle = paire(de, a);
        let mut inner = self.inner.lock().unwrap();
        let conversation = inner.entry(cle).or_default();
        conversation.purger(maintenant);
        let ts = conversation.messages.last().map_or(maintenant, |m| maintenant.max(m.ts + 1));
        let message = MessagePrive { de, texte, ts };
        conversation.messages.push(message.clone());
        if conversation.messages.len() > MESSAGES_MAX {
            let trop = conversation.messages.len() - MESSAGES_MAX;
            conversation.messages.drain(..trop);
        }
        // Ce qu'on écrit, on l'a lu — et tout ce qui précède avec.
        conversation.lus[usize::from(de != cle.0)] = ts;
        self.ranger(cle, conversation);
        message
    }

    /// La conversation de `moi` avec `avec`, sans ce qui a expiré.
    pub fn conversation(&self, moi: UserId, avec: UserId, maintenant: u64) -> Vec<MessagePrive> {
        let inner = self.inner.lock().unwrap();
        inner
            .get(&paire(moi, avec))
            .map(|c| c.messages.iter().filter(|m| !expire(m.ts, maintenant)).cloned().collect())
            .unwrap_or_default()
    }

    /// `moi` a lu sa conversation avec `avec` jusqu'à `ts`. Vrai si son
    /// repère a avancé ; il ne recule jamais et ne dépasse pas le dernier
    /// message.
    pub fn lire(&self, moi: UserId, avec: UserId, ts: u64) -> bool {
        let cle = paire(moi, avec);
        let mut inner = self.inner.lock().unwrap();
        let Some(conversation) = inner.get_mut(&cle) else { return false };
        let Some(dernier) = conversation.messages.last().map(|m| m.ts) else { return false };
        let repere = &mut conversation.lus[usize::from(moi != cle.0)];
        let ts = ts.min(dernier);
        if ts <= *repere {
            return false;
        }
        *repere = ts;
        self.ranger(cle, conversation);
        true
    }

    /// Les conversations où `moi` a des messages, et ce qu'il n'y a pas lu.
    pub fn apercus(&self, moi: UserId, maintenant: u64) -> Vec<ApercuPrive> {
        let inner = self.inner.lock().unwrap();
        let mut apercus: Vec<ApercuPrive> = inner
            .iter()
            .filter(|((a, b), _)| *a == moi || *b == moi)
            .filter_map(|(&(a, b), c)| {
                let vivants = || c.messages.iter().filter(|m| !expire(m.ts, maintenant));
                let dernier_ts = vivants().next_back()?.ts;
                let lu = c.lus[usize::from(moi != a)];
                let non_lus = vivants().filter(|m| m.de != moi && m.ts > lu).count();
                Some(ApercuPrive {
                    avec: if moi == a { b } else { a },
                    dernier_ts,
                    non_lus: u32::try_from(non_lus).unwrap_or(u32::MAX),
                })
            })
            .collect();
        apercus.sort_by_key(|a| std::cmp::Reverse(a.dernier_ts));
        apercus
    }

    /// Efface la conversation entre ces deux membres, tout de suite. Vrai
    /// s'il y en avait une.
    pub fn effacer(&self, a: UserId, b: UserId) -> bool {
        let cle = paire(a, b);
        let mut inner = self.inner.lock().unwrap();
        let existait = inner.remove(&cle).is_some();
        self.ranger(cle, &Conversation::default());
        existait
    }

    /// Efface ce qui a fait son temps, de la mémoire et du disque. Rend le
    /// nombre de messages partis.
    pub fn purger(&self, maintenant: u64) -> usize {
        let mut inner = self.inner.lock().unwrap();
        let mut partis = 0;
        let mut vides = Vec::new();
        for (&cle, conversation) in inner.iter_mut() {
            let avant = conversation.messages.len();
            if conversation.purger(maintenant) {
                partis += avant - conversation.messages.len();
                self.ranger(cle, conversation);
            }
            if conversation.messages.is_empty() {
                vides.push(cle);
            }
        }
        for cle in vides {
            inner.remove(&cle);
            self.ranger(cle, &Conversation::default());
        }
        partis
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3600 * 1000;

    fn dossier(nom: &str) -> String {
        let d = std::env::temp_dir().join(format!("ki-prives-{nom}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.to_string_lossy().into_owned()
    }

    #[test]
    fn une_conversation_n_est_qu_a_ses_deux_membres() {
        let d = dossier("deux");
        let p = Prives::open(&d, 0);
        p.envoyer(1, 2, "le mot de passe".into(), 1000);
        assert_eq!(p.conversation(1, 2, 2000).len(), 1);
        assert_eq!(p.conversation(2, 1, 2000).len(), 1);
        // Un tiers n'a rien : ni avec l'un, ni avec l'autre, ni en aperçu.
        assert!(p.conversation(3, 1, 2000).is_empty());
        assert!(p.conversation(3, 2, 2000).is_empty());
        assert!(p.apercus(3, 2000).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn un_message_s_efface_au_bout_de_quarante_huit_heures() {
        let d = dossier("duree");
        let p = Prives::open(&d, 0);
        p.envoyer(1, 2, "vieux".into(), 1000);
        p.envoyer(2, 1, "récent".into(), 1000 + 10 * H);
        // À 47 h 59 du premier : tout est là.
        assert_eq!(p.conversation(1, 2, 1000 + 48 * H - 1).len(), 2);
        // À 48 h : le premier ne se lit plus, même avant la purge.
        let reste = p.conversation(1, 2, 1000 + 48 * H);
        assert_eq!(reste.len(), 1);
        assert_eq!(reste[0].texte, "récent");
        // La purge le retire du disque : le texte n'y est plus.
        assert_eq!(p.purger(1000 + 48 * H), 1);
        let fichier = std::fs::read_to_string(p.chemin((1, 2))).unwrap();
        assert!(!fichier.contains("vieux") && fichier.contains("récent"), "{fichier}");
        // Le second parti, le fichier s'en va avec.
        assert_eq!(p.purger(1000 + 58 * H), 1);
        assert!(!p.chemin((1, 2)).exists());
        assert!(p.apercus(1, 1000 + 58 * H).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn un_redemarrage_garde_le_vivant_et_jette_l_expire() {
        let d = dossier("redemarrage");
        {
            let p = Prives::open(&d, 0);
            p.envoyer(5, 9, "vieux".into(), 1000);
            p.envoyer(9, 5, "récent".into(), 1000 + 40 * H);
        }
        let p = Prives::open(&d, 1000 + 50 * H);
        let reste = p.conversation(5, 9, 1000 + 50 * H);
        assert_eq!(reste.len(), 1);
        assert_eq!(reste[0].texte, "récent");
        let fichier = std::fs::read_to_string(p.chemin((5, 9))).unwrap();
        assert!(!fichier.contains("vieux"), "{fichier}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn les_non_lus_suivent_le_repere_de_chacun() {
        let d = dossier("lus");
        let p = Prives::open(&d, 0);
        let m1 = p.envoyer(1, 2, "un".into(), 1000);
        let m2 = p.envoyer(1, 2, "deux".into(), 1000);
        assert!(m2.ts > m1.ts, "deux messages de la même milliseconde gardent des heures distinctes");
        // L'auteur a tout lu ; l'autre, rien.
        assert_eq!(p.apercus(1, 2000)[0].non_lus, 0);
        let vu = p.apercus(2, 2000);
        assert_eq!((vu[0].avec, vu[0].non_lus, vu[0].dernier_ts), (1, 2, m2.ts));
        assert!(p.lire(2, 1, m1.ts));
        assert_eq!(p.apercus(2, 2000)[0].non_lus, 1);
        // Le repère ne recule pas, et ne dépasse pas le dernier message.
        assert!(!p.lire(2, 1, 0));
        assert!(p.lire(2, 1, u64::MAX));
        assert!(!p.lire(2, 1, u64::MAX));
        assert_eq!(p.apercus(2, 2000)[0].non_lus, 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn effacer_vide_la_conversation_chez_les_deux() {
        let d = dossier("effacer");
        let p = Prives::open(&d, 0);
        p.envoyer(1, 2, "secret".into(), 1000);
        p.envoyer(1, 3, "autre".into(), 1000);
        assert!(p.effacer(2, 1));
        assert!(!p.effacer(2, 1));
        assert!(p.conversation(1, 2, 2000).is_empty());
        assert!(!p.chemin((1, 2)).exists());
        // L'autre conversation n'a pas bougé.
        assert_eq!(p.conversation(3, 1, 2000).len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn une_conversation_reste_bornee() {
        let d = dossier("borne");
        let p = Prives::open(&d, 0);
        for i in 0..(MESSAGES_MAX as u64 + 20) {
            p.envoyer(1, 2, format!("m{i}"), 1000 + i);
        }
        let tout = p.conversation(1, 2, 5000);
        assert_eq!(tout.len(), MESSAGES_MAX);
        assert_eq!(tout[0].texte, "m20");
        let _ = std::fs::remove_dir_all(&d);
    }
}
