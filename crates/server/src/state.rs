//! État partagé du serveur : utilisateurs connectés, salons, registre voix.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ki_protocol::{ChannelId, ChannelInfo, Member, ServerMsg, UserId};
use rand::RngExt;
use tokio::sync::mpsc::error::TrySendError;

use crate::accounts::Accounts;
use crate::history::History;
use crate::meta::ServerMeta;
use crate::throttle::Throttle;

/// Profondeur de la file d'envoi d'un client.
///
/// Dimensionnée sur le pire cas **légitime** connu, avec de la marge : trente
/// personnes qui se reconnectent d'un coup après un redémarrage produisent, en
/// comptant les entrées en vocal et les photos qui suivent, de l'ordre de cent
/// cinquante messages chez chacun. On garde de quoi encaisser plusieurs fois
/// cela — un client au lien étroit vide sa file lentement, et une grosse photo
/// en tête retient les petits messages derrière elle — tout en restant **fini**.
pub const OUTBOX_CAP: usize = 512;

/// Une ligne de contrôle prête à partir sur le fil : JSON, saut de ligne
/// compris.
///
/// Partagée par compteur de références, elle est sérialisée **une fois** puis
/// distribuée telle quelle. La file portait des `ServerMsg`, que chaque tâche
/// d'écriture sérialisait pour son propre compte : diffuser un roster à trente
/// personnes, c'était trente copies profondes de la liste **et** trente
/// sérialisations du même contenu.
pub type Line = std::sync::Arc<[u8]>;

/// Sérialise un message en ligne prête à écrire.
///
/// `None` = la ligne dépasse ce que le client acceptera de lire. Ce garde-fou
/// vivait dans chaque tâche d'écriture ; il est ici, une fois, au seul endroit
/// où la ligne existe. Au-delà de `MAX_LINE` le lecteur d'en face ferme la
/// connexion : une réponse trop grosse déconnecterait donc son destinataire.
///
/// `>=` et non `>` : le saut de ligne ajouté ensuite compte pour le lecteur
/// d'en face, qui mesure son tampon **avant** de le retirer. Un JSON de très
/// exactement `MAX_LINE` partirait donc à `MAX_LINE + 1` octets.
pub fn encode(msg: &ServerMsg) -> Option<Line> {
    let json = match serde_json::to_string(msg) {
        Ok(json) => json,
        Err(e) => {
            tracing::error!("sérialisation d'un message de contrôle impossible : {e}");
            return None;
        }
    };
    if json.len() >= ki_protocol::MAX_LINE {
        tracing::error!(
            "message de contrôle trop long ({} octets), ignoré",
            json.len()
        );
        return None;
    }
    let mut bytes = json.into_bytes();
    bytes.push(b'\n');
    Some(bytes.into())
}

/// File d'envoi vers un client, bornée.
///
/// Elle était non bornée. Comme `write_all` respecte le contrôle de flux de
/// QUIC, un client qui cessait de lire son flux faisait grandir sa file sans
/// aucune limite : quelques requêtes d'historique suffisaient alors à faire
/// passer le serveur en gigaoctets, depuis un simple compte authentifié.
/// Déposer ne bloque jamais ; si la file est pleine, c'est que le client ne
/// suit plus, et sa connexion est fermée plutôt que de faire payer sa lenteur
/// à la mémoire de tout le monde.
#[derive(Clone)]
pub struct Outbox {
    tx: tokio::sync::mpsc::Sender<Line>,
    conn: quinn::Connection,
    /// Vrai dès que la saturation a été constatée. Une session est diffusée en
    /// boucle : sans ce drapeau, chaque message suivant reprenait le journal et
    /// refermait une connexion déjà fermée — le tout sous le verrou des
    /// connectés, qui est sur le chemin de tout.
    closing: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Octets déposés et pas encore écrits sur le flux : la tâche d'écriture
    /// les rend au fur et à mesure (voir [`Outbox::ecrit`]).
    octets: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

/// Octets en attente tolérés dans une file d'envoi.
///
/// La file était bornée en **lignes** seulement : 512 lignes pouvant chacune
/// peser 160 Kio, un client qui ne lisait plus retenait jusqu'à 80 Mio chez
/// le serveur avant d'être coupé. Seize mégaoctets, c'est la liste des
/// membres, l'historique d'un salon et une fournée de photos, plusieurs fois.
pub const OUTBOX_OCTETS_MAX: usize = 16 * 1024 * 1024;

impl Outbox {
    pub fn new(tx: tokio::sync::mpsc::Sender<Line>, conn: quinn::Connection) -> Self {
        Self {
            tx,
            conn,
            closing: Default::default(),
            octets: Default::default(),
        }
    }

    /// Le compteur des octets en attente, pour la tâche d'écriture, qui les
    /// rend à mesure qu'elle les verse sur le flux. Le compteur seul, et pas
    /// une copie de la file : une copie gardée par la tâche d'écriture
    /// tiendrait la file ouverte pour toujours.
    pub fn compteur_octets(&self) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        self.octets.clone()
    }

    /// Le client ne suit plus : la connexion est fermée, une seule fois.
    fn saturee(&self) {
        use std::sync::atomic::Ordering;
        if !self.closing.swap(true, Ordering::Relaxed) {
            tracing::warn!("file d'envoi saturée : le client ne suit plus, connexion fermée");
            self.conn.close(0u32.into(), b"file saturee");
        }
    }

    /// Dépose un message, en le sérialisant pour ce seul destinataire.
    ///
    /// `Err` = le client ne le recevra pas (message impossible à sérialiser,
    /// file saturée, ou session finie). La plupart des appelants s'en
    /// désintéressent, la déconnexion étant alors engagée ; ceux qui portent
    /// une information que l'on ne peut pas réémettre — un motif d'expulsion —
    /// le consignent.
    pub fn send(&self, msg: ServerMsg) -> Result<(), ()> {
        match encode(&msg) {
            Some(line) => self.send_line(&line),
            None => Err(()),
        }
    }

    /// Dépose une ligne déjà sérialisée. C'est par là que passent les
    /// diffusions : une sérialisation, N dépôts, et le contenu n'est partagé
    /// que par un compteur de références.
    pub fn send_line(&self, line: &Line) -> Result<(), ()> {
        use std::sync::atomic::Ordering;
        let n = line.len();
        if self.octets.fetch_add(n, Ordering::Relaxed) + n > OUTBOX_OCTETS_MAX {
            self.octets.fetch_sub(n, Ordering::Relaxed);
            self.saturee();
            return Err(());
        }
        match self.tx.try_send(line.clone()) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.octets.fetch_sub(n, Ordering::Relaxed);
                self.saturee();
                Err(())
            }
            Err(TrySendError::Closed(_)) => {
                self.octets.fetch_sub(n, Ordering::Relaxed);
                Err(())
            }
        }
    }
}

/// Ce que le routage de la voix a besoin de savoir d'un connecté.
///
/// Générique sur la connexion pour une seule raison : pouvoir éprouver la
/// règle sans monter un vrai lien QUIC. Ce n'est pas un détour gratuit — la
/// règle porte les sanctions vocales, et c'est le genre d'invariant qu'on
/// veut voir tenir dans un test plutôt que de le croire sur parole.
pub struct Voix<C> {
    pub id: UserId,
    pub channel: Option<ChannelId>,
    pub force_muted: bool,
    pub force_deafened: bool,
    /// Le jeton du lien qui porte la voix du compte.
    pub jeton: u64,
    pub conn: C,
}

/// Construit les deux tables du relais : où va la voix de chacun, et qui
/// occupe chaque salon.
///
/// # Les sanctions vocales vivent ici, et nulle part ailleurs
///
/// Le relais lit ces tables une fois par datagramme, soit cinquante fois par
/// seconde et par émetteur. Y ajouter « et au fait, celui-ci est-il coupé ? »
/// aurait demandé de reprendre la table des connectés sur ce chemin : un
/// verrou de plus par paquet, sur le seul endroit du serveur où la latence
/// s'entend.
///
/// Alors on ne teste rien à l'exécution. Quelqu'un dont le micro est coupé
/// n'a **pas d'entrée** dans `channel_of` : ses paquets ne trouvent aucun
/// salon où aller. Quelqu'un de sourd n'apparaît dans **aucune** liste de
/// `peers` : on ne lui envoie rien. La sanction ne coûte pas une instruction,
/// et aucun client modifié ne la contourne — elle s'applique du côté qui
/// relaie, pas du côté qui parle.
fn router<C>(monde: Vec<Voix<C>>) -> Routes<C> {
    let mut routes = Routes::default();
    for v in monde {
        // Le routage de la voix suit le salon **vocal**, pas le salon lu.
        let Some(channel) = v.channel else { continue };
        routes.jeton_of.insert(v.id, v.jeton);
        if !v.force_muted {
            routes.channel_of.insert(v.id, channel);
        }
        if !v.force_deafened {
            routes
                .peers
                .entry(channel)
                .or_default()
                .push((v.id, v.conn));
        }
    }
    routes
}

/// Une connexion d'un compte : un compte peut être ouvert à la fois sur un PC
/// et sur un téléphone, une connexion par appareil.
///
/// Ce qui appartient à la **connexion** vit ici (sa file d'envoi, son lien
/// QUIC, son jeton, le salon qu'elle lit) ; ce qui appartient au **compte**
/// (rôles, vocal, sanctions, budgets anti-spam) reste dans `ConnectedUser`.
pub struct Lien {
    pub appareil: ki_protocol::Appareil,
    /// La version du protocole que parle ce client (`Auth::protocole`) :
    /// ce qu'un client plus ancien ne lirait pas lui part sous une forme
    /// qu'il connaît.
    pub protocole: u32,
    /// La version de l'appli (`Auth::version`), bornée ; vide pour un
    /// client d'avant 0.2.1.
    pub version: String,
    /// Jeton de session : identifie la connexion, et authentifie les envois
    /// HTTP de fichiers.
    pub jeton: u64,
    /// Canal vers la tâche d'écriture du flux de contrôle de cette connexion.
    pub tx: Outbox,
    /// La connexion QUIC elle-même (datagrammes voix, flux vidéo).
    pub conn: quinn::Connection,
    /// Salon textuel ouvert sur cet appareil : ce qu'on y lit en ce moment.
    pub channel: Option<ChannelId>,
    /// La page VALORANT se montre sur cet appareil
    /// (`ClientMsg::SuivreValorant`) : il veut savoir quand des fiches
    /// changent. Un client d'avant ne le demande jamais, et ne reçoit rien.
    pub suit_valorant: bool,
}

/// Les avis « des fiches VALORANT ont changé », regroupés : une partie à
/// cinq fait relire cinq fiches en une minute, et chaque avis fait
/// redemander la page du groupe à ceux qui la montrent. Un changement se
/// note ; l'avis part au plus une fois par [`AvisValorant::ECART`], et
/// porte tout ce qui s'est noté entre-temps.
pub struct AvisValorant {
    a_dire: bool,
    dernier: Option<Instant>,
    /// Ceux à qui un avis est dû mais qui étaient en partie : il leur part
    /// quand ils reviennent aux menus.
    retenus: std::collections::BTreeSet<UserId>,
}

impl AvisValorant {
    /// Le temps entre deux avis.
    pub const ECART: std::time::Duration = std::time::Duration::from_secs(10);

    pub const fn new() -> Self {
        Self { a_dire: false, dernier: None, retenus: std::collections::BTreeSet::new() }
    }

    /// Une fiche a changé : à dire au prochain avis.
    pub fn noter(&mut self) {
        self.a_dire = true;
    }

    /// Vrai s'il y a quelque chose à dire et que le dernier avis est assez
    /// loin : l'avis part, et le compte repart de zéro.
    pub fn a_dire(&mut self, maintenant: Instant) -> bool {
        let assez_loin = self.dernier.is_none_or(|d| maintenant.duration_since(d) >= Self::ECART);
        if self.a_dire && assez_loin {
            self.a_dire = false;
            self.dernier = Some(maintenant);
            true
        } else {
            false
        }
    }

    /// Faut-il prévenir ce membre maintenant ? `neuf` : un avis part à cette
    /// tournée. `suit` : une de ses connexions montre la page VALORANT.
    /// `en_partie` : il est en sélection des agents ou en partie — alors
    /// l'avis l'attend. Prévenu, sa page redemande d'un coup les stats du
    /// groupe, la soirée, les parties du mois et les fiches ouvertes
    /// (quelques centaines de Ko) : une rafale sur sa ligne qui fait sauter
    /// le ping de son jeu, au moment même où la partie suivante démarre.
    pub fn pour(&mut self, neuf: bool, id: UserId, suit: bool, en_partie: bool) -> bool {
        if !(neuf || self.retenus.contains(&id)) {
            return false;
        }
        if !suit {
            self.retenus.remove(&id);
            return false;
        }
        if en_partie {
            self.retenus.insert(id);
            return false;
        }
        self.retenus.remove(&id);
        true
    }

    /// Un avis attend-il la fin d'une partie ?
    pub fn a_retenu(&self) -> bool {
        !self.retenus.is_empty()
    }
}

impl Default for AvisValorant {
    fn default() -> Self {
        Self::new()
    }
}

impl Lien {
    pub fn mobile(&self) -> bool {
        self.appareil == ki_protocol::Appareil::Mobile
    }
}

pub struct ConnectedUser {
    pub username: String,
    /// Ses connexions, une par appareil, jamais vide tant qu'il est connecté.
    pub liens: Vec<Lien>,
    /// Salon vocal occupé. Distinct du salon lu : on lit un salon sans
    /// forcément y parler, et l'inverse. Un compte n'a **qu'une** voix, quel
    /// que soit le nombre de ses appareils : `voix_par` dit lequel la porte.
    pub voice: Option<ChannelId>,
    /// Le jeton du lien qui porte la voix, quand `voice` est posé. Les
    /// datagrammes voix des autres liens sont ignorés : ils partagent la clé
    /// et l'identité du compte, et deux émetteurs sous le même identifiant
    /// se mêleraient chez les autres.
    pub voix_par: Option<u64>,
    pub speaking: bool,
    /// Micro coupé volontairement (annoncé par le client, montré aux autres).
    pub muted: bool,
    /// Identifiant du partage d'écran en cours, s'il diffuse.
    pub streaming: Option<u32>,
    /// Son statut VALORANT, s'il le partage (voir ki_protocol::JeuStatut).
    pub jeu: Option<ki_protocol::JeuStatut>,
    /// Depuis quand il est en partie de VALORANT — posé à l'entrée en jeu
    /// depuis le menu, gardé à travers un hoquet de présence, `None` sur
    /// une session qui reprend en pleine partie ; pour qu'une fin de
    /// partie se mesure (voir `valorant::transition_de_jeu`).
    pub en_jeu_depuis: Option<Instant>,
    /// Sur quel compte Riot il joue, vérifié contre ses comptes liés (voir
    /// `Valorant::compte_joue`) ; relayé à part de `jeu`, qui ne porte plus
    /// le numéro de compte envoyé par son client.
    pub compte_joue: Option<ki_protocol::CompteJoue>,
    /// Les pertes de sa voix en montant, sur la dernière fenêtre de cinq
    /// secondes où il a parlé (%), et quand : pour le tableau.
    pub pertes_voix: Option<(f32, Instant)>,
    /// La qualité de sa voix (débit, mode d'Opus), mesurée au relais la
    /// dernière fois qu'il a parlé, et dans quel salon : pour le tableau,
    /// qui ne la montre que tant qu'il y est.
    pub qualite_voix: Option<(ki_protocol::QualiteVoix, ChannelId)>,
    /// Il veut l'historique de ses parties (`ClientMsg::ChoixJournal`) :
    /// dit par son client à chaque connexion, faux tant qu'il n'a rien dit.
    pub journal_oui: bool,
    /// Sanctions vocales posées par un modérateur, relues du compte à la
    /// connexion. Elles ne sont **pas** annoncées par le client et ne peuvent
    /// donc pas être désavouées par lui.
    pub force_muted: bool,
    pub force_deafened: bool,
    /// Rôles du compte, et ce qui s'en déduit. **Recalculés** à chaque
    /// changement de rôle (`AppState::refresh_member`) : les garder à jour
    /// ici évite de reprendre le magasin de rôles sur le chemin chaud.
    pub roles: Vec<ki_protocol::RoleId>,
    pub perms: ki_protocol::Perms,
    pub rank: u16,
    pub color: Option<u32>,
    /// Conservé pour les clients antérieurs aux rôles : dérivé de
    /// `perms`, jamais source de vérité.
    pub admin: bool,
    /// Anti-spam du chat.
    pub chat_budget: TokenBucket,
    /// Anti-spam des réactions, à part : elles puisaient dans le budget du
    /// chat, si bien qu'une réaction posée juste après un message était
    /// refusée sans un mot — et qu'un message écrit juste après une
    /// réaction s'entendait dire « tu écris trop vite ».
    pub reaction_budget: TokenBucket,
    /// Les choix que le client redit à chaque connexion (médailles, journal
    /// des parties). Ils puisaient dans le budget du chat : deux jetons
    /// partis dès l'arrivée, et le premier message écrit dans la seconde
    /// était refusé — « tu écris trop vite » à quelqu'un qui n'avait encore
    /// rien écrit.
    pub choix_budget: TokenBucket,
    /// Anti-spam des entrées et sorties de salon vocal.
    ///
    /// Chaque bascule reconstruit la table de routage de la voix et rediffuse
    /// la liste des membres à **tout** le serveur : quelques dizaines par
    /// seconde suffisaient à étrangler le relais de tout le monde. Un humain
    /// en fait deux ou trois d'affilée, jamais cinquante.
    pub voice_budget: TokenBucket,
    /// Accepte-t-il qu'on le poke ? Annoncé par son client
    /// (`ClientMsg::AccepterPokes`). `None` : rien reçu — un client
    /// antérieur n'en dit rien, et jette aussi le `Poke` qu'on lui
    /// enverrait ; l'émetteur est prévenu plutôt que de croire avoir
    /// appelé. Un client récent l'annonce dès l'image qui suit `NonLus`.
    pub pokes_ok: Option<bool>,
    /// Les changements de mot de passe : chacun coûte un Argon2id, même
    /// avec un ancien mot de passe faux. Un essai toutes les cinq secondes.
    pub mdp_budget: TokenBucket,
    /// Les changements de photo : chacun réécrit `users.json` et renvoie
    /// la vignette, jusqu'à 96 Kio, à chaque connecté. Un toutes les dix
    /// secondes, trois d'affilée au plus.
    pub photo_budget: TokenBucket,
    /// Une recherche de ce membre est-elle en cours ? Chacune relit les
    /// journaux de tous ses salons : une à la fois.
    pub recherche_en_cours: Arc<std::sync::atomic::AtomicBool>,
    /// Les liaisons de compte Riot : chacune coûte sept requêtes à HenrikDev,
    /// sur vingt par minute pour tout le serveur.
    pub riot_budget: TokenBucket,
}

impl ConnectedUser {
    /// Envoie un message à **toutes** ses connexions.
    pub fn envoyer(&self, msg: ServerMsg) {
        if let Some(line) = encode(&msg) {
            self.envoyer_ligne(&line);
        }
    }

    /// Envoie une ligne déjà prête à toutes ses connexions.
    pub fn envoyer_ligne(&self, line: &Line) {
        for l in &self.liens {
            let _ = l.tx.send_line(line);
        }
    }

    pub fn lien(&self, jeton: u64) -> Option<&Lien> {
        self.liens.iter().find(|l| l.jeton == jeton)
    }

    pub fn lien_mut(&mut self, jeton: u64) -> Option<&mut Lien> {
        self.liens.iter_mut().find(|l| l.jeton == jeton)
    }

    /// Le lien qui porte la voix, s'il est en vocal.
    pub fn lien_voix(&self) -> Option<&Lien> {
        self.voix_par.and_then(|j| self.lien(j))
    }

    /// La connexion où envoyer voix et vidéo : celle qui porte la voix, ou à
    /// défaut la première (on ne regarde un stream qu'en vocal, de toute
    /// façon).
    pub fn conn_media(&self) -> Option<&quinn::Connection> {
        self.lien_voix().or(self.liens.first()).map(|l| &l.conn)
    }

    /// Sur téléphone, pour le badge : sa voix passe par le mobile, ou, hors
    /// vocal, il n'est connecté que depuis lui.
    pub fn mobile(&self) -> bool {
        match self.lien_voix() {
            Some(l) => l.mobile(),
            None => !self.liens.is_empty() && self.liens.iter().all(Lien::mobile),
        }
    }

    /// L'un de ses appareils lit-il ce salon ?
    pub fn lit(&self, channel: ChannelId) -> bool {
        self.liens.iter().any(|l| l.channel == Some(channel))
    }
}

/// Une expulsion encore fraîche : le compte ne rentre pas avant l'échéance.
///
/// Sans ce délai, « Expulser » ne faisait rien : le client prenait la
/// coupure pour une panne de réseau, se reconnectait dans la seconde et
/// retournait dans son salon vocal.
pub struct Expulsion {
    pub jusqu_a: Instant,
    /// Ce que le compte lit s'il tente de revenir avant l'échéance.
    pub message: String,
}

/// Le temps qu'une expulsion tient le compte dehors.
pub const DUREE_EXPULSION: std::time::Duration =
    std::time::Duration::from_secs(ki_protocol::EXPULSION_S);

/// Hachages Argon2id simultanés, tout le serveur confondu. Chacun réserve
/// 19 Mio : sans plafond, deux cents changements de mot de passe envoyés
/// d'un coup en réclamaient 3,8 Gio, et le noyau tuait le serveur.
pub const ARGON2_SIMULTANES: usize = 4;

/// Seau à jetons : autorise une rafale courte, puis un débit soutenu.
///
/// Le chat n'avait aucune limite. Un client modifié pouvait donc émettre des
/// milliers de messages par seconde, et saturer d'un coup la mémoire
/// glissante, le fichier d'historique et la bande passante de tout le monde.
/// La rafale reste généreuse : coller cinq lignes d'affilée est un usage
/// normal, en écrire cinquante ne l'est pas.
pub struct TokenBucket {
    tokens: f32,
    last: Instant,
    /// Jetons regagnés par seconde.
    rate: f32,
    /// Réserve maximale, donc taille de la rafale tolérée.
    burst: f32,
}

impl TokenBucket {
    pub fn new(rate: f32, burst: f32) -> Self {
        Self {
            tokens: burst,
            last: Instant::now(),
            rate,
            burst,
        }
    }

    /// Consomme un jeton. `false` = trop rapide, le message est refusé.
    pub fn take(&mut self) -> bool {
        let now = Instant::now();
        let gained = now.duration_since(self.last).as_secs_f32() * self.rate;
        self.tokens = (self.tokens + gained).min(self.burst);
        self.last = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

impl TokenBucket {
    /// Le budget des choix redits à la connexion : quatre d'un coup, puis un
    /// toutes les deux secondes — de quoi les annoncer tous, pas de quoi
    /// faire réécrire le disque en rafale.
    pub fn des_choix() -> Self {
        Self::new(0.5, 4.0)
    }
}

impl TokenBucket {
    /// Le budget des réactions : deux par seconde en régime, huit d'un
    /// coup au plus. On réagit en rafale à ce qu'on vient de lire — un
    /// clic, pas une phrase — ; au-delà, c'est un script.
    pub fn reactions() -> Self {
        Self::new(2.0, 8.0)
    }
}

impl Default for TokenBucket {
    /// Le budget du chat : un message toutes les 1,5 s en régime, deux
    /// d'un coup au plus — le client tient la même cadence et le dit ; ici
    /// c'est pour les clients qui ne joueraient pas le jeu.
    fn default() -> Self {
        Self::new(1.0 / 1.5, 2.0)
    }
}

/// Mot de passe éphémère d'un salon vocal.
pub struct VoiceLock {
    /// Comparé en clair, à temps constant. Le hacher n'apporterait rien —
    /// le serveur détient le secret de toute façon — et un Argon2 par
    /// tentative d'entrée serait un déni de service bien plus concret que
    /// la fuite d'un mot de passe qui vit vingt minutes.
    pub password: String,
    pub expires_at: std::time::Instant,
    /// Qui l'a posé : lui seul, ou le propriétaire, le change ou le retire.
    pub par: UserId,
    /// Les mots de passe faux de chacun contre ce verrou-ci. À
    /// [`ESSAIS_DE_VERROU`], ce membre n'essaie plus : un code à quatre
    /// chiffres se devinait en moins d'une heure, au rythme du budget vocal.
    pub essais: HashMap<UserId, u32>,
}

/// Les mots de passe faux qu'un membre peut donner à un même verrou vocal.
pub const ESSAIS_DE_VERROU: u32 = 10;

/// Les budgets anti-abus d'un compte, gardés quand sa dernière connexion se
/// ferme et rendus à la suivante.
///
/// Ils vivaient dans la session : se reconnecter les remettait tous à neuf.
/// Un client modifié bouclait « connexion, rafale, reconnexion » — trois
/// photos de profil diffusées à tous, huit essais de mot de passe vocal, des
/// recherches plein disque en parallèle — à chaque tour.
pub struct BudgetsGardes {
    pub chat: TokenBucket,
    pub reactions: TokenBucket,
    pub vocal: TokenBucket,
    pub mdp: TokenBucket,
    pub photo: TokenBucket,
    pub riot: TokenBucket,
    pub recherche_en_cours: Arc<std::sync::atomic::AtomicBool>,
    quand: Instant,
}

/// Passé ce délai, tous les seaux sont pleins de toute façon : la fiche
/// gardée ne sert plus.
const BUDGETS_GARDES: std::time::Duration = std::time::Duration::from_secs(10 * 60);

impl BudgetsGardes {
    /// Ceux d'un compte qu'on n'a pas vu depuis longtemps.
    pub fn neufs() -> Self {
        Self {
            chat: Default::default(),
            reactions: TokenBucket::reactions(),
            vocal: TokenBucket::new(3.0, 8.0),
            mdp: TokenBucket::new(1.0 / 5.0, 2.0),
            photo: TokenBucket::new(1.0 / 10.0, 3.0),
            riot: TokenBucket::new(1.0 / 120.0, 2.0),
            recherche_en_cours: Default::default(),
            quand: Instant::now(),
        }
    }
}

/// Comparaison à temps constant : une comparaison naïve s'arrête au premier
/// octet différent, ce qui laisse deviner le mot de passe caractère par
/// caractère en mesurant le temps de réponse.
pub fn secret_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// Connexions arrivées mais pas encore identifiées, comptées par adresse et
/// en tout.
///
/// Une place se prend **avant** la poignée de main, et se rend dès que l'on
/// sait qui parle : un compte par son mot de passe, un jeu par son billet
/// (voir `salle`) — tous passent par cette même porte. Les délais de `quic.rs`
/// bornent chaque étape de la traversée ; ce plafond-ci borne combien la font
/// en même temps.
///
/// Un plafond commun, seul, fermerait la porte à tout le monde dès que
/// quelques adresses la remplissent. À moitié plein, le sas se **resserre**
/// donc : une adresse n'y tient plus que quelques places, et moins longtemps.
/// L'autre moitié reste à celles qui n'en ont pas ou peu — un membre dont la
/// connexion vient de couper.
pub struct Sas {
    en_attente: Mutex<Attente>,
    /// Combien, en tout et d'une même adresse.
    max: u32,
    max_par_ip: u32,
    /// Et d'une même adresse, quand il se resserre.
    part_serree: u32,
}

impl Default for Sas {
    fn default() -> Self {
        Self::borne(SAS_MAX, SAS_MAX_PAR_IP, SAS_PART_SERREE)
    }
}

#[derive(Default)]
struct Attente {
    par_adresse: HashMap<std::net::IpAddr, u32>,
    total: u32,
}

/// Connexions non identifiées tolérées d'une même adresse, en même temps.
///
/// Généreux à dessein : trente joueurs derrière la box d'un même foyer ou
/// d'un cybercafé partagent une adresse publique, et le client ouvre en plus
/// une poignée de main de test vers chaque serveur de son carnet. Ce plafond
/// ne vise pas l'usage — il vise les dizaines de milliers.
///
/// Il ne borne que la traversée du sas, qui dure au plus le délai
/// d'authentification : une fois entré, on ne compte plus.
pub(crate) const SAS_MAX_PAR_IP: u32 = 48;
/// Et toutes adresses confondues : ce que le serveur accepte de tenir pour
/// des inconnus. Un serveur de quelques dizaines de membres qui reviennent
/// tous d'un coup après un redémarrage en est loin.
pub(crate) const SAS_MAX: u32 = 512;
/// Le sas resserré, la part d'une adresse : de quoi laisser revenir un foyer
/// — deux personnes, leur PC et leur téléphone.
const SAS_PART_SERREE: u32 = 4;
/// Et le temps de chaque étape, au plus. Un téléphone en 3G s'en contente.
const DELAI_SERRE: std::time::Duration = std::time::Duration::from_secs(4);
/// Au-delà, une adresse qui n'a pas prouvé qu'elle est la sienne doit le
/// faire (paquet `Retry` de QUIC) : un aller-retour de plus, que tout client
/// QUIC fait de lui-même, et le serveur ne retient rien en l'attendant. En
/// temps ordinaire personne ne le paie.
const SAS_SANS_PREUVE: u32 = 32;
/// La même chose pour une seule adresse : bien en deçà de sa part, pour que
/// des paquets envoyés sous l'adresse d'un autre ne la lui prennent pas.
const SAS_SANS_PREUVE_PAR_IP: u32 = 8;

/// Ce que le sas répond à une connexion qui se présente.
pub enum Accueil {
    Entrer(JetonSas),
    /// Qu'elle prouve d'abord son adresse.
    Prouver,
    Refuser,
}

impl Sas {
    pub fn borne(max: u32, max_par_ip: u32, part_serree: u32) -> Self {
        Self { en_attente: Default::default(), max, max_par_ip, part_serree }
    }

    fn est_serre(&self, attente: &Attente) -> bool {
        attente.total >= self.max / 2
    }

    /// Fait entrer une connexion, ou refuse si son adresse — ou tout le
    /// monde ensemble — en fait déjà trop attendre. Le jeton rendu libère la
    /// place en tombant : c'est ce qui garantit que tous les chemins de
    /// sortie de l'authentification, y compris les refus et les erreurs,
    /// rendent leur place.
    pub fn entrer(self: &Arc<Self>, ip: std::net::IpAddr) -> Option<JetonSas> {
        match self.accueillir(ip, true) {
            Accueil::Entrer(jeton) => Some(jeton),
            _ => None,
        }
    }

    /// Comme [`Self::entrer`], pour une connexion dont l'adresse est
    /// peut-être encore à prouver.
    pub fn accueillir(self: &Arc<Self>, ip: std::net::IpAddr, prouvee: bool) -> Accueil {
        let cle = cle_d_adresse(ip);
        let mut attente = self.en_attente.lock().unwrap();
        let la = attente.par_adresse.get(&cle).copied().unwrap_or(0);
        let part = if self.est_serre(&attente) { self.part_serree } else { self.max_par_ip };
        if attente.total >= self.max || la >= part {
            return Accueil::Refuser;
        }
        if !prouvee && (attente.total >= SAS_SANS_PREUVE || la >= SAS_SANS_PREUVE_PAR_IP) {
            return Accueil::Prouver;
        }
        attente.par_adresse.insert(cle, la + 1);
        attente.total += 1;
        Accueil::Entrer(JetonSas { sas: self.clone(), cle })
    }

    #[cfg(test)]
    pub(crate) fn en_attente(&self, ip: std::net::IpAddr) -> u32 {
        self.en_attente.lock().unwrap().par_adresse.get(&cle_d_adresse(ip)).copied().unwrap_or(0)
    }
}

/// L'adresse telle qu'on la compte. En IPv6, un foyer reçoit au moins un
/// préfixe de 64 bits : c'est lui qui vaut une adresse IPv4.
fn cle_d_adresse(ip: std::net::IpAddr) -> std::net::IpAddr {
    match ip.to_canonical() {
        std::net::IpAddr::V6(v6) => std::net::Ipv6Addr::from_bits(v6.to_bits() & !(u128::MAX >> 64)).into(),
        v4 => v4,
    }
}

/// Place occupée dans le sas, rendue à la destruction.
pub struct JetonSas {
    sas: Arc<Sas>,
    cle: std::net::IpAddr,
}

impl JetonSas {
    /// Le temps laissé à une étape de la traversée : `normal`, ou moins quand
    /// le sas se resserre.
    pub fn delai(&self, normal: std::time::Duration) -> std::time::Duration {
        let attente = self.sas.en_attente.lock().unwrap();
        if self.sas.est_serre(&attente) { normal.min(DELAI_SERRE) } else { normal }
    }
}

impl Drop for JetonSas {
    fn drop(&mut self) {
        let mut attente = self.sas.en_attente.lock().unwrap();
        attente.total = attente.total.saturating_sub(1);
        if let Some(place) = attente.par_adresse.get_mut(&self.cle) {
            *place = place.saturating_sub(1);
            // L'entrée disparaît avec la dernière connexion : sans ça, la
            // table garderait une ligne par adresse ayant jamais touché le
            // serveur, ce qui est une fuite lente mais sûre.
            if *place == 0 {
                attente.par_adresse.remove(&self.cle);
            }
        }
    }
}

/// Table de routage voix, consultée sur le chemin chaud (chaque datagramme).
/// Reconstruite uniquement aux événements rares (connexion/join/leave),
/// lue sous un simple verrou partagé : aucune contention avec le contrôle.
///
/// Générique sur la connexion, et `RouteTable` en est l'instance réelle : le
/// paramètre n'existe que pour éprouver `router` sans monter de vrai lien
/// QUIC. La règle qu'il applique porte les sanctions vocales — c'est le genre
/// d'invariant qu'on veut voir tenir dans un test.
pub struct Routes<C> {
    /// user_id -> salon actuel.
    pub channel_of: HashMap<UserId, ChannelId>,
    /// salon -> destinataires (user_id, connexion QUIC) — précalculé.
    /// `quinn::Connection` est un handle clonable ; `send_datagram` ne
    /// bloque jamais.
    pub peers: HashMap<ChannelId, Vec<(UserId, C)>>,
    /// user_id -> jeton du lien qui porte sa voix. Un compte ouvert sur deux
    /// appareils n'a qu'une voix : les datagrammes voix des autres liens
    /// sont ignorés.
    pub jeton_of: HashMap<UserId, u64>,
}

/// `Default` à la main : celui que `derive` produirait exigerait `C: Default`,
/// or une table vide ne contient aucun `C`.
impl<C> Default for Routes<C> {
    fn default() -> Self {
        Self {
            channel_of: HashMap::new(),
            peers: HashMap::new(),
            jeton_of: HashMap::new(),
        }
    }
}

pub type RouteTable = Routes<quinn::Connection>;

pub struct AppState {
    /// Code d'invitation (création de comptes).
    pub token: String,
    /// Clé de chiffrement voix, régénérée à chaque démarrage du serveur, et
    /// distribuée aux clients authentifiés via Welcome — la même pour tous
    /// les salons, privés compris. Le serveur la détient et s'en sert : il
    /// chiffre la voix du bot et des invités web, et déchiffre celle des
    /// salons où écoute un invité. Ce n'est donc pas du bout en bout : la
    /// confidentialité d'un salon repose sur le routage du serveur.
    pub voice_key: [u8; 32],
    pub channels: crate::channels::Channels,
    pub roles: crate::roles::Roles,
    pub accounts: Accounts,
    /// Verrous des salons vocaux. **En mémoire seulement** : c'est le sens
    /// d'« éphémère », et ça supprime la question de leur persistance — un
    /// redémarrage du serveur les lève tous.
    pub voice_locks: Mutex<HashMap<ChannelId, VoiceLock>>,
    /// Identité publique du serveur (nom, logo), réglée par les admins.
    pub meta: ServerMeta,
    /// Limiteur des tentatives d'authentification.
    pub throttle: Throttle,
    /// Plafond des connexions pas encore identifiées.
    pub sas: Arc<Sas>,
    /// Bornes du partage de fichiers (plafond global, durée de vie).
    pub files_quota: crate::files::Quota,
    /// Les mêmes pour les clips partagés, à part : un clip pèse dix fois
    /// une photo, une soirée de clips ne doit pas effacer les partages.
    pub clips_quota: crate::files::Quota,
    pub data_dir: String,
    /// L'instant du démarrage : le tableau de bord dit depuis quand.
    pub demarrage: std::time::Instant,
    pub users: Mutex<HashMap<UserId, ConnectedUser>>,
    pub voice_routes: std::sync::RwLock<RouteTable>,
    /// Les partages d'écran en cours (relais SFU vidéo).
    pub streams: crate::stream::Streams,
    /// Le débit réseau de la machine, relevé pour le tableau de bord.
    pub reseau: crate::reseau::Reseau,
    pub history: History,
    /// Journal des actions d'administration.
    pub audit: crate::audit::Audit,
    /// Comptes Riot liés et fiches VALORANT (HenrikDev).
    pub valorant: crate::valorant::Valorant,
    /// Ce qui a changé dans les fiches et reste à dire à ceux qui suivent
    /// la page VALORANT.
    pub avis_valorant: Mutex<AvisValorant>,
    /// Claude : la clé d'API, les conversations, ce que chacun a consommé.
    pub claude: crate::claude::Claude,
    /// Les messages privés entre membres, effacés au bout de 48 heures.
    pub prives: crate::prives::Prives,
    /// Le catalogue des modules que ce serveur sert à ses membres.
    pub modules: crate::modules::Modules,
    /// L'aide à distance : le serveur RustDesk du groupe et les sessions en
    /// cours.
    pub aide: crate::aide::Depannage,
    /// Le bot musique.
    pub musique: crate::musique::Musique,
    /// Les vidéos partagées : téléversement par morceaux et conversion.
    pub medias: crate::medias::Fabrique,
    /// Les liens pour le téléphone : un jeton d'une heure par fichier.
    pub jetons_telephone: crate::clips::Jetons,
    /// Le « dernier lu » de chacun dans chaque salon, pour les pastilles.
    pub lus: crate::lus::Lus,
    /// Les limites des pokes, tenues ici pour survivre aux reconnexions.
    pub pokes: crate::pokes::Pokes,
    /// Les portes web : les salons temporaires ouverts aux invités sans
    /// compte, qui attend derrière et qui est entré. **En mémoire
    /// seulement** — une porte ne survit pas au redémarrage.
    pub portes: crate::porte::Portes,
    /// Les tables de cartes, une par salon vocal. En mémoire seulement.
    pub cartes: crate::cartes::Cartes,
    /// Les cartes tactiques, une par salon vocal. En mémoire seulement.
    pub tactique: crate::tactique::Tactiques,
    /// Les parties de jeu, une par salon vocal, et le relais qui les porte.
    pub jeux: crate::jeux::Jeux,
    /// Les soirées prévues : qui est venu, qui prévenir. Leur état, lui, vit
    /// avec leur message, dans l'historique.
    pub soirees: crate::soirees::Soirees,
    /// Les jetons des hachages Argon2id : voir [`ARGON2_SIMULTANES`].
    pub argon2: Arc<tokio::sync::Semaphore>,
    /// Les comptes expulsés il y a peu, tenus dehors jusqu'à l'échéance.
    /// En mémoire seulement : un redémarrage lève les expulsions, comme
    /// les verrous vocaux.
    pub expulsions: Mutex<HashMap<UserId, Expulsion>>,
    /// Les places des envois de fichiers lus en même temps : voir
    /// `limites_http::ENVOIS_SIMULTANES`.
    pub envois_http: Arc<tokio::sync::Semaphore>,
    /// Et celles que chaque membre tient : `limites_http::ENVOIS_PAR_MEMBRE`.
    pub envois_par_membre: Arc<Mutex<HashMap<UserId, usize>>>,
    /// Les budgets des comptes partis il y a peu : voir [`BudgetsGardes`].
    pub budgets_gardes: Mutex<HashMap<UserId, BudgetsGardes>>,
    /// Le budget des lots de diagnostics de chaque membre (`diag`).
    pub diag_budget: Mutex<HashMap<UserId, TokenBucket>>,
}

impl AppState {
    pub fn new(
        token: String,
        data_dir: &str,
        files_quota: crate::files::Quota,
        clips_quota: crate::files::Quota,
        fichier_max_mb: u64,
    ) -> anyhow::Result<Self> {
        // Les salons ne sont plus câblés : ils vivent dans channels.json,
        // qui reprend les six d'origine au premier démarrage.
        let channels = crate::channels::Channels::open(data_dir)?;
        let roles = crate::roles::Roles::open(data_dir)?;
        // Seuls les salons textuels ont un historique à tenir.
        let text_channels: Vec<ChannelInfo> = channels
            .list()
            .into_iter()
            .filter(|c| c.kind == ki_protocol::ChannelKind::Text)
            .collect();
        let history = History::open(data_dir, &text_channels)?;
        let accounts = Accounts::open(data_dir)?;
        let meta = ServerMeta::open(data_dir)?;
        let soirees = crate::soirees::Soirees::open(data_dir, &history, now_millis());
        let audit = crate::audit::Audit::open(data_dir)?;
        Ok(Self {
            token,
            demarrage: std::time::Instant::now(),
            voice_key: rand::rng().random(),
            channels,
            roles,
            voice_locks: Mutex::new(HashMap::new()),
            accounts,
            meta,
            throttle: Throttle::default(),
            sas: Arc::new(Sas::default()),
            files_quota,
            clips_quota,
            data_dir: data_dir.to_string(),
            users: Mutex::new(HashMap::new()),
            voice_routes: std::sync::RwLock::new(RouteTable::default()),
            streams: crate::stream::Streams::new(),
            reseau: crate::reseau::Reseau::ouvrir(data_dir),
            history,
            audit,
            valorant: crate::valorant::Valorant::open(data_dir),
            avis_valorant: Mutex::new(AvisValorant::new()),
            claude: crate::claude::Claude::open(data_dir),
            prives: crate::prives::Prives::open(data_dir, now_millis()),
            modules: crate::modules::Modules::charger(data_dir),
            aide: crate::aide::Depannage::charger(),
            musique: crate::musique::Musique::new(data_dir),
            medias: crate::medias::Fabrique::new(fichier_max_mb),
            jetons_telephone: Default::default(),
            lus: crate::lus::Lus::open(data_dir),
            pokes: Default::default(),
            portes: Default::default(),
            cartes: Default::default(),
            tactique: Default::default(),
            jeux: Default::default(),
            soirees,
            argon2: Arc::new(tokio::sync::Semaphore::new(ARGON2_SIMULTANES)),
            expulsions: Mutex::new(HashMap::new()),
            envois_http: Arc::new(tokio::sync::Semaphore::new(
                crate::limites_http::ENVOIS_SIMULTANES,
            )),
            envois_par_membre: Default::default(),
            budgets_gardes: Mutex::new(HashMap::new()),
            diag_budget: Mutex::new(HashMap::new()),
        })
    }

    /// Tient ce compte dehors pendant [`DUREE_EXPULSION`].
    pub fn expulser_pour_un_temps(&self, user_id: UserId, par: &str, motif: &str) {
        let message = if motif.is_empty() {
            format!("tu as été expulsé par {par}")
        } else {
            format!("tu as été expulsé par {par} : {motif}")
        };
        let mut expulsions = self.expulsions.lock().unwrap();
        let now = Instant::now();
        expulsions.retain(|_, e| e.jusqu_a > now);
        expulsions.insert(
            user_id,
            Expulsion {
                jusqu_a: now + DUREE_EXPULSION,
                message,
            },
        );
    }

    /// Le refus à opposer à ce compte s'il est encore sous le coup d'une
    /// expulsion, avec le temps qui reste.
    pub fn expulsion_en_cours(&self, user_id: UserId) -> Option<String> {
        let expulsions = self.expulsions.lock().unwrap();
        let e = expulsions.get(&user_id)?;
        let reste = e.jusqu_a.checked_duration_since(Instant::now())?;
        let minutes = reste.as_secs().div_ceil(60).max(1);
        Some(format!("{} — tu pourras revenir dans {minutes} min", e.message))
    }

    /// Crée un salon et, s'il est textuel, ouvre son journal **avant** de
    /// le rendre : `History::append` ignore en silence un salon qu'il ne
    /// connaît pas, et le premier message partirait dans le vide. La même
    /// séquence sert au salon d'administration et au salon temporaire d'une
    /// porte web — `expire_le` ne se pose que sur ce dernier.
    ///
    /// L'annonce (`push_channels`) reste à l'appelant : il a parfois autre
    /// chose à poser avant qu'on le voie.
    pub fn creer_salon(
        &self,
        name: &str,
        kind: ki_protocol::ChannelKind,
        allowed_roles: Option<Vec<ki_protocol::RoleId>>,
        expire_le: Option<u64>,
    ) -> Result<ChannelInfo, String> {
        let channel = self.channels.create_with(name, kind, allowed_roles, expire_le)?;
        if channel.kind == ki_protocol::ChannelKind::Text {
            if let Err(e) = self.history.open_channel(&self.data_dir, channel.id) {
                tracing::error!("journal du salon {} : {e:#}", channel.id);
            }
        }
        Ok(channel)
    }

    /// Efface un salon temporaire : journal fermé puis **supprimé**, verrou
    /// vocal oublié. Le retour à la cohérence de tout le monde
    /// (`reconcile_memberships`) reste à l'appelant, qui a souvent d'autres
    /// choses à dire avant.
    ///
    /// La fermeture du journal passe par la file du fil d'écriture ; on
    /// attend qu'il l'ait traitée avant d'effacer le fichier — sous Windows,
    /// un fichier encore ouvert ne s'efface pas. L'attente est bornée, et
    /// courte en pratique : c'est une commande de plus dans une file qui se
    /// vide en continu.
    pub fn effacer_salon(&self, channel: ChannelId) -> Result<ChannelInfo, String> {
        self.history.close_channel(channel);
        self.history
            .attendre_ecritures(std::time::Duration::from_secs(2));
        self.voice_locks.lock().unwrap().remove(&channel);
        // Les repères de lecture qu'on y avait posés : effacés avec lui,
        // sans quoi lus.json grossirait d'une ligne par membre et par porte.
        self.lus.oublier(channel);
        self.channels.delete_and_forget(&self.data_dir, channel)
    }

    /// Reconstruit la table de routage voix depuis l'état des connexions.
    /// À appeler après tout événement qui la change : connexion, join/leave,
    /// déconnexion. Coût négligeable (rare + ~30 users).
    /// Recalcule la table de routage de la voix.
    ///
    /// # Où vivent les sanctions vocales
    ///
    /// Ici, et nulle part ailleurs — c'est le choix qui compte.
    ///
    /// Le relais lit cette table une fois par datagramme, soit cinquante fois
    /// par seconde et par émetteur. Y ajouter « et au fait, celui-ci est-il
    /// coupé ? » aurait demandé de reprendre la table des connectés sur ce
    /// chemin : un verrou de plus par paquet, sur le seul chemin du serveur
    /// où la latence s'entend.
    ///
    /// Alors on ne teste rien à l'exécution : quelqu'un dont le micro est
    /// coupé n'a **pas d'entrée** dans `channel_of`, ses paquets ne trouvent
    /// donc aucun salon où aller. Quelqu'un de sourd n'apparaît dans aucune
    /// liste de `peers`, on ne lui envoie donc rien. La sanction ne coûte pas
    /// une instruction, et aucun client modifié ne la contourne — elle
    /// s'applique du côté du serveur qui relaie, pas de celui qui parle.
    pub fn rebuild_voice_routes(&self) {
        let monde: Vec<Voix<quinn::Connection>> = {
            let users = self.users.lock().unwrap();
            // Seul le lien qui porte la voix y figure : les autres appareils
            // du compte n'entendent ni ne parlent.
            users
                .iter()
                .filter_map(|(id, u)| {
                    let lien = u.lien_voix()?;
                    Some(Voix {
                        id: *id,
                        channel: u.voice,
                        force_muted: u.force_muted,
                        force_deafened: u.force_deafened,
                        jeton: lien.jeton,
                        conn: lien.conn.clone(),
                    })
                })
                .collect()
        };
        *self.voice_routes.write().unwrap() = router(monde);
        // Les invités web à l'écoute d'un salon vocal : qui y est a peut-être
        // changé, et c'est tout ce qu'ils savent du salon.
        crate::porte::annoncer_occupants(self);
        // Les tables de cartes suivent leur salon : le nouveau venu la
        // reçoit, le partant se lève, un salon vide ferme la sienne.
        crate::cartes::accorder(self);
        // Et la carte tactique de même : ses traits suivent leurs auteurs.
        crate::tactique::accorder(self);
        // La partie du salon se montre à l'arrivant ; elle ne finit pas avec
        // lui.
        crate::jeux::accorder(self);
    }

    /// Vrai si le salon existe **et** est de la nature attendue : on ne
    /// parle pas dans un salon textuel, on n'écrit pas dans un vocal.
    pub fn channel_is(&self, id: ChannelId, kind: ki_protocol::ChannelKind) -> bool {
        self.channels.is(id, kind)
    }

    /// Rôles d'un connecté, `@everyone` compris.
    ///
    /// Le rôle par défaut n'est jamais stocké sur un compte — le retirer à
    /// quelqu'un n'aurait pas de sens — mais il doit compter dans les
    /// restrictions de salon, sans quoi un salon réservé à `@everyone`
    /// deviendrait invisible pour tout le monde.
    fn effective_roles(&self, user_id: UserId) -> Vec<ki_protocol::RoleId> {
        let users = self.users.lock().unwrap();
        let mut roles = users
            .get(&user_id)
            .map(|u| u.roles.clone())
            .unwrap_or_default();
        roles.push(ki_protocol::ROLE_EVERYONE);
        roles
    }

    fn manages_channels(&self, user_id: UserId) -> bool {
        self.holds(user_id, ki_protocol::perm::MANAGE_CHANNELS)
    }

    /// Ce salon est-il visible par cette personne ?
    pub fn can_view(&self, user_id: UserId, channel: ChannelId) -> bool {
        let Some(info) = self.channels.get(channel) else {
            return false;
        };
        // Qui gère les salons voit tout : c'est la porte de secours contre le
        // salon rendu inaccessible par mégarde, et elle passe avant tout.
        let manages = self.manages_channels(user_id);
        if !manages && !self.holds(user_id, ki_protocol::perm::VIEW_CHANNEL) {
            return false;
        }
        crate::channels::can_view(&info, &self.effective_roles(user_id), manages)
    }

    /// Comme [`Self::can_view`], pour un compte connecté ou non : hors ligne,
    /// ses droits se lisent des rôles de son compte.
    pub fn compte_voit(&self, user_id: UserId, channel: ChannelId) -> bool {
        if self.users.lock().unwrap().contains_key(&user_id) {
            return self.can_view(user_id, channel);
        }
        let (Some(info), Some(pseudo)) = (self.channels.get(channel), self.accounts.username_of(user_id)) else {
            return false;
        };
        let mut roles = self.accounts.roles_of(&pseudo);
        let perms = self.roles.perms_of(&roles);
        roles.push(ki_protocol::ROLE_EVERYONE);
        let gere = ki_protocol::perm::has(perms, ki_protocol::perm::MANAGE_CHANNELS);
        (gere || ki_protocol::perm::has(perms, ki_protocol::perm::VIEW_CHANNEL))
            && crate::channels::can_view(&info, &roles, gere)
    }

    /// Cette personne porte-t-elle le rôle de propriétaire ? Pas une
    /// permission : un administrateur a toutes les permissions sans être le
    /// propriétaire, et ce qui n'est permis qu'à lui ne se délègue pas.
    pub fn est_proprietaire(&self, user_id: UserId) -> bool {
        let users = self.users.lock().unwrap();
        users
            .get(&user_id)
            .is_some_and(|u| u.roles.contains(&ki_protocol::ROLE_OWNER))
    }

    /// Ce salon vocal est-il fermé par un mot de passe en ce moment ?
    pub fn voice_locked(&self, channel: ChannelId) -> bool {
        self.voice_locks
            .lock()
            .unwrap()
            .get(&channel)
            .is_some_and(|l| l.expires_at > std::time::Instant::now())
    }

    /// Cette personne détient-elle cette permission ?
    pub fn holds(&self, user_id: UserId, need: ki_protocol::Perms) -> bool {
        let users = self.users.lock().unwrap();
        users
            .get(&user_id)
            .is_some_and(|u| ki_protocol::perm::has(u.perms, need))
    }

    /// Les salons **tels que cette personne les voit**, verrous compris.
    pub fn visible_channels(&self, user_id: UserId) -> Vec<ChannelInfo> {
        // Même garde que `can_view`, sans quoi la liste annoncerait des salons
        // que toute tentative d'ouverture refuserait — l'inverse exact de
        // l'invariant recherché, où un salon inaccessible n'existe pas.
        let manages = self.manages_channels(user_id);
        if !manages && !self.holds(user_id, ki_protocol::perm::VIEW_CHANNEL) {
            return Vec::new();
        }
        let mut list = self
            .channels
            .visible_to(&self.effective_roles(user_id), manages);
        let locks = self.voice_locks.lock().unwrap();
        let now = std::time::Instant::now();
        for channel in &mut list {
            channel.locked = locks.get(&channel.id).is_some_and(|l| l.expires_at > now);
        }
        list
    }

    /// Pousse à **chacun** sa propre liste de salons.
    ///
    /// Surtout pas un `broadcast_all` d'une liste unique : ce serait révéler
    /// à tout le monde le nom des salons privés. C'est le piège numéro un de
    /// cette fonctionnalité.
    pub fn push_channels(&self) {
        let ids: Vec<UserId> = { self.users.lock().unwrap().keys().copied().collect() };
        for id in ids {
            let channels = self.visible_channels(id);
            let users = self.users.lock().unwrap();
            if let Some(u) = users.get(&id) {
                u.envoyer(ServerMsg::ChannelsUpdated { channels });
            }
        }
    }

    /// Recalcule les permissions d'un connecté depuis ses rôles.
    pub fn refresh_member(&self, user_id: UserId) {
        // Le pseudo est copié puis le verrou `users` est **relâché** avant de
        // solliciter le magasin des comptes. Les tenir tous les deux, dans cet
        // ordre, croisait l'ordre inverse pris ailleurs : une authentification
        // en cours pouvait alors bloquer la table des connectés, qui est sur le
        // chemin de tout — diffusion, permissions, routage de la voix.
        let username = {
            let users = self.users.lock().unwrap();
            let Some(u) = users.get(&user_id) else { return };
            u.username.clone()
        };
        let roles = self.accounts.roles_of(&username);
        let perms = self.roles.perms_of(&roles);
        let rank = self.roles.rank_of(&roles);
        let color = self.roles.color_of(&roles);
        let is_admin = ki_protocol::perm::has(perms, ki_protocol::perm::ADMINISTRATOR);
        let mut users = self.users.lock().unwrap();
        if let Some(u) = users.get_mut(&user_id) {
            let changed = u.perms != perms || u.rank != rank;
            u.admin = is_admin;
            u.roles = roles;
            u.perms = perms;
            u.rank = rank;
            u.color = color;
            // L'intéressé est prévenu : son interface n'a aucun autre moyen
            // d'apprendre qu'il vient d'être promu ou rétrogradé, `perms` et
            // `rank` ne voyageant autrement que dans `Welcome`.
            if changed {
                u.envoyer(ServerMsg::Perms {
                    perms,
                    rank,
                    is_admin,
                });
            }
        }
    }

    /// Remet tout le monde dans un état cohérent avec ce qu'il voit
    /// réellement.
    ///
    /// À appeler après **toute** mutation de salon ou de rôle. Sans elle,
    /// quelqu'un resterait assis dans un salon qu'il ne voit plus — donc à
    /// écrire et à parler à des gens qui ne le voient pas.
    pub fn reconcile_memberships(&self) {
        let ids: Vec<UserId> = { self.users.lock().unwrap().keys().copied().collect() };
        let mut voice_changed = false;
        // Ceux qu'on sort d'un salon vocal : leurs diffusions, et celles
        // qu'ils regardaient, s'arrêtent avec — après la boucle, hors verrou.
        let mut sortis_du_vocal = Vec::new();
        for id in ids {
            // Le salon lu, appareil par appareil.
            let (lus, voice) = {
                let users = self.users.lock().unwrap();
                let Some(u) = users.get(&id) else { continue };
                let lus: Vec<(u64, ChannelId)> =
                    u.liens.iter().filter_map(|l| Some((l.jeton, l.channel?))).collect();
                (lus, u.voice)
            };
            for (jeton, c) in lus {
                if !self.can_view(id, c) {
                    let mut users = self.users.lock().unwrap();
                    if let Some(l) = users.get_mut(&id).and_then(|u| u.lien_mut(jeton)) {
                        l.channel = None;
                        let _ = l.tx.send(ServerMsg::Info {
                            message: "le salon que tu lisais ne t'est plus accessible".into(),
                        });
                    }
                }
            }
            if let Some(c) = voice {
                // La permission de parler est relue ici, et pas seulement à
                // l'entrée : sans quoi la retirer à quelqu'un déjà installé
                // dans un salon vocal ne produisait rien du tout, et il y
                // restait jusqu'à ce qu'il en sorte de lui-même.
                if !self.can_view(id, c) || !self.holds(id, ki_protocol::perm::CONNECT_VOICE) {
                    let mut users = self.users.lock().unwrap();
                    if let Some(u) = users.get_mut(&id) {
                        u.voice = None;
                        u.voix_par = None;
                        u.speaking = false;
                    }
                    voice_changed = true;
                    sortis_du_vocal.push(id);
                }
            }
        }
        for id in sortis_du_vocal {
            self.fin_de_streams(id);
        }
        if voice_changed {
            self.rebuild_voice_routes();
        }
        // Les invités web aussi : un salon vocal supprimé sous leurs pieds
        // les en sort, comme les membres.
        crate::porte::verifier_vocaux(self);
        self.push_channels();
        // Qui voit le salon du bot a pu changer : l'état de la musique se
        // repousse à chacun tel qu'il le voit désormais.
        crate::musique::diffuser_etat(self);
        self.broadcast_all(&ServerMsg::Members {
            members: self.roster(),
        });
    }

    /// Vérifie le verrou d'un salon vocal. `Ok(())` = entrée autorisée.
    /// `Err(wrong)` = refus, `wrong` disant si un mot de passe erroné a été
    /// fourni ou s'il en manquait un.
    pub fn check_voice_lock(
        &self,
        user_id: UserId,
        channel: ChannelId,
        password: Option<&str>,
    ) -> Result<(), bool> {
        // Seul le propriétaire entre sans le mot de passe. Un verrou se pose
        // pour qu'on ne soit qu'entre ceux qui ont le code : les admins et
        // ceux qui gèrent les salons y compris — celui qui le pose le
        // connaît, son client le retient.
        if self.est_proprietaire(user_id) {
            return Ok(());
        }
        let dernier_essai = {
            let mut locks = self.voice_locks.lock().unwrap();
            let Some(lock) = locks.get_mut(&channel) else {
                return Ok(());
            };
            if lock.expires_at <= std::time::Instant::now() {
                // Expiré : on le retire au passage plutôt que de faire tourner
                // une tâche de fond pour ça.
                locks.remove(&channel);
                return Ok(());
            }
            // Trop de mots de passe faux contre ce verrou : même le bon ne
            // passe plus, jusqu'à ce qu'il soit reposé ou qu'il expire.
            if lock.essais.get(&user_id).is_some_and(|n| *n >= ESSAIS_DE_VERROU) {
                return Err(true);
            }
            match password {
                Some(given) if secret_eq(given, &lock.password) => {
                    lock.essais.remove(&user_id);
                    return Ok(());
                }
                Some(_) => {
                    let n = lock.essais.entry(user_id).or_insert(0);
                    *n += 1;
                    *n == ESSAIS_DE_VERROU
                }
                None => return Err(false),
            }
        };
        if dernier_essai {
            // Dit une fois, au journal de l'administration : c'est quelqu'un
            // qui cherche le code.
            let pseudo = self
                .users
                .lock()
                .unwrap()
                .get(&user_id)
                .map(|u| u.username.clone())
                .unwrap_or_else(|| format!("membre {user_id}"));
            let salon = self.channels.get(channel).map(|c| c.name).unwrap_or_default();
            self.audit.record(
                "channel.voice_password",
                &pseudo,
                &salon,
                &format!("{ESSAIS_DE_VERROU} mots de passe faux : il n'essaie plus ce verrou"),
            );
        }
        Err(true)
    }

    /// Les budgets gardés de ce compte, s'il est parti il y a peu.
    pub fn reprendre_budgets(&self, user_id: UserId) -> Option<BudgetsGardes> {
        self.budgets_gardes.lock().unwrap().remove(&user_id).filter(|b| b.quand.elapsed() < BUDGETS_GARDES)
    }

    /// Garde les budgets d'un compte dont la dernière connexion se ferme.
    pub fn garder_budgets(&self, user_id: UserId, mut budgets: BudgetsGardes) {
        budgets.quand = Instant::now();
        let mut gardes = self.budgets_gardes.lock().unwrap();
        gardes.retain(|_, b| b.quand.elapsed() < BUDGETS_GARDES);
        gardes.insert(user_id, budgets);
    }

    /// Ferme toutes les connexions du compte **sauf** celle de `garde` : il
    /// vient de changer son mot de passe depuis celle-ci, les autres
    /// appareils — le sien, ou celui de qui avait l'ancien — n'ont plus rien
    /// à faire là.
    pub fn fermer_les_autres(&self, user_id: UserId, garde: u64, code: u32, motif: &str) -> usize {
        let autres: Vec<u64> = {
            let users = self.users.lock().unwrap();
            users.get(&user_id).map_or_else(Vec::new, |u| u.liens.iter().map(|l| l.jeton).filter(|j| *j != garde).collect())
        };
        for jeton in &autres {
            self.remove_session(user_id, Some(*jeton), code, motif);
        }
        crate::jeux::couper(self, user_id, Some(garde));
        autres.len()
    }

    /// Envoie un message à tous les membres d'un salon, sauf `except`.
    ///
    /// Sérialisé **une fois** pour tout le monde. Chaque destinataire recevait
    /// auparavant une copie profonde du message, que sa tâche d'écriture
    /// sérialisait ensuite pour son propre compte.
    pub fn broadcast(&self, channel: ChannelId, except: Option<UserId>, msg: &ServerMsg) {
        let Some(line) = encode(msg) else { return };
        // La visibilité est revérifiée ici, et pas seulement au `Join` :
        // `u.channel` a été posé par un `Join` autrefois valide, et un
        // changement de rôle entre-temps a pu le périmer.
        let targets: Vec<UserId> = {
            let users = self.users.lock().unwrap();
            users
                .iter()
                .filter(|(id, u)| u.lit(channel) && Some(**id) != except)
                .map(|(id, _)| *id)
                .collect()
        };
        for id in targets {
            if !self.can_view(id, channel) {
                continue;
            }
            // Aux seuls appareils qui lisent ce salon.
            let users = self.users.lock().unwrap();
            if let Some(u) = users.get(&id) {
                for l in u.liens.iter().filter(|l| l.channel == Some(channel)) {
                    let _ = l.tx.send_line(&line);
                }
            }
        }
        // La même ligne aux invités web attachés à ce salon, s'il en a. Tout
        // ce qui passe ici — messages, réactions, corrections, suppressions
        // — leur parvient tel quel ; rien de ce qui passe ailleurs
        // (`broadcast_all`, `send_to`) ne les atteint jamais. C'est ce qui
        // fait qu'un invité ne voit que son salon.
        self.portes.diffuser(channel, &line);
    }

    /// Le complément de `broadcast` : à tous ceux qui **peuvent voir** le
    /// salon mais ne l'ont pas ouvert — de quoi leur poser une pastille,
    /// jamais un message dans le mauvais fil. L'auteur, s'il lit ailleurs,
    /// est écarté aussi : on ne se signale pas à soi-même.
    ///
    /// Même règle de visibilité que `broadcast`, évaluée par destinataire,
    /// verrou relâché : `can_view` reprend la table des connectés.
    pub fn broadcast_visible_sauf_lecteurs(
        &self,
        channel: ChannelId,
        except: Option<UserId>,
        msg: &ServerMsg,
    ) {
        let Some(line) = encode(msg) else { return };
        // Appareil par appareil : le téléphone d'un compte qui lit ce salon
        // sur son PC reçoit sa pastille.
        let targets: Vec<UserId> = {
            let users = self.users.lock().unwrap();
            users
                .iter()
                .filter(|(id, u)| {
                    u.liens.iter().any(|l| l.channel != Some(channel)) && Some(**id) != except
                })
                .map(|(id, _)| *id)
                .collect()
        };
        for id in targets {
            if !self.can_view(id, channel) {
                continue;
            }
            let users = self.users.lock().unwrap();
            if let Some(u) = users.get(&id) {
                for l in u.liens.iter().filter(|l| l.channel != Some(channel)) {
                    let _ = l.tx.send_line(&line);
                }
            }
        }
    }

    /// Un message vient d'être écrit dans un salon : aux lecteurs le `Chat`,
    /// aux autres voyants le `Nouveau` — les deux moitiés du même événement.
    pub fn diffuser_message(&self, channel: ChannelId, rec: &ki_protocol::ChatRecord) {
        self.broadcast(
            channel,
            None,
            &ServerMsg::Chat {
                user_id: rec.user_id,
                username: rec.username.clone(),
                text: rec.text.clone(),
                ts: rec.ts,
                reply_to: rec.reply_to.clone(),
                channel,
                partie: rec.partie.clone(),
                soiree: rec.soiree.clone(),
            },
        );
        // L'auteur d'un message est par construction dans le salon (il y
        // écrit) ; le serveur (identifiant 0) n'est nulle part, et 0 n'est
        // le compte de personne : l'exception ne coûte rien dans les deux cas.
        self.broadcast_visible_sauf_lecteurs(
            channel,
            Some(rec.user_id),
            &ServerMsg::Nouveau {
                channel,
                user_id: rec.user_id,
                username: rec.username.clone(),
                text: rec.text.clone(),
                ts: rec.ts,
            },
        );
    }

    /// Envoie un message à tous les clients connectés, salon ou pas.
    ///
    /// Une sérialisation, N dépôts. C'est la diffusion la plus chère du
    /// serveur — le roster part par ici à chaque connexion, déconnexion,
    /// entrée et sortie de vocal — et elle coûtait, à trente connectés,
    /// trente copies profondes de la liste plus trente sérialisations du même
    /// contenu. Mesuré : 214,5 µs, contre 7,2 µs ainsi.
    pub fn broadcast_all(&self, msg: &ServerMsg) {
        let Some(line) = encode(msg) else { return };
        let users = self.users.lock().unwrap();
        for u in users.values() {
            u.envoyer_ligne(&line);
        }
    }

    /// Envoie un message à tous ceux qui sont dans ce salon vocal — le
    /// public d'une diffusion, typiquement.
    pub fn broadcast_vocal(&self, channel: ChannelId, msg: &ServerMsg) {
        let Some(line) = encode(msg) else { return };
        let users = self.users.lock().unwrap();
        for u in users.values().filter(|u| u.voice == Some(channel)) {
            u.envoyer_ligne(&line);
        }
    }

    /// Envoie un message à UN connecté — le streamer à qui l'on demande une
    /// trame clé, typiquement.
    pub fn send_to(&self, user_id: UserId, msg: &ServerMsg) {
        let Some(line) = encode(msg) else { return };
        let users = self.users.lock().unwrap();
        if let Some(u) = users.get(&user_id) {
            u.envoyer_ligne(&line);
        }
    }

    /// La page VALORANT se montre, ou ne se montre plus, sur la connexion
    /// `jeton` de ce compte.
    pub fn suivre_valorant(&self, user_id: UserId, jeton: u64, oui: bool) {
        if let Some(l) = self.users.lock().unwrap().get_mut(&user_id).and_then(|u| u.lien_mut(jeton)) {
            l.suit_valorant = oui;
        }
    }

    /// Des fiches VALORANT ont changé : à dire à ceux qui suivent, au
    /// prochain passage de [`AppState::dire_valorant`].
    pub fn valorant_a_change(&self) {
        self.avis_valorant.lock().unwrap().noter();
    }

    /// À appeler régulièrement : s'il y a du neuf et que le dernier avis
    /// est assez loin, prévient les connexions qui suivent la page
    /// VALORANT — elles seules. Rend le nombre de connexions prévenues.
    pub fn dire_valorant(&self) -> usize {
        let neuf = {
            let mut avis = self.avis_valorant.lock().unwrap();
            let neuf = avis.a_dire(Instant::now());
            if !neuf && !avis.a_retenu() {
                return 0;
            }
            neuf
        };
        let Some(line) = encode(&ServerMsg::ValorantChange) else { return 0 };
        // Toujours `users` puis l'avis : rien ne les prend dans l'autre ordre.
        let users = self.users.lock().unwrap();
        let mut avis = self.avis_valorant.lock().unwrap();
        avis.retenus.retain(|id| users.contains_key(id));
        let mut prevenues = 0;
        for (id, u) in users.iter() {
            let suit = u.liens.iter().any(|l| l.suit_valorant);
            let en_partie = u
                .jeu
                .as_ref()
                .is_some_and(|j| matches!(j.etat, ki_protocol::JeuEtat::EnJeu | ki_protocol::JeuEtat::PreGame));
            if avis.pour(neuf, *id, suit, en_partie) {
                for l in u.liens.iter().filter(|l| l.suit_valorant) {
                    let _ = l.tx.send_line(&line);
                    prevenues += 1;
                }
            }
        }
        prevenues
    }

    /// Un message en deux versions : `recent` aux connexions qui parlent le
    /// protocole `depuis` ou plus, `ancien` aux autres.
    pub fn send_to_selon_protocole(&self, user_id: UserId, depuis: u32, recent: &ServerMsg, ancien: &ServerMsg) {
        let users = self.users.lock().unwrap();
        let Some(u) = users.get(&user_id) else { return };
        let (mut ligne_recente, mut ligne_ancienne) = (None, None);
        for l in &u.liens {
            let (ligne, msg) =
                if l.protocole >= depuis { (&mut ligne_recente, recent) } else { (&mut ligne_ancienne, ancien) };
            if ligne.is_none() {
                *ligne = Some(encode(msg));
            }
            if let Some(Some(ligne)) = ligne {
                let _ = l.tx.send_line(ligne);
            }
        }
    }

    /// Le membre `user_id` est parti (son dernier appareil) : ses demandes
    /// d'aide finissent, et celles qu'on lui adressait sans qu'il les ait
    /// prises. Les autres l'apprennent.
    pub fn fin_des_aides(&self, user_id: UserId) {
        for (session, s) in self.aide.sur_depart(user_id) {
            let raison = if s.aide == user_id {
                format!("{} s'est déconnecté", s.aide_nom)
            } else {
                s.raison_de_fin(user_id)
            };
            self.audit.record("aide.fin", &s.aide_nom, &s.depanneur_nom, &raison);
            let fin = ServerMsg::AideFinie { session, raison };
            self.send_to(s.aide, &fin);
            self.send_to(s.depanneur, &fin);
        }
    }

    /// Termine la diffusion éventuelle de ce compte et le retire de tous les
    /// publics. Toutes les sorties de salon vocal passent ici — sortie
    /// volontaire, changement de salon, déplacement par un modérateur,
    /// accès retiré, déconnexion — une seule vérité de démontage : une
    /// diffusion appartient à un salon, et on ne regarde que celles du sien.
    ///
    /// Le changement de salon et le déplacement n'y passaient pas : un membre
    /// retiré d'un salon privé gardait l'image et le son du jeu, et un
    /// streamer déplacé diffusait toujours vers son ancien salon.
    pub fn fin_de_streams(&self, user_id: UserId) {
        // Le spectateur retiré l'apprend : sans ça, sa fenêtre restait figée
        // sur la dernière image, sans explication.
        for stream_id in self.streams.drop_viewer_everywhere(user_id) {
            self.send_to(
                user_id,
                &ServerMsg::WatchDenied {
                    stream_id,
                    reason: "tu n'es plus dans le salon de cette diffusion".into(),
                },
            );
        }
        self.arreter_diffusion(user_id);
    }

    /// Termine la diffusion de ce compte, s'il en a une — et rien d'autre.
    /// L'arrêt volontaire d'une diffusion passait par [`Self::fin_de_streams`]
    /// et coupait du même coup les diffusions que l'on regardait.
    pub fn arreter_diffusion(&self, user_id: UserId) {
        if let Some(stream_id) = self.streams.stop_by_user(user_id) {
            {
                let mut users = self.users.lock().unwrap();
                if let Some(u) = users.get_mut(&user_id) {
                    u.streaming = None;
                }
            }
            self.broadcast_all(&ServerMsg::StreamStopped { stream_id });
            self.broadcast_member(user_id);
        }
    }

    /// Comme `broadcast_all`, mais sans renvoyer à l'émetteur : celui-ci
    /// connaît déjà son propre état, sans aller-retour réseau.
    pub fn broadcast_all_except(&self, except: UserId, msg: &ServerMsg) {
        let Some(line) = encode(msg) else { return };
        let users = self.users.lock().unwrap();
        for (id, u) in users.iter() {
            if *id != except {
                u.envoyer_ligne(&line);
            }
        }
    }

    /// Tout le monde sur le serveur, avec son salon vocal éventuel et
    /// l'empreinte de sa photo (la vignette se demande à part).
    ///
    /// La liste est celle du **serveur**, plus celle d'un salon : on veut
    /// voir qui est là, y compris ceux qui ne sont dans aucun vocal.
    /// La fiche d'**une** personne connectée, telle qu'elle apparaît dans la
    /// liste des membres.
    ///
    /// `None` si elle n'est plus connectée : l'appelant diffuse alors la liste
    /// complète, qui la fera basculer hors ligne — c'est un cas rare, et
    /// reconstruire une fiche « hors ligne » ici demanderait de reprendre le
    /// magasin de comptes pour rien.
    pub fn member_of(&self, user_id: UserId) -> Option<Member> {
        // Relu avant de prendre le verrou des connectés : l'ordre inverse
        // ferait attendre le magasin de comptes derrière celui-ci, qui est
        // sur le chemin de tout.
        let avatar = ki_protocol::avatar_hash(self.accounts.avatar_of(user_id).as_deref());
        let users = self.users.lock().unwrap();
        let u = users.get(&user_id)?;
        Some(Member {
            user_id,
            username: u.username.clone(),
            speaking: u.speaking,
            muted: u.muted,
            streaming: u.streaming,
            jeu: u.jeu.clone(),
            riot_id: self.valorant.riot_id(user_id),
            rang_valorant: self.valorant.rang(user_id),
            compte_joue: u.compte_joue.clone(),
            force_muted: u.force_muted,
            force_deafened: u.force_deafened,
            admin: u.admin,
            avatar,
            voice: u.voice,
            roles: u.roles.clone(),
            color: u.color,
            rank: u.rank,
            online: true,
            invite: false,
            mobile: u.mobile(),
        })
    }

    /// Diffuse le changement d'**un** membre, ou la liste entière s'il vient
    /// de se déconnecter (son état ne se déduit plus des connectés).
    /// Un message du serveur lui-même dans un salon — le fil de jeu. Ni
    /// permission ni budget : c'est le serveur qui parle, sous un pseudo
    /// réservé et l'identifiant 0, qu'aucun compte ne porte. Un salon
    /// disparu ou non textuel avale le message sans bruit.
    pub fn poster_systeme(&self, channel: ChannelId, username: &str, text: &str) {
        self.poster(channel, 0, username, text);
    }

    /// Poste un message au nom d'un membre — le partage d'un clip, une fois
    /// le fichier reçu. Le texte est déjà nettoyé (`clean_chat`) ; salon,
    /// visibilité et permission ont été vérifiés par l'appelant.
    /// Rend l'horodatage du message — sa clé dans le salon, pour l'effacer
    /// avec le clip ; 0 si le salon n'est pas textuel.
    pub fn poster_membre(&self, channel: ChannelId, user_id: UserId, username: &str, text: &str) -> u64 {
        self.poster(channel, user_id, username, text)
    }

    fn poster(&self, channel: ChannelId, user_id: UserId, username: &str, text: &str) -> u64 {
        let textuel = self
            .channels
            .list()
            .iter()
            .any(|c| c.id == channel && c.kind == ki_protocol::ChannelKind::Text);
        if !textuel {
            return 0;
        }
        let maintenant = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let ts = self.history.unique_ts(channel, maintenant);
        let rec = ki_protocol::ChatRecord {
            user_id,
            username: username.to_string(),
            text: text.to_string(),
            ts,
            reply_to: None,
            reactions: Vec::new(),
            edited: false,
            partie: None,
            soiree: None,
        };
        self.history.append(channel, &rec);
        self.diffuser_message(channel, &rec);
        ts
    }

    pub fn broadcast_member(&self, user_id: UserId) {
        match self.member_of(user_id) {
            Some(member) => self.broadcast_all(&ServerMsg::MemberUpdate { member }),
            None => self.broadcast_all(&ServerMsg::Members {
                members: self.roster(),
            }),
        }
    }

    pub fn roster(&self) -> Vec<Member> {
        let avatars = self.accounts.avatar_hashes();
        let connected: std::collections::HashSet<UserId> = {
            let users = self.users.lock().unwrap();
            users.keys().copied().collect()
        };
        let users = self.users.lock().unwrap();
        let mut members: Vec<Member> = users
            .iter()
            .map(|(id, u)| Member {
                user_id: *id,
                username: u.username.clone(),
                speaking: u.speaking,
                muted: u.muted,
                streaming: u.streaming,
                jeu: u.jeu.clone(),
                riot_id: self.valorant.riot_id(*id),
                rang_valorant: self.valorant.rang(*id),
                compte_joue: u.compte_joue.clone(),
                force_muted: u.force_muted,
                force_deafened: u.force_deafened,
                admin: u.admin,
                avatar: avatars.get(id).cloned(),
                voice: u.voice,
                roles: u.roles.clone(),
                color: u.color,
                rank: u.rank,
                online: true,
                invite: false,
                mobile: u.mobile(),
            })
            .collect();
        drop(users);

        // Les comptes hors ligne (non bannis) complètent le tableau : on voit
        // toute la communauté, pas seulement qui est là en ce moment.
        for account in self.accounts.list(&self.roles) {
            if account.banned || connected.contains(&account.user_id) {
                continue;
            }
            let sanctions = self.accounts.voice_sanctions(&account.username);
            members.push(Member {
                user_id: account.user_id,
                username: account.username,
                speaking: false,
                muted: false,
                streaming: None,
                jeu: None,
                riot_id: self.valorant.riot_id(account.user_id),
                rang_valorant: self.valorant.rang(account.user_id),
                compte_joue: None,
                // Les sanctions d'un compte hors ligne se lisent quand même :
                // elles l'attendent au retour, et le modérateur doit pouvoir
                // les lever sans attendre qu'il revienne.
                force_muted: sanctions.0,
                force_deafened: sanctions.1,
                admin: account.admin,
                avatar: avatars.get(&account.user_id).cloned(),
                voice: None,
                roles: account.roles.clone(),
                color: self.roles.color_of(&account.roles),
                rank: account.rank,
                online: false,
                invite: false,
                mobile: false,
            });
        }
        // `cached` et non `sort_by_key` : la clé est une String, donc une
        // allocation. `sort_by_key` la recalculerait à chaque comparaison —
        // O(n log n) allocations pour trier un roster diffusé à chaque
        // entrée et sortie de vocal. Ici, une par membre.
        members.sort_by_cached_key(|m| m.username.to_lowercase());
        // Le bot musique, membre virtuel du salon où il joue : chacun le
        // voit, le règle et le coupe comme un membre.
        let musique = self.musique.etat();
        if let Some(salon) = musique.salon {
            members.push(Member {
                user_id: ki_protocol::MUSIQUE_ID,
                username: ki_protocol::MUSIQUE_NOM.to_string(),
                speaking: musique.lecture && musique.en_cours.is_some(),
                muted: false,
                streaming: None,
                jeu: None,
                riot_id: None,
                rang_valorant: None,
                compte_joue: None,
                force_muted: false,
                force_deafened: false,
                admin: false,
                avatar: None,
                voice: Some(salon),
                roles: Vec::new(),
                online: true,
                color: None,
                rank: 0,
                invite: false,
                mobile: false,
            });
        }
        // Les invités web, en ligne le temps d'une porte : les membres les
        // voient dans la liste, à part. Ils ne sont jamais dans `users` —
        // pas de connexion QUIC, pas de rôle, pas de permission.
        members.extend(self.portes.membres());
        members
    }

    /// Identité liée à un jeton de session (authentification des uploads HTTP).
    pub fn user_by_voice_token(&self, token: u64) -> Option<(UserId, String)> {
        let users = self.users.lock().unwrap();
        users
            .iter()
            .find(|(_, u)| u.lien(token).is_some())
            .map(|(id, u)| (*id, u.username.clone()))
    }

    /// Ferme **une** connexion du compte, identifiée par son jeton ; les
    /// autres appareils restent connectés.
    ///
    /// Sans cette garde, la tâche d'une connexion morte évincerait en
    /// s'achevant la session qui vient de la remplacer : on se reconnecte,
    /// et l'ancienne connexion nous éjecte une seconde plus tard.
    pub fn disconnect_session(&self, user_id: UserId, voice_token: u64) {
        self.remove_session(user_id, Some(voice_token), 0, "bye");
    }

    /// Met fin à la session en disant pourquoi, **dans la fermeture QUIC
    /// elle-même** : `code` est l'un des `ki_protocol::FERMETURE_*`, et
    /// `motif` le texte que le client montrera.
    ///
    /// Le motif partait auparavant dans la file d'envoi, et la connexion se
    /// fermait dans la foulée : la ligne n'était jamais écrite. Le client ne
    /// voyait qu'une coupure, se reconnectait dans la seconde — et une
    /// expulsion ne durait qu'une seconde.
    ///
    /// Son jeu, s'il en a un d'ouvert, est coupé de même — y compris quand
    /// son ki-chat, lui, n'est plus connecté.
    pub fn congedier(&self, user_id: UserId, code: u32, motif: &str) {
        self.remove_session(user_id, None, code, motif);
        crate::jeux::couper(self, user_id, None);
    }

    fn remove_session(&self, user_id: UserId, only_if_token: Option<u64>, code: u32, motif: &str) {
        // La fiche est prise **avant** tout verrouillage, et pour deux
        // raisons. D'abord parce qu'une fois la personne retirée de la table
        // des connectés, on ne saurait plus reconstruire ses rôles ni sa
        // couleur sans reprendre le magasin de comptes. Ensuite parce que
        // `member_of` prend lui-même le verrou des connectés : l'appeler en le
        // tenant déjà serait un interblocage.
        let partant = self.member_of(user_id);
        // Les salons que lisaient les connexions fermées : leurs invités web,
        // s'il en a, sauront qu'il n'y est plus.
        let salons_lus: Vec<ChannelId>;
        // Il lui reste un autre appareil : le compte reste en ligne.
        let reste;
        // La connexion fermée portait sa voix.
        let voix_perdue;
        {
            let mut users = self.users.lock().unwrap();
            let Some(u) = users.get_mut(&user_id) else { return };
            let fermes: Vec<Lien> = match only_if_token {
                // Une session plus récente l'a déjà remplacée : rien à faire.
                Some(t) => match u.liens.iter().position(|l| l.jeton == t) {
                    Some(i) => vec![u.liens.remove(i)],
                    None => return,
                },
                None => std::mem::take(&mut u.liens),
            };
            salons_lus = fermes.iter().filter_map(|l| l.channel).collect();
            voix_perdue = u.voix_par.is_some_and(|j| fermes.iter().any(|l| l.jeton == j));
            for l in &fermes {
                // quinn tronque au besoin un motif trop long pour tenir dans
                // un paquet : le client le relit sans exiger d'UTF-8 entier.
                l.conn.close(code.into(), motif.as_bytes());
            }
            reste = !u.liens.is_empty();
            if reste {
                if voix_perdue {
                    u.voice = None;
                    u.voix_par = None;
                    u.speaking = false;
                }
            } else if let Some(parti) = users.remove(&user_id) {
                // Ses budgets l'attendent : se reconnecter ne les remet pas à
                // neuf.
                self.garder_budgets(
                    user_id,
                    BudgetsGardes {
                        chat: parti.chat_budget,
                        reactions: parti.reaction_budget,
                        vocal: parti.voice_budget,
                        mdp: parti.mdp_budget,
                        photo: parti.photo_budget,
                        riot: parti.riot_budget,
                        recherche_en_cours: parti.recherche_en_cours,
                        quand: Instant::now(),
                    },
                );
            }
        }
        for salon in salons_lus {
            crate::porte::presents_changes(self, salon);
        }
        if reste {
            // Un appareil de moins. S'il portait la voix, le compte sort du
            // vocal (sa diffusion avec) ; dans tous les cas sa fiche change,
            // ne serait-ce que le badge mobile.
            if voix_perdue {
                self.fin_de_streams(user_id);
                self.rebuild_voice_routes();
            }
            self.broadcast_member(user_id);
            return;
        }
        // Sa diffusion éventuelle s'éteint avec lui, et il quitte les
        // publics qu'il suivait. APRÈS la garde du jeton : une session
        // supplantée par une reconnexion ne doit pas tuer le stream de la
        // nouvelle.
        self.fin_de_streams(user_id);
        self.rebuild_voice_routes();
        self.fin_des_aides(user_id);
        // La liste du serveur change pour tout le monde — mais une seule
        // fiche a bougé : celle qui vient de passer hors ligne. Le compte
        // reste dans la liste, éteint, comme le ferait un roster complet.
        self.broadcast_all(&ServerMsg::UserLeft { user_id });
        match partant {
            Some(mut member) => {
                member.online = false;
                member.voice = None;
                member.speaking = false;
                member.muted = false;
                member.streaming = None;
                self.broadcast_all(&ServerMsg::MemberUpdate { member });
            }
            // Fiche introuvable : on retombe sur la liste entière plutôt que
            // de laisser quelqu'un affiché en ligne alors qu'il est parti.
            None => self.broadcast_all(&ServerMsg::Members {
                members: self.roster(),
            }),
        }
    }
}

pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un serveur sur un dossier jetable.
    fn serveur(nom: &str) -> AppState {
        let dir = std::env::temp_dir().join(format!("ki-state-{nom}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let quota = crate::files::Quota { max_bytes: 0, ttl_days: 0 };
        AppState::new("changeme".into(), dir.to_str().unwrap(), quota, quota, 512).unwrap()
    }

    /// Le mot de passe d'un vocal ne se devine pas à l'usure : au dixième
    /// faux, ce membre n'essaie plus ce verrou — même avec le bon —, le
    /// journal le dit une fois, et les autres ne sont pas touchés.
    #[test]
    fn un_verrou_vocal_ne_se_devine_pas_a_l_usure() {
        let state = serveur("verrou");
        let salon = state.creer_salon("Soirée", ki_protocol::ChannelKind::Voice, None, None).unwrap().id;
        let poser = || {
            state.voice_locks.lock().unwrap().insert(
                salon,
                VoiceLock {
                    password: "4821".into(),
                    expires_at: Instant::now() + std::time::Duration::from_secs(600),
                    par: 1,
                    essais: HashMap::new(),
                },
            );
        };
        poser();
        assert_eq!(state.check_voice_lock(7, salon, None), Err(false), "sans mot de passe : on le demande");
        // Un faux, puis le bon : l'ardoise s'efface.
        assert_eq!(state.check_voice_lock(7, salon, Some("0000")), Err(true));
        assert_eq!(state.check_voice_lock(7, salon, Some("4821")), Ok(()));
        for essai in 0..ESSAIS_DE_VERROU {
            assert_eq!(state.check_voice_lock(7, salon, Some(&format!("{essai:04}"))), Err(true));
        }
        assert_eq!(state.check_voice_lock(7, salon, Some("4821")), Err(true), "le bon ne passe plus");
        assert_eq!(state.check_voice_lock(8, salon, Some("4821")), Ok(()), "un autre membre entre");
        let journal = state.audit.recent(5);
        let dites: Vec<_> = journal.iter().filter(|r| r.detail.contains("mots de passe faux")).collect();
        assert_eq!(dites.len(), 1, "dit une fois : {journal:?}");
        assert_eq!((dites[0].action.as_str(), dites[0].target.as_str()), ("channel.voice_password", "Soirée"));
        // Reposé, le verrou repart de zéro pour tout le monde.
        poser();
        assert_eq!(state.check_voice_lock(7, salon, Some("4821")), Ok(()));
    }

    /// Les budgets anti-abus d'un compte l'attendent d'une connexion à
    /// l'autre : se reconnecter ne les remet pas à neuf.
    #[test]
    fn les_budgets_survivent_a_la_reconnexion() {
        let state = serveur("budgets");
        assert!(state.reprendre_budgets(7).is_none(), "jamais vu : des budgets neufs");
        let mut budgets = BudgetsGardes::neufs();
        // Les trois photos de la rafale sont parties.
        while budgets.photo.take() {}
        budgets.recherche_en_cours.store(true, std::sync::atomic::Ordering::SeqCst);
        state.garder_budgets(7, budgets);
        let mut rendus = state.reprendre_budgets(7).expect("gardés pour son retour");
        assert!(!rendus.photo.take(), "le seau des photos est toujours vide");
        assert!(rendus.chat.take(), "celui du chat n'avait pas servi");
        assert!(rendus.recherche_en_cours.load(std::sync::atomic::Ordering::SeqCst), "sa recherche en cours le reste");
        assert!(state.reprendre_budgets(7).is_none(), "rendus une fois");
        assert!(state.reprendre_budgets(8).is_none());
    }

    /// Les avis VALORANT se regroupent : rien à dire, rien ne part ; un
    /// changement part aussitôt ; ceux qui suivent de près attendent
    /// l'écart, et partent en un seul avis.
    #[test]
    fn les_avis_valorant_se_regroupent() {
        let t0 = Instant::now();
        let s = std::time::Duration::from_secs;
        let mut avis = AvisValorant::new();
        assert!(!avis.a_dire(t0), "rien n'a changé");
        avis.noter();
        assert!(avis.a_dire(t0), "le premier changement part tout de suite");
        assert!(!avis.a_dire(t0 + s(1)), "déjà dit");
        // Quatre autres fiches de la même partie, dans les secondes qui
        // suivent : un seul avis, à l'écart.
        for k in 1..=4 {
            avis.noter();
            assert!(!avis.a_dire(t0 + s(k)), "trop tôt après le premier");
        }
        assert!(avis.a_dire(t0 + AvisValorant::ECART), "tout ce qui s'est noté part d'un coup");
        assert!(!avis.a_dire(t0 + AvisValorant::ECART + s(60)), "et rien ne reste à dire");
    }

    /// En partie, l'avis attend : il part quand le joueur revient aux menus,
    /// une seule fois. Celui qui ne suit pas la page n'est jamais prévenu.
    #[test]
    fn un_avis_attend_la_fin_de_la_partie() {
        let mut avis = AvisValorant::new();
        assert!(avis.pour(true, 1, true, false), "aux menus : prévenu tout de suite");
        assert!(!avis.pour(true, 2, true, true), "en partie : retenu");
        assert!(avis.a_retenu());
        assert!(!avis.pour(false, 2, true, true), "toujours en partie");
        assert!(avis.pour(false, 2, true, false), "revenu aux menus : prévenu");
        assert!(!avis.pour(false, 2, true, false), "une seule fois");
        assert!(!avis.pour(true, 3, false, true), "ne suit pas la page");
        assert!(!avis.pour(false, 1, true, false), "rien de neuf, rien de retenu");
        assert!(!avis.a_retenu());
    }

    /// Les réactions ont leur budget à elles : une rafale de huit passe,
    /// la neuvième attend, et rien de tout ça ne touche au budget du chat.
    #[test]
    fn les_reactions_ne_puisent_pas_dans_le_budget_du_chat() {
        let mut chat = TokenBucket::default();
        let mut reactions = TokenBucket::reactions();
        // Un message vient de partir, puis un second : le chat est à sec.
        assert!(chat.take() && chat.take() && !chat.take());
        // Réagir reste possible, huit fois d'affilée.
        for n in 1..=8 {
            assert!(reactions.take(), "réaction {n}");
        }
        assert!(!reactions.take(), "la neuvième, dans la même seconde, attend");
        // Et les réactions n'ont rien coûté au chat, qui n'a rien regagné
        // non plus : les deux seaux s'ignorent.
        assert!(!chat.take());
    }

    /// Le `Welcome` le plus lourd que les plafonds permettent — tous les
    /// rôles, tous les salons, aux noms les plus longs en caractères de
    /// quatre octets, le logo le plus gros — tient dans une ligne. Sans ça,
    /// il était jeté en silence et plus personne ne se connectait.
    #[test]
    fn le_welcome_le_plus_lourd_tient_dans_une_ligne() {
        let nom = "🎧".repeat(32);
        let roles = (0..crate::roles::MAX_ROLES as u32)
            .map(|id| ki_protocol::RoleInfo {
                id,
                name: nom.clone(),
                color: Some(0xffffff),
                rank: u16::MAX - 1,
                perms: u64::MAX,
                system: false,
            })
            .collect();
        let channels = (0..crate::channels::MAX_SALONS as u32)
            .map(|id| ChannelInfo {
                id: u32::MAX - id,
                name: nom.clone(),
                kind: ki_protocol::ChannelKind::Voice,
                position: id,
                locked: true,
                allowed_roles: Some((0..10).map(|r| u32::MAX - r).collect()),
                expire_le: Some(u64::MAX),
                debit_hd: Some(u32::MAX),
            })
            .collect();
        let welcome = ServerMsg::Welcome {
            user_id: UserId::MAX,
            voice_token: u64::MAX,
            udp_port: u16::MAX,
            voice_key: "f".repeat(64),
            is_admin: true,
            perms: u64::MAX,
            rank: u16::MAX,
            roles,
            channels,
            server: ki_protocol::ServerInfo {
                name: "🎧".repeat(ki_protocol::MAX_SERVER_NAME),
                icon: Some("A".repeat(ki_protocol::MAX_SERVER_ICON)),
                fil_valorant: Some(u32::MAX),
                musique_membres_ajoutent: true,
                adresse_web: "https://".to_string() + &"x".repeat(ki_protocol::MAX_ADRESSE_WEB),
                theme_impose: Some("nouvel-an".into()),
            },
            portes: true,
            medailles: true,
            choix_medailles: true,
            cartes: true,
            comptes_joues: true,
            journal_parties: true,
            tactique: true,
            jeux: true,
            soiree: true,
            journal_lecture: true,
            suivi_valorant: true,
            matchs_groupe: true,
            claude: true,
            modules: true,
            prives: true,
            streams_multiples: true,
            depannage: Some(ki_protocol::ConfigDepannage { hote: "h".repeat(253), cle: "=".repeat(100) }),
            soirees_prevues: true,
            protocole: ki_protocol::PROTOCOLE,
        };
        assert!(encode(&welcome).is_some(), "le Welcome dépasse MAX_LINE");
        // Le catalogue voyage à part, et le pire tient lui aussi : chaque
        // caractère doublé par l'échappement du JSON.
        let catalogue = ki_protocol::ServerMsg::CatalogueModules {
            catalogue: Some(ki_protocol::CatalogueSigne {
                texte: "\"".repeat(ki_protocol::MAX_CATALOGUE),
                signature: "f".repeat(128),
            }),
        };
        assert!(encode(&catalogue).is_some(), "le catalogue dépasse MAX_LINE");
    }

    fn voix(id: UserId, channel: Option<ChannelId>, muet: bool, sourd: bool) -> Voix<u8> {
        Voix {
            id,
            channel,
            force_muted: muet,
            force_deafened: sourd,
            jeton: id,
            conn: id as u8,
        }
    }

    /// Les deux sanctions vocales s'appliquent par **absence** dans la table,
    /// et il faut que ça reste vrai : c'est ce qui fait qu'elles ne coûtent
    /// rien au relais et qu'aucun client ne les contourne.
    #[test]
    fn les_sanctions_vocales_sortent_de_la_table_de_routage() {
        let Routes { channel_of, peers, .. } = router(vec![
            voix(1, Some(7), false, false), // ordinaire
            voix(2, Some(7), true, false),  // micro coupé
            voix(3, Some(7), false, true),  // sourd
            voix(4, Some(7), true, true),   // les deux
            voix(5, None, false, false),    // pas en vocal du tout
        ]);

        // Micro coupé : aucune destination, donc aucun paquet relayé. C'est
        // l'absence de clé qui fait la sanction, pas un test dans le relais.
        assert!(channel_of.contains_key(&1));
        assert!(
            !channel_of.contains_key(&2),
            "un micro coupé ne route nulle part"
        );
        assert!(
            channel_of.contains_key(&3),
            "être sourd n'empêche pas de parler"
        );
        assert!(!channel_of.contains_key(&4));
        assert!(!channel_of.contains_key(&5), "hors du vocal, rien à router");

        // Sourd : dans aucune liste d'occupants, donc destinataire de rien.
        let salon: Vec<UserId> = peers[&7].iter().map(|(id, _)| *id).collect();
        assert!(salon.contains(&1));
        assert!(salon.contains(&2), "un micro coupé continue d'entendre");
        assert!(!salon.contains(&3), "un sourd ne reçoit rien");
        assert!(!salon.contains(&4));
        assert_eq!(
            peers.len(),
            1,
            "aucun salon fantôme pour qui n'est pas en vocal"
        );
    }

    /// Le plafond mord, et la place se rend toute seule.
    ///
    /// C'est le `Drop` qui compte : la phase d'authentification sort par une
    /// douzaine de chemins — pseudo invalide, mot de passe trop long, refus du
    /// limiteur, flux fermé — et pas un seul ne doit laisser sa place occupée,
    /// sous peine de fermer le serveur à cette adresse pour de bon.
    #[test]
    fn le_sas_borne_une_adresse_et_rend_les_places() {
        let sas = Arc::new(Sas::default());
        let ip: std::net::IpAddr = "203.0.113.7".parse().unwrap();

        let jetons: Vec<_> = (0..SAS_MAX_PAR_IP).filter_map(|_| sas.entrer(ip)).collect();
        assert_eq!(jetons.len() as u32, SAS_MAX_PAR_IP);
        assert!(sas.entrer(ip).is_none(), "le plafond doit refuser au-delà");

        // Une autre adresse n'est pas concernée : le plafond est par adresse,
        // sans quoi un seul acharné fermerait le serveur à tout le monde.
        let autre: std::net::IpAddr = "198.51.100.1".parse().unwrap();
        assert!(sas.entrer(autre).is_some());

        drop(jetons);
        assert_eq!(sas.en_attente(ip), 0, "la table ne doit rien retenir");
        assert!(sas.entrer(ip).is_some(), "la place est rendue");
    }

    /// Peu de monde : on entre sans rien prouver. Passé quelques places, une
    /// adresse doit montrer qu'elle est la sienne ; et le tout a une fin.
    #[test]
    fn le_sas_demande_une_preuve_quand_il_se_remplit() {
        let sas = Arc::new(Sas::default());
        let adresse = |n: u32| std::net::IpAddr::from(std::net::Ipv4Addr::from_bits(0xc633_6400 + n));
        let entrer = |n, prouvee| match sas.accueillir(adresse(n), prouvee) {
            Accueil::Entrer(jeton) => Ok(jeton),
            Accueil::Prouver => Err("prouver"),
            Accueil::Refuser => Err("refuser"),
        };
        let mut jetons: Vec<_> = (0..SAS_SANS_PREUVE_PAR_IP).map(|_| entrer(0, false).unwrap()).collect();
        assert_eq!(entrer(0, false).err(), Some("prouver"), "cette adresse-ci en a déjà beaucoup");
        jetons.push(entrer(0, true).unwrap());
        // Les autres entrent encore sans preuve, jusqu'à ce que le sas entier
        // se remplisse.
        let mut n = 1;
        while (jetons.len() as u32) < SAS_SANS_PREUVE {
            jetons.push(entrer(n, false).unwrap());
            n += 1;
        }
        assert_eq!(entrer(n, false).err(), Some("prouver"));
        while (jetons.len() as u32) < SAS_MAX {
            jetons.push(entrer(n, true).unwrap());
            n += 1;
        }
        assert_eq!(entrer(n, true).err(), Some("refuser"), "plein pour tout le monde");
        jetons.pop();
        assert!(entrer(n, true).is_ok(), "une place rendue se reprend");
        drop(jetons);
        assert!(entrer(n, false).is_ok(), "vide, il ne demande plus rien");
    }

    /// Une douzaine d'adresses prennent tout ce qu'elles peuvent : il reste
    /// de la place pour les autres, un foyer entier compris.
    #[test]
    fn un_sas_assiege_garde_des_places() {
        let sas = Arc::new(Sas::default());
        let adresse = |n: u32| std::net::IpAddr::from(std::net::Ipv4Addr::from_bits(0xc633_6400 + n));
        let normal = std::time::Duration::from_secs(10);
        let premier = sas.entrer(adresse(0)).unwrap();
        assert_eq!(premier.delai(normal), normal);
        let mut tenues = Vec::new();
        for n in 0..12 {
            while let Some(jeton) = sas.entrer(adresse(n)) {
                tenues.push(jeton);
            }
        }
        assert!((tenues.len() as u32) < SAS_MAX * 3 / 4, "{} places prises", tenues.len());
        assert_eq!(premier.delai(normal), DELAI_SERRE, "et elles se rendent plus vite");
        let foyer: Vec<_> = (0..SAS_PART_SERREE).map(|_| sas.entrer(adresse(99)).unwrap()).collect();
        assert!(sas.entrer(adresse(99)).is_none(), "mais pas davantage");
        // L'assaut passé, chacun retrouve sa part entière.
        drop(tenues);
        assert_eq!(foyer[0].delai(normal), normal);
        let encore: Vec<_> = std::iter::from_fn(|| sas.entrer(adresse(99))).collect();
        assert_eq!((foyer.len() + encore.len()) as u32, SAS_MAX_PAR_IP);
    }

    /// Deux adresses du même foyer IPv6 comptent pour une.
    #[test]
    fn le_sas_compte_une_ipv6_par_foyer() {
        let sas = Arc::new(Sas::default());
        let _jeton = sas.entrer("2001:db8:1:2::7".parse().unwrap()).unwrap();
        assert_eq!(sas.en_attente("2001:db8:1:2:aaaa::1".parse().unwrap()), 1);
        assert_eq!(sas.en_attente("2001:db8:1:3::7".parse().unwrap()), 0);
        let _v4 = sas.entrer("::ffff:203.0.113.7".parse().unwrap()).unwrap();
        assert_eq!(sas.en_attente("203.0.113.7".parse().unwrap()), 1);
    }

    /// Médailles et journal des parties, redits à chaque connexion, vidaient
    /// le budget du chat : le premier message écrit dans la seconde était
    /// refusé. Ils ont leur budget, et le chat garde le sien entier.
    #[test]
    fn les_choix_de_connexion_ne_prennent_rien_au_chat() {
        let mut chat = TokenBucket::default();
        let mut choix = TokenBucket::des_choix();
        // Les deux annonces de l'arrivée.
        assert!(choix.take() && choix.take());
        // Le premier message passe, et celui d'après aussi.
        assert!(chat.take() && chat.take());
        // Un client qui redirait ses choix en rafale, lui, est arrêté.
        assert!(choix.take() && choix.take());
        assert!(!choix.take());
    }

    /// Le flux de contrôle entier est désormais borné en débit, et pas
    /// seulement le chat : une rafale normale doit passer, un flot doit être
    /// coupé, et la réserve doit se reconstituer avec le temps.
    #[test]
    fn the_control_budget_absorbs_a_burst_but_stops_a_flood() {
        let mut budget = TokenBucket::new(100.0, 200.0);
        // La rafale tolérée passe en entier.
        for i in 0..200 {
            assert!(
                budget.take(),
                "le message {i} de la rafale aurait dû passer"
            );
        }
        // Au-delà, tout de suite après, c'est refusé.
        assert!(!budget.take(), "un flot ininterrompu doit être coupé");

        // La réserve se reconstitue : après 100 ms à 50 jetons/s, ~5 jetons.
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(
            budget.take(),
            "la réserve doit se reconstituer avec le temps"
        );

        // Le budget du chat : deux messages d'un coup, pas trois — le
        // troisième attend la cadence d'un toutes les 1,5 s.
        let mut chat = TokenBucket::default();
        assert!(chat.take());
        assert!(chat.take());
        assert!(!chat.take(), "le troisième message d'affilée doit attendre");
    }

    /// La comparaison du mot de passe de salon doit rendre le bon verdict —
    /// et surtout ne pas s'arrêter au premier octet différent, sans quoi le
    /// temps de réponse laisserait deviner le secret caractère par caractère.
    #[test]
    fn voice_secrets_compare_without_leaking_their_length() {
        assert!(secret_eq("hunter2", "hunter2"));
        assert!(!secret_eq("hunter2", "hunter3"));
        // Longueurs différentes : refusé, jamais un préfixe accepté.
        assert!(!secret_eq("hunter", "hunter2"));
        assert!(!secret_eq("hunter2", "hunter"));
        // Le vide ne passe pas pour un joker.
        assert!(!secret_eq("", "hunter2"));
        assert!(secret_eq("", ""));
        // Différence sur le dernier octet : le pliage doit la voir.
        assert!(!secret_eq("aaaaaaab", "aaaaaaaa"));
        // ...et sur le premier, tout autant.
        assert!(!secret_eq("baaaaaaa", "aaaaaaaa"));
    }
}
