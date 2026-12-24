//! Les jeux du salon vocal : quelle partie est ouverte où, et qui a le droit
//! d'y entrer.
//!
//! Un joueur héberge : son jeu, sur son PC, calcule la partie. Le serveur
//! réunit les autres autour de lui et fait passer leurs paquets (`salle`).
//! Ici, rien ne passe : on ouvre, on ferme, on donne les **billets** — de
//! quoi entrer dans une partie, pour une personne et une seule.
//!
//! Une partie appartient à un salon vocal, et n'est montrée qu'à ceux qui y
//! sont. Mais une fois entré, on y reste : sortir du salon ne coupe pas le
//! jeu. Ce qui le coupe : l'hôte ferme, ou son jeu s'arrête ; et, pour
//! chacun, tout ce qui le met à la porte du serveur ([`couper`]).
//!
//! Les règles d'une partie ([`Partie`]) ne connaissent ni le réseau ni
//! l'horloge : l'instant leur est passé. La seconde moitié du fichier les
//! relie aux salons, aux connectés et au relais.
//!
//! **Les billets.** Celui de quelqu'un ne se garde nulle part : il se
//! recalcule du secret de la partie, tiré au hasard à l'ouverture. C'est ce
//! qui permet de rendre toujours le même — le jeu reconnaît à lui la
//! personne qui revient — sans que le relais en ait plus que l'empreinte.
//! L'annuler, c'est passer au tirage suivant.
//!
//! **Le verrou.** Un seul, tenu pendant qu'on décide *et* pendant qu'on le
//! dit : deux gestes simultanés s'annoncent dans l'ordre où ils ont eu lieu.
//! Sous lui, on prend celui des connectés ou celui d'une salle ; jamais
//! l'inverse.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ki_protocol::{
    hex_encode, id_de_jeu_valide, version_de_jeux_valide, ActionJeux, ChannelId, PartieJeux, PhaseJeux, ServerMsg,
    UserId, BILLET_JEUX, MAX_PLACES_JEUX,
};
use sha2::{Digest, Sha256};

use crate::salle::{empreinte_de, Apercu, Empreinte, Relais, Salle};
use crate::state::{now_millis, AppState};

/// Pourquoi un geste est refusé, tel que le client le montre.
pub type Refus = &'static str;

/// Les parties tenues en même temps. Le relais a son propre plafond de débit,
/// partagé entre elles : au-delà, chacune en aurait trop peu.
const PARTIES_MAX: usize = 8;
/// Le temps laissé au jeu de l'hôte pour se lancer et se connecter. Large :
/// un premier lancement passe par l'antivirus.
const PREPARATION: Duration = Duration::from_secs(180);
/// Une partie finie, ses billets répondent encore « l'hôte est parti »
/// pendant ce temps — et pas plus de ce nombre à la fois.
const SOUVENIR: Duration = Duration::from_secs(300);
const SOUVENIRS_MAX: usize = 32;

// --- Les règles ---

/// Un billet : **un secret**. Son `Debug` ne le montre pas, et il n'y a
/// qu'une façon de l'écrire, [`Billet::pour_son_porteur`].
struct Billet([u8; BILLET_JEUX]);

impl fmt::Debug for Billet {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Billet(…)")
    }
}

impl Billet {
    fn empreinte(&self) -> Empreinte {
        empreinte_de(&self.0)
    }

    fn pour_son_porteur(&self) -> String {
        hex_encode(&self.0)
    }
}

/// Ce qu'on sait du billet de quelqu'un.
struct Emis {
    /// Combien de fois il a été annulé.
    tirage: u32,
    valable: bool,
    /// La seule connexion ki-chat qui l'a demandé ; `None` si plusieurs.
    demande_par: Option<u64>,
}

struct Partie {
    id: u64,
    salon: ChannelId,
    jeu: String,
    version: String,
    hote: UserId,
    places: u8,
    phase: PhaseJeux,
    /// Ceux dont le jeu est connecté, l'hôte compris.
    dedans: Vec<UserId>,
    ouverte: Instant,
    secret: [u8; 32],
    emis: HashMap<UserId, Emis>,
}

impl Partie {
    fn vue(&self) -> PartieJeux {
        PartieJeux {
            id: self.id,
            salon: Some(self.salon),
            jeu: self.jeu.clone(),
            version: self.version.clone(),
            hote: self.hote,
            places: self.places,
            phase: self.phase,
            dedans: self.dedans.clone(),
        }
    }

    fn billet(&self, qui: UserId, tirage: u32) -> Billet {
        let mut h = Sha256::new();
        h.update(self.secret);
        h.update(qui.to_be_bytes());
        h.update(tirage.to_be_bytes());
        Billet(h.finalize().into())
    }

    /// Le billet de `qui`, toujours le même tant qu'on ne l'annule pas.
    fn donner(&mut self, qui: UserId, session: u64) -> Billet {
        let emis = self.emis.entry(qui).or_insert(Emis { tirage: 0, valable: false, demande_par: None });
        emis.demande_par = (!emis.valable || emis.demande_par == Some(session)).then_some(session);
        emis.valable = true;
        let tirage = emis.tirage;
        self.billet(qui, tirage)
    }

    fn a_un_billet(&self, qui: UserId) -> bool {
        self.emis.get(&qui).is_some_and(|e| e.valable)
    }

    /// Annule le billet de `qui` et rend celui qui ne vaut plus rien. Celui
    /// que seule la connexion `garde` a demandé reste bon : elle est toujours
    /// là, et personne d'autre ne l'a vu.
    fn annuler(&mut self, qui: UserId, garde: Option<u64>) -> Option<Billet> {
        let emis = self.emis.get_mut(&qui).filter(|e| e.valable)?;
        if garde.is_some() && emis.demande_par == garde {
            return None;
        }
        let tirage = emis.tirage;
        emis.tirage += 1;
        emis.valable = false;
        Some(self.billet(qui, tirage))
    }

    /// Demander à entrer. `invite` : il est du salon de la partie. Qui a déjà
    /// son billet peut revenir d'où il veut.
    fn entrer(&mut self, qui: UserId, session: u64, invite: bool) -> Result<Billet, Refus> {
        if !invite && !self.a_un_billet(qui) {
            return Err("rejoins le salon vocal de la partie pour y entrer");
        }
        if qui == self.hote {
            // Son billet ne sert qu'une fois : le jeu parti, la partie finit.
            // Tant qu'il n'est pas venu, on peut le relancer.
            if self.phase != PhaseJeux::Preparation {
                return Err("ton jeu est déjà ouvert");
            }
        } else if self.phase != PhaseJeux::Ouverte {
            return Err("le jeu de l'hôte se lance encore : attends un instant");
        } else if !self.vue().place_pour(qui) {
            return Err("cette partie est pleine");
        }
        Ok(self.donner(qui, session))
    }

    /// Ce que le relais voit : dit s'il y a du nouveau à montrer.
    fn relever(&mut self, vu: Apercu) -> bool {
        let phase = if vu.hote_la { PhaseJeux::Ouverte } else { self.phase };
        let change = phase != self.phase || vu.dedans != self.dedans;
        self.phase = phase;
        self.dedans = vu.dedans;
        change
    }

    /// Le jeu de l'hôte n'est jamais venu.
    fn abandonnee(&self, now: Instant) -> bool {
        self.phase == PhaseJeux::Preparation && now.saturating_duration_since(self.ouverte) >= PREPARATION
    }
}

fn verifier(jeu: &str, version: &str, places: u8) -> Result<(), Refus> {
    if !id_de_jeu_valide(jeu) || !version_de_jeux_valide(version) {
        return Err("ce jeu a un nom ou une version qui ne se lit pas");
    }
    if !(2..=MAX_PLACES_JEUX).contains(&places) {
        return Err("une partie se joue de 2 à 16");
    }
    Ok(())
}

// --- Les parties des salons ---

/// Une partie, sa salle au relais, et ceux à qui on l'a montrée : avec la
/// connexion qui portait leur voix, car celle d'après n'a rien vu.
struct Tenue {
    partie: Partie,
    salle: Arc<Salle>,
    vus: Presents,
}

/// Qui est dans un salon vocal, et par quelle connexion.
type Presents = HashMap<UserId, Option<u64>>;
type Envois = Vec<(UserId, Option<PartieJeux>)>;

impl Tenue {
    /// La partie à chaque présent — à tous, ou aux nouveaux venus seulement —
    /// et « plus de partie » à qui est sorti du salon.
    fn montrer(&mut self, presents: Presents, tous: bool, envois: &mut Envois) {
        let vue = self.partie.vue();
        for (id, par) in &presents {
            if tous || self.vus.get(id) != Some(par) {
                envois.push((*id, Some(vue.clone())));
            }
        }
        envois.extend(self.vus.keys().filter(|id| !presents.contains_key(id)).map(|id| (*id, None)));
        self.vus = presents;
    }
}

struct Registre {
    parties: BTreeMap<u64, Tenue>,
    /// Le numéro de la dernière ouverte.
    dernier: u64,
    /// Les salles finies dont les billets sont encore reconnus.
    finies: VecDeque<(Instant, Arc<Salle>)>,
}

/// Les parties du serveur, et le relais qui les porte.
pub struct Jeux {
    registre: Mutex<Registre>,
    pub relais: Relais,
}

impl Default for Jeux {
    fn default() -> Self {
        Self {
            registre: Mutex::new(Registre {
                parties: BTreeMap::new(),
                dernier: 0,
                finies: VecDeque::new(),
            }),
            relais: Relais::default(),
        }
    }
}

impl Registre {
    /// Un numéro qui n'a jamais servi, même avant un redémarrage : une vieille
    /// invitation ne doit pas mener à la partie d'un autre jour. L'heure en
    /// millisecondes, puis douze bits au hasard au cas où l'horloge aurait
    /// reculé — en tout 53 bits, qu'un nombre JavaScript tient encore.
    fn numero(&mut self, heure: u64) -> u64 {
        let voulu = (heure & ((1 << 41) - 1)) << 12 | u64::from(rand::random::<u16>() >> 4);
        self.dernier = voulu.max(self.dernier + 1);
        self.dernier
    }

    fn du_salon(&self, salon: ChannelId) -> bool {
        self.parties.values().any(|t| t.partie.salon == salon)
    }

    /// Joue-t-il, ou héberge-t-il, dans une autre partie que `sauf` ?
    fn occupe_ailleurs(&self, qui: UserId, sauf: Option<u64>) -> bool {
        self.parties
            .values()
            .any(|t| Some(t.partie.id) != sauf && (t.partie.hote == qui || t.partie.dedans.contains(&qui)))
    }

    /// Retire une partie. Sa salle est déjà finie, ou finit ici.
    fn retirer(&mut self, relais: &Relais, id: u64, now: Instant, envois: &mut Envois) {
        let Some(tenue) = self.parties.remove(&id) else { return };
        tracing::info!("jeux : la partie du salon {} est finie", tenue.partie.salon);
        tenue.salle.fermer();
        envois.extend(tenue.vus.into_keys().map(|qui| (qui, None)));
        self.finies.push_back((now, tenue.salle));
        self.oublier(relais, now);
    }

    fn oublier(&mut self, relais: &Relais, now: Instant) {
        while self
            .finies
            .front()
            .is_some_and(|(q, _)| self.finies.len() > SOUVENIRS_MAX || now.saturating_duration_since(*q) >= SOUVENIR)
        {
            if let Some((_, salle)) = self.finies.pop_front() {
                relais.oublier(&salle);
            }
        }
    }

    /// Relit la salle de la partie `id`, et dit ce qui a changé.
    fn relever(&mut self, state: &AppState, id: u64, now: Instant, envois: &mut Envois) {
        let Some(tenue) = self.parties.get_mut(&id) else { return };
        let vu = tenue.salle.apercu();
        if vu.finie || tenue.partie.abandonnee(now) {
            self.retirer(&state.jeux.relais, id, now, envois);
        } else if tenue.partie.relever(vu) {
            let presents = presents(state).remove(&tenue.partie.salon).unwrap_or_default();
            tenue.montrer(presents, true, envois);
        }
    }
}

fn presents(state: &AppState) -> HashMap<ChannelId, Presents> {
    let users = state.users.lock().unwrap();
    let mut salons: HashMap<ChannelId, Presents> = HashMap::new();
    for (id, u) in users.iter() {
        if let Some(salon) = u.voice {
            salons.entry(salon).or_default().insert(*id, u.voix_par);
        }
    }
    salons
}

/// Les « plus de partie » d'abord : qui passe d'un salon à un autre doit
/// apprendre la fin de l'ancienne avant la nouvelle, qu'elle effacerait.
fn envoyer(state: &AppState, mut envois: Envois) {
    envois.sort_by_key(|(_, partie)| partie.is_some());
    for (id, partie) in envois {
        state.send_to(id, &ServerMsg::Jeux { partie });
    }
}

/// Un geste de `user_id`, venu de sa connexion `session`. Rend ce qui ne se
/// dit qu'à cette connexion : le billet.
pub fn agir(state: &AppState, user_id: UserId, session: u64, action: ActionJeux) -> Result<Option<ServerMsg>, Refus> {
    let now = Instant::now();
    let mut registre = state.jeux.registre.lock().unwrap();
    let mut salons = presents(state);
    let salon = salons.iter().find(|(_, la)| la.contains_key(&user_id)).map(|(salon, _)| *salon);
    let mut envois = Vec::new();
    let billet = match action {
        ActionJeux::Ouvrir { jeu, version, places } => {
            let salon = salon.ok_or("rejoins un salon vocal pour ouvrir une partie")?;
            verifier(&jeu, &version, places)?;
            if registre.du_salon(salon) {
                return Err("une partie est déjà ouverte dans ton salon");
            }
            if registre.occupe_ailleurs(user_id, None) {
                return Err("tu joues déjà dans une autre partie");
            }
            if registre.parties.len() >= PARTIES_MAX {
                return Err("trop de parties sont ouvertes sur ce serveur : attends que l'une finisse");
            }
            let id = registre.numero(now_millis());
            tracing::info!("jeux : partie ouverte dans le salon {salon} ({jeu} {version}, {places} places)");
            let mut partie = Partie {
                id,
                salon,
                jeu,
                version,
                hote: user_id,
                places,
                phase: PhaseJeux::Preparation,
                dedans: Vec::new(),
                ouverte: now,
                secret: rand::random(),
                emis: HashMap::new(),
            };
            let salle = state.jeux.relais.ouvrir(id, user_id, places);
            let billet = partie.donner(user_id, session);
            state.jeux.relais.inscrire(&salle, billet.empreinte(), user_id);
            let mut tenue = Tenue { partie, salle, vus: Presents::new() };
            tenue.montrer(salons.remove(&salon).unwrap_or_default(), true, &mut envois);
            registre.parties.insert(id, tenue);
            Some((id, billet))
        }
        ActionJeux::Entrer { partie: id } => {
            // Le relais a pu changer sans que sa nouvelle soit encore là.
            registre.relever(state, id, now, &mut envois);
            envoyer(state, std::mem::take(&mut envois));
            if registre.occupe_ailleurs(user_id, Some(id)) {
                return Err("tu joues déjà dans une autre partie");
            }
            let tenue = registre.parties.get_mut(&id).ok_or("cette partie est finie")?;
            let invite = salon == Some(tenue.partie.salon);
            let billet = tenue.partie.entrer(user_id, session, invite)?;
            state.jeux.relais.inscrire(&tenue.salle, billet.empreinte(), user_id);
            Some((id, billet))
        }
        ActionJeux::Fermer { partie: id } => {
            let hote = registre.parties.get(&id).ok_or("cette partie est finie")?.partie.hote;
            if hote != user_id {
                return Err("seul l'hôte ferme sa partie");
            }
            registre.retirer(&state.jeux.relais, id, now, &mut envois);
            None
        }
        ActionJeux::Inviter { .. } => return Err("ce serveur ne sait pas encore inviter"),
        ActionJeux::Inconnu => return Err("ce serveur ne connaît pas ce geste : il est plus ancien que ton ki-chat"),
    };
    envoyer(state, envois);
    Ok(billet.map(|(partie, billet)| ServerMsg::JeuxBillet { partie, billet: billet.pour_son_porteur() }))
}

/// Qui est où a peut-être changé : appelé à chaque reconstruction des routes
/// vocales. Le nouveau venu reçoit la partie de son salon, le partant apprend
/// qu'il n'y en a plus pour lui ; la partie, elle, continue.
pub fn accorder(state: &AppState) {
    let mut registre = state.jeux.registre.lock().unwrap();
    if registre.parties.is_empty() {
        return;
    }
    let mut salons = presents(state);
    let mut envois = Vec::new();
    for tenue in registre.parties.values_mut() {
        tenue.montrer(salons.remove(&tenue.partie.salon).unwrap_or_default(), false, &mut envois);
    }
    envoyer(state, envois);
}

/// Quelqu'un est entré dans la salle de la partie `id`, ou en est sorti.
pub fn salle_a_change(state: &AppState, id: u64) {
    let mut registre = state.jeux.registre.lock().unwrap();
    let mut envois = Vec::new();
    registre.relever(state, id, Instant::now(), &mut envois);
    envoyer(state, envois);
}

/// Coupe tout de suite les jeux de `user_id` et annule ses billets : on
/// l'expulse, on le bannit, son mot de passe change. S'il hébergeait, sa
/// partie finit.
///
/// `garde` : la connexion ki-chat qu'on lui laisse, s'il a changé son mot de
/// passe lui-même. Le jeu lancé depuis elle continue.
///
/// À appeler **après** l'avoir sorti des connectés : jusque-là, il pourrait
/// redemander un billet.
pub fn couper(state: &AppState, user_id: UserId, garde: Option<u64>) {
    let now = Instant::now();
    let mut registre = state.jeux.registre.lock().unwrap();
    let mut envois = Vec::new();
    let ids: Vec<u64> = registre.parties.keys().copied().collect();
    for id in ids {
        let Some(tenue) = registre.parties.get_mut(&id) else { continue };
        if let Some(billet) = tenue.partie.annuler(user_id, garde) {
            state.jeux.relais.rayer(&tenue.salle, &billet.empreinte(), user_id);
            registre.relever(state, id, now, &mut envois);
        }
    }
    envoyer(state, envois);
}

/// L'horloge des parties : un hôte qui n'est pas venu, une salle finie à
/// oublier.
pub async fn boucle(state: Arc<AppState>) {
    let mut tic = tokio::time::interval(Duration::from_secs(1));
    tic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tic.tick().await;
        passer_le_temps(&state, Instant::now());
    }
}

fn passer_le_temps(state: &AppState, now: Instant) {
    let mut registre = state.jeux.registre.lock().unwrap();
    let mut envois = Vec::new();
    let ids: Vec<u64> = registre.parties.keys().copied().collect();
    for id in ids {
        registre.relever(state, id, now, &mut envois);
    }
    registre.oublier(&state.jeux.relais, now);
    envoyer(state, envois);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::essai::{jusqu_a, serveur, Jeu, Membre, Serveur};
    use ki_protocol::ClientMsg;

    const A: UserId = 1;
    const B: UserId = 2;
    const C: UserId = 3;

    fn partie(places: u8, now: Instant) -> Partie {
        Partie {
            id: 7,
            salon: 101,
            jeu: "essai".into(),
            version: "1.0".into(),
            hote: A,
            places,
            phase: PhaseJeux::Preparation,
            dedans: Vec::new(),
            ouverte: now,
            secret: [9; 32],
            emis: HashMap::new(),
        }
    }

    fn vu(dedans: &[UserId]) -> Apercu {
        Apercu { hote_la: dedans.contains(&A), finie: false, dedans: dedans.to_vec() }
    }

    #[test]
    fn le_billet_d_une_personne_ne_change_que_s_il_est_annule() {
        let mut p = partie(4, Instant::now());
        let premier = p.donner(B, 50).0;
        assert_eq!(p.donner(B, 50).0, premier, "redemandé, c'est le même");
        assert_ne!(p.donner(C, 50).0, premier, "chacun le sien");
        let mut autre = partie(4, Instant::now());
        autre.secret = [8; 32];
        assert_ne!(autre.donner(B, 50).0, premier, "chaque partie les siens");
        assert_eq!(p.annuler(B, None).unwrap().0, premier);
        assert!(!p.a_un_billet(B));
        assert!(p.annuler(B, None).is_none(), "déjà annulé");
        assert_ne!(p.donner(B, 50).0, premier, "l'ancien ne revient pas");
    }

    /// Changer son mot de passe garde le jeu lancé d'ici, pas celui d'une
    /// connexion qu'on ferme.
    #[test]
    fn un_billet_survit_avec_la_seule_connexion_qui_l_a_demande() {
        let mut p = partie(4, Instant::now());
        p.donner(B, 50);
        assert!(p.annuler(B, Some(50)).is_none(), "demandé d'ici seulement");
        p.donner(B, 51);
        assert!(p.annuler(B, Some(50)).is_some(), "une autre connexion l'a vu aussi");
        p.donner(B, 51);
        assert!(p.annuler(B, Some(50)).is_some(), "demandé de l'autre seulement");
        p.donner(B, 50);
        assert!(p.annuler(B, None).is_some(), "rien n'est gardé");
    }

    #[test]
    fn un_billet_ne_s_ecrit_pas_par_megarde() {
        let billet = partie(4, Instant::now()).donner(B, 50);
        let ecrit = format!("{billet:?}");
        assert_eq!(ecrit, "Billet(…)");
        assert_eq!(billet.pour_son_porteur().len(), 2 * BILLET_JEUX);
    }

    #[test]
    fn qui_entre_et_quand() {
        let mut p = partie(2, Instant::now());
        assert!(p.entrer(B, 50, true).unwrap_err().contains("se lance encore"));
        // L'hôte relance son jeu tant qu'il n'est pas venu, et pas après.
        let hote = p.entrer(A, 40, true).unwrap().0;
        assert_eq!(p.entrer(A, 40, false).unwrap().0, hote);
        assert!(p.relever(vu(&[A])));
        assert!(!p.relever(vu(&[A])), "rien de neuf");
        assert_eq!(p.phase, PhaseJeux::Ouverte);
        assert_eq!(p.entrer(A, 40, true).unwrap_err(), "ton jeu est déjà ouvert");
        // Du salon seulement, la première fois ; d'où l'on veut ensuite.
        assert!(p.entrer(B, 50, false).unwrap_err().contains("salon vocal"));
        p.entrer(B, 50, true).unwrap();
        p.entrer(B, 50, false).unwrap();
        // Pleine pour un autre, pas pour qui est dedans.
        p.relever(vu(&[A, B]));
        assert_eq!(p.entrer(C, 60, true).unwrap_err(), "cette partie est pleine");
        p.entrer(B, 50, false).unwrap();
        // Son billet annulé, il n'y revient plus sans le salon.
        p.annuler(B, None);
        assert!(p.entrer(B, 50, false).is_err());
    }

    #[test]
    fn un_hote_qui_ne_vient_pas_ne_bloque_pas_le_salon() {
        let t0 = Instant::now();
        let mut p = partie(4, t0);
        assert!(!p.abandonnee(t0 + PREPARATION - Duration::from_secs(1)));
        assert!(p.abandonnee(t0 + PREPARATION));
        p.relever(vu(&[A]));
        assert!(!p.abandonnee(t0 + PREPARATION * 10), "venu, il a tout son temps");
    }

    #[test]
    fn ce_qu_on_ouvre_se_verifie() {
        assert!(verifier("meules", "2026.12.24", 4).is_ok());
        assert!(verifier("../meules", "1", 4).is_err());
        assert!(verifier("Meules", "1", 4).is_err());
        assert!(verifier("meules", "1 0", 4).is_err());
        assert!(verifier("meules", "", 4).is_err());
        assert!(verifier("meules", "1", 1).is_err());
        assert!(verifier("meules", "1", MAX_PLACES_JEUX + 1).is_err());
    }

    #[test]
    fn un_numero_de_partie_ne_ressert_pas() {
        let jeux = Jeux::default();
        let mut registre = jeux.registre.lock().unwrap();
        let heure = 1_798_000_000_000;
        let premier = registre.numero(heure);
        let second = registre.numero(heure);
        let apres = registre.numero(heure - 5_000);
        assert!(premier < second && second < apres, "l'horloge peut reculer, pas lui");
        assert!(apres < 1 << 53);
    }

    // --- Avec un vrai serveur ---

    /// `pseudo`, connecté et dans le salon vocal 101.
    async fn au_salon(s: &Serveur, pseudo: &str) -> Membre {
        let mut membre = Membre::entrer(s.addr, pseudo).await;
        membre.dire(&ClientMsg::JoinVoice { channel: 101, password: None }).await;
        let (state, id) = (s.state.clone(), membre.id);
        jusqu_a("l'entrée au salon", || state.users.lock().unwrap().get(&id).is_some_and(|u| u.voice == Some(101)))
            .await;
        membre
    }

    async fn geste(m: &mut Membre, action: ActionJeux) {
        m.dire(&ClientMsg::Jeux { action }).await;
    }

    async fn vue(m: &mut Membre) -> Option<PartieJeux> {
        m.attendre(|msg| match msg {
            ServerMsg::Jeux { partie } => Some(partie),
            _ => None,
        })
        .await
    }

    /// Attend la vue qui répond à `choix`.
    async fn vue_ou(m: &mut Membre, choix: impl Fn(&PartieJeux) -> bool) -> PartieJeux {
        loop {
            if let Some(p) = vue(m).await.filter(&choix) {
                return p;
            }
        }
    }

    /// Son billet, ou le refus.
    async fn billet(m: &mut Membre) -> Result<Vec<u8>, String> {
        m.attendre(|msg| match msg {
            ServerMsg::JeuxBillet { billet, .. } => Some(Ok(ki_protocol::hex_decode(&billet).unwrap())),
            ServerMsg::JeuxRefus { message } => Some(Err(message)),
            _ => None,
        })
        .await
    }

    fn ouvrir(places: u8) -> ActionJeux {
        ActionJeux::Ouvrir { jeu: "essai".into(), version: "1.0".into(), places }
    }

    /// Une partie ouverte par `hote`, son jeu connecté.
    async fn heberger(s: &Serveur, hote: &mut Membre, places: u8) -> (u64, Jeu) {
        geste(hote, ouvrir(places)).await;
        let partie = vue(hote).await.unwrap();
        assert_eq!((partie.hote, partie.phase, partie.places), (hote.id, PhaseJeux::Preparation, places));
        let (jeu, numero) = Jeu::entrer(s.addr, &billet(hote).await.unwrap()).await.unwrap();
        assert_eq!(numero, 1);
        let ouverte = vue_ou(hote, |p| p.phase == PhaseJeux::Ouverte).await;
        assert_eq!(ouverte.dedans, [hote.id]);
        (partie.id, jeu)
    }

    /// Du clic « Jeux » au départ de l'hôte, par les vraies connexions.
    #[tokio::test(flavor = "multi_thread")]
    async fn une_partie_de_bout_en_bout() {
        let s = serveur("jeux-bout");
        let mut kevin = au_salon(&s, "kevin").await;
        let mut nono = au_salon(&s, "nono").await;
        geste(&mut nono, ActionJeux::Entrer { partie: 12 }).await;
        assert_eq!(billet(&mut nono).await.unwrap_err(), "cette partie est finie");

        let (id, mut hote) = heberger(&s, &mut kevin, 4).await;
        geste(&mut nono, ouvrir(4)).await;
        assert!(billet(&mut nono).await.unwrap_err().contains("déjà ouverte"));
        geste(&mut nono, ActionJeux::Fermer { partie: id }).await;
        assert!(billet(&mut nono).await.unwrap_err().contains("seul l'hôte"));
        geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
        let sien = billet(&mut nono).await.unwrap();
        let (mut invite, numero) = Jeu::entrer(s.addr, &sien).await.unwrap();
        assert_eq!(vue_ou(&mut nono, |p| p.dedans.len() == 2).await.dedans, [kevin.id, nono.id]);
        assert_eq!(hote.trame().await, Some((0x11, numero.to_be_bytes().to_vec())));
        invite.paquet(1, b"salut").await;
        assert_eq!(hote.paquet_recu().await, (numero, b"salut".to_vec()));

        // Qui sort du salon ne voit plus la partie, mais son jeu continue —
        // et il peut y revenir.
        nono.dire(&ClientMsg::LeaveVoice).await;
        assert_eq!(vue(&mut nono).await, None);
        hote.paquet(0, b"toujours la ?").await;
        assert_eq!(invite.paquet_recu().await, (1, b"toujours la ?".to_vec()));
        geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
        assert_eq!(billet(&mut nono).await.unwrap(), sien);
        // Qui n'y est jamais entré, non.
        let mut lea = Membre::entrer(s.addr, "lea").await;
        geste(&mut lea, ActionJeux::Entrer { partie: id }).await;
        assert!(billet(&mut lea).await.unwrap_err().contains("salon vocal"));
        lea.dire(&ClientMsg::JoinVoice { channel: 101, password: None }).await;
        assert_eq!(vue(&mut lea).await.unwrap().id, id, "l'arrivant reçoit la partie");

        // Le jeu de l'hôte se ferme : tout finit, et le salon est libre.
        hote.partir().await;
        assert_eq!(invite.fermeture().await, 4);
        assert_eq!(vue(&mut lea).await, None);
        geste(&mut lea, ouvrir(2)).await;
        assert_ne!(vue(&mut lea).await.unwrap().id, id);
    }

    /// L'expulsion coupe le jeu sur-le-champ, et son billet ne vaut plus rien.
    #[tokio::test(flavor = "multi_thread")]
    async fn une_expulsion_coupe_le_jeu() {
        let s = serveur("jeux-expulse");
        let mut kevin = au_salon(&s, "kevin").await;
        let mut nono = au_salon(&s, "nono").await;
        let (id, mut hote) = heberger(&s, &mut kevin, 4).await;
        geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
        let sien = billet(&mut nono).await.unwrap();
        let (mut invite, numero) = Jeu::entrer(s.addr, &sien).await.unwrap();
        assert_eq!(hote.trame().await.unwrap().0, 0x11);

        kevin.dire(&ClientMsg::Kick { user_id: nono.id, reason: "essai".into() }).await;
        assert_eq!(invite.fermeture().await, 1);
        let [a, b] = numero.to_be_bytes();
        assert_eq!(hote.trame().await, Some((0x12, vec![a, b, 1])));
        assert_eq!(Jeu::entrer(s.addr, &sien).await.unwrap_err(), 1, "son billet ne vaut plus rien");
        assert_eq!(vue_ou(&mut kevin, |p| p.dedans.len() == 1).await.dedans, [kevin.id]);
    }

    /// Banni alors que son ki-chat est fermé mais que son jeu tourne encore.
    #[tokio::test(flavor = "multi_thread")]
    async fn un_bannissement_coupe_aussi_un_jeu_reste_seul() {
        let s = serveur("jeux-banni");
        let mut kevin = au_salon(&s, "kevin").await;
        let mut nono = au_salon(&s, "nono").await;
        let (id, _hote) = heberger(&s, &mut kevin, 4).await;
        geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
        let (mut invite, _) = Jeu::entrer(s.addr, &billet(&mut nono).await.unwrap()).await.unwrap();
        nono.conn.close(0u32.into(), b"");
        let (state, parti) = (s.state.clone(), nono.id);
        jusqu_a("son départ", || !state.users.lock().unwrap().contains_key(&parti)).await;
        kevin
            .dire(&ClientMsg::AdminBan { username: "nono".into(), reason: String::new(), duration_secs: 0 })
            .await;
        assert_eq!(invite.fermeture().await, 1);
    }

    /// Un hôte écarté emporte sa partie, connecté ou pas encore.
    #[tokio::test(flavor = "multi_thread")]
    async fn un_hote_ecarte_ferme_sa_partie() {
        let s = serveur("jeux-hote");
        let mut kevin = au_salon(&s, "kevin").await;
        let mut nono = au_salon(&s, "nono").await;
        geste(&mut nono, ouvrir(4)).await;
        let partie = vue(&mut kevin).await.unwrap();
        assert_eq!(partie.hote, nono.id);
        couper(&s.state, nono.id, None);
        assert_eq!(vue(&mut kevin).await, None);
        assert_eq!(Jeu::entrer(s.addr, &billet(&mut nono).await.unwrap()).await.unwrap_err(), 1);
    }

    /// Le jeu de l'hôte ne vient jamais : la partie s'efface d'elle-même.
    #[tokio::test(flavor = "multi_thread")]
    async fn la_preparation_a_une_fin() {
        let s = serveur("jeux-attente");
        let mut kevin = au_salon(&s, "kevin").await;
        geste(&mut kevin, ouvrir(4)).await;
        assert!(vue(&mut kevin).await.is_some());
        let sien = billet(&mut kevin).await.unwrap();
        passer_le_temps(&s.state, Instant::now());
        assert_eq!(s.state.jeux.registre.lock().unwrap().parties.len(), 1);
        passer_le_temps(&s.state, Instant::now() + PREPARATION);
        assert_eq!(vue(&mut kevin).await, None);
        assert_eq!(Jeu::entrer(s.addr, &sien).await.unwrap_err(), 4, "la partie est finie");
        passer_le_temps(&s.state, Instant::now() + PREPARATION + SOUVENIR);
        assert_eq!(Jeu::entrer(s.addr, &sien).await.unwrap_err(), 1, "et puis oubliée");
    }
}
