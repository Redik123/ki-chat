//! Diagnostics partagés : les clients volontaires téléversent leur journal
//! technique, le serveur l'archive par utilisateur, et un admin le relit à
//! distance — l'outil qui remplace « copie-colle-moi ton journal » quand
//! quelqu'un « a le bug ».
//!
//! # Ce qui transite, et ce qui ne transite jamais
//!
//! Le client n'envoie que du **technique**, et seulement si son utilisateur a
//! coché l'option : journal audio (ouvertures de périphériques, pertes,
//! réouvertures), rapport du docteur, version et système. Jamais le contenu
//! des messages, jamais l'audio. Le serveur n'y ajoute que l'heure de
//! réception : il archive, il n'interprète pas.
//!
//! # Accès
//!
//! - `POST /diag` : le client authentifié (jeton voix, comme l'upload de
//!   fichiers) ajoute des lignes JSONL à son propre dossier.
//! - `GET /diag` et `GET /diag/{fichier}` : lecture, par deux portes — la
//!   session d'un compte ADMINISTRATOR (c'est l'onglet « Diagnostics » du
//!   panneau d'administration), ou le jeton `data/diag.token` généré au
//!   premier démarrage (l'accès hors application, depuis une machine de
//!   confiance ; il ne circule jamais dans le protocole).
//!
//! Le stock est borné par utilisateur (rotation) : les diagnostics racontent
//! les derniers jours, pas l'histoire du monde.

use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use rand::RngExt;

use crate::state::AppState;

/// Taille max d'un lot téléversé : bien assez pour un journal complet
/// (200 événements font ~30 Ko), assez peu pour qu'on ne nous remplisse pas.
pub const MAX_BATCH: usize = 256 * 1024;

/// Au-delà, le fichier bascule en `.old` (une seule génération conservée) :
/// par utilisateur, le stock est donc borné à ~10 Mo.
const ROTATE_BYTES: u64 = 5 * 1024 * 1024;

pub(crate) fn diag_dir(state: &AppState) -> PathBuf {
    PathBuf::from(&state.data_dir).join("diag")
}

/// Une archive que plus personne n'a touchée depuis ce temps est jetée.
const ARCHIVE_AGE_MAX: std::time::Duration = std::time::Duration::from_secs(90 * 24 * 3600);
/// Ce que tout le dossier des diagnostics peut peser : au-delà, les archives
/// les plus anciennes partent d'abord. La rotation ne bornait qu'un fichier
/// par membre et par version, jamais le total.
const DIAG_OCTETS_MAX: u64 = 1024 * 1024 * 1024;

/// Purge le dossier des diagnostics : les archives trop vieilles, puis les
/// plus anciennes tant que le total dépasse [`DIAG_OCTETS_MAX`], puis les
/// dossiers de version devenus vides. Rend le nombre d'archives jetées.
pub fn purger(dir: &std::path::Path) -> usize {
    purger_selon(dir, ARCHIVE_AGE_MAX, DIAG_OCTETS_MAX)
}

fn purger_selon(dir: &std::path::Path, age_max: std::time::Duration, octets_max: u64) -> usize {
    let maintenant = std::time::SystemTime::now();
    let mut archives: Vec<(std::time::SystemTime, u64, PathBuf)> = Vec::new();
    for version in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        for archive in std::fs::read_dir(version.path()).into_iter().flatten().flatten() {
            let Ok(meta) = archive.metadata() else { continue };
            if meta.is_file() {
                let quand = meta.modified().unwrap_or(maintenant);
                archives.push((quand, meta.len(), archive.path()));
            }
        }
    }
    // Les plus anciennes d'abord.
    archives.sort_by_key(|(quand, _, _)| *quand);
    let mut total: u64 = archives.iter().map(|(_, taille, _)| taille).sum();
    let mut jetees = 0;
    for (quand, taille, chemin) in archives {
        let trop_vieille = maintenant.duration_since(quand).is_ok_and(|age| age > age_max);
        if !trop_vieille && total <= octets_max {
            continue;
        }
        if std::fs::remove_file(&chemin).is_ok() {
            total = total.saturating_sub(taille);
            jetees += 1;
        }
    }
    for version in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        // `remove_dir` ne retire qu'un dossier vide : c'est ce qu'on veut.
        let _ = std::fs::remove_dir(version.path());
    }
    jetees
}

/// La version annoncée par le client (en-tête x-ki-version), réduite à un
/// nom de dossier sûr. Les archives sont **classées par version** : c'est
/// l'historique des bugs de chaque livraison, et ce qui permet de purger
/// « tout ce qui date de la 0.1.12 » d'un geste.
fn version_propre(v: Option<&str>) -> String {
    // Une version comme le client les écrit, `0.1.51`, et rien d'autre.
    // L'en-tête est libre : nettoyé seulement, il ouvrait un dossier par
    // valeur envoyée, et la rotation, qui vaut par (membre, version), ne
    // bornait plus rien — un membre remplissait le disque en changeant de
    // « version » à chaque lot.
    let v = v.unwrap_or("").trim();
    let morceaux: Vec<&str> = v.split('.').collect();
    let valide = morceaux.len() == 3
        && morceaux
            .iter()
            .all(|m| (1..=5).contains(&m.len()) && m.bytes().all(|b| b.is_ascii_digit()));
    if valide {
        v.to_string()
    } else {
        "inconnue".into()
    }
}

/// Un segment de chemin est-il une version telle que nous les écrivons ?
/// Tout le reste est refusé : pas de traversée, pas de `..`, pas de vide.
fn segment_version_valide(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 24
        && v != ".."
        && v != "."
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Nom de fichier d'un utilisateur : identifiant + pseudo assaini. C'est
/// l'identifiant qui fait l'unicité, le pseudo n'est là que pour l'humain
/// qui liste le dossier.
fn fichier_de(user_id: u64, username: &str) -> String {
    let propre: String = username
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    format!("{user_id:08}-{propre}.jsonl")
}

/// POST /diag — corps : lignes JSONL, en-tête x-ki-token = jeton voix (hex).
/// Même authentification que l'upload de fichiers : le jeton n'est connu que
/// d'un client connecté, et le serveur retrouve qui il est.
pub async fn upload(
    State(state): State<Arc<AppState>>,
    // Lue dans les en-têtes, avant le corps : un inconnu ne fait rien lire.
    crate::limites_http::Session { user_id, username }: crate::limites_http::Session,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    if body.is_empty() {
        return (StatusCode::BAD_REQUEST, "lot vide").into_response();
    }
    // Un lot toutes les dix minutes au mieux chez un client honnête : six
    // d'un coup (un démarrage, un plantage, une reconnexion), puis un par
    // demi-minute. Sans budget, une boucle remplissait le disque entre deux
    // purges.
    let dans_le_budget = state
        .diag_budget
        .lock()
        .unwrap()
        .entry(user_id)
        .or_insert_with(|| crate::state::TokenBucket::new(1.0 / 30.0, 6.0))
        .take();
    if !dans_le_budget {
        return (StatusCode::TOO_MANY_REQUESTS, "trop de lots de diagnostics — plus tard").into_response();
    }
    // Du texte, rien d'autre : ces fichiers se relisent au pager et se
    // grep-ent. Un client qui envoie du binaire n'est pas notre client.
    let Ok(texte) = std::str::from_utf8(&body) else {
        return (StatusCode::BAD_REQUEST, "le lot doit être du texte UTF-8").into_response();
    };

    let version = version_propre(headers.get("x-ki-version").and_then(|v| v.to_str().ok()));
    let racine = diag_dir(&state);
    let nom_de_fichier = fichier_de(user_id, &username);
    let recu = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    // L'enveloppe du serveur date la réception : les horloges des clients
    // mentent parfois, celle-ci est la nôtre.
    let enveloppe = format!(
        "{{\"type\":\"recu\",\"t\":{recu},\"de\":\"{}\",\"octets\":{}}}\n",
        username.replace('"', "_"),
        body.len()
    );
    let texte = texte.to_owned();

    // Écriture sur le pool bloquant : ce chemin est rare (dix minutes au
    // mieux par client volontaire), mais un write n'a rien à faire sur la
    // boucle qui relaie la voix de tout le monde.
    let resultat = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        let dir = dossier_de_version(&racine, &version);
        let chemin = dir.join(nom_de_fichier);
        std::fs::create_dir_all(&dir)?;
        rotate_si_plein(&chemin)?;
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&chemin)?;
        f.write_all(enveloppe.as_bytes())?;
        f.write_all(texte.as_bytes())?;
        if !texte.ends_with('\n') {
            f.write_all(b"\n")?;
        }
        Ok(())
    })
    .await;
    match resultat {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "archivage indisponible").into_response(),
    }
}

/// Les dossiers de version que les archives peuvent compter. Il y a une
/// release par jour ou presque, et la purge retire les vieilles : au-delà,
/// ce ne sont plus des versions de ki-chat.
const VERSIONS_MAX: usize = 64;

/// Le dossier d'un lot : celui de sa version s'il existe déjà ou s'il reste
/// de la place pour une version de plus, « inconnue » sinon. `version_propre`
/// borne la forme d'une version, pas leur nombre — un quadrillion de
/// dossiers possibles, que la purge (en octets et en âge) ne voyait pas.
fn dossier_de_version(racine: &FsPath, version: &str) -> PathBuf {
    let dir = racine.join(version);
    if dir.is_dir() {
        return dir;
    }
    let deja = std::fs::read_dir(racine).map(|d| d.flatten().filter(|e| e.path().is_dir()).count()).unwrap_or(0);
    if deja >= VERSIONS_MAX {
        racine.join("inconnue")
    } else {
        dir
    }
}

/// Fait tourner le fichier s'il dépasse la borne : l'actuel devient `.old`
/// (en remplaçant la génération précédente), et l'append repart à neuf.
fn rotate_si_plein(chemin: &FsPath) -> std::io::Result<()> {
    let taille = std::fs::metadata(chemin).map(|m| m.len()).unwrap_or(0);
    if taille < ROTATE_BYTES {
        return Ok(());
    }
    let ancien = chemin.with_extension("jsonl.old");
    let _ = std::fs::remove_file(&ancien);
    std::fs::rename(chemin, &ancien)
}

/// Le jeton d'administration : lu depuis `data/diag.token`, généré au premier
/// besoin. Il vit sur le disque du serveur et nulle part ailleurs — le relire
/// demande d'être déjà chez soi sur la machine.
fn jeton_admin(state: &AppState) -> std::io::Result<String> {
    let chemin = PathBuf::from(&state.data_dir).join("diag.token");
    match std::fs::read_to_string(&chemin) {
        Ok(t) if !t.trim().is_empty() => Ok(t.trim().to_string()),
        _ => {
            let neuf = format!("{:032x}", rand::rng().random::<u128>());
            // Lisible du seul compte du serveur : c'est un accès aux
            // journaux de tous les joueurs.
            crate::store::write_atomic_prive(&chemin, neuf.as_bytes())?;
            tracing::info!(
                "jeton d'accès aux diagnostics généré : {}",
                chemin.display()
            );
            Ok(neuf)
        }
    }
}

/// À appeler au démarrage : matérialise le jeton (et sa ligne de journal
/// disant où le lire) sans attendre la première requête.
pub fn init(state: &AppState) {
    if let Err(e) = jeton_admin(state) {
        tracing::warn!("jeton de diagnostics indisponible : {e}");
    }
}

/// L'appelant a-t-il le droit de LIRE les archives ? Deux portes, une par
/// usage : le jeton d'administration du disque (en-tête x-ki-admin — l'accès
/// hors application, curl depuis une machine de confiance), ou la session
/// d'un compte ADMINISTRATOR (en-tête x-ki-token — l'onglet « Diagnostics »
/// du panneau d'administration).
pub(crate) fn lecteur_autorise(state: &AppState, headers: &HeaderMap) -> bool {
    lecteur(state, headers).is_some()
}

/// Qui lit, pour le journal d'audit : le pseudo de l'administrateur dont
/// l'appli s'est authentifiée, ou « jeton de diagnostic » pour qui passe
/// par le jeton de `diag.token`. `None` : personne d'autorisé.
pub(crate) fn lecteur(state: &AppState, headers: &HeaderMap) -> Option<String> {
    let admin = headers.get("x-ki-admin").and_then(|v| v.to_str().ok());
    if let (Some(fourni), Ok(attendu)) = (admin, jeton_admin(state)) {
        if crate::state::secret_eq(fourni, &attendu) {
            return Some("jeton de diagnostic".into());
        }
    }
    let token = headers
        .get("x-ki-token")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| u64::from_str_radix(s, 16).ok());
    let (user_id, pseudo) = token.and_then(|t| state.user_by_voice_token(t))?;
    state.holds(user_id, ki_protocol::perm::ADMINISTRATOR).then_some(pseudo)
}

/// GET /diag — la liste des archives : une ligne par fichier, taille et date.
pub async fn lister(State(state): State<Arc<AppState>>, headers: HeaderMap) -> impl IntoResponse {
    let Some(qui) = lecteur(&state, &headers) else {
        return (StatusCode::UNAUTHORIZED, "accès réservé à l'administration").into_response();
    };
    // Les journaux des membres sont lus : ça se trace. Une entrée par
    // ouverture du panneau — l'appli lit ensuite chaque archive, une à une,
    // et une entrée par archive noierait le journal.
    state.audit.record("diag.lecture", &qui, "", "");
    let dir = diag_dir(&state);
    // Deux niveaux : les dossiers de version, puis les archives des joueurs.
    // Une ligne par archive, « version/fichier », triée — les versions se
    // lisent groupées, l'historique des bugs saute aux yeux.
    let liste = tokio::task::spawn_blocking(move || {
        let Ok(versions) = std::fs::read_dir(&dir) else {
            return String::new();
        };
        let mut lignes: Vec<String> = Vec::new();
        for vdir in versions.flatten() {
            if !vdir.path().is_dir() {
                continue;
            }
            let version = vdir.file_name().to_string_lossy().to_string();
            let Ok(entrees) = std::fs::read_dir(vdir.path()) else {
                continue;
            };
            for e in entrees.flatten() {
                let Ok(meta) = e.metadata() else { continue };
                let age = meta
                    .modified()
                    .ok()
                    .and_then(|m| m.elapsed().ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                lignes.push(format!(
                    "{version}/{}\t{} Ko\til y a {} min",
                    e.file_name().to_string_lossy(),
                    meta.len() / 1024,
                    age / 60
                ));
            }
        }
        lignes.sort();
        lignes.join("\n")
    })
    .await
    .unwrap_or_default();
    (StatusCode::OK, liste).into_response()
}

/// DELETE /diag/{version} — purge toutes les archives d'une version : le
/// grand ménage quand une livraison ancienne n'a plus rien à apprendre.
pub async fn supprimer(
    State(state): State<Arc<AppState>>,
    Path(version): Path<String>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let Some(qui) = lecteur(&state, &headers) else {
        return (StatusCode::UNAUTHORIZED, "accès réservé à l'administration").into_response();
    };
    if !segment_version_valide(&version) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let dir = diag_dir(&state).join(&version);
    match tokio::task::spawn_blocking(move || std::fs::remove_dir_all(&dir)).await {
        Ok(Ok(())) => {
            tracing::info!("diagnostics de la version {version} supprimés");
            state.audit.record("diag.suppression", &qui, &version, "");
            StatusCode::NO_CONTENT.into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(serde::Deserialize)]
pub struct LireParams {
    /// Ne renvoyer que les N derniers octets (borné à 512 Ko) : la page
    /// d'administration débogue le passé récent, pas l'histoire complète.
    tail: Option<u64>,
}

/// GET /diag/{version}/{fichier}[?tail=N] — une archive, en texte brut.
pub async fn lire(
    State(state): State<Arc<AppState>>,
    Path((version, fichier)): Path<(String, String)>,
    axum::extract::Query(params): axum::extract::Query<LireParams>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !lecteur_autorise(&state, &headers) {
        return (StatusCode::UNAUTHORIZED, "accès réservé à l'administration").into_response();
    }
    // Seuls les noms que nous générons passent : pas de traversée de chemin.
    let valide = segment_version_valide(&version)
        && fichier
            .strip_suffix(".jsonl")
            .or_else(|| fichier.strip_suffix(".jsonl.old"))
            .is_some_and(|base| {
                !base.is_empty()
                    && base
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
            });
    if !valide {
        return StatusCode::NOT_FOUND.into_response();
    }
    match tokio::fs::read_to_string(diag_dir(&state).join(&version).join(&fichier)).await {
        Ok(texte) => {
            let texte = match params.tail {
                Some(n) => {
                    let vise = texte.len().saturating_sub(n.min(512 * 1024) as usize);
                    // Découpe à une frontière de caractère : on rend du texte,
                    // pas un début d'UTF-8 tronqué.
                    let debut = (vise..=texte.len())
                        .find(|i| texte.is_char_boundary(*i))
                        .unwrap_or(0);
                    texte[debut..].to_string()
                }
                None => texte,
            };
            (StatusCode::OK, texte).into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Lecture max par archive pour le résumé : la fin suffit — c'est le passé
/// récent qui compte, et le parcours relit tous les fichiers d'un coup.
const RESUME_LECTURE_MAX: u64 = 2 * 1024 * 1024;

/// Ce que le résumé compte dans les archives d'une version : les marqueurs
/// que les clients écrivent, tels quels. Des compteurs indicatifs — une même
/// ligne peut en nourrir plusieurs — mais qui suffisent à dire où ça casse.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct Compte {
    /// Lignes « moteur vocal démarré » : autant de sessions vocales.
    sessions: u64,
    /// Lignes contenant « réouverture » : périphériques perdus puis repris.
    reouvertures: u64,
    /// Lignes contenant « affamé » : la signature du micro tenu par un jeu.
    famines: u64,
    /// Lignes contenant « erreur », quelle qu'elle soit.
    erreurs: u64,
    /// Lignes `"type":"crash"` : les rapports de plantage embarqués.
    crashs: u64,
}

impl Compte {
    fn ajouter(&mut self, autre: &Compte) {
        self.sessions += autre.sessions;
        self.reouvertures += autre.reouvertures;
        self.famines += autre.famines;
        self.erreurs += autre.erreurs;
        self.crashs += autre.crashs;
    }
}

/// Les comptes de chaque archive, gardés tant qu'elle ne change pas (même
/// taille, même date) : le tableau de l'admin se rafraîchit toutes les
/// trente secondes et relisait jusqu'à 2 Mio de chaque archive à chaque
/// fois, alors que la plupart ne bougent pas de la journée.
type DejaComptees = std::collections::HashMap<PathBuf, (u64, std::time::SystemTime, Compte)>;
static DEJA_COMPTEES: std::sync::LazyLock<std::sync::Mutex<DejaComptees>> =
    std::sync::LazyLock::new(Default::default);

/// Les comptes d'une archive : ceux de la dernière lecture si elle n'a pas
/// changé depuis, sinon relus. `vues` reçoit ce qu'on garde pour la
/// prochaine fois.
fn compte_de(chemin: &FsPath, taille: u64, date: Option<std::time::SystemTime>, deja: &mut DejaComptees, vues: &mut DejaComptees) -> Compte {
    let garde = deja.remove(chemin).filter(|(t, d, _)| *t == taille && Some(*d) == date).map(|(_, _, c)| c);
    let compte = garde.unwrap_or_else(|| {
        let mut c = Compte::default();
        if let Ok(texte) = fin_de_fichier(chemin, RESUME_LECTURE_MAX) {
            compter_lignes(&texte, &mut c);
        }
        c
    });
    if let Some(date) = date {
        vues.insert(chemin.to_path_buf(), (taille, date, compte));
    }
    compte
}

fn compter_lignes(texte: &str, c: &mut Compte) {
    for ligne in texte.lines() {
        if ligne.contains("moteur vocal démarré") {
            c.sessions += 1;
        }
        if ligne.contains("réouverture") {
            c.reouvertures += 1;
        }
        if ligne.contains("affamé") {
            c.famines += 1;
        }
        if ligne.contains("erreur") {
            c.erreurs += 1;
        }
        if ligne.contains("\"type\":\"crash\"") {
            c.crashs += 1;
        }
    }
}

/// La fin d'un fichier, bornée à `max` octets. Quand la borne coupe, la
/// première ligne — entamée au milieu — est écartée : une demi-ligne
/// compterait de travers.
fn fin_de_fichier(chemin: &FsPath, max: u64) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(chemin)?;
    let taille = f.metadata()?.len();
    if taille <= max {
        let mut octets = Vec::with_capacity(taille as usize);
        f.read_to_end(&mut octets)?;
        return Ok(String::from_utf8_lossy(&octets).into_owned());
    }
    f.seek(SeekFrom::End(-(max as i64)))?;
    let mut octets = Vec::with_capacity(max as usize);
    f.read_to_end(&mut octets)?;
    let texte = String::from_utf8_lossy(&octets);
    Ok(texte
        .split_once('\n')
        .map(|(_, reste)| reste)
        .unwrap_or("")
        .to_owned())
}

/// Construit le résumé : une ligne tabulée par version, triée, sous une
/// ligne d'en-tête. Vide s'il n'y a aucune archive.
fn resume_versions(dir: &FsPath) -> String {
    let lignes = lignes_resume(dir);
    if lignes.is_empty() {
        return String::new();
    }
    let corps: Vec<String> = lignes
        .iter()
        .map(|l| {
            format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{} Ko",
                l.version, l.joueurs, l.sessions, l.reouvertures, l.famines, l.erreurs, l.crashs, l.taille_ko
            )
        })
        .collect();
    format!(
        "version\tjoueurs\tsessions\tréouvertures\tfamines\terreurs\tcrashs\ttaille\n{}",
        corps.join("\n")
    )
}

/// Une ligne par version, triées : l'effectif et les compteurs qui disent
/// la santé de chaque livraison — la matière du résumé texte et du tableau
/// de bord.
pub(crate) fn lignes_resume(dir: &FsPath) -> Vec<ki_protocol::TableauDiag> {
    let Ok(versions) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut lignes = Vec::new();
    let mut deja = DEJA_COMPTEES.lock().unwrap_or_else(|e| e.into_inner());
    let mut vues = DejaComptees::new();
    for vdir in versions.flatten() {
        if !vdir.path().is_dir() {
            continue;
        }
        let version = vdir.file_name().to_string_lossy().to_string();
        let Ok(entrees) = std::fs::read_dir(vdir.path()) else {
            continue;
        };
        let mut joueurs = 0u64;
        let mut taille = 0u64;
        let mut compte = Compte::default();
        for e in entrees.flatten() {
            // Un joueur = son archive vivante ; la génération `.old` du même
            // joueur nourrit les compteurs et la taille, pas l'effectif.
            if e.file_name().to_string_lossy().ends_with(".jsonl") {
                joueurs += 1;
            }
            let (t, date) = e.metadata().map(|m| (m.len(), m.modified().ok())).unwrap_or((0, None));
            taille += t;
            compte.ajouter(&compte_de(&e.path(), t, date, &mut deja, &mut vues));
        }
        lignes.push(ki_protocol::TableauDiag {
            version,
            joueurs,
            sessions: compte.sessions,
            reouvertures: compte.reouvertures,
            famines: compte.famines,
            erreurs: compte.erreurs,
            crashs: compte.crashs,
            taille_ko: taille / 1024,
        });
    }
    // Ce qui n'a pas été revu (archive supprimée, renommée) s'oublie.
    *deja = vues;
    lignes.sort_by(|a, b| a.version.cmp(&b.version));
    lignes
}

/// GET /diag-resume — l'état des lieux en un écran : une ligne par version,
/// les compteurs qui disent la santé de chaque livraison, avant de plonger
/// dans le détail des archives.
pub async fn resume(State(state): State<Arc<AppState>>, headers: HeaderMap) -> impl IntoResponse {
    if !lecteur_autorise(&state, &headers) {
        return (StatusCode::UNAUTHORIZED, "accès réservé à l'administration").into_response();
    }
    let dir = diag_dir(&state);
    // Le résumé relit la fin de chaque archive : sur le pool bloquant, comme
    // tout ce qui touche au disque — jamais sur la boucle qui relaie la voix.
    let texte = tokio::task::spawn_blocking(move || resume_versions(&dir))
        .await
        .unwrap_or_default();
    let mut texte = if texte.is_empty() {
        "aucune archive de diagnostic pour l'instant".to_string()
    } else {
        texte
    };
    // Et l'état du service VALORANT : le budget HenrikDev se surveille
    // ici, les soirs de pointe — et les soixante dernières requêtes, une
    // par ligne, disent pourquoi on a appelé quand un 429 tombe.
    texte.push_str("\n\n");
    texte.push_str(&state.valorant.compteurs_texte());
    texte.push('\n');
    texte.push_str(&state.valorant.journal_texte());
    // Les deux stocks face à leur plafond : un disque qui se remplit se
    // voit ici avant de se voir ailleurs.
    let stockage = {
        let s = state.clone();
        tokio::task::spawn_blocking(move || crate::clips::resume_stockage(&s))
            .await
            .unwrap_or_default()
    };
    texte.push_str("\n\n");
    texte.push_str(&stockage);
    // Et le bot musique : joué, raté, premier son, et le yt-dlp en service.
    texte.push_str("\n\n");
    texte.push_str(&state.musique.compteurs_texte());
    (StatusCode::OK, texte).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Une archive qui n'a pas bougé n'est pas relue ; une qui grandit
    /// l'est ; une qui disparaît s'oublie.
    #[test]
    fn une_archive_inchangee_garde_ses_comptes() {
        let dir = std::env::temp_dir().join(format!("ki-diag-comptes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let chemin = dir.join("joueur.jsonl");
        std::fs::write(&chemin, "moteur vocal démarré\nune erreur\n").unwrap();
        let lire = |deja: &mut DejaComptees| {
            let m = std::fs::metadata(&chemin).unwrap();
            let mut vues = DejaComptees::new();
            let c = compte_de(&chemin, m.len(), m.modified().ok(), deja, &mut vues);
            *deja = vues;
            c
        };
        let mut deja = DejaComptees::new();
        let premier = lire(&mut deja);
        assert_eq!((premier.sessions, premier.erreurs), (1, 1));
        // Même taille, même date : le compte gardé sert, sans relire. Un
        // compte trafiqué le prouve.
        deja.get_mut(&chemin).unwrap().2.erreurs = 99;
        assert_eq!(lire(&mut deja).erreurs, 99);
        // L'archive grandit : relue.
        std::fs::write(&chemin, "moteur vocal démarré\nune erreur\nune autre erreur\n").unwrap();
        assert_eq!(lire(&mut deja).erreurs, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn le_nom_de_fichier_est_assaini_et_stable() {
        // Les lettres restent (accents compris — is_alphanumeric est Unicode),
        // les séparateurs de chemin deviennent des tirets bas.
        assert_eq!(fichier_de(7, "rédik/../.."), "00000007-rédik______.jsonl");
        assert_eq!(fichier_de(42, "Joueur_1"), "00000042-Joueur_1.jsonl");
        // Le pseudo est borné : un pseudo interminable ne fait pas un chemin
        // interminable.
        assert!(fichier_de(1, &"a".repeat(200)).len() < 60);
    }

    #[test]
    fn la_rotation_garde_une_seule_generation() {
        let dir = std::env::temp_dir().join("ki-chat-diag-rotation");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let chemin = dir.join("00000001-test.jsonl");

        // Sous la borne : rien ne bouge.
        std::fs::write(&chemin, b"petit\n").unwrap();
        rotate_si_plein(&chemin).unwrap();
        assert!(chemin.exists());
        assert!(!chemin.with_extension("jsonl.old").exists());

        // Au-delà : l'actuel devient .old, et un second dépassement remplace
        // la génération précédente au lieu d'en empiler une troisième.
        std::fs::write(&chemin, vec![b'x'; ROTATE_BYTES as usize]).unwrap();
        rotate_si_plein(&chemin).unwrap();
        assert!(!chemin.exists());
        assert!(chemin.with_extension("jsonl.old").exists());
        std::fs::write(&chemin, vec![b'y'; ROTATE_BYTES as usize]).unwrap();
        rotate_si_plein(&chemin).unwrap();
        let vieux = std::fs::read(chemin.with_extension("jsonl.old")).unwrap();
        assert_eq!(vieux[0], b'y');

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn la_version_est_reduite_a_un_dossier_sur() {
        assert_eq!(version_propre(Some("0.1.15")), "0.1.15");
        assert_eq!(version_propre(Some("../../etc")), "inconnue");
        // Tout ce qui n'est pas une version telle que le client l'écrit
        // tombe dans un seul dossier : l'en-tête est libre, et un dossier
        // par valeur envoyée remplissait le disque sans que la rotation,
        // qui vaut par (membre, version), borne rien.
        for libre in ["0.1.15-dev", "v0.1.15", "1.2", "1.2.3.4", "a.b.c", "0.1.123456", " "] {
            assert_eq!(version_propre(Some(libre)), "inconnue", "{libre:?}");
        }
        assert_eq!(version_propre(None), "inconnue");
        assert_eq!(version_propre(Some("")), "inconnue");
        // « .. » filtré reste « .. » : sans ce garde-fou, l'écriture
        // remonterait d'un dossier. Au rebut.
        assert_eq!(version_propre(Some("..")), "inconnue");
        assert_eq!(version_propre(Some("//")), "inconnue");
        // Et côté chemin, seuls nos dossiers passent.
        assert!(segment_version_valide("0.1.15"));
        assert!(segment_version_valide("inconnue"));
    }

    /// Les archives trop vieilles partent, puis les plus anciennes tant que
    /// le dossier dépasse son plafond ; les dossiers vidés aussi.
    #[test]
    fn la_purge_des_diagnostics_borne_l_age_et_la_place() {
        let dir = std::env::temp_dir().join(format!("ki-diag-purge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (version, fichier) in [("0.1.1", "a.jsonl"), ("0.1.2", "b.jsonl"), ("0.1.2", "c.jsonl")] {
            std::fs::create_dir_all(dir.join(version)).unwrap();
            std::fs::write(dir.join(version).join(fichier), vec![b'x'; 1000]).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Rien de trop vieux, rien de trop lourd : rien ne part.
        assert_eq!(purger_selon(&dir, std::time::Duration::from_secs(3600), 10_000), 0);
        // Plafond à 2 500 octets : la plus ancienne part, et son dossier vide.
        assert_eq!(purger_selon(&dir, std::time::Duration::from_secs(3600), 2_500), 1);
        assert!(!dir.join("0.1.1").exists());
        assert!(dir.join("0.1.2").join("b.jsonl").exists());
        // Tout est « trop vieux » à un âge nul : tout part.
        assert_eq!(purger_selon(&dir, std::time::Duration::ZERO, 10_000), 2);
        assert!(!dir.join("0.1.2").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn un_segment_de_version_se_verifie() {
        assert!(segment_version_valide("inconnue"));
        assert!(!segment_version_valide(".."));
        assert!(!segment_version_valide(""));
        assert!(!segment_version_valide("a/b"));
    }

    #[test]
    fn le_resume_compte_par_version_triee() {
        let dir = std::env::temp_dir().join("ki-chat-diag-resume");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("0.1.15")).unwrap();
        std::fs::create_dir_all(dir.join("0.1.14")).unwrap();
        // Deux joueurs sur la 0.1.15 : sessions, réouverture, famine, erreur
        // et un crash se répartissent entre eux.
        std::fs::write(
            dir.join("0.1.15").join("00000001-a.jsonl"),
            "{\"type\":\"journal\",\"t\":1,\"msg\":\"moteur vocal démarré\"}\n\
             {\"type\":\"journal\",\"t\":2,\"msg\":\"micro perdu — réouverture\"}\n\
             {\"type\":\"journal\",\"t\":3,\"msg\":\"flux affamé, bascule proposée\"}\n\
             {\"type\":\"crash\",\"t\":4,\"rapport\":\"panic : boum\"}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("0.1.15").join("00000002-b.jsonl"),
            "{\"type\":\"journal\",\"t\":1,\"msg\":\"moteur vocal démarré\"}\n\
             {\"type\":\"journal\",\"t\":2,\"msg\":\"erreur d'ouverture du micro\"}\n",
        )
        .unwrap();
        // Un seul joueur sur la 0.1.14, mais avec une génération .old : elle
        // nourrit les compteurs, pas l'effectif.
        std::fs::write(
            dir.join("0.1.14").join("00000001-a.jsonl"),
            "{\"type\":\"journal\",\"t\":9,\"msg\":\"moteur vocal démarré\"}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("0.1.14").join("00000001-a.jsonl.old"),
            "{\"type\":\"journal\",\"t\":1,\"msg\":\"erreur ancienne\"}\n",
        )
        .unwrap();

        let resume = resume_versions(&dir);
        let lignes: Vec<&str> = resume.lines().collect();
        assert_eq!(
            lignes.len(),
            3,
            "en-tête + une ligne par version : {resume}"
        );
        assert!(lignes[0].starts_with("version\tjoueurs\tsessions\t"));
        // Triées par version, colonnes : joueurs, sessions, réouvertures,
        // famines, erreurs, crashs.
        assert!(
            lignes[1].starts_with("0.1.14\t1\t1\t0\t0\t1\t0\t"),
            "0.1.14 : {}",
            lignes[1]
        );
        assert!(
            lignes[2].starts_with("0.1.15\t2\t2\t1\t1\t1\t1\t"),
            "0.1.15 : {}",
            lignes[2]
        );

        // Et sans archives du tout, rien — l'appelant mettra les mots.
        let vide = std::env::temp_dir().join("ki-chat-diag-resume-vide");
        let _ = std::fs::remove_dir_all(&vide);
        assert_eq!(resume_versions(&vide), "");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn le_resume_ne_lit_que_des_lignes_entieres_de_la_fin() {
        let dir = std::env::temp_dir().join("ki-chat-diag-resume-fin");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let chemin = dir.join("00000001-a.jsonl");
        std::fs::write(&chemin, "erreur un\nerreur deux\nerreur trois\n").unwrap();

        // Assez de place : tout est lu.
        assert_eq!(
            fin_de_fichier(&chemin, 1024).unwrap(),
            "erreur un\nerreur deux\nerreur trois\n"
        );
        // Borne serrée : la ligne coupée en tête est écartée, seule la fin
        // entière reste — et elle seule compte.
        let fin = fin_de_fichier(&chemin, 18).unwrap();
        assert_eq!(fin, "erreur trois\n");
        let mut c = Compte::default();
        compter_lignes(&fin, &mut c);
        assert_eq!(c.erreurs, 1);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn seuls_nos_noms_de_fichiers_sont_lisibles() {
        // La validation de `lire` : nos noms passent, le reste non.
        let valide = |f: &str| {
            f.strip_suffix(".jsonl")
                .or_else(|| f.strip_suffix(".jsonl.old"))
                .is_some_and(|base| {
                    !base.is_empty()
                        && base
                            .chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
                })
        };
        assert!(valide("00000007-r_dik.jsonl"));
        assert!(valide("00000007-r_dik.jsonl.old"));
        assert!(!valide("../comptes.json"));
        assert!(!valide("00000007/../x.jsonl"));
        assert!(!valide(".jsonl"));
        assert!(!valide("diag.token"));
    }
}
