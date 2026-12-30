//! Partage de fichiers : upload authentifié (jeton voix de la session),
//! téléchargement par lien. Stockage plat dans data/files/.
//!
//! Le stock est borné dans les deux dimensions (âge et volume total) et purgé
//! périodiquement : un serveur privé tourne sur un petit VPS, et un disque
//! plein n'emporte pas que le partage de fichiers — le chat n'écrit plus son
//! historique, les comptes ne se sauvegardent plus.
//!
//! Les fichiers se servent **en flux**, avec `Content-Length` et `Range` :
//! vingt personnes qui ouvrent le même clip de 60 Mo ne font pas monter le
//! serveur de 1,2 Go, et un lecteur (ou un téléphone) peut reprendre où il
//! en était.

use std::collections::{HashMap, HashSet};
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rand::RngExt;
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use ki_protocol::{FichierPartage, ServerMsg, UserId};

use crate::history::Partage;
use crate::state::AppState;

/// Taille max d'un fichier : 25 Mo (aligné sur la limite du routeur).
pub const MAX_FILE_SIZE: usize = 25 * 1024 * 1024;

/// Plafond global par défaut : 2 Gio. De quoi tenir des mois d'échanges à
/// trente, sans risquer le disque d'un VPS d'entrée de gamme.
pub const DEFAULT_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Durée de vie par défaut : 30 jours. Un fichier partagé dans le chat sert
/// dans l'heure ; passé un mois, plus personne ne remonte le chercher.
pub const DEFAULT_TTL_DAYS: u64 = 30;

/// Périodicité de la purge. Assez rare pour ne rien coûter, assez fréquente
/// pour qu'un plafond dépassé ne le reste pas une journée entière.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(3600);

/// Bornes du stock de fichiers, réglées par variables d'environnement.
#[derive(Clone, Copy)]
pub struct Quota {
    /// Volume total autorisé dans `data/files/`. 0 = illimité.
    pub max_bytes: u64,
    /// Âge au-delà duquel un fichier est supprimé. 0 = pas de purge par âge.
    pub ttl_days: u64,
}

impl Quota {
    /// Vrai si au moins une des deux bornes est active : inutile de faire
    /// tourner une tâche de fond qui ne supprimerait jamais rien.
    pub fn enabled(&self) -> bool {
        self.max_bytes > 0 || self.ttl_days > 0
    }
}

#[derive(Deserialize)]
pub struct UploadParams {
    name: String,
}

fn files_dir(state: &AppState) -> PathBuf {
    PathBuf::from(&state.data_dir).join("files")
}

/// Un identifiant de fichier neuf : seize caractères hexadécimaux aléatoires.
pub fn nouvel_id() -> String {
    format!("{:016x}", rand::rng().random::<u64>())
}

/// Le type MIME d'un fichier d'après son nom, et s'il se montre dans le
/// navigateur (`inline`) ou se télécharge (`attachment`). Les images, les
/// vidéos et les fiches se lisent sur place — c'est ce qu'un téléphone
/// attend d'un lien vers un clip.
fn type_mime(name: &str) -> (&'static str, bool) {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "mp4" | "m4v" => ("video/mp4", true),
        "mov" => ("video/quicktime", true),
        "webm" => ("video/webm", true),
        "jpg" | "jpeg" => ("image/jpeg", true),
        "png" => ("image/png", true),
        "gif" => ("image/gif", true),
        "webp" => ("image/webp", true),
        "json" => ("application/json", true),
        _ => ("application/octet-stream", false),
    }
}

/// Ne garde que des caractères sûrs pour un nom de fichier.
pub fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').to_string();
    if trimmed.is_empty() {
        "fichier".into()
    } else {
        trimmed.chars().take(120).collect()
    }
}

/// Le nom sous lequel un fichier envoyé est rangé : nettoyé ([`sanitize`]),
/// et jamais celui d'un fichier que le serveur écrit lui-même dans le même
/// dossier.
///
/// Un membre envoyait un fichier nommé `meta.json` : au redémarrage, la
/// fabrique des vidéos le lisait comme **sa** fiche de conversion, avec la
/// source et la sortie que le membre y avait écrites — et supprimait ces
/// deux chemins, où qu'ils soient sur le serveur. Un tel nom est donc
/// préfixé : le fichier reste ce qu'il est, il ne peut plus passer pour une
/// fiche, un poster ou une source.
pub fn nom_d_envoi(name: &str) -> String {
    let nom = sanitize(name);
    if nom_reserve(&nom) {
        format!("fichier-{nom}").chars().take(120).collect()
    } else {
        nom
    }
}

/// Les noms que le serveur pose dans le dossier d'un fichier partagé : les
/// fiches (`meta.json` des vidéos, `export.json` des clips, `protect.json`),
/// le poster, et la source mise de côté le temps d'une conversion
/// (`source.<ext>`). Sans la casse : sous Windows, `META.JSON` est le même
/// fichier.
pub(crate) fn nom_reserve(nom: &str) -> bool {
    let bas = nom.to_lowercase();
    matches!(bas.as_str(), "meta.json" | "export.json" | "protect.json" | "poster.jpg")
        || bas == "source"
        || bas.starts_with("source.")
}

/// Un simple nom de fichier : un seul composant, sans séparateur ni retour
/// au dossier parent. C'est tout ce qu'une fiche a le droit de désigner.
pub(crate) fn nom_simple(nom: &str) -> bool {
    use std::path::Component;
    let mut composants = FsPath::new(nom).components();
    !nom.is_empty()
        && !nom.contains(['/', '\\'])
        && matches!((composants.next(), composants.next()), (Some(Component::Normal(_)), None))
}

/// POST /upload?name=<nom> — corps brut, en-tête x-ki-token = jeton voix (hex).
///
/// La place d'envoi est un extracteur d'en-têtes : axum le passe **avant**
/// de lire le corps. Il vérifie la session et le droit de partager — une
/// permission comme une autre, affichée dans l'éditeur de rôles, donc
/// appliquée — : le corps n'est jamais lu pour un inconnu ni pour un membre
/// sans ce droit, et il est lu sous délai (voir `limites_http`).
pub async fn upload(
    State(state): State<Arc<AppState>>,
    place: crate::limites_http::PlaceEnvoi,
    Query(params): Query<UploadParams>,
    body: Body,
) -> impl IntoResponse {
    let (user_id, username) = (place.user_id, place.username.clone());
    let body = match crate::limites_http::lire_corps(body, MAX_FILE_SIZE).await {
        Ok(b) => b,
        Err(r) => return r.into_response(),
    };
    if body.is_empty() {
        return (StatusCode::BAD_REQUEST, "fichier vide").into_response();
    }

    // Le plafond global se vérifie AVANT d'écrire : accepter puis constater
    // que le disque est plein, c'est arrêter le serveur entier pour un
    // partage de fichier. Le parcours du stock part sur le pool bloquant.
    let max_bytes = state.files_quota.max_bytes;
    if max_bytes > 0 {
        let root = files_dir(&state);
        let used = tokio::task::spawn_blocking(move || used_bytes(&root))
            .await
            .unwrap_or(0);
        if used.saturating_add(body.len() as u64) > max_bytes {
            tracing::warn!("upload refusé : stock plein ({} Mo)", used / (1024 * 1024));
            return (
                StatusCode::INSUFFICIENT_STORAGE,
                "espace de partage saturé sur le serveur — préviens un admin",
            )
                .into_response();
        }
    }

    let name = nom_d_envoi(&params.name);
    let file_id = nouvel_id();
    let dir = files_dir(&state).join(&file_id);
    if let Err(e) = tokio::fs::create_dir_all(&dir).await {
        tracing::error!("création dossier fichiers : {e}");
        return (StatusCode::INTERNAL_SERVER_ERROR, "stockage indisponible").into_response();
    }
    if let Err(e) = tokio::fs::write(dir.join(&name), &body).await {
        tracing::error!("écriture fichier : {e}");
        return (StatusCode::INTERNAL_SERVER_ERROR, "stockage indisponible").into_response();
    }
    tracing::info!(
        "fichier reçu : {name} ({} Ko) de {username} (id {user_id})",
        body.len() / 1024
    );
    noter_envoi(&state, &file_id, user_id, &username);
    // Une vidéo est mise de côté et convertie ; l'adresse rendue est celle
    // du MP4 à venir.
    let url = crate::medias::finaliser(&state, &file_id, &dir, &name);
    Json(serde_json::json!({ "url": url })).into_response()
}

/// GET /files/{id}/{name}
pub async fn download(
    State(state): State<Arc<AppState>>,
    Path((file_id, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> impl IntoResponse {
    // L'identifiant est un hex aléatoire de 16 caractères : on refuse tout
    // autre motif (pas de traversée de chemin possible).
    if file_id.len() != 16 || !file_id.chars().all(|c| c.is_ascii_hexdigit()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let name = sanitize(&name);
    let (mime, en_ligne) = type_mime(&name);
    let disposition = if en_ligne { "inline" } else { "attachment" };
    // Les fichiers partagés d'abord : tout ce qui est dans le dossier.
    let path = files_dir(&state).join(&file_id).join(&name);
    if tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_file()) {
        return servir_fichier(&path, mime, disposition, &name, &headers).await;
    }
    // Puis les clips, par le même chemin — mais pas tout : la source avec
    // ses pistes séparées et le texte du titre restent dans le dossier
    // (`clips::fichier_servable`). L'identifiant est dans l'URL du message,
    // visible de tout le salon : « sans les voix des copains » doit tenir.
    let dossier = crate::clips::dossier(&state).join(&file_id);
    let (d, n) = (dossier.clone(), name.clone());
    let servable = tokio::task::spawn_blocking(move || crate::clips::fichier_servable(&d, &n))
        .await
        .unwrap_or(false);
    if servable {
        return servir_fichier(&dossier.join(&name), mime, disposition, &name, &headers).await;
    }
    StatusCode::NOT_FOUND.into_response()
}

/// Une demande `Range: bytes=a-b` (ou `a-`, ou `-n`) contre un fichier de
/// `total` octets : la tranche `[debut, fin]` à servir. `None` si l'en-tête
/// est absent ou n'est pas une plage d'octets simple (on sert alors tout),
/// `Some(Err(()))` si la plage sort du fichier (416).
pub(crate) fn tranche(range: Option<&str>, total: u64) -> Option<Result<(u64, u64), ()>> {
    let spec = range?.trim().strip_prefix("bytes=")?;
    // Plusieurs plages : on n'en sert qu'une, la première ; c'est permis.
    let premiere = spec.split(',').next()?.trim();
    let (a, b) = premiere.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    if total == 0 {
        return Some(Err(()));
    }
    let plage = match (a.is_empty(), b.is_empty()) {
        // `-n` : les n derniers octets.
        (true, false) => {
            let n: u64 = b.parse().ok()?;
            if n == 0 {
                return Some(Err(()));
            }
            (total.saturating_sub(n), total - 1)
        }
        // `a-` : de a à la fin.
        (false, true) => {
            let debut: u64 = a.parse().ok()?;
            if debut >= total {
                return Some(Err(()));
            }
            (debut, total - 1)
        }
        (false, false) => {
            let (debut, fin): (u64, u64) = (a.parse().ok()?, b.parse().ok()?);
            if debut > fin || debut >= total {
                return Some(Err(()));
            }
            (debut, fin.min(total - 1))
        }
        (true, true) => return None,
    };
    Some(Ok(plage))
}

/// Sert un fichier en flux : `Content-Length`, `Accept-Ranges`, et une
/// tranche (206) si l'on en demande une. Le fichier n'est jamais lu entier
/// en mémoire — un clip de 60 Mo ouvert par vingt spectateurs coûte vingt
/// tampons de 64 Ko, pas 1,2 Go.
pub(crate) async fn servir_fichier(
    path: &FsPath,
    mime: &str,
    disposition: &str,
    nom: &str,
    headers: &HeaderMap,
) -> Response {
    let Ok(mut fichier) = tokio::fs::File::open(path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let total = match fichier.metadata().await {
        Ok(m) if m.is_file() => m.len(),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (statut, debut, fin) = match tranche(range, total) {
        None => (StatusCode::OK, 0, total.saturating_sub(1)),
        Some(Ok((a, b))) => (StatusCode::PARTIAL_CONTENT, a, b),
        Some(Err(())) => {
            return (
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{total}"))],
            )
                .into_response();
        }
    };
    let longueur = if total == 0 { 0 } else { fin - debut + 1 };
    if debut > 0 && fichier.seek(std::io::SeekFrom::Start(debut)).await.is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let flux = tokio_util::io::ReaderStream::with_capacity(fichier.take(longueur), 64 * 1024);
    let mut reponse = Response::builder()
        .status(statut)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, longueur)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(
            header::CONTENT_DISPOSITION,
            format!("{disposition}; filename=\"{nom}\""),
        )
        // La même origine sert la page des portes web, sous `script-src
        // 'self'` : un fichier envoyé par un membre ne doit jamais pouvoir y
        // passer pour un script. Le navigateur ne devine pas le type, et
        // rien de ce qui est servi ici n'exécute quoi que ce soit.
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; img-src 'self'; media-src 'self'; style-src 'unsafe-inline'; sandbox",
        );
    if statut == StatusCode::PARTIAL_CONTENT {
        reponse = reponse.header(header::CONTENT_RANGE, format!("bytes {debut}-{fin}/{total}"));
    }
    reponse
        .body(Body::from_stream(flux))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Un fichier partagé tel qu'il vit sur le disque : la disposition est
/// `data/files/{id}/{nom}`, donc c'est le **dossier** qui est l'unité de
/// suppression — n'effacer que le fichier laisserait un dossier vide par
/// partage, et il en resterait des milliers.
struct Stored {
    dir: PathBuf,
    bytes: u64,
    /// Date du contenu, pas du dossier : sous Windows comme sous Linux, la
    /// date d'un dossier n'est pas fiable après une copie du volume de données.
    modified: SystemTime,
}

/// Inventaire du stock. Un dossier illisible est ignoré plutôt que
/// rapporté : la purge tourne sans surveillance, elle ne doit pas s'arrêter
/// sur un dossier de plus.
fn scan(root: &FsPath) -> Vec<Stored> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut stored = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let mut bytes = 0;
        let mut modified = SystemTime::UNIX_EPOCH;
        let Ok(files) = std::fs::read_dir(&dir) else {
            continue;
        };
        for file in files.flatten() {
            let Ok(meta) = file.metadata() else { continue };
            bytes += meta.len();
            if let Ok(at) = meta.modified() {
                modified = modified.max(at);
            }
        }
        // Dossier vide ou dates illisibles : compté comme neuf. Mieux vaut
        // garder un partage de trop que supprimer celui d'hier.
        if modified == SystemTime::UNIX_EPOCH {
            modified = SystemTime::now();
        }
        stored.push(Stored {
            dir,
            bytes,
            modified,
        });
    }
    stored
}

/// Volume total occupé par le partage de fichiers.
pub fn used_bytes(root: &FsPath) -> u64 {
    scan(root).iter().map(|s| s.bytes).sum()
}

/// Une passe de purge : d'abord ce qui a dépassé le TTL, puis, tant que le
/// plafond global est franchi, le plus ancien. Renvoie (fichiers supprimés,
/// octets libérés).
pub fn sweep(root: &FsPath, quota: Quota) -> (usize, u64) {
    let mut stored = scan(root);
    // Du plus ancien au plus récent : c'est l'ordre dans lequel on sacrifie.
    stored.sort_by_key(|s| s.modified);
    let mut total: u64 = stored.iter().map(|s| s.bytes).sum();
    let deadline = (quota.ttl_days > 0)
        .then(|| SystemTime::now().checked_sub(Duration::from_secs(quota.ttl_days * 86_400)))
        .flatten();

    let (mut removed, mut freed) = (0usize, 0u64);
    for entry in &stored {
        let too_old = deadline.is_some_and(|limit| entry.modified < limit);
        let over_quota = quota.max_bytes > 0 && total > quota.max_bytes;
        // La liste est triée : si celui-ci est assez jeune et que le volume
        // tient, tous les suivants aussi. Rien ne sert d'aller plus loin.
        if !too_old && !over_quota {
            break;
        }
        if let Err(e) = std::fs::remove_dir_all(&entry.dir) {
            tracing::error!("purge de {} impossible : {e}", entry.dir.display());
            continue;
        }
        total -= entry.bytes;
        removed += 1;
        freed += entry.bytes;
    }
    if removed > 0 {
        tracing::info!(
            "purge du partage : {removed} fichier(s) supprimé(s), {} Ko libérés, {} Ko restants",
            freed / 1024,
            total / 1024
        );
    }
    (removed, freed)
}

// ---------------------------------------------------------------------
// L'administration des fichiers (Admin → Fichiers)
// ---------------------------------------------------------------------

/// Une ligne de l'index des envois : qui a déposé quel fichier. Le chat le
/// dit d'ordinaire — le lien part dans un message —, mais pas d'un envoi
/// dont le message n'est jamais parti, ni d'un message supprimé depuis.
#[derive(serde::Serialize, serde::Deserialize)]
struct Envoi {
    id: String,
    user_id: UserId,
    username: String,
}

fn index_envois(data_dir: &str) -> PathBuf {
    PathBuf::from(data_dir).join("envois.jsonl")
}

/// Tient l'ajout d'une ligne à l'index et sa réécriture l'un après l'autre :
/// une ligne ajoutée pendant la réécriture serait perdue.
static VERROU_ENVOIS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// L'index des envois réécrit sans les fichiers partis (purgés, supprimés
/// par un admin) : il gagnait une ligne par envoi, pour toujours. Rend le
/// nombre de lignes retirées.
pub fn compacter_envois(data: &FsPath) -> usize {
    let racine = data.join("files");
    // Sans stock lisible, tout semblerait parti : on ne touche à rien.
    if !racine.is_dir() {
        return 0;
    }
    let chemin = data.join("envois.jsonl");
    let _verrou = VERROU_ENVOIS.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(texte) = std::fs::read_to_string(&chemin) else {
        return 0;
    };
    let mut gardees = String::with_capacity(texte.len());
    let mut retirees = 0;
    for ligne in texte.lines() {
        let vivant = serde_json::from_str::<Envoi>(ligne)
            .is_ok_and(|e| est_un_nom_simple(&e.id) && racine.join(&e.id).is_dir());
        if vivant {
            gardees.push_str(ligne);
            gardees.push('\n');
        } else {
            retirees += 1;
        }
    }
    if retirees == 0 {
        return 0;
    }
    if let Err(e) = crate::store::write_atomic(&chemin, gardees.as_bytes()) {
        tracing::warn!("index des envois non compacté : {e}");
        return 0;
    }
    retirees
}

/// Note qui vient de déposer `file_id`, une ligne à la fin de l'index — sur
/// le pool bloquant, sans faire attendre la réponse. Un index illisible ou
/// perdu ne coûte que des noms d'expéditeurs : on ne s'arrête pas pour lui.
pub fn noter_envoi(state: &AppState, file_id: &str, user_id: UserId, username: &str) {
    let chemin = index_envois(&state.data_dir);
    let Ok(ligne) = serde_json::to_string(&Envoi { id: file_id.to_string(), user_id, username: username.to_string() })
    else {
        return;
    };
    tokio::task::spawn_blocking(move || {
        use std::io::Write as _;
        let _verrou = VERROU_ENVOIS.lock().unwrap_or_else(|e| e.into_inner());
        let ecrit = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&chemin)
            .and_then(|mut f| writeln!(f, "{ligne}"));
        if let Err(e) = ecrit {
            tracing::warn!("index des envois : {e}");
        }
    });
}

/// Un identifiant d'envoi qui ne peut désigner qu'un dossier du stock.
fn est_un_nom_simple(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// L'index relu : l'expéditeur de chaque fichier noté.
fn lire_envois(data_dir: &str) -> std::collections::HashMap<String, (UserId, String)> {
    let Ok(texte) = std::fs::read_to_string(index_envois(data_dir)) else {
        return Default::default();
    };
    texte
        .lines()
        .filter_map(|l| serde_json::from_str::<Envoi>(l).ok())
        .map(|e| (e.id, (e.user_id, e.username)))
        .collect()
}

/// Le genre d'un fichier d'après son nom, pour les filtres de l'administration.
fn genre_de(nom: &str) -> &'static str {
    let bas = nom.to_ascii_lowercase();
    if crate::medias::est_video(&bas) {
        "video"
    } else if [".jpg", ".jpeg", ".png", ".gif", ".webp"].iter().any(|e| bas.ends_with(e)) {
        "image"
    } else {
        "autre"
    }
}

/// Le fichier principal d'un dossier du stock : celui que la fiche d'une
/// vidéo nomme, sinon le plus gros — ni la fiche ni le poster.
fn principal(dir: &FsPath) -> Option<String> {
    if let Ok(texte) = std::fs::read_to_string(dir.join("meta.json")) {
        if let Ok(meta) = serde_json::from_str::<crate::medias::Meta>(&texte) {
            if let Some(sortie) = meta.sortie.filter(|s| nom_simple(s) && dir.join(s).is_file()) {
                return Some(sortie);
            }
        }
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let nom = e.file_name().to_string_lossy().into_owned();
            let taille = e.metadata().ok()?.len();
            (nom != "meta.json" && nom != "poster.jpg").then_some((taille, nom))
        })
        .max()
        .map(|(_, nom)| nom)
}

/// Ce que `voit` laisse voir des fichiers partagés : les partages dans les
/// salons visibles, et les fichiers à taire tout à fait — ceux qui ne sont
/// partagés que dans des salons cachés.
///
/// Sans ce tri, l'onglet Fichiers d'un modérateur montrait le nom, l'auteur,
/// le salon et le lien des captures postées dans un salon privé qu'il ne
/// voit pas — et le lien suffit à les ouvrir.
fn partages_visibles(
    state: &AppState,
    voit: &dyn Fn(ki_protocol::ChannelId) -> bool,
) -> (Vec<ki_protocol::ChannelInfo>, HashMap<String, Vec<Partage>>, HashSet<String>) {
    let (salons, caches): (Vec<_>, Vec<_>) = state.channels.list().into_iter().partition(|c| voit(c.id));
    let ids: Vec<ki_protocol::ChannelId> = salons.iter().map(|c| c.id).collect();
    let partages = state.history.partages_de_fichiers(&state.data_dir, &ids);
    let ids_caches: Vec<ki_protocol::ChannelId> = caches.iter().map(|c| c.id).collect();
    let a_taire = if ids_caches.is_empty() {
        HashSet::new()
    } else {
        state
            .history
            .partages_de_fichiers(&state.data_dir, &ids_caches)
            .into_keys()
            .filter(|id| !partages.contains_key(id))
            .collect()
    };
    (salons, partages, a_taire)
}

/// Les fichiers du stock pour l'administration, du plus récent au plus
/// ancien : ce qu'ils pèsent, qui les a envoyés, où ils sont partagés. La
/// liste tient dans une ligne de protocole — les plus récents d'abord,
/// `tronque` sinon. `voit` dit quels salons le demandeur voit : ce qui n'est
/// partagé qu'ailleurs n'y figure pas. Pour le pool bloquant.
pub fn liste_admin(state: &AppState, voit: &dyn Fn(ki_protocol::ChannelId) -> bool) -> ServerMsg {
    let racine = files_dir(state);
    let envois = lire_envois(&state.data_dir);
    let (salons, partages, a_taire) = partages_visibles(state, voit);
    let nom_salon = |id: ki_protocol::ChannelId| {
        salons.iter().find(|c| c.id == id).map_or_else(|| format!("salon {id}"), |c| c.name.clone())
    };
    let mut stock = scan(&racine);
    let total_octets: u64 = stock.iter().map(|s| s.bytes).sum();
    stock.sort_by_key(|s| std::cmp::Reverse(s.modified));
    let mut fichiers: Vec<FichierPartage> = Vec::new();
    let mut tronque = false;
    for s in &stock {
        let Some(id) = s.dir.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        if !ki_protocol::id_de_fichier_valide(&id) || a_taire.contains(&id) {
            continue;
        }
        if fichiers.len() >= ki_protocol::FICHIERS_LISTE_MAX {
            tronque = true;
            break;
        }
        let nom = principal(&s.dir).unwrap_or_default();
        let messages = partages.get(&id).map(Vec::as_slice).unwrap_or_default();
        let (auteur_id, auteur) = match envois.get(&id) {
            Some((uid, nom)) => (Some(*uid), nom.clone()),
            None => match messages.first() {
                Some(p) => (Some(p.message.user_id), p.auteur.clone()),
                None => (None, String::new()),
            },
        };
        let mut noms_salons: Vec<String> = Vec::new();
        for p in messages {
            let n = nom_salon(p.channel);
            if !noms_salons.contains(&n) && noms_salons.len() < 3 {
                noms_salons.push(n);
            }
        }
        let date_ms = s
            .modified
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        fichiers.push(FichierPartage {
            genre: genre_de(&nom).to_string(),
            chemin: if nom.is_empty() { String::new() } else { format!("/files/{id}/{nom}") },
            id,
            nom,
            octets: s.bytes,
            date_ms,
            auteur,
            auteur_id,
            salons: noms_salons,
            messages: messages.len() as u32,
        });
    }
    // La ligne ne doit jamais dépasser ce que le client accepte : on retire
    // les plus anciens tant qu'elle déborde.
    loop {
        let msg = ServerMsg::AdminFichiers {
            fichiers: fichiers.clone(),
            total_octets,
            plafond_octets: state.files_quota.max_bytes,
            tronque,
        };
        let taille = serde_json::to_string(&msg).map(|s| s.len()).unwrap_or(0);
        if taille <= ki_protocol::MAX_LINE - 8 * 1024 || fichiers.is_empty() {
            return msg;
        }
        let garder = fichiers.len() * 3 / 4;
        fichiers.truncate(garder);
        tronque = true;
    }
}

/// Ce qu'une suppression par l'administration a fait.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct BilanSuppression {
    pub fichiers: usize,
    pub octets: u64,
    pub messages: usize,
}

/// Supprime des fichiers du stock — des identifiants valides seulement, rien
/// d'autre n'y désigne un dossier — et, `avec_messages`, les messages du chat
/// qui les partagent, annoncés à leur salon comme une suppression ordinaire.
/// Comme la liste, la suppression s'arrête à ce que `voit` laisse voir : un
/// fichier partagé seulement dans un salon caché n'est pas touché, et les
/// messages d'un salon caché restent. Pour le pool bloquant.
pub fn supprimer_admin(
    state: &AppState,
    voit: &dyn Fn(ki_protocol::ChannelId) -> bool,
    ids: &[String],
    avec_messages: bool,
) -> BilanSuppression {
    let (_, partages, a_taire) = partages_visibles(state, voit);
    let racine = files_dir(state);
    let mut bilan = BilanSuppression::default();
    for id in ids.iter().filter(|id| ki_protocol::id_de_fichier_valide(id) && !a_taire.contains(*id)) {
        let dir = racine.join(id);
        if dir.is_dir() {
            let octets: u64 = std::fs::read_dir(&dir)
                .map(|it| it.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum())
                .unwrap_or(0);
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => {
                    bilan.fichiers += 1;
                    bilan.octets += octets;
                }
                Err(e) => tracing::error!("suppression de {} impossible : {e}", dir.display()),
            }
        }
        if !avec_messages {
            continue;
        }
        for p in partages.get(id).map(Vec::as_slice).unwrap_or_default() {
            // Un message qui partageait deux fichiers n'est retiré qu'une fois.
            if state.history.delete(p.channel, p.message) {
                bilan.messages += 1;
                state.broadcast(
                    p.channel,
                    None,
                    &ServerMsg::MessageDeleted { channel: p.channel, message: p.message },
                );
                crate::soirees::message_efface(state, p.message);
            }
        }
    }
    bilan
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dossier de travail jetable, propre à chaque test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ki-chat-files-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Dépose un partage de `bytes` octets, daté d'il y a `age`.
    fn plant(root: &FsPath, id: &str, bytes: usize, age: Duration) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("capture.png");
        std::fs::write(&path, vec![0u8; bytes]).unwrap();
        // C'est la date du fichier, et non celle du dossier, qui décide.
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    }

    fn days(n: u64) -> Duration {
        Duration::from_secs(n * 86_400)
    }

    /// L'index des envois perd les lignes des fichiers partis — et celles
    /// qui ne pourraient désigner qu'un chemin hors du stock —, garde les
    /// autres dans l'ordre, et ne touche à rien sans stock lisible.
    #[test]
    fn l_index_des_envois_oublie_les_fichiers_partis() {
        let data = scratch("compacter-envois");
        let ligne = |id: &str| format!(r#"{{"id":"{id}","user_id":1,"username":"a"}}"#);
        let index = [ligne("vivant1"), ligne("parti"), "pas du json".into(), ligne(".."), ligne("vivant2")]
            .join("\n")
            + "\n";
        std::fs::write(data.join("envois.jsonl"), &index).unwrap();
        assert_eq!(compacter_envois(&data), 0, "sans dossier files/, rien ne bouge");

        plant(&data.join("files"), "vivant1", 1, days(0));
        plant(&data.join("files"), "vivant2", 1, days(0));
        assert_eq!(compacter_envois(&data), 3);
        let relu = std::fs::read_to_string(data.join("envois.jsonl")).unwrap();
        assert_eq!(relu, format!("{}\n{}\n", ligne("vivant1"), ligne("vivant2")));
        assert_eq!(compacter_envois(&data), 0, "rien de plus à retirer");
    }

    /// Un fichier envoyé ne prend jamais le nom d'un fichier du serveur : il
    /// passerait pour une fiche de conversion, un poster, une source.
    #[test]
    fn un_envoi_ne_prend_pas_le_nom_d_un_fichier_du_serveur() {
        for (envoye, range) in [
            ("meta.json", "fichier-meta.json"),
            ("META.JSON", "fichier-META.JSON"),
            ("export.json", "fichier-export.json"),
            ("protect.json", "fichier-protect.json"),
            ("poster.jpg", "fichier-poster.jpg"),
            ("source.mp4", "fichier-source.mp4"),
            ("Source.MOV", "fichier-Source.MOV"),
            ("source", "fichier-source"),
            // Le nettoyage d'abord : ce qui devient un nom réservé l'est.
            (".meta.json", "fichier-meta.json"),
        ] {
            assert_eq!(nom_d_envoi(envoye), range, "{envoye}");
        }
        for libre in ["notes.json", "meta.json.txt", "ma-source.mp4", "sources.zip", "poster.png", "capture.png"] {
            assert_eq!(nom_d_envoi(libre), libre);
        }
        assert!(nom_d_envoi(&format!("source.{}", "a".repeat(200))).chars().count() <= 120);
    }

    #[test]
    fn une_fiche_ne_designe_qu_un_simple_nom_de_fichier() {
        for oui in ["clip.mp4", "source.mov", "été 2026.mp4", "a"] {
            assert!(nom_simple(oui), "{oui}");
        }
        for non in [
            "",
            ".",
            "..",
            "../users.json",
            "../../clips/0123456789abcdef/source.mp4",
            "/data/users.json",
            "C:\\Windows\\win.ini",
            "sous/dossier.mp4",
            "sous\\dossier.mp4",
        ] {
            assert!(!nom_simple(non), "{non}");
        }
    }

    #[test]
    fn sweep_removes_whole_folders_past_the_ttl() {
        let root = scratch("ttl");
        plant(&root, "0000000000000001", 4096, days(40));
        plant(&root, "0000000000000002", 4096, days(2));

        let (removed, freed) = sweep(
            &root,
            Quota {
                max_bytes: 0,
                ttl_days: 30,
            },
        );
        assert_eq!(removed, 1);
        assert_eq!(freed, 4096);
        // Le dossier entier part, pas seulement le fichier : sinon il
        // resterait un dossier vide par partage purgé.
        assert!(!root.join("0000000000000001").exists());
        assert!(root.join("0000000000000002").join("capture.png").exists());

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn sweep_evicts_the_oldest_until_it_fits() {
        let root = scratch("quota");
        plant(&root, "000000000000000a", 1000, days(3));
        plant(&root, "000000000000000b", 1000, days(2));
        plant(&root, "000000000000000c", 1000, days(1));

        // 3000 octets pour un plafond de 2500 : le plus ancien seul suffit.
        let (removed, freed) = sweep(
            &root,
            Quota {
                max_bytes: 2500,
                ttl_days: 0,
            },
        );
        assert_eq!((removed, freed), (1, 1000));
        assert!(!root.join("000000000000000a").exists());
        assert!(root.join("000000000000000b").exists());
        assert!(root.join("000000000000000c").exists());
        assert_eq!(used_bytes(&root), 2000);

        // Sous le plafond : une seconde passe ne touche plus à rien.
        assert_eq!(
            sweep(
                &root,
                Quota {
                    max_bytes: 2500,
                    ttl_days: 0
                }
            ),
            (0, 0)
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn une_plage_d_octets_se_lit_et_se_borne() {
        assert_eq!(tranche(None, 100), None);
        assert_eq!(tranche(Some("bytes=0-9"), 100), Some(Ok((0, 9))));
        assert_eq!(tranche(Some("bytes=10-"), 100), Some(Ok((10, 99))));
        assert_eq!(tranche(Some("bytes=-10"), 100), Some(Ok((90, 99))));
        // Une fin au-delà du fichier se ramène au dernier octet.
        assert_eq!(tranche(Some("bytes=90-500"), 100), Some(Ok((90, 99))));
        // Hors du fichier, ou à l'envers : 416.
        assert_eq!(tranche(Some("bytes=100-"), 100), Some(Err(())));
        assert_eq!(tranche(Some("bytes=20-10"), 100), Some(Err(())));
        assert_eq!(tranche(Some("bytes=0-"), 0), Some(Err(())));
        // Pas une plage d'octets : on sert tout.
        assert_eq!(tranche(Some("items=0-9"), 100), None);
        assert_eq!(tranche(Some("bytes=abc"), 100), None);
    }

    /// Le fichier part en flux, avec sa longueur ; une tranche donne un
    /// 206 avec `Content-Range` et juste ces octets-là.
    #[tokio::test]
    async fn un_fichier_se_sert_entier_ou_par_tranche() {
        let root = scratch("flux");
        let chemin = root.join("clip.mp4");
        let contenu: Vec<u8> = (0..=255u8).collect();
        std::fs::write(&chemin, &contenu).unwrap();
        let corps = |r: Response| async move {
            let (parts, body) = r.into_parts();
            let octets = axum::body::to_bytes(body, 1 << 20).await.unwrap();
            (parts.status, parts.headers, octets.to_vec())
        };

        let entier = servir_fichier(&chemin, "video/mp4", "inline", "clip.mp4", &HeaderMap::new()).await;
        let (statut, en_tetes, octets) = corps(entier).await;
        assert_eq!(statut, StatusCode::OK);
        assert_eq!(en_tetes[header::CONTENT_LENGTH], "256");
        assert_eq!(en_tetes[header::ACCEPT_RANGES], "bytes");
        assert_eq!(en_tetes[header::CONTENT_TYPE], "video/mp4");
        assert_eq!(octets, contenu);

        let mut h = HeaderMap::new();
        h.insert(header::RANGE, "bytes=10-19".parse().unwrap());
        let tranche = servir_fichier(&chemin, "video/mp4", "attachment", "x.mp4", &h).await;
        let (statut, en_tetes, octets) = corps(tranche).await;
        assert_eq!(statut, StatusCode::PARTIAL_CONTENT);
        assert_eq!(en_tetes[header::CONTENT_LENGTH], "10");
        assert_eq!(en_tetes[header::CONTENT_RANGE], "bytes 10-19/256");
        assert_eq!(octets, &contenu[10..20]);

        let mut h = HeaderMap::new();
        h.insert(header::RANGE, "bytes=-16".parse().unwrap());
        let fin = servir_fichier(&chemin, "video/mp4", "inline", "x.mp4", &h).await;
        let (statut, _, octets) = corps(fin).await;
        assert_eq!(statut, StatusCode::PARTIAL_CONTENT);
        assert_eq!(octets, &contenu[240..]);

        let mut h = HeaderMap::new();
        h.insert(header::RANGE, "bytes=300-".parse().unwrap());
        let hors = servir_fichier(&chemin, "video/mp4", "inline", "x.mp4", &h).await;
        let (statut, en_tetes, _) = corps(hors).await;
        assert_eq!(statut, StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(en_tetes[header::CONTENT_RANGE], "bytes */256");

        let absent = servir_fichier(&root.join("rien.mp4"), "video/mp4", "inline", "x", &HeaderMap::new()).await;
        assert_eq!(absent.status(), StatusCode::NOT_FOUND);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Sans borne configurée, la purge ne supprime rien — même très vieux.
    #[test]
    fn sweep_keeps_everything_when_unbounded() {
        let root = scratch("illimite");
        plant(&root, "000000000000000f", 2048, days(400));

        let quota = Quota {
            max_bytes: 0,
            ttl_days: 0,
        };
        assert!(!quota.enabled());
        assert_eq!(sweep(&root, quota), (0, 0));
        assert_eq!(used_bytes(&root), 2048);

        std::fs::remove_dir_all(&root).unwrap();
    }
    /// L'administration des fichiers : la liste nomme l'expéditeur (l'index
    /// des envois, sinon l'auteur du message), le genre et les salons ; la
    /// suppression efface le dossier — jamais ce qu'un identifiant de
    /// travers désignerait — et, si on le demande, les messages qui le
    /// partagent.
    #[tokio::test]
    async fn l_administration_liste_et_supprime_les_fichiers() {
        let dir = std::env::temp_dir().join(format!("ki-fichiers-admin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let quota = Quota { max_bytes: 0, ttl_days: 0 };
        let state = AppState::new("changeme".into(), dir.to_str().unwrap(), quota, quota, 512).unwrap();
        let salon = state
            .channels
            .list()
            .into_iter()
            .find(|c| c.kind == ki_protocol::ChannelKind::Text)
            .expect("un salon textuel par défaut");
        let (video, image) = ("0123456789abcdef", "fedcba9876543210");
        let racine = dir.join("files");
        std::fs::create_dir_all(racine.join(video)).unwrap();
        std::fs::write(racine.join(video).join("clip.mp4"), vec![0u8; 3000]).unwrap();
        std::fs::create_dir_all(racine.join(image)).unwrap();
        std::fs::write(racine.join(image).join("photo.png"), vec![0u8; 500]).unwrap();
        // La vidéo est notée à l'index ; l'image, seul son message dit qui.
        noter_envoi(&state, video, 7, "kevin");
        for _ in 0..100 {
            if index_envois(&state.data_dir).exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let dit = |user_id, username: &str, ts, text: String| ki_protocol::ChatRecord {
            user_id,
            username: username.into(),
            text,
            ts,
            ..Default::default()
        };
        state.history.append(salon.id, &dit(7, "kevin", 10, format!("https://x:8080/files/{video}/clip.mp4")));
        state.history.append(salon.id, &dit(8, "lea", 11, format!("/files/{image}/photo.png")));

        let tout = |_| true;
        let ServerMsg::AdminFichiers { fichiers, total_octets, tronque, .. } = liste_admin(&state, &tout) else {
            panic!("pas une liste de fichiers");
        };
        assert_eq!((total_octets, tronque, fichiers.len()), (3500, false, 2));
        let v = fichiers.iter().find(|f| f.id == video).unwrap();
        assert_eq!((v.genre.as_str(), v.auteur.as_str(), v.auteur_id, v.messages), ("video", "kevin", Some(7), 1));
        assert_eq!(v.chemin, format!("/files/{video}/clip.mp4"));
        let i = fichiers.iter().find(|f| f.id == image).unwrap();
        assert_eq!((i.genre.as_str(), i.auteur.as_str(), i.auteur_id), ("image", "lea", Some(8)));
        assert_eq!(i.salons, vec![salon.name.clone()]);

        // La vidéo et son message partent ; l'identifiant piégé, rien.
        let bilan = supprimer_admin(&state, &tout, &[video.to_string(), "../../etc/passwd".into()], true);
        assert_eq!(bilan, BilanSuppression { fichiers: 1, octets: 3000, messages: 1 });
        assert!(!racine.join(video).exists());
        assert!(racine.join(image).exists());
        assert!(state.history.recent(salon.id, 10).iter().all(|r| r.ts != 10), "le message est retiré");
        // Sans les messages : le fichier part, le message reste.
        let bilan = supprimer_admin(&state, &tout, &[image.to_string()], false);
        assert_eq!((bilan.fichiers, bilan.messages), (1, 0));
        assert!(state.history.recent(salon.id, 10).iter().any(|r| r.ts == 11));
    }

    /// Un salon privé ne fuit pas par l'onglet Fichiers : qui ne le voit pas
    /// n'y lit ni le nom, ni l'auteur, ni le lien de ce qui n'a été posté que
    /// là, et ne peut pas le supprimer ; ce qui est aussi partagé dans un
    /// salon visible reste listé, sans le nom du salon caché.
    #[tokio::test]
    async fn les_fichiers_d_un_salon_cache_ne_se_listent_pas() {
        let dir = std::env::temp_dir().join(format!("ki-fichiers-caches-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let quota = Quota { max_bytes: 0, ttl_days: 0 };
        let state = AppState::new("changeme".into(), dir.to_str().unwrap(), quota, quota, 512).unwrap();
        let public = state
            .channels
            .list()
            .into_iter()
            .find(|c| c.kind == ki_protocol::ChannelKind::Text)
            .expect("un salon textuel par défaut");
        let prive = state
            .channels
            .create_with("staff", ki_protocol::ChannelKind::Text, Some(vec![99]), None)
            .unwrap();
        state.history.open_channel(&state.data_dir, prive.id).unwrap();
        let (secret, double) = ("1111111111111111", "2222222222222222");
        let racine = dir.join("files");
        for id in [secret, double] {
            std::fs::create_dir_all(racine.join(id)).unwrap();
            std::fs::write(racine.join(id).join("capture.png"), vec![0u8; 100]).unwrap();
        }
        let dit = |ts, text: String| ki_protocol::ChatRecord {
            user_id: 7,
            username: "kevin".into(),
            text,
            ts,
            ..Default::default()
        };
        state.history.append(prive.id, &dit(10, format!("/files/{secret}/capture.png")));
        state.history.append(prive.id, &dit(11, format!("/files/{double}/capture.png")));
        state.history.append(public.id, &dit(12, format!("/files/{double}/capture.png")));

        let sans_le_prive = |c| c != prive.id;
        let ServerMsg::AdminFichiers { fichiers, .. } = liste_admin(&state, &sans_le_prive) else {
            panic!("pas une liste de fichiers");
        };
        assert_eq!(fichiers.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), vec![double]);
        assert_eq!(fichiers[0].salons, vec![public.name.clone()], "le salon caché n'est pas nommé");
        assert_eq!(fichiers[0].messages, 1);
        // Qui voit tout les a tous les deux.
        let ServerMsg::AdminFichiers { fichiers, .. } = liste_admin(&state, &|_| true) else {
            panic!("pas une liste de fichiers");
        };
        assert_eq!(fichiers.len(), 2);

        // La suppression s'arrête au même endroit : le fichier caché reste,
        // et du fichier double, seul le message visible part.
        let bilan = supprimer_admin(&state, &sans_le_prive, &[secret.to_string(), double.to_string()], true);
        assert_eq!((bilan.fichiers, bilan.messages), (1, 1));
        assert!(racine.join(secret).exists());
        assert!(!racine.join(double).exists());
        assert!(state.history.recent(prive.id, 10).iter().any(|r| r.ts == 11));
    }
}
