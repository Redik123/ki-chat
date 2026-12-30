//! Les soirées prévues : « On joue ce soir ? », puis ce qu'il en reste.
//!
//! Une soirée est un message ordinaire d'un salon textuel, avec un champ en
//! plus. Son état — les réponses, l'heure, sa fin, son résumé — vit avec ce
//! message, dans l'historique : une ligne d'événement à chaque changement,
//! comme une réaction. Il survit donc à un redémarrage, disparaît avec le
//! message ou le salon, et ne se montre qu'à qui voit ce salon.
//!
//! Ici, ce qui bouge pendant qu'elle est en vie : qui a eu son rappel, qui est
//! venu et combien de temps ([`Suivi`], dans `data/soirees.json`). Ce fichier
//! perdu, on perd des minutes de vocal, jamais une soirée.
//!
//! **Ce qu'on en suit** ne dit que ce que tous les lecteurs du salon pouvaient
//! déjà voir : [`lu_par_les_memes`] en décide, à un seul endroit. Un vocal
//! réservé, ou fermé par un mot de passe, ne compte pas. Le résumé qu'on en
//! tire s'écrit dans `resume.rs`.
//!
//! **Le verrou.** Un seul, tenu pendant qu'on décide et pendant qu'on le dit :
//! deux réponses simultanées s'annoncent dans l'ordre. Sous lui, on prend ceux
//! de l'historique et des connectés ; jamais l'inverse. L'heure est passée aux
//! fonctions : les essais vivent une soirée en un instant.

mod resume;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ki_protocol::{
    ActionSoiree, ChannelId, ChannelKind, ChatRecord, MotifSoiree, MsgRef, PhaseSoiree, ReponseSoiree, ServerMsg,
    SoireeDuSalon, SoireePrevue, UserId, ROLE_EVERYONE, SOIREE_AVANCE_MAX_MS, SOIREE_JEU_MAX, SOIREE_MOT_MAX,
    SOIREE_RAPPEL_MS,
};
use serde::{Deserialize, Serialize};

use crate::history::History;
use crate::state::{now_millis, AppState};
pub use resume::oublier_les_parties_de;

const MINUTE: u64 = 60_000;
const HEURE: u64 = 60 * MINUTE;

/// Les soirées en vie : sur le serveur, dans un salon, d'une même personne.
const EN_VIE_MAX: usize = 40;
const PAR_SALON: usize = 5;
const PAR_PERSONNE: usize = 3;
/// Le temps de remplir la carte : une heure à peine passée va encore.
const RETARD_PERMIS: u64 = 5 * MINUTE;
/// « C'est l'heure » ne se dit plus au-delà.
const RAPPEL_TARDIF: u64 = 10 * MINUTE;
/// Plus personne en vocal depuis ce temps-là : elle est finie.
const ABSENCE: u64 = 30 * MINUTE;
/// Personne n'est venu : on n'attend plus.
const PERSONNE: u64 = 3 * HEURE;
/// Et de toute façon, elle finit là.
const LIMITE: u64 = 12 * HEURE;
/// VALORANT rend ses parties avec du retard : on complète le résumé un moment.
const PARTIES_TARDIVES: u64 = 3 * HEURE;
const RELIRE_LES_PARTIES: u64 = 5 * MINUTE;

const CADENCE: Duration = Duration::from_secs(5);
/// Un tour de garde ne compte pas plus de temps que ça : un serveur arrêté, ou
/// une machine endormie, n'est pas du temps passé ensemble.
const TOUR_MAX: u64 = 15_000;
const ENTRE_DEUX_ECRITURES: u64 = 30_000;

type Refus = &'static str;
/// Un salon caché et une soirée effacée se refusent pareil : le premier ne se
/// devine pas.
const PLUS_LA: Refus = "cette soirée n'existe plus";

/// Le salon, l'auteur du message, son horodatage.
type Cle = (ChannelId, UserId, u64);

fn cle(salon: ChannelId, m: MsgRef) -> Cle {
    (salon, m.user_id, m.ts)
}

fn message_de((_, user_id, ts): Cle) -> MsgRef {
    MsgRef { user_id, ts }
}

/// Ce qu'on retient d'une soirée pendant qu'elle est en vie, et un peu après.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Suivi {
    /// Qui a eu quel rappel : [`QUART`], [`PILE`].
    #[serde(default)]
    rappeles: BTreeMap<UserId, u8>,
    /// Le temps de chacun en vocal, en millisecondes.
    #[serde(default)]
    presences: BTreeMap<UserId, u64>,
    #[serde(default)]
    debut: Option<u64>,
    #[serde(default)]
    dernier: Option<u64>,
    /// Ceux qui gardent l'historique de leurs parties, d'après leur dernier mot.
    #[serde(default)]
    journaux: BTreeSet<UserId>,
    /// Finie à cette heure : ses parties VALORANT arrivent encore.
    #[serde(default)]
    finie: Option<u64>,
}

const QUART: u8 = 1;
const PILE: u8 = 2;

impl Suivi {
    /// Le rappel à faire à `qui` maintenant, une fois chacun.
    fn rappel(&mut self, qui: UserId, quand: u64, now: u64) -> Option<MotifSoiree> {
        let (motif, bits) = if now >= quand {
            (MotifSoiree::Maintenant, QUART | PILE)
        } else if now + SOIREE_RAPPEL_MS >= quand {
            (MotifSoiree::Bientot, QUART)
        } else {
            return None;
        };
        let faits = self.rappeles.entry(qui).or_default();
        let neuf = *faits & bits != bits;
        *faits |= bits;
        (neuf && now < quand + RAPPEL_TARDIF).then_some(motif)
    }

    /// Est-elle finie ? `debout` : l'heure où ce serveur a démarré — ceux
    /// qu'il a déconnectés en redémarrant ont le temps de revenir.
    fn est_finie(&self, quand: u64, now: u64, debout: u64) -> bool {
        if now < quand {
            return false;
        }
        let depuis = |t: u64| now.saturating_sub(t.max(debout));
        let absence = match self.dernier.filter(|d| *d >= quand) {
            Some(dernier) => depuis(dernier) >= ABSENCE,
            None => depuis(quand) >= PERSONNE,
        };
        absence || now - quand >= LIMITE
    }

}

#[derive(Default)]
struct Registre {
    suivis: BTreeMap<Cle, Suivi>,
    dernier_tour: Option<u64>,
    sale: bool,
    ecrit: u64,
}

pub struct Soirees {
    chemin: PathBuf,
    /// Depuis quand ce serveur tourne.
    debout: u64,
    registre: Mutex<Registre>,
}

impl Soirees {
    /// Reprend les soirées en vie de l'historique, et ce qu'on en suivait.
    pub fn open(data_dir: &str, history: &History, maintenant: u64) -> Self {
        let chemin = PathBuf::from(data_dir).join("soirees.json");
        let mut lus: BTreeMap<Cle, Suivi> = match std::fs::read(&chemin) {
            Ok(octets) => match serde_json::from_slice::<Vec<(Cle, Suivi)>>(&octets) {
                Ok(suivis) => suivis.into_iter().collect(),
                Err(e) => {
                    crate::store::mettre_de_cote(&chemin, &e);
                    BTreeMap::new()
                }
            },
            Err(_) => BTreeMap::new(),
        };
        let mut suivis = BTreeMap::new();
        for s in history.soirees(|s| matches!(s.phase, PhaseSoiree::Prevue | PhaseSoiree::Passee)) {
            let cle = cle(s.salon, s.message);
            let suivi = lus.remove(&cle);
            match s.soiree.phase {
                // Arrêté entre le résumé et son écriture : le reste suivra.
                PhaseSoiree::Passee => {
                    if let Some(suivi) = suivi.filter(|s| s.finie.is_some()) {
                        suivis.insert(cle, suivi);
                    }
                }
                _ => {
                    suivis.insert(cle, Suivi { finie: None, ..suivi.unwrap_or_default() });
                }
            }
        }
        Self { chemin, debout: maintenant, registre: Mutex::new(Registre { suivis, ..Default::default() }) }
    }

    /// Écrit ce qu'on suit, s'il y a du neuf : `vite` à l'arrêt du serveur.
    /// Une écriture disque, pour le pool bloquant.
    pub fn ecrire(&self, maintenant: u64, vite: bool) {
        let octets = {
            let mut registre = self.registre.lock().unwrap();
            if !registre.sale || (!vite && maintenant.saturating_sub(registre.ecrit) < ENTRE_DEUX_ECRITURES) {
                return;
            }
            (registre.sale, registre.ecrit) = (false, maintenant);
            serde_json::to_vec(&registre.suivis.iter().collect::<Vec<_>>())
        };
        if let Err(e) = octets.map_err(Into::into).and_then(|o| crate::store::write_atomic(&self.chemin, &o)) {
            tracing::warn!("soirées : présences non sauvées : {e}");
        }
    }
}

/// Tous ceux qui lisent `salon` voient-ils aussi `autre` ? Sinon, rien de
/// `autre` n'entre dans un résumé posté là. Un salon de porte web a des
/// invités, qui ne voient rien d'autre.
fn lu_par_les_memes(state: &AppState, salon: ChannelId, autre: ChannelId) -> bool {
    let (Some(ici), Some(la)) = (state.channels.get(salon), state.channels.get(autre)) else { return false };
    if ici.expire_le.is_some() || la.expire_le.is_some() || state.voice_locked(autre) {
        return false;
    }
    let reserve = |roles: Option<Vec<_>>| roles.filter(|r| !r.contains(&ROLE_EVERYONE));
    match (reserve(ici.allowed_roles), reserve(la.allowed_roles)) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(ici), Some(la)) => ici.iter().all(|r| la.contains(r)),
    }
}

/// « samedi 2 janvier à 21 h 30 », à l'heure de qui propose. Le serveur ne
/// connaît pas son fuseau : seulement l'écart de ce jour-là.
fn date_en_mots(quand: u64, decalage_min: i32) -> String {
    use chrono::{Datelike, Timelike};
    const JOURS: [&str; 7] = ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"];
    const MOIS: [&str; 12] = [
        "janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre",
        "décembre",
    ];
    // De UTC−12 à UTC+14 : au-delà, ce n'est l'heure de personne.
    let ecart = i64::from(decalage_min.clamp(-12 * 60, 14 * 60)) * MINUTE as i64;
    let Some(t) = chrono::DateTime::from_timestamp_millis(quand as i64 + ecart) else { return String::new() };
    let jour = JOURS[t.weekday().num_days_from_monday() as usize];
    let quantieme = if t.day() == 1 { "1er".to_string() } else { t.day().to_string() };
    let minutes = if t.minute() == 0 { String::new() } else { format!(" {:02}", t.minute()) };
    format!("{jour} {quantieme} {} à {} h{minutes}", MOIS[t.month0() as usize], t.hour())
}

/// Sur une ligne, sans caractère invisible ; refusé plutôt que coupé.
fn une_ligne(texte: &str, max: usize) -> Result<String, Refus> {
    let propre = ki_protocol::safe_display(texte, 2 * max + 1).split_whitespace().collect::<Vec<_>>().join(" ");
    if propre.chars().any(ki_protocol::caractere_de_nom_refuse) {
        return Err("ce texte contient des caractères invisibles");
    }
    if propre.chars().count() > max {
        return Err("ce texte est trop long");
    }
    Ok(propre)
}

/// Le texte du message : ce que lisent un ancien client, un téléphone et un
/// invité web.
fn texte_de(soiree: &SoireePrevue, decalage_min: i32) -> Result<String, Refus> {
    let quand = date_en_mots(soiree.quand, decalage_min);
    let mut texte = match soiree.phase {
        PhaseSoiree::Annulee => return Ok(format!("Soirée annulée : {}, {quand}.", soiree.jeu)),
        _ => format!("On joue à {} {quand} ? Réponds dans ki-chat, sur PC.", soiree.jeu),
    };
    if !soiree.mot.is_empty() {
        texte = format!("{texte}\n{}", soiree.mot);
    }
    ki_protocol::clean_chat(&texte).map_err(|_| "ce texte ne passe pas")
}

fn heure_possible(quand: u64, now: u64) -> Result<(), Refus> {
    if quand.saturating_add(RETARD_PERMIS) < now {
        Err("cette heure est déjà passée")
    } else if quand > now + SOIREE_AVANCE_MAX_MS {
        Err("c'est trop loin : une semaine à l'avance, au plus")
    } else {
        Ok(())
    }
}

/// Le budget des messages de `qui`, et son pseudo.
fn payer(state: &AppState, qui: UserId) -> Result<String, Refus> {
    let mut users = state.users.lock().unwrap();
    let u = users.get_mut(&qui).ok_or("tu n'es plus connecté")?;
    if u.chat_budget.take() {
        Ok(u.username.clone())
    } else {
        Err("tu écris trop vite")
    }
}

/// Un geste de `qui`.
pub fn agir(state: &AppState, qui: UserId, action: ActionSoiree) -> Result<(), Refus> {
    agir_a(state, qui, action, now_millis())
}

fn agir_a(state: &AppState, qui: UserId, action: ActionSoiree, now: u64) -> Result<(), Refus> {
    let mut registre = state.soirees.registre.lock().unwrap();
    match action {
        ActionSoiree::Creer { salon, jeu, quand, mot, decalage_min } => {
            if !state.holds(qui, ki_protocol::perm::SEND_MESSAGE) {
                return Err("tu n'as pas le droit d'écrire ici");
            }
            if !state.channel_is(salon, ChannelKind::Text) || !state.can_view(qui, salon) {
                return Err("salon textuel inconnu");
            }
            let mut soiree = proposition(&jeu, quand, &mot)?;
            heure_possible(quand, now)?;
            registre.de_la_place(qui, salon)?;
            soiree.oui.push(qui);
            let text = texte_de(&soiree, decalage_min)?;
            let username = payer(state, qui)?;
            let rec = ChatRecord {
                user_id: qui,
                username,
                text,
                ts: state.history.unique_ts(salon, now),
                soiree: Some(Box::new(soiree.clone())),
                ..Default::default()
            };
            state.history.append(salon, &rec);
            let message = MsgRef { user_id: qui, ts: rec.ts };
            let mut suivi = Suivi::default();
            // Qui la propose sait déjà quand elle commence.
            suivi.rappel(qui, quand, now);
            registre.suivis.insert(cle(salon, message), suivi);
            registre.sale = true;
            tracing::info!("soirées : une de plus dans le salon {salon}");
            state.diffuser_message(salon, &rec);
            annoncer(state, SoireeDuSalon { salon, message, soiree });
        }
        ActionSoiree::Repondre { salon, message, reponse } => {
            let mut soiree = en_vie(state, qui, salon, message)?;
            let permis = state.users.lock().unwrap().get_mut(&qui).is_some_and(|u| u.reaction_budget.take());
            if !permis {
                return Err("tu réponds trop vite : encore un instant");
            }
            if reponse == ReponseSoiree::Inconnue {
                return Err("ce serveur ne connaît pas cette réponse : il est plus ancien que ton ki-chat");
            }
            if !soiree.repondre(qui, reponse) {
                // Redite, ou il n'y a plus de place.
                let deja = soiree.reponse_de(qui).unwrap_or(ReponseSoiree::Aucune) == reponse;
                return if deja { Ok(()) } else { Err("cette soirée a déjà trop de réponses") };
            }
            if let Some(suivi) = registre.suivis.get_mut(&cle(salon, message)) {
                // Il a la carte sous les yeux : pas de rappel pour ce qu'il lit.
                suivi.rappel(qui, soiree.quand, now);
            }
            registre.sale = true;
            registre.poser(state, SoireeDuSalon { salon, message, soiree });
        }
        ActionSoiree::Modifier { salon, message, jeu, quand, mot, decalage_min } => {
            let avant = en_vie(state, qui, salon, message)?;
            a_lui_d_en_decider(state, qui, message)?;
            let neuve = proposition(&jeu, quand, &mot)?;
            let deplacee = quand != avant.quand;
            if deplacee {
                heure_possible(quand, now)?;
            }
            let soiree = SoireePrevue { jeu: neuve.jeu, quand, mot: neuve.mot, ..avant.clone() };
            if soiree == avant {
                // Rien de neuf, sauf pour son formulaire, qui attend une réponse.
                let soiree = Box::new(SoireeDuSalon { salon, message, soiree });
                state.send_to(qui, &ServerMsg::SoireePrevue { soiree });
                return Ok(());
            }
            let text = texte_de(&soiree, decalage_min)?;
            let pseudo = payer(state, qui)?;
            if deplacee {
                let mut suivi = Suivi::default();
                for attendu in soiree.attendus() {
                    suivi.rappel(attendu, quand, now);
                }
                registre.suivis.insert(cle(salon, message), suivi);
                registre.sale = true;
            }
            noter(state, "soiree.edit", qui, &pseudo, salon, message, &soiree);
            reecrire(state, salon, message, text);
            let cette = SoireeDuSalon { salon, message, soiree };
            registre.poser(state, cette.clone());
            if deplacee {
                prevenir(state, &cette, MotifSoiree::Deplacee, qui);
            }
        }
        ActionSoiree::Annuler { salon, message, decalage_min } => {
            let mut soiree = en_vie(state, qui, salon, message)?;
            a_lui_d_en_decider(state, qui, message)?;
            soiree.phase = PhaseSoiree::Annulee;
            let text = texte_de(&soiree, decalage_min)?;
            let pseudo = payer(state, qui)?;
            noter(state, "soiree.cancel", qui, &pseudo, salon, message, &soiree);
            registre.suivis.remove(&cle(salon, message));
            registre.sale = true;
            reecrire(state, salon, message, text);
            let cette = SoireeDuSalon { salon, message, soiree };
            registre.poser(state, cette.clone());
            prevenir(state, &cette, MotifSoiree::Annulee, qui);
        }
        ActionSoiree::Inconnu => return Err("ce serveur ne connaît pas ce geste : il est plus ancien que ton ki-chat"),
    }
    Ok(())
}

fn proposition(jeu: &str, quand: u64, mot: &str) -> Result<SoireePrevue, Refus> {
    let jeu = une_ligne(jeu, SOIREE_JEU_MAX)?;
    if jeu.is_empty() {
        return Err("dis à quoi vous jouez");
    }
    Ok(SoireePrevue { jeu, quand, mot: une_ligne(mot, SOIREE_MOT_MAX)?, ..Default::default() })
}

/// La soirée, si `qui` la voit et qu'elle est encore à venir ou en cours.
fn en_vie(state: &AppState, qui: UserId, salon: ChannelId, message: MsgRef) -> Result<SoireePrevue, Refus> {
    let soiree = state.history.soiree(salon, message).filter(|_| state.can_view(qui, salon)).ok_or(PLUS_LA)?;
    match soiree.phase {
        PhaseSoiree::Prevue => Ok(soiree),
        PhaseSoiree::Annulee => Err("cette soirée est annulée"),
        _ => Err("cette soirée est passée"),
    }
}

fn a_lui_d_en_decider(state: &AppState, qui: UserId, message: MsgRef) -> Result<(), Refus> {
    if message.user_id == qui && state.holds(qui, ki_protocol::perm::SEND_MESSAGE)
        || state.holds(qui, ki_protocol::perm::DELETE_MESSAGES)
    {
        return Ok(());
    }
    Err("seul qui propose la soirée peut la changer")
}

/// Le journal d'audit retient qui a touché à la soirée d'un autre.
fn noter(state: &AppState, quoi: &str, qui: UserId, pseudo: &str, salon: ChannelId, message: MsgRef, s: &SoireePrevue) {
    if message.user_id != qui {
        let auteur = state.accounts.username_of(message.user_id).unwrap_or_else(|| message.user_id.to_string());
        state.audit.record(quoi, pseudo, &auteur, &format!("salon {salon} : {}", s.jeu));
    }
}

/// Le texte suit : c'est tout ce que voient ceux qui n'ont pas la carte.
fn reecrire(state: &AppState, salon: ChannelId, message: MsgRef, text: String) {
    if state.history.edit(salon, message, text.clone()) {
        state.broadcast(salon, None, &ServerMsg::MessageEdited { channel: salon, message, text });
    }
}

/// Prévient ceux qu'on attend, sauf celui qui vient d'agir.
fn prevenir(state: &AppState, s: &SoireeDuSalon, motif: MotifSoiree, sauf: UserId) {
    for qui in s.soiree.attendus().filter(|qui| *qui != sauf) {
        rappeler(state, s, motif, qui);
    }
}

fn rappeler(state: &AppState, s: &SoireeDuSalon, motif: MotifSoiree, qui: UserId) {
    if state.can_view(qui, s.salon) {
        let (jeu, quand) = (s.soiree.jeu.clone(), s.soiree.quand);
        state.send_to(qui, &ServerMsg::SoireeRappel { salon: s.salon, message: s.message, jeu, quand, motif });
    }
}

impl Registre {
    fn vivantes(&self) -> impl Iterator<Item = Cle> + '_ {
        self.suivis.iter().filter(|(_, s)| s.finie.is_none()).map(|(cle, _)| *cle)
    }

    fn de_la_place(&self, qui: UserId, salon: ChannelId) -> Result<(), Refus> {
        if self.vivantes().filter(|c| c.1 == qui).count() >= PAR_PERSONNE {
            return Err("tu as déjà trois soirées prévues : annules-en une d'abord");
        }
        if self.vivantes().filter(|c| c.0 == salon).count() >= PAR_SALON {
            return Err("ce salon a déjà beaucoup de soirées prévues");
        }
        if self.vivantes().count() >= EN_VIE_MAX {
            return Err("ce serveur a déjà beaucoup de soirées prévues");
        }
        Ok(())
    }

    /// Écrit le nouvel état d'une soirée, et le dit.
    fn poser(&self, state: &AppState, s: SoireeDuSalon) {
        if state.history.poser_soiree(s.salon, s.message, &s.soiree) {
            annoncer(state, s);
        }
    }
}

/// Dit l'état d'une soirée à tous ceux qui voient son salon. Pas par
/// `broadcast` : la page des invités web le recevrait, et qui vient ne la
/// regarde pas.
fn annoncer(state: &AppState, s: SoireeDuSalon) {
    let salon = s.salon;
    let Some(ligne) = crate::state::encode(&ServerMsg::SoireePrevue { soiree: Box::new(s) }) else { return };
    let connectes: Vec<UserId> = state.users.lock().unwrap().keys().copied().collect();
    for qui in connectes.into_iter().filter(|qui| state.can_view(*qui, salon)) {
        if let Some(u) = state.users.lock().unwrap().get(&qui) {
            u.envoyer_ligne(&ligne);
        }
    }
}

/// Ce message n'est plus. S'il proposait une soirée, on ne la suit plus ; s'il
/// partageait un clip, le clip quitte les résumés.
pub fn message_efface(state: &AppState, message: MsgRef) {
    let mut registre = state.soirees.registre.lock().unwrap();
    let avant = registre.suivis.len();
    registre.suivis.retain(|c, _| message_de(*c) != message || state.history.soiree(c.0, message).is_some());
    registre.sale |= registre.suivis.len() != avant;
    resume::oublier_les_clips_de(state, &registre, message);
}

/// L'horloge des soirées.
pub async fn boucle(state: Arc<AppState>) {
    let mut tic = tokio::time::interval(CADENCE);
    tic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tic.tick().await;
        // Finir une soirée relit le disque, et ses présences s'y écrivent :
        // hors de la boucle qui relaie la voix.
        let s = state.clone();
        let tour = tokio::task::spawn_blocking(move || {
            let now = now_millis();
            passer_le_temps(&s, now);
            s.soirees.ecrire(now, false);
        });
        if let Err(e) = tour.await {
            tracing::error!("soirées : tour de garde interrompu : {e}");
        }
    }
}

fn passer_le_temps(state: &AppState, now: u64) {
    let mut garde = state.soirees.registre.lock().unwrap();
    let registre = &mut *garde;
    let avant = registre.dernier_tour.replace(now).unwrap_or(now);
    let ecoule = now.saturating_sub(avant).min(TOUR_MAX);
    let cles: Vec<Cle> = registre.suivis.keys().copied().collect();
    for c in cles {
        let (salon, message) = (c.0, message_de(c));
        let Some(soiree) = state.history.soiree(salon, message) else {
            registre.suivis.remove(&c);
            registre.sale = true;
            continue;
        };
        let Some(suivi) = registre.suivis.get_mut(&c) else { continue };
        let mut s = SoireeDuSalon { salon, message, soiree };

        if let Some(finie) = suivi.finie {
            // Finie : seules ses parties VALORANT bougent encore.
            if now.saturating_sub(finie) >= PARTIES_TARDIVES {
                registre.suivis.remove(&c);
                registre.sale = true;
            } else if now / RELIRE_LES_PARTIES != avant / RELIRE_LES_PARTIES {
                if let Some(resume) = &mut s.soiree.resume {
                    let parties = resume::parties_de(state, suivi, resume.debut, resume.fin);
                    if parties != resume.parties {
                        resume.parties = parties;
                        registre.poser(state, s);
                    }
                }
            }
            continue;
        }

        let quand = s.soiree.quand;
        if now + SOIREE_RAPPEL_MS < quand {
            continue;
        }
        for qui in s.soiree.attendus() {
            // Un absent aura le sien en arrivant, s'il est encore temps.
            if !state.users.lock().unwrap().contains_key(&qui) {
                continue;
            }
            if let Some(motif) = suivi.rappel(qui, quand, now) {
                rappeler(state, &s, motif, qui);
                registre.sale = true;
            }
        }
        let Some(suivi) = registre.suivis.get_mut(&c) else { continue };
        let ensemble = en_vocal_ensemble(state, &s);
        if !ensemble.is_empty() {
            suivi.debut.get_or_insert(now);
            suivi.dernier = Some(now);
            for (qui, journal) in ensemble {
                *suivi.presences.entry(qui).or_default() += ecoule;
                if journal {
                    suivi.journaux.insert(qui);
                } else {
                    suivi.journaux.remove(&qui);
                }
            }
        }
        if suivi.est_finie(quand, now, state.soirees.debout) {
            suivi.finie = Some(now);
            s.soiree.phase = PhaseSoiree::Passee;
            s.soiree.resume = resume::resumer(state, &s, suivi);
            tracing::info!("soirées : celle du salon {salon} est passée");
            registre.poser(state, s);
        }
        registre.sale = true;
    }
}

/// Ceux qui sont en vocal avec quelqu'un qu'on attendait, dans un salon que
/// tous les lecteurs de la carte voient ; et s'ils gardent leurs parties.
fn en_vocal_ensemble(state: &AppState, s: &SoireeDuSalon) -> Vec<(UserId, bool)> {
    let en_vocal: Vec<(UserId, ChannelId, bool)> = {
        let users = state.users.lock().unwrap();
        users.iter().filter_map(|(qui, u)| Some((*qui, u.voice?, u.journal_oui))).collect()
    };
    let attendus: BTreeSet<UserId> = s.soiree.attendus().collect();
    let salons: BTreeSet<ChannelId> =
        en_vocal.iter().filter(|(qui, ..)| attendus.contains(qui)).map(|(_, salon, _)| *salon).collect();
    let salons: BTreeSet<ChannelId> =
        salons.into_iter().filter(|vocal| lu_par_les_memes(state, s.salon, *vocal)).collect();
    en_vocal.into_iter().filter(|(_, salon, _)| salons.contains(salon)).map(|(qui, _, oui)| (qui, oui)).collect()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::essai::{serveur, Membre, Serveur};
    use ki_protocol::{ClientMsg, PresentSoiree};

    pub(in crate::soirees) const TEXTE: ChannelId = 1;
    pub(in crate::soirees) const VOCAL: ChannelId = 101;

    fn creer(quand: u64) -> ActionSoiree {
        ActionSoiree::Creer { salon: TEXTE, jeu: "Jeu d'essai".into(), quand, mot: String::new(), decalage_min: 60 }
    }

    pub(in crate::soirees) fn en_vocal(s: &Serveur, qui: UserId, salon: Option<ChannelId>) {
        s.state.users.lock().unwrap().get_mut(&qui).unwrap().voice = salon;
    }

    /// Fait tourner l'horloge de `de` à `a`, par pas de dix secondes.
    pub(in crate::soirees) fn vivre(s: &Serveur, de: u64, a: u64) {
        let mut t = de;
        while t <= a {
            passer_le_temps(&s.state, t);
            t += 10_000;
        }
    }

    async fn refus(m: &mut Membre, action: ActionSoiree) -> String {
        m.dire(&ClientMsg::SoireePrevue { action }).await;
        m.attendre(|msg| match msg {
            ServerMsg::SoireeRefus { message } => Some(message),
            _ => None,
        })
        .await
    }

    async fn soiree(m: &mut Membre) -> SoireeDuSalon {
        m.attendre(|msg| match msg {
            ServerMsg::SoireePrevue { soiree } => Some(*soiree),
            _ => None,
        })
        .await
    }

    async fn rappel(m: &mut Membre) -> MotifSoiree {
        m.attendre(|msg| match msg {
            ServerMsg::SoireeRappel { motif, .. } => Some(motif),
            _ => None,
        })
        .await
    }

    /// Propose, et rend la soirée telle que son auteur la reçoit.
    pub(in crate::soirees) async fn proposer(m: &mut Membre, quand: u64) -> SoireeDuSalon {
        m.dire(&ClientMsg::SoireePrevue { action: creer(quand) }).await;
        soiree(m).await
    }

    fn repondre(s: &SoireeDuSalon, reponse: ReponseSoiree) -> ActionSoiree {
        ActionSoiree::Repondre { salon: s.salon, message: s.message, reponse }
    }

    fn modifier(s: &SoireeDuSalon, quand: u64) -> ActionSoiree {
        let jeu = "Autre jeu".into();
        ActionSoiree::Modifier { salon: s.salon, message: s.message, jeu, quand, mot: "venez".into(), decalage_min: 60 }
    }

    /// Un rôle que personne n'a : seul qui gère les salons voit encore.
    pub(in crate::soirees) fn cacher(s: &Serveur, id: ChannelId, cache: bool) {
        let mut salon = s.state.channels.get(id).unwrap();
        salon.allowed_roles = cache.then(|| vec![9999]);
        s.state.channels.edit(salon).unwrap();
    }

    /// L'heure écrite est celle de qui propose, des deux côtés de minuit et
    /// d'un changement d'heure.
    #[test]
    fn la_date_s_ecrit_a_l_heure_de_qui_propose() {
        // Vendredi 1er janvier 2027, 23 h 30 UTC.
        let quand = 1_798_846_200_000;
        assert_eq!(date_en_mots(quand, 0), "vendredi 1er janvier à 23 h 30");
        assert_eq!(date_en_mots(quand, 60), "samedi 2 janvier à 0 h 30");
        assert_eq!(date_en_mots(quand, -300), "vendredi 1er janvier à 18 h 30");
        // 28 mars 2027, l'Europe passe à l'heure d'été à 1 h UTC : 21 h la
        // veille et 21 h le jour même ne sont séparées que de 23 heures.
        let veille = 1_806_177_600_000;
        assert_eq!(date_en_mots(veille, 60), "samedi 27 mars à 21 h");
        assert_eq!(date_en_mots(veille + 23 * HEURE, 120), "dimanche 28 mars à 21 h");
        // Un écart qui n'est l'heure de personne se borne, une date
        // impossible ne casse rien.
        assert_eq!(date_en_mots(quand, i32::MAX), date_en_mots(quand, 14 * 60));
        assert_eq!(date_en_mots(u64::MAX / 2, 0), "");
    }

    #[test]
    fn les_rappels_ne_se_font_qu_une_fois() {
        let quand = 100 * HEURE;
        let mut s = Suivi::default();
        assert_eq!(s.rappel(1, quand, quand - 16 * MINUTE), None);
        assert_eq!(s.rappel(1, quand, quand - 15 * MINUTE), Some(MotifSoiree::Bientot));
        assert_eq!(s.rappel(1, quand, quand - 14 * MINUTE), None);
        assert_eq!(s.rappel(1, quand, quand), Some(MotifSoiree::Maintenant));
        assert_eq!(s.rappel(1, quand, quand + MINUTE), None);
        // Arrivé à l'heure pile : un seul rappel, pas deux.
        assert_eq!(s.rappel(2, quand, quand + MINUTE), Some(MotifSoiree::Maintenant));
        assert_eq!(s.rappel(2, quand, quand + 2 * MINUTE), None);
        // Bien après, il n'est plus temps.
        assert_eq!(s.rappel(3, quand, quand + RAPPEL_TARDIF), None);
    }

    #[test]
    fn une_soiree_finit_quand_ils_sont_partis() {
        let quand = 100 * HEURE;
        let venu = |dernier| Suivi { dernier: Some(dernier), ..Default::default() };
        assert!(!venu(quand - MINUTE).est_finie(quand, quand + HEURE, 0), "parti avant l'heure : il peut revenir");
        assert!(!venu(quand + HEURE).est_finie(quand, quand + HEURE + ABSENCE - 1, 0));
        assert!(venu(quand + HEURE).est_finie(quand, quand + HEURE + ABSENCE, 0));
        assert!(!Suivi::default().est_finie(quand, quand + PERSONNE - 1, 0));
        assert!(Suivi::default().est_finie(quand, quand + PERSONNE, 0));
        // Le serveur vient de redémarrer : ils ont le temps de revenir.
        let debout = quand + 2 * HEURE;
        assert!(!venu(quand + HEURE).est_finie(quand, debout + ABSENCE - 1, debout));
        assert!(venu(quand + HEURE).est_finie(quand, debout + ABSENCE, debout));
        // Et on ne les attend pas jusqu'au matin.
        assert!(venu(quand + LIMITE).est_finie(quand, quand + LIMITE, 0));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn on_propose_on_repond_et_chacun_le_voit() {
        let s = serveur("soirees-vie");
        let mut kevin = Membre::entrer(s.addr, "kevin").await;
        let mut nono = Membre::entrer(s.addr, "nono").await;
        assert!(matches!(kevin.welcome, ServerMsg::Welcome { soirees_prevues: true, .. }));
        nono.dire(&ClientMsg::Join { channel: TEXTE }).await;
        let quand = now_millis() + 3 * HEURE;
        let s1 = proposer(&mut kevin, quand).await;
        assert_eq!((s1.salon, s1.message.user_id, s1.soiree.quand), (TEXTE, kevin.id, quand));
        assert_eq!(s1.soiree.oui, [kevin.id], "qui propose vient");

        // Un message ordinaire, dont le texte dit tout.
        let (texte, porte) = nono
            .attendre(|msg| match msg {
                ServerMsg::Chat { text, soiree, .. } => Some((text, soiree)),
                _ => None,
            })
            .await;
        assert!(texte.starts_with("On joue à Jeu d'essai ") && texte.contains(" h"), "{texte}");
        assert_eq!(porte.as_deref(), Some(&s1.soiree));
        assert_eq!(soiree(&mut nono).await, s1);

        nono.dire(&ClientMsg::SoireePrevue { action: repondre(&s1, ReponseSoiree::PeutEtre) }).await;
        assert_eq!(soiree(&mut kevin).await.soiree.peut_etre, [nono.id]);
        // L'historique rend la soirée à jour.
        let garde = s.state.history.recent(TEXTE, 10).pop().unwrap();
        assert_eq!(garde.soiree.unwrap().peut_etre, [nono.id]);

        // Effacée, elle n'existe plus.
        kevin.dire(&ClientMsg::Join { channel: TEXTE }).await;
        kevin.dire(&ClientMsg::DeleteMessage { message: s1.message }).await;
        let state = &s.state;
        crate::essai::jusqu_a("la fin du suivi", || state.soirees.registre.lock().unwrap().suivis.is_empty()).await;
        assert_eq!(refus(&mut nono, repondre(&s1, ReponseSoiree::Oui)).await, PLUS_LA);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn les_droits_et_les_bornes() {
        let s = serveur("soirees-droits");
        let mut kevin = Membre::entrer(s.addr, "kevin").await;
        let mut nono = Membre::entrer(s.addr, "nono").await;
        let now = now_millis();
        let quand = now + 3 * HEURE;
        assert!(refus(&mut nono, creer(now - HEURE)).await.contains("passée"));
        assert!(refus(&mut nono, creer(now + 30 * 24 * HEURE)).await.contains("trop loin"));
        assert!(refus(&mut nono, creer(u64::MAX - 1)).await.contains("trop loin"));
        let avec = |salon, jeu: &str, mot: &str| ActionSoiree::Creer { salon, jeu: jeu.into(), quand, mot: mot.into(), decalage_min: 0 };
        assert_eq!(refus(&mut nono, avec(VOCAL, "x", "")).await, "salon textuel inconnu");
        assert!(refus(&mut nono, avec(TEXTE, "  \n ", "")).await.contains("à quoi"));
        assert!(refus(&mut nono, avec(TEXTE, &"x".repeat(SOIREE_JEU_MAX + 1), "")).await.contains("trop long"));
        assert!(refus(&mut nono, avec(TEXTE, "x", &"x".repeat(SOIREE_MOT_MAX + 1))).await.contains("trop long"));
        assert!(refus(&mut nono, ActionSoiree::Inconnu).await.contains("plus ancien"));

        // Celle d'un autre : on y répond, on n'y touche pas.
        let s1 = proposer(&mut kevin, quand).await;
        assert!(refus(&mut nono, modifier(&s1, quand)).await.contains("seul qui propose"));
        let annuler = ActionSoiree::Annuler { salon: TEXTE, message: s1.message, decalage_min: 0 };
        assert!(refus(&mut nono, annuler.clone()).await.contains("seul qui propose"));
        assert_eq!(s.state.history.soiree(TEXTE, s1.message).unwrap(), s1.soiree);
        assert!(refus(&mut nono, repondre(&s1, ReponseSoiree::Inconnue)).await.contains("plus ancien"));

        // Qui modère peut, et ça se note.
        s.state.users.lock().unwrap().get_mut(&nono.id).unwrap().perms |= ki_protocol::perm::DELETE_MESSAGES;
        nono.dire(&ClientMsg::SoireePrevue { action: annuler }).await;
        let finie = loop {
            let s = soiree(&mut nono).await;
            if s.soiree.phase == PhaseSoiree::Annulee {
                break s;
            }
        };
        assert_eq!(rappel(&mut kevin).await, MotifSoiree::Annulee);
        assert!(refus(&mut kevin, repondre(&finie, ReponseSoiree::Non)).await.contains("annulée"));
        let message = s.state.history.recent(TEXTE, 5).pop().unwrap();
        assert!(message.text.starts_with("Soirée annulée : Jeu d'essai, "), "{}", message.text);

        // Privé de parole, on ne propose plus.
        s.state.users.lock().unwrap().get_mut(&nono.id).unwrap().perms &= !ki_protocol::perm::SEND_MESSAGE;
        assert!(refus(&mut nono, creer(quand)).await.contains("pas le droit"));

        // Trois à la fois, pas plus.
        for n in 0..PAR_PERSONNE {
            s.state.users.lock().unwrap().get_mut(&kevin.id).unwrap().chat_budget = crate::state::TokenBucket::new(1.0, 5.0);
            agir(&s.state, kevin.id, creer(quand + n as u64)).unwrap();
        }
        assert!(refus(&mut kevin, creer(quand)).await.contains("trois"));
    }

    /// Une soirée d'un salon caché ne se voit pas, ne se devine pas, et ne
    /// rappelle rien.
    #[tokio::test(flavor = "multi_thread")]
    async fn un_salon_cache_ne_se_devine_pas() {
        let s = serveur("soirees-cache");
        let mut kevin = Membre::entrer(s.addr, "kevin").await;
        let mut nono = Membre::entrer(s.addr, "nono").await;
        let quand = now_millis() + HEURE;
        let s1 = proposer(&mut kevin, quand).await;
        nono.dire(&ClientMsg::SoireePrevue { action: repondre(&s1, ReponseSoiree::Oui) }).await;
        while soiree(&mut nono).await.soiree.oui.len() < 2 {}

        // Caché pour lui : ni nouvelles, ni rappel, et la réponse ne dit pas
        // qu'elle existe.
        cacher(&s, TEXTE, true);
        passer_le_temps(&s.state, quand - 10 * MINUTE);
        assert_eq!(rappel(&mut kevin).await, MotifSoiree::Bientot);
        assert_eq!(refus(&mut nono, repondre(&s1, ReponseSoiree::Non)).await, PLUS_LA);
        let inventee = SoireeDuSalon { message: MsgRef { user_id: 1, ts: 5 }, ..s1.clone() };
        assert_eq!(refus(&mut nono, repondre(&inventee, ReponseSoiree::Non)).await, PLUS_LA);
        assert_eq!(refus(&mut nono, creer(quand)).await, "salon textuel inconnu");
        kevin.dire(&ClientMsg::SoireePrevue { action: repondre(&s1, ReponseSoiree::PeutEtre) }).await;
        while soiree(&mut kevin).await.soiree.peut_etre.is_empty() {}

        // Rendu : le premier message qu'il en reçoit est celui de l'heure, pas
        // un rappel du quart d'heure passé sans lui.
        cacher(&s, TEXTE, false);
        passer_le_temps(&s.state, quand);
        let premier = nono
            .attendre(|msg| match msg {
                ServerMsg::SoireePrevue { .. } => Some(None),
                ServerMsg::SoireeRappel { motif, .. } => Some(Some(motif)),
                _ => None,
            })
            .await;
        assert_eq!(premier, Some(MotifSoiree::Maintenant));
    }

    /// La soirée passe minuit, le serveur redémarre au milieu : les réponses,
    /// les présences et la fin y survivent.
    #[tokio::test(flavor = "multi_thread")]
    async fn une_soiree_survit_au_redemarrage_et_a_minuit() {
        let s = serveur("soirees-redemarrage");
        let mut kevin = Membre::entrer(s.addr, "kevin").await;
        let mut nono = Membre::entrer(s.addr, "nono").await;
        // Le prochain minuit UTC, moins une demi-heure.
        let jour = 24 * HEURE;
        let quand = (now_millis() / jour + 1) * jour + jour - 30 * MINUTE;
        let s1 = proposer(&mut kevin, quand).await;
        nono.dire(&ClientMsg::SoireePrevue { action: repondre(&s1, ReponseSoiree::Non) }).await;
        while soiree(&mut nono).await.soiree.non.is_empty() {}
        en_vocal(&s, kevin.id, Some(VOCAL));
        en_vocal(&s, nono.id, Some(VOCAL));
        vivre(&s, quand, quand + HEURE);
        s.state.soirees.ecrire(quand + HEURE, true);
        s.state.history.attendre_ecritures(Duration::from_secs(5));

        // Le serveur suivant relit tout du disque.
        let etat = |history: &History| history.soiree(TEXTE, s1.message).unwrap();
        let channels = s.state.channels.list();
        let textuels: Vec<_> = channels.into_iter().filter(|c| c.kind == ChannelKind::Text).collect();
        let relu = History::open(&s.state.data_dir, &textuels).unwrap();
        assert_eq!((etat(&relu).oui, etat(&relu).non), (vec![kevin.id], vec![nono.id]));
        let repris = Soirees::open(&s.state.data_dir, &relu, quand + HEURE);
        let repris = repris.registre.into_inner().unwrap().suivis;
        assert_eq!(repris, s.state.soirees.registre.lock().unwrap().suivis);
        assert_eq!(repris[&cle(TEXTE, s1.message)].presences[&nono.id], HEURE);

        // Partis après minuit : elle finit une demi-heure plus tard.
        en_vocal(&s, nono.id, None);
        vivre(&s, quand + HEURE + 10_000, quand + 2 * HEURE);
        en_vocal(&s, kevin.id, None);
        vivre(&s, quand + 2 * HEURE + 10_000, quand + 2 * HEURE + ABSENCE + 10_000);
        let passee = etat(&s.state.history);
        assert_eq!(passee.phase, PhaseSoiree::Passee);
        let resume = passee.resume.unwrap();
        assert_eq!(resume.presents[0], PresentSoiree { user_id: kevin.id, secondes: 7200 });
        assert_eq!(resume.presents[1], PresentSoiree { user_id: nono.id, secondes: 3600 }, "venu sans l'avoir dit");
        assert!((resume.debut, resume.fin) == (quand, quand + 2 * HEURE) && resume.parties.is_empty());
        // Pas de message en plus.
        assert_eq!(s.state.history.recent(TEXTE, 10).len(), 1);
        // Et le résumé se relit aussi.
        s.state.history.attendre_ecritures(Duration::from_secs(5));
        let relu = History::open(&s.state.data_dir, &textuels).unwrap();
        assert_eq!(etat(&relu).resume.unwrap().presents.len(), 2);
    }

    /// Rien d'un vocal que tous les lecteurs ne voient pas, ni d'un vocal
    /// fermé par un mot de passe, ni d'un salon où personne n'était attendu.
    #[tokio::test(flavor = "multi_thread")]
    async fn un_vocal_prive_ne_compte_pas() {
        let s = serveur("soirees-prive");
        let mut kevin = Membre::entrer(s.addr, "kevin").await;
        let nono = Membre::entrer(s.addr, "nono").await;
        let quand = now_millis() + 20 * MINUTE;
        let s1 = proposer(&mut kevin, quand).await;
        en_vocal(&s, kevin.id, Some(VOCAL));
        en_vocal(&s, nono.id, Some(102));
        assert_eq!(en_vocal_ensemble(&s.state, &s1), [(kevin.id, false)], "nono est ailleurs");
        cacher(&s, VOCAL, true);
        assert!(en_vocal_ensemble(&s.state, &s1).is_empty(), "réservé");
        // Un salon textuel réservé aux mêmes le montre à nouveau.
        cacher(&s, TEXTE, true);
        assert_eq!(en_vocal_ensemble(&s.state, &s1).len(), 1);
        cacher(&s, VOCAL, false);
        assert_eq!(en_vocal_ensemble(&s.state, &s1).len(), 1);
        cacher(&s, TEXTE, false);
        cacher(&s, VOCAL, true);
        vivre(&s, quand, quand + PERSONNE);
        let passee = s.state.history.soiree(TEXTE, s1.message).unwrap();
        assert_eq!((passee.phase, passee.resume), (PhaseSoiree::Passee, None), "seulement passée");
        // Un salon de porte web a des invités : rien du vocal n'y va.
        cacher(&s, VOCAL, false);
        let porte = s.state.creer_salon("porte", ChannelKind::Text, None, Some(quand)).unwrap().id;
        assert!(lu_par_les_memes(&s.state, TEXTE, VOCAL) && !lu_par_les_memes(&s.state, porte, VOCAL));
    }

    /// Déplacée, elle prévient ceux qui viennent et repart de zéro.
    #[tokio::test(flavor = "multi_thread")]
    async fn une_soiree_deplacee_previent_ceux_qui_viennent() {
        let s = serveur("soirees-deplacee");
        let mut kevin = Membre::entrer(s.addr, "kevin").await;
        let mut nono = Membre::entrer(s.addr, "nono").await;
        let quand = now_millis() + HEURE;
        let s1 = proposer(&mut kevin, quand).await;
        nono.dire(&ClientMsg::SoireePrevue { action: repondre(&s1, ReponseSoiree::Oui) }).await;
        while soiree(&mut kevin).await.soiree.oui.len() < 2 {}
        kevin.dire(&ClientMsg::SoireePrevue { action: modifier(&s1, quand + HEURE) }).await;
        assert_eq!(rappel(&mut nono).await, MotifSoiree::Deplacee);
        let neuve = s.state.history.soiree(TEXTE, s1.message).unwrap();
        assert_eq!((neuve.jeu.as_str(), neuve.quand, neuve.oui.len()), ("Autre jeu", quand + HEURE, 2));
        passer_le_temps(&s.state, quand);
        passer_le_temps(&s.state, quand + 50 * MINUTE);
        assert_eq!(rappel(&mut nono).await, MotifSoiree::Bientot);
        passer_le_temps(&s.state, quand + HEURE);
        assert_eq!(rappel(&mut nono).await, MotifSoiree::Maintenant);
        let message = s.state.history.recent(TEXTE, 5).pop().unwrap();
        assert!(message.text.starts_with("On joue à Autre jeu ") && message.text.ends_with("\nvenez"), "{}", message.text);
    }
}
