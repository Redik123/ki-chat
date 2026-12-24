//! Mise à jour automatique depuis les releases GitHub.
//!
//! Au démarrage, l'application demande à GitHub la dernière release publiée
//! et compare son étiquette à sa propre version. Si une version plus récente
//! existe, elle la propose — et ne touche à rien tant que l'utilisateur n'a
//! pas accepté. Un refus vaut pour cette version : on ne redemande qu'à la
//! suivante, pour que « non » veuille dire non plutôt que « pas cette fois ».
//!
//! Le remplacement du binaire en cours d'exécution repose sur une propriété
//! de Windows : on ne peut pas *supprimer* un exécutable chargé, mais on peut
//! le *renommer*. L'ancien est donc écarté sous un autre nom, le nouveau
//! prend sa place, et le résidu est balayé au démarrage suivant — moment où
//! il n'est plus chargé, donc effaçable.
//!
//! Tout se joue à côté de l'exécutable, sans élévation : l'installeur pose
//! l'application dans le profil de l'utilisateur (`%LOCALAPPDATA%`), pas dans
//! `Program Files`, précisément pour qu'elle puisse se remplacer toute seule.
//!
//! Sur macOS, c'est le paquet `ki-chat.app` entier qui est remplacé — la
//! release le livre archivé — par le même jeu de renommages, dans
//! `~/Applications`, où l'installeur le pose pour la même raison. Tout ce qui
//! dépend du système tient dans le module `plateforme`, en bas.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;

/// Nom de l'actif attaché à chaque release, et sa plateforme telle que son
/// manifeste la nomme. Un par plateforme : le client ne regarde que le sien.
/// À côté de l'actif, la release publie `<actif>.manifeste` et sa signature
/// `<actif>.manifeste.sig` (voir [`verifier_manifeste`]) ; la signature
/// détachée de l'actif seul (`<actif>.sig`) reste publiée pour les clients
/// antérieurs à 0.1.52, qui ne connaissent qu'elle.
#[cfg(windows)]
const ASSET: &str = "ki-chat.exe";
#[cfg(windows)]
const PLATEFORME: &str = "windows";
/// macOS : l'application entière, archivée. Un exécutable nu ne suffirait
/// pas — l'icône, l'identité et la demande d'accès au micro vivent dans le
/// paquet `.app`, et c'est lui que le Finder et le Dock connaissent.
#[cfg(target_os = "macos")]
const ASSET: &str = "ki-chat-macos.tar.gz";
#[cfg(target_os = "macos")]
const PLATEFORME: &str = "macos";
/// Pas de release publiée pour les autres systèmes : la vérification
/// conclut « pas d'actif pour moi » et se tait, comme sans réseau.
#[cfg(not(any(windows, target_os = "macos")))]
const ASSET: &str = "ki-chat-linux";
#[cfg(not(any(windows, target_os = "macos")))]
const PLATEFORME: &str = "linux";

/// Clé publique Ed25519 des releases, en hexadécimal (32 octets, 64
/// caractères). Vide = vérification pas encore activée.
///
/// # Pourquoi une signature
///
/// L'application **remplace son propre exécutable**. Jusqu'ici, la seule
/// garantie d'intégrité était TLS jusqu'à GitHub : quiconque obtenait le droit
/// de publier une release — compte compromis, jeton d'action fuité, actif
/// remplacé après coup — exécutait du code arbitraire sur les machines de tout
/// le monde, sans que rien ne s'y oppose. Le contrôle de taille qui existait
/// n'attrape qu'un téléchargement tronqué, pas un binaire hostile.
///
/// La clé **privée** ne vit ni dans le dépôt ni dans l'intégration continue
/// autrement que comme secret ; la publique est gravée ici, dans le binaire
/// déjà installé. Un attaquant qui contrôle les releases ne peut donc pas
/// signer : il ne peut que faire échouer la mise à jour, ce qui se voit.
///
/// # Activation
///
/// **Armée depuis la version 0.1.12.** Tant que cette constante était vide, la
/// vérification s'annonçait absente dans les traces et la mise à jour se
/// poursuivait — l'état d'avant, ni meilleur ni pire. Elle porte désormais la
/// clé publique du dépôt, et toute mise à jour non signée par la privée
/// correspondante est refusée sans rien remplacer.
///
/// La changer, c'est condamner les installations existantes à refuser toutes
/// les mises à jour suivantes : elles portent l'ancienne clé et n'ont aucun
/// moyen d'apprendre la nouvelle. Voir `deploy/SIGNATURE.md`.
const RELEASE_PUBKEY_HEX: &str =
    "a739c476c6515dcb7937489e39753349ba2d878822565352ea8bd2328ba0e345";
/// GitHub refuse les requêtes sans agent identifié.
const AGENT: &str = concat!("ki-chat/", env!("CARGO_PKG_VERSION"));
/// La vérification ne doit pas retarder le démarrage : au-delà, on abandonne
/// silencieusement — une mise à jour ratée n'est pas une panne.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Un exécutable de plus de 200 Mo n'est pas le nôtre.
const MAX_BYTES: u64 = 200 * 1024 * 1024;
/// Inactivité tolérée pendant le téléchargement du binaire.
///
/// Distinct de `TIMEOUT` : trente mégaoctets ne passent pas en dix secondes
/// sur une ligne ordinaire. Ce délai-ci borne le **silence**, pas la durée
/// totale — une connexion lente aboutit, une connexion morte non.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);

/// Version de l'application en cours d'exécution.
pub fn current() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Une release plus récente, telle que sa source (la forge du groupe, ou
/// GitHub en secours) la décrit.
#[derive(Clone)]
pub struct Release {
    /// Étiquette débarrassée de son `v` : `0.2.0`.
    pub version: String,
    /// Notes de version, telles qu'écrites dans la release.
    pub notes: String,
    /// Téléchargement direct de l'exécutable.
    url: String,
    /// Le manifeste signé de l'actif, et sa signature. `None` = la release
    /// n'en publie pas : la mise à jour est alors refusée.
    manifeste_url: Option<String>,
    manifeste_sig_url: Option<String>,
    /// Taille annoncée, pour la barre de progression.
    size: u64,
}

/// Où en est la mise à jour, du point de vue de l'interface.
#[derive(Clone)]
pub enum Status {
    /// Rien à afficher : vérification en cours, déjà à jour, ou refusée.
    Idle,
    /// Une version plus récente attend l'accord de l'utilisateur.
    Available(Release),
    /// Téléchargement en cours.
    Downloading { done: u64, total: u64 },
    /// Binaire remplacé : il ne reste qu'à redémarrer.
    Ready,
    /// Échec, avec de quoi comprendre.
    Failed(String),
}

/// Redémarrage demandé. Un booléen global plutôt qu'un canal : `main` le lit
/// une seule fois, après la fermeture propre de la fenêtre.
static RESTART: AtomicBool = AtomicBool::new(false);

/// Sonde GitHub au démarrage, puis pilote le téléchargement si on l'accepte.
pub struct Updater {
    state: Arc<Mutex<Status>>,
    /// Version que l'utilisateur a refusée, mémorisée d'une session à l'autre.
    skipped: Option<String>,
}

impl Updater {
    /// Lance la vérification en tâche de fond. Ne bloque jamais le démarrage :
    /// l'application s'ouvre pendant que la requête part.
    pub fn start(skipped: Option<String>, ctx: egui::Context) -> Self {
        let state = Arc::new(Mutex::new(Status::Idle));
        // Le ki-chat de test ne se met pas à jour : son exécutable est celui
        // d'une compilation, pas d'une version publiée.
        if crate::essai::actif() {
            return Self { state, skipped };
        }
        plateforme::sweep();
        let slot = state.clone();
        let refused = skipped.clone();
        std::thread::spawn(move || {
            match fetch_latest() {
                Ok(Some(release)) if refused.as_deref() == Some(release.version.as_str()) => {
                    tracing::info!(version = %release.version, "mise à jour déjà refusée");
                }
                Ok(Some(release)) => {
                    tracing::info!(version = %release.version, "mise à jour disponible");
                    *slot.lock().unwrap() = Status::Available(release);
                }
                Ok(None) => tracing::debug!("déjà à jour"),
                // Pas de release publiée, pas de réseau, quota GitHub
                // atteint : rien de tout ça ne justifie d'alerter.
                Err(e) => tracing::info!("vérification des mises à jour : {e:#}"),
            }
            ctx.request_repaint();
        });

        Self { state, skipped }
    }

    /// État courant, pour l'affichage.
    pub fn status(&self) -> Status {
        self.state.lock().unwrap().clone()
    }

    /// Accepte la mise à jour : télécharge puis remplace le binaire.
    pub fn accept(&self, release: &Release, ctx: egui::Context) {
        let state = self.state.clone();
        let release = release.clone();
        *state.lock().unwrap() = Status::Downloading { done: 0, total: release.size };
        std::thread::spawn(move || {
            let outcome = download(&release, &state).and_then(|staged| {
                // Vérifier AVANT d'installer, et effacer le fichier quoi
                // qu'il arrive : un binaire non signé ne doit pas rester à
                // traîner à côté de l'exécutable sous un nom presque
                // identique.
                let verdict =
                    verify(&staged, &release).and_then(|()| plateforme::install(&staged));
                let _ = std::fs::remove_file(&staged);
                verdict
            });
            *state.lock().unwrap() = match outcome {
                Ok(()) => Status::Ready,
                Err(e) => {
                    tracing::warn!("mise à jour : {e:#}");
                    Status::Failed(format!("{e:#}"))
                }
            };
            ctx.request_repaint();
        });
    }

    /// Refuse cette version : on n'en reparle plus.
    pub fn skip(&mut self, version: &str) {
        self.skipped = Some(version.to_string());
        *self.state.lock().unwrap() = Status::Idle;
    }

    /// Ferme le message d'échec sans rien refuser.
    pub fn dismiss(&self) {
        *self.state.lock().unwrap() = Status::Idle;
    }

    /// Version refusée, à persister entre deux sessions.
    pub fn skipped(&self) -> &str {
        self.skipped.as_deref().unwrap_or("")
    }

    /// Page des releases, pour l'utilisateur qui préfère faire à la main.
    pub fn releases_page() -> String {
        ki_core::maj::SOURCES[0].page.to_string()
    }
}

/// Demande le redémarrage. La fenêtre se referme d'abord — eframe enregistre
/// alors les réglages et le moteur audio rend les périphériques — et `main`
/// relance le binaire une fois la boucle sortie.
pub fn request_restart() {
    RESTART.store(true, Ordering::SeqCst);
}

/// Relance l'exécutable si une mise à jour vient d'être installée. Appelé par
/// `main` après la fermeture de la fenêtre. `reduit` : la mise à jour est
/// arrivée pendant qu'on était réduit dans la zone de notification — la
/// nouvelle version y repart (`--reduit`) au lieu de surgir en plein jeu.
pub fn relaunch_if_requested(reduit: bool) {
    // Une seule relance : `main` l'appelle en sortant, et le fil qui
    // surveille une fermeture bloquée aussi (`secours::surveiller_fermeture`).
    if !RESTART.swap(false, Ordering::SeqCst) {
        return;
    }
    match std::env::current_exe().map(std::process::Command::new) {
        Ok(mut cmd) => {
            cmd.args(reduit.then_some(crate::zone::ARG_REDUIT));
            // Le ki-chat de test (`--mcp`) redémarre en ki-chat de test, sur
            // son profil à part : sans ça il s'ouvrirait sur les réglages de
            // l'utilisateur, et se connecterait avec son compte.
            let args: Vec<String> = std::env::args().collect();
            if let Some(essai) = args.iter().find(|a| crate::essai::est_l_argument(a)) {
                cmd.arg(essai);
                cmd.args(args.iter().any(|a| a == crate::instance::ARG_NOUVELLE).then_some(crate::instance::ARG_NOUVELLE));
            }
            if let Err(e) = cmd.spawn() {
                tracing::error!("redémarrage impossible : {e}");
            }
        }
        Err(e) => tracing::error!("exécutable introuvable : {e}"),
    }
}

/// Le client HTTP des mises à jour : HTTPS seulement. GitHub redirige les
/// actifs vers son stockage — ces redirections sont suivies — mais une
/// redirection vers du clair ne le serait plus : ce qui remplace
/// l'exécutable ne passe pas en clair, même avant la vérification.
fn agent_https() -> ureq::AgentBuilder {
    ureq::AgentBuilder::new().https_only(true)
}

/// Interroge les sources dans l'ordre (la forge du groupe, puis GitHub) :
/// la première qui répond fait foi. `Ok(None)` = on est déjà à jour.
fn fetch_latest() -> anyhow::Result<Option<Release>> {
    let mut derniere_erreur = None;
    for source in &ki_core::maj::SOURCES {
        match fetch_depuis(source.api) {
            Ok(trouve) => return Ok(trouve),
            Err(e) => {
                tracing::debug!("mises à jour : {} ne répond pas ({e:#})", source.api);
                derniere_erreur = Some(e);
            }
        }
    }
    Err(derniere_erreur.unwrap_or_else(|| anyhow::anyhow!("aucune source de releases")))
}

/// La dernière release d'une source, si elle est plus récente.
fn fetch_depuis(url: &str) -> anyhow::Result<Option<Release>> {
    let body: serde_json::Value = agent_https()
        .build()
        .get(url)
        .set("User-Agent", AGENT)
        .set("Accept", "application/json")
        .timeout(TIMEOUT)
        .call()?
        .into_json()?;

    // `/releases/latest` écarte déjà brouillons et pré-versions.
    let tag = body["tag_name"].as_str().unwrap_or_default();
    let version = tag.trim_start_matches('v').trim().to_string();
    if version.is_empty() || !newer(&version, current()) {
        return Ok(None);
    }

    let asset = body["assets"]
        .as_array()
        .and_then(|assets| assets.iter().find(|a| a["name"].as_str() == Some(ASSET)))
        .ok_or_else(|| anyhow::anyhow!("release {tag} sans exécutable {ASSET}"))?;
    let url = asset["browser_download_url"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("release {tag} sans lien de téléchargement"))?
        .to_string();
    // GitHub sert ses téléchargements en HTTPS ; on refuse le reste, une
    // redirection en clair suffirait sinon à substituer le binaire.
    anyhow::ensure!(url.starts_with("https://"), "lien de téléchargement non chiffré");

    // Le manifeste et sa signature sont des actifs comme les autres,
    // publiés à côté de l'exécutable.
    let lien_de = |nom: &str| {
        body["assets"]
            .as_array()
            .and_then(|assets| assets.iter().find(|a| a["name"].as_str() == Some(nom)))
            .and_then(|a| a["browser_download_url"].as_str())
            .filter(|u| u.starts_with("https://"))
            .map(str::to_string)
    };
    let manifeste_url = lien_de(&format!("{ASSET}.manifeste"));
    let manifeste_sig_url = lien_de(&format!("{ASSET}.manifeste.sig"));

    Ok(Some(Release {
        version,
        notes: body["body"].as_str().unwrap_or_default().trim().to_string(),
        url,
        manifeste_url,
        manifeste_sig_url,
        size: asset["size"].as_u64().unwrap_or(0),
    }))
}

/// Télécharge le nouvel exécutable à côté de l'ancien — même volume, donc le
/// remplacement se fera par un simple renommage, sans copie ni fenêtre où le
/// fichier serait à moitié écrit.
fn download(release: &Release, state: &Arc<Mutex<Status>>) -> anyhow::Result<PathBuf> {
    let staged = plateforme::staged()?;

    // `DOWNLOAD_TIMEOUT` et non `TIMEOUT` : trente mégaoctets ne passent pas
    // en dix secondes sur une ligne ordinaire. Mais un délai il en faut un —
    // il n'y en avait aucun, et un serveur qui accepte la connexion puis cesse
    // d'envoyer laissait le fil de mise à jour attendre pour toujours.
    let response = agent_https()
        .timeout_connect(TIMEOUT)
        .timeout_read(DOWNLOAD_TIMEOUT)
        .build()
        .get(&release.url)
        .set("User-Agent", AGENT)
        .call()?;
    let total = response
        .header("Content-Length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(release.size);
    anyhow::ensure!(total <= MAX_BYTES, "téléchargement anormalement gros ({total} octets)");

    let mut reader = response.into_reader().take(MAX_BYTES);
    let mut file = std::fs::File::create(&staged)?;
    let mut buffer = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read])?;
        done += read as u64;
        *state.lock().unwrap() = Status::Downloading { done, total };
    }
    file.sync_all()?;
    drop(file);

    // Une connexion coupée en route laisse un exécutable tronqué, qui
    // remplacerait silencieusement un binaire qui marche par un qui plante.
    if total > 0 && done != total {
        let _ = std::fs::remove_file(&staged);
        anyhow::bail!("téléchargement incomplet ({done} sur {total} octets)");
    }

    Ok(staged)
}

/// Vérifie la signature Ed25519 du binaire téléchargé.
///
/// Trois cas, et c'est l'ordre qui compte.
///
/// **Aucune clé compilée** : la vérification n'est pas encore activée sur ce
/// binaire. On le dit et on continue — c'est exactement l'état d'avant, et
/// refuser ici enlèverait toute mise à jour à des gens qui n'y peuvent rien.
///
/// **Clé compilée, signature absente ou fausse** : on refuse. Un attaquant
/// qui contrôle les releases ne peut alors que faire échouer la mise à jour,
/// jamais en substituer une.
///
/// **Clé et signature valides** : on installe.
fn verify(staged: &Path, release: &Release) -> anyhow::Result<()> {
    let Some(pubkey) = release_pubkey()? else {
        tracing::warn!(
            "mise à jour non vérifiée : aucune clé de release n'est gravée dans ce \
             binaire (voir deploy/SIGNATURE.md)"
        );
        return Ok(());
    };

    let (Some(url_manifeste), Some(url_sig)) = (&release.manifeste_url, &release.manifeste_sig_url) else {
        anyhow::bail!("la release ne publie pas de manifeste signé — mise à jour refusée");
    };
    let lire = |url: &str, max: u64| -> anyhow::Result<Vec<u8>> {
        let mut octets = Vec::new();
        agent_https()
            .build()
            .get(url)
            .set("User-Agent", AGENT)
            .timeout(TIMEOUT)
            .call()?
            .into_reader()
            .take(max)
            .read_to_end(&mut octets)?;
        Ok(octets)
    };
    // Un manifeste tient en quelques lignes ; une signature Ed25519 fait 64
    // octets — on lit un peu plus pour distinguer « trop long » de « bon ».
    let manifeste = lire(url_manifeste, 4096)?;
    let signature = parse_signature(&lire(url_sig, 256)?)?;
    let binaire = std::fs::read(staged)?;
    verifier_manifeste(&pubkey, &manifeste, &signature, &release.version, &binaire)?;
    tracing::info!("mise à jour {} : manifeste et signature vérifiés", release.version);
    Ok(())
}

/// Vérifie qu'un actif téléchargé est bien celui que le manifeste signé
/// annonce, **pour cette plateforme et cette version**.
///
/// La signature des seuls octets de l'actif ne liait ni l'un ni l'autre : qui
/// pouvait publier une release — exactement la menace que la signature vise
/// (deploy/SIGNATURE.md) — pouvait resservir une ancienne version signée sous
/// une étiquette neuve, et rouvrir ses failles ; ou renommer l'archive macOS
/// signée en ki-chat.exe : chaque client Windows la vérifiait avec succès,
/// puis remplaçait son exécutable par une archive. Le manifeste lie la
/// plateforme, la version et l'empreinte de l'actif sous une même signature.
fn verifier_manifeste(
    cle: &ed25519_dalek::VerifyingKey,
    manifeste: &[u8],
    signature: &ed25519_dalek::Signature,
    version_attendue: &str,
    actif: &[u8],
) -> anyhow::Result<()> {
    cle.verify_strict(manifeste, signature)
        .map_err(|_| anyhow::anyhow!("signature du manifeste invalide — mise à jour refusée"))?;
    let texte = std::str::from_utf8(manifeste).map_err(|_| anyhow::anyhow!("manifeste illisible"))?;
    let mut lignes = texte.lines();
    anyhow::ensure!(lignes.next() == Some("ki-chat-maj 1"), "manifeste d'un format inconnu");
    let champ = |nom: &str| {
        texte
            .lines()
            .find_map(|l| l.strip_prefix(nom).and_then(|reste| reste.strip_prefix(' ')))
            .map(str::trim)
    };
    anyhow::ensure!(
        champ("plateforme") == Some(PLATEFORME),
        "cette mise à jour est pour une autre plateforme — refusée"
    );
    anyhow::ensure!(
        champ("version") == Some(version_attendue),
        "le manifeste annonce une autre version que la release — refusée"
    );
    use sha2::Digest as _;
    let empreinte: String = sha2::Sha256::digest(actif).iter().map(|b| format!("{b:02x}")).collect();
    anyhow::ensure!(
        champ("sha256") == Some(empreinte.as_str()),
        "le fichier téléchargé n'est pas celui du manifeste — refusé"
    );
    // Et le fichier a bien la forme attendue : un exécutable Windows, une
    // archive gzip. Trois octets de plus contre une erreur de publication.
    #[cfg(windows)]
    anyhow::ensure!(actif.starts_with(b"MZ"), "le fichier téléchargé n'est pas un exécutable Windows");
    #[cfg(target_os = "macos")]
    anyhow::ensure!(actif.starts_with(&[0x1f, 0x8b]), "le fichier téléchargé n'est pas une archive");
    Ok(())
}

/// La clé publique gravée, décodée. `None` = vérification pas encore activée.
fn release_pubkey() -> anyhow::Result<Option<ed25519_dalek::VerifyingKey>> {
    let hex = RELEASE_PUBKEY_HEX.trim();
    if hex.is_empty() {
        return Ok(None);
    }
    let bytes = ki_protocol::hex_decode(hex)
        .ok_or_else(|| anyhow::anyhow!("clé de release illisible (hexadécimal attendu)"))?;
    let bytes: [u8; 32] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("clé de release de longueur inattendue"))?;
    Ok(Some(ed25519_dalek::VerifyingKey::from_bytes(&bytes)?))
}

/// Lit une signature, brute (64 octets) ou en hexadécimal.
///
/// L'hexadécimal est admis parce qu'un fichier de signature finit par passer
/// entre des mains humaines — copié dans un ticket, recollé à la main — et
/// qu'un format lisible évite d'y perdre des octets en chemin.
fn parse_signature(raw: &[u8]) -> anyhow::Result<ed25519_dalek::Signature> {
    if raw.len() == 64 {
        let bytes: [u8; 64] = raw.try_into().expect("longueur vérifiée");
        return Ok(ed25519_dalek::Signature::from_bytes(&bytes));
    }
    let texte = std::str::from_utf8(raw)
        .map_err(|_| anyhow::anyhow!("signature de {} octets, illisible", raw.len()))?
        .trim();
    let bytes = ki_protocol::hex_decode(texte)
        .ok_or_else(|| anyhow::anyhow!("signature ni brute ni hexadécimale"))?;
    let bytes: [u8; 64] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("signature de longueur inattendue"))?;
    Ok(ed25519_dalek::Signature::from_bytes(&bytes))
}

// ---------------------------------------------------------------------
// Ce qui dépend du système : où télécharger, quoi balayer, comment
// remplacer. Trois fonctions, deux versions.
// ---------------------------------------------------------------------

/// Windows (et tout ce qui n'est pas macOS) : l'actif est l'exécutable
/// lui-même, remplacé à côté de lui.
#[cfg(not(target_os = "macos"))]
mod plateforme {
    use std::path::{Path, PathBuf};

    /// Le téléchargement se pose à côté de l'exécutable — même volume, donc
    /// le remplacement sera un simple renommage, sans copie ni fenêtre où
    /// le fichier serait à moitié écrit.
    pub fn staged() -> anyhow::Result<PathBuf> {
        Ok(std::env::current_exe()?.with_extension("new"))
    }

    /// Efface ce qu'une mise à jour a laissé derrière elle : le binaire
    /// écarté, et un téléchargement resté en plan. Au démarrage, plus rien
    /// de tout ça n'est chargé, donc tout est effaçable.
    pub fn sweep() {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let _ = std::fs::remove_file(exe.with_extension("old"));
        let _ = std::fs::remove_file(exe.with_extension("new"));
    }

    /// Met le binaire téléchargé à la place du binaire courant.
    pub fn install(staged: &Path) -> anyhow::Result<()> {
        let exe = std::env::current_exe()?;
        let old = exe.with_extension("old");
        let _ = std::fs::remove_file(&old);

        std::fs::rename(&exe, &old).map_err(|e| {
            anyhow::anyhow!("écriture impossible dans {} : {e}", parent(&exe))
        })?;
        if let Err(e) = std::fs::rename(staged, &exe) {
            // Remettre l'ancien en place : une version dépassée vaut mieux
            // qu'un dossier d'installation sans exécutable.
            let _ = std::fs::rename(&old, &exe);
            anyhow::bail!("remplacement impossible : {e}");
        }
        Ok(())
    }

    /// Dossier d'un chemin, pour les messages d'erreur.
    fn parent(path: &Path) -> String {
        path.parent().unwrap_or(path).display().to_string()
    }
}

/// macOS : l'actif est une archive du paquet `ki-chat.app`, et c'est le
/// paquet entier qui est remplacé, à côté de lui-même.
///
/// Le renommage d'un paquet dont l'exécutable tourne est permis — macOS ne
/// verrouille pas les fichiers ouverts — et l'exécutable en cours continue
/// de vivre sur son ancien inode jusqu'au redémarrage. Le résidu est balayé
/// tout de suite si possible, au démarrage suivant sinon.
#[cfg(target_os = "macos")]
mod plateforme {
    use std::path::{Path, PathBuf};

    /// Le paquet qui contient l'exécutable courant :
    /// `ki-chat.app/Contents/MacOS/ki-chat`, trois niveaux au-dessus.
    ///
    /// Hors d'un paquet (`cargo run`, binaire nu), il n'y a rien à
    /// remplacer proprement : on le dit, et l'utilisateur fait à la main.
    fn bundle() -> anyhow::Result<PathBuf> {
        let exe = std::env::current_exe()?;
        exe.ancestors()
            .nth(3)
            .filter(|p| p.extension().is_some_and(|e| e == "app"))
            .map(Path::to_path_buf)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "l'exécutable ne tourne pas depuis un paquet .app : mise à jour à la main"
                )
            })
    }

    /// `ki-chat.app.download`, à côté du paquet : même volume, donc le
    /// remplacement final sera un renommage.
    pub fn staged() -> anyhow::Result<PathBuf> {
        Ok(bundle()?.with_extension("app.download"))
    }

    pub fn sweep() {
        let Ok(bundle) = bundle() else {
            return;
        };
        let _ = std::fs::remove_dir_all(bundle.with_extension("app.old"));
        let _ = std::fs::remove_dir_all(bundle.with_extension("app.new"));
        let _ = std::fs::remove_file(bundle.with_extension("app.download"));
    }

    /// Déballe l'archive vérifiée à côté du paquet, puis échange les deux.
    pub fn install(staged: &Path) -> anyhow::Result<()> {
        let bundle = bundle()?;
        let fresh = bundle.with_extension("app.new");
        let old = bundle.with_extension("app.old");
        let _ = std::fs::remove_dir_all(&fresh);
        let _ = std::fs::remove_dir_all(&old);

        // `unpack` refuse de lui-même les chemins qui sortiraient du
        // dossier (`..`, absolus) : l'archive a beau être signée, elle est
        // déballée comme si elle ne l'était pas.
        let fichier = std::fs::File::open(staged)?;
        tar::Archive::new(flate2::read::GzDecoder::new(fichier))
            .unpack(&fresh)
            .map_err(|e| anyhow::anyhow!("déballage dans {} : {e}", fresh.display()))?;

        let app = std::fs::read_dir(&fresh)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "app"))
            .ok_or_else(|| anyhow::anyhow!("l'archive ne contient pas d'application"))?;
        anyhow::ensure!(
            app.join("Contents").join("MacOS").join("ki-chat").is_file(),
            "l'archive ne contient pas l'exécutable attendu"
        );

        std::fs::rename(&bundle, &old).map_err(|e| {
            anyhow::anyhow!("écriture impossible dans {} : {e}", parent(&bundle))
        })?;
        if let Err(e) = std::fs::rename(&app, &bundle) {
            // Remettre l'ancien en place : une version dépassée vaut mieux
            // qu'un dossier Applications sans ki-chat.
            let _ = std::fs::rename(&old, &bundle);
            anyhow::bail!("remplacement impossible : {e}");
        }
        // Le ménage, tout de suite si le système le permet ; `sweep` finira
        // au prochain démarrage sinon.
        let _ = std::fs::remove_dir_all(&fresh);
        let _ = std::fs::remove_dir_all(&old);
        Ok(())
    }

    /// Dossier d'un chemin, pour les messages d'erreur.
    fn parent(path: &Path) -> String {
        path.parent().unwrap_or(path).display().to_string()
    }
}

/// `a` est-il strictement postérieur à `b` ?
fn newer(a: &str, b: &str) -> bool {
    parts(a) > parts(b)
}

/// `a` est-elle une version plus récente que `b` ? Une version vide ou
/// illisible compte pour 0.0.0.
pub(crate) fn plus_recente(a: &str, b: &str) -> bool {
    newer(a, b)
}

/// Découpe une version en trois nombres. La comparaison est numérique champ
/// par champ — comparer les chaînes classerait `0.10.0` avant `0.9.0`.
fn parts(version: &str) -> [u32; 3] {
    let mut out = [0u32; 3];
    // Un suffixe de pré-version (`-rc1`) ou de build (`+abc`) ne participe
    // pas à l'ordre : il n'est là que pour les humains.
    let core = version.split(['-', '+']).next().unwrap_or_default();
    for (slot, field) in out.iter_mut().zip(core.split('.')) {
        *slot = field.trim().parse().unwrap_or(0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{newer, parse_signature, verifier_manifeste, PLATEFORME};
    use ed25519_dalek::{Signer, SigningKey};

    /// Le manifeste tel que l'écrit le signeur (`crates/signer`).
    fn manifeste(plateforme: &str, version: &str, actif: &[u8]) -> Vec<u8> {
        use sha2::Digest as _;
        let empreinte: String = sha2::Sha256::digest(actif).iter().map(|b| format!("{b:02x}")).collect();
        format!("ki-chat-maj 1\nplateforme {plateforme}\nversion {version}\nsha256 {empreinte}\n").into_bytes()
    }

    /// L'actif que la plateforme de ce test attend, en-tête compris.
    fn actif() -> Vec<u8> {
        if cfg!(windows) {
            b"MZ\x90\x00 un executable imaginaire".to_vec()
        } else {
            b"\x1f\x8b\x08 une archive imaginaire".to_vec()
        }
    }

    /// Ce que le manifeste lie : la plateforme, la version et l'empreinte.
    /// Une ancienne version resservie sous une étiquette neuve, l'actif d'une
    /// autre plateforme, un fichier substitué : tout est refusé.
    #[test]
    fn le_manifeste_lie_plateforme_version_et_empreinte() {
        let cle = cle();
        let publique = cle.verifying_key();
        let actif = actif();
        let bon = manifeste(PLATEFORME, "0.1.60", &actif);
        let sig = cle.sign(&bon);
        assert!(verifier_manifeste(&publique, &bon, &sig, "0.1.60", &actif).is_ok());
        // Une ancienne version signée, sous l'étiquette d'une neuve.
        let ancien = manifeste(PLATEFORME, "0.1.30", &actif);
        let sig_ancien = cle.sign(&ancien);
        assert!(verifier_manifeste(&publique, &ancien, &sig_ancien, "0.1.60", &actif).is_err());
        // L'actif d'une autre plateforme.
        let ailleurs = manifeste("autre", "0.1.60", &actif);
        let sig_ailleurs = cle.sign(&ailleurs);
        assert!(verifier_manifeste(&publique, &ailleurs, &sig_ailleurs, "0.1.60", &actif).is_err());
        // Un fichier substitué après coup.
        let mut autre = actif.clone();
        autre.push(0);
        assert!(verifier_manifeste(&publique, &bon, &sig, "0.1.60", &autre).is_err());
        // Un manifeste retouché : la signature ne tient plus.
        let mut retouche = bon.clone();
        retouche[20] ^= 1;
        assert!(verifier_manifeste(&publique, &retouche, &sig, "0.1.60", &actif).is_err());
        // Et la signature d'un binaire ne vaut pas pour un manifeste.
        let sig_binaire = cle.sign(&actif);
        assert!(verifier_manifeste(&publique, &bon, &sig_binaire, "0.1.60", &actif).is_err());
    }

    /// Un catalogue de modules bien signé n'est pas une mise à jour : sans
    /// cela, l'exécutable RustDesk qu'il annonce — qui commence lui aussi
    /// par `MZ` — pourrait remplacer ki-chat.exe.
    #[test]
    fn un_catalogue_de_modules_signe_n_est_pas_une_mise_a_jour() {
        let cle = cle();
        let actif = actif();
        let catalogue = format!(
            "{}\nserie 1\n\nmodule rustdesk\nplateforme {PLATEFORME}\nversion 0.1.60\n\
             url https://exemple.org/rustdesk.exe\ntaille {}\nsha256 {}\n",
            ki_modules::ENTETE,
            actif.len(),
            ki_modules::empreinte(&actif)
        );
        let sig = cle.sign(catalogue.as_bytes());
        assert!(verifier_manifeste(&cle.verifying_key(), catalogue.as_bytes(), &sig, "0.1.60", &actif).is_err());
    }

    /// La clé qui vérifie les catalogues est celle des mises à jour.
    #[test]
    fn la_cle_des_catalogues_est_celle_des_releases() {
        assert_eq!(ki_modules::CLE_RELEASES_HEX, super::RELEASE_PUBKEY_HEX);
        assert_eq!(ki_modules::CLE_RELEASES_HEX, ki_core::maj::CLE_RELEASES_HEX);
    }

    /// Une clé de test, fixe : un test qui tire au sort n'échoue qu'une fois
    /// sur mille et personne ne sait pourquoi.
    fn cle() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    /// Le contrat qui compte : ce que signe la chaîne de publication, le
    /// client l'accepte — et rien d'autre.
    ///
    /// Le vérificateur et le signeur (`crates/signer`) partagent la même
    /// version d'`ed25519-dalek`, dans le même `Cargo.lock` ; ce test le
    /// vérifie sur les deux formats de signature que le signeur peut produire.
    #[test]
    fn une_signature_valide_passe_une_alteration_non() {
        let cle = cle();
        let binaire = b"MZ\x90\x00 un executable imaginaire";
        let signature = cle.sign(binaire);
        let publique = cle.verifying_key();

        // Format hexadécimal — celui qu'écrit le signeur.
        let hex: String = signature.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
        let relue = parse_signature(hex.as_bytes()).expect("hexadécimal accepté");
        assert!(publique.verify_strict(binaire, &relue).is_ok());

        // Format brut — accepté aussi, pour ne pas dépendre d'un
        // copier-coller qui aurait transformé le fichier.
        let brute = parse_signature(&signature.to_bytes()).expect("brut accepté");
        assert!(publique.verify_strict(binaire, &brute).is_ok());

        // Un octet changé dans le binaire, et c'est fini.
        let mut altere = binaire.to_vec();
        altere[3] ^= 0x01;
        assert!(
            publique.verify_strict(&altere, &relue).is_err(),
            "un binaire modifié ne doit jamais passer"
        );

        // Une autre clé ne signe pas pour nous.
        let intrus = SigningKey::from_bytes(&[9u8; 32]);
        let usurpee = intrus.sign(binaire);
        assert!(publique.verify_strict(binaire, &usurpee).is_err());
    }

    /// Ce qu'on peut recevoir de travers : tronqué, vide, ou pas de
    /// l'hexadécimal du tout. Aucun de ces cas ne doit passer pour valide.
    #[test]
    fn une_signature_mal_formee_est_refusee() {
        assert!(parse_signature(b"").is_err());
        assert!(parse_signature(b"pas de l'hexadecimal").is_err());
        // 63 caractères : un de moins qu'une moitié de signature.
        assert!(parse_signature("ab".repeat(31).as_bytes()).is_err());
        // 65 octets bruts : un de trop.
        assert!(parse_signature(&[0u8; 65]).is_err());
    }

    #[test]
    fn ordre_numerique_pas_lexicographique() {
        assert!(newer("0.10.0", "0.9.0"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(newer("0.1.1", "0.1.0"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0", "0.2.0"));
    }

    #[test]
    fn suffixes_et_champs_manquants_tolérés() {
        assert!(newer("0.2", "0.1.9"));
        assert!(!newer("0.1.0-rc1", "0.1.0"));
        assert!(newer("0.2.0+build7", "0.1.0"));
        assert!(!newer("", "0.1.0"));
    }
}
