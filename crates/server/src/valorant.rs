//! Le compte Riot des membres et leur fiche VALORANT, par HenrikDev.
//!
//! Un membre lie son Riot ID (« Pseudo#TAG ») ; le serveur le résout par
//! l'API HenrikDev et garde une fiche à jour — rang courant et pic,
//! derniers mouvements de RR, derniers matchs résumés — que les autres
//! consultent d'un clic droit. Tout passe par ici, et par ici seulement :
//! la clé d'API ne quitte jamais le serveur, et le client ne parle jamais
//! à HenrikDev. Le Riot ID ne sert qu'à la liaison : ensuite le compte se
//! lit par son puuid (`/by-puuid/`), qui ne change jamais — un membre
//! qui se renomme chez Riot est suivi, et son lien avec lui.
//!
//! **Budget.** La clé « Basic » autorise trente requêtes par minute, pour
//! tout le groupe. Un fil unique sert les demandes l'une après l'autre et
//! s'arrête de lui-même à vingt par minute glissante — les dix restantes
//! sont la marge. Ouvrir une fiche ne coûte rien : elle vient du cache.
//! Seules une liaison (sept requêtes : le compte, la fiche, ses médailles,
//! et deux de rattrapage dans les archives de HenrikDev) et un
//! rafraîchissement (trois, et une quatrième pour les médailles quand un
//! match est nouveau ou qu'elles ont vieilli) touchent l'API, et les
//! rafraîchissements s'espacent d'une demi-heure par membre, en ligne
//! seulement.
//!
//! **Ce qu'on garde.** La ligne du membre dans chaque match — jamais celles
//! des neuf autres, qui ne sont pas du serveur. Depuis 0.1.40 la fiche
//! **s'accumule** : chaque rafraîchissement ne rapporte que les cinq
//! derniers matchs, mais [`fusionner`] les range sous les anciens, jusqu'à
//! soixante matchs et cent points de RR par membre — sans une requête de
//! plus. Et de chaque match on lit les manches (`rounds[]`, `kills[]`,
//! déjà téléchargés) pour en tirer la ligne du membre manche par manche :
//! premiers sangs, KAST, multi-kills, clutchs, poses. Deux fichiers sous
//! `data/valorant/` : `comptes.json` (qui a lié quoi) et `fiches.json`
//! (les fiches), écrits par [`crate::store::write_atomic`].
//!
//! **Sans clé**, tout est simplement absent : `KI_HENRIK_KEY` vide et
//! pas de `data/henrik.key` → le service dit non aux liaisons, les fiches
//! déjà en cache restent lisibles, rien ne casse.
//!
//! **Le fil de jeu.** Quand un membre sort d'une partie (sa présence passe
//! d'« en jeu » à autre chose), sa fiche est relue au bout de 75 s — le
//! temps que HenrikDev voie le match — et jusqu'à trois fois. Un match qui
//! n'a jamais été annoncé l'est dans le salon choisi par l'admin : le
//! résultat, sa ligne, ses RR. Les coéquipiers du groupe sont reconnus à
//! leur puuid dans le même match : leur fiche est relue aussitôt et
//! l'annonce les attend, deux minutes au plus, pour ne faire qu'un
//! message. Ce qui a été annoncé est noté dans `fil.json`, sinon chaque
//! redémarrage rejouerait la soirée.
//!
//! **Sobriété (0.1.43).** Les soirées coûtaient plus que le régime établi :
//! un 5-stack classé valait 27 requêtes au lieu de 15, un hoquet du
//! client Riot en pleine partie en valait 9 pour rien. Depuis, tout
//! rafraîchissement passe par [`Fil::pousser`], qui ne met pas deux fois
//! le même membre en file ni ne double une relance programmée ; la fin de
//! partie est **qualifiée** — pas de relance sous trois minutes de jeu ni
//! en personnalisée, trois relances seulement pour une file qui s'annonce
//! (compétitive, non classée, swiftplay, Premier), une sinon, et une
//! reprise de partie annule la relance qui n'a pas encore tiré ; un 429
//! gèle le seau pour tout le fil le temps que HenrikDev demande
//! (`Retry-After`) et ne nourrit plus de relance ; et chaque requête est
//! comptée par motif et par point d'API, les soixante dernières gardées
//! en anneau, pour que `/diag-resume` dise *pourquoi* on a appelé.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ki_protocol::{
    BilanMembre, CompteJoue, CompteLocal, CompteMedaille, DetailManches, EquipePremier, FicheMembre, FicheValorant,
    JoueurSoiree, JourDeJeu, MaitriseAgent, MaitriseAgents, MatchEsport, MatchResume, Medaille, MedailleGagnee, Medailles,
    MedaillesDuMatch, MonCompte, PartieSoiree, PisteMaitrise, PointRR, PremierLu, RangValorant, SaisonPremier, ServerMsg,
    StatsSaison, UserId, SOIREE_MAX_MS, SOIREE_PARTIES_MAX, STATS_MAX_BYTES,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Requêtes tolérées par minute glissante — sous les trente de la clé.
const BUDGET_PAR_MINUTE: usize = 20;
/// Ce qu'un rafraîchissement rapporte : le `take` sur `v2/mmr-history`
/// (l'API en rend une vingtaine) et la taille de la requête `v4/matches`
/// — cinq, parce qu'un match pèse de 300 Ko à 1 Mo sous un timeout de
/// vingt secondes, et que la fiche accumule de toute façon.
const HISTORIQUE_MAX: usize = 20;
const MATCHS_MAX: usize = 5;
/// Ce que la fiche accumule au fil des rafraîchissements.
const MATCHS_GARDES: usize = 60;
const HISTORIQUE_GARDES: usize = 100;
/// Matchs et points par membre du résumé envoyé à la page du groupe, du
/// plus riche au plus maigre : part le premier palier dont la ligne tient
/// sous le budget. Cinq fiches pleines ont ainsi leurs trente derniers
/// matchs pour l'onglet Matchs, dix en ont dix, quarante trois ; (5, 10)
/// était le seul palier avant V9.3.
const PALIERS_RESUME: [(usize, usize); 7] = [(30, 30), (20, 20), (10, 10), (MATCHS_MAX, 10), (3, 6), (1, 3), (0, 0)];
/// Le rattrapage à la liaison, une fois par membre : ce que HenrikDev a
/// archivé de lui (`stored-matches`, `stored-mmr-history`).
const RATTRAPAGE_MATCHS: usize = 60;
const RATTRAPAGE_POINTS: usize = 100;
/// Les médailles (accolades de HenrikDev) se relisent quand un match est
/// nouveau, ou à défaut quand elles ont cet âge : elles ne bougent qu'en
/// jouant, et chaque lecture coûte une requête du budget du groupe.
const MEDAILLES_FRAICHEUR: Duration = Duration::from_secs(12 * 3600);
/// Des médailles lues moins de dix minutes après la fin du dernier match
/// se relisent une fois passé ce délai : HenrikDev (son cache, ou Riot qui
/// tarde) n'avait peut-être pas encore celles de ce match.
const MEDAILLES_MARGE: Duration = Duration::from_secs(10 * 60);
/// Après une lecture de médailles ratée — HenrikDev qui ne les sert pas,
/// ou pas pour ce compte —, le rafraîchissement n'en retente pas avant ce
/// délai : sinon chacun coûterait une requête de plus pour rien.
const MEDAILLES_REPIT: Duration = Duration::from_secs(2 * 3600);
/// La maîtrise des agents et l'équipe Premier (HenrikDev 4.10) se relisent
/// à cet âge : elles bougent lentement, et l'équipe Premier coûte des
/// requêtes à Riot à chaque lecture (HenrikDev ne la garde pas en cache).
const SUPPLEMENTS_FRAICHEUR: Duration = Duration::from_secs(12 * 3600);
/// Après une lecture ratée de l'une ou de l'autre, pas de nouvel essai
/// avant ce délai.
const SUPPLEMENTS_REPIT: Duration = Duration::from_secs(2 * 3600);
/// Fenêtre d'échange du KAST : ma mort vengée dans les 5 s compte.
const ECHANGE_MS: u64 = 5_000;
/// Un jour, en millisecondes.
const JOUR_MS: u64 = 86_400_000;
const BASE: &str = "https://api.henrikdev.xyz";
/// Par match, les autres membres liés qui y jouaient, chacun avec sa
/// ligne lue dans ce même match.
type CoMembres = Vec<(String, Vec<(UserId, MatchResume)>)>;
/// Le pseudo sous lequel le serveur poste le fil de jeu.
pub const PSEUDO_DU_FIL: &str = "VALORANT";
/// Les modes annoncés ; les modes d'arcade feraient du bruit pour rien.
const MODES_ANNONCES: [&str; 4] = ["Compétitif", "Non classé", "Partie rapide", "Premier"];
/// Un match fini depuis plus longtemps que ça ne s'annonce plus : après
/// une panne, le fil ne rejoue pas la soirée.
const ANNONCE_AGE_MAX: Duration = Duration::from_secs(6 * 3600);
/// Combien de temps une annonce attend les coéquipiers du groupe.
const ANNONCE_ATTENTE: Duration = Duration::from_secs(120);
/// Après une fin de partie, HenrikDev met quelques minutes à voir le
/// match : la fiche est relue après ce délai, jusqu'à `RELANCES_MAX` fois
/// pour une file qui s'annonce, une seule fois pour les autres (le
/// combat à mort finit dans la fiche au périodique, rien à annoncer).
const RELANCE_DELAI: Duration = Duration::from_secs(75);
const RELANCES_MAX: u32 = 3;
const RELANCES_SANS_ANNONCE: u32 = 1;
/// Les files dont un match s'annonce — les mêmes que [`MODES_ANNONCES`],
/// vues du client Riot (sans le préfixe `console_`).
const FILES_ANNONCEES: [&str; 4] = ["competitive", "unrated", "swiftplay", "premier"];
/// Une partie plus courte que ça n'en est pas une : un hoquet du client
/// Riot, un remake, un plantage. Pas de relance, le périodique verra.
const PARTIE_MIN: Duration = Duration::from_secs(3 * 60);
/// Une fiche relue il y a moins d'une minute ne se relit pas pour un
/// périodique — une relance ou un co-membre passent outre (voir
/// [`relecture_inutile`]).
const FRAICHEUR: Duration = Duration::from_secs(60);
/// Après un échec, pas de nouvel essai périodique avant ce délai —
/// qu'il y ait une fiche ou non.
const ECHEC_ATTENTE: Duration = Duration::from_secs(30 * 60);
/// Un 429 sans `Retry-After` gèle le seau autant ; avec, jamais plus que
/// le plafond — l'en-tête vient du réseau, il ne commande pas le fil
/// pour l'après-midi.
const GEL_DEFAUT: Duration = Duration::from_secs(30);
const GEL_MAX: Duration = Duration::from_secs(5 * 60);
/// Les requêtes gardées en anneau pour le diagnostic, et les minutes
/// d'histoire du pic.
const JOURNAL_REQUETES: usize = 60;
const PIC_MINUTES: u64 = 60;
/// Identifiants de matchs gardés par membre dans `fil.json` — plus que
/// les soixante d'une fiche, puisque `connaitre` y verse la fiche entière.
const ANNONCES_GARDEES: usize = 80;
/// Le calendrier esport se relit toutes les heures, et l'on en garde
/// autant de matchs.
const ESPORTS_AGE: Duration = Duration::from_secs(3600);
const ESPORTS_MAX: usize = 20;

/// Le compte Riot lié à un membre, tel que HenrikDev l'a résolu.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompteRiot {
    pub nom: String,
    pub tag: String,
    pub puuid: String,
    /// L'affinité HenrikDev : eu, na, ap, kr, latam, br.
    pub region: String,
    /// pc ou console.
    pub plateforme: String,
    /// Liaison, en millisecondes Unix.
    pub depuis: u64,
}

impl CompteRiot {
    pub fn riot_id(&self) -> String {
        format!("{}#{}", self.nom, self.tag)
    }

    /// La fin des chemins HenrikDev qui le désignent par son puuid
    /// (`/valorant/v3/by-puuid/mmr/<ceci>`) : région, plateforme, puuid.
    /// Le puuid ne change jamais, le Riot ID si : un compte renommé reste
    /// lisible, et un Riot ID repris par quelqu'un d'autre ne lui ouvre
    /// pas la fiche du membre.
    fn par_puuid(&self) -> String {
        format!("{}/{}/{}", self.region, self.plateforme, enc(&self.puuid))
    }
}

/// La réponse parle-t-elle d'un autre compte que `puuid` ? Seulement si
/// elle le dit (`data.account.puuid`) : une réponse muette sur son
/// compte n'est pas suspecte, l'appel par puuid l'a déjà désigné.
fn autre_compte(reponse: &Value, puuid: &str) -> bool {
    reponse["data"]["account"]["puuid"]
        .as_str()
        .is_some_and(|p| !p.eq_ignore_ascii_case(puuid))
}

/// Le Riot ID que la réponse donne au compte (`data.account`), s'il est
/// complet et plausible : c'est par lui qu'un renommage se voit, sans
/// requête de plus. Un nom vide, trop long ou à caractère de contrôle
/// n'est pas un Riot ID — on garde celui qu'on avait.
fn riot_id_lu(reponse: &Value) -> Option<(String, String)> {
    let plausible =
        |s: &str, max: usize| !s.is_empty() && s.chars().count() <= max && !s.contains('#') && !s.chars().any(char::is_control);
    let compte = &reponse["data"]["account"];
    let nom = compte["name"].as_str().map(str::trim).filter(|n| plausible(n, 32))?;
    let tag = compte["tag"].as_str().map(str::trim).filter(|t| plausible(t, 10))?;
    Some((nom.to_string(), tag.to_string()))
}

/// Ce que le fil HenrikDev a à faire.
enum Travail {
    Lier {
        user_id: UserId,
        nom: String,
        tag: String,
    },
    /// `motif` : pourquoi on relit — la énième relance après une fin de
    /// partie, le périodique, un co-membre reconnu. Le fil le compte, et
    /// s'en sert pour savoir s'il faut relire encore.
    Rafraichir {
        user_id: UserId,
        motif: Motif,
    },
    /// Le calendrier esport.
    Esports,
}

/// Pourquoi une requête part : c'est ce que le diagnostic compte, et ce
/// qui départage deux demandes pour le même membre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Motif {
    /// La demi-heure est passée.
    Periodique,
    /// La énième relecture après une fin de partie (`essai` de 0), sur
    /// `max` au plus.
    Relance { essai: u32, max: u32 },
    /// Reconnu dans le match d'un autre membre.
    CoMembre,
    /// Une liaison.
    Liaison,
    /// Le calendrier esport.
    Esports,
}

impl Motif {
    /// L'essai en cours s'il s'agit d'une relance.
    fn relance(self) -> Option<u32> {
        match self {
            Motif::Relance { essai, .. } => Some(essai),
            _ => None,
        }
    }

    /// Ce qu'une demande dit de plus qu'une autre : une relance sait
    /// qu'il y a un match à trouver, un co-membre sait qu'il y a une
    /// annonce qui attend, le périodique ne sait rien.
    fn poids(self) -> u8 {
        match self {
            Motif::Periodique => 0,
            Motif::CoMembre => 1,
            Motif::Relance { .. } => 2,
            Motif::Liaison | Motif::Esports => 3,
        }
    }

    /// Sa case dans les compteurs.
    fn indice(self) -> usize {
        match self {
            Motif::Periodique => 0,
            Motif::Relance { .. } => 1,
            Motif::CoMembre => 2,
            Motif::Liaison => 3,
            Motif::Esports => 4,
        }
    }

    const NOMS: [&'static str; 5] = ["périodique", "relance", "co-membre", "liaison", "esport"];

    fn nom(self) -> String {
        match self {
            Motif::Relance { essai, max } => format!("relance {}/{max}", essai + 1),
            autre => Self::NOMS[autre.indice()].to_string(),
        }
    }
}

/// Le point d'API HenrikDev touché, reconnu au chemin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PointApi {
    Mmr,
    History,
    Matches,
    Account,
    Stored,
    Esports,
    Medailles,
    Maitrise,
    Premier,
    Autre,
}

impl PointApi {
    /// Le point d'API est le troisième segment du chemin
    /// (`/valorant/v3/mmr/…`), le quatrième derrière `by-puuid`
    /// (`/valorant/v3/by-puuid/mmr/…`) — jamais une sous-chaîne : le Riot
    /// ID qui suit vient d'un membre, et un membre peut s'appeler « mmr ».
    fn de(chemin: &str) -> Self {
        let mut segments = chemin.split('/').skip(3);
        let segment = match segments.next() {
            Some("by-puuid") => segments.next(),
            autre => autre,
        };
        let segment = segment.and_then(|s| s.split('?').next()).unwrap_or("");
        match segment {
            "mmr" => PointApi::Mmr,
            "mmr-history" => PointApi::History,
            "matches" => PointApi::Matches,
            "account" => PointApi::Account,
            "stored-matches" | "stored-mmr-history" => PointApi::Stored,
            "esports" => PointApi::Esports,
            "accolades" => PointApi::Medailles,
            "agent-mastery" => PointApi::Maitrise,
            "premier" => PointApi::Premier,
            _ => PointApi::Autre,
        }
    }

    fn indice(self) -> usize {
        match self {
            PointApi::Mmr => 0,
            PointApi::History => 1,
            PointApi::Matches => 2,
            PointApi::Account => 3,
            PointApi::Stored => 4,
            PointApi::Esports => 5,
            PointApi::Medailles => 6,
            PointApi::Maitrise => 7,
            PointApi::Premier => 8,
            PointApi::Autre => 9,
        }
    }

    const NOMS: [&'static str; 10] =
        ["mmr", "history", "matches", "account", "stored", "esports", "accolades", "agent-mastery", "premier", "autre"];

    fn nom(self) -> &'static str {
        Self::NOMS[self.indice()]
    }
}

/// Une requête telle que l'anneau du diagnostic la garde.
#[derive(Debug, Clone, Copy)]
struct Requete {
    ms: u64,
    motif: Motif,
    point: PointApi,
    /// 0 : pas de réponse (réseau, délai).
    code: u16,
    duree_ms: u32,
}

/// Ce que HenrikDev a coûté depuis le démarrage — lisible dans le résumé
/// des diagnostics : les totaux, le détail par motif et par point d'API,
/// les soixante dernières requêtes, et de quoi dire le pic par minute de
/// la dernière heure.
#[derive(Default)]
struct Compteurs {
    requetes: AtomicU64,
    refus_429: AtomicU64,
    dernier_429_ms: AtomicU64,
    erreurs: AtomicU64,
    derniere_ms: AtomicU64,
    par_motif: [AtomicU64; 5],
    par_point: [AtomicU64; PointApi::NOMS.len()],
    journal: Mutex<VecDeque<Requete>>,
    /// Par minute Unix : combien de requêtes — soixante minutes gardées.
    par_minute: Mutex<VecDeque<(u64, u32)>>,
}

impl Compteurs {
    /// Note une requête partie, où qu'elle aboutisse.
    fn noter(&self, r: Requete) {
        self.requetes.fetch_add(1, Ordering::Relaxed);
        self.derniere_ms.store(r.ms, Ordering::Relaxed);
        self.par_motif[r.motif.indice()].fetch_add(1, Ordering::Relaxed);
        self.par_point[r.point.indice()].fetch_add(1, Ordering::Relaxed);
        // Un 404 n'est pas une erreur de HenrikDev : c'est un Riot ID mal
        // écrit.
        if r.code == 429 {
            self.refus_429.fetch_add(1, Ordering::Relaxed);
            self.dernier_429_ms.store(r.ms, Ordering::Relaxed);
        } else if r.code != 200 && r.code != 404 {
            self.erreurs.fetch_add(1, Ordering::Relaxed);
        }
        let mut journal = self.journal.lock().unwrap();
        journal.push_back(r);
        while journal.len() > JOURNAL_REQUETES {
            journal.pop_front();
        }
        let minute = r.ms / 60_000;
        let mut par_minute = self.par_minute.lock().unwrap();
        match par_minute.back_mut() {
            Some((m, n)) if *m == minute => *n = n.saturating_add(1),
            _ => par_minute.push_back((minute, 1)),
        }
        while par_minute
            .front()
            .is_some_and(|(m, _)| minute.saturating_sub(*m) >= PIC_MINUTES)
        {
            par_minute.pop_front();
        }
    }

    /// Le pic : la minute la plus chargée de la dernière heure.
    fn pic(&self, maintenant: u64) -> u32 {
        let minute = maintenant / 60_000;
        self.par_minute
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| minute.saturating_sub(*m) < PIC_MINUTES)
            .map(|(_, n)| *n)
            .max()
            .unwrap_or(0)
    }
}

/// La ligne d'un membre dans un match annoncé, avec ses RR après coup
/// quand c'est du classé : la variation, et le rang qui en résulte.
#[derive(Debug, Clone, PartialEq)]
pub struct LigneAnnonce {
    pub user_id: UserId,
    pub resume: MatchResume,
    pub rr: Option<(i32, RangValorant)>,
    /// Ses médailles du match, quand son client les a envoyées à temps.
    pub medailles: Vec<MedailleGagnee>,
}

/// Un match à annoncer : les lignes des membres du groupe qui y étaient.
#[derive(Debug, Clone, PartialEq)]
pub struct Annonce {
    pub match_id: String,
    pub lignes: Vec<LigneAnnonce>,
}

/// Une annonce qui attend ses coéquipiers.
struct Attente {
    depuis: Instant,
    lignes: Vec<LigneAnnonce>,
    attendus: BTreeSet<UserId>,
}

/// Une relecture programmée après une fin de partie : quand, la énième,
/// et combien au plus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Relance {
    quand: Instant,
    essai: u32,
    max: u32,
}

/// Le fil de jeu : ce qui a été annoncé, ce qui attend, ce qui doit être
/// relu — et ce qui l'est déjà, pour ne pas le demander deux fois.
///
/// Verrous, dans cet ordre quand il en faut plusieurs : `annonces`,
/// `en_attente`, `vus_par_autrui`, `en_file`, `relances`.
#[derive(Default)]
struct Fil {
    /// Les matchs déjà annoncés (ou connus à la liaison), par membre.
    annonces: Mutex<BTreeMap<UserId, VecDeque<String>>>,
    en_attente: Mutex<BTreeMap<String, Attente>>,
    /// Les matchs notés dans `annonces` pour un membre parce qu'un
    /// coéquipier les a lus pour lui : sa ligne est dans l'annonce, sa
    /// propre fiche ne les a pas encore. Quand elle les a, sa ligne prend
    /// ses RR si l'annonce attend encore, et sa relance de fin de partie
    /// les compte comme trouvés.
    vus_par_autrui: Mutex<BTreeMap<UserId, BTreeSet<String>>>,
    /// Relectures programmées après une fin de partie.
    relances: Mutex<BTreeMap<UserId, Relance>>,
    /// Les rafraîchissements en file, par membre, avec le motif le plus
    /// informatif reçu : c'est ce que le fil lit en commençant.
    en_file: Mutex<BTreeMap<UserId, Motif>>,
    /// Les liaisons en file : un double clic n'en fait pas deux.
    liaisons_en_file: Mutex<BTreeSet<UserId>>,
    /// Le dernier échec par membre, en millisecondes Unix : pas de nouvel
    /// essai périodique avant [`ECHEC_ATTENTE`], fiche ou pas.
    derniere_tentative: Mutex<BTreeMap<UserId, u64>>,
}

/// Ce qu'il rapporte, à relayer aux clients.
pub enum Resultat {
    Liaison {
        user_id: UserId,
        ok: bool,
        message: String,
        riot_id: Option<String>,
    },
    Fiche {
        user_id: UserId,
        /// La relecture a apporté du neuf : une partie, un rang, des RR, un
        /// Riot ID, des médailles… Sinon personne n'a à le savoir — chaque
        /// membre lié en ligne est relu toutes les trente minutes, et un avis
        /// à chaque fois faisait tout redemander à ceux qui ont la page
        /// ouverte, ki-chat réduit derrière le jeu compris.
        neuf: bool,
    },
}

struct Etat {
    dossier: PathBuf,
    comptes: Mutex<BTreeMap<UserId, CompteRiot>>,
    fiches: Mutex<BTreeMap<UserId, FicheValorant>>,
    fil: Fil,
    /// Le dernier récap hebdo posté, en millisecondes Unix (0 : jamais) ;
    /// `data/valorant/recap.json`.
    dernier_recap: Mutex<u64>,
    compteurs: Arc<Compteurs>,
    /// Le calendrier esport : quand il a été lu (0 : jamais), et ce qu'il
    /// contient. `en_cours` évite deux lectures à la fois.
    esports: Mutex<(u64, Vec<MatchEsport>)>,
    esports_en_cours: std::sync::atomic::AtomicBool,
    /// Les membres qui ont décoché « Ajouter mes médailles à ma fiche »,
    /// et depuis quand : le serveur n'en lit pas chez HenrikDev et n'en
    /// garde aucune. Le choix tient sans compte lié — il vaut pour la
    /// liaison à venir. `data/valorant/sans_medailles.json`.
    sans_medailles: Mutex<BTreeMap<UserId, u64>>,
    /// La dernière lecture de médailles ratée de chaque membre (ms Unix),
    /// pour [`MEDAILLES_REPIT`]. En mémoire seulement.
    medailles_ratees: Mutex<HashMap<UserId, u64>>,
    /// La dernière lecture ratée de la maîtrise ou de l'équipe Premier de
    /// chaque membre (ms Unix), pour [`SUPPLEMENTS_REPIT`]. En mémoire
    /// seulement.
    supplements_rates: Mutex<HashMap<UserId, u64>>,
    /// Une écriture du journal des parties à la fois : chacune relit le
    /// fichier, ajoute sa ligne et le réécrit.
    journal: Mutex<()>,
}

pub struct Valorant {
    etat: Arc<Etat>,
    /// `None` : pas de clé, pas de fil.
    travaux: Option<Sender<Travail>>,
    resultats: Mutex<Receiver<Resultat>>,
    /// Quand chaque membre a envoyé ses médailles pour la dernière fois.
    medailles_recues: Mutex<HashMap<UserId, Instant>>,
}

/// Des médailles d'un même membre ne se rangent pas plus souvent : chaque
/// fois, c'est fiches.json qui se réécrit.
const MEDAILLES_ECART: Duration = Duration::from_secs(20);

impl Valorant {
    /// Charge les comptes et fiches, cherche la clé, lance le fil si elle
    /// est là.
    pub fn open(data_dir: &str) -> Self {
        let dossier = PathBuf::from(data_dir).join("valorant");
        let comptes = lire(&dossier.join("comptes.json"));
        let fiches: BTreeMap<UserId, FicheValorant> = lire(&dossier.join("fiches.json"));
        let sans_medailles: BTreeMap<UserId, u64> = lire(&dossier.join("sans_medailles.json"));
        // Sans fil.json (première fois), tout ce que les fiches contiennent
        // est réputé déjà annoncé : le fil commence aux parties à venir.
        let chemin_fil = dossier.join("fil.json");
        let annonces: BTreeMap<UserId, VecDeque<String>> = if chemin_fil.exists() {
            lire(&chemin_fil)
        } else {
            fiches
                .iter()
                .map(|(id, f)| (*id, f.matchs.iter().map(|m| m.id.clone()).collect()))
                .collect()
        };
        let dernier_recap = std::fs::read_to_string(dossier.join("recap.json"))
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(0);
        let etat = Arc::new(Etat {
            dossier,
            comptes: Mutex::new(comptes),
            fiches: Mutex::new(fiches),
            fil: Fil {
                annonces: Mutex::new(annonces),
                ..Default::default()
            },
            dernier_recap: Mutex::new(dernier_recap),
            compteurs: Arc::default(),
            esports: Mutex::new((0, Vec::new())),
            esports_en_cours: std::sync::atomic::AtomicBool::new(false),
            sans_medailles: Mutex::new(sans_medailles),
            medailles_ratees: Mutex::default(),
            supplements_rates: Mutex::default(),
            journal: Mutex::default(),
        });
        let (tx_res, rx_res) = mpsc::channel();
        let cle = cle_henrik(data_dir);
        let travaux = cle.map(|cle| {
            let (tx, rx) = mpsc::channel();
            let etat = Arc::clone(&etat);
            let travaux = tx.clone();
            std::thread::Builder::new()
                .name("ki-henrik".into())
                .spawn(move || fil(cle, etat, rx, tx_res, travaux))
                .expect("fil HenrikDev");
            tx
        });
        if travaux.is_some() {
            tracing::info!("VALORANT : clé HenrikDev trouvée, liaisons ouvertes");
        } else {
            tracing::info!("VALORANT : pas de clé HenrikDev (KI_HENRIK_KEY ou data/henrik.key), liaisons fermées");
        }
        Self {
            etat,
            travaux,
            resultats: Mutex::new(rx_res),
            medailles_recues: Mutex::default(),
        }
    }

    /// Ses médailles, telles que son client Riot les a lues : rangées dans
    /// sa fiche s'il a lié son compte, nettoyées, datées par le serveur.
    /// Pas plus d'une fois toutes les vingt secondes par membre. Écrit
    /// fiches.json : à appeler hors du fil réseau. `false` si rien n'a
    /// été gardé.
    pub fn medailles(&self, user_id: UserId, medailles: &Medailles) -> bool {
        {
            let mut recues = self.medailles_recues.lock().unwrap();
            if recues.get(&user_id).is_some_and(|t| t.elapsed() < MEDAILLES_ECART) {
                return false;
            }
            recues.insert(user_id, Instant::now());
        }
        if !self.etat.comptes.lock().unwrap().contains_key(&user_id) || !self.etat.veut_medailles(user_id) {
            return false;
        }
        let mut propres = medailles.nettoyer();
        propres.maj = maintenant_ms();
        {
            let mut fiches = self.etat.fiches.lock().unwrap();
            let Some(fiche) = fiches.get_mut(&user_id) else {
                return false;
            };
            fiche.medailles = unir_medailles(Some(propres), fiche.medailles.take());
        }
        self.etat.sauver_fiches();
        true
    }

    /// Son choix pour ses médailles (« Ajouter mes médailles à ma
    /// fiche ») : non, celles de sa fiche s'effacent et le serveur cesse de
    /// les lire chez HenrikDev ; oui, le prochain rafraîchissement les
    /// relit. Écrit sur le disque : à appeler hors du fil réseau. `true` si
    /// le choix a changé — le même, renvoyé à chaque connexion, ne coûte
    /// rien.
    pub fn choix_medailles(&self, user_id: UserId, oui: bool) -> bool {
        let change = {
            let mut sans = self.etat.sans_medailles.lock().unwrap();
            if oui {
                sans.remove(&user_id).is_some()
            } else {
                sans.insert(user_id, maintenant_ms()).is_none()
            }
        };
        if !change {
            return false;
        }
        self.etat.sauver_sans_medailles();
        if !oui {
            let retirees = self
                .etat
                .fiches
                .lock()
                .unwrap()
                .get_mut(&user_id)
                .and_then(|f| f.medailles.take())
                .is_some();
            if retirees {
                self.etat.sauver_fiches();
            }
        }
        true
    }

    pub fn riot_id(&self, user_id: UserId) -> Option<String> {
        self.etat
            .comptes
            .lock()
            .unwrap()
            .get(&user_id)
            .map(CompteRiot::riot_id)
    }

    /// Ses comptes liés, pour lui seul ([`ServerMsg::MesComptes`]) : de
    /// quoi reconnaître, sur sa machine, le compte ouvert dans son client
    /// Riot. Un seul, le numéro 0, principal et visible, tant qu'un membre
    /// n'en lie qu'un (V8.2 en ouvrira d'autres).
    pub fn mes_comptes(&self, user_id: UserId) -> Vec<MonCompte> {
        self.etat
            .comptes
            .lock()
            .unwrap()
            .get(&user_id)
            .map(|c| {
                vec![MonCompte {
                    n: 0,
                    riot_id: c.riot_id(),
                    puuid: c.puuid.clone(),
                    principal: true,
                    visible: true,
                }]
            })
            .unwrap_or_default()
    }

    /// Le compte joué tel que les autres le verront : le numéro envoyé par
    /// son client, vérifié contre ses comptes liés — un numéro qu'il n'a
    /// pas est un autre compte. `None` quand son client n'a rien dit.
    pub fn compte_joue(&self, user_id: UserId, local: CompteLocal) -> Option<CompteJoue> {
        match local {
            CompteLocal::Inconnu => None,
            CompteLocal::Autre => Some(CompteJoue::Autre),
            CompteLocal::Lie { n } => {
                let lie = self.etat.comptes.lock().unwrap().contains_key(&user_id);
                Some(if lie && n == 0 { CompteJoue::Principal } else { CompteJoue::Autre })
            }
        }
    }

    fn chemin_du_journal(&self, user_id: UserId) -> PathBuf {
        self.etat.dossier.join("parties").join(format!("{user_id}.jsonl"))
    }

    /// Note une partie finie au journal du membre, qui l'a voulu
    /// (`ClientMsg::ChoixJournal`) : début, durée, file, carte, dernier
    /// score vu, party, et sur quel compte. Rien pour un autre jeu, une
    /// durée inconnue ou une partie de moins d'une minute. Écrit sur le
    /// disque : à appeler hors du fil réseau.
    pub fn noter_partie(&self, user_id: UserId, statut: &ki_protocol::JeuStatut, duree: Duration, compte: Option<&CompteJoue>) {
        if !statut.est_valorant() || duree == Duration::MAX || duree < JOURNAL_DUREE_MIN {
            return;
        }
        let maintenant = maintenant_ms();
        let ligne = LignePartie {
            debut: maintenant.saturating_sub(u64::try_from(duree.as_millis()).unwrap_or(u64::MAX)),
            duree_s: u32::try_from(duree.as_secs()).unwrap_or(u32::MAX),
            file: statut.file.clone(),
            carte: statut.carte.clone(),
            score: [statut.score_allie, statut.score_adverse],
            party: statut.party_taille,
            compte: nom_du_compte(compte).to_string(),
        };
        let _verrou = self.etat.journal.lock().unwrap();
        let chemin = self.chemin_du_journal(user_id);
        let lignes: Vec<LignePartie> = std::fs::read_to_string(&chemin)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        let lignes = journal_avec(lignes, ligne, maintenant);
        let mut texte = String::new();
        for l in &lignes {
            if let Ok(json) = serde_json::to_string(l) {
                texte.push_str(&json);
                texte.push('\n');
            }
        }
        if let Some(parent) = chemin.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = crate::store::write_atomic(&chemin, texte.as_bytes()) {
            tracing::warn!("VALORANT : journal des parties de {user_id} non écrit : {e}");
        }
    }

    /// Le journal des parties du membre, résumé jour par jour pour
    /// lui-même ([`jours_de_jeu`]) : vide s'il n'en tient pas. Lit le
    /// disque : à appeler hors du fil réseau.
    pub fn mon_journal(&self, user_id: UserId, decalage_min: i32) -> Vec<JourDeJeu> {
        let texte = {
            let _verrou = self.etat.journal.lock().unwrap();
            std::fs::read_to_string(self.chemin_du_journal(user_id)).unwrap_or_default()
        };
        let lignes: Vec<LignePartie> = texte.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        jours_de_jeu(&lignes, decalage_min)
    }

    /// Efface le journal des parties du membre : il n'en veut plus.
    pub fn effacer_journal(&self, user_id: UserId) {
        let _verrou = self.etat.journal.lock().unwrap();
        match std::fs::remove_file(self.chemin_du_journal(user_id)) {
            Ok(()) => tracing::info!("VALORANT : journal des parties de {user_id} effacé, à sa demande"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!("VALORANT : journal des parties de {user_id} non effacé : {e}"),
        }
    }

    pub fn rang(&self, user_id: UserId) -> Option<u8> {
        self.etat
            .fiches
            .lock()
            .unwrap()
            .get(&user_id)
            .map(|f| f.rang.tier)
    }

    pub fn fiche(&self, user_id: UserId) -> Option<FicheValorant> {
        self.etat.fiches.lock().unwrap().get(&user_id).cloned()
    }

    /// Les fiches allégées et leur bilan, pour la page du groupe :
    /// `n_matchs` matchs et `n_points` points par membre, et les agrégats
    /// calculés à l'envoi sous le verrou — [`FicheValorant::resume`] ne
    /// clone que ce qui part, la fiche entière ne quitte pas la table.
    pub fn resumes(&self, n_matchs: usize, n_points: usize) -> Vec<(UserId, FicheValorant, BilanMembre)> {
        let maintenant = maintenant_ms();
        self.etat
            .fiches
            .lock()
            .unwrap()
            .iter()
            .map(|(id, f)| (*id, f.resume(n_matchs, n_points), bilan_membre(f, maintenant)))
            .collect()
    }

    /// Les parties du groupe depuis `depuis` : le fil de la soirée, tiré
    /// des fiches du cache — rien ne part vers HenrikDev.
    pub fn soiree(&self, depuis: u64) -> Vec<PartieSoiree> {
        soiree_de(&self.etat.fiches.lock().unwrap(), depuis, maintenant_ms())
    }

    /// Toutes les parties du groupe depuis `depuis`, pour l'onglet Matchs :
    /// ce que les fiches gardent, sans la borne de la soirée. Tirées du
    /// cache, comme elle.
    pub fn matchs_du_groupe(&self, depuis: u64) -> Vec<PartieSoiree> {
        parties_de(&self.etat.fiches.lock().unwrap(), depuis)
    }

    /// Les 168 cases jour × heure (UTC) des parties commencées sur trente
    /// jours, tous membres et modes — vide si personne n'a joué.
    pub fn activite(&self) -> Vec<u16> {
        let fiches = self.etat.fiches.lock().unwrap();
        activite_de(fiches.values(), maintenant_ms())
    }

    /// Met la liaison en file. Refuse sans clé, si ce Riot ID est déjà
    /// celui d'un autre membre, ou si une liaison de ce membre attend
    /// déjà : sept requêtes par clic, pas par double clic.
    pub fn lier(&self, user_id: UserId, nom: String, tag: String) -> Result<(), String> {
        let Some(travaux) = &self.travaux else {
            return Err("le serveur n'a pas de clé HenrikDev : demande à l'admin".into());
        };
        {
            let comptes = self.etat.comptes.lock().unwrap();
            let deja = comptes.iter().any(|(id, c)| {
                *id != user_id
                    && c.nom.eq_ignore_ascii_case(&nom)
                    && c.tag.eq_ignore_ascii_case(&tag)
            });
            if deja {
                return Err("ce compte Riot est déjà lié à un autre membre".into());
            }
        }
        if !self.etat.fil.liaisons_en_file.lock().unwrap().insert(user_id) {
            return Err("ta liaison est déjà en cours : attends sa réponse".into());
        }
        travaux.send(Travail::Lier { user_id, nom, tag }).map_err(|_| {
            self.etat.fil.liaisons_en_file.lock().unwrap().remove(&user_id);
            "le service VALORANT est arrêté".to_string()
        })
    }

    /// Retire compte, fiche et mémoire du fil. `false` s'il n'y avait rien.
    pub fn delier(&self, user_id: UserId) -> bool {
        let retire = self.etat.comptes.lock().unwrap().remove(&user_id).is_some();
        let fiche = self.etat.fiches.lock().unwrap().remove(&user_id).is_some();
        if self
            .etat
            .fil
            .annonces
            .lock()
            .unwrap()
            .remove(&user_id)
            .is_some()
        {
            self.etat.sauver_fil();
        }
        self.etat.fil.relances.lock().unwrap().remove(&user_id);
        self.etat.fil.derniere_tentative.lock().unwrap().remove(&user_id);
        if retire {
            self.etat.sauver_comptes();
        }
        if fiche {
            self.etat.sauver_fiches();
        }
        retire
    }

    /// Demande un rafraîchissement périodique — sans clé ou sans compte,
    /// rien ; déjà en file ou en relance, rien non plus.
    pub fn rafraichir(&self, user_id: UserId) {
        if let Some(travaux) = &self.travaux {
            if self.etat.comptes.lock().unwrap().contains_key(&user_id) {
                self.etat.fil.pousser(user_id, Motif::Periodique, travaux);
            }
        }
    }

    /// Le calendrier esport tel qu'on l'a — vide tant qu'il n'a pas été lu.
    pub fn esports(&self) -> Vec<MatchEsport> {
        self.etat.esports.lock().unwrap().1.clone()
    }

    /// Relit le calendrier esport s'il a plus d'une heure (ou jamais été
    /// lu) et qu'aucune lecture n'est en cours.
    pub fn rafraichir_esports(&self) {
        let Some(travaux) = &self.travaux else { return };
        let perime = maintenant_ms().saturating_sub(self.etat.esports.lock().unwrap().0)
            > ESPORTS_AGE.as_millis() as u64;
        if perime && !self.etat.esports_en_cours.swap(true, Ordering::Relaxed) {
            let _ = travaux.send(Travail::Esports);
        }
    }

    /// L'état du service en une ligne, pour le résumé des diagnostics et
    /// le tableau de bord : les totaux, puis le pic par minute de la
    /// dernière heure, le détail par motif et par point d'API, et le
    /// dernier 429.
    pub fn compteurs_texte(&self) -> String {
        let c = &self.etat.compteurs;
        let maintenant = maintenant_ms();
        let il_y_a = |t: u64| match t {
            0 => "jamais".to_string(),
            t => format!("il y a {} min", maintenant.saturating_sub(t) / 60_000),
        };
        let attente = self.etat.fil.en_attente.lock().unwrap().len();
        let en_file = self.etat.fil.en_file.lock().unwrap().len();
        let relances = self.etat.fil.relances.lock().unwrap().len();
        let motifs: Vec<String> = Motif::NOMS
            .iter()
            .zip(c.par_motif.iter())
            .map(|(nom, n)| format!("{nom} {}", n.load(Ordering::Relaxed)))
            .collect();
        let points: Vec<String> = PointApi::NOMS
            .iter()
            .zip(c.par_point.iter())
            .map(|(nom, n)| (nom, n.load(Ordering::Relaxed)))
            .filter(|(_, n)| *n > 0)
            .map(|(nom, n)| format!("{nom} {n}"))
            .collect();
        format!(
            "VALORANT : clé HenrikDev {} · {} membres liés, {} fiches · requêtes depuis le démarrage : {} \
             (refus 429 : {}, dernier {}, erreurs : {}), dernière {} · pic sur une minute (dernière heure) : {} \
             · motifs : {} · points d'API : {} · en file : {}, relances programmées : {}, annonces en attente : {}",
            if self.travaux.is_some() { "présente" } else { "absente" },
            self.etat.comptes.lock().unwrap().len(),
            self.etat.fiches.lock().unwrap().len(),
            c.requetes.load(Ordering::Relaxed),
            c.refus_429.load(Ordering::Relaxed),
            il_y_a(c.dernier_429_ms.load(Ordering::Relaxed)),
            c.erreurs.load(Ordering::Relaxed),
            il_y_a(c.derniere_ms.load(Ordering::Relaxed)),
            c.pic(maintenant),
            motifs.join(", "),
            if points.is_empty() { "aucun".to_string() } else { points.join(", ") },
            en_file,
            relances,
            attente,
        )
    }

    /// Les soixante dernières requêtes, une par ligne, de la plus ancienne
    /// à la plus récente : l'heure, le motif, le point d'API, le code et
    /// la durée — pour expliquer un 429 après coup.
    pub fn journal_texte(&self) -> String {
        let journal = self.etat.compteurs.journal.lock().unwrap();
        if journal.is_empty() {
            return "HenrikDev : aucune requête depuis le démarrage".to_string();
        }
        let mut texte = format!("HenrikDev : les {} dernières requêtes", journal.len());
        for r in journal.iter() {
            let heure = chrono::DateTime::from_timestamp_millis(r.ms as i64)
                .map(|d| d.format("%H:%M:%S").to_string())
                .unwrap_or_else(|| "?".into());
            let code = if r.code == 0 { "—".to_string() } else { r.code.to_string() };
            texte.push_str(&format!(
                "\n  {heure} UTC · {} · {} · {code} · {} ms",
                r.motif.nom(),
                r.point.nom(),
                r.duree_ms
            ));
        }
        texte
    }

    /// Le membre sort d'une partie — `ancien` : ce qu'il jouait, `duree` :
    /// depuis quand. Sa fiche sera relue dans 75 s, puis encore si le
    /// match n'y est pas — jamais pour une partie de moins de trois
    /// minutes ni une personnalisée, trois fois pour une file qui
    /// s'annonce, une fois sinon (voir [`relances_pour`]).
    pub fn fin_de_partie(&self, user_id: UserId, ancien: &ki_protocol::JeuStatut, duree: Duration) {
        if self.travaux.is_none() || !self.etat.comptes.lock().unwrap().contains_key(&user_id) {
            return;
        }
        let max = relances_pour(ancien, duree);
        if max == 0 {
            tracing::debug!(
                "VALORANT : fin de partie de {user_id} sans relance ({} après {} s)",
                ancien.libelle_file(),
                duree.as_secs()
            );
            return;
        }
        self.etat.fil.relances.lock().unwrap().insert(
            user_id,
            Relance {
                quand: Instant::now() + RELANCE_DELAI,
                essai: 0,
                max,
            },
        );
    }

    /// Le membre est (de nouveau) en partie : la relance qui n'a pas
    /// encore tiré n'a plus lieu d'être — c'était un hoquet du client
    /// Riot, ou le match suivant s'est enchaîné et sa fin la relancera.
    pub fn reprise_de_partie(&self, user_id: UserId) {
        let mut relances = self.etat.fil.relances.lock().unwrap();
        if relances.get(&user_id).is_some_and(|r| r.essai == 0) {
            relances.remove(&user_id);
        }
    }

    /// À appeler régulièrement : lance les relectures dues et rend les
    /// annonces prêtes — complètes, ou qui ont assez attendu.
    pub fn tick(&self) -> Vec<Annonce> {
        let Some(travaux) = &self.travaux else {
            return Vec::new();
        };
        let maintenant = Instant::now();
        let dues: Vec<(UserId, Relance)> = {
            let mut relances = self.etat.fil.relances.lock().unwrap();
            let dues: Vec<_> = relances
                .iter()
                .filter(|(_, r)| r.quand <= maintenant)
                .map(|(id, r)| (*id, *r))
                .collect();
            for (id, _) in &dues {
                relances.remove(id);
            }
            dues
        };
        for (user_id, r) in dues {
            self.etat.fil.pousser(
                user_id,
                Motif::Relance {
                    essai: r.essai,
                    max: r.max,
                },
                travaux,
            );
        }
        let mut annonces = self.etat.fil.pretes();
        if !annonces.is_empty() {
            // Les médailles du match, si le client du membre les a déjà
            // envoyées — il les lit une quarantaine de secondes après la
            // fin, l'annonce vient après la relance de 75 s.
            let fiches = self.etat.fiches.lock().unwrap();
            for a in &mut annonces {
                for l in &mut a.lignes {
                    l.medailles = fiches
                        .get(&l.user_id)
                        .and_then(|f| f.medailles.as_ref())
                        .and_then(|m| m.du_match(&a.match_id))
                        .map(|m| m.medailles.clone())
                        .unwrap_or_default();
                }
            }
        }
        annonces
    }

    /// Le récap de la semaine, s'il est l'heure (dimanche soir) et qu'il
    /// n'est pas déjà parti cette semaine — marqué comme posté dès qu'il
    /// est rendu, même vide : une semaine sans match ne se redit pas.
    pub fn recap_hebdo(&self) -> Option<Recap> {
        self.travaux.as_ref()?;
        let maintenant = maintenant_ms();
        if !heure_du_recap(maintenant) {
            return None;
        }
        let mut dernier = self.etat.dernier_recap.lock().unwrap();
        if maintenant.saturating_sub(*dernier) < 6 * 86_400_000 {
            return None;
        }
        *dernier = maintenant;
        let _ = crate::store::write_atomic(
            &self.etat.dossier.join("recap.json"),
            maintenant.to_string().as_bytes(),
        );
        let fiches = self.etat.fiches.lock().unwrap();
        recap_de(&fiches, maintenant.saturating_sub(7 * 86_400_000), maintenant)
    }

    /// Parmi `en_ligne`, les membres liés dont la fiche a plus de
    /// `age_max` — ou qui n'en ont pas — et dont le dernier échec, s'il y
    /// en a un, a plus de [`ECHEC_ATTENTE`] : un membre sans fiche que
    /// HenrikDev refuse ne se redemande pas chaque minute.
    pub fn a_rafraichir(&self, en_ligne: &[UserId], age_max: Duration) -> Vec<UserId> {
        if self.travaux.is_none() {
            return Vec::new();
        }
        let maintenant = maintenant_ms();
        let comptes = self.etat.comptes.lock().unwrap();
        let fiches = self.etat.fiches.lock().unwrap();
        let tentatives = self.etat.fil.derniere_tentative.lock().unwrap();
        en_ligne
            .iter()
            .copied()
            .filter(|id| comptes.contains_key(id))
            .filter(|id| {
                fiches
                    .get(id)
                    .is_none_or(|f| maintenant.saturating_sub(f.maj) > age_max.as_millis() as u64)
            })
            .filter(|id| {
                tentatives.get(id).is_none_or(|t| {
                    maintenant.saturating_sub(*t) > ECHEC_ATTENTE.as_millis() as u64
                })
            })
            .collect()
    }

    /// Ce que le fil a fini depuis la dernière fois.
    pub fn resultats(&self) -> Vec<Resultat> {
        let rx = self.resultats.lock().unwrap();
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }
}

impl Etat {
    fn sauver_comptes(&self) {
        let comptes = self.comptes.lock().unwrap().clone();
        ecrire(&self.dossier.join("comptes.json"), &comptes);
    }

    fn sauver_fiches(&self) {
        let fiches = self.fiches.lock().unwrap().clone();
        ecrire(&self.dossier.join("fiches.json"), &fiches);
    }

    fn sauver_fil(&self) {
        let annonces = self.fil.annonces.lock().unwrap().clone();
        ecrire(&self.dossier.join("fil.json"), &annonces);
    }

    fn sauver_sans_medailles(&self) {
        let sans = self.sans_medailles.lock().unwrap().clone();
        ecrire(&self.dossier.join("sans_medailles.json"), &sans);
    }

    /// Le membre veut-il ses médailles sur sa fiche ? Oui tant qu'il n'a
    /// pas décoché.
    fn veut_medailles(&self, user_id: UserId) -> bool {
        !self.sans_medailles.lock().unwrap().contains_key(&user_id)
    }

    /// Sa dernière lecture de médailles a-t-elle raté il y a moins de
    /// [`MEDAILLES_REPIT`] ?
    fn medailles_au_repit(&self, user_id: UserId, maintenant: u64) -> bool {
        self.medailles_ratees
            .lock()
            .unwrap()
            .get(&user_id)
            .is_some_and(|t| maintenant.saturating_sub(*t) < MEDAILLES_REPIT.as_millis() as u64)
    }

    /// Sa dernière lecture de maîtrise ou d'équipe Premier a-t-elle raté
    /// il y a moins de [`SUPPLEMENTS_REPIT`] ?
    fn supplements_au_repit(&self, user_id: UserId, maintenant: u64) -> bool {
        self.supplements_rates
            .lock()
            .unwrap()
            .get(&user_id)
            .is_some_and(|t| maintenant.saturating_sub(*t) < SUPPLEMENTS_REPIT.as_millis() as u64)
    }

    /// Le compte lié de `user_id` s'appelle désormais `riot_id` (« nom#tag »,
    /// tel que HenrikDev le dit) : le lien suit, tant qu'il désigne le même
    /// `puuid`. Rend vrai quand le compte a changé, à écrire.
    fn renommer(&self, user_id: UserId, puuid: &str, riot_id: &str) -> bool {
        let Some((nom, tag)) = riot_id.rsplit_once('#').filter(|(n, t)| !n.is_empty() && !t.is_empty()) else {
            return false;
        };
        let mut comptes = self.comptes.lock().unwrap();
        let Some(compte) = comptes.get_mut(&user_id) else { return false };
        if !compte.puuid.eq_ignore_ascii_case(puuid) || (compte.nom == nom && compte.tag == tag) {
            return false;
        }
        tracing::info!("VALORANT : {} s'appelle désormais {nom}#{tag}", compte.riot_id());
        compte.nom = nom.to_string();
        compte.tag = tag.to_string();
        true
    }

    /// Les puuid des membres liés — pour reconnaître les coéquipiers du
    /// groupe dans un match.
    fn lies(&self) -> Vec<(UserId, String)> {
        self.comptes
            .lock()
            .unwrap()
            .iter()
            .map(|(id, c)| (*id, c.puuid.clone()))
            .collect()
    }
}

/// Combien de relances une fin de partie mérite : aucune sous
/// [`PARTIE_MIN`] (hoquet du client Riot, remake, plantage) ni en
/// personnalisée ; [`RELANCES_MAX`] pour une file qui s'annonce (les
/// variantes console comprises) ; une seule sinon — le match finira dans
/// la fiche, il n'y a rien à annoncer, pas la peine d'insister.
fn relances_pour(ancien: &ki_protocol::JeuStatut, duree: Duration) -> u32 {
    if duree < PARTIE_MIN || ancien.custom {
        return 0;
    }
    let file = ancien.file.strip_prefix("console_").unwrap_or(&ancien.file);
    if FILES_ANNONCEES.iter().any(|f| f.eq_ignore_ascii_case(file)) {
        RELANCES_MAX
    } else {
        RELANCES_SANS_ANNONCE
    }
}

/// Ce qu'un changement de statut de jeu dit au fil : voir
/// [`transition_de_jeu`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TransitionJeu {
    /// Il sort d'une partie de VALORANT : ce qu'il jouait, et depuis
    /// combien de temps ([`Duration::MAX`] quand on ne sait pas).
    pub fin: Option<(ki_protocol::JeuStatut, Duration)>,
    /// Il (re)vient en partie : une relance qui n'a pas encore tiré n'a
    /// plus lieu d'être.
    pub reprise: bool,
    /// L'heure d'entrée en partie à garder sur la session.
    pub en_jeu_depuis: Option<Instant>,
}

/// Lit une transition de statut (`ancien` → `nouveau`) avec l'heure
/// d'entrée en partie connue (`depuis`), et dit au fil ce qu'elle vaut.
///
/// Toute la finesse est dans l'heure d'entrée. Elle n'est posée que sur
/// une **vraie** entrée, du menu (ou de la sélection d'agent) à la
/// partie. Elle n'est **pas** effacée sur une présence perdue (`None`) :
/// le client Riot hoquette — lockfile, session, présences en erreur —
/// et revient quelques secondes plus tard ; s'il revient en partie,
/// c'est la même partie, et sa vraie fin se mesure depuis l'entrée
/// d'origine, pas depuis le hoquet. Seul un menu observé l'efface. Et la
/// première présence d'une session (`None` → en jeu sans heure d'entrée :
/// reconnexion, second client, relance après un plantage) ne compte ni
/// comme entrée ni comme reprise — on ne sait ni depuis quand ni s'il
/// s'agit d'un match nouveau ; la fin sera réputée assez longue.
///
/// Sans cela, un hoquet ou une reconnexion dans les trois dernières
/// minutes d'une classée en ferait une partie « trop courte » pour une
/// relance, et l'annonce attendrait le périodique.
/// Le journal des parties d'un membre garde au plus ces jours et ces
/// lignes ; au-delà, les plus anciennes partent.
const JOURNAL_JOURS: u64 = 400;
const JOURNAL_LIGNES: usize = 5000;
/// Une partie plus courte ne s'y note pas : un hoquet, un remake.
const JOURNAL_DUREE_MIN: Duration = Duration::from_secs(60);
/// Deux fins de partie au même début, à ce temps près : la même partie,
/// revue après un hoquet de présence — la seconde remplace la première.
const JOURNAL_MEME_PARTIE_MS: u64 = 5_000;

/// Une partie du journal (`data/valorant/parties/<membre>.jsonl`) : ce que
/// la présence du membre a montré, rien qui vienne de HenrikDev.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct LignePartie {
    /// Début, en millisecondes Unix.
    debut: u64,
    duree_s: u32,
    #[serde(default)]
    file: String,
    #[serde(default)]
    carte: String,
    /// Le dernier score vu, son camp d'abord.
    #[serde(default)]
    score: [u8; 2],
    #[serde(default)]
    party: u8,
    /// « principal », « second », « autre » ou « inconnu » : jamais un
    /// Riot ID, jamais un puuid.
    #[serde(default)]
    compte: String,
}

/// Le compte d'une partie, tel que le journal l'écrit.
fn nom_du_compte(compte: Option<&CompteJoue>) -> &'static str {
    match compte {
        Some(CompteJoue::Principal) => "principal",
        Some(CompteJoue::Second { .. }) => "second",
        Some(CompteJoue::Autre) => "autre",
        Some(CompteJoue::Inconnu) | None => "inconnu",
    }
}

/// Le journal, `ligne` ajoutée : la même partie revue remplace la
/// dernière, les lignes de plus de [`JOURNAL_JOURS`] partent, et il en
/// reste [`JOURNAL_LIGNES`] au plus, les plus récentes. Pure : testée sans
/// disque.
fn journal_avec(mut lignes: Vec<LignePartie>, ligne: LignePartie, maintenant: u64) -> Vec<LignePartie> {
    if lignes.last().is_some_and(|d| d.debut.abs_diff(ligne.debut) <= JOURNAL_MEME_PARTIE_MS) {
        lignes.pop();
    }
    lignes.push(ligne);
    let limite = maintenant.saturating_sub(JOURNAL_JOURS * 24 * 3600 * 1000);
    lignes.retain(|l| l.debut >= limite);
    let trop = lignes.len().saturating_sub(JOURNAL_LIGNES);
    lignes.drain(..trop);
    lignes
}

/// Le journal résumé jour par jour, par file et par compte, du plus
/// ancien au plus récent : les jours de son heure à lui, décalés de
/// `decalage_min` minutes (ramené à un jour au plus). Pure : testée sans
/// disque.
fn jours_de_jeu(lignes: &[LignePartie], decalage_min: i32) -> Vec<JourDeJeu> {
    let decalage_ms = i64::from(decalage_min.clamp(-24 * 60, 24 * 60)) * 60_000;
    let mut jours: BTreeMap<(i32, &str, &str), (u16, u32)> = BTreeMap::new();
    for l in lignes {
        let local = i64::try_from(l.debut).unwrap_or(i64::MAX).saturating_add(decalage_ms);
        let jour = i32::try_from(local.div_euclid(86_400_000)).unwrap_or(i32::MAX);
        let e = jours.entry((jour, l.file.as_str(), l.compte.as_str())).or_default();
        e.0 = e.0.saturating_add(1);
        e.1 = e.1.saturating_add(l.duree_s);
    }
    jours
        .into_iter()
        .map(|((jour, file, compte), (parties, secondes))| JourDeJeu {
            jour,
            file: file.to_string(),
            compte: compte.to_string(),
            parties,
            secondes,
        })
        .collect()
}

/// La réponse à `MonJournal`, sous le budget d'une ligne : quatre cents
/// jours de modes et de comptes mêlés ne tiendraient pas toujours ; les
/// jours les plus anciens partent d'abord.
pub fn message_journal(mut jours: Vec<JourDeJeu>) -> ServerMsg {
    loop {
        let candidat = ServerMsg::MonJournal { jours };
        let taille = serde_json::to_vec(&candidat).map_or(usize::MAX, |o| o.len());
        let ServerMsg::MonJournal { jours: rendus } = candidat else { unreachable!() };
        jours = rendus;
        if taille <= STATS_MAX_BYTES || jours.is_empty() {
            return ServerMsg::MonJournal { jours };
        }
        jours.drain(..(jours.len() / 4).max(1));
    }
}

/// Une fin de partie vaut-elle une relecture de la fiche ? Pas quand elle
/// s'est jouée sur un compte qu'il n'a pas lié (ou qu'une version plus
/// récente nomme autrement) : le match n'arrivera jamais dans sa fiche, et
/// trois relances coûteraient neuf requêtes pour rien. Un compte inconnu
/// (client d'avant) se relit comme avant.
pub fn compte_a_relire(compte: Option<&CompteJoue>) -> bool {
    !matches!(compte, Some(CompteJoue::Autre | CompteJoue::Inconnu))
}

pub fn transition_de_jeu(
    ancien: Option<ki_protocol::JeuStatut>,
    nouveau: &Option<ki_protocol::JeuStatut>,
    depuis: Option<Instant>,
    maintenant: Instant,
) -> TransitionJeu {
    let en_jeu = |j: Option<&ki_protocol::JeuStatut>| {
        j.is_some_and(|j| j.est_valorant() && j.etat == ki_protocol::JeuEtat::EnJeu)
    };
    let (avant, apres) = (en_jeu(ancien.as_ref()), en_jeu(nouveau.as_ref()));
    // Un menu observé (ou un autre jeu) clôt la partie ; une présence
    // perdue peut n'être qu'un hoquet, l'heure d'entrée reste.
    let garde = if !apres && nouveau.is_some() { None } else { depuis };
    if avant && !apres {
        let duree = depuis.map_or(Duration::MAX, |d| maintenant.saturating_duration_since(d));
        TransitionJeu {
            fin: ancien.map(|a| (a, duree)),
            reprise: false,
            en_jeu_depuis: garde,
        }
    } else if !avant && apres {
        match (ancien.is_some(), depuis) {
            // Du menu à la partie : une vraie entrée.
            (true, _) => TransitionJeu {
                fin: None,
                reprise: true,
                en_jeu_depuis: Some(maintenant),
            },
            // Présence perdue puis revenue : le hoquet, l'heure d'origine
            // reste.
            (false, Some(d)) => TransitionJeu {
                fin: None,
                reprise: true,
                en_jeu_depuis: Some(d),
            },
            // Première présence d'une session : on ne sait rien.
            (false, None) => TransitionJeu::default(),
        }
    } else {
        TransitionJeu {
            fin: None,
            reprise: false,
            en_jeu_depuis: garde,
        }
    }
}

impl Fil {
    /// La seule porte vers un `Travail::Rafraichir`. Un membre déjà en
    /// file ne l'est pas deux fois : le motif le plus informatif reste (le
    /// fil le relit en commençant, voir [`Fil::prendre`]). Un membre dont
    /// la relance est programmée n'a rien à faire en file non plus : elle
    /// viendra. Rend `true` si un travail est parti.
    fn pousser(&self, user_id: UserId, motif: Motif, travaux: &Sender<Travail>) -> bool {
        let mut en_file = self.en_file.lock().unwrap();
        if let Some(existant) = en_file.get_mut(&user_id) {
            if motif.poids() > existant.poids() {
                *existant = motif;
            }
            return false;
        }
        if motif.relance().is_none() && self.relances.lock().unwrap().contains_key(&user_id) {
            return false;
        }
        en_file.insert(user_id, motif);
        if travaux.send(Travail::Rafraichir { user_id, motif }).is_err() {
            en_file.remove(&user_id);
            return false;
        }
        true
    }

    /// Le fil commence un rafraîchissement : l'entrée sort de la file, et
    /// c'est le motif qu'elle porte — fusionné depuis — qui compte.
    fn prendre(&self, user_id: UserId, motif: Motif) -> Motif {
        self.en_file.lock().unwrap().remove(&user_id).unwrap_or(motif)
    }

    /// Tout ce que la fiche contient est réputé connu : à la liaison, le
    /// fil commence aux parties à venir.
    fn connaitre(&self, user_id: UserId, fiche: &FicheValorant) {
        let ids = fiche.matchs.iter().map(|m| m.id.clone()).collect();
        self.annonces.lock().unwrap().insert(user_id, ids);
    }

    /// Les matchs de la fiche jamais vus : notés, et mis en attente
    /// d'annonce s'ils s'annoncent (mode, âge). Les coéquipiers du groupe
    /// (`co` : match → membres, avec leur ligne lue dans ce match) entrent
    /// dans l'annonce **tout de suite** : elle ne dépend plus de leur
    /// propre relecture, que HenrikDev peut servir sans le match quelques
    /// minutes encore, ou refuser d'un 429 — et un membre dont ki-chat est
    /// fermé n'a pas d'autre relecture. Le match est noté pour eux aussi :
    /// leur prochaine lecture ne le réannonce pas seuls. Ils sont relus
    /// aussitôt — sauf s'ils sont déjà en file ou en relance, auquel cas
    /// leur lecture vient de toute façon —, et en compétitif l'annonce les
    /// attend pour leurs RR, que leur fiche seule connaît. Un coéquipier
    /// qui avait déjà ce match (annoncé, ou connu à sa liaison) n'y entre
    /// pas une seconde fois.
    ///
    /// Rend le nombre de matchs nouveaux, annoncés ou non — un match noté
    /// par un coéquipier compte quand il arrive dans la fiche du membre :
    /// sa relance de fin de partie a trouvé ce qu'elle cherchait.
    fn nouveaux(
        &self,
        user_id: UserId,
        fiche: &FicheValorant,
        co: &[(String, Vec<(UserId, MatchResume)>)],
        travaux: &Sender<Travail>,
    ) -> usize {
        let mut n = 0;
        let maintenant = maintenant_ms();
        let mut annonces = self.annonces.lock().unwrap();
        let mut attente = self.en_attente.lock().unwrap();
        let mut par_autrui = self.vus_par_autrui.lock().unwrap();
        // Du plus ancien au plus récent : les annonces sortent dans l'ordre.
        for m in fiche.matchs.iter().rev() {
            if m.id.is_empty() {
                continue;
            }
            let rr = fiche
                .historique_rr
                .iter()
                .find(|p| p.match_id == m.id)
                .map(|p| {
                    (
                        p.delta,
                        RangValorant {
                            tier: p.tier,
                            rr: p.rr,
                            ..Default::default()
                        },
                    )
                });
            if annonces.get(&user_id).is_some_and(|vus| vus.contains(&m.id)) {
                // Noté pour lui par un coéquipier : le voici dans sa fiche.
                if par_autrui.get_mut(&user_id).is_some_and(|s| s.remove(&m.id)) {
                    n += 1;
                    if let Some(e) = attente.get_mut(&m.id) {
                        e.attendus.remove(&user_id);
                        poser_ligne(&mut e.lignes, user_id, m, rr);
                    }
                }
                continue;
            }
            noter(annonces.entry(user_id).or_default(), &m.id);
            n += 1;
            let fin = m.date + m.duree_s as u64 * 1000;
            let trop_vieux = maintenant.saturating_sub(fin) > ANNONCE_AGE_MAX.as_millis() as u64;
            if trop_vieux || !MODES_ANNONCES.contains(&m.mode.as_str()) {
                continue;
            }
            let e = attente.entry(m.id.clone()).or_insert_with(|| Attente {
                depuis: Instant::now(),
                lignes: Vec::new(),
                attendus: BTreeSet::new(),
            });
            e.attendus.remove(&user_id);
            poser_ligne(&mut e.lignes, user_id, m, rr);
            // Seul le compétitif a des RR à attendre.
            let classe = m.mode == "Compétitif";
            let autres = co.iter().find(|(id, _)| *id == m.id).map(|(_, v)| v.as_slice()).unwrap_or_default();
            for (autre, resume) in autres {
                if e.lignes.iter().any(|l| l.user_id == *autre) {
                    continue;
                }
                let siens = annonces.entry(*autre).or_default();
                if siens.contains(&m.id) {
                    continue;
                }
                noter(siens, &m.id);
                let notes = par_autrui.entry(*autre).or_default();
                notes.retain(|id| siens.contains(id));
                notes.insert(m.id.clone());
                e.lignes.push(LigneAnnonce {
                    user_id: *autre,
                    resume: resume.clone(),
                    rr: None,
                    medailles: Vec::new(),
                });
                if classe {
                    e.attendus.insert(*autre);
                }
                self.pousser(*autre, Motif::CoMembre, travaux);
            }
        }
        n
    }

    /// Les annonces complètes, ou qui ont attendu assez longtemps.
    fn pretes(&self) -> Vec<Annonce> {
        let mut attente = self.en_attente.lock().unwrap();
        let mures: Vec<String> = attente
            .iter()
            .filter(|(_, a)| a.attendus.is_empty() || a.depuis.elapsed() >= ANNONCE_ATTENTE)
            .map(|(id, _)| id.clone())
            .collect();
        mures
            .into_iter()
            .filter_map(|id| {
                attente.remove(&id).map(|a| Annonce {
                    match_id: id,
                    lignes: a.lignes,
                })
            })
            .filter(|a| !a.lignes.is_empty())
            .collect()
    }
}

/// Note un match parmi ceux d'un membre, en gardant les
/// [`ANNONCES_GARDEES`] plus récents.
fn noter(vus: &mut VecDeque<String>, id: &str) {
    vus.push_back(id.to_string());
    while vus.len() > ANNONCES_GARDEES {
        vus.pop_front();
    }
}

/// La ligne du membre dans une annonce : la sienne, lue dans sa propre
/// fiche, remplace celle qu'un coéquipier avait lue pour lui — même
/// match, plus ses RR.
fn poser_ligne(lignes: &mut Vec<LigneAnnonce>, user_id: UserId, m: &MatchResume, rr: Option<(i32, RangValorant)>) {
    match lignes.iter_mut().find(|l| l.user_id == user_id) {
        Some(l) => {
            l.resume = m.clone();
            l.rr = rr;
        }
        None => lignes.push(LigneAnnonce {
            user_id,
            resume: m.clone(),
            rr,
            medailles: Vec::new(),
        }),
    }
}

/// Le texte d'une annonce, mis en forme comme un message de la 0.2.0 : le
/// résultat en titre, puis les membres du groupe — sur une ligne s'il est
/// seul, en tableau dès qu'ils sont deux, du meilleur score au moins bon,
/// avec leurs RR en classé —, et leurs médailles en dessous. Si le groupe
/// était des deux côtés, le tableau dit l'issue de chacun.
pub fn composer(a: &Annonce, pseudo: impl Fn(UserId) -> String) -> String {
    let mut lignes: Vec<&LigneAnnonce> = a.lignes.iter().collect();
    lignes.sort_by_key(|l| std::cmp::Reverse(l.resume.score));
    let Some(premier) = lignes.first().map(|l| &l.resume) else {
        return String::new();
    };
    let issue = |m: &MatchResume| -> String {
        let (g, p) = m.manches;
        match m.gagne {
            Some(true) => format!("victoire {g}-{p}"),
            Some(false) => format!("défaite {g}-{p}"),
            None => format!("égalité {g}-{p}"),
        }
    };
    let kda = |m: &MatchResume| format!("{} / {} / {}", m.kills, m.deaths, m.assists);
    let rr_gagnes = |delta: i32| if delta >= 0 { format!("+{delta}") } else { delta.to_string() };
    let rang = |r: &RangValorant| format!("{} · {} RR", ki_protocol::nom_de_rang(r.tier), r.rr);
    let meme_camp = lignes
        .iter()
        .all(|l| l.resume.gagne == premier.gagne && l.resume.manches == premier.manches);
    let carte = echapper_marques(&premier.carte);
    let mode = echapper_marques(&premier.mode);
    let mut texte = if meme_camp {
        let emoji = match premier.gagne {
            Some(true) => "🏆",
            Some(false) => "💀",
            None => "🤝",
        };
        let mut i = issue(premier);
        if let Some(c) = i.get_mut(0..1) {
            c.make_ascii_uppercase();
        }
        format!("### {emoji} {i} · {carte} · {mode}")
    } else {
        format!("### ⚔️ {carte} · {mode} — le groupe des deux côtés")
    };
    if let ([seul], true) = (lignes.as_slice(), meme_camp) {
        // Seul du groupe : une ligne suffit.
        let m = &seul.resume;
        texte.push_str(&format!(
            "\n**{}** · {} · **{}**",
            echapper_marques(&pseudo(seul.user_id)),
            echapper_marques(&m.agent),
            kda(m)
        ));
        if let Some((delta, r)) = &seul.rr {
            texte.push_str(&format!(" · {} RR → {}", rr_gagnes(*delta), rang(r)));
        }
        if let Some(medailles) = medailles_en_texte(&seul.medailles) {
            texte.push_str(&format!("\n🏅 {medailles}"));
        }
    } else {
        let classe = lignes.iter().any(|l| l.rr.is_some());
        let mut tete = String::from("\n| Joueur |");
        let mut regle = String::from("\n|---|");
        if !meme_camp {
            tete.push_str(" Issue |");
            regle.push_str("---|");
        }
        tete.push_str(" Agent | K / D / A |");
        regle.push_str("---|---:|");
        if classe {
            tete.push_str(" RR | Rang |");
            regle.push_str("---:|---|");
        }
        texte.push_str(&tete);
        texte.push_str(&regle);
        for l in &lignes {
            let m = &l.resume;
            texte.push_str(&format!("\n| {} |", echapper_marques(&pseudo(l.user_id))));
            if !meme_camp {
                texte.push_str(&format!(" {} |", issue(m)));
            }
            texte.push_str(&format!(" {} | {} |", echapper_marques(&m.agent), kda(m)));
            if classe {
                match &l.rr {
                    Some((delta, r)) => texte.push_str(&format!(" {} | {} |", rr_gagnes(*delta), rang(r))),
                    None => texte.push_str(" — | — |"),
                }
            }
        }
        for l in &lignes {
            if let Some(medailles) = medailles_en_texte(&l.medailles) {
                texte.push_str(&format!("\n🏅 **{}** : {medailles}", echapper_marques(&pseudo(l.user_id))));
            }
        }
    }
    // Carte, mode et agent viennent tels quels de l'API : le texte passe le
    // même nettoyage qu'un message de membre avant de partir dans le salon.
    ki_protocol::safe_display(&texte, ki_protocol::MAX_CHAT_TEXT)
}

/// Les médailles d'une ligne d'annonce : « MVP (412 / 500), top frag »,
/// puis le premier record d'acte (« record d'acte : 26 kills ») ; rien
/// sans médaille. La Distinction se tait devant le MVP : c'est la même
/// note.
fn medailles_en_texte(medailles: &[MedailleGagnee]) -> Option<String> {
    let mut connues: Vec<&MedailleGagnee> = medailles.iter().filter(|g| g.medaille != Medaille::Inconnue).collect();
    connues.sort_by_key(|g| g.medaille.ordre());
    let mvp = connues.iter().any(|g| g.medaille == Medaille::Mvp);
    let noms: Vec<String> = connues
        .iter()
        .filter(|g| !(mvp && g.medaille == Medaille::Distinction))
        .map(|g| match g.medaille {
            Medaille::Mvp | Medaille::Distinction => format!("{} ({})", g.medaille.nom(), g.medaille.valeur(g.valeur)),
            m => minuscule_initiale(m.nom()),
        })
        .collect();
    if noms.is_empty() {
        return None;
    }
    let mut texte = noms.join(", ");
    if let Some(r) = connues.iter().find(|g| g.record && !matches!(g.medaille, Medaille::Mvp | Medaille::Distinction)) {
        texte.push_str(&format!(" · record d'acte : {}", r.medaille.valeur(r.valeur)));
    }
    Some(texte)
}

/// Un nom venu d'ailleurs (un pseudo, un agent, une carte) écrit tel quel
/// dans un message mis en forme : ses `*`, `` ` ``, `[`, `|`, `~~` et `__`
/// sont rendus au texte, pour qu'un pseudo comme « *Kev* » ne tourne pas
/// le reste de la ligne en italique, ni une barre ne coupe une case. Un `_`
/// ou un `~` seul n'est pas une marque : il reste tel quel, sans barre
/// oblique inverse qui se verrait.
fn echapper_marques(nom: &str) -> String {
    let lettres: Vec<char> = nom.chars().collect();
    let mut sortie = String::with_capacity(nom.len() + 4);
    for (i, &c) in lettres.iter().enumerate() {
        let debut_de_suite = i == 0 || lettres[i - 1] != c;
        let double = lettres.get(i + 1) == Some(&c);
        let marque = match c {
            '*' | '`' | '[' | '|' | '\\' => true,
            '~' | '_' => double,
            _ => false,
        };
        if marque && debut_de_suite {
            sortie.push('\\');
        }
        sortie.push(c);
    }
    sortie
}

/// « Top frag » → « top frag », au milieu d'une phrase.
fn minuscule_initiale(s: &str) -> String {
    let mut lettres = s.chars();
    match lettres.next() {
        Some(premiere) => premiere.to_lowercase().chain(lettres).collect(),
        None => String::new(),
    }
}

// ---------------------------------------------------------------------
// Le récap de la semaine
// ---------------------------------------------------------------------

/// Un membre dans le récap : où il en est, ce qu'il a gagné, ce qu'il a
/// joué, et son meilleur match.
#[derive(Debug, Clone, PartialEq)]
pub struct LigneRecap {
    pub user_id: UserId,
    pub rang: RangValorant,
    pub rr_gagnes: i32,
    pub matchs: u32,
    pub victoires: u32,
    pub defaites: u32,
    pub meilleur: Option<MatchResume>,
}

/// Le récap hebdo du fil de jeu : dimanche soir, ce que le groupe a joué
/// depuis dimanche dernier — du plus grand gain de RR au plus petit.
#[derive(Debug, Clone, PartialEq)]
pub struct Recap {
    pub depuis_ms: u64,
    pub jusqu_a_ms: u64,
    pub lignes: Vec<LigneRecap>,
    /// Les membres liés qui n'ont pas joué.
    pub sans_match: Vec<UserId>,
}

/// Le récap d'après les fiches, sur `[depuis_ms, jusqu_a_ms[`. `None` si
/// personne n'a joué : rien à dire.
pub fn recap_de(fiches: &BTreeMap<UserId, FicheValorant>, depuis_ms: u64, jusqu_a_ms: u64) -> Option<Recap> {
    let dans = |date: u64| date >= depuis_ms && date < jusqu_a_ms;
    let mut lignes = Vec::new();
    let mut sans_match = Vec::new();
    for (id, f) in fiches {
        let matchs: Vec<&MatchResume> = f.matchs.iter().filter(|m| dans(m.date)).collect();
        if matchs.is_empty() {
            sans_match.push(*id);
            continue;
        }
        let rr_gagnes: i32 = f.historique_rr.iter().filter(|p| dans(p.date)).map(|p| p.delta).sum();
        lignes.push(LigneRecap {
            user_id: *id,
            rang: f.rang.clone(),
            rr_gagnes,
            matchs: matchs.len() as u32,
            victoires: matchs.iter().filter(|m| m.gagne == Some(true)).count() as u32,
            defaites: matchs.iter().filter(|m| m.gagne == Some(false)).count() as u32,
            meilleur: matchs.iter().max_by_key(|m| (m.kills, m.score)).map(|m| (*m).clone()),
        });
    }
    if lignes.is_empty() {
        return None;
    }
    lignes.sort_by(|a, b| b.rr_gagnes.cmp(&a.rr_gagnes).then(b.matchs.cmp(&a.matchs)));
    Some(Recap { depuis_ms, jusqu_a_ms, lignes, sans_match })
}

/// Le texte du récap, mis en forme comme un message de la 0.2.0 : un titre
/// daté, un tableau d'une ligne par membre qui a joué (du plus grand gain
/// de RR au plus petit), un graphique des RR gagnés dès qu'ils sont deux,
/// et ceux qui n'ont pas joué en bas. Trop long pour un message, le
/// graphique s'en va d'abord, puis les dernières lignes.
pub fn composer_recap(r: &Recap, pseudo: impl Fn(UserId) -> String) -> String {
    let titre = format!(
        "### 📅 La semaine du groupe · du {} au {}",
        jour(r.depuis_ms),
        jour(r.jusqu_a_ms.saturating_sub(1))
    );
    let ligne = |i: usize, l: &LigneRecap| {
        let rr = if l.rr_gagnes >= 0 { format!("+{}", l.rr_gagnes) } else { l.rr_gagnes.to_string() };
        let meilleur = match &l.meilleur {
            Some(m) => {
                let ace = if m.manches_detail.as_ref().is_some_and(|d| d.aces > 0) { " · ace" } else { "" };
                format!(
                    "{} {} / {} / {} · {}{ace}",
                    echapper_marques(&m.agent),
                    m.kills,
                    m.deaths,
                    m.assists,
                    echapper_marques(&m.carte)
                )
            }
            None => "—".into(),
        };
        format!(
            "\n| {} | {} | {} · {} RR | {rr} | {} | {} / {} | {meilleur} |",
            i + 1,
            echapper_marques(&pseudo(l.user_id)),
            ki_protocol::nom_de_rang(l.rang.tier),
            l.rang.rr,
            l.matchs,
            l.victoires,
            l.defaites
        )
    };
    let sans_match = if r.sans_match.is_empty() {
        String::new()
    } else {
        let noms: Vec<String> = r.sans_match.iter().map(|id| echapper_marques(&pseudo(*id))).collect();
        format!("\n*Pas de match cette semaine : {}*", noms.join(", "))
    };
    let graphique = (r.lignes.len() >= 2).then(|| {
        let x: Vec<String> = r.lignes.iter().take(ki_protocol::markup::POINTS_MAX).map(|l| pseudo(l.user_id)).collect();
        let valeurs: Vec<i32> = r.lignes.iter().take(ki_protocol::markup::POINTS_MAX).map(|l| l.rr_gagnes).collect();
        let json = serde_json::json!({
            "type": "barres",
            "titre": "RR gagnés cette semaine",
            "unite": "RR",
            "x": x,
            "series": [{ "nom": "RR gagnés", "valeurs": valeurs }],
        });
        format!("\n```graphique\n{json}\n```")
    });
    let composer = |n: usize, avec_graphique: bool| {
        let mut texte = titre.clone();
        texte.push_str("\n| # | Joueur | Rang | RR gagnés | Matchs | V / D | Meilleur match |");
        texte.push_str("\n|---:|---|---|---:|---:|---|---|");
        for (i, l) in r.lignes.iter().take(n).enumerate() {
            texte.push_str(&ligne(i, l));
        }
        if n < r.lignes.len() {
            texte.push_str(&format!("\n*… et {} autres*", r.lignes.len() - n));
        }
        if avec_graphique {
            if let Some(g) = &graphique {
                texte.push_str(g);
            }
        }
        texte.push_str(&sans_match);
        texte
    };
    let mut texte = composer(r.lignes.len(), true);
    if texte.chars().count() > ki_protocol::MAX_CHAT_TEXT {
        texte = composer(r.lignes.len(), false);
    }
    let mut n = r.lignes.len();
    while texte.chars().count() > ki_protocol::MAX_CHAT_TEXT && n > 1 {
        n -= 1;
        texte = composer(n, false);
    }
    texte
}

/// « 8 septembre », depuis des millisecondes Unix. En UTC : à une heure
/// près, la soirée est la même à Paris.
fn jour(ms: u64) -> String {
    use chrono::Datelike;
    const MOIS: [&str; 12] = [
        "janvier", "février", "mars", "avril", "mai", "juin",
        "juillet", "août", "septembre", "octobre", "novembre", "décembre",
    ];
    match chrono::DateTime::from_timestamp_millis(ms as i64) {
        Some(d) => format!("{} {}", d.day(), MOIS[(d.month0() as usize).min(11)]),
        None => "?".into(),
    }
}

/// Dimanche, à partir de 19 h 30 UTC — 21 h 30 à Paris l'été, 20 h 30
/// l'hiver : le moment où la semaine se raconte.
pub fn heure_du_recap(ms: u64) -> bool {
    use chrono::{Datelike, Timelike, Weekday};
    let Some(d) = chrono::DateTime::from_timestamp_millis(ms as i64) else {
        return false;
    };
    d.weekday() == Weekday::Sun && (d.hour() > 19 || (d.hour() == 19 && d.minute() >= 30))
}

// ---------------------------------------------------------------------
// La page du groupe
// ---------------------------------------------------------------------

/// Ce que la page du groupe reçoit d'un membre sans porter ses soixante
/// matchs : les bilans à sept et trente jours, la forme, la série, les
/// agents, cartes et duos du mois — tout par les formules de
/// `ki-protocol`, classé seulement. Calculé à l'envoi, jamais stocké.
fn bilan_membre(f: &FicheValorant, maintenant: u64) -> BilanMembre {
    let sept = maintenant.saturating_sub(7 * JOUR_MS);
    let trente = maintenant.saturating_sub(30 * JOUR_MS);
    let compte = |(nom, b): (String, ki_protocol::Bilan)| (nom, b.matchs, b.victoires);
    BilanMembre {
        sept_jours: f.bilan(sept, u64::MAX, true),
        trente_jours: f.bilan(trente, u64::MAX, true),
        serie: f.serie(),
        forme: f.forme(10),
        agents: f.par_agent(trente, u64::MAX, true).into_iter().take(3).map(compte).collect(),
        cartes: f.par_carte(trente, u64::MAX, true).into_iter().take(5).map(compte).collect(),
        duos: f.duos(trente, u64::MAX).into_iter().take(5).collect(),
    }
}

/// Les 168 cases `[jour UTC 0 = lundi … 6][heure 0..24]` des parties
/// commencées depuis trente jours, tous membres et modes. Le jour se
/// calcule sans calendrier : le 1er janvier 1970 était un jeudi, soit le
/// jour 3 d'une semaine qui commence le lundi. Vide si tout est à zéro.
fn activite_de<'a>(fiches: impl Iterator<Item = &'a FicheValorant>, maintenant: u64) -> Vec<u16> {
    let depuis = maintenant.saturating_sub(30 * JOUR_MS);
    let mut cases = vec![0u16; 7 * 24];
    for m in fiches.flat_map(|f| f.matchs.iter()) {
        if m.date < depuis {
            continue;
        }
        let jour = ((m.date / JOUR_MS + 3) % 7) as usize;
        let heure = ((m.date / 3_600_000) % 24) as usize;
        if let Some(c) = cases.get_mut(jour * 24 + heure) {
            *c = c.saturating_add(1);
        }
    }
    if cases.iter().all(|c| *c == 0) {
        Vec::new()
    } else {
        cases
    }
}

/// Les parties commencées depuis `depuis` (ramené à [`SOIREE_MAX_MS`] au
/// plus), de la plus récente à la plus ancienne et [`SOIREE_PARTIES_MAX`]
/// au plus : un match joué ensemble — le même `id` chez plusieurs membres
/// — n'en fait qu'une, avec une ligne par membre, la meilleure en tête.
/// Chaque ligne porte les RR de la partie et le palier d'avant et
/// d'après, lus dans l'historique du membre, et ses médailles.
fn soiree_de(fiches: &BTreeMap<UserId, FicheValorant>, depuis: u64, maintenant: u64) -> Vec<PartieSoiree> {
    let mut parties = parties_de(fiches, depuis.max(maintenant.saturating_sub(SOIREE_MAX_MS)));
    parties.truncate(SOIREE_PARTIES_MAX);
    parties
}

/// Les parties commencées depuis `depuis`, toutes : de la plus récente à
/// la plus ancienne, l'identifiant départageant deux débuts égaux — l'ordre
/// que suit [`ki_protocol::CurseurMatchs`]. Un match joué ensemble n'en
/// fait qu'une, avec une ligne par membre, la meilleure en tête.
fn parties_de(fiches: &BTreeMap<UserId, FicheValorant>, depuis: u64) -> Vec<PartieSoiree> {
    let mut parties: Vec<PartieSoiree> = Vec::new();
    let mut par_id: HashMap<&str, usize> = HashMap::new();
    for (&user_id, f) in fiches {
        let mut points: Vec<&PointRR> = f.historique_rr.iter().collect();
        points.sort_by_key(|p| p.date);
        for m in f.matchs.iter().filter(|m| m.date >= depuis) {
            let point = points.iter().position(|p| !m.id.is_empty() && p.match_id == m.id);
            let (delta_rr, tier_avant, tier) = match point {
                Some(k) => (Some(points[k].delta), k.checked_sub(1).map_or(0, |j| points[j].tier), points[k].tier),
                None => (None, 0, m.tier),
            };
            let medailles = f
                .medailles
                .as_ref()
                .and_then(|md| md.du_match(&m.id))
                .map(|x| x.medailles.clone())
                .unwrap_or_default();
            let joueur = JoueurSoiree {
                user_id,
                agent: m.agent.clone(),
                kills: m.kills,
                deaths: m.deaths,
                assists: m.assists,
                score: m.score,
                manches: m.manches,
                gagne: m.gagne,
                deroule: m.manches_detail.as_ref().map(|d| d.deroule.clone()).unwrap_or_default(),
                perf: m.perf,
                mvp: m.mvp,
                delta_rr,
                tier_avant,
                tier,
                medailles,
            };
            let deja = (!m.id.is_empty()).then(|| par_id.get(m.id.as_str()).copied()).flatten();
            let i = match deja {
                Some(i) => i,
                None => {
                    parties.push(PartieSoiree {
                        id: m.id.clone(),
                        date: m.date,
                        carte: m.carte.clone(),
                        mode: m.mode.clone(),
                        duree_s: m.duree_s,
                        joueurs: Vec::new(),
                    });
                    if !m.id.is_empty() {
                        par_id.insert(m.id.as_str(), parties.len() - 1);
                    }
                    parties.len() - 1
                }
            };
            if !parties[i].joueurs.iter().any(|j| j.user_id == user_id) {
                parties[i].joueurs.push(joueur);
            }
        }
    }
    parties.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.id.cmp(&b.id)));
    for p in &mut parties {
        p.joueurs.sort_by_key(|j| std::cmp::Reverse(j.score));
    }
    parties
}

/// Une page de la réponse à `MatchsValorant` : les parties qui suivent
/// `apres` dans `parties` (rangées comme [`parties_de`] les rend), autant
/// que la ligne en porte sous [`STATS_MAX_BYTES`], et où reprendre s'il en
/// reste. Une page porte toujours au moins une partie quand il y en a : la
/// lecture avance.
pub fn message_matchs(depuis: u64, apres: Option<ki_protocol::CurseurMatchs>, parties: Vec<PartieSoiree>) -> ServerMsg {
    use ki_protocol::CurseurMatchs;
    // La place de ce qui entoure les parties : le type, les bornes, les
    // deux curseurs.
    const ENVELOPPE: usize = 512;
    let reste: Vec<PartieSoiree> = match &apres {
        Some(curseur) => parties.into_iter().filter(|p| curseur.avant(p)).collect(),
        None => parties,
    };
    let mut taille = ENVELOPPE;
    let mut combien = 0;
    for p in &reste {
        // La partie et sa virgule.
        taille += serde_json::to_vec(p).map_or(usize::MAX / 2, |o| o.len()) + 1;
        if taille > STATS_MAX_BYTES && combien > 0 {
            break;
        }
        combien += 1;
    }
    let suite = (combien < reste.len()).then(|| CurseurMatchs::de(&reste[combien - 1]));
    let mut page = reste;
    page.truncate(combien);
    ServerMsg::MatchsDuGroupe { depuis, apres, parties: page, suite }
}

/// La réponse à `SoireeValorant`, sous le budget d'une ligne : une soirée
/// de quarante parties à dix ne tiendrait pas ; les plus anciennes partent
/// d'abord, jamais la plus récente.
pub fn message_soiree(depuis: u64, mut parties: Vec<PartieSoiree>) -> ServerMsg {
    loop {
        let candidat = ServerMsg::Soiree { depuis, parties };
        let taille = serde_json::to_vec(&candidat).map_or(usize::MAX, |o| o.len());
        let ServerMsg::Soiree { parties: rendues, .. } = candidat else { unreachable!() };
        parties = rendues;
        if taille <= STATS_MAX_BYTES || parties.len() <= 1 {
            return ServerMsg::Soiree { depuis, parties };
        }
        // Un quart de moins à chaque tour : quelques tours au pire.
        let garder = parties.len() - (parties.len() / 4).max(1);
        parties.truncate(garder);
    }
}

/// Le message de la page du groupe, sous le budget d'une ligne : cinq
/// matchs et dix points par membre ; si la ligne dépasse
/// [`STATS_MAX_BYTES`], on allège tout le monde d'un cran — jamais un
/// membre de moins. `resumes(n_matchs, n_points)` rend les fiches au
/// palier demandé. Si même à zéro match ça ne tient pas, le message part
/// sans esports ni activité : les fiches d'abord.
pub fn message_stats(
    resumes: impl Fn(usize, usize) -> Vec<FicheMembre>,
    esports: Vec<MatchEsport>,
    activite: Vec<u16>,
) -> ServerMsg {
    for (n_m, n_p) in PALIERS_RESUME {
        let candidat = ServerMsg::StatsValorant {
            fiches: resumes(n_m, n_p),
            esports: esports.clone(),
            activite: activite.clone(),
        };
        if let Ok(octets) = serde_json::to_vec(&candidat) {
            if octets.len() <= STATS_MAX_BYTES {
                tracing::debug!(
                    "VALORANT : page du groupe en {} octets, {n_m} matchs et {n_p} points par membre",
                    octets.len()
                );
                return candidat;
            }
        }
    }
    tracing::warn!("VALORANT : la page du groupe dépasse le budget même sans match : envoyée sans esports ni activité");
    ServerMsg::StatsValorant {
        fiches: resumes(0, 0),
        esports: Vec::new(),
        activite: Vec::new(),
    }
}

fn lire<T: serde::de::DeserializeOwned>(chemin: &std::path::Path) -> BTreeMap<UserId, T> {
    match std::fs::read_to_string(chemin) {
        Ok(texte) => serde_json::from_str(&texte).unwrap_or_else(|e| {
            crate::store::mettre_de_cote(chemin, &e);
            BTreeMap::new()
        }),
        Err(_) => BTreeMap::new(),
    }
}

fn ecrire<T: Serialize>(chemin: &std::path::Path, valeur: &BTreeMap<UserId, T>) {
    if let Some(parent) = chemin.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match serde_json::to_vec_pretty(valeur) {
        Ok(octets) => {
            if let Err(e) = crate::store::write_atomic(chemin, &octets) {
                tracing::warn!(
                    "VALORANT : écriture de {} impossible : {e}",
                    chemin.display()
                );
            }
        }
        Err(e) => tracing::warn!("VALORANT : sérialisation impossible : {e}"),
    }
}

/// La clé : la variable d'environnement d'abord, le fichier ensuite.
/// Jamais dans le binaire ni dans le dépôt.
fn cle_henrik(data_dir: &str) -> Option<String> {
    let env = std::env::var("KI_HENRIK_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    env.or_else(|| {
        std::fs::read_to_string(PathBuf::from(data_dir).join("henrik.key"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    })
}

pub fn maintenant_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Le fil HenrikDev
// ---------------------------------------------------------------------------

/// Vingt requêtes par minute glissante : on note l'heure de chacune, et
/// quand la file est pleine on attend que la plus vieille ait une minute.
/// Et quand HenrikDev a dit 429, le seau est **gelé** jusqu'à l'heure
/// qu'il a donnée : tout le fil attend, pas seulement la requête refusée.
struct Seau {
    passees: VecDeque<Instant>,
    gel_jusqua: Option<Instant>,
}

impl Seau {
    fn new() -> Self {
        Self {
            passees: VecDeque::with_capacity(BUDGET_PAR_MINUTE),
            gel_jusqua: None,
        }
    }

    fn prendre(&mut self) {
        if let Some(fin) = self.gel_jusqua.take() {
            let reste = fin.saturating_duration_since(Instant::now());
            if !reste.is_zero() {
                std::thread::sleep(reste);
            }
        }
        let fenetre = Duration::from_secs(60);
        while self.passees.front().is_some_and(|t| t.elapsed() >= fenetre) {
            self.passees.pop_front();
        }
        if self.passees.len() >= BUDGET_PAR_MINUTE {
            if let Some(plus_vieille) = self.passees.front() {
                let attente = fenetre.saturating_sub(plus_vieille.elapsed());
                std::thread::sleep(attente);
            }
            self.passees.pop_front();
        }
        self.passees.push_back(Instant::now());
    }

    /// Gèle le seau pour `duree` — plafonnée, l'en-tête vient du réseau.
    /// Un gel plus long déjà posé reste.
    fn geler(&mut self, duree: Duration) {
        let fin = Instant::now() + duree.min(GEL_MAX);
        if self.gel_jusqua.is_none_or(|f| f < fin) {
            self.gel_jusqua = Some(fin);
        }
    }

    /// Gelé, et jusqu'à quand.
    fn gele(&self) -> Option<Duration> {
        self.gel_jusqua
            .map(|f| f.saturating_duration_since(Instant::now()))
            .filter(|d| !d.is_zero())
    }
}

/// `Retry-After` d'un 429 : des secondes, ou une date HTTP (RFC 2822).
/// `None` s'il manque ou ne se lit pas.
fn lire_retry_after(valeur: Option<&str>) -> Option<Duration> {
    let v = valeur?.trim();
    if let Ok(s) = v.parse::<u64>() {
        return Some(Duration::from_secs(s));
    }
    let date = chrono::DateTime::parse_from_rfc2822(v).ok()?;
    let reste = date.timestamp_millis().saturating_sub(chrono::Utc::now().timestamp_millis());
    Some(Duration::from_millis(reste.max(0) as u64))
}

enum Erreur {
    Introuvable,
    /// Trop de requêtes : le seau est gelé, on ne réessaie pas.
    Limite,
    Autre(String),
}

impl Erreur {
    fn message(&self) -> String {
        match self {
            Erreur::Introuvable => "compte Riot introuvable — vérifie le pseudo et le tag".into(),
            Erreur::Limite => "HenrikDev est saturé, réessaie dans une minute".into(),
            Erreur::Autre(e) => format!("HenrikDev ne répond pas : {e}"),
        }
    }
}

struct Api {
    agent: ureq::Agent,
    cle: String,
    seau: Seau,
    compteurs: Arc<Compteurs>,
    /// Pourquoi les prochaines requêtes partent — posé par le fil avant
    /// chaque travail, lu par le journal.
    motif: Motif,
}

/// Ce qu'une réponse de HenrikDev peut peser : l'historique de cinq matchs
/// en fait un ou deux mégaoctets. Au-delà, ce n'est pas une réponse normale,
/// et la lire entière ferait gonfler la mémoire du serveur.
const REPONSE_MAX: u64 = 8 * 1024 * 1024;

/// Le JSON d'une réponse, lu avec une borne.
fn json_borne(reponse: ureq::Response) -> Result<Value, String> {
    use std::io::Read as _;
    let mut octets = Vec::new();
    reponse
        .into_reader()
        .take(REPONSE_MAX + 1)
        .read_to_end(&mut octets)
        .map_err(|e| e.to_string())?;
    if octets.len() as u64 > REPONSE_MAX {
        return Err("réponse trop grosse".into());
    }
    serde_json::from_slice(&octets).map_err(|e| e.to_string())
}

impl Api {
    /// Une requête, une seule : un 429 gèle le seau le temps que
    /// HenrikDev demande (`Retry-After`, sinon [`GEL_DEFAUT`]) et rend
    /// `Limite` — le travail en cours s'arrête là, le suivant attendra la
    /// fin du gel avant de partir.
    fn get(&mut self, chemin: &str) -> Result<Value, Erreur> {
        let url = format!("{BASE}{chemin}");
        self.seau.prendre();
        let point = PointApi::de(chemin);
        let depart = Instant::now();
        let ms = maintenant_ms();
        let reponse = self.agent.get(&url).set("Authorization", &self.cle).call();
        let code = match &reponse {
            Ok(_) => 200,
            Err(ureq::Error::Status(code, _)) => *code,
            Err(_) => 0,
        };
        self.compteurs.noter(Requete {
            ms,
            motif: self.motif,
            point,
            code,
            duree_ms: depart.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
        });
        match reponse {
            Ok(reponse) => json_borne(reponse).map_err(Erreur::Autre),
            Err(ureq::Error::Status(404, _)) => Err(Erreur::Introuvable),
            Err(ureq::Error::Status(429, reponse)) => {
                let gel = lire_retry_after(reponse.header("Retry-After")).unwrap_or(GEL_DEFAUT);
                self.seau.geler(gel);
                tracing::warn!(
                    "VALORANT : HenrikDev renvoie 429 ({}, {}) — fil gelé {} s",
                    self.motif.nom(),
                    point.nom(),
                    self.seau.gele().unwrap_or_default().as_secs()
                );
                Err(Erreur::Limite)
            }
            Err(ureq::Error::Status(code, reponse)) => {
                let detail = json_borne(reponse)
                    .ok()
                    .and_then(|v| v["errors"][0]["message"].as_str().map(|m| ki_protocol::safe_display(m, 160)))
                    .unwrap_or_default();
                Err(Erreur::Autre(
                    format!("HTTP {code} {detail}").trim().to_string(),
                ))
            }
            Err(e) => Err(Erreur::Autre(e.to_string())),
        }
    }
}

fn fil(
    cle: String,
    etat: Arc<Etat>,
    rx: Receiver<Travail>,
    tx: Sender<Resultat>,
    travaux: Sender<Travail>,
) {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .user_agent(concat!("ki-chat-server/", env!("CARGO_PKG_VERSION")))
        .build();
    let mut api = Api {
        agent,
        cle,
        seau: Seau::new(),
        compteurs: Arc::clone(&etat.compteurs),
        motif: Motif::Periodique,
    };
    for travail in rx {
        match travail {
            Travail::Lier { user_id, nom, tag } => {
                api.motif = Motif::Liaison;
                let resultat = lier(&mut api, &etat, user_id, &nom, &tag);
                // La place en file se rend une fois répondu : pendant les
                // sept requêtes, un second clic est refusé.
                etat.fil.liaisons_en_file.lock().unwrap().remove(&user_id);
                let (ok, message, riot_id) = match resultat {
                    Ok(fiche) => {
                        let m = format!(
                            "compte lié : {} · {} · {}",
                            fiche.riot_id,
                            fiche.region.to_uppercase(),
                            resume_rang(&fiche.rang)
                        );
                        (true, m, Some(fiche.riot_id))
                    }
                    Err(e) => (false, e.message(), None),
                };
                let _ = tx.send(Resultat::Liaison {
                    user_id,
                    ok,
                    message,
                    riot_id,
                });
            }
            Travail::Esports => {
                api.motif = Motif::Esports;
                // Le calendrier complet d'abord ; s'il tombe (HenrikDev a
                // renvoyé 500 sur l'ensemble un soir de septembre 2026), la
                // seule région qui nous intéresse, puis l'international.
                // Même raté, il est daté de maintenant : pas de nouvel essai
                // avant une heure — et une seule ligne de journal pour les
                // trois essais. Un 429 arrête tout : chaque variante de
                // plus attendrait la fin du gel pour se faire refuser à son
                // tour, et les relances derrière dériveraient d'autant.
                let mut matchs = None;
                let mut echecs = Vec::new();
                let mut sature = false;
                for filtre in ["", "?region=emea", "?region=international"] {
                    match api.get(&format!("/valorant/v1/esports/schedule{filtre}")) {
                        Ok(v) => {
                            matchs = Some(calendrier_esport(&v, maintenant_ms()));
                            break;
                        }
                        Err(Erreur::Limite) => {
                            echecs.push(Erreur::Limite.message());
                            sature = true;
                            break;
                        }
                        Err(e) => echecs.push(e.message()),
                    }
                }
                // La source officielle en panne, VLR prend le relais : les
                // événements à venir ou en cours, puis leurs matchs.
                if matchs.is_none() && !sature {
                    match calendrier_vlr(&mut api, maintenant_ms()) {
                        Ok(liste) if !liste.is_empty() => {
                            tracing::info!("VALORANT : calendrier esport lu chez VLR ({} matchs)", liste.len());
                            matchs = Some(liste);
                        }
                        Ok(_) => echecs.push("VLR : rien à venir".into()),
                        Err(e) => echecs.push(format!("VLR : {}", e.message())),
                    }
                }
                if matchs.is_none() {
                    echecs.dedup();
                    tracing::warn!(
                        "VALORANT : calendrier esport illisible chez HenrikDev ({}) — nouvel essai dans une heure",
                        echecs.join(" ; ")
                    );
                }
                let matchs = matchs.unwrap_or_else(|| etat.esports.lock().unwrap().1.clone());
                *etat.esports.lock().unwrap() = (maintenant_ms(), matchs);
                etat.esports_en_cours.store(false, Ordering::Relaxed);
            }
            Travail::Rafraichir { user_id, motif } => {
                // Le motif qui compte est celui de la file, fusionné depuis
                // l'envoi : un périodique devenu relance entre-temps relit
                // en relance.
                let motif = etat.fil.prendre(user_id, motif);
                let compte = etat.comptes.lock().unwrap().get(&user_id).cloned();
                let Some(compte) = compte else { continue };
                let maj = etat.fiches.lock().unwrap().get(&user_id).map(|f| f.maj);
                if relecture_inutile(motif, maj, maintenant_ms()) {
                    tracing::debug!(
                        "VALORANT : fiche de {} fraîche, relecture {} sautée",
                        compte.riot_id(),
                        motif.nom()
                    );
                    continue;
                }
                api.motif = motif;
                let lies = etat.lies();
                let resultat = construire(&mut api, &compte, None, &lies).map(|(mut fiche, co)| {
                    // Ses médailles, si un match est nouveau ou qu'elles ont
                    // vieilli — et s'il les veut.
                    let maintenant = maintenant_ms();
                    let relire = etat.veut_medailles(user_id) && !etat.medailles_au_repit(user_id, maintenant) && {
                        let fiches = etat.fiches.lock().unwrap();
                        medailles_a_relire(fiches.get(&user_id), &fiche, maintenant)
                    };
                    if relire {
                        fiche.medailles = lire_medailles(&mut api, &etat, user_id, &compte, &acte_courant(&fiche));
                    }
                    // Sa maîtrise des agents et son équipe Premier, quand
                    // elles ont vieilli.
                    let supplements = if etat.supplements_au_repit(user_id, maintenant) {
                        (false, false)
                    } else {
                        supplements_a_relire(etat.fiches.lock().unwrap().get(&user_id), maintenant)
                    };
                    lire_supplements(&mut api, &etat, user_id, &compte, &lies, &mut fiche, supplements);
                    (fiche, co)
                });
                if let Some(r) = apres_lecture(&etat, user_id, &compte, motif, resultat, &travaux) {
                    let _ = tx.send(r);
                }
            }
        }
    }
}

/// Fraîcheur : une fiche relue il y a moins de [`FRAICHEUR`] ne se relit
/// pas pour un périodique — la lecture qui vient de finir a déjà vu ce
/// qu'il y avait à voir. Tout autre motif passe : une relance attend un
/// match précis, un co-membre porte l'information qu'une annonce
/// l'attend (et s'il venait d'être relu *avant* que le match soit indexé,
/// c'est justement lui qu'il faut relire — sinon l'annonce sort sans sa
/// ligne, et son périodique la redit trente minutes plus tard). La
/// tempête du 5-stack, elle, est retenue en amont par [`Fil::pousser`].
fn relecture_inutile(motif: Motif, maj: Option<u64>, maintenant: u64) -> bool {
    motif == Motif::Periodique
        && maj.is_some_and(|maj| maintenant.saturating_sub(maj) < FRAICHEUR.as_millis() as u64)
}

/// Ce que le fil fait d'une lecture, réussie ou non. Réussie : l'échec
/// antérieur s'oublie, les matchs nouveaux partent vers l'annonce, la
/// fiche se fusionne et s'écrit, et une relance sans rien de neuf se
/// reprogramme tant que la fin de partie l'a jugé utile. Ratée : l'échec
/// est noté, fiche ou pas, pour que `a_rafraichir` n'y revienne pas
/// chaque minute — et **pas** de relance : sur un 429, elle relancerait
/// précisément quand HenrikDev sature ; le périodique reprendra la fin de
/// partie. Rend ce qu'il y a à relayer aux clients.
fn apres_lecture(
    etat: &Etat,
    user_id: UserId,
    compte: &CompteRiot,
    motif: Motif,
    resultat: Result<(FicheValorant, CoMembres), Erreur>,
    travaux: &Sender<Travail>,
) -> Option<Resultat> {
    match resultat {
        Ok((fiche, co)) => {
            let riot_id_lu = fiche.riot_id.clone();
            etat.fil.derniere_tentative.lock().unwrap().remove(&user_id);
            // `nouveaux` se juge sur la fiche fraîche : avec soixante
            // matchs accumulés, d'anciens ids redeviendraient « nouveaux »
            // et la relance de fin de partie (nouveaux == 0) ne partirait
            // plus.
            let nouveaux = etat.fil.nouveaux(user_id, &fiche, &co, travaux);
            if nouveaux > 0 {
                etat.sauver_fil();
            }
            let neuf = {
                // Refusées pendant la lecture : elle ne les remet pas.
                let veut = etat.veut_medailles(user_id);
                let mut fiches = etat.fiches.lock().unwrap();
                let ancienne = fiches.remove(&user_id);
                let avant = ancienne.clone();
                let mut fiche = match ancienne {
                    Some(ancienne) => fusionner(ancienne, fiche),
                    None => fiche,
                };
                if !veut {
                    fiche.medailles = None;
                }
                let neuf = avant.is_none_or(|avant| !meme_fiche(&avant, &fiche));
                fiches.insert(user_id, fiche);
                neuf
            };
            etat.sauver_fiches();
            // Le compte a changé de Riot ID — même puuid, la lecture vient
            // de le dire : le lien suit, sans requête ni geste du membre.
            if etat.renommer(user_id, &compte.puuid, &riot_id_lu) {
                etat.sauver_comptes();
            }
            // Rien de neuf après une fin de partie : HenrikDev n'a pas
            // encore le match, on relira.
            if let Motif::Relance { essai, max } = motif {
                if nouveaux == 0 && essai + 1 < max {
                    etat.fil.relances.lock().unwrap().insert(
                        user_id,
                        Relance {
                            quand: Instant::now() + RELANCE_DELAI,
                            essai: essai + 1,
                            max,
                        },
                    );
                }
            }
            Some(Resultat::Fiche { user_id, neuf })
        }
        Err(e) => {
            tracing::warn!(
                "VALORANT : fiche de {} non rafraîchie ({}) : {}",
                compte.riot_id(),
                motif.nom(),
                e.message()
            );
            etat.fil
                .derniere_tentative
                .lock()
                .unwrap()
                .insert(user_id, maintenant_ms());
            None
        }
    }
}

fn resume_rang(r: &RangValorant) -> String {
    if r.tier == 0 {
        ki_protocol::nom_de_rang(0)
    } else {
        format!("{} {} RR", ki_protocol::nom_de_rang(r.tier), r.rr)
    }
}

/// Résout le compte, construit la fiche, enregistre les deux.
fn lier(
    api: &mut Api,
    etat: &Etat,
    user_id: UserId,
    nom: &str,
    tag: &str,
) -> Result<FicheValorant, Erreur> {
    let compte = api.get(&format!("/valorant/v2/account/{}/{}", enc(nom), enc(tag)))?;
    let d = &compte["data"];
    let puuid = d["puuid"].as_str().ok_or(Erreur::Introuvable)?.to_string();
    let region = d["region"].as_str().unwrap_or("eu").to_string();
    let plateformes: Vec<&str> = d["platforms"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let plateforme =
        if plateformes.iter().any(|p| p.eq_ignore_ascii_case("pc")) || plateformes.is_empty() {
            "pc"
        } else {
            "console"
        }
        .to_string();
    let compte = CompteRiot {
        nom: d["name"].as_str().unwrap_or(nom).to_string(),
        tag: d["tag"].as_str().unwrap_or(tag).to_string(),
        puuid,
        region,
        plateforme,
        depuis: maintenant_ms(),
    };
    let niveau = d["account_level"].as_u64().unwrap_or(0) as u32;
    let lies = etat.lies();
    let (mut fiche, _) = construire(api, &compte, Some(niveau), &lies)?;
    // Le compte dit la carte et le titre portés maintenant ; ses matchs,
    // ceux de sa dernière partie. Le compte d'abord, à la liaison.
    if let Some(carte) = d["card"].as_str().and_then(ki_protocol::uuid_valorant) {
        fiche.carte_joueur = carte;
    }
    if let Some(titre) = d["title"].as_str().and_then(ki_protocol::uuid_valorant) {
        fiche.titre_joueur = titre;
    }
    // Ses médailles aussi, sans attendre que son ki-chat les lise dans
    // son client Riot — s'il les veut.
    if etat.veut_medailles(user_id) {
        fiche.medailles = lire_medailles(api, etat, user_id, &compte, &acte_courant(&fiche));
    }
    // Sa maîtrise des agents et son équipe Premier, tout de suite aussi.
    lire_supplements(api, etat, user_id, &compte, &lies, &mut fiche, (true, true));
    // Si le membre relie le même compte (ou se renomme : même puuid), sa
    // fiche accumulée reste ; un autre compte repart de zéro. Ça se lit
    // avant d'écrire le nouveau compte — et avant le rattrapage, parce
    // que les trois couches s'empilent dans un ordre précis (voir
    // `empiler_a_la_liaison`). L'ancienne fiche reste en place le temps
    // des deux requêtes d'archive : rien ne disparaît pendant qu'on
    // attend HenrikDev.
    let ancien_puuid = etat.comptes.lock().unwrap().get(&user_id).map(|c| c.puuid.clone());
    let ancienne = etat.fiches.lock().unwrap().get(&user_id).map(|f| (ancien_puuid.unwrap_or_default(), f.clone()));
    let archive = rattraper(api, &compte);
    let mut fiche = empiler_a_la_liaison(ancienne, &compte.puuid, fiche, archive);
    if !etat.veut_medailles(user_id) {
        fiche.medailles = None;
    }
    etat.comptes.lock().unwrap().insert(user_id, compte.clone());
    etat.fiches.lock().unwrap().insert(user_id, fiche.clone());
    // Ses matchs d'avant la liaison — rattrapés compris — ne s'annoncent
    // pas.
    etat.fil.connaitre(user_id, &fiche);
    etat.sauver_comptes();
    etat.sauver_fiches();
    etat.sauver_fil();
    Ok(fiche)
}

/// Les médailles d'un compte chez HenrikDev
/// (`/valorant/v1/by-puuid/accolades/…`, depuis sa v4.10) : les mêmes que
/// le client Riot donne à son joueur, pour
/// tout compte lié — plus besoin que le membre ait VALORANT ouvert avec
/// ki-chat. `acte` : l'acte en cours, au format court de HenrikDev
/// ([`acte_courant`]). Une absence n'est pas une erreur : `None`, et la
/// fiche garde les siennes.
fn lire_medailles(api: &mut Api, etat: &Etat, user_id: UserId, compte: &CompteRiot, acte: &str) -> Option<Medailles> {
    let maintenant = maintenant_ms();
    let lues = api
        .get(&format!("/valorant/v1/by-puuid/accolades/{}", compte.par_puuid()))
        .ok()
        // Le même compte, au puuid, et dit par la réponse : l'appel le
        // désigne déjà, la réponse le confirme.
        .filter(|r| r["data"]["account"]["puuid"].as_str().is_some_and(|p| p.eq_ignore_ascii_case(&compte.puuid)))
        .and_then(|r| medailles_de(&r, acte, maintenant));
    let mut ratees = etat.medailles_ratees.lock().unwrap();
    if lues.is_some() {
        ratees.remove(&user_id);
    } else {
        ratees.insert(user_id, maintenant);
    }
    lues
}

/// L'acte en cours d'après la fiche, au format court de HenrikDev
/// (« e9a2 ») : celui de son match le plus récent, sinon de son dernier
/// point de RR. Vide s'il n'a rien joué.
fn acte_courant(fiche: &FicheValorant) -> String {
    let par_match = fiche.matchs.iter().filter(|m| !m.saison.is_empty()).max_by_key(|m| m.date).map(|m| &m.saison);
    let par_point = || fiche.historique_rr.iter().filter(|p| !p.saison.is_empty()).max_by_key(|p| p.date).map(|p| &p.saison);
    par_match.or_else(par_point).cloned().unwrap_or_default()
}

/// Un nom venu de HenrikDev (agent, piste, équipe, conférence), débarrassé
/// des caractères de contrôle et borné : il finit à l'écran de chacun.
fn nom_lu(v: &Value) -> String {
    ki_protocol::safe_display(v.as_str().unwrap_or("").trim(), 64)
}

/// La maîtrise des agents d'un compte chez HenrikDev
/// (`/valorant/v1/by-puuid/agent-mastery/…`, depuis sa v4.10). `None` si
/// HenrikDev ne répond pas, ou parle d'un autre compte.
fn lire_maitrise(api: &mut Api, compte: &CompteRiot) -> Option<MaitriseAgents> {
    api.get(&format!("/valorant/v1/by-puuid/agent-mastery/{}", compte.par_puuid()))
        .ok()
        .and_then(|r| maitrise_de(&r, &compte.puuid, maintenant_ms()))
}

/// La maîtrise d'une réponse d'agent-mastery : les agents qu'il a
/// commencé à maîtriser (un niveau au moins), du plus haut niveau au plus
/// bas, puis par nom. `None` si la réponse ne parle pas de ce compte.
fn maitrise_de(reponse: &Value, puuid: &str, maintenant: u64) -> Option<MaitriseAgents> {
    let data = &reponse["data"];
    if !data["account"]["puuid"].as_str().is_some_and(|p| p.eq_ignore_ascii_case(puuid)) {
        return None;
    }
    let mut agents: Vec<MaitriseAgent> = data["agents"]
        .as_array()?
        .iter()
        .map(|a| MaitriseAgent {
            agent: nom_lu(&a["agent"]["name"]),
            pistes: a["tracks"]
                .as_array()
                .map(|pistes| {
                    pistes
                        .iter()
                        .take(ki_protocol::MAITRISE_PISTES_MAX)
                        .map(|p| PisteMaitrise { nom: nom_lu(&p["name"]), niveau: u16_sature(p["level"].as_u64().unwrap_or(0)) })
                        .collect()
                })
                .unwrap_or_default(),
        })
        .filter(|a| a.niveau() > 0)
        .collect();
    agents.sort_by(|a, b| b.niveau().cmp(&a.niveau()).then_with(|| a.agent.cmp(&b.agent)));
    agents.truncate(ki_protocol::MAITRISE_AGENTS_MAX);
    Some(MaitriseAgents { maj: maintenant, agents })
}

/// L'équipe Premier d'un compte chez HenrikDev
/// (`/valorant/v2/premier/players/{région}/{puuid}`, depuis sa v4.10). Un
/// 404 dit qu'il n'est dans aucune équipe : c'est une réponse, pas un
/// échec. `None` si HenrikDev ne répond pas.
fn lire_premier(api: &mut Api, compte: &CompteRiot, lies: &[(UserId, String)]) -> Option<PremierLu> {
    let maintenant = maintenant_ms();
    match api.get(&format!("/valorant/v2/premier/players/{}/{}", compte.region, enc(&compte.puuid))) {
        Ok(r) => premier_de(&r, &compte.puuid, lies, maintenant),
        Err(Erreur::Introuvable) => Some(PremierLu { maj: maintenant, equipe: None }),
        Err(_) => None,
    }
}

/// L'équipe d'une réponse de premier/players : son nom, son effectif, les
/// membres du groupe qui y jouent (`lies` : membre → puuid ; aucun puuid
/// ne sort d'ici) et sa saison en cours, si elle y est inscrite. `None`
/// si la réponse ne se lit pas, ou si l'équipe ne compte pas ce compte.
fn premier_de(reponse: &Value, puuid: &str, lies: &[(UserId, String)], maintenant: u64) -> Option<PremierLu> {
    let data = &reponse["data"];
    let membres: Vec<&str> = data["member"].as_array()?.iter().filter_map(|m| m["puuid"].as_str()).collect();
    if !membres.is_empty() && !membres.iter().any(|p| p.eq_ignore_ascii_case(puuid)) {
        return None;
    }
    let du_groupe = lies
        .iter()
        .filter(|(_, lie)| membres.iter().any(|p| p.eq_ignore_ascii_case(lie)))
        .map(|(id, _)| *id)
        .collect();
    let s = &data["current_season"];
    let saison = s["enrolled"].as_bool().unwrap_or(false).then(|| SaisonPremier {
        nom: nom_lu(&s["name"]),
        victoires: u16_sature(s["stats"]["wins"].as_u64().unwrap_or(0)),
        defaites: u16_sature(s["stats"]["losses"].as_u64().unwrap_or(0)),
        points: u32_sature(s["placement"]["points"].as_u64().unwrap_or(0)),
        division: u8_sature(s["placement"]["division"].as_u64().unwrap_or(0)),
        conference: nom_lu(&s["placement"]["conference"]),
        provisoire: s["placement"]["is_provisional"].as_bool().unwrap_or(false),
        promotion: s["has_earned_promotion_for_next_season"].as_bool().unwrap_or(false),
        prestige: s["has_earned_prestige"].as_bool().unwrap_or(false),
    });
    let equipe = EquipePremier {
        nom: nom_lu(&data["name"]),
        tag: nom_lu(&data["tag"]),
        effectif: u8_sature(membres.len() as u64),
        du_groupe,
        saison,
    };
    Some(PremierLu { maj: maintenant, equipe: Some(equipe) })
}

/// Faut-il relire la maîtrise, l'équipe Premier ? Quand on ne les a pas
/// encore, ou qu'elles ont plus de [`SUPPLEMENTS_FRAICHEUR`].
fn supplements_a_relire(ancienne: Option<&FicheValorant>, maintenant: u64) -> (bool, bool) {
    let vieille = |maj: Option<u64>| maj.is_none_or(|maj| maintenant.saturating_sub(maj) > SUPPLEMENTS_FRAICHEUR.as_millis() as u64);
    (
        vieille(ancienne.and_then(|f| f.maitrise.as_ref()).map(|m| m.maj)),
        vieille(ancienne.and_then(|f| f.premier.as_ref()).map(|p| p.maj)),
    )
}

/// Relit dans `fiche` ce que [`supplements_a_relire`] demande. Une lecture
/// ratée laisse le champ vide — la fusion garde alors l'ancien — et met le
/// membre au répit ([`SUPPLEMENTS_REPIT`]).
fn lire_supplements(
    api: &mut Api,
    etat: &Etat,
    user_id: UserId,
    compte: &CompteRiot,
    lies: &[(UserId, String)],
    fiche: &mut FicheValorant,
    (maitrise, premier): (bool, bool),
) {
    let mut rate = false;
    if maitrise {
        fiche.maitrise = lire_maitrise(api, compte);
        rate |= fiche.maitrise.is_none();
    }
    if premier {
        fiche.premier = lire_premier(api, compte, lies);
        rate |= fiche.premier.is_none();
    }
    let mut rates = etat.supplements_rates.lock().unwrap();
    if rate {
        rates.insert(user_id, maintenant_ms());
    } else if maitrise || premier {
        rates.remove(&user_id);
    }
}

/// Faut-il relire les médailles ? Quand on n'en a pas ; quand la fiche
/// fraîche porte un match que l'ancienne n'avait pas — il a pu en
/// rapporter ; quand elles ont plus de [`MEDAILLES_FRAICHEUR`] ; et une
/// fois de plus quand elles ont été lues trop tôt après la fin du dernier
/// match ([`MEDAILLES_MARGE`]).
fn medailles_a_relire(ancienne: Option<&FicheValorant>, neuve: &FicheValorant, maintenant: u64) -> bool {
    let Some(ancienne) = ancienne else { return true };
    let Some(medailles) = &ancienne.medailles else { return true };
    let nouveau_match = neuve
        .matchs
        .iter()
        .any(|m| !m.id.is_empty() && !ancienne.matchs.iter().any(|a| a.id == m.id));
    let vieillies = maintenant.saturating_sub(medailles.maj) > MEDAILLES_FRAICHEUR.as_millis() as u64;
    let marge = MEDAILLES_MARGE.as_millis() as u64;
    let trop_tot = neuve
        .matchs
        .iter()
        .chain(&ancienne.matchs)
        .map(|m| m.date.saturating_add(u64::from(m.duree_s) * 1000))
        .max()
        .is_some_and(|fin| medailles.maj < fin.saturating_add(marge) && maintenant >= fin.saturating_add(marge));
    nouveau_match || vieillies || trop_tot
}

/// Les médailles d'une réponse d'accolades. Seule la ligne du membre (son
/// puuid) compte dans les matchs : HenrikDev y met les dix joueurs. Une
/// médaille se reconnaît à son type, sinon à son uuid (celui de Riot).
/// L'acte en cours est celui de `acte` (« e9a2 ») dans le résumé, sinon
/// le plus récent qu'il contienne. `None` si la réponse ne dit rien : ni
/// résumé ni match.
fn medailles_de(reponse: &Value, acte: &str, maintenant: u64) -> Option<Medailles> {
    let data = &reponse["data"];
    let puuid = data["account"]["puuid"].as_str()?;
    let medaille = |m: &Value| {
        m["type"]
            .as_str()
            .and_then(Medaille::depuis_henrik)
            .or_else(|| m["id"].as_str().and_then(Medaille::depuis_uuid))
    };
    let comptes = |liste: &Value| -> Vec<CompteMedaille> {
        liste
            .as_array()
            .map(|l| {
                l.iter()
                    .filter_map(|m| {
                        Some(CompteMedaille {
                            medaille: medaille(m)?,
                            fois: u32::try_from(m["count"].as_u64()?).unwrap_or(u32::MAX),
                            meilleur: m["best_value"].as_f64().unwrap_or(0.0) as f32,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let resume = &data["summary"];
    let actes = resume["seasons"].as_array().map(Vec::as_slice).unwrap_or_default();
    let court = |a: &Value| a["season"]["short"].as_str().unwrap_or("").to_string();
    let cet_acte = if acte.is_empty() {
        actes.iter().max_by_key(|a| ordre_d_acte(&court(a)))
    } else {
        actes.iter().find(|a| court(a).eq_ignore_ascii_case(acte))
    };
    let matchs: Vec<MedaillesDuMatch> = data["matches"]
        .as_array()
        .map(|liste| {
            liste
                .iter()
                .filter_map(|m| {
                    let id = m["match_id"].as_str().filter(|id| !id.is_empty())?;
                    let joueur = m["players"].as_array()?.iter().find(|p| p["puuid"].as_str() == Some(puuid))?;
                    let medailles = joueur["accolades"]
                        .as_array()?
                        .iter()
                        .filter_map(|a| {
                            Some(MedailleGagnee {
                                medaille: medaille(a)?,
                                valeur: a["value"].as_f64()? as f32,
                                record: a["is_act_record"].as_bool().unwrap_or(false),
                            })
                        })
                        .collect();
                    Some(MedaillesDuMatch {
                        id: id.to_string(),
                        debut: iso_vers_ms(m["started_at"].as_str().unwrap_or("")),
                        medailles,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if !resume.is_object() && matchs.is_empty() {
        return None;
    }
    let nom = match cet_acte {
        Some(a) => acte_en_clair(&court(a)),
        None => acte_en_clair(acte),
    };
    Some(
        Medailles {
            maj: maintenant,
            acte: nom,
            cet_acte: cet_acte.map(|a| comptes(&a["accolades"])).unwrap_or_default(),
            carriere: comptes(&resume["all_time"]),
            matchs,
        }
        .nettoyer(),
    )
}

/// Le nom court d'un acte chez HenrikDev, découpé : la lettre (`e` des
/// épisodes, `v` des saisons annuelles), le numéro, l'acte. « e9a2 » →
/// ('e', 9, 2) ; « v26a5 » → ('v', 26, 5).
fn decouper_acte(court: &str) -> Option<(char, u32, usize)> {
    let court = court.trim().to_ascii_lowercase();
    let mut lettres = court.chars();
    let lettre = lettres.next().filter(|c| matches!(c, 'e' | 'v'))?;
    let (numero, acte) = lettres.as_str().split_once('a')?;
    Some((lettre, numero.parse().ok()?, acte.parse().ok()?))
}

/// Pour ranger les actes dans le temps : les saisons annuelles ont pris la
/// suite des épisodes en 2025 — V25 est l'épisode 10, V26 le 11.
fn ordre_d_acte(court: &str) -> (u32, usize) {
    match decouper_acte(court) {
        Some(('v', annee, acte)) => (annee.saturating_sub(15), acte),
        Some((_, episode, acte)) => (episode, acte),
        None => (0, 0),
    }
}

/// Le nom d'un acte comme le client l'écrit d'après le catalogue :
/// « V26 · ACTE V ». Les épisodes 10 et suivants sont devenus les saisons
/// V25, V26… : « e11a5 » s'écrit aussi « V26 · ACTE V ». Avant :
/// « E9 · ACTE II ». Vide si le nom court ne se lit pas.
fn acte_en_clair(court: &str) -> String {
    const ROMAINS: [&str; 6] = ["I", "II", "III", "IV", "V", "VI"];
    let Some((lettre, numero, acte)) = decouper_acte(court) else { return String::new() };
    let acte = ROMAINS.get(acte.wrapping_sub(1)).map_or_else(|| acte.to_string(), |r| (*r).to_string());
    match lettre {
        'v' => format!("V{numero} · ACTE {acte}"),
        _ if numero >= 10 => format!("V{} · ACTE {acte}", numero + 15),
        _ => format!("E{numero} · ACTE {acte}"),
    }
}

/// Des médailles neuves sur des anciennes : les neuves l'emportent —
/// l'acte, la carrière, la date —, et les matchs qu'elles ne couvrent plus
/// gardent les leurs, dans la limite des vingt plus récents.
fn unir_medailles(neuves: Option<Medailles>, anciennes: Option<Medailles>) -> Option<Medailles> {
    match (neuves, anciennes) {
        (Some(mut neuves), Some(anciennes)) => {
            for m in anciennes.matchs {
                if neuves.du_match(&m.id).is_none() {
                    neuves.matchs.push(m);
                }
            }
            Some(neuves.nettoyer())
        }
        (neuves, anciennes) => neuves.or(anciennes),
    }
}

/// À la liaison, l'ancienne fiche n'est gardée que si c'est le même
/// compte Riot — au puuid, pas au Riot ID, pour qu'un joueur qui se
/// renomme garde son historique. Sinon la neuve remplace tout.
fn fusion_a_la_liaison(
    ancienne: Option<(String, FicheValorant)>,
    puuid: &str,
    neuve: FicheValorant,
) -> FicheValorant {
    match ancienne {
        Some((ancien_puuid, ancienne)) if ancien_puuid == puuid => fusionner(ancienne, neuve),
        _ => neuve,
    }
}

/// Les trois couches d'une liaison, de la plus forte à la plus faible :
/// la fiche fraîche des trois requêtes classiques (elle porte le détail
/// des manches des cinq derniers matchs), puis la fiche accumulée sur le
/// disque si c'est le même compte (ses matchs ont été résumés en leur
/// temps avec leurs manches, leurs co-membres, leur party et leur durée),
/// et tout en bas l'archive de HenrikDev, qui ne sait rien de tout ça —
/// elle ne fait que combler les trous. Empilée au-dessus de la fiche
/// accumulée, l'archive écraserait cinquante matchs détaillés par leur
/// version muette à chaque re-liaison : c'est l'ordre qui protège.
fn empiler_a_la_liaison(
    ancienne: Option<(String, FicheValorant)>,
    puuid: &str,
    fraiche: FicheValorant,
    archive: FicheValorant,
) -> FicheValorant {
    let fiche = fusion_a_la_liaison(ancienne, puuid, fraiche);
    if archive.matchs.is_empty() && archive.historique_rr.is_empty() {
        return fiche;
    }
    fusionner(archive, fiche)
}

/// Le rattrapage, à la liaison seulement : les archives de HenrikDev —
/// soixante matchs (`v1/by-puuid/stored-matches`, sans plateforme dans le
/// chemin) et cent points de RR (`v2/by-puuid/stored-mmr-history`) —
/// rendues comme une fiche qui n'a que ça, à ranger sous les autres par
/// [`empiler_a_la_liaison`]. Deux requêtes tolérées : une archive muette
/// rend une fiche vide, qui ne change rien.
fn rattraper(api: &mut Api, compte: &CompteRiot) -> FicheValorant {
    let matchs = api
        .get(&format!(
            "/valorant/v1/by-puuid/stored-matches/{}/{}?size={RATTRAPAGE_MATCHS}",
            compte.region,
            enc(&compte.puuid)
        ))
        .unwrap_or(Value::Null);
    let points = api
        .get(&format!(
            "/valorant/v2/by-puuid/stored-mmr-history/{}?size={RATTRAPAGE_POINTS}",
            compte.par_puuid()
        ))
        .unwrap_or(Value::Null);
    let archive = fiche_archivee(&matchs, &points);
    if !archive.matchs.is_empty() || !archive.historique_rr.is_empty() {
        tracing::info!(
            "VALORANT : {} rattrapé — {} matchs et {} points archivés",
            compte.riot_id(),
            archive.matchs.len(),
            archive.historique_rr.len()
        );
    }
    archive
}

/// Les deux réponses d'archive réduites à une fiche qui n'a que des
/// matchs et des points — tout le reste à zéro, pour passer sous
/// [`fusionner`] comme une « ancienne » fiche.
fn fiche_archivee(matchs: &Value, points: &Value) -> FicheValorant {
    FicheValorant {
        matchs: matchs["data"]
            .as_array()
            .map(|l| l.iter().filter_map(resumer_match_stocke).take(RATTRAPAGE_MATCHS).collect())
            .unwrap_or_default(),
        historique_rr: points["data"]
            .as_array()
            .map(|l| l.iter().take(RATTRAPAGE_POINTS).map(point_rr).collect())
            .unwrap_or_default(),
        ..Default::default()
    }
}

/// La fiche fusionne l'ancienne et la neuve : les scalaires de la neuve
/// (sauf un niveau à zéro ou des saisons vides, qui gardent l'ancien),
/// l'union des matchs par `id` — la neuve gagne, elle porte les champs
/// de 0.1.40 — et l'union des points, par `match_id` ou, s'il manque,
/// par `(date, tier, rr)`. Tout est trié du plus récent au plus ancien et
/// plafonné à [`MATCHS_GARDES`] et [`HISTORIQUE_GARDES`]. Une neuve sans
/// match (un `v4/matches` en 429) laisse les anciens en place ; idem pour
/// l'historique.
/// Deux états d'une fiche disent-ils la même chose ? Les dates de relecture
/// (de la fiche, des médailles) n'en font pas partie : relire sans rien
/// trouver de neuf ne change rien pour qui regarde.
fn meme_fiche(a: &FicheValorant, b: &FicheValorant) -> bool {
    let sans_dates = |f: &FicheValorant| {
        let mut f = f.clone();
        f.maj = 0;
        if let Some(m) = f.medailles.as_mut() {
            m.maj = 0;
        }
        if let Some(m) = f.maitrise.as_mut() {
            m.maj = 0;
        }
        if let Some(p) = f.premier.as_mut() {
            p.maj = 0;
        }
        f
    };
    sans_dates(a) == sans_dates(b)
}

fn fusionner(ancienne: FicheValorant, neuve: FicheValorant) -> FicheValorant {
    let mut fiche = neuve;
    if fiche.niveau == 0 {
        fiche.niveau = ancienne.niveau;
    }
    if fiche.saisons.is_empty() {
        fiche.saisons = ancienne.saisons;
    }
    // Une relecture sans match (429, liste vide) ne dit rien de la carte :
    // celle d'avant reste.
    if fiche.carte_joueur.is_empty() {
        fiche.carte_joueur = ancienne.carte_joueur;
    }
    if fiche.titre_joueur.is_empty() {
        fiche.titre_joueur = ancienne.titre_joueur;
    }
    // Les médailles : les neuves l'emportent, celles d'avant comblent les
    // matchs qu'elles ne couvrent plus ; une relecture sans médailles
    // (pas de match nouveau, ou HenrikDev muet) garde celles d'avant.
    fiche.medailles = unir_medailles(fiche.medailles.take(), ancienne.medailles);
    // La maîtrise et l'équipe Premier ne se relisent que de temps en temps :
    // une relecture qui ne les a pas demandées (ou les a ratées) garde
    // celles d'avant.
    if fiche.maitrise.is_none() {
        fiche.maitrise = ancienne.maitrise;
    }
    if fiche.premier.is_none() {
        fiche.premier = ancienne.premier;
    }
    // Un match d'id vide n'est comparable à rien : il reste des deux côtés.
    let connus: BTreeSet<String> = fiche
        .matchs
        .iter()
        .filter(|m| !m.id.is_empty())
        .map(|m| m.id.clone())
        .collect();
    fiche
        .matchs
        .extend(ancienne.matchs.into_iter().filter(|m| m.id.is_empty() || !connus.contains(&m.id)));
    fiche.matchs.sort_by_key(|m| std::cmp::Reverse(m.date));
    fiche.matchs.truncate(MATCHS_GARDES);

    let cle = |p: &PointRR| -> (String, u64, u8, u16) {
        if p.match_id.is_empty() {
            (String::new(), p.date, p.tier, p.rr)
        } else {
            (p.match_id.clone(), 0, 0, 0)
        }
    };
    let mut cles: BTreeSet<(String, u64, u8, u16)> = fiche.historique_rr.iter().map(cle).collect();
    fiche
        .historique_rr
        .extend(ancienne.historique_rr.into_iter().filter(|p| cles.insert(cle(p))));
    fiche.historique_rr.sort_by_key(|p| std::cmp::Reverse(p.date));
    fiche.historique_rr.truncate(HISTORIQUE_GARDES);
    fiche
}

/// Trois requêtes, par puuid : rang, historique de RR, derniers matchs.
/// Rend aussi, par match, les autres membres liés (`lies` : membre →
/// puuid) qui y jouaient — reconnus à leur puuid, sans rien garder des
/// neuf autres. Sans le rang, pas de fiche ; sans l'historique ou les
/// matchs, une fiche qui en manque (la fusion gardera les anciens) — sauf
/// en 429, qui est une erreur franche : une fiche sans match sous 429
/// passerait pour « rien de neuf » et nourrirait la relance au moment où
/// HenrikDev sature. Un rang qui parle d'un autre compte est une erreur,
/// un historique qui le fait est ignoré. Le Riot ID de la fiche est celui
/// que le rang donne au compte : un renommage s'y lit (voir
/// [`apres_lecture`]).
fn construire(
    api: &mut Api,
    compte: &CompteRiot,
    niveau: Option<u32>,
    lies: &[(UserId, String)],
) -> Result<(FicheValorant, CoMembres), Erreur> {
    let suffixe = compte.par_puuid();
    let tolere = |r: Result<Value, Erreur>| match r {
        Ok(v) => Ok(v),
        Err(Erreur::Limite) => Err(Erreur::Limite),
        Err(_) => Ok(Value::Null),
    };
    let mmr = api.get(&format!("/valorant/v3/by-puuid/mmr/{suffixe}"))?;
    if autre_compte(&mmr, &compte.puuid) {
        return Err(Erreur::Autre("le rang reçu est celui d'un autre compte".into()));
    }
    let historique = tolere(api.get(&format!("/valorant/v2/by-puuid/mmr-history/{suffixe}")))?;
    let historique = if autre_compte(&historique, &compte.puuid) { Value::Null } else { historique };
    let matchs = tolere(api.get(&format!("/valorant/v4/by-puuid/matches/{suffixe}?size={MATCHS_MAX}")))?;

    let mut fiche = FicheValorant {
        riot_id: riot_id_lu(&mmr).map_or_else(|| compte.riot_id(), |(nom, tag)| format!("{nom}#{tag}")),
        region: compte.region.clone(),
        plateforme: compte.plateforme.clone(),
        niveau: niveau.unwrap_or(0),
        maj: maintenant_ms(),
        ..Default::default()
    };
    // Les actes joués, dans l'ordre de l'API (du plus ancien au plus
    // récent) ; une entrée sans `season.short` ne dit pas quel acte, on
    // la saute. Le dernier donne la saison du rang courant.
    fiche.saisons = mmr["data"]["seasonal"]
        .as_array()
        .map(|l| {
            l.iter()
                .filter_map(|s| {
                    let saison = s["season"]["short"].as_str().filter(|s| !s.is_empty())?;
                    Some(StatsSaison {
                        saison: saison.to_string(),
                        victoires: u16_sature(s["wins"].as_u64().unwrap_or(0)),
                        parties: u16_sature(s["games"].as_u64().unwrap_or(0)),
                        tier_fin: u8_sature(s["end_tier"]["id"].as_u64().unwrap_or(0)),
                        rr_fin: u16_sature(s["end_rr"].as_u64().unwrap_or(0)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let courant = &mmr["data"]["current"];
    fiche.rang = RangValorant {
        tier: courant["tier"]["id"].as_u64().unwrap_or(0) as u8,
        rr: courant["rr"].as_u64().unwrap_or(0) as u16,
        delta: courant["last_change"].as_i64().unwrap_or(0) as i32,
        elo: courant["elo"].as_u64().unwrap_or(0) as u32,
        saison: fiche.saisons.last().map(|s| s.saison.clone()).unwrap_or_default(),
        placements_restants: u8_sature(courant["games_needed_for_rating"].as_u64().unwrap_or(0)),
        boucliers: u8_sature(courant["rank_protection_shields"].as_u64().unwrap_or(0)),
        classement: u32_sature(courant["leaderboard_placement"]["rank"].as_u64().unwrap_or(0)),
    };
    let pic = &mmr["data"]["peak"];
    if let Some(tier) = pic["tier"]["id"].as_u64() {
        if tier > 0 {
            fiche.pic = Some(RangValorant {
                tier: tier as u8,
                rr: pic["rr"].as_u64().unwrap_or(0) as u16,
                delta: 0,
                elo: 0,
                saison: pic["season"]["short"].as_str().unwrap_or("").to_string(),
                ..Default::default()
            });
        }
    }
    fiche.historique_rr = historique["data"]["history"]
        .as_array()
        .map(|h| h.iter().take(HISTORIQUE_MAX).map(point_rr).collect())
        .unwrap_or_default();
    fiche.matchs = matchs["data"]
        .as_array()
        .map(|liste| {
            liste
                .iter()
                .filter_map(|m| resumer_match(m, &compte.puuid, lies))
                .take(MATCHS_MAX)
                .collect()
        })
        .unwrap_or_default();
    let co_membres: CoMembres = matchs["data"]
        .as_array()
        .map(|liste| {
            liste
                .iter()
                .filter_map(|m| co_membres(m, &compte.puuid, lies))
                .collect()
        })
        .unwrap_or_default();
    (fiche.carte_joueur, fiche.titre_joueur) = personnalisation(&matchs, &compte.puuid);
    if niveau.is_none() {
        // Le niveau de compte vient avec chaque match : le plus récent.
        if let Some(n) = matchs["data"]
            .as_array()
            .and_then(|l| l.first())
            .and_then(|m| m["players"].as_array())
            .and_then(|ps| {
                ps.iter()
                    .find(|p| p["puuid"].as_str() == Some(&compte.puuid))
            })
            .and_then(|p| p["account_level"].as_u64())
        {
            fiche.niveau = n as u32;
        }
    }
    Ok((fiche, co_membres))
}

/// La carte et le titre de joueur du membre à son match le plus récent
/// (`customization`, les matchs de `v4/matches` viennent du plus récent
/// au plus ancien) : deux uuid, vérifiés, que le client montre par
/// valorant-api.com. Rien des neuf autres. Vides si aucun match ne les
/// dit — la fusion gardera alors ceux d'avant.
fn personnalisation(matchs: &Value, puuid: &str) -> (String, String) {
    for m in matchs["data"].as_array().into_iter().flatten() {
        let Some(joueur) =
            m["players"].as_array().and_then(|ps| ps.iter().find(|p| p["puuid"].as_str() == Some(puuid)))
        else {
            continue;
        };
        let c = &joueur["customization"];
        let carte = c["card"].as_str().and_then(ki_protocol::uuid_valorant).unwrap_or_default();
        let titre = c["title"].as_str().and_then(ki_protocol::uuid_valorant).unwrap_or_default();
        if !carte.is_empty() || !titre.is_empty() {
            return (carte, titre);
        }
    }
    (String::new(), String::new())
}

/// Le calendrier esport de HenrikDev réduit à ce qu'on montre : les
/// matchs à venir ou en cours, du plus proche au plus lointain, vingt au
/// plus. Un match fini, ou daté d'il y a plus de trois heures, n'y est pas.
pub fn calendrier_esport(v: &Value, maintenant: u64) -> Vec<MatchEsport> {
    let mut matchs: Vec<MatchEsport> = v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let etat = m["state"].as_str().unwrap_or("").to_string();
            if etat != "unstarted" && etat != "inProgress" {
                return None;
            }
            let date = iso_vers_ms(m["date"].as_str().unwrap_or(""));
            if date == 0 || date + 3 * 3_600_000 < maintenant {
                return None;
            }
            let equipes: Vec<String> = m["match"]["teams"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| {
                    t["code"]
                        .as_str()
                        .filter(|c| !c.is_empty())
                        .or_else(|| t["name"].as_str())
                        .map(str::to_string)
                })
                .take(2)
                .collect();
            if equipes.len() < 2 {
                return None;
            }
            let format = match (
                m["match"]["game_type"]["type"].as_str(),
                m["match"]["game_type"]["count"].as_u64(),
            ) {
                (Some("bestOf"), Some(n)) if n > 0 => format!("BO{n}"),
                (Some("playAll"), Some(n)) if n > 0 => format!("{n} cartes"),
                _ => String::new(),
            };
            Some(MatchEsport {
                date,
                ligue: m["league"]["name"].as_str().unwrap_or("").to_string(),
                region: m["league"]["region"].as_str().unwrap_or("").to_string(),
                tournoi: m["tournament"]["name"].as_str().unwrap_or("").to_string(),
                equipes,
                etat,
                format,
            })
        })
        .collect();
    matchs.sort_by_key(|m| m.date);
    matchs.truncate(ESPORTS_MAX);
    matchs
}

/// Le calendrier par VLR (esports v2 de HenrikDev) : les événements en
/// cours ou à venir, puis les matchs des cinq premiers — six requêtes au
/// plus, une fois par heure, seulement quand la source officielle tombe.
fn calendrier_vlr(api: &mut Api, maintenant: u64) -> Result<Vec<MatchEsport>, Erreur> {
    let evenements = api.get("/valorant/v2/esports/vlr/events?type=upcoming")?;
    let mut candidats: Vec<(u64, String, String, bool)> = evenements["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let statut = e["status"].as_str().unwrap_or("");
            if statut != "ongoing" && statut != "upcoming" {
                return None;
            }
            Some((
                e["id"].as_u64()?,
                e["title"].as_str().unwrap_or("").to_string(),
                region_vlr(e["region"].as_str().unwrap_or("")),
                statut == "ongoing",
            ))
        })
        .collect();
    // Les événements en cours d'abord : c'est là que sont les matchs du soir.
    candidats.sort_by_key(|(_, _, _, en_cours)| !en_cours);
    candidats.truncate(5);
    let mut matchs = Vec::new();
    let mut date_illisible: Option<String> = None;
    for (id, titre, region, _) in candidats {
        let reponse = api.get(&format!("/valorant/v2/esports/vlr/events/{id}/matches"))?;
        for m in reponse["data"].as_array().into_iter().flatten() {
            let brut = m["date"].as_str().unwrap_or("");
            let date = iso_vers_ms(brut);
            if date == 0 {
                if !brut.is_empty() {
                    date_illisible.get_or_insert_with(|| brut.to_string());
                }
                continue;
            }
            if date + 3 * 3_600_000 < maintenant {
                continue;
            }
            let equipes: Vec<String> = m["teams"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t["name"].as_str().filter(|n| !n.is_empty() && *n != "TBD").map(str::to_string))
                .take(2)
                .collect();
            if equipes.len() < 2 {
                continue;
            }
            let commence = m["teams"].as_array().is_some_and(|ts| ts.iter().any(|t| t["score"].as_u64().is_some()));
            matchs.push(MatchEsport {
                date,
                ligue: titre.clone(),
                region: region.clone(),
                tournoi: m["series"].as_str().unwrap_or("").to_string(),
                equipes,
                etat: if commence && date <= maintenant { "inProgress" } else { "unstarted" }.to_string(),
                format: String::new(),
            });
        }
    }
    if matchs.is_empty() {
        if let Some(d) = date_illisible {
            tracing::warn!("VALORANT : VLR date un match « {d} », un format qu'on ne lit pas");
        }
    }
    matchs.sort_by_key(|m| m.date);
    matchs.truncate(ESPORTS_MAX);
    Ok(matchs)
}

/// Les régions de VLR, en clair.
fn region_vlr(r: &str) -> String {
    match r {
        "europe" => "EMEA",
        "north_america" => "Amériques",
        "asia_pacific" => "Pacifique",
        "brazil" => "Brésil",
        "korea" => "Corée",
        "japan" => "Japon",
        "latin_america" => "Amérique latine",
        "oceania" => "Océanie",
        "mena" => "MENA",
        "gc" => "Game Changers",
        "collegiate" => "Universitaire",
        "" => "",
        autre => autre,
    }
    .to_string()
}

/// Les autres membres liés qui jouaient ce match, reconnus à leur puuid,
/// chacun avec sa ligne lue dans ce même match : le match d'un seul
/// membre donne celles de tout le groupe. `None` s'il n'y en a pas.
fn co_membres(m: &Value, moi: &str, lies: &[(UserId, String)]) -> Option<(String, Vec<(UserId, MatchResume)>)> {
    let id = m["metadata"]["match_id"].as_str()?.to_string();
    let autres: Vec<(UserId, MatchResume)> = lies
        .iter()
        .filter(|(_, puuid)| puuid != moi)
        .filter_map(|(uid, puuid)| resumer_match(m, puuid, lies).map(|r| (*uid, r)))
        .collect();
    (!autres.is_empty()).then_some((id, autres))
}

/// Un point de RR tel que `v2/mmr-history` et `v2/stored-mmr-history` le
/// donnent — la même forme aux deux endroits.
fn point_rr(p: &Value) -> PointRR {
    PointRR {
        match_id: p["match_id"].as_str().unwrap_or("").to_string(),
        date: iso_vers_ms(p["date"].as_str().unwrap_or("")),
        tier: u8_sature(p["tier"]["id"].as_u64().unwrap_or(0)),
        rr: u16_sature(p["rr"].as_u64().unwrap_or(0)),
        delta: p["last_change"].as_i64().unwrap_or(0).clamp(i32::MIN as i64, i32::MAX as i64) as i32,
        carte: p["map"]["name"].as_str().unwrap_or("").to_string(),
        saison: p["season"]["short"].as_str().unwrap_or("").to_string(),
        protege: p["was_derank_protected"].as_bool().unwrap_or(false),
        bonus: p["rr_performance_bonus"].as_i64().unwrap_or(0).clamp(-1000, 1000) as i32,
        placement: p["is_placement_match"].as_bool().unwrap_or(false),
    }
}

/// Des nombres qui viennent du réseau : ils entrent dans le type prévu en
/// butant sur son plafond, jamais en repartant de zéro.
fn u8_sature(v: u64) -> u8 {
    v.min(u64::from(u8::MAX)) as u8
}

fn u16_sature(v: u64) -> u16 {
    v.min(u64::from(u16::MAX)) as u16
}

fn u32_sature(v: u64) -> u32 {
    v.min(u64::from(u32::MAX)) as u32
}

/// La ligne du membre dans un match — et rien des autres joueurs, sinon
/// ce qu'on en déduit : l'effectif de sa party, et les autres membres du
/// groupe (`lies` : membre → puuid) reconnus dans son camp ou en face,
/// notés par leur `UserId`. Un match pas fini (`is_completed == false`)
/// n'est pas résumé.
fn resumer_match(m: &Value, puuid: &str, lies: &[(UserId, String)]) -> Option<MatchResume> {
    let meta = &m["metadata"];
    if meta["is_completed"].as_bool() == Some(false) {
        return None;
    }
    let joueurs = m["players"].as_array()?;
    let joueur = joueurs.iter().find(|p| p["puuid"].as_str() == Some(puuid))?;
    let equipe = joueur["team_id"].as_str().unwrap_or("");
    let camp = m["teams"]
        .as_array()
        .and_then(|ts| ts.iter().find(|t| t["team_id"].as_str() == Some(equipe)));
    let (gagnees, perdues) = camp
        .map(|t| {
            (
                u8_sature(t["rounds"]["won"].as_u64().unwrap_or(0)),
                u8_sature(t["rounds"]["lost"].as_u64().unwrap_or(0)),
            )
        })
        .unwrap_or((0, 0));
    let gagne = match camp.and_then(|t| t["won"].as_bool()) {
        Some(true) => Some(true),
        _ if gagnees == perdues => None,
        Some(false) => Some(false),
        None => None,
    };
    let stats = &joueur["stats"];
    let tetes = stats["headshots"].as_u64().unwrap_or(0);
    let tirs =
        tetes + stats["bodyshots"].as_u64().unwrap_or(0) + stats["legshots"].as_u64().unwrap_or(0);
    let mode = meta["queue"]["name"]
        .as_str()
        .or_else(|| meta["queue"]["mode_type"].as_str())
        .or_else(|| meta["queue"]["id"].as_str())
        .unwrap_or("")
        .to_string();
    // Sa party : combien de joueurs portent le même `party_id`, lui
    // compris. Un effectif, jamais une identité.
    let party = joueur["party_id"]
        .as_str()
        .filter(|p| !p.is_empty())
        .map(|mien| joueurs.iter().filter(|p| p["party_id"].as_str() == Some(mien)).count())
        .map(|n| n.min(usize::from(u8::MAX)) as u8)
        .unwrap_or(0);
    // Le MVP du match, sinon celui de son équipe (HenrikDev 4.10).
    let est_moi = |v: &Value| v["puuid"].as_str() == Some(puuid);
    let mvp = if est_moi(&meta["mvp"]) {
        ki_protocol::MVP_DU_MATCH
    } else if camp.is_some_and(|t| est_moi(&t["mvp"])) {
        ki_protocol::MVP_D_EQUIPE
    } else {
        0
    };
    let perf = joueur["performance"]["score"]
        .as_f64()
        .filter(|s| s.is_finite())
        .map(|s| s.round().clamp(0.0, f64::from(u16::MAX)) as u16)
        .unwrap_or(0);
    let mut avec = Vec::new();
    let mut contre = Vec::new();
    for (id, autre) in lies.iter().filter(|(_, autre)| autre != puuid) {
        let Some(p) = joueurs.iter().find(|p| p["puuid"].as_str() == Some(autre.as_str())) else {
            continue;
        };
        if p["team_id"].as_str().is_some_and(|t| t.eq_ignore_ascii_case(equipe)) {
            avec.push(*id);
        } else {
            contre.push(*id);
        }
    }
    Some(MatchResume {
        id: meta["match_id"].as_str().unwrap_or("").to_string(),
        date: iso_vers_ms(meta["started_at"].as_str().unwrap_or("")),
        carte: meta["map"]["name"].as_str().unwrap_or("").to_string(),
        mode: mode_en_francais(&mode),
        agent: joueur["agent"]["name"].as_str().unwrap_or("").to_string(),
        kills: u16_sature(stats["kills"].as_u64().unwrap_or(0)),
        deaths: u16_sature(stats["deaths"].as_u64().unwrap_or(0)),
        assists: u16_sature(stats["assists"].as_u64().unwrap_or(0)),
        score: u32_sature(stats["score"].as_u64().unwrap_or(0)),
        tete_pct: (tetes * 100).checked_div(tirs).unwrap_or(0).min(100) as u8,
        manches: (gagnees, perdues),
        gagne,
        tier: u8_sature(joueur["tier"]["id"].as_u64().unwrap_or(0)),
        duree_s: u32_sature(meta["game_length_in_ms"].as_u64().unwrap_or(0) / 1000),
        saison: meta["season"]["short"].as_str().unwrap_or("").to_string(),
        degats: u32_sature(stats["damage"]["dealt"].as_u64().unwrap_or(0)),
        degats_recus: u32_sature(stats["damage"]["received"].as_u64().unwrap_or(0)),
        tetes: u16_sature(tetes),
        tirs: u16_sature(tirs),
        party,
        avec,
        contre,
        manches_detail: detailler_manches(m, puuid, equipe),
        perf,
        mvp,
    })
}

/// Un match archivé (`v1/stored-matches`) réduit à la ligne du membre :
/// la même forme, moins ce que l'archive ne dit pas — durée, party,
/// coéquipiers, manches. Les manches gagnées se lisent de `teams
/// {blue, red}` selon le camp de `stats.team` ; un camp inconnu donne
/// (0, 0) et pas de résultat. `None` sans `meta.id` ni `stats`.
fn resumer_match_stocke(m: &Value) -> Option<MatchResume> {
    let meta = &m["meta"];
    let id = meta["id"].as_str().filter(|s| !s.is_empty())?;
    let stats = &m["stats"];
    stats.as_object()?;
    let bleu = u8_sature(m["teams"]["blue"].as_u64().unwrap_or(0));
    let rouge = u8_sature(m["teams"]["red"].as_u64().unwrap_or(0));
    let camp = stats["team"].as_str().unwrap_or("");
    let manches = if camp.eq_ignore_ascii_case("blue") {
        (bleu, rouge)
    } else if camp.eq_ignore_ascii_case("red") {
        (rouge, bleu)
    } else {
        (0, 0)
    };
    let gagne = match manches {
        (0, 0) => None,
        (mien, autre) if mien == autre => None,
        (mien, autre) => Some(mien > autre),
    };
    let tetes = stats["shots"]["head"].as_u64().unwrap_or(0);
    let tirs = tetes
        + stats["shots"]["body"].as_u64().unwrap_or(0)
        + stats["shots"]["leg"].as_u64().unwrap_or(0);
    Some(MatchResume {
        id: id.to_string(),
        date: iso_vers_ms(meta["started_at"].as_str().unwrap_or("")),
        carte: meta["map"]["name"].as_str().unwrap_or("").to_string(),
        mode: mode_en_francais(meta["mode"].as_str().unwrap_or("")),
        agent: stats["character"]["name"].as_str().unwrap_or("").to_string(),
        kills: u16_sature(stats["kills"].as_u64().unwrap_or(0)),
        deaths: u16_sature(stats["deaths"].as_u64().unwrap_or(0)),
        assists: u16_sature(stats["assists"].as_u64().unwrap_or(0)),
        score: u32_sature(stats["score"].as_u64().unwrap_or(0)),
        tete_pct: (tetes * 100).checked_div(tirs).unwrap_or(0).min(100) as u8,
        manches,
        gagne,
        tier: u8_sature(stats["tier"].as_u64().unwrap_or(0)),
        duree_s: 0,
        saison: meta["season"]["short"].as_str().unwrap_or("").to_string(),
        degats: u32_sature(stats["damage"]["made"].as_u64().unwrap_or(0)),
        degats_recus: u32_sature(stats["damage"]["received"].as_u64().unwrap_or(0)),
        tetes: u16_sature(tetes),
        tirs: u16_sature(tirs),
        party: 0,
        avec: Vec::new(),
        contre: Vec::new(),
        manches_detail: None,
        perf: 0,
        mvp: 0,
    })
}

/// Les modes sans manches, tels que `queue.id` les nomme : un combat à
/// mort n'a ni camp ni premier sang, et le battle royale de Gauntlet met
/// huit duos face à face — rien de ce qu'on compte à cinq contre cinq.
const MODES_SANS_MANCHES: [&str; 6] =
    ["deathmatch", "team deathmatch", "hurm", "abilitydraftarena", "gauntlet", "gauntlet: glitched"];

/// Le puuid d'un objet joueur (`killer`, `victim`, `assistants[]`,
/// `plant.player`…) — vide s'il n'y en a pas.
fn puuid_de(v: &Value) -> &str {
    v["puuid"].as_str().unwrap_or("")
}

/// Ce que les manches racontent du membre — sa ligne seulement, rien
/// des neuf autres. Lu dans `rounds[]` et `kills[]`, déjà téléchargés.
///
/// `None` si le mode n'a pas de manches, si `rounds[]` manque ou est
/// vide, si `kills[]` manque (un tableau vide passe : un match sans kill
/// est théorique mais valide), ou s'il y a moins de deux manches. Les
/// camps se comparent sans tenir compte de la casse — le format exact de
/// `winning_team` et `killer.team` reste à voir à l'exécution ; en cas
/// d'écart, `deroule` reste vide et les clutchs à zéro, sans panique.
/// Rien ne suppose cinq joueurs par camp : l'effectif se compte.
fn detailler_manches(m: &Value, moi: &str, mon_camp: &str) -> Option<DetailManches> {
    if moi.is_empty() {
        return None;
    }
    let queue = &m["metadata"]["queue"];
    let sans_manches = ["id", "name", "mode_type"].iter().any(|c| {
        queue[*c]
            .as_str()
            .is_some_and(|mode| MODES_SANS_MANCHES.contains(&mode.to_ascii_lowercase().as_str()))
    });
    if sans_manches {
        return None;
    }
    let rounds = m["rounds"].as_array().filter(|r| !r.is_empty())?;
    let kills = m["kills"].as_array()?;
    let meme_camp = |a: &str, b: &str| !a.is_empty() && a.eq_ignore_ascii_case(b);

    // Qui est de quel camp, et combien ils sont — jetés à la sortie.
    let mut camp_de: BTreeMap<&str, &str> = BTreeMap::new();
    let mut effectif: Vec<(&str, u8)> = Vec::new();
    for p in m["players"].as_array().into_iter().flatten() {
        let (Some(puuid), Some(camp)) = (p["puuid"].as_str(), p["team_id"].as_str()) else {
            continue;
        };
        camp_de.insert(puuid, camp);
        match effectif.iter_mut().find(|(c, _)| meme_camp(c, camp)) {
            Some((_, n)) => *n = n.saturating_add(1),
            None => effectif.push((camp, 1)),
        }
    }
    // Les kills par manche, dans l'ordre du temps.
    let mut par_manche: BTreeMap<u64, Vec<&Value>> = BTreeMap::new();
    for k in kills {
        if let Some(r) = k["round"].as_u64() {
            par_manche.entry(r).or_default().push(k);
        }
    }
    for liste in par_manche.values_mut() {
        liste.sort_by_key(|k| k["time_in_round_in_ms"].as_u64().unwrap_or(0));
    }
    let temps = |k: &Value| k["time_in_round_in_ms"].as_u64().unwrap_or(0);

    let mut d = DetailManches {
        manches: rounds.len().min(usize::from(u8::MAX)) as u8,
        ..Default::default()
    };
    let vide = Vec::new();
    for (i, r) in rounds.iter().enumerate() {
        let numero = r["id"].as_u64().unwrap_or(i as u64);
        let kills = par_manche.get(&numero).unwrap_or(&vide);

        // Gagnée, perdue — ou rien, si `winning_team` ou mon camp ne
        // nomme aucun camp connu : on n'invente pas une défaite.
        let vainqueur = r["winning_team"].as_str().unwrap_or("");
        let camp_connu = |camp: &str| effectif.iter().any(|(c, _)| meme_camp(c, camp));
        let gagnee = if meme_camp(vainqueur, mon_camp) {
            Some(true)
        } else if camp_connu(vainqueur) && camp_connu(mon_camp) {
            Some(false)
        } else {
            None
        };
        match gagnee {
            Some(true) => d.deroule.push('V'),
            Some(false) => d.deroule.push('D'),
            None => {}
        }

        let mes_kills = kills.iter().filter(|k| puuid_de(&k["killer"]) == moi).count();
        match mes_kills {
            3 => d.triples = d.triples.saturating_add(1),
            4 => d.quadruples = d.quadruples.saturating_add(1),
            n if n >= 5 => d.aces = d.aces.saturating_add(1),
            _ => {}
        }
        if let Some(premier) = kills.first() {
            if puuid_de(&premier["killer"]) == moi {
                d.premiers_sangs = d.premiers_sangs.saturating_add(1);
            }
            if puuid_de(&premier["victim"]) == moi {
                d.premieres_morts = d.premieres_morts.saturating_add(1);
            }
        }

        // KAST : kill, assist, survie, ou échangé — mon tueur tombe sous
        // un des miens dans les cinq secondes.
        let ma_mort = kills.iter().find(|k| puuid_de(&k["victim"]) == moi);
        let assiste = kills.iter().any(|k| {
            k["assistants"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| puuid_de(x) == moi))
        });
        let echange = ma_mort.is_some_and(|k1| {
            let t1 = temps(k1);
            let tueur = puuid_de(&k1["killer"]);
            // Une chute mortelle (tueur = moi) n'a personne à venger.
            !tueur.is_empty()
                && tueur != moi
                && kills.iter().any(|k2| {
                    let t2 = temps(k2);
                    let vengeur = &k2["killer"];
                    let des_miens = meme_camp(vengeur["team"].as_str().unwrap_or(""), mon_camp)
                        || camp_de.get(puuid_de(vengeur)).is_some_and(|c| meme_camp(c, mon_camp));
                    puuid_de(&k2["victim"]) == tueur && des_miens && t2 >= t1 && t2 <= t1 + ECHANGE_MS
                })
        });
        if mes_kills > 0 || assiste || ma_mort.is_none() || echange {
            d.kast = d.kast.saturating_add(1);
        }

        // Clutch : on rejoue les kills ; au premier instant où je suis le
        // dernier des miens face à au moins un adversaire, c'est une
        // tentative — gagnée si la manche l'est, à X l'effectif d'en face.
        let mut vivants: Vec<(&str, u8)> = effectif.clone();
        let mut moi_vivant = true;
        let mut tente = false;
        for k in kills {
            let victime = puuid_de(&k["victim"]);
            if victime == moi {
                moi_vivant = false;
            }
            if let Some(camp) = camp_de.get(victime) {
                if let Some((_, n)) = vivants.iter_mut().find(|(c, _)| meme_camp(c, camp)) {
                    *n = n.saturating_sub(1);
                }
            }
            if tente || !moi_vivant {
                continue;
            }
            let miens = vivants.iter().find(|(c, _)| meme_camp(c, mon_camp)).map_or(0, |(_, n)| *n);
            let adverses: u8 = vivants
                .iter()
                .filter(|(c, _)| !meme_camp(c, mon_camp))
                .fold(0u8, |acc, (_, n)| acc.saturating_add(*n));
            if miens == 1 && adverses >= 1 {
                tente = true;
                d.clutchs_tentes = d.clutchs_tentes.saturating_add(1);
                if gagnee == Some(true) {
                    d.clutchs = d.clutchs.saturating_add(1);
                    d.meilleur_clutch = d.meilleur_clutch.max(adverses);
                }
            }
        }

        if puuid_de(&r["plant"]["player"]) == moi {
            d.poses = d.poses.saturating_add(1);
        }
        if puuid_de(&r["defuse"]["player"]) == moi {
            d.desamorcages = d.desamorcages.saturating_add(1);
        }
    }
    if d.manches < 2 {
        return None;
    }
    Some(d)
}

fn mode_en_francais(mode: &str) -> String {
    match mode.to_ascii_lowercase().as_str() {
        "competitive" => "Compétitif".into(),
        "unrated" => "Non classé".into(),
        "swiftplay" => "Partie rapide".into(),
        "spikerush" | "spike rush" => "Spike Rush".into(),
        "deathmatch" => "Combat à mort".into(),
        "team deathmatch" | "hurm" => "Combat à mort par équipe".into(),
        "escalation" | "ggteam" => "Escalade".into(),
        "replication" | "onefa" => "Réplication".into(),
        "premier" => "Premier".into(),
        "custom" | "custom game" => "Personnalisée".into(),
        // La 13.06 : le battle royale en duos, sous ses noms possibles.
        "gauntlet" | "gauntlet: glitched" | "abilitydraftarena" => "Gauntlet".into(),
        "knockout" | "dodgeball" => "K.-O.".into(),
        "retake" | "fortcollins" => "Retake".into(),
        "all random one site" | "valaram" => "All Random One Site".into(),
        "snowball fight" | "snowball" => "Bataille de boules de neige".into(),
        _ => mode.to_string(),
    }
}

/// Le pseudo dans l'URL : les espaces et l'accentué passent en pour-cent.
fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for octet in s.bytes() {
        match octet {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(octet as char)
            }
            _ => out.push_str(&format!("%{octet:02X}")),
        }
    }
    out
}

/// « 2026-09-03T21:12:33.000Z » → millisecondes Unix (0 si illisible).
/// HenrikDev date tout en UTC, on ne lit pas de décalage.
pub fn iso_vers_ms(s: &str) -> u64 {
    let s = s.trim();
    let nombre = |a: usize, b: usize| -> Option<i64> { s.get(a..b)?.parse::<i64>().ok() };
    let (Some(an), Some(mois), Some(jour)) = (nombre(0, 4), nombre(5, 7), nombre(8, 10)) else {
        return 0;
    };
    let heure = nombre(11, 13).unwrap_or(0);
    let minute = nombre(14, 16).unwrap_or(0);
    let seconde = nombre(17, 19).unwrap_or(0);
    // Jours depuis l'époque, par l'algorithme civil de Howard Hinnant.
    let (y, m) = if mois <= 2 {
        (an - 1, mois + 9)
    } else {
        (an, mois - 3)
    };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + jour - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let jours = era * 146_097 + doe - 719_468;
    let secondes = jours * 86_400 + heure * 3600 + minute * 60 + seconde;
    if secondes < 0 {
        0
    } else {
        secondes as u64 * 1000
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// La soirée : un match joué à deux n'en fait qu'un, avec ses deux
    /// lignes et leurs RR ; un match seul reste seul ; trop vieux, ou d'un
    /// `depuis` trop lointain, il n'y est pas ; un passage de palier se lit.
    #[test]
    fn la_soiree_reunit_les_parties_jouees_ensemble() {
        let heure = 3_600_000u64;
        let maintenant = 1_800_000_000_000u64;
        let m = |id: &str, date: u64, score: u32| MatchResume {
            id: id.into(),
            date,
            carte: "Lotus".into(),
            mode: "Compétitif".into(),
            agent: "Jett".into(),
            score,
            manches: (13, 11),
            gagne: Some(true),
            ..Default::default()
        };
        let p = |id: &str, date: u64, tier: u8, delta: i32| PointRR { match_id: id.into(), date, tier, delta, ..Default::default() };
        let mut fiches = BTreeMap::new();
        fiches.insert(
            1,
            FicheValorant {
                matchs: vec![m("ensemble", maintenant - heure, 4_000), m("seul", maintenant - 3 * heure, 3_000), m("vieux", maintenant - 50 * heure, 1)],
                historique_rr: vec![p("seul", maintenant - 3 * heure, 15, 18), p("ensemble", maintenant - heure, 16, 21)],
                ..Default::default()
            },
        );
        fiches.insert(2, FicheValorant { matchs: vec![m("ensemble", maintenant - heure, 5_000), m("", maintenant - 2 * heure, 1)], ..Default::default() });
        let soiree = soiree_de(&fiches, 0, maintenant);
        let ids: Vec<&str> = soiree.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["ensemble", "", "seul"], "de la plus récente à la plus ancienne, le vieux match ramené hors du fil");
        let ensemble = &soiree[0];
        assert_eq!(ensemble.joueurs.iter().map(|j| j.user_id).collect::<Vec<_>>(), [2, 1], "une partie, deux lignes, la meilleure en tête");
        let moi = &ensemble.joueurs[1];
        assert_eq!((moi.delta_rr, moi.tier_avant, moi.tier), (Some(21), 15, 16), "le passage de Platine 1 à Platine 2");
        assert_eq!(ensemble.joueurs[0].delta_rr, None, "sans point, pas de RR");
        assert!(soiree_de(&fiches, maintenant - 2 * heure + 1, maintenant).iter().all(|p| p.id == "ensemble"));
    }

    /// La soirée la plus lourde — quarante parties à dix membres, aux noms
    /// et médailles les plus longs — part quand même, allégée de ses plus
    /// anciennes parties ; une soirée ordinaire part entière.
    #[test]
    fn la_plus_grosse_soiree_tient_dans_une_ligne() {
        let joueur = JoueurSoiree {
            user_id: UserId::MAX,
            agent: "x".repeat(ki_protocol::MAX_JEU_TEXTE),
            score: u32::MAX,
            deroule: "V".repeat(30),
            delta_rr: Some(i32::MIN),
            medailles: Medaille::TOUTES.iter().map(|&medaille| MedailleGagnee { medaille, valeur: f32::MAX, record: true }).collect(),
            ..Default::default()
        };
        let partie = |date: u64| PartieSoiree {
            id: "8a1b2c3d-1234-5678-9abc-def012345678".into(),
            date,
            carte: "x".repeat(ki_protocol::MAX_JEU_TEXTE),
            mode: "x".repeat(ki_protocol::MAX_JEU_TEXTE),
            duree_s: u32::MAX,
            joueurs: vec![joueur.clone(); 10],
        };
        let parties: Vec<PartieSoiree> = (0..SOIREE_PARTIES_MAX as u64).rev().map(partie).collect();
        let ServerMsg::Soiree { parties: rendues, .. } = message_soiree(1, parties) else { panic!() };
        let ligne = serde_json::to_vec(&ServerMsg::Soiree { depuis: 1, parties: rendues.clone() }).unwrap().len();
        assert!(ligne <= STATS_MAX_BYTES, "{ligne} octets");
        assert!(!rendues.is_empty() && rendues[0].date == SOIREE_PARTIES_MAX as u64 - 1, "la plus récente reste");
        let ordinaire: Vec<PartieSoiree> = (0..8).map(|d| PartieSoiree { joueurs: vec![JoueurSoiree::default(); 4], ..partie(d) }).collect();
        let ServerMsg::Soiree { parties, .. } = message_soiree(1, ordinaire) else { panic!() };
        assert_eq!(parties.len(), 8);
    }

    /// Les parties du groupe, page par page : toutes y passent une fois,
    /// dans l'ordre, chaque page sous le budget d'une ligne ; la soirée,
    /// elle, garde sa borne.
    #[test]
    fn les_parties_du_groupe_se_lisent_page_par_page() {
        let jour = 86_400_000u64;
        let maintenant = 1_800_000_000_000u64;
        // Trente membres, soixante matchs chacun sur trente jours : un sur
        // trois joué à trois (le même id, la même date), les autres seuls —
        // et deux matchs sans identifiant, au même début.
        let mut fiches = BTreeMap::new();
        for user_id in 1..=30u64 {
            let matchs = (0..60u64)
                .map(|k| {
                    let ensemble = k % 3 == 0;
                    let groupe = (user_id - 1) / 3;
                    MatchResume {
                        id: if ensemble { format!("ensemble-{groupe}-{k}") } else { format!("seul-{user_id}-{k}") },
                        date: maintenant - k * jour / 2 - if ensemble { groupe } else { user_id * 1_000 },
                        carte: "Lotus".into(),
                        mode: "Compétitif".into(),
                        agent: "Jett".into(),
                        score: 4_000,
                        manches: (13, 11),
                        gagne: Some(true),
                        manches_detail: Some(ki_protocol::DetailManches { deroule: "V".repeat(24), ..Default::default() }),
                        ..Default::default()
                    }
                })
                .collect();
            fiches.insert(user_id as UserId, FicheValorant { matchs, ..Default::default() });
        }
        fiches.get_mut(&1).unwrap().matchs.push(MatchResume { date: maintenant - 5, ..Default::default() });
        fiches.get_mut(&2).unwrap().matchs.push(MatchResume { date: maintenant - 5, ..Default::default() });

        let toutes = parties_de(&fiches, maintenant - 30 * jour);
        // 30 × 40 seuls, 10 groupes × 20 ensemble, 2 sans identifiant.
        assert_eq!(toutes.len(), 30 * 40 + 10 * 20 + 2);
        assert!(toutes.windows(2).all(|w| w[0].date > w[1].date || (w[0].date == w[1].date && w[0].id <= w[1].id)), "rangées");
        assert!(toutes.iter().filter(|p| p.id.starts_with("ensemble")).all(|p| p.joueurs.len() == 3));
        assert!(soiree_de(&fiches, 0, maintenant).len() <= SOIREE_PARTIES_MAX, "la soirée garde sa borne");

        let mut lues: Vec<PartieSoiree> = Vec::new();
        let mut apres = None;
        let mut pages = 0;
        loop {
            let msg = message_matchs(7, apres.clone(), toutes.clone());
            assert!(serde_json::to_vec(&msg).unwrap().len() <= STATS_MAX_BYTES, "une page tient dans une ligne");
            let ServerMsg::MatchsDuGroupe { depuis, apres: rendu, parties, suite } = msg else { panic!() };
            assert_eq!((depuis, &rendu), (7, &apres), "la demande revient telle quelle");
            assert!(!parties.is_empty(), "la lecture avance");
            lues.extend(parties);
            pages += 1;
            match suite {
                Some(s) => apres = Some(s),
                None => break,
            }
            assert!(pages < 50, "la lecture finit");
        }
        assert!(pages > 1, "il fallait plus d'une page : {pages}");
        // Tout, une fois, dans l'ordre — les deux matchs sans identifiant
        // du même début compris : ils sont en tête de la première page.
        let attendu: Vec<(u64, &str)> = toutes.iter().map(|p| (p.date, p.id.as_str())).collect();
        let lu: Vec<(u64, &str)> = lues.iter().map(|p| (p.date, p.id.as_str())).collect();
        assert_eq!(lu, attendu);

        // Rien à rendre : une page vide, sans suite. Un curseur au-delà de
        // tout : pareil.
        let ServerMsg::MatchsDuGroupe { parties, suite, .. } = message_matchs(7, None, Vec::new()) else { panic!() };
        assert!(parties.is_empty() && suite.is_none());
        let fin = ki_protocol::CurseurMatchs { date: 0, id: String::new() };
        let ServerMsg::MatchsDuGroupe { parties, suite, .. } = message_matchs(7, Some(fin), toutes) else { panic!() };
        assert!(parties.is_empty() && suite.is_none());
    }

    #[test]
    fn le_recap_compte_la_semaine_et_classe_par_rr() {
        let jour = 86_400_000u64;
        let maintenant = 1_800_000_000_000u64;
        let (depuis, jusqu_a) = (maintenant - 7 * jour, maintenant);
        let m = |id: &str, date: u64, kills: u16, gagne: Option<bool>| MatchResume {
            id: id.into(),
            date,
            carte: "Ascent".into(),
            mode: "Compétitif".into(),
            agent: "Jett".into(),
            kills,
            deaths: 10,
            assists: 3,
            score: u32::from(kills) * 200,
            tete_pct: 20,
            manches: (13, 9),
            gagne,
            tier: 15,
            duree_s: 2400,
            ..Default::default()
        };
        let p = |date: u64, delta: i32| PointRR {
            match_id: String::new(),
            carte: "Ascent".into(),
            date,
            tier: 15,
            rr: 40,
            delta,
            ..Default::default()
        };
        let mut fiches = BTreeMap::new();
        fiches.insert(
            1,
            FicheValorant {
                rang: RangValorant { tier: 15, rr: 40, ..Default::default() },
                matchs: vec![
                    m("a", maintenant - jour, 25, Some(true)),
                    m("b", maintenant - 2 * jour, 12, Some(false)),
                    // Trop vieux : hors de la semaine.
                    m("c", maintenant - 9 * jour, 40, Some(true)),
                ],
                historique_rr: vec![p(maintenant - jour, 22), p(maintenant - 2 * jour, -15), p(maintenant - 9 * jour, 30)],
                ..Default::default()
            },
        );
        fiches.insert(
            2,
            FicheValorant {
                rang: RangValorant { tier: 12, rr: 70, ..Default::default() },
                matchs: vec![m("d", maintenant - 3 * jour, 18, Some(true))],
                historique_rr: vec![p(maintenant - 3 * jour, 19)],
                ..Default::default()
            },
        );
        fiches.insert(3, FicheValorant::default());
        let r = recap_de(&fiches, depuis, jusqu_a).expect("quelqu'un a joué");
        assert_eq!(r.lignes.len(), 2);
        // Le membre 2 a gagné 19, le membre 1 seulement 7 : 2 en tête.
        assert_eq!(r.lignes[0].user_id, 2);
        assert_eq!(r.lignes[1].user_id, 1);
        assert_eq!(r.lignes[1].rr_gagnes, 7);
        assert_eq!((r.lignes[1].matchs, r.lignes[1].victoires, r.lignes[1].defaites), (2, 1, 1));
        assert_eq!(r.lignes[1].meilleur.as_ref().map(|m| m.kills), Some(25));
        assert_eq!(r.sans_match, vec![3]);
        let texte = composer_recap(&r, |id| format!("m{id}"));
        assert!(texte.starts_with("### 📅 La semaine du groupe · du "), "{texte}");
        assert!(texte.contains("| 1 | m2 | "), "{texte}");
        assert!(texte.contains(" | +19 | 1 | 1 / 0 | "), "{texte}");
        assert!(texte.contains("| 2 | m1 | "), "{texte}");
        assert!(texte.contains(" | +7 | 2 | 1 / 1 | Jett 25 / 10 / 3 · Ascent |"), "{texte}");
        assert!(texte.ends_with("*Pas de match cette semaine : m3*"), "{texte}");
        // Le tableau et le graphique se lisent comme tels.
        let blocs = ki_protocol::markup::decouper(&texte, &[], None);
        assert!(blocs.iter().any(|b| matches!(b, ki_protocol::markup::Bloc::Tableau(t) if t.lignes.len() == 2)), "{texte}");
        let graphique = blocs.iter().find_map(|b| match b {
            ki_protocol::markup::Bloc::Code { langue: Some("graphique"), code } => ki_protocol::markup::graphique(code),
            _ => None,
        });
        let g = graphique.expect("un graphique bien formé");
        assert_eq!(g.x, ["m2", "m1"]);
        assert_eq!(g.series[0].valeurs, [19.0, 7.0]);
        // Personne n'a joué : rien à dire.
        assert!(recap_de(&fiches, maintenant - 20 * jour, maintenant - 15 * jour).is_none());
    }

    #[test]
    fn le_recap_part_le_dimanche_soir() {
        let ms = |y, mo, d, h, mi| {
            chrono::NaiveDate::from_ymd_opt(y, mo, d)
                .unwrap()
                .and_hms_opt(h, mi, 0)
                .unwrap()
                .and_utc()
                .timestamp_millis() as u64
        };
        // Le 13 septembre 2026 est un dimanche.
        assert!(heure_du_recap(ms(2026, 9, 13, 19, 30)));
        assert!(heure_du_recap(ms(2026, 9, 13, 23, 59)));
        assert!(!heure_du_recap(ms(2026, 9, 13, 19, 29)));
        assert!(!heure_du_recap(ms(2026, 9, 14, 20, 0)));
        assert!(!heure_du_recap(ms(2026, 9, 12, 20, 0)));
        assert_eq!(jour(ms(2026, 9, 8, 12, 0)), "8 septembre");
    }

    /// Les dates HenrikDev tombent juste, à la seconde.
    #[test]
    fn les_dates_iso_se_convertissent() {
        assert_eq!(iso_vers_ms("1970-01-01T00:00:00.000Z"), 0);
        assert_eq!(iso_vers_ms("2000-03-01T00:00:00Z"), 951_868_800_000);
        assert_eq!(iso_vers_ms("2026-09-03T21:12:33.000Z"), 1_788_469_953_000);
        assert_eq!(iso_vers_ms("n'importe quoi"), 0);
    }

    /// On ne garde que la ligne du membre — pas les neuf autres. Les
    /// membres du groupe reconnus dans le match n'y sont que par leur
    /// `UserId` : ni pseudo, ni puuid.
    #[test]
    fn un_match_se_resume_a_la_ligne_du_membre() {
        let m = serde_json::json!({
            "metadata": {
                "match_id": "abc", "map": {"name": "Ascent"}, "game_length_in_ms": 2_400_000,
                "started_at": "2026-09-03T21:12:33.000Z", "queue": {"id": "competitive", "name": "Competitive"},
                "season": {"short": "e9a2"}, "is_completed": true
            },
            "players": [
                {"puuid": "moi", "name": "Redik", "team_id": "Red", "party_id": "p1", "agent": {"name": "Jett"}, "tier": {"id": 14},
                 "stats": {"score": 5000, "kills": 20, "deaths": 12, "assists": 4, "headshots": 30, "bodyshots": 60, "legshots": 10,
                           "damage": {"dealt": 4212, "received": 3980}}},
                {"puuid": "copain", "name": "Nono", "team_id": "Red", "party_id": "p1", "agent": {"name": "Omen"}, "stats": {"kills": 9}},
                {"puuid": "autre", "name": "Inconnu", "team_id": "Blue", "party_id": "p2", "agent": {"name": "Sage"}, "stats": {"kills": 3}}
            ],
            "teams": [
                {"team_id": "Red", "rounds": {"won": 13, "lost": 9}, "won": true},
                {"team_id": "Blue", "rounds": {"won": 9, "lost": 13}, "won": false}
            ]
        });
        let lies = vec![(1u64, "moi".to_string()), (2, "copain".to_string()), (3, "autre".to_string())];
        let r = resumer_match(&m, "moi", &lies).unwrap();
        assert_eq!((r.kills, r.deaths, r.assists), (20, 12, 4));
        assert_eq!(r.manches, (13, 9));
        assert_eq!(r.gagne, Some(true));
        assert_eq!(r.tete_pct, 30);
        assert_eq!((r.tetes, r.tirs), (30, 100));
        assert_eq!(r.mode, "Compétitif");
        assert_eq!(r.agent, "Jett");
        assert_eq!(r.duree_s, 2400);
        assert_eq!(r.saison, "e9a2");
        assert_eq!((r.degats, r.degats_recus), (4212, 3980));
        assert_eq!(r.party, 2);
        assert_eq!(r.avec, vec![2]);
        assert_eq!(r.contre, vec![3]);
        // Sans `rounds` ni `kills`, pas de détail — et pas de panique.
        assert!(r.manches_detail.is_none());
        assert!(resumer_match(&m, "inconnu", &lies).is_none());
        let json = serde_json::to_string(&r).unwrap();
        for interdit in ["Sage", "Omen", "autre", "copain", "Nono", "Inconnu", "p1", "p2"] {
            assert!(!json.contains(interdit), "{interdit} dans {json}");
        }
        // Les autres membres liés du match, chacun avec sa propre ligne :
        // l'annonce les a sans attendre leur relecture.
        let (id, co) = co_membres(&m, "moi", &lies).unwrap();
        assert_eq!(Some(id.as_str()), m["metadata"]["match_id"].as_str());
        let co: Vec<(u64, String, u16)> = co.into_iter().map(|(u, r)| (u, r.agent, r.kills)).collect();
        assert_eq!(co, vec![(2, "Omen".to_string(), 9), (3, "Sage".to_string(), 3)]);
        assert!(co_membres(&m, "moi", &lies[..1]).is_none(), "seul du groupe : personne d'autre");
        // Un match pas fini ne se résume pas.
        let mut en_cours = m.clone();
        en_cours["metadata"]["is_completed"] = serde_json::json!(false);
        assert!(resumer_match(&en_cours, "moi", &lies).is_none());
        assert!(co_membres(&en_cours, "moi", &lies).is_none());
        // Un match d'avant la 4.10 n'a ni note ni MVP.
        assert_eq!((r.perf, r.mvp), (0, 0));
    }

    /// HenrikDev 4.10 : sa note de performance, et le MVP — du match ou de
    /// son équipe, le sien seulement.
    #[test]
    fn la_note_et_le_mvp_se_lisent() {
        let mut m = serde_json::json!({
            "metadata": {
                "match_id": "abc", "started_at": "2026-10-08T20:00:00.000Z", "queue": {"id": "competitive"}, "is_completed": true,
                "mvp": {"puuid": "autre", "name": "Inconnu", "tag": "X", "team": "Blue"}
            },
            "players": [
                {"puuid": "moi", "team_id": "Red", "stats": {"kills": 20},
                 "performance": {"score": 312.6, "breakdown": {}, "ratings": {"grade": "A"}}},
                {"puuid": "autre", "team_id": "Blue", "stats": {"kills": 30}, "performance": {"score": 480.0, "breakdown": {}}}
            ],
            "teams": [
                {"team_id": "Red", "rounds": {"won": 9, "lost": 13}, "won": false,
                 "mvp": {"puuid": "moi", "name": "Redik", "tag": "KI", "team": "Red"}},
                {"team_id": "Blue", "rounds": {"won": 13, "lost": 9}, "won": true,
                 "mvp": {"puuid": "autre", "name": "Inconnu", "tag": "X", "team": "Blue"}}
            ]
        });
        let r = resumer_match(&m, "moi", &[]).unwrap();
        assert_eq!((r.perf, r.mvp), (313, ki_protocol::MVP_D_EQUIPE));
        m["metadata"]["mvp"]["puuid"] = serde_json::json!("moi");
        assert_eq!(resumer_match(&m, "moi", &[]).unwrap().mvp, ki_protocol::MVP_DU_MATCH);
        // Nuls, comme HenrikDev les rend quand il ne sait pas : rien.
        m["metadata"]["mvp"] = Value::Null;
        m["teams"][0]["mvp"] = Value::Null;
        m["players"][0]["performance"] = Value::Null;
        let r = resumer_match(&m, "moi", &[]).unwrap();
        assert_eq!((r.perf, r.mvp), (0, 0));
    }

    /// HenrikDev 4.10 : le bonus de performance et le placement d'un point
    /// de RR ; absents, rien.
    #[test]
    fn le_bonus_de_performance_se_lit() {
        let p = point_rr(&serde_json::json!({
            "match_id": "m1", "date": "2026-10-08T20:00:00.000Z", "tier": {"id": 16}, "rr": 57, "last_change": 21,
            "map": {"name": "Ascent"}, "season": {"short": "e11a5"}, "was_derank_protected": false,
            "rr_performance_bonus": 3, "is_placement_match": true, "afk_penalty": null, "rr_penalty": null
        }));
        assert_eq!((p.delta, p.bonus, p.placement), (21, 3, true));
        let ancien = point_rr(&serde_json::json!({"match_id": "m1", "last_change": -15}));
        assert_eq!((ancien.bonus, ancien.placement), (0, false));
    }

    /// La carte et le titre viennent du match le plus récent où le membre
    /// les montre — les siens, jamais ceux des autres — et un uuid
    /// douteux ne passe pas.
    #[test]
    fn la_carte_de_joueur_vient_du_dernier_match() {
        let carte = "9fb348bc-41a0-91ad-8a3e-818035c4e561";
        let titre = "5f2c3f2a-4ba1-e8f2-a44e-65a9b6a4b3a1";
        let matchs = serde_json::json!({"data": [
            {"players": [
                {"puuid": "autre", "customization": {"card": "11111111-1111-1111-1111-111111111111", "title": ""}},
                {"puuid": "moi", "customization": {"card": "pas-un-uuid", "title": null}}
            ]},
            {"players": [{"puuid": "moi", "customization": {"card": carte.to_uppercase(), "title": titre}}]},
            {"players": [{"puuid": "moi", "customization": {"card": "22222222-2222-2222-2222-222222222222", "title": titre}}]}
        ]});
        // Le premier match ne dit rien d'utilisable pour moi : on passe au
        // suivant, pas aux autres joueurs.
        assert_eq!(personnalisation(&matchs, "moi"), (carte.to_string(), titre.to_string()));
        assert_eq!(personnalisation(&matchs, "inconnu"), (String::new(), String::new()));
        assert_eq!(personnalisation(&Value::Null, "moi"), (String::new(), String::new()));

        // Une relecture sans match garde la carte d'avant ; une neuve la
        // remplace.
        let ancienne = FicheValorant { carte_joueur: carte.into(), titre_joueur: titre.into(), ..Default::default() };
        let muette = fusionner(ancienne.clone(), FicheValorant::default());
        assert_eq!((muette.carte_joueur.as_str(), muette.titre_joueur.as_str()), (carte, titre));
        let neuve = FicheValorant { carte_joueur: "c2".into(), ..Default::default() };
        let fusion = fusionner(ancienne, neuve);
        assert_eq!((fusion.carte_joueur.as_str(), fusion.titre_joueur.as_str()), ("c2", titre));
    }

    /// Les modes de la 13.06 ont leur nom français, et Gauntlet n'a pas de
    /// manches à détailler.
    #[test]
    fn les_modes_de_la_13_06_se_traduisent() {
        assert_eq!(mode_en_francais("Gauntlet: Glitched"), "Gauntlet");
        assert_eq!(mode_en_francais("abilitydraftarena"), "Gauntlet");
        assert_eq!(mode_en_francais("Knockout"), "K.-O.");
        assert_eq!(mode_en_francais("mode du futur"), "mode du futur");
        let m = serde_json::json!({
            "metadata": {"queue": {"id": "abilitydraftarena", "name": "Gauntlet: Glitched"}},
            "rounds": [{}, {}, {}], "kills": [], "players": [{"puuid": "moi", "team_id": "Red"}]
        });
        assert!(detailler_manches(&m, "moi", "Red").is_none());
    }

    /// Un kill de la fixture v4 : qui, qui, quand, avec l'aide de qui.
    fn kill(round: u64, t: u64, tueur: (&str, &str), victime: (&str, &str), assistants: &[&str]) -> Value {
        serde_json::json!({
            "round": round,
            "time_in_round_in_ms": t,
            "time_in_match_in_ms": round * 100_000 + t,
            "killer": {"puuid": tueur.0, "name": tueur.0, "tag": "EUW", "team": tueur.1},
            "victim": {"puuid": victime.0, "name": victime.0, "tag": "EUW", "team": victime.1},
            "assistants": assistants.iter().map(|a| serde_json::json!({"puuid": a, "name": a, "tag": "EUW", "team": "Red"})).collect::<Vec<_>>(),
            "weapon": {"id": null, "name": null, "type": null}
        })
    }

    /// Un match v4 à trois manches, cinq contre cinq, moi en Red :
    /// manche 0, je fais le premier sang puis un triple ; manche 1, je
    /// meurs le premier et r2 me venge à `vengeance_ms` ; manche 2, je me
    /// retrouve seul contre deux après avoir posé le spike, et la manche
    /// est gagnée. Les kills sont donnés dans le désordre : c'est au
    /// lecteur de les trier.
    fn match_a_trois_manches(vengeance_ms: u64) -> Value {
        let joueur = |puuid: &str, camp: &str| {
            serde_json::json!({
                "puuid": puuid, "name": puuid, "tag": "EUW", "team_id": camp, "party_id": puuid,
                "agent": {"name": "Jett"}, "tier": {"id": 14}, "account_level": 100,
                "stats": {"score": 4000, "kills": 5, "deaths": 1, "assists": 0, "headshots": 5, "bodyshots": 10, "legshots": 0,
                          "damage": {"dealt": 900, "received": 400}}
            })
        };
        let players: Vec<Value> = ["moi", "r2", "r3", "r4", "r5"]
            .iter()
            .map(|p| joueur(p, "Red"))
            .chain(["b1", "b2", "b3", "b4", "b5"].iter().map(|p| joueur(p, "Blue")))
            .collect();
        let kills = vec![
            // Manche 0 : premier sang et triple.
            kill(0, 15_000, ("moi", "Red"), ("b3", "Blue"), &[]),
            kill(0, 5_000, ("moi", "Red"), ("b1", "Blue"), &["r2"]),
            kill(0, 10_000, ("moi", "Red"), ("b2", "Blue"), &[]),
            // Manche 1 : je meurs le premier, r2 me venge.
            kill(1, 3_000, ("b1", "Blue"), ("moi", "Red"), &[]),
            kill(1, 3_000 + vengeance_ms, ("r2", "Red"), ("b1", "Blue"), &[]),
            kill(1, 40_000, ("b2", "Blue"), ("r2", "Red"), &[]),
            // Manche 2 : trois des miens tombent, j'en reprends deux, r5
            // en prend un puis tombe : je suis seul contre b4 et b5.
            kill(2, 2_000, ("b1", "Blue"), ("r2", "Red"), &[]),
            kill(2, 4_000, ("b2", "Blue"), ("r3", "Red"), &[]),
            kill(2, 6_000, ("b3", "Blue"), ("r4", "Red"), &[]),
            kill(2, 8_000, ("moi", "Red"), ("b1", "Blue"), &[]),
            kill(2, 9_000, ("moi", "Red"), ("b2", "Blue"), &[]),
            kill(2, 10_000, ("r5", "Red"), ("b3", "Blue"), &[]),
            kill(2, 11_000, ("b4", "Blue"), ("r5", "Red"), &[]),
        ];
        serde_json::json!({
            "metadata": {
                "match_id": "m3", "map": {"id": "x", "name": "Bind"}, "game_length_in_ms": 900_000,
                "started_at": "2026-09-03T21:12:33.000Z", "queue": {"id": "competitive", "name": "Competitive", "mode_type": "Standard"},
                "season": {"id": "s", "short": "e9a2"}, "is_completed": true, "platform": "pc"
            },
            "players": players,
            "teams": [
                {"team_id": "Red", "rounds": {"won": 2, "lost": 1}, "won": true},
                {"team_id": "Blue", "rounds": {"won": 1, "lost": 2}, "won": false}
            ],
            "rounds": [
                {"id": 0, "result": "Eliminated", "winning_team": "Red", "plant": null, "defuse": null},
                {"id": 1, "result": "Eliminated", "winning_team": "Blue", "plant": null, "defuse": null},
                {"id": 2, "result": "Detonated", "winning_team": "Red",
                 "plant": {"player": {"puuid": "moi", "name": "moi", "tag": "EUW", "team": "Red"}, "site": "A", "round_time_in_ms": 7_000},
                 "defuse": null}
            ],
            "kills": kills
        })
    }

    /// Les manches se lisent : premier sang, première mort, triple, KAST
    /// par échange, clutch 1v2 gagné, pose.
    #[test]
    fn les_manches_donnent_les_premiers_sangs_et_les_clutchs() {
        let m = match_a_trois_manches(3_000);
        let d = detailler_manches(&m, "moi", "Red").expect("trois manches");
        assert_eq!(d.manches, 3);
        assert_eq!(d.premiers_sangs, 1);
        assert_eq!(d.premieres_morts, 1);
        assert_eq!((d.triples, d.quadruples, d.aces), (1, 0, 0));
        assert_eq!(d.kast, 3);
        assert_eq!((d.clutchs_tentes, d.clutchs, d.meilleur_clutch), (1, 1, 2));
        assert_eq!((d.poses, d.desamorcages), (1, 0));
        assert_eq!(d.deroule, "VDV");
        // La casse des camps ne compte pas ; un camp inconnu ne dit rien
        // des manches, mais ne fait pas tomber le reste.
        let d2 = detailler_manches(&m, "moi", "red").expect("trois manches");
        assert_eq!(d2, d);
        let d3 = detailler_manches(&m, "moi", "Team A").expect("trois manches");
        assert_eq!(d3.deroule, "");
        assert_eq!((d3.clutchs, d3.premiers_sangs, d3.triples), (0, 1, 1));
        // Par `resumer_match`, le détail voyage avec le résumé — sans un
        // seul nom des neuf autres.
        let r = resumer_match(&m, "moi", &[]).unwrap();
        assert_eq!(r.manches_detail.as_ref(), Some(&d));
        assert_eq!(r.party, 1);
        let json = serde_json::to_string(&r).unwrap();
        for autre in ["r2", "r3", "b1", "b5"] {
            assert!(!json.contains(&format!("\"{autre}\"")), "{autre} dans {json}");
        }
        // Un JSON sans `rounds`, avec `rounds` vide, ou sans `kills` : rien.
        let mut sans = m.clone();
        sans["rounds"] = serde_json::json!([]);
        assert!(detailler_manches(&sans, "moi", "Red").is_none());
        let mut sans = m.clone();
        sans.as_object_mut().unwrap().remove("kills");
        assert!(detailler_manches(&sans, "moi", "Red").is_none());
        // Une seule manche ne raconte rien non plus.
        let mut une = m.clone();
        une["rounds"].as_array_mut().unwrap().truncate(1);
        assert!(detailler_manches(&une, "moi", "Red").is_none());
        // Des kills sans `round`, des joueurs sans camp : toujours pas de
        // panique.
        let bizarre = serde_json::json!({
            "metadata": {"queue": {"id": "competitive"}},
            "players": [{"puuid": "moi"}, {"team_id": "Blue"}],
            "rounds": [{"winning_team": 3}, {}],
            "kills": [{"killer": 1, "victim": null}, {"round": "deux"}]
        });
        let d = detailler_manches(&bizarre, "moi", "Red").expect("deux manches");
        assert_eq!(d.manches, 2);
        assert_eq!(d.kast, 2, "survivre compte");
        assert_eq!(d.deroule, "");
    }

    /// Ma mort vengée six secondes plus tard n'est plus un échange : la
    /// manche 1 sort du KAST.
    #[test]
    fn un_echange_trop_tardif_ne_compte_pas() {
        let m = match_a_trois_manches(6_000);
        let d = detailler_manches(&m, "moi", "Red").expect("trois manches");
        assert_eq!(d.kast, 2);
        // À cinq secondes pile, ça passe encore.
        let m = match_a_trois_manches(ECHANGE_MS);
        assert_eq!(detailler_manches(&m, "moi", "Red").unwrap().kast, 3);
    }

    /// Un combat à mort n'a pas de manches : pas de détail, mais le match
    /// se résume quand même.
    #[test]
    fn un_combat_a_mort_n_a_pas_de_manches() {
        let mut m = match_a_trois_manches(3_000);
        m["metadata"]["queue"] = serde_json::json!({"id": "deathmatch", "name": "Deathmatch", "mode_type": "Deathmatch"});
        assert!(detailler_manches(&m, "moi", "Red").is_none());
        let r = resumer_match(&m, "moi", &[]).expect("résumé quand même");
        assert_eq!(r.mode, "Combat à mort");
        assert!(r.manches_detail.is_none());
        // Le TDM aussi, sous ses deux noms.
        m["metadata"]["queue"] = serde_json::json!({"id": "hurm", "name": "Team Deathmatch"});
        assert!(detailler_manches(&m, "moi", "Red").is_none());
    }

    /// Un match de test pour les fusions : `id`, date, et un détail ou non.
    fn resume(id: &str, date: u64, detail: bool) -> MatchResume {
        MatchResume {
            id: id.into(),
            date,
            carte: "Ascent".into(),
            mode: "Compétitif".into(),
            agent: "Jett".into(),
            kills: 20,
            deaths: 10,
            assists: 4,
            score: 5000,
            manches: (13, 9),
            gagne: Some(true),
            tier: 15,
            duree_s: 2400,
            manches_detail: detail.then(|| DetailManches { manches: 22, kast: 17, ..Default::default() }),
            ..Default::default()
        }
    }

    fn point(match_id: &str, date: u64, tier: u8, rr: u16, delta: i32) -> PointRR {
        PointRR {
            match_id: match_id.into(),
            date,
            tier,
            rr,
            delta,
            carte: "Ascent".into(),
            ..Default::default()
        }
    }

    /// La fiche fusionne sans doublon, du plus récent au plus ancien, la
    /// neuve gagnant sur l'ancienne ; le plafond tient ; une neuve vide
    /// (HenrikDev en 429) laisse l'ancien en place.
    #[test]
    fn la_fiche_accumule_ses_matchs_sans_doublon() {
        let ancienne = FicheValorant {
            niveau: 120,
            saisons: vec![StatsSaison { saison: "e9a1".into(), ..Default::default() }],
            matchs: ["a", "b", "c", "d", "e"]
                .iter()
                .enumerate()
                .map(|(i, id)| resume(id, 1000 + i as u64, false))
                .collect(),
            historique_rr: vec![point("a", 1000, 15, 40, 18), point("", 900, 15, 22, -20), point("z", 800, 14, 90, 15)],
            ..Default::default()
        };
        let neuve = FicheValorant {
            niveau: 0,
            maj: 99,
            matchs: ["c", "d", "e", "f", "g"]
                .iter()
                .enumerate()
                .map(|(i, id)| resume(id, 1002 + i as u64, true))
                .collect(),
            historique_rr: vec![point("g", 1006, 15, 58, 18), point("", 900, 15, 22, -20), point("a", 1000, 15, 40, 18)],
            ..Default::default()
        };
        let f = fusionner(ancienne.clone(), neuve.clone());
        let ids: Vec<&str> = f.matchs.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["g", "f", "e", "d", "c", "b", "a"]);
        assert!(f.matchs.iter().take(5).all(|m| m.manches_detail.is_some()), "la neuve porte le détail");
        assert!(f.matchs.iter().skip(5).all(|m| m.manches_detail.is_none()));
        assert_eq!(f.maj, 99);
        assert_eq!(f.niveau, 120, "un niveau à zéro garde l'ancien");
        assert_eq!(f.saisons.len(), 1, "des saisons vides gardent les anciennes");
        // L'historique : « a » et le point sans id sont les mêmes des deux
        // côtés, « g » et « z » s'ajoutent.
        let points: Vec<(&str, u64)> = f.historique_rr.iter().map(|p| (p.match_id.as_str(), p.date)).collect();
        assert_eq!(points, vec![("g", 1006), ("a", 1000), ("", 900), ("z", 800)]);
        // Sans match ni point dans la neuve, l'ancien reste.
        let vide = FicheValorant { niveau: 130, ..Default::default() };
        let f = fusionner(ancienne.clone(), vide);
        assert_eq!(f.matchs.len(), 5);
        assert_eq!(f.historique_rr.len(), 3);
        assert_eq!(f.niveau, 130);
        // Le plafond : soixante-dix matchs, il en reste soixante, les
        // plus récents ; les matchs sans id restent des deux côtés.
        let grosse = FicheValorant {
            matchs: (0..65).map(|i| resume(&format!("m{i}"), 10_000 + i, false)).chain([resume("", 5, false)]).collect(),
            historique_rr: (0..90).map(|i| point(&format!("m{i}"), 10_000 + i, 15, 40, 1)).collect(),
            ..Default::default()
        };
        let neuve = FicheValorant {
            matchs: (63..68).map(|i| resume(&format!("m{i}"), 10_000 + i, true)).chain([resume("", 6, true)]).collect(),
            historique_rr: (85..105).map(|i| point(&format!("m{i}"), 10_000 + i, 15, 40, 1)).collect(),
            ..Default::default()
        };
        let f = fusionner(grosse, neuve);
        assert_eq!(f.matchs.len(), MATCHS_GARDES);
        assert_eq!(f.matchs[0].id, "m67");
        assert!(f.matchs.iter().all(|m| m.date >= 10_008), "les plus récents restent");
        assert_eq!(f.historique_rr.len(), HISTORIQUE_GARDES);
        assert_eq!(f.historique_rr[0].match_id, "m104");
        let ids: BTreeSet<&str> = f.historique_rr.iter().map(|p| p.match_id.as_str()).collect();
        assert_eq!(ids.len(), HISTORIQUE_GARDES, "pas de doublon");
        // Deux matchs sans id ne se confondent pas, même à la fusion.
        let f = fusionner(
            FicheValorant { matchs: vec![resume("", 5, false)], ..Default::default() },
            FicheValorant { matchs: vec![resume("", 6, true)], ..Default::default() },
        );
        assert_eq!(f.matchs.len(), 2);
    }

    /// À la liaison, on garde l'ancienne fiche pour le même compte Riot
    /// (au puuid) et on repart de zéro pour un autre.
    #[test]
    fn la_liaison_ne_fusionne_que_le_meme_compte() {
        let ancienne = FicheValorant { matchs: vec![resume("a", 1, false)], ..Default::default() };
        let neuve = FicheValorant { matchs: vec![resume("b", 2, true)], ..Default::default() };
        let f = fusion_a_la_liaison(Some(("puuid-1".into(), ancienne.clone())), "puuid-1", neuve.clone());
        assert_eq!(f.matchs.len(), 2);
        let f = fusion_a_la_liaison(Some(("puuid-1".into(), ancienne.clone())), "puuid-2", neuve.clone());
        assert_eq!(f.matchs.len(), 1);
        assert_eq!(f.matchs[0].id, "b");
        let f = fusion_a_la_liaison(None, "puuid-1", neuve.clone());
        assert_eq!(f, neuve);
    }

    /// Nono relie le même compte un mois plus tard : l'archive de
    /// HenrikDev connaît ses vieux matchs, mais sans manches ni
    /// co-membres — elle passe dessous, et ce qu'on avait détaillé reste
    /// détaillé. Un autre compte, lui, ne garde rien de l'ancienne fiche.
    #[test]
    fn la_re_liaison_garde_le_detail_des_matchs_accumules() {
        let mut x = resume("x", 1_000, true);
        x.avec = vec![2];
        x.party = 3;
        x.duree_s = 2_460;
        let ancienne = FicheValorant {
            matchs: vec![x.clone()],
            historique_rr: vec![point("x", 1_000, 15, 40, 18)],
            ..Default::default()
        };
        let fraiche = FicheValorant {
            riot_id: "NouveauNom#TAG".into(),
            matchs: vec![resume("y", 2_000, true)],
            historique_rr: vec![point("y", 2_000, 15, 58, 18)],
            ..Default::default()
        };
        // L'archive : « x » et « z », résumés comme `resumer_match_stocke`
        // les rend — ni détail, ni co-membre, ni party, ni durée.
        let archive = FicheValorant {
            matchs: vec![
                MatchResume { party: 0, duree_s: 0, manches_detail: None, ..resume("x", 1_000, false) },
                MatchResume { party: 0, duree_s: 0, ..resume("z", 500, false) },
            ],
            historique_rr: vec![point("x", 1_000, 15, 40, 18), point("z", 500, 15, 22, -20)],
            ..Default::default()
        };
        let f = empiler_a_la_liaison(Some(("puuid-1".into(), ancienne.clone())), "puuid-1", fraiche.clone(), archive.clone());
        let ids: Vec<&str> = f.matchs.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["y", "x", "z"], "la fraîche en tête, l'archive comble « z »");
        assert_eq!(f.matchs[1], x, "« x » garde son détail, ses co-membres, sa party et sa durée");
        assert!(f.matchs[0].manches_detail.is_some());
        assert!(f.matchs[2].manches_detail.is_none());
        assert_eq!(f.riot_id, "NouveauNom#TAG", "le nouveau nom, même puuid");
        let points: Vec<&str> = f.historique_rr.iter().map(|p| p.match_id.as_str()).collect();
        assert_eq!(points, vec!["y", "x", "z"]);
        // Un autre compte : l'ancienne fiche est oubliée, l'archive reste.
        let f = empiler_a_la_liaison(Some(("puuid-1".into(), ancienne.clone())), "puuid-2", fraiche.clone(), archive.clone());
        let ids: Vec<&str> = f.matchs.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["y", "x", "z"]);
        assert!(f.matchs[1].avec.is_empty() && f.matchs[1].manches_detail.is_none(), "« x » vient de l'archive");
        // Une archive muette ne change rien à la fusion classique.
        let f = empiler_a_la_liaison(Some(("puuid-1".into(), ancienne.clone())), "puuid-1", fraiche.clone(), FicheValorant::default());
        assert_eq!(f, fusion_a_la_liaison(Some(("puuid-1".into(), ancienne)), "puuid-1", fraiche.clone()));
        // Et sans rien d'ancien, la fraîche passe sur l'archive.
        let f = empiler_a_la_liaison(None, "puuid-1", fraiche, archive);
        assert_eq!(f.matchs.len(), 3);
        assert!(f.matchs[1].manches_detail.is_none());
    }

    /// Une fiche écrite par un serveur 0.1.39 se relit avec les défauts,
    /// et se fusionne sous une fiche neuve.
    #[test]
    fn une_fiche_d_avant_se_relit_et_se_fusionne() {
        let brut = r#"{
          "7": {
            "riot_id": "Redik#6162", "region": "eu", "plateforme": "pc", "niveau": 212,
            "rang": {"tier": 15, "rr": 40, "delta": 18, "elo": 1240, "saison": ""},
            "pic": {"tier": 16, "rr": 12, "delta": 0, "elo": 0, "saison": "E9A1"},
            "historique_rr": [
              {"match_id": "m1", "date": 1788469953000, "tier": 15, "rr": 40, "delta": 18, "carte": "Ascent"}
            ],
            "matchs": [
              {"id": "m1", "date": 1788469953000, "carte": "Ascent", "mode": "Compétitif", "agent": "Jett",
               "kills": 20, "deaths": 10, "assists": 4, "score": 5000, "tete_pct": 25, "manches": [13, 9],
               "gagne": true, "tier": 15, "duree_s": 2400}
            ],
            "maj": 1788470000000
          }
        }"#;
        let fiches: BTreeMap<UserId, FicheValorant> = serde_json::from_str(brut).expect("une fiche d'avant se relit");
        let ancienne = fiches.get(&7).expect("le membre 7").clone();
        assert_eq!(ancienne.matchs[0].manches_detail, None);
        assert_eq!(ancienne.matchs[0].party, 0);
        assert!(ancienne.saisons.is_empty());
        assert_eq!(ancienne.rang.boucliers, 0);
        let neuve = FicheValorant {
            riot_id: "Redik#6162".into(),
            niveau: 213,
            matchs: vec![resume("m2", 1_788_480_000_000, true), resume("m1", 1_788_469_953_000, true)],
            historique_rr: vec![point("m2", 1_788_480_000_000, 15, 58, 18), point("m1", 1_788_469_953_000, 15, 40, 18)],
            ..Default::default()
        };
        let f = fusionner(ancienne, neuve);
        assert_eq!(f.matchs.len(), 2);
        assert!(f.matchs.iter().all(|m| m.manches_detail.is_some()));
        assert_eq!(f.historique_rr.len(), 2);
        assert_eq!(f.niveau, 213);
        // Et une fiche V5 se réécrit et se relit sans perte.
        let json = serde_json::to_string(&BTreeMap::from([(7u64, f.clone())])).unwrap();
        let relue: BTreeMap<UserId, FicheValorant> = serde_json::from_str(&json).unwrap();
        assert_eq!(relue.get(&7), Some(&f));
    }

    /// Un match archivé se lit à la ligne du membre, les manches selon
    /// son camp.
    #[test]
    fn un_match_stocke_se_resume() {
        let stocke = |camp: &str, bleu: u8, rouge: u8| {
            serde_json::json!({
                "meta": {
                    "id": "arch-1", "map": {"id": "x", "name": "Haven"}, "mode": "competitive",
                    "season": {"id": "s", "short": "e8a3"}, "started_at": "2026-08-01T20:00:00.000Z",
                    "version": "release-11.00", "region": "eu", "cluster": null
                },
                "stats": {
                    "puuid": "moi", "team": camp, "character": {"id": "c", "name": "Reyna"},
                    "kills": 22, "deaths": 14, "assists": 3, "score": 5400, "level": 200, "tier": 14,
                    "damage": {"made": 3800, "received": 3100}, "shots": {"head": 20, "body": 60, "leg": 20},
                    "name": "Redik", "tag": "6162"
                },
                "teams": {"blue": bleu, "red": rouge}
            })
        };
        let r = resumer_match_stocke(&stocke("Blue", 13, 9)).expect("un match");
        assert_eq!(r.id, "arch-1");
        assert_eq!(r.manches, (13, 9));
        assert_eq!(r.gagne, Some(true));
        assert_eq!(r.mode, "Compétitif");
        assert_eq!(r.agent, "Reyna");
        assert_eq!(r.carte, "Haven");
        assert_eq!(r.saison, "e8a3");
        assert_eq!((r.kills, r.deaths, r.assists, r.score), (22, 14, 3, 5400));
        assert_eq!((r.tetes, r.tirs, r.tete_pct), (20, 100, 20));
        assert_eq!((r.degats, r.degats_recus), (3800, 3100));
        assert_eq!(r.tier, 14);
        assert_eq!(r.date, iso_vers_ms("2026-08-01T20:00:00.000Z"));
        assert_eq!((r.duree_s, r.party), (0, 0));
        assert!(r.avec.is_empty() && r.contre.is_empty() && r.manches_detail.is_none());
        let json = serde_json::to_string(&r).unwrap();
        assert!(!json.contains("Redik") && !json.contains("6162") && !json.contains("moi"));
        let r = resumer_match_stocke(&stocke("red", 13, 9)).expect("un match");
        assert_eq!((r.manches, r.gagne), ((9, 13), Some(false)));
        let r = resumer_match_stocke(&stocke("Blue", 11, 11)).expect("un match");
        assert_eq!(r.gagne, None);
        let r = resumer_match_stocke(&stocke("Green", 13, 9)).expect("un match");
        assert_eq!((r.manches, r.gagne), ((0, 0), None));
        // Sans `meta.id` ou sans `stats` : rien.
        let mut sans = stocke("Blue", 13, 9);
        sans["meta"]["id"] = serde_json::json!("");
        assert!(resumer_match_stocke(&sans).is_none());
        let mut sans = stocke("Blue", 13, 9);
        sans["stats"] = Value::Null;
        assert!(resumer_match_stocke(&sans).is_none());
    }

    /// Les deux archives de la liaison donnent une fiche de matchs et de
    /// points, que la fiche fraîche recouvre.
    #[test]
    fn la_liaison_rattrape_l_historique() {
        let matchs = serde_json::json!({"status": 200, "results": {"total": 2, "returned": 2}, "data": [
            {"meta": {"id": "m9", "map": {"name": "Bind"}, "mode": "unrated", "season": {"short": "e9a2"}, "started_at": "2026-09-02T20:00:00Z"},
             "stats": {"puuid": "moi", "team": "Red", "character": {"name": "Sage"}, "kills": 10, "deaths": 10, "assists": 10, "score": 3000,
                       "tier": 0, "damage": {"made": 2000, "received": 2000}, "shots": {"head": 5, "body": 20, "leg": 0}},
             "teams": {"blue": 13, "red": 4}},
            {"meta": {"id": "", "map": {"name": "?"}}, "stats": {}, "teams": {}},
            {"meta": {"id": "m8", "map": {"name": "Ascent"}, "mode": "competitive", "season": {"short": "e9a2"}, "started_at": "2026-09-01T20:00:00Z"},
             "stats": {"puuid": "moi", "team": "Blue", "character": {"name": "Jett"}, "kills": 25, "deaths": 12, "assists": 2, "score": 6000,
                       "tier": 15, "damage": {"made": 4500, "received": 3000}, "shots": {"head": 30, "body": 50, "leg": 20}},
             "teams": {"blue": 13, "red": 9}}
        ]});
        let points = serde_json::json!({"status": 200, "results": {"total": 1, "returned": 1}, "data": [
            {"match_id": "m8", "date": "2026-09-01T20:40:00Z", "tier": {"id": 15, "name": "Or 3"}, "rr": 40, "last_change": 18,
             "map": {"name": "Ascent"}, "season": {"short": "e9a2"}, "was_derank_protected": true, "elo": 1240, "refunded_rr": 0}
        ]});
        let archive = fiche_archivee(&matchs, &points);
        assert_eq!(archive.matchs.len(), 2, "l'entrée sans id est ignorée");
        assert_eq!(archive.matchs[0].id, "m9");
        assert_eq!((archive.matchs[0].manches, archive.matchs[0].gagne), ((4, 13), Some(false)));
        assert_eq!(archive.historique_rr.len(), 1);
        assert!(archive.historique_rr[0].protege);
        assert_eq!(archive.historique_rr[0].saison, "e9a2");
        assert_eq!(archive.historique_rr[0].delta, 18);
        // La fiche fraîche gagne sur « m8 » : elle porte le détail.
        let fraiche = FicheValorant {
            riot_id: "Redik#6162".into(),
            niveau: 200,
            matchs: vec![resume("m10", iso_vers_ms("2026-09-03T20:00:00Z"), true), resume("m8", iso_vers_ms("2026-09-01T20:00:00Z"), true)],
            historique_rr: vec![point("m8", iso_vers_ms("2026-09-01T20:40:00Z"), 15, 40, 18)],
            ..Default::default()
        };
        let f = fusionner(archive, fraiche);
        let ids: Vec<&str> = f.matchs.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["m10", "m9", "m8"]);
        assert!(f.matchs[2].manches_detail.is_some());
        assert_eq!(f.historique_rr.len(), 1);
        assert_eq!(f.niveau, 200);
        assert_eq!(f.riot_id, "Redik#6162");
        // Des archives muettes donnent une fiche vide.
        let vide = fiche_archivee(&Value::Null, &Value::Null);
        assert!(vide.matchs.is_empty() && vide.historique_rr.is_empty());
    }

    /// Le bilan d'un membre se calcule à l'envoi, classé seulement, sur
    /// sept et trente jours.
    #[test]
    fn le_bilan_d_un_membre_se_calcule_a_l_envoi() {
        let maintenant = 1_800_000_000_000u64;
        let jour = JOUR_MS;
        let mut recent = resume("a", maintenant - jour, true);
        recent.avec = vec![2];
        let mut perdu = resume("b", maintenant - 10 * jour, true);
        perdu.gagne = Some(false);
        perdu.manches = (9, 13);
        perdu.agent = "Reyna".into();
        perdu.avec = vec![2, 3];
        let mut non_classe = resume("c", maintenant - 2 * jour, false);
        non_classe.mode = "Non classé".into();
        let vieux = resume("d", maintenant - 40 * jour, false);
        let f = FicheValorant {
            matchs: vec![recent, non_classe, perdu, vieux],
            historique_rr: vec![point("a", maintenant - jour, 15, 58, 18), point("b", maintenant - 10 * jour, 15, 40, -16)],
            ..Default::default()
        };
        let b = bilan_membre(&f, maintenant);
        assert_eq!((b.sept_jours.matchs, b.sept_jours.victoires, b.sept_jours.rr), (1, 1, 18));
        assert_eq!((b.trente_jours.matchs, b.trente_jours.defaites, b.trente_jours.rr), (2, 1, 2));
        // La forme et la série ne connaissent pas de fenêtre : le vieux
        // classé « d » y est.
        assert_eq!(b.forme, vec![1, -1, 1]);
        assert_eq!(b.serie, 1);
        assert_eq!(b.agents, vec![("Jett".to_string(), 1, 1), ("Reyna".to_string(), 1, 0)]);
        assert_eq!(b.cartes, vec![("Ascent".to_string(), 2, 1)]);
        assert_eq!(b.duos, vec![(2, 2, 1), (3, 1, 0)]);
        assert_eq!(bilan_membre(&FicheValorant::default(), maintenant), BilanMembre::default());
    }

    /// Deux matchs connus tombent dans les bonnes cases jour × heure ; un
    /// match trop vieux n'y est pas ; sans match, rien.
    #[test]
    fn l_activite_compte_les_heures_utc() {
        let maintenant = iso_vers_ms("2026-09-15T12:00:00Z");
        // Le 14 septembre 2026 est un lundi, le 13 un dimanche.
        let f1 = FicheValorant {
            matchs: vec![
                resume("a", iso_vers_ms("2026-09-14T20:30:00Z"), false),
                resume("b", iso_vers_ms("2026-09-13T01:15:00Z"), false),
                resume("c", iso_vers_ms("2026-07-01T20:30:00Z"), false),
            ],
            ..Default::default()
        };
        let f2 = FicheValorant {
            matchs: vec![resume("d", iso_vers_ms("2026-09-14T20:59:59Z"), false)],
            ..Default::default()
        };
        let cases = activite_de([&f1, &f2].into_iter(), maintenant);
        assert_eq!(cases.len(), 168);
        assert_eq!(cases[20], 2, "lundi 20 h");
        assert_eq!(cases[6 * 24 + 1], 1, "dimanche 1 h");
        assert_eq!(cases.iter().map(|c| u32::from(*c)).sum::<u32>(), 3);
        // Le 1er janvier 1970 est un jeudi : la case 3 × 24.
        let f3 = FicheValorant { matchs: vec![resume("e", 0, false)], ..Default::default() };
        assert!(activite_de([&f3].into_iter(), maintenant).is_empty(), "trop vieux");
        assert_eq!(activite_de([&f3].into_iter(), 10 * JOUR_MS)[3 * 24], 1);
        assert!(activite_de(std::iter::empty(), maintenant).is_empty());
    }

    /// Quarante fiches pleines — soixante matchs détaillés, cent points —
    /// tiennent dans une ligne : le serveur descend de quelques paliers ;
    /// cinq fiches passent au premier, dix au troisième.
    #[test]
    fn la_page_du_groupe_tient_dans_une_ligne() {
        let maintenant = 1_800_000_000_000u64;
        let pleine = |n: u64| FicheValorant {
            riot_id: format!("JoueurNumeroDouze{n}#EUW{n}"),
            region: "eu".into(),
            plateforme: "pc".into(),
            niveau: 212,
            rang: RangValorant { tier: 15, rr: 40, delta: 18, elo: 1240, saison: "e9a2".into(), boucliers: 1, ..Default::default() },
            pic: Some(RangValorant { tier: 16, rr: 12, saison: "e9a1".into(), ..Default::default() }),
            matchs: (0..60u64)
                .map(|i| {
                    let mut m = resume(&format!("0123abcd-4567-89ef-0123-456789abc{n:02}{i:02}"), maintenant - i * 3_600_000, true);
                    m.saison = "e9a2".into();
                    m.agent = "Chamber".into();
                    m.carte = "Fracture".into();
                    m.degats = 4212;
                    m.degats_recus = 3980;
                    m.tetes = 30;
                    m.tirs = 100;
                    m.party = 3;
                    m.avec = vec![(n + 1) % 40, (n + 2) % 40];
                    m.contre = vec![(n + 3) % 40];
                    m.manches_detail = Some(DetailManches {
                        manches: 24, kast: 18, premiers_sangs: 3, premieres_morts: 2, triples: 2, quadruples: 1, aces: 0,
                        clutchs_tentes: 2, clutchs: 1, meilleur_clutch: 2, poses: 4, desamorcages: 1,
                        deroule: "VDVVDVDVVVDDVDVVDVDVVDVV".into(),
                    });
                    m
                })
                .collect(),
            historique_rr: (0..100u64)
                .map(|i| {
                    let mut p = point(&format!("0123abcd-4567-89ef-0123-456789abc{n:02}{i:02}"), maintenant - i * 3_600_000, 15, 40, 18);
                    p.saison = "e9a2".into();
                    p.protege = i % 7 == 0;
                    p
                })
                .collect(),
            maj: maintenant,
            saisons: (0..12).map(|i| StatsSaison { saison: format!("e{}a{}", i / 3 + 6, i % 3 + 1), victoires: 40, parties: 80, tier_fin: 15, rr_fin: 40 }).collect(),
            // La carte et le titre voyagent avec le résumé : ils comptent.
            carte_joueur: "9fb348bc-41a0-91ad-8a3e-818035c4e561".into(),
            titre_joueur: "48d870a2-4493-ebf8-7d6f-979be914dc43".into(),
            // Les médailles aussi : toutes, cet acte et en carrière, et
            // trois par match sur les vingt derniers.
            medailles: Some(Medailles {
                maj: maintenant,
                acte: "V26 · ACTE V".into(),
                cet_acte: Medaille::TOUTES.iter().map(|m| ki_protocol::CompteMedaille { medaille: *m, fois: 12, meilleur: 482.81 }).collect(),
                carriere: Medaille::TOUTES.iter().map(|m| ki_protocol::CompteMedaille { medaille: *m, fois: 40, meilleur: 482.81 }).collect(),
                matchs: (0..20u64)
                    .map(|i| ki_protocol::MedaillesDuMatch {
                        id: format!("0123abcd-4567-89ef-0123-456789abc{n:02}{i:02}"),
                        debut: maintenant - i * 3_600_000,
                        medailles: [Medaille::Mvp, Medaille::Degats, Medaille::PremiersSangs]
                            .into_iter()
                            .map(|medaille| MedailleGagnee { medaille, valeur: 349.49786, record: i % 2 == 0 })
                            .collect(),
                    })
                    .collect(),
            }),
            // La maîtrise et l'équipe Premier, pleines elles aussi : le
            // résumé de la page du groupe les laisse de côté.
            maitrise: Some(MaitriseAgents {
                maj: maintenant,
                agents: (0..ki_protocol::MAITRISE_AGENTS_MAX)
                    .map(|i| MaitriseAgent {
                        agent: format!("Agent{i}"),
                        pistes: (0..ki_protocol::MAITRISE_PISTES_MAX).map(|j| PisteMaitrise { nom: format!("Piste {j}"), niveau: 20 }).collect(),
                    })
                    .collect(),
            }),
            premier: Some(PremierLu {
                maj: maintenant,
                equipe: Some(EquipePremier {
                    nom: "Les Kikis".into(),
                    tag: "KIKI".into(),
                    effectif: 7,
                    du_groupe: (0..5).collect(),
                    saison: Some(SaisonPremier::default()),
                }),
            }),
        };
        let fiches: Vec<(UserId, FicheValorant)> = (0..40).map(|n| (n, pleine(n))).collect();
        let resumes = |n_m: usize, n_p: usize| -> Vec<FicheMembre> {
            fiches
                .iter()
                .map(|(id, f)| FicheMembre {
                    user_id: *id,
                    username: format!("membre-numero-{id}"),
                    fiche: f.resume(n_m, n_p),
                    bilan: Some(bilan_membre(f, maintenant)),
                })
                .collect()
        };
        let esports = vec![
            MatchEsport {
                date: maintenant,
                ligue: "VCT EMEA".into(),
                region: "EMEA".into(),
                tournoi: "Kickoff".into(),
                equipes: vec!["FNC".into(), "TH".into()],
                etat: "unstarted".into(),
                format: "BO3".into(),
            };
            20
        ];
        let activite = vec![3u16; 168];
        let msg = message_stats(resumes, esports, activite);
        let octets = serde_json::to_vec(&msg).unwrap();
        assert!(octets.len() <= STATS_MAX_BYTES, "{} octets", octets.len());
        assert!(octets.len() <= ki_protocol::MAX_LINE);
        let ServerMsg::StatsValorant { fiches: envoyees, esports, activite } = &msg else {
            panic!("pas le bon message");
        };
        assert_eq!(envoyees.len(), 40, "jamais un membre de moins");
        assert!(envoyees.iter().all(|f| f.fiche.matchs.len() <= 3 && f.fiche.historique_rr.len() <= 6), "palier (3, 6) au plus");
        assert!(envoyees.iter().all(|f| f.bilan.is_some() && f.fiche.saisons.is_empty()));
        assert!(envoyees.iter().all(|f| f.fiche.matchs.iter().all(|m| m.manches_detail.is_none() && !m.id.is_empty())));
        assert_eq!(esports.len(), 20);
        assert_eq!(activite.len(), 168);
        // Cinq fiches pleines, l'esport et l'activité : le premier palier,
        // trente matchs et trente points.
        let cinq: Vec<(UserId, FicheValorant)> = fiches.iter().take(5).cloned().collect();
        let msg = message_stats(
            |n_m, n_p| {
                cinq.iter()
                    .map(|(id, f)| FicheMembre {
                        user_id: *id,
                        username: format!("membre-numero-{id}"),
                        fiche: f.resume(n_m, n_p),
                        bilan: Some(bilan_membre(f, maintenant)),
                    })
                    .collect()
            },
            esports.clone(),
            activite.clone(),
        );
        let ServerMsg::StatsValorant { fiches: envoyees, .. } = &msg else {
            panic!("pas le bon message");
        };
        assert!(envoyees.iter().all(|f| f.fiche.matchs.len() == PALIERS_RESUME[0].0 && f.fiche.historique_rr.len() == PALIERS_RESUME[0].1));
        // Dix fiches pleines : dix matchs chacun au moins pour l'onglet
        // Matchs (une fiche pleine pèse 29 Ko à trente matchs, 11 Ko à dix).
        let dix: Vec<(UserId, FicheValorant)> = fiches.iter().take(10).cloned().collect();
        let msg = message_stats(
            |n_m, n_p| {
                dix.iter()
                    .map(|(id, f)| FicheMembre { user_id: *id, username: "x".into(), fiche: f.resume(n_m, n_p), bilan: Some(bilan_membre(f, maintenant)) })
                    .collect()
            },
            Vec::new(),
            vec![3u16; 168],
        );
        let ServerMsg::StatsValorant { fiches: envoyees, .. } = &msg else {
            panic!("pas le bon message");
        };
        assert!(envoyees.iter().all(|f| f.fiche.matchs.len() >= 10), "{}", envoyees[0].fiche.matchs.len());
        assert!(serde_json::to_vec(&msg).unwrap().len() <= STATS_MAX_BYTES);
    }

    /// Les pseudos avec espace ou accent passent dans l'URL.
    #[test]
    fn les_pseudos_s_encodent() {
        assert_eq!(enc("Jean Michel"), "Jean%20Michel");
        assert_eq!(enc("Élan"), "%C3%89lan");
        assert_eq!(enc("Redik"), "Redik");
    }

    /// Le seau laisse passer vingt requêtes d'un coup et note chacune.
    #[test]
    fn le_seau_compte_les_requetes() {
        let mut seau = Seau::new();
        for _ in 0..BUDGET_PAR_MINUTE {
            seau.prendre();
        }
        assert_eq!(seau.passees.len(), BUDGET_PAR_MINUTE);
    }

    fn ligne(
        user_id: UserId,
        agent: &str,
        kda: (u16, u16, u16),
        score: u32,
        gagne: Option<bool>,
        rr: Option<(i32, u8, u16)>,
    ) -> LigneAnnonce {
        LigneAnnonce {
            user_id,
            resume: MatchResume {
                id: "m1".into(),
                carte: "Ascent".into(),
                mode: "Compétitif".into(),
                agent: agent.into(),
                kills: kda.0,
                deaths: kda.1,
                assists: kda.2,
                score,
                manches: if gagne == Some(true) {
                    (13, 9)
                } else {
                    (9, 13)
                },
                gagne,
                ..Default::default()
            },
            rr: rr.map(|(d, t, r)| {
                (
                    d,
                    RangValorant {
                        tier: t,
                        rr: r,
                        ..Default::default()
                    },
                )
            }),
            medailles: Vec::new(),
        }
    }

    /// Les médailles d'une ligne : le MVP avec sa note, la distinction
    /// tue devant lui, les autres en minuscules, le premier record ; rien
    /// sans médaille connue.
    #[test]
    fn les_medailles_se_disent_dans_l_annonce() {
        let g = |medaille, valeur, record| MedailleGagnee { medaille, valeur, record };
        let mut l = ligne(1, "Jett", (24, 12, 6), 6000, Some(true), Some((18, 14, 57)));
        l.medailles = vec![
            g(Medaille::PremiersSangs, 4.0, false),
            g(Medaille::Distinction, 412.2, false),
            g(Medaille::Kills, 24.0, true),
            g(Medaille::Mvp, 412.2, true),
        ];
        let a = Annonce { match_id: "m1".into(), lignes: vec![l] };
        let texte = composer(&a, |_| "Jerem".into());
        assert!(
            texte.ends_with(
                "**Jerem** · Jett · **24 / 12 / 6** · +18 RR → Or 3 · 57 RR\n🏅 MVP (412 / 500), premiers sangs, éliminations · record d'acte : 24 kills"
            ),
            "{texte}"
        );
        assert_eq!(medailles_en_texte(&[]), None);
        assert_eq!(medailles_en_texte(&[g(Medaille::Inconnue, 1.0, true)]), None);
        assert_eq!(medailles_en_texte(&[g(Medaille::Distinction, 430.0, false)]).as_deref(), Some("Distinction (430 / 500)"));
    }

    /// Les médailles se rangent dans la fiche d'un membre lié, nettoyées et
    /// datées par le serveur ; pas pour un membre sans compte, pas deux fois
    /// en vingt secondes ; une relecture HenrikDev ne les efface pas ; et
    /// l'annonce du match les reprend.
    #[test]
    fn les_medailles_se_rangent_dans_la_fiche() {
        let (v, _rx, dir) = service_a_l_arret("medailles");
        let recues = Medailles {
            acte: "V26 · ACTE V".into(),
            matchs: vec![ki_protocol::MedaillesDuMatch {
                id: "8f1c0a2e-0000-4000-8000-000000000001".into(),
                debut: 1,
                medailles: vec![MedailleGagnee { medaille: Medaille::Mvp, valeur: 400.0, record: true }],
            }],
            ..Medailles::default()
        };
        assert!(!v.medailles(7, &recues), "sans compte lié, rien");
        compte(8, &v);
        v.etat.fiches.lock().unwrap().insert(8, FicheValorant::default());
        assert!(v.medailles(8, &recues));
        let gardees = v.fiche(8).and_then(|f| f.medailles).expect("rangées");
        assert!(gardees.maj > 0, "datées par le serveur");
        assert_eq!(gardees.matchs.len(), 1);
        assert!(!v.medailles(8, &recues), "pas deux fois en vingt secondes");
        // Une relecture HenrikDev n'en dit rien : elles restent.
        let relue = fusionner(v.fiche(8).unwrap(), FicheValorant::default());
        assert_eq!(relue.medailles, Some(gardees));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Décoché, ses médailles s'effacent et ne reviennent ni de son client,
    /// ni d'une lecture partie avant ; le choix tient sur le disque, même
    /// sans compte lié, et le même choix renvoyé ne coûte rien.
    #[test]
    fn le_choix_des_medailles_se_respecte() {
        let (v, _rx, dir) = service_a_l_arret("choix-medailles");
        let recues = Medailles {
            matchs: vec![MedaillesDuMatch {
                id: "8f1c0a2e-0000-4000-8000-000000000001".into(),
                debut: 1,
                medailles: vec![MedailleGagnee { medaille: Medaille::Mvp, valeur: 400.0, record: true }],
            }],
            ..Medailles::default()
        };
        compte(8, &v);
        v.etat.fiches.lock().unwrap().insert(8, FicheValorant::default());
        assert!(v.medailles(8, &recues));
        assert!(v.choix_medailles(8, false));
        assert!(!v.choix_medailles(8, false), "le même choix ne change rien");
        assert_eq!(v.fiche(8).and_then(|f| f.medailles), None, "effacées");
        // Refusées avant de lier : son client ne les range pas non plus.
        assert!(v.choix_medailles(9, false));
        compte(9, &v);
        v.etat.fiches.lock().unwrap().insert(9, FicheValorant::default());
        assert!(!v.medailles(9, &recues));
        // Une lecture partie avant le refus ne les remet pas.
        let (tx, _rx_travaux) = mpsc::channel();
        let lue = FicheValorant { medailles: Some(recues.clone()), ..FicheValorant::default() };
        let compte8 = v.etat.comptes.lock().unwrap()[&8].clone();
        apres_lecture(&v.etat, 8, &compte8, Motif::Periodique, Ok((lue, Vec::new())), &tx);
        assert_eq!(v.fiche(8).and_then(|f| f.medailles), None);
        // Le choix est sur le disque, pour le prochain démarrage.
        let relu: BTreeMap<UserId, u64> = lire(&dir.join("sans_medailles.json"));
        assert!(relu.contains_key(&8) && relu.contains_key(&9));
        // Recoché : il les veut de nouveau.
        assert!(v.choix_medailles(8, true));
        assert!(v.etat.veut_medailles(8) && !v.etat.veut_medailles(9));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Les accolades de HenrikDev (4.10) deviennent nos médailles : la
    /// ligne du membre seulement, l'acte en cours d'après sa fiche, la
    /// carrière ; un type absent se rattrape par l'uuid de Riot, une
    /// médaille inconnue tombe.
    #[test]
    fn les_accolades_deviennent_des_medailles() {
        let reponse = serde_json::json!({"status": 200, "data": {
            "account": {"name": "Redik", "tag": "KI", "puuid": "moi"},
            "matches": [
                {"match_id": "8f1c0a2e-0000-4000-8000-000000000001", "started_at": "2026-10-08T20:00:00.000Z", "players": [
                    {"puuid": "autre", "accolades": [
                        {"id": "745b27f0-4bc2-13a4-4ee7-77be323155c2", "value": 480.5, "is_act_record": true, "type": "mvp"}
                    ]},
                    {"puuid": "moi", "accolades": [
                        {"id": "6dc31cfd-41da-895f-9246-a8b63558cdb8", "value": 185.2, "is_act_record": true, "type": "damage_per_round"},
                        {"id": "bfe96c47-44d0-e473-585d-749146d2d05e", "value": 4.0, "is_act_record": false, "type": null},
                        {"id": "00000000-0000-0000-0000-000000000000", "value": 1.0, "is_act_record": false}
                    ]}
                ]},
                {"match_id": null, "started_at": null, "players": [
                    {"puuid": "moi", "accolades": [
                        {"id": "1b13755f-4d5a-2c9e-6a39-bea7e6c53e7f", "value": 30.0, "is_act_record": false, "type": "kills"}
                    ]}
                ]},
                {"match_id": "8f1c0a2e-0000-4000-8000-000000000002", "started_at": "2026-10-07T20:00:00.000Z", "players": [
                    {"puuid": "autre", "accolades": []}
                ]}
            ],
            "summary": {
                "all_time": [
                    {"id": "745b27f0-4bc2-13a4-4ee7-77be323155c2", "count": 12, "best_value": 498.2, "type": "mvp"},
                    {"id": "inconnue", "count": 3, "best_value": 1.0, "type": null}
                ],
                "seasons": [
                    {"season": {"id": "a", "short": "e11a5"}, "accolades": [
                        {"id": "745b27f0-4bc2-13a4-4ee7-77be323155c2", "count": 2, "best_value": 482.8, "type": "mvp"},
                        {"id": "1c926cba-48cb-8aeb-c68d-a1ba2d012784", "count": 4, "best_value": 31.0, "type": null}
                    ]},
                    {"season": {"id": "b", "short": "e11a4"}, "accolades": [
                        {"id": "745b27f0-4bc2-13a4-4ee7-77be323155c2", "count": 5, "best_value": 470.0, "type": "mvp"}
                    ]}
                ]
            }
        }});
        let md = medailles_de(&reponse, "e11a5", 42).expect("des médailles");
        assert_eq!(md.maj, 42);
        assert_eq!(md.acte, "V26 · ACTE V");
        assert_eq!((md.fois(Medaille::Mvp, false), md.fois(Medaille::TopFrag, false)), (2, 4));
        assert_eq!(md.fois(Medaille::Mvp, true), 12);
        assert_eq!(md.carriere.len(), 1, "l'inconnue tombe");
        assert_eq!(md.matchs.len(), 1, "ni le match sans id, ni celui où il n'est pas");
        let m = &md.matchs[0];
        assert_eq!(m.debut, iso_vers_ms("2026-10-08T20:00:00.000Z"));
        let gagnees: Vec<(Medaille, bool)> = m.medailles.iter().map(|g| (g.medaille, g.record)).collect();
        assert!(gagnees.contains(&(Medaille::Degats, true)));
        assert!(gagnees.contains(&(Medaille::PremiersSangs, false)), "par l'uuid, sans type");
        assert_eq!(gagnees.len(), 2, "le MVP d'un autre n'est pas le sien : {gagnees:?}");
        let json = serde_json::to_string(&md).unwrap();
        assert!(!json.contains("autre") && !json.contains("Redik"), "{json}");

        // Sans acte connu : le plus récent du résumé, quel que soit l'ordre.
        assert_eq!(medailles_de(&reponse, "", 42).unwrap().fois(Medaille::Mvp, false), 2);
        // Un acte où il n'a rien gagné : rien pour l'acte, la carrière reste.
        let rien = medailles_de(&reponse, "e11a6", 42).unwrap();
        assert!(rien.cet_acte.is_empty());
        assert_eq!((rien.acte.as_str(), rien.fois(Medaille::Mvp, true)), ("V26 · ACTE VI", 12));

        // Une réponse qui ne dit rien ne remplace rien ; un résumé vide, si.
        let muette = serde_json::json!({"data": {"account": {"puuid": "moi"}, "matches": [], "summary": null}});
        assert!(medailles_de(&muette, "", 1).is_none());
        assert!(medailles_de(&serde_json::json!({"errors": [{"code": 0}]}), "", 1).is_none());
        let vide = serde_json::json!({"data": {"account": {"puuid": "moi"}, "matches": [], "summary": {"all_time": [], "seasons": []}}});
        assert_eq!(medailles_de(&vide, "", 1).map(|m| m.carriere.len()), Some(0));
    }

    /// Les neuves l'emportent, les matchs qu'elles ne couvrent plus gardent
    /// les leurs ; sans neuves, celles d'avant restent.
    #[test]
    fn les_medailles_s_unissent() {
        let du_match = |n: u64, medaille: Medaille| MedaillesDuMatch {
            id: format!("8f1c0a2e-0000-4000-8000-{n:012}"),
            debut: n,
            medailles: vec![MedailleGagnee { medaille, valeur: 1.0, record: false }],
        };
        let anciennes = Medailles {
            maj: 1,
            acte: "V26 · ACTE IV".into(),
            matchs: vec![du_match(1, Medaille::Kills), du_match(2, Medaille::Aces)],
            ..Medailles::default()
        };
        let neuves = Medailles {
            maj: 2,
            acte: "V26 · ACTE V".into(),
            matchs: vec![du_match(2, Medaille::Mvp), du_match(3, Medaille::Clutchs)],
            ..Medailles::default()
        };
        let unies = unir_medailles(Some(neuves.clone()), Some(anciennes.clone())).unwrap();
        assert_eq!((unies.maj, unies.acte.as_str()), (2, "V26 · ACTE V"));
        let ids: Vec<u64> = unies.matchs.iter().map(|m| m.debut).collect();
        assert_eq!(ids, vec![3, 2, 1], "les plus récentes d'abord, sans doublon");
        assert_eq!(unies.matchs[1].medailles[0].medaille, Medaille::Mvp, "le match 2 tel que les neuves le disent");
        assert_eq!(unir_medailles(None, Some(anciennes.clone())), Some(anciennes));
        assert_eq!(unir_medailles(Some(neuves.clone()), None), Some(neuves));
        assert_eq!(unir_medailles(None, None), None);
    }

    /// Un raté met les médailles du membre au répit ; une lecture réussie
    /// l'en sort.
    #[test]
    fn un_rate_met_les_medailles_au_repit() {
        let (v, _rx, dir) = service_a_l_arret("repit-medailles");
        assert!(!v.etat.medailles_au_repit(8, 1_000));
        v.etat.medailles_ratees.lock().unwrap().insert(8, 1_000);
        assert!(v.etat.medailles_au_repit(8, 1_000 + 60_000));
        assert!(!v.etat.medailles_au_repit(8, 1_000 + MEDAILLES_REPIT.as_millis() as u64));
        assert!(!v.etat.medailles_au_repit(9, 1_000), "les autres membres n'y sont pas");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// La maîtrise d'agent-mastery : seulement ce compte, les agents à un
    /// niveau au moins, du plus haut au plus bas, et des noms nettoyés.
    #[test]
    fn la_maitrise_se_lit_et_se_trie() {
        let reponse = serde_json::json!({"status": 200, "data": {
            "account": {"puuid": "ABC-123", "name": "Redik", "tag": "6162"},
            "agents": [
                {"agent": {"id": "a1", "name": "Sova"}, "flourish": {"long_level": null, "short_level": null},
                 "tracks": [{"id": "t1", "level": 2, "name": "Initiateur"}], "customization": {}},
                {"agent": {"id": "a2", "name": "Jett\u{202e}"}, "flourish": {},
                 "tracks": [{"id": "t1", "level": 7, "name": "Duelliste"}, {"id": "t2", "level": null, "name": null}],
                 "customization": {}},
                {"agent": {"id": "a3", "name": "Omen"}, "tracks": [{"id": "t1", "level": 0}], "customization": {}},
                {"agent": {"id": "a4", "name": null}, "tracks": [{"id": "t1", "level": 2}], "customization": {}}
            ]
        }});
        let m = maitrise_de(&reponse, "abc-123", 42).expect("ce compte-là");
        assert_eq!(m.maj, 42);
        let noms: Vec<(&str, u16)> = m.agents.iter().map(|a| (a.agent.as_str(), a.niveau())).collect();
        assert_eq!(noms, vec![("Jett", 7), ("", 2), ("Sova", 2)], "Omen à zéro n'y est pas, les égalités par nom");
        assert_eq!(m.agents[0].pistes, vec![PisteMaitrise { nom: "Duelliste".into(), niveau: 7 }, PisteMaitrise::default()]);
        assert_eq!(maitrise_de(&reponse, "un-autre", 42), None, "un autre compte");
        assert_eq!(maitrise_de(&serde_json::json!({"data": {"account": {"puuid": "abc-123"}}}), "abc-123", 42), None, "sans liste");
    }

    /// L'équipe Premier : son nom, son effectif, les membres du groupe qui y
    /// jouent (et aucun puuid), sa saison si elle y est inscrite.
    #[test]
    fn l_equipe_premier_se_lit() {
        let reponse = serde_json::json!({"status": 200, "data": {
            "id": "t", "name": "Les Kikis", "tag": "KIKI", "created_at": "2026-01-01T00:00:00Z", "customization": {},
            "member": [
                {"puuid": "P1", "role": {"id": 1, "name": "owner"}, "joined_at": "x"},
                {"puuid": "p2", "role": {"id": 2, "name": "member"}, "joined_at": "x"},
                {"puuid": "inconnu", "role": {"id": 2, "name": "member"}, "joined_at": "x"}
            ],
            "current_season": {"id": "s", "name": "V26", "enrolled": true, "crest": "c",
                "promotion_applied": false, "has_earned_promotion_for_next_season": true, "has_earned_prestige": false,
                "placement": {"points": 375, "conference": "EU_CENTRAL_EAST", "division": 12, "is_provisional": false},
                "stats": {"wins": 5, "matches": 7, "losses": 2, "rounds": {"won": 80, "lost": 60}}},
            "seasons": []
        }});
        let lies = vec![(1, "p1".to_string()), (2, "P2".to_string()), (3, "p3".to_string())];
        let lu = premier_de(&reponse, "p1", &lies, 42).expect("son équipe");
        assert_eq!(lu.maj, 42);
        let e = lu.equipe.expect("une équipe");
        assert_eq!((e.nom.as_str(), e.tag.as_str(), e.effectif), ("Les Kikis", "KIKI", 3));
        assert_eq!(e.du_groupe, vec![1, 2], "les membres liés qui y jouent, par leur UserId");
        let s = e.saison.expect("inscrite");
        assert_eq!((s.victoires, s.defaites, s.points, s.division), (5, 2, 375, 12));
        assert_eq!(s.conference, "EU_CENTRAL_EAST");
        assert!(s.promotion && !s.prestige && !s.provisoire);
        assert!(!serde_json::to_string(&e.du_groupe).unwrap().contains('p'));
        // L'équipe d'un autre n'est pas la sienne.
        assert_eq!(premier_de(&reponse, "p3", &lies, 42), None);
        // Pas inscrite cette saison : pas de saison.
        let mut sans = reponse.clone();
        sans["data"]["current_season"]["enrolled"] = serde_json::json!(false);
        assert_eq!(premier_de(&sans, "p1", &lies, 42).unwrap().equipe.unwrap().saison, None);
    }

    /// Maîtrise et Premier se relisent quand on ne les a pas, ou à douze
    /// heures ; la fusion garde celles d'avant quand la relecture ne les a
    /// pas ; une relecture identique ne fait pas une fiche neuve ; un raté
    /// met au répit.
    #[test]
    fn maitrise_et_premier_vieillissent_et_se_gardent() {
        let heure = 3_600_000u64;
        let maintenant = 100 * heure;
        let avec = |maj: u64| FicheValorant {
            maitrise: Some(MaitriseAgents { maj, agents: vec![MaitriseAgent { agent: "Jett".into(), pistes: vec![PisteMaitrise { nom: String::new(), niveau: 3 }] }] }),
            premier: Some(PremierLu { maj, equipe: None }),
            ..Default::default()
        };
        assert_eq!(supplements_a_relire(None, maintenant), (true, true));
        assert_eq!(supplements_a_relire(Some(&FicheValorant::default()), maintenant), (true, true));
        assert_eq!(supplements_a_relire(Some(&avec(maintenant - heure)), maintenant), (false, false));
        assert_eq!(supplements_a_relire(Some(&avec(maintenant - 13 * heure)), maintenant), (true, true));

        let fusion = fusionner(avec(1), FicheValorant::default());
        assert_eq!(fusion.maitrise, avec(1).maitrise, "une relecture sans maîtrise garde l'ancienne");
        assert_eq!(fusion.premier, avec(1).premier);
        assert!(meme_fiche(&avec(1), &avec(2)), "relire la même chose n'est pas du neuf");

        let (v, _rx, dir) = service_a_l_arret("repit-supplements");
        assert!(!v.etat.supplements_au_repit(8, 1_000));
        v.etat.supplements_rates.lock().unwrap().insert(8, 1_000);
        assert!(v.etat.supplements_au_repit(8, 1_000 + 60_000));
        assert!(!v.etat.supplements_au_repit(8, 1_000 + SUPPLEMENTS_REPIT.as_millis() as u64));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Les noms d'acte s'écrivent comme le client les écrit d'après le
    /// catalogue, épisodes devenus saisons compris ; l'acte en cours vient
    /// de la fiche.
    #[test]
    fn les_actes_se_nomment_comme_dans_le_client() {
        assert_eq!(acte_en_clair("e9a2"), "E9 · ACTE II");
        assert_eq!(acte_en_clair("e10a6"), "V25 · ACTE VI");
        assert_eq!(acte_en_clair("e11a5"), "V26 · ACTE V");
        assert_eq!(acte_en_clair("V26A5"), "V26 · ACTE V");
        assert_eq!(acte_en_clair("e9a7"), "E9 · ACTE 7");
        for douteux in ["", "e9", "x1a1", "ea2", "e9a", "e9a2b"] {
            assert_eq!(acte_en_clair(douteux), "", "{douteux}");
        }
        assert!(ordre_d_acte("v26a1") > ordre_d_acte("e10a6"));
        assert!(ordre_d_acte("e11a2") > ordre_d_acte("e11a1"));
        assert_eq!(ordre_d_acte("v26a1"), ordre_d_acte("e11a1"));

        let mut f = FicheValorant::default();
        assert_eq!(acte_courant(&f), "");
        f.historique_rr.push(PointRR { date: 5, saison: "e11a4".into(), ..PointRR::default() });
        assert_eq!(acte_courant(&f), "e11a4", "sans match, le dernier point");
        f.matchs.push(MatchResume { date: 1, saison: "e11a3".into(), ..MatchResume::default() });
        f.matchs.push(MatchResume { date: 9, saison: "e11a5".into(), ..MatchResume::default() });
        f.matchs.push(MatchResume { date: 10, ..MatchResume::default() });
        assert_eq!(acte_courant(&f), "e11a5", "le match le plus récent qui dit son acte");
    }

    /// Les médailles se relisent quand il y a de quoi : jamais lues, un
    /// match nouveau, une lecture vieillie, ou faite trop tôt après la fin
    /// du dernier match — une fois la marge passée, pas avant.
    #[test]
    fn les_medailles_se_relisent_a_bon_escient() {
        let heure = 3_600_000u64;
        let fin_du_match = 100 * heure;
        let un_match = MatchResume { id: "m1".into(), date: fin_du_match - 2_400_000, duree_s: 2_400, ..MatchResume::default() };
        let fiche = |maj: Option<u64>| FicheValorant {
            matchs: vec![un_match.clone()],
            medailles: maj.map(|maj| Medailles { maj, ..Medailles::default() }),
            ..FicheValorant::default()
        };
        let neuve = fiche(None);
        let marge = MEDAILLES_MARGE.as_millis() as u64;
        let apres = fin_du_match + marge + 60_000;
        assert!(medailles_a_relire(None, &neuve, apres), "jamais lues");
        assert!(medailles_a_relire(Some(&fiche(None)), &neuve, apres), "pas de médailles");
        assert!(!medailles_a_relire(Some(&fiche(Some(apres))), &neuve, apres + heure), "fraîches, rien de neuf");
        let mut avec_nouveau = neuve.clone();
        avec_nouveau.matchs.push(MatchResume { id: "m2".into(), date: 1, ..MatchResume::default() });
        assert!(medailles_a_relire(Some(&fiche(Some(apres))), &avec_nouveau, apres + heure), "un match nouveau");
        assert!(medailles_a_relire(Some(&fiche(Some(apres))), &neuve, apres + 13 * heure), "vieillies");
        let tot = fiche(Some(fin_du_match + 120_000));
        assert!(!medailles_a_relire(Some(&tot), &neuve, fin_du_match + 300_000), "dans la marge : on attend");
        assert!(medailles_a_relire(Some(&tot), &neuve, fin_du_match + marge), "la marge passée : une relecture");
    }

    /// L'annonce d'une victoire à deux : le résultat en tête, le meilleur
    /// score d'abord, les RR en classé.
    #[test]
    fn une_annonce_se_compose() {
        let a = Annonce {
            match_id: "m1".into(),
            lignes: vec![
                ligne(2, "Sage", (12, 14, 9), 3000, Some(true), Some((16, 15, 12))),
                ligne(1, "Jett", (24, 12, 6), 6000, Some(true), Some((18, 14, 57))),
            ],
        };
        let texte = composer(&a, |id| {
            if id == 1 {
                "Jerem".into()
            } else {
                "Redik".into()
            }
        });
        assert_eq!(
            texte,
            "### 🏆 Victoire 13-9 · Ascent · Compétitif\n\
             | Joueur | Agent | K / D / A | RR | Rang |\n\
             |---|---|---:|---:|---|\n\
             | Jerem | Jett | 24 / 12 / 6 | +18 | Or 3 · 57 RR |\n\
             | Redik | Sage | 12 / 14 / 9 | +16 | Platine 1 · 12 RR |"
        );
        // Le tableau se lit comme un tableau, deux lignes.
        let blocs = ki_protocol::markup::decouper(&texte, &[], None);
        assert!(matches!(&blocs[1], ki_protocol::markup::Bloc::Tableau(t) if t.lignes.len() == 2), "{blocs:?}");
        // Des deux côtés : chaque ligne dit son issue.
        let b = Annonce {
            match_id: "m1".into(),
            lignes: vec![
                ligne(1, "Jett", (24, 12, 6), 6000, Some(true), None),
                ligne(2, "Sage", (12, 14, 9), 3000, Some(false), None),
            ],
        };
        let texte = composer(&b, |id| format!("j{id}"));
        assert!(texte.starts_with("### ⚔️ Ascent · Compétitif — le groupe des deux côtés"), "{texte}");
        assert!(texte.contains("| Joueur | Issue | Agent | K / D / A |\n"), "{texte}");
        assert!(texte.contains("| j1 | victoire 13-9 | Jett | 24 / 12 / 6 |"), "{texte}");
        assert!(texte.contains("| j2 | défaite 9-13 | Sage | 12 / 14 / 9 |"), "{texte}");
    }

    /// Un pseudo ou un agent qui contient des marques ne casse ni la ligne
    /// ni le tableau ; un `_` seul reste tel quel.
    #[test]
    fn les_noms_ne_cassent_pas_la_mise_en_forme() {
        assert_eq!(echapper_marques("*Kev*"), "\\*Kev\\*");
        assert_eq!(echapper_marques("Redik_"), "Redik_");
        assert_eq!(echapper_marques("a__b|c"), "a\\__b\\|c");
        assert_eq!(echapper_marques("x~y~~z"), "x~y\\~~z");
        let a = Annonce {
            match_id: "m1".into(),
            lignes: vec![
                ligne(1, "Jett", (24, 12, 6), 6000, Some(true), None),
                ligne(2, "Sage", (12, 14, 9), 3000, Some(true), None),
            ],
        };
        let texte = composer(&a, |id| if id == 1 { "a|b".into() } else { "*c*".into() });
        let blocs = ki_protocol::markup::decouper(&texte, &[], None);
        let ki_protocol::markup::Bloc::Tableau(t) = &blocs[1] else { panic!("{texte}") };
        assert_eq!(t.entetes.len(), 3, "{texte}");
        assert!(t.lignes.iter().all(|l| l.len() == 3), "{texte}");
    }

    /// Un match connu ne s'annonce pas deux fois ; un mode d'arcade ou un
    /// vieux match est noté sans être annoncé ; un coéquipier du groupe est
    /// relu et attendu, et l'annonce part quand il est là.
    #[test]
    fn le_fil_annonce_une_fois_et_attend_les_coequipiers() {
        let fil = Fil::default();
        let (tx, rx) = mpsc::channel();
        let recent = maintenant_ms() - 600_000;
        let m = |id: &str, mode: &str, date: u64| MatchResume {
            id: id.into(),
            mode: mode.into(),
            date,
            carte: "Bind".into(),
            manches: (13, 5),
            gagne: Some(true),
            ..Default::default()
        };
        let fiche = FicheValorant {
            matchs: vec![
                m("neuf", "Compétitif", recent),
                m("dm", "Combat à mort", recent),
                m("vieux", "Compétitif", recent - 7 * 3_600_000),
            ],
            historique_rr: vec![PointRR {
                match_id: "neuf".into(),
                delta: 21,
                tier: 12,
                rr: 40,
                ..Default::default()
            }],
            ..Default::default()
        };
        let co = vec![("neuf".to_string(), vec![(2u64, m("neuf", "Compétitif", recent))])];
        assert_eq!(fil.nouveaux(1, &fiche, &co, &tx), 3);
        // Le coéquipier 2 a été relu, et l'annonce l'attend.
        assert!(matches!(
            rx.try_recv(),
            Ok(Travail::Rafraichir {
                user_id: 2,
                motif: Motif::CoMembre
            })
        ));
        assert!(rx.try_recv().is_err(), "un seul travail pour le coéquipier");
        assert!(fil.pretes().is_empty(), "l'annonce attend le coéquipier");
        // Le coéquipier vient d'être relu — juste avant que HenrikDev
        // indexe le match : sa fiche est fraîche, et pourtant le fil le
        // relit, sinon l'annonce sortirait sans sa ligne. Seul le
        // périodique se laisse arrêter par la fraîcheur.
        let maintenant = maintenant_ms();
        assert!(!relecture_inutile(Motif::CoMembre, Some(maintenant), maintenant));
        assert!(!relecture_inutile(Motif::Relance { essai: 0, max: 3 }, Some(maintenant), maintenant));
        assert!(relecture_inutile(Motif::Periodique, Some(maintenant), maintenant));
        assert!(!relecture_inutile(Motif::Periodique, Some(maintenant - 61_000), maintenant));
        assert!(!relecture_inutile(Motif::Periodique, None, maintenant));
        // Rien de neuf à la seconde lecture.
        assert_eq!(fil.nouveaux(1, &fiche, &co, &tx), 0);
        // Le coéquipier arrive : l'annonce est prête, à deux lignes, avec
        // les RR du premier.
        let fiche2 = FicheValorant {
            matchs: vec![m("neuf", "Compétitif", recent)],
            ..Default::default()
        };
        assert_eq!(fil.nouveaux(2, &fiche2, &[], &tx), 1);
        let pretes = fil.pretes();
        assert_eq!(pretes.len(), 1);
        assert_eq!(pretes[0].lignes.len(), 2);
        assert_eq!(pretes[0].lignes[0].rr.as_ref().map(|(d, _)| *d), Some(21));
        assert!(fil.pretes().is_empty());
    }

    /// Le 15/11, cinq membres liés en classée, trois dans l'annonce : les
    /// deux autres attendaient une relecture que HenrikDev servait sans le
    /// match (ou refusait d'un 429). Le match d'un seul membre donne
    /// maintenant les lignes de tout le groupe ; un retardataire y prend
    /// ses RR tant que l'annonce attend, et ne la redit pas seul ensuite.
    #[test]
    fn l_annonce_compte_tout_le_groupe() {
        let fil = Fil::default();
        let (tx, rx) = mpsc::channel();
        let recent = maintenant_ms() - 600_000;
        let m = |id: &str, mode: &str, agent: &str| MatchResume {
            id: id.into(),
            mode: mode.into(),
            date: recent,
            carte: "Lotus".into(),
            agent: agent.into(),
            manches: (13, 9),
            gagne: Some(true),
            ..Default::default()
        };
        let rr = |id: &str, delta: i32| PointRR {
            match_id: id.into(),
            delta,
            tier: 14,
            rr: 50,
            ..Default::default()
        };
        let fiche = |uid: u64, id: &str, mode: &str, delta: Option<i32>| FicheValorant {
            matchs: vec![m(id, mode, &format!("agent{uid}"))],
            historique_rr: delta.map(|d| rr(id, d)).into_iter().collect(),
            ..Default::default()
        };
        let co = |id: &str, mode: &str, uids: &[u64]| {
            vec![(id.to_string(), uids.iter().map(|&u| (u, m(id, mode, &format!("agent{u}")))).collect::<Vec<_>>())]
        };

        // Le premier lu voit les quatre autres dans le match.
        assert_eq!(fil.nouveaux(1, &fiche(1, "lotus", "Compétitif", Some(18)), &co("lotus", "Compétitif", &[2, 3, 4, 5]), &tx), 1);
        let relus: Vec<u64> = rx
            .try_iter()
            .filter_map(|t| match t {
                Travail::Rafraichir { user_id, motif: Motif::CoMembre } => Some(user_id),
                _ => None,
            })
            .collect();
        assert_eq!(relus, vec![2, 3, 4, 5], "les coéquipiers sont relus pour leurs RR");
        assert!(fil.pretes().is_empty(), "en compétitif, l'annonce attend leurs RR");
        // Le 2 arrive à temps : sa ligne prend ses RR, et sa relance a trouvé.
        assert_eq!(fil.nouveaux(2, &fiche(2, "lotus", "Compétitif", Some(-14)), &[], &tx), 1);
        // Les autres non : l'attente passe, l'annonce part à cinq.
        fil.en_attente.lock().unwrap().get_mut("lotus").unwrap().depuis =
            Instant::now().checked_sub(ANNONCE_ATTENTE).unwrap();
        let pretes = fil.pretes();
        assert_eq!(pretes.len(), 1);
        let mut lignes: Vec<(u64, &str, Option<i32>)> = pretes[0]
            .lignes
            .iter()
            .map(|l| (l.user_id, l.resume.agent.as_str(), l.rr.as_ref().map(|(d, _)| *d)))
            .collect();
        lignes.sort();
        assert_eq!(
            lignes,
            vec![
                (1, "agent1", Some(18)),
                (2, "agent2", Some(-14)),
                (3, "agent3", None),
                (4, "agent4", None),
                (5, "agent5", None),
            ]
        );
        let texte = composer(&pretes[0], |id| format!("membre{id}"));
        assert!((1..=5).all(|id| texte.contains(&format!("membre{id}"))), "{texte}");
        // Le 3 relu après coup : rien à redire, mais sa relance a trouvé.
        assert_eq!(fil.nouveaux(3, &fiche(3, "lotus", "Compétitif", Some(20)), &[], &tx), 1);
        assert!(fil.pretes().is_empty(), "pas de seconde annonce pour le même match");
        // Relu encore : plus rien de neuf.
        assert_eq!(fil.nouveaux(3, &fiche(3, "lotus", "Compétitif", Some(20)), &[], &tx), 0);

        // Hors compétitif, rien à attendre : l'annonce part avec tout le monde.
        assert_eq!(fil.nouveaux(4, &fiche(4, "rapide", "Partie rapide", None), &co("rapide", "Partie rapide", &[5]), &tx), 1);
        let pretes = fil.pretes();
        assert_eq!(pretes.len(), 1);
        assert_eq!(pretes[0].lignes.len(), 2);

        // Un coéquipier qui connaissait déjà le match n'y entre pas deux
        // fois : le 6, lié après coup, voit le 1 qui l'avait annoncé.
        assert_eq!(fil.nouveaux(1, &fiche(1, "split", "Non classé", None), &[], &tx), 1);
        assert_eq!(fil.pretes().len(), 1);
        assert_eq!(fil.nouveaux(6, &fiche(6, "split", "Non classé", None), &co("split", "Non classé", &[1]), &tx), 1);
        let pretes = fil.pretes();
        assert_eq!(pretes.len(), 1);
        assert_eq!(pretes[0].lignes.iter().map(|l| l.user_id).collect::<Vec<_>>(), vec![6]);
    }

    /// Le calendrier ne garde que l'à-venir et l'en-cours, dans l'ordre,
    /// avec les codes d'équipe et le format.
    #[test]
    fn le_calendrier_esport_se_reduit() {
        let maintenant = 1_800_000_000_000u64;
        let v = serde_json::json!({ "data": [
            { "date": "2027-01-20T18:00:00.000Z", "state": "completed", "league": {"name": "VCT EMEA"}, "match": {"teams": [{"code": "FNC"}, {"code": "TH"}]} },
            { "date": "2027-01-21T18:00:00.000Z", "state": "unstarted", "league": {"name": "VCT EMEA", "region": "EMEA"},
              "tournament": {"name": "Kickoff"}, "match": {"game_type": {"type": "bestOf", "count": 3}, "teams": [{"code": "FNC", "name": "Fnatic"}, {"code": "", "name": "Team Heretics"}]} },
            { "date": "2027-01-21T15:00:00.000Z", "state": "inProgress", "league": {"name": "VCT Pacific"}, "match": {"game_type": {"type": "playAll", "count": 2}, "teams": [{"code": "PRX"}, {"code": "DRX"}]} }
        ]});
        let c = calendrier_esport(&v, maintenant);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].equipes, vec!["PRX", "DRX"]);
        assert_eq!(c[0].format, "2 cartes");
        assert_eq!(c[1].equipes, vec!["FNC", "Team Heretics"]);
        assert_eq!(
            (
                c[1].format.as_str(),
                c[1].region.as_str(),
                c[1].tournoi.as_str()
            ),
            ("BO3", "EMEA", "Kickoff")
        );
    }

    /// Sans clé, le service reste ouvert en lecture et ferme les liaisons.
    #[test]
    fn sans_cle_rien_ne_casse() {
        let dir = std::env::temp_dir().join(format!("ki-valorant-{}", std::process::id()));
        std::env::remove_var("KI_HENRIK_KEY");
        let v = Valorant::open(dir.to_str().unwrap());
        assert!(v.lier(1, "Redik".into(), "6162".into()).is_err());
        assert!(v.riot_id(1).is_none() && v.rang(1).is_none() && v.fiche(1).is_none());
        assert!(!v.delier(1));
        assert!(v.a_rafraichir(&[1, 2], Duration::from_secs(1)).is_empty());
        assert!(v.resultats().is_empty());
        v.fin_de_partie(1, &partie("competitive", false), Duration::from_secs(1800));
        v.reprise_de_partie(1);
        v.rafraichir(1);
        assert!(v.tick().is_empty());
        v.rafraichir_esports();
        assert!(v.esports().is_empty());
        assert!(v.compteurs_texte().contains("clé HenrikDev absente"));
        assert!(v.journal_texte().contains("aucune requête"));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn partie(file: &str, custom: bool) -> ki_protocol::JeuStatut {
        ki_protocol::JeuStatut {
            etat: ki_protocol::JeuEtat::EnJeu,
            file: file.into(),
            custom,
            ..Default::default()
        }
    }

    /// Un service avec une clé (bidon) mais dont le fil ne tourne pas :
    /// les travaux s'entassent dans `rx`, où le test les lit — sans
    /// jamais toucher HenrikDev.
    fn service_a_l_arret(nom: &str) -> (Valorant, Receiver<Travail>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("ki-valorant-{nom}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (tx, rx) = mpsc::channel();
        let etat = Arc::new(Etat {
            dossier: dir.clone(),
            comptes: Mutex::new(BTreeMap::new()),
            fiches: Mutex::new(BTreeMap::new()),
            fil: Fil::default(),
            dernier_recap: Mutex::new(0),
            compteurs: Arc::default(),
            esports: Mutex::new((0, Vec::new())),
            esports_en_cours: std::sync::atomic::AtomicBool::new(false),
            sans_medailles: Mutex::default(),
            medailles_ratees: Mutex::default(),
            supplements_rates: Mutex::default(),
            journal: Mutex::default(),
        });
        let v = Valorant {
            etat,
            travaux: Some(tx),
            resultats: Mutex::new(mpsc::channel().1),
            medailles_recues: Mutex::default(),
        };
        (v, rx, dir)
    }

    fn compte(user_id: UserId, v: &Valorant) {
        v.etat.comptes.lock().unwrap().insert(
            user_id,
            CompteRiot {
                nom: format!("m{user_id}"),
                tag: "KI".into(),
                puuid: format!("puuid-{user_id}"),
                region: "eu".into(),
                plateforme: "pc".into(),
                depuis: 0,
            },
        );
    }

    fn travaux_en_file(rx: &Receiver<Travail>) -> Vec<(UserId, Motif)> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|t| match t {
                Travail::Rafraichir { user_id, motif } => Some((user_id, motif)),
                _ => None,
            })
            .collect()
    }

    /// Le périodique, le co-membre et la relance visent le même membre :
    /// un seul travail part, et c'est le motif le plus informatif que le
    /// fil lit en le prenant. Une relance programmée vaut une file : le
    /// périodique n'y ajoute rien.
    #[test]
    fn la_file_ne_double_pas_un_membre_deja_en_attente() {
        let (v, rx, _dir) = service_a_l_arret("file");
        compte(1, &v);
        compte(2, &v);
        let travaux = v.travaux.as_ref().unwrap();
        v.rafraichir(1);
        v.rafraichir(1);
        assert!(!v.etat.fil.pousser(1, Motif::CoMembre, travaux));
        assert!(!v.etat.fil.pousser(1, Motif::Relance { essai: 0, max: 3 }, travaux));
        // Un seul travail, et la file porte la relance.
        assert_eq!(travaux_en_file(&rx), vec![(1, Motif::Periodique)]);
        assert_eq!(
            v.etat.fil.prendre(1, Motif::Periodique),
            Motif::Relance { essai: 0, max: 3 }
        );
        // Sorti de la file, il y revient — le motif d'origine quand rien n'a
        // été fusionné.
        v.rafraichir(1);
        assert_eq!(travaux_en_file(&rx), vec![(1, Motif::Periodique)]);
        assert_eq!(v.etat.fil.prendre(1, Motif::Periodique), Motif::Periodique);
        // Une relance programmée : ni le périodique ni un co-membre ne
        // passent, la relance viendra ; elle-même passe quand elle est due.
        v.fin_de_partie(2, &partie("competitive", false), Duration::from_secs(1800));
        v.rafraichir(2);
        assert!(!v.etat.fil.pousser(2, Motif::CoMembre, travaux));
        assert!(travaux_en_file(&rx).is_empty());
        v.etat.fil.relances.lock().unwrap().get_mut(&2).unwrap().quand = Instant::now();
        assert!(v.tick().is_empty());
        assert_eq!(travaux_en_file(&rx), vec![(2, Motif::Relance { essai: 0, max: 3 })]);
        assert!(v.etat.fil.relances.lock().unwrap().is_empty());
        assert!(v.compteurs_texte().contains("en file : 1, relances programmées : 0"));
    }

    /// Le membre revient en partie avant que la relance ait tiré : c'était
    /// un hoquet du client Riot, la relance tombe. Une relance qui a déjà
    /// tiré reste.
    #[test]
    fn une_reprise_de_partie_annule_la_relance() {
        let (v, rx, _dir) = service_a_l_arret("reprise");
        compte(1, &v);
        v.fin_de_partie(1, &partie("competitive", false), Duration::from_secs(1800));
        assert_eq!(v.etat.fil.relances.lock().unwrap().len(), 1);
        v.reprise_de_partie(1);
        assert!(v.etat.fil.relances.lock().unwrap().is_empty());
        assert!(v.tick().is_empty());
        assert!(travaux_en_file(&rx).is_empty(), "zéro requête pour un hoquet");
        // Déjà tirée une fois : la suivante reste programmée.
        v.etat.fil.relances.lock().unwrap().insert(
            1,
            Relance {
                quand: Instant::now() + RELANCE_DELAI,
                essai: 1,
                max: 3,
            },
        );
        v.reprise_de_partie(1);
        assert_eq!(v.etat.fil.relances.lock().unwrap().len(), 1);
    }

    fn menu() -> ki_protocol::JeuStatut {
        ki_protocol::JeuStatut {
            etat: ki_protocol::JeuEtat::Menus,
            ..Default::default()
        }
    }

    /// Une classée de quarante minutes, un hoquet du client Riot à la
    /// trente-huitième : la partie se mesure depuis l'entrée d'origine,
    /// pas depuis le retour du hoquet, et sa vraie fin vaut trois
    /// relances. Une session qui reprend en pleine partie ne sait pas
    /// depuis quand : sa fin est réputée assez longue.
    #[test]
    fn un_hoquet_ou_une_reconnexion_ne_raccourcit_pas_la_partie() {
        let t0 = Instant::now();
        let min = |n: u64| Duration::from_secs(n * 60);
        let classee = partie("competitive", false);
        // Du menu à la partie : l'heure d'entrée se pose, la relance du
        // match d'avant tombe.
        let t = transition_de_jeu(Some(menu()), &Some(classee.clone()), None, t0);
        assert_eq!(
            t,
            TransitionJeu {
                fin: None,
                reprise: true,
                en_jeu_depuis: Some(t0)
            }
        );
        // Le hoquet : présence perdue à 38 min — une fin, mesurée à 38
        // min, mais l'heure d'entrée reste.
        let t = transition_de_jeu(Some(classee.clone()), &None, Some(t0), t0 + min(38));
        assert_eq!(t.fin, Some((classee.clone(), min(38))));
        assert!(!t.reprise);
        assert_eq!(t.en_jeu_depuis, Some(t0));
        // Retour cinq secondes plus tard : une reprise, l'heure d'origine
        // toujours.
        let t = transition_de_jeu(None, &Some(classee.clone()), Some(t0), t0 + min(38) + Duration::from_secs(5));
        assert_eq!(
            t,
            TransitionJeu {
                fin: None,
                reprise: true,
                en_jeu_depuis: Some(t0)
            }
        );
        // La vraie fin, au menu, deux minutes plus tard : quarante minutes,
        // trois relances ; le menu efface l'heure d'entrée.
        let t = transition_de_jeu(Some(classee.clone()), &Some(menu()), Some(t0), t0 + min(40));
        let (ancien, duree) = t.fin.clone().expect("une fin de partie");
        assert_eq!((duree, t.en_jeu_depuis), (min(40), None));
        assert_eq!(relances_pour(&ancien, duree), 3);
        // Et le service enchaîne ces trois transitions comme il faut : une
        // relance après le hoquet, annulée au retour, puis la vraie.
        let (v, _rx, _dir) = service_a_l_arret("hoquet");
        compte(1, &v);
        v.fin_de_partie(1, &classee, min(38));
        assert_eq!(v.etat.fil.relances.lock().unwrap().len(), 1);
        v.reprise_de_partie(1);
        assert!(v.etat.fil.relances.lock().unwrap().is_empty());
        v.fin_de_partie(1, &ancien, duree);
        assert_eq!(v.etat.fil.relances.lock().unwrap().get(&1).map(|r| r.max), Some(3));
        // Une session neuve qui trouve son membre en partie : ni entrée ni
        // reprise — la relance du match d'avant, s'il y en a une, reste.
        let t = transition_de_jeu(None, &Some(classee.clone()), None, t0);
        assert_eq!(t, TransitionJeu::default());
        // Sa fin deux minutes plus tard est réputée assez longue.
        let t = transition_de_jeu(Some(classee.clone()), &Some(menu()), None, t0 + min(2));
        let (ancien, duree) = t.fin.expect("une fin de partie");
        assert_eq!(duree, Duration::MAX);
        assert_eq!(relances_pour(&ancien, duree), 3);
        // Un menu observé après une présence perdue clôt la partie ; un
        // score qui bouge en partie ne touche à rien.
        let t = transition_de_jeu(None, &Some(menu()), Some(t0), t0);
        assert_eq!(t, TransitionJeu::default());
        let mut score = classee.clone();
        score.score_allie = 5;
        let t = transition_de_jeu(Some(classee.clone()), &Some(score), Some(t0), t0 + min(10));
        assert_eq!(
            t,
            TransitionJeu {
                fin: None,
                reprise: false,
                en_jeu_depuis: Some(t0)
            }
        );
        // Une partie vraiment courte, elle, reste sans relance.
        let t = transition_de_jeu(Some(classee.clone()), &Some(menu()), Some(t0), t0 + min(2));
        let (ancien, duree) = t.fin.expect("une fin de partie");
        assert_eq!(relances_pour(&ancien, duree), 0);
    }

    /// Trois relances pour une file qui s'annonce (console comprise), une
    /// pour un combat à mort, aucune en personnalisée ou sous trois
    /// minutes.
    #[test]
    fn la_relance_depend_de_la_file() {
        let longue = Duration::from_secs(40 * 60);
        assert_eq!(relances_pour(&partie("competitive", false), longue), 3);
        assert_eq!(relances_pour(&partie("console_unrated", false), longue), 3);
        assert_eq!(relances_pour(&partie("swiftplay", false), Duration::from_secs(181)), 3);
        assert_eq!(relances_pour(&partie("premier", false), longue), 3);
        assert_eq!(relances_pour(&partie("deathmatch", false), longue), 1);
        assert_eq!(relances_pour(&partie("hurm", false), longue), 1);
        assert_eq!(relances_pour(&partie("", false), longue), 1);
        assert_eq!(relances_pour(&partie("", true), longue), 0);
        assert_eq!(relances_pour(&partie("competitive", false), Duration::from_secs(179)), 0);
        assert_eq!(relances_pour(&partie("competitive", false), Duration::ZERO), 0);
        // Et le service en tient compte : un combat à mort ne se relit
        // qu'une fois, un hoquet pas du tout.
        let (v, _rx, _dir) = service_a_l_arret("relance");
        compte(1, &v);
        compte(2, &v);
        v.fin_de_partie(1, &partie("deathmatch", false), longue);
        v.fin_de_partie(2, &partie("competitive", false), Duration::from_secs(10));
        let relances = v.etat.fil.relances.lock().unwrap();
        assert_eq!(relances.get(&1).map(|r| r.max), Some(1));
        assert!(!relances.contains_key(&2));
    }

    /// Un 429 gèle le seau — le temps que `Retry-After` demande, sous
    /// plafond, trente secondes sans en-tête — et se compte avec son
    /// heure. Et un rafraîchissement qui échoue ne reprogramme rien.
    #[test]
    fn un_429_gele_le_seau_et_n_engendre_pas_de_relance() {
        let mut seau = Seau::new();
        assert!(seau.gele().is_none());
        seau.geler(Duration::from_secs(12));
        let gel = seau.gele().expect("gelé");
        assert!(gel > Duration::from_secs(10) && gel <= Duration::from_secs(12));
        // Un gel plus court ne raccourcit pas ; un gel démesuré est plafonné.
        seau.geler(Duration::from_secs(1));
        assert!(seau.gele().unwrap() > Duration::from_secs(10));
        seau.geler(Duration::from_secs(3600));
        assert!(seau.gele().unwrap() <= GEL_MAX);
        assert_eq!(lire_retry_after(Some("7")), Some(Duration::from_secs(7)));
        assert_eq!(lire_retry_after(Some(" 30 ")), Some(Duration::from_secs(30)));
        assert_eq!(lire_retry_after(None), None);
        assert_eq!(lire_retry_after(Some("n'importe quoi")), None);
        // Une date passée : plus rien à attendre, mais l'en-tête se lit.
        assert_eq!(
            lire_retry_after(Some("Wed, 21 Oct 2015 07:28:00 GMT")),
            Some(Duration::ZERO)
        );
        let dans_une_heure = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc2822();
        assert!(lire_retry_after(Some(&dans_une_heure)).unwrap() > Duration::from_secs(3500));
        // Le compteur note le 429 et son heure.
        let c = Compteurs::default();
        let ms = maintenant_ms();
        c.noter(Requete {
            ms,
            motif: Motif::Relance { essai: 0, max: 3 },
            point: PointApi::Matches,
            code: 429,
            duree_ms: 40,
        });
        assert_eq!(c.refus_429.load(Ordering::Relaxed), 1);
        assert_eq!(c.dernier_429_ms.load(Ordering::Relaxed), ms);
        assert_eq!(c.erreurs.load(Ordering::Relaxed), 0);
        // Le fil, lui, ne reprogramme pas de relance sur un échec : la
        // première relance revient en 429, rien n'est reprogrammé, l'échec
        // est noté (le membre sort du périodique), rien à relayer.
        let (v, rx, dir) = service_a_l_arret("gel");
        compte(1, &v);
        let travaux = v.travaux.as_ref().unwrap();
        let c1 = v.etat.comptes.lock().unwrap()[&1].clone();
        let relance = Motif::Relance { essai: 0, max: 3 };
        assert!(apres_lecture(&v.etat, 1, &c1, relance, Err(Erreur::Limite), travaux).is_none());
        assert!(v.etat.fil.relances.lock().unwrap().is_empty(), "pas de relance sur un 429");
        assert!(v.etat.fil.derniere_tentative.lock().unwrap().contains_key(&1));
        assert!(v.a_rafraichir(&[1], Duration::from_secs(0)).is_empty());
        assert!(v.etat.fiches.lock().unwrap().is_empty(), "pas de fiche datée à vide");
        // Un succès sans match nouveau, lui, reprogramme la relance
        // suivante, oublie l'échec, écrit la fiche et la relaie.
        let fiche = FicheValorant {
            riot_id: c1.riot_id(),
            maj: ms,
            ..Default::default()
        };
        let r = apres_lecture(&v.etat, 1, &c1, relance, Ok((fiche.clone(), Vec::new())), travaux);
        assert!(matches!(r, Some(Resultat::Fiche { user_id: 1, neuf: true })), "une première fiche est du neuf");
        assert_eq!(
            v.etat.fil.relances.lock().unwrap().get(&1).map(|r| (r.essai, r.max)),
            Some((1, 3))
        );
        assert!(!v.etat.fil.derniere_tentative.lock().unwrap().contains_key(&1));
        assert_eq!(v.etat.fiches.lock().unwrap().get(&1).map(|f| f.maj), Some(ms));
        // Relue plus tard sans rien de nouveau : la fiche se date, mais
        // personne n'est prévenu. Un rang qui bouge, si.
        let relue = FicheValorant { maj: ms + 60_000, ..fiche.clone() };
        let r = apres_lecture(&v.etat, 1, &c1, Motif::Periodique, Ok((relue, Vec::new())), travaux);
        assert!(matches!(r, Some(Resultat::Fiche { user_id: 1, neuf: false })), "rien de neuf : pas d'avis");
        assert_eq!(v.etat.fiches.lock().unwrap().get(&1).map(|f| f.maj), Some(ms + 60_000));
        let promu = FicheValorant { maj: ms + 120_000, rang: RangValorant { tier: 21, rr: 12, ..Default::default() }, ..fiche };
        let r = apres_lecture(&v.etat, 1, &c1, Motif::Periodique, Ok((promu, Vec::new())), travaux);
        assert!(matches!(r, Some(Resultat::Fiche { user_id: 1, neuf: true })), "un rang qui bouge : avis");
        // La dernière relance sans rien de neuf n'en reprogramme pas.
        v.etat.fil.relances.lock().unwrap().clear();
        let fiche = FicheValorant {
            riot_id: c1.riot_id(),
            ..Default::default()
        };
        let dernier = Motif::Relance { essai: 2, max: 3 };
        assert!(apres_lecture(&v.etat, 1, &c1, dernier, Ok((fiche, Vec::new())), travaux).is_some());
        assert!(v.etat.fil.relances.lock().unwrap().is_empty());
        assert!(travaux_en_file(&rx).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Un membre sans fiche que HenrikDev refuse n'est pas redemandé
    /// chaque minute : l'échec est noté, trente minutes de silence, puis
    /// on réessaie ; la déliaison efface tout.
    #[test]
    fn un_echec_sans_fiche_n_est_pas_retente_avant_trente_minutes() {
        let (v, _rx, _dir) = service_a_l_arret("echec");
        compte(1, &v);
        compte(2, &v);
        // Sans fiche ni échec : à relire.
        assert_eq!(v.a_rafraichir(&[1, 2], Duration::from_secs(1800)), vec![1, 2]);
        // Le périodique de 1 échoue, sans fiche : l'échec se note quand
        // même, et 1 sort du périodique.
        let travaux = v.travaux.as_ref().unwrap();
        let c1 = v.etat.comptes.lock().unwrap()[&1].clone();
        let echec = Err(Erreur::Autre("HTTP 500".into()));
        assert!(apres_lecture(&v.etat, 1, &c1, Motif::Periodique, echec, travaux).is_none());
        assert!(v.etat.fiches.lock().unwrap().get(&1).is_none(), "toujours sans fiche");
        assert_eq!(v.a_rafraichir(&[1, 2], Duration::from_secs(1800)), vec![2]);
        // Dix minutes plus tard, toujours pas ; trente et une, oui.
        let maintenant = maintenant_ms();
        {
            let mut t = v.etat.fil.derniere_tentative.lock().unwrap();
            t.insert(1, maintenant.saturating_sub(10 * 60_000));
            t.insert(2, maintenant.saturating_sub(31 * 60_000));
        }
        assert_eq!(v.a_rafraichir(&[1, 2], Duration::from_secs(1800)), vec![2]);
        // Hors ligne : jamais.
        assert!(v.a_rafraichir(&[], Duration::from_secs(1800)).is_empty());
        assert!(v.delier(1));
        assert!(!v.etat.fil.derniere_tentative.lock().unwrap().contains_key(&1));
        let _ = std::fs::remove_dir_all(_dir);
    }

    /// Le journal des parties : la même partie revue remplace sa ligne, les
    /// vieilles et le trop-plein partent ; le fichier s'écrit sans Riot ID
    /// ni puuid, et s'efface ; rien pour une partie trop courte, d'un autre
    /// jeu ou de durée inconnue.
    #[test]
    fn le_journal_des_parties_se_tient() {
        let jour = 24 * 3600 * 1000;
        let l = |debut| LignePartie {
            debut,
            duree_s: 1800,
            file: "competitive".into(),
            carte: "Ascent".into(),
            score: [13, 9],
            party: 2,
            compte: "principal".into(),
        };
        let maintenant = 500 * jour;
        let j = journal_avec(vec![l(maintenant - 10 * jour)], l(maintenant - 3_600_000), maintenant);
        assert_eq!(j.len(), 2);
        let j = journal_avec(j, LignePartie { score: [13, 11], ..l(maintenant - 3_600_000 + 2_000) }, maintenant);
        assert_eq!(j.len(), 2, "revue après un hoquet : remplacée");
        assert_eq!(j[1].score, [13, 11]);
        let j = journal_avec(vec![l(maintenant - 401 * jour), l(maintenant - 399 * jour)], l(maintenant), maintenant);
        assert_eq!(j.iter().map(|x| x.debut).collect::<Vec<_>>(), vec![maintenant - 399 * jour, maintenant]);
        let plein: Vec<_> = (0..JOURNAL_LIGNES as u64).map(|i| l(maintenant - jour + i * 10_000)).collect();
        let j = journal_avec(plein, l(maintenant), maintenant);
        assert_eq!(j.len(), JOURNAL_LIGNES);
        assert_eq!(j.last().map(|x| x.debut), Some(maintenant));
        assert_eq!(nom_du_compte(None), "inconnu");
        assert_eq!(nom_du_compte(Some(&CompteJoue::Second { riot_id: Some("Smurf#EUW".into()) })), "second");

        let (v, _rx, dir) = service_a_l_arret("journal");
        let classee = partie("competitive", false);
        v.noter_partie(1, &classee, Duration::from_secs(1800), Some(&CompteJoue::Principal));
        v.noter_partie(1, &classee, Duration::from_secs(30), None);
        v.noter_partie(1, &ki_protocol::JeuStatut::autre_jeu("Rocket League"), Duration::from_secs(1800), None);
        v.noter_partie(1, &classee, Duration::MAX, None);
        let chemin = dir.join("parties").join("1.jsonl");
        let texte = std::fs::read_to_string(&chemin).unwrap();
        assert_eq!(texte.lines().count(), 1, "{texte}");
        let lue: LignePartie = serde_json::from_str(texte.lines().next().unwrap()).unwrap();
        assert_eq!((lue.duree_s, lue.compte.as_str(), lue.file.as_str()), (1800, "principal", "competitive"));
        assert!(!texte.contains("puuid") && !texte.contains('#'), "ni puuid ni Riot ID : {texte}");
        // Relu pour lui seul, jour par jour ; rien pour un autre membre.
        let jours = v.mon_journal(1, 0);
        assert_eq!(jours.len(), 1);
        assert_eq!((jours[0].parties, jours[0].secondes, jours[0].file.as_str()), (1, 1800, "competitive"));
        assert!(v.mon_journal(2, 0).is_empty());
        v.effacer_journal(1);
        assert!(!chemin.exists());
        assert!(v.mon_journal(1, 0).is_empty(), "effacé, plus rien à relire");
        v.effacer_journal(1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Le journal jour par jour : coupé à l'heure du membre, une entrée par
    /// file et par compte, les durées additionnées ; et la réponse tient
    /// dans une ligne, les jours les plus anciens partant d'abord.
    #[test]
    fn le_journal_se_resume_jour_par_jour() {
        let heure = 3_600_000u64;
        let jour = 24 * heure;
        let l = |debut: u64, file: &str, compte: &str| LignePartie {
            debut,
            duree_s: 1_500,
            file: file.into(),
            carte: String::new(),
            score: [13, 7],
            party: 1,
            compte: compte.into(),
        };
        // Le jour 100 à 23 h UTC, puis le 101 à 2 h et à 3 h UTC.
        let lignes = vec![
            l(100 * jour + 23 * heure, "competitive", "principal"),
            l(101 * jour + 2 * heure, "competitive", "principal"),
            l(101 * jour + 3 * heure, "swiftplay", "autre"),
        ];
        let resume = |decalage| jours_de_jeu(&lignes, decalage).into_iter().map(|j| (j.jour, j.file, j.parties, j.secondes)).collect::<Vec<_>>();
        assert_eq!(
            resume(0),
            [(100, "competitive".to_string(), 1, 1_500), (101, "competitive".to_string(), 1, 1_500), (101, "swiftplay".to_string(), 1, 1_500)]
        );
        // À Paris l'été, coupé à 6 h : tout est la soirée du jour 100.
        assert_eq!(
            resume(120 - 360),
            [(100, "competitive".to_string(), 2, 3_000), (100, "swiftplay".to_string(), 1, 1_500)]
        );
        assert_eq!(resume(i32::MAX), resume(24 * 60), "un décalage fou est ramené à un jour");

        let beaucoup: Vec<JourDeJeu> = (0..20_000)
            .map(|i| JourDeJeu { jour: i, file: "skirmishascension2v2".into(), compte: "inconnu".into(), parties: 3, secondes: 4_000 })
            .collect();
        let ServerMsg::MonJournal { jours } = message_journal(beaucoup) else { panic!() };
        assert!(serde_json::to_vec(&ServerMsg::MonJournal { jours: jours.clone() }).unwrap().len() <= STATS_MAX_BYTES);
        assert_eq!(jours.last().map(|j| j.jour), Some(19_999), "le plus récent reste");
        let ServerMsg::MonJournal { jours } = message_journal(Vec::new()) else { panic!() };
        assert!(jours.is_empty());
    }

    /// Le numéro envoyé par le client se vérifie contre ses comptes liés :
    /// un numéro qu'il n'a pas, ou rien de lié, c'est un autre compte. Ses
    /// comptes ne partent qu'à lui, avec leur puuid ; une partie sur un
    /// autre compte ne se relit pas.
    #[test]
    fn le_compte_joue_se_verifie() {
        let (v, _rx, dir) = service_a_l_arret("compte-joue");
        assert_eq!(v.compte_joue(1, CompteLocal::Inconnu), None);
        assert_eq!(v.compte_joue(1, CompteLocal::Lie { n: 0 }), Some(CompteJoue::Autre), "rien de lié");
        assert!(v.mes_comptes(1).is_empty());
        compte(1, &v);
        assert_eq!(v.compte_joue(1, CompteLocal::Lie { n: 0 }), Some(CompteJoue::Principal));
        assert_eq!(v.compte_joue(1, CompteLocal::Lie { n: 3 }), Some(CompteJoue::Autre), "un numéro qu'il n'a pas");
        assert_eq!(v.compte_joue(1, CompteLocal::Autre), Some(CompteJoue::Autre));
        let mes = v.mes_comptes(1);
        assert_eq!(mes.len(), 1);
        assert_eq!((mes[0].n, mes[0].puuid.as_str(), mes[0].riot_id.as_str()), (0, "puuid-1", "m1#KI"));
        assert!(mes[0].principal && mes[0].visible);
        assert!(compte_a_relire(None), "client d'avant : comme avant");
        assert!(compte_a_relire(Some(&CompteJoue::Principal)));
        assert!(!compte_a_relire(Some(&CompteJoue::Autre)));
        assert!(!compte_a_relire(Some(&CompteJoue::Inconnu)));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Par puuid, la fin du chemin désigne le compte quel que soit son
    /// Riot ID ; une réponse qui dit un autre compte se voit, une réponse
    /// muette ne l'est pas ; le Riot ID lu n'est gardé que plausible.
    #[test]
    fn le_compte_se_reconnait_a_son_puuid() {
        let c = CompteRiot {
            nom: "drion".into(),
            tag: "EUW".into(),
            puuid: "ab-12".into(),
            region: "eu".into(),
            plateforme: "pc".into(),
            depuis: 0,
        };
        assert_eq!(c.par_puuid(), "eu/pc/ab-12");
        let dit = |puuid: &str, nom: &str, tag: &str| {
            serde_json::json!({"data": {"account": {"puuid": puuid, "name": nom, "tag": tag}}})
        };
        assert!(!autre_compte(&dit("AB-12", "x", "y"), "ab-12"), "la casse ne compte pas");
        assert!(autre_compte(&dit("zz-99", "x", "y"), "ab-12"));
        assert!(!autre_compte(&serde_json::json!({"data": {}}), "ab-12"), "muette : pas suspecte");
        assert!(!autre_compte(&Value::Null, "ab-12"));
        assert_eq!(riot_id_lu(&dit("ab-12", " Nouveau ", "TAG")), Some(("Nouveau".into(), "TAG".into())));
        assert_eq!(riot_id_lu(&dit("ab-12", "", "TAG")), None);
        assert_eq!(riot_id_lu(&dit("ab-12", "a#b", "TAG")), None);
        assert_eq!(riot_id_lu(&dit("ab-12", "nom\u{7}", "TAG")), None);
        assert_eq!(riot_id_lu(&dit("ab-12", &"x".repeat(33), "TAG")), None);
        assert_eq!(riot_id_lu(&serde_json::json!({"data": {"account": {"name": "n"}}})), None);
    }

    /// La sonde des appels par puuid, contre le vrai HenrikDev — ignorée
    /// d'office : `KI_HENRIK_KEY=… KI_SONDE_RIOT='Pseudo#TAG' cargo test -p
    /// ki-server sonde_par_puuid -- --ignored --nocapture`. Résout le compte
    /// par son nom (la liaison), relit tout par son puuid (rang,
    /// historique, matchs, médailles, archives) et vérifie que chaque
    /// réponse parle du même compte. Une quinzaine de requêtes.
    #[test]
    #[ignore]
    fn sonde_par_puuid() {
        let cle = std::env::var("KI_HENRIK_KEY").expect("KI_HENRIK_KEY");
        let riot = std::env::var("KI_SONDE_RIOT").expect("KI_SONDE_RIOT='Pseudo#TAG'");
        let (nom, tag) = riot.rsplit_once('#').expect("Pseudo#TAG");
        let mut api = Api {
            agent: ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build(),
            cle,
            seau: Seau::new(),
            compteurs: Arc::default(),
            motif: Motif::Liaison,
        };
        let lu = |r: Result<Value, Erreur>| r.unwrap_or_else(|e| panic!("{}", e.message()));
        let d = lu(api.get(&format!("/valorant/v2/account/{}/{}", enc(nom), enc(tag))))["data"].clone();
        let compte = CompteRiot {
            nom: nom.into(),
            tag: tag.into(),
            puuid: d["puuid"].as_str().expect("puuid").into(),
            region: d["region"].as_str().unwrap_or("eu").into(),
            plateforme: "pc".into(),
            depuis: 0,
        };
        // Le puuid ne s'affiche pas : c'est l'identifiant durable du compte.
        println!("compte : {riot} trouvé, région {}", compte.region);
        let (fiche, _) = construire(&mut api, &compte, None, &[]).unwrap_or_else(|e| panic!("{}", e.message()));
        println!("fiche : {} · {} · {} matchs · {} points", fiche.riot_id, resume_rang(&fiche.rang), fiche.matchs.len(), fiche.historique_rr.len());
        assert!(fiche.riot_id.eq_ignore_ascii_case(&riot), "le rang dit le même Riot ID");
        assert!(!fiche.matchs.is_empty(), "les matchs retrouvent la ligne du compte par son puuid");
        let accolades = lu(api.get(&format!("/valorant/v1/by-puuid/accolades/{}", compte.par_puuid())));
        assert!(!autre_compte(&accolades, &compte.puuid), "médailles du même compte");
        let archive = rattraper(&mut api, &compte);
        println!("archives : {} matchs · {} points", archive.matchs.len(), archive.historique_rr.len());
    }

    /// Un renommage chez Riot : la lecture rend le nouveau Riot ID, le lien
    /// suit et s'écrit ; un autre puuid, un Riot ID incomplet ou le même
    /// ne changent rien.
    #[test]
    fn un_compte_renomme_est_suivi() {
        let (v, _rx, dir) = service_a_l_arret("renomme");
        compte(1, &v);
        let c1 = v.etat.comptes.lock().unwrap()[&1].clone();
        let (tx, _rx_travaux) = mpsc::channel();
        let lue = FicheValorant { riot_id: "Nouveau#EUW".into(), ..FicheValorant::default() };
        assert!(apres_lecture(&v.etat, 1, &c1, Motif::Periodique, Ok((lue, Vec::new())), &tx).is_some());
        assert_eq!(v.riot_id(1).as_deref(), Some("Nouveau#EUW"));
        let relu: BTreeMap<UserId, CompteRiot> = lire(&dir.join("comptes.json"));
        assert_eq!(relu[&1].riot_id(), "Nouveau#EUW", "écrit sur le disque");
        assert_eq!(relu[&1].puuid, c1.puuid, "le puuid ne bouge pas");
        assert!(!v.etat.renommer(1, "puuid-autre", "Pirate#EUW"));
        assert!(!v.etat.renommer(1, &c1.puuid, "sans-tag"));
        assert!(!v.etat.renommer(1, &c1.puuid, "#EUW"));
        assert!(!v.etat.renommer(1, &c1.puuid, "Nouveau#EUW"), "le même : rien à écrire");
        assert!(!v.etat.renommer(2, &c1.puuid, "Inconnu#EUW"), "pas de compte, pas de lien");
        assert_eq!(v.riot_id(1).as_deref(), Some("Nouveau#EUW"));
        // Une lecture qui ne dit pas de Riot ID (fiche d'avant) ne touche à rien.
        let muette = FicheValorant::default();
        assert!(apres_lecture(&v.etat, 1, &c1, Motif::Periodique, Ok((muette, Vec::new())), &tx).is_some());
        assert_eq!(v.riot_id(1).as_deref(), Some("Nouveau#EUW"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Chaque requête se compte par motif et par point d'API, les
    /// dernières restent en anneau, et le pic par minute se lit.
    #[test]
    fn le_motif_se_compte() {
        assert_eq!(PointApi::de("/valorant/v3/mmr/eu/pc/a/b"), PointApi::Mmr);
        assert_eq!(PointApi::de("/valorant/v2/mmr-history/eu/pc/a/b"), PointApi::History);
        assert_eq!(PointApi::de("/valorant/v4/matches/eu/pc/a/b?size=5"), PointApi::Matches);
        assert_eq!(PointApi::de("/valorant/v2/account/a/b"), PointApi::Account);
        assert_eq!(PointApi::de("/valorant/v1/stored-matches/eu/a/b"), PointApi::Stored);
        assert_eq!(PointApi::de("/valorant/v2/stored-mmr-history/eu/pc/a/b"), PointApi::Stored);
        assert_eq!(PointApi::de("/valorant/v1/esports/schedule"), PointApi::Esports);
        assert_eq!(PointApi::de("/valorant/v1/accolades/eu/pc/a/b"), PointApi::Medailles);
        assert_eq!(PointApi::de("/valorant/v2/esports/vlr/events/1/matches"), PointApi::Esports);
        assert_eq!(PointApi::de("/valorant/v2/esports/vlr/events?type=upcoming"), PointApi::Esports);
        // Un membre au nom piégé ne déplace pas le compteur : c'est le
        // segment qui compte, pas ce qu'on trouve sur le chemin.
        assert_eq!(PointApi::de("/valorant/v4/matches/eu/pc/mmr/KI?size=5"), PointApi::Matches);
        assert_eq!(PointApi::de("/valorant/v2/mmr-history/eu/pc/stored-x/KI"), PointApi::History);
        assert_eq!(PointApi::de("/valorant/v3/mmr/eu/pc/esports/account"), PointApi::Mmr);
        assert_eq!(PointApi::de("/valorant/v9/inconnu/eu"), PointApi::Autre);
        assert_eq!(PointApi::de(""), PointApi::Autre);
        // Par puuid, le point est le segment d'après `by-puuid`.
        assert_eq!(PointApi::de("/valorant/v3/by-puuid/mmr/eu/pc/p"), PointApi::Mmr);
        assert_eq!(PointApi::de("/valorant/v2/by-puuid/mmr-history/eu/pc/p"), PointApi::History);
        assert_eq!(PointApi::de("/valorant/v4/by-puuid/matches/eu/pc/p?size=5"), PointApi::Matches);
        assert_eq!(PointApi::de("/valorant/v1/by-puuid/accolades/eu/pc/p"), PointApi::Medailles);
        assert_eq!(PointApi::de("/valorant/v1/by-puuid/stored-matches/eu/p?size=60"), PointApi::Stored);
        assert_eq!(PointApi::de("/valorant/v2/by-puuid/stored-mmr-history/eu/pc/p?size=100"), PointApi::Stored);
        assert_eq!(PointApi::de("/valorant/v2/by-puuid/account/p"), PointApi::Account);
        assert_eq!(PointApi::de("/valorant/v3/by-puuid"), PointApi::Autre);
        assert_eq!(PointApi::de("/valorant/v1/by-puuid/agent-mastery/eu/pc/p"), PointApi::Maitrise);
        assert_eq!(PointApi::de("/valorant/v2/premier/players/eu/p"), PointApi::Premier);
        assert_eq!(PointApi::Maitrise.nom(), "agent-mastery");
        let c = Compteurs::default();
        let ms = maintenant_ms();
        let req = |motif, point, code, ms| Requete { ms, motif, point, code, duree_ms: 10 };
        for _ in 0..3 {
            c.noter(req(Motif::Periodique, PointApi::Mmr, 200, ms));
        }
        c.noter(req(Motif::Relance { essai: 1, max: 3 }, PointApi::Matches, 200, ms + 60_000));
        c.noter(req(Motif::CoMembre, PointApi::History, 500, ms + 60_000));
        c.noter(req(Motif::Liaison, PointApi::Account, 404, ms + 60_000));
        c.noter(req(Motif::Esports, PointApi::Esports, 0, ms + 60_000));
        assert_eq!(c.requetes.load(Ordering::Relaxed), 7);
        let motifs: Vec<u64> = c.par_motif.iter().map(|n| n.load(Ordering::Relaxed)).collect();
        assert_eq!(motifs, vec![3, 1, 1, 1, 1]);
        let points: Vec<u64> = c.par_point.iter().map(|n| n.load(Ordering::Relaxed)).collect();
        assert_eq!(points, vec![3, 1, 1, 1, 0, 1, 0, 0, 0, 0]);
        // Le 404 n'est pas une erreur ; le 500 et le réseau muet le sont.
        assert_eq!(c.erreurs.load(Ordering::Relaxed), 2);
        assert_eq!(c.pic(ms + 60_000), 4);
        // Une heure plus tard, le pic est retombé.
        assert_eq!(c.pic(ms + 61 * 60_000 + 60_000), 0);
        // L'anneau garde les soixante dernières.
        for i in 0..70u64 {
            c.noter(req(Motif::Periodique, PointApi::Mmr, 200, ms + 120_000 + i));
        }
        let journal = c.journal.lock().unwrap();
        assert_eq!(journal.len(), JOURNAL_REQUETES);
        assert_eq!(journal.back().map(|r| r.ms), Some(ms + 120_000 + 69));
        drop(journal);
        assert_eq!(Motif::Relance { essai: 1, max: 3 }.nom(), "relance 2/3");
        assert_eq!(Motif::CoMembre.nom(), "co-membre");
        let (v, _rx, _dir) = service_a_l_arret("motif");
        v.etat.compteurs.noter(req(Motif::Liaison, PointApi::Account, 200, ms));
        let texte = v.compteurs_texte();
        assert!(texte.contains("liaison 1"), "{texte}");
        assert!(texte.contains("points d'API : account 1"), "{texte}");
        let journal = v.journal_texte();
        assert!(journal.contains("liaison · account · 200 · 10 ms"), "{journal}");
    }
}
