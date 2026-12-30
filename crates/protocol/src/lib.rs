//! Protocole partagé ki-chat : messages de contrôle (JSON, une ligne par
//! message sur le flux QUIC fiable) et format des paquets voix (datagrammes
//! QUIC, binaire).

use std::collections::BTreeMap;

pub mod markup;
pub mod rendu_html;
mod soirees;
pub use soirees::*;
pub mod voeux;

use serde::{Deserialize, Serialize};

pub type UserId = u64;
pub type ChannelId = u32;
pub type RoleId = u32;

/// Ensemble de permissions.
///
/// Un `u64` nu plutôt qu'un type dédié : aucune dépendance nouvelle, et
/// surtout un client d'une version antérieure ignore simplement les bits
/// qu'il ne connaît pas, au lieu d'échouer à désérialiser.
pub type Perms = u64;

/// Les permissions, une par bit.
fn default_true() -> bool {
    true
}

/// Pour ne pas écrire un drapeau à faux dans chaque ligne de journal.
fn is_false(b: &bool) -> bool {
    !*b
}

/// Pour ne pas écrire un compteur nul.
fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

fn is_zero_u8(n: &u8) -> bool {
    *n == 0
}

pub mod perm {
    pub const VIEW_CHANNEL: u64 = 1 << 0;
    pub const SEND_MESSAGE: u64 = 1 << 1;
    pub const CONNECT_VOICE: u64 = 1 << 2;
    pub const UPLOAD_FILE: u64 = 1 << 3;
    pub const CREATE_INVITE: u64 = 1 << 4;
    pub const MANAGE_INVITES: u64 = 1 << 5;
    pub const KICK: u64 = 1 << 6;
    pub const BAN: u64 = 1 << 7;
    pub const RESET_PASSWORD: u64 = 1 << 8;
    pub const MANAGE_CHANNELS: u64 = 1 << 9;
    pub const MANAGE_ROLES: u64 = 1 << 10;
    pub const MANAGE_SERVER: u64 = 1 << 11;
    pub const VIEW_AUDIT_LOG: u64 = 1 << 12;
    /// Couper le micro de quelqu'un, ou le rendre sourd, **côté serveur**.
    ///
    /// À ne pas confondre avec le micro qu'on coupe soi-même : celui-ci est
    /// une sanction, elle survit à la reconnexion et le client ne peut pas la
    /// contourner — c'est le relais qui la fait respecter.
    pub const MUTE_MEMBERS: u64 = 1 << 13;
    /// Déplacer quelqu'un d'un salon vocal à un autre, ou l'en sortir.
    pub const MOVE_MEMBERS: u64 = 1 << 14;
    /// Supprimer les messages **des autres**. Les siens, chacun peut.
    pub const DELETE_MESSAGES: u64 = 1 << 15;
    /// Piloter le bot musique : lecture, file d'attente, volume global.
    pub const CONTROL_MUSIC: u64 = 1 << 16;
    /// Recevoir les demandes d'aide et prendre la main à distance (RustDesk)
    /// sur le PC de qui l'a demandé — avec son accord, à chaque fois.
    pub const DEPANNER: u64 = 1 << 17;
    /// Tout permis. Placé au bit de poids fort pour que les permissions
    /// futures remplissent le bas sans jamais entrer en collision.
    pub const ADMINISTRATOR: u64 = 1 << 63;

    /// Ce que reçoit tout membre, même sans rôle attribué.
    pub const DEFAULT: u64 =
        VIEW_CHANNEL | SEND_MESSAGE | CONNECT_VOICE | UPLOAD_FILE;

    /// Ce qui ne s'accorde jamais à `@everyone`.
    ///
    /// Ces permissions n'existent que pour distinguer une autorité d'une
    /// autre : les donner à tout le monde ne promeut personne, ça met le
    /// serveur à plat. Et l'on ne pourrait pas revenir en arrière — le rôle
    /// par défaut est au rang zéro, or l'on n'édite qu'un rôle strictement
    /// sous son propre rang. La règle vit ici pour que le serveur la fasse
    /// respecter et que l'interface cesse de proposer ce qui sera refusé.
    pub const NOT_FOR_EVERYONE: u64 = ADMINISTRATOR
        | DEPANNER
        | CONTROL_MUSIC
        | MANAGE_ROLES
        | MANAGE_CHANNELS
        | MANAGE_SERVER
        | MANAGE_INVITES
        | BAN
        | KICK
        | RESET_PASSWORD
        | MUTE_MEMBERS
        | MOVE_MEMBERS
        | DELETE_MESSAGES;

    /// Liste ordonnée pour l'interface : (bit, intitulé, explication).
    pub const ALL: &[(u64, &str, &str)] = &[
        (VIEW_CHANNEL, "Voir les salons", "lire la liste et l'historique"),
        (SEND_MESSAGE, "Écrire", "envoyer des messages"),
        (CONNECT_VOICE, "Rejoindre le vocal", "entrer dans un salon vocal"),
        (UPLOAD_FILE, "Partager des fichiers", "téléverser images et documents"),
        (CREATE_INVITE, "Créer des invitations", "générer des codes d'accès"),
        (MANAGE_INVITES, "Gérer les invitations", "révoquer les codes des autres"),
        (KICK, "Expulser", "déconnecter quelqu'un, qui peut revenir au bout de 5 minutes"),
        (BAN, "Bannir", "empêcher quelqu'un de revenir"),
        (RESET_PASSWORD, "Réinitialiser les mots de passe", "donner un nouveau mot de passe à quelqu'un, dont la session est coupée"),
        (MANAGE_CHANNELS, "Gérer les salons", "créer, renommer, supprimer, verrouiller — et voir tous les salons, privés compris"),
        (MANAGE_ROLES, "Gérer les rôles", "créer des rôles et les attribuer"),
        (MANAGE_SERVER, "Gérer le serveur", "nom et logo"),
        (VIEW_AUDIT_LOG, "Voir le journal", "consulter les actions d'administration"),
        (MUTE_MEMBERS, "Couper le micro", "faire taire ou rendre sourd, en vocal"),
        (MOVE_MEMBERS, "Déplacer en vocal", "changer quelqu'un de salon vocal, ou l'en sortir"),
        (DELETE_MESSAGES, "Supprimer les messages", "effacer les messages des autres"),
        (CONTROL_MUSIC, "Contrôler la musique", "piloter le bot musique : lecture, file, volume"),
        (DEPANNER, "Dépanner", "recevoir les demandes d'aide et prendre la main sur un PC, avec l'accord de la personne à chaque fois"),
        (ADMINISTRATOR, "Administrateur", "toutes les permissions, présentes et futures"),
    ];

    /// Vrai si `held` accorde `need`.
    ///
    /// `ADMINISTRATOR` court-circuite la vérification de **permission**. Il
    /// ne contourne jamais celle de **rang** : sans cette distinction, un
    /// second administrateur pourrait bannir le propriétaire.
    pub fn has(held: u64, need: u64) -> bool {
        held & ADMINISTRATOR != 0 || held & need == need
    }

    /// Vrai si un rang `actor` peut agir sur un rang `target` : le déplacer,
    /// lui couper le micro, l'expulser, le bannir, toucher à ses rôles — ou
    /// toucher à un rôle de ce rang.
    ///
    /// **Strictement** au-dessus : à rang égal, personne n'agit sur l'autre.
    /// La règle vit ici et nulle part ailleurs, pour que le serveur qui la
    /// fait respecter et les interfaces qui masquent ce qu'il refuserait ne
    /// puissent pas diverger.
    pub fn outranks(actor: u16, target: u16) -> bool {
        target < actor
    }
}

/// Rôles créés au premier démarrage, jamais supprimables.
pub const ROLE_EVERYONE: RoleId = 1;
pub const ROLE_OWNER: RoleId = 2;

/// Messages envoyés par le client au serveur (flux de contrôle, JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    /// Premier message obligatoire. Si le compte n'existe pas, `invite`
    /// (le code d'invitation du serveur) est requis pour le créer.
    Auth {
        username: String,
        password: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invite: Option<String>,
        /// La version du protocole que parle le client ([`PROTOCOLE`]) ; 0
        /// pour un client antérieur.
        #[serde(default)]
        protocole: u32,
        /// D'où l'on se connecte. Un compte peut être ouvert à la fois sur
        /// un PC et sur un téléphone ; absent d'un client antérieur, d'où
        /// le PC par défaut.
        #[serde(default)]
        appareil: Appareil,
        /// La version de l'appli (« 0.2.1 ») : l'administration voit qui
        /// est resté en arrière avant de fermer une porte aux anciennes.
        /// Vide pour un client antérieur.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        version: String,
    },
    /// Ouvrir un salon textuel (ce qu'on lit et où l'on écrit).
    Join { channel: ChannelId },
    /// Fermer le salon textuel courant.
    Leave,
    /// Entrer dans un salon vocal. Se connecter au serveur n'y met plus
    /// personne d'office : on y entre quand on le décide.
    ///
    /// `password` ne sert qu'aux salons verrouillés. Un client d'une version
    /// antérieure n'en envoie pas et se voit refuser l'entrée d'un salon
    /// protégé, ce qui est le comportement voulu.
    JoinVoice {
        channel: ChannelId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<String>,
    },
    /// Sortir du vocal.
    LeaveVoice,
    /// Message texte dans le salon courant, en réponse à un autre ou non.
    Chat {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<MsgRef>,
        /// Le salon voulu, quand ce n'est pas forcément celui qu'on lit : le
        /// lien d'un fichier dont l'envoi a duré des minutes part dans le
        /// salon d'où il a été envoyé — il partait dans celui qu'on lisait à
        /// la fin, un salon privé pouvant fuir ainsi vers #général. `None` :
        /// le salon courant, comme avant ; un serveur antérieur ignore ce
        /// champ.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        salon: Option<ChannelId>,
    },
    /// Poser (`on`) ou retirer sa réaction sur un message du salon courant.
    React { message: MsgRef, emoji: String, on: bool },
    /// Supprimer un message du salon courant : le sien, ou celui d'un autre
    /// avec la permission `DELETE_MESSAGES`.
    DeleteMessage { message: MsgRef },
    /// Modifier un de ses messages du salon courant : le texte remplace
    /// l'ancien chez tout le monde, et le message se dit « modifié ». Les
    /// siens seulement — un modérateur supprime, il ne réécrit pas.
    EditMessage { message: MsgRef, text: String },
    /// Demander l'historique du salon courant.
    History { limit: u32 },
    /// « J'ai lu ce salon jusqu'à `ts` inclus. » Le serveur tient ce repère
    /// par membre et par salon (voir [`ServerMsg::NonLus`]) : il suit d'un
    /// ordinateur à l'autre, et c'est lui qui sait ce qui a été écrit entre
    /// deux sessions.
    ///
    /// `ts` est borné côté serveur au dernier message du salon : un client
    /// ne peut pas « lire l'avenir ». Un client neuf ne l'envoie qu'après
    /// avoir reçu un `NonLus` — preuve que le serveur en face connaît ce
    /// message. Un serveur antérieur répondrait « message invalide ».
    Lu { channel: ChannelId, ts: u64 },
    /// Chercher un texte dans l'historique.
    ///
    /// La casse est ignorée. Le serveur ne cherche que dans les salons que
    /// le demandeur a le droit de lire — sans quoi la recherche deviendrait
    /// le moyen le plus simple de lire un salon privé.
    Search {
        query: String,
        /// `None` = tous les salons visibles. Restreindre coûte moins cher,
        /// et c'est le cas le plus fréquent : on sait dans quel salon on a
        /// vu passer la chose.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<ChannelId>,
        /// Nombre de résultats voulu. Borné par le serveur.
        #[serde(default)]
        limit: u32,
    },
    /// Remonter le fil : les messages **antérieurs** à `before_ts`.
    ///
    /// Sans ça, seuls les derniers messages sont atteignables — tout ce que
    /// contient le fichier du salon au-delà reste invisible, alors même
    /// qu'il est conservé.
    HistoryBefore {
        /// Horodatage du plus ancien message déjà affiché (ms Unix).
        before_ts: u64,
        limit: u32,
        /// Salon visé. Indicatif : le serveur fait autorité avec le salon
        /// réellement ouvert, et se contente de le renvoyer dans la réponse.
        /// Absent d'un client antérieur, d'où la valeur par défaut.
        #[serde(default)]
        channel: ChannelId,
    },
    /// Le client raconte où il en est dans VALORANT — ce qu'il a lu dans son
    /// propre client Riot, et qu'il a choisi de partager. `None` : il ne
    /// joue plus, ou ne partage plus.
    GameStatus {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        jeu: Option<JeuStatut>,
    },
    /// « Poke » un membre : un son et un clignotement chez lui, rien
    /// d'autre — pour appeler quelqu'un qui traîne dans les menus sans lui
    /// écrire. Le serveur refuse ([`ServerMsg::PokeRefuse`]) s'il est hors
    /// ligne, en vocal, en partie, s'il n'en veut pas, ou si l'on insiste
    /// trop ; il ne relaie que ce qui peut être reçu.
    ///
    /// Un client neuf ne l'envoie qu'après une preuve que le serveur en
    /// face est récent (un `NonLus` reçu) : un serveur antérieur répondrait
    /// « message invalide », en bannière.
    Poke { user_id: UserId },
    /// Ce que je fais des pokes qu'on m'adresse. État de session, comme
    /// `GameStatus` : envoyé après `Welcome` et à chaque changement. Sans
    /// rien reçu, le serveur tient chacun pour joignable.
    AccepterPokes { accepter: bool },
    /// Lier son compte Riot (« Pseudo#TAG ») : le serveur le résout et
    /// tient à jour sa fiche (rang, matchs) par HenrikDev. La réponse vient
    /// à part, `LiaisonRiot`, une fois le compte trouvé.
    LierRiot { riot_id: String },
    /// Délier son compte — ou, pour un administrateur, celui de `user_id`.
    DelierRiot {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_id: Option<UserId>,
    },
    /// La fiche VALORANT d'un membre lié, telle que le serveur la garde.
    FicheValorant { user_id: UserId },
    /// Ses propres médailles VALORANT, lues dans son client Riot : le
    /// serveur les range dans sa fiche. Seulement vers un serveur qui a
    /// dit les connaître (`Welcome.medailles`), et seulement pour le compte
    /// lié.
    Medailles { medailles: Medailles },
    /// Son choix pour ses médailles VALORANT (« Ajouter mes médailles à ma
    /// fiche ») : non, le serveur efface celles de sa fiche et ne les lit
    /// plus chez HenrikDev ; oui, il les relit au prochain rafraîchissement.
    /// À la connexion et à chaque changement, lié ou pas encore — seulement
    /// vers un serveur qui le comprend (`Welcome.choix_medailles`).
    ChoixMedailles { oui: bool },
    /// Garder l'historique de ses parties (durée, mode, carte, compte),
    /// écrit par le serveur à chaque fin de partie que sa présence montre.
    /// Non : l'historique s'efface. À la connexion et à chaque changement —
    /// seulement vers un serveur qui le comprend (`Welcome.journal_parties`).
    ChoixJournal { oui: bool },
    /// Toutes les fiches des membres liés, pour la page de stats.
    StatsValorant,
    /// Les parties du groupe depuis `depuis` (ms Unix) : le fil de la
    /// soirée — seulement vers un serveur qui l'a dit (`Welcome.soiree`).
    /// `depuis` est le dernier 6 h du matin à l'heure du client, que le
    /// serveur ne connaît pas.
    SoireeValorant { depuis: u64 },
    /// Les parties du groupe depuis `depuis` (ms Unix), pour l'onglet
    /// Matchs : tout ce que le serveur garde, pas le résumé de la page du
    /// groupe. Elles viennent par pages, des plus récentes aux plus
    /// anciennes : `apres` est la `suite` de la page d'avant, rien pour la
    /// première. Seulement vers un serveur qui l'a dit
    /// (`Welcome.matchs_groupe`).
    MatchsValorant {
        depuis: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        apres: Option<CurseurMatchs>,
    },
    /// Son propre journal des parties (`ChoixJournal`), résumé jour par
    /// jour — seulement vers un serveur qui l'a dit
    /// (`Welcome.journal_lecture`). `decalage_min` : les minutes à ajouter
    /// à l'heure UTC pour tomber sur son jour — l'écart de son fuseau,
    /// moins six heures, pour que ses jours commencent à 6 h du matin
    /// comme ses soirées. Le serveur ne relit jamais le journal d'un autre.
    MonJournal { decalage_min: i32 },
    /// La page VALORANT se montre sur cette connexion (`oui`), ou ne s'y
    /// montre plus : tant que oui, le serveur lui dit quand des fiches ont
    /// changé ([`ServerMsg::ValorantChange`]), et la page se redemande ce
    /// qu'elle montre. Seulement vers un serveur qui l'a dit
    /// (`Welcome.suivi_valorant`).
    SuivreValorant { oui: bool },
    /// Une commande au bot musique (permission « Contrôler la musique »).
    Musique { commande: CommandeMusique },
    /// Un geste à la table de cartes de son salon vocal — seulement vers un
    /// serveur qui l'a dit (`Welcome.cartes`).
    Cartes { action: ActionCartes },
    /// Un geste sur la carte tactique de son salon vocal — seulement vers
    /// un serveur qui l'a dit (`Welcome.tactique`).
    Tactique { action: ActionTactique },
    /// Un geste sur la partie de jeu de mon salon vocal — seulement vers un
    /// serveur qui l'a dit (`Welcome.jeux`).
    Jeux { action: ActionJeux },
    /// Le client annonce son état vocal : émission en cours, et micro coupé
    /// volontairement — pour que les autres distinguent « muet » de « parti ».
    VoiceState {
        speaking: bool,
        /// Micro coupé par la personne. Absent d'un client antérieur : faux.
        #[serde(default)]
        muted: bool,
    },
    /// Démarrer un partage d'écran dans son salon vocal. Idempotent : un
    /// second appel renvoie le stream existant.
    ///
    /// La clé est générée par le streamer et confiée au serveur pour la
    /// durée du stream : il ne la remet qu'à un spectateur vérifié (même
    /// salon vocal), jamais au salon entier. Le serveur connaît déjà la clé
    /// voix — même modèle de confiance ; les enveloppes par spectateur
    /// (niveau 2, X25519) sont prévues en S4.
    StreamStart {
        meta: StreamMeta,
        /// Clé XChaCha20-Poly1305 du stream (32 octets, hex).
        stream_key: String,
        /// Ce client sait encoder une seconde qualité, basse, à la demande
        /// du serveur (`StreamBudget.basse`) — depuis 0.1.46. Un streamer
        /// d'avant n'en produit qu'une : ses spectateurs n'ont que le palier
        /// commun.
        #[serde(default)]
        couches: bool,
    },
    /// Arrêter son partage d'écran.
    StreamStop,
    /// Le streamer annonce un changement (dimensions, débit) : le serveur le
    /// rediffuse au salon en StreamMetaChanged.
    StreamMetaUpdate { meta: StreamMeta },
    /// Regarder le stream d'un membre de son salon vocal.
    Watch {
        stream_id: u32,
        /// Ce client sait recevoir la qualité basse et passer d'une qualité
        /// à l'autre en cours de route (depuis 0.1.46) : le serveur peut l'y
        /// mettre quand sa connexion ne suit pas la haute.
        #[serde(default)]
        couches: bool,
    },
    /// Cesser de regarder.
    Unwatch { stream_id: u32 },
    /// Comment s'affiche un stream que l'on regarde déjà (depuis 0.2.9). À
    /// n'envoyer qu'à un serveur qui a dit `streams_multiples` dans son
    /// [`ServerMsg::Welcome`] : un serveur antérieur le prendrait pour un
    /// message invalide.
    RegardAffichage {
        stream_id: u32,
        /// Une petite image parmi d'autres : la qualité basse lui suffit.
        #[serde(default)]
        petit: bool,
        /// Personne ne la voit (fenêtre réduite, ou derrière un jeu) : les
        /// images ne partent plus, le son continue.
        #[serde(default)]
        cache: bool,
    },
    /// Le streamer donne une petite image de ce qu'il diffuse, pour ceux du
    /// salon vocal qui ne le regardent pas ([`check_vignette_stream`]). Même
    /// condition que `RegardAffichage`.
    StreamVignette {
        /// Un JPEG, en base64.
        image: String,
    },
    /// Demander la vignette d'un stream de son salon vocal. Sans réponse s'il
    /// n'y en a pas de plus neuve que `depuis`. Même condition que
    /// `RegardAffichage`.
    VignetteDemander {
        stream_id: u32,
        /// La version qu'on a déjà ; 0 : aucune.
        #[serde(default)]
        depuis: u64,
    },
    /// Expulse un utilisateur du serveur (admin uniquement). Il peut se
    /// reconnecter aussitôt : pour l'en empêcher, voir `AdminBan`.
    Kick {
        user_id: UserId,
        #[serde(default)]
        reason: String,
    },
    /// Coupe le micro de quelqu'un **côté serveur**, ou le lui rend.
    ///
    /// Rien à voir avec le micro qu'on coupe soi-même (`VoiceState`) : celui-ci
    /// est décidé par un modérateur, survit à la reconnexion, et le relais
    /// cesse de transmettre la voix — un client modifié n'y peut rien.
    AdminVoiceMute { username: String, muted: bool },
    /// Rend quelqu'un sourd côté serveur, ou lui rend l'écoute.
    ///
    /// **Indépendant** de la coupure de micro. Les deux se combinent parce
    /// qu'un modérateur ne veut pas toujours les deux : faire taire quelqu'un
    /// qui hurle n'oblige pas à le priver de la conversation.
    AdminVoiceDeafen { username: String, deafened: bool },
    /// Déplace quelqu'un de salon vocal. `channel: None` l'en sort.
    AdminVoiceMove {
        username: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<ChannelId>,
    },
    /// Demande l'état admin (comptes + invitations). Admin uniquement.
    AdminListUsers,
    /// Génère un code d'invitation. Admin uniquement.
    ///
    /// Variante struct depuis la version des invitations permanentes : un
    /// client plus ancien envoie `{"type":"admin_create_invite"}`, qui
    /// désérialise vers les valeurs par défaut ci-dessous — c'est-à-dire
    /// l'ancien comportement, un code à usage unique et sans expiration.
    AdminCreateInvite {
        /// `None` = illimité, autrement dit un lien permanent.
        #[serde(default = "default_invite_uses")]
        uses: Option<u32>,
        /// Étiquette libre, pour s'y retrouver (« tournoi du samedi »).
        #[serde(default)]
        label: String,
        /// Durée de validité en secondes. 0 = pas d'expiration.
        #[serde(default)]
        ttl_secs: u64,
    },
    /// Révoque un code d'invitation. Il reste au journal, mais ne sert plus.
    AdminRevokeInvite { code: String },
    /// Redéfinit le mot de passe d'un compte. Admin uniquement.
    AdminResetPassword { username: String, new_password: String },
    /// Bloque ou débloque un compte. Admin uniquement.
    ///
    /// Conservé pour les clients antérieurs à `AdminBan` : le serveur le
    /// traite comme un bannissement définitif et sans motif.
    AdminSetBanned { username: String, banned: bool },
    /// Bannit un compte, avec motif et durée. Admin uniquement.
    AdminBan {
        username: String,
        #[serde(default)]
        reason: String,
        /// Durée en secondes. 0 = définitif.
        #[serde(default)]
        duration_secs: u64,
    },
    /// Lève un bannissement. Admin uniquement.
    AdminUnban { username: String },
    /// Demande le journal d'audit. Admin uniquement.
    AdminAuditLog {
        #[serde(default)]
        limit: u32,
    },
    /// Demande la liste des rôles.
    AdminListRoles,
    AdminCreateRole {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<u32>,
        #[serde(default)]
        rank: u16,
        #[serde(default)]
        perms: Perms,
    },
    /// Remplacement complet du rôle : pas d'ambiguïté sur ce qui est mis à
    /// jour et ce qui est laissé tel quel.
    AdminEditRole { role: RoleInfo },
    AdminDeleteRole { id: RoleId },
    /// Remplace la liste des rôles d'un compte.
    AdminSetUserRoles { username: String, roles: Vec<RoleId> },
    AdminCreateChannel {
        name: String,
        #[serde(default)]
        kind: ChannelKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allowed_roles: Option<Vec<RoleId>>,
    },
    /// Remplacement complet ; l'identifiant est porté par la valeur.
    AdminEditChannel { channel: ChannelInfo },
    AdminDeleteChannel { channel: ChannelId },
    /// Nouvel ordre d'affichage. Doit être une permutation exacte des
    /// salons existants, sinon le serveur refuse — une liste tronquée
    /// ferait disparaître des salons.
    AdminReorderChannels { order: Vec<ChannelId> },
    /// Pose ou retire le mot de passe éphémère d'un salon vocal.
    /// `password: None` retire le verrou.
    AdminSetVoicePassword {
        channel: ChannelId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        /// Durée de vie en secondes. Bornée par le serveur.
        #[serde(default)]
        ttl_secs: u32,
    },
    /// Fait d'un salon vocal un salon HD à ce débit (l'un de
    /// [`DEBITS_HD`]), ou le rend ordinaire (`debit: None`).
    AdminSetChannelHd {
        channel: ChannelId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        debit: Option<u32>,
    },
    /// Redéfinit l'identité du serveur (nom, logo). Admin uniquement.
    ///
    /// C'est le serveur qui possède ces données : un membre ordinaire ne
    /// peut pas les changer, et donc pas se faire passer pour un autre
    /// serveur en changeant le logo dans son coin.
    AdminSetServerInfo {
        /// `None` = ne pas toucher au nom.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default)]
        icon: IconChange,
    },
    /// Choisit le salon du fil de jeu VALORANT (`None` : fil éteint).
    /// Permission « gérer le serveur ».
    AdminSetFilValorant {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<ChannelId>,
    },
    /// Les membres peuvent-ils ajouter des morceaux au bot musique ?
    /// Permission « gérer le serveur ».
    AdminSetMusique { membres_ajoutent: bool },
    /// Met un thème à tout le monde (l'un de [`THEMES_IMPOSABLES`]), ou le
    /// retire (`theme: None`) : chacun retrouve alors le sien. Permission
    /// « administrateur ».
    AdminSetTheme {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        theme: Option<String>,
    },
    /// L'adresse web publique du serveur (`https://ts.baws.fun:8080`) : la
    /// base des liens des portes web et des QR codes de l'atelier. Le
    /// serveur ne sait pas sous quel nom on le joint — derrière Docker ou
    /// une box, rien ne le lui dit. Vide : retour à l'automatique
    /// (`KI_PUBLIC_URL`, sinon l'adresse de connexion du client). Le
    /// serveur la normalise ([`normaliser_adresse_web`]) et refuse ce qui
    /// ne se lit pas. Permission « gérer le serveur ».
    AdminSetAdresseWeb { adresse: String },
    /// Les fichiers partagés sur le serveur, pour les gérer (Admin →
    /// Fichiers) : qui les a envoyés, où, combien ils pèsent. Permission
    /// « Supprimer les messages » — c'est de la modération. Réponse :
    /// [`ServerMsg::AdminFichiers`].
    AdminListFichiers,
    /// Supprimer des fichiers partagés ([`FICHIERS_PAR_LOT`] au plus par
    /// demande) et, `messages` vrai, les messages du chat qui les
    /// partagent : un lien mort n'a rien à faire dans le fil. Irréversible.
    /// Permission « Supprimer les messages ». Réponse : `Info`, puis la liste
    /// à jour.
    AdminSupprimerFichiers {
        ids: Vec<String>,
        #[serde(default)]
        messages: bool,
    },
    /// Change son propre mot de passe (l'ancien est vérifié).
    ChangePassword { old_password: String, new_password: String },
    /// Définit ou retire sa propre photo de profil. Chacun ne règle que la
    /// sienne — le serveur la range dans le compte et la diffuse.
    SetAvatar {
        #[serde(default)]
        avatar: IconChange,
    },
    /// Réclame les photos de profil qu'on n'a pas encore en cache.
    ///
    /// Les vignettes ne voyagent pas dans la liste des membres : celle-ci ne
    /// porte qu'une empreinte, et le client ne demande que ce qui lui manque.
    RequestAvatars { user_ids: Vec<UserId> },
    /// Ouvrir une **porte web** : un salon textuel temporaire, joignable
    /// depuis un navigateur par `https://<serveur>/s/<slug>` sans compte ni
    /// installation — pour faire entrer des inconnus le temps d'une soirée.
    /// Permission « Créer des invitations » : ouvrir une porte, c'est déjà
    /// inviter. Réponse : [`ServerMsg::PorteOuverte`], ou `Error`.
    ///
    /// Un client neuf ne l'envoie qu'après la preuve que le serveur en face
    /// sert les portes (`portes: true` dans son [`ServerMsg::Welcome`]) :
    /// un serveur antérieur répondrait « message invalide ».
    PorteOuvrir {
        /// Le nom de la porte dans le lien : 3 à 24 caractères parmi
        /// `[a-z0-9-]` (voir [`slug_valide`]), choisi par l'hôte pour être
        /// criable en vocal (« salon1 »). Unique parmi les portes ouvertes.
        slug: String,
        /// Le nom du salon temporaire, nettoyé comme un nom de salon.
        /// Vide : le serveur reprend le slug.
        #[serde(default)]
        nom_salon: String,
        /// Durée de vie demandée en secondes, bornée par le serveur à
        /// [`PORTE_TTL_MAX_SECS`]. 0 = la borne. La porte ferme de toute
        /// façon [`PORTE_VIDE_SECS`] après le départ du dernier invité.
        #[serde(default)]
        ttl_secs: u64,
    },
    /// Accepter ou refuser quelqu'un qui frappe à une porte
    /// ([`ServerMsg::PorteDemande`]). Répondent l'hôte de la porte et tout
    /// connecté qui détient « Expulser » — la première réponse l'emporte,
    /// les autres reçoivent un `Info`.
    PorteRepondre {
        demande_id: u64,
        accepter: bool,
        /// Dit à l'invité s'il est refusé (« pas ce soir »). Libre, borné.
        #[serde(default)]
        motif: String,
    },
    /// Mettre un invité web à la porte. Hôte ou « Expulser ». Il peut
    /// frapper à nouveau ; c'est au serveur de tenir son adresse à l'écart
    /// s'il insiste.
    PorteExpulser { invite_id: UserId },
    /// Fermer une porte : les invités sont congédiés
    /// ([`ServerMsg::PorteFermee`]) et le salon temporaire **effacé**, pas
    /// archivé — ce que des inconnus ont écrit n'a pas à rester. Hôte ou
    /// « Expulser ».
    PorteFermer { slug: String },
    /// Faire entrer un invité web dans un salon vocal, ou l'en sortir
    /// (`channel: None`). L'invité n'a pas de compte, donc pas de
    /// « Rejoindre le vocal » : c'est l'hôte qui décide pour lui, comme
    /// `AdminVoiceMove`. Hôte ou « Déplacer en vocal ».
    PorteVocal {
        invite_id: UserId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<ChannelId>,
    },
    /// « Lui offrir ki-chat » : le serveur crée une invitation à usage
    /// unique, valable sept jours, au nom de l'auteur, la pousse à l'invité
    /// par sa porte ([`ServerMsg::PorteInvitation`]) et la poste en message
    /// système dans le salon, lien de téléchargement compris. Permission
    /// « Créer des invitations » — la même que pour un code ordinaire.
    PorteOffrir { invite_id: UserId },
    /// Une question à Claude, dans son salon privé — seulement vers un
    /// serveur qui l'a dit (`Welcome.claude`). La réponse arrive en
    /// plusieurs temps : `ClaudeMessage` (sa question, retenue),
    /// `ClaudeEtape` (ce que Claude fait), puis `ClaudeMessage` (sa réponse)
    /// ou `ClaudeErreur`.
    ClaudeDemander {
        texte: String,
        /// La mise en forme que ce client affiche (voir
        /// [`MISE_EN_FORME`]) : Claude n'écrit que ce qui se lira. Un client
        /// d'avant ne l'envoie pas : 0, la mise en forme simple.
        #[serde(default)]
        mise_en_forme: u8,
    },
    /// Relire une conversation avec Claude : la sienne (`de` absent), ou
    /// celle d'un membre — pour le propriétaire du serveur, et lui seul.
    ClaudeHistorique {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        de: Option<UserId>,
    },
    /// Effacer sa propre conversation avec Claude.
    ClaudeEffacer,
    /// Propriétaire : qui se sert de Claude, et combien.
    ClaudeMembres,
    /// Propriétaire : couper ou rendre l'accès à Claude à un membre.
    ClaudeAcces { user_id: UserId, bloque: bool },
    /// Propriétaire : le modèle qui répond (un identifiant de
    /// `ClaudeMembres.modeles`) et le nombre de questions par membre et par
    /// jour. Retenu par le serveur d'un démarrage à l'autre.
    ClaudeRegler { modele: String, par_jour: u32 },
    /// Un message privé à un membre, connecté ou non — seulement vers un
    /// serveur qui l'a dit (`Welcome.prives`). Lui et l'auteur le reçoivent
    /// en [`ServerMsg::PriveMessage`], sur tous leurs appareils ; personne
    /// d'autre. Le serveur l'efface au bout de [`PRIVE_DUREE_MS`].
    PriveEnvoyer { a: UserId, texte: String },
    /// Relire sa conversation privée avec un membre : la réponse est
    /// [`ServerMsg::PriveConversation`].
    PriveHistorique { avec: UserId },
    /// On a lu la conversation avec ce membre jusqu'à `ts` : sa pastille
    /// s'éteint sur ses autres appareils et à sa prochaine connexion.
    PriveLu { avec: UserId, ts: u64 },
    /// Effacer tout de suite la conversation avec ce membre, chez les deux :
    /// un mot de passe partagé n'a pas à attendre quarante-huit heures.
    PriveEffacer { avec: UserId },
    /// Le catalogue des modules de ce serveur, s'il en a un : la réponse
    /// est `ServerMsg::CatalogueModules`. À n'envoyer qu'à un serveur qui
    /// l'annonce (`Welcome::modules`).
    DemanderCatalogue,
    /// Propriétaire : publier le catalogue des modules de ce serveur, signé
    /// par la clé des releases (`crates/modules`). Le serveur le vérifie, et
    /// le refuse si sa série ne dépasse pas celle qu'il a déjà. La réponse :
    /// `ServerMsg::CatalogueModules` s'il est publié,
    /// `ServerMsg::CatalogueRefuse` sinon. À n'envoyer qu'à un serveur qui
    /// l'annonce (`Welcome::modules`).
    PublierCatalogue { catalogue: CatalogueSigne },
    /// Demander de l'aide à un dépanneur (un membre qui a
    /// `perm::DEPANNER`) : le RustDesk de ce PC tourne déjà, en attente,
    /// et `id_rustdesk` est son identifiant. Le serveur ne le transmet
    /// qu'au dépanneur qui prendra la main. `admin` : la personne a accepté
    /// l'élévation au lancement de RustDesk. Réponse : `AideEnvoyee` ou
    /// `AideRefusee`. À n'envoyer qu'à un serveur qui annonce
    /// `Welcome::depannage`.
    DemanderAide { depanneur: UserId, id_rustdesk: String, admin: bool },
    /// Dépanneur : prendre la demande `session`. Réponse : `AideConnecter`
    /// à cet appareil seul, `AidePrise` aux deux membres — ou
    /// `AideRefusee`.
    PrendreLaMain { session: u64 },
    /// L'un ou l'autre : refuser, annuler ou terminer la session. Les deux
    /// reçoivent `AideFinie`.
    FinAide { session: u64 },
    /// Un geste sur une soirée prévue (« On joue ce soir ? ») : la proposer,
    /// y répondre, la changer, l'annuler. Seulement vers un serveur qui l'a
    /// dit (`Welcome.soirees_prevues`). Un refus revient en
    /// [`ServerMsg::SoireeRefus`].
    SoireePrevue { action: ActionSoiree },
    /// Keepalive.
    Ping,
}

/// Le catalogue des modules tel qu'il voyage : son texte, à l'octet près
/// (c'est lui qui est signé), et sa signature en hexadécimal. Le format et
/// la vérification vivent dans `crates/modules`.
/// Le serveur RustDesk du groupe, tel que le donne le serveur ki-chat
/// (`KI_RUSTDESK_HOST`, `KI_RUSTDESK_KEY`) : son adresse et sa clé
/// publique. La clé ne protège rien du chiffrement, mais c'est elle qui
/// tient les inconnus à l'écart du serveur RustDesk : elle ne va qu'aux
/// membres.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigDepannage {
    pub hote: String,
    pub cle: String,
}

impl ConfigDepannage {
    /// Une adresse de machine (lettres, chiffres, `.`, `-`, `:` pour un
    /// port) et une clé en base64, comme les écrit RustDesk : rien d'autre
    /// ne part dans un nom de fichier ni dans une ligne de commande.
    pub fn valide(&self) -> bool {
        let hote = !self.hote.is_empty()
            && self.hote.len() <= 253
            && self.hote.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'));
        let cle = (20..=100).contains(&self.cle.len())
            && self.cle.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
        hote && cle
    }
}

/// Un identifiant RustDesk : des chiffres en général, parfois des lettres
/// et `_` (identifiant choisi), de 6 à 16 caractères. Rien d'autre ne
/// passe dans une ligne de commande.
pub fn id_rustdesk_valide(id: &str) -> bool {
    (6..=16).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogueSigne {
    pub texte: String,
    pub signature: String,
}

/// Borne du texte d'un catalogue, la même que `ki_modules::MAX_OCTETS` :
/// il voyage dans l'accueil, qui doit tenir sous [`MAX_LINE`].
pub const MAX_CATALOGUE: usize = 16 * 1024;

impl CatalogueSigne {
    /// Dans les bornes : le texte, et une signature de 64 octets en
    /// hexadécimal (128 caractères).
    pub fn dans_les_bornes(&self) -> bool {
        self.texte.len() <= MAX_CATALOGUE && self.signature.len() <= 128
    }
}

/// La mise en forme que ce client sait afficher, pour Claude : 0 = la
/// simple (gras, italique, code, blocs de code), 1 = celle de la 0.2.0
/// (tableaux, titres, listes, citations, spoilers, liens nommés, graphiques).
pub const MISE_EN_FORME: u8 = 1;

/// La longueur maximale d'une question à Claude, en caractères.
pub const CLAUDE_QUESTION_MAX: usize = 4_000;

/// Ce qu'un message privé vit, en millisecondes : quarante-huit heures. Le
/// serveur l'efface passé ce délai, du disque comme de la mémoire.
pub const PRIVE_DUREE_MS: u64 = 48 * 3600 * 1000;

/// Un message d'une conversation privée entre deux membres.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessagePrive {
    /// Qui l'a écrit : l'un des deux.
    pub de: UserId,
    pub texte: String,
    /// L'heure du serveur, en millisecondes ; unique dans la conversation.
    pub ts: u64,
}

/// Une conversation privée où l'on a des messages : avec qui, le dernier,
/// et combien on n'en a pas lu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApercuPrive {
    pub avec: UserId,
    pub dernier_ts: u64,
    #[serde(default)]
    pub non_lus: u32,
}

/// Un message d'une conversation avec Claude.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageClaude {
    /// Vrai : la réponse de Claude ; faux : la question du membre.
    pub de_claude: bool,
    pub texte: String,
    /// L'heure du serveur, en millisecondes.
    pub ts: u64,
}

/// Où en est un membre avec Claude : ce qui décide si sa zone de saisie
/// répond.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EtatClaude {
    /// Le propriétaire lui a coupé l'accès.
    #[serde(default)]
    pub bloque: bool,
    /// Les questions qu'il peut encore poser aujourd'hui, sur `par_jour`.
    #[serde(default)]
    pub reste: u32,
    #[serde(default)]
    pub par_jour: u32,
    /// Claude est en train de lui répondre.
    #[serde(default)]
    pub en_cours: bool,
    /// Le modèle qui répond (« claude-opus-5-5 »).
    #[serde(default)]
    pub modele: String,
}

/// Ce qu'un membre a consommé de Claude : la ligne du propriétaire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageClaude {
    pub user_id: UserId,
    pub pseudo: String,
    #[serde(default)]
    pub bloque: bool,
    /// Ses questions : en tout, et aujourd'hui.
    #[serde(default)]
    pub questions: u32,
    #[serde(default)]
    pub aujourd_hui: u32,
    /// Les jetons facturés pour lui : lus par le modèle, écrits par lui.
    #[serde(default)]
    pub jetons_entree: u64,
    #[serde(default)]
    pub jetons_sortie: u64,
    /// Sa dernière question (millisecondes), 0 s'il n'en a jamais posé.
    #[serde(default)]
    pub dernier: u64,
    /// Ce que ses questions ont coûté, en millionièmes de dollar : une
    /// estimation, au prix public du modèle au moment de chaque question —
    /// la facture d'Anthropic fait foi.
    #[serde(default)]
    pub cout_micro: u64,
}

/// Un modèle que le propriétaire peut choisir, avec son prix public.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModeleClaude {
    /// L'identifiant de l'API (« claude-sonnet-5-5 »).
    pub id: String,
    /// Son nom à l'écran (« Sonnet 5.5 »).
    pub nom: String,
    /// Dollars par million de jetons lus, et écrits.
    pub prix_entree: f32,
    pub prix_sortie: f32,
}

/// Messages envoyés par le serveur au client (flux de contrôle, JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    /// Réponse à Auth : identité attribuée + jeton voix pour l'UDP.
    Welcome {
        user_id: UserId,
        voice_token: u64,
        udp_port: u16,
        /// Clé de chiffrement voix de la session (32 octets, hex).
        /// Distribuée sur le flux de contrôle, lui-même dans le tunnel
        /// TLS 1.3 de QUIC.
        voice_key: String,
        /// Vrai si ce compte a toutes les permissions. Conservé : le client
        /// en ligne de commande et les versions antérieures s'en servent.
        #[serde(default)]
        is_admin: bool,
        /// Permissions effectives du destinataire, pour que l'interface
        /// n'affiche que les boutons qui aboutiront.
        #[serde(default)]
        perms: Perms,
        #[serde(default)]
        rank: u16,
        /// Tous les rôles du serveur : les couleurs et les badges en
        /// dépendent, pas seulement l'administration.
        #[serde(default)]
        roles: Vec<RoleInfo>,
        /// **Filtrée** pour ce destinataire : un salon restreint n'apparaît
        /// pas dans la liste de qui n'y a pas accès.
        channels: Vec<ChannelInfo>,
        /// Identité du serveur (nom, logo), telle que ses admins l'ont réglée.
        #[serde(default)]
        server: ServerInfo,
        /// Ce serveur sert les **portes web** (depuis 0.1.44). C'est la seule
        /// preuve sur laquelle le client s'appuie avant d'envoyer un
        /// `Porte*` : un serveur antérieur ne pose pas le champ — il reste
        /// faux — et répondrait « message invalide ». Un `NonLus` reçu ne
        /// prouve rien ici : la 0.1.43 l'envoie déjà.
        #[serde(default)]
        portes: bool,
        /// Ce serveur garde les médailles VALORANT (depuis 0.1.49) : la
        /// preuve qu'il faut avant d'envoyer `ClientMsg::Medailles`, qu'un
        /// serveur antérieur prendrait pour un message invalide.
        #[serde(default)]
        medailles: bool,
        /// Ce serveur lit lui-même les médailles chez HenrikDev pour chaque
        /// compte lié, et comprend `ClientMsg::ChoixMedailles` (depuis
        /// 0.1.63) ; un serveur antérieur le prendrait pour un message
        /// invalide.
        #[serde(default)]
        choix_medailles: bool,
        /// Ce serveur tient les tables de cartes des salons vocaux et
        /// comprend `ClientMsg::Cartes` ; un serveur antérieur le prendrait
        /// pour un message invalide.
        #[serde(default)]
        cartes: bool,
        /// Ce serveur envoie à chacun ses comptes Riot liés
        /// ([`ServerMsg::MesComptes`]) et lit le compte ouvert dans
        /// `JeuStatut::compte` (depuis V8.1). Un serveur antérieur ignore le
        /// champ : le client n'a alors rien à classer.
        #[serde(default)]
        comptes_joues: bool,
        /// Ce serveur tient l'historique des parties de qui le veut et
        /// comprend `ClientMsg::ChoixJournal` (depuis V8.4) ; un serveur
        /// antérieur le prendrait pour un message invalide.
        #[serde(default)]
        journal_parties: bool,
        /// Ce serveur partage la carte tactique des salons vocaux et
        /// comprend `ClientMsg::Tactique` (depuis V10.2) ; face à un serveur
        /// antérieur, chacun dessine sur la sienne.
        #[serde(default)]
        tactique: bool,
        /// Ce serveur tient les parties de jeu des salons vocaux, fait passer
        /// leurs paquets, et comprend `ClientMsg::Jeux` ; un serveur
        /// antérieur le prendrait pour un message invalide.
        #[serde(default)]
        jeux: bool,
        /// Ce serveur raconte la soirée du groupe et comprend
        /// `ClientMsg::SoireeValorant` (depuis V9.2) ; un serveur antérieur
        /// le prendrait pour un message invalide.
        #[serde(default)]
        soiree: bool,
        /// Ce serveur relit à chacun son journal des parties et comprend
        /// `ClientMsg::MonJournal` (depuis V9.4) ; un serveur antérieur le
        /// prendrait pour un message invalide.
        #[serde(default)]
        journal_lecture: bool,
        /// Ce serveur prévient quand des fiches VALORANT changent et
        /// comprend `ClientMsg::SuivreValorant` ; un serveur antérieur le
        /// prendrait pour un message invalide, et la page ne se met à jour
        /// qu'à la main.
        #[serde(default)]
        suivi_valorant: bool,
        /// Ce serveur rend les parties du groupe page par page et comprend
        /// `ClientMsg::MatchsValorant` ; face à un serveur antérieur,
        /// l'onglet Matchs se contente du résumé de la page du groupe.
        #[serde(default)]
        matchs_groupe: bool,
        /// Ce serveur a un Claude à qui parler (une clé d'API lui a été
        /// donnée) et comprend les `ClientMsg::Claude*` ; un serveur
        /// antérieur, ou sans clé, ne pose pas le champ et rien ne lui part.
        #[serde(default)]
        claude: bool,
        /// Ce serveur tient un catalogue de modules et comprend
        /// `ClientMsg::DemanderCatalogue` et `ClientMsg::PublierCatalogue`
        /// (depuis 0.2.3) ; un serveur antérieur les prendrait pour des
        /// messages invalides. Le catalogue lui-même ne voyage pas ici :
        /// l'accueil est déjà près de sa borne.
        #[serde(default)]
        modules: bool,
        /// Ce serveur porte les messages privés entre membres et comprend
        /// les `ClientMsg::Prive*` ; un serveur antérieur les prendrait pour
        /// des messages invalides.
        #[serde(default)]
        prives: bool,
        /// Ce serveur sait qu'on regarde plusieurs streams à la fois et tient
        /// leurs vignettes : il comprend `ClientMsg::RegardAffichage`,
        /// `StreamVignette` et `VignetteDemander` (depuis 0.2.9) ; un serveur
        /// antérieur les prendrait pour des messages invalides.
        #[serde(default)]
        streams_multiples: bool,
        /// Le serveur RustDesk du groupe, si ce serveur ki-chat en a un : de
        /// quoi demander de l'aide et dépanner (`ClientMsg::DemanderAide`).
        /// Seuls les membres le reçoivent ; un serveur antérieur, ou sans
        /// serveur RustDesk, ne pose pas le champ (depuis 0.2.3).
        #[serde(default)]
        depannage: Option<ConfigDepannage>,
        /// Ce serveur tient les soirées prévues et comprend
        /// `ClientMsg::SoireePrevue` ; un serveur antérieur le prendrait pour
        /// un message invalide.
        #[serde(default)]
        soirees_prevues: bool,
        /// La version du protocole que parle le serveur ([`PROTOCOLE`]) ; 0
        /// pour un serveur antérieur. Plus haute que celle du client : le
        /// client est en retard, et le dit.
        #[serde(default)]
        protocole: u32,
    },
    /// L'identité du serveur vient de changer : poussée à tout le monde.
    ServerInfo { server: ServerInfo },
    /// Photo de profil d'un membre : réponse à `RequestAvatars`, ou envoi
    /// spontané quand quelqu'un change la sienne. `data` à `None` = plus de
    /// photo, on revient au monogramme.
    Avatar {
        user_id: UserId,
        /// Empreinte du contenu, à comparer avec celle de `Member`.
        hash: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<String>,
    },
    /// Un utilisateur a rejoint le salon.
    UserJoined { user_id: UserId, username: String },
    /// Un utilisateur a quitté le salon.
    UserLeft { user_id: UserId },
    /// Message texte relayé — aux **lecteurs** du salon, ceux qui l'ont
    /// ouvert. Les autres reçoivent un [`ServerMsg::Nouveau`].
    Chat {
        user_id: UserId,
        username: String,
        text: String,
        /// Millisecondes depuis l'époque Unix.
        ts: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<ReplyRef>,
        /// Le salon d'où il vient. `0` = serveur antérieur, qui ne le
        /// disait pas : le client s'en remet alors au salon qu'il lit. Un
        /// client antérieur ignore le champ.
        #[serde(default)]
        channel: ChannelId,
        /// La fiche d'invitation qu'il porte ([`ChatRecord::partie`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        partie: Option<CartePartie>,
        /// La soirée qu'il propose ([`ChatRecord::soiree`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        soiree: Option<Box<SoireePrevue>>,
    },
    /// Un message vient d'être écrit dans un salon que le destinataire
    /// **peut voir mais ne lit pas** : de quoi poser une pastille, sonner
    /// s'il est nommé, sans lui envoyer une conversation qu'il n'affiche
    /// pas. Un client antérieur jette ce message sans bruit — c'est ce qui
    /// interdit d'envoyer un `Chat` aux non-lecteurs : il l'afficherait
    /// dans le mauvais fil.
    ///
    /// Le texte voyage entier (borné comme un `Chat`) : c'est le client qui
    /// reconnaît une mention, avec la même règle qu'à l'affichage.
    Nouveau {
        channel: ChannelId,
        user_id: UserId,
        username: String,
        text: String,
        ts: u64,
    },
    /// Où en est le destinataire dans chaque salon visible, à la connexion :
    /// envoyé après `Members`. Un salon sans rien de neuf y figure aussi,
    /// avec `non_lus` à 0 — la liste dit du même coup « ce serveur tient
    /// les lus », ce qui autorise le client à envoyer des [`ClientMsg::Lu`].
    NonLus { salons: Vec<NonLuSalon> },
    /// Quelqu'un te poke : `username` te veut. Même forme que `UserJoined`.
    /// Un client antérieur jette ce message sans bruit.
    Poke { user_id: UserId, username: String },
    /// Ton poke n'est pas parti : `user_id` est la cible visée — de quoi
    /// griser son bouton un moment —, `message` dit pourquoi, en toutes
    /// lettres et en français (« Nono est en vocal », « trop de pokes —
    /// attends un peu »). Un `Error` aurait fait l'affaire pour l'affichage,
    /// pas pour rattacher le refus à la cible.
    PokeRefuse { user_id: UserId, message: String },
    /// Quelqu'un a posé ou retiré une réaction sur un message du salon.
    Reaction {
        channel: ChannelId,
        message: MsgRef,
        emoji: String,
        by: UserId,
        on: bool,
    },
    /// Un message du salon a été supprimé : il disparaît chez tout le monde.
    MessageDeleted { channel: ChannelId, message: MsgRef },
    /// Un message du salon a été modifié par son auteur : voici son texte.
    MessageEdited { channel: ChannelId, message: MsgRef, text: String },
    /// Réponse à `LierRiot` / `DelierRiot` : réussi ou non, et pourquoi.
    LiaisonRiot {
        ok: bool,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        riot_id: Option<String>,
    },
    /// Ses propres comptes Riot liés, envoyés **à lui seul** : à la
    /// connexion, après une liaison ou une déliaison. Son client y compare
    /// le compte ouvert dans le client Riot, sur sa machine. Vide : rien de
    /// lié.
    MesComptes { comptes: Vec<MonCompte> },
    /// La fiche d'un membre (`None` : pas lié, ou rien encore).
    FicheValorant {
        user_id: UserId,
        /// En boîte : la fiche entière (maîtrise et équipe Premier
        /// comprises) pèse trois fois le plus gros des autres messages, que
        /// chacun aurait payé en mémoire. Le JSON n'en voit rien.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fiche: Option<Box<FicheValorant>>,
    },
    /// L'état du bot musique, à la connexion et à chaque changement.
    MusiqueEtat { etat: EtatMusique },
    /// Les résultats d'une recherche du bot, au demandeur.
    MusiqueResultats { texte: String, pistes: Vec<Piste> },
    /// La table de cartes de mon salon vocal, vue de ma place : à l'arrivée
    /// dans le salon et à chaque coup. `None` : plus de table pour moi
    /// (fermée, ou j'ai quitté le salon).
    Cartes {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        table: Option<TableCartes>,
    },
    /// Un geste refusé à la table, et pourquoi — à celui qui l'a fait.
    CartesRefus { message: String },
    /// La carte tactique de mon salon vocal, tout entière : à l'arrivée
    /// dans un salon où elle est ouverte, et à son ouverture. `None` : plus
    /// de carte pour moi (j'ai quitté le salon, il s'est vidé).
    TactiqueEtat {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        carte: Option<CarteTactique>,
    },
    /// Ce qui change sur la carte tactique de mon salon vocal.
    Tactique { evenement: EvenementTactique },
    /// Un geste refusé sur la carte, et pourquoi — à celui qui l'a fait.
    TactiqueRefus { message: String },
    /// La partie de jeu de mon salon vocal : à l'arrivée dans un salon où il
    /// y en a une, à son ouverture, et à chaque changement. `None` : plus de
    /// partie pour moi (finie, ou j'ai quitté le salon).
    Jeux {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        partie: Option<PartieJeux>,
    },
    /// De quoi entrer dans une partie, à celui qui l'a demandé et à lui
    /// seul. `billet` : 32 octets en hexadécimal, **un secret** — ni journal,
    /// ni ligne de commande. Le même à chaque demande de la même personne
    /// pour la même partie : c'est à lui que le jeu la reconnaît quand elle
    /// revient.
    JeuxBillet { partie: u64, billet: String },
    /// Un geste refusé sur la partie, et pourquoi — à celui qui l'a fait.
    JeuxRefus { message: String },
    /// Les parties où une fiche m'invite, d'un salon textuel que je vois :
    /// toutes, à la connexion et à chaque changement. Celle de mon salon
    /// vocal y est aussi si elle a une fiche.
    JeuxInvitations { parties: Vec<PartieJeux> },
    /// Toutes les fiches du groupe, pour la page de stats — et les
    /// prochains matchs d'esport, si le serveur les a.
    ///
    /// Chaque fiche est un **résumé** (voir [`FicheValorant::resume`]) qui
    /// porte son [`BilanMembre`] ; la fiche complète ne part que par
    /// [`ServerMsg::FicheValorant`], à la demande. Le tout tient sous
    /// [`STATS_MAX_BYTES`].
    StatsValorant {
        fiches: Vec<FicheMembre>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        esports: Vec<MatchEsport>,
        /// Parties commencées sur trente jours, tous membres et modes,
        /// par `[jour UTC 0 = lundi … 6][heure 0..24]` : 168 cases, à lire
        /// `jour * 24 + heure`. Vide si rien — ou si le serveur est d'avant.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        activite: Vec<u16>,
    },
    /// La réponse à `SoireeValorant` : les parties du groupe depuis
    /// `depuis`, de la plus récente à la plus ancienne, une seule par match
    /// joué ensemble.
    Soiree {
        depuis: u64,
        #[serde(default)]
        parties: Vec<PartieSoiree>,
    },
    /// Une page de la réponse à `MatchsValorant` : `depuis` et `apres`
    /// tels que demandés, les parties de la plus récente à la plus
    /// ancienne, une seule par match joué ensemble, et où reprendre —
    /// `suite` vaut l'`apres` de la demande suivante, rien quand c'est la
    /// dernière page. Chaque page tient sous [`STATS_MAX_BYTES`].
    MatchsDuGroupe {
        depuis: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        apres: Option<CurseurMatchs>,
        #[serde(default)]
        parties: Vec<PartieSoiree>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suite: Option<CurseurMatchs>,
    },
    /// La réponse à `MonJournal` : son temps de jeu jour par jour, par file
    /// et par compte, du plus ancien au plus récent. Vide sans journal.
    MonJournal {
        #[serde(default)]
        jours: Vec<JourDeJeu>,
    },
    /// Des fiches VALORANT ont changé depuis le dernier avis : une fiche
    /// relue chez HenrikDev, un compte lié ou délié, des médailles reçues.
    /// Rien dedans — qui montre la page redemande ce qu'il montre. Envoyé
    /// aux seules connexions qui suivent (`ClientMsg::SuivreValorant`) : un
    /// client d'avant, qui ne le lirait pas, ne le reçoit jamais.
    ValorantChange,
    /// Historique demandé.
    History { messages: Vec<ChatRecord> },
    /// Résultats d'une recherche, du plus ancien au plus récent.
    SearchResults {
        /// La requête, rappelée telle qu'elle a été reçue.
        ///
        /// On tape vite et le serveur relit des fichiers : deux réponses
        /// peuvent revenir dans le désordre. Sans ce rappel, une réponse
        /// périmée écraserait la bonne — le classique de toute recherche
        /// au fil de la frappe.
        query: String,
        hits: Vec<SearchHit>,
        /// Vrai s'il y avait plus de résultats que la limite : ceux rendus
        /// sont alors les plus récents.
        #[serde(default)]
        more: bool,
    },
    /// Page d'historique plus ancienne, à **ajouter au-dessus** de ce qui est
    /// déjà affiché — au contraire de `History`, qui remplace tout.
    HistoryPage {
        messages: Vec<ChatRecord>,
        /// Faux quand on a atteint le début du salon : le client cesse alors
        /// de redemander à chaque défilement.
        #[serde(default)]
        more: bool,
        /// Salon d'où vient cette page.
        ///
        /// La réponse est produite hors de l'ordre du flux — le serveur relit
        /// le fichier du salon sur son pool bloquant — si bien qu'elle peut
        /// arriver après un changement de salon. Sans ce champ, le client
        /// collait les messages d'une conversation en tête d'une autre.
        /// `0` = serveur antérieur, le client ne peut alors que faire confiance.
        #[serde(default)]
        channel: ChannelId,
    },
    /// État vocal d'un membre du salon.
    VoiceState {
        user_id: UserId,
        speaking: bool,
        /// Micro coupé volontairement. Absent d'un serveur antérieur : faux.
        #[serde(default)]
        muted: bool,
    },
    /// Un membre diffuse son écran. Annoncé au salon — SANS la clé : elle ne
    /// se remet qu'à qui demande à regarder, après vérification.
    StreamStarted {
        stream_id: u32,
        user_id: UserId,
        meta: StreamMeta,
    },
    /// La diffusion s'arrête (volontairement, ou par départ/déconnexion).
    StreamStopped { stream_id: u32 },
    /// Réponse à StreamStart : l'identifiant attribué (le streamer le grave
    /// dans chaque en-tête de trame).
    StreamGranted { stream_id: u32 },
    /// Réponse à Watch, au seul demandeur : la clé de déchiffrement du
    /// stream (tenue par le serveur pour la durée du stream, remise après
    /// vérification que le demandeur partage le salon vocal du streamer).
    WatchAccepted {
        stream_id: u32,
        /// Clé XChaCha20-Poly1305 du stream (32 octets, hex).
        stream_key: String,
        meta: StreamMeta,
    },
    /// Regard refusé (pas dans le salon vocal du streamer, stream éteint…).
    WatchDenied { stream_id: u32, reason: String },
    /// Au streamer : un spectateur (nouveau, ou qui a perdu pied) a besoin
    /// d'une trame clé. Cadence bornée par le serveur (≤ 1 / 500 ms par
    /// qualité).
    KeyframeNeeded {
        stream_id: u32,
        /// Sur la qualité basse (sinon la haute, la seule d'avant 0.1.46).
        #[serde(default)]
        basse: bool,
    },
    /// Les caractéristiques d'un stream ont changé (dimensions, débit).
    StreamMetaChanged { stream_id: u32, meta: StreamMeta },
    /// Au streamer : le palier de débit que ses spectateurs avalent, à
    /// appliquer à l'encodeur — il descend dès qu'un lien sature, remonte
    /// d'un cran toutes les cinq secondes sans saturation, et revient au
    /// réglage quand tout passe. Un client d'avant l'ignore.
    StreamBudget {
        stream_id: u32,
        /// Le débit de la qualité haute, en kbit/s.
        kbps: u32,
        /// La qualité basse à encoder en plus, en kbit/s — des spectateurs
        /// dont la connexion ne suit pas la haute la regardent. `None` :
        /// personne, elle s'arrête. Seulement vers un streamer qui a dit
        /// `couches` à `StreamStart`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        basse: Option<u32>,
        /// Le palier vient de la connexion **du streamer** (ses trames
        /// arrivent en retard, ou pas du tout), pas d'un spectateur.
        #[serde(default)]
        montant: bool,
    },
    /// Qui regarde un stream, en entier : au salon vocal du streamer — le
    /// public possible, lui compris —, à chaque changement, et à qui y
    /// entre pendant la diffusion. Un client d'avant l'ignore.
    StreamViewers { stream_id: u32, viewers: Vec<UserId> },
    /// La vignette d'un stream, à qui l'a demandée et partage le salon vocal
    /// du streamer. `version` monte à chaque nouvelle image.
    StreamVignette { stream_id: u32, image: String, version: u64 },
    /// Liste complète des membres. Envoyée à la connexion, et chaque fois
    /// qu'un changement touche potentiellement tout le monde (rôles remaniés,
    /// salon supprimé).
    Members { members: Vec<Member> },
    /// **Un seul** membre a changé : il vient de se connecter, de se
    /// déconnecter, d'entrer ou de sortir d'un vocal. Le client l'insère ou
    /// le remplace dans sa liste, sur la foi de `user_id`.
    ///
    /// C'est la raison d'être de ce message. La liste entière partait à
    /// chaque bascule, et elle porte **tous les comptes non bannis** — pas
    /// seulement les connectés. Un serveur de trente habitués qui a vu passer
    /// deux cents personnes en un an rediffusait donc deux cents membres,
    /// trente fois, à chaque entrée en vocal. Mesuré à vingt clients qui se
    /// connectent : 504 rosters, près d'un mégaoctet de contrôle.
    ///
    /// Un client antérieur ignore ce message — tous les `match` du protocole
    /// sont exhaustifs et tolèrent l'inconnu — et il verra simplement la
    /// présence se rafraîchir un peu moins souvent, aux `Members` complets.
    MemberUpdate { member: Member },
    /// Erreur (auth refusée, salon inconnu, ...).
    Error { message: String },
    /// Le destinataire vient d'être expulsé par un admin.
    Kicked {
        #[serde(default)]
        reason: String,
    },
    /// État admin : tous les comptes + les invitations actives.
    AdminInfo {
        users: Vec<AccountInfo>,
        invites: Vec<InviteInfo>,
    },
    /// Journal d'audit, du plus récent au plus ancien.
    AuditLog { records: Vec<AuditRecord> },
    /// Définition de tous les rôles, poussée à chaque changement.
    Roles { roles: Vec<RoleInfo> },
    /// Ce que le destinataire a désormais le droit de faire.
    ///
    /// Poussé dès que ses rôles changent. Sans ce message, `perms` et `rank`
    /// ne voyageaient que dans `Welcome` : promouvoir quelqu'un ne changeait
    /// rien chez lui jusqu'à ce qu'il relance l'application, et le
    /// rétrograder lui laissait des boutons qui échouaient tous.
    Perms {
        #[serde(default)]
        perms: Perms,
        #[serde(default)]
        rank: u16,
        /// Vrai si ce compte a toutes les permissions. Comme dans `Welcome`,
        /// pour les clients qui s'en servent encore.
        #[serde(default)]
        is_admin: bool,
    },
    /// La liste des salons a changé. **Calculée par destinataire** : elle
    /// diffère d'une personne à l'autre selon ce qu'elle a le droit de voir.
    ChannelsUpdated { channels: Vec<ChannelInfo> },
    /// Entrée refusée dans un salon vocal verrouillé.
    VoiceLocked {
        channel: ChannelId,
        /// Vrai si un mot de passe a été fourni mais qu'il est faux, faux
        /// s'il n'y en avait pas — de quoi distinguer « il en faut un » de
        /// « ce n'est pas le bon ».
        #[serde(default)]
        wrong: bool,
    },
    /// Un code d'invitation vient d'être créé (réponse à AdminCreateInvite).
    InviteCreated { code: String },
    /// Message d'information (succès d'une action admin, ...).
    Info { message: String },
    /// Les fichiers partagés, du plus récent au plus ancien — les
    /// [`FICHIERS_LISTE_MAX`] derniers au plus : `tronque` dit qu'il y en a
    /// d'autres. Réponse à `AdminListFichiers` et à `AdminSupprimerFichiers`.
    AdminFichiers {
        fichiers: Vec<FichierPartage>,
        /// Le volume de tout le stock, et son plafond (0 : sans plafond).
        #[serde(default)]
        total_octets: u64,
        #[serde(default)]
        plafond_octets: u64,
        #[serde(default)]
        tronque: bool,
    },
    /// Rapport qualité réseau : pertes mesurées par le serveur sur le flux
    /// montant du destinataire (en %). Sert au débit adaptatif.
    NetQuality { loss_pct: f32 },
    /// Réponse à `PorteOuvrir`, à l'hôte seul : la porte est ouverte, voici
    /// le lien à partager. Le salon temporaire arrive à part, par
    /// `ChannelsUpdated`, avec son `expire_le`.
    PorteOuverte {
        slug: String,
        /// Le lien complet (`https://ts.baws.fun:8080/salon1`), construit
        /// par le serveur depuis son adresse web publique — réglée dans
        /// Admin → Serveur, ou `KI_PUBLIC_URL` —, jamais depuis l'en-tête
        /// `Host` d'une requête, qu'un visiteur choisit. Sans adresse
        /// connue, le chemin seul (`/salon1`) : le client le complète avec
        /// l'adresse par laquelle il joint le serveur.
        url: String,
        /// Le salon temporaire créé pour cette porte.
        salon: ChannelId,
        /// Fermeture au plus tard (ms Unix).
        expire_le: u64,
    },
    /// Quelqu'un frappe à une porte : de quoi afficher « Kevin veut
    /// rejoindre par le web » avec Accepter / Refuser. Envoyé à l'hôte et
    /// à tout connecté détenant « Expulser ». Se répond par
    /// [`ClientMsg::PorteRepondre`]. Un client antérieur jette ce message
    /// sans bruit — il ne peut pas répondre, c'est la seule conséquence.
    PorteDemande {
        slug: String,
        demande_id: u64,
        /// Le nom qu'il s'est donné, déjà nettoyé comme un pseudo par le
        /// serveur — le client passe quand même par `safe_display`.
        nom: String,
        /// Son adresse, tronquée (« 82.65.x.x ») : assez pour reconnaître
        /// un insistant, pas assez pour le pister.
        #[serde(default)]
        ip_masquee: String,
    },
    /// L'état complet d'une porte, poussé à l'hôte et aux détenteurs
    /// d'« Expulser » à chaque changement — une entrée, un départ, une
    /// demande qui arrive ou qui expire. Un état et non des événements :
    /// trente demandes en rafale font une seule liste, pas trente
    /// bannières.
    PorteEtat {
        slug: String,
        salon: ChannelId,
        #[serde(default)]
        invites: Vec<InviteWeb>,
        #[serde(default)]
        demandes: Vec<DemandeWeb>,
        /// Fermeture au plus tard (ms Unix).
        #[serde(default)]
        expire_le: u64,
        /// Le lien de la porte, comme dans [`ServerMsg::PorteOuverte`] —
        /// pour qui la gère sans l'avoir ouverte, pour l'hôte revenu d'une
        /// reconnexion, et à nouveau quand l'adresse publique change. Vide
        /// chez un serveur d'avant 0.1.45.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        url: String,
    },
    /// À l'invité web, par sa porte : « Voilà ki-chat ». Une invitation à
    /// usage unique, valable sept jours, créée par le serveur au nom de
    /// l'hôte quand il clique « L'inviter dans ki-chat » — et postée en
    /// message système dans le salon, pour que tout le monde la voie.
    /// Un client ki-chat ne le reçoit jamais.
    PorteInvitation {
        code: String,
        /// L'adresse à saisir (« ts.baws.fun:9988 »).
        serveur: String,
        /// Le lien de téléchargement ([`PORTE_TELECHARGEMENT`]).
        telechargement: String,
    },
    /// La porte est fermée : par l'hôte, par expiration, ou faute
    /// d'invité. À l'hôte, aux détenteurs d'« Expulser » et aux invités
    /// (pour qui c'est la fin de la page). Le salon disparaît par
    /// `ChannelsUpdated`, comme d'habitude.
    PorteFermee {
        slug: String,
        /// En toutes lettres et en français (« fermée par redik »,
        /// « expirée », « plus personne depuis dix minutes »).
        #[serde(default)]
        motif: String,
    },
    /// Une conversation avec Claude, entière : la réponse à
    /// `ClaudeHistorique` et à `ClaudeEffacer`. `de` : à qui elle est —
    /// soi, ou le membre que le propriétaire relit.
    ClaudeConversation {
        de: UserId,
        messages: Vec<MessageClaude>,
        #[serde(default)]
        etat: EtatClaude,
    },
    /// Un message de plus dans sa conversation : sa question telle que le
    /// serveur l'a retenue, puis la réponse de Claude.
    ClaudeMessage {
        message: MessageClaude,
        #[serde(default)]
        etat: EtatClaude,
    },
    /// Ce que Claude est en train de faire pour répondre (« cherche
    /// "haven" dans les messages »), le temps que ça dure.
    ClaudeEtape { texte: String },
    /// Claude n'a pas répondu, et pourquoi, en toutes lettres.
    ClaudeErreur {
        message: String,
        #[serde(default)]
        etat: EtatClaude,
    },
    /// Propriétaire : qui se sert de Claude et ce que ça a coûté, avec les
    /// réglages du moment et les modèles entre lesquels choisir.
    ClaudeMembres {
        membres: Vec<UsageClaude>,
        #[serde(default)]
        modele: String,
        #[serde(default)]
        par_jour: u32,
        #[serde(default)]
        modeles: Vec<ModeleClaude>,
    },
    /// Un message privé de plus dans la conversation avec `avec` : celui
    /// qu'on vient d'envoyer (retenu par le serveur) ou celui qu'on reçoit.
    PriveMessage { avec: UserId, message: MessagePrive },
    /// La conversation privée avec `avec`, entière : la réponse à
    /// `PriveHistorique`, et l'avis qu'elle vient d'être effacée (vide).
    PriveConversation { avec: UserId, messages: Vec<MessagePrive> },
    /// À la connexion, et quand un de ses appareils a lu : les conversations
    /// privées où l'on a des messages, et ce qu'on n'y a pas lu.
    PriveApercus { conversations: Vec<ApercuPrive> },
    /// Le catalogue des modules de ce serveur (`None` : il n'en a pas). La
    /// réponse à `ClientMsg::DemanderCatalogue`, et à
    /// `ClientMsg::PublierCatalogue` pour le propriétaire qui l'a publié ;
    /// les autres l'apprennent à leur prochaine connexion. Le client le
    /// vérifie lui-même : le serveur le transmet, il ne le garantit pas.
    CatalogueModules {
        #[serde(default)]
        catalogue: Option<CatalogueSigne>,
    },
    /// Le catalogue que le propriétaire voulait publier n'est pas publié :
    /// `raison` dit pourquoi, en toutes lettres et en français (série déjà
    /// dépassée, signature fausse…). Un `Error` aurait fait l'affaire pour
    /// l'affichage, pas pour rattacher le refus à la publication en cours.
    CatalogueRefuse { raison: String },
    /// Ta demande d'aide est partie : `session` la désigne désormais.
    AideEnvoyee { session: u64, depanneur: UserId },
    /// Ta demande d'aide, ou ta prise en main, n'a pas abouti : `raison`
    /// dit pourquoi, en toutes lettres et en français.
    AideRefusee { raison: String },
    /// Au dépanneur : `nom` demande ton aide. L'identifiant RustDesk ne
    /// viendra qu'avec `AideConnecter`, si tu prends la main.
    AideDemandee { session: u64, de: UserId, nom: String, admin: bool },
    /// Aux deux membres : le dépanneur a pris la main — chez la personne
    /// aidée, RustDesk va demander d'accepter.
    AidePrise { session: u64 },
    /// À l'appareil du dépanneur qui a pris la main : de quoi lancer
    /// RustDesk vers la personne aidée.
    AideConnecter { session: u64, id_rustdesk: String },
    /// Aux deux membres : la session est finie (refusée, annulée,
    /// terminée, personne parti) — chez la personne aidée, RustDesk
    /// s'arrête.
    AideFinie { session: u64, raison: String },
    /// Une soirée vient de changer (une réponse, une heure, sa fin et son
    /// résumé) : à tous ceux qui voient son salon.
    SoireePrevue { soiree: Box<SoireeDuSalon> },
    /// À qui a dit oui ou peut-être : elle commence, ou elle change.
    SoireeRappel { salon: ChannelId, message: MsgRef, jeu: String, quand: u64, motif: MotifSoiree },
    /// Un geste refusé sur une soirée, et pourquoi — à celui qui l'a fait.
    SoireeRefus { message: String },
    /// Réponse au Ping.
    Pong,
}

// ---------------------------------------------------------------------
// Les portes web
// ---------------------------------------------------------------------
//
// Une porte, c'est un lien `https://<serveur>/s/<slug>` qui mène à un salon
// textuel temporaire. Qui frappe donne un nom, un membre l'accepte, et il
// écrit dans le salon depuis son navigateur, sans compte. À la fermeture, le
// salon est effacé. Les invités ne sont pas des comptes : ils vivent dans
// une plage d'identifiants réservée, portent « (web) » dans leur nom, et ne
// reçoivent jamais rien d'un autre salon.

/// Premier identifiant de la plage réservée aux invités web : `1 << 62`.
///
/// Les comptes partent de 1 et s'incrémentent ; 0 est le serveur lui-même,
/// [`MUSIQUE_ID`] le bot. Rien ne s'approche de 4,6 × 10¹⁸ comptes : aucune
/// collision possible. Un invité reçoit un identifiant unique dans cette
/// plage pour la durée de sa session ; le même nom qui revient plus tard
/// en reçoit un autre.
pub const INVITE_ID_BASE: UserId = 1 << 62;
/// Dernier identifiant de la plage des invités, exclus : `1 << 63`. Le bot
/// musique, tout en haut, reste en dehors.
pub const INVITE_ID_FIN: UserId = 1 << 63;
/// Le pas entre deux identifiants d'invités : `1 << 10`. La page web lit
/// ces identifiants en JavaScript — dans le JSON des messages, et dans les
/// trames voix — où un nombre est un double à 53 bits de mantisse : entre
/// 2⁶² et 2⁶³, seuls les multiples de 2¹⁰ s'écrivent exactement, les
/// autres s'arrondissent au plus proche et deux invités se confondraient.
/// Le serveur n'attribue donc que `INVITE_ID_BASE + k × INVITE_ID_PAS` ;
/// un client ki-chat, en `u64`, n'en a que faire.
pub const INVITE_ID_PAS: UserId = 1 << 10;

/// Un identifiant de la plage des invités web ?
pub fn est_invite(id: UserId) -> bool {
    (INVITE_ID_BASE..INVITE_ID_FIN).contains(&id)
}

/// Un compte, au sens d'une personne membre : ni le serveur (0), ni le bot
/// musique, ni un invité web. C'est le filtre des mentions et des sons —
/// ce qui vient d'ailleurs que d'un membre ne nomme personne.
pub fn est_compte(id: UserId) -> bool {
    id != 0 && id != MUSIQUE_ID && !est_invite(id)
}

/// Ce que le serveur colle au nom d'un invité (« Kevin (web) ») pour que
/// les membres voient d'un coup d'œil que ce n'est pas un compte. La
/// contrepartie : aucun pseudo de compte ne peut finir ainsi.
pub const INVITE_SUFFIXE: &str = " (web)";

/// Longueur d'un slug de porte, en caractères.
pub const PORTE_SLUG_MIN: usize = 3;
pub const PORTE_SLUG_MAX: usize = 24;

/// Un slug de porte acceptable : de [`PORTE_SLUG_MIN`] à [`PORTE_SLUG_MAX`]
/// caractères parmi `a-z`, `0-9` et `-`. Minuscules seulement — un lien se
/// dicte à voix haute, et « Salon1 » et « salon1 » ne doivent pas être deux
/// portes. La même règle chez le client (pour ne pas envoyer ce qui sera
/// refusé) et chez le serveur (qui ne croit pas le client).
pub fn slug_valide(slug: &str) -> bool {
    (PORTE_SLUG_MIN..=PORTE_SLUG_MAX).contains(&slug.len())
        && slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !SLUGS_RESERVES.contains(&slug)
}

/// Les noms que les routes du serveur prennent déjà : une porte ainsi nommée
/// avait un lien court (`/diag`, `/upload`…) qui menait ailleurs que chez
/// elle.
const SLUGS_RESERVES: [&str; 9] =
    ["upload", "clips", "tel", "diag", "diag-resume", "admin", "musique", "files", "porte"];

/// Durée de vie maximale d'une porte : six heures, une soirée entière —
/// une partie avec un invité a déjà duré cinq heures et demie. Une porte
/// n'est pas pour autant un salon permanent ouvert sur Internet.
pub const PORTE_TTL_MAX_SECS: u64 = 6 * 60 * 60;
/// Une porte sans invité ferme au bout de dix minutes.
pub const PORTE_VIDE_SECS: u64 = 10 * 60;
/// Portes ouvertes en même temps, au plus.
pub const PORTES_MAX: usize = 5;
/// Invités par porte, au plus.
pub const PORTE_INVITES_MAX: usize = 20;
/// Demandes en attente par porte, au plus — et une seule par adresse.
pub const PORTE_DEMANDES_MAX: usize = 5;
/// Longueur maximale du motif d'un refus, en caractères.
pub const MAX_PORTE_MOTIF: usize = 200;
/// Où télécharger ki-chat, tel que la page web et l'invitation le donnent :
/// la dernière version publiée sur la forge du groupe (le dépôt GitHub est
/// fermé depuis novembre 2026). La page de la porte ne suit qu'un lien de
/// cette forge (`porte.js`).
pub const PORTE_TELECHARGEMENT: &str = "https://git.baws.fun/Drion/ki-chat/releases/latest";

/// Longueur maximale de l'adresse web publique, en octets.
pub const MAX_ADRESSE_WEB: usize = 200;

/// Les thèmes qu'un administrateur peut mettre à tout le monde, par leur
/// clé : celle de `Theme::cle`, dans `ki-ui-base`.
pub const THEMES_IMPOSABLES: [&str; 2] = ["noel", "nouvel-an"];

/// L'adresse web publique telle qu'un admin la tape, rendue canonique :
/// `ts.baws.fun:8080` devient `https://ts.baws.fun:8080` — sans schéma, un
/// navigateur tenterait `http://`, et la page, servie en TLS, ne
/// s'ouvrirait pas. Schéma et hôte en minuscules, pas de barre finale ; un
/// chemin est permis (un serveur derrière `https://exemple.fr/ki`). Vide
/// reste vide : retour à l'automatique.
///
/// Refusé : un autre schéma que `http(s)`, un hôte vide ou illisible, un
/// port hors de `1..=65535`, un identifiant (`moi@`), une requête, un
/// fragment, une espace. La même règle chez le client (qui montre l'erreur
/// avant l'envoi) et chez le serveur (qui ne croit pas le client).
pub fn normaliser_adresse_web(brut: &str) -> Result<String, String> {
    let brut = brut.trim();
    if brut.is_empty() {
        return Ok(String::new());
    }
    if brut.len() > MAX_ADRESSE_WEB {
        return Err(format!("adresse trop longue : {MAX_ADRESSE_WEB} caractères au plus"));
    }
    let (schema, reste) = match brut.split_once("://") {
        Some((schema, reste)) => (schema.to_ascii_lowercase(), reste),
        None => ("https".to_string(), brut),
    };
    if schema != "https" && schema != "http" {
        return Err(format!("« {schema}:// » : l'adresse commence par https://"));
    }
    let reste = reste.trim_end_matches('/');
    let (autorite, chemin) = reste.split_at(reste.find('/').unwrap_or(reste.len()));
    let (hote, port) = match autorite.strip_prefix('[') {
        // IPv6 : entre crochets, le port après.
        Some(v6) => {
            let Some((ip, apres)) = v6.split_once(']') else {
                return Err("adresse IPv6 sans crochet fermant".into());
            };
            if ip.is_empty() || !ip.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.') {
                return Err(format!("« {ip} » n'est pas une adresse IPv6"));
            }
            let port = match apres {
                "" => None,
                p => Some(p.strip_prefix(':').ok_or("après l'adresse IPv6, seul un port (« :8080 »)")?),
            };
            (format!("[{}]", ip.to_ascii_lowercase()), port)
        }
        None => {
            let (hote, port) = match autorite.rsplit_once(':') {
                Some((hote, port)) => (hote, Some(port)),
                None => (autorite, None),
            };
            if hote.is_empty() {
                return Err("il manque l'hôte : ex. ts.baws.fun:8080".into());
            }
            if !hote.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
                return Err(format!(
                    "« {hote} » : un hôte ne contient que des lettres, des chiffres, des points et des tirets"
                ));
            }
            (hote.to_ascii_lowercase(), port)
        }
    };
    let port = match port {
        None => String::new(),
        Some(p) => match p.parse::<u16>() {
            Ok(n) if n > 0 && p.chars().all(|c| c.is_ascii_digit()) => format!(":{n}"),
            _ => return Err(format!("« {p} » n'est pas un port (1 à 65535)")),
        },
    };
    if !chemin.chars().all(|c| c.is_ascii_alphanumeric() || "/-._~%".contains(c)) {
        return Err("après l'hôte, ni espace, ni « ? », ni « # »".into());
    }
    Ok(format!("{schema}://{hote}{port}{chemin}"))
}

/// Un invité web présent dans un salon temporaire, vu de l'hôte.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteWeb {
    /// Son identifiant de session, dans la plage [`INVITE_ID_BASE`].
    pub invite_id: UserId,
    /// Son nom **avec** le suffixe « (web) », tel qu'il signe ses messages.
    pub nom: String,
    /// Entré à (ms Unix).
    #[serde(default)]
    pub depuis: u64,
    /// Le salon vocal où l'hôte l'a mis, s'il y est ([`ClientMsg::PorteVocal`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vocal: Option<ChannelId>,
}

/// Quelqu'un qui attend derrière une porte.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemandeWeb {
    pub demande_id: u64,
    pub nom: String,
    /// A frappé à (ms Unix).
    #[serde(default)]
    pub depuis: u64,
}

#[cfg(test)]
mod portes_tests {
    use super::*;

    /// La plage des invités ne touche ni les comptes, ni le serveur, ni le
    /// bot ; et `est_compte` est le filtre exact des mentions.
    #[test]
    fn la_plage_des_invites_est_a_part() {
        assert!(!est_invite(0));
        assert!(!est_invite(1));
        assert!(!est_invite(INVITE_ID_BASE - 1));
        assert!(est_invite(INVITE_ID_BASE));
        assert!(est_invite(INVITE_ID_BASE + 12_345));
        assert!(est_invite(INVITE_ID_FIN - 1));
        assert!(!est_invite(INVITE_ID_FIN));
        assert!(!est_invite(MUSIQUE_ID));
        assert!(!est_invite(u64::MAX));

        assert!(est_compte(1));
        assert!(est_compte(INVITE_ID_BASE - 1));
        assert!(!est_compte(0));
        assert!(!est_compte(MUSIQUE_ID));
        assert!(!est_compte(INVITE_ID_BASE));
    }

    /// Un identifiant d'invité survit au passage par un double JavaScript :
    /// c'est ce que garantit le pas, et ce qu'un pas de 1 ne garantit pas.
    #[test]
    fn un_identifiant_d_invite_tient_dans_un_double() {
        for k in [0u64, 1, 2, 3, 19, 20_000] {
            let id = INVITE_ID_BASE + k * INVITE_ID_PAS;
            assert!(est_invite(id));
            assert_eq!(id as f64 as u64, id, "k = {k}");
        }
        assert_ne!((INVITE_ID_BASE + 1) as f64 as u64, INVITE_ID_BASE + 1, "sans le pas, l'arrondi mange l'unité");
    }

    /// Un slug se dicte à voix haute : minuscules, chiffres, tirets, ni
    /// trop court ni trop long.
    #[test]
    fn un_slug_de_porte_se_dicte_a_voix_haute() {
        assert!(slug_valide("salon1"));
        assert!(slug_valide("abc"));
        assert!(slug_valide("soiree-du-samedi-2026"));
        assert!(slug_valide(&"a".repeat(PORTE_SLUG_MAX)));
        assert!(!slug_valide("ab"));
        assert!(!slug_valide(&"a".repeat(PORTE_SLUG_MAX + 1)));
        assert!(!slug_valide("Salon1"));
        assert!(!slug_valide("salon 1"));
        assert!(!slug_valide("salon_1"));
        assert!(!slug_valide("salon/1"));
        assert!(!slug_valide("été"));
        assert!(!slug_valide(""));
    }

    /// Chaque message de porte fait l'aller-retour tel quel, sous le nom
    /// `snake_case` que la page web lit aussi.
    #[test]
    fn les_messages_de_porte_font_l_aller_retour() {
        let allers: Vec<ClientMsg> = vec![
            ClientMsg::PorteOuvrir { slug: "salon1".into(), nom_salon: "Soirée".into(), ttl_secs: 3600 },
            ClientMsg::PorteRepondre { demande_id: 7, accepter: false, motif: "pas ce soir".into() },
            ClientMsg::PorteExpulser { invite_id: INVITE_ID_BASE + 1 },
            ClientMsg::PorteFermer { slug: "salon1".into() },
            ClientMsg::PorteVocal { invite_id: INVITE_ID_BASE + 1, channel: Some(4) },
            ClientMsg::PorteVocal { invite_id: INVITE_ID_BASE + 1, channel: None },
            ClientMsg::PorteOffrir { invite_id: INVITE_ID_BASE + 1 },
        ];
        let types = [
            "porte_ouvrir",
            "porte_repondre",
            "porte_expulser",
            "porte_fermer",
            "porte_vocal",
            "porte_vocal",
            "porte_offrir",
        ];
        for (msg, attendu) in allers.iter().zip(types) {
            let json = serde_json::to_string(msg).unwrap();
            assert!(json.contains(&format!("\"type\":\"{attendu}\"")), "{json}");
            let relu: ClientMsg = serde_json::from_str(&json).unwrap();
            assert_eq!(serde_json::to_string(&relu).unwrap(), json);
        }
        // `PorteVocal` sans salon : le champ ne voyage pas.
        let sortie = serde_json::to_string(&allers[5]).unwrap();
        assert!(!sortie.contains("channel"), "{sortie}");

        let retours: Vec<ServerMsg> = vec![
            ServerMsg::PorteOuverte {
                slug: "salon1".into(),
                url: "https://ts.baws.fun/s/salon1".into(),
                salon: 9,
                expire_le: 1_800_000_000_000,
            },
            ServerMsg::PorteDemande {
                slug: "salon1".into(),
                demande_id: 7,
                nom: "Kevin".into(),
                ip_masquee: "82.65.x.x".into(),
            },
            ServerMsg::PorteEtat {
                slug: "salon1".into(),
                salon: 9,
                invites: vec![InviteWeb {
                    invite_id: INVITE_ID_BASE + 1,
                    nom: "Kevin (web)".into(),
                    depuis: 1_700_000_000_000,
                    vocal: Some(4),
                }],
                demandes: vec![DemandeWeb { demande_id: 8, nom: "Léa".into(), depuis: 1_700_000_001_000 }],
                expire_le: 1_800_000_000_000,
                url: "https://ts.baws.fun:8080/salon1".into(),
            },
            ServerMsg::PorteInvitation {
                code: "ki-abcdefghij".into(),
                serveur: "ts.baws.fun:9988".into(),
                telechargement: PORTE_TELECHARGEMENT.into(),
            },
            ServerMsg::PorteFermee { slug: "salon1".into(), motif: "expirée".into() },
        ];
        let types = ["porte_ouverte", "porte_demande", "porte_etat", "porte_invitation", "porte_fermee"];
        for (msg, attendu) in retours.iter().zip(types) {
            let json = serde_json::to_string(msg).unwrap();
            assert!(json.contains(&format!("\"type\":\"{attendu}\"")), "{json}");
            let relu: ServerMsg = serde_json::from_str(&json).unwrap();
            assert_eq!(serde_json::to_string(&relu).unwrap(), json);
        }

        // L'état d'une porte se relit champ à champ.
        let json = serde_json::to_string(&retours[2]).unwrap();
        let ServerMsg::PorteEtat { invites, demandes, expire_le, .. } = serde_json::from_str(&json).unwrap() else {
            panic!("ce n'est pas un PorteEtat");
        };
        assert_eq!(invites[0].vocal, Some(4));
        assert_eq!(invites[0].nom, "Kevin (web)");
        assert_eq!(demandes[0].demande_id, 8);
        assert_eq!(expire_le, 1_800_000_000_000);
    }

    /// Les champs optionnels ont leur défaut : un client d'avant les portes
    /// envoie `porte_ouvrir` avec le seul slug, un serveur d'avant n'envoie
    /// ni `expire_le` sur un salon ni `invite` sur un membre — et un salon
    /// ordinaire d'aujourd'hui ne dit pas qu'il n'expire pas.
    #[test]
    fn les_anciennes_formes_se_relisent() {
        let msg: ClientMsg = serde_json::from_str(r#"{"type":"porte_ouvrir","slug":"salon1"}"#).unwrap();
        let ClientMsg::PorteOuvrir { slug, nom_salon, ttl_secs } = msg else { panic!("ce n'est pas un PorteOuvrir") };
        assert_eq!(slug, "salon1");
        assert!(nom_salon.is_empty());
        assert_eq!(ttl_secs, 0);
        let msg: ClientMsg =
            serde_json::from_str(r#"{"type":"porte_repondre","demande_id":3,"accepter":true}"#).unwrap();
        let ClientMsg::PorteRepondre { motif, accepter, .. } = msg else { panic!("ce n'est pas un PorteRepondre") };
        assert!(accepter && motif.is_empty());
        let msg: ClientMsg =
            serde_json::from_str(r#"{"type":"porte_vocal","invite_id":4611686018427387905}"#).unwrap();
        let ClientMsg::PorteVocal { invite_id, channel } = msg else { panic!("ce n'est pas un PorteVocal") };
        assert!(est_invite(invite_id) && channel.is_none());

        let msg: ServerMsg = serde_json::from_str(
            r#"{"type":"porte_etat","slug":"salon1","salon":9}"#,
        )
        .unwrap();
        let ServerMsg::PorteEtat { invites, demandes, expire_le, .. } = msg else { panic!("ce n'est pas un PorteEtat") };
        assert!(invites.is_empty() && demandes.is_empty() && expire_le == 0);
        let msg: ServerMsg = serde_json::from_str(r#"{"type":"porte_fermee","slug":"salon1"}"#).unwrap();
        let ServerMsg::PorteFermee { motif, .. } = msg else { panic!("ce n'est pas un PorteFermee") };
        assert!(motif.is_empty());

        // Un salon d'un serveur antérieur, sans `expire_le`.
        let ancien = r#"{"id":3,"name":"général","kind":"text","position":0,"locked":false}"#;
        let salon: ChannelInfo = serde_json::from_str(ancien).unwrap();
        assert_eq!(salon.expire_le, None);
        let json = serde_json::to_string(&salon).unwrap();
        assert!(!json.contains("expire_le"), "{json}");
        let temporaire = ChannelInfo { expire_le: Some(1_800_000_000_000), ..salon };
        let json = serde_json::to_string(&temporaire).unwrap();
        assert!(json.contains("\"expire_le\":1800000000000"), "{json}");
        assert_eq!(serde_json::from_str::<ChannelInfo>(&json).unwrap().expire_le, Some(1_800_000_000_000));
        // Ni `debit_hd` : un salon ordinaire, et rien d'écrit tant qu'il
        // l'est.
        assert_eq!(salon.debit_hd, None);
        assert!(!json.contains("debit_hd"), "{json}");
        let hd = ChannelInfo { debit_hd: Some(128_000), kind: ChannelKind::Voice, ..temporaire };
        let json = serde_json::to_string(&hd).unwrap();
        assert_eq!(serde_json::from_str::<ChannelInfo>(&json).unwrap().debit_hd, Some(128_000));
        let msg: ClientMsg = serde_json::from_str(r#"{"type":"admin_set_channel_hd","channel":7}"#).unwrap();
        assert!(matches!(msg, ClientMsg::AdminSetChannelHd { channel: 7, debit: None }));

        // Un membre d'un serveur antérieur, sans `invite`.
        let ancien = r#"{"user_id":1,"username":"alice","speaking":false}"#;
        let m: Member = serde_json::from_str(ancien).unwrap();
        assert!(!m.invite);
        let json = serde_json::to_string(&m).unwrap();
        assert!(!json.contains("invite"), "un membre ordinaire ne dit pas qu'il n'est pas invité : {json}");
        let invite = Member { user_id: INVITE_ID_BASE, username: "Kevin (web)".into(), invite: true, ..m };
        let json = serde_json::to_string(&invite).unwrap();
        assert!(json.contains("\"invite\":true"), "{json}");
        let relu: Member = serde_json::from_str(&json).unwrap();
        assert!(relu.invite && est_invite(relu.user_id));
        assert!(relu.username.ends_with(INVITE_SUFFIXE));
    }
}

/// Un fichier partagé, vu de l'administration (Admin → Fichiers).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FichierPartage {
    /// Son identifiant : le dossier `files/<id>` du serveur, seize
    /// caractères hexadécimaux ([`id_de_fichier_valide`]).
    pub id: String,
    /// Le nom du fichier principal (la vidéo convertie, l'image, le
    /// document).
    pub nom: String,
    /// Ce qu'il occupe sur le disque, poster et fiche compris.
    pub octets: u64,
    /// Déposé à (ms Unix).
    pub date_ms: u64,
    /// « video », « image » ou « autre ».
    pub genre: String,
    /// Qui l'a envoyé : l'index des envois du serveur, sinon l'auteur du
    /// premier message qui le partage. Vide : on ne sait pas.
    #[serde(default)]
    pub auteur: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auteur_id: Option<UserId>,
    /// Les salons où il est partagé (trois au plus), et combien de messages
    /// le montrent encore.
    #[serde(default)]
    pub salons: Vec<String>,
    #[serde(default)]
    pub messages: u32,
    /// Son chemin sur le serveur (`/files/<id>/<nom>`), pour l'ouvrir.
    #[serde(default)]
    pub chemin: String,
}

/// Fichiers supprimés au plus par demande.
pub const FICHIERS_PAR_LOT: usize = 300;
/// Fichiers listés au plus : la liste tient dans une ligne de protocole.
pub const FICHIERS_LISTE_MAX: usize = 300;

/// Un identifiant de fichier partagé : seize caractères hexadécimaux en
/// minuscules, comme le serveur les tire — rien d'autre ne désigne un
/// dossier du stock, et surtout pas « .. ».
pub fn id_de_fichier_valide(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Les fichiers du stock qu'un texte partage : chaque `/files/<id>/` qu'il
/// contient (un lien complet ou un chemin), sans doublon, dans l'ordre.
pub fn ids_de_fichiers(texte: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut reste = texte;
    while let Some(i) = reste.find("/files/") {
        reste = &reste[i + "/files/".len()..];
        let Some(id) = reste.get(..16) else { break };
        if id_de_fichier_valide(id) && reste[16..].starts_with('/') && !ids.iter().any(|x| x == id) {
            ids.push(id.to_string());
        }
    }
    ids
}

/// Identité publique d'un serveur, définie par ses admins et distribuée
/// aux clients authentifiés.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    /// Nom affiché. Vide = jamais défini, le client retombe sur l'adresse.
    #[serde(default)]
    pub name: String,
    /// Logo : vignette PNG carrée encodée en base64. `None` = pas de logo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Le salon du fil de jeu VALORANT : le serveur y annonce les parties
    /// finies des membres liés. `None` = fil éteint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fil_valorant: Option<ChannelId>,
    /// Les membres sans « Contrôler la musique » peuvent chercher et
    /// ajouter des morceaux en fin de file — pas piloter.
    #[serde(default)]
    pub musique_membres_ajoutent: bool,
    /// L'adresse web publique réglée par un admin
    /// ([`ClientMsg::AdminSetAdresseWeb`]), déjà normalisée : schéma, hôte
    /// et port, sans barre finale. Vide : jamais réglée.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub adresse_web: String,
    /// Le thème mis à tout le monde ([`ClientMsg::AdminSetTheme`]), l'un de
    /// [`THEMES_IMPOSABLES`]. `None` : chacun garde le sien.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_impose: Option<String>,
}

/// Ce qu'un admin veut faire du logo du serveur.
///
/// Un `Option<Option<String>>` dirait la même chose mais se lirait mal, en
/// Rust comme en JSON.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum IconChange {
    /// Laisser le logo tel quel.
    #[default]
    Keep,
    /// Retirer le logo.
    Clear,
    /// Remplacer le logo.
    Set { data: String },
}

/// Taille maximale d'un logo de serveur, en octets de base64 (~96 Kio).
/// Une vignette 64×64 en fait typiquement 3 à 8.
pub const MAX_SERVER_ICON: usize = 96 * 1024;
/// Même plafond pour une photo de profil.
pub const MAX_AVATAR: usize = MAX_SERVER_ICON;
/// Longueur maximale du nom d'un serveur, en caractères.
pub const MAX_SERVER_NAME: usize = 40;

/// Côté maximal admis pour une vignette (logo de serveur, photo de profil).
/// L'application en produit des 64×64 ; la marge couvre les écrans denses.
pub const MAX_THUMBNAIL_PX: u32 = 256;

// ---------------------------------------------------------------------
// Bornes des entrées
// ---------------------------------------------------------------------
//
// Tout ce qui traverse le réseau vient d'un pair qu'on ne contrôle pas :
// notre application se comporte bien, mais rien n'oblige l'autre bout à
// être notre application. Chaque champ a donc une borne, et elle est
// définie ici pour que le client et le serveur appliquent la même.

/// Longueur maximale d'une ligne du flux de contrôle, en octets.
///
/// C'est la borne la plus fondamentale : elle est **sous** le JSON. Un
/// lecteur de lignes ordinaire fait grandir son tampon jusqu'au prochain
/// saut de ligne — un pair qui n'en envoie jamais épuise la mémoire d'en
/// face sans avoir à s'authentifier. Dimensionnée sur le plus gros message
/// légitime : une vignette en base64 dans son enveloppe JSON.
pub const MAX_LINE: usize = 160 * 1024;

/// La version du protocole, échangée dans `Auth` et `Welcome`. Elle monte
/// quand un message change d'une façon qu'un pair plus ancien ne lirait pas.
/// 1 : la première numérotée (0.1.52).
/// 2 : les règles en plus de la table de cartes — le 7 qui échange, le 0
/// qui fait tourner — et leurs événements (0.1.65). Un client plus ancien
/// reçoit le fil des coups sans eux (`TableCartes::pour_protocole`).
///
/// Elle n'a pas monté avec les appareils multiples (`Auth::appareil`,
/// `Member::mobile`) : deux champs facultatifs, qu'un pair ancien ignore.
pub const PROTOCOLE: u32 = 2;

/// Codes de fermeture de la connexion QUIC (« application close ») : ce que
/// le serveur dit en raccrochant. Un client qui les connaît sait qu'il ne
/// doit **pas** se reconnecter tout seul ; les autres codes (0) valent pour
/// une fermeture ordinaire. Le motif voyage dans la fermeture elle-même, en
/// UTF-8 : un message déposé juste avant de raccrocher ne partait jamais.
pub const FERMETURE_EXPULSE: u32 = 0x4b10;
/// Compte banni : le motif accompagne la fermeture.
pub const FERMETURE_BANNI: u32 = 0x4b11;
/// Mot de passe réinitialisé par un modérateur : la session ouverte avec
/// l'ancien est close, et se reconnecter avec lui échouerait.
pub const FERMETURE_MOT_DE_PASSE: u32 = 0x4b12;
/// Le motif qui accompagne [`FERMETURE_MOT_DE_PASSE`] quand c'est le membre
/// lui-même qui a changé son mot de passe, depuis un autre appareil — et non
/// un modérateur qui l'a réinitialisé (motif vide).
pub const MOTIF_MOT_DE_PASSE_CHANGE: &str = "change";

/// Le temps qu'une expulsion tient le compte dehors, en secondes : le
/// serveur refuse la reconnexion jusque-là, et le client le dit.
pub const EXPULSION_S: u64 = 5 * 60;

/// Le budget du message de la page du groupe ([`ServerMsg::StatsValorant`]),
/// sous [`MAX_LINE`] avec la marge que `history.rs` s'accorde déjà : une
/// ligne qui dépasse ferme la connexion des deux côtés, et trente fiches
/// pleines la rempliraient sans mal. Le serveur allège tout le monde d'un
/// cran tant que sa ligne dépasse ce budget.
pub const STATS_MAX_BYTES: usize = MAX_LINE - 8 * 1024;

/// Longueur maximale d'un message de chat, en caractères.
pub const MAX_CHAT_TEXT: usize = 4000;
/// Longueur maximale d'un pseudo, en caractères.
pub const MAX_USERNAME: usize = 32;
/// Longueur maximale d'un mot de passe, en octets. Argon2 travaille à coût
/// fixe, mais rien ne justifie d'accepter un mot de passe démesuré.
pub const MAX_PASSWORD: usize = 256;
/// Longueur maximale d'un code d'invitation, en octets.
pub const MAX_INVITE: usize = 64;
/// Longueur maximale d'une requête de recherche, en caractères.
pub const MAX_SEARCH_QUERY: usize = 128;
/// Résultats de recherche rendus au plus. Au-delà, on ne lit plus une liste :
/// on affine sa requête.
pub const MAX_SEARCH_HITS: usize = 100;
/// Sauts de ligne consécutifs tolérés dans un message.
const MAX_BLANK_LINES: usize = 3;

/// Caractère à retirer d'un texte reçu.
///
/// Deux familles : les caractères de contrôle (hors saut de ligne et
/// tabulation), et les **commandes bidirectionnelles** Unicode. Ces
/// dernières inversent le sens d'affichage du texte qui suit : elles
/// permettent de faire lire à l'écran tout autre chose que ce qui est
/// réellement écrit, donc de maquiller un lien ou d'imiter le message de
/// quelqu'un d'autre.
fn is_dangerous(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(c,
            // U+061C, la marque de lettre arabe, est une commande
            // bidirectionnelle comme les autres : elle manquait.
            '\u{061c}'
            | '\u{200e}' | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}')
}

/// Un caractère qui n'a rien à faire dans un **nom** — pseudo de compte ou
/// nom d'invité : commande bidirectionnelle, caractère invisible ou de mise
/// en forme, espace d'un autre genre que l'espace ordinaire.
///
/// Un message les tolère (un émoji composé a besoin du liant U+200D) ; un
/// nom, non : il s'affiche partout, et ces caractères n'y servent qu'à se
/// faire passer pour quelqu'un d'autre — « Redik » et « Re​dik », un espace
/// de largeur nulle au milieu, s'affichent pareil. Les homoglyphes (un « е »
/// cyrillique pour un « e ») ne sont pas couverts : il faudrait une table de
/// confusion entière.
pub fn caractere_de_nom_refuse(c: char) -> bool {
    is_dangerous(c)
        || (c.is_whitespace() && c != ' ')
        || matches!(c,
            '\u{00ad}' | '\u{034f}' | '\u{115f}' | '\u{1160}'
            | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2060}'..='\u{206f}'
            | '\u{2800}' | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e007f}' | '\u{e0100}'..='\u{e01ef}')
}

/// Valide et nettoie un message de chat avant de l'accepter.
///
/// Renvoie le texte nettoyé, ou la raison du refus.
pub fn clean_chat(text: &str) -> Result<String, String> {
    let filtered: String = text.chars().filter(|c| !is_dangerous(*c)).collect();
    let trimmed = filtered.trim();
    if trimmed.is_empty() {
        return Err("message vide".into());
    }
    if trimmed.chars().count() > MAX_CHAT_TEXT {
        return Err(format!("message trop long ({MAX_CHAT_TEXT} caractères maximum)"));
    }
    Ok(collapse_blank_lines(trimmed))
}

/// Ramène les enfilades de lignes vides à `MAX_BLANK_LINES` : sans ça, un
/// message de trois caractères peut occuper tout l'écran de chacun.
fn collapse_blank_lines(text: &str) -> String {
    // Ligne par ligne : une ligne faite d'espaces compte comme vide. Compter
    // les seuls sauts de ligne laissait passer « \n \n \n… » à l'infini —
    // l'espace entre deux sauts remettait le compte à zéro.
    let mut out = String::with_capacity(text.len());
    let mut blanches = 0usize;
    let mut premiere = true;
    for ligne in text.split('\n') {
        let blanche = ligne.trim().is_empty();
        if blanche {
            blanches += 1;
            if blanches >= MAX_BLANK_LINES {
                continue;
            }
        } else {
            blanches = 0;
        }
        if !premiere {
            out.push('\n');
        }
        premiere = false;
        out.push_str(if blanche { "" } else { ligne });
    }
    out
}

/// Version sûre à afficher d'un texte reçu : caractères dangereux retirés,
/// longueur bornée.
///
/// Le pendant de [`clean_chat`] côté réception. Le serveur valide déjà ce
/// qu'il relaie, mais le client n'a pas à lui faire confiance pour autant :
/// il peut être plus vieux, modifié, ou hostile. Ici on ne rejette rien —
/// on affiche au mieux, tronqué si besoin.
pub fn safe_display(text: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(text.len().min(max_chars * 4));
    for (count, c) in text.chars().filter(|c| !is_dangerous(*c)).enumerate() {
        if count == max_chars {
            out.push('…');
            break;
        }
        out.push(c);
    }
    collapse_blank_lines(&out)
}

/// Vérifie qu'une vignette reçue est bien un petit PNG, **sans la décoder**.
///
/// Le serveur ne peut pas croire le client sur parole : notre application
/// réencode les images en PNG 64×64, mais rien n'empêche quelqu'un d'écrire
/// son propre client et d'envoyer autre chose.
///
/// Le danger n'est pas qu'une image « contienne un virus » — elle n'est
/// jamais exécutée, seulement décodée puis affichée. C'est la **bombe de
/// décompression** : un PNG de quelques kilo-octets peut déclarer
/// 30000×30000 pixels, soit ~3,6 Go réclamés au décodeur de *chaque* client
/// qui l'affiche. Un seul envoi ferait ainsi tomber tout le salon. On lit
/// donc l'en-tête IHDR et on refuse tout ce qui n'est pas une petite image,
/// avant que le moindre décodeur ne soit sollicité.
pub fn check_thumbnail(data: &str) -> Result<(), String> {
    use base64::Engine as _;

    if data.len() > MAX_SERVER_ICON {
        return Err("vignette trop lourde".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| "vignette illisible".to_string())?;
    check_png(&bytes)
}

/// Blocs PNG autorisés : ceux qui portent des pixels, et rien d'autre.
///
/// Un PNG est une suite de blocs typés. Ceux-ci décrivent l'image ;
/// tous les autres (`tEXt`, `zTXt`, `iTXt`, `eXIf`…) ne servent qu'à
/// transporter des métadonnées — et donc, pour qui le veut, n'importe quels
/// octets. On les refuse.
const PIXEL_CHUNKS: [&[u8; 4]; 4] = [b"IHDR", b"PLTE", b"IDAT", b"tRNS"];

/// Contrôle **toute la structure** d'un PNG, sans le décoder : signature,
/// enchaînement des blocs, dimensions, et fin de fichier exacte.
///
/// Ne vérifier que l'en-tête ne suffirait pas. Une vignette peut être
/// parfaitement valide en 64×64 *et* traîner derrière elle des blocs de
/// métadonnées ou des données collées après `IEND` — c'est le principe des
/// fichiers « polyglottes ». Comme le serveur redistribue ce blob à tous les
/// membres, qui l'écrivent sur leur disque, laisser passer ces octets
/// transformerait l'application en canal de distribution de fichiers.
///
/// On exige donc : uniquement les blocs porteurs de pixels, et pas un octet
/// après la fin. Ce qui reste possible — cacher de l'information dans les
/// pixels eux-mêmes — est inévitable pour toute image, et sans danger : ces
/// octets ne sont jamais interprétés, seulement affichés.
pub fn check_png(bytes: &[u8]) -> Result<(), String> {
    const MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if bytes.len() < 8 || bytes[..8] != MAGIC {
        return Err("ce n'est pas une image PNG".into());
    }

    let mut pos = 8;
    let mut first = true;
    let mut closed = false;
    // L'ordre que la norme impose, et que la doc ci-dessus promettait sans
    // le vérifier : un seul IHDR, les IDAT d'un seul tenant, rien que IEND
    // après eux, et un IEND vide.
    let mut idat_vus = false;
    while pos < bytes.len() {
        // Un bloc : longueur (4) + type (4) + données + CRC (4).
        if pos + 8 > bytes.len() {
            return Err("bloc PNG tronqué".into());
        }
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let kind: &[u8] = &bytes[pos + 4..pos + 8];
        let Some(end) = pos.checked_add(12).and_then(|p| p.checked_add(len)) else {
            return Err("bloc PNG démesuré".into());
        };
        if end > bytes.len() {
            return Err("bloc PNG tronqué".into());
        }

        if first {
            if kind != b"IHDR" || len != 13 {
                return Err("en-tête PNG malformé".into());
            }
            check_dimensions(&bytes[pos + 8..pos + 16])?;
            first = false;
        } else if kind == b"IEND" {
            // Rien ne doit suivre la fin de l'image, et elle ne porte rien.
            if end != bytes.len() {
                return Err("données ajoutées après la fin de l'image".into());
            }
            if len != 0 {
                return Err("fin d'image PNG malformée".into());
            }
            closed = true;
        } else if !PIXEL_CHUNKS.iter().any(|allowed| kind == *allowed) {
            let name = String::from_utf8_lossy(kind).to_string();
            return Err(format!("bloc « {name} » interdit dans une vignette"));
        } else if kind == b"IHDR" {
            return Err("en-tête PNG répété".into());
        } else if kind == b"IDAT" {
            idat_vus = true;
        } else if idat_vus {
            // PLTE ou tRNS après les données : la norme les veut avant, et
            // les IDAT d'un seul tenant — après eux, seul IEND peut venir.
            return Err("bloc PNG hors de sa place".into());
        }

        pos = end;
    }

    if !closed || !idat_vus {
        return Err("image PNG incomplète".into());
    }
    Ok(())
}

/// Largeur et hauteur d'un IHDR, en tête de ses 13 octets de données.
fn check_dimensions(ihdr: &[u8]) -> Result<(), String> {
    let field = |at: usize| u32::from_be_bytes([ihdr[at], ihdr[at + 1], ihdr[at + 2], ihdr[at + 3]]);
    let (width, height) = (field(0), field(4));
    if width == 0 || height == 0 {
        return Err("image vide".into());
    }
    if width > MAX_THUMBNAIL_PX || height > MAX_THUMBNAIL_PX {
        return Err(format!(
            "image {width}×{height} : {MAX_THUMBNAIL_PX} pixels de côté au maximum"
        ));
    }
    Ok(())
}

/// Empreinte courte d'une vignette, pour savoir si le cache d'un client est
/// à jour.
///
/// FNV-1a : ce n'est pas une empreinte cryptographique et ça n'a pas à
/// l'être — elle ne sert qu'à comparer deux versions d'une même image. Une
/// collision afficherait une photo périmée, rien de plus.
pub fn avatar_hash(data: Option<&str>) -> Option<String> {
    let data = data?;
    let hash = data.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |acc, b| {
        (acc ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3)
    });
    Some(format!("{hash:016x}"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountInfo {
    pub username: String,
    pub user_id: UserId,
    pub admin: bool,
    pub banned: bool,
    pub online: bool,
    /// Motif du bannissement en cours, vide s'il n'y en a pas.
    #[serde(default)]
    pub ban_reason: String,
    /// Fin du bannissement (ms Unix). `None` avec `banned` = définitif.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ban_until: Option<u64>,
    /// Qui a banni.
    #[serde(default)]
    pub ban_by: String,
    #[serde(default)]
    pub roles: Vec<RoleId>,
    /// Rang le plus élevé : sert à masquer les actions qui seraient
    /// refusées, plutôt que de les griser.
    #[serde(default)]
    pub rank: u16,
}

/// Nombre d'usages par défaut d'une invitation : un seul, comme avant les
/// invitations permanentes. C'est ce que reçoit un client qui n'envoie pas
/// le champ.
fn default_invite_uses() -> Option<u32> {
    Some(1)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InviteInfo {
    pub code: String,
    /// `None` = illimité. Un serveur antérieur envoyait un entier nu, que
    /// serde lit toujours comme `Some(n)`.
    #[serde(default = "default_invite_uses")]
    pub uses_left: Option<u32>,
    /// Nombre de comptes réellement créés avec ce code.
    #[serde(default)]
    pub uses: u32,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub created_at: u64,
    /// Expiration (ms Unix). `None` = jamais.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    #[serde(default)]
    pub revoked: bool,
}

/// Une entrée du journal d'audit.
///
/// `action` est une chaîne et non une énumération pour deux raisons : un
/// client plus ancien doit pouvoir afficher une action qu'il ne connaît pas
/// plutôt que d'échouer à désérialiser, et `data/audit.jsonl` reste lisible
/// et « greppable » à la main.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditRecord {
    /// Millisecondes depuis l'époque Unix.
    pub ts: u64,
    /// Verbe stable, jamais traduit : « invite.create », « member.ban »…
    pub action: String,
    /// Auteur de l'action. Vide = le serveur lui-même (expiration d'un ban).
    #[serde(default)]
    pub actor: String,
    /// Compte visé, s'il y en a un.
    #[serde(default)]
    pub target: String,
    /// Détail libre, dépendant de l'action : code d'invitation, motif de
    /// bannissement, ancienne et nouvelle valeur.
    #[serde(default)]
    pub detail: String,
}

/// Nature d'un salon. Un salon textuel se lit et s'écrit ; un salon vocal
/// s'occupe, et n'a pas d'historique.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    #[default]
    Text,
    Voice,
    /// Une nature qu'une version plus récente du serveur connaît et pas
    /// celle-ci. Le serveur se déploie avant les clients : sans cette
    /// variante, le premier salon d'un genre nouveau rendait `Welcome`
    /// illisible, jeté en silence — et plus personne n'entrait. Un tel salon
    /// n'est simplement pas montré ; le serveur n'en crée jamais.
    #[serde(other)]
    Inconnu,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelInfo {
    pub id: ChannelId,
    pub name: String,
    /// Par défaut textuel : un serveur d'une version antérieure n'envoie
    /// pas ce champ, et ses salons se comportaient comme du texte.
    #[serde(default)]
    pub kind: ChannelKind,
    /// Ordre d'affichage dans la barre latérale.
    #[serde(default)]
    pub position: u32,
    /// Salon vocal protégé par un mot de passe éphémère. Le mot de passe
    /// lui-même ne quitte jamais le serveur : ce drapeau suffit au client
    /// pour savoir qu'il doit le demander.
    #[serde(default)]
    pub locked: bool,
    /// `None` = visible par tout le monde. Sinon, réservé à ces rôles.
    /// N'est renseigné que pour qui peut gérer les salons — les autres n'ont
    /// pas à connaître la composition des restrictions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_roles: Option<Vec<RoleId>>,
    /// Salon **temporaire** — celui d'une porte web : effacé à cette date
    /// (ms Unix) au plus tard, ou avant si la porte ferme. `None` = salon
    /// ordinaire, et c'est ce que lit un client antérieur, qui voit alors
    /// un salon textuel comme les autres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expire_le: Option<u64>,
    /// Salon vocal **HD** : chacun y émet à ce débit Opus (bit/s, l'un de
    /// [`DEBITS_HD`]) au lieu du sien, en pleine fidélité. `None` = salon
    /// ordinaire, et c'est ce que lit un client antérieur : il y parle à son
    /// propre débit. Ne se pose que par [`ClientMsg::AdminSetChannelHd`] —
    /// `AdminEditChannel` le laisse tel quel, sans quoi renommer un salon
    /// depuis un client d'avant l'aurait éteint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debit_hd: Option<u32>,
}

/// Les débits d'un salon vocal HD, en bit/s. Dès 96 kbit/s la voix part en
/// pleine fidélité ; 128 kbit/s n'y ajoute presque rien qu'un tiers de bande
/// de plus.
pub const DEBITS_HD: [u32; 2] = [96_000, 128_000];

/// Un rôle : une couleur de pseudo, un rang, un jeu de permissions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleInfo {
    pub id: RoleId,
    pub name: String,
    /// Couleur du pseudo, 0xRRGGBB. `None` = couleur par défaut du thème.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
    /// Autorité. On n'agit que sur strictement plus bas que soi, et l'on
    /// n'attribue qu'un rôle de rang strictement inférieur au sien.
    #[serde(default)]
    pub rank: u16,
    #[serde(default)]
    pub perms: Perms,
    /// Rôle du serveur : ni supprimable, ni renommable.
    #[serde(default)]
    pub system: bool,
}

/// Le rôle qui occupe déjà le rang `rank`, hormis `except` — celui qu'on
/// est en train de modifier.
///
/// Deux rôles ne partagent pas un rang. À rang égal, aucun de leurs membres
/// ne peut agir sur l'autre, alors que la liste des rôles, triée à égalité
/// par ancienneté, montre quand même l'un au-dessus de l'autre : c'est ainsi
/// que des administrateurs se retrouvaient sans pouvoir sur un collègue
/// qu'ils voyaient en dessous d'eux. Le rang 0 fait exception : c'est le
/// plancher d'`@everyone`, celui des rôles qui ne donnent d'autorité sur
/// personne — une couleur, un tri.
pub fn rank_holder(roles: &[RoleInfo], rank: u16, except: Option<RoleId>) -> Option<&RoleInfo> {
    if rank == 0 {
        return None;
    }
    roles.iter().find(|r| r.rank == rank && Some(r.id) != except)
}

/// Le rang libre le plus haut, à `ceiling` ou en dessous, sans descendre au
/// plancher : celui que propose la création d'un rôle. Prendre d'office
/// `ceiling` donnait le même rang à tous les rôles qu'un même auteur créait.
pub fn free_rank_below(roles: &[RoleInfo], ceiling: u16) -> Option<u16> {
    (1..=ceiling).rev().find(|r| rank_holder(roles, *r, None).is_none())
}

/// Le rang libre le plus **bas** au-dessus du plancher, à `ceiling` au plus :
/// celui que propose la création d'un rôle. Un rôle neuf naît tout en bas,
/// comme dans Discord — juste sous son auteur, il passait au-dessus des
/// modérateurs, et ceux qui le portaient échappaient à la modération sans
/// que rien ne le dise.
pub fn lowest_free_rank(roles: &[RoleInfo], ceiling: u16) -> Option<u16> {
    (1..=ceiling).find(|r| rank_holder(roles, *r, None).is_none())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub user_id: UserId,
    pub username: String,
    pub speaking: bool,
    /// Micro coupé volontairement — l'icône « muet » chez les autres, pour
    /// distinguer qui s'est tu de qui est parti. Absent d'un serveur
    /// antérieur : faux.
    #[serde(default)]
    pub muted: bool,
    /// Identifiant du stream que ce membre diffuse, s'il partage son écran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streaming: Option<u32>,
    /// Micro coupé **par un modérateur**. Distinct de `muted`, et il faut que
    /// ça se voie : l'un se défait d'un clic par l'intéressé, l'autre non.
    #[serde(default)]
    pub force_muted: bool,
    /// Rendu sourd par un modérateur.
    #[serde(default)]
    pub force_deafened: bool,
    #[serde(default)]
    pub admin: bool,
    /// Empreinte de la photo de profil, ou `None` s'il n'y en a pas. La
    /// vignette elle-même se demande à part (`RequestAvatars`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// Salon vocal occupé, ou `None` si la personne est connectée au serveur
    /// sans être en vocal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<ChannelId>,
    /// Où en est ce membre dans VALORANT, s'il partage son activité —
    /// voir [`JeuStatut`]. Absent d'un serveur antérieur, ou s'il ne
    /// partage pas, ou s'il ne joue pas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jeu: Option<JeuStatut>,
    /// Son Riot ID (« Pseudo#TAG ») s'il a lié son compte, et son rang
    /// compétitif d'après la dernière fiche (0 = non classé, 27 = Radiant).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub riot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rang_valorant: Option<u8>,
    /// Sur quel compte il joue, quand son client l'a dit et que `jeu` est
    /// une partie de VALORANT (voir [`CompteJoue`]). Absent d'un serveur ou
    /// d'un client antérieur : on n'en sait rien.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compte_joue: Option<CompteJoue>,
    #[serde(default)]
    pub roles: Vec<RoleId>,
    /// Vrai si la personne est connectée au serveur. Le roster liste AUSSI
    /// les comptes hors ligne (non bannis) : c'est ce champ qui les sépare.
    /// Défaut `true` : un vieux serveur n'envoie que des connectés.
    #[serde(default = "default_true")]
    pub online: bool,
    /// Couleur du pseudo, résolue par le serveur depuis le rôle le mieux
    /// classé qui en porte une. `None` = le client retombe sur son hachage
    /// de pseudo habituel, comme avant les rôles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
    /// Rang le plus élevé. Le client s'en sert pour masquer les actions de
    /// modération qui seraient refusées de toute façon.
    #[serde(default)]
    pub rank: u16,
    /// Un invité web : pas un compte, pas de rôle, pas de photo, présent le
    /// temps d'une porte. Un client antérieur ignore le champ et le liste
    /// en ligne comme un membre — son nom finit par « (web) », ça suffit.
    /// Redondant avec [`est_invite`] sur `user_id`, à dessein : le drapeau
    /// se lit sans connaître la plage.
    #[serde(default, skip_serializing_if = "is_false")]
    pub invite: bool,
    /// Sur téléphone : sa voix passe par l'appli mobile, ou, hors vocal, il
    /// n'est connecté que depuis elle. Le client montre un badge.
    #[serde(default, skip_serializing_if = "is_false")]
    pub mobile: bool,
}

/// D'où se connecte une session (voir `ClientMsg::Auth`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appareil {
    #[default]
    Pc,
    Mobile,
    /// Un appareil qu'une version plus récente connaît et pas celle-ci :
    /// traité comme un PC plutôt que de refuser la connexion.
    #[serde(other)]
    Autre,
}

/// Un résultat de recherche : le message, et le salon d'où il vient.
///
/// Le salon est indispensable : une recherche traverse plusieurs salons, et
/// un message sans son salon ne se retrouve plus.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub channel: ChannelId,
    pub record: ChatRecord,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChatRecord {
    pub user_id: UserId,
    pub username: String,
    pub text: String,
    pub ts: u64,
    /// Réponse à un autre message : de qui, et un extrait, pour l'afficher
    /// sans avoir à retrouver l'original.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<ReplyRef>,
    /// Les réactions, par emoji. Absentes d'un journal antérieur.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<Reaction>,
    /// Modifié par son auteur après coup. Absent d'un journal antérieur.
    #[serde(default, skip_serializing_if = "is_false")]
    pub edited: bool,
    /// Ce message invite à une partie de jeu : ki-chat le montre comme une
    /// fiche, avec de quoi rejoindre. Posé par le serveur seul
    /// ([`ActionJeux::Inviter`]). Un client antérieur lit le texte, qui dit
    /// la même chose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partie: Option<CartePartie>,
    /// Ce message propose une soirée : ki-chat le montre comme une carte où
    /// l'on répond. Posé par le serveur seul ([`ActionSoiree::Creer`]), et
    /// rendu à jour. Un client antérieur lit le texte, qui dit la même chose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soiree: Option<Box<SoireePrevue>>,
}

/// Ce qu'une fiche d'invitation retient de sa partie. Où elle en est (qui
/// joue, s'il reste une place) vient de [`ServerMsg::JeuxInvitations`] ; une
/// partie qui n'y est plus est finie.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartePartie {
    pub id: u64,
    /// Le jeu, tel que la liste des jeux le nomme ([`id_de_jeu_valide`]).
    pub jeu: String,
    /// Son nom à l'écran, pour qui n'a pas (ou plus) ce jeu dans sa liste.
    pub nom: String,
}

/// Ce qu'un membre n'a pas encore lu dans un salon, tel que le serveur le
/// compte à la connexion.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NonLuSalon {
    pub channel: ChannelId,
    /// Horodatage du dernier message **lu** (0 : jamais rien lu). Tout
    /// message d'horodatage supérieur est non lu — c'est là que le client
    /// pose son « nouveaux messages ».
    #[serde(default)]
    pub dernier_ts: u64,
    /// Messages non lus, comptés sur ce que le serveur garde en mémoire
    /// (mille par salon) : au-delà, le compte s'arrête là.
    #[serde(default)]
    pub non_lus: u32,
    /// L'un d'eux nomme le destinataire (`@pseudo`). Approximation du
    /// serveur, qui ne partage pas le découpeur du client : frontière de
    /// mot, casse ASCII ignorée, blocs et portions de code exclus.
    #[serde(default)]
    pub mention: bool,
}

/// La clé d'un message : son auteur et son horodatage. Le serveur rend
/// l'horodatage unique par salon, ce qui rend la paire unique.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MsgRef {
    pub user_id: UserId,
    pub ts: u64,
}

/// Le message auquel on répond, tel qu'on le rappelle sous la réponse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyRef {
    pub user_id: UserId,
    pub ts: u64,
    pub username: String,
    /// Le début du message d'origine, borné à [`MAX_EXCERPT`] caractères.
    pub excerpt: String,
}

/// Une réaction : un emoji et ceux qui l'ont posé.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reaction {
    pub emoji: String,
    pub users: Vec<UserId>,
}

/// Longueur de l'extrait rappelé sous une réponse.
pub const MAX_EXCERPT: usize = 120;

/// Les réactions proposées d'un clic. Un client peut en envoyer d'autres
/// (n'importe quel emoji), le serveur ne vérifie que la forme.
pub const REACTIONS: &[&str] = &["👍", "👎", "❤️", "😂", "😮", "😢", "🔥", "🎉", "👀", "✅"];

/// Emojis de réaction admis au plus par message : au-delà, ce n'est plus une
/// réaction, c'est du bruit.
pub const MAX_REACTIONS: usize = 20;

/// Un emoji de réaction acceptable : court, sans caractère de contrôle ni
/// blanc, un seul « caractère » à l'écran (les emojis composés comptent
/// plusieurs points de code : ❤️ en fait deux).
pub fn clean_emoji(s: &str) -> Option<String> {
    let s = s.trim();
    if s.is_empty() || s.len() > 16 || s.chars().count() > 4 {
        return None;
    }
    if s.chars().any(|c| c.is_control() || c.is_whitespace() || c.is_ascii()) {
        return None;
    }
    // Ni commande bidirectionnelle ni caractère invisible : une « réaction »
    // U+202E retournait la ligne qui l'affichait, un U+200B n'était rien.
    // Le liant U+200D et le sélecteur U+FE0F restent : les émojis composés
    // (👨‍👩‍👧, ❤️) en sont faits.
    if s.chars().any(|c| {
        is_dangerous(c)
            || matches!(c, '\u{200b}' | '\u{200c}' | '\u{2060}'..='\u{2064}' | '\u{feff}' | '\u{00ad}')
    }) {
        return None;
    }
    Some(s.to_string())
}

/// Le début d'un texte, pour le rappeler sous une réponse : une seule
/// ligne, coupée proprement à [`MAX_EXCERPT`] caractères.
pub fn excerpt_of(text: &str) -> String {
    let premiere = text.lines().next().unwrap_or("").trim();
    let mut out: String = premiere.chars().take(MAX_EXCERPT).collect();
    if premiere.chars().count() > MAX_EXCERPT || text.lines().count() > 1 {
        out.push('…');
    }
    out
}

/// Où en est un joueur dans VALORANT : l'état de sa session, sa file, sa
/// carte, le score de son équipe, sa party. C'est ce que son propre client
/// Riot raconte à ses amis ; ki-chat le relaie aux membres du serveur, avec
/// son accord — rien sur les adversaires, jamais.
#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JeuStatut {
    pub etat: JeuEtat,
    /// La file : « competitive », « unrated », « swiftplay », « deathmatch »…
    /// Vide en partie personnalisée.
    #[serde(default)]
    pub file: String,
    /// La carte, en nom d'affichage (« Ascent »). Vide hors partie.
    #[serde(default)]
    pub carte: String,
    #[serde(default)]
    pub score_allie: u8,
    #[serde(default)]
    pub score_adverse: u8,
    #[serde(default)]
    pub party_taille: u8,
    #[serde(default)]
    pub party_max: u8,
    /// Party ouverte : n'importe quel ami peut la rejoindre.
    #[serde(default)]
    pub party_ouverte: bool,
    /// Rang compétitif tel que le client l'annonce : 0 = non classé, puis
    /// Fer 1 (3) … Radiant (27). Icône côté client, valorant-api.com.
    #[serde(default)]
    pub rang: u8,
    #[serde(default)]
    pub niveau: u32,
    /// Partie personnalisée (pas de file).
    #[serde(default)]
    pub custom: bool,
    /// Un autre jeu que VALORANT — « Rocket League », reconnu à sa
    /// fenêtre : « joue à … », et rien d'autre, on ne lit rien dedans.
    /// Vide = VALORANT, dont les champs ci-dessus racontent la partie ;
    /// c'est ce qu'un client d'avant envoie, et ce qu'il lit.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nom: String,
    /// Le compte Riot ouvert, tel que le client du membre l'a classé
    /// parmi ses comptes liés (voir [`CompteLocal`]). Du client au serveur
    /// seulement : le serveur l'efface avant de relayer le statut, et
    /// donne aux autres [`Member::compte_joue`].
    #[serde(default, skip_serializing_if = "CompteLocal::est_inconnu")]
    pub compte: CompteLocal,
}

/// Le compte Riot ouvert dans le client du membre, comparé par son propre
/// client ki-chat aux comptes qu'il a liés ([`MonCompte`]). Un compte que
/// le membre n'a pas lié ne quitte jamais sa machine : il devient
/// `Autre`, sans Riot ID ni puuid.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CompteLocal {
    /// Un de ses comptes liés, par son numéro ([`MonCompte::n`]).
    Lie { n: u8 },
    /// Un compte qu'il n'a pas lié.
    Autre,
    /// Pas dit : un client d'avant, un autre jeu, une session pas encore
    /// lue — ou une forme qu'une version plus récente connaît.
    #[default]
    #[serde(other)]
    Inconnu,
}

impl CompteLocal {
    pub fn est_inconnu(&self) -> bool {
        matches!(self, CompteLocal::Inconnu)
    }
}

/// Sur quel compte un membre joue, tel que le serveur le relaie à tout le
/// monde ([`Member::compte_joue`]) : il a vérifié le numéro envoyé par le
/// client, et il ne nomme un second compte que si son propriétaire l'a
/// rendu visible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CompteJoue {
    /// Son compte principal, celui de sa fiche.
    Principal,
    /// Un autre de ses comptes liés ; son Riot ID s'il est visible.
    Second {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        riot_id: Option<String>,
    },
    /// Un compte qu'il n'a pas lié, ou qu'il garde privé.
    Autre,
    /// Une forme qu'une version plus récente connaît : comme `Autre`.
    #[serde(other)]
    Inconnu,
}

/// Un compte Riot lié, tel que le serveur le décrit **à son seul
/// propriétaire** ([`ServerMsg::MesComptes`]) : de quoi reconnaître, sur
/// sa machine, le compte ouvert dans son client Riot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonCompte {
    /// Le numéro que le client renvoie dans [`CompteLocal::Lie`].
    pub n: u8,
    pub riot_id: String,
    pub puuid: String,
    #[serde(default)]
    pub principal: bool,
    #[serde(default)]
    pub visible: bool,
}

/// La fiche VALORANT d'un membre, telle que le serveur la garde d'après
/// HenrikDev : rang courant et pic, derniers mouvements de RR, derniers
/// matchs résumés — la ligne du membre seulement, jamais les neuf autres.
///
/// Depuis 0.1.40 la fiche **s'accumule** : le serveur fusionne l'ancienne
/// et la neuve à chaque rafraîchissement (soixante matchs, cent points de
/// RR), et les agrégats — bilan, forme, série, agents, cartes, duos — se
/// calculent ici, une seule fois pour le serveur et le client. Une fiche
/// d'avant se relit telle quelle : tout ce qui est nouveau a son défaut.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FicheValorant {
    pub riot_id: String,
    pub region: String,
    pub plateforme: String,
    #[serde(default)]
    pub niveau: u32,
    #[serde(default)]
    pub rang: RangValorant,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pic: Option<RangValorant>,
    #[serde(default)]
    pub historique_rr: Vec<PointRR>,
    #[serde(default)]
    pub matchs: Vec<MatchResume>,
    /// Dernière mise à jour, en millisecondes Unix.
    #[serde(default)]
    pub maj: u64,
    /// Les actes joués d'après v3/mmr, du plus ancien au plus récent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saisons: Vec<StatsSaison>,
    /// La carte de joueur qu'il portait à son dernier match (ou à la
    /// liaison) : un uuid, que le client montre en bandeau par
    /// valorant-api.com. Vide d'un serveur d'avant 0.1.49.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub carte_joueur: String,
    /// Son titre de joueur, un uuid lui aussi (« Chasseur de têtes » par
    /// le catalogue). Vide s'il n'en porte pas.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub titre_joueur: String,
    /// Ses médailles : lues chez HenrikDev par le serveur (0.1.63), ou dans
    /// son client Riot par son ki-chat (0.1.49) ; `None` tant qu'on n'en
    /// connaît pas, ou s'il a décoché « Ajouter mes médailles à ma fiche ».
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub medailles: Option<Medailles>,
    /// Sa maîtrise des agents, lue chez HenrikDev par le serveur (0.2.2) au
    /// plus toutes les douze heures ; `None` tant qu'on n'en connaît pas.
    /// Seulement dans la fiche entière : le résumé de la page du groupe ne
    /// la porte pas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maitrise: Option<MaitriseAgents>,
    /// Son équipe Premier, lue comme la maîtrise ; `None` tant qu'on ne
    /// l'a pas demandée. Pas dans le résumé non plus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub premier: Option<PremierLu>,
}

/// La maîtrise des agents d'un compte, d'après HenrikDev
/// (`/valorant/v1/by-puuid/agent-mastery/…`, depuis sa v4.10) : pour chaque
/// agent, ses pistes de maîtrise et leur niveau.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MaitriseAgents {
    /// Lue chez HenrikDev à (ms Unix).
    #[serde(default)]
    pub maj: u64,
    /// Les agents qu'il a commencé à maîtriser, du plus haut niveau au plus
    /// bas ([`MAITRISE_AGENTS_MAX`] au plus).
    #[serde(default)]
    pub agents: Vec<MaitriseAgent>,
}

/// La maîtrise d'un agent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MaitriseAgent {
    /// Son nom (« Jett ») ; vide si HenrikDev ne le connaît pas encore.
    #[serde(default)]
    pub agent: String,
    /// Ses pistes de maîtrise et leur niveau, dans l'ordre de Riot
    /// ([`MAITRISE_PISTES_MAX`] au plus).
    #[serde(default)]
    pub pistes: Vec<PisteMaitrise>,
}

impl MaitriseAgent {
    /// Son plus haut niveau, toutes pistes confondues.
    pub fn niveau(&self) -> u16 {
        self.pistes.iter().map(|p| p.niveau).max().unwrap_or(0)
    }
}

/// Une piste de maîtrise d'un agent et son niveau.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PisteMaitrise {
    /// Son nom chez Riot ; vide s'il n'est pas connu.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nom: String,
    #[serde(default)]
    pub niveau: u16,
}

/// [`MaitriseAgents::agents`] : au plus autant que d'agents au jeu, et de
/// la marge.
pub const MAITRISE_AGENTS_MAX: usize = 40;
/// [`MaitriseAgent::pistes`].
pub const MAITRISE_PISTES_MAX: usize = 8;

/// L'équipe Premier d'un membre telle que le serveur l'a lue
/// (`/valorant/v2/premier/players/…`, HenrikDev 4.10).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PremierLu {
    /// Lue à (ms Unix) — même sans équipe : on sait alors qu'il n'en a pas.
    #[serde(default)]
    pub maj: u64,
    /// `None` : il n'est dans aucune équipe Premier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equipe: Option<EquipePremier>,
}

/// Une équipe Premier.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EquipePremier {
    #[serde(default)]
    pub nom: String,
    #[serde(default)]
    pub tag: String,
    /// Combien de joueurs dans l'équipe.
    #[serde(default)]
    pub effectif: u8,
    /// Les membres du groupe qui y jouent, lui compris — des `UserId`,
    /// jamais un puuid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub du_groupe: Vec<UserId>,
    /// La saison en cours ; `None` si l'équipe n'y est pas inscrite.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saison: Option<SaisonPremier>,
}

/// Une saison Premier d'une équipe : son bilan et sa place.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SaisonPremier {
    /// Son nom chez Riot ; vide s'il n'est pas connu.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nom: String,
    #[serde(default)]
    pub victoires: u16,
    #[serde(default)]
    pub defaites: u16,
    /// Les points de la saison (placement.points).
    #[serde(default)]
    pub points: u32,
    /// La division (placement.division) ; 0 : pas encore classée.
    #[serde(default)]
    pub division: u8,
    /// La conférence (placement.conference), telle que Riot la nomme.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub conference: String,
    /// Une place encore provisoire.
    #[serde(default)]
    pub provisoire: bool,
    /// Elle a gagné sa montée pour la saison suivante.
    #[serde(default)]
    pub promotion: bool,
    /// Elle a gagné le prestige de la saison.
    #[serde(default)]
    pub prestige: bool,
}

/// Un acte tel que v3/mmr le résume (`seasonal[]`) : combien de parties,
/// combien gagnées, et où il a fini.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StatsSaison {
    /// « e9a2 » (season.short).
    #[serde(default)]
    pub saison: String,
    /// wins
    #[serde(default)]
    pub victoires: u16,
    /// games
    #[serde(default)]
    pub parties: u16,
    /// end_tier.id
    #[serde(default)]
    pub tier_fin: u8,
    /// end_rr
    #[serde(default)]
    pub rr_fin: u16,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RangValorant {
    /// 0 = non classé … 27 = Radiant.
    pub tier: u8,
    pub rr: u16,
    /// Variation au dernier match classé.
    #[serde(default)]
    pub delta: i32,
    #[serde(default)]
    pub elo: u32,
    /// La saison (« E9A2 »), pour le pic.
    #[serde(default)]
    pub saison: String,
    /// Parties de placement encore à jouer (games_needed_for_rating).
    /// Renseigné pour `rang`, laissé à 0 pour `pic`.
    #[serde(default)]
    pub placements_restants: u8,
    /// Boucliers contre la descente (rank_protection_shields).
    #[serde(default)]
    pub boucliers: u8,
    /// Place au classement régional (Immortel et plus) ; 0 = pas classé.
    #[serde(default)]
    pub classement: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PointRR {
    /// Le match qui a produit ce mouvement — pour le retrouver dans les
    /// derniers matchs et l'annoncer avec ses RR.
    #[serde(default)]
    pub match_id: String,
    pub date: u64,
    pub tier: u8,
    pub rr: u16,
    pub delta: i32,
    #[serde(default)]
    pub carte: String,
    /// L'acte du point (« e9a2 »), pour tracer une frontière sur la courbe.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub saison: String,
    /// Descente évitée grâce à un bouclier (was_derank_protected).
    #[serde(default)]
    pub protege: bool,
    /// Le bonus de performance compris dans `delta`
    /// (rr_performance_bonus, HenrikDev 4.10) ; 0 sans bonus, ou lu avant.
    #[serde(default, skip_serializing_if = "est_nul")]
    pub bonus: i32,
    /// Un match de placement (is_placement_match, HenrikDev 4.10).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub placement: bool,
}

fn est_nul<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MatchResume {
    pub id: String,
    pub date: u64,
    pub carte: String,
    pub mode: String,
    pub agent: String,
    pub kills: u16,
    pub deaths: u16,
    pub assists: u16,
    pub score: u32,
    /// Pourcentage de tirs à la tête.
    #[serde(default)]
    pub tete_pct: u8,
    /// Manches gagnées / perdues par son équipe.
    pub manches: (u8, u8),
    /// `None` : match nul ou inconnu.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gagne: Option<bool>,
    #[serde(default)]
    pub tier: u8,
    #[serde(default)]
    pub duree_s: u32,
    /// L'acte (« e9a2 »), pour couper les séries et les courbes.
    /// metadata.season.short — vide si absent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub saison: String,
    /// Dégâts infligés et reçus sur tout le match (stats.damage.dealt /
    /// received). 0 pour un match résumé avant 0.1.40.
    #[serde(default)]
    pub degats: u32,
    #[serde(default)]
    pub degats_recus: u32,
    /// Tirs à la tête et tirs au total (tête + corps + jambes), pour un
    /// pourcentage agrégé exact ; `tete_pct` reste pour les anciens clients.
    #[serde(default)]
    pub tetes: u16,
    #[serde(default)]
    pub tirs: u16,
    /// Combien de joueurs dans sa party, lui compris (1 à 5 ; 0 = inconnu).
    /// Un effectif, jamais une identité.
    #[serde(default)]
    pub party: u8,
    /// Les autres membres du groupe dans son camp, et en face — des
    /// `UserId`, jamais un puuid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub avec: Vec<UserId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contre: Vec<UserId>,
    /// Ce que les manches racontent — `None` quand on ne les a pas eues
    /// (match d'avant 0.1.40, combat à mort, JSON sans `rounds`/`kills`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manches_detail: Option<DetailManches>,
    /// Sa note de performance (performance.score, HenrikDev 4.10) : celle
    /// qui désigne le MVP, sur 500 environ. 0 : inconnue — un match lu
    /// avant, ou archivé.
    #[serde(default, skip_serializing_if = "est_nul")]
    pub perf: u16,
    /// MVP du match ([`MVP_DU_MATCH`]), de son équipe ([`MVP_D_EQUIPE`]),
    /// ou rien (0) — d'après `metadata.mvp` et `teams[].mvp`.
    #[serde(default, skip_serializing_if = "est_nul")]
    pub mvp: u8,
}

/// [`MatchResume::mvp`] : le meilleur de son équipe.
pub const MVP_D_EQUIPE: u8 = 1;
/// [`MatchResume::mvp`] : le meilleur des dix.
pub const MVP_DU_MATCH: u8 = 2;

/// La ligne du membre manche par manche : rien des neuf autres.
/// Tous les compteurs sont des `u8` : un match compte au plus 30 manches.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DetailManches {
    /// Manches jouées d'après `rounds[]` (recoupe `manches.0 + manches.1`).
    #[serde(default)]
    pub manches: u8,
    /// Manches où il a tué, assisté, survécu, ou été échangé (KAST).
    #[serde(default)]
    pub kast: u8,
    #[serde(default)]
    pub premiers_sangs: u8,
    #[serde(default)]
    pub premieres_morts: u8,
    /// Manches à 3, 4, 5 kills ou plus.
    #[serde(default)]
    pub triples: u8,
    #[serde(default)]
    pub quadruples: u8,
    #[serde(default)]
    pub aces: u8,
    /// Situations 1 contre X (X ≥ 1) tentées, gagnées, et le plus gros X
    /// gagné.
    #[serde(default)]
    pub clutchs_tentes: u8,
    #[serde(default)]
    pub clutchs: u8,
    #[serde(default)]
    pub meilleur_clutch: u8,
    #[serde(default)]
    pub poses: u8,
    #[serde(default)]
    pub desamorcages: u8,
    /// Une lettre par manche dans l'ordre : `V` gagnée, `D` perdue.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub deroule: String,
}

impl DetailManches {
    /// Ce que la page du groupe en montre : les manches, le KAST, les
    /// premiers sangs et les premières morts — une quarantaine d'octets
    /// par match, quand le détail entier en pèse trois fois plus.
    pub fn leger(&self) -> DetailManches {
        DetailManches {
            manches: self.manches,
            kast: self.kast,
            premiers_sangs: self.premiers_sangs,
            premieres_morts: self.premieres_morts,
            ..DetailManches::default()
        }
    }
}

/// Une médaille VALORANT — un « goldstar » chez Riot, une Accolade dans
/// le jeu depuis la 13.06 : ce que l'écran de fin de partie décerne en
/// compétition et en Premier. Riot ne les nomme pas (son catalogue n'a que
/// des uuid et des nombres) : ce sont nos noms, d'après ce que la valeur
/// mesure. Une médaille qu'un client plus récent connaît et pas celui-ci
/// se lit [`Medaille::Inconnue`], et ne s'affiche pas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Medaille {
    /// Le meilleur de la partie, un seul par match. La valeur est une note
    /// sur 500 — selon toute vraisemblance le Performance Score, qui
    /// désigne le MVP depuis la 13.06.
    Mvp,
    /// La même note, décernée à tous ceux qui passent environ 420.
    Distinction,
    /// Le plus d'éliminations de la partie ; la valeur est ce nombre.
    TopFrag,
    /// Dégâts par manche (ADR).
    Degats,
    /// Part de tirs à la tête.
    Tetes,
    Kills,
    Assists,
    /// Poses du spike.
    Poses,
    PremiersSangs,
    Aces,
    /// Clutchs à un contre deux ou plus.
    Clutchs,
    /// Éliminations d'échange.
    Echanges,
    #[serde(other)]
    Inconnue,
}

impl Medaille {
    /// Les médailles de Riot par leur uuid — celui des goldstars du client
    /// et des accolades de HenrikDev. Ce sont nos noms, d'après ce que
    /// mesure la valeur (recoupée avec les matchs par la doc communautaire,
    /// puis sur la réponse réelle du 2026-09-27).
    pub const UUIDS: [(&'static str, Medaille); 12] = [
        ("745b27f0-4bc2-13a4-4ee7-77be323155c2", Medaille::Mvp),
        ("4815a8a2-4649-9bfe-afd2-38ae9cc22898", Medaille::Distinction),
        ("1c926cba-48cb-8aeb-c68d-a1ba2d012784", Medaille::TopFrag),
        ("6dc31cfd-41da-895f-9246-a8b63558cdb8", Medaille::Degats),
        ("2c8b6129-4384-230d-c7e5-cda12019533c", Medaille::Tetes),
        ("1b13755f-4d5a-2c9e-6a39-bea7e6c53e7f", Medaille::Kills),
        ("e43f9acb-448c-4aa1-1591-6db72c0b8dae", Medaille::Assists),
        ("352a3ac8-4b2c-db6a-1f36-c0a67b428e65", Medaille::Poses),
        ("bfe96c47-44d0-e473-585d-749146d2d05e", Medaille::PremiersSangs),
        ("244cf4ab-4c27-cc59-3323-c985858d6ddb", Medaille::Aces),
        ("0497d585-42ad-61a7-42bc-189571f40e2c", Medaille::Clutchs),
        ("3bc0563a-4fe9-a15c-0078-23a3408d64b5", Medaille::Echanges),
    ];

    /// La médaille d'un uuid de Riot.
    pub fn depuis_uuid(uuid: &str) -> Option<Medaille> {
        Self::UUIDS.iter().find(|(id, _)| id.eq_ignore_ascii_case(uuid.trim())).map(|(_, m)| *m)
    }

    /// La médaille d'un type d'accolade de HenrikDev (`kills`,
    /// `first_blood`…, depuis sa v4.10).
    pub fn depuis_henrik(genre: &str) -> Option<Medaille> {
        Some(match genre {
            "mvp" => Medaille::Mvp,
            "distinction" => Medaille::Distinction,
            "top_frag" => Medaille::TopFrag,
            "damage_per_round" => Medaille::Degats,
            "headshot_percentage" => Medaille::Tetes,
            "kills" => Medaille::Kills,
            "assists" => Medaille::Assists,
            "plants" => Medaille::Poses,
            "first_blood" => Medaille::PremiersSangs,
            "aces" => Medaille::Aces,
            "clutches" => Medaille::Clutchs,
            "trades" => Medaille::Echanges,
            _ => return None,
        })
    }

    /// Toutes les médailles connues, dans l'ordre où on les montre.
    pub const TOUTES: [Medaille; 12] = [
        Medaille::Mvp,
        Medaille::Distinction,
        Medaille::TopFrag,
        Medaille::Aces,
        Medaille::Clutchs,
        Medaille::PremiersSangs,
        Medaille::Kills,
        Medaille::Degats,
        Medaille::Tetes,
        Medaille::Assists,
        Medaille::Echanges,
        Medaille::Poses,
    ];

    pub fn nom(self) -> &'static str {
        match self {
            Medaille::Mvp => "MVP",
            Medaille::Distinction => "Distinction",
            Medaille::TopFrag => "Top frag",
            Medaille::Degats => "Dégâts",
            Medaille::Tetes => "Tirs à la tête",
            Medaille::Kills => "Éliminations",
            Medaille::Assists => "Assistances",
            Medaille::Poses => "Poses du spike",
            Medaille::PremiersSangs => "Premiers sangs",
            Medaille::Aces => "Aces",
            Medaille::Clutchs => "Clutchs",
            Medaille::Echanges => "Échanges",
            Medaille::Inconnue => "Médaille",
        }
    }

    /// Le rang d'affichage : le MVP d'abord.
    pub fn ordre(self) -> usize {
        Self::TOUTES.iter().position(|m| *m == self).unwrap_or(Self::TOUTES.len())
    }

    /// Une valeur telle qu'on la lit : « 482 / 500 », « 254 ADR »,
    /// « 26 kills ». Riot l'envoie en flottant (`24.000001`) : arrondie.
    pub fn valeur(self, v: f32) -> String {
        let v = if v.is_finite() { v.max(0.0) } else { 0.0 };
        let n = v.round() as u32;
        let compte = |un: &str, plusieurs: &str| format!("{n} {}", if n > 1 { plusieurs } else { un });
        match self {
            Medaille::Mvp | Medaille::Distinction => format!("{n} / 500"),
            Medaille::Degats => format!("{n} ADR"),
            // Une part (0,35) ou un pourcentage (35) : on n'a pas encore vu
            // passer l'un ou l'autre, les deux se lisent.
            Medaille::Tetes => format!("{} %", if v <= 1.0 { (v * 100.0).round() as u32 } else { n }),
            Medaille::TopFrag | Medaille::Kills => compte("kill", "kills"),
            Medaille::Assists => compte("assistance", "assistances"),
            Medaille::Poses => compte("pose", "poses"),
            Medaille::PremiersSangs => compte("premier sang", "premiers sangs"),
            Medaille::Aces => compte("ace", "aces"),
            Medaille::Clutchs => compte("clutch", "clutchs"),
            Medaille::Echanges => compte("échange", "échanges"),
            Medaille::Inconnue => format!("{n}"),
        }
    }
}

/// Combien de fois une médaille, et sa meilleure valeur, sur un acte ou
/// sur toute la carrière.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompteMedaille {
    pub medaille: Medaille,
    #[serde(default)]
    pub fois: u32,
    #[serde(default)]
    pub meilleur: f32,
}

/// Une médaille gagnée dans un match, sa valeur, et si c'est le record
/// de l'acte.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MedailleGagnee {
    pub medaille: Medaille,
    #[serde(default)]
    pub valeur: f32,
    #[serde(default)]
    pub record: bool,
}

/// Les parties d'une soirée, au plus : au-delà, les plus anciennes
/// restent hors du fil.
pub const SOIREE_PARTIES_MAX: usize = 40;
/// Une soirée remonte au plus à ça : un `depuis` plus ancien est ramené à
/// cette borne.
pub const SOIREE_MAX_MS: u64 = 36 * 3_600_000;

/// Ce que le journal des parties d'un membre dit d'un de ses jours, pour
/// une file et un compte : combien de parties, combien de temps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JourDeJeu {
    /// Le jour, compté depuis le 1ᵉʳ janvier 1970, à son heure et coupé à
    /// 6 h du matin (`ClientMsg::MonJournal::decalage_min`).
    pub jour: i32,
    /// La file telle que la présence la nomme (« competitive »,
    /// « swiftplay ») ; vide pour une partie personnalisée.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// « principal », « second », « autre » ou « inconnu » : jamais un
    /// Riot ID.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub compte: String,
    #[serde(default)]
    pub parties: u16,
    #[serde(default)]
    pub secondes: u32,
}

/// Où reprendre la lecture des parties du groupe
/// ([`ClientMsg::MatchsValorant`]) : la dernière partie de la page d'avant,
/// par son début et son identifiant. Les parties sont rangées de la plus
/// récente à la plus ancienne, l'identifiant départageant deux débuts
/// égaux ; la page suivante commence juste après.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurseurMatchs {
    pub date: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
}

impl CurseurMatchs {
    /// Le plus long identifiant qu'un curseur porte : un uuid et de la
    /// marge. Le serveur refuse au-delà — il renvoie le curseur tel quel.
    pub const ID_MAX: usize = 64;

    /// Le curseur d'une partie : là où elle est dans la liste.
    pub fn de(partie: &PartieSoiree) -> Self {
        Self { date: partie.date, id: partie.id.clone() }
    }

    /// Cette partie vient-elle après le curseur, dans l'ordre de la
    /// liste — plus ancienne, ou du même début avec un identifiant plus
    /// grand ?
    pub fn avant(&self, partie: &PartieSoiree) -> bool {
        partie.date < self.date || (partie.date == self.date && partie.id.as_str() > self.id.as_str())
    }
}

/// Une partie de la soirée, telle que le groupe l'a jouée : une ligne par
/// membre qui y était — deux, trois, cinq pour une partie ensemble.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PartieSoiree {
    /// Le match chez HenrikDev ; vide pour un match sans identifiant, qui
    /// reste seul.
    #[serde(default)]
    pub id: String,
    /// Son début, en millisecondes Unix.
    pub date: u64,
    #[serde(default)]
    pub carte: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub duree_s: u32,
    #[serde(default)]
    pub joueurs: Vec<JoueurSoiree>,
}

/// La ligne d'un membre dans une partie de la soirée.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct JoueurSoiree {
    pub user_id: UserId,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub kills: u16,
    #[serde(default)]
    pub deaths: u16,
    #[serde(default)]
    pub assists: u16,
    #[serde(default)]
    pub score: u32,
    /// Les manches de son équipe, gagnées / perdues.
    #[serde(default)]
    pub manches: (u8, u8),
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gagne: Option<bool>,
    /// Ses manches une à une, `V` ou `D` ; vide sans détail.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub deroule: String,
    /// Sa note de performance, 0 si inconnue ; MVP comme
    /// [`MatchResume::mvp`].
    #[serde(default)]
    pub perf: u16,
    #[serde(default)]
    pub mvp: u8,
    /// Les RR que la partie lui a valus, s'il était en classé.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_rr: Option<i32>,
    /// Son palier avant et après la partie (0 : inconnu) : un passage de
    /// palier se raconte dans le fil.
    #[serde(default)]
    pub tier_avant: u8,
    #[serde(default)]
    pub tier: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub medailles: Vec<MedailleGagnee>,
}

/// Les médailles d'un match : son id (celui de [`MatchResume::id`]), son
/// début, et ce que le membre y a gagné.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MedaillesDuMatch {
    #[serde(default)]
    pub id: String,
    /// Début du match, en millisecondes Unix.
    #[serde(default)]
    pub debut: u64,
    #[serde(default)]
    pub medailles: Vec<MedailleGagnee>,
}

/// Les médailles VALORANT d'un membre : l'acte en cours, la carrière, et
/// ses derniers matchs médaille par médaille. Elles viennent de deux
/// côtés, la plus récente l'emporte : son **propre** client Riot, lu et
/// envoyé par son ki-chat (`goldstars/v1/players/{puuid}`), et HenrikDev
/// (`/valorant/v1/accolades/…`, depuis sa v4.10), que le serveur lit pour
/// chaque compte lié. Rien des autres joueurs : les deux réponses en
/// contiennent, on les jette.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Medailles {
    /// Quand le serveur les a reçues, en millisecondes Unix.
    #[serde(default)]
    pub maj: u64,
    /// L'acte de `cet_acte`, en clair (« V26 · ACTE V ») ; vide s'il n'a
    /// pas pu être nommé.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub acte: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cet_acte: Vec<CompteMedaille>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub carriere: Vec<CompteMedaille>,
    /// Les matchs récents où il en a gagné, du plus récent au plus ancien.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matchs: Vec<MedaillesDuMatch>,
}

/// Bornes de ce qu'un client peut envoyer en médailles.
pub const MEDAILLES_MATCHS_MAX: usize = 20;
const MEDAILLE_VALEUR_MAX: f32 = 100_000.0;

impl Medailles {
    /// Telles que le serveur les garde : les médailles connues seulement,
    /// une fois chacune, les nombres finis et bornés, vingt matchs au
    /// plus, des ids qui sont des uuid. Elles viennent d'un client, comme
    /// tout le reste.
    pub fn nettoyer(&self) -> Self {
        let propre = |v: f32| if v.is_finite() { v.clamp(0.0, MEDAILLE_VALEUR_MAX) } else { 0.0 };
        let comptes = |liste: &[CompteMedaille]| {
            let mut vus = std::collections::BTreeSet::new();
            let mut sortie: Vec<CompteMedaille> = liste
                .iter()
                .filter(|c| c.medaille != Medaille::Inconnue && vus.insert(c.medaille))
                .map(|c| CompteMedaille { medaille: c.medaille, fois: c.fois.min(100_000), meilleur: propre(c.meilleur) })
                .collect();
            sortie.sort_by_key(|c| c.medaille.ordre());
            sortie
        };
        let mut matchs: Vec<MedaillesDuMatch> = self
            .matchs
            .iter()
            .map(|m| {
                let mut vus = std::collections::BTreeSet::new();
                let mut medailles: Vec<MedailleGagnee> = m
                    .medailles
                    .iter()
                    .filter(|g| g.medaille != Medaille::Inconnue && vus.insert(g.medaille))
                    .map(|g| MedailleGagnee { medaille: g.medaille, valeur: propre(g.valeur), record: g.record })
                    .collect();
                medailles.sort_by_key(|g| g.medaille.ordre());
                MedaillesDuMatch { id: uuid_valorant(&m.id).unwrap_or_default(), debut: m.debut, medailles }
            })
            .filter(|m| !m.medailles.is_empty())
            .collect();
        matchs.sort_by_key(|m| std::cmp::Reverse(m.debut));
        matchs.truncate(MEDAILLES_MATCHS_MAX);
        Self {
            maj: self.maj,
            acte: safe_display(&self.acte, 40),
            cet_acte: comptes(&self.cet_acte),
            carriere: comptes(&self.carriere),
            matchs,
        }
    }

    /// Les médailles d'un match, par son id.
    pub fn du_match(&self, id: &str) -> Option<&MedaillesDuMatch> {
        if id.is_empty() {
            return None;
        }
        self.matchs.iter().find(|m| m.id.eq_ignore_ascii_case(id))
    }

    /// Combien de fois une médaille sur l'acte en cours (ou la carrière).
    pub fn fois(&self, medaille: Medaille, carriere: bool) -> u32 {
        let liste = if carriere { &self.carriere } else { &self.cet_acte };
        liste.iter().find(|c| c.medaille == medaille).map(|c| c.fois).unwrap_or(0)
    }
}

/// Des sommes sur un ensemble de matchs : elles s'additionnent, se
/// filtrent et se relisent sans perte ; les taux se font au dernier
/// moment, par les méthodes — qui rendent `None` plutôt que de diviser
/// par zéro, et le client affiche « — ».
///
/// Un bilan se construit par [`Bilan::ajouter`], une ligne à la fois ;
/// [`FicheValorant::bilan`] le fait sur une fenêtre et un mode. Il ne
/// juge pas ce qu'on lui donne : c'est à l'appelant d'écarter les matchs
/// sans manches ([`FicheValorant::a_des_manches`]) s'il ne veut pas qu'un
/// combat à mort pèse sur les moyennes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Bilan {
    #[serde(default)]
    pub matchs: u16,
    #[serde(default)]
    pub victoires: u16,
    /// Les nuls sont ce qui reste : `matchs − victoires − defaites`.
    #[serde(default)]
    pub defaites: u16,
    /// Σ (manches.0 + manches.1).
    #[serde(default)]
    pub manches: u16,
    #[serde(default)]
    pub kills: u32,
    #[serde(default)]
    pub deaths: u32,
    #[serde(default)]
    pub assists: u32,
    #[serde(default)]
    pub score: u32,
    #[serde(default)]
    pub tetes: u32,
    #[serde(default)]
    pub tirs: u32,
    /// Matchs et manches des seuls matchs qui ont `degats > 0` (ADR).
    #[serde(default)]
    pub matchs_degats: u16,
    #[serde(default)]
    pub manches_degats: u16,
    #[serde(default)]
    pub degats: u32,
    /// Matchs et manches des seuls matchs qui ont `manches_detail`
    /// (KAST, premiers sangs, clutchs…).
    #[serde(default)]
    pub matchs_detailles: u16,
    #[serde(default)]
    pub manches_detaillees: u16,
    #[serde(default)]
    pub kast: u16,
    #[serde(default)]
    pub premiers_sangs: u16,
    #[serde(default)]
    pub premieres_morts: u16,
    #[serde(default)]
    pub triples: u16,
    #[serde(default)]
    pub quadruples: u16,
    #[serde(default)]
    pub aces: u16,
    #[serde(default)]
    pub clutchs: u16,
    #[serde(default)]
    pub clutchs_tentes: u16,
    #[serde(default)]
    pub meilleur_clutch: u8,
    /// Σ delta des points de RR de la fenêtre.
    #[serde(default)]
    pub rr: i32,
    #[serde(default)]
    pub duree_s: u32,
}

impl Bilan {
    /// Une ligne de plus. Tout se somme en saturant : les nombres viennent
    /// du réseau et un compteur qui déborde ne doit jamais faire tomber
    /// qui l'additionne.
    pub fn ajouter(&mut self, m: &MatchResume) {
        self.matchs = self.matchs.saturating_add(1);
        match m.gagne {
            Some(true) => self.victoires = self.victoires.saturating_add(1),
            Some(false) => self.defaites = self.defaites.saturating_add(1),
            None => {}
        }
        let manches = u16::from(m.manches.0) + u16::from(m.manches.1);
        self.manches = self.manches.saturating_add(manches);
        self.kills = self.kills.saturating_add(u32::from(m.kills));
        self.deaths = self.deaths.saturating_add(u32::from(m.deaths));
        self.assists = self.assists.saturating_add(u32::from(m.assists));
        self.score = self.score.saturating_add(m.score);
        self.tetes = self.tetes.saturating_add(u32::from(m.tetes));
        self.tirs = self.tirs.saturating_add(u32::from(m.tirs));
        if m.degats > 0 {
            self.matchs_degats = self.matchs_degats.saturating_add(1);
            self.manches_degats = self.manches_degats.saturating_add(manches);
            self.degats = self.degats.saturating_add(m.degats);
        }
        if let Some(d) = &m.manches_detail {
            self.matchs_detailles = self.matchs_detailles.saturating_add(1);
            self.manches_detaillees = self.manches_detaillees.saturating_add(u16::from(d.manches));
            self.kast = self.kast.saturating_add(u16::from(d.kast));
            self.premiers_sangs = self.premiers_sangs.saturating_add(u16::from(d.premiers_sangs));
            self.premieres_morts = self.premieres_morts.saturating_add(u16::from(d.premieres_morts));
            self.triples = self.triples.saturating_add(u16::from(d.triples));
            self.quadruples = self.quadruples.saturating_add(u16::from(d.quadruples));
            self.aces = self.aces.saturating_add(u16::from(d.aces));
            self.clutchs = self.clutchs.saturating_add(u16::from(d.clutchs));
            self.clutchs_tentes = self.clutchs_tentes.saturating_add(u16::from(d.clutchs_tentes));
            self.meilleur_clutch = self.meilleur_clutch.max(d.meilleur_clutch);
        }
        self.duree_s = self.duree_s.saturating_add(m.duree_s);
    }

    /// Un taux `numerateur / denominateur`, ou rien si le dénominateur
    /// est nul : c'est la seule division de ce bloc.
    fn taux(numerateur: f32, denominateur: u32) -> Option<f32> {
        if denominateur == 0 {
            None
        } else {
            Some(numerateur / denominateur as f32)
        }
    }

    /// kills / max(deaths, 1) — `None` sans match.
    pub fn kd(&self) -> Option<f32> {
        if self.matchs == 0 {
            None
        } else {
            Some(self.kills as f32 / self.deaths.max(1) as f32)
        }
    }

    /// (kills + assists) / max(deaths, 1) — `None` sans match.
    pub fn kda(&self) -> Option<f32> {
        if self.matchs == 0 {
            None
        } else {
            Some((self.kills as f32 + self.assists as f32) / self.deaths.max(1) as f32)
        }
    }

    /// Score moyen par manche — `None` sans manche.
    pub fn acs(&self) -> Option<f32> {
        Self::taux(self.score as f32, u32::from(self.manches))
    }

    /// Dégâts moyens par manche, sur les seuls matchs qui les ont.
    pub fn adr(&self) -> Option<f32> {
        Self::taux(self.degats as f32, u32::from(self.manches_degats))
    }

    /// Part des manches avec kill, assist, survie ou échange, en pour
    /// cent, sur les seuls matchs détaillés.
    pub fn kast_pct(&self) -> Option<f32> {
        Self::taux(f32::from(self.kast) * 100.0, u32::from(self.manches_detaillees))
    }

    /// Part des tirs à la tête, en pour cent — `None` sans tir.
    pub fn tete_pct(&self) -> Option<f32> {
        Self::taux(self.tetes as f32 * 100.0, self.tirs)
    }

    /// Victoires sur victoires + défaites, en pour cent ; les nuls ne
    /// comptent pas. `None` sans match décidé.
    pub fn victoires_pct(&self) -> Option<f32> {
        let decides = u32::from(self.victoires) + u32::from(self.defaites);
        Self::taux(f32::from(self.victoires) * 100.0, decides)
    }

    /// Premiers sangs par match détaillé.
    pub fn fk_par_match(&self) -> Option<f32> {
        Self::taux(f32::from(self.premiers_sangs), u32::from(self.matchs_detailles))
    }

    /// Assez de matchs pour qu'un taux veuille dire quelque chose.
    pub fn assez(&self, n: u16) -> bool {
        self.matchs >= n
    }
}

/// Où le MMR caché se situe par rapport au rang affiché — deviné, jamais
/// lu : Riot ne l'expose pas (voir [`FicheValorant::mmr_estime`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PositionMmr {
    /// Il gagne nettement plus de RR qu'il n'en perd : le jeu le pousse
    /// à monter.
    AuDessus,
    /// Gains et pertes se valent à [`SEUIL_MMR`] près.
    #[default]
    AuNiveau,
    /// Il perd nettement plus qu'il ne gagne : le jeu le retient.
    EnDessous,
}

/// L'écart, en RR par match, entre le gain moyen et la perte moyenne à
/// partir duquel on dit le MMR « au-dessus » (ou « en dessous ») du rang
/// plutôt qu'« au niveau ». Cinq RR : un match qui rapporte +22 et coûte
/// −13 est clairement poussé ; +18 / −17 est à l'équilibre.
pub const SEUIL_MMR: f32 = 5.0;
/// Combien de points de RR récents entrent dans l'estimation : assez pour
/// lisser un match, pas assez pour traîner un vieux MMR.
pub const MMR_POINTS: usize = 20;
/// Victoires et défaites qu'il faut au minimum, chacune, pour qu'une
/// moyenne veuille dire quelque chose.
pub const MMR_MIN_PAR_CAMP: u16 = 3;

/// Le MMR caché tel qu'on le devine aux variations de RR du membre —
/// comme le font les trackers : aucune requête, aucune donnée d'autrui.
/// Des `f32`, mais jamais dans un message : ce n'est pas transmis, c'est
/// recalculé par qui en a besoin (et les moyennes sont finies par
/// construction).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EstimationMmr {
    #[serde(default)]
    pub position: PositionMmr,
    /// Moyenne des `delta > 0`.
    #[serde(default)]
    pub gain_moyen: f32,
    /// Moyenne des `|delta|` pour `delta < 0` — en valeur absolue.
    #[serde(default)]
    pub perte_moyenne: f32,
    #[serde(default)]
    pub victoires: u16,
    #[serde(default)]
    pub defaites: u16,
    /// Les classés retenus : `victoires + defaites`.
    #[serde(default)]
    pub points: u16,
}

impl EstimationMmr {
    /// L'estimation sur ces points-là — ceux d'un acte, pour suivre le MMR
    /// d'un acte à l'autre —, sans les `delta == 0` ni les descentes
    /// protégées ; `None` sans [`MMR_MIN_PAR_CAMP`] victoires et autant de
    /// défaites. [`FicheValorant::mmr_estime`] y passe ses points retenus.
    pub fn des_points<'a>(points: impl IntoIterator<Item = &'a PointRR>) -> Option<EstimationMmr> {
        let (mut gains, mut pertes) = (0f32, 0f32);
        let (mut victoires, mut defaites) = (0u16, 0u16);
        for p in points.into_iter().filter(|p| p.delta != 0 && !p.protege) {
            if p.delta > 0 {
                gains += p.delta as f32;
                victoires = victoires.saturating_add(1);
            } else {
                pertes += p.delta.unsigned_abs() as f32;
                defaites = defaites.saturating_add(1);
            }
        }
        if victoires < MMR_MIN_PAR_CAMP || defaites < MMR_MIN_PAR_CAMP {
            return None;
        }
        let gain_moyen = gains / f32::from(victoires);
        let perte_moyenne = pertes / f32::from(defaites);
        let diff = gain_moyen - perte_moyenne;
        let position = if diff >= SEUIL_MMR {
            PositionMmr::AuDessus
        } else if diff <= -SEUIL_MMR {
            PositionMmr::EnDessous
        } else {
            PositionMmr::AuNiveau
        };
        Some(EstimationMmr {
            position,
            gain_moyen,
            perte_moyenne,
            victoires,
            defaites,
            points: victoires.saturating_add(defaites),
        })
    }
}

/// Le nom français du mode classé, tel que le serveur le traduit.
const MODE_CLASSE: &str = "Compétitif";
/// Les modes sans manches : un combat à mort n'a ni camp ni score par
/// manche, il n'entre dans aucune moyenne. Gauntlet non plus : huit duos
/// en battle royale, rien à comparer à une manche à cinq contre cinq.
const MODES_SANS_MANCHES: [&str; 3] = ["Combat à mort", "Combat à mort par équipe", "Gauntlet"];

impl FicheValorant {
    /// Les matchs à manches : tout sauf « Combat à mort », « Combat à
    /// mort par équipe » et « Gauntlet » — et tout match dont
    /// `manches == (0, 0)`, qui n'a rien à dire sur une manche non plus.
    pub fn a_des_manches(m: &MatchResume) -> bool {
        !MODES_SANS_MANCHES.contains(&m.mode.as_str()) && m.manches != (0, 0)
    }

    /// Un match classé : le mode « Compétitif », rien d'autre.
    fn est_classe(m: &MatchResume) -> bool {
        m.mode == MODE_CLASSE
    }

    /// Les matchs de la fenêtre `[depuis, jusqu_a[` (ms Unix), dans
    /// l'ordre de la fiche ; `classe` = « Compétitif » seul. Les combats
    /// à mort y sont : c'est aux agrégats de les écarter.
    pub fn matchs_dans(
        &self,
        depuis: u64,
        jusqu_a: u64,
        classe: bool,
    ) -> impl Iterator<Item = &MatchResume> {
        self.matchs
            .iter()
            .filter(move |m| m.date >= depuis && m.date < jusqu_a && (!classe || Self::est_classe(m)))
    }

    /// Les matchs à manches de la fenêtre, ceux qui pèsent sur un bilan.
    fn matchs_comptes(
        &self,
        depuis: u64,
        jusqu_a: u64,
        classe: bool,
    ) -> impl Iterator<Item = &MatchResume> {
        self.matchs_dans(depuis, jusqu_a, classe).filter(|m| Self::a_des_manches(m))
    }

    /// Le bilan de la fenêtre : les matchs à manches du mode demandé, et
    /// `rr` = Σ delta des points de RR de la fenêtre.
    pub fn bilan(&self, depuis: u64, jusqu_a: u64, classe: bool) -> Bilan {
        let mut b = Bilan::default();
        for m in self.matchs_comptes(depuis, jusqu_a, classe) {
            b.ajouter(m);
        }
        b.rr = self
            .historique_rr
            .iter()
            .filter(|p| p.date >= depuis && p.date < jusqu_a)
            .fold(0i32, |acc, p| acc.saturating_add(p.delta));
        b
    }

    /// Les matchs classés du plus récent au plus ancien, quel que soit
    /// l'ordre de la fiche.
    fn classes_recents(&self) -> Vec<&MatchResume> {
        let mut v: Vec<&MatchResume> =
            self.matchs.iter().filter(|m| Self::est_classe(m) && Self::a_des_manches(m)).collect();
        v.sort_by_key(|m| std::cmp::Reverse(m.date));
        v
    }

    /// Les `n` derniers classés du plus récent au plus ancien : 1 victoire,
    /// -1 défaite, 0 nul.
    pub fn forme(&self, n: usize) -> Vec<i8> {
        self.classes_recents()
            .into_iter()
            .take(n)
            .map(|m| match m.gagne {
                Some(true) => 1,
                Some(false) => -1,
                None => 0,
            })
            .collect()
    }

    /// +3 = trois victoires d'affilée, -2 = deux défaites ; les nuls sont
    /// ignorés ; 0 sans classé.
    pub fn serie(&self) -> i8 {
        let mut serie: i8 = 0;
        for r in self.forme(usize::MAX) {
            if r == 0 {
                continue;
            }
            if serie == 0 || (serie > 0) == (r > 0) {
                serie = serie.saturating_add(r);
            } else {
                break;
            }
        }
        serie
    }

    /// Le MMR caché, deviné : Riot ne le montre pas, mais il se lit dans
    /// les RR — gagner plus qu'on ne perd, c'est un MMR au-dessus du
    /// rang, le jeu pousse à monter ; l'inverse, en dessous. Sur les
    /// [`MMR_POINTS`] classés les plus récents de l'acte en cours (celui
    /// du point le plus récent ; tout si l'acte est inconnu), sans les
    /// `delta == 0` ni les descentes protégées par un bouclier, qui
    /// faussent la perte. `None` sans rang, pendant les placements (leurs
    /// deltas sont énormes), ou sans [`MMR_MIN_PAR_CAMP`] victoires et
    /// autant de défaites — les effectifs garantissent qu'on ne divise
    /// jamais par zéro.
    pub fn mmr_estime(&self) -> Option<EstimationMmr> {
        if self.rang.tier < 3 || self.rang.placements_restants > 0 {
            return None;
        }
        let mut points: Vec<&PointRR> = self.historique_rr.iter().collect();
        points.sort_by_key(|p| std::cmp::Reverse(p.date));
        let acte = points.first().map(|p| p.saison.as_str()).unwrap_or_default();
        let retenus = points
            .iter()
            .copied()
            .filter(|p| (acte.is_empty() || p.saison == acte) && p.delta != 0 && !p.protege)
            .take(MMR_POINTS);
        EstimationMmr::des_points(retenus)
    }

    /// (nom, bilan) par la clé donnée, sur la fenêtre, trié par matchs
    /// décroissants — et par nom à égalité, pour que deux appels rendent
    /// le même ordre.
    fn ventiler(
        &self,
        depuis: u64,
        jusqu_a: u64,
        classe: bool,
        cle: fn(&MatchResume) -> &str,
    ) -> Vec<(String, Bilan)> {
        let mut par: BTreeMap<&str, Bilan> = BTreeMap::new();
        for m in self.matchs_comptes(depuis, jusqu_a, classe) {
            par.entry(cle(m)).or_default().ajouter(m);
        }
        let mut v: Vec<(String, Bilan)> = par.into_iter().map(|(k, b)| (k.to_string(), b)).collect();
        v.sort_by_key(|(_, b)| std::cmp::Reverse(b.matchs));
        v
    }

    /// (agent, bilan) sur la fenêtre, trié par matchs décroissants.
    pub fn par_agent(&self, depuis: u64, jusqu_a: u64, classe: bool) -> Vec<(String, Bilan)> {
        self.ventiler(depuis, jusqu_a, classe, |m| m.agent.as_str())
    }

    /// (carte, bilan) sur la fenêtre, trié par matchs décroissants.
    pub fn par_carte(&self, depuis: u64, jusqu_a: u64, classe: bool) -> Vec<(String, Bilan)> {
        self.ventiler(depuis, jusqu_a, classe, |m| m.carte.as_str())
    }

    /// (membre, parties ensemble, victoires ensemble) d'après `avec`, sur
    /// la fenêtre et tous les modes à manches, trié par parties puis
    /// victoires décroissantes.
    pub fn duos(&self, depuis: u64, jusqu_a: u64) -> Vec<(UserId, u16, u16)> {
        let mut par: BTreeMap<UserId, (u16, u16)> = BTreeMap::new();
        for m in self.matchs_comptes(depuis, jusqu_a, false) {
            let gagne = u16::from(m.gagne == Some(true));
            // Un même membre deux fois dans `avec` — ça vient du réseau —
            // n'est qu'une partie ensemble.
            let mut vus = std::collections::BTreeSet::new();
            for id in m.avec.iter().filter(|id| vus.insert(**id)) {
                let e = par.entry(*id).or_default();
                e.0 = e.0.saturating_add(1);
                e.1 = e.1.saturating_add(gagne);
            }
        }
        let mut v: Vec<(UserId, u16, u16)> = par.into_iter().map(|(id, (p, g))| (id, p, g)).collect();
        v.sort_by_key(|&(_, p, g)| std::cmp::Reverse((p, g)));
        v
    }

    /// La fiche allégée pour la page du groupe : les `n_matchs` matchs les
    /// plus récents avec leur détail léger ([`DetailManches::leger`]), les
    /// `n_points` points les plus récents, `saisons` vidées — le reste tel
    /// quel. Les `id` restent : ils servent au regroupement « ensemble » et
    /// au lien ΔRR.
    pub fn resume(&self, n_matchs: usize, n_points: usize) -> FicheValorant {
        let mut matchs: Vec<&MatchResume> = self.matchs.iter().collect();
        matchs.sort_by_key(|m| std::cmp::Reverse(m.date));
        let matchs: Vec<MatchResume> = matchs
            .into_iter()
            .take(n_matchs)
            .map(|m| MatchResume { manches_detail: m.manches_detail.as_ref().map(DetailManches::leger), ..m.clone() })
            .collect();
        // Les médailles : les sommes entières, et celles des seuls matchs
        // qui partent.
        let medailles = self.medailles.as_ref().map(|md| Medailles {
            matchs: md.matchs.iter().filter(|x| matchs.iter().any(|m| !m.id.is_empty() && m.id == x.id)).cloned().collect(),
            ..md.clone()
        });
        let mut points: Vec<&PointRR> = self.historique_rr.iter().collect();
        points.sort_by_key(|p| std::cmp::Reverse(p.date));
        let historique_rr = points.into_iter().take(n_points).cloned().collect();
        FicheValorant {
            riot_id: self.riot_id.clone(),
            region: self.region.clone(),
            plateforme: self.plateforme.clone(),
            niveau: self.niveau,
            rang: self.rang.clone(),
            pic: self.pic.clone(),
            historique_rr,
            matchs,
            maj: self.maj,
            saisons: Vec::new(),
            carte_joueur: self.carte_joueur.clone(),
            titre_joueur: self.titre_joueur.clone(),
            medailles,
            // La page du groupe ne les montre pas : le profil les a, par la
            // fiche entière.
            maitrise: None,
            premier: None,
        }
    }
}

/// Un uuid tel que valorant-api.com les écrit (8-4-4-4-12 chiffres
/// hexadécimaux), en minuscules ; `None` pour tout le reste. Ce qui en
/// sort finit dans une adresse d'image : rien d'autre n'y entre.
pub fn uuid_valorant(s: &str) -> Option<String> {
    let s = s.trim();
    let groupes: Vec<&str> = s.split('-').collect();
    let formes = [8, 4, 4, 4, 12];
    let bon = groupes.len() == formes.len()
        && groupes.iter().zip(formes).all(|(g, n)| g.len() == n && g.chars().all(|c| c.is_ascii_hexdigit()));
    bon.then(|| s.to_ascii_lowercase())
}

/// La fiche d'un membre avec son identité, pour la page de stats du
/// groupe.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FicheMembre {
    pub user_id: UserId,
    pub username: String,
    pub fiche: FicheValorant,
    /// Le bilan que le serveur calcule à l'envoi ; `None` d'un serveur
    /// d'avant, et le client recalcule sur ce qu'il a.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bilan: Option<BilanMembre>,
}

/// Ce que la page du groupe reçoit d'un membre sans porter ses soixante
/// matchs : calculé à l'envoi, jamais stocké. Classé seulement.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BilanMembre {
    #[serde(default)]
    pub sept_jours: Bilan,
    #[serde(default)]
    pub trente_jours: Bilan,
    #[serde(default)]
    pub serie: i8,
    /// Les dix derniers classés, du plus récent : 1, -1, 0.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forme: Vec<i8>,
    /// (agent, parties, victoires) — les trois plus joués sur 30 j.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<(String, u16, u16)>,
    /// (carte, parties, victoires) — cinq au plus sur 30 j.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cartes: Vec<(String, u16, u16)>,
    /// (membre, parties ensemble, victoires ensemble) sur 30 j, cinq au
    /// plus.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub duos: Vec<(UserId, u16, u16)>,
}

/// Un match d'esport à venir ou en cours, d'après HenrikDev — pour la
/// page Stats.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MatchEsport {
    pub date: u64,
    pub ligue: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub tournoi: String,
    /// Les deux équipes, par leur code (« FNC », « TH »).
    pub equipes: Vec<String>,
    /// « unstarted » ou « inProgress ».
    #[serde(default)]
    pub etat: String,
    /// « BO3 », « BO5 » — vide si inconnu.
    #[serde(default)]
    pub format: String,
}

/// Le nom français d'un rang compétitif (0 = non classé, 3 = Fer 1 …
/// 27 = Radiant ; 1 et 2 n'existent pas).
pub fn nom_de_rang(tier: u8) -> String {
    let paliers = ["Fer", "Bronze", "Argent", "Or", "Platine", "Diamant", "Ascendant", "Immortel"];
    match tier {
        0..=2 => "Non classé".to_string(),
        27.. => "Radiant".to_string(),
        t => {
            let i = (t - 3) as usize;
            format!("{} {}", paliers[i / 3], i % 3 + 1)
        }
    }
}

/// Le nom français d'une file VALORANT connue de cette version, par son
/// identifiant sans le préfixe `console_` (`competitive`, `hurm`…) ;
/// `None` pour une file inconnue — un mode sorti depuis — ou vide.
pub fn nom_de_file(file: &str) -> Option<&'static str> {
    Some(match file {
        "competitive" => "compétitive",
        "unrated" => "non classée",
        "swiftplay" => "swiftplay",
        "spikerush" => "spike rush",
        "deathmatch" => "deathmatch",
        "ggteam" => "escalade",
        "hurm" => "team deathmatch",
        "premier" => "Premier",
        "newmap" => "nouvelle carte",
        "abilitydraftarena" => "gauntlet",
        "valaram" => "all random one site",
        "dodgeball" => "K.-O.",
        "fortcollins" => "retake",
        "onefa" => "réplication",
        "snowball" => "boules de neige",
        "skirmish2v2" => "escarmouche 2c2",
        "skirmishascension1v1" => "escarmouche ascension 1c1",
        "skirmishascension2v2" => "escarmouche ascension 2c2",
        _ => return None,
    })
}

/// Le Riot ID « Pseudo#TAG » découpé et vérifié : un pseudo de 3 à 16
/// caractères, un tag de 3 à 5 lettres ou chiffres.
pub fn parser_riot_id(s: &str) -> Option<(String, String)> {
    let (nom, tag) = s.trim().rsplit_once('#')?;
    let (nom, tag) = (nom.trim(), tag.trim());
    let nom_ok = (3..=16).contains(&nom.chars().count())
        && !nom.chars().any(|c| c.is_control() || c == '#' || c == '/');
    let tag_ok = (3..=5).contains(&tag.chars().count()) && tag.chars().all(|c| c.is_ascii_alphanumeric());
    (nom_ok && tag_ok).then(|| (nom.to_string(), tag.to_uppercase()))
}

/// L'état de session VALORANT, tel que la présence le nomme.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JeuEtat {
    /// Dans les menus (ou en file d'attente).
    #[default]
    Menus,
    /// Sélection des agents.
    PreGame,
    /// En partie.
    EnJeu,
    /// Un état qu'une version plus récente connaît et pas celle-ci : voir
    /// [`ChannelKind::Inconnu`]. Sans lui, un seul membre à jour rendait la
    /// liste des membres illisible chez tous les autres.
    #[serde(other)]
    Inconnu,
}

/// Longueur admise pour la file et la carte : ce sont des identifiants
/// courts, tout ce qui dépasse est suspect.
pub const MAX_JEU_TEXTE: usize = 32;

impl JeuStatut {
    /// Le statut tel que le serveur le garde : textes bornés et assainis,
    /// nombres plafonnés — il vient d'un client, comme tout le reste.
    pub fn nettoyer(&self) -> Self {
        Self {
            etat: self.etat,
            file: safe_display(&self.file, MAX_JEU_TEXTE),
            carte: safe_display(&self.carte, MAX_JEU_TEXTE),
            score_allie: self.score_allie.min(99),
            score_adverse: self.score_adverse.min(99),
            party_taille: self.party_taille.min(10),
            party_max: self.party_max.min(10),
            party_ouverte: self.party_ouverte,
            rang: self.rang.min(27),
            niveau: self.niveau.min(9999),
            custom: self.custom,
            nom: safe_display(&self.nom, MAX_JEU_TEXTE),
            compte: self.compte,
        }
    }

    /// Un autre jeu que VALORANT, reconnu à sa fenêtre : « joue à … »,
    /// sans rien d'autre — on ne lit rien dans le jeu.
    pub fn autre_jeu(nom: &str) -> Self {
        Self { etat: JeuEtat::EnJeu, nom: nom.to_string(), ..Self::default() }
    }

    /// VALORANT, dont la présence raconte la partie ; sinon c'est un autre
    /// jeu, dont on ne sait que le nom.
    pub fn est_valorant(&self) -> bool {
        self.nom.is_empty()
    }

    /// Le nom français de la file. Les files console portent un préfixe
    /// (`console_competitive`) : même nom, avec la mention. Une file que
    /// cette version ne connaît pas garde son identifiant — le client le
    /// remplace par le nom du catalogue de valorant-api.com quand il l'a.
    pub fn libelle_file(&self) -> String {
        let (file, console) = match self.file.strip_prefix("console_") {
            Some(reste) => (reste, true),
            None => (self.file.as_str(), false),
        };
        let nom = match (file, nom_de_file(file)) {
            (_, Some(nom)) => nom,
            ("", None) if self.custom => "personnalisée",
            ("", None) => "",
            (autre, None) => autre,
        };
        if console && !nom.is_empty() {
            format!("{nom} (console)")
        } else {
            nom.to_string()
        }
    }

    /// Une ligne pour la liste des membres : « compétitive · Ascent · 7-5 »,
    /// « sélection des agents », « au menu »…
    pub fn ligne(&self) -> String {
        if !self.nom.is_empty() {
            return format!("joue à {}", self.nom);
        }
        let file = self.libelle_file();
        let party = if self.party_taille > 1 {
            format!(" · party {}/{}", self.party_taille, self.party_max.max(self.party_taille))
        } else {
            String::new()
        };
        let file = file.as_str();
        // Une party ouverte et pas pleine, au menu — pas en file, où elle
        // est verrouillée : elle cherche du monde.
        let cherche = if matches!(self.etat, JeuEtat::Menus)
            && file.is_empty()
            && self.party_ouverte
            && self.party_taille < self.party_max
        {
            " · cherche des joueurs"
        } else {
            ""
        };
        match self.etat {
            JeuEtat::Menus if file.is_empty() => format!("Valorant · au menu{party}{cherche}"),
            JeuEtat::Menus => format!("Valorant · en file {file}{party}{cherche}"),
            JeuEtat::PreGame => {
                let ou = if self.carte.is_empty() { String::new() } else { format!(" · {}", self.carte) };
                format!("{file} · sélection des agents{ou}{party}")
            }
            JeuEtat::EnJeu => {
                let ou = if self.carte.is_empty() { String::new() } else { format!(" · {}", self.carte) };
                let score = if self.custom && self.score_allie == 0 && self.score_adverse == 0 {
                    String::new()
                } else {
                    format!(" · {}-{}", self.score_allie, self.score_adverse)
                };
                format!("{file}{ou}{score}{party}")
            }
            JeuEtat::Inconnu => format!("Valorant{party}"),
        }
    }
}

// --- Le tableau de bord de l'administration (GET /admin/tableau) ---

/// L'état du serveur en un écran, pour l'onglet « Tableau de bord » de
/// l'administration. Tout est facultatif à la lecture : un serveur d'avant
/// ne dit pas tout, et un champ de plus ne casse pas un client d'avant.
/// Rien ici ne contient de message ni de voix.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableauAdmin {
    pub version: String,
    /// Secondes depuis le démarrage du serveur.
    pub depuis_s: u64,
    /// Les comptes non bannis, connectés ou non.
    pub comptes: u32,
    pub en_ligne: Vec<TableauMembre>,
    pub salons_texte: u32,
    /// Les salons vocaux et qui s'y trouve.
    pub vocal: Vec<TableauSalonVocal>,
    pub diffusions: Vec<TableauDiffusion>,
    pub fichiers: TableauStock,
    pub clips: TableauStock,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disque_libre_octets: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memoire_octets: Option<u64>,
    pub musique: TableauMusique,
    /// Les compteurs du service VALORANT, en une ligne.
    pub valorant: String,
    /// Une ligne par version de ki-chat dans les archives de diagnostic.
    pub diagnostics: Vec<TableauDiag>,
    /// La fabrique des vidéos (conversions et exports de clips) : depuis
    /// 0.1.43, absent d'un serveur d'avant.
    pub fabrique: TableauFabrique,
    /// Les portes web ouvertes : depuis 0.1.44, absent d'un serveur d'avant.
    pub portes: Vec<TableauPorte>,
}

/// Le débit réseau du serveur (GET /admin/reseau, depuis 0.1.50 ; `null`
/// hors Linux), en kbit/s : la moyenne des cinq dernières secondes, la
/// pointe et la courbe sur la fenêtre, le total depuis le démarrage. C'est
/// lui qui dit si la liaison du serveur porte les streams — chaque
/// spectateur reçoit sa propre copie. À part du tableau de bord : il se
/// relit toutes les cinq secondes, le tableau (qui parcourt des dossiers)
/// toutes les trente.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableauReseau {
    pub entrant_kbps: u32,
    pub sortant_kbps: u32,
    pub pointe_entrant_kbps: u32,
    pub pointe_sortant_kbps: u32,
    /// La fenêtre de la pointe et de la courbe, en secondes.
    pub fenetre_s: u32,
    /// Les relevés de la fenêtre, du plus ancien au plus récent : (entrant,
    /// sortant) en kbit/s, un toutes les `periode_s` secondes.
    pub historique: Vec<(u32, u32)>,
    pub periode_s: u32,
    pub total_entrant_octets: u64,
    pub total_sortant_octets: u64,
    /// Le jour (UTC) et le mois en cours, gardés à travers les
    /// redémarrages : le trafic qu'on paie. Zéro face à un serveur d'avant.
    pub jour_entrant_octets: u64,
    pub jour_sortant_octets: u64,
    pub mois_entrant_octets: u64,
    pub mois_sortant_octets: u64,
}

/// Une porte web ouverte, vue du tableau de bord.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableauPorte {
    pub slug: String,
    /// Le nom du salon temporaire.
    pub salon: String,
    /// Le pseudo de l'hôte.
    pub hote: String,
    pub invites: u32,
    pub demandes: u32,
    /// Fermeture au plus tard (ms Unix).
    pub expire_le: u64,
}

/// La fabrique des vidéos : un ffmpeg à la fois, une file devant.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableauFabrique {
    /// Les tâches qui attendent, celle en cours non comprise.
    pub en_file: u32,
    /// Ce qui se fait : « conversion » ou « export », et de quel dossier.
    pub en_cours: Option<String>,
    /// Depuis combien de secondes.
    pub depuis_s: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableauMembre {
    pub user_id: UserId,
    pub pseudo: String,
    /// Le nom de son salon vocal, s'il y est.
    pub vocal: Option<String>,
    pub diffuse: bool,
    /// Sa ligne de jeu, telle que la liste des membres la montre.
    pub jeu: Option<String>,
    /// Ses applis connectées, une par appareil, avec leur version et leur
    /// ping : qui est resté en arrière, qui a une connexion qui souffre.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub liens: Vec<TableauLien>,
    /// Les pertes de sa voix en montant vers le serveur, sur les cinq
    /// dernières secondes où il a parlé (%). Absent hors vocal, ou s'il n'a
    /// rien dit depuis un moment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pertes_voix: Option<f32>,
    /// Ce que pèse sa voix et comment Opus la code, mesuré au relais la
    /// dernière fois qu'il a parlé dans le salon où il est. Absent hors
    /// vocal, s'il n'y a encore rien dit, ou face à un serveur d'avant 0.2.3.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voix: Option<QualiteVoix>,
}

/// Le mode d'Opus d'une trame, lu dans son premier octet (RFC 6716, 3.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeOpus {
    /// SILK seul : un codeur de parole, jusqu'à 8 kHz.
    Silk,
    /// SILK jusqu'à 8 kHz, CELT au-dessus.
    Hybride,
    /// CELT seul : toute la bande, comme de la musique.
    Celt,
    /// Rien de lu, ou un mode qu'un client d'avant ne connaît pas.
    #[default]
    #[serde(other)]
    Inconnu,
}

impl ModeOpus {
    /// Le mode et la bande passante (kHz) d'une trame, d'après son octet TOC.
    pub fn depuis_toc(toc: u8) -> (Self, u8) {
        match toc >> 3 {
            0..=3 => (Self::Silk, 4),
            4..=7 => (Self::Silk, 6),
            8..=11 => (Self::Silk, 8),
            12..=13 => (Self::Hybride, 12),
            14..=15 => (Self::Hybride, 20),
            16..=19 => (Self::Celt, 4),
            20..=23 => (Self::Celt, 8),
            24..=27 => (Self::Celt, 12),
            _ => (Self::Celt, 20),
        }
    }

    pub fn libelle(self) -> &'static str {
        match self {
            Self::Silk => "parole seule (SILK)",
            Self::Hybride => "hybride",
            Self::Celt => "pleine fidélité (CELT)",
            Self::Inconnu => "mode inconnu",
        }
    }
}

/// La qualité de la voix d'un membre, mesurée au relais sur une fenêtre de
/// cinq secondes où il a parlé.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct QualiteVoix {
    /// Le débit de sa voix pendant qu'il parle (kbit/s), Opus seul : sans
    /// en-têtes ni chiffrement.
    pub kbps: u32,
    /// Le mode d'Opus le plus vu sur la fenêtre.
    pub mode: ModeOpus,
    /// La bande passante la plus vue (kHz) : 20 en pleine bande. Plus bas,
    /// c'est le débit qui la rogne, ou un micro qui ne capte pas plus haut.
    pub bande_khz: u8,
}

impl QualiteVoix {
    /// « 128 kbit/s · pleine fidélité (CELT) · 20 kHz ».
    pub fn libelle(&self) -> String {
        let mut l = format!("{} kbit/s · {}", self.kbps, self.mode.libelle());
        if self.bande_khz > 0 {
            l.push_str(&format!(" · {} kHz", self.bande_khz));
        }
        l
    }
}

/// Une appli connectée d'un membre, telle que le tableau la montre.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableauLien {
    pub appareil: Appareil,
    /// `Auth::version`, bornée ; vide pour une appli d'avant 0.2.1.
    pub version: String,
    /// Le temps d'aller-retour de sa connexion, tel que QUIC l'estime (ms).
    pub ping_ms: u32,
}

impl TableauLien {
    /// « PC 0.2.1 · 18 ms », « mobile (avant 0.2.1) · 64 ms ».
    pub fn libelle(&self) -> String {
        let ou = if self.appareil == Appareil::Mobile { "mobile" } else { "PC" };
        let version = if self.version.is_empty() { "(avant 0.2.1)" } else { self.version.as_str() };
        format!("{ou} {version} · {} ms", self.ping_ms)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableauSalonVocal {
    pub nom: String,
    pub occupants: Vec<String>,
    pub verrouille: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableauDiffusion {
    pub streamer: String,
    pub spectateurs: u32,
    pub largeur: u16,
    pub hauteur: u16,
    pub fps: u8,
    pub kbps: u32,
    /// Le palier de débit demandé au streamer, s'il bride le réglage.
    pub palier: Option<u32>,
}

/// Un stock de fichiers face à ses bornes (0 = pas de borne).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableauStock {
    pub nombre: u32,
    pub octets: u64,
    pub plafond_octets: u64,
    pub ttl_jours: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableauMusique {
    pub disponible: bool,
    pub salon: Option<ChannelId>,
    /// Le titre en cours, s'il y en a un.
    pub en_cours: Option<String>,
    pub lecture: bool,
    /// Pistes en file, celle en cours non comprise.
    pub file: u32,
    pub pistes_jouees: u32,
    pub echecs: u32,
    /// Délai moyen entre la demande et le premier son, en millisecondes.
    pub premier_son_ms: u64,
    /// Le chemin du yt-dlp en service ; vide s'il manque.
    pub yt_dlp: String,
}

/// Les compteurs d'une version de ki-chat dans les archives de diagnostic
/// (voir le serveur, `diag.rs`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableauDiag {
    pub version: String,
    pub joueurs: u64,
    pub sessions: u64,
    pub reouvertures: u64,
    pub famines: u64,
    pub erreurs: u64,
    pub crashs: u64,
    pub taille_ko: u64,
}

// --- Le bot musique (voir PLAN-MUSIQUE.md) ---

/// L'identifiant du membre virtuel « Musique », hors de la plage des
/// comptes : c'est lui que porte l'en-tête voix des trames du bot, et que
/// chacun règle ou coupe comme un membre.
pub const MUSIQUE_ID: UserId = u64::MAX - 1;
pub const MUSIQUE_NOM: &str = "Musique";

/// Ce qu'on demande au bot. Tout demande « Contrôler la musique ».
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum CommandeMusique {
    /// Le bot vient dans mon salon vocal.
    Rejoindre,
    /// Une adresse YouTube ou SoundCloud en fin de file — ou tout de suite.
    Ajouter {
        url: String,
        #[serde(default)]
        maintenant: bool,
    },
    Retirer { index: usize },
    /// Une piste de la file change de place.
    Deplacer { de: usize, vers: usize },
    /// Une piste déjà résolue — un résultat de recherche — en file, ou
    /// tout de suite.
    AjouterPiste {
        piste: Piste,
        #[serde(default)]
        maintenant: bool,
    },
    /// Chercher sur YouTube (« youtube ») ou SoundCloud (« soundcloud »).
    Chercher {
        texte: String,
        #[serde(default)]
        source: String,
    },
    /// La file (et la piste en cours) devient une playlist du groupe.
    PlaylistEnregistrer { nom: String },
    /// Une playlist en file — à la place de la file, ou à sa suite.
    PlaylistCharger {
        nom: String,
        #[serde(default)]
        remplacer: bool,
    },
    PlaylistSupprimer { nom: String },
    /// Une piste de plus dans une playlist — créée s'il le faut. L'étoile.
    PlaylistAjouterPiste { nom: String, piste: Piste },
    Lecture,
    Pause,
    Suivant,
    /// Avancer ou reculer dans la piste en cours.
    Position { secondes: u32 },
    Vider,
    Volume { pour_cent: u8 },
    Arreter,
}

/// Longueur maximale d'une recherche de musique, en caractères.
pub const MAX_RECHERCHE_MUSIQUE: usize = 80;
/// La file d'attente ne dépasse pas ça, playlists comprises.
pub const MAX_FILE_MUSIQUE: usize = 300;
/// La playlist de l'étoile.
pub const PLAYLIST_FAVORIS: &str = "Favoris";
/// Les playlists du groupe : combien, de quelle taille, quel nom.
pub const MAX_PLAYLISTS: usize = 50;
pub const MAX_PISTES_PLAYLIST: usize = 200;
pub const MAX_NOM_PLAYLIST: usize = 40;

/// Une playlist du groupe, en résumé — le contenu ne voyage qu'à la
/// demande, en file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResumePlaylist {
    pub nom: String,
    pub pistes: u32,
    pub duree_s: u32,
}

/// Ce que le bot a fait depuis le démarrage du serveur — pour sa fiche.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CompteursMusique {
    #[serde(default)]
    pub pistes_jouees: u32,
    #[serde(default)]
    pub echecs: u32,
    /// Délai moyen entre la demande et le premier son, en millisecondes.
    #[serde(default)]
    pub premier_son_ms: u32,
}

/// Une piste, telle que le serveur l'a résolue.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Piste {
    /// « youtube », « soundcloud ».
    pub source: String,
    pub url: String,
    pub titre: String,
    #[serde(default)]
    pub artiste: String,
    #[serde(default)]
    pub duree_s: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vignette: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ajoute_par: Option<String>,
}

/// L'état du bot, poussé à tout le monde à chaque changement.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EtatMusique {
    /// Le serveur a les outils (yt-dlp, ffmpeg) ; sinon le bot n'existe pas.
    #[serde(default)]
    pub disponible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub salon: Option<ChannelId>,
    #[serde(default)]
    pub lecture: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub en_cours: Option<Piste>,
    #[serde(default)]
    pub position_ms: u64,
    /// Le début de la file : le serveur n'en envoie qu'une partie (voir
    /// [`EtatMusique::file_totale`]).
    #[serde(default)]
    pub file: Vec<Piste>,
    /// La longueur réelle de la file, quand `file` n'en porte que le début.
    /// Zéro d'un serveur antérieur : la file est alors tout entière dans
    /// `file`.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub file_totale: u32,
    /// Volume global du bot, 0–100.
    #[serde(default)]
    pub volume: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erreur: Option<String>,
    #[serde(default)]
    pub compteurs: CompteursMusique,
    #[serde(default)]
    pub playlists: Vec<ResumePlaylist>,
}

impl EtatMusique {
    /// La longueur réelle de la file, même quand `file` n'en porte que le
    /// début.
    pub fn longueur_file(&self) -> usize {
        (self.file_totale as usize).max(self.file.len())
    }
}

/// Une adresse que le bot accepte : YouTube ou SoundCloud, en HTTPS,
/// courte et sans rien d'exotique — c'est un argument de ligne de commande.
pub fn url_musique_valide(url: &str) -> bool {
    let url = url.trim();
    if url.len() > 300 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some(reste) = url.strip_prefix("https://") else { return false };
    let hote = reste.split(['/', '?', '#']).next().unwrap_or("");
    const HOTES: [&str; 8] = [
        "www.youtube.com",
        "youtube.com",
        "m.youtube.com",
        "music.youtube.com",
        "youtu.be",
        "soundcloud.com",
        "m.soundcloud.com",
        "on.soundcloud.com",
    ];
    HOTES.contains(&hote)
}

// --- La table de cartes : « Dernière carte » ---
//
// Un jeu de défausse à la manière du huit américain, entre les membres d'un
// salon vocal. Le serveur arbitre : il mélange, garde la pioche et les
// mains, et n'envoie à chacun que la sienne — des autres, seulement le
// nombre de cartes. La règle de ce qui se pose est ici, partagée : le client
// grise exactement ce que le serveur refuserait.

/// Les cartes du jeu, numérotées de 0 à 107.
pub const CARTES_DU_JEU: u8 = 108;
/// Ce que chacun reçoit en début de manche.
pub const CARTES_EN_MAIN: usize = 7;
/// Joueurs à une table, au plus.
pub const MAX_JOUEURS_CARTES: usize = 10;
/// Le temps d'un tour, en secondes : au-delà, le serveur pioche pour le
/// joueur et passe au suivant.
pub const TOUR_CARTES_S: u64 = 30;
/// Ce que pioche celui qu'on contre : il est tombé à une carte sans dire
/// « Dernière carte ! ».
pub const PENALITE_ANNONCE: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CouleurCarte {
    Rouge,
    Jaune,
    Vert,
    Bleu,
}

impl CouleurCarte {
    pub const TOUTES: [CouleurCarte; 4] =
        [CouleurCarte::Rouge, CouleurCarte::Jaune, CouleurCarte::Vert, CouleurCarte::Bleu];

    pub fn nom(self) -> &'static str {
        match self {
            CouleurCarte::Rouge => "rouge",
            CouleurCarte::Jaune => "jaune",
            CouleurCarte::Vert => "vert",
            CouleurCarte::Bleu => "bleu",
        }
    }
}

/// Ce que vaut une carte. Elle ne voyage pas : elle se lit du numéro.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValeurCarte {
    Chiffre(u8),
    /// Le suivant ne joue pas.
    Passe,
    /// Le sens du jeu s'inverse ; à deux, c'est un « passe ».
    Inverse,
    PlusDeux,
    /// Se pose sur tout ; on choisit la couleur.
    Joker,
    /// Le joker qui fait piocher quatre.
    PlusQuatre,
}

impl ValeurCarte {
    /// Ce que la carte fait piocher au suivant, s'il ne renchérit pas.
    pub fn penalite(self) -> u8 {
        match self {
            ValeurCarte::PlusDeux => 2,
            ValeurCarte::PlusQuatre => 4,
            _ => 0,
        }
    }
}

/// Une carte, par son numéro dans le jeu : deux cartes de même valeur
/// restent distinctes — on dit au serveur *laquelle* on pose. Par couleur,
/// 25 cartes : un 0, deux de chaque chiffre de 1 à 9, deux « passe », deux
/// « inverse », deux +2 ; puis quatre jokers (100 à 103) et quatre +4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Carte(pub u8);

impl Carte {
    pub fn valide(self) -> bool {
        self.0 < CARTES_DU_JEU
    }

    /// `None` pour un joker ou un +4 : c'est le joueur qui choisit.
    pub fn couleur(self) -> Option<CouleurCarte> {
        (self.0 < 100).then(|| CouleurCarte::TOUTES[(self.0 / 25) as usize])
    }

    pub fn valeur(self) -> ValeurCarte {
        match self.0 {
            n if n < 100 => match n % 25 {
                0 => ValeurCarte::Chiffre(0),
                k @ 1..=18 => ValeurCarte::Chiffre(k.div_ceil(2)),
                19 | 20 => ValeurCarte::Passe,
                21 | 22 => ValeurCarte::Inverse,
                _ => ValeurCarte::PlusDeux,
            },
            100..=103 => ValeurCarte::Joker,
            _ => ValeurCarte::PlusQuatre,
        }
    }

    /// Un joker ou un +4 : sans couleur, il en faut une en la posant.
    pub fn sauvage(self) -> bool {
        self.couleur().is_none()
    }

    /// « 7 rouge », « +2 bleu », « joker », « +4 ».
    pub fn nom(self) -> String {
        let valeur = match self.valeur() {
            ValeurCarte::Chiffre(n) => n.to_string(),
            ValeurCarte::Passe => "passe".into(),
            ValeurCarte::Inverse => "inverse".into(),
            ValeurCarte::PlusDeux => "+2".into(),
            ValeurCarte::Joker => "joker".into(),
            ValeurCarte::PlusQuatre => "+4".into(),
        };
        match self.couleur() {
            Some(c) => format!("{valeur} {}", c.nom()),
            None => valeur,
        }
    }

    /// L'ordre d'une main bien rangée : par couleur, puis par valeur, les
    /// sauvages au bout.
    pub fn rang(self) -> (u8, u8) {
        let couleur = self.couleur().map(|c| c as u8).unwrap_or(4);
        let valeur = match self.valeur() {
            ValeurCarte::Chiffre(n) => n,
            ValeurCarte::Passe => 10,
            ValeurCarte::Inverse => 11,
            ValeurCarte::PlusDeux => 12,
            ValeurCarte::Joker => 13,
            ValeurCarte::PlusQuatre => 14,
        };
        (couleur, valeur)
    }
}

/// Ce qui peut se poser sur `dessus`, quand la couleur demandée est
/// `couleur` (celle du dessus, ou celle choisie sur un joker) et que
/// `cumul` cartes attendent d'être piochées.
///
/// Le cumul se renchérit : un +2 sur un +2, un +4 sur tout. Sinon, la même
/// couleur, la même valeur, ou un joker.
pub fn carte_jouable(carte: Carte, dessus: Carte, couleur: CouleurCarte, cumul: u8) -> bool {
    if cumul > 0 {
        return match carte.valeur() {
            ValeurCarte::PlusQuatre => true,
            ValeurCarte::PlusDeux => dessus.valeur() == ValeurCarte::PlusDeux,
            _ => false,
        };
    }
    carte.sauvage() || carte.couleur() == Some(couleur) || carte.valeur() == dessus.valeur()
}

/// Les règles en plus, que l'hôte choisit entre deux manches — celles des
/// tables dites « 7-0 ». Toutes éteintes par défaut : une table s'ouvre
/// avec les règles de la maison, rien de plus.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReglesCartes {
    /// Qui pose un 7 échange sa main avec le joueur de son choix.
    #[serde(default)]
    pub sept: bool,
    /// Qui pose un 0 fait passer toutes les mains au voisin, dans le sens
    /// du jeu.
    #[serde(default)]
    pub zero: bool,
}

impl ReglesCartes {
    /// Poser `carte` en gardant `reste` cartes en main : faut-il dire avec
    /// qui échanger ? Pas pour la dernière carte, qui gagne la manche.
    pub fn echange_au_sept(self, carte: Carte, reste: usize) -> bool {
        self.sept && reste > 0 && carte.valeur() == ValeurCarte::Chiffre(7)
    }

    /// Poser `carte` en gardant `reste` cartes : les mains tournent-elles ?
    pub fn tourne_au_zero(self, carte: Carte, reste: usize) -> bool {
        self.zero && reste > 0 && carte.valeur() == ValeurCarte::Chiffre(0)
    }
}

/// Un geste à la table de son salon vocal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ActionCartes {
    /// Ouvrir une table dans mon salon, et m'y asseoir. S'il y en a déjà
    /// une, c'est s'y asseoir.
    Ouvrir,
    /// M'asseoir pour la prochaine manche.
    Rejoindre,
    /// Me lever. En pleine manche, j'abandonne : mes cartes repartent sous
    /// la pioche.
    Quitter,
    /// Distribuer — à l'hôte, à deux joueurs au moins.
    Lancer,
    /// Poser une carte de ma main ; `couleur` pour un joker ou un +4,
    /// `cible` pour un 7 quand la règle de l'échange est en jeu : le joueur
    /// avec qui j'échange ma main — sans elle, le serveur prend la plus
    /// petite main. Ignorée hors de cette règle.
    Jouer {
        carte: Carte,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        couleur: Option<CouleurCarte>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cible: Option<UserId>,
    },
    /// Piocher une carte — ou encaisser le cumul en attente.
    Piocher,
    /// Garder la carte que je viens de piocher, et finir mon tour.
    Passer,
    /// « Dernière carte ! », à deux cartes ou moins.
    Annoncer,
    /// Contrer qui est tombé à une carte sans l'annoncer.
    Contrer,
    /// En pleine manche, prendre une place que tient un bot — la sienne,
    /// ou celle d'un parti : on récupère sa main telle quelle. `place` est
    /// le joueur qu'on voit à cette place.
    Reprendre { place: UserId },
    /// Changer les règles en plus — à l'hôte, entre deux manches. Seulement
    /// vers un serveur au protocole 2 ou plus.
    Regler { regles: ReglesCartes },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseCartes {
    /// On s'assoit ; l'hôte distribue quand il veut.
    #[default]
    Attente,
    EnCours,
    /// La manche est gagnée ; l'hôte peut redistribuer.
    Finie,
}

/// Un joueur assis, vu de la table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct JoueurCartes {
    pub user_id: UserId,
    /// Le nombre de cartes en main.
    #[serde(default)]
    pub cartes: u8,
    /// Il a dit « Dernière carte ! ».
    #[serde(default)]
    pub annonce: bool,
    /// Il a quitté le salon : sa place l'attend une minute.
    #[serde(default)]
    pub absent: bool,
    /// Le serveur joue cette place : son joueur est parti, a abandonné, ou
    /// a laissé passer trois tours. Quelqu'un peut la reprendre.
    #[serde(default)]
    pub bot: bool,
    /// Ses manches gagnées depuis l'ouverture de la table.
    #[serde(default)]
    pub victoires: u32,
}

/// Ce qui vient de se passer à la table — le fil des coups, et de quoi
/// jouer un son ou une animation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "quoi", rename_all = "snake_case")]
pub enum EvenementCartes {
    Assis { par: UserId },
    Leve { par: UserId },
    /// Une nouvelle manche est distribuée.
    Manche,
    Joue {
        par: UserId,
        carte: Carte,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        couleur: Option<CouleurCarte>,
    },
    /// `n` cartes tirées ; `manque`, celles qu'il devait encore et que le
    /// jeu, tout entier en main, n'avait plus.
    Pioche {
        par: UserId,
        n: u8,
        #[serde(default, skip_serializing_if = "is_zero_u8")]
        manque: u8,
    },
    /// Il garde la carte piochée.
    Passe { par: UserId },
    Annonce { par: UserId },
    /// `n` : les cartes que la cible a vraiment piochées — moins que la
    /// pénalité si le jeu est épuisé.
    Contre {
        par: UserId,
        cible: UserId,
        #[serde(default)]
        n: u8,
    },
    /// Son temps est écoulé : le serveur a joué pour lui.
    Temps { par: UserId },
    /// La défausse, mélangée, refait la pioche.
    Melange,
    /// Sorti de la manche : abandon, absence trop longue, ou trois tours
    /// passés sans jouer.
    Sorti { par: UserId },
    /// Un bot prend la place de `par`, avec sa main.
    Remplace { par: UserId },
    /// `par` prend la place que tenait le bot de `place` — la sienne si
    /// c'est le même.
    Reprend { par: UserId, place: UserId },
    /// `bot` : c'est le bot qui tenait la place de `par` qui a gagné.
    Gagne {
        par: UserId,
        #[serde(default, skip_serializing_if = "is_false")]
        bot: bool,
    },
    /// Le 7 : `par` a échangé sa main avec celle de `avec`.
    Echange { par: UserId, avec: UserId },
    /// Le 0 : `par` l'a posé, et chaque main est passée au voisin, dans le
    /// sens du jeu.
    Tourne { par: UserId },
    /// L'hôte a changé les règles en plus.
    Regles { par: UserId, regles: ReglesCartes },
    /// Un événement d'un serveur plus récent : on ne sait pas le raconter,
    /// mais le reste de la table se lit.
    #[serde(other)]
    Inconnu,
}

impl EvenementCartes {
    /// La version du protocole qui l'a apporté : un client plus ancien ne
    /// le lirait pas — ni, avec lui, la table entière.
    pub fn protocole(&self) -> u32 {
        match self {
            EvenementCartes::Echange { .. }
            | EvenementCartes::Tourne { .. }
            | EvenementCartes::Regles { .. }
            | EvenementCartes::Inconnu => 2,
            _ => 1,
        }
    }
}

/// La table de mon salon vocal, vue de ma place.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TableCartes {
    pub salon: ChannelId,
    pub hote: UserId,
    #[serde(default)]
    pub phase: PhaseCartes,
    /// Les joueurs, dans l'ordre des places.
    #[serde(default)]
    pub joueurs: Vec<JoueurCartes>,
    /// Ma main — vide pour qui regarde.
    #[serde(default)]
    pub main: Vec<Carte>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dessus: Option<Carte>,
    /// La couleur demandée : celle du dessus, ou celle choisie sur un joker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub couleur: Option<CouleurCarte>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tour: Option<UserId>,
    #[serde(default = "default_true")]
    pub horaire: bool,
    /// Les règles en plus, choisies par l'hôte.
    #[serde(default)]
    pub regles: ReglesCartes,
    /// Les cartes que le joueur du tour piochera s'il ne renchérit pas.
    #[serde(default)]
    pub cumul: u8,
    /// Ce qui reste dans la pioche.
    #[serde(default)]
    pub pioche: u8,
    /// Le temps qui reste au joueur du tour, à l'envoi.
    #[serde(default)]
    pub reste_ms: u32,
    /// La carte que je viens de piocher et que je peux poser — seulement
    /// elle, ou je passe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub piochee: Option<Carte>,
    /// Qui est tombé à une carte sans l'annoncer : on peut le contrer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expose: Option<UserId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gagnant: Option<UserId>,
    /// La manche a été gagnée par le bot qui tenait la place de `gagnant`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub gagnant_bot: bool,
    /// Ma place a été prise par quelqu'un d'autre pendant cette manche : je
    /// ne rejoue qu'à la suivante, même si un bot en tient une autre.
    #[serde(default, skip_serializing_if = "is_false")]
    pub en_attente: bool,
    /// Le numéro de la manche, depuis l'ouverture de la table.
    #[serde(default)]
    pub manche: u32,
    /// Les derniers événements, du plus ancien au plus récent.
    #[serde(default)]
    pub journal: Vec<EvenementCartes>,
    /// Le nombre d'événements depuis l'ouverture : ce qui dépasse le
    /// dernier numéro vu est neuf.
    #[serde(default)]
    pub numero: u32,
}

impl TableCartes {
    pub fn joueur(&self, id: UserId) -> Option<&JoueurCartes> {
        self.joueurs.iter().find(|j| j.user_id == id)
    }

    /// Ce que je peux poser maintenant — rien hors de mon tour.
    pub fn jouable(&self, moi: UserId, carte: Carte) -> bool {
        if self.phase != PhaseCartes::EnCours || self.tour != Some(moi) {
            return false;
        }
        // Ma place tenue par un bot : c'est lui qui joue.
        if self.joueur(moi).is_some_and(|j| j.bot) {
            return false;
        }
        if self.piochee.is_some_and(|p| p != carte) {
            return false;
        }
        match (self.dessus, self.couleur) {
            (Some(dessus), Some(couleur)) => carte_jouable(carte, dessus, couleur, self.cumul),
            _ => false,
        }
    }

    /// La table telle qu'un client au protocole `protocole` sait la lire :
    /// le fil des coups sans les événements venus après lui. `None` quand
    /// il la lit telle quelle.
    pub fn pour_protocole(&self, protocole: u32) -> Option<TableCartes> {
        if self.journal.iter().all(|e| e.protocole() <= protocole) {
            return None;
        }
        let mut t = self.clone();
        t.journal.retain(|e| e.protocole() <= protocole);
        Some(t)
    }
}

/// --- Protocole voix (datagrammes), version 2 ---
///
/// Chaque paquet voix a un en-tête binaire fixe suivi de la trame Opus
/// chiffrée (XChaCha20-Poly1305). Petit-boutiste (little-endian) partout.
/// Le transport est aujourd'hui le datagramme QUIC (donc dans le tunnel TLS
/// de la connexion) — l'en-tête ne suppose rien de plus qu'un datagramme.
///
/// Dans les deux sens :
///   [0..2]  magic  "KV"
///   [2]     version (2)
///   [3..11] user_id de l'émetteur (u64)
///   [11..19] compteur (u64) — strictement croissant, sert de nonce
///   [19..]  trame Opus chiffrée (+16 octets de tag Poly1305)
///
/// Le serveur relaie sans déchiffrer (mode SFU) et fait autorité sur
/// l'identité : le user_id annoncé est celui de la connexion QUIC porteuse,
/// pas une déclaration du client.
///
/// Le nonce XChaCha20 (24 octets) est dérivé de (user_id, compteur) : il est
/// donc unique par clé tant que la clé change à chaque démarrage du serveur
/// et que les compteurs repartent d'un tirage aléatoire à chaque moteur.
pub const VOICE_MAGIC: [u8; 2] = *b"KV";
pub const VOICE_VERSION: u8 = 2;
pub const VOICE_HEADER_LEN: usize = 19;
/// Taille max d'un paquet : 20 ms d'Opus à 128 kbps + tag tient très large.
pub const VOICE_MAX_PACKET: usize = 1400;
/// Ce qu'un datagramme QUIC porte à coup sûr, en-têtes de ki-chat compris.
///
/// Au MTU initial de 1 200 octets — le plancher que QUIC garantit, avant que
/// la découverte du chemin ne l'élargisse, ce qu'elle ne fait pas partout —
/// quinn loge environ 1 160 octets par datagramme, ses propres en-têtes
/// posés. Un paquet plus gros ne part pas : l'envoi échoue sans bruit, et
/// 20 ms de son disparaissent à chaque pic d'un débit élevé. Les encodeurs
/// taillent donc leurs trames pour tenir dessous, marge comprise.
pub const DATAGRAMME_SUR: usize = 1100;

pub struct VoicePacket<'a> {
    pub id: u64,
    pub counter: u64,
    pub payload: &'a [u8],
}

/// Analyse un paquet voix entrant. Retourne None si le paquet est invalide.
pub fn parse_voice_packet(buf: &[u8]) -> Option<VoicePacket<'_>> {
    if buf.len() < VOICE_HEADER_LEN || buf[0..2] != VOICE_MAGIC || buf[2] != VOICE_VERSION {
        return None;
    }
    let id = u64::from_le_bytes(buf[3..11].try_into().ok()?);
    let counter = u64::from_le_bytes(buf[11..19].try_into().ok()?);
    Some(VoicePacket {
        id,
        counter,
        payload: &buf[VOICE_HEADER_LEN..],
    })
}

/// Écrit un en-tête voix dans `buf` (qui doit faire au moins VOICE_HEADER_LEN).
pub fn write_voice_header(buf: &mut [u8], id: u64, counter: u64) {
    buf[0..2].copy_from_slice(&VOICE_MAGIC);
    buf[2] = VOICE_VERSION;
    buf[3..11].copy_from_slice(&id.to_le_bytes());
    buf[11..19].copy_from_slice(&counter.to_le_bytes());
}

/// --- Protocole média (partage d'écran), version 1 — voir PLAN-STREAM.md ---
///
/// Chaque trame vidéo voyage dans SON flux QUIC unidirectionnel : fiabilité
/// par trame, sans blocage de tête de ligne entre trames, et le relais peut
/// jeter une trame entière d'un `stop_sending`. L'en-tête est en clair — le
/// serveur route et filtre sans déchiffrer — et sert d'AAD au chiffrement :
/// le réécrire invalide le tag.
///
///   [0..2]   magic  "KF"
///   [2]      version (1)
///   [3]      drapeaux — bit 0 : trame clé (IDR) ; bit 1 : qualité basse
///   [4..8]   stream_id (u32) — attribué par le serveur à StreamStart
///   [8..16]  seq (u64) — strictement croissant, jamais réinitialisé (nonce)
///   [16..24] pts_us (u64) — horodatage de capture, base de la sync A/V
///   [24..28] group_id (u32) — index de GOP (porte ouverte MoQ, cf. plan)
///   [28..30] largeur (u16) · [30..32] hauteur (u16)
///
/// La charge est chiffrée XChaCha20-Poly1305 avec la clé DU STREAM (générée
/// par le streamer, remise à chaque spectateur via WatchAccepted — jamais
/// diffusée au salon). Le nonce porte un octet de domaine : la même clé
/// couvrira la vidéo (1) et l'audio du jeu (2) sans jamais croiser leurs
/// nonces ; la voix (domaine 0 implicite) a sa propre clé de session.
pub const MEDIA_MAGIC_VIDEO: [u8; 2] = *b"KF";
pub const MEDIA_VERSION: u8 = 1;
pub const MEDIA_HEADER_LEN: usize = 32;
/// Une trame vidéo (IDR comprise) ne dépasse jamais ça : au-delà, l'entrée
/// est hostile ou l'encodeur déréglé — dans les deux cas, on coupe.
pub const MEDIA_MAX_FRAME: usize = 4 * 1024 * 1024;
/// Drapeau : la trame est une trame clé (IDR) — un spectateur peut décoder
/// à partir d'elle sans rien avoir vu avant.
pub const MEDIA_FLAG_IDR: u8 = 1 << 0;
/// Drapeau : la trame est de la qualité **basse** — la seconde image, plus
/// petite, que le streamer encode pour les connexions qui ne suivent pas la
/// haute (depuis 0.1.46). Sa séquence est la sienne, son domaine de nonce
/// aussi ([`MEDIA_DOMAIN_VIDEO_BASSE`]).
pub const MEDIA_FLAG_BASSE: u8 = 1 << 1;
/// Domaines de nonce sous une clé de stream. Deux qualités, deux
/// séquences qui partent chacune de zéro : sans domaine distinct, elles
/// réutiliseraient les mêmes nonces sous la même clé.
pub const MEDIA_DOMAIN_VIDEO: u8 = 1;
pub const MEDIA_DOMAIN_GAME_AUDIO: u8 = 2;
pub const MEDIA_DOMAIN_VIDEO_BASSE: u8 = 3;

/// En-tête d'une trame média, tel qu'il circule en clair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaHeader {
    pub idr: bool,
    /// Qualité basse ([`MEDIA_FLAG_BASSE`]).
    pub basse: bool,
    pub stream_id: u32,
    pub seq: u64,
    pub pts_us: u64,
    pub group_id: u32,
    pub width: u16,
    pub height: u16,
}

/// Écrit l'en-tête média dans `buf` (au moins MEDIA_HEADER_LEN octets).
pub fn write_media_header(buf: &mut [u8], h: &MediaHeader) {
    buf[0..2].copy_from_slice(&MEDIA_MAGIC_VIDEO);
    buf[2] = MEDIA_VERSION;
    buf[3] = if h.idr { MEDIA_FLAG_IDR } else { 0 } | if h.basse { MEDIA_FLAG_BASSE } else { 0 };
    buf[4..8].copy_from_slice(&h.stream_id.to_le_bytes());
    buf[8..16].copy_from_slice(&h.seq.to_le_bytes());
    buf[16..24].copy_from_slice(&h.pts_us.to_le_bytes());
    buf[24..28].copy_from_slice(&h.group_id.to_le_bytes());
    buf[28..30].copy_from_slice(&h.width.to_le_bytes());
    buf[30..32].copy_from_slice(&h.height.to_le_bytes());
}

/// Analyse un en-tête média. None si magie, version ou taille ne collent pas.
pub fn parse_media_header(buf: &[u8]) -> Option<MediaHeader> {
    if buf.len() < MEDIA_HEADER_LEN || buf[0..2] != MEDIA_MAGIC_VIDEO || buf[2] != MEDIA_VERSION {
        return None;
    }
    Some(MediaHeader {
        idr: buf[3] & MEDIA_FLAG_IDR != 0,
        basse: buf[3] & MEDIA_FLAG_BASSE != 0,
        stream_id: u32::from_le_bytes(buf[4..8].try_into().ok()?),
        seq: u64::from_le_bytes(buf[8..16].try_into().ok()?),
        pts_us: u64::from_le_bytes(buf[16..24].try_into().ok()?),
        group_id: u32::from_le_bytes(buf[24..28].try_into().ok()?),
        width: u16::from_le_bytes(buf[28..30].try_into().ok()?),
        height: u16::from_le_bytes(buf[30..32].try_into().ok()?),
    })
}

/// --- Son du jeu, version 1 : un paquet Opus par datagramme ---
///
/// Le son du jeu voyage en datagrammes QUIC, jamais dans les flux vidéo :
/// un paquet perdu ne vaut pas d'être retransmis, et rien ne doit faire
/// attendre le son derrière une trame clé de 200 Ko. Même clé de stream que
/// la vidéo, domaine de nonce 2, en-tête en clair qui sert d'AAD :
///
///   [0..2]   magic "KA"
///   [2]      version (1)
///   [3]      drapeaux (réservé, 0)
///   [4..8]   stream_id (u32)
///   [8..16]  seq (u64) — jamais réinitialisé (nonce)
///   [16..24] pts_us (u64) — horodatage de capture, base de la sync A/V
pub const MEDIA_MAGIC_AUDIO: [u8; 2] = *b"KA";
pub const AUDIO_HEADER_LEN: usize = 24;
/// Un paquet Opus stéréo de 20 ms à 96 kbit/s fait ~240 octets ; au-delà de
/// ça, l'entrée est hostile.
pub const AUDIO_MAX_PACKET: usize = 1200;

/// En-tête d'un paquet de son du jeu, tel qu'il circule en clair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioHeader {
    pub stream_id: u32,
    pub seq: u64,
    pub pts_us: u64,
}

/// Écrit l'en-tête audio dans `buf` (au moins AUDIO_HEADER_LEN octets).
pub fn write_audio_header(buf: &mut [u8], h: &AudioHeader) {
    buf[0..2].copy_from_slice(&MEDIA_MAGIC_AUDIO);
    buf[2] = MEDIA_VERSION;
    buf[3] = 0;
    buf[4..8].copy_from_slice(&h.stream_id.to_le_bytes());
    buf[8..16].copy_from_slice(&h.seq.to_le_bytes());
    buf[16..24].copy_from_slice(&h.pts_us.to_le_bytes());
}

/// Analyse un en-tête audio. None si magie, version ou taille ne collent pas.
pub fn parse_audio_header(buf: &[u8]) -> Option<AudioHeader> {
    if buf.len() < AUDIO_HEADER_LEN || buf[0..2] != MEDIA_MAGIC_AUDIO || buf[2] != MEDIA_VERSION {
        return None;
    }
    Some(AudioHeader {
        stream_id: u32::from_le_bytes(buf[4..8].try_into().ok()?),
        seq: u64::from_le_bytes(buf[8..16].try_into().ok()?),
        pts_us: u64::from_le_bytes(buf[16..24].try_into().ok()?),
    })
}

/// Un datagramme est-il du son de jeu (et non de la voix) ? Les deux
/// partagent la connexion ; la magie les sépare avant tout autre examen.
pub fn is_audio_datagram(buf: &[u8]) -> bool {
    buf.len() >= 2 && buf[0..2] == MEDIA_MAGIC_AUDIO
}

#[cfg(test)]
mod audio_tests {
    use super::*;

    #[test]
    fn l_en_tete_audio_fait_l_aller_retour_et_ne_se_confond_pas_avec_la_voix() {
        let h = AudioHeader { stream_id: 7, seq: 123_456, pts_us: 9_876_543 };
        let mut buf = [0u8; AUDIO_HEADER_LEN];
        write_audio_header(&mut buf, &h);
        assert_eq!(parse_audio_header(&buf), Some(h));
        assert!(is_audio_datagram(&buf));
        assert!(parse_voice_packet(&buf).is_none());
        assert!(parse_audio_header(&buf[..AUDIO_HEADER_LEN - 1]).is_none());
        // Une trame vidéo n'est pas du son.
        let mut video = [0u8; MEDIA_HEADER_LEN];
        write_media_header(
            &mut video,
            &MediaHeader { idr: true, basse: false, stream_id: 7, seq: 1, pts_us: 0, group_id: 0, width: 1, height: 1 },
        );
        assert!(!is_audio_datagram(&video));
        // Et les nonces vidéo et audio d'une même séquence diffèrent.
        assert_ne!(
            nonce_for_media(MEDIA_DOMAIN_VIDEO, 7, 1),
            nonce_for_media(MEDIA_DOMAIN_GAME_AUDIO, 7, 1)
        );
    }
}

/// Nonce XChaCha20 (24 octets) d'une trame média : octet de domaine,
/// identifiant de stream, séquence. Unique par clé de stream tant que `seq`
/// ne se répète pas — et il ne se réinitialise jamais, par contrat.
pub fn nonce_for_media(domain: u8, stream_id: u32, seq: u64) -> [u8; 24] {
    let mut n = [0u8; 24];
    n[0] = domain;
    n[1..5].copy_from_slice(&stream_id.to_le_bytes());
    n[8..16].copy_from_slice(&seq.to_le_bytes());
    n
}

/// Le débit le plus haut d'un stream, en kbit/s — décision de drion le
/// 03/10 : « on n'a pas besoin de plus ». Les streams sont encodés en débit
/// constant : au-delà, l'encodeur remplit le débit avec des détails qu'on ne
/// voit plus en 1080p à 60 i/s (net dès 10 Mbit/s), et chaque spectateur
/// coûte autant de trafic au serveur. Le client y borne son réglage ; le
/// serveur y borne ce qu'on lui annonce, et le dit au streamer — une version
/// d'avant, réglée plus haut, s'y plie dès la première seconde.
pub const STREAM_KBPS_MAX: u32 = 20_000;

/// Les streams qu'un salon vocal porte, et qu'on peut donc y regarder en
/// même temps.
pub const STREAMS_PAR_SALON: usize = 4;

/// La vignette d'un stream : ce que vise le streamer, et ce qu'on accepte de
/// lui au plus — en pixels, puis en octets de JPEG.
pub const VIGNETTE_STREAM_BOITE: (u32, u32) = (320, 180);
pub const VIGNETTE_STREAM_COTE_MAX: u16 = 640;
pub const VIGNETTE_STREAM_OCTETS_MAX: usize = 48 * 1024;
/// Une vignette toutes les tant de secondes.
pub const VIGNETTE_STREAM_PAS_S: u64 = 10;

/// Vérifie la vignette d'un stream **sans la décoder**, et rend son JPEG :
/// un petit fichier, de petites dimensions, et rien d'autre que ce qui porte
/// des pixels. Le serveur comme le client y passent : ni l'un ni l'autre n'a
/// à croire l'autre sur parole (voir [`check_thumbnail`]).
pub fn check_vignette_stream(image: &str) -> Result<Vec<u8>, &'static str> {
    use base64::Engine as _;
    if image.len() > VIGNETTE_STREAM_OCTETS_MAX.div_ceil(3) * 4 {
        return Err("vignette trop lourde");
    }
    let jpeg = base64::engine::general_purpose::STANDARD.decode(image).map_err(|_| "vignette illisible")?;
    if !jpeg.starts_with(&[0xff, 0xd8]) || !jpeg.ends_with(&[0xff, 0xd9]) {
        return Err("ce n'est pas un JPEG");
    }
    // Les segments, jusqu'aux pixels : marqueur (2), longueur (2), données.
    let mut pos = 2;
    let mut mesuree = false;
    loop {
        let Some(&[0xff, marqueur, haut, bas]) = jpeg.get(pos..pos + 4) else {
            return Err("JPEG tronqué");
        };
        let fin = pos + 2 + usize::from(u16::from_be_bytes([haut, bas]));
        match marqueur {
            // Les dimensions (séquentiel ou progressif) — une seule fois.
            0xc0..=0xc2 if !mesuree => {
                let Some(&[_, h1, h0, l1, l0]) = jpeg.get(pos + 4..pos + 9) else {
                    return Err("JPEG tronqué");
                };
                let cotes = [u16::from_be_bytes([l1, l0]), u16::from_be_bytes([h1, h0])];
                if cotes.iter().any(|c| !(1..=VIGNETTE_STREAM_COTE_MAX).contains(c)) {
                    return Err("vignette trop grande");
                }
                mesuree = true;
            }
            // Les tables, l'en-tête JFIF.
            0xc4 | 0xdb | 0xdd | 0xe0 => {}
            // Le début des pixels.
            0xda if mesuree => return Ok(jpeg),
            _ => return Err("JPEG inattendu"),
        }
        pos = fin;
    }
}

#[cfg(test)]
mod vignettes_de_stream {
    use super::*;
    use base64::Engine as _;

    /// Un JPEG réduit à sa structure : en-tête, dimensions, un peu de pixels.
    fn jpeg(largeur: u16, hauteur: u16, avant: &[u8]) -> Vec<u8> {
        let mut j = vec![0xff, 0xd8];
        j.extend_from_slice(avant);
        j.extend_from_slice(&[0xff, 0xc0, 0, 8, 8]);
        j.extend_from_slice(&hauteur.to_be_bytes());
        j.extend_from_slice(&largeur.to_be_bytes());
        j.push(1);
        j.extend_from_slice(&[0xff, 0xda, 0, 2, 1, 2, 3, 0xff, 0xd9]);
        j
    }

    #[test]
    fn une_vignette_se_verifie_sans_la_decoder() {
        let coder = |j: &[u8]| base64::engine::general_purpose::STANDARD.encode(j);
        let bon = jpeg(320, 180, &[]);
        assert_eq!(check_vignette_stream(&coder(&bon)), Ok(bon));
        // Un tout petit fichier qui réclamerait des gigaoctets.
        assert!(check_vignette_stream(&coder(&jpeg(30_000, 30_000, &[]))).is_err());
        assert!(check_vignette_stream(&coder(&jpeg(320, 0, &[]))).is_err());
        // Des octets qui ne sont pas des pixels : commentaire, EXIF.
        assert!(check_vignette_stream(&coder(&jpeg(320, 180, &[0xff, 0xfe, 0, 4, 1, 2]))).is_err());
        assert!(check_vignette_stream(&coder(&jpeg(320, 180, &[0xff, 0xe1, 0, 4, 1, 2]))).is_err());
        assert!(check_vignette_stream(&"A".repeat(VIGNETTE_STREAM_OCTETS_MAX * 2)).is_err());
        for rate in ["", "pas du base64 !", "/9g=", "/9j/2Q=="] {
            assert!(check_vignette_stream(rate).is_err(), "{rate}");
        }
    }

    /// Un client d'avant ne dit rien de tout ça ; un serveur d'avant non plus.
    #[test]
    fn les_champs_neufs_ont_un_defaut() {
        let m: ClientMsg = serde_json::from_str(r#"{"type":"regard_affichage","stream_id":3}"#).unwrap();
        assert!(matches!(m, ClientMsg::RegardAffichage { stream_id: 3, petit: false, cache: false }));
        let m: ClientMsg = serde_json::from_str(r#"{"type":"vignette_demander","stream_id":3}"#).unwrap();
        assert!(matches!(m, ClientMsg::VignetteDemander { stream_id: 3, depuis: 0 }));
    }
}

/// Ce qu'un stream diffuse, annoncé au salon et mis à jour au vol.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamMeta {
    pub width: u16,
    pub height: u16,
    #[serde(default)]
    pub fps: u8,
    /// Débit d'encodage courant, en kbps.
    #[serde(default)]
    pub kbps: u32,
    /// Empreinte de la machine du streamer (nom de machine + compte
    /// Windows). Un spectateur sur la **même** machine coupe le son du jeu
    /// chez lui : la boucle du streamer ne s'exclut qu'elle-même, et
    /// recapturerait ce second ki-chat sans fin. 0 = inconnue.
    #[serde(default)]
    pub machine: u64,
    /// Le débit **réglé** par le streamer, en kbps : le plafond des paliers.
    /// `kbps` dit ce qu'il encode à l'instant — plus bas quand le serveur lui
    /// a demandé un palier. Sans ce champ, le serveur prenait le débit réduit
    /// pour le nouveau réglage, et la qualité ne remontait plus jamais.
    /// 0 = inconnu (client d'avant) : le serveur devine.
    #[serde(default)]
    pub reglage: u32,
}

#[cfg(test)]
mod media_tests {
    use super::*;

    #[test]
    fn en_tete_media_aller_retour() {
        let h = MediaHeader {
            idr: true,
            basse: false,
            stream_id: 7,
            seq: 123_456_789_012,
            pts_us: 42_000_000,
            group_id: 9,
            width: 1920,
            height: 1080,
        };
        let mut buf = [0u8; MEDIA_HEADER_LEN];
        write_media_header(&mut buf, &h);
        assert_eq!(parse_media_header(&buf), Some(h));
        // La qualité basse voyage dans son drapeau, sans toucher au reste.
        for (idr, basse) in [(false, true), (true, true), (false, false)] {
            let b = MediaHeader { idr, basse, ..h };
            let mut buf = [0u8; MEDIA_HEADER_LEN];
            write_media_header(&mut buf, &b);
            assert_eq!(parse_media_header(&buf), Some(b));
        }
        // Et ses nonces ne croisent jamais ceux de la haute.
        assert_ne!(
            nonce_for_media(MEDIA_DOMAIN_VIDEO, 7, 1),
            nonce_for_media(MEDIA_DOMAIN_VIDEO_BASSE, 7, 1)
        );

        // Magie ou version faussées : rejet net.
        let mut faux = buf;
        faux[0] = b'X';
        assert!(parse_media_header(&faux).is_none());
        let mut faux = buf;
        faux[2] = 99;
        assert!(parse_media_header(&faux).is_none());
        assert!(parse_media_header(&buf[..MEDIA_HEADER_LEN - 1]).is_none());
    }

    /// La même clé de stream couvre vidéo et audio du jeu : leurs nonces ne
    /// doivent JAMAIS se croiser, ni entre domaines, ni entre streams, ni
    /// entre séquences.
    #[test]
    fn les_nonces_media_ne_se_croisent_pas() {
        let a = nonce_for_media(MEDIA_DOMAIN_VIDEO, 1, 5);
        assert_ne!(a, nonce_for_media(MEDIA_DOMAIN_GAME_AUDIO, 1, 5));
        assert_ne!(a, nonce_for_media(MEDIA_DOMAIN_VIDEO, 2, 5));
        assert_ne!(a, nonce_for_media(MEDIA_DOMAIN_VIDEO, 1, 6));
    }

    /// Un client d'avant le partage d'écran lit un Member sans le champ
    /// `streaming` ; un serveur d'avant n'envoie pas le champ. Personne ne
    /// casse — la discipline serde(default) de toute la maison.
    #[test]
    fn member_sans_streaming_se_lit() {
        let ancien = r#"{"user_id":1,"username":"alice","speaking":false}"#;
        let m: Member = serde_json::from_str(ancien).unwrap();
        assert_eq!(m.streaming, None);
    }
}

// --- La carte tactique (V10 de PLAN-VALORANT-2.md) ---
//
// Un plan de VALORANT où le salon vocal dessine la manche suivante. Rien ne
// vient du jeu : le plan n'est qu'un nom de carte (« Ascent »), que chaque
// client retrouve dans son catalogue, et les traits viennent des mains de
// qui dessine. Chacun s'efface 15 s après que son auteur a levé le crayon.
// Le serveur relaie et borne ; il ne garde rien sur le disque.

/// La vie d'un trait, crayon levé.
pub const TACTIQUE_VIE_MS: u32 = 15_000;
/// Les points d'un morceau de trait, au plus : un morceau plus gros est
/// refusé entier.
pub const TACTIQUE_POINTS_PAR_MORCEAU: usize = 512;
/// Les points d'un trait, au plus : au-delà, le serveur ignore la suite.
pub const TACTIQUE_POINTS_PAR_TRAIT: usize = 4000;
/// Les traits vivants d'un même auteur : au-delà, le plus ancien des siens
/// s'en va.
pub const TACTIQUE_TRAITS_PAR_JOUEUR: usize = 30;
/// Un nom de plan, au plus, en caractères.
pub const MAX_PLAN_TACTIQUE: usize = 32;

/// Un point de la minimap, de 0 à `u16::MAX` sur chaque axe : (0, 0) en
/// haut à gauche de l'image. Le plan, la vue et le zoom de chacun n'y
/// changent rien.
pub type PointTactique = [u16; 2];

/// Ce que trace un trait.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutilTactique {
    /// Un trait libre.
    Crayon,
    /// Un chemin, avec sa pointe au bout.
    Fleche,
    /// Un cercle : son centre et un point du bord. Chaque morceau les
    /// remplace tous les deux.
    Zone,
    /// Un outil d'une version plus récente : le trait se tient, sans se
    /// dessiner.
    #[serde(other)]
    Inconnu,
}

/// Un nom de plan acceptable : 1 à [`MAX_PLAN_TACTIQUE`] caractères, sans
/// caractère de contrôle, bords rognés.
pub fn plan_tactique_valide(carte: &str) -> Option<&str> {
    let carte = carte.trim();
    let n = carte.chars().count();
    (n > 0 && n <= MAX_PLAN_TACTIQUE && !carte.chars().any(char::is_control)).then_some(carte)
}

/// Un geste sur la carte tactique de son salon vocal. L'auteur est la
/// connexion qui l'envoie : le serveur ne croit jamais un auteur écrit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ActionTactique {
    /// Ouvrir la carte de mon salon sur ce plan. Déjà ouverte, rien ne
    /// change : je reçois son état.
    Ouvrir { carte: String },
    /// Changer de plan : tous les traits s'effacent, chez tout le monde.
    Choisir { carte: String },
    /// Un morceau de mon trait `id` : les points qui s'ajoutent — pour une
    /// zone, son centre et son bord, qui remplacent les précédents. `fin`
    /// lève le crayon : ses 15 s partent de là. L'outil est celui du
    /// premier morceau.
    Trait {
        id: u32,
        outil: OutilTactique,
        #[serde(default)]
        points: Vec<PointTactique>,
        #[serde(default, skip_serializing_if = "is_false")]
        fin: bool,
    },
    /// Retirer mon trait `id`.
    Annuler { id: u32 },
    /// Retirer tous mes traits.
    EffacerLesMiens,
}

/// La carte tactique d'un salon vocal. Ses traits vivants la suivent, un
/// [`EvenementTactique::Trait`] chacun : dix joueurs à trente traits de
/// quatre mille points ne tiendraient pas dans une ligne.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CarteTactique {
    pub salon: ChannelId,
    /// Le plan, par son nom affiché (« Ascent »).
    pub carte: String,
    /// Qui l'a ouverte, ou a choisi ce plan.
    pub par: UserId,
}

/// Ce qui change sur la carte, dit à tout le salon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EvenementTactique {
    /// Un nouveau plan : tous les traits s'effacent.
    Plan { carte: String, par: UserId },
    /// Un morceau d'un trait — sauf à son auteur, qui l'a déjà — ou tout
    /// le trait, à qui arrive en cours de route. Ses points vont à la place
    /// `depuis` : les points d'avant restent, ceux d'après sont remplacés.
    /// Un morceau reçu deux fois ne double rien.
    Trait {
        auteur: UserId,
        id: u32,
        outil: OutilTactique,
        #[serde(default)]
        depuis: u32,
        #[serde(default)]
        points: Vec<PointTactique>,
        #[serde(default, skip_serializing_if = "is_false")]
        fin: bool,
        /// À qui arrive : ce qu'il reste à vivre au trait déjà fini. Sans
        /// lui, un trait fini a ses 15 s entières.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reste_ms: Option<u32>,
    },
    /// Un trait retiré : par son auteur, ou poussé par ses trop nombreux
    /// suivants.
    Retire { auteur: UserId, id: u32 },
    /// Tous les traits d'un auteur : il les a effacés, ou il a quitté le
    /// salon.
    RetireTout { auteur: UserId },
    /// Un événement d'une version plus récente.
    #[serde(other)]
    Inconnu,
}

// --- Petits utilitaires hex (clé voix dans Welcome) ---

pub fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn hex_decode(s: &str) -> Option<Vec<u8>> {
    // `from_str_radix` accepte un signe devant le nombre : « +a » se lisait
    // comme 0x0a. Trouvé par le fuzzing (crates/protocol/fuzz). Un
    // hexadécimal, c'est des chiffres hexadécimaux et rien d'autre.
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

// ---------------------------------------------------------------------
// --- Les jeux du salon vocal ---
//
// Un jeu est un programme à part, que ki-chat installe et lance. Un joueur
// héberge : son PC calcule la partie. Le serveur ne fait que réunir les
// joueurs dans une salle et passer leurs paquets, sans les lire : personne
// n'ouvre de port chez soi.
//
// Le jeu se connecte lui-même au serveur, sur le même port UDP que ki-chat,
// avec l'ALPN [`ALPN_SALLE`]. Il ne connaît ni compte ni mot de passe :
// seulement un billet, que ki-chat lui donne et qui ne vaut que pour cette
// partie.

/// Le protocole que parle un jeu au serveur (ALPN).
pub const ALPN_SALLE: &[u8] = b"ki-salle/1";
/// Un billet de partie, en octets.
pub const BILLET_JEUX: usize = 32;
/// Les places d'une partie, hôte compris.
pub const MAX_PLACES_JEUX: u8 = 16;
/// L'identifiant d'un jeu, au plus, en octets.
pub const MAX_JEU_ID: usize = 32;
/// Le nom d'un jeu à l'écran, au plus, en caractères.
pub const MAX_NOM_JEU: usize = 60;
/// La version d'un jeu, au plus, en octets.
pub const MAX_VERSION_JEUX: usize = 32;

/// Un identifiant de jeu : des minuscules, des chiffres et des tirets. Il
/// nomme un dossier chez celui qui le reçoit : rien d'autre ne passe.
pub fn id_de_jeu_valide(id: &str) -> bool {
    (1..=MAX_JEU_ID).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Une version de jeu : des lettres, des chiffres, des points et des
/// tirets.
pub fn version_de_jeux_valide(version: &str) -> bool {
    (1..=MAX_VERSION_JEUX).contains(&version.len())
        && version.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// Un geste sur la partie de mon salon vocal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ActionJeux {
    /// Ouvrir une partie dans mon salon : c'est mon PC qui l'hébergera. Le
    /// serveur répond par mon billet d'hôte ([`ServerMsg::JeuxBillet`]).
    Ouvrir {
        /// Le jeu, tel que la liste des jeux le nomme ([`id_de_jeu_valide`]).
        jeu: String,
        /// La version du jeu : tous doivent avoir la même.
        version: String,
        /// Les places, la mienne comprise (2 à [`MAX_PLACES_JEUX`]).
        places: u8,
    },
    /// Demander mon billet pour cette partie : pour y entrer, y revenir, ou
    /// relancer mon jeu si je l'héberge et qu'il n'a pas démarré. Il faut
    /// être dans son salon vocal, ou voir un salon textuel où une fiche y
    /// invite : le vocal n'est pas obligatoire.
    Entrer { partie: u64 },
    /// Poster une fiche d'invitation dans un salon textuel où je peux
    /// écrire. À qui est dans la partie. Effacer le message retire
    /// l'invitation.
    Inviter {
        partie: u64,
        salon: ChannelId,
        /// Le nom du jeu à l'écran : le serveur ne connaît que son
        /// identifiant. Au plus [`MAX_NOM_JEU`] caractères.
        nom: String,
    },
    /// Fermer la partie que j'héberge.
    Fermer { partie: u64 },
    /// Un geste d'une version plus récente.
    #[serde(other)]
    Inconnu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseJeux {
    /// Le jeu de l'hôte se lance ; personne ne peut encore entrer.
    #[default]
    Preparation,
    /// L'hôte est là : on peut entrer.
    Ouverte,
    #[serde(other)]
    Inconnue,
}

/// La partie d'un salon vocal, la même pour tous ceux qui y sont — à
/// [`salon`](Self::salon) près.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartieJeux {
    /// Son numéro. Jamais deux fois le même, **même après un redémarrage du
    /// serveur** : une vieille fiche ne doit pas mener à une autre partie.
    pub id: u64,
    /// Le salon vocal où elle se joue. `None` pour qui ne le voit pas : une
    /// fiche peut inviter plus largement que lui.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub salon: Option<ChannelId>,
    pub jeu: String,
    pub version: String,
    pub hote: UserId,
    pub places: u8,
    #[serde(default)]
    pub phase: PhaseJeux,
    /// Ceux dont le jeu est connecté, l'hôte compris, dans l'ordre d'arrivée.
    #[serde(default)]
    pub dedans: Vec<UserId>,
}

impl PartieJeux {
    /// Reste-t-il une place pour `id` ? Qui est déjà dedans a la sienne.
    pub fn place_pour(&self, id: UserId) -> bool {
        self.dedans.contains(&id) || self.dedans.len() < self.places as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// L'hexadécimal, strictement : ce que `hex_encode` écrit, en
    /// majuscules ou non — et pas le « +a » que `from_str_radix` tolère.
    #[test]
    fn hex_decode_ne_prend_que_des_chiffres_hexadecimaux() {
        assert_eq!(hex_decode("0aFF"), Some(vec![0x0a, 0xff]));
        assert_eq!(hex_decode(""), Some(vec![]));
        assert_eq!(hex_decode("+a"), None);
        assert_eq!(hex_decode("-1"), None);
        assert_eq!(hex_decode(" a"), None);
        assert_eq!(hex_decode("abc"), None);
        assert_eq!(hex_decode("zz"), None);
        assert_eq!(hex_decode("é"), None);
        let octets: Vec<u8> = (0..=255).collect();
        assert_eq!(hex_decode(&hex_encode(&octets)).as_deref(), Some(octets.as_slice()));
    }

    /// Un journal d'avant les réactions se relit tel quel, et un message
    /// d'aujourd'hui fait l'aller-retour avec sa réponse et ses réactions.
    #[test]
    fn un_message_ancien_se_relit_et_un_nouveau_fait_l_aller_retour() {
        let ancien = r#"{"user_id":1,"username":"kevin","text":"yo","ts":42}"#;
        let rec: ChatRecord = serde_json::from_str(ancien).unwrap();
        assert!(rec.reply_to.is_none() && rec.reactions.is_empty());

        let nouveau = ChatRecord {
            user_id: 2,
            username: "léa".into(),
            text: "oui".into(),
            ts: 43,
            reply_to: Some(ReplyRef { user_id: 1, ts: 42, username: "kevin".into(), excerpt: "yo".into() }),
            reactions: vec![Reaction { emoji: "👍".into(), users: vec![1, 3] }],
            edited: false,
            partie: None,
            soiree: None,
        };
        let ligne = serde_json::to_string(&nouveau).unwrap();
        let relu: ChatRecord = serde_json::from_str(&ligne).unwrap();
        assert_eq!(relu.reply_to, nouveau.reply_to);
        assert_eq!(relu.reactions, nouveau.reactions);
        // Et rien de tout ça n'alourdit un message ordinaire.
        let simple = serde_json::to_string(&ChatRecord { ts: 1, ..Default::default() }).unwrap();
        assert!(!simple.contains("reply_to") && !simple.contains("reactions"));
        assert!(!simple.contains("edited"), "un message intact ne dit pas qu'il ne l'est pas");
        let modifie = ChatRecord { ts: 1, edited: true, ..Default::default() };
        let json = serde_json::to_string(&modifie).unwrap();
        assert!(json.contains("\"edited\":true"));
        assert!(serde_json::from_str::<ChatRecord>(&json).unwrap().edited);
    }

    /// Une réaction, c'est un emoji : pas une phrase, pas une lettre, pas
    /// un blanc. Et l'extrait d'une réponse tient sur une ligne bornée.
    #[test]
    fn l_emoji_de_reaction_est_borne_et_l_extrait_aussi() {
        for ok in REACTIONS {
            assert!(clean_emoji(ok).is_some(), "{ok}");
        }
        assert_eq!(clean_emoji(" 🎉 ").as_deref(), Some("🎉"));
        assert!(clean_emoji("").is_none());
        assert!(clean_emoji("a").is_none());
        assert!(clean_emoji("👍👍👍👍👍").is_none());
        assert!(clean_emoji("\u{7}").is_none());

        assert_eq!(excerpt_of("salut\nça va"), "salut…");
        let long = "x".repeat(MAX_EXCERPT + 5);
        let e = excerpt_of(&long);
        assert_eq!(e.chars().count(), MAX_EXCERPT + 1);
        assert!(e.ends_with('…'));
        assert_eq!(excerpt_of("court"), "court");
    }

    /// Le statut de jeu fait l'aller-retour, se nettoie, et se raconte en
    /// une ligne lisible ; un membre d'un serveur antérieur n'en a pas.
    #[test]
    fn le_statut_de_jeu_se_raconte_en_une_ligne() {
        let s = JeuStatut {
            etat: JeuEtat::EnJeu,
            file: "competitive".into(),
            carte: "Ascent".into(),
            score_allie: 7,
            score_adverse: 5,
            party_taille: 3,
            party_max: 5,
            party_ouverte: true,
            rang: 15,
            niveau: 120,
            custom: false,
            nom: String::new(),
            compte: CompteLocal::Inconnu,
        };
        assert_eq!(s.ligne(), "compétitive · Ascent · 7-5 · party 3/5");
        let relu: JeuStatut = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(relu, s);

        let menu = JeuStatut { etat: JeuEtat::Menus, file: String::new(), party_taille: 1, ..s.clone() };
        // Sa party est ouverte et il est seul : il cherche du monde.
        assert_eq!(menu.ligne(), "Valorant · au menu · cherche des joueurs");
        let file = JeuStatut { etat: JeuEtat::Menus, ..s.clone() };
        assert_eq!(file.ligne(), "Valorant · en file compétitive · party 3/5");
        let choix = JeuStatut { etat: JeuEtat::PreGame, party_taille: 1, ..s.clone() };
        assert_eq!(choix.ligne(), "compétitive · sélection des agents · Ascent");

        let sale = JeuStatut {
            file: "x".repeat(200),
            carte: "Asc\u{7}ent".into(),
            score_allie: 250,
            rang: 99,
            ..s.clone()
        };
        let propre = sale.nettoyer();
        // Tronqué à la borne, plus le signe qui dit qu'il l'a été.
        assert!(propre.file.chars().count() <= MAX_JEU_TEXTE + 1 && propre.file.ends_with('…'));
        assert_eq!(propre.carte, "Ascent");
        assert_eq!((propre.score_allie, propre.rang), (99, 27));

        let ancien = r#"{"user_id":1,"username":"k","speaking":false}"#;
        let m: Member = serde_json::from_str(ancien).unwrap();
        assert!(m.jeu.is_none() && m.riot_id.is_none() && m.rang_valorant.is_none());
    }

    /// Les files de la 13.06 ont leur nom, console comprise ; une file
    /// inconnue garde son identifiant — c'est au client de la nommer.
    #[test]
    fn les_nouvelles_files_ont_leur_nom() {
        let en_jeu = |file: &str| JeuStatut {
            etat: JeuEtat::EnJeu,
            file: file.into(),
            carte: "Gauntlet".into(),
            ..JeuStatut::default()
        };
        assert_eq!(en_jeu("abilitydraftarena").ligne(), "gauntlet · Gauntlet · 0-0");
        assert_eq!(en_jeu("console_abilitydraftarena").libelle_file(), "gauntlet (console)");
        assert_eq!(en_jeu("dodgeball").libelle_file(), "K.-O.");
        assert_eq!(en_jeu("modefutur").libelle_file(), "modefutur");
        assert_eq!(nom_de_file("modefutur"), None);
        assert_eq!(nom_de_file(""), None);
        let perso = JeuStatut { custom: true, ..en_jeu("") };
        assert_eq!(perso.libelle_file(), "personnalisée");
    }

    /// Seul un vrai uuid passe : il finit dans une adresse d'image.
    #[test]
    fn un_uuid_valorant_se_verifie() {
        assert_eq!(
            uuid_valorant(" 9FB348BC-41A0-91AD-8A3E-818035C4E561 ").as_deref(),
            Some("9fb348bc-41a0-91ad-8a3e-818035c4e561")
        );
        for faux in ["", "9fb348bc", "../../etc/passwd", "9fb348bc-41a0-91ad-8a3e-818035c4e56z", "9fb348bc-41a0-91ad-8a3e-818035c4e561-00"] {
            assert_eq!(uuid_valorant(faux), None, "{faux}");
        }
    }

    /// Les médailles se nettoient comme tout ce qui vient d'un client :
    /// l'inconnue et le doublon tombent, les nombres fous se bornent, un id
    /// qui n'est pas un uuid se vide, vingt matchs au plus, du plus récent
    /// au plus ancien, un match sans médaille disparaît.
    #[test]
    fn les_medailles_se_nettoient() {
        let gagnee = |medaille, valeur| MedailleGagnee { medaille, valeur, record: false };
        let sale = Medailles {
            maj: 1,
            acte: "ACTE\u{7} V".into(),
            cet_acte: vec![
                CompteMedaille { medaille: Medaille::Aces, fois: 1, meilleur: f32::NAN },
                CompteMedaille { medaille: Medaille::Mvp, fois: 9_999_999, meilleur: f32::INFINITY },
                CompteMedaille { medaille: Medaille::Mvp, fois: 1, meilleur: 1.0 },
                CompteMedaille { medaille: Medaille::Inconnue, fois: 3, meilleur: 1.0 },
            ],
            carriere: Vec::new(),
            matchs: (0..30u64)
                .map(|i| MedaillesDuMatch {
                    id: if i == 29 { "../../x".into() } else { format!("{i:08}-0000-0000-0000-000000000000") },
                    debut: i,
                    medailles: if i == 28 { Vec::new() } else { vec![gagnee(Medaille::Kills, -5.0), gagnee(Medaille::Kills, 3.0)] },
                })
                .collect(),
        };
        let propre = sale.nettoyer();
        assert_eq!(propre.acte, "ACTE V");
        assert_eq!(propre.cet_acte.iter().map(|c| c.medaille).collect::<Vec<_>>(), [Medaille::Mvp, Medaille::Aces]);
        assert_eq!((propre.cet_acte[0].fois, propre.cet_acte[0].meilleur), (100_000, 0.0));
        assert_eq!(propre.cet_acte[1].meilleur, 0.0);
        assert_eq!(propre.matchs.len(), MEDAILLES_MATCHS_MAX);
        assert_eq!(propre.matchs[0].id, "", "l'id douteux est vidé");
        assert_eq!(propre.matchs[0].debut, 29, "du plus récent au plus ancien");
        assert!(propre.matchs.iter().all(|m| m.debut != 28), "un match sans médaille disparaît");
        assert_eq!(propre.matchs[1].medailles, vec![gagnee(Medaille::Kills, 0.0)], "une seule fois, bornée à zéro");
        assert_eq!(propre.du_match("00000027-0000-0000-0000-000000000000").map(|m| m.debut), Some(27));
        assert!(propre.du_match("").is_none());
    }

    /// Une médaille qu'on ne connaît pas encore se lit sans erreur ; les
    /// valeurs se disent avec leur unité, arrondies.
    #[test]
    fn une_medaille_se_lit_et_se_dit() {
        let inconnue: MedailleGagnee = serde_json::from_str(r#"{"medaille":"danse_de_la_victoire","valeur":1}"#).unwrap();
        assert_eq!(inconnue.medaille, Medaille::Inconnue);
        assert_eq!(Medaille::Mvp.valeur(482.81036), "483 / 500");
        assert_eq!(Medaille::Degats.valeur(254.1875), "254 ADR");
        assert_eq!(Medaille::Kills.valeur(24.000_001), "24 kills");
        assert_eq!(Medaille::Clutchs.valeur(1.0), "1 clutch");
        assert_eq!(Medaille::Tetes.valeur(0.35), "35 %");
        assert_eq!(Medaille::Tetes.valeur(42.0), "42 %");
        assert_eq!(Medaille::Aces.valeur(f32::NAN), "0 ace");
        assert_eq!(Medaille::Mvp.ordre(), 0);
        assert!(Medaille::Inconnue.ordre() > Medaille::Poses.ordre());
        // Un serveur d'avant n'annonce pas les médailles, ni le choix.
        let welcome = r#"{"type":"welcome","user_id":1,"voice_token":2,"udp_port":0,"voice_key":"00","channels":[]}"#;
        let ServerMsg::Welcome { medailles, choix_medailles, .. } = serde_json::from_str(welcome).unwrap() else { panic!() };
        assert!(!medailles && !choix_medailles);
        let choix = serde_json::to_string(&ClientMsg::ChoixMedailles { oui: false }).unwrap();
        assert_eq!(choix, r#"{"type":"choix_medailles","oui":false}"#);
        assert!(matches!(serde_json::from_str(&choix), Ok(ClientMsg::ChoixMedailles { oui: false })));
    }

    /// Les deux noms d'une médaille — l'uuid de Riot, le type de
    /// HenrikDev — mènent au même endroit, chacun une seule fois.
    #[test]
    fn les_uuid_et_les_types_de_henrikdev_concordent() {
        let types = [
            "mvp", "distinction", "top_frag", "damage_per_round", "headshot_percentage", "kills",
            "assists", "plants", "first_blood", "aces", "clutches", "trades",
        ];
        let par_type: Vec<Medaille> = types.iter().map(|t| Medaille::depuis_henrik(t).expect(t)).collect();
        let par_uuid: Vec<Medaille> = Medaille::UUIDS.iter().map(|(_, m)| *m).collect();
        let mut a = par_type.clone();
        let mut b = par_uuid.clone();
        a.sort();
        a.dedup();
        b.sort();
        b.dedup();
        assert_eq!((a.len(), b.len()), (12, 12), "douze médailles, sans doublon");
        assert_eq!(a, b);
        for (uuid, m) in Medaille::UUIDS {
            assert_eq!(Medaille::depuis_uuid(&uuid.to_uppercase()), Some(m));
        }
        assert_eq!(Medaille::depuis_henrik("danse"), None);
        assert_eq!(Medaille::depuis_uuid(""), None);
    }

    /// Le résumé pour la page du groupe garde les sommes, et les médailles
    /// des seuls matchs qui partent.
    #[test]
    fn le_resume_garde_les_medailles_des_matchs_qui_partent() {
        let mut fiche = FicheValorant::default();
        for (id, date) in [("a", 3), ("b", 2), ("c", 1)] {
            fiche.matchs.push(MatchResume { id: id.into(), date, ..MatchResume::default() });
        }
        let une = |id: &str| MedaillesDuMatch {
            id: id.into(),
            debut: 0,
            medailles: vec![MedailleGagnee { medaille: Medaille::Mvp, valeur: 400.0, record: false }],
        };
        fiche.medailles = Some(Medailles {
            cet_acte: vec![CompteMedaille { medaille: Medaille::Mvp, fois: 3, meilleur: 400.0 }],
            matchs: vec![une("a"), une("c"), une("zz")],
            ..Medailles::default()
        });
        let resume = fiche.resume(2, 0);
        let md = resume.medailles.expect("les médailles partent");
        assert_eq!(md.cet_acte.len(), 1);
        assert_eq!(md.matchs.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["a"]);
    }

    /// Une fiche d'avant 0.1.49 se relit sans carte ni titre, et une fiche
    /// qui n'en a pas ne les écrit pas.
    #[test]
    fn la_carte_de_joueur_est_facultative() {
        let ancienne: FicheValorant =
            serde_json::from_str(r#"{"riot_id":"a#b","region":"eu","plateforme":"pc"}"#).unwrap();
        assert!(ancienne.carte_joueur.is_empty() && ancienne.titre_joueur.is_empty());
        assert!(!serde_json::to_string(&ancienne).unwrap().contains("carte_joueur"));
        let avec = FicheValorant { carte_joueur: "c".into(), titre_joueur: "t".into(), ..ancienne };
        let resume = avec.resume(0, 0);
        assert_eq!((resume.carte_joueur.as_str(), resume.titre_joueur.as_str()), ("c", "t"));
    }

    /// Le bot n'accepte que YouTube et SoundCloud, en HTTPS, sans espace.
    #[test]
    fn un_autre_jeu_se_dit_en_une_ligne() {
        let j = JeuStatut::autre_jeu("Rocket League");
        assert_eq!(j.ligne(), "joue à Rocket League");
        assert!(!j.est_valorant());
        assert_eq!(j.etat, JeuEtat::EnJeu);
        // Un client d'avant ne connaît pas le nom : il ne l'envoie pas, et
        // ce qu'il lit reste VALORANT.
        let relu: JeuStatut =
            serde_json::from_str("{\"etat\":\"en_jeu\",\"file\":\"competitive\"}").unwrap();
        assert!(relu.est_valorant());
        assert!(!serde_json::to_string(&relu).unwrap().contains("nom"));
        assert!(serde_json::to_string(&j).unwrap().contains("\"nom\":\"Rocket League\""));
        // Le nom est assaini et borné comme le reste : il vient d'un client.
        let sale = JeuStatut { nom: "Jeu\u{0}".repeat(40), ..JeuStatut::default() }.nettoyer();
        assert!(!sale.nom.contains('\u{0}'));
        assert!(sale.nom.chars().count() <= MAX_JEU_TEXTE + 1);
    }

    /// Une question à Claude d'un ki-chat d'avant la 0.2.0 n'a pas de
    /// `mise_en_forme` : elle se lit, avec la mise en forme simple. Celle
    /// d'un ki-chat 0.2.0 garde son niveau.
    #[test]
    fn une_question_a_claude_d_un_client_d_avant_se_lit() {
        let neuve = ClientMsg::ClaudeDemander { texte: "salut".into(), mise_en_forme: MISE_EN_FORME };
        let json = serde_json::to_string(&neuve).unwrap();
        assert!(json.contains("\"mise_en_forme\":1"), "{json}");
        assert!(matches!(
            serde_json::from_str::<ClientMsg>(&json).unwrap(),
            ClientMsg::ClaudeDemander { mise_en_forme: MISE_EN_FORME, .. }
        ));
        let d_avant = json.replace(",\"mise_en_forme\":1", "");
        assert!(!d_avant.contains("mise_en_forme"), "{d_avant}");
        match serde_json::from_str::<ClientMsg>(&d_avant).unwrap() {
            ClientMsg::ClaudeDemander { texte, mise_en_forme } => assert_eq!((texte.as_str(), mise_en_forme), ("salut", 0)),
            autre => panic!("{autre:?}"),
        }
    }

    /// La qualité de la voix au tableau : le mode se lit dans l'octet TOC,
    /// un mode inconnu (serveur plus récent) ne casse pas la lecture, et un
    /// serveur d'avant n'en dit rien.
    #[test]
    fn la_qualite_de_la_voix_se_lit_au_tableau() {
        // Configs 1, 9, 13, 15, 21, 31 : SILK étroite et large, hybride
        // super-large et pleine, CELT large et pleine.
        assert_eq!(ModeOpus::depuis_toc(1 << 3), (ModeOpus::Silk, 4));
        assert_eq!(ModeOpus::depuis_toc(9 << 3), (ModeOpus::Silk, 8));
        assert_eq!(ModeOpus::depuis_toc(13 << 3), (ModeOpus::Hybride, 12));
        assert_eq!(ModeOpus::depuis_toc((15 << 3) | 0b100), (ModeOpus::Hybride, 20), "le bit stéréo et le code ne comptent pas");
        assert_eq!(ModeOpus::depuis_toc(21 << 3), (ModeOpus::Celt, 8));
        assert_eq!(ModeOpus::depuis_toc(31 << 3), (ModeOpus::Celt, 20));
        let m = TableauMembre {
            pseudo: "drion".into(),
            voix: Some(QualiteVoix { kbps: 128, mode: ModeOpus::Celt, bande_khz: 20 }),
            ..Default::default()
        };
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.contains(r#""mode":"celt""#), "{json}");
        assert_eq!(serde_json::from_str::<TableauMembre>(&json).unwrap(), m);
        assert_eq!(m.voix.unwrap().libelle(), "128 kbit/s · pleine fidélité (CELT) · 20 kHz");
        let futur: QualiteVoix = serde_json::from_str(r#"{"kbps":64,"mode":"opus2","bande_khz":20}"#).unwrap();
        assert_eq!((futur.kbps, futur.mode), (64, ModeOpus::Inconnu));
        let avant: TableauMembre = serde_json::from_str(r#"{"pseudo":"kevin"}"#).unwrap();
        assert_eq!(avant.voix, None);
        assert!(!serde_json::to_string(&avant).unwrap().contains("voix"), "absente : pas écrite");
    }

    #[test]
    fn le_tableau_de_bord_fait_l_aller_retour_et_se_lit_vide() {
        let t = TableauAdmin {
            version: "0.1.39".into(),
            depuis_s: 3600,
            en_ligne: vec![TableauMembre { pseudo: "kevin".into(), diffuse: true, ..Default::default() }],
            fichiers: TableauStock { nombre: 3, octets: 10, plafond_octets: 100, ttl_jours: 30 },
            disque_libre_octets: Some(1 << 30),
            ..Default::default()
        };
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(serde_json::from_str::<TableauAdmin>(&json).unwrap(), t);
        // Un serveur qui ne dit rien : tout à zéro, rien ne casse.
        let vide: TableauAdmin = serde_json::from_str("{}").unwrap();
        assert_eq!(vide, TableauAdmin::default());
        assert!(!json.contains("memoire_octets"), "absent : pas écrit");
        // La fabrique (0.1.43) : lue si elle est là, à zéro sinon.
        assert_eq!(vide.fabrique, TableauFabrique::default());
        let t = TableauAdmin {
            fabrique: TableauFabrique { en_file: 2, en_cours: Some("export de abcd".into()), depuis_s: 41 },
            ..Default::default()
        };
        let json = serde_json::to_string(&t).unwrap();
        assert!(json.contains("\"fabrique\""));
        assert_eq!(serde_json::from_str::<TableauAdmin>(&json).unwrap(), t);
    }

    #[test]
    fn les_adresses_du_bot_sont_filtrees() {
        assert!(url_musique_valide("https://www.youtube.com/watch?v=abc"));
        assert!(url_musique_valide("https://youtu.be/abc"));
        assert!(url_musique_valide("https://soundcloud.com/artiste/titre"));
        assert!(!url_musique_valide("http://www.youtube.com/watch?v=abc"));
        assert!(!url_musique_valide("https://evil.com/?youtube.com"));
        assert!(!url_musique_valide("https://youtube.com.evil.com/x"));
        assert!(!url_musique_valide("https://www.youtube.com/watch?v=abc --exec rm"));
        let cmd: ClientMsg = serde_json::from_str(r#"{"type":"musique","commande":{"op":"ajouter","url":"https://youtu.be/x"}}"#).unwrap();
        assert!(matches!(cmd, ClientMsg::Musique { commande: CommandeMusique::Ajouter { maintenant: false, .. } }));
        let cmd: ClientMsg = serde_json::from_str(r#"{"type":"musique","commande":{"op":"suivant"}}"#).unwrap();
        assert!(matches!(cmd, ClientMsg::Musique { commande: CommandeMusique::Suivant }));
    }

    /// Une party ouverte et pas pleine, au menu, cherche des joueurs — en
    /// partie, non.
    #[test]
    fn la_party_ouverte_cherche_des_joueurs() {
        let mut j = JeuStatut {
            etat: JeuEtat::Menus,
            party_ouverte: true,
            party_taille: 3,
            party_max: 5,
            ..Default::default()
        };
        assert_eq!(j.ligne(), "Valorant · au menu · party 3/5 · cherche des joueurs");
        j.party_taille = 5;
        assert_eq!(j.ligne(), "Valorant · au menu · party 5/5");
        j.party_taille = 3;
        j.etat = JeuEtat::EnJeu;
        j.file = "competitive".into();
        j.carte = "Ascent".into();
        assert!(!j.ligne().contains("cherche"));
    }

    /// Les rangs ont leur nom français, et le Riot ID se découpe en
    /// pseudo et tag — ou se refuse.
    #[test]
    fn les_rangs_et_les_riot_id_se_lisent() {
        assert_eq!(nom_de_rang(0), "Non classé");
        assert_eq!(nom_de_rang(3), "Fer 1");
        assert_eq!(nom_de_rang(14), "Or 3");
        assert_eq!(nom_de_rang(24), "Immortel 1");
        assert_eq!(nom_de_rang(27), "Radiant");
        assert_eq!(parser_riot_id(" Redik#6162 "), Some(("Redik".into(), "6162".into())));
        assert_eq!(parser_riot_id("Jean Michel#eu w"), None);
        assert_eq!(parser_riot_id("Jean Michel#euw"), Some(("Jean Michel".into(), "EUW".into())));
        assert!(parser_riot_id("sansTag").is_none());
        assert!(parser_riot_id("ab#123").is_none());
        let f = FicheValorant { riot_id: "Redik#6162".into(), ..Default::default() };
        let relu: FicheValorant = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
        assert_eq!(relu, f);
        // Un acte et un bilan de membre font l'aller-retour aussi.
        let acte = StatsSaison { saison: "e9a2".into(), victoires: 14, parties: 25, tier_fin: 16, rr_fin: 57 };
        let relu: StatsSaison = serde_json::from_str(&serde_json::to_string(&acte).unwrap()).unwrap();
        assert_eq!(relu, acte);
        let bilan = BilanMembre {
            sept_jours: Bilan { matchs: 3, victoires: 2, defaites: 1, rr: 41, ..Default::default() },
            trente_jours: Bilan { matchs: 12, victoires: 7, defaites: 5, ..Default::default() },
            serie: -2,
            forme: vec![-1, -1, 1, 0],
            agents: vec![("Jett".into(), 8, 5), ("Reyna".into(), 4, 2)],
            cartes: vec![("Ascent".into(), 6, 4)],
            duos: vec![(7, 5, 4)],
        };
        let relu: BilanMembre = serde_json::from_str(&serde_json::to_string(&bilan).unwrap()).unwrap();
        assert_eq!(relu, bilan);
    }

    /// Un match classé, gagné, de treize manches à neuf, sans détail :
    /// le socle des tests d'agrégats.
    fn match_de_test(id: &str, date: u64, mode: &str, gagne: Option<bool>) -> MatchResume {
        MatchResume {
            id: id.into(),
            date,
            carte: "Ascent".into(),
            mode: mode.into(),
            agent: "Jett".into(),
            kills: 20,
            deaths: 10,
            assists: 4,
            score: 5_500,
            tete_pct: 25,
            manches: if gagne == Some(false) { (9, 13) } else { (13, 9) },
            gagne,
            tier: 15,
            duree_s: 2_400,
            tetes: 25,
            tirs: 100,
            ..Default::default()
        }
    }

    /// Une fiche écrite par un serveur 0.1.39 — pas un champ de plus que
    /// ce qu'il connaissait — se relit avec les défauts ; une fiche où
    /// tout est rempli fait l'aller-retour à l'identique ; et rien de neuf
    /// n'alourdit un match ou une fiche de membre qui n'en a pas.
    #[test]
    fn une_fiche_d_avant_se_relit_et_une_fiche_enrichie_fait_l_aller_retour() {
        let ancienne = r#"{"riot_id":"Redik#6162","region":"eu","plateforme":"pc","niveau":212,
            "rang":{"tier":15,"rr":40,"delta":18,"elo":1240,"saison":""},
            "historique_rr":[{"match_id":"m1","date":1700000000000,"tier":15,"rr":40,"delta":18,"carte":"Ascent"}],
            "matchs":[{"id":"m1","date":1700000000000,"carte":"Ascent","mode":"Compétitif","agent":"Jett",
                "kills":20,"deaths":10,"assists":3,"score":4000,"tete_pct":20,"manches":[13,9],"gagne":true,
                "tier":15,"duree_s":2400}],
            "maj":1700000001000}"#;
        let f: FicheValorant = serde_json::from_str(ancienne).unwrap();
        assert_eq!(f.riot_id, "Redik#6162");
        assert_eq!(f.matchs.len(), 1);
        assert_eq!(f.historique_rr.len(), 1);
        assert!(f.matchs[0].manches_detail.is_none());
        assert!(f.matchs[0].avec.is_empty() && f.matchs[0].contre.is_empty());
        assert_eq!(f.matchs[0].party, 0);
        assert_eq!(f.matchs[0].degats, 0);
        assert!(f.matchs[0].saison.is_empty());
        assert!(f.saisons.is_empty());
        assert_eq!(f.rang.boucliers, 0);
        assert_eq!(f.rang.placements_restants, 0);
        assert_eq!(f.rang.classement, 0);
        assert!(!f.historique_rr[0].protege);
        assert!(f.historique_rr[0].saison.is_empty());
        // Et elle vaut ce qu'elle valait : un match gagné, 18 RR.
        assert_eq!(f.bilan(0, u64::MAX, true).victoires, 1);
        assert_eq!(f.bilan(0, u64::MAX, true).rr, 18);

        let detail = DetailManches {
            manches: 22,
            kast: 17,
            premiers_sangs: 3,
            premieres_morts: 2,
            triples: 2,
            quadruples: 1,
            aces: 0,
            clutchs_tentes: 2,
            clutchs: 1,
            meilleur_clutch: 2,
            poses: 3,
            desamorcages: 1,
            deroule: "VVDVVDDVVVVDVDDVVDVVVD".into(),
        };
        let pleine = FicheValorant {
            riot_id: "Redik#6162".into(),
            region: "eu".into(),
            plateforme: "pc".into(),
            niveau: 212,
            rang: RangValorant {
                tier: 16,
                rr: 57,
                delta: 18,
                elo: 1357,
                saison: "e9a2".into(),
                placements_restants: 0,
                boucliers: 2,
                classement: 0,
            },
            pic: Some(RangValorant { tier: 18, rr: 12, saison: "e9a1".into(), ..Default::default() }),
            historique_rr: vec![PointRR {
                match_id: "m1".into(),
                date: 1_700_000_000_000,
                tier: 16,
                rr: 57,
                delta: 18,
                carte: "Ascent".into(),
                saison: "e9a2".into(),
                protege: true,
                bonus: 3,
                placement: true,
            }],
            matchs: vec![MatchResume {
                saison: "e9a2".into(),
                degats: 4_212,
                degats_recus: 3_980,
                party: 3,
                avec: vec![2, 3],
                contre: vec![4],
                manches_detail: Some(detail),
                perf: 312,
                mvp: MVP_D_EQUIPE,
                ..match_de_test("m1", 1_700_000_000_000, "Compétitif", Some(true))
            }],
            maj: 1_700_000_001_000,
            saisons: vec![StatsSaison {
                saison: "e9a2".into(),
                victoires: 14,
                parties: 25,
                tier_fin: 16,
                rr_fin: 57,
            }],
            carte_joueur: "9fb348bc-41a0-91ad-8a3e-818035c4e561".into(),
            titre_joueur: "48d870a2-4493-ebf8-7d6f-979be914dc43".into(),
            medailles: Some(Medailles {
                maj: 1_700_000_002_000,
                acte: "V26 · ACTE V".into(),
                cet_acte: vec![CompteMedaille { medaille: Medaille::Mvp, fois: 2, meilleur: 482.81036 }],
                carriere: vec![CompteMedaille { medaille: Medaille::Clutchs, fois: 3, meilleur: 1.0 }],
                matchs: vec![MedaillesDuMatch {
                    id: "m1".into(),
                    debut: 1_700_000_000_000,
                    medailles: vec![MedailleGagnee { medaille: Medaille::Degats, valeur: 185.22728, record: true }],
                }],
            }),
            maitrise: Some(MaitriseAgents {
                maj: 1_700_000_003_000,
                agents: vec![MaitriseAgent {
                    agent: "Jett".into(),
                    pistes: vec![PisteMaitrise { nom: "Duelliste".into(), niveau: 7 }, PisteMaitrise { nom: String::new(), niveau: 2 }],
                }],
            }),
            premier: Some(PremierLu {
                maj: 1_700_000_004_000,
                equipe: Some(EquipePremier {
                    nom: "Les Kikis".into(),
                    tag: "KIKI".into(),
                    effectif: 6,
                    du_groupe: vec![1, 4],
                    saison: Some(SaisonPremier {
                        nom: "V26".into(),
                        victoires: 5,
                        defaites: 2,
                        points: 375,
                        division: 12,
                        conference: "EU_CENTRAL_EAST".into(),
                        provisoire: false,
                        promotion: true,
                        prestige: false,
                    }),
                }),
            }),
        };
        let json = serde_json::to_string(&pleine).unwrap();
        let relu: FicheValorant = serde_json::from_str(&json).unwrap();
        assert_eq!(relu, pleine);
        assert_eq!(pleine.maitrise.as_ref().unwrap().agents[0].niveau(), 7);
        // Le résumé de la page du groupe ne les porte pas.
        let resume = pleine.resume(5, 5);
        assert!(resume.maitrise.is_none() && resume.premier.is_none());
        // Une fiche d'avant 0.2.2 se relit sans elles, et une fiche qui n'en
        // a pas ne les écrit pas.
        let sans = serde_json::to_string(&FicheValorant::default()).unwrap();
        assert!(!sans.contains("maitrise") && !sans.contains("premier"), "{sans}");

        let nu = serde_json::to_string(&MatchResume::default()).unwrap();
        for champ in ["manches_detail", "avec", "contre", "saison", "perf", "mvp"] {
            assert!(!nu.contains(champ), "un match sans {champ} ne l'écrit pas : {nu}");
        }
        let point = serde_json::to_string(&PointRR::default()).unwrap();
        for champ in ["bonus", "placement"] {
            assert!(!point.contains(champ), "un point sans {champ} ne l'écrit pas : {point}");
        }
        let membre = serde_json::to_string(&FicheMembre::default()).unwrap();
        assert!(!membre.contains("bilan"), "une fiche de membre sans bilan ne l'écrit pas : {membre}");
        let stats = serde_json::to_string(&ServerMsg::StatsValorant {
            fiches: vec![],
            esports: vec![],
            activite: vec![],
        })
        .unwrap();
        assert!(!stats.contains("activite"), "pas d'activité, pas de champ : {stats}");
    }

    /// Le bilan ne prend que la fenêtre et le mode demandés ; les nuls ne
    /// sont ni victoire ni défaite ; un combat à mort n'entre jamais ; et
    /// sans dégâts connus, l'ADR est « — », pas 0.
    #[test]
    fn le_bilan_ne_compte_que_la_fenetre_et_le_mode() {
        let jour = 86_400_000u64;
        let maintenant = 1_800_000_000_000u64;
        let (depuis, jusqu_a) = (maintenant - 7 * jour, maintenant);
        let f = FicheValorant {
            matchs: vec![
                match_de_test("classe", maintenant - jour, "Compétitif", Some(true)),
                match_de_test("nul", maintenant - 2 * jour, "Non classé", None),
                match_de_test("dm", maintenant - 3 * jour, "Combat à mort", Some(true)),
                match_de_test("vieux", maintenant - 8 * jour, "Compétitif", Some(false)),
            ],
            historique_rr: vec![
                PointRR { match_id: "classe".into(), date: maintenant - jour, delta: 18, ..Default::default() },
                PointRR { match_id: "vieux".into(), date: maintenant - 8 * jour, delta: -12, ..Default::default() },
            ],
            ..Default::default()
        };
        let classe = f.bilan(depuis, jusqu_a, true);
        assert_eq!((classe.matchs, classe.victoires, classe.defaites), (1, 1, 0));
        assert_eq!(classe.rr, 18, "seul le point de la fenêtre compte");
        assert_eq!(classe.manches, 22);
        assert_eq!(classe.kills, 20);
        assert_eq!(classe.kd(), Some(2.0));
        assert_eq!(classe.acs(), Some(250.0));
        assert_eq!(classe.tete_pct(), Some(25.0));
        assert_eq!(classe.victoires_pct(), Some(100.0));
        assert_eq!(classe.adr(), None, "pas de dégâts connus : pas d'ADR");
        assert_eq!(classe.kast_pct(), None, "pas de détail : pas de KAST");
        assert_eq!(classe.fk_par_match(), None);
        assert_eq!(classe.duree_s, 2_400);

        let tous = f.bilan(depuis, jusqu_a, false);
        assert_eq!(tous.matchs, 2, "le nul entre, le combat à mort jamais");
        assert_eq!((tous.victoires, tous.defaites), (1, 0));
        assert_eq!(tous.victoires_pct(), Some(100.0), "un nul ne pèse pas sur le taux");
        assert_eq!(tous.rr, 18);

        // Toute la fiche : le vieux match aussi, et son -12.
        let tout = f.bilan(0, u64::MAX, true);
        assert_eq!((tout.matchs, tout.victoires, tout.defaites), (2, 1, 1));
        assert_eq!(tout.rr, 6);
        assert_eq!(tout.victoires_pct(), Some(50.0));
        assert!(tout.assez(2) && !tout.assez(3));

        // Un match avec dégâts et détail nourrit l'ADR et le KAST, sur ses
        // seules manches.
        let mut b = tout.clone();
        b.ajouter(&MatchResume {
            degats: 3_300,
            manches_detail: Some(DetailManches {
                manches: 22,
                kast: 11,
                premiers_sangs: 4,
                meilleur_clutch: 3,
                ..Default::default()
            }),
            ..match_de_test("riche", maintenant, "Compétitif", Some(true))
        });
        assert_eq!(b.matchs, 3);
        assert_eq!((b.matchs_degats, b.manches_degats), (1, 22));
        assert_eq!(b.adr(), Some(150.0));
        assert_eq!(b.kast_pct(), Some(50.0));
        assert_eq!(b.fk_par_match(), Some(4.0));
        assert_eq!(b.meilleur_clutch, 3);
        // `matchs_dans` rend la fenêtre entière, combat à mort compris :
        // c'est la table, pas la moyenne.
        let ids: Vec<&str> = f.matchs_dans(depuis, jusqu_a, false).map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["classe", "nul", "dm"]);
        assert!(!FicheValorant::a_des_manches(&f.matchs[2]));
        assert!(!FicheValorant::a_des_manches(&MatchResume::default()), "sans manche du tout non plus");
    }

    /// Un bilan vide n'a pas de taux : toutes les méthodes rendent `None`,
    /// et aucune ne divise par zéro — même avec des kills sans mort.
    #[test]
    fn les_taux_ne_divisent_jamais_par_zero() {
        let vide = Bilan::default();
        assert_eq!(vide.kd(), None);
        assert_eq!(vide.kda(), None);
        assert_eq!(vide.acs(), None);
        assert_eq!(vide.adr(), None);
        assert_eq!(vide.kast_pct(), None);
        assert_eq!(vide.tete_pct(), None);
        assert_eq!(vide.victoires_pct(), None);
        assert_eq!(vide.fk_par_match(), None);
        assert!(!vide.assez(1) && vide.assez(0));
        // Un match sans mort : le K/D se calcule sur une mort, pas sur zéro.
        let mut b = Bilan::default();
        b.ajouter(&MatchResume { kills: 10, deaths: 0, assists: 2, ..match_de_test("m", 1, "Compétitif", None) });
        assert_eq!(b.kd(), Some(10.0));
        assert_eq!(b.kda(), Some(12.0));
        // Des compteurs déjà au plafond n'explosent pas non plus.
        let mut plein = Bilan { matchs: u16::MAX, kills: u32::MAX, meilleur_clutch: 5, ..Default::default() };
        plein.ajouter(&match_de_test("m", 1, "Compétitif", Some(true)));
        assert_eq!((plein.matchs, plein.kills, plein.meilleur_clutch), (u16::MAX, u32::MAX, 5));
    }

    /// La forme se lit du plus récent au plus ancien, quel que soit
    /// l'ordre de la fiche ; la série compte les résultats d'affilée en
    /// sautant les nuls ; sans classé, rien.
    #[test]
    fn la_forme_et_la_serie_se_lisent_du_plus_recent() {
        // Rangés du plus ancien au plus récent : V, D, V, V — soit, du
        // plus récent, V V D V.
        let mut f = FicheValorant {
            matchs: vec![
                match_de_test("a", 1_000, "Compétitif", Some(true)),
                match_de_test("b", 2_000, "Compétitif", Some(false)),
                match_de_test("c", 3_000, "Compétitif", Some(true)),
                match_de_test("d", 4_000, "Compétitif", Some(true)),
                // Une partie rapide gagnée entre-temps ne compte pas.
                match_de_test("e", 3_500, "Partie rapide", Some(true)),
            ],
            ..Default::default()
        };
        assert_eq!(f.forme(10), [1, 1, -1, 1]);
        assert_eq!(f.forme(2), [1, 1]);
        assert_eq!(f.serie(), 2);
        // Un nul tout frais s'ignore : la série tient.
        f.matchs.push(match_de_test("nul", 5_000, "Compétitif", None));
        assert_eq!(f.forme(10), [0, 1, 1, -1, 1]);
        assert_eq!(f.serie(), 2);
        // Deux défaites par-dessus : la série s'inverse.
        f.matchs.push(match_de_test("f", 6_000, "Compétitif", Some(false)));
        f.matchs.push(match_de_test("g", 7_000, "Compétitif", Some(false)));
        assert_eq!(f.serie(), -2);
        // Sans aucun classé : rien à lire.
        let sans = FicheValorant {
            matchs: vec![match_de_test("x", 1, "Non classé", Some(true))],
            ..Default::default()
        };
        assert!(sans.forme(10).is_empty());
        assert_eq!(sans.serie(), 0);
        assert_eq!(FicheValorant::default().serie(), 0);
    }

    /// Le MMR caché se devine aux variations de RR : gagner nettement
    /// plus qu'on ne perd, c'est au-dessus du rang ; l'inverse, en
    /// dessous ; sinon au niveau. Sans trois victoires et trois défaites,
    /// sans rang ou en placements, rien ; un point protégé, un delta nul
    /// ou un acte précédent ne comptent pas ; au-delà de vingt, seuls les
    /// plus récents pèsent.
    /// L'estimation se refait sur les points d'un acte, sans les descentes
    /// protégées ni les deltas nuls ; le journal relu fait l'aller-retour,
    /// sans ses champs vides.
    #[test]
    fn le_mmr_d_un_acte_et_le_journal_relu() {
        let p = |delta, protege| PointRR { delta, protege, saison: "e9a1".into(), ..Default::default() };
        let points = [p(20, false), p(-10, false), p(22, false), p(-12, false), p(18, false), p(-60, true), p(0, false), p(-11, false)];
        let e = EstimationMmr::des_points(&points).unwrap();
        assert_eq!((e.victoires, e.defaites, e.position), (3, 3, PositionMmr::AuDessus));
        assert!(EstimationMmr::des_points(&points[..4]).is_none(), "deux victoires : pas assez");

        let msg = ServerMsg::MonJournal {
            jours: vec![JourDeJeu { jour: 20_380, file: "competitive".into(), compte: String::new(), parties: 2, secondes: 3_600 }],
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains(r#""type":"mon_journal""#) && !json.contains("compte"), "{json}");
        let ServerMsg::MonJournal { jours } = serde_json::from_str(&json).unwrap() else { panic!() };
        assert_eq!(jours[0].secondes, 3_600);
        let demande = serde_json::to_string(&ClientMsg::MonJournal { decalage_min: -240 }).unwrap();
        assert_eq!(demande, r#"{"type":"mon_journal","decalage_min":-240}"#);
        let ServerMsg::MonJournal { jours } = serde_json::from_str(r#"{"type":"mon_journal"}"#).unwrap() else { panic!() };
        assert!(jours.is_empty());
    }

    /// Les parties du groupe, page par page : ce qui voyage, l'ordre que
    /// le curseur suit, et ce qu'un serveur d'avant ne promet pas.
    #[test]
    fn les_parties_du_groupe_page_par_page() {
        let premiere = serde_json::to_string(&ClientMsg::MatchsValorant { depuis: 7, apres: None }).unwrap();
        assert_eq!(premiere, r#"{"type":"matchs_valorant","depuis":7}"#);
        let curseur = CurseurMatchs { date: 50, id: "b".into() };
        let suivante = serde_json::to_string(&ClientMsg::MatchsValorant { depuis: 7, apres: Some(curseur.clone()) }).unwrap();
        assert_eq!(suivante, r#"{"type":"matchs_valorant","depuis":7,"apres":{"date":50,"id":"b"}}"#);
        let ClientMsg::MatchsValorant { apres, .. } = serde_json::from_str(&suivante).unwrap() else { panic!() };
        assert_eq!(apres, Some(curseur.clone()));

        // Après le curseur : plus ancienne, ou du même début et d'un
        // identifiant plus grand. La partie du curseur elle-même, non.
        let partie = |date, id: &str| PartieSoiree { id: id.into(), date, ..Default::default() };
        assert!(curseur.avant(&partie(49, "a")));
        assert!(curseur.avant(&partie(50, "c")));
        assert!(!curseur.avant(&partie(50, "b")), "celle du curseur est déjà partie");
        assert!(!curseur.avant(&partie(50, "a")));
        assert!(!curseur.avant(&partie(51, "z")));
        assert_eq!(CurseurMatchs::de(&partie(50, "b")), curseur);

        let page = ServerMsg::MatchsDuGroupe { depuis: 7, apres: None, parties: vec![partie(50, "b")], suite: Some(curseur) };
        let json = serde_json::to_string(&page).unwrap();
        assert!(json.starts_with(r#"{"type":"matchs_du_groupe","depuis":7,"parties":["#), "{json}");
        let ServerMsg::MatchsDuGroupe { parties, suite, apres, .. } = serde_json::from_str(&json).unwrap() else { panic!() };
        assert_eq!((parties.len(), suite.map(|s| s.date), apres), (1, Some(50), None));
        let json = r#"{"type":"welcome","user_id":1,"voice_token":2,"udp_port":0,"voice_key":"ab","channels":[]}"#;
        let ServerMsg::Welcome { matchs_groupe, .. } = serde_json::from_str(json).unwrap() else { panic!() };
        assert!(!matchs_groupe, "un serveur d'avant ne les rend pas");
    }

    /// Le suivi des fiches : ce qui voyage, et ce qu'un serveur d'avant ne
    /// promet pas — sans cette promesse, rien ne lui part.
    #[test]
    fn le_suivi_des_fiches_valorant() {
        let demande = serde_json::to_string(&ClientMsg::SuivreValorant { oui: true }).unwrap();
        assert_eq!(demande, r#"{"type":"suivre_valorant","oui":true}"#);
        assert!(matches!(serde_json::from_str(&demande).unwrap(), ClientMsg::SuivreValorant { oui: true }));
        let avis = serde_json::to_string(&ServerMsg::ValorantChange).unwrap();
        assert_eq!(avis, r#"{"type":"valorant_change"}"#);
        assert!(matches!(serde_json::from_str(&avis).unwrap(), ServerMsg::ValorantChange));
        let json = r#"{"type":"welcome","user_id":1,"voice_token":2,"udp_port":0,"voice_key":"ab","channels":[]}"#;
        let ServerMsg::Welcome { suivi_valorant, .. } = serde_json::from_str(json).unwrap() else { panic!() };
        assert!(!suivi_valorant, "un serveur d'avant ne prévient pas");
    }

    #[test]
    fn le_mmr_cache_se_devine_aux_variations_de_rr() {
        // Le point `i` est d'autant plus ancien que `i` est grand.
        let point = |i: u64, delta: i32, saison: &str| PointRR {
            match_id: format!("m{i}"),
            date: 10_000 - i,
            delta,
            saison: saison.into(),
            ..Default::default()
        };
        let fiche = |deltas: &[i32]| FicheValorant {
            rang: RangValorant { tier: 16, rr: 57, ..Default::default() },
            historique_rr: deltas.iter().enumerate().map(|(i, d)| point(i as u64, *d, "e9a2")).collect(),
            ..Default::default()
        };
        // (1) Il gagne bien plus qu'il ne perd : le jeu le pousse.
        let e = fiche(&[22, -12, 24, -14, 21, -13]).mmr_estime().expect("assez de classés");
        assert_eq!(e.position, PositionMmr::AuDessus);
        assert!((e.gain_moyen - 22.333).abs() < 0.01, "gain {}", e.gain_moyen);
        assert!((e.perte_moyenne - 13.0).abs() < 0.01, "perte {}", e.perte_moyenne);
        assert_eq!((e.victoires, e.defaites, e.points), (3, 3, 6));
        // (2) L'inverse : le jeu le retient.
        let e = fiche(&[12, -21, 11, -22, 13, -20]).mmr_estime().unwrap();
        assert_eq!(e.position, PositionMmr::EnDessous);
        // (3) +18 / −17 : à l'équilibre.
        let e = fiche(&[18, -17, 18, -17, 18, -17]).mmr_estime().unwrap();
        assert_eq!(e.position, PositionMmr::AuNiveau);
        // (4) Deux victoires seulement : pas assez.
        assert_eq!(fiche(&[22, -12, -14, 24, -13]).mmr_estime(), None);
        // (5) Une descente protégée et un delta nul ne pèsent pas.
        let mut f = fiche(&[22, -12, 24, -14, 21, -13]);
        f.historique_rr.push(PointRR { protege: true, ..point(50, -60, "e9a2") });
        f.historique_rr.push(point(51, 0, "e9a2"));
        let e = f.mmr_estime().unwrap();
        assert!((e.perte_moyenne - 13.0).abs() < 0.01, "la descente protégée ne pèse pas");
        assert_eq!(e.points, 6);
        // (6) Un point de l'acte précédent est écarté quand le plus
        // récent a une saison — mais tout compte si elle est inconnue.
        let mut f = fiche(&[22, -12, 24, -14, 21, -13]);
        f.historique_rr.push(point(60, 80, "e9a1"));
        let e = f.mmr_estime().unwrap();
        assert!((e.gain_moyen - 22.333).abs() < 0.01, "l'acte d'avant ne compte pas");
        for p in &mut f.historique_rr {
            p.saison.clear();
        }
        let e = f.mmr_estime().unwrap();
        assert_eq!(e.victoires, 4, "sans acte connu, tout compte");
        // (7) Sans rang, ou en placements : rien à deviner.
        let mut f = fiche(&[22, -12, 24, -14, 21, -13]);
        f.rang.tier = 0;
        assert_eq!(f.mmr_estime(), None);
        f.rang.tier = 16;
        f.rang.placements_restants = 2;
        assert_eq!(f.mmr_estime(), None);
        // (8) Plus de vingt points : seuls les vingt plus récents comptent.
        let mut deltas: Vec<i32> = (0..20).map(|i| if i % 2 == 0 { 20 } else { -10 }).collect();
        deltas.extend(std::iter::repeat_n(-50, 10));
        let e = fiche(&deltas).mmr_estime().unwrap();
        assert_eq!((e.victoires, e.defaites, e.points), (10, 10, 20));
        assert!((e.gain_moyen - 20.0).abs() < 0.01);
        assert!((e.perte_moyenne - 10.0).abs() < 0.01, "les −50 anciens ne pèsent pas");
        assert_eq!(e.position, PositionMmr::AuDessus);
        // Une estimation se sérialise et se relit telle quelle.
        let relu: EstimationMmr = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(relu, e);
    }

    /// Agents, cartes et duos se ventilent sur la fenêtre, triés par
    /// parties ; les victoires ensemble sont celles des matchs où l'on
    /// était du même côté.
    #[test]
    fn les_agents_les_cartes_et_les_duos_se_ventilent() {
        let f = FicheValorant {
            matchs: vec![
                MatchResume { avec: vec![2, 3], ..match_de_test("a", 1_000, "Compétitif", Some(true)) },
                MatchResume {
                    agent: "Reyna".into(),
                    carte: "Bind".into(),
                    avec: vec![2],
                    ..match_de_test("b", 2_000, "Compétitif", Some(false))
                },
                // Le 2 en double : une seule partie ensemble quand même.
                MatchResume { avec: vec![2, 2], contre: vec![3], ..match_de_test("c", 3_000, "Compétitif", Some(true)) },
                // Hors fenêtre : ne pèse nulle part.
                MatchResume { agent: "Sage".into(), avec: vec![9], ..match_de_test("z", 9_000, "Compétitif", Some(true)) },
                // Un combat à mort ne ventile rien, même « avec » quelqu'un.
                MatchResume { avec: vec![5], ..match_de_test("dm", 2_500, "Combat à mort", Some(true)) },
            ],
            ..Default::default()
        };
        let agents = f.par_agent(0, 5_000, true);
        let noms: Vec<(&str, u16, u16)> =
            agents.iter().map(|(n, b)| (n.as_str(), b.matchs, b.victoires)).collect();
        assert_eq!(noms, [("Jett", 2, 2), ("Reyna", 1, 0)]);
        let cartes = f.par_carte(0, 5_000, true);
        let noms: Vec<(&str, u16, u16)> =
            cartes.iter().map(|(n, b)| (n.as_str(), b.matchs, b.victoires)).collect();
        assert_eq!(noms, [("Ascent", 2, 2), ("Bind", 1, 0)]);
        assert_eq!(cartes[1].1.victoires_pct(), Some(0.0));
        assert_eq!(f.duos(0, 5_000), [(2, 3, 2), (3, 1, 1)]);
        assert!(f.duos(6_000, 8_000).is_empty());
        // À égalité de parties, l'ordre est celui des noms : stable d'un
        // envoi à l'autre.
        let egaux = FicheValorant {
            matchs: vec![
                MatchResume { agent: "Sova".into(), ..match_de_test("a", 1, "Compétitif", Some(true)) },
                MatchResume { agent: "Brimstone".into(), ..match_de_test("b", 2, "Compétitif", Some(true)) },
            ],
            ..Default::default()
        };
        let noms: Vec<String> = egaux.par_agent(0, 10, true).into_iter().map(|(n, _)| n).collect();
        assert_eq!(noms, ["Brimstone", "Sova"]);
    }

    /// Le résumé garde les matchs et les points les plus récents, sans le
    /// détail des manches ni les actes — et tout le reste.
    #[test]
    fn le_resume_allege_la_fiche() {
        let detail = DetailManches { manches: 22, kast: 15, deroule: "VD".into(), ..Default::default() };
        let mut f = FicheValorant {
            riot_id: "Redik#6162".into(),
            niveau: 212,
            rang: RangValorant { tier: 16, rr: 57, boucliers: 1, ..Default::default() },
            pic: Some(RangValorant { tier: 18, ..Default::default() }),
            saisons: vec![StatsSaison { saison: "e9a2".into(), ..Default::default() }],
            ..Default::default()
        };
        // Du plus ancien au plus récent, pour vérifier qu'on trie.
        for i in 0..60u64 {
            f.matchs.push(MatchResume {
                manches_detail: Some(detail.clone()),
                avec: vec![2],
                ..match_de_test(&format!("m{i}"), 1_000 + i, "Compétitif", Some(true))
            });
        }
        for i in 0..100u64 {
            f.historique_rr.push(PointRR { match_id: format!("m{i}"), date: 1_000 + i, ..Default::default() });
        }
        let r = f.resume(5, 10);
        assert_eq!(r.matchs.len(), 5);
        assert_eq!(r.historique_rr.len(), 10);
        let ids: Vec<&str> = r.matchs.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["m59", "m58", "m57", "m56", "m55"]);
        let leger = DetailManches {
            manches: detail.manches,
            kast: detail.kast,
            premiers_sangs: detail.premiers_sangs,
            premieres_morts: detail.premieres_morts,
            ..Default::default()
        };
        assert!(r.matchs.iter().all(|m| m.manches_detail.as_ref() == Some(&leger)), "le KAST et les premiers sangs restent");
        assert!(r.matchs.iter().all(|m| m.avec == [2]), "les co-membres restent");
        assert_eq!(r.historique_rr[0].match_id, "m99");
        assert_eq!(r.historique_rr[9].match_id, "m90");
        assert!(r.saisons.is_empty());
        assert_eq!(r.riot_id, "Redik#6162");
        assert_eq!(r.rang, f.rang);
        assert_eq!(r.pic, f.pic);
        assert_eq!(r.niveau, 212);
        // Une fiche plus courte que la demande rend ce qu'elle a.
        let petite = FicheValorant { matchs: f.matchs[..2].to_vec(), ..Default::default() };
        assert_eq!(petite.resume(5, 10).matchs.len(), 2);
        assert!(FicheValorant::default().resume(5, 10).matchs.is_empty());
    }

    /// Supprimer les messages des autres est une autorité : jamais pour
    /// `@everyone`, et connue de la liste des permissions.
    #[test]
    fn supprimer_les_messages_est_une_autorite() {
        let refuse_a_tous = std::hint::black_box(perm::NOT_FOR_EVERYONE);
        assert!(refuse_a_tous & perm::DELETE_MESSAGES != 0);
        assert!(perm::ALL.iter().any(|(bit, _, _)| *bit == perm::DELETE_MESSAGES));
        assert!(perm::has(perm::ADMINISTRATOR, perm::DELETE_MESSAGES));
        assert!(!perm::has(perm::DEFAULT, perm::DELETE_MESSAGES));
    }

    #[test]
    fn voice_roundtrip() {
        let mut buf = [0u8; 32];
        write_voice_header(&mut buf, 42, 7_000_000_000);
        buf[VOICE_HEADER_LEN..VOICE_HEADER_LEN + 3].copy_from_slice(b"abc");
        let pkt = parse_voice_packet(&buf[..VOICE_HEADER_LEN + 3]).unwrap();
        assert_eq!(pkt.id, 42);
        assert_eq!(pkt.counter, 7_000_000_000);
        assert_eq!(pkt.payload, b"abc");
    }

    #[test]
    fn rejects_bad_magic() {
        let buf = [0u8; 32];
        assert!(parse_voice_packet(&buf).is_none());
    }

    /// Un serveur d'une version antérieure n'envoie pas encore son
    /// identité : le client doit quand même pouvoir lire son Welcome.
    #[test]
    fn welcome_without_server_info_still_parses() {
        let json = r#"{"type":"welcome","user_id":1,"voice_token":2,"udp_port":0,
                       "voice_key":"ab","is_admin":true,"channels":[]}"#;
        let msg: ServerMsg = serde_json::from_str(json).unwrap();
        let ServerMsg::Welcome { server, is_admin, portes, .. } = msg else {
            panic!("ce n'est pas un Welcome");
        };
        assert!(is_admin);
        assert_eq!(server, ServerInfo::default());
        assert!(!portes, "un serveur d'avant les portes ne les sert pas");
    }

    /// Ce protocole n'a pas de champ de version : la compatibilité repose
    /// entièrement sur `#[serde(default)]`. C'est donc *le* test à ne pas
    /// laisser tomber — un client resté sur une version antérieure doit
    /// continuer à se faire comprendre.
    #[test]
    fn messages_from_an_older_client_still_parse() {
        // `Kick` sans motif.
        let msg: ClientMsg = serde_json::from_str(r#"{"type":"kick","user_id":7}"#).unwrap();
        let ClientMsg::Kick { user_id, reason } = msg else { panic!("ce n'est pas un Kick") };
        assert_eq!(user_id, 7);
        assert!(reason.is_empty());

        // `AdminCreateInvite` était une variante sans champ : sa valeur par
        // défaut doit rester l'ancien comportement, un code à usage unique
        // et sans expiration — surtout pas un lien permanent par accident.
        let msg: ClientMsg = serde_json::from_str(r#"{"type":"admin_create_invite"}"#).unwrap();
        let ClientMsg::AdminCreateInvite { uses, label, ttl_secs } = msg else {
            panic!("ce n'est pas un AdminCreateInvite")
        };
        assert_eq!(uses, Some(1));
        assert!(label.is_empty());
        assert_eq!(ttl_secs, 0);
    }

    /// Le cas qui décide d'un déploiement échelonné : un client **resté en
    /// arrière** doit continuer à comprendre un serveur à jour. Tout le
    /// monde ne met pas à jour le même jour.
    ///
    /// Les formes d'avant sont reconstituées ici, puisque le code courant ne
    /// les porte plus : `Kicked` était une variante sans champ, et
    /// `InviteInfo.uses_left` un entier nu.
    #[test]
    fn an_older_client_still_understands_a_newer_server() {
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum OldServerMsg {
            Kicked,
            AdminInfo { invites: Vec<OldInviteInfo> },
        }
        #[derive(Deserialize)]
        struct OldInviteInfo {
            code: String,
            uses_left: u32,
        }

        // Le serveur envoie désormais un motif : l'ancienne variante sans
        // champ doit l'ignorer, pas échouer.
        let json = serde_json::to_string(&ServerMsg::Kicked { reason: "spam".into() }).unwrap();
        assert!(matches!(
            serde_json::from_str::<OldServerMsg>(&json).unwrap(),
            OldServerMsg::Kicked
        ));

        // Une invitation à usages limités reste lisible par l'ancien entier.
        let bounded = ServerMsg::AdminInfo {
            users: Vec::new(),
            invites: vec![InviteInfo {
                code: "ki-abc".into(),
                uses_left: Some(3),
                uses: 1,
                label: "tournoi".into(),
                created_by: "chef".into(),
                created_at: 42,
                expires_at: None,
                revoked: false,
            }],
        };
        let json = serde_json::to_string(&bounded).unwrap();
        let OldServerMsg::AdminInfo { invites } = serde_json::from_str(&json).unwrap() else {
            panic!("ce n'est pas un AdminInfo")
        };
        assert_eq!(invites[0].code, "ki-abc");
        assert_eq!(invites[0].uses_left, 3);

        // En revanche, un lien **permanent** sérialise `uses_left: null`, que
        // l'ancien `u32` ne sait pas lire : son panneau d'administration
        // n'affichera pas la liste. Limite connue et bornée — le reste de la
        // session, chat et vocal compris, n'en dépend pas.
        let permanent = ServerMsg::AdminInfo {
            users: Vec::new(),
            invites: vec![InviteInfo {
                code: "ki-perm".into(),
                uses_left: None,
                uses: 0,
                label: String::new(),
                created_by: String::new(),
                created_at: 0,
                expires_at: None,
                revoked: false,
            }],
        };
        let json = serde_json::to_string(&permanent).unwrap();
        assert!(serde_json::from_str::<OldServerMsg>(&json).is_err());
    }

    /// `ADMINISTRATOR` accorde toute permission, mais le rang reste une
    /// affaire distincte : c'est ce qui empêche un second administrateur de
    /// bannir le propriétaire.
    #[test]
    fn administrator_grants_every_permission() {
        assert!(perm::has(perm::ADMINISTRATOR, perm::BAN));
        assert!(perm::has(perm::ADMINISTRATOR, perm::MANAGE_ROLES | perm::KICK));
        // Une permission future, inconnue d'aujourd'hui, est couverte aussi.
        assert!(perm::has(perm::ADMINISTRATOR, 1 << 42));

        assert!(!perm::has(perm::DEFAULT, perm::BAN));
        assert!(perm::has(perm::DEFAULT, perm::SEND_MESSAGE));
        // Exiger deux permissions demande bien de les avoir toutes les deux.
        assert!(!perm::has(perm::KICK, perm::KICK | perm::BAN));
        assert!(perm::has(perm::KICK | perm::BAN, perm::KICK | perm::BAN));
    }

    /// La hiérarchie : propriétaire > admin haut > admin bas > membre. Chacun
    /// agit sur tout ce qui est en dessous de lui — un autre administrateur
    /// compris —, jamais sur son égal ni sur plus haut.
    #[test]
    fn on_agit_sur_tout_ce_qui_est_strictement_en_dessous() {
        let (proprietaire, admin_haut, admin_bas, membre) = (u16::MAX, 200, 100, 0);
        let echelle = [proprietaire, admin_haut, admin_bas, membre];
        for (i, &acteur) in echelle.iter().enumerate() {
            for (j, &cible) in echelle.iter().enumerate() {
                assert_eq!(
                    perm::outranks(acteur, cible),
                    i < j,
                    "rang {acteur} sur rang {cible}"
                );
            }
        }
        // Le membre sans rôle, au plancher, n'agit sur personne.
        assert!(!perm::outranks(0, 0));
    }

    /// Deux rôles ne partagent pas un rang, sauf au plancher ; et le rang
    /// proposé à la création est le plus haut encore libre sous son auteur.
    #[test]
    fn un_rang_ne_se_partage_pas_et_le_premier_libre_se_trouve() {
        let role = |id: RoleId, rank: u16| RoleInfo {
            id,
            name: format!("r{id}"),
            color: None,
            rank,
            perms: 0,
            system: false,
        };
        let roles = [role(1, 0), role(2, u16::MAX), role(3, 100), role(4, 65_534), role(5, 0)];
        assert_eq!(rank_holder(&roles, 100, None).map(|r| r.id), Some(3));
        // Le rôle qu'on modifie ne se gêne pas lui-même.
        assert_eq!(rank_holder(&roles, 100, Some(3)), None);
        assert_eq!(rank_holder(&roles, 101, None), None);
        // Le plancher se partage : on y met les rôles de couleur.
        assert_eq!(rank_holder(&roles, 0, None), None);

        // Sous le propriétaire, 65534 est pris : le suivant descend d'un cran.
        assert_eq!(free_rank_below(&roles, u16::MAX - 1), Some(65_533));
        assert_eq!(free_rank_below(&roles, 100), Some(99));
        assert_eq!(free_rank_below(&roles, 250), Some(250));
        // Rien sous le rang 1 : le plancher n'est pas un rang libre.
        assert_eq!(free_rank_below(&[role(3, 1)], 1), None);
        assert_eq!(free_rank_below(&roles, 0), None);
    }

    /// Aucun bit ne doit être attribué deux fois : une collision donnerait
    /// silencieusement une permission qu'on n'a pas accordée.
    #[test]
    fn permission_bits_do_not_collide() {
        let mut seen = 0u64;
        for (bit, name, _) in perm::ALL {
            assert_eq!(bit.count_ones(), 1, "{name} n'est pas un bit unique");
            assert_eq!(seen & bit, 0, "{name} réutilise un bit déjà pris");
            seen |= bit;
        }
    }

    /// Les rôles et les salons restreints n'existent pas pour un serveur
    /// d'une version antérieure : le client doit rester utilisable.
    #[test]
    fn members_and_channels_without_roles_still_parse() {
        let member: Member = serde_json::from_str(
            r#"{"user_id":1,"username":"alice","speaking":false}"#,
        )
        .unwrap();
        assert!(member.roles.is_empty());
        assert_eq!(member.color, None);
        assert_eq!(member.rank, 0);

        let channel: ChannelInfo =
            serde_json::from_str(r#"{"id":1,"name":"général"}"#).unwrap();
        assert_eq!(channel.kind, ChannelKind::Text);
        assert_eq!(channel.position, 0);
        assert!(!channel.locked);
        assert_eq!(channel.allowed_roles, None);

        // `JoinVoice` sans mot de passe : la forme qu'envoient les clients
        // d'avant les salons verrouillés.
        let msg: ClientMsg =
            serde_json::from_str(r#"{"type":"join_voice","channel":101}"#).unwrap();
        let ClientMsg::JoinVoice { password, .. } = msg else { panic!("pas un JoinVoice") };
        assert_eq!(password, None);
    }

    /// La pagination se distingue du chargement initial : `History` remplace
    /// le fil affiché, `HistoryPage` s'ajoute au-dessus. Confondre les deux
    /// effacerait la conversation à chaque remontée.
    #[test]
    fn history_page_carries_whether_more_remains() {
        let page = ServerMsg::HistoryPage { messages: Vec::new(), more: true, channel: 7 };
        let json = serde_json::to_string(&page).unwrap();
        assert!(json.contains("\"type\":\"history_page\""));

        // `more` absent (serveur d'une version antérieure) vaut « plus rien
        // à charger » : le client cesse de demander au lieu de boucler. Et
        // `channel` absent vaut 0, que le client traite comme « je ne peux pas
        // vérifier » plutôt que comme le salon numéro zéro — qui n'existe pas.
        let msg: ServerMsg =
            serde_json::from_str(r#"{"type":"history_page","messages":[]}"#).unwrap();
        let ServerMsg::HistoryPage { more, channel, .. } = msg else {
            panic!("pas un HistoryPage")
        };
        assert!(!more);
        assert_eq!(channel, 0);

        // Symétriquement, un client antérieur n'envoie pas le salon dans sa
        // demande : le serveur fait de toute façon autorité avec le salon
        // réellement ouvert, ce champ n'est qu'un écho.
        let msg: ClientMsg =
            serde_json::from_str(r#"{"type":"history_before","before_ts":42,"limit":50}"#)
                .unwrap();
        let ClientMsg::HistoryBefore { channel, limit, .. } = msg else {
            panic!("pas un HistoryBefore")
        };
        assert_eq!(channel, 0);
        assert_eq!(limit, 50);
    }

    /// Les non-lus : un `Chat` d'avant se relit sans salon, un `Chat`
    /// d'aujourd'hui le porte, et les trois messages nouveaux font
    /// l'aller-retour — y compris un `NonLus` réduit à l'essentiel.
    #[test]
    fn les_non_lus_font_l_aller_retour_et_un_chat_d_avant_se_relit() {
        // Un serveur antérieur ne dit pas le salon : 0, « fais confiance ».
        let ancien = r#"{"type":"chat","user_id":1,"username":"kevin","text":"yo","ts":42}"#;
        let ServerMsg::Chat { channel, ts, .. } = serde_json::from_str(ancien).unwrap() else {
            panic!("pas un Chat")
        };
        assert_eq!((channel, ts), (0, 42));

        let chat = ServerMsg::Chat {
            user_id: 1,
            username: "kevin".into(),
            text: "yo".into(),
            ts: 42,
            reply_to: None,
            channel: 7,
            partie: None,
            soiree: None,
        };
        let json = serde_json::to_string(&chat).unwrap();
        assert!(json.contains("\"channel\":7"));

        let nouveau = ServerMsg::Nouveau {
            channel: 7,
            user_id: 1,
            username: "kevin".into(),
            text: "@léa tu viens ?".into(),
            ts: 43,
        };
        let json = serde_json::to_string(&nouveau).unwrap();
        assert!(json.contains("\"type\":\"nouveau\""));
        let ServerMsg::Nouveau { channel, text, .. } = serde_json::from_str(&json).unwrap() else {
            panic!("pas un Nouveau")
        };
        assert_eq!(channel, 7);
        assert_eq!(text, "@léa tu viens ?");

        let salons = vec![
            NonLuSalon { channel: 7, dernier_ts: 40, non_lus: 3, mention: true },
            NonLuSalon { channel: 8, dernier_ts: 0, non_lus: 0, mention: false },
        ];
        let json = serde_json::to_string(&ServerMsg::NonLus { salons: salons.clone() }).unwrap();
        let ServerMsg::NonLus { salons: relus } = serde_json::from_str(&json).unwrap() else {
            panic!("pas un NonLus")
        };
        assert_eq!(relus, salons);
        // Les champs d'un salon ont tous une valeur par défaut : un serveur
        // qui en ajoutera d'autres restera lisible, et l'inverse aussi.
        let minimal: NonLuSalon = serde_json::from_str(r#"{"channel":9}"#).unwrap();
        assert_eq!(minimal, NonLuSalon { channel: 9, ..Default::default() });

        let json = serde_json::to_string(&ClientMsg::Lu { channel: 7, ts: 43 }).unwrap();
        assert!(json.contains("\"type\":\"lu\""));
        let ClientMsg::Lu { channel, ts } = serde_json::from_str(&json).unwrap() else {
            panic!("pas un Lu")
        };
        assert_eq!((channel, ts), (7, 43));
    }

    /// Le poke : les deux demandes et les deux réponses font l'aller-retour
    /// sous les noms `snake_case` attendus, et un refus garde sa cible.
    #[test]
    fn le_poke_fait_l_aller_retour_avec_sa_cible() {
        let json = serde_json::to_string(&ClientMsg::Poke { user_id: 12 }).unwrap();
        assert_eq!(json, r#"{"type":"poke","user_id":12}"#);
        let ClientMsg::Poke { user_id } = serde_json::from_str(&json).unwrap() else {
            panic!("pas un Poke")
        };
        assert_eq!(user_id, 12);

        let json = serde_json::to_string(&ClientMsg::AccepterPokes { accepter: false }).unwrap();
        assert_eq!(json, r#"{"type":"accepter_pokes","accepter":false}"#);
        let ClientMsg::AccepterPokes { accepter } = serde_json::from_str(&json).unwrap() else {
            panic!("pas un AccepterPokes")
        };
        assert!(!accepter);

        let json = serde_json::to_string(&ServerMsg::Poke { user_id: 3, username: "nono".into() }).unwrap();
        assert!(json.contains("\"type\":\"poke\""));
        let ServerMsg::Poke { user_id, username } = serde_json::from_str(&json).unwrap() else {
            panic!("pas un Poke")
        };
        assert_eq!((user_id, username.as_str()), (3, "nono"));

        let refus = ServerMsg::PokeRefuse { user_id: 12, message: "Nono est en vocal".into() };
        let json = serde_json::to_string(&refus).unwrap();
        assert!(json.contains("\"type\":\"poke_refuse\""));
        let ServerMsg::PokeRefuse { user_id, message } = serde_json::from_str(&json).unwrap() else {
            panic!("pas un PokeRefuse")
        };
        assert_eq!((user_id, message.as_str()), (12, "Nono est en vocal"));
    }

    /// Le refus d'un catalogue se rattache à la publication : un message à
    /// lui, pas un `Error`.
    #[test]
    fn le_refus_d_un_catalogue_a_son_message() {
        let refus = ServerMsg::CatalogueRefuse { raison: "série 1 déjà publiée".into() };
        let json = serde_json::to_string(&refus).unwrap();
        assert_eq!(json, r#"{"type":"catalogue_refuse","raison":"série 1 déjà publiée"}"#);
        let ServerMsg::CatalogueRefuse { raison } = serde_json::from_str(&json).unwrap() else {
            panic!("pas un CatalogueRefuse")
        };
        assert_eq!(raison, "série 1 déjà publiée");
    }

    /// Ce qui part dans un nom de fichier ou une ligne de commande chez un
    /// membre est borné ici, des deux côtés.
    #[test]
    fn la_config_et_l_identifiant_rustdesk_sont_bornes() {
        let bonne = ConfigDepannage {
            hote: "ts.baws.fun".into(),
            cle: "OeVuKk5nlHiXp+APNn0Y3pC1Iwpwn44JGqrQCsWqmBw=".into(),
        };
        assert!(bonne.valide());
        assert!(ConfigDepannage { hote: "ts.baws.fun:21116".into(), ..bonne.clone() }.valide());
        for hote in ["", "ts.baws.fun,key=autre", "a b", "ts.baws.fun\\..\\x", "hôte.fr"] {
            assert!(!ConfigDepannage { hote: hote.into(), ..bonne.clone() }.valide(), "{hote}");
        }
        for cle in ["court", "clé avec espace et assez longue pour passer", "x--y,host=ailleurs.fun,abcdefgh"] {
            assert!(!ConfigDepannage { cle: cle.into(), ..bonne.clone() }.valide(), "{cle}");
        }
        assert!(id_rustdesk_valide("123456789"));
        assert!(id_rustdesk_valide("drion_pc"));
        for id in ["12345", "12345678901234567", "123 456 789", "1234--quit", "1@ts.baws.fun"] {
            assert!(!id_rustdesk_valide(id), "{id}");
        }
    }

    /// Les messages de la demande d'aide gardent leurs noms sur le fil, et
    /// un accueil sans `depannage` (serveur antérieur) se lit sans lui.
    #[test]
    fn les_messages_de_l_aide_a_distance() {
        let json = serde_json::to_string(&ClientMsg::DemanderAide {
            depanneur: 2,
            id_rustdesk: "123456789".into(),
            admin: true,
        })
        .unwrap();
        assert_eq!(json, r#"{"type":"demander_aide","depanneur":2,"id_rustdesk":"123456789","admin":true}"#);
        let json = serde_json::to_string(&ServerMsg::AideFinie { session: 7, raison: "fini".into() }).unwrap();
        assert_eq!(json, r#"{"type":"aide_finie","session":7,"raison":"fini"}"#);
        let ServerMsg::AideConnecter { session, id_rustdesk } =
            serde_json::from_str(r#"{"type":"aide_connecter","session":3,"id_rustdesk":"987654321"}"#).unwrap()
        else {
            panic!("pas un AideConnecter")
        };
        assert_eq!((session, id_rustdesk.as_str()), (3, "987654321"));
    }

    /// Et dans l'autre sens : un serveur antérieur ne connaît ni le motif
    /// d'expulsion, ni le détail des bannissements et des invitations.
    #[test]
    fn messages_from_an_older_server_still_parse() {
        let msg: ServerMsg = serde_json::from_str(r#"{"type":"kicked"}"#).unwrap();
        let ServerMsg::Kicked { reason } = msg else { panic!("ce n'est pas un Kicked") };
        assert!(reason.is_empty());

        // `uses_left` était un entier nu ; il devient `Option<u32>`, où
        // `None` signifie « illimité ». Un entier doit donc rester borné.
        let json = r#"{"type":"admin_info","users":[
              {"username":"alice","user_id":1,"admin":true,"banned":false,"online":true}],
            "invites":[{"code":"ki-abc","uses_left":3}]}"#;
        let msg: ServerMsg = serde_json::from_str(json).unwrap();
        let ServerMsg::AdminInfo { users, invites } = msg else {
            panic!("ce n'est pas un AdminInfo")
        };
        assert_eq!(users[0].ban_reason, "");
        assert_eq!(users[0].ban_until, None);
        assert_eq!(invites[0].uses_left, Some(3));
        assert_eq!(invites[0].uses, 0);
        assert!(!invites[0].revoked);
    }

    #[test]
    fn icon_change_defaults_to_leaving_the_logo_alone() {
        // Un AdminSetServerInfo qui ne parle que du nom ne doit pas
        // effacer le logo par accident.
        let json = r#"{"type":"admin_set_server_info","name":"Chez Kévin"}"#;
        let msg: ClientMsg = serde_json::from_str(json).unwrap();
        let ClientMsg::AdminSetServerInfo { name, icon } = msg else {
            panic!("mauvais message");
        };
        assert_eq!(name.as_deref(), Some("Chez Kévin"));
        assert!(matches!(icon, IconChange::Keep));
    }

    /// Le thème de tout le monde est facultatif : un serveur ou un fichier
    /// d'avant se lit sans lui, un client d'avant saute le champ.
    #[test]
    fn le_theme_de_tout_le_monde_est_facultatif() {
        let info: ServerInfo = serde_json::from_str(r#"{"name":"BAWS"}"#).unwrap();
        assert_eq!(info.theme_impose, None);
        let json = serde_json::to_string(&info).unwrap();
        assert!(!json.contains("theme_impose"), "sans thème, le champ ne voyage pas : {json}");

        // L'identité telle que la lit un client d'avant.
        #[derive(Deserialize)]
        struct Avant {
            name: String,
        }
        let info = ServerInfo { theme_impose: Some("noel".into()), ..info };
        let json = serde_json::to_string(&info).unwrap();
        assert_eq!(serde_json::from_str::<Avant>(&json).unwrap().name, "BAWS");
        assert_eq!(serde_json::from_str::<ServerInfo>(&json).unwrap(), info);

        let json = serde_json::to_string(&ClientMsg::AdminSetTheme { theme: None }).unwrap();
        assert_eq!(json, r#"{"type":"admin_set_theme"}"#);
        let ClientMsg::AdminSetTheme { theme } = serde_json::from_str(&json).unwrap() else { panic!("{json}") };
        assert_eq!(theme, None);
    }

    /// L'adresse web publique : ce qu'un admin tape devient une adresse que
    /// le navigateur ouvre — avec son `https://` —, et ce qui ne se lit pas
    /// est refusé, des deux côtés.
    #[test]
    fn une_adresse_web_se_normalise() {
        let n = normaliser_adresse_web;
        assert_eq!(n("ts.baws.fun:8080").unwrap(), "https://ts.baws.fun:8080");
        assert_eq!(n("  https://ts.baws.fun:8080/  ").unwrap(), "https://ts.baws.fun:8080");
        assert_eq!(n("HTTPS://TS.Baws.Fun").unwrap(), "https://ts.baws.fun");
        assert_eq!(n("http://192.168.2.36:8080").unwrap(), "http://192.168.2.36:8080");
        assert_eq!(n("https://exemple.fr/ki/").unwrap(), "https://exemple.fr/ki");
        assert_eq!(n("[::1]:8080").unwrap(), "https://[::1]:8080");
        assert_eq!(n("").unwrap(), "");
        assert_eq!(n("   ").unwrap(), "");
        for faux in [
            "ftp://ts.baws.fun",
            "https://",
            "ts.baws.fun:",
            "ts.baws.fun:0",
            "ts.baws.fun:99999",
            "ts.baws.fun:+80",
            "ts baws.fun",
            "https://moi@ts.baws.fun",
            "https://ts.baws.fun/?x=1",
            "https://ts.baws.fun#haut",
            "https://[::1",
        ] {
            assert!(n(faux).is_err(), "{faux} devrait être refusée");
        }
        assert!(n(&"a".repeat(MAX_ADRESSE_WEB + 1)).is_err());
    }

    /// Les champs de 0.1.45 sont facultatifs : l'identité d'un serveur
    /// d'avant se lit sans adresse, l'état de sa porte sans lien — et le
    /// message d'admin a son nom.
    #[test]
    fn l_adresse_web_et_le_lien_sont_facultatifs() {
        let info: ServerInfo = serde_json::from_str(r#"{"name":"BAWS"}"#).unwrap();
        assert!(info.adresse_web.is_empty());
        let json = serde_json::to_string(&ServerInfo::default()).unwrap();
        assert!(!json.contains("adresse_web"), "vide, le champ ne voyage pas : {json}");
        let etat: ServerMsg =
            serde_json::from_str(r#"{"type":"porte_etat","slug":"valo","salon":4,"expire_le":5}"#).unwrap();
        let ServerMsg::PorteEtat { url, .. } = etat else { panic!("{etat:?}") };
        assert!(url.is_empty());
        let msg = ClientMsg::AdminSetAdresseWeb { adresse: "https://ts.baws.fun:8080".into() };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains(r#""type":"admin_set_adresse_web""#), "{json}");
        let relu: ClientMsg = serde_json::from_str(&json).unwrap();
        let ClientMsg::AdminSetAdresseWeb { adresse } = relu else { panic!("{relu:?}") };
        assert_eq!(adresse, "https://ts.baws.fun:8080");
    }

    /// Les champs des deux qualités (0.1.46) sont facultatifs : les
    /// messages d'un pair d'avant se lisent comme avant.
    #[test]
    fn les_deux_qualites_sont_facultatives() {
        let w: ClientMsg = serde_json::from_str(r#"{"type":"watch","stream_id":3}"#).unwrap();
        assert!(matches!(w, ClientMsg::Watch { stream_id: 3, couches: false }));
        let k: ServerMsg = serde_json::from_str(r#"{"type":"keyframe_needed","stream_id":3}"#).unwrap();
        assert!(matches!(k, ServerMsg::KeyframeNeeded { stream_id: 3, basse: false }));
        let b: ServerMsg = serde_json::from_str(r#"{"type":"stream_budget","stream_id":3,"kbps":2500}"#).unwrap();
        let ServerMsg::StreamBudget { kbps, basse, montant, .. } = b else { panic!("{b:?}") };
        assert_eq!((kbps, basse, montant), (2500, None, false));
        let b = ServerMsg::StreamBudget { stream_id: 3, kbps: 6000, basse: Some(1500), montant: false };
        let relu: ServerMsg = serde_json::from_str(&serde_json::to_string(&b).unwrap()).unwrap();
        assert!(matches!(relu, ServerMsg::StreamBudget { basse: Some(1500), .. }));
    }

    /// Qui regarde un stream : un message à part, qu'un client d'avant ne
    /// sait pas lire — il l'ignore (ses lectures sont des `if let Ok`), rien
    /// d'autre ne bouge.
    #[test]
    fn les_spectateurs_d_un_stream_font_l_aller_retour() {
        let m = ServerMsg::StreamViewers { stream_id: 7, viewers: vec![3, 11] };
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.contains(r#""type":"stream_viewers""#), "{json}");
        let relu: ServerMsg = serde_json::from_str(&json).unwrap();
        let ServerMsg::StreamViewers { stream_id, viewers } = relu else { panic!("{relu:?}") };
        assert_eq!((stream_id, viewers), (7, vec![3, 11]));
    }

    /// Le débit du serveur (GET /admin/reseau) : `null` quand il n'y a rien
    /// à dire (hors Linux, ou juste après le démarrage), la courbe en
    /// paires, et un champ inconnu ou manquant ne casse pas la lecture —
    /// client et serveur ne changent pas de version ensemble.
    #[test]
    fn le_debit_du_serveur_fait_l_aller_retour() {
        let rien: Option<TableauReseau> = None;
        assert_eq!(serde_json::to_string(&rien).unwrap(), "null");
        assert_eq!(serde_json::from_str::<Option<TableauReseau>>("null").unwrap(), None);

        let r = TableauReseau {
            entrant_kbps: 1200,
            sortant_kbps: 38_400,
            historique: vec![(1000, 40_000), (1200, 38_400)],
            periode_s: 5,
            ..Default::default()
        };
        let json = serde_json::to_string(&Some(r.clone())).unwrap();
        assert!(json.contains(r#""historique":[[1000,40000],[1200,38400]]"#), "{json}");
        assert_eq!(serde_json::from_str::<Option<TableauReseau>>(&json).unwrap(), Some(r));

        let partiel: TableauReseau = serde_json::from_str(r#"{"sortant_kbps":5,"plus_tard":1}"#).unwrap();
        assert_eq!((partiel.sortant_kbps, partiel.historique.len()), (5, 0));
    }

    /// Les liens vers le stock se reconnaissent dans un message — complets
    /// ou non, un ou plusieurs —, et rien d'autre : un identifiant de
    /// travers, un chemin qui remonte, un mot qui ressemble.
    #[test]
    fn les_fichiers_d_un_message_se_reconnaissent() {
        assert_eq!(
            ids_de_fichiers("https://ts.baws.fun:8080/files/0123456789abcdef/clip.mp4"),
            vec!["0123456789abcdef".to_string()]
        );
        assert_eq!(
            ids_de_fichiers("regarde /files/0123456789abcdef/a.png et /files/fedcba9876543210/b.mp4 \
                             puis encore /files/0123456789abcdef/a.png"),
            vec!["0123456789abcdef".to_string(), "fedcba9876543210".to_string()]
        );
        assert!(ids_de_fichiers("/files/../../etc/passwd").is_empty());
        assert!(ids_de_fichiers("/files/0123456789ABCDEF/x").is_empty(), "le serveur tire des minuscules");
        assert!(ids_de_fichiers("/files/0123456789abcde/x").is_empty(), "quinze caractères");
        assert!(ids_de_fichiers("/files/0123456789abcdef").is_empty(), "pas de fichier derrière");
        assert!(ids_de_fichiers("mes files/ préférés").is_empty());
        assert!(id_de_fichier_valide("0123456789abcdef"));
        assert!(!id_de_fichier_valide("..23456789abcdef"));
        // Et la liste se lit d'un serveur qui ne dit pas tout.
        let l: ServerMsg = serde_json::from_str(r#"{"type":"admin_fichiers","fichiers":[]}"#).unwrap();
        assert!(matches!(l, ServerMsg::AdminFichiers { tronque: false, total_octets: 0, .. }));
        let s: ClientMsg = serde_json::from_str(r#"{"type":"admin_supprimer_fichiers","ids":["0123456789abcdef"]}"#).unwrap();
        assert!(matches!(s, ClientMsg::AdminSupprimerFichiers { messages: false, .. }));
    }

    #[test]
    fn icon_change_roundtrip() {
        for change in [
            IconChange::Keep,
            IconChange::Clear,
            IconChange::Set { data: "AAAA".into() },
        ] {
            let json = serde_json::to_string(&change).unwrap();
            let back: IconChange = serde_json::from_str(&json).unwrap();
            assert_eq!(
                std::mem::discriminant(&change),
                std::mem::discriminant(&back)
            );
        }
    }

    /// Assemble un bloc PNG : longueur, type, données, CRC.
    /// Le CRC n'est pas vérifié par `check_png` — un attaquant saurait le
    /// calculer, il n'apporterait aucune sécurité.
    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&[0, 0, 0, 0]);
        out
    }

    fn ihdr(width: u32, height: u32) -> Vec<u8> {
        let mut data = width.to_be_bytes().to_vec();
        data.extend_from_slice(&height.to_be_bytes());
        data.extend_from_slice(&[8, 6, 0, 0, 0]); // profondeur, couleur, ...
        chunk(b"IHDR", &data)
    }

    /// PNG structurellement complet, sans pixels réels : `check_png` ne
    /// décode rien, seule la charpente compte.
    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        out.extend(ihdr(width, height));
        out.extend(chunk(b"IDAT", &[0x78, 0x9c, 0x00]));
        out.extend(chunk(b"IEND", &[]));
        out
    }

    /// La structure que la doc de `check_png` promet : un seul IHDR, des IDAT
    /// d'un seul tenant, rien que IEND après eux, un IEND vide.
    #[test]
    fn un_png_a_la_structure_desordonnee_est_refuse() {
        let entete = || {
            let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
            out.extend(ihdr(64, 64));
            out
        };
        let idat = chunk(b"IDAT", &[0x78, 0x9c, 0x00]);
        // Un IEND qui porte des octets.
        let mut iend_plein = entete();
        iend_plein.extend(&idat);
        iend_plein.extend(chunk(b"IEND", b"cache"));
        assert!(check_png(&iend_plein).is_err());
        // Un second IHDR.
        let mut deux_entetes = entete();
        deux_entetes.extend(ihdr(8, 8));
        deux_entetes.extend(&idat);
        deux_entetes.extend(chunk(b"IEND", &[]));
        assert!(check_png(&deux_entetes).is_err());
        // Une palette après les données, et des données en deux morceaux.
        let mut dispersees = entete();
        dispersees.extend(&idat);
        dispersees.extend(chunk(b"tRNS", &[0]));
        dispersees.extend(&idat);
        dispersees.extend(chunk(b"IEND", &[]));
        assert!(check_png(&dispersees).is_err());
        // Aucune donnée d'image.
        let mut sans_donnees = entete();
        sans_donnees.extend(chunk(b"IEND", &[]));
        assert!(check_png(&sans_donnees).is_err());
        // Plusieurs IDAT à la suite restent permis.
        let mut plusieurs = entete();
        plusieurs.extend(&idat);
        plusieurs.extend(&idat);
        plusieurs.extend(chunk(b"IEND", &[]));
        assert!(check_png(&plusieurs).is_ok());
    }

    /// Une nature de salon ou un état de jeu qu'une version plus récente
    /// introduirait ne rend plus le message entier illisible.
    #[test]
    fn une_variante_inconnue_ne_rend_pas_le_message_illisible() {
        let salon: ChannelInfo =
            serde_json::from_str(r#"{"id":7,"name":"scène","kind":"stage"}"#).unwrap();
        assert_eq!(salon.kind, ChannelKind::Inconnu);
        let jeu: JeuStatut = serde_json::from_str(r#"{"etat":"replay"}"#).unwrap();
        assert_eq!(jeu.etat, JeuEtat::Inconnu);
        // Et un client ou un serveur antérieur, sans numéro de protocole,
        // se lit comme la version 0.
        let auth: ClientMsg =
            serde_json::from_str(r#"{"type":"auth","username":"a","password":"b"}"#).unwrap();
        assert!(matches!(auth, ClientMsg::Auth { protocole: 0, .. }));
    }

    /// Une ligne d'espaces compte comme vide : les sauts de ligne séparés par
    /// des espaces ne passent plus la borne.
    #[test]
    fn les_lignes_d_espaces_comptent_comme_vides() {
        let net = clean_chat(&format!("a{}b", "\n \n".repeat(50))).unwrap();
        assert_eq!(net.matches('\n').count(), MAX_BLANK_LINES);
        assert_eq!(clean_chat("a\n\n\n\n\n\nb").unwrap(), "a\n\n\nb");
        assert_eq!(clean_chat("un\ndeux").unwrap(), "un\ndeux");
    }

    /// Une réaction invisible ou qui retourne le texte est refusée ; les
    /// émojis composés passent.
    #[test]
    fn une_reaction_invisible_ou_retournee_est_refusee() {
        assert_eq!(clean_emoji("\u{202e}"), None);
        assert_eq!(clean_emoji("\u{200b}"), None);
        assert_eq!(clean_emoji("👍\u{200b}"), None);
        assert!(clean_emoji("❤️").is_some());
        assert!(clean_emoji("🏳\u{fe0f}\u{200d}🌈").is_some());
    }

    #[test]
    fn a_decompression_bomb_is_refused_before_decoding() {
        // Quelques dizaines d'octets qui réclameraient ~3,6 Go au décodeur
        // de chaque client du salon.
        let refusal = check_png(&png(30_000, 30_000)).unwrap_err();
        assert!(refusal.contains("30000"), "message peu clair : {refusal}");

        assert!(check_png(&png(64, 64)).is_ok());
        // La limite exacte passe, un pixel de plus non.
        assert!(check_png(&png(MAX_THUMBNAIL_PX, MAX_THUMBNAIL_PX)).is_ok());
        assert!(check_png(&png(MAX_THUMBNAIL_PX + 1, 64)).is_err());
        assert!(check_png(&png(0, 64)).is_err());
    }

    /// Le cœur de la question : une vignette valide ne doit pas pouvoir
    /// servir de véhicule à des octets arbitraires.
    #[test]
    fn a_thumbnail_cannot_smuggle_arbitrary_bytes() {
        let payload = b"MZ charge utile arbitraire".repeat(200);

        // 1. Dans un bloc de métadonnées.
        let mut with_text = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        with_text.extend(ihdr(64, 64));
        with_text.extend(chunk(b"tEXt", &payload));
        with_text.extend(chunk(b"IDAT", &[0x78, 0x9c, 0x00]));
        with_text.extend(chunk(b"IEND", &[]));
        let refusal = check_png(&with_text).unwrap_err();
        assert!(refusal.contains("tEXt"), "message peu clair : {refusal}");

        // 2. Collée après la fin de l'image (fichier « polyglotte »).
        let mut appended = png(64, 64);
        appended.extend_from_slice(&payload);
        assert!(check_png(&appended).is_err());

        // 3. Sans marqueur de fin, pour que le reste passe inaperçu.
        let mut unterminated = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        unterminated.extend(ihdr(64, 64));
        unterminated.extend(chunk(b"IDAT", &payload));
        assert!(check_png(&unterminated).is_err());
    }

    #[test]
    fn only_real_png_structures_are_accepted() {
        assert!(check_png(b"").is_err());
        assert!(check_png(&[b'M', b'Z', 0x90, 0x00, 0x03]).is_err()); // .exe
        assert!(check_png(&[0xff, 0xd8, 0xff, 0xe0]).is_err()); // JPEG
        // Signature correcte, mais premier bloc qui n'est pas IHDR.
        let mut wrong_first = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        wrong_first.extend(chunk(b"IDAT", &[0]));
        assert!(check_png(&wrong_first).is_err());
        // Bloc annonçant plus de données qu'il n'en reste.
        let mut truncated = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        truncated.extend(ihdr(64, 64));
        truncated.extend_from_slice(&999_u32.to_be_bytes());
        truncated.extend_from_slice(b"IDAT");
        assert!(check_png(&truncated).is_err());
        // Longueur démesurée : pas de débordement de calcul.
        let mut huge = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        huge.extend(ihdr(64, 64));
        huge.extend_from_slice(&u32::MAX.to_be_bytes());
        huge.extend_from_slice(b"IDAT");
        assert!(check_png(&huge).is_err());
    }

    #[test]
    fn thumbnails_are_checked_through_their_base64() {
        use base64::Engine as _;
        let encode = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);

        assert!(check_thumbnail(&encode(&png(64, 64))).is_ok());
        assert!(check_thumbnail(&encode(&png(30_000, 30_000))).is_err());
        assert!(check_thumbnail("pas du base64 !").is_err());
        // Trop lourd : refusé sans même être décodé.
        assert!(check_thumbnail(&"A".repeat(MAX_SERVER_ICON + 1)).is_err());
    }

    #[test]
    fn chat_text_is_bounded() {
        // Sans borne, ce message serait relayé à tout le salon puis gardé
        // en mémoire dans l'historique.
        assert!(clean_chat(&"a".repeat(MAX_CHAT_TEXT + 1)).is_err());
        assert!(clean_chat(&"a".repeat(MAX_CHAT_TEXT)).is_ok());

        // Un message vide, ou réduit à des blancs, n'a rien à faire là.
        assert!(clean_chat("").is_err());
        assert!(clean_chat("   \n\t ").is_err());

        // Le compte est en caractères, pas en octets : un message accentué
        // ne doit pas être refusé pour sa taille encodée.
        let accented = "é".repeat(MAX_CHAT_TEXT);
        assert!(accented.len() > MAX_CHAT_TEXT, "prémisse du test");
        assert!(clean_chat(&accented).is_ok());
    }

    #[test]
    fn chat_text_loses_its_dangerous_characters() {
        // Commande bidirectionnelle : elle inverse l'affichage du texte qui
        // suit, de quoi maquiller un lien ou imiter quelqu'un.
        let spoof = clean_chat("regarde \u{202e}gnp.exe").unwrap();
        assert!(!spoof.contains('\u{202e}'), "commande bidi conservée : {spoof:?}");
        assert!(spoof.contains("gnp.exe"));

        // Caractères de contrôle retirés, sauts de ligne et tabulations
        // gardés — ils font partie d'un message normal.
        let cleaned = clean_chat("salut\u{0}\u{7}\u{1b}[31m rouge\nligne\tsuite").unwrap();
        assert_eq!(cleaned, "salut[31m rouge\nligne\tsuite");

        // Les enfilades de lignes vides sont ramenées à quelques-unes :
        // trois caractères ne doivent pas occuper tout l'écran de chacun.
        let flood = clean_chat(&format!("haut{}bas", "\n".repeat(400))).unwrap();
        assert_eq!(flood.matches('\n').count(), MAX_BLANK_LINES);
    }

    #[test]
    fn displayed_text_is_repaired_rather_than_refused() {
        // À la réception on n'a pas le luxe de refuser : on affiche au mieux.
        let long = safe_display(&"a".repeat(500), 100);
        assert_eq!(long.chars().count(), 101); // 100 + le caractère de coupe
        assert!(long.ends_with('…'));

        assert_eq!(safe_display("bonjour\u{202e}", 100), "bonjour");
        assert_eq!(safe_display("", 100), "");
        // Coupe sur les caractères, jamais au milieu d'un caractère encodé.
        assert_eq!(safe_display("ééééé", 3), "ééé…");
    }

    #[test]
    fn avatar_hash_tracks_content() {
        // Pas de photo, pas d'empreinte.
        assert!(avatar_hash(None).is_none());
        // Même contenu, même empreinte : le cache du client tient.
        assert_eq!(avatar_hash(Some("AAAA")), avatar_hash(Some("AAAA")));
        // Contenu différent, empreinte différente : le client redemande.
        assert_ne!(avatar_hash(Some("AAAA")), avatar_hash(Some("AAAB")));
        // Longueur fixe, lisible dans un JSON.
        let hash = avatar_hash(Some("vignette")).unwrap();
        assert_eq!(hash.len(), 16);
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn members_of_older_servers_have_no_avatar() {
        let json = r#"{"user_id":1,"username":"redik","speaking":false}"#;
        let member: Member = serde_json::from_str(json).unwrap();
        assert!(member.avatar.is_none());
        assert!(!member.admin);
    }

    #[test]
    fn set_avatar_without_op_leaves_the_photo_alone() {
        let msg: ClientMsg = serde_json::from_str(r#"{"type":"set_avatar"}"#).unwrap();
        let ClientMsg::SetAvatar { avatar } = msg else { panic!("mauvais message") };
        assert!(matches!(avatar, IconChange::Keep));
    }

    #[test]
    fn hex_roundtrip() {
        let bytes = [0u8, 1, 0xab, 0xff, 42];
        let hex = hex_encode(&bytes);
        assert_eq!(hex, "0001abff2a");
        assert_eq!(hex_decode(&hex).unwrap(), bytes);
        assert!(hex_decode("xyz").is_none());
        assert!(hex_decode("abc").is_none());
    }

    #[test]
    fn le_jeu_de_cartes_est_complet() {
        let jeu: Vec<Carte> = (0..CARTES_DU_JEU).map(Carte).collect();
        let compte = |v: ValeurCarte| jeu.iter().filter(|c| c.valeur() == v).count();
        assert_eq!(compte(ValeurCarte::Chiffre(0)), 4);
        for n in 1..=9 {
            assert_eq!(compte(ValeurCarte::Chiffre(n)), 8, "les {n}");
        }
        assert_eq!(compte(ValeurCarte::Passe), 8);
        assert_eq!(compte(ValeurCarte::Inverse), 8);
        assert_eq!(compte(ValeurCarte::PlusDeux), 8);
        assert_eq!(compte(ValeurCarte::Joker), 4);
        assert_eq!(compte(ValeurCarte::PlusQuatre), 4);
        for c in CouleurCarte::TOUTES {
            assert_eq!(jeu.iter().filter(|x| x.couleur() == Some(c)).count(), 25);
        }
        assert_eq!(Carte(0).nom(), "0 rouge");
        assert_eq!(Carte(49).nom(), "+2 jaune");
        assert_eq!(Carte(107).nom(), "+4");
        assert!(!Carte(CARTES_DU_JEU).valide());
    }

    #[test]
    fn ce_qui_se_pose() {
        use CouleurCarte::*;
        let sept_rouge = Carte(13);
        let sept_bleu = Carte(75 + 13);
        let trois_rouge = Carte(5);
        let plus_deux_vert = Carte(50 + 23);
        let plus_deux_rouge = Carte(23);
        let joker = Carte(100);
        let plus_quatre = Carte(104);
        assert_eq!(sept_rouge.valeur(), ValeurCarte::Chiffre(7));
        assert_eq!(sept_bleu.valeur(), ValeurCarte::Chiffre(7));
        // Même couleur, même valeur, ou sauvage.
        assert!(carte_jouable(trois_rouge, sept_rouge, Rouge, 0));
        assert!(carte_jouable(sept_bleu, sept_rouge, Rouge, 0));
        assert!(carte_jouable(joker, sept_rouge, Rouge, 0));
        assert!(!carte_jouable(plus_deux_vert, sept_rouge, Rouge, 0));
        // Sur un joker, c'est la couleur choisie qui compte.
        assert!(carte_jouable(sept_bleu, joker, Bleu, 0));
        assert!(!carte_jouable(trois_rouge, joker, Bleu, 0));
        // Le cumul se renchérit : +2 sur +2, +4 sur tout, rien d'autre.
        assert!(carte_jouable(plus_deux_vert, plus_deux_rouge, Rouge, 2));
        assert!(carte_jouable(plus_quatre, plus_deux_rouge, Rouge, 2));
        assert!(carte_jouable(plus_quatre, plus_quatre, Vert, 4));
        assert!(!carte_jouable(plus_deux_vert, plus_quatre, Vert, 4));
        assert!(!carte_jouable(trois_rouge, plus_deux_rouge, Rouge, 2));
        assert!(!carte_jouable(joker, plus_deux_rouge, Rouge, 2));
    }

    #[test]
    fn la_table_de_cartes_voyage() {
        let action = ClientMsg::Cartes {
            action: ActionCartes::Jouer { carte: Carte(104), couleur: Some(CouleurCarte::Vert), cible: None },
        };
        let json = serde_json::to_string(&action).unwrap();
        // Sans cible, le geste s'écrit comme avant les règles en plus : un
        // serveur antérieur le lit.
        assert_eq!(json, r#"{"type":"cartes","action":{"op":"jouer","carte":104,"couleur":"vert"}}"#);
        let relu: ClientMsg = serde_json::from_str(&json).unwrap();
        assert!(matches!(relu, ClientMsg::Cartes { action: ActionCartes::Jouer { carte: Carte(104), .. } }));

        let table = TableCartes {
            salon: 3,
            hote: 1,
            phase: PhaseCartes::EnCours,
            joueurs: vec![JoueurCartes { user_id: 1, cartes: 7, ..Default::default() }],
            main: vec![Carte(4), Carte(100)],
            journal: vec![EvenementCartes::Pioche { par: 1, n: 2, manque: 0 }],
            horaire: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&ServerMsg::Cartes { table: Some(table.clone()) }).unwrap();
        let ServerMsg::Cartes { table: Some(relue) } = serde_json::from_str(&json).unwrap() else {
            panic!("ce n'est pas une table")
        };
        assert_eq!(relue, table);
        // Sans table : le champ ne part pas, et se relit `None`.
        let json = serde_json::to_string(&ServerMsg::Cartes { table: None }).unwrap();
        assert_eq!(json, r#"{"type":"cartes"}"#);
    }

    #[test]
    fn les_regles_en_plus_voyagent() {
        let action = ClientMsg::Cartes { action: ActionCartes::Regler { regles: ReglesCartes { sept: true, zero: false } } };
        let json = serde_json::to_string(&action).unwrap();
        assert_eq!(json, r#"{"type":"cartes","action":{"op":"regler","regles":{"sept":true,"zero":false}}}"#);
        let action = ClientMsg::Cartes { action: ActionCartes::Jouer { carte: Carte(13), couleur: None, cible: Some(4) } };
        let relu: ClientMsg = serde_json::from_str(&serde_json::to_string(&action).unwrap()).unwrap();
        assert!(matches!(relu, ClientMsg::Cartes { action: ActionCartes::Jouer { cible: Some(4), .. } }));

        // Une table d'avant les règles se relit sans elles.
        let ancienne = r#"{"salon":3,"hote":1,"phase":"attente"}"#;
        let t: TableCartes = serde_json::from_str(ancienne).unwrap();
        assert_eq!(t.regles, ReglesCartes::default());

        // 13 = 7 rouge, 0 = 0 rouge.
        let r = ReglesCartes { sept: true, zero: true };
        assert!(r.echange_au_sept(Carte(13), 3));
        assert!(!r.echange_au_sept(Carte(13), 0), "le dernier 7 gagne, sans échange");
        assert!(!ReglesCartes::default().echange_au_sept(Carte(13), 3));
        assert!(r.tourne_au_zero(Carte(0), 2));
        assert!(!r.tourne_au_zero(Carte(13), 2));
    }

    /// Le fil d'une table qui joue les règles en plus : un client au
    /// protocole 1 le reçoit sans ce qu'il ne saurait pas lire, et un
    /// événement inconnu ne rend plus la table illisible.
    #[test]
    fn un_client_ancien_lit_la_table_sans_les_evenements_neufs() {
        let table = TableCartes {
            salon: 3,
            hote: 1,
            journal: vec![
                EvenementCartes::Joue { par: 1, carte: Carte(13), couleur: None },
                EvenementCartes::Echange { par: 1, avec: 2 },
                EvenementCartes::Pioche { par: 2, n: 1, manque: 0 },
            ],
            regles: ReglesCartes { sept: true, zero: false },
            numero: 9,
            ..Default::default()
        };
        assert!(table.pour_protocole(PROTOCOLE).is_none());
        let ancienne = table.pour_protocole(1).expect("il y a de quoi retirer");
        assert_eq!(ancienne.journal.len(), 2);
        assert!(ancienne.journal.iter().all(|e| e.protocole() == 1));
        assert_eq!(ancienne.numero, 9);

        let json = r#"{"salon":3,"hote":1,"journal":[{"quoi":"manche"},{"quoi":"un_coup_de_demain","par":4}]}"#;
        let t: TableCartes = serde_json::from_str(json).unwrap();
        assert_eq!(t.journal, vec![EvenementCartes::Manche, EvenementCartes::Inconnu]);
    }

    #[test]
    fn un_serveur_d_avant_les_cartes_ne_les_sert_pas() {
        let json = r#"{"type":"welcome","user_id":1,"voice_token":2,"udp_port":0,"voice_key":"ab","channels":[]}"#;
        let ServerMsg::Welcome { cartes, comptes_joues, journal_parties, tactique, soiree, journal_lecture, .. } =
            serde_json::from_str(json).unwrap()
        else {
            panic!()
        };
        assert!(!soiree, "ni ne raconte la soirée");
        assert!(!journal_lecture, "ni ne relit le journal");
        assert!(!cartes);
        assert!(!comptes_joues, "un serveur d'avant V8.1 ne lit pas le compte joué");
        assert!(!journal_parties, "ni ne tient le journal des parties");
        assert!(!tactique, "ni ne partage la carte tactique");
    }

    /// La carte tactique sur le fil : les gestes et les événements font
    /// l'aller-retour, ce qui est par défaut ne part pas, et un outil ou un
    /// événement d'une version future se lit sans casser le reste.
    #[test]
    fn la_carte_tactique_traverse_les_versions() {
        let geste = ClientMsg::Tactique {
            action: ActionTactique::Trait { id: 7, outil: OutilTactique::Fleche, points: vec![[0, 65535], [1, 2]], fin: false },
        };
        let json = serde_json::to_string(&geste).unwrap();
        assert_eq!(json, r#"{"type":"tactique","action":{"op":"trait","id":7,"outil":"fleche","points":[[0,65535],[1,2]]}}"#);
        let ClientMsg::Tactique { action } = serde_json::from_str::<ClientMsg>(&json).unwrap() else { panic!() };
        let ClientMsg::Tactique { action: envoyee } = geste else { panic!() };
        assert_eq!(action, envoyee);
        for action in [
            ActionTactique::Ouvrir { carte: "Ascent".into() },
            ActionTactique::Choisir { carte: "Lotus".into() },
            ActionTactique::Annuler { id: 3 },
            ActionTactique::EffacerLesMiens,
        ] {
            let json = serde_json::to_string(&action).unwrap();
            assert_eq!(serde_json::from_str::<ActionTactique>(&json).unwrap(), action, "{json}");
        }

        let futur = r#"{"type":"tactique","evenement":{"op":"trait","auteur":2,"id":1,"outil":"icone","points":[[5,5]]}}"#;
        let ServerMsg::Tactique { evenement } = serde_json::from_str(futur).unwrap() else { panic!() };
        assert_eq!(
            evenement,
            EvenementTactique::Trait {
                auteur: 2,
                id: 1,
                outil: OutilTactique::Inconnu,
                depuis: 0,
                points: vec![[5, 5]],
                fin: false,
                reste_ms: None
            }
        );
        let ServerMsg::Tactique { evenement } =
            serde_json::from_str(r#"{"type":"tactique","evenement":{"op":"laser","auteur":2,"pos":[1,1]}}"#).unwrap()
        else {
            panic!()
        };
        assert_eq!(evenement, EvenementTactique::Inconnu);
        let etat = ServerMsg::TactiqueEtat { carte: None };
        assert_eq!(serde_json::to_string(&etat).unwrap(), r#"{"type":"tactique_etat"}"#);

        assert_eq!(plan_tactique_valide("  Ascent "), Some("Ascent"));
        assert_eq!(plan_tactique_valide(""), None);
        assert_eq!(plan_tactique_valide("A\u{7}"), None);
        assert_eq!(plan_tactique_valide(&"é".repeat(MAX_PLAN_TACTIQUE)).map(|c| c.chars().count()), Some(MAX_PLAN_TACTIQUE));
        assert_eq!(plan_tactique_valide(&"é".repeat(MAX_PLAN_TACTIQUE + 1)), None);
    }

    /// Le plus gros trait qu'un serveur renvoie à l'arrivée, et le plus gros
    /// morceau qu'un client envoie, tiennent dans une ligne, de loin.
    #[test]
    fn le_plus_gros_trait_tient_dans_une_ligne() {
        let trait_entier = ServerMsg::Tactique {
            evenement: EvenementTactique::Trait {
                auteur: UserId::MAX,
                id: u32::MAX,
                outil: OutilTactique::Crayon,
                depuis: u32::MAX,
                points: vec![[u16::MAX, u16::MAX]; TACTIQUE_POINTS_PAR_TRAIT],
                fin: true,
                reste_ms: Some(TACTIQUE_VIE_MS),
            },
        };
        let ligne = serde_json::to_vec(&trait_entier).unwrap().len();
        assert!(ligne < MAX_LINE / 2, "{ligne} octets");
        let morceau = ClientMsg::Tactique {
            action: ActionTactique::Trait {
                id: u32::MAX,
                outil: OutilTactique::Crayon,
                points: vec![[u16::MAX, u16::MAX]; TACTIQUE_POINTS_PAR_MORCEAU],
                fin: true,
            },
        };
        let ligne = serde_json::to_vec(&morceau).unwrap().len();
        assert!(ligne < 8 * 1024, "{ligne} octets : un morceau plein pèse environ 7 Ko");
    }

    /// Le compte joué : absent, il ne coûte rien sur le fil et un statut
    /// d'avant se relit ; dit, il fait l'aller-retour ; une forme d'une
    /// version future ne casse rien.
    #[test]
    fn le_compte_joue_traverse_les_versions() {
        let avant: JeuStatut = serde_json::from_str(r#"{"etat":"en_jeu","file":"competitive"}"#).unwrap();
        assert_eq!(avant.compte, CompteLocal::Inconnu);
        let json = serde_json::to_string(&avant).unwrap();
        assert!(!json.contains("compte"), "inconnu : pas sur le fil ({json})");

        let lie = JeuStatut { compte: CompteLocal::Lie { n: 2 }, ..avant.clone() };
        let json = serde_json::to_string(&lie).unwrap();
        assert!(json.contains(r#""compte":{"type":"lie","n":2}"#), "{json}");
        assert_eq!(serde_json::from_str::<JeuStatut>(&json).unwrap(), lie);
        assert_eq!(lie.nettoyer().compte, CompteLocal::Lie { n: 2 }, "le nettoyage le garde");
        let autre = JeuStatut { compte: CompteLocal::Autre, ..avant.clone() };
        assert_eq!(serde_json::from_str::<JeuStatut>(&serde_json::to_string(&autre).unwrap()).unwrap(), autre);
        let futur: JeuStatut = serde_json::from_str(r#"{"etat":"menus","compte":{"type":"emprunte","de":3}}"#).unwrap();
        assert_eq!(futur.compte, CompteLocal::Inconnu);

        for c in [CompteJoue::Principal, CompteJoue::Second { riot_id: Some("Smurf#EUW".into()) }, CompteJoue::Second { riot_id: None }, CompteJoue::Autre] {
            let json = serde_json::to_string(&c).unwrap();
            assert_eq!(serde_json::from_str::<CompteJoue>(&json).unwrap(), c, "{json}");
        }
        assert_eq!(serde_json::from_str::<CompteJoue>(r#"{"type":"prete"}"#).unwrap(), CompteJoue::Inconnu);

        let m: Member = serde_json::from_str(r#"{"user_id":1,"username":"a","speaking":false}"#).unwrap();
        assert!(m.compte_joue.is_none(), "un serveur d'avant n'en dit rien");
        assert!(!serde_json::to_string(&m).unwrap().contains("compte_joue"));

        let mes = ServerMsg::MesComptes {
            comptes: vec![MonCompte { n: 0, riot_id: "drion#EUW".into(), puuid: "p-1".into(), principal: true, visible: true }],
        };
        let json = serde_json::to_string(&mes).unwrap();
        assert!(json.starts_with(r#"{"type":"mes_comptes""#), "{json}");
        let ServerMsg::MesComptes { comptes } = serde_json::from_str(&json).unwrap() else { panic!() };
        assert_eq!(comptes.len(), 1);
        assert!(comptes[0].principal && comptes[0].puuid == "p-1");
    }

    #[test]
    fn on_ne_joue_qu_a_son_tour() {
        let table = TableCartes {
            phase: PhaseCartes::EnCours,
            tour: Some(1),
            dessus: Some(Carte(13)),
            couleur: Some(CouleurCarte::Rouge),
            ..Default::default()
        };
        assert!(table.jouable(1, Carte(5)));
        assert!(!table.jouable(2, Carte(5)));
        // Après avoir pioché, seule la carte piochée se pose.
        let apres = TableCartes { piochee: Some(Carte(100)), ..table };
        assert!(apres.jouable(1, Carte(100)));
        assert!(!apres.jouable(1, Carte(5)));
    }

    #[test]
    fn un_nom_de_jeu_ne_sort_pas_de_son_dossier() {
        assert!(id_de_jeu_valide("meules") && id_de_jeu_valide("trois-feux-2"));
        for id in ["", "..", "a/b", "a\\b", "Meules", "a b", "é", "c:", &"a".repeat(MAX_JEU_ID + 1)] {
            assert!(!id_de_jeu_valide(id), "{id}");
        }
        assert!(version_de_jeux_valide("2026.12.24") && !version_de_jeux_valide("") && !version_de_jeux_valide("1/2"));
    }

    #[test]
    fn la_partie_de_jeu_fait_l_aller_retour() {
        let partie = PartieJeux {
            id: 7,
            salon: Some(2),
            jeu: "meules".into(),
            version: "2026.12.24".into(),
            hote: 3,
            places: 2,
            phase: PhaseJeux::Ouverte,
            dedans: vec![3, 5],
        };
        let json = serde_json::to_string(&ServerMsg::Jeux { partie: Some(partie.clone()) }).unwrap();
        let ServerMsg::Jeux { partie: Some(relue) } = serde_json::from_str(&json).unwrap() else {
            panic!("{json}");
        };
        assert_eq!(relue, partie);
        assert!(partie.place_pour(5) && !partie.place_pour(9), "pleine, sauf pour qui y est");
        // Une phase ou un geste d'une version plus récente se lit quand même.
        let demain = json.replace("ouverte", "en_pause");
        assert!(matches!(
            serde_json::from_str(&demain).unwrap(),
            ServerMsg::Jeux { partie: Some(PartieJeux { phase: PhaseJeux::Inconnue, .. }) }
        ));
        let geste: ClientMsg = serde_json::from_str(r#"{"type":"jeux","action":{"op":"danser"}}"#).unwrap();
        assert!(matches!(geste, ClientMsg::Jeux { action: ActionJeux::Inconnu }));
    }

    #[test]
    fn une_fiche_de_partie_reste_un_message_pour_un_ancien_client() {
        let message = ChatRecord {
            user_id: 3,
            username: "Ana".into(),
            text: "Ana t'invite à jouer".into(),
            ts: 10,
            partie: Some(CartePartie { id: 7, jeu: "meules".into(), nom: "Meules et Merveilles".into() }),
            ..Default::default()
        };
        let json = serde_json::to_string(&message).unwrap();
        assert_eq!(serde_json::from_str::<ChatRecord>(&json).unwrap().partie, message.partie);
        // Et un message d'avant se lit sans fiche, sans écrire le champ.
        let avant = r#"{"user_id":3,"username":"Ana","text":"salut","ts":9}"#;
        let relu: ChatRecord = serde_json::from_str(avant).unwrap();
        assert!(relu.partie.is_none() && !serde_json::to_string(&relu).unwrap().contains("partie"));
    }
}
