//! Le gestionnaire de modules : installer, mettre à jour, revenir en arrière
//! et désinstaller les programmes que le catalogue signé de son serveur
//! propose (PLAN.md, « Le gestionnaire de modules ») : RustDesk pour l'aide
//! à distance, KI Studio, et Horizon avec le pack KI du serveur Minecraft
//! du groupe (`horizon.rs`), et VB-CABLE, le câble audio virtuel
//! (`cable.rs`). Chacun a son [`Genre`], qui dit ce que ki-chat en fait.
//!
//! # Sur le disque
//!
//! ```text
//! %LOCALAPPDATA%\ki-chat\modules\
//!   rustdesk\
//!     1.5.3\rustdesk.exe
//!     1.5.4\rustdesk.exe
//!     actuelle      « 1.5.4 »
//!     precedente    « 1.5.3 »
//! ```
//!
//! Dans le profil, sans droits d'administrateur, comme ki-chat lui-même —
//! sauf le pilote de VB-CABLE, que son propre programme installe avec
//! l'accord que Windows demande. Une
//! version s'installe dans son propre dossier, puis `actuelle` bascule d'un
//! coup : un téléchargement raté ou refusé ne touche jamais à ce qui marche,
//! et la version d'avant reste là pour revenir en arrière.
//!
//! # Ce qui est vérifié
//!
//! Le catalogue : sa signature, avec la clé gravée dans ce binaire, et sa
//! série, jamais plus basse que la dernière vue sur ce serveur. Le fichier :
//! sa taille exacte (le téléchargement s'arrête net au-delà), son empreinte
//! SHA-256, et sa forme (un exécutable Windows commence par `MZ`, le pack KI
//! par son en-tête ; chaque mod du pack a lui aussi sa taille et son
//! empreinte, dans le pack). Un échec, quel qu'il soit, est dit, et rien de
//! ce qui est installé ne bouge.
//!
//! Un module que ce ki-chat ne connaît pas (ajouté au catalogue pour une
//! version plus récente) n'est pas montré : chaque module a besoin de son
//! intégration, écrite ici.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use ki_modules::{Catalogue, Entree};
use ki_protocol::CatalogueSigne;

/// Un module que ce ki-chat sait installer et intégrer.
pub(crate) struct ModuleConnu {
    /// Son identifiant dans le catalogue, et le nom de son dossier.
    pub(crate) id: &'static str,
    pub(crate) nom: &'static str,
    pub(crate) description: &'static str,
    /// Le nom du fichier installé, quel que soit celui de l'actif publié.
    pub(crate) fichier: &'static str,
    pub(crate) genre: Genre,
}

/// Ce qu'est un module, et donc ce que ki-chat en fait une fois vérifié.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Genre {
    /// Un programme qu'une autre partie de ki-chat lance : RustDesk, par
    /// l'aide à distance.
    Outil,
    /// Un programme à ouvrir d'ici : KI Studio.
    Application,
    /// Le programme d'installation d'un logiciel qui se met ensuite à jour
    /// tout seul : le lanceur d'Horizon. Lancé une fois, sans fenêtre, puis
    /// effacé ; ce qui compte ensuite, c'est le logiciel installé sur le PC.
    Installateur,
    /// Le pack KI d'Horizon : une liste de mods ([`crate::horizon`]),
    /// téléchargés avec lui puis posés dans une instance du lanceur.
    PackHorizon,
    /// Un pilote de Windows, dans son paquet officiel : VB-CABLE
    /// ([`crate::cable`]). Le paquet est gardé et déballé ici ; c'est son
    /// propre programme, ouvert d'ici, qui installe et désinstalle.
    Pilote,
    /// Des données qu'une partie de ki-chat lit : les voix IA, chargées par
    /// le changeur ([`crate::voix_ia`]).
    Donnees,
}

pub(crate) const CONNUS: &[ModuleConnu] = &[
    ModuleConnu {
        id: "rustdesk",
        nom: "RustDesk",
        description: "La prise en main à distance : un membre du groupe peut te dépanner, \
                      avec ton accord à chaque fois.",
        fichier: "rustdesk.exe",
        genre: Genre::Outil,
    },
    ModuleConnu {
        id: "ki-studio",
        nom: "KI Studio",
        description: "Le studio de musique du groupe : pistes, instruments, effets, et le montage \
                      vidéo. Logiciel libre (GPLv3), son code : git.baws.fun/Drion/ki-studio.",
        fichier: "ki-studio.exe",
        genre: Genre::Application,
    },
    ModuleConnu {
        id: crate::horizon::MODULE_LANCEUR,
        nom: "Horizon",
        description: "Minecraft réécrit en Rust, avec son propre lanceur. Il faut un compte \
                      Microsoft qui possède Minecraft: Java Edition.",
        fichier: "horizon-launcher-setup.exe",
        genre: Genre::Installateur,
    },
    ModuleConnu {
        id: crate::horizon::MODULE_PACK,
        nom: "Pack KI pour Horizon",
        description: "Les mods du serveur du groupe, la version du jeu qui va avec, et le serveur \
                      dans ta liste : dans une instance à part, tes autres mondes ne bougent pas.",
        fichier: crate::horizon::FICHIER_PACK,
        genre: Genre::PackHorizon,
    },
    ModuleConnu {
        id: crate::cable::MODULE,
        nom: "VB-CABLE",
        description: "Un câble audio virtuel : ce que ki-chat y envoie, un jeu le reçoit comme un micro \
                      (page Ma voix). Un pilote de VB-Audio (www.vb-cable.com), un « donationware » : \
                      il est gratuit, et toute participation est la bienvenue chez eux.",
        fichier: crate::cable::FICHIER,
        genre: Genre::Pilote,
    },
    ModuleConnu {
        id: crate::voix_ia::MODULE,
        nom: "Voix IA",
        description: "D'autres voix pour le changeur, refaites par un réseau de neurones sur ton PC. Ça \
                      demande du processeur : ki-chat mesure le tien et te le dit. Une fois installé, \
                      choisis ta voix dans la page Ma voix. Modèle Beatrice (Project Beatrice, licence \
                      MIT), appris sur des livres audio lus par des bénévoles (LibriVox).",
        fichier: crate::voix_ia::FICHIER,
        genre: Genre::Donnees,
    },
];

/// Une page web du groupe, montrée avec les modules et ouverte dans le
/// navigateur. Rien à télécharger ni à vérifier : elle n'a pas sa place
/// dans le catalogue signé, et son adresse vit ici (en changer demande une
/// version de ki-chat).
pub(crate) struct PageWeb {
    pub(crate) nom: &'static str,
    pub(crate) description: &'static str,
    pub(crate) adresse: &'static str,
}

pub(crate) const PAGES: &[PageWeb] = &[PageWeb {
    nom: "PairDrop",
    description: "Envoie des fichiers d'un appareil à l'autre, même les gros : PC, téléphone, iPhone. \
                  Ils vont en direct, chiffrés, et ne sont gardés nulle part. Une page web, rien à installer.",
    adresse: "https://paire.baws.fun/",
}];

pub(crate) fn connu(id: &str) -> Option<&'static ModuleConnu> {
    CONNUS.iter().find(|m| m.id == id)
}

/// Un programme de ce nom tourne-t-il sur ce PC ?
#[cfg(windows)]
pub(crate) fn processus_en_marche(exe: &str) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    // SAFETY : l'instantané est fermé à la fin, et chaque entrée lue dans
    // une structure dont la taille est donnée à Windows.
    unsafe {
        let Ok(cliche) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entree = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut encore = Process32FirstW(cliche, &mut entree).is_ok();
        let mut trouve = false;
        while encore && !trouve {
            let fin = entree.szExeFile.iter().position(|&c| c == 0).unwrap_or(entree.szExeFile.len());
            trouve = String::from_utf16_lossy(&entree.szExeFile[..fin]).eq_ignore_ascii_case(exe);
            encore = Process32NextW(cliche, &mut entree).is_ok();
        }
        let _ = CloseHandle(cliche);
        trouve
    }
}

#[cfg(not(windows))]
pub(crate) fn processus_en_marche(_exe: &str) -> bool {
    false
}

/// La plateforme de ce ki-chat, telle que le catalogue la nomme.
#[cfg(windows)]
pub(crate) const PLATEFORME: &str = "windows";
#[cfg(target_os = "macos")]
pub(crate) const PLATEFORME: &str = "macos";
#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) const PLATEFORME: &str = "linux";

/// Les modules ne s'installent encore que sous Windows (PLAN.md, étape 4
/// pour macOS : un `.dmg` à monter, des autorisations à guider).
pub(crate) const PRIS_EN_CHARGE: bool = cfg!(windows);

/// GitHub et les autres refusent les requêtes sans agent identifié.
const AGENT: &str = concat!("ki-chat/", env!("CARGO_PKG_VERSION"));

/// Où vivent les modules. Le ki-chat de test (`--mcp`) a les siens, à part.
pub(crate) fn racine() -> Option<PathBuf> {
    #[cfg(all(debug_assertions, windows))]
    if crate::mcp::demande() {
        return Some(std::env::temp_dir().join("ki-chat-mcp").join("modules"));
    }
    let base = match std::env::var_os("LOCALAPPDATA") {
        Some(local) => PathBuf::from(local).join("ki-chat"),
        None => eframe::storage_dir("ki-chat")?,
    };
    Some(base.join("modules"))
}

// ---------------------------------------------------------------------
// Le disque : des fonctions sur une racine donnée, essayées par les tests
// dans un dossier temporaire.
// ---------------------------------------------------------------------

/// Ce qui est installé d'un module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Installe {
    pub(crate) version: String,
    /// La version d'avant, gardée pour revenir en arrière.
    pub(crate) precedente: Option<String>,
}

/// Une version lue dans `actuelle` ou `precedente` — avec les mêmes règles
/// que dans le catalogue, puisqu'elle finit en nom de dossier.
fn lire_version(fichier: &Path) -> Option<String> {
    let texte = std::fs::read_to_string(fichier).ok()?;
    let version = texte.trim();
    let bonne = !version.is_empty()
        && version.len() <= 32
        && version.starts_with(|c: char| c.is_ascii_digit())
        && version.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'))
        && !version.contains("..");
    bonne.then(|| version.to_string())
}

/// Ce qui est installé de ce module, s'il l'est : une version dont le
/// fichier est bien là.
pub(crate) fn installe(racine: &Path, module: &ModuleConnu) -> Option<Installe> {
    let dossier = racine.join(module.id);
    let version = lire_version(&dossier.join("actuelle"))?;
    if !dossier.join(&version).join(module.fichier).is_file() {
        return None;
    }
    let precedente = lire_version(&dossier.join("precedente"))
        .filter(|p| *p != version && dossier.join(p).join(module.fichier).is_file());
    Some(Installe { version, precedente })
}

/// Écrit un petit fichier d'un coup : à côté, puis renommé par-dessus.
pub(crate) fn ecrire_atomique(chemin: &Path, contenu: &[u8]) -> std::io::Result<()> {
    let provisoire = chemin.with_extension("ecriture");
    std::fs::write(&provisoire, contenu)?;
    std::fs::rename(&provisoire, chemin)
}

/// Fait de `version` la version utilisée, et de l'ancienne la précédente.
fn basculer(dossier: &Path, version: &str) -> std::io::Result<()> {
    // `precedente` d'abord : une coupure entre les deux écritures laisse une
    // précédente de trop, jamais une actuelle qui pointe dans le vide.
    if let Some(avant) = lire_version(&dossier.join("actuelle")).filter(|a| a != version) {
        ecrire_atomique(&dossier.join("precedente"), avant.as_bytes())?;
    }
    ecrire_atomique(&dossier.join("actuelle"), version.as_bytes())
}

/// Efface ce qui n'est ni l'actuelle ni la précédente : les versions plus
/// anciennes, les téléchargements restés en plan. Ce qui résiste (un
/// fichier encore ouvert) attendra le prochain passage. Ce que le pack KI a
/// posé dans Horizon (`applique`) reste.
fn nettoyer(dossier: &Path) {
    let garder: Vec<String> =
        ["actuelle", "precedente"].iter().filter_map(|f| lire_version(&dossier.join(f))).collect();
    let Ok(entrees) = std::fs::read_dir(dossier) else { return };
    for entree in entrees.flatten() {
        let nom = entree.file_name().to_string_lossy().into_owned();
        if nom == "actuelle" || nom == "precedente" || nom == crate::horizon::FICHIER_APPLIQUE || garder.contains(&nom) {
            continue;
        }
        let chemin = entree.path();
        let _ = if chemin.is_dir() { std::fs::remove_dir_all(&chemin) } else { std::fs::remove_file(&chemin) };
    }
}

/// Le fichier a-t-il cette taille et cette empreinte ? Rend ses premiers
/// octets, pour en juger la forme.
pub(crate) fn verifier_empreinte(chemin: &Path, taille_annoncee: u64, sha256: &str) -> anyhow::Result<Vec<u8>> {
    use sha2::Digest as _;
    const DEBUT: usize = 32;
    let taille = std::fs::metadata(chemin)?.len();
    anyhow::ensure!(
        taille == taille_annoncee,
        "le fichier fait {taille} octets, le catalogue en annonce {taille_annoncee} — refusé"
    );
    let mut fichier = std::fs::File::open(chemin)?;
    let mut hachage = sha2::Sha256::new();
    let mut tampon = vec![0u8; 64 * 1024];
    let mut debut = Vec::new();
    loop {
        let lu = fichier.read(&mut tampon)?;
        if lu == 0 {
            break;
        }
        if debut.len() < DEBUT {
            debut.extend_from_slice(&tampon[..lu.min(DEBUT - debut.len())]);
        }
        hachage.update(&tampon[..lu]);
    }
    anyhow::ensure!(
        ki_modules::en_hex(&hachage.finalize()) == sha256,
        "le fichier n'est pas celui du catalogue (empreinte différente) — refusé"
    );
    Ok(debut)
}

/// Le fichier a-t-il la taille, l'empreinte et la forme que le catalogue
/// annonce ? La forme dépend du genre : un exécutable Windows commence par
/// `MZ`, un pack KI par son en-tête.
fn verifier_fichier(chemin: &Path, entree: &Entree, genre: Genre) -> anyhow::Result<()> {
    let debut = verifier_empreinte(chemin, entree.taille, &entree.sha256)?;
    match genre {
        Genre::PackHorizon => anyhow::ensure!(
            debut.starts_with(crate::horizon::ENTETE_PACK.as_bytes()),
            "le fichier n'est pas un pack KI pour Horizon — refusé"
        ),
        Genre::Outil | Genre::Application | Genre::Installateur => {
            #[cfg(windows)]
            anyhow::ensure!(debut.starts_with(b"MZ"), "le fichier n'est pas un exécutable Windows — refusé");
        }
        Genre::Pilote => anyhow::ensure!(
            debut.starts_with(b"PK\x03\x04"),
            "le fichier n'est pas le paquet d'un pilote — refusé"
        ),
        Genre::Donnees => anyhow::ensure!(
            debut.starts_with(crate::voix_ia::ENTETE),
            "le fichier n'est pas un fichier de voix — refusé"
        ),
    }
    Ok(())
}

/// Cette version est-elle déjà là, intacte ? Revenir à une version gardée
/// ne la retélécharge pas. Pour le pack KI, ses mods aussi.
fn deja_la(racine: &Path, module: &ModuleConnu, entree: &Entree) -> bool {
    let dossier = racine.join(module.id).join(&entree.version);
    let fichier = dossier.join(module.fichier);
    fichier.is_file()
        && verifier_fichier(&fichier, entree, module.genre).is_ok()
        && (module.genre != Genre::PackHorizon || crate::horizon::mods_intacts(&dossier))
}

/// Où se pose le téléchargement d'une version : dans le dossier du module,
/// pour que la mise en place soit un simple renommage sur le même volume.
fn chemin_telechargement(racine: &Path, module: &ModuleConnu, entree: &Entree) -> PathBuf {
    racine.join(module.id).join(format!(".telechargement-{}", entree.version))
}

/// Ce qui complète une version avant sa bascule, dans son dossier
/// provisoire : rien pour un programme, les mods pour le pack KI.
pub(crate) type Completer<'a> = &'a dyn Fn(&Path) -> anyhow::Result<()>;

/// Rien à ajouter au fichier vérifié.
pub(crate) fn rien_a_completer(_: &Path) -> anyhow::Result<()> {
    Ok(())
}

/// Met en place un fichier téléchargé : vérifié, rangé dans le dossier de
/// sa version, complété, puis la bascule. Le fichier téléchargé est
/// consommé, ou effacé s'il est refusé.
pub(crate) fn poser(
    racine: &Path,
    module: &ModuleConnu,
    entree: &Entree,
    telecharge: &Path,
    completer: Completer,
) -> anyhow::Result<()> {
    let verdict = poser_verifie(racine, module, entree, telecharge, completer);
    let _ = std::fs::remove_file(telecharge);
    let _ = std::fs::remove_dir_all(racine.join(module.id).join(format!(".pose-{}", entree.version)));
    verdict
}

/// Le dossier provisoire d'une version : le fichier vérifié y est rangé
/// sous son nom définitif.
fn ranger(racine: &Path, module: &ModuleConnu, entree: &Entree, telecharge: &Path) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(
        entree.module == module.id && entree.plateforme == PLATEFORME,
        "ce fichier est pour {} sous {}, pas pour {} sous {PLATEFORME}",
        entree.module,
        entree.plateforme,
        module.id
    );
    verifier_fichier(telecharge, entree, module.genre)?;
    let provisoire = racine.join(module.id).join(format!(".pose-{}", entree.version));
    let _ = std::fs::remove_dir_all(&provisoire);
    std::fs::create_dir_all(&provisoire)?;
    std::fs::rename(telecharge, provisoire.join(module.fichier))?;
    Ok(provisoire)
}

fn poser_verifie(
    racine: &Path,
    module: &ModuleConnu,
    entree: &Entree,
    telecharge: &Path,
    completer: Completer,
) -> anyhow::Result<()> {
    let provisoire = ranger(racine, module, entree, telecharge)?;
    completer(&provisoire)?;
    let dossier = racine.join(module.id);
    let version = dossier.join(&entree.version);
    if version.exists() {
        std::fs::remove_dir_all(&version).map_err(|e| {
            anyhow::anyhow!("{} {} est en cours d'utilisation, ferme-le puis recommence ({e})", module.nom, entree.version)
        })?;
    }
    std::fs::rename(&provisoire, &version)?;
    basculer(&dossier, &entree.version)?;
    nettoyer(&dossier);
    Ok(())
}

/// Télécharge un fichier annoncé, sans jamais dépasser sa taille.
/// `progression` reçoit les octets reçus.
pub(crate) fn telecharger(url: &str, taille: u64, dest: &Path, progression: &dyn Fn(u64)) -> anyhow::Result<()> {
    anyhow::ensure!(url.starts_with("https://"), "adresse non chiffrée — refusée");
    if let Some(dossier) = dest.parent() {
        std::fs::create_dir_all(dossier)?;
    }
    // HTTPS de bout en bout, redirections comprises (GitHub renvoie vers son
    // stockage). Un délai pour se connecter, et un pour le silence : une
    // connexion lente aboutit, une connexion morte non.
    let reponse = ureq::AgentBuilder::new()
        .https_only(true)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .build()
        .get(url)
        .set("User-Agent", AGENT)
        .call()?;
    // Un octet de plus que prévu suffit à savoir que c'est trop.
    let mut lecteur = reponse.into_reader().take(taille + 1);
    let mut fichier = std::fs::File::create(dest)?;
    let mut tampon = vec![0u8; 64 * 1024];
    let mut fait = 0u64;
    loop {
        let lu = lecteur.read(&mut tampon)?;
        if lu == 0 {
            break;
        }
        fait += lu as u64;
        anyhow::ensure!(fait <= taille, "le fichier est plus gros que ne l'annonce le catalogue — refusé");
        fichier.write_all(&tampon[..lu])?;
        progression(fait);
    }
    fichier.sync_all()?;
    anyhow::ensure!(fait == taille, "téléchargement incomplet ({fait} octets sur {taille})");
    Ok(())
}

/// Télécharge l'actif d'une entrée à côté du dossier du module.
fn telecharger_entree(racine: &Path, module: &ModuleConnu, entree: &Entree, suivi: &Suivi) -> anyhow::Result<PathBuf> {
    let dest = chemin_telechargement(racine, module, entree);
    if let Err(e) = telecharger(&entree.url, entree.taille, &dest, &|fait| suivi.fait(fait)) {
        let _ = std::fs::remove_file(&dest);
        return Err(e);
    }
    Ok(dest)
}

/// Installe ou met à jour : télécharge si besoin, vérifie, met en place.
/// Le pack KI télécharge ses mods avant la bascule.
fn installer(racine: &Path, module: &ModuleConnu, entree: &Entree, suivi: &Suivi) -> anyhow::Result<()> {
    if deja_la(racine, module, entree) {
        basculer(&racine.join(module.id), &entree.version)?;
        return Ok(());
    }
    let dest = telecharger_entree(racine, module, entree, suivi)?;
    match module.genre {
        Genre::PackHorizon => poser(racine, module, entree, &dest, &|dossier| crate::horizon::telecharger_mods(dossier, suivi)),
        Genre::Pilote => poser(racine, module, entree, &dest, &crate::cable::deballer),
        _ => poser(racine, module, entree, &dest, &rien_a_completer),
    }
}

/// Un programme d'installation : téléchargé, vérifié, lancé sans fenêtre
/// depuis le dossier provisoire, puis effacé. Rien ne reste dans le
/// dossier des modules : c'est le logiciel installé qui compte.
fn installer_programme(racine: &Path, module: &ModuleConnu, entree: &Entree, suivi: &Suivi) -> anyhow::Result<()> {
    let dest = telecharger_entree(racine, module, entree, suivi)?;
    let range = ranger(racine, module, entree, &dest);
    let _ = std::fs::remove_file(&dest);
    let provisoire = range?;
    suivi.etape(format!("Installation de {} {}…", module.nom, entree.version), 0);
    let verdict = crate::horizon::installer_lanceur(&provisoire.join(module.fichier));
    let _ = std::fs::remove_dir_all(racine.join(module.id));
    verdict
}

/// Revient à la version précédente. Rend celle qui est désormais utilisée.
pub(crate) fn revenir(racine: &Path, module: &ModuleConnu) -> anyhow::Result<String> {
    let installe = installe(racine, module).ok_or_else(|| anyhow::anyhow!("{} n'est pas installé", module.nom))?;
    let precedente = installe.precedente.ok_or_else(|| anyhow::anyhow!("aucune version précédente gardée"))?;
    basculer(&racine.join(module.id), &precedente)?;
    Ok(precedente)
}

/// Désinstalle : tout le dossier du module. Le fichier de la version
/// utilisée d'abord — s'il est ouvert, rien n'est touché.
pub(crate) fn desinstaller(racine: &Path, module: &ModuleConnu) -> anyhow::Result<()> {
    let dossier = racine.join(module.id);
    if !dossier.exists() {
        return Ok(());
    }
    if let Some(installe) = installe(racine, module) {
        let exe = dossier.join(&installe.version).join(module.fichier);
        std::fs::remove_file(&exe)
            .map_err(|e| anyhow::anyhow!("{} est ouvert : ferme-le, puis recommence ({e})", module.nom))?;
    }
    // Plus rien ne pointe vers une version : le reste part, et ce qui
    // résisterait (une version précédente encore ouverte) partira au
    // prochain démarrage avec la corbeille.
    if std::fs::remove_dir_all(&dossier).is_err() {
        let corbeille = racine.join(format!(".a-supprimer-{}", module.id));
        let _ = std::fs::remove_dir_all(&corbeille);
        let _ = std::fs::rename(&dossier, &corbeille);
    }
    Ok(())
}

// ---------------------------------------------------------------------
// L'état, pour l'interface.
// ---------------------------------------------------------------------

/// Ce que l'on sait du catalogue du serveur connecté.
#[derive(Clone)]
pub(crate) enum EtatCatalogue {
    /// Pas connecté, ou un serveur antérieur aux modules.
    NonServi,
    /// Demandé, pas encore reçu.
    Attente,
    /// Le serveur n'en a pas publié.
    Aucun,
    /// Reçu, et refusé : mal signé, ou plus ancien que le dernier vu.
    Refuse(String),
    /// Reçu et vérifié.
    Pret(Catalogue),
}

/// Le travail en cours ou le dernier fini, un seul à la fois.
#[derive(Clone)]
pub(crate) enum Travail {
    Rien,
    EnCours { module: &'static str, quoi: String, fait: u64, total: u64 },
    Fini { module: &'static str, resultat: Result<String, String> },
}

/// Ce que voit l'interface d'un travail qui tourne : son étape, et les
/// octets faits sur le total de l'étape (0 : pas de barre).
pub(crate) struct Suivi {
    etat: Arc<Mutex<Travail>>,
    ctx: Option<egui::Context>,
}

impl Suivi {
    /// Un suivi que personne ne regarde : pour les essais.
    #[cfg(test)]
    pub(crate) fn muet() -> Self {
        Self { etat: Arc::new(Mutex::new(Travail::Rien)), ctx: None }
    }

    fn redessiner(&self) {
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Une nouvelle étape : ce qu'elle fait, et son total d'octets.
    pub(crate) fn etape(&self, texte: impl Into<String>, nouveau_total: u64) {
        if let Travail::EnCours { quoi, fait, total, .. } = &mut *self.etat.lock().unwrap() {
            *quoi = texte.into();
            *fait = 0;
            *total = nouveau_total;
        }
        self.redessiner();
    }

    /// Les octets faits de l'étape en cours.
    pub(crate) fn fait(&self, octets: u64) {
        if let Travail::EnCours { fait, .. } = &mut *self.etat.lock().unwrap() {
            *fait = octets;
        }
        self.redessiner();
    }
}

/// Ce que le propriétaire s'apprête à publier : le catalogue choisi sur le
/// disque, vérifié ici comme le vérifiera le serveur.
#[derive(Default)]
pub(crate) struct Publication {
    pub(crate) choisi: Option<Result<(CatalogueSigne, Catalogue), String>>,
    pub(crate) envoye: bool,
    /// Pourquoi le serveur n'a pas publié le catalogue envoyé.
    pub(crate) refus: Option<String>,
}

pub(crate) struct Gestionnaire {
    pub(crate) catalogue: EtatCatalogue,
    /// La dernière série vue, par serveur : chaque serveur a son catalogue.
    series: BTreeMap<String, u64>,
    /// La version refusée de chaque module : on n'en reparle qu'à la
    /// suivante.
    refus: BTreeMap<String, String>,
    travail: Arc<Mutex<Travail>>,
    /// Ce qui est installé, relu après chaque travail.
    installes: BTreeMap<&'static str, Installe>,
    /// Le travail fini a déjà été pris en compte (installés relus).
    fini_vu: bool,
    /// La proposition de mise à jour a été fermée pour cette session.
    pub(crate) proposition_fermee: bool,
    pub(crate) publication: Publication,
    /// Une aide à distance est en cours chez nous : RustDesk ne s'installe,
    /// ne se met à jour ni ne se désinstalle sous elle.
    pub(crate) en_session: bool,
    /// Le lanceur d'Horizon, s'il est installé sur ce PC (par ki-chat ou
    /// non), relu de temps en temps : il peut s'installer ou partir sans
    /// nous.
    horizon: Option<PathBuf>,
    horizon_lu: Option<std::time::Instant>,
    /// Ce que le pack KI a posé dans Horizon.
    pack_applique: Option<crate::horizon::Applique>,
    /// Le pilote de VB-CABLE est installé sur ce PC (par ki-chat ou non),
    /// relu avec Horizon.
    cable: bool,
}

impl Gestionnaire {
    /// Relit ce qui est mémorisé (séries vues, refus) et ce qui est
    /// installé, après avoir balayé ce qu'une session précédente a laissé
    /// en plan : au démarrage, plus rien de tout ça n'est ouvert.
    pub(crate) fn charger(series: &str, refus: &str) -> Self {
        if let Some(racine) = racine() {
            for module in CONNUS {
                nettoyer(&racine.join(module.id));
            }
            if let Ok(entrees) = std::fs::read_dir(&racine) {
                for entree in entrees.flatten() {
                    if entree.file_name().to_string_lossy().starts_with(".a-supprimer-") {
                        let _ = std::fs::remove_dir_all(entree.path());
                    }
                }
            }
        }
        let mut gestionnaire = Self::nouveau(series, refus);
        gestionnaire.relire_installes();
        gestionnaire
    }

    /// Sans rien lire du disque.
    fn nouveau(series: &str, refus: &str) -> Self {
        Self {
            catalogue: EtatCatalogue::NonServi,
            series: serde_json::from_str(series).unwrap_or_default(),
            refus: serde_json::from_str(refus).unwrap_or_default(),
            travail: Arc::new(Mutex::new(Travail::Rien)),
            installes: BTreeMap::new(),
            fini_vu: true,
            proposition_fermee: false,
            publication: Publication::default(),
            en_session: false,
            horizon: None,
            horizon_lu: None,
            pack_applique: None,
            cable: false,
        }
    }

    /// Les séries vues et les refus, à mémoriser.
    pub(crate) fn a_sauver(&self) -> (String, String) {
        (
            serde_json::to_string(&self.series).unwrap_or_default(),
            serde_json::to_string(&self.refus).unwrap_or_default(),
        )
    }

    fn relire_installes(&mut self) {
        self.installes.clear();
        self.relire_horizon();
        let Some(racine) = racine() else { return };
        for module in CONNUS.iter().filter(|m| m.genre != Genre::Installateur) {
            if let Some(i) = installe(&racine, module) {
                self.installes.insert(module.id, i);
            }
        }
        self.pack_applique = crate::horizon::lire_applique(&racine.join(crate::horizon::MODULE_PACK));
    }

    fn relire_horizon(&mut self) {
        self.horizon = crate::horizon::lanceur_installe();
        self.cable = crate::cable::present();
        self.horizon_lu = Some(std::time::Instant::now());
    }

    /// Relit, au plus toutes les quelques secondes, si Horizon est installé :
    /// l'onglet le demande tant qu'il est ouvert.
    pub(crate) fn rafraichir(&mut self) {
        if !self.occupe() && self.horizon_lu.is_none_or(|lu| lu.elapsed() > Duration::from_secs(3)) {
            self.relire_horizon();
        }
    }

    /// Le lanceur d'Horizon est-il installé sur ce PC ?
    pub(crate) fn horizon_present(&self) -> bool {
        self.horizon.is_some()
    }

    /// Le pilote de VB-CABLE est-il installé sur ce PC ?
    pub(crate) fn cable_present(&self) -> bool {
        self.cable
    }

    /// Ce que le pack KI a posé dans Horizon.
    pub(crate) fn pack_applique(&self) -> Option<&crate::horizon::Applique> {
        self.pack_applique.as_ref()
    }

    /// Ce qui est installé de ce module.
    pub(crate) fn installe(&self, id: &str) -> Option<&Installe> {
        self.installes.get(id)
    }

    /// Le fichier installé de ce module, à lancer.
    pub(crate) fn executable(&self, id: &str) -> Option<PathBuf> {
        let module = connu(id)?;
        let installe = self.installes.get(id)?;
        Some(racine()?.join(module.id).join(&installe.version).join(module.fichier))
    }

    /// Ouvre une application installée, ou le lanceur d'Horizon. Rend
    /// pourquoi ça n'a pas marché.
    pub(crate) fn ouvrir(&self, id: &str) -> Result<(), String> {
        let module = connu(id).ok_or("module inconnu")?;
        let exe = match module.genre {
            Genre::Installateur => self.horizon.clone(),
            _ => self.executable(id),
        }
        .ok_or_else(|| format!("{} n'est pas installé", module.nom))?;
        let mut commande = std::process::Command::new(&exe);
        if let Some(dossier) = exe.parent() {
            commande.current_dir(dossier);
        }
        commande.spawn().map(|_| ()).map_err(|e| format!("{} ne s'ouvre pas : {e}", module.nom))
    }

    /// L'accueil d'un serveur : sert-il des modules ? S'il en sert, le
    /// client lui demande son catalogue (rend vrai).
    pub(crate) fn sur_bienvenue(&mut self, servi: bool) -> bool {
        self.catalogue = if servi { EtatCatalogue::Attente } else { EtatCatalogue::NonServi };
        self.proposition_fermee = false;
        self.publication = Publication::default();
        servi
    }

    /// La déconnexion : plus de catalogue.
    pub(crate) fn sur_deconnexion(&mut self) {
        self.catalogue = EtatCatalogue::NonServi;
        self.publication = Publication::default();
    }

    /// Le catalogue reçu du serveur `serveur` : vérifié avec la clé de ce
    /// binaire, et refusé s'il est plus ancien que le dernier vu là-bas.
    pub(crate) fn sur_catalogue(&mut self, serveur: &str, catalogue: Option<CatalogueSigne>) {
        self.recevoir(serveur, catalogue.map(|signe| verifier_catalogue(&signe)));
    }

    /// La règle des séries, sur un catalogue déjà vérifié (ou refusé).
    fn recevoir(&mut self, serveur: &str, verifie: Option<Result<Catalogue, String>>) {
        self.catalogue = match verifie {
            None => EtatCatalogue::Aucun,
            Some(verifie) => match verifie {
                Err(e) => EtatCatalogue::Refuse(e),
                Ok(lu) => match self.series.get(serveur) {
                    Some(&vue) if lu.serie < vue => EtatCatalogue::Refuse(format!(
                        "série {} plus ancienne que la {vue}, déjà vue sur ce serveur",
                        lu.serie
                    )),
                    _ => {
                        self.series.insert(serveur.to_string(), lu.serie);
                        EtatCatalogue::Pret(lu)
                    }
                },
            },
        };
        match &self.catalogue {
            EtatCatalogue::Refuse(e) => tracing::warn!("catalogue des modules refusé : {e}"),
            EtatCatalogue::Pret(lu) => tracing::info!("catalogue des modules : {}", lu.resume()),
            _ => {}
        }
        if self.publication.envoye {
            self.publication = Publication::default();
        }
    }

    /// Ce que le catalogue propose de ce module, pour ce système.
    pub(crate) fn propose(&self, id: &str) -> Option<&Entree> {
        match &self.catalogue {
            EtatCatalogue::Pret(lu) if PRIS_EN_CHARGE => lu.entree(id, PLATEFORME),
            _ => None,
        }
    }

    /// Les modules à montrer : ceux que le catalogue propose ou qui sont
    /// installés, parmi ceux que ce ki-chat connaît.
    pub(crate) fn a_montrer(&self) -> Vec<&'static ModuleConnu> {
        CONNUS.iter().filter(|m| self.propose(m.id).is_some() || self.installes.contains_key(m.id)).collect()
    }

    /// Une mise à jour à proposer : un module installé dont le catalogue
    /// donne une autre version — plus récente, ou plus ancienne si drion l'a
    /// voulu — que l'on n'a pas refusée. Jamais pendant un travail.
    pub(crate) fn proposition(&self) -> Option<(&'static ModuleConnu, Entree, String)> {
        if self.proposition_fermee
            || self.en_session
            || !matches!(*self.travail.lock().unwrap(), Travail::Rien | Travail::Fini { .. })
        {
            return None;
        }
        CONNUS.iter().find_map(|m| {
            let installe = self.installes.get(m.id)?;
            // Un pack sans Horizon ne s'appliquerait pas : on attend.
            if m.genre == Genre::PackHorizon && !self.horizon_present() {
                return None;
            }
            let entree = self.propose(m.id)?;
            let neuve = entree.version != installe.version
                && self.refus.get(m.id).map(String::as_str) != Some(entree.version.as_str());
            neuve.then(|| (m, entree.clone(), installe.version.clone()))
        })
    }

    /// Refuse cette version de ce module : on n'en reparle qu'à la suivante.
    pub(crate) fn refuser(&mut self, id: &str, version: &str) {
        self.refus.insert(id.to_string(), version.to_string());
    }

    /// Le travail en cours, ou le dernier fini. Un travail fini fait relire
    /// ce qui est installé, une fois.
    pub(crate) fn travail(&mut self) -> Travail {
        let travail = self.travail.lock().unwrap().clone();
        if matches!(travail, Travail::Fini { .. }) && !self.fini_vu {
            self.fini_vu = true;
            self.relire_installes();
        }
        travail
    }

    /// Oublie le résultat du dernier travail.
    pub(crate) fn effacer_resultat(&mut self) {
        let mut travail = self.travail.lock().unwrap();
        if matches!(*travail, Travail::Fini { .. }) {
            *travail = Travail::Rien;
        }
    }

    /// Un travail tourne, ou une aide à distance : pas d'autre geste.
    pub(crate) fn occupe(&self) -> bool {
        self.en_session || matches!(*self.travail.lock().unwrap(), Travail::EnCours { .. })
    }

    /// Lance un travail sur un fil : il rend son message de réussite.
    fn lancer(
        &mut self,
        module: &'static ModuleConnu,
        quoi: String,
        total: u64,
        ctx: &egui::Context,
        faire: impl FnOnce(&Path, &Suivi) -> anyhow::Result<String> + Send + 'static,
    ) {
        if self.occupe() {
            return;
        }
        let Some(racine) = racine() else {
            *self.travail.lock().unwrap() =
                Travail::Fini { module: module.id, resultat: Err("dossier du profil introuvable".into()) };
            return;
        };
        *self.travail.lock().unwrap() = Travail::EnCours { module: module.id, quoi, fait: 0, total };
        self.fini_vu = false;
        let (etat, ctx) = (self.travail.clone(), ctx.clone());
        std::thread::spawn(move || {
            let suivi = Suivi { etat: etat.clone(), ctx: Some(ctx.clone()) };
            let resultat = faire(&racine, &suivi).map_err(|e| {
                tracing::warn!("module {} : {e:#}", module.id);
                format!("{e:#}")
            });
            if let Ok(message) = &resultat {
                tracing::info!("module {} : {message}", module.id);
            }
            *etat.lock().unwrap() = Travail::Fini { module: module.id, resultat };
            ctx.request_repaint();
        });
    }

    /// Installe la version que le catalogue propose, ou y met à jour.
    pub(crate) fn installer(&mut self, id: &str, ctx: &egui::Context) {
        let (Some(module), Some(entree)) = (connu(id), self.propose(id).cloned()) else { return };
        let avant = self.installes.get(id).map(|i| i.version.clone());
        let quoi = match &avant {
            Some(v) => format!("Mise à jour de {} {v} vers {}", module.nom, entree.version),
            None => format!("Installation de {} {}", module.nom, entree.version),
        };
        // Accepter une version, c'est lever le refus qui la visait.
        if self.refus.get(id) == Some(&entree.version) {
            self.refus.remove(id);
        }
        match module.genre {
            Genre::Installateur => {
                let quoi = format!("Téléchargement de {} {}", module.nom, entree.version);
                self.lancer(module, quoi, entree.taille, ctx, move |racine, suivi| {
                    installer_programme(racine, module, &entree, suivi)?;
                    Ok(format!("{} est installé : ouvre-le d'ici ou depuis le menu Démarrer", module.nom))
                });
            }
            Genre::PackHorizon if !self.horizon_present() => {
                *self.travail.lock().unwrap() =
                    Travail::Fini { module: module.id, resultat: Err("installe d'abord Horizon".into()) };
            }
            Genre::PackHorizon => {
                self.lancer(module, quoi, entree.taille, ctx, move |racine, suivi| {
                    installer(racine, module, &entree, suivi)?;
                    appliquer_pack(racine, module, &entree.version, suivi).map_err(|e| {
                        anyhow::anyhow!("pack {} téléchargé, mais pas posé dans Horizon : {e:#}", entree.version)
                    })
                });
            }
            Genre::Outil | Genre::Application | Genre::Donnees => {
                self.lancer(module, quoi, entree.taille, ctx, move |racine, suivi| {
                    installer(racine, module, &entree, suivi)?;
                    Ok(format!("{} {} installé", module.nom, entree.version))
                });
            }
            Genre::Pilote => {
                self.lancer(module, quoi, entree.taille, ctx, move |racine, suivi| {
                    installer(racine, module, &entree, suivi)?;
                    let dossier = racine.join(module.id).join(&entree.version);
                    // Depuis le paquet que le catalogue vient de vérifier,
                    // pas depuis ce qui traîne à côté.
                    crate::cable::deballer(&dossier)?;
                    suivi.etape("Le programme de VB-Audio est ouvert : clique sur « Install Driver », puis ferme-le.", 0);
                    crate::cable::ouvrir_programme(&dossier)?;
                    anyhow::ensure!(
                        crate::cable::present(),
                        "le programme de VB-Audio s'est fermé sans installer le pilote : rouvre-le d'ici quand tu veux"
                    );
                    Ok(format!("{} est installé : redémarre le PC, la page Ma voix le trouvera toute seule", module.nom))
                });
            }
        }
    }

    /// Le pack KI installé n'est pas (ou plus) celui posé dans Horizon : le
    /// reposer. Rend la version à poser.
    pub(crate) fn pack_a_appliquer(&self) -> Option<String> {
        let installe = self.installes.get(crate::horizon::MODULE_PACK)?;
        let applique = self.pack_applique.as_ref().map(|a| a.version.as_str());
        (applique != Some(installe.version.as_str())).then(|| installe.version.clone())
    }

    /// Pose dans Horizon le pack KI installé : après un échec (jeu ouvert,
    /// lanceur absent), ou si quelqu'un a défait ce qu'il avait posé.
    pub(crate) fn appliquer(&mut self, ctx: &egui::Context) {
        let Some(module) = connu(crate::horizon::MODULE_PACK) else { return };
        let Some(version) = self.installes.get(module.id).map(|i| i.version.clone()) else { return };
        let quoi = format!("Pose du pack KI {version} dans Horizon");
        self.lancer(module, quoi, 0, ctx, move |racine, suivi| appliquer_pack(racine, module, &version, suivi));
    }

    /// Revient à la version précédente — et refuse celle du catalogue, pour
    /// ne pas la reproposer aussitôt.
    /// La version d'avant, si y revenir a un sens : quand c'est celle que le
    /// catalogue propose (après un retour en arrière), c'est « Passer à »
    /// qui y mène, et la version d'avant ne se refuse pas en y allant.
    pub(crate) fn retour_possible(&self, id: &str) -> Option<String> {
        // Un pilote ne revient pas en arrière en changeant de dossier.
        if connu(id)?.genre == Genre::Pilote {
            return None;
        }
        let precedente = self.installes.get(id)?.precedente.clone()?;
        let proposee = self.propose(id).map(|e| e.version.as_str());
        (proposee != Some(precedente.as_str())).then_some(precedente)
    }

    /// Revient à la version d'avant. Si le catalogue en propose une autre,
    /// elle est refusée : on ne la repropose pas juste après en être parti.
    pub(crate) fn revenir(&mut self, id: &str, ctx: &egui::Context) {
        let Some(module) = connu(id) else { return };
        if self.retour_possible(id).is_none() {
            return;
        }
        if let Some(entree) = self.propose(id).cloned() {
            self.refus.insert(id.to_string(), entree.version);
        }
        self.lancer(module, format!("Retour à la version précédente de {}", module.nom), 0, ctx, move |racine, suivi| {
            let version = revenir(racine, module)?;
            if module.genre == Genre::PackHorizon {
                return appliquer_pack(racine, module, &version, suivi).map_err(|e| {
                    anyhow::anyhow!("revenu au pack {version}, mais pas posé dans Horizon : {e:#}")
                });
            }
            Ok(format!("{} est revenu à la version {version}", module.nom))
        });
    }

    /// Désinstalle un module. Le pack KI retire d'abord ce qu'il a posé
    /// dans Horizon ; Horizon lui-même se désinstalle par sa propre fenêtre.
    pub(crate) fn desinstaller(&mut self, id: &str, ctx: &egui::Context) {
        let Some(module) = connu(id) else { return };
        if module.genre == Genre::Installateur {
            let resultat = match &self.horizon {
                Some(exe) => crate::horizon::ouvrir_desinstallation(exe)
                    .map(|()| "La désinstallation d'Horizon suit sa propre fenêtre ; tes mondes restent sur le PC.".into())
                    .map_err(|e| format!("{e:#}")),
                None => Err("Horizon n'est pas installé".into()),
            };
            *self.travail.lock().unwrap() = Travail::Fini { module: module.id, resultat };
            return;
        }
        if module.genre == Genre::Pilote {
            let Some(version) = self.installes.get(id).map(|i| i.version.clone()) else { return };
            self.lancer(module, format!("Désinstallation de {}", module.nom), 0, ctx, move |racine, suivi| {
                if crate::cable::present() {
                    let dossier = racine.join(module.id).join(&version);
                    crate::cable::deballer(&dossier)?;
                    suivi.etape("Le programme de VB-Audio est ouvert : clique sur « Remove Driver », puis ferme-le.", 0);
                    crate::cable::ouvrir_programme(&dossier)?;
                    anyhow::ensure!(
                        !crate::cable::present(),
                        "Windows voit encore le pilote. Si tu as cliqué sur « Remove Driver », redémarre le PC puis \
                         recommence ici ; sinon, rouvre le programme."
                    );
                }
                desinstaller(racine, module)?;
                Ok(format!("{} est désinstallé : redémarre le PC pour finir", module.nom))
            });
            return;
        }
        self.lancer(module, format!("Désinstallation de {}", module.nom), 0, ctx, move |racine, _| {
            if module.genre == Genre::PackHorizon {
                let lanceur = crate::horizon::LanceurReel::trouver();
                crate::horizon::retirer(&racine.join(module.id), &lanceur)?;
            }
            desinstaller(racine, module)?;
            Ok(match module.genre {
                Genre::PackHorizon => "Pack KI retiré : l'instance et ses mondes restent dans Horizon".into(),
                _ => format!("{} est désinstallé", module.nom),
            })
        });
    }

    /// Le propriétaire choisit un catalogue signé sur le disque : le texte,
    /// et sa signature à côté (`<fichier>.sig`), vérifiés ici comme le
    /// serveur les vérifiera.
    pub(crate) fn choisir_a_publier(&mut self, chemin: &Path) {
        let lire = || -> Result<(CatalogueSigne, Catalogue), String> {
            let texte = std::fs::read(chemin).map_err(|e| format!("{} : {e}", chemin.display()))?;
            let mut sig = chemin.as_os_str().to_owned();
            sig.push(".sig");
            let sig = PathBuf::from(sig);
            let signature =
                std::fs::read(&sig).map_err(|e| format!("signature introuvable ({}) : {e}", sig.display()))?;
            let lu = verifier_catalogue_brut(&texte, &signature)?;
            let texte = String::from_utf8(texte).map_err(|_| "catalogue illisible".to_string())?;
            let signature = String::from_utf8(signature)
                .map(|s| s.trim().to_string())
                .ok()
                .filter(|s| s.len() == 128)
                .ok_or_else(|| "la signature doit être en hexadécimal, comme l'écrit le signeur".to_string())?;
            Ok((CatalogueSigne { texte, signature }, lu))
        };
        self.publication = Publication { choisi: Some(lire()), ..Default::default() };
    }

    /// Le serveur n'a pas publié le catalogue envoyé : le choix reste à
    /// l'écran, avec la raison, et peut être renvoyé.
    pub(crate) fn publication_refusee(&mut self, raison: String) {
        self.publication.envoye = false;
        self.publication.refus = Some(raison);
    }
}

/// Pose dans Horizon cette version du pack KI, installée dans le dossier
/// des modules, par le lanceur trouvé sur ce PC.
fn appliquer_pack(racine: &Path, module: &ModuleConnu, version: &str, suivi: &Suivi) -> anyhow::Result<String> {
    let lanceur = crate::horizon::LanceurReel::trouver();
    crate::horizon::appliquer(&racine.join(module.id), version, &lanceur, suivi)
}

/// Vérifie un catalogue reçu, avec la clé de ce binaire.
fn verifier_catalogue(signe: &CatalogueSigne) -> Result<Catalogue, String> {
    if !signe.dans_les_bornes() {
        return Err("catalogue trop gros".into());
    }
    verifier_catalogue_brut(signe.texte.as_bytes(), signe.signature.as_bytes())
}

fn verifier_catalogue_brut(texte: &[u8], signature: &[u8]) -> Result<Catalogue, String> {
    let cle = ki_modules::cle_des_releases()?;
    ki_modules::verifier(&cle, texte, signature)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODULE: ModuleConnu = ModuleConnu {
        id: "essai",
        nom: "Essai",
        description: "un module de test",
        fichier: "essai.exe",
        genre: Genre::Application,
    };

    /// Un dossier temporaire, effacé à la fin du test.
    struct Racine(PathBuf);

    impl Racine {
        fn neuve(nom: &str) -> Self {
            let d = std::env::temp_dir().join(format!("ki-chat-modules-{nom}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
    }

    impl Drop for Racine {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Un exécutable imaginaire, et son entrée de catalogue.
    fn version(version: &str) -> (Vec<u8>, Entree) {
        version_de(MODULE.id, version)
    }

    fn version_de(module: &str, version: &str) -> (Vec<u8>, Entree) {
        let contenu = format!("MZ\u{90} l'exécutable imaginaire {version}").into_bytes();
        let entree = Entree {
            module: module.into(),
            plateforme: PLATEFORME.into(),
            version: version.into(),
            url: "https://exemple.org/essai.exe".into(),
            taille: contenu.len() as u64,
            sha256: ki_modules::empreinte(&contenu),
        };
        (contenu, entree)
    }

    /// Pose un téléchargement imaginaire, comme le ferait `installer`.
    fn poser_version(racine: &Path, contenu: &[u8], entree: &Entree) -> anyhow::Result<()> {
        let dest = chemin_telechargement(racine, &MODULE, entree);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, contenu).unwrap();
        poser(racine, &MODULE, entree, &dest, &rien_a_completer)
    }

    #[test]
    fn installer_mettre_a_jour_revenir_desinstaller() {
        let r = Racine::neuve("cycle");
        assert_eq!(installe(&r.0, &MODULE), None);

        let (v1, e1) = version("1.0.0");
        poser_version(&r.0, &v1, &e1).unwrap();
        assert_eq!(installe(&r.0, &MODULE), Some(Installe { version: "1.0.0".into(), precedente: None }));

        let (v2, e2) = version("1.1.0");
        poser_version(&r.0, &v2, &e2).unwrap();
        assert_eq!(
            installe(&r.0, &MODULE),
            Some(Installe { version: "1.1.0".into(), precedente: Some("1.0.0".into()) })
        );
        assert_eq!(std::fs::read(r.0.join("essai").join("1.1.0").join("essai.exe")).unwrap(), v2);

        // Une troisième : la première part, deux versions restent.
        let (v3, e3) = version("1.2.0");
        poser_version(&r.0, &v3, &e3).unwrap();
        assert!(!r.0.join("essai").join("1.0.0").exists());
        assert_eq!(
            installe(&r.0, &MODULE),
            Some(Installe { version: "1.2.0".into(), precedente: Some("1.1.0".into()) })
        );

        // Revenir en arrière échange les deux ; revenir encore les rééchange.
        assert_eq!(revenir(&r.0, &MODULE).unwrap(), "1.1.0");
        assert_eq!(
            installe(&r.0, &MODULE),
            Some(Installe { version: "1.1.0".into(), precedente: Some("1.2.0".into()) })
        );
        // Une version gardée se reprend sans téléchargement.
        assert!(deja_la(&r.0, &MODULE, &e3));
        assert!(!deja_la(&r.0, &MODULE, &e1));

        desinstaller(&r.0, &MODULE).unwrap();
        assert_eq!(installe(&r.0, &MODULE), None);
        assert!(!r.0.join("essai").exists());
        assert!(revenir(&r.0, &MODULE).is_err());
    }

    /// Un fichier qui n'est pas celui du catalogue ne remplace rien, et ne
    /// reste pas sur le disque.
    #[test]
    fn un_fichier_refuse_ne_change_rien() {
        let r = Racine::neuve("refus");
        let (v1, e1) = version("1.0.0");
        poser_version(&r.0, &v1, &e1).unwrap();
        let avant = installe(&r.0, &MODULE);

        let (v2, e2) = version("2.0.0");
        // Un octet changé : l'empreinte ne correspond plus.
        let mut altere = v2.clone();
        *altere.last_mut().unwrap() ^= 1;
        assert!(poser_version(&r.0, &altere, &e2).unwrap_err().to_string().contains("empreinte"));
        // Un octet de plus : la taille non plus.
        let mut long = v2.clone();
        long.push(0);
        assert!(poser_version(&r.0, &long, &e2).is_err());
        // L'entrée d'un autre module.
        let mut autre = e2.clone();
        autre.module = "autre".into();
        assert!(poser_version(&r.0, &v2, &autre).is_err());
        // Un fichier qui n'est pas un exécutable Windows, mais bien annoncé.
        #[cfg(windows)]
        {
            let texte = b"#!/bin/sh pas un exe".to_vec();
            let mut e = e2.clone();
            e.taille = texte.len() as u64;
            e.sha256 = ki_modules::empreinte(&texte);
            assert!(poser_version(&r.0, &texte, &e).is_err());
        }

        assert_eq!(installe(&r.0, &MODULE), avant);
        assert!(!r.0.join("essai").join("2.0.0").exists());
        assert!(!chemin_telechargement(&r.0, &MODULE, &e2).exists(), "le téléchargement refusé est effacé");
    }

    /// Le pack KI se reconnaît à son en-tête, un programme à `MZ` : l'un ne
    /// passe pas pour l'autre.
    #[test]
    fn la_forme_depend_du_genre() {
        let r = Racine::neuve("forme");
        let annonce = |chemin: &Path, contenu: &[u8]| {
            std::fs::write(chemin, contenu).unwrap();
            let (_, mut e) = version("1.0.0");
            e.taille = contenu.len() as u64;
            e.sha256 = ki_modules::empreinte(contenu);
            e
        };
        let pack = r.0.join("pack-ki.txt");
        let e_pack = annonce(&pack, format!("{}\nhorizon x\n", crate::horizon::ENTETE_PACK).as_bytes());
        let exe = r.0.join("essai.exe");
        let e_exe = annonce(&exe, b"MZ\x90 un programme");
        assert!(verifier_fichier(&pack, &e_pack, Genre::PackHorizon).is_ok());
        assert!(verifier_fichier(&exe, &e_exe, Genre::PackHorizon).is_err());
        assert!(verifier_fichier(&exe, &e_exe, Genre::Installateur).is_ok());
        #[cfg(windows)]
        assert!(verifier_fichier(&pack, &e_pack, Genre::Application).is_err());
        // Le paquet d'un pilote est une archive, pas un programme.
        let paquet = r.0.join("paquet.zip");
        let e_paquet = annonce(&paquet, b"PK\x03\x04 une archive");
        assert!(verifier_fichier(&paquet, &e_paquet, Genre::Pilote).is_ok());
        assert!(verifier_fichier(&exe, &e_exe, Genre::Pilote).is_err());
        #[cfg(windows)]
        assert!(verifier_fichier(&paquet, &e_paquet, Genre::Outil).is_err());
    }

    /// `actuelle` qui pointe vers un dossier vide, ou une valeur qui
    /// sortirait du dossier : rien d'installé, plutôt qu'un chemin piégé.
    #[test]
    fn un_etat_abime_vaut_non_installe() {
        let r = Racine::neuve("abime");
        let dossier = r.0.join("essai");
        std::fs::create_dir_all(dossier.join("1.0.0")).unwrap();
        std::fs::write(dossier.join("actuelle"), "1.0.0").unwrap();
        assert_eq!(installe(&r.0, &MODULE), None);
        std::fs::write(dossier.join("actuelle"), "..\\..\\autre").unwrap();
        assert_eq!(installe(&r.0, &MODULE), None);
    }

    #[test]
    fn le_nettoyage_garde_l_actuelle_et_la_precedente() {
        let r = Racine::neuve("menage");
        let (v1, e1) = version("1.0.0");
        let (v2, e2) = version("1.1.0");
        poser_version(&r.0, &v1, &e1).unwrap();
        poser_version(&r.0, &v2, &e2).unwrap();
        let dossier = r.0.join("essai");
        std::fs::write(dossier.join(".telechargement-9.9.9"), b"en plan").unwrap();
        std::fs::create_dir_all(dossier.join("0.9.0")).unwrap();
        nettoyer(&dossier);
        assert!(!dossier.join(".telechargement-9.9.9").exists());
        assert!(!dossier.join("0.9.0").exists());
        assert!(dossier.join("1.0.0").exists() && dossier.join("1.1.0").exists());
    }

    /// Un catalogue signé par une autre clé que celle des releases est
    /// refusé ; l'absence de catalogue n'est pas une erreur.
    #[test]
    fn un_catalogue_signe_par_une_autre_cle_est_refuse() {
        use ki_modules::ed25519_dalek::{Signer as _, SigningKey};
        let mut g = Gestionnaire::nouveau("", "");
        let texte = format!("{}\nserie 4\n", ki_modules::ENTETE);
        let sig = ki_modules::en_hex(&SigningKey::from_bytes(&[7; 32]).sign(texte.as_bytes()).to_bytes());
        if std::env::var_os(ki_modules::VARIABLE_CLE_ESSAI).is_none() {
            g.sur_catalogue("serveur-a", Some(CatalogueSigne { texte, signature: sig }));
            assert!(matches!(g.catalogue, EtatCatalogue::Refuse(_)));
        }
        g.sur_catalogue("serveur-a", None);
        assert!(matches!(g.catalogue, EtatCatalogue::Aucun));
    }

    fn serie(n: u64) -> Option<Result<Catalogue, String>> {
        Some(Ok(Catalogue { serie: n, entrees: Vec::new() }))
    }

    /// Jamais plus ancien que le dernier vu sur ce serveur — chaque serveur
    /// a sa série, et elle se mémorise.
    #[test]
    fn la_serie_vue_ne_redescend_pas_par_serveur() {
        let mut g = Gestionnaire::nouveau("", "");
        g.recevoir("serveur-a", serie(5));
        assert!(matches!(g.catalogue, EtatCatalogue::Pret(_)));
        g.recevoir("serveur-a", serie(4));
        assert!(matches!(g.catalogue, EtatCatalogue::Refuse(_)));
        // La même série se relit à chaque connexion.
        g.recevoir("serveur-a", serie(5));
        assert!(matches!(g.catalogue, EtatCatalogue::Pret(_)));
        // Un autre serveur a la sienne.
        g.recevoir("serveur-b", serie(1));
        assert!(matches!(g.catalogue, EtatCatalogue::Pret(_)));
        let (series, refus) = g.a_sauver();
        let mut relu = Gestionnaire::nouveau(&series, &refus);
        relu.recevoir("serveur-a", serie(4));
        assert!(matches!(relu.catalogue, EtatCatalogue::Refuse(_)));
    }

    /// Une version refusée ne se repropose pas ; la suivante, si.
    #[test]
    fn un_refus_vaut_pour_une_version() {
        let mut g = Gestionnaire::nouveau("", "");
        g.installes.insert("rustdesk", Installe { version: "1.5.3".into(), precedente: None });
        let catalogue = |version: &str| {
            let (_, mut e) = version_de("rustdesk", version);
            e.plateforme = PLATEFORME.into();
            Some(Ok(Catalogue { serie: 1, entrees: vec![e] }))
        };
        g.recevoir("s", catalogue("1.5.4"));
        if !PRIS_EN_CHARGE {
            assert!(g.proposition().is_none());
            return;
        }
        let (module, entree, installe) = g.proposition().unwrap();
        assert_eq!((module.id, entree.version.as_str(), installe.as_str()), ("rustdesk", "1.5.4", "1.5.3"));
        g.refuser("rustdesk", "1.5.4");
        assert!(g.proposition().is_none());
        g.recevoir("s", catalogue("1.5.5"));
        assert_eq!(g.proposition().unwrap().1.version, "1.5.5");
        // La version installée elle-même ne se propose pas.
        g.recevoir("s", catalogue("1.5.3"));
        assert!(g.proposition().is_none());
    }

    /// Après un retour en arrière, la version d'avant est celle du
    /// catalogue : y aller, c'est « Passer à », pas « Revenir à ».
    #[test]
    fn on_ne_revient_pas_a_la_version_proposee() {
        let mut g = Gestionnaire::nouveau("", "");
        g.installes.insert("rustdesk", Installe { version: "1.5.3".into(), precedente: Some("1.5.4".into()) });
        assert_eq!(g.retour_possible("rustdesk").as_deref(), Some("1.5.4"));
        if !PRIS_EN_CHARGE {
            return;
        }
        let (_, mut e) = version_de("rustdesk", "1.5.4");
        e.plateforme = PLATEFORME.into();
        g.recevoir("s", Some(Ok(Catalogue { serie: 1, entrees: vec![e] })));
        assert_eq!(g.retour_possible("rustdesk"), None);
        // Une version d'avant qui n'est pas celle du catalogue reste possible.
        g.installes.insert("rustdesk", Installe { version: "1.5.4".into(), precedente: Some("1.5.3".into()) });
        assert_eq!(g.retour_possible("rustdesk").as_deref(), Some("1.5.3"));
    }

    /// Une page web s'ouvre telle quelle dans le navigateur : en HTTPS,
    /// avec un hôte, et sous un nom qui n'est pas déjà celui d'un module.
    #[test]
    fn les_pages_web_sont_en_https() {
        for page in PAGES {
            let hote = page.adresse.strip_prefix("https://").unwrap_or_default();
            assert!(!hote.is_empty() && !hote.starts_with('/'), "adresse : {}", page.adresse);
            assert!(page.adresse.chars().all(|c| c.is_ascii_graphic()), "adresse : {}", page.adresse);
            assert!(CONNUS.iter().all(|m| m.nom != page.nom), "nom pris : {}", page.nom);
        }
    }
}
