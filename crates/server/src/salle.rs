//! Le relais des jeux du salon vocal : il fait passer les paquets d'une
//! partie entre l'hôte et ses invités, sans les lire. C'est ce qui évite à
//! chacun d'ouvrir un port chez soi.
//!
//! Un jeu est un programme à part. Il se connecte au **même port** que
//! ki-chat et se reconnaît à son protocole TLS (`ki-salle/1`, voir
//! `quic.rs`). Il ne connaît ni compte ni mot de passe : il montre un
//! **billet** de 32 octets, que `jeux` a tiré pour une personne et une
//! partie. Une personne, une place : un billet montré une seconde fois
//! remplace la première connexion — son jeu avait planté, elle revient.
//!
//! Tout passe par un fil bidirectionnel, en trames `longueur u32, type u8,
//! corps`, gros-boutistes, et par des datagrammes pour ce qui peut se
//! perdre. Le premier champ d'un paquet nomme le destinataire quand il
//! arrive, l'expéditeur quand il repart : le relais l'écrit lui-même, un
//! membre ne dit jamais qui il est.
//!
//! # Ce qui protège les autres
//!
//! Le relais ne croit personne, pas même l'hôte. Chaque borne est là-haut,
//! en constante. Deux principes :
//! - **la faute d'un invité ne touche que lui** : trop bavard, on lit son fil
//!   moins vite (le contrôle de flux de QUIC le retient chez lui) ; trop lent
//!   à lire, il sort ; ce qu'il fait attendre chez l'hôte se compte à part ;
//! - **la voix passe avant tout** : les salles partagent le processus et la
//!   ligne du serveur avec elle. Leur sortie, toutes ensemble, a donc un
//!   débit fixe ([`SORTIE_GLOBALE`]) ; aucun verrou n'est commun avec le
//!   relais de la voix ; et une tâche d'ici rend la main tous les quelques
//!   paquets ([`Souffle`]), même quand son tampon est plein.
//!
//! Ce module ne connaît ni les comptes, ni les salons : `jeux` ouvre et
//! ferme les salles, y inscrit les billets, et apprend ce qui y change par
//! [`Salle::apercu`].

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use futures_util::FutureExt;
use ki_protocol::UserId;
use quinn::{Connection, ConnectionError, ReadError, ReadExactError, RecvStream, SendStream, VarInt};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore};

use crate::state::Sas;

// --- Le protocole ---

/// La plus longue trame : son type, un numéro, et 64 Kio de contenu.
const TRAME_MAX: usize = 1 + 2 + 65_536;
/// Avant le billet, rien n'est plus long que lui.
const TRAME_MAX_INCONNU: usize = 1 + ki_protocol::BILLET_JEUX;
/// Le plus gros datagramme : un numéro et 1100 octets.
const RAPIDE_MAX: usize = 2 + 1100;

const ENTRER: u8 = 0x01;
const BIENVENUE: u8 = 0x02;
const REFUS: u8 = 0x03;
const PAQUET: u8 = 0x10;
const ARRIVEE: u8 = 0x11;
const DEPART: u8 = 0x12;
const DEHORS: u8 = 0x13;

/// Le numéro de l'hôte ; 0 veut dire « tous les invités », et les invités
/// commencent à 2.
const HOTE: u16 = 1;

/// Pourquoi quelqu'un n'entre pas, ou n'est plus là : le même nombre dans un
/// REFUS, un DÉPART et la fermeture de la connexion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Raison {
    Parti = 0,
    BilletInconnu = 1,
    Pleine = 2,
    HotePasLa = 3,
    HoteParti = 4,
    MisDehors = 5,
    Faute = 6,
    TropLent = 7,
    Silence = 8,
    /// Son billet vient de servir à une autre connexion : la même personne,
    /// revenue.
    Remplace = 9,
}

// --- Les bornes ---

/// Le temps pour montrer son billet, le fil ouvert compris.
const DELAI_BILLET: Duration = Duration::from_secs(5);
/// Jeux qui n'ont pas encore montré le leur, en tout, par adresse, et par
/// adresse quand cela se remplit (voir [`Sas`]). Ils tiennent aussi chacun
/// une place du sas de ki-chat : ces bornes-ci font qu'ils n'en prennent
/// jamais plus du quart, et que la porte des jeux ne ferme pas celle du
/// serveur.
const SANS_BILLET_MAX: u32 = 128;
const SANS_BILLET_PAR_IP: u32 = 8;
const SANS_BILLET_PART_SERREE: u32 = 2;
/// Trames d'un type inconnu tolérées avant le billet.
const INCONNUES_AVANT_BILLET: usize = 16;
/// Sans nouvelles depuis ce temps, on tient un membre pour perdu. Son jeu
/// l'annonce lui-même à QUIC, et le plus court des deux délais gagne ; ceci
/// vaut pour qui ne l'annoncerait pas.
const SILENCE: Duration = Duration::from_secs(6);
/// Après un refus ou un départ, le temps que l'autre ferme de lui-même.
const DELAI_FERMETURE: Duration = Duration::from_secs(1);
/// Le temps laissé à ce qui attendait quelqu'un qu'on met dehors, ou que la
/// fin de la partie renvoie.
const DELAI_VIDER: Duration = Duration::from_secs(3);

/// Ce qu'un invité envoie, par seconde : octets et nombre, sur le fil et en
/// datagrammes, chacun de son côté — et l'avance qu'il a, en secondes.
const INVITE_OCTETS: f64 = 64.0 * 1024.0;
const INVITE_NOMBRE: f64 = 100.0;
const INVITE_AVANCE: f64 = 3.0;

/// Ce qu'une salle fait **sortir** pour son hôte, par seconde. Un paquet « à
/// tous » n'arrive qu'une fois et repart autant de fois qu'il y a d'invités :
/// c'est la sortie qui coûte, c'est elle qu'on compte. Un jeu nerveux à huit
/// en prend 175 Ko/s ; cent objets qui bougent sans arrêt devant quinze
/// invités, 600.
const SORTIE_SALLE: f64 = 1024.0 * 1024.0;
/// Son avance : une partie qui commence envoie tout son état d'un coup, à
/// chacun — quelques centaines de Kio par invité pour un millier d'objets.
/// En deçà d'[`ATTENTE_MAX`] : même versée d'un trait à un seul invité, elle
/// ne le fait pas sortir comme trop lent.
const SORTIE_SALLE_AVANCE: f64 = 3.0 * 1024.0 * 1024.0;
/// Les paquets d'un hôte, par seconde : de quoi parler vingt fois par seconde
/// à chacun de quinze invités, plusieurs fois.
const HOTE_NOMBRE: f64 = 2000.0;
const HOTE_AVANCE: f64 = 2.0;
/// Et toutes les salles ensemble : une trentaine de Mbit/s, moins qu'un
/// partage d'écran regardé à deux. L'avance est courte exprès : c'est elle
/// qui ferait attendre la voix derrière un gros envoi.
const SORTIE_GLOBALE: f64 = 4.0 * 1024.0 * 1024.0;
const SORTIE_GLOBALE_AVANCE: f64 = 512.0 * 1024.0;
/// Un paquet sûr attend que la dette soit rendue ; un datagramme, lui, passe
/// devant — jusqu'à cette dette-ci, où il est jeté.
const DETTE_RAPIDE_SALLE: f64 = SORTIE_SALLE / 4.0;
const DETTE_RAPIDE_GLOBALE: f64 = SORTIE_GLOBALE / 2.0;
/// Ce que coûte un paquet en plus de son contenu : ses en-têtes sur le fil,
/// et le travail de le chiffrer. Sans lui, des paquets vides seraient
/// gratuits.
const COUT_PAQUET: usize = 128;

/// Ce qui attend d'être lu par un membre. Au-delà il ne suit plus : il sort.
const ATTENTE_MAX: usize = 4 * 1024 * 1024;
/// La même chose pour tous les membres de toutes les salles. Au-delà, celui
/// qui en a plus que sa part sort avant d'atteindre [`ATTENTE_MAX`].
const ATTENTE_GLOBALE: usize = 64 * 1024 * 1024;
const ATTENTE_PART: usize = 512 * 1024;
/// La part d'un invité dans ce qui attend l'hôte : quinze invités ensemble
/// n'atteignent pas [`ATTENTE_MAX`], donc aucun ne peut faire sortir l'hôte en
/// l'inondant. Au-delà, c'est son propre fil qu'on cesse de lire.
const ATTENTE_CHEZ_L_HOTE: usize = 256 * 1024;
/// Un hôte qui ne lit plus rien depuis ce temps, un invité l'attendant.
const HOTE_SOURD: Duration = Duration::from_secs(10);
/// Ce qu'une trame en attente coûte en plus de ses octets.
const POIDS_TRAME: usize = 64;

/// Les fenêtres de QUIC, une fois le billet montré : ce que le serveur garde
/// d'un membre qu'il n'a pas encore lu, et ce qu'il a envoyé sans accusé.
const FENETRE_HOTE: u32 = 1024 * 1024;
const FENETRE_INVITE: u32 = 128 * 1024;
const FENETRE_ENVOI: u64 = 256 * 1024;

/// Le retour d'une même personne : cinq d'affilée, puis un toutes les deux
/// secondes. Au-delà on la fait attendre — chaque retour s'annonce à l'hôte
/// et à tout le salon.
const RETOURS_PAR_SECONDE: f64 = 0.5;
const RETOURS_AVANCE: f64 = 5.0;
/// Mais pas plus que cela : un jeu qui n'a pas sa réponse en 6 secondes
/// renonce, et croirait le serveur en panne.
const RETOUR_ATTENTE_MAX: Duration = Duration::from_secs(3);

/// Un débit et son avance, avec droit à la **dette** : un gros paquet passe
/// tout entier dès que le solde est positif, et c'est le suivant qui attend.
/// Sans elle, il faudrait une avance plus grosse que le plus gros paquet, ou
/// le découper — et l'on ne coupe pas un contenu.
struct Seau {
    solde: f64,
    avance: f64,
    debit: f64,
    vu: Instant,
}

impl Seau {
    fn new(debit: f64, avance: f64, now: Instant) -> Self {
        Self { solde: avance, avance, debit, vu: now }
    }

    fn regagner(&mut self, now: Instant) {
        let gagne = now.saturating_duration_since(self.vu).as_secs_f64() * self.debit;
        self.solde = (self.solde + gagne).min(self.avance);
        self.vu = now;
    }

    /// Prend `n`, quoi qu'il reste, et dit combien de temps attendre avant de
    /// recommencer.
    fn prendre(&mut self, n: f64, now: Instant) -> Duration {
        self.regagner(now);
        self.solde -= n;
        Duration::from_secs_f64((-self.solde / self.debit).max(0.0))
    }

    /// Reste-t-il de quoi, à `dette` près ? Ne prend rien.
    fn permet(&mut self, dette: f64, now: Instant) -> bool {
        self.regagner(now);
        self.solde > -dette
    }
}

/// Rend la main de temps en temps. Un tampon plein se lit sans jamais
/// attendre le réseau : sans cela, une tâche d'ici tiendrait un fil du
/// serveur des dizaines de millisecondes, et la voix attendrait derrière.
#[derive(Default)]
struct Souffle(usize);

impl Souffle {
    async fn apres(&mut self, octets: usize) {
        self.0 += octets + 512;
        if self.0 >= 32 * 1024 {
            self.0 = 0;
            tokio::task::yield_now().await;
        }
    }
}

// --- Les salles ---

/// L'empreinte SHA-256 d'un billet : la seule chose qu'on en garde ici.
pub type Empreinte = [u8; 32];

pub fn empreinte_de(billet: &[u8]) -> Empreinte {
    Sha256::digest(billet).into()
}

/// Une trame en attente chez un membre, et ce qu'elle y pèse — rendu quand
/// elle est écrite, ou jetée avec sa file.
enum Envoi {
    Trame { octets: Bytes, _poids: Poids, _part: Option<OwnedSemaphorePermit> },
    /// Plus rien ne suivra : finir le fil.
    Fin,
}

struct Poids {
    n: usize,
    lui: Arc<AtomicUsize>,
    tous: Arc<AtomicUsize>,
}

impl Drop for Poids {
    fn drop(&mut self) {
        self.lui.fetch_sub(self.n, Ordering::Relaxed);
        self.tous.fetch_sub(self.n, Ordering::Relaxed);
    }
}

/// Comment finit la connexion d'un membre que quelqu'un d'autre fait sortir.
struct Fin {
    raison: Raison,
    /// Lui laisser d'abord ce qui l'attendait.
    vider: bool,
}

/// Quelqu'un dont le jeu est connecté.
struct Membre {
    numero: u16,
    qui: UserId,
    conn: Connection,
    file: mpsc::UnboundedSender<Envoi>,
    attente: Arc<AtomicUsize>,
    /// Son BIENVENUE est parti : il est là pour de bon, et on peut lui parler
    /// hors du fil.
    accueilli: AtomicBool,
    fin: Mutex<Option<oneshot::Sender<Fin>>>,
}

impl Membre {
    /// Il n'est plus dans la salle : sa tâche l'apprend, et ferme. La raison
    /// d'abord : sa file finie, sa tâche la lit aussitôt.
    fn sortir(&self, raison: Raison, vider: bool) {
        if let Some(fin) = self.fin.lock().unwrap().take() {
            let _ = fin.send(Fin { raison, vider });
        }
        let _ = self.file.send(Envoi::Fin);
    }
}

struct Titulaire {
    qui: UserId,
    retours: Seau,
    /// La dernière connexion arrivée avec ce billet, si elle attend encore
    /// son tour. La suivante la relève : il n'en attend jamais qu'une.
    en_attente: Option<oneshot::Sender<()>>,
}

/// Ce qui sépare un billet reconnu de sa place.
struct Tour {
    attendre: Duration,
    /// Une autre connexion est arrivée avec le même billet.
    releve: oneshot::Receiver<()>,
}

struct Etat {
    billets: HashMap<Empreinte, Titulaire>,
    hote: Option<Arc<Membre>>,
    /// Son jeu a eu son BIENVENUE : son billet a servi. Il ne ressert pas, la
    /// salle finit avec ce jeu-là. D'ici là, personne d'autre n'entre.
    hote_venu: bool,
    /// Les invités, par numéro — donc dans l'ordre d'arrivée.
    invites: BTreeMap<u16, Arc<Membre>>,
    /// Le prochain numéro. Aucun ne ressert, même après un départ : l'hôte
    /// confondrait deux personnes.
    prochain: u16,
    finie: bool,
    sortie: Seau,
    nombre: Seau,
}

/// La salle d'une partie.
pub struct Salle {
    pub id: u64,
    hote: UserId,
    /// Hôte compris.
    places: usize,
    attente_globale: Arc<AtomicUsize>,
    sortie_globale: Arc<Mutex<Seau>>,
    etat: Mutex<Etat>,
}

/// Ce que `jeux` a besoin de savoir d'une salle.
#[derive(Debug, PartialEq, Eq)]
pub struct Apercu {
    pub hote_la: bool,
    pub finie: bool,
    /// Ceux dont le jeu est connecté, l'hôte d'abord.
    pub dedans: Vec<UserId>,
}

fn trame(genre: u8, corps: &[u8]) -> Bytes {
    let mut t = BytesMut::with_capacity(5 + corps.len());
    t.extend_from_slice(&(1 + corps.len() as u32).to_be_bytes());
    t.extend_from_slice(&[genre]);
    t.extend_from_slice(corps);
    t.freeze()
}

impl Salle {
    pub fn apercu(&self) -> Apercu {
        let etat = self.etat.lock().unwrap();
        let la = etat.hote.iter().chain(etat.invites.values()).filter(|m| m.accueilli.load(Ordering::Relaxed));
        Apercu { hote_la: etat.hote_venu && !etat.finie, finie: etat.finie, dedans: la.map(|m| m.qui).collect() }
    }

    /// Son BIENVENUE est parti. C'est ici, et pas avant, que le billet d'un
    /// hôte a servi : une connexion perdue en chemin ne doit pas lui coûter
    /// sa partie.
    fn accueillir(&self, membre: &Arc<Membre>) {
        let mut etat = self.etat.lock().unwrap();
        membre.accueilli.store(true, Ordering::Relaxed);
        if membre.numero == HOTE && Self::tient(&etat, membre) {
            etat.hote_venu = true;
        }
    }

    /// Dépose une trame chez `a`. Faux : il ne suit plus, à l'appelant de le
    /// faire sortir.
    fn deposer(&self, a: &Membre, octets: Bytes, part: Option<OwnedSemaphorePermit>) -> bool {
        let n = octets.len() + POIDS_TRAME;
        let lui = a.attente.fetch_add(n, Ordering::Relaxed) + n;
        let tous = self.attente_globale.fetch_add(n, Ordering::Relaxed) + n;
        let poids = Poids { n, lui: a.attente.clone(), tous: self.attente_globale.clone() };
        if lui > ATTENTE_MAX || (tous > ATTENTE_GLOBALE && lui > ATTENTE_PART) {
            return false;
        }
        // Sa tâche déjà finie, la file rend la trame et son poids avec.
        let _ = a.file.send(Envoi::Trame { octets, _poids: poids, _part: part });
        true
    }

    /// Une trame pour l'hôte. S'il ne suit plus, la salle finit.
    fn dire_a_l_hote(&self, etat: &mut Etat, octets: Bytes, part: Option<OwnedSemaphorePermit>) {
        let suit = etat.hote.as_ref().is_none_or(|h| self.deposer(h, octets, part));
        if !suit {
            self.finir(etat, Raison::TropLent, false);
        }
    }

    /// Un invité sort. L'hôte apprend `dite` ; lui, `raison`.
    fn faire_sortir(&self, etat: &mut Etat, numero: u16, dite: Raison, raison: Raison, vider: bool) {
        let Some(membre) = etat.invites.remove(&numero) else { return };
        membre.sortir(raison, vider);
        let [a, b] = numero.to_be_bytes();
        self.dire_a_l_hote(etat, trame(DEPART, &[a, b, dite as u8]), None);
    }

    /// La salle est finie : chacun reçoit ce qui l'attendait, puis sort.
    /// `hote`, `vider` : ce que l'hôte, lui, apprend, et comment.
    fn finir(&self, etat: &mut Etat, hote: Raison, vider: bool) {
        etat.finie = true;
        if let Some(h) = etat.hote.take() {
            h.sortir(hote, vider);
        }
        for (_, m) in std::mem::take(&mut etat.invites) {
            m.sortir(Raison::HoteParti, true);
        }
    }

    /// On ferme la partie d'ici : l'hôte l'a demandé dans ki-chat, elle a trop
    /// attendu son jeu, ou le serveur s'arrête. L'hôte n'a rien fait de mal :
    /// son jeu continue seul.
    pub fn fermer(&self) {
        let mut etat = self.etat.lock().unwrap();
        self.finir(&mut etat, Raison::Parti, true);
    }

    /// Est-il encore là, lui et pas un autre à son numéro ?
    fn tient(etat: &Etat, membre: &Arc<Membre>) -> bool {
        let place = if membre.numero == HOTE { etat.hote.as_ref() } else { etat.invites.get(&membre.numero) };
        place.is_some_and(|m| Arc::ptr_eq(m, membre))
    }

    /// La connexion de `membre` a fini d'elle-même.
    fn partir(&self, membre: &Arc<Membre>, raison: Raison) {
        let mut etat = self.etat.lock().unwrap();
        if !Self::tient(&etat, membre) {
            return;
        }
        if membre.numero != HOTE {
            self.faire_sortir(&mut etat, membre.numero, raison, raison, false);
        } else if etat.hote_venu {
            self.finir(&mut etat, raison, false);
        } else {
            etat.hote = None;
        }
    }

    /// L'hôte ne lit plus.
    fn hote_sourd(&self) {
        let mut etat = self.etat.lock().unwrap();
        self.finir(&mut etat, Raison::TropLent, false);
    }

    /// L'hôte met `numero` dehors. Un numéro inconnu est ignoré : l'invité
    /// vient peut-être de partir, et l'hôte ne le savait pas encore.
    fn mettre_dehors(&self, par: &Arc<Membre>, numero: u16) {
        let mut etat = self.etat.lock().unwrap();
        if Self::tient(&etat, par) {
            self.faire_sortir(&mut etat, numero, Raison::MisDehors, Raison::MisDehors, true);
        }
    }

    /// À qui va un paquet de `de` : `None` quand il n'a pas le droit de
    /// parler à ce numéro, une liste vide quand il n'y a plus personne.
    fn destinataires(etat: &Etat, de: &Arc<Membre>, numero: u16) -> Option<Vec<Arc<Membre>>> {
        if de.numero != HOTE {
            return (numero == HOTE).then(|| etat.hote.iter().cloned().collect());
        }
        Some(match numero {
            0 => etat.invites.values().cloned().collect(),
            n => etat.invites.get(&n).cloned().into_iter().collect(),
        })
    }

    /// Fait passer une trame PAQUET entière, en y écrivant l'expéditeur. Rend
    /// le nombre de ceux à qui elle part.
    fn passer(&self, de: &Arc<Membre>, mut octets: BytesMut, part: Option<OwnedSemaphorePermit>) -> Result<usize, Raison> {
        let numero = u16::from_be_bytes([octets[5], octets[6]]);
        octets[5..7].copy_from_slice(&de.numero.to_be_bytes());
        let octets = octets.freeze();
        let mut etat = self.etat.lock().unwrap();
        let a = Self::destinataires(&etat, de, numero).ok_or(Raison::Faute)?;
        if !Self::tient(&etat, de) {
            return Ok(0);
        }
        if de.numero != HOTE {
            self.dire_a_l_hote(&mut etat, octets, part);
            return Ok(1);
        }
        for m in &a {
            if !self.deposer(m, octets.clone(), None) {
                self.faire_sortir(&mut etat, m.numero, Raison::TropLent, Raison::TropLent, false);
            }
        }
        Ok(a.len())
    }

    /// Fait passer un datagramme, ou le jette sans rien dire.
    fn passer_vite(&self, de: &Arc<Membre>, recu: &[u8], now: Instant) {
        let numero = u16::from_be_bytes([recu[0], recu[1]]);
        let mut etat = self.etat.lock().unwrap();
        if !Self::tient(&etat, de) {
            return;
        }
        let Some(a) = Self::destinataires(&etat, de, numero) else { return };
        let cout = ((recu.len() + COUT_PAQUET) * a.len().max(1)) as f64;
        if de.numero == HOTE {
            if !etat.sortie.permet(DETTE_RAPIDE_SALLE, now) || !etat.nombre.permet(0.0, now) {
                return;
            }
            etat.nombre.prendre(1.0, now);
        }
        {
            let mut globale = self.sortie_globale.lock().unwrap();
            if !globale.permet(DETTE_RAPIDE_GLOBALE, now) {
                return;
            }
            globale.prendre(cout, now);
        }
        if de.numero == HOTE {
            etat.sortie.prendre(cout, now);
        }
        drop(etat);
        let mut octets = BytesMut::from(recu);
        octets[..2].copy_from_slice(&de.numero.to_be_bytes());
        let octets = octets.freeze();
        for m in a {
            if m.accueilli.load(Ordering::Relaxed) {
                // Sa file pleine, quinn jette les plus vieux : en retard, ils
                // ne valent plus rien.
                let _ = m.conn.send_datagram(octets.clone());
            }
        }
    }

    /// Ce qu'une trame a coûté à la salle, si elle vient de l'hôte, et au
    /// serveur : le temps à attendre avant de lire la suivante.
    fn compter(&self, hote: bool, octets: usize, copies: usize, now: Instant) -> Duration {
        let cout = ((octets + COUT_PAQUET) * copies.max(1)) as f64;
        let mut attendre = self.sortie_globale.lock().unwrap().prendre(cout, now);
        if hote {
            let mut etat = self.etat.lock().unwrap();
            attendre = attendre.max(etat.sortie.prendre(cout, now)).max(etat.nombre.prendre(1.0, now));
        }
        attendre
    }
}

/// Toutes les salles, et ce qu'elles partagent.
pub struct Relais {
    /// Quel billet ouvre quelle salle.
    index: Mutex<HashMap<Empreinte, Arc<Salle>>>,
    sans_billet: Arc<Sas>,
    attente: Arc<AtomicUsize>,
    sortie: Arc<Mutex<Seau>>,
}

impl Default for Relais {
    fn default() -> Self {
        Self {
            index: Default::default(),
            sans_billet: Arc::new(Sas::borne(SANS_BILLET_MAX, SANS_BILLET_PAR_IP, SANS_BILLET_PART_SERREE)),
            attente: Default::default(),
            sortie: Arc::new(Mutex::new(Seau::new(SORTIE_GLOBALE, SORTIE_GLOBALE_AVANCE, Instant::now()))),
        }
    }
}

impl Relais {
    /// Une salle vide. `places` : l'hôte compris.
    pub fn ouvrir(&self, id: u64, hote: UserId, places: u8) -> Arc<Salle> {
        let now = Instant::now();
        Arc::new(Salle {
            id,
            hote,
            places: places.into(),
            attente_globale: self.attente.clone(),
            sortie_globale: self.sortie.clone(),
            etat: Mutex::new(Etat {
                billets: HashMap::new(),
                hote: None,
                hote_venu: false,
                invites: BTreeMap::new(),
                prochain: HOTE + 1,
                finie: false,
                sortie: Seau::new(SORTIE_SALLE, SORTIE_SALLE_AVANCE, now),
                nombre: Seau::new(HOTE_NOMBRE, HOTE_NOMBRE * HOTE_AVANCE, now),
            }),
        })
    }

    /// Ce billet ouvre `salle` à `qui`. Redit, il ne change rien.
    pub fn inscrire(&self, salle: &Arc<Salle>, billet: Empreinte, qui: UserId) {
        self.index.lock().unwrap().insert(billet, salle.clone());
        salle.etat.lock().unwrap().billets.entry(billet).or_insert_with(|| Titulaire {
            qui,
            retours: Seau::new(RETOURS_PAR_SECONDE, RETOURS_AVANCE, Instant::now()),
            en_attente: None,
        });
    }

    /// Ce billet ne vaut plus rien. Qui est entré avec lui reste.
    pub fn retirer(&self, salle: &Salle, billet: &Empreinte) {
        self.index.lock().unwrap().remove(billet);
        salle.etat.lock().unwrap().billets.remove(billet);
    }

    /// Ce billet ne vaut plus rien, et `qui` est mis dehors tout de suite :
    /// plus rien ne passe de lui, il ne reçoit que ce qui l'attendait déjà. Si
    /// c'était l'hôte, la salle finit.
    pub fn rayer(&self, salle: &Salle, billet: &Empreinte, qui: UserId) {
        self.retirer(salle, billet);
        if qui == salle.hote {
            salle.fermer();
            return;
        }
        let mut etat = salle.etat.lock().unwrap();
        let numero = etat.invites.values().find(|m| m.qui == qui).map(|m| m.numero);
        if let Some(numero) = numero {
            salle.faire_sortir(&mut etat, numero, Raison::MisDehors, Raison::MisDehors, true);
        }
    }

    /// Une salle finie depuis un moment : ses billets sont oubliés. D'ici là,
    /// ils répondent encore que l'hôte est parti, plutôt qu'« inconnu ».
    pub fn oublier(&self, salle: &Arc<Salle>) {
        self.index.lock().unwrap().retain(|_, s| !Arc::ptr_eq(s, salle));
    }

    /// Reconnaît un billet, et dit combien de temps le faire attendre s'il
    /// revient trop souvent. `None` : il n'ouvre rien.
    fn reconnaitre(&self, billet: &Empreinte) -> Option<Tour> {
        let salle = self.index.lock().unwrap().get(billet).cloned()?;
        let mut etat = salle.etat.lock().unwrap();
        let titulaire = etat.billets.get_mut(billet)?;
        let attendre = titulaire.retours.prendre(1.0, Instant::now()).min(RETOUR_ATTENTE_MAX);
        let (relever, releve) = oneshot::channel();
        if let Some(avant) = titulaire.en_attente.replace(relever) {
            let _ = avant.send(());
        }
        Some(Tour { attendre, releve })
    }

    /// Le porteur de ce billet prend sa place, ou apprend pourquoi pas.
    fn entrer(&self, billet: &Empreinte, conn: &Connection) -> Result<Entree, Raison> {
        let salle = self.index.lock().unwrap().get(billet).cloned().ok_or(Raison::BilletInconnu)?;
        let mut etat = salle.etat.lock().unwrap();
        // L'index et la salle ne se lisent pas d'un seul geste : c'est elle
        // qui fait foi.
        let qui = etat.billets.get(billet).ok_or(Raison::BilletInconnu)?.qui;
        if etat.finie {
            return Err(Raison::HoteParti);
        }
        // Il a renoncé en attendant sa réponse : il ne prend la place de
        // personne, et surtout pas la sienne, s'il est déjà revenu.
        if conn.close_reason().is_some() {
            return Err(Raison::Parti);
        }
        let numero = if qui == salle.hote {
            if etat.hote_venu {
                return Err(Raison::BilletInconnu);
            }
            // Une connexion d'avant, restée en chemin : elle n'a rien usé.
            if let Some(ancien) = etat.hote.take() {
                ancien.sortir(Raison::Remplace, false);
            }
            HOTE
        } else {
            if !etat.hote_venu {
                return Err(Raison::HotePasLa);
            }
            let ancien = etat.invites.values().find(|m| m.qui == qui).map(|m| m.numero);
            if ancien.is_none() && etat.invites.len() + 1 >= salle.places {
                return Err(Raison::Pleine);
            }
            let numero = etat.prochain;
            etat.prochain = numero.checked_add(1).ok_or(Raison::Pleine)?;
            // D'un seul tenant, sous ce verrou : l'ancien n'est plus là,
            // l'hôte l'apprend, puis le nouveau entre.
            if let Some(ancien) = ancien {
                salle.faire_sortir(&mut etat, ancien, Raison::Remplace, Raison::Remplace, false);
                // L'hôte ne suivait plus : la salle vient de finir.
                if etat.finie {
                    return Err(Raison::HoteParti);
                }
            }
            numero
        };
        let (file, a_ecrire) = mpsc::unbounded_channel();
        let (fin, finie) = oneshot::channel();
        let membre = Arc::new(Membre {
            numero,
            qui,
            conn: conn.clone(),
            file,
            attente: Default::default(),
            accueilli: AtomicBool::new(false),
            fin: Mutex::new(Some(fin)),
        });
        // Dans sa file avant qu'il soit dans la salle : rien ne passe devant.
        salle.deposer(&membre, trame(BIENVENUE, &numero.to_be_bytes()), None);
        if numero == HOTE {
            etat.hote = Some(membre.clone());
        } else {
            etat.invites.insert(numero, membre.clone());
            salle.dire_a_l_hote(&mut etat, trame(ARRIVEE, &numero.to_be_bytes()), None);
        }
        drop(etat);
        Ok(Entree { salle, membre, a_ecrire, finie })
    }
}

struct Entree {
    salle: Arc<Salle>,
    membre: Arc<Membre>,
    a_ecrire: mpsc::UnboundedReceiver<Envoi>,
    finie: oneshot::Receiver<Fin>,
}

// --- Une connexion ---

/// Ce qu'une connexion perdue dit de celui qui la tenait.
fn raison_de_perte(e: &ConnectionError) -> Raison {
    match e {
        // Il a raccroché. Le nombre qu'il donne ne regarde que lui : l'hôte
        // apprend qu'il est parti, pas ce qu'il prétend.
        ConnectionError::ApplicationClosed(_) => Raison::Parti,
        ConnectionError::TransportError(_) | ConnectionError::VersionMismatch => Raison::Faute,
        _ => Raison::Silence,
    }
}

fn raison_de_lecture(e: ReadExactError) -> Raison {
    match e {
        ReadExactError::FinishedEarly(_) => Raison::Faute,
        ReadExactError::ReadError(ReadError::ConnectionLost(e)) => raison_de_perte(&e),
        ReadExactError::ReadError(_) => Raison::Parti,
    }
}

fn fermer(conn: &Connection, raison: Raison) {
    conn.close(VarInt::from_u32(raison as u32), b"");
}

/// Sert un jeu, de son billet à son départ.
///
/// `place` est sa place dans le sas commun, rendue dès que son billet est
/// reconnu, comme celle qu'il tient ici. `a_change` reçoit le numéro de la salle à chaque fois que
/// quelqu'un y entre ou en sort.
pub async fn servir<P>(relais: &Relais, conn: Connection, place: P, a_change: impl Fn(u64)) {
    let Some(sans_billet) = relais.sans_billet.entrer(conn.remote_address().ip()) else {
        // Sa partie n'est pas pleine, et il n'a rien fait de mal : c'est
        // comme un serveur qui ne répond pas, et il peut réessayer.
        fermer(&conn, Raison::Silence);
        return;
    };
    let (send, recv, billet) = match tokio::time::timeout(sans_billet.delai(DELAI_BILLET), lire_billet(&conn)).await {
        Ok(Ok(lu)) => lu,
        Ok(Err(raison)) => return fermer(&conn, raison),
        Err(_) => return fermer(&conn, Raison::Silence),
    };
    let Some(Tour { attendre, releve }) = relais.reconnaitre(&billet) else {
        return refuser(&conn, send, Raison::BilletInconnu).await;
    };
    // On sait qui c'est : il ne prend plus la place d'un inconnu, même s'il
    // doit attendre. Ils n'attendent d'ailleurs jamais à deux par billet.
    drop(sans_billet);
    drop(place);
    if !attendre.is_zero() {
        tokio::select! {
            () = tokio::time::sleep(attendre) => {}
            Ok(()) = releve => return fermer(&conn, Raison::Remplace),
            _ = conn.closed() => return,
        }
    }
    // Ce qu'il a envoyé hors du fil avant d'être accueilli ne passe pas.
    while let Some(Ok(_)) = conn.read_datagram().now_or_never() {}
    let entree = match relais.entrer(&billet, &conn) {
        Ok(entree) => entree,
        Err(raison) => return refuser(&conn, send, raison).await,
    };
    let id = entree.salle.id;
    vivre(&conn, send, recv, entree, || a_change(id)).await;
}

/// Le fil et le billet, d'un inconnu : rien de plus long que lui, et pas
/// longtemps.
async fn lire_billet(conn: &Connection) -> Result<(SendStream, RecvStream, Empreinte), Raison> {
    let (send, mut recv) = conn.accept_bi().await.map_err(|e| raison_de_perte(&e))?;
    for _ in 0..=INCONNUES_AVANT_BILLET {
        let mut longueur = [0; 4];
        recv.read_exact(&mut longueur).await.map_err(raison_de_lecture)?;
        let n = u32::from_be_bytes(longueur) as usize;
        if !(1..=TRAME_MAX_INCONNU).contains(&n) {
            return Err(Raison::Faute);
        }
        let mut trame = [0; TRAME_MAX_INCONNU];
        recv.read_exact(&mut trame[..n]).await.map_err(raison_de_lecture)?;
        match trame[0] {
            ENTRER if n == TRAME_MAX_INCONNU => return Ok((send, recv, empreinte_de(&trame[1..]))),
            ENTRER | BIENVENUE | REFUS | PAQUET | ARRIVEE | DEPART | DEHORS => return Err(Raison::Faute),
            // Un type d'une version suivante : ignoré.
            _ => {}
        }
    }
    Err(Raison::Faute)
}

/// Dit la raison dans le fil, et laisse à l'autre le temps de la lire.
async fn refuser(conn: &Connection, mut send: SendStream, raison: Raison) {
    let dire = async {
        if send.write_all(&trame(REFUS, &[raison as u8])).await.is_ok() {
            let _ = send.finish();
            conn.closed().await;
        }
    };
    let _ = tokio::time::timeout(DELAI_FERMETURE, dire).await;
    fermer(conn, raison);
}

/// Un membre dans sa salle, jusqu'à ce qu'il en sorte.
async fn vivre(conn: &Connection, mut send: SendStream, mut recv: RecvStream, entree: Entree, a_change: impl Fn()) {
    let Entree { salle, membre, mut a_ecrire, mut finie } = entree;
    let hote = membre.numero == HOTE;
    conn.set_receive_window(VarInt::from_u32(if hote { FENETRE_HOTE } else { FENETRE_INVITE }));
    conn.set_send_window(FENETRE_ENVOI);

    // BIENVENUE d'abord : avant, rien ne passe de lui ni vers lui.
    let accueil = tokio::time::timeout(DELAI_BILLET, accueillir(&mut send, &mut a_ecrire));
    let rate = tokio::select! {
        biased;
        parti = accueil => match parti {
            Ok(true) => None,
            Ok(false) => Some(conn.close_reason().map_or(Raison::Parti, |e| raison_de_perte(&e))),
            Err(_) => Some(Raison::TropLent),
        },
        fin = &mut finie => Some(fin.map_or(Raison::Parti, |fin| fin.raison)),
    };
    if let Some(raison) = rate {
        salle.partir(&membre, raison);
        a_change();
        return fermer(conn, raison);
    }
    salle.accueillir(&membre);
    a_change();

    let ecriture = ecrire(&mut send, &mut a_ecrire);
    tokio::pin!(ecriture);
    // Chaque branche est un travail de cette seule connexion. Celle qui finit
    // la première dit pourquoi il sort ; une connexion perdue, c'est la
    // lecture qui l'annonce — après avoir passé ce qui était déjà arrivé.
    let fin = tokio::select! {
        fin = &mut finie => fin.unwrap_or(Fin { raison: Raison::Parti, vider: false }),
        raison = lire_fil(&salle, &membre, &mut recv) => Fin { raison, vider: false },
        raison = veiller(conn) => Fin { raison, vider: false },
        // Sa file se finit parce qu'on le fait sortir : la raison est là.
        () = &mut ecriture => finie.try_recv().map_or(Fin { raison: Raison::Parti, vider: false }, |fin| Fin { vider: false, ..fin }),
        () = lire_rapides(&salle, &membre) => Fin { raison: Raison::Parti, vider: false },
    };
    salle.partir(&membre, fin.raison);
    a_change();
    if fin.vider {
        let vider = async {
            tokio::select! {
                _ = &mut ecriture => {}
                _ = conn.closed() => {}
            }
        };
        let _ = tokio::time::timeout(DELAI_VIDER, vider).await;
    } else if fin.raison == Raison::Parti {
        let _ = tokio::time::timeout(DELAI_FERMETURE, conn.closed()).await;
    }
    fermer(conn, fin.raison);
}

/// Écrit la première trame de sa file, BIENVENUE. Faux : elle n'est pas
/// partie.
async fn accueillir(send: &mut SendStream, file: &mut mpsc::UnboundedReceiver<Envoi>) -> bool {
    match file.recv().await {
        Some(Envoi::Trame { octets, .. }) => send.write_chunk(octets).await.is_ok(),
        _ => false,
    }
}

/// Verse la file du membre dans son fil, et finit quand elle se finit et que
/// tout est arrivé.
async fn ecrire(send: &mut SendStream, file: &mut mpsc::UnboundedReceiver<Envoi>) {
    while let Some(envoi) = file.recv().await {
        let Envoi::Trame { octets, _poids, _part } = envoi else {
            let _ = send.finish();
            let _ = send.stopped().await;
            return;
        };
        // Il n'écoute plus, ou sa connexion est perdue : la lecture dira
        // pourquoi, une fois passé ce qu'il a encore envoyé. S'il reste sans
        // écouter, sa file se remplit, et il sort comme trop lent.
        if send.write_chunk(octets).await.is_err() {
            break;
        }
    }
    std::future::pending().await
}

/// Lit les trames du membre et les fait passer, jusqu'à la fin de son fil.
async fn lire_fil(salle: &Salle, membre: &Arc<Membre>, recv: &mut RecvStream) -> Raison {
    let hote = membre.numero == HOTE;
    let conn = &membre.conn;
    let debut = Instant::now();
    let mut octets_permis = Seau::new(INVITE_OCTETS, INVITE_OCTETS * INVITE_AVANCE, debut);
    let mut nombre_permis = Seau::new(INVITE_NOMBRE, INVITE_NOMBRE * INVITE_AVANCE, debut);
    let part = Arc::new(Semaphore::new(ATTENTE_CHEZ_L_HOTE));
    let mut souffle = Souffle::default();
    loop {
        let mut longueur = [0; 4];
        match recv.read_exact(&mut longueur).await {
            Ok(()) => {}
            // Entre deux trames, c'est un départ.
            Err(ReadExactError::FinishedEarly(0)) => return Raison::Parti,
            Err(e) => return raison_de_lecture(e),
        }
        let n = u32::from_be_bytes(longueur) as usize;
        if !(1..=TRAME_MAX).contains(&n) {
            return Raison::Faute;
        }
        // Le tampon a la forme de la trame qui repartira : un seul, partagé
        // par tous ceux à qui elle va.
        let mut octets = BytesMut::zeroed(4 + n);
        octets[..4].copy_from_slice(&longueur);
        if let Err(e) = recv.read_exact(&mut octets[4..]).await {
            return raison_de_lecture(e);
        }
        let taille = octets.len();
        let mut copies = 0;
        match octets[4] {
            PAQUET if n >= 3 => {
                // Un invité attend sa part chez l'hôte avant d'y déposer.
                let mut sa_part = None;
                if !hote {
                    let poids = (taille + POIDS_TRAME) as u32;
                    match tokio::time::timeout(HOTE_SOURD, part.clone().acquire_many_owned(poids)).await {
                        Ok(p) => sa_part = p.ok(),
                        Err(_) => {
                            salle.hote_sourd();
                            continue;
                        }
                    }
                }
                match salle.passer(membre, octets, sa_part) {
                    Ok(n) => copies = n,
                    Err(raison) => return raison,
                }
            }
            DEHORS if hote && n == 3 => salle.mettre_dehors(membre, u16::from_be_bytes([octets[5], octets[6]])),
            ENTRER | BIENVENUE | REFUS | PAQUET | ARRIVEE | DEPART | DEHORS => return Raison::Faute,
            // Un type d'une version suivante : ignoré, mais compté.
            _ => {}
        }
        let now = Instant::now();
        let mut attendre = salle.compter(hote, taille, copies, now);
        if !hote {
            attendre = attendre.max(octets_permis.prendre(taille as f64, now)).max(nombre_permis.prendre(1.0, now));
        }
        // Il a raccroché : ce qui reste est borné par la fenêtre, et personne
        // n'y ajoutera rien.
        if !attendre.is_zero() && conn.close_reason().is_none() {
            tokio::select! {
                _ = tokio::time::sleep(attendre) => {}
                _ = conn.closed() => {}
            }
        }
        souffle.apres(taille * copies.max(1)).await;
    }
}

/// Lit les datagrammes du membre. Ne finit pas : une connexion perdue, c'est
/// [`lire_fil`] qui l'annonce.
async fn lire_rapides(salle: &Salle, membre: &Arc<Membre>) {
    let debut = Instant::now();
    let mut octets_permis = Seau::new(INVITE_OCTETS, INVITE_OCTETS * INVITE_AVANCE, debut);
    let mut nombre_permis = Seau::new(INVITE_NOMBRE, INVITE_NOMBRE * INVITE_AVANCE, debut);
    let mut souffle = Souffle::default();
    while let Ok(recu) = membre.conn.read_datagram().await {
        souffle.apres(recu.len()).await;
        if !(2..=RAPIDE_MAX).contains(&recu.len()) {
            continue;
        }
        let now = Instant::now();
        if membre.numero != HOTE {
            if !octets_permis.permet(0.0, now) || !nombre_permis.permet(0.0, now) {
                continue;
            }
            octets_permis.prendre(recu.len() as f64, now);
            nombre_permis.prendre(1.0, now);
        }
        salle.passer_vite(membre, &recu, now);
    }
    std::future::pending().await
}

/// Le silence, pour qui n'annonce pas de délai à QUIC : plus un paquet reçu
/// depuis [`SILENCE`].
async fn veiller(conn: &Connection) -> Raison {
    let mut recus = conn.stats().udp_rx.datagrams;
    let mut depuis = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let maintenant = conn.stats().udp_rx.datagrams;
        if maintenant != recus {
            recus = maintenant;
            depuis = Instant::now();
        } else if depuis.elapsed() >= SILENCE {
            return Raison::Silence;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::essai::{certificat, client, client_avec, jusqu_a, patienter, Jeu};
    use std::net::SocketAddr;

    /// Un relais seul à l'écoute, sans ki-chat autour.
    struct Banc {
        relais: Arc<Relais>,
        addr: SocketAddr,
        changements: Arc<AtomicUsize>,
    }

    const HOTE_ID: UserId = 1;

    fn banc() -> Banc {
        let relais = Arc::new(Relais::default());
        let changements = Arc::new(AtomicUsize::new(0));
        let (cert, cle) = certificat();
        let endpoint = crate::quic::ouvrir(SocketAddr::from(([127, 0, 0, 1], 0)), cert, cle).unwrap();
        let addr = endpoint.local_addr().unwrap();
        let (r, c) = (relais.clone(), changements.clone());
        tokio::spawn(async move {
            while let Some(arrivee) = endpoint.accept().await {
                let (r, c) = (r.clone(), c.clone());
                tokio::spawn(async move {
                    let Ok(conn) = arrivee.await else { return };
                    servir(&r, conn, (), |_| {
                        c.fetch_add(1, Ordering::Relaxed);
                    })
                    .await;
                });
            }
        });
        Banc { relais, addr, changements }
    }

    /// Le billet d'essai de `qui` pour la salle `id`.
    fn billet(id: u64, qui: UserId) -> [u8; 32] {
        let mut b = [id as u8; 32];
        b[0] = qui as u8;
        b
    }

    impl Banc {
        /// Une salle, des billets pour `invites` personnes (2, 3…), et l'hôte
        /// connecté.
        async fn salle(&self, id: u64, places: u8, invites: u64) -> (Arc<Salle>, Jeu) {
            let salle = self.relais.ouvrir(id, HOTE_ID, places);
            for qui in HOTE_ID..=HOTE_ID + invites {
                self.relais.inscrire(&salle, empreinte_de(&billet(id, qui)), qui);
            }
            let (hote, numero) = Jeu::entrer(self.addr, &billet(id, HOTE_ID)).await.unwrap();
            assert_eq!(numero, HOTE);
            (salle, hote)
        }

        async fn invite(&self, id: u64, qui: UserId, hote: &mut Jeu) -> (Jeu, u16) {
            let (jeu, numero) = Jeu::entrer(self.addr, &billet(id, qui)).await.unwrap();
            assert_eq!(hote.trame().await, Some((ARRIVEE, numero.to_be_bytes().to_vec())));
            (jeu, numero)
        }
    }

    fn depart(numero: u16, raison: Raison) -> Option<(u8, Vec<u8>)> {
        let [a, b] = numero.to_be_bytes();
        Some((DEPART, vec![a, b, raison as u8]))
    }

    #[test]
    fn un_seau_laisse_passer_puis_fait_attendre() {
        let t0 = Instant::now();
        let mut s = Seau::new(100.0, 300.0, t0);
        assert_eq!(s.prendre(300.0, t0), Duration::ZERO);
        assert!(!s.permet(0.0, t0));
        assert_eq!(s.prendre(100.0, t0), Duration::from_secs(1), "il doit une seconde");
        assert!(s.permet(150.0, t0), "sauf à qui l'on fait crédit");
        assert!(!s.permet(0.0, t0 + Duration::from_secs(1)));
        assert!(s.permet(0.0, t0 + Duration::from_millis(1100)));
        // L'avance ne dépasse pas son plafond, si longtemps qu'on se taise.
        assert_eq!(s.prendre(400.0, t0 + Duration::from_secs(1000)), Duration::from_secs(1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn les_paquets_vont_a_qui_ils_doivent() {
        let b = banc();
        let (salle, mut hote) = b.salle(1, 4, 3).await;
        let (mut deux, n2) = b.invite(1, 2, &mut hote).await;
        let (mut trois, n3) = b.invite(1, 3, &mut hote).await;
        assert_eq!((n2, n3), (2, 3));
        assert_eq!(salle.apercu(), Apercu { hote_la: true, finie: false, dedans: vec![1, 2, 3] });
        jusqu_a("les trois arrivées", || b.changements.load(Ordering::Relaxed) == 3).await;

        hote.paquet(0, b"a tous").await;
        hote.paquet(3, b"a toi").await;
        hote.paquet(9, b"a personne").await;
        hote.paquet(3, b"").await;
        assert_eq!(deux.paquet_recu().await, (1, b"a tous".to_vec()));
        assert_eq!(trois.paquet_recu().await, (1, b"a tous".to_vec()));
        assert_eq!(trois.paquet_recu().await, (1, b"a toi".to_vec()));
        assert_eq!(trois.paquet_recu().await, (1, vec![]));
        // L'expéditeur est écrit par le relais.
        trois.paquet(1, b"de trois").await;
        assert_eq!(hote.paquet_recu().await, (3, b"de trois".to_vec()));

        // Un départ : ce qu'il a dit d'abord, puis qu'il est parti.
        for i in 0..50u8 {
            deux.paquet(1, &[i; 300]).await;
        }
        deux.partir().await;
        for i in 0..50u8 {
            assert_eq!(hote.paquet_recu().await, (2, vec![i; 300]));
        }
        assert_eq!(hote.trame().await, depart(2, Raison::Parti));
        // Son numéro ne ressert pas.
        let (_quatre, n4) = b.invite(1, 4, &mut hote).await;
        assert_eq!(n4, 4);
    }

    /// Tous, entiers, dans l'ordre — les plus gros compris.
    #[tokio::test(flavor = "multi_thread")]
    async fn les_paquets_surs_arrivent_dans_l_ordre() {
        let b = banc();
        let (_salle, mut hote) = b.salle(1, 2, 1).await;
        let (mut invite, _) = b.invite(1, 2, &mut hote).await;
        let taille = |i: usize| [0, 1, 65_536, 700, 20_000][i % 5];
        let envoi = async {
            for i in 0..60 {
                hote.paquet(0, &vec![i as u8; taille(i)]).await;
            }
            hote
        };
        let lecture = async {
            for i in 0..60 {
                let (de, contenu) = invite.paquet_recu().await;
                assert_eq!((de, contenu.len()), (1, taille(i)));
                assert!(contenu.iter().all(|&o| o == i as u8));
            }
        };
        tokio::join!(envoi, lecture);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn les_rapides_passent_ou_se_jettent() {
        let b = banc();
        let (_salle, mut hote) = b.salle(1, 4, 2).await;
        let (deux, _) = b.invite(1, 2, &mut hote).await;
        let (trois, _) = b.invite(1, 3, &mut hote).await;
        // Trop long, trop court, ou pour qui l'on n'a pas à parler : jetés
        // sans que la connexion en souffre. Seul le bon arrive.
        for mauvais in [vec![0; RAPIDE_MAX + 1], vec![0], vec![], [&3u16.to_be_bytes()[..], b"coucou"].concat()] {
            deux.conn.send_datagram(mauvais.into()).unwrap();
        }
        deux.rapide(1, &[7; 1100]);
        assert_eq!(hote.rapide_recu().await, (2, vec![7; 1100]));
        hote.rapide(0, b"tous");
        hote.rapide(3, b"trois");
        hote.rapide(8, b"personne");
        assert_eq!(deux.rapide_recu().await, (1, b"tous".to_vec()));
        let mut recus = [trois.rapide_recu().await, trois.rapide_recu().await];
        recus.sort();
        assert_eq!(recus, [(1, b"tous".to_vec()), (1, b"trois".to_vec())]);
        assert!(deux.conn.close_reason().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn on_n_entre_pas_et_on_sait_pourquoi() {
        let b = banc();
        let salle = b.relais.ouvrir(1, HOTE_ID, 2);
        for qui in 1..=3 {
            b.relais.inscrire(&salle, empreinte_de(&billet(1, qui)), qui);
        }
        let entrer = |id, qui| {
            let billet = billet(id, qui);
            async move { Jeu::entrer(b.addr, &billet).await }
        };
        assert_eq!(entrer(1, 2).await.unwrap_err(), Raison::HotePasLa as u8);
        assert_eq!(entrer(9, 2).await.unwrap_err(), Raison::BilletInconnu as u8);
        let (mut hote, _) = entrer(1, 1).await.unwrap();
        assert_eq!(entrer(1, 1).await.unwrap_err(), Raison::BilletInconnu as u8, "celui de l'hôte a servi");
        let (_deux, _) = b.invite(1, 2, &mut hote).await;
        assert_eq!(entrer(1, 3).await.unwrap_err(), Raison::Pleine as u8);

        // Le billet d'une partie n'ouvre que la sienne.
        let (autre, mut hote_autre) = b.salle(5, 2, 1).await;
        let (_invite, numero) = b.invite(5, 2, &mut hote_autre).await;
        assert_eq!(numero, 2);
        assert_eq!(autre.apercu().dedans, [1, 2]);
        assert_eq!(salle.apercu().dedans, [1, 2]);

        hote.partir().await;
        jusqu_a("la fin de la salle", || salle.apercu().finie).await;
        assert_eq!(entrer(1, 3).await.unwrap_err(), Raison::HoteParti as u8);
        assert_eq!(entrer(1, 1).await.unwrap_err(), Raison::HoteParti as u8);
        b.relais.oublier(&salle);
        assert_eq!(entrer(1, 3).await.unwrap_err(), Raison::BilletInconnu as u8);
        assert!(!autre.apercu().finie);
    }

    /// Avant son billet, on n'est cru sur rien.
    #[tokio::test(flavor = "multi_thread")]
    async fn un_inconnu_qui_ment_est_coupe() {
        let b = banc();
        let (_salle, _hote) = b.salle(1, 4, 1).await;
        for octets in [
            vec![0, 0, 0, 0],
            vec![0, 0, 0, 34],
            vec![0xff; 4],
            // Un ENTRER trop court, un paquet avant l'heure.
            vec![0, 0, 0, 3, ENTRER, 1, 2],
            vec![0, 0, 0, 3, PAQUET, 0, 1],
        ] {
            let mut jeu = Jeu::connecter(b.addr).await;
            jeu.envoi.write_all(&octets).await.unwrap();
            assert_eq!(jeu.fermeture().await, Raison::Faute as u8, "{octets:?}");
        }
        // Une trame d'une version à venir ne gêne pas.
        let mut jeu = Jeu::connecter(b.addr).await;
        jeu.dire(0x77, &[1, 2, 3]).await;
        jeu.dire(ENTRER, &billet(1, 2)).await;
        assert_eq!(jeu.trame().await, Some((BIENVENUE, vec![0, 2])));
    }

    /// Et après, pas davantage ; mais lui seul en paie le prix.
    #[tokio::test(flavor = "multi_thread")]
    async fn la_faute_d_un_invite_ne_touche_que_lui() {
        let b = banc();
        let (_salle, mut hote) = b.salle(1, 8, 7).await;
        let (mut sage, _) = b.invite(1, 2, &mut hote).await;
        let fautes: [Vec<u8>; 6] = [
            // Un second ENTRER ; un paquet sans numéro ; une trame réservée au
            // relais ; une à l'hôte ; un paquet à un autre invité ; une
            // longueur interdite.
            [vec![0, 0, 0, 33, ENTRER], vec![0; 32]].concat(),
            vec![0, 0, 0, 2, PAQUET, 0],
            vec![0, 0, 0, 3, BIENVENUE, 0, 9],
            vec![0, 0, 0, 3, DEHORS, 0, 2],
            vec![0, 0, 0, 4, PAQUET, 0, 2, 1],
            (1 + TRAME_MAX as u32).to_be_bytes().to_vec(),
        ];
        for (qui, octets) in (3..).zip(fautes) {
            let (mut jeu, numero) = b.invite(1, qui, &mut hote).await;
            jeu.dire(0x77, b"plus tard").await;
            jeu.envoi.write_all(&octets).await.unwrap();
            assert_eq!(jeu.fermeture().await, Raison::Faute as u8, "{octets:?}");
            assert_eq!(hote.trame().await, depart(numero, Raison::Faute));
        }
        sage.paquet(1, b"je joue").await;
        assert_eq!(hote.paquet_recu().await, (2, b"je joue".to_vec()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mis_dehors_il_recoit_d_abord_ce_qui_l_attendait() {
        let b = banc();
        let (salle, mut hote) = b.salle(1, 4, 2).await;
        let (mut deux, _) = b.invite(1, 2, &mut hote).await;
        for i in 0..20u8 {
            hote.paquet(2, &[i; 10_000]).await;
        }
        hote.dire(DEHORS, &[0, 9]).await;
        hote.dire(DEHORS, &[0, 1]).await;
        hote.dire(DEHORS, &[0, 2]).await;
        hote.paquet(2, b"trop tard").await;
        assert_eq!(hote.trame().await, depart(2, Raison::MisDehors));
        for i in 0..20u8 {
            assert_eq!(deux.paquet_recu().await, (1, vec![i; 10_000]));
        }
        assert_eq!(deux.trame().await, None);
        assert_eq!(deux.fermeture().await, Raison::MisDehors as u8);
        assert_eq!(salle.apercu().dedans, [1]);
        // Son billet ressert : c'est à l'hôte de le renvoyer encore.
        let (mut deux, numero) = b.invite(1, 2, &mut hote).await;
        assert_eq!(numero, 3);
        deux.paquet(1, b"me revoila").await;
        assert_eq!(hote.paquet_recu().await, (3, b"me revoila".to_vec()));
        // Autant de fois qu'il faut, tant que la salle existe.
        deux.partir().await;
        assert_eq!(hote.trame().await, depart(3, Raison::Parti));
        assert_eq!(b.invite(1, 2, &mut hote).await.1, 4);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn l_hote_part_et_la_salle_finit() {
        let b = banc();
        let (salle, mut hote) = b.salle(1, 4, 2).await;
        let (mut deux, _) = b.invite(1, 2, &mut hote).await;
        let (mut trois, _) = b.invite(1, 3, &mut hote).await;
        for i in 0..20u8 {
            hote.paquet(0, &[i; 10_000]).await;
        }
        hote.partir().await;
        for jeu in [&mut deux, &mut trois] {
            for i in 0..20u8 {
                assert_eq!(jeu.paquet_recu().await, (1, vec![i; 10_000]));
            }
            assert_eq!(jeu.fermeture().await, Raison::HoteParti as u8);
        }
        assert_eq!(salle.apercu(), Apercu { hote_la: false, finie: true, dedans: vec![] });
    }

    /// Un hôte qui s'en va le dit de deux façons, son fil fini ou sa connexion
    /// fermée. Une seule suffit, et on n'attend pas son silence : ici, celui
    /// qui n'a fini que son fil donne encore signe de vie.
    #[tokio::test(flavor = "multi_thread")]
    async fn un_hote_parti_proprement_ne_se_fait_pas_attendre() {
        let b = banc();
        let (salle, mut hote) = b.salle(1, 4, 1).await;
        let (mut invite, _) = b.invite(1, 2, &mut hote).await;
        hote.envoi.finish().unwrap();
        assert_eq!(invite.fermeture().await, Raison::HoteParti as u8);
        assert!(salle.apercu().finie);

        let (salle, mut hote) = b.salle(2, 4, 1).await;
        let (mut invite, _) = b.invite(2, 2, &mut hote).await;
        let debut = Instant::now();
        hote.conn.close(0u32.into(), b"");
        assert_eq!(invite.fermeture().await, Raison::HoteParti as u8);
        assert!(salle.apercu().finie);
        assert!(debut.elapsed() < SILENCE, "{:?}", debut.elapsed());
    }

    /// La salle fermée d'ici : l'hôte n'a rien fait de mal, son jeu continue
    /// seul ; les invités, eux, n'ont plus d'hôte.
    #[tokio::test(flavor = "multi_thread")]
    async fn fermee_d_ici_chacun_sait_pourquoi() {
        let b = banc();
        let (salle, mut hote) = b.salle(1, 4, 1).await;
        let (mut invite, _) = b.invite(1, 2, &mut hote).await;
        invite.paquet(1, b"dernier mot").await;
        assert_eq!(hote.paquet_recu().await, (2, b"dernier mot".to_vec()));
        salle.fermer();
        assert_eq!(hote.trame().await, None, "ni DEPART ni rien : la salle finit avant");
        assert_eq!(hote.fermeture().await, Raison::Parti as u8);
        assert_eq!(invite.fermeture().await, Raison::HoteParti as u8);
        for qui in [1, 2] {
            assert_eq!(Jeu::entrer(b.addr, &billet(1, qui)).await.unwrap_err(), Raison::HoteParti as u8);
        }
    }

    /// Le même billet, une seconde fois : la même personne, à un nouveau
    /// numéro, même quand la salle est pleine. L'ancien parle sans arrêt :
    /// l'hôte ne doit plus rien entendre de lui une fois qu'il le sait parti,
    /// ni apprendre deux fois son départ.
    #[tokio::test(flavor = "multi_thread")]
    async fn revenir_remplace_l_ancienne_connexion() {
        let b = banc();
        let (salle, mut hote) = b.salle(1, 2, 1).await;
        let (mut avant, n) = b.invite(1, 2, &mut hote).await;
        let bavard = tokio::spawn(async move {
            let trame = [&[0, 0, 0, 23, PAQUET, 0, 1][..], &[7; 20]].concat();
            while avant.envoi.write_all(&trame).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            avant.fermeture().await
        });
        assert_eq!(hote.paquet_recu().await, (2, vec![7; 20]));
        let (mut apres, m) = Jeu::entrer(b.addr, &billet(1, 2)).await.unwrap();
        assert_eq!((n, m), (2, 3), "la salle est à deux places : il a repris la sienne");
        apres.paquet(1, b"me revoila").await;
        assert_eq!(patienter("la fin de l'ancien", bavard).await.unwrap(), Raison::Remplace as u8);
        assert_eq!(salle.apercu().dedans, [1, 2]);
        apres.partir().await;

        let mut vu = Vec::new();
        loop {
            let trame = hote.trame().await.unwrap();
            let fini = Some(&trame) == depart(3, Raison::Parti).as_ref();
            if trame != (PAQUET, [&[0, 2][..], &[7; 20]].concat()) || !vu.is_empty() {
                vu.push(trame);
            }
            if fini {
                break;
            }
        }
        let attendu = [
            depart(2, Raison::Remplace).unwrap(),
            (ARRIVEE, vec![0, 3]),
            (PAQUET, [&[0, 3][..], b"me revoila"].concat()),
            depart(3, Raison::Parti).unwrap(),
        ];
        assert_eq!(vu, attendu);
    }

    /// Qui a renoncé en attendant sa réponse ne prend la place de personne :
    /// il est peut-être déjà revenu par une autre connexion.
    #[tokio::test(flavor = "multi_thread")]
    async fn une_connexion_morte_ne_remplace_pas_une_vivante() {
        let b = banc();
        let (salle, mut hote) = b.salle(1, 4, 1).await;
        let (mut vivant, _) = b.invite(1, 2, &mut hote).await;
        let morte = Jeu::connecter(b.addr).await;
        morte.conn.close(0u32.into(), b"");
        let refus = b.relais.entrer(&empreinte_de(&billet(1, 2)), &morte.conn).err();
        assert_eq!(refus, Some(Raison::Parti));
        vivant.paquet(1, b"toujours la").await;
        assert_eq!(hote.paquet_recu().await, (2, b"toujours la".to_vec()));
        assert_eq!(salle.apercu().dedans, [1, 2]);
    }

    /// Le billet de l'hôte ne sert qu'une fois, comptée à partir de
    /// BIENVENUE : une connexion restée en chemin ne l'use pas.
    #[tokio::test(flavor = "multi_thread")]
    async fn le_billet_de_l_hote_s_use_a_bienvenue() {
        let b = banc();
        let salle = b.relais.ouvrir(1, HOTE_ID, 4);
        for qui in 1..=2 {
            b.relais.inscrire(&salle, empreinte_de(&billet(1, qui)), qui);
        }
        // Il n'accepte pas un octet dans son fil : BIENVENUE ne peut pas partir.
        let en_chemin = || async {
            let bouche = client_avec(Some(ki_protocol::ALPN_SALLE), |t| {
                t.stream_receive_window(VarInt::from_u32(0));
                t.keep_alive_interval(Some(Duration::from_secs(1)));
            });
            let mut jeu = Jeu::par(bouche, b.addr).await;
            jeu.dire(ENTRER, &billet(1, HOTE_ID)).await;
            jeu
        };
        let place = || salle.etat.lock().unwrap().hote.is_some();
        // La première se perd ; la salle attend toujours son hôte.
        let premiere = en_chemin().await;
        jusqu_a("la première placée", place).await;
        assert_eq!(salle.apercu(), Apercu { hote_la: false, finie: false, dedans: vec![] });
        assert_eq!(Jeu::entrer(b.addr, &billet(1, 2)).await.unwrap_err(), Raison::HotePasLa as u8);
        premiere.conn.close(0u32.into(), b"");
        jusqu_a("la première oubliée", || !place()).await;
        assert!(!salle.apercu().finie);
        // La deuxième traîne encore quand la troisième arrive.
        let mut deuxieme = en_chemin().await;
        jusqu_a("la deuxième placée", place).await;
        let (mut hote, numero) = Jeu::entrer(b.addr, &billet(1, HOTE_ID)).await.unwrap();
        assert_eq!(numero, HOTE);
        assert_eq!(deuxieme.fermeture().await, Raison::Remplace as u8);
        // Celle-ci a eu son BIENVENUE : le billet a servi, et l'invité refusé
        // tout à l'heure entre avec le sien.
        assert_eq!(Jeu::entrer(b.addr, &billet(1, HOTE_ID)).await.unwrap_err(), Raison::BilletInconnu as u8);
        assert_eq!(b.invite(1, 2, &mut hote).await.1, 2);
    }

    /// On fait attendre qui revient sans arrêt, mais toujours moins que les 6
    /// secondes au bout desquelles son jeu renonce.
    #[tokio::test]
    async fn revenir_sans_arret_fait_attendre_mais_pas_trop() {
        let relais = Relais::default();
        let salle = relais.ouvrir(1, HOTE_ID, 4);
        let b = empreinte_de(&billet(1, 2));
        relais.inscrire(&salle, b, 2);
        let attendre = || relais.reconnaitre(&b).unwrap().attendre;
        for _ in 0..RETOURS_AVANCE as usize {
            assert_eq!(attendre(), Duration::ZERO);
        }
        let mut pire = Duration::ZERO;
        for _ in 0..50 {
            pire = pire.max(attendre());
        }
        assert_eq!(pire, RETOUR_ATTENTE_MAX);
        assert!(pire * 2 <= SILENCE, "il faut encore le temps de l'aller et retour");
    }

    /// Un billet reconnu ne tient plus la place d'un inconnu pendant qu'il
    /// attend son tour, et une seule connexion attend par billet.
    #[tokio::test(flavor = "multi_thread")]
    async fn attendre_son_tour_ne_prend_la_place_de_personne() {
        let b = banc();
        let (salle, mut hote) = b.salle(1, 4, 1).await;
        let sien = empreinte_de(&billet(1, 2));
        while b.relais.reconnaitre(&sien).unwrap().attendre < RETOUR_ATTENTE_MAX {}
        let mut premier = Jeu::connecter(b.addr).await;
        premier.dire(ENTRER, &billet(1, 2)).await;
        jusqu_a("le premier attend", || {
            let etat = salle.etat.lock().unwrap();
            etat.billets[&sien].en_attente.as_ref().is_some_and(|r| !r.is_closed())
        })
        .await;
        jusqu_a("sa place rendue", || b.relais.sans_billet.en_attente(b.addr.ip()) == 0).await;
        let (_second, numero) = b.invite(1, 2, &mut hote).await;
        assert_eq!(premier.fermeture().await, Raison::Remplace as u8);
        assert_eq!((numero, salle.apercu().dedans), (2, vec![1, 2]));
    }

    /// Une vingtaine d'adresses se pressent à la porte des jeux sans montrer de
    /// billet : qui en a un entre quand même.
    #[tokio::test(flavor = "multi_thread")]
    async fn la_porte_des_jeux_reste_ouverte_a_qui_a_un_billet() {
        let b = banc();
        let (_salle, mut hote) = b.salle(1, 4, 1).await;
        let mut foule = Vec::new();
        for n in 1..=20 {
            let ip = std::net::Ipv4Addr::new(203, 0, 113, n).into();
            while let Some(place) = b.relais.sans_billet.entrer(ip) {
                foule.push(place);
            }
        }
        assert!(foule.len() as u32 >= SANS_BILLET_MAX / 2);
        b.invite(1, 2, &mut hote).await;
    }

    /// Un billet annulé met son porteur dehors, et ne vaut plus rien ; celui
    /// de l'hôte ferme la salle.
    #[tokio::test(flavor = "multi_thread")]
    async fn un_billet_raye_met_dehors_aussitot() {
        let b = banc();
        let (salle, mut hote) = b.salle(1, 4, 2).await;
        let (mut deux, _) = b.invite(1, 2, &mut hote).await;
        let (mut trois, _) = b.invite(1, 3, &mut hote).await;
        b.relais.rayer(&salle, &empreinte_de(&billet(1, 2)), 2);
        assert_eq!(deux.fermeture().await, Raison::MisDehors as u8);
        assert_eq!(hote.trame().await, depart(2, Raison::MisDehors));
        assert_eq!(Jeu::entrer(b.addr, &billet(1, 2)).await.unwrap_err(), Raison::BilletInconnu as u8);
        b.relais.rayer(&salle, &empreinte_de(&billet(1, 1)), 1);
        assert_eq!(hote.fermeture().await, Raison::Parti as u8);
        assert_eq!(trois.fermeture().await, Raison::HoteParti as u8);
        assert_eq!(Jeu::entrer(b.addr, &billet(1, 1)).await.unwrap_err(), Raison::BilletInconnu as u8);
    }

    /// Qui ne lit pas ce qu'on lui envoie finit par sortir ; les autres ont
    /// tout reçu.
    #[tokio::test(flavor = "multi_thread")]
    async fn un_lecteur_trop_lent_sort_seul() {
        let b = banc();
        let (_salle, mut hote) = b.salle(1, 4, 2).await;
        // Il n'accepte que peu d'avance, et ne lira rien.
        let sourd = client_avec(Some(ki_protocol::ALPN_SALLE), |t| {
            t.stream_receive_window(VarInt::from_u32(32 * 1024));
            t.keep_alive_interval(Some(Duration::from_secs(1)));
        });
        let mut sourd = Jeu::par(sourd, b.addr).await;
        sourd.dire(ENTRER, &billet(1, 2)).await;
        assert_eq!(hote.trame().await, Some((ARRIVEE, vec![0, 2])));
        let (mut trois, _) = b.invite(1, 3, &mut hote).await;
        let paquets = 2 + ATTENTE_MAX / 65_536 + 8;
        let envoi = async {
            for _ in 0..paquets {
                hote.paquet(0, &[1; 65_536]).await;
            }
            assert_eq!(hote.trame().await, depart(2, Raison::TropLent));
            hote
        };
        let lecture = async {
            for _ in 0..paquets {
                assert_eq!(trois.paquet_recu().await.1.len(), 65_536);
            }
        };
        tokio::join!(envoi, lecture);
        assert_eq!(sourd.fermeture().await, Raison::TropLent as u8);
    }

    /// Un invité qui inonde est retenu chez lui : le paquet d'un autre passe
    /// bien avant la fin de l'inondation.
    #[tokio::test(flavor = "multi_thread")]
    async fn un_bavard_ne_gene_que_lui() {
        let b = banc();
        let (_salle, mut hote) = b.salle(1, 4, 2).await;
        let (mut bavard, _) = b.invite(1, 2, &mut hote).await;
        let (mut sage, _) = b.invite(1, 3, &mut hote).await;
        let inondation = tokio::spawn(async move {
            for _ in 0..64 {
                bavard.paquet(1, &[0; 32_768]).await;
            }
        });
        // Le bavard a commencé.
        assert_eq!(hote.paquet_recu().await.0, 2);
        sage.paquet(1, b"a mon tour").await;
        let mut du_bavard = 1;
        while hote.paquet_recu().await.0 == 2 {
            du_bavard += 1;
        }
        assert!(du_bavard < 32, "{du_bavard} paquets sur 64 sont passés devant");
        inondation.abort();
    }

    /// Les jeux sans billet ont leur nombre à eux, et leur temps.
    #[tokio::test(flavor = "multi_thread")]
    async fn sans_billet_on_ne_reste_pas() {
        let b = banc();
        let (_salle, mut hote) = b.salle(1, 4, 1).await;
        let mut muets = Vec::new();
        for _ in 0..SANS_BILLET_PAR_IP {
            muets.push(Jeu::connecter(b.addr).await);
        }
        let attendent = || b.relais.sans_billet.en_attente(b.addr.ip());
        jusqu_a("tous comptés", || attendent() == SANS_BILLET_PAR_IP).await;
        let refus = Jeu::entrer(b.addr, &billet(1, 2)).await.unwrap_err();
        assert_eq!(refus, Raison::Silence as u8, "la partie, elle, n'est pas pleine");
        // Leur délai passé, la porte se rouvre d'elle-même.
        assert_eq!(muets.pop().unwrap().fermeture().await, Raison::Silence as u8);
        jusqu_a("la porte rouverte", || attendent() == 0).await;
        b.invite(1, 2, &mut hote).await;
    }

    /// Plus un signe de vie, et le jeu ne l'avait pas dit à QUIC : le relais
    /// s'en aperçoit seul.
    #[tokio::test(flavor = "multi_thread")]
    async fn un_silence_se_remarque() {
        let b = banc();
        let (_salle, mut hote) = b.salle(1, 4, 1).await;
        let muet = client_avec(Some(ki_protocol::ALPN_SALLE), |t| {
            t.max_idle_timeout(Some(Duration::from_secs(60).try_into().unwrap()));
            t.keep_alive_interval(None);
        });
        let mut muet = Jeu::par(muet, b.addr).await;
        muet.dire(ENTRER, &billet(1, 2)).await;
        assert_eq!(hote.trame().await, Some((ARRIVEE, vec![0, 2])));
        assert_eq!(hote.trame().await, depart(2, Raison::Silence));
        assert_eq!(muet.fermeture().await, Raison::Silence as u8);
        // Son jeu avait planté : il revient, avec le même billet.
        assert_eq!(b.invite(1, 2, &mut hote).await.1, 3);
        // L'hôte, qui se tait aussi mais donne signe de vie, est toujours là.
        assert!(hote.conn.close_reason().is_none());
    }

    /// Rien ne reste compté quand tout le monde est parti.
    #[tokio::test(flavor = "multi_thread")]
    async fn ce_qui_attendait_est_rendu() {
        let b = banc();
        let (_salle, mut hote) = b.salle(1, 4, 1).await;
        let (invite, _) = b.invite(1, 2, &mut hote).await;
        for _ in 0..10 {
            hote.paquet(0, &[1; 65_536]).await;
        }
        drop(invite);
        hote.partir().await;
        patienter("la fermeture", hote.conn.closed()).await;
        jusqu_a("les comptes à zéro", || b.relais.attente.load(Ordering::Relaxed) == 0).await;
        let _ = client(None, Duration::from_secs(5));
    }
}
