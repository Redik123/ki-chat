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
//! jeu. Ce qui le coupe : l'hôte ferme, ou quelqu'un qui peut expulser ; son
//! jeu s'arrête, ou reste seul trop longtemps ; et, pour chacun, tout ce qui
//! le met à la porte du serveur ([`couper`]).
//!
//! Qui joue peut aussi inviter plus large que le salon : une **fiche**, un
//! message ordinaire dans un salon textuel, ouvre la partie à tous ceux qui
//! voient ce salon-là. Le message effacé, l'invitation tombe. Qui a le droit
//! d'entrer se décide à un seul endroit, [`Tenue::ouverte_a`].
//!
//! Les règles d'une partie ([`Partie`]) ne connaissent ni le réseau ni
//! l'horloge : l'instant leur est passé. La seconde moitié du fichier les
//! relie aux salons, aux connectés et au relais.
//!
//! **Les billets.** Celui de quelqu'un ne se garde nulle part : il se
//! recalcule du secret de la partie, tiré au hasard à l'ouverture. C'est ce
//! qui permet de rendre toujours le même — le jeu reconnaît à lui la
//! personne qui revient — sans que le relais en ait plus que l'empreinte.
//! L'annuler, c'est passer au tirage suivant. Qui ne voit plus ni le salon de
//! la partie ni une fiche perd l'usage du sien, et le retrouve avec eux.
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
    hex_encode, id_de_jeu_valide, version_de_jeux_valide, ActionJeux, CartePartie, ChannelId, ChatRecord, MsgRef,
    PartieJeux, PhaseJeux, ServerMsg, UserId, BILLET_JEUX, MAX_NOM_JEU, MAX_PLACES_JEUX,
};
use sha2::{Digest, Sha256};

use crate::salle::{empreinte_de, Apercu, Empreinte, Relais, Salle};
use crate::state::{now_millis, AppState, Outbox};

/// Pourquoi un geste est refusé, tel que le client le montre.
pub type Refus = &'static str;

/// Les parties tenues en même temps. Le relais a son propre plafond de débit,
/// partagé entre elles : au-delà, chacune en aurait trop peu.
const PARTIES_MAX: usize = 8;
/// Le temps laissé au jeu de l'hôte pour se lancer et se connecter. Large :
/// un premier lancement passe par l'antivirus.
const PREPARATION: Duration = Duration::from_secs(180);
/// Le temps après lequel une partie finit d'elle-même, quand il n'y reste que
/// le jeu de son hôte et que l'hôte n'est plus dans ki-chat. Rien d'autre ne
/// la finirait, et elle garde un salon.
const DELAISSEE: Duration = Duration::from_secs(30 * 60);
/// Entre deux parties ouvertes par la même personne, ou dans le même salon :
/// chacune s'annonce à tout le salon. Un jeu qui a raté son lancement se
/// relance dans la partie qu'il a déjà.
const ENTRE_OUVERTURES: Duration = Duration::from_secs(30);
/// Une partie finie, ses billets répondent encore « l'hôte est parti »
/// pendant ce temps — et pas plus de ce nombre à la fois.
const SOUVENIR: Duration = Duration::from_secs(300);
const SOUVENIRS_MAX: usize = 32;
/// Entre deux fiches de la même partie dans le même salon textuel.
const ENTRE_FICHES: Duration = Duration::from_secs(60);
/// Les fiches vivantes d'une partie. La minute d'attente vaut par salon : il
/// en faudrait beaucoup, et longtemps, pour y arriver sans le vouloir.
const FICHES_MAX: usize = 32;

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
    /// Depuis quand il n'y a plus que le jeu d'un hôte absent de ki-chat.
    delaissee_depuis: Option<Instant>,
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
        let emis = self.emis.get_mut(&qui)?;
        if garde.is_some() && emis.demande_par == garde {
            return None;
        }
        let tirage = emis.tirage;
        // Même suspendu, il ne doit pas revenir.
        emis.tirage += 1;
        std::mem::replace(&mut emis.valable, false).then(|| self.billet(qui, tirage))
    }

    /// Le billet de `qui` ne vaut plus, jusqu'à ce qu'il ait de nouveau le
    /// droit d'en demander un. Ce sera le même : personne d'autre ne l'a vu,
    /// et l'hôte lui rendra sa place.
    fn suspendre(&mut self, qui: UserId) -> Option<Billet> {
        let emis = self.emis.get_mut(&qui).filter(|e| e.valable)?;
        emis.valable = false;
        let tirage = emis.tirage;
        Some(self.billet(qui, tirage))
    }

    /// Demander à entrer. `invite` : il est du salon de la partie, ou une
    /// fiche l'y invite. Qui a déjà son billet peut revenir d'où il veut,
    /// tant qu'on ne le lui a pas repris ([`Registre::reprendre`]).
    fn entrer(&mut self, qui: UserId, session: u64, invite: bool) -> Result<Billet, Refus> {
        if !invite && !self.a_un_billet(qui) {
            return Err("rejoins le salon vocal de la partie pour y entrer, ou fais-toi inviter");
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

    /// N'y a-t-il plus, depuis trop longtemps, que le jeu d'un hôte absent de
    /// ki-chat ? Un invité, ou son retour, et le compte repart de zéro.
    fn delaissee(&mut self, hote_connecte: bool, now: Instant) -> bool {
        if hote_connecte || self.dedans.iter().any(|q| *q != self.hote) {
            self.delaissee_depuis = None;
            return false;
        }
        now.saturating_duration_since(*self.delaissee_depuis.get_or_insert(now)) >= DELAISSEE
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
    /// Les messages qui invitent à cette partie, et leur salon textuel.
    fiches: Vec<(ChannelId, MsgRef)>,
    /// Quand la dernière a été postée dans chaque salon, effacée ou non.
    postees: HashMap<ChannelId, Instant>,
}

/// Qui est dans un salon vocal, et par quelle connexion.
type Presents = HashMap<UserId, Option<u64>>;
type Envois = Vec<(UserId, Option<PartieJeux>)>;

/// Les salons que quelqu'un voit. Chacun ne se demande qu'une fois : vingt
/// fiches dans le même ne coûtent pas vingt réponses.
struct Regard<'a> {
    state: &'a AppState,
    qui: UserId,
    vus: HashMap<ChannelId, bool>,
}

impl<'a> Regard<'a> {
    fn de(state: &'a AppState, qui: UserId) -> Self {
        Self { state, qui, vus: HashMap::new() }
    }

    fn voit(&mut self, salon: ChannelId) -> bool {
        *self.vus.entry(salon).or_insert_with(|| self.state.compte_voit(self.qui, salon))
    }
}

impl Tenue {
    /// Une fiche l'invite-t-elle, dans un salon textuel qu'il voit ?
    fn invite(&self, lui: &mut Regard) -> bool {
        self.fiches.iter().any(|(salon, _)| lui.voit(*salon))
    }

    /// A-t-il le droit d'y entrer ? Du salon vocal où il est (`salon`), ou
    /// par une fiche.
    fn ouverte_a(&self, lui: &mut Regard, salon: Option<ChannelId>) -> bool {
        salon == Some(self.partie.salon) || self.invite(lui)
    }

    /// Et celui d'y revenir, avec le billet qu'il a déjà ? Il n'a pas à être
    /// dans le salon vocal, seulement à le voir.
    fn revient(&self, lui: &mut Regard) -> bool {
        lui.voit(self.partie.salon) || self.invite(lui)
    }

    /// La partie telle qu'une fiche la montre : sans dire où elle se joue à
    /// qui ne voit pas ce salon vocal.
    fn vue_d_une_fiche(&self, lui: &mut Regard) -> PartieJeux {
        let vue = self.partie.vue();
        PartieJeux { salon: vue.salon.filter(|s| lui.voit(*s)), ..vue }
    }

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
    /// Qui a ouvert une partie, où et quand : les plus récentes seulement.
    ouvertures: Vec<(UserId, ChannelId, Instant)>,
    /// Les salles finies dont les billets sont encore reconnus.
    finies: VecDeque<(Instant, Arc<Salle>)>,
    /// La dernière liste d'invitations dite à chaque connecté, une fois
    /// accueilli ([`accueillir`]). Ce qui la change est partout (une partie,
    /// une fiche, un rôle, les droits d'un salon) : on la recalcule, et on ne
    /// dit que ce qui diffère.
    dites: HashMap<UserId, Vec<PartieJeux>>,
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
                ouvertures: Vec::new(),
                finies: VecDeque::new(),
                dites: HashMap::new(),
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

    /// Une partie vient-elle déjà de s'ouvrir, par lui ou dans ce salon ?
    fn trop_tot(&mut self, qui: UserId, salon: ChannelId, now: Instant) -> Option<Refus> {
        self.ouvertures.retain(|(_, _, quand)| now.saturating_duration_since(*quand) < ENTRE_OUVERTURES);
        self.ouvertures.iter().find_map(|(par, ou, _)| {
            if *par == qui {
                Some("tu viens d'ouvrir une partie : attends une demi-minute")
            } else if *ou == salon {
                Some("une partie vient de s'ouvrir dans ton salon : attends une demi-minute")
            } else {
                None
            }
        })
    }

    /// Reprend leur billet à ceux qui ne voient plus ni le salon de la partie,
    /// ni une fiche qui y invite. Qui est en jeu y reste : il ne perd le sien
    /// qu'en sortant.
    fn reprendre(&mut self, state: &AppState) {
        let mut regards = HashMap::new();
        for tenue in self.parties.values_mut() {
            let dedans = tenue.salle.apercu().dedans;
            let porteurs = tenue.partie.emis.iter().filter(|(_, e)| e.valable).map(|(qui, _)| *qui);
            let dehors: Vec<UserId> =
                porteurs.filter(|qui| *qui != tenue.partie.hote && !dedans.contains(qui)).collect();
            for qui in dehors {
                if tenue.revient(regards.entry(qui).or_insert_with(|| Regard::de(state, qui))) {
                    continue;
                }
                if let Some(billet) = tenue.partie.suspendre(qui) {
                    state.jeux.relais.retirer(&tenue.salle, &billet.empreinte());
                }
            }
        }
    }

    /// Joue-t-il, ou héberge-t-il, dans une autre partie que `sauf` ?
    fn occupe_ailleurs(&self, qui: UserId, sauf: Option<u64>) -> bool {
        self.parties
            .values()
            .any(|t| Some(t.partie.id) != sauf && (t.partie.hote == qui || t.partie.dedans.contains(&qui)))
    }

    /// Les parties où une fiche invite `qui`.
    fn invitations(&self, state: &AppState, qui: UserId) -> Vec<PartieJeux> {
        let mut lui = Regard::de(state, qui);
        let mut vues = Vec::new();
        for tenue in self.parties.values() {
            if tenue.invite(&mut lui) {
                vues.push(tenue.vue_d_une_fiche(&mut lui));
            }
        }
        vues
    }

    /// À chaque connecté, ses invitations si elles ont changé.
    fn inviter(&mut self, state: &AppState) {
        {
            let users = state.users.lock().unwrap();
            self.dites.retain(|qui, _| users.contains_key(qui));
        }
        if self.dites.values().all(Vec::is_empty) && self.parties.values().all(|t| t.fiches.is_empty()) {
            return;
        }
        let mut dites = std::mem::take(&mut self.dites);
        for (qui, avant) in &mut dites {
            let parties = self.invitations(state, *qui);
            if parties != *avant {
                *avant = parties.clone();
                state.send_to(*qui, &ServerMsg::JeuxInvitations { parties });
            }
        }
        self.dites = dites;
    }

    /// Dit tout ce qui vient de changer. Les « plus de partie » d'abord : qui
    /// passe d'un salon à un autre doit apprendre la fin de l'ancienne avant
    /// la nouvelle, qu'elle effacerait.
    fn dire(&mut self, state: &AppState, mut envois: Envois) {
        envois.sort_by_key(|(_, partie)| partie.is_some());
        for (id, partie) in envois {
            state.send_to(id, &ServerMsg::Jeux { partie });
        }
        self.inviter(state);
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
            if let Some(refus) = registre.trop_tot(user_id, salon, now) {
                return Err(refus);
            }
            registre.ouvertures.push((user_id, salon, now));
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
                delaissee_depuis: None,
                secret: rand::random(),
                emis: HashMap::new(),
            };
            let salle = state.jeux.relais.ouvrir(id, user_id, places);
            let billet = partie.donner(user_id, session);
            state.jeux.relais.inscrire(&salle, billet.empreinte(), user_id);
            let mut tenue =
                Tenue { partie, salle, vus: Presents::new(), fiches: Vec::new(), postees: HashMap::new() };
            tenue.montrer(salons.remove(&salon).unwrap_or_default(), true, &mut envois);
            registre.parties.insert(id, tenue);
            Some((id, billet))
        }
        ActionJeux::Entrer { partie: id } => {
            // Le relais a pu changer sans que sa nouvelle soit encore là.
            registre.relever(state, id, now, &mut envois);
            registre.dire(state, std::mem::take(&mut envois));
            registre.reprendre(state);
            if registre.occupe_ailleurs(user_id, Some(id)) {
                return Err("tu joues déjà dans une autre partie");
            }
            let tenue = registre.parties.get_mut(&id).ok_or("cette partie est finie")?;
            let invite = tenue.ouverte_a(&mut Regard::de(state, user_id), salon);
            let billet = tenue.partie.entrer(user_id, session, invite)?;
            state.jeux.relais.inscrire(&tenue.salle, billet.empreinte(), user_id);
            Some((id, billet))
        }
        ActionJeux::Fermer { partie: id } => {
            let hote = registre.parties.get(&id).ok_or("cette partie est finie")?.partie.hote;
            if hote != user_id {
                if !state.holds(user_id, ki_protocol::perm::KICK) {
                    return Err("seul l'hôte ferme sa partie");
                }
                tracing::info!("jeux : partie fermée par l'utilisateur {user_id}, qui peut expulser");
            }
            registre.retirer(&state.jeux.relais, id, now, &mut envois);
            None
        }
        ActionJeux::Inviter { partie: id, salon, nom } => {
            registre.relever(state, id, now, &mut envois);
            registre.dire(state, std::mem::take(&mut envois));
            poster(state, &mut registre, user_id, id, salon, &nom, now)?;
            None
        }
        ActionJeux::Inconnu => return Err("ce serveur ne connaît pas ce geste : il est plus ancien que ton ki-chat"),
    };
    registre.dire(state, envois);
    Ok(billet.map(|(partie, billet)| ServerMsg::JeuxBillet { partie, billet: billet.pour_son_porteur() }))
}

/// Poste une fiche : un message comme un autre, aux mêmes conditions, dont le
/// serveur écrit le texte — celui que lisent un ancien client, un téléphone et
/// un invité web.
fn poster(
    state: &AppState,
    registre: &mut Registre,
    user_id: UserId,
    id: u64,
    salon: ChannelId,
    nom: &str,
    now: Instant,
) -> Result<(), Refus> {
    let tenue = registre.parties.get_mut(&id).ok_or("cette partie est finie")?;
    if tenue.partie.hote != user_id && !tenue.partie.dedans.contains(&user_id) {
        return Err("entre dans la partie avant d'y inviter");
    }
    if !state.holds(user_id, ki_protocol::perm::SEND_MESSAGE) {
        return Err("tu n'as pas le droit d'écrire ici");
    }
    if !state.channel_is(salon, ki_protocol::ChannelKind::Text) || !state.can_view(user_id, salon) {
        return Err("salon textuel inconnu");
    }
    // Sur une ligne, et refusé plutôt que coupé s'il est trop long.
    let nom = ki_protocol::safe_display(nom, 2 * MAX_NOM_JEU);
    let nom = nom.split_whitespace().collect::<Vec<_>>().join(" ");
    if nom.chars().any(ki_protocol::caractere_de_nom_refuse) {
        return Err("le nom de ce jeu contient des caractères invisibles");
    }
    if nom.is_empty() || nom.chars().count() > MAX_NOM_JEU {
        return Err("ce jeu a un nom vide ou trop long");
    }
    let texte = format!("Viens jouer à {nom} avec moi ! La partie se rejoint dans ki-chat, sur PC.");
    let text = ki_protocol::clean_chat(&texte).map_err(|_| "ce jeu a un nom vide ou trop long")?;
    if tenue.postees.get(&salon).is_some_and(|q| now.saturating_duration_since(*q) < ENTRE_FICHES) {
        return Err("une fiche vient d'être postée dans ce salon : attends une minute");
    }
    if tenue.fiches.len() >= FICHES_MAX {
        return Err("cette partie a déjà beaucoup de fiches");
    }
    let username = {
        let mut users = state.users.lock().unwrap();
        let auteur = users.get_mut(&user_id).ok_or("tu n'es plus connecté")?;
        if !auteur.chat_budget.take() {
            return Err("tu écris trop vite");
        }
        auteur.username.clone()
    };
    let rec = ChatRecord {
        user_id,
        username,
        text,
        ts: state.history.unique_ts(salon, now_millis()),
        partie: Some(CartePartie { id, jeu: tenue.partie.jeu.clone(), nom }),
        ..Default::default()
    };
    tenue.postees.insert(salon, now);
    tenue.fiches.push((salon, MsgRef { user_id, ts: rec.ts }));
    // L'invitation avant son message : une fiche dont on ne connaît pas la
    // partie se montre comme finie.
    registre.inviter(state);
    state.history.append(salon, &rec);
    state.diffuser_message(salon, &rec);
    Ok(())
}

/// Ce message n'est plus : s'il invitait à une partie, il n'y invite plus.
pub fn message_efface(state: &AppState, salon: ChannelId, message: MsgRef) {
    let mut registre = state.jeux.registre.lock().unwrap();
    let mut retire = false;
    for tenue in registre.parties.values_mut() {
        let avant = tenue.fiches.len();
        tenue.fiches.retain(|f| *f != (salon, message));
        retire |= tenue.fiches.len() != avant;
    }
    if retire {
        registre.inviter(state);
    }
}

/// Quelqu'un arrive, par cette connexion : ses invitations, même s'il n'en a
/// pas — il a pu en garder d'avant une coupure.
pub fn accueillir(state: &AppState, user_id: UserId, tx: &Outbox) {
    let mut registre = state.jeux.registre.lock().unwrap();
    let parties = registre.invitations(state, user_id);
    registre.dites.insert(user_id, parties.clone());
    let _ = tx.send(ServerMsg::JeuxInvitations { parties });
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
    registre.dire(state, envois);
}

/// Quelqu'un est entré dans la salle de la partie `id`, ou en est sorti.
pub fn salle_a_change(state: &AppState, id: u64) {
    let mut registre = state.jeux.registre.lock().unwrap();
    let mut envois = Vec::new();
    registre.relever(state, id, Instant::now(), &mut envois);
    registre.dire(state, envois);
}

/// A-t-il un jeu ouvert, ou une partie à lui ? Son ki-chat, lui, est
/// peut-être fermé.
pub fn joue(state: &AppState, user_id: UserId) -> bool {
    let registre = state.jeux.registre.lock().unwrap();
    registre.parties.values().any(|t| t.partie.hote == user_id || t.salle.apercu().dedans.contains(&user_id))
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
    registre.dire(state, envois);
}

/// Le serveur s'arrête : chaque hôte apprend que sa partie continue sans
/// nous, chaque invité qu'elle est finie. Sans cela, leurs jeux
/// l'attendraient six secondes, puis croiraient à une panne.
pub fn tout_fermer(state: &AppState) {
    let now = Instant::now();
    let mut registre = state.jeux.registre.lock().unwrap();
    let mut envois = Vec::new();
    let ids: Vec<u64> = registre.parties.keys().copied().collect();
    for id in ids {
        registre.retirer(&state.jeux.relais, id, now, &mut envois);
    }
    registre.dire(state, envois);
}

/// L'horloge des parties : un hôte qui n'est pas venu, ou qui a laissé son jeu
/// ouvert, une salle finie à oublier — et les invitations et les billets de
/// qui voit un salon depuis peu, ou ne le voit plus.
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
        let Some(tenue) = registre.parties.get_mut(&id) else { continue };
        let hote_connecte = state.users.lock().unwrap().contains_key(&tenue.partie.hote);
        if tenue.partie.delaissee(hote_connecte, now) {
            registre.retirer(&state.jeux.relais, id, now, &mut envois);
        }
    }
    registre.reprendre(state);
    registre.oublier(&state.jeux.relais, now);
    registre.dire(state, envois);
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
            delaissee_depuis: None,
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

    /// Repris, il revient tel quel : l'hôte y reconnaît la même personne.
    /// Annulé entre-temps, non.
    #[test]
    fn un_billet_repris_se_rend_tel_quel() {
        let mut p = partie(4, Instant::now());
        let premier = p.donner(B, 50).0;
        assert_eq!(p.suspendre(B).unwrap().0, premier);
        assert!(!p.a_un_billet(B) && p.suspendre(B).is_none());
        assert_eq!(p.donner(B, 50).0, premier);
        p.suspendre(B);
        assert!(p.annuler(B, None).is_none(), "le relais ne le connaît déjà plus");
        assert_ne!(p.donner(B, 50).0, premier);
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

    /// Un jeu laissé ouvert ne garde pas un salon pour toujours. Une partie à
    /// plusieurs, si : son hôte peut fermer son ki-chat.
    #[test]
    fn une_partie_delaissee_a_une_fin() {
        let t0 = Instant::now();
        let mut p = partie(4, t0);
        p.relever(vu(&[A]));
        assert!(!p.delaissee(false, t0));
        assert!(!p.delaissee(false, t0 + DELAISSEE - Duration::from_secs(1)));
        // Un invité : le compte repart de zéro à son départ.
        p.relever(vu(&[A, B]));
        assert!(!p.delaissee(false, t0 + DELAISSEE * 5));
        p.relever(vu(&[A]));
        let t1 = t0 + DELAISSEE * 5;
        assert!(!p.delaissee(false, t1));
        assert!(p.delaissee(false, t1 + DELAISSEE));
        // L'hôte revenu dans ki-chat : pareil.
        assert!(!p.delaissee(true, t1 + DELAISSEE));
        assert!(!p.delaissee(false, t1 + DELAISSEE));
    }

    #[test]
    fn on_n_ouvre_pas_des_parties_en_boucle() {
        let jeux = Jeux::default();
        let mut registre = jeux.registre.lock().unwrap();
        let t0 = Instant::now();
        assert_eq!(registre.trop_tot(A, 101, t0), None);
        registre.ouvertures.push((A, 101, t0));
        assert!(registre.trop_tot(A, 102, t0).unwrap().contains("tu viens d'ouvrir"));
        assert!(registre.trop_tot(B, 101, t0).unwrap().contains("dans ton salon"));
        assert_eq!(registre.trop_tot(B, 102, t0), None, "ni lui, ni là");
        assert_eq!(registre.trop_tot(A, 101, t0 + ENTRE_OUVERTURES), None);
        assert!(registre.ouvertures.is_empty(), "rien ne s'accumule");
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

    /// Comme si la dernière partie s'était ouverte il y a longtemps.
    fn le_temps_a_passe(s: &Serveur) {
        s.state.jeux.registre.lock().unwrap().ouvertures.clear();
    }

    /// Le droit d'expulser, et un rang au-dessus des simples membres, donnés à
    /// quelqu'un de connecté.
    fn donner_kick(s: &Serveur, a: UserId) {
        let mut users = s.state.users.lock().unwrap();
        let u = users.get_mut(&a).unwrap();
        u.perms |= ki_protocol::perm::KICK;
        u.rank = 1;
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
        assert!(billet(&mut lea).await.unwrap_err().contains("vient de s'ouvrir"));
        le_temps_a_passe(&s);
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
        assert_eq!(invite.fermeture().await, 5);
        let [a, b] = numero.to_be_bytes();
        assert_eq!(hote.trame().await, Some((0x12, vec![a, b, 5])));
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
        assert_eq!(invite.fermeture().await, 5);
    }

    /// Fermée depuis ki-chat, ou parce que le serveur s'arrête : le jeu de
    /// l'hôte continue seul, celui des invités a perdu son hôte. Et avant que
    /// l'hôte soit là, personne ne reçoit de billet pour rien.
    #[tokio::test(flavor = "multi_thread")]
    async fn fermer_d_ici_ne_reproche_rien_a_l_hote() {
        let s = serveur("jeux-fermer");
        let mut kevin = au_salon(&s, "kevin").await;
        let mut nono = au_salon(&s, "nono").await;
        for arret in [false, true] {
            le_temps_a_passe(&s);
            geste(&mut kevin, ouvrir(4)).await;
            let id = vue_ou(&mut nono, |p| p.phase == PhaseJeux::Preparation).await.id;
            geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
            assert!(billet(&mut nono).await.unwrap_err().contains("se lance encore"));
            let (mut hote, _) = Jeu::entrer(s.addr, &billet(&mut kevin).await.unwrap()).await.unwrap();
            vue_ou(&mut nono, |p| p.phase == PhaseJeux::Ouverte).await;
            geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
            let (mut invite, _) = Jeu::entrer(s.addr, &billet(&mut nono).await.unwrap()).await.unwrap();
            assert_eq!(hote.trame().await.unwrap().0, 0x11);
            if arret {
                tout_fermer(&s.state);
            } else {
                geste(&mut kevin, ActionJeux::Fermer { partie: id }).await;
            }
            assert_eq!(hote.fermeture().await, 0);
            assert_eq!(invite.fermeture().await, 4);
            while vue(&mut nono).await.is_some() {}
        }
    }

    /// Expulsé alors que son ki-chat est fermé mais que son jeu tourne : le
    /// jeu tombe, et il ne revient pas tout de suite. Le rang compte comme
    /// s'il était là ; et sans jeu ouvert, il n'y a personne à expulser.
    #[tokio::test(flavor = "multi_thread")]
    async fn une_expulsion_atteint_un_jeu_reste_seul() {
        let s = serveur("jeux-expulse-seul");
        let erreur = |msg| match msg {
            ServerMsg::Error { message } => Some(message),
            _ => None,
        };
        let expulser = |user_id| ClientMsg::Kick { user_id, reason: "essai".into() };
        let deconnecter = async |m: &Membre| {
            m.conn.close(0u32.into(), b"");
            jusqu_a("son départ", || !s.state.users.lock().unwrap().contains_key(&m.id)).await;
        };
        let mut kevin = au_salon(&s, "kevin").await;
        let mut nono = au_salon(&s, "nono").await;
        let (id, hote) = heberger(&s, &mut kevin, 4).await;
        geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
        let (mut invite, _) = Jeu::entrer(s.addr, &billet(&mut nono).await.unwrap()).await.unwrap();
        // Kevin, le propriétaire, n'est plus là : il reste au-dessus.
        donner_kick(&s, nono.id);
        deconnecter(&kevin).await;
        nono.dire(&expulser(kevin.id)).await;
        assert!(nono.attendre(erreur).await.contains("rang"));
        assert!(hote.conn.close_reason().is_none() && s.state.expulsion_en_cours(kevin.id).is_none());

        let mut kevin = Membre::entrer(s.addr, "kevin").await;
        deconnecter(&nono).await;
        kevin.dire(&expulser(nono.id)).await;
        assert_eq!(invite.fermeture().await, 5);
        assert!(s.state.expulsion_en_cours(nono.id).is_some());
        kevin.dire(&expulser(nono.id)).await;
        assert!(kevin.attendre(erreur).await.contains("introuvable"), "plus rien à couper");
    }

    /// Qui peut expulser peut fermer la partie d'un autre.
    #[tokio::test(flavor = "multi_thread")]
    async fn qui_peut_expulser_ferme_une_partie() {
        let s = serveur("jeux-fermer-kick");
        let mut kevin = au_salon(&s, "kevin").await;
        let mut nono = au_salon(&s, "nono").await;
        let (id, mut hote) = heberger(&s, &mut kevin, 4).await;
        geste(&mut nono, ActionJeux::Fermer { partie: id }).await;
        assert!(billet(&mut nono).await.unwrap_err().contains("seul l'hôte"));
        donner_kick(&s, nono.id);
        geste(&mut nono, ActionJeux::Fermer { partie: id }).await;
        assert_eq!(hote.fermeture().await, 0);
        while vue(&mut nono).await.is_some() {}
    }

    /// Le jeu d'un hôte parti de ki-chat, seul dans sa partie : l'horloge finit
    /// par la fermer, et libère le salon.
    #[tokio::test(flavor = "multi_thread")]
    async fn un_jeu_oublie_libere_son_salon() {
        let s = serveur("jeux-oublie");
        let mut kevin = au_salon(&s, "kevin").await;
        let (_, mut hote) = heberger(&s, &mut kevin, 4).await;
        let t0 = Instant::now();
        passer_le_temps(&s.state, t0);
        passer_le_temps(&s.state, t0 + DELAISSEE);
        assert_eq!(s.state.jeux.registre.lock().unwrap().parties.len(), 1, "il est encore là");
        kevin.conn.close(0u32.into(), b"");
        jusqu_a("son départ", || s.state.users.lock().unwrap().is_empty()).await;
        passer_le_temps(&s.state, t0 + DELAISSEE);
        assert!(hote.conn.close_reason().is_none());
        passer_le_temps(&s.state, t0 + DELAISSEE * 2);
        assert_eq!(hote.fermeture().await, 0);
        assert!(s.state.jeux.registre.lock().unwrap().parties.is_empty());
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

    async fn invitations(m: &mut Membre) -> Vec<PartieJeux> {
        m.attendre(|msg| match msg {
            ServerMsg::JeuxInvitations { parties } => Some(parties),
            _ => None,
        })
        .await
    }

    fn inviter(partie: u64, nom: &str) -> ActionJeux {
        ActionJeux::Inviter { partie, salon: 1, nom: nom.into() }
    }

    /// La fiche ouvre la partie à qui voit le salon textuel, sans le vocal ;
    /// effacée, elle ne l'ouvre plus.
    #[tokio::test(flavor = "multi_thread")]
    async fn une_fiche_invite_qui_la_voit() {
        let s = serveur("jeux-fiche");
        let mut kevin = au_salon(&s, "kevin").await;
        let mut nono = Membre::entrer(s.addr, "nono").await;
        assert!(invitations(&mut nono).await.is_empty(), "dit à la connexion, même vide");
        for m in [&mut kevin, &mut nono] {
            m.dire(&ClientMsg::Join { channel: 1 }).await;
        }
        let (id, _hote) = heberger(&s, &mut kevin, 4).await;
        geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
        assert!(billet(&mut nono).await.unwrap_err().contains("salon vocal"));
        geste(&mut nono, inviter(id, "Essai")).await;
        assert!(billet(&mut nono).await.unwrap_err().contains("entre dans la partie"));
        geste(&mut kevin, inviter(id, &"x".repeat(MAX_NOM_JEU + 1))).await;
        assert!(billet(&mut kevin).await.unwrap_err().contains("trop long"));
        for nom in ["\u{3164}\u{3164}", "Es\u{200b}sai", "\u{2800}"] {
            geste(&mut kevin, inviter(id, nom)).await;
            assert!(billet(&mut kevin).await.is_err(), "{nom:?}");
        }
        geste(&mut kevin, ActionJeux::Inviter { partie: id, salon: 101, nom: "Essai".into() }).await;
        assert_eq!(billet(&mut kevin).await.unwrap_err(), "salon textuel inconnu");

        // La partie d'abord, son message ensuite.
        geste(&mut kevin, inviter(id, "  Jeu\n d'essai ")).await;
        let vues = invitations(&mut nono).await;
        assert_eq!((vues.len(), vues[0].id, vues[0].salon), (1, id, Some(101)));
        let (texte, ts, carte) = nono
            .attendre(|msg| match msg {
                ServerMsg::Chat { text, ts, partie, .. } => Some((text, ts, partie)),
                _ => None,
            })
            .await;
        assert!(texte.contains("Jeu d'essai"), "{texte}");
        assert_eq!(carte, Some(CartePartie { id, jeu: "essai".into(), nom: "Jeu d'essai".into() }));
        geste(&mut kevin, inviter(id, "Essai")).await;
        assert!(billet(&mut kevin).await.unwrap_err().contains("attends une minute"));

        // Modifiée ou réagie, elle reste une fiche.
        let message = MsgRef { user_id: kevin.id, ts };
        kevin.dire(&ClientMsg::EditMessage { message, text: "venez".into() }).await;
        nono.dire(&ClientMsg::React { message, emoji: "👍".into(), on: true }).await;
        jusqu_a("la réaction", || s.state.history.recent(1, 10).iter().any(|m| !m.reactions.is_empty())).await;
        let garde = s.state.history.recent(1, 10).pop().unwrap();
        assert_eq!((garde.text.as_str(), garde.edited, garde.partie), ("venez", true, carte));

        // Il entre sans le vocal, et chacun voit la partie vivre.
        geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
        let sien = billet(&mut nono).await.unwrap();
        let (jeu, _) = Jeu::entrer(s.addr, &sien).await.unwrap();
        assert_eq!(invitations(&mut nono).await[0].dedans, [kevin.id, nono.id]);
        drop(jeu);
        assert_eq!(invitations(&mut nono).await[0].dedans, [kevin.id]);

        // Le message effacé, l'invitation tombe — sauf pour qui était déjà
        // entré et voit toujours le salon vocal.
        let mut lea = Membre::entrer(s.addr, "lea").await;
        assert_eq!(invitations(&mut lea).await.len(), 1);
        kevin.dire(&ClientMsg::DeleteMessage { message }).await;
        assert!(invitations(&mut lea).await.is_empty());
        geste(&mut lea, ActionJeux::Entrer { partie: id }).await;
        assert!(billet(&mut lea).await.is_err());
        geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
        assert_eq!(billet(&mut nono).await.unwrap(), sien);
    }

    /// Une fiche ne montre rien d'un salon qu'on ne voit pas : ni la partie
    /// si c'est le sien, ni le nom du vocal si c'est celui-là.
    #[tokio::test(flavor = "multi_thread")]
    async fn une_fiche_respecte_les_salons_caches() {
        let s = serveur("jeux-cache");
        let mut kevin = au_salon(&s, "kevin").await;
        let mut nono = Membre::entrer(s.addr, "nono").await;
        invitations(&mut nono).await;
        // Un rôle que personne n'a : seul qui gère les salons voit encore.
        let cacher = |id: ChannelId, cache: bool| {
            let mut salon = s.state.channels.get(id).unwrap();
            salon.allowed_roles = cache.then(|| vec![9999]);
            s.state.channels.edit(salon).unwrap();
        };
        cacher(101, true);
        assert!(!s.state.can_view(nono.id, 101) && s.state.can_view(kevin.id, 101));
        // Une seule réponse par salon, le temps d'un passage.
        let mut lui = Regard::de(&s.state, nono.id);
        assert!(!lui.voit(101));
        cacher(101, false);
        assert!(!lui.voit(101) && Regard::de(&s.state, nono.id).voit(101));
        cacher(101, true);
        let (id, mut hote) = heberger(&s, &mut kevin, 4).await;
        geste(&mut kevin, inviter(id, "Essai")).await;
        let vues = invitations(&mut nono).await;
        assert_eq!((vues[0].id, vues[0].salon), (id, None), "invité, sans savoir où");

        // Le salon de la fiche disparaît pour lui : l'invitation aussi, au
        // passage suivant de l'horloge.
        cacher(1, true);
        passer_le_temps(&s.state, Instant::now());
        assert!(invitations(&mut nono).await.is_empty());
        geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
        assert!(billet(&mut nono).await.is_err());
        cacher(1, false);
        passer_le_temps(&s.state, Instant::now());
        assert_eq!(invitations(&mut nono).await.len(), 1);

        // En jeu quand le salon se cache : il y reste, mais n'y revient plus.
        geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
        let sien = billet(&mut nono).await.unwrap();
        let (mut jeu, _) = Jeu::entrer(s.addr, &sien).await.unwrap();
        let state = &s.state;
        let en_jeu = |n: usize| move || state.jeux.registre.lock().unwrap().parties[&id].partie.dedans.len() == n;
        jusqu_a("son entrée", en_jeu(2)).await;
        cacher(1, true);
        passer_le_temps(&s.state, Instant::now());
        jeu.paquet(1, b"toujours la").await;
        while hote.trame().await.unwrap().0 != 0x10 {}
        jeu.partir().await;
        jusqu_a("son départ", en_jeu(1)).await;
        passer_le_temps(&s.state, Instant::now());
        assert_eq!(Jeu::entrer(s.addr, &sien).await.unwrap_err(), 1, "ce billet ne vaut plus rien");
        geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
        assert!(billet(&mut nono).await.is_err());
        // Le salon rendu, c'est le même billet : l'hôte le reconnaîtra. Son
        // ki-chat fermé n'y change rien, ni dans un sens ni dans l'autre.
        cacher(1, false);
        geste(&mut nono, ActionJeux::Entrer { partie: id }).await;
        assert_eq!(billet(&mut nono).await.unwrap(), sien);
        nono.conn.close(0u32.into(), b"");
        jusqu_a("sa déconnexion", || !s.state.users.lock().unwrap().contains_key(&nono.id)).await;
        passer_le_temps(&s.state, Instant::now());
        drop(Jeu::entrer(s.addr, &sien).await.unwrap());
        jusqu_a("la fin de son jeu", en_jeu(1)).await;
        cacher(1, true);
        passer_le_temps(&s.state, Instant::now());
        assert_eq!(Jeu::entrer(s.addr, &sien).await.unwrap_err(), 1);
        cacher(1, false);
        let mut nono = Membre::entrer(s.addr, "nono").await;
        assert_eq!(invitations(&mut nono).await.len(), 1);

        // La partie finie, la fiche ne mène plus à rien.
        geste(&mut kevin, ActionJeux::Fermer { partie: id }).await;
        assert!(invitations(&mut nono).await.is_empty());
    }
}
