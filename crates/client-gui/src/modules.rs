//! Le gestionnaire de modules : installer, mettre à jour, revenir en arrière
//! et désinstaller les programmes que le catalogue signé de son serveur
//! propose (PLAN.md, « Le gestionnaire de modules »). RustDesk d'abord.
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
//! Dans le profil, sans droits d'administrateur, comme ki-chat lui-même. Une
//! version s'installe dans son propre dossier, puis `actuelle` bascule d'un
//! coup : un téléchargement raté ou refusé ne touche jamais à ce qui marche,
//! et la version d'avant reste là pour revenir en arrière.
//!
//! # Ce qui est vérifié
//!
//! Le catalogue : sa signature, avec la clé gravée dans ce binaire, et sa
//! série, jamais plus basse que la dernière vue sur ce serveur. Le fichier :
//! sa taille exacte (le téléchargement s'arrête net au-delà), son empreinte
//! SHA-256, et sa forme (un exécutable Windows commence par `MZ`). Un échec,
//! quel qu'il soit, est dit, et rien de ce qui est installé ne bouge.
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
}

pub(crate) const CONNUS: &[ModuleConnu] = &[ModuleConnu {
    id: "rustdesk",
    nom: "RustDesk",
    description: "La prise en main à distance : un membre du groupe peut te dépanner, \
                  avec ton accord à chaque fois.",
    fichier: "rustdesk.exe",
}];

fn connu(id: &str) -> Option<&'static ModuleConnu> {
    CONNUS.iter().find(|m| m.id == id)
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
/// fichier encore ouvert) attendra le prochain passage.
fn nettoyer(dossier: &Path) {
    let garder: Vec<String> =
        ["actuelle", "precedente"].iter().filter_map(|f| lire_version(&dossier.join(f))).collect();
    let Ok(entrees) = std::fs::read_dir(dossier) else { return };
    for entree in entrees.flatten() {
        let nom = entree.file_name().to_string_lossy().into_owned();
        if nom == "actuelle" || nom == "precedente" || garder.contains(&nom) {
            continue;
        }
        let chemin = entree.path();
        let _ = if chemin.is_dir() { std::fs::remove_dir_all(&chemin) } else { std::fs::remove_file(&chemin) };
    }
}

/// Le fichier a-t-il la taille, l'empreinte et la forme que le catalogue
/// annonce ?
fn verifier_fichier(chemin: &Path, entree: &Entree) -> anyhow::Result<()> {
    use sha2::Digest as _;
    let taille = std::fs::metadata(chemin)?.len();
    anyhow::ensure!(
        taille == entree.taille,
        "le fichier fait {taille} octets, le catalogue en annonce {} — refusé",
        entree.taille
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
        if debut.len() < 2 {
            debut.extend_from_slice(&tampon[..lu.min(2 - debut.len())]);
        }
        hachage.update(&tampon[..lu]);
    }
    anyhow::ensure!(
        ki_modules::en_hex(&hachage.finalize()) == entree.sha256,
        "le fichier n'est pas celui du catalogue (empreinte différente) — refusé"
    );
    #[cfg(windows)]
    anyhow::ensure!(debut.starts_with(b"MZ"), "le fichier n'est pas un exécutable Windows — refusé");
    Ok(())
}

/// Cette version est-elle déjà là, intacte ? Revenir à une version gardée
/// ne la retélécharge pas.
fn deja_la(racine: &Path, module: &ModuleConnu, entree: &Entree) -> bool {
    let fichier = racine.join(module.id).join(&entree.version).join(module.fichier);
    fichier.is_file() && verifier_fichier(&fichier, entree).is_ok()
}

/// Où se pose le téléchargement d'une version : dans le dossier du module,
/// pour que la mise en place soit un simple renommage sur le même volume.
fn chemin_telechargement(racine: &Path, module: &ModuleConnu, entree: &Entree) -> PathBuf {
    racine.join(module.id).join(format!(".telechargement-{}", entree.version))
}

/// Met en place un fichier téléchargé : vérifié, rangé dans le dossier de
/// sa version, puis la bascule. Le fichier téléchargé est consommé, ou
/// effacé s'il est refusé.
pub(crate) fn poser(racine: &Path, module: &ModuleConnu, entree: &Entree, telecharge: &Path) -> anyhow::Result<()> {
    let verdict = poser_verifie(racine, module, entree, telecharge);
    let _ = std::fs::remove_file(telecharge);
    verdict
}

fn poser_verifie(racine: &Path, module: &ModuleConnu, entree: &Entree, telecharge: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        entree.module == module.id && entree.plateforme == PLATEFORME,
        "ce fichier est pour {} sous {}, pas pour {} sous {PLATEFORME}",
        entree.module,
        entree.plateforme,
        module.id
    );
    verifier_fichier(telecharge, entree)?;
    let dossier = racine.join(module.id);
    let version = dossier.join(&entree.version);
    let provisoire = dossier.join(format!(".pose-{}", entree.version));
    let _ = std::fs::remove_dir_all(&provisoire);
    std::fs::create_dir_all(&provisoire)?;
    std::fs::rename(telecharge, provisoire.join(module.fichier))?;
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

/// Télécharge l'actif d'une entrée, sans jamais dépasser la taille
/// annoncée. `progression` reçoit les octets reçus.
fn telecharger(entree: &Entree, dest: &Path, progression: &dyn Fn(u64)) -> anyhow::Result<()> {
    anyhow::ensure!(entree.url.starts_with("https://"), "adresse non chiffrée — refusée");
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
        .get(&entree.url)
        .set("User-Agent", AGENT)
        .call()?;
    // Un octet de plus que prévu suffit à savoir que c'est trop.
    let mut lecteur = reponse.into_reader().take(entree.taille + 1);
    let mut fichier = std::fs::File::create(dest)?;
    let mut tampon = vec![0u8; 64 * 1024];
    let mut fait = 0u64;
    loop {
        let lu = lecteur.read(&mut tampon)?;
        if lu == 0 {
            break;
        }
        fait += lu as u64;
        anyhow::ensure!(fait <= entree.taille, "le fichier est plus gros que ne l'annonce le catalogue — refusé");
        fichier.write_all(&tampon[..lu])?;
        progression(fait);
    }
    fichier.sync_all()?;
    anyhow::ensure!(fait == entree.taille, "téléchargement incomplet ({fait} octets sur {})", entree.taille);
    Ok(())
}

/// Installe ou met à jour : télécharge si besoin, vérifie, met en place.
fn installer(racine: &Path, module: &ModuleConnu, entree: &Entree, progression: &dyn Fn(u64)) -> anyhow::Result<()> {
    if deja_la(racine, module, entree) {
        basculer(&racine.join(module.id), &entree.version)?;
        return Ok(());
    }
    let dest = chemin_telechargement(racine, module, entree);
    if let Err(e) = telecharger(entree, &dest, progression) {
        let _ = std::fs::remove_file(&dest);
        return Err(e);
    }
    poser(racine, module, entree, &dest)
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
        let Some(racine) = racine() else { return };
        for module in CONNUS {
            if let Some(i) = installe(&racine, module) {
                self.installes.insert(module.id, i);
            }
        }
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
        faire: impl FnOnce(&Path, &dyn Fn(u64)) -> anyhow::Result<String> + Send + 'static,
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
            let progression = |fait: u64| {
                if let Travail::EnCours { fait: f, .. } = &mut *etat.lock().unwrap() {
                    *f = fait;
                }
                ctx.request_repaint_after(Duration::from_millis(100));
            };
            let resultat = faire(&racine, &progression).map_err(|e| {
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
        self.lancer(module, quoi, entree.taille, ctx, move |racine, progression| {
            installer(racine, module, &entree, progression)?;
            Ok(format!("{} {} installé", module.nom, entree.version))
        });
    }

    /// Revient à la version précédente — et refuse celle du catalogue, pour
    /// ne pas la reproposer aussitôt.
    /// La version d'avant, si y revenir a un sens : quand c'est celle que le
    /// catalogue propose (après un retour en arrière), c'est « Passer à »
    /// qui y mène, et la version d'avant ne se refuse pas en y allant.
    pub(crate) fn retour_possible(&self, id: &str) -> Option<String> {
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
        self.lancer(module, format!("Retour à la version précédente de {}", module.nom), 0, ctx, move |racine, _| {
            let version = revenir(racine, module)?;
            Ok(format!("{} est revenu à la version {version}", module.nom))
        });
    }

    /// Désinstalle un module.
    pub(crate) fn desinstaller(&mut self, id: &str, ctx: &egui::Context) {
        let Some(module) = connu(id) else { return };
        self.lancer(module, format!("Désinstallation de {}", module.nom), 0, ctx, move |racine, _| {
            desinstaller(racine, module)?;
            Ok(format!("{} est désinstallé", module.nom))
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

    const MODULE: ModuleConnu =
        ModuleConnu { id: "essai", nom: "Essai", description: "un module de test", fichier: "essai.exe" };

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
        poser(racine, &MODULE, entree, &dest)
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
}
