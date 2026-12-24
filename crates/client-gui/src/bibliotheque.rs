//! La bibliothèque de jeux du groupe : la liste, ce qui en est installé sur ce
//! PC, et ce qui se télécharge.
//!
//! Tout vient de la liste signée ([`ki_modules::jeux`]), lue à une adresse
//! gravée ici. ki-chat ne connaît aucun jeu d'avance : en ajouter un ou le
//! mettre à jour ne demande ni un nouveau ki-chat, ni un nouveau serveur.
//!
//! # Sur le disque
//!
//! ```text
//! %LOCALAPPDATA%\ki-chat\jeux\
//!   liste.txt              la dernière bonne liste, avec sa signature
//!   .images\<sha256>.png   les images de la liste
//!   moulins\
//!     fiche.txt            ce qui est installé : le jeu tel que la liste le
//!                          donnait, dont sa version
//!     2026.12.24\          le jeu
//! ```
//!
//! `fiche.txt` fait foi, et change d'un coup : une version se télécharge, se
//! vérifie et se déballe entière à côté avant qu'elle ne bascule. Elle suffit
//! à lancer le jeu, hors ligne ou une fois qu'il a quitté la liste.
//!
//! Un jeu ouvert n'est jamais remplacé ni effacé. Windows laisserait faire à
//! moitié : supprimer ses fichiers un par un jusqu'au premier qui résiste.
//! D'où deux gardes : on demande d'abord si son programme tourne, et on
//! écarte un dossier d'un seul geste avant de l'effacer.

use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use ki_modules::ed25519_dalek::VerifyingKey;
use ki_modules::jeux::{self, Jeu, Liste};

use crate::{modules, zip_liste};

/// Où est la liste. Le nom du dépôt ne se montre nulle part.
const ADRESSE: &str = "https://raw.githubusercontent.com/Redik123/ki-bevy-games/main/jeux.txt";
/// En développement seulement, une autre liste : un fichier, ou une adresse
/// `http://127.0.0.1:…`.
const VARIABLE_LISTE_ESSAI: &str = "KI_LISTE_JEUX_ESSAI";

/// Entre deux lectures de la liste, page fermée.
const PERIODE: Duration = Duration::from_secs(6 * 3600);
/// Rouvrir la page ne redemande pas une liste lue à l'instant : GitHub sert la
/// même pendant cinq minutes.
const FRAICHE: Duration = Duration::from_secs(5 * 60);
/// Un jeu qui ne s'est pas mis à jour, ou une image qui n'est pas venue : pas
/// de nouvel essai avant.
const REESSAI: Duration = Duration::from_secs(30 * 60);
/// Les images en cours de lecture ou de téléchargement.
const IMAGES_EN_VOL: usize = 3;
/// Une image que personne n'a montrée pendant autant de passages rend sa
/// mémoire : elle se relira du disque. En passages, pas en secondes : ki-chat au
/// repos ne passe pas, et ne doit rien oublier.
const IMAGE_OUBLIEE: u64 = 600;
/// La taille d'une image dans la bibliothèque ; sa fiche la montre entière.
const VIGNETTE_PX: [u32; 2] = [640, 360];

const FICHE: &str = "fiche.txt";
const LISTE: &str = "liste.txt";
const IMAGES: &str = ".images";
/// La place prise par un jeu, dans un commentaire de sa fiche.
const PLACE: &str = "# place ";

/// Ce qu'un jeu peut peser et contenir, une fois déballé.
const BORNES: zip_liste::Bornes =
    zip_liste::Bornes { octets: 1024 * 1024 * 1024, fichiers: 10_000, profondeur: 8, nom: 120 };

/// Où vivent les jeux.
fn racine() -> Option<PathBuf> {
    Some(crate::essai::dossier_local()?.join("jeux"))
}

/// Où lire la liste. Un ki-chat de test et les tests ne vont jamais chercher
/// la vraie : sans la variable, ils n'en ont pas.
fn adresse_de_la_liste() -> Option<String> {
    if cfg!(debug_assertions) {
        if let Some(essai) = std::env::var(VARIABLE_LISTE_ESSAI).ok().filter(|v| !v.trim().is_empty()) {
            return Some(essai.trim().to_string());
        }
    }
    (!crate::essai::actif() && !cfg!(test)).then(|| ADRESSE.to_string())
}

// ---------------------------------------------------------------------
// Le disque : des fonctions sur un dossier donné, essayées par les tests.
// ---------------------------------------------------------------------

/// Un jeu installé.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Installe {
    pub(crate) jeu: Arc<Jeu>,
    /// Les octets qu'il occupe.
    pub(crate) place: u64,
}

impl Installe {
    fn dossier(&self, racine: &Path) -> PathBuf {
        racine.join(&self.jeu.id).join(&self.jeu.version)
    }
}

/// Lit un fichier sans dépasser `max` octets.
fn lire_borne(chemin: &Path, max: u64) -> Option<Vec<u8>> {
    let mut octets = Vec::new();
    std::fs::File::open(chemin).ok()?.take(max + 1).read_to_end(&mut octets).ok()?;
    (octets.len() as u64 <= max).then_some(octets)
}

/// Ce que dit la fiche d'un jeu, si son programme est bien là.
fn lire_fiche(racine: &Path, id: &str) -> Option<Installe> {
    let texte = String::from_utf8(lire_borne(&racine.join(id).join(FICHE), jeux::MAX_OCTETS as u64)?).ok()?;
    let mut lue = jeux::lire(&texte, ki_modules::Lecture::Souple).ok()?;
    let jeu = (lue.jeux.len() == 1).then(|| lue.jeux.remove(0)).filter(|j| j.id == id)?;
    let place = texte.lines().find_map(|l| l.strip_prefix(PLACE)?.trim().parse().ok()).unwrap_or(0);
    let installe = Installe { jeu: Arc::new(jeu), place };
    installe.dossier(racine).join(&installe.jeu.programme).is_file().then_some(installe)
}

/// Les jeux installés dans `racine`.
fn lire_installes(racine: &Path) -> HashMap<String, Installe> {
    let Ok(entrees) = std::fs::read_dir(racine) else { return HashMap::new() };
    entrees
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|id| ki_protocol::id_de_jeu_valide(id))
        .filter_map(|id| Some((id.clone(), lire_fiche(racine, &id)?)))
        .collect()
}

/// Ce programme tourne-t-il ? Windows ne laisse pas écrire dans un programme
/// ouvert : il suffit de le demander, sans rien écrire.
fn tourne(programme: &Path) -> bool {
    cfg!(windows) && programme.is_file() && std::fs::File::options().write(true).open(programme).is_err()
}

fn refuser_si_ouvert(racine: &Path, id: &str) -> anyhow::Result<()> {
    if let Some(i) = lire_fiche(racine, id) {
        anyhow::ensure!(!tourne(&i.dossier(racine).join(&i.jeu.programme)), "{} est ouvert : ferme-le d'abord", i.jeu.nom);
    }
    Ok(())
}

/// Renomme un dossier que l'on vient de remplir. L'antivirus y relit parfois
/// les fichiers neufs, et Windows refuse de renommer un dossier dont un
/// fichier est ouvert : on insiste quelques secondes.
fn renommer(de: &Path, vers: &Path) -> std::io::Result<()> {
    let mut essais = 0;
    loop {
        match std::fs::rename(de, vers) {
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && essais < 20 => {
                essais += 1;
                std::thread::sleep(Duration::from_millis(250));
            }
            fini => return fini,
        }
    }
}

/// Un programme de ce dossier tourne-t-il ? Celui d'un jeu est à la racine de
/// sa version : on regarde là, et un étage plus bas pour le dossier du jeu.
fn programme_ouvert(dossier: &Path) -> bool {
    let entrees = |d: &Path| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let ouvert = |p: &PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) && tourne(p);
    entrees(dossier).iter().any(|p| ouvert(p) || (p.is_dir() && entrees(p).iter().any(ouvert)))
}

/// Efface un dossier d'un seul tenant : écarté d'abord, effacé ensuite. Si un
/// programme y tourne, il reste entier. Il faut le demander : Windows refuse
/// de déplacer un dossier dont un fichier est ouvert, mais un programme lancé
/// ne compte pas pour tel.
fn effacer_dossier(dossier: &Path) -> std::io::Result<()> {
    if programme_ouvert(dossier) {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "un programme y est ouvert"));
    }
    let nom = dossier.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let ecarte = dossier.with_file_name(format!(".efface-{nom}"));
    let _ = std::fs::remove_dir_all(&ecarte);
    std::fs::rename(dossier, &ecarte)?;
    // Écarté, il ne compte plus : ce qui resterait part au prochain ménage.
    let _ = std::fs::remove_dir_all(&ecarte);
    Ok(())
}

/// Ce qui traîne dans le dossier d'un jeu : téléchargements restés en plan,
/// anciennes versions. Une version encore ouverte attendra.
fn nettoyer(racine: &Path, id: &str) {
    let dossier = racine.join(id);
    let garder = lire_fiche(racine, id).map(|i| i.jeu.version.clone());
    let Ok(entrees) = std::fs::read_dir(&dossier) else { return };
    for entree in entrees.flatten() {
        let nom = entree.file_name().to_string_lossy().into_owned();
        let chemin = entree.path();
        if nom == FICHE || Some(&nom) == garder.as_ref() {
            continue;
        }
        let _ = if !chemin.is_dir() {
            std::fs::remove_file(&chemin)
        } else if nom.starts_with('.') {
            std::fs::remove_dir_all(&chemin)
        } else {
            effacer_dossier(&chemin)
        };
    }
    // Rien d'installé, plus rien dedans : le dossier part aussi.
    if garder.is_none() {
        let _ = std::fs::remove_file(dossier.join(FICHE));
        let _ = std::fs::remove_dir(&dossier);
    }
}

/// Au démarrage : ce qu'un ki-chat arrêté en plein travail a laissé.
fn balayer(racine: &Path) {
    let restes = |dossier: &Path| {
        let Ok(entrees) = std::fs::read_dir(dossier) else { return };
        for entree in entrees.flatten() {
            let nom = entree.file_name().to_string_lossy().into_owned();
            if nom.starts_with('.') && nom != IMAGES {
                let chemin = entree.path();
                let _ = if chemin.is_dir() { std::fs::remove_dir_all(&chemin) } else { std::fs::remove_file(&chemin) };
            }
        }
    };
    restes(racine);
    for entree in std::fs::read_dir(racine).into_iter().flatten().flatten() {
        if entree.file_name().to_str().is_some_and(ki_protocol::id_de_jeu_valide) {
            restes(&entree.path());
        }
    }
}

/// Où en est un travail, pour la page. Rend faux si l'on n'en veut plus.
type Avancer<'a> = &'a dyn Fn(Etape, u64, u64) -> bool;

/// Installe un jeu, ou y met à jour : télécharge, vérifie, déballe à côté,
/// puis bascule. Rien ne change avant la bascule.
fn installer(racine: &Path, jeu: &Jeu, avancer: Avancer) -> anyhow::Result<()> {
    refuser_si_ouvert(racine, &jeu.id)?;
    nettoyer(racine, &jeu.id);
    let dossier = racine.join(&jeu.id);
    std::fs::create_dir_all(&dossier)?;
    let archive = dossier.join(format!(".telechargement-{}", jeu.version));
    let pose = dossier.join(format!(".pose-{}", jeu.version));
    let fait = poser(racine, jeu, &archive, &pose, avancer);
    let _ = std::fs::remove_file(&archive);
    let _ = std::fs::remove_dir_all(&pose);
    nettoyer(racine, &jeu.id);
    fait
}

fn poser(racine: &Path, jeu: &Jeu, archive: &Path, pose: &Path, avancer: Avancer) -> anyhow::Result<()> {
    telecharger(&jeu.url, jeu.taille, archive, &|fait| avancer(Etape::Telechargement, fait, jeu.taille))?;
    let debut = modules::verifier_empreinte(archive, jeu.taille, &jeu.sha256).map_err(|e| {
        tracing::warn!("jeux : {} {} : {e}", jeu.id, jeu.version);
        anyhow::anyhow!("le fichier reçu n'est pas celui qui a été publié, réessaie plus tard")
    })?;
    anyhow::ensure!(debut.starts_with(b"PK\x03\x04"), "ce n'est pas l'archive d'un jeu — refusé");
    let place = std::cell::Cell::new(0);
    zip_liste::extraire_arbre(archive, pose, &BORNES, &|fait, total| {
        place.set(total);
        avancer(Etape::MiseEnPlace, fait, total);
    })
    .map_err(anyhow::Error::msg)?;
    let mut debut = [0u8; 2];
    let programme = std::fs::File::open(pose.join(&jeu.programme)).and_then(|mut f| f.read_exact(&mut debut));
    anyhow::ensure!(
        programme.is_ok() && (!cfg!(windows) || &debut == b"MZ"),
        "l'archive n'a pas son programme (« {} ») — refusé",
        jeu.programme
    );
    anyhow::ensure!(avancer(Etape::MiseEnPlace, place.get(), place.get()), ANNULE);
    // Lancé pendant qu'on téléchargeait.
    refuser_si_ouvert(racine, &jeu.id)?;
    let version = racine.join(&jeu.id).join(&jeu.version);
    if version.exists() {
        effacer_dossier(&version).map_err(|_| anyhow::anyhow!("{} est ouvert : ferme-le d'abord", jeu.nom))?;
    }
    renommer(pose, &version)?;
    let fiche = format!("{}{PLACE}{}\n", jeu.fiche(), place.get());
    modules::ecrire_atomique(&racine.join(&jeu.id).join(FICHE), fiche.as_bytes())?;
    Ok(())
}

/// Désinstalle un jeu : tout son dossier, ou rien.
fn desinstaller(racine: &Path, id: &str) -> anyhow::Result<()> {
    refuser_si_ouvert(racine, id)?;
    let dossier = racine.join(id);
    if dossier.exists() {
        effacer_dossier(&dossier).map_err(|e| anyhow::anyhow!("un de ses fichiers est ouvert : ferme-le, puis recommence ({e})"))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Le réseau.
// ---------------------------------------------------------------------

const ANNULE: &str = "annulé";
/// La liste n'est pas là : le dépôt est encore vide.
const ABSENTE: &str = "pas encore de liste";

/// Ouvre ce qui est à cette adresse. HTTPS de bout en bout, redirections
/// comprises (GitHub renvoie vers son stockage) ; cette machine-ci pour un
/// essai, et un fichier pour la liste d'un essai.
fn ouvrir(adresse: &str) -> anyhow::Result<Box<dyn Read>> {
    #[cfg(test)]
    if let Some(fichier) = tests::servi(adresse) {
        return Ok(Box::new(std::fs::File::open(fichier)?));
    }
    let essai = cfg!(debug_assertions) && !adresse.starts_with("https://");
    if essai && !jeux::adresse_locale(adresse) {
        return Ok(Box::new(std::fs::File::open(adresse)?));
    }
    anyhow::ensure!(essai || adresse.starts_with("https://"), "adresse non chiffrée — refusée");
    let agent = ureq::AgentBuilder::new()
        .https_only(!essai)
        .redirects(if essai { 0 } else { 5 })
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .build();
    match agent.get(adresse).set("User-Agent", modules::AGENT).call() {
        Ok(reponse) => Ok(Box::new(reponse.into_reader())),
        Err(ureq::Error::Status(404, _)) => anyhow::bail!(ABSENTE),
        // Le code suffit : l'erreur d'ureq redonne l'adresse, que la page
        // montrerait.
        Err(ureq::Error::Status(code, _)) => anyhow::bail!("le site répond {code}"),
        Err(ureq::Error::Transport(t)) => {
            tracing::warn!("jeux : {t}");
            anyhow::bail!("pas de connexion à Internet, ou le site ne répond pas")
        }
    }
}

/// Télécharge exactement `taille` octets. `suite` reçoit les octets reçus ; il
/// rend faux pour arrêter là.
fn telecharger(adresse: &str, taille: u64, dest: &Path, suite: &dyn Fn(u64) -> bool) -> anyhow::Result<()> {
    // Un octet de plus que prévu suffit à savoir que c'est trop.
    let mut lecteur = ouvrir(adresse)?.take(taille + 1);
    let mut fichier = std::fs::File::create(dest)?;
    let mut tampon = vec![0u8; 64 * 1024];
    let mut fait = 0u64;
    loop {
        let lu = lecteur.read(&mut tampon).map_err(|_| anyhow::anyhow!("la connexion s'est coupée"))?;
        if lu == 0 {
            break;
        }
        fait += lu as u64;
        anyhow::ensure!(fait <= taille, "le fichier est plus gros qu'annoncé — refusé");
        fichier.write_all(&tampon[..lu])?;
        anyhow::ensure!(suite(fait), ANNULE);
    }
    fichier.sync_all()?;
    anyhow::ensure!(fait == taille, "la connexion s'est coupée avant la fin");
    Ok(())
}

/// Lit la liste à son adresse, la vérifie, et la garde sur le disque si elle
/// ne recule pas. `vue` : la série de la dernière bonne.
fn chercher_la_liste(racine: &Path, cle: &VerifyingKey, adresse: &str, vue: Option<u64>) -> anyhow::Result<Liste> {
    let mut octets = Vec::new();
    ouvrir(adresse)?.take(jeux::MAX_OCTETS as u64 + 1).read_to_end(&mut octets)?;
    let liste = jeux::verifier(cle, &octets).map_err(anyhow::Error::msg)?;
    if let Some(vue) = vue.filter(|v| liste.serie < *v) {
        anyhow::bail!("la liste reçue (série {}) est plus ancienne que celle d'ici ({vue}) — refusée", liste.serie);
    }
    std::fs::create_dir_all(racine)?;
    modules::ecrire_atomique(&racine.join(LISTE), &octets)?;
    Ok(liste)
}

/// L'image d'un jeu : sur le disque si elle y est, intacte, sinon téléchargée
/// et vérifiée ; décodée dans les bornes de la liste, et ramenée à `borne`.
fn chercher_image(racine: &Path, image: &jeux::Image, borne: [u32; 2]) -> anyhow::Result<egui::ColorImage> {
    let dossier = racine.join(IMAGES);
    let chemin = dossier.join(format!("{}.png", image.sha256));
    let intacte = |c: &Path| lire_borne(c, image.taille).filter(|o| ki_modules::empreinte(o) == image.sha256);
    let octets = match intacte(&chemin) {
        Some(octets) => octets,
        None => {
            std::fs::create_dir_all(&dossier)?;
            // Un nom à soi : la vignette et la grande peuvent se chercher
            // en même temps.
            let provisoire = dossier.join(format!(".{}-{}", image.sha256, borne[0]));
            let recue = telecharger(&image.url, image.taille, &provisoire, &|_| true).map(|()| intacte(&provisoire));
            let octets = match recue {
                Ok(Some(octets)) => octets,
                autre => {
                    let _ = std::fs::remove_file(&provisoire);
                    autre?;
                    anyhow::bail!("ce n'est pas l'image de la liste — refusée");
                }
            };
            std::fs::rename(&provisoire, &chemin)?;
            octets
        }
    };
    let mut lecteur = image::ImageReader::with_format(std::io::Cursor::new(octets), image::ImageFormat::Png);
    let mut limites = image::Limits::default();
    limites.max_image_width = Some(jeux::MAX_IMAGE_PX[0]);
    limites.max_image_height = Some(jeux::MAX_IMAGE_PX[1]);
    limites.max_alloc = Some(32 * 1024 * 1024);
    lecteur.limits(limites);
    let rgba = crate::images::reduire(lecteur.decode()?.into_rgba8(), Some(borne));
    let taille = [rgba.width() as usize, rgba.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(taille, rgba.as_raw()))
}

/// Les images que ni la liste ni un jeu installé ne montrent plus.
fn nettoyer_images(racine: &Path, gardees: &HashSet<String>) {
    let Ok(entrees) = std::fs::read_dir(racine.join(IMAGES)) else { return };
    for entree in entrees.flatten() {
        let nom = entree.file_name().to_string_lossy().into_owned();
        if nom.strip_suffix(".png").is_none_or(|sha| !gardees.contains(sha)) {
            let _ = std::fs::remove_file(entree.path());
        }
    }
}

// ---------------------------------------------------------------------
// L'état, pour l'interface.
// ---------------------------------------------------------------------

/// Ce que l'on sait de la liste, quand il n'y a rien à montrer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EtatListe {
    /// La clé des jeux n'existe pas encore dans ce ki-chat.
    PasOuverte,
    /// Demandée, rien reçu encore.
    Attente,
    /// Il n'y a pas encore de liste à son adresse.
    Absente,
    /// Lue, d'aujourd'hui ou d'hier.
    Prete,
    /// Pas pu la lire, et aucune en réserve.
    Echec(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Etape {
    Telechargement,
    MiseEnPlace,
    Retrait,
}

/// Un jeu dans la bibliothèque, tel que la page le montre.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fiche {
    /// Ce qu'en dit la liste ; s'il n'y est plus, ce qu'elle en disait quand
    /// il a été installé.
    pub(crate) jeu: Arc<Jeu>,
    pub(crate) installe: Option<Installe>,
    /// La liste le propose encore : il s'installe, se met à jour, se joue à
    /// plusieurs.
    pub(crate) propose: bool,
}

impl Fiche {
    /// Installé, et la liste en propose une autre version.
    pub(crate) fn a_mettre_a_jour(&self) -> bool {
        self.propose && self.installe.as_ref().is_some_and(|i| i.jeu.version != self.jeu.version)
    }
}

/// Le travail en cours.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Travail {
    pub(crate) id: String,
    pub(crate) etape: Etape,
    pub(crate) fait: u64,
    pub(crate) total: u64,
}

enum Ordre {
    /// `demande` : par un clic. Une mise à jour toute seule qui échoue n'en
    /// parle qu'au journal : le jeu d'avant marche toujours.
    Installer { jeu: Arc<Jeu>, demande: bool },
    Desinstaller,
}

/// Ce que rendent les fils de fond.
enum Nouvelle {
    Liste(anyhow::Result<Liste>),
    Fini { id: String, version: Option<String>, demande: bool, resultat: anyhow::Result<()> },
    Image { cle: (String, bool), image: anyhow::Result<egui::ColorImage> },
}

/// Ce que les fils de fond et l'interface se partagent.
#[derive(Default)]
struct Partage {
    nouvelles: Vec<Nouvelle>,
    travail: Option<Travail>,
}

enum EtatImage {
    EnVol,
    /// Et la dernière fois qu'elle s'est vue ([`Bibliotheque::passage`]).
    Prete(egui::TextureHandle, Cell<u64>),
    /// Pas venue ; à retenter plus tard.
    Echec(Instant),
}

pub(crate) struct Bibliotheque {
    racine: Option<PathBuf>,
    cle: Option<VerifyingKey>,
    liste: Option<Liste>,
    etat: EtatListe,
    /// Pourquoi la dernière lecture a échoué, quand on a gardé la précédente.
    pub(crate) souci: Option<String>,
    lecture_en_cours: bool,
    derniere_lecture: Option<Instant>,
    installes: HashMap<String, Installe>,
    fiches: Vec<Fiche>,
    file: VecDeque<(String, Ordre)>,
    annuler: Arc<AtomicBool>,
    partage: Arc<Mutex<Partage>>,
    /// Le dernier échec de chaque jeu, montré sur sa fiche.
    echecs: HashMap<String, String>,
    /// Les mises à jour qui n'ont pas marché d'elles-mêmes : le jeu, la
    /// version, et quand.
    a_reessayer: HashMap<String, (String, Instant)>,
    passage: u64,
    /// Par empreinte, la vignette (faux) et la grande (vrai).
    images: HashMap<(String, bool), EtatImage>,
}

impl Bibliotheque {
    /// Relit ce qui est sur le disque : la dernière bonne liste, les jeux
    /// installés. Le réseau attend [`Bibliotheque::avancer`].
    pub(crate) fn charger() -> Self {
        let cle = jeux::cle_des_jeux().unwrap_or_else(|e| {
            tracing::warn!("jeux : {e}");
            None
        });
        let racine = racine();
        if let Some(racine) = &racine {
            balayer(racine);
        }
        Self::neuve(racine, cle)
    }

    pub(crate) fn neuve(racine: Option<PathBuf>, cle: Option<VerifyingKey>) -> Self {
        let (mut liste, mut installes) = (None, HashMap::new());
        if let Some(racine) = &racine {
            liste = cle.as_ref().and_then(|cle| {
                jeux::verifier(cle, &lire_borne(&racine.join(LISTE), jeux::MAX_OCTETS as u64)?).ok()
            });
            installes = lire_installes(racine);
        }
        let etat = match (&cle, &liste) {
            (None, _) => EtatListe::PasOuverte,
            (_, Some(_)) => EtatListe::Prete,
            _ => EtatListe::Attente,
        };
        let mut b = Self {
            racine,
            cle,
            liste,
            etat,
            souci: None,
            lecture_en_cours: false,
            derniere_lecture: None,
            installes,
            fiches: Vec::new(),
            file: VecDeque::new(),
            annuler: Arc::default(),
            partage: Arc::default(),
            echecs: HashMap::new(),
            a_reessayer: HashMap::new(),
            passage: 0,
            images: HashMap::new(),
        };
        b.refaire_les_fiches();
        b
    }

    /// Les jeux à montrer, dans l'ordre de la liste — c'est le propriétaire
    /// qui le choisit —, puis ceux qui n'y sont plus.
    pub(crate) fn fiches(&self) -> &[Fiche] {
        &self.fiches
    }

    pub(crate) fn fiche(&self, id: &str) -> Option<&Fiche> {
        self.fiches.iter().find(|f| f.jeu.id == id)
    }

    pub(crate) fn etat(&self) -> &EtatListe {
        &self.etat
    }

    pub(crate) fn lecture_en_cours(&self) -> bool {
        self.lecture_en_cours
    }

    fn refaire_les_fiches(&mut self) {
        let mut fiches: Vec<Fiche> = Vec::new();
        for jeu in self.liste.iter().flat_map(|l| &l.jeux).filter(|j| j.plateforme == modules::PLATEFORME) {
            let installe = self.installes.get(&jeu.id).cloned();
            fiches.push(Fiche { jeu: Arc::new(jeu.clone()), installe, propose: true });
        }
        let mut partis: Vec<Fiche> = self
            .installes
            .values()
            .filter(|i| fiches.iter().all(|f| f.jeu.id != i.jeu.id))
            .map(|i| Fiche { jeu: i.jeu.clone(), installe: Some(i.clone()), propose: false })
            .collect();
        partis.sort_by(|a, b| a.jeu.nom.cmp(&b.jeu.nom));
        fiches.append(&mut partis);
        self.fiches = fiches;
    }

    /// Le programme d'un jeu installé, avec son dossier.
    pub(crate) fn programme(&self, id: &str) -> Option<(PathBuf, String)> {
        let installe = self.installes.get(id)?;
        Some((installe.dossier(self.racine.as_ref()?), installe.jeu.programme.clone()))
    }

    // --- La liste ---

    /// La page s'ouvre : une liste fraîche, si la dernière ne l'est plus.
    pub(crate) fn page_ouverte(&mut self, ctx: &egui::Context) {
        if self.derniere_lecture.is_none_or(|t| t.elapsed() > FRAICHE) {
            self.lire_la_liste(ctx);
        }
    }

    /// Lit la liste maintenant.
    pub(crate) fn lire_la_liste(&mut self, ctx: &egui::Context) {
        let (Some(racine), Some(cle)) = (self.racine.clone(), self.cle) else { return };
        if self.lecture_en_cours {
            return;
        }
        self.derniere_lecture = Some(Instant::now());
        let Some(adresse) = adresse_de_la_liste() else {
            if self.liste.is_none() {
                self.etat = EtatListe::Absente;
            }
            return;
        };
        self.lecture_en_cours = true;
        let vue = self.liste.as_ref().map(|l| l.serie);
        self.en_fond(ctx, move |_| Nouvelle::Liste(chercher_la_liste(&racine, &cle, &adresse, vue)));
    }

    fn recevoir_la_liste(&mut self, lue: anyhow::Result<Liste>) {
        self.lecture_en_cours = false;
        match lue {
            Ok(liste) => {
                tracing::info!("jeux : {}", liste.resume());
                for ignore in &liste.ignores {
                    tracing::warn!("jeux : laissé de côté — {ignore}");
                }
                self.liste = Some(liste);
                self.etat = EtatListe::Prete;
                self.souci = None;
                self.refaire_les_fiches();
                self.menage_des_images();
            }
            Err(e) => {
                let e = format!("{e:#}");
                tracing::info!("jeux : liste pas lue — {e}");
                if self.liste.is_some() {
                    self.souci = Some(e);
                } else if e == ABSENTE {
                    self.etat = EtatListe::Absente;
                } else {
                    self.etat = EtatListe::Echec(e);
                }
            }
        }
    }

    // --- Les jeux ---

    /// Installe ce jeu, ou le met à jour : tout de suite, ou à son tour.
    pub(crate) fn installer(&mut self, id: &str) {
        self.echecs.remove(id);
        self.prevoir(id, true);
    }

    fn prevoir(&mut self, id: &str, demande: bool) {
        let Some(jeu) = self.fiche(id).filter(|f| f.propose).map(|f| f.jeu.clone()) else { return };
        if !self.occupe(id) {
            self.file.push_back((id.to_string(), Ordre::Installer { jeu, demande }));
        }
    }

    pub(crate) fn desinstaller(&mut self, id: &str) {
        self.echecs.remove(id);
        if self.installes.contains_key(id) && !self.occupe(id) {
            self.file.push_front((id.to_string(), Ordre::Desinstaller));
        }
    }

    /// Renonce à installer ce jeu, commencé ou non.
    pub(crate) fn annuler(&mut self, id: &str) {
        self.file.retain(|(i, _)| i != id);
        if self.travail().is_some_and(|t| t.id == id) {
            self.annuler.store(true, Ordering::Relaxed);
        }
        // Ce qui se mettait à jour tout seul ne recommence pas aussitôt.
        if let Some(version) = self.fiche(id).map(|f| f.jeu.version.clone()) {
            self.a_reessayer.insert(id.to_string(), (version, Instant::now()));
        }
    }

    pub(crate) fn travail(&self) -> Option<Travail> {
        self.partage.lock().unwrap().travail.clone()
    }

    /// Ce jeu attend son tour.
    pub(crate) fn attend(&self, id: &str) -> bool {
        self.file.iter().any(|(i, _)| i == id)
    }

    fn occupe(&self, id: &str) -> bool {
        self.attend(id) || self.travail().is_some_and(|t| t.id == id)
    }

    pub(crate) fn echec(&self, id: &str) -> Option<&str> {
        self.echecs.get(id).map(String::as_str)
    }

    pub(crate) fn oublier_l_echec(&mut self, id: &str) {
        self.echecs.remove(id);
    }

    /// Le tour de garde, à chaque passage de la logique : prend ce que les
    /// fils de fond ont fini, relit la liste de temps en temps, met à jour les
    /// jeux installés si on le veut, et lance le travail suivant. `ouvert` dit
    /// si l'on joue à ce jeu en ce moment.
    pub(crate) fn avancer(&mut self, ctx: &egui::Context, tout_seul: bool, ouvert: &dyn Fn(&str) -> bool) {
        self.passage += 1;
        let passage = self.passage;
        self.images.retain(|_, e| !matches!(e, EtatImage::Prete(_, vue) if passage - vue.get() > IMAGE_OUBLIEE));
        let nouvelles = std::mem::take(&mut self.partage.lock().unwrap().nouvelles);
        for nouvelle in nouvelles {
            match nouvelle {
                Nouvelle::Liste(lue) => self.recevoir_la_liste(lue),
                Nouvelle::Fini { id, version, demande, resultat } => self.travail_fini(id, version, demande, resultat),
                Nouvelle::Image { cle, image } => {
                    let etat = match image {
                        Ok(i) => {
                            let nom = format!("jeu-{}-{}", cle.0, cle.1);
                            EtatImage::Prete(ctx.load_texture(nom, i, egui::TextureOptions::LINEAR), Cell::new(self.passage))
                        }
                        Err(e) => {
                            tracing::info!("jeux : image pas lue — {e:#}");
                            EtatImage::Echec(Instant::now())
                        }
                    };
                    self.images.insert(cle, etat);
                }
            }
        }
        if self.derniere_lecture.is_none_or(|t| t.elapsed() > PERIODE) {
            self.lire_la_liste(ctx);
        }
        if tout_seul {
            for id in self.mises_a_jour(ouvert) {
                self.prevoir(&id, false);
            }
        }
        self.travailler(ctx, ouvert);
    }

    /// Les jeux installés à mettre à jour d'eux-mêmes : pas ouverts, et pas
    /// après un échec récent sur cette version.
    fn mises_a_jour(&self, ouvert: &dyn Fn(&str) -> bool) -> Vec<String> {
        self.fiches
            .iter()
            .filter(|f| f.a_mettre_a_jour() && !self.occupe(&f.jeu.id) && !ouvert(&f.jeu.id))
            .filter(|f| {
                self.a_reessayer.get(&f.jeu.id).is_none_or(|(v, quand)| *v != f.jeu.version || quand.elapsed() > REESSAI)
            })
            .map(|f| f.jeu.id.clone())
            .collect()
    }

    /// Prend le premier travail de la file dont le jeu n'est pas ouvert. Un
    /// seul à la fois.
    fn travailler(&mut self, ctx: &egui::Context, ouvert: &dyn Fn(&str) -> bool) {
        let Some(racine) = self.racine.clone() else { return };
        if self.travail().is_some() {
            return;
        }
        let Some(ou) = self.file.iter().position(|(id, _)| !ouvert(id)) else { return };
        let Some((id, ordre)) = self.file.remove(ou) else { return };
        let (etape, version, demande) = match &ordre {
            Ordre::Installer { jeu, demande } => (Etape::Telechargement, Some(jeu.version.clone()), *demande),
            Ordre::Desinstaller => (Etape::Retrait, None, true),
        };
        self.annuler.store(false, Ordering::Relaxed);
        self.partage.lock().unwrap().travail = Some(Travail { id: id.clone(), etape, fait: 0, total: 0 });
        let (annuler, reveil) = (self.annuler.clone(), ctx.clone());
        self.en_fond(ctx, move |partage| {
            let resultat = match &ordre {
                Ordre::Desinstaller => desinstaller(&racine, &id),
                Ordre::Installer { jeu, .. } => installer(&racine, jeu, &|etape, fait, total| {
                    if let Some(t) = &mut partage.lock().unwrap().travail {
                        (t.etape, t.fait, t.total) = (etape, fait, total);
                    }
                    reveil.request_repaint_after(Duration::from_millis(100));
                    !annuler.load(Ordering::Relaxed)
                }),
            };
            partage.lock().unwrap().travail = None;
            Nouvelle::Fini { id, version, demande, resultat }
        });
    }

    fn travail_fini(&mut self, id: String, version: Option<String>, demande: bool, resultat: anyhow::Result<()>) {
        match resultat {
            Ok(()) => {
                tracing::info!("jeux : {id} {}", version.map_or("désinstallé".into(), |v| format!("{v} installé")));
                self.a_reessayer.remove(&id);
            }
            Err(e) => {
                let e = format!("{e:#}");
                tracing::warn!("jeux : {id} — {e}");
                if let Some(version) = version {
                    self.a_reessayer.insert(id.clone(), (version, Instant::now()));
                }
                if demande && e != ANNULE {
                    self.echecs.insert(id.clone(), e);
                }
            }
        }
        // Le disque fait foi, que ça ait marché ou non.
        match self.racine.as_ref().and_then(|r| lire_fiche(r, &id)) {
            Some(i) => self.installes.insert(id, i),
            None => self.installes.remove(&id),
        };
        self.refaire_les_fiches();
    }

    /// Fait quelque chose sur un fil à part, et rend la nouvelle à
    /// [`Bibliotheque::avancer`], qu'il réveille.
    fn en_fond(&self, ctx: &egui::Context, faire: impl FnOnce(&Mutex<Partage>) -> Nouvelle + Send + 'static) {
        let (partage, ctx) = (self.partage.clone(), ctx.clone());
        std::thread::spawn(move || {
            let nouvelle = faire(&partage);
            partage.lock().unwrap().nouvelles.push(nouvelle);
            ctx.request_repaint();
        });
    }

    // --- Les images ---

    /// L'image d'un jeu, si elle est là. `grande` : entière, pour sa fiche ;
    /// réduite, pour la bibliothèque.
    pub(crate) fn image_prete(&self, jeu: &Jeu, grande: bool) -> Option<egui::TextureHandle> {
        match self.images.get(&(jeu.image.as_ref()?.sha256.clone(), grande)) {
            Some(EtatImage::Prete(t, vue)) => {
                vue.set(self.passage);
                Some(t.clone())
            }
            _ => None,
        }
    }

    /// Cette image se voit et n'est pas là : la chercher, si ce n'est pas déjà
    /// en cours. La page le redemande à chaque image qu'elle dessine.
    pub(crate) fn demander_image(&mut self, ctx: &egui::Context, id: &str, grande: bool) {
        let Some(image) = self.fiche(id).and_then(|f| f.jeu.image.clone()) else { return };
        let cle = (image.sha256.clone(), grande);
        match self.images.get(&cle) {
            Some(EtatImage::Prete(..) | EtatImage::EnVol) => return,
            Some(EtatImage::Echec(quand)) if quand.elapsed() < REESSAI => return,
            _ => {}
        }
        let en_vol = self.images.values().filter(|e| matches!(e, EtatImage::EnVol)).count();
        let Some(racine) = self.racine.clone().filter(|_| en_vol < IMAGES_EN_VOL) else { return };
        self.images.insert(cle.clone(), EtatImage::EnVol);
        let borne = if grande { jeux::MAX_IMAGE_PX } else { VIGNETTE_PX };
        self.en_fond(ctx, move |_| {
            let image = chercher_image(&racine, &image, borne);
            Nouvelle::Image { cle, image }
        });
    }

    fn menage_des_images(&self) {
        let Some(racine) = self.racine.clone() else { return };
        let jeux = self.liste.iter().flat_map(|l| &l.jeux).chain(self.installes.values().map(|i| &*i.jeu));
        let gardees: HashSet<String> = jeux.filter_map(|j| Some(j.image.as_ref()?.sha256.clone())).collect();
        std::thread::spawn(move || nettoyer_images(&racine, &gardees));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zip_liste::fabrique::{archive, piece, Piece};
    use ki_modules::ed25519_dalek::SigningKey;

    /// Ce que les tests « publient » : une adresse, un fichier.
    static SITE: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());

    pub(super) fn servi(adresse: &str) -> Option<PathBuf> {
        SITE.lock().unwrap().iter().rev().find(|(a, _)| a == adresse).map(|(_, f)| f.clone())
    }

    struct Dossier(PathBuf);

    impl Dossier {
        fn neuf(nom: &str) -> Self {
            let d = std::env::temp_dir().join(format!("ki-bibliotheque-{nom}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(d.join("site")).unwrap();
            Self(d)
        }

        fn jeux(&self) -> PathBuf {
            self.0.join("jeux")
        }

        fn contenu(&self, ou: &str) -> Vec<String> {
            let Ok(lu) = std::fs::read_dir(self.jeux().join(ou)) else { return Vec::new() };
            let mut noms: Vec<_> = lu.flatten().map(|e| e.file_name().into_string().unwrap()).collect();
            noms.sort();
            noms
        }

        /// Publie un fichier ; rend son adresse.
        fn publier(&self, nom: &str, octets: &[u8]) -> String {
            let chemin = self.0.join("site").join(nom);
            std::fs::write(&chemin, octets).unwrap();
            let adresse = format!("https://essai.test/{}/{nom}", self.0.file_name().unwrap().to_str().unwrap());
            SITE.lock().unwrap().push((adresse.clone(), chemin));
            adresse
        }

        /// Un jeu dont l'archive est publiée.
        fn jeu(&self, id: &str, version: &str, pieces: &[Piece]) -> Jeu {
            let octets = archive(pieces);
            let url = self.publier(&format!("{id}-{version}.zip"), &octets);
            Jeu {
                id: id.into(),
                nom: format!("Le jeu {id}"),
                phrase: "Une phrase.".into(),
                description: vec!["Un paragraphe.".into()],
                version: version.into(),
                plateforme: modules::PLATEFORME.into(),
                joueurs: (1, 4),
                salon: true,
                programme: "Le jeu.exe".into(),
                url,
                taille: octets.len() as u64,
                sha256: ki_modules::empreinte(&octets),
                image: None,
                nouveautes: vec![],
            }
        }
    }

    impl Drop for Dossier {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn pieces(quoi: &str) -> Vec<Piece> {
        vec![
            piece("Le jeu.exe", format!("MZ\u{90} {quoi}").as_bytes()),
            piece("licences.txt", b"MIT"),
            piece("projet/cartes/village.json", quoi.as_bytes()),
        ]
    }

    fn installer_sans_suivi(racine: &Path, jeu: &Jeu) -> anyhow::Result<()> {
        installer(racine, jeu, &|_, _, _| true)
    }

    #[test]
    fn installer_mettre_a_jour_desinstaller() {
        let d = Dossier::neuf("cycle");
        let r = d.jeux();
        let v1 = d.jeu("moulins", "1.0", &pieces("un"));
        installer_sans_suivi(&r, &v1).unwrap();
        let i = lire_fiche(&r, "moulins").unwrap();
        assert_eq!(*i.jeu, v1);
        assert_eq!((i.jeu.version.as_str(), i.jeu.programme.as_str()), ("1.0", "Le jeu.exe"));
        let poids: usize = pieces("un").iter().map(|p| p.contenu.len()).sum();
        assert_eq!(i.place, poids as u64);
        assert_eq!(d.contenu("moulins"), ["1.0", FICHE]);

        // Annulée en route, la mise à jour ne laisse rien.
        let v2 = d.jeu("moulins", "1.1", &pieces("deux"));
        for etape in [Etape::Telechargement, Etape::MiseEnPlace] {
            let e = installer(&r, &v2, &|en_cours, _, _| en_cours != etape).unwrap_err();
            assert_eq!(e.to_string(), ANNULE);
            assert_eq!(d.contenu("moulins"), ["1.0", FICHE]);
        }
        // Menée au bout, elle remplace l'ancienne.
        installer_sans_suivi(&r, &v2).unwrap();
        assert_eq!(lire_fiche(&r, "moulins").unwrap().jeu.version, "1.1");
        assert_eq!(d.contenu("moulins"), ["1.1", FICHE]);
        assert_eq!(std::fs::read(r.join("moulins/1.1/projet/cartes/village.json")).unwrap(), b"deux");
        assert_eq!(lire_installes(&r).len(), 1);

        desinstaller(&r, "moulins").unwrap();
        assert!(!r.join("moulins").exists());
        desinstaller(&r, "moulins").unwrap();
    }

    /// Ce qui n'est pas exactement ce que la liste annonce ne s'installe pas,
    /// et ne dérange pas ce qui est là.
    #[test]
    fn un_telechargement_refuse_ne_change_rien() {
        let d = Dossier::neuf("refus");
        let r = d.jeux();
        let v1 = d.jeu("moulins", "1.0", &pieces("un"));
        installer_sans_suivi(&r, &v1).unwrap();
        let bon = d.jeu("moulins", "1.1", &pieces("deux"));
        let mut piegee = pieces("deux");
        piegee.push(piece("../../fiche.txt", b"x"));
        let mut faux = pieces("deux");
        faux[0] = piece("Le jeu.exe", b"#!/bin/sh");
        for (quoi, jeu) in [
            ("empreinte", Jeu { sha256: "ab".repeat(32), ..bon.clone() }),
            ("plus gros", Jeu { taille: bon.taille - 1, ..bon.clone() }),
            ("plus petit", Jeu { taille: bon.taille + 1, ..bon.clone() }),
            ("absent", Jeu { url: "http://essai.test/rien.zip".into(), ..bon.clone() }),
            ("programme absent", Jeu { programme: "Autre.exe".into(), ..bon.clone() }),
            ("programme dans un dossier", d.jeu("moulins", "1.2", &pieces("deux")[1..])),
            ("piégée", d.jeu("moulins", "1.3", &piegee)),
            #[cfg(windows)]
            ("pas un programme", d.jeu("moulins", "1.4", &faux)),
        ] {
            assert!(installer_sans_suivi(&r, &jeu).is_err(), "{quoi}");
            assert_eq!(d.contenu("moulins"), ["1.0", FICHE], "{quoi}");
        }
        // Un premier essai raté ne laisse pas même un dossier.
        assert!(installer_sans_suivi(&r, &d.jeu("neuf", "1.0", &pieces("x")[1..])).is_err());
        assert!(!r.join("neuf").exists());
    }

    /// Un ki-chat arrêté en plein travail ne laisse rien au suivant.
    #[test]
    fn le_demarrage_balaie_les_restes() {
        let d = Dossier::neuf("restes");
        let r = d.jeux();
        installer_sans_suivi(&r, &d.jeu("moulins", "1.0", &pieces("un"))).unwrap();
        std::fs::write(r.join("moulins").join(".telechargement-1.1"), b"en plan").unwrap();
        std::fs::create_dir_all(r.join("moulins/.pose-1.1/projet")).unwrap();
        std::fs::create_dir_all(r.join(".efface-tours/1.0")).unwrap();
        std::fs::create_dir_all(r.join(IMAGES)).unwrap();
        balayer(&r);
        assert_eq!(d.contenu("moulins"), ["1.0", FICHE]);
        assert_eq!(d.contenu(""), [IMAGES, "moulins"]);
    }

    /// Un jeu ouvert garde tous ses fichiers.
    #[cfg(windows)]
    #[test]
    fn un_jeu_ouvert_ne_perd_rien() {
        use std::os::windows::process::CommandExt as _;
        let d = Dossier::neuf("ouvert");
        let r = d.jeux();
        // L'interpréteur de commandes de Windows fait un programme commode :
        // il attend qu'on ferme son entrée.
        let systeme = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("cmd.exe");
        let programme = std::fs::read(systeme).unwrap();
        let avec = |quoi: &str| {
            let mut p = pieces(quoi);
            p[0] = piece("Le jeu.exe", &programme);
            p
        };
        let v1 = d.jeu("moulins", "1.0", &avec("un"));
        installer_sans_suivi(&r, &v1).unwrap();
        let dossier = r.join("moulins").join("1.0");
        // Lancé d'ailleurs : son dossier de travail ne retient pas le sien, et
        // Windows le laisserait déplacer.
        let mut jeu = std::process::Command::new(dossier.join("Le jeu.exe"))
            .current_dir(&d.0)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
            .spawn()
            .unwrap();
        let entier = || dossier.join("Le jeu.exe").is_file() && dossier.join("projet/cartes/village.json").is_file();
        let v2 = d.jeu("moulins", "1.1", &avec("deux"));
        for refus in [installer_sans_suivi(&r, &v2), installer_sans_suivi(&r, &v1), desinstaller(&r, "moulins")] {
            let refus = refus.unwrap_err().to_string();
            assert!(refus.contains("est ouvert"), "{refus}");
            assert!(entier());
        }
        // Même sans sa fiche — une version d'avant, restée ouverte —, le
        // ménage la laisse entière.
        std::fs::rename(r.join("moulins").join(FICHE), d.0.join(FICHE)).unwrap();
        nettoyer(&r, "moulins");
        assert!(entier());
        assert!(desinstaller(&r, "moulins").is_err());
        assert!(entier());
        drop(jeu.stdin.take());
        jeu.wait().unwrap();
        nettoyer(&r, "moulins");
        assert!(!r.join("moulins").exists());
    }

    fn signee(serie: u64, jeux: &[&Jeu], cle: &SigningKey) -> String {
        let corps: String = jeux.iter().map(|j| j.fiche().split_once("\n\n").unwrap().1.to_string() + "\n").collect();
        jeux::signer(&format!("{}\nserie {serie}\n\n{corps}", jeux::ENTETE), cle).unwrap()
    }

    /// La liste se garde, ne recule pas, et sert hors ligne ; une mauvaise ne
    /// remplace pas la bonne.
    #[test]
    fn la_liste_ne_recule_pas_et_sert_hors_ligne() {
        let d = Dossier::neuf("liste");
        let r = d.jeux();
        let cle = SigningKey::from_bytes(&[7; 32]);
        let publique = cle.verifying_key();
        let jeu = d.jeu("moulins", "1.0", &pieces("un"));
        let chercher = |texte: &str, vue| {
            chercher_la_liste(&r, &publique, &d.publier("jeux.txt", texte.as_bytes()), vue)
        };
        assert_eq!(chercher(&signee(4, &[&jeu], &cle), None).unwrap().serie, 4);
        let garde = std::fs::read(r.join(LISTE)).unwrap();
        for (texte, vue) in [
            (signee(3, &[&jeu], &cle), Some(4)),
            (signee(9, &[&jeu], &SigningKey::from_bytes(&[8; 32])), Some(4)),
            ("404: Not Found".to_string(), Some(4)),
            ("x".repeat(jeux::MAX_OCTETS + 1), Some(4)),
        ] {
            assert!(chercher(&texte, vue).is_err());
            assert_eq!(std::fs::read(r.join(LISTE)).unwrap(), garde);
        }
        assert!(chercher(&signee(4, &[&jeu], &cle), Some(4)).is_ok(), "la même se relit");

        // Au démarrage suivant, sans réseau.
        let b = Bibliotheque::neuve(Some(r.clone()), Some(publique));
        assert_eq!((b.etat(), b.fiches().len()), (&EtatListe::Prete, 1));
        // Une autre clé, ou aucune : la liste gardée ne vaut rien.
        let autre = SigningKey::from_bytes(&[8; 32]).verifying_key();
        assert_eq!(Bibliotheque::neuve(Some(r.clone()), Some(autre)).etat(), &EtatListe::Attente);
        assert_eq!(Bibliotheque::neuve(Some(r), None).etat(), &EtatListe::PasOuverte);
    }

    fn bibliotheque(d: &Dossier) -> Bibliotheque {
        Bibliotheque::neuve(Some(d.jeux()), Some(SigningKey::from_bytes(&[7; 32]).verifying_key()))
    }

    fn liste(serie: u64, jeux: &[&Jeu]) -> Liste {
        Liste { serie, jeux: jeux.iter().map(|j| (*j).clone()).collect(), ignores: vec![] }
    }

    /// Fait tourner la garde jusqu'à ce que rien ne bouge plus.
    fn laisser_faire(b: &mut Bibliotheque, tout_seul: bool, ouvert: &dyn Fn(&str) -> bool) {
        let ctx = egui::Context::default();
        let debut = Instant::now();
        loop {
            b.avancer(&ctx, tout_seul, ouvert);
            let calme = b.travail().is_none()
                && b.partage.lock().unwrap().nouvelles.is_empty()
                && b.file.iter().all(|(id, _)| ouvert(id));
            if calme {
                return;
            }
            assert!(debut.elapsed() < Duration::from_secs(60), "le travail ne finit pas");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn les_jeux_installes_se_mettent_a_jour_tout_seuls() {
        let d = Dossier::neuf("seuls");
        let mut b = bibliotheque(&d);
        let (v1, autre) = (d.jeu("moulins", "1.0", &pieces("un")), d.jeu("tours", "1.0", &pieces("x")));
        b.recevoir_la_liste(Ok(liste(1, &[&v1, &autre])));
        assert_eq!(b.fiches().len(), 2);
        b.installer("moulins");
        laisser_faire(&mut b, true, &|_| false);
        assert!(b.fiche("moulins").unwrap().installe.is_some());
        assert!(b.fiche("tours").unwrap().installe.is_none(), "on n'installe pas ce qu'on n'a pas demandé");

        let v2 = d.jeu("moulins", "1.1", &pieces("deux"));
        b.recevoir_la_liste(Ok(liste(2, &[&v2, &autre])));
        assert!(b.fiche("moulins").unwrap().a_mettre_a_jour());
        // Réglage éteint, ou jeu ouvert : rien.
        assert!(b.mises_a_jour(&|_| true).is_empty());
        laisser_faire(&mut b, false, &|_| false);
        laisser_faire(&mut b, true, &|_| true);
        assert_eq!(d.contenu("moulins"), ["1.0", FICHE]);
        laisser_faire(&mut b, true, &|_| false);
        assert_eq!(d.contenu("moulins"), ["1.1", FICHE]);
        assert!(!b.fiche("moulins").unwrap().a_mettre_a_jour());

        // Un échec se dit, et ne recommence pas en boucle.
        let v3 = Jeu { sha256: "ab".repeat(32), ..d.jeu("moulins", "1.2", &pieces("trois")) };
        b.recevoir_la_liste(Ok(liste(3, &[&v3])));
        laisser_faire(&mut b, true, &|_| false);
        assert_eq!(b.echec("moulins"), None, "le jeu d'avant marche toujours : rien à dire");
        assert!(b.mises_a_jour(&|_| false).is_empty());
        b.installer("moulins");
        laisser_faire(&mut b, false, &|_| false);
        assert!(b.echec("moulins").is_some(), "demandé, l'échec se dit");
        assert_eq!(d.contenu("moulins"), ["1.1", FICHE]);
        // Parti de la liste, il reste : installé, plus proposé.
        b.recevoir_la_liste(Ok(liste(4, &[])));
        let f = b.fiche("moulins").unwrap();
        assert!(!f.propose && !f.a_mettre_a_jour() && f.installe.is_some());
        assert!(b.programme("moulins").unwrap().0.ends_with("1.1"));
        b.desinstaller("moulins");
        laisser_faire(&mut b, true, &|_| false);
        assert!(b.fiches().is_empty() && !d.jeux().join("moulins").exists());
    }

    #[test]
    fn une_liste_perdue_garde_la_precedente() {
        let d = Dossier::neuf("perdue");
        let mut b = bibliotheque(&d);
        assert_eq!(b.etat(), &EtatListe::Attente);
        b.recevoir_la_liste(Err(anyhow::anyhow!(ABSENTE)));
        assert_eq!(b.etat(), &EtatListe::Absente);
        b.recevoir_la_liste(Err(anyhow::anyhow!("le site répond 500")));
        assert_eq!(b.etat(), &EtatListe::Echec("le site répond 500".into()));
        b.recevoir_la_liste(Ok(liste(1, &[&d.jeu("moulins", "1.0", &pieces("un"))])));
        b.recevoir_la_liste(Err(anyhow::anyhow!("le site répond 500")));
        assert_eq!((b.etat(), b.fiches().len()), (&EtatListe::Prete, 1));
        assert!(b.souci.is_some());
    }

    /// Une image se télécharge une fois, se vérifie à chaque lecture, et se
    /// refuse si elle est plus grande que prévu.
    #[test]
    fn les_images_sont_verifiees_et_bornees() {
        let d = Dossier::neuf("images");
        let r = d.jeux();
        let png = |l: u32, h: u32| {
            let mut octets = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(l, h, image::Rgba([90, 120, 60, 255]))
                .write_to(&mut octets, image::ImageFormat::Png)
                .unwrap();
            octets.into_inner()
        };
        let annonce = |nom: &str, octets: &[u8]| {
            jeux::Image {
                url: d.publier(nom, octets),
                taille: octets.len() as u64,
                sha256: ki_modules::empreinte(octets),
            }
        };
        let bonne = annonce("a.png", &png(1280, 720));
        assert_eq!(chercher_image(&r, &bonne, VIGNETTE_PX).unwrap().size, [640, 360]);
        // La source partie, le disque suffit.
        std::fs::remove_file(d.0.join("site").join("a.png")).unwrap();
        assert_eq!(chercher_image(&r, &bonne, jeux::MAX_IMAGE_PX).unwrap().size, [1280, 720]);
        // Abîmée sur le disque, elle se redemande.
        let rangee = r.join(IMAGES).join(format!("{}.png", bonne.sha256));
        std::fs::write(&rangee, b"autre chose").unwrap();
        assert!(chercher_image(&r, &bonne, VIGNETTE_PX).is_err());
        // Trop grande, ou pas une image.
        assert!(chercher_image(&r, &annonce("b.png", &png(1281, 10)), VIGNETTE_PX).is_err());
        assert!(chercher_image(&r, &annonce("c.png", b"GIF89a"), VIGNETTE_PX).is_err());
        nettoyer_images(&r, &HashSet::new());
        assert!(d.contenu(IMAGES).is_empty());
    }

    #[test]
    fn un_essai_ne_va_pas_sur_internet() {
        if std::env::var_os(VARIABLE_LISTE_ESSAI).is_none() {
            assert_eq!(adresse_de_la_liste(), None);
        }
        assert!(ADRESSE.starts_with("https://"));
        assert!(ouvrir("http://exemple.org/jeux.txt").is_err());
    }
}
