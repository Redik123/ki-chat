//! Horizon, Minecraft réécrit en Rust, et le pack KI du serveur du groupe
//! (PLAN.md, « Le gestionnaire de modules »). Deux modules :
//!
//! - `horizon` : le programme d'installation du lanceur officiel. ki-chat le
//!   lance une fois sans fenêtre (`setup --quiet`), puis l'efface : le
//!   lanceur se met à jour tout seul, et c'est lui qu'on ouvre ensuite.
//! - `horizon-ki` : le pack KI, une liste de mods dont le catalogue signe le
//!   fichier (taille et empreinte de chaque mod comprises). ki-chat les
//!   télécharge avec lui, puis, par la ligne de commande du lanceur, les pose
//!   dans une instance à part, figée sur la version du jeu du serveur, avec
//!   le serveur dans sa liste. Les autres instances du joueur ne bougent pas.
//!
//! # Le pack
//!
//! ```text
//! ki-horizon-pack 1
//! horizon nightly-2026-12-06-11cd443
//! instance KI · Horizon
//! serveur mc.baws.fun baws
//! mod ki_regard 0.1.0 2668743 <sha256> https://…/ki_regard.hmod
//! ```
//!
//! Les mods d'un client Horizon sont compilés pour une version exacte du
//! jeu : le pack fige l'instance sur la sienne (`instance version`), et la
//! rend aux mises à jour quand on le retire. Le jeu lit ses mods dans le
//! dossier de l'instance : `horizon-mods/<id>.hmod`, allumés par une ligne
//! `mod.<id>:true` de `horizon-mods.txt`, que l'on n'écrit que jeu fermé.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::modules::{self, Suivi};

/// L'identifiant du lanceur dans le catalogue.
pub(crate) const MODULE_LANCEUR: &str = "horizon";
/// L'identifiant du pack KI dans le catalogue.
pub(crate) const MODULE_PACK: &str = "horizon-ki";
/// Le fichier du pack, dans le dossier de sa version.
pub(crate) const FICHIER_PACK: &str = "pack-ki.txt";
pub(crate) const ENTETE_PACK: &str = "ki-horizon-pack 1";
/// Ce que le pack a posé dans Horizon, dans le dossier du module (à côté de
/// `actuelle`), pour savoir quoi retirer.
pub(crate) const FICHIER_APPLIQUE: &str = "applique";

/// Les mods téléchargés, dans le dossier d'une version du pack.
const DOSSIER_MODS: &str = "mods";
const MAX_OCTETS_PACK: u64 = 16 * 1024;
const MAX_MODS: usize = 32;
const MAX_TAILLE_MOD: u64 = 64 * 1024 * 1024;
/// Le jeu : rien ne bouge dans ses dossiers tant qu'il tourne.
const JEU: &str = "horizon-client.exe";
#[cfg(windows)]
const LANCEUR: &str = "horizon-launcher.exe";
/// Une commande ordinaire du lanceur, et le téléchargement d'une version
/// du jeu (plusieurs centaines de Mo).
const COURT: Duration = Duration::from_secs(90);
const LONG: Duration = Duration::from_secs(30 * 60);

// ---------------------------------------------------------------------
// Le pack.
// ---------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModPack {
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) taille: u64,
    pub(crate) sha256: String,
    pub(crate) url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Serveur {
    pub(crate) adresse: String,
    pub(crate) nom: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pack {
    /// La version du jeu, telle que le lanceur la nomme.
    pub(crate) horizon: String,
    /// Le nom de l'instance dédiée.
    pub(crate) instance: String,
    pub(crate) serveur: Option<Serveur>,
    pub(crate) mods: Vec<ModPack>,
}

/// Une version du jeu, ou un mot passé au lanceur : jamais un tiret
/// d'abord, qui se lirait comme une option.
fn etiquette(valeur: &str) -> bool {
    !valeur.is_empty()
        && valeur.len() <= 64
        && valeur.starts_with(|c: char| c.is_ascii_alphanumeric())
        && valeur.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Un nom montré dans le lanceur : du texte sur une ligne, court.
fn nom_lisible(valeur: &str) -> bool {
    !valeur.is_empty() && valeur.chars().count() <= 48 && !valeur.starts_with('-') && !valeur.chars().any(char::is_control)
}

/// Un identifiant de mod : il finit en nom de fichier et en clé de
/// `horizon-mods.txt`.
fn id_de_mod(valeur: &str) -> bool {
    !valeur.is_empty()
        && valeur.len() <= 48
        && valeur.starts_with(|c: char| c.is_ascii_lowercase())
        && valeur.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Une adresse de serveur, comme dans « Ajouter un serveur » du jeu.
fn adresse(valeur: &str) -> bool {
    !valeur.is_empty()
        && valeur.len() <= 253
        && valeur.starts_with(|c: char| c.is_ascii_alphanumeric())
        && valeur.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
}

/// Lit un pack, en refusant tout ce qui sort de son format : il dit ce que
/// ki-chat va télécharger et passer au lanceur.
pub(crate) fn lire_pack(texte: &str) -> Result<Pack, String> {
    let mut lignes = texte.lines().enumerate().map(|(i, l)| (i + 1, l.trim_end_matches('\r')));
    match lignes.find(|(_, l)| !l.trim().is_empty()) {
        Some((_, l)) if l.trim() == ENTETE_PACK => {}
        _ => return Err(format!("ce n'est pas un pack « {ENTETE_PACK} »")),
    }
    let (mut horizon, mut instance, mut serveur, mut mods) = (None, None, None, Vec::<ModPack>::new());
    for (numero, ligne) in lignes {
        let ligne = ligne.trim();
        if ligne.is_empty() || ligne.starts_with('#') {
            continue;
        }
        let (cle, reste) = ligne.split_once(' ').map_or((ligne, ""), |(c, r)| (c, r.trim()));
        let faute = |quoi: &str| format!("ligne {numero} : {quoi}");
        match cle {
            "horizon" => {
                if horizon.is_some() || !etiquette(reste) {
                    return Err(faute("version du jeu en double ou mal formée"));
                }
                horizon = Some(reste.to_string());
            }
            "instance" => {
                if instance.is_some() || !nom_lisible(reste) {
                    return Err(faute("nom d'instance en double ou mal formé"));
                }
                instance = Some(reste.to_string());
            }
            "serveur" => {
                let (adr, nom) = reste.split_once(' ').map_or((reste, "ki-chat"), |(a, n)| (a, n.trim()));
                if serveur.is_some() || !adresse(adr) || !nom_lisible(nom) {
                    return Err(faute("serveur en double ou mal formé"));
                }
                serveur = Some(Serveur { adresse: adr.to_string(), nom: nom.to_string() });
            }
            "mod" => {
                let champs: Vec<&str> = reste.split_whitespace().collect();
                let [id, version, taille, sha256, url] = champs[..] else {
                    return Err(faute("attendu : mod <id> <version> <taille> <sha256> <url>"));
                };
                let taille: u64 = taille.parse().map_err(|_| faute("taille illisible"))?;
                let bon = id_de_mod(id)
                    && etiquette(version)
                    && (1..=MAX_TAILLE_MOD).contains(&taille)
                    && sha256.len() == 64
                    && sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    && url.starts_with("https://")
                    && url.len() <= 512;
                if !bon {
                    return Err(faute(&format!("mod « {id} » mal formé")));
                }
                if mods.iter().any(|m| m.id == id) {
                    return Err(faute(&format!("mod « {id} » en double")));
                }
                mods.push(ModPack {
                    id: id.into(),
                    version: version.into(),
                    taille,
                    sha256: sha256.into(),
                    url: url.into(),
                });
                if mods.len() > MAX_MODS {
                    return Err(format!("plus de {MAX_MODS} mods"));
                }
            }
            autre => return Err(faute(&format!("« {autre} » inconnu"))),
        }
    }
    Ok(Pack {
        horizon: horizon.ok_or("la version du jeu (« horizon … ») manque")?,
        instance: instance.ok_or("le nom de l'instance (« instance … ») manque")?,
        serveur,
        mods,
    })
}

/// Le pack rangé dans le dossier d'une version.
fn pack_du_dossier(dossier: &Path) -> anyhow::Result<Pack> {
    let chemin = dossier.join(FICHIER_PACK);
    anyhow::ensure!(std::fs::metadata(&chemin)?.len() <= MAX_OCTETS_PACK, "pack trop gros");
    lire_pack(&std::fs::read_to_string(&chemin)?).map_err(anyhow::Error::msg)
}

fn chemin_mod(dossier: &Path, id: &str) -> PathBuf {
    dossier.join(DOSSIER_MODS).join(format!("{id}.hmod"))
}

/// Un mod téléchargé est-il celui du pack ? Un `.hmod` est une archive zip.
fn verifier_mod(chemin: &Path, m: &ModPack) -> anyhow::Result<()> {
    let debut = modules::verifier_empreinte(chemin, m.taille, &m.sha256)?;
    anyhow::ensure!(debut.starts_with(b"PK\x03\x04"), "le mod {} n'est pas un mod Horizon — refusé", m.id);
    Ok(())
}

/// Télécharge les mods du pack dans le dossier provisoire de sa version,
/// chacun vérifié : appelé avant la bascule, un mod refusé laisse tout tel
/// quel.
pub(crate) fn telecharger_mods(dossier: &Path, suivi: &Suivi) -> anyhow::Result<()> {
    let pack = pack_du_dossier(dossier)?;
    std::fs::create_dir_all(dossier.join(DOSSIER_MODS))?;
    let total: u64 = pack.mods.iter().map(|m| m.taille).sum();
    suivi.etape(format!("Téléchargement des {} mods du pack", pack.mods.len()), total);
    let mut avant = 0;
    for m in &pack.mods {
        let dest = chemin_mod(dossier, &m.id);
        modules::telecharger(&m.url, m.taille, &dest, &|fait| suivi.fait(avant + fait))?;
        verifier_mod(&dest, m)?;
        avant += m.taille;
    }
    Ok(())
}

/// Les mods de cette version du pack sont-ils tous là, intacts ?
pub(crate) fn mods_intacts(dossier: &Path) -> bool {
    pack_du_dossier(dossier).is_ok_and(|pack| pack.mods.iter().all(|m| verifier_mod(&chemin_mod(dossier, &m.id), m).is_ok()))
}

// ---------------------------------------------------------------------
// Ce qui a été posé dans Horizon.
// ---------------------------------------------------------------------

/// Ce que ki-chat a posé dans Horizon, pour le retirer ou le remplacer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Applique {
    /// La version du pack.
    pub(crate) version: String,
    /// L'instance du lanceur : son identifiant et son dossier.
    pub(crate) instance: String,
    pub(crate) home: PathBuf,
    pub(crate) mods: Vec<String>,
}

pub(crate) fn lire_applique(dossier_module: &Path) -> Option<Applique> {
    let texte = std::fs::read_to_string(dossier_module.join(FICHIER_APPLIQUE)).ok()?;
    let (mut version, mut instance, mut home, mut mods) = (None, None, None, Vec::new());
    for ligne in texte.lines() {
        match ligne.split_once(' ') {
            Some(("version", v)) => version = Some(v.to_string()),
            Some(("instance", v)) if etiquette(v) => instance = Some(v.to_string()),
            Some(("home", v)) if Path::new(v).is_absolute() => home = Some(PathBuf::from(v)),
            Some(("mod", v)) if id_de_mod(v) => mods.push(v.to_string()),
            _ => {}
        }
    }
    Some(Applique { version: version?, instance: instance?, home: home?, mods })
}

fn ecrire_applique(dossier_module: &Path, a: &Applique) -> std::io::Result<()> {
    let mut texte = format!("version {}\ninstance {}\nhome {}\n", a.version, a.instance, a.home.display());
    for m in &a.mods {
        texte.push_str(&format!("mod {m}\n"));
    }
    modules::ecrire_atomique(&dossier_module.join(FICHIER_APPLIQUE), texte.as_bytes())
}

// ---------------------------------------------------------------------
// Le lanceur.
// ---------------------------------------------------------------------

/// Le lanceur d'Horizon, vu de ki-chat : sa ligne de commande, et le jeu
/// qui tourne ou non. Un faux le remplace dans les essais : le vrai n'est
/// jamais appelé par eux.
pub(crate) trait Lanceur {
    fn present(&self) -> bool;
    fn jeu_ouvert(&self) -> bool;
    /// `horizon-launcher --json <args>`, et ce qu'il a répondu.
    fn json(&self, args: &[&str], delai: Duration) -> anyhow::Result<serde_json::Value>;
}

/// Où le lanceur est installé : là où le registre le dit, sinon à sa place
/// par défaut.
pub(crate) fn lanceur_installe() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let enregistre =
            crate::demarrage::registre::lire(r"Software\Horizon\Launcher", "InstallDir").map(PathBuf::from);
        let defaut = std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("Programs").join("Horizon Launcher"));
        enregistre.into_iter().chain(defaut).map(|d| d.join(LANCEUR)).find(|exe| exe.is_file())
    }
    #[cfg(not(windows))]
    None
}

pub(crate) struct LanceurReel {
    exe: Option<PathBuf>,
}

impl LanceurReel {
    pub(crate) fn trouver() -> Self {
        Self { exe: lanceur_installe() }
    }
}

impl Lanceur for LanceurReel {
    fn present(&self) -> bool {
        self.exe.is_some()
    }

    fn jeu_ouvert(&self) -> bool {
        modules::processus_en_marche(JEU)
    }

    fn json(&self, args: &[&str], delai: Duration) -> anyhow::Result<serde_json::Value> {
        let exe = self.exe.as_deref().ok_or_else(|| anyhow::anyhow!("le lanceur d'Horizon n'est pas installé"))?;
        let mut tout = vec!["--json"];
        tout.extend_from_slice(args);
        lire_json(&executer(exe, &tout, delai)?)
    }
}

/// Lance un programme sans fenêtre, attend sa fin (pas au-delà de `delai`)
/// et rend ce qu'il a écrit. Un échec rend sa dernière ligne d'erreur.
fn executer(exe: &Path, args: &[&str], delai: Duration) -> anyhow::Result<String> {
    let mut commande = std::process::Command::new(exe);
    commande
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        commande.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    }
    let mut enfant = commande.spawn()?;
    // Chaque sortie lue dans un fil, bornée : un programme qui écrit sans
    // fin ne remplit pas la mémoire, et un tube que garde un petit-enfant
    // n'empêche pas de conclure.
    let lire = |flux: Option<Box<dyn std::io::Read + Send>>| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut texte = String::new();
            if let Some(flux) = flux {
                let _ = flux.take(1 << 20).read_to_string(&mut texte);
            }
            let _ = tx.send(texte);
        });
        rx
    };
    let sortie = lire(enfant.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
    let erreurs = lire(enfant.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
    let debut = Instant::now();
    let statut = loop {
        if let Some(statut) = enfant.try_wait()? {
            break statut;
        }
        if debut.elapsed() > delai {
            let _ = enfant.kill();
            let _ = enfant.wait();
            anyhow::bail!("le lanceur d'Horizon ne répond plus (au-delà de {} s)", delai.as_secs());
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let attendre = |rx: std::sync::mpsc::Receiver<String>| rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
    let (sortie, erreurs) = (attendre(sortie), attendre(erreurs));
    if !statut.success() {
        let raison = erreurs
            .lines()
            .chain(sortie.lines())
            .map(str::trim)
            .rfind(|l| !l.is_empty())
            .unwrap_or("sans message")
            .chars()
            .take(300)
            .collect::<String>();
        anyhow::bail!("le lanceur d'Horizon a refusé : {raison}");
    }
    Ok(sortie)
}

/// La réponse JSON du lanceur ; rien quand la commande n'a rien à dire.
fn lire_json(sortie: &str) -> anyhow::Result<serde_json::Value> {
    let texte = sortie.trim();
    if texte.is_empty() {
        return Ok(serde_json::Value::Null);
    }
    serde_json::from_str(texte)
        .or_else(|e| match texte.find(['{', '[']) {
            Some(debut) => serde_json::from_str(&texte[debut..]),
            None => Err(e),
        })
        .map_err(|e| anyhow::anyhow!("réponse du lanceur d'Horizon illisible ({e})"))
}

/// Installe le lanceur avec son programme d'installation, sans fenêtre, à
/// sa place par défaut dans le profil, avec un raccourci sur le bureau.
pub(crate) fn installer_lanceur(setup: &Path) -> anyhow::Result<()> {
    executer(setup, &["setup", "--quiet", "--desktop-shortcut"], Duration::from_secs(5 * 60))?;
    anyhow::ensure!(lanceur_installe().is_some(), "l'installation d'Horizon n'a pas laissé de lanceur");
    Ok(())
}

/// Ouvre la fenêtre de désinstallation d'Horizon : c'est elle qui demande
/// quoi garder.
pub(crate) fn ouvrir_desinstallation(exe: &Path) -> anyhow::Result<()> {
    std::process::Command::new(exe).arg("uninstall").spawn()?;
    Ok(())
}

// ---------------------------------------------------------------------
// Poser le pack dans Horizon, et l'en retirer.
// ---------------------------------------------------------------------

/// Une instance du lanceur.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Instance {
    id: String,
    nom: String,
    home: PathBuf,
}

/// Les instances Horizon du lanceur (pas celles de Minecraft: Java Edition,
/// qui ont leur Java).
fn instances(lanceur: &dyn Lanceur) -> anyhow::Result<Vec<Instance>> {
    let liste = lanceur.json(&["instance", "list"], COURT)?;
    let liste = liste.as_array().ok_or_else(|| anyhow::anyhow!("liste des instances illisible"))?;
    Ok(liste
        .iter()
        .filter(|i| i.get("java").is_none_or(serde_json::Value::is_null))
        .filter_map(|i| {
            let id = i.get("id")?.as_str()?;
            let home = PathBuf::from(i.get("home")?.as_str()?);
            (etiquette(id) && home.is_absolute()).then(|| Instance {
                id: id.to_string(),
                nom: i.get("name").and_then(|n| n.as_str()).unwrap_or_default().to_string(),
                home,
            })
        })
        .collect())
}

/// L'instance du pack : celle déjà utilisée, sinon celle qui porte son nom,
/// sinon une nouvelle.
fn instance_du_pack(lanceur: &dyn Lanceur, nom: &str, deja: Option<&str>) -> anyhow::Result<Instance> {
    let trouver = |liste: &[Instance]| {
        deja.and_then(|id| liste.iter().find(|i| i.id == id)).or_else(|| liste.iter().find(|i| i.nom == nom)).cloned()
    };
    if let Some(instance) = trouver(&instances(lanceur)?) {
        return Ok(instance);
    }
    lanceur.json(&["instance", "create", nom], COURT)?;
    instances(lanceur)?
        .into_iter()
        .find(|i| i.nom == nom)
        .ok_or_else(|| anyhow::anyhow!("l'instance « {nom} » n'a pas été créée"))
}

/// `horizon-mods.txt` mis à jour : les lignes `mod.<id>:…` de `retirer` et
/// de `allumer` partent, puis chaque mod de `allumer` est allumé. Le reste
/// (touches choisies, mémoire, autres mods) ne bouge pas.
fn liste_des_mods(texte: &str, retirer: &[String], allumer: &[String]) -> String {
    let notre = |ligne: &str| {
        ligne
            .strip_prefix("mod.")
            .and_then(|r| r.split_once(':'))
            .is_some_and(|(id, _)| retirer.iter().chain(allumer).any(|m| m == id))
    };
    let mut lignes: Vec<String> =
        texte.lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.is_empty() && !notre(l)).map(String::from).collect();
    lignes.extend(allumer.iter().map(|id| format!("mod.{id}:true")));
    let mut sortie = lignes.join("\n");
    if !sortie.is_empty() {
        sortie.push('\n');
    }
    sortie
}

/// Enlève de ce dossier de jeu des mods posés par le pack.
fn enlever_mods(home: &Path, ids: &[String]) -> anyhow::Result<()> {
    if ids.is_empty() || !home.is_dir() {
        return Ok(());
    }
    for id in ids {
        match std::fs::remove_file(home.join("horizon-mods").join(format!("{id}.hmod"))) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    let liste = home.join("horizon-mods.txt");
    if let Ok(texte) = std::fs::read_to_string(&liste) {
        modules::ecrire_atomique(&liste, liste_des_mods(&texte, ids, &[]).as_bytes())?;
    }
    Ok(())
}

/// Copie les mods du pack dans le dossier de l'instance et les allume ;
/// ceux d'une version d'avant qui n'y sont plus partent.
fn poser_mods(source: &Path, home: &Path, pack: &Pack, anciens: &[String]) -> anyhow::Result<()> {
    let dossier = home.join("horizon-mods");
    std::fs::create_dir_all(&dossier)?;
    let ids: Vec<String> = pack.mods.iter().map(|m| m.id.clone()).collect();
    let partis: Vec<String> = anciens.iter().filter(|a| !ids.contains(a)).cloned().collect();
    for id in &partis {
        match std::fs::remove_file(dossier.join(format!("{id}.hmod"))) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    for m in &pack.mods {
        let cible = dossier.join(format!("{}.hmod", m.id));
        let provisoire = dossier.join(format!("{}.hmod.ki-chat", m.id));
        std::fs::copy(source.join(format!("{}.hmod", m.id)), &provisoire)?;
        std::fs::rename(&provisoire, &cible)?;
    }
    let liste = home.join("horizon-mods.txt");
    let texte = std::fs::read_to_string(&liste).unwrap_or_default();
    modules::ecrire_atomique(&liste, liste_des_mods(&texte, &partis, &ids).as_bytes())?;
    Ok(())
}

/// Pose dans Horizon la version `version` du pack, installée dans
/// `dossier_module` : la version du jeu (téléchargée par le lanceur s'il
/// le faut), l'instance dédiée figée dessus, ses mods, le serveur dans sa
/// liste. La première fois, c'est elle que « Jouer » lance.
pub(crate) fn appliquer(
    dossier_module: &Path,
    version: &str,
    lanceur: &dyn Lanceur,
    suivi: &Suivi,
) -> anyhow::Result<String> {
    let dossier = dossier_module.join(version);
    let pack = pack_du_dossier(&dossier)?;
    anyhow::ensure!(mods_intacts(&dossier), "les mods du pack sont abîmés : désinstalle le pack, puis réinstalle-le");
    anyhow::ensure!(lanceur.present(), "installe d'abord Horizon");
    anyhow::ensure!(!lanceur.jeu_ouvert(), "Horizon est ouvert : quitte le jeu, puis recommence");
    let avant = lire_applique(dossier_module);

    suivi.etape("Vérification de la version d'Horizon…", 0);
    let installees = lanceur.json(&["versions", "--installed"], COURT)?;
    let deja = installees
        .get("installed")
        .and_then(|v| v.as_array())
        .is_some_and(|v| v.iter().any(|t| t.as_str() == Some(pack.horizon.as_str())));
    if !deja {
        suivi.etape(format!("Téléchargement d'Horizon {} par son lanceur (quelques minutes)…", pack.horizon), 0);
        lanceur.json(&["install", &pack.horizon], LONG)?;
    }

    suivi.etape(format!("Préparation de l'instance « {} »…", pack.instance), 0);
    let instance = instance_du_pack(lanceur, &pack.instance, avant.as_ref().map(|a| a.instance.as_str()))?;
    lanceur.json(&["instance", "version", &instance.id, &pack.horizon], COURT)?;

    suivi.etape("Pose des mods…", 0);
    let anciens = match &avant {
        Some(a) if a.home == instance.home => a.mods.clone(),
        Some(a) => {
            // L'instance d'avant a disparu ou changé : ses mods partent.
            enlever_mods(&a.home, &a.mods)?;
            Vec::new()
        }
        None => Vec::new(),
    };
    poser_mods(&dossier.join(DOSSIER_MODS), &instance.home, &pack, &anciens)?;

    if let Some(serveur) = &pack.serveur {
        let liste = lanceur.json(&["multiplayer", "list", "--instance", &instance.id], COURT)?;
        let present = liste.as_array().is_some_and(|l| {
            l.iter().any(|s| s.get("address").and_then(|a| a.as_str()).is_some_and(|a| a.eq_ignore_ascii_case(&serveur.adresse)))
        });
        if !present {
            let args = ["multiplayer", "add", &serveur.adresse, "--name", &serveur.nom, "--instance", &instance.id];
            lanceur.json(&args, COURT)?;
        }
    }
    if avant.is_none() {
        lanceur.json(&["instance", "select", &instance.id], COURT)?;
    }

    let applique = Applique {
        version: version.to_string(),
        instance: instance.id.clone(),
        home: instance.home.clone(),
        mods: pack.mods.iter().map(|m| m.id.clone()).collect(),
    };
    ecrire_applique(dossier_module, &applique)?;
    Ok(format!("Pack KI {version} posé dans l'instance « {} » d'Horizon", instance.nom))
}

/// Retire d'Horizon ce que le pack y a posé : ses mods, et la version
/// figée de l'instance, rendue aux mises à jour. L'instance et ses mondes
/// restent. Sans lanceur, les mods partent quand même.
pub(crate) fn retirer(dossier_module: &Path, lanceur: &dyn Lanceur) -> anyhow::Result<()> {
    let Some(applique) = lire_applique(dossier_module) else { return Ok(()) };
    anyhow::ensure!(!lanceur.jeu_ouvert(), "Horizon est ouvert : quitte le jeu, puis recommence");
    enlever_mods(&applique.home, &applique.mods)?;
    if lanceur.present() && instances(lanceur)?.iter().any(|i| i.id == applique.instance) {
        lanceur.json(&["instance", "version", &applique.instance, "latest"], COURT)?;
    }
    std::fs::remove_file(dossier_module.join(FICHIER_APPLIQUE))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Un dossier temporaire, effacé à la fin du test.
    struct Dossier(PathBuf);

    impl Dossier {
        fn neuf(nom: &str) -> Self {
            let d = std::env::temp_dir().join(format!("ki-chat-horizon-{nom}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
    }

    impl Drop for Dossier {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Un faux lanceur : des instances, des versions, des serveurs, et le
    /// journal de ce qu'on lui a demandé.
    struct FauxLanceur {
        jeu_ouvert: bool,
        versions: RefCell<Vec<String>>,
        instances: RefCell<Vec<(String, String, PathBuf)>>,
        serveurs: RefCell<Vec<String>>,
        appels: RefCell<Vec<String>>,
        racine: PathBuf,
    }

    impl FauxLanceur {
        fn nouveau(racine: &Path) -> Self {
            let defaut = racine.join("horizon");
            std::fs::create_dir_all(&defaut).unwrap();
            Self {
                jeu_ouvert: false,
                versions: RefCell::new(vec!["nightly-2026-11-18-dd67b76".into()]),
                instances: RefCell::new(vec![("horizon".into(), "Horizon".into(), defaut)]),
                serveurs: RefCell::new(Vec::new()),
                appels: RefCell::new(Vec::new()),
                racine: racine.to_path_buf(),
            }
        }

        fn appels(&self) -> Vec<String> {
            self.appels.borrow().clone()
        }
    }

    impl Lanceur for FauxLanceur {
        fn present(&self) -> bool {
            true
        }

        fn jeu_ouvert(&self) -> bool {
            self.jeu_ouvert
        }

        fn json(&self, args: &[&str], _delai: Duration) -> anyhow::Result<serde_json::Value> {
            self.appels.borrow_mut().push(args.join(" "));
            Ok(match args {
                ["versions", "--installed"] => serde_json::json!({ "installed": *self.versions.borrow() }),
                ["install", tag] => {
                    self.versions.borrow_mut().push(tag.to_string());
                    serde_json::json!({ "installed": tag })
                }
                ["instance", "list"] => serde_json::Value::Array(
                    self.instances
                        .borrow()
                        .iter()
                        .map(|(id, nom, home)| serde_json::json!({ "id": id, "name": nom, "home": home, "java": null }))
                        .chain([serde_json::json!({ "id": "java", "name": "KI · Horizon", "home": "C:\\java", "java": {} })])
                        .collect(),
                ),
                ["instance", "create", nom] => {
                    let home = self.racine.join("instances").join("ki-horizon");
                    std::fs::create_dir_all(&home).unwrap();
                    self.instances.borrow_mut().push(("ki-horizon".into(), nom.to_string(), home));
                    serde_json::Value::Null
                }
                ["multiplayer", "list", ..] => serde_json::Value::Array(
                    self.serveurs.borrow().iter().map(|a| serde_json::json!({ "name": "x", "address": a })).collect(),
                ),
                ["multiplayer", "add", adresse, ..] => {
                    self.serveurs.borrow_mut().push(adresse.to_string());
                    serde_json::Value::Null
                }
                _ => serde_json::Value::Null,
            })
        }
    }

    /// Un mod imaginaire : une archive zip pour la forme.
    fn faux_mod(id: &str, version: &str) -> (Vec<u8>, String) {
        let contenu = format!("PK\x03\x04 le mod {id} {version}").into_bytes();
        let ligne = format!(
            "mod {id} {version} {} {} https://exemple.org/{id}.hmod",
            contenu.len(),
            ki_modules::empreinte(&contenu)
        );
        (contenu, ligne)
    }

    /// Range une version du pack dans le dossier du module, comme après son
    /// installation.
    fn ranger_pack(dossier_module: &Path, version: &str, mods: &[(&str, &str)]) {
        let dossier = dossier_module.join(version);
        std::fs::create_dir_all(dossier.join(DOSSIER_MODS)).unwrap();
        let mut texte = format!(
            "{ENTETE_PACK}\nhorizon nightly-2026-12-06-11cd443\ninstance KI · Horizon\nserveur mc.baws.fun baws\n"
        );
        for (id, v) in mods {
            let (contenu, ligne) = faux_mod(id, v);
            std::fs::write(chemin_mod(&dossier, id), contenu).unwrap();
            texte.push_str(&ligne);
            texte.push('\n');
        }
        std::fs::write(dossier.join(FICHIER_PACK), texte).unwrap();
    }

    #[test]
    fn un_pack_se_lit_et_refuse_ce_qui_sort_du_format() {
        let (_, ligne) = faux_mod("ki_regard", "0.1.0");
        let bon = format!("{ENTETE_PACK}\r\n# un commentaire\r\nhorizon nightly-2026-12-06-11cd443\r\ninstance KI · Horizon\r\nserveur mc.baws.fun baws\r\n{ligne}\r\n");
        let pack = lire_pack(&bon).unwrap();
        assert_eq!(pack.horizon, "nightly-2026-12-06-11cd443");
        assert_eq!(pack.instance, "KI · Horizon");
        assert_eq!(pack.serveur, Some(Serveur { adresse: "mc.baws.fun".into(), nom: "baws".into() }));
        assert_eq!(pack.mods.len(), 1);

        for mauvais in [
            bon.replace(ENTETE_PACK, "ki-horizon-pack 2"),
            bon.replace("horizon nightly", "horizon --nightly"),
            bon.replace("instance KI · Horizon", "instance -x"),
            bon.replace("mc.baws.fun", "mc.baws.fun/../x"),
            bon.replace("ki_regard", "../regard"),
            bon.replace("https://", "http://"),
            format!("{bon}{ligne}\n"),
            format!("{bon}inconnu 1\n"),
            bon.replace("horizon nightly-2026-12-06-11cd443\r\n", ""),
        ] {
            assert!(lire_pack(&mauvais).is_err(), "accepté à tort : {mauvais}");
        }
    }

    #[test]
    fn la_liste_des_mods_garde_ce_qui_n_est_pas_a_nous() {
        let avant = "mod.voltz:true\nkey.ki_regard.ouvrir:key.keyboard.r\nmod.ki_regard:false\nmod.ki_vitrine:true\n";
        let apres = liste_des_mods(avant, &["ki_vitrine".into()], &["ki_regard".into(), "ki_map_client".into()]);
        assert_eq!(apres, "mod.voltz:true\nkey.ki_regard.ouvrir:key.keyboard.r\nmod.ki_regard:true\nmod.ki_map_client:true\n");
        assert_eq!(liste_des_mods("", &[], &[]), "");
    }

    #[test]
    fn poser_mettre_a_jour_et_retirer_le_pack() {
        let d = Dossier::neuf("cycle");
        let module = d.0.join("modules").join(MODULE_PACK);
        let lanceur = FauxLanceur::nouveau(&d.0);
        let suivi = Suivi::muet();

        ranger_pack(&module, "1", &[("ki_regard", "0.1.0"), ("ki_vitrine", "0.1.0")]);
        let message = appliquer(&module, "1", &lanceur, &suivi).unwrap();
        assert!(message.contains("KI · Horizon"), "{message}");
        let home = d.0.join("instances").join("ki-horizon");
        assert!(home.join("horizon-mods").join("ki_regard.hmod").is_file());
        assert_eq!(
            std::fs::read_to_string(home.join("horizon-mods.txt")).unwrap(),
            "mod.ki_regard:true\nmod.ki_vitrine:true\n"
        );
        assert_eq!(
            lanceur.appels(),
            [
                "versions --installed",
                "install nightly-2026-12-06-11cd443",
                "instance list",
                "instance create KI · Horizon",
                "instance list",
                "instance version ki-horizon nightly-2026-12-06-11cd443",
                "multiplayer list --instance ki-horizon",
                "multiplayer add mc.baws.fun --name baws --instance ki-horizon",
                "instance select ki-horizon",
            ]
        );
        // L'instance du joueur n'a rien reçu, ni sa liste de mods.
        assert!(!d.0.join("horizon").join("horizon-mods").exists());
        let applique = lire_applique(&module).unwrap();
        assert_eq!((applique.version.as_str(), applique.instance.as_str()), ("1", "ki-horizon"));

        // Une version suivante : un mod part, un arrive, rien n'est recréé
        // ni resélectionné, et ce que le joueur a mis dans la liste reste.
        std::fs::write(home.join("horizon-mods.txt"), "mod.ki_regard:true\nmod.ki_vitrine:true\nmod.perso:true\n").unwrap();
        ranger_pack(&module, "2", &[("ki_regard", "0.2.0"), ("ki_map_client", "0.1.0")]);
        lanceur.appels.borrow_mut().clear();
        appliquer(&module, "2", &lanceur, &suivi).unwrap();
        assert!(!home.join("horizon-mods").join("ki_vitrine.hmod").exists());
        assert!(home.join("horizon-mods").join("ki_map_client.hmod").is_file());
        assert_eq!(
            std::fs::read_to_string(home.join("horizon-mods.txt")).unwrap(),
            "mod.perso:true\nmod.ki_regard:true\nmod.ki_map_client:true\n"
        );
        assert_eq!(
            lanceur.appels(),
            [
                "versions --installed",
                "instance list",
                "instance version ki-horizon nightly-2026-12-06-11cd443",
                "multiplayer list --instance ki-horizon",
            ]
        );

        // Retirer : les mods partent, l'instance suit de nouveau les mises à
        // jour, et elle reste avec ses mondes.
        lanceur.appels.borrow_mut().clear();
        retirer(&module, &lanceur).unwrap();
        assert!(!home.join("horizon-mods").join("ki_regard.hmod").exists());
        assert_eq!(std::fs::read_to_string(home.join("horizon-mods.txt")).unwrap(), "mod.perso:true\n");
        assert_eq!(lanceur.appels(), ["instance list", "instance version ki-horizon latest"]);
        assert!(lire_applique(&module).is_none());
        assert!(home.is_dir());
    }

    /// Jeu ouvert, ou mod abîmé : rien n'est demandé au lanceur, rien ne
    /// bouge.
    #[test]
    fn rien_ne_bouge_jeu_ouvert_ou_mod_abime() {
        let d = Dossier::neuf("refus");
        let module = d.0.join("modules").join(MODULE_PACK);
        let mut lanceur = FauxLanceur::nouveau(&d.0);
        lanceur.jeu_ouvert = true;
        ranger_pack(&module, "1", &[("ki_regard", "0.1.0")]);
        let erreur = appliquer(&module, "1", &lanceur, &Suivi::muet()).unwrap_err().to_string();
        assert!(erreur.contains("ouvert"), "{erreur}");
        assert!(lanceur.appels().is_empty());

        lanceur.jeu_ouvert = false;
        std::fs::write(chemin_mod(&module.join("1"), "ki_regard"), b"PK\x03\x04 autre chose").unwrap();
        assert!(appliquer(&module, "1", &lanceur, &Suivi::muet()).is_err());
        assert!(lanceur.appels().is_empty());
        assert!(lire_applique(&module).is_none());
    }

    /// Une instance déjà là sous le nom du pack sert, sans en créer une
    /// autre ; une instance Java du même nom ne compte pas.
    #[test]
    fn l_instance_du_meme_nom_sert() {
        let d = Dossier::neuf("nom");
        let lanceur = FauxLanceur::nouveau(&d.0);
        let home = d.0.join("deja");
        lanceur.instances.borrow_mut().push(("ki".into(), "KI · Horizon".into(), home.clone()));
        let trouvee = instance_du_pack(&lanceur, "KI · Horizon", None).unwrap();
        assert_eq!(trouvee, Instance { id: "ki".into(), nom: "KI · Horizon".into(), home });
        assert!(!lanceur.appels().iter().any(|a| a.starts_with("instance create")));
    }

    #[test]
    fn la_reponse_du_lanceur_se_lit() {
        assert_eq!(lire_json("").unwrap(), serde_json::Value::Null);
        assert_eq!(lire_json("Installing…\n{\"installed\": \"x\"}\n").unwrap()["installed"], "x");
        assert!(lire_json("pas du json").is_err());
    }
}
