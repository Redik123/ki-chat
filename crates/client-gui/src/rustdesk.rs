//! RustDesk, piloté de l'extérieur : le binaire officiel, non modifié (le
//! module `rustdesk`), lancé en ligne de commande. Aucun code RustDesk ici.
//!
//! Ce qu'on sait de RustDesk 1.5.4 (lu dans ses sources, tag 1.5.4) :
//!
//! - L'exécutable publié est un lanceur : il extrait RustDesk dans
//!   `%LOCALAPPDATA%\rustdesk\`, le lance avec les mêmes arguments, et
//!   quitte aussitôt. Le RustDesk lancé lit **le nom du lanceur** : un nom
//!   qui porte `--<config>--` (un JSON `{"host", "key"}` en base64 URL sans
//!   `=`, inversé) le règle sur notre serveur, sans rien écrire ; `-qs-`
//!   dans le nom demande l'élévation au démarrage (ignoré si RustDesk est
//!   installé sur la machine). On ne renomme pas le module : on lui donne
//!   un second nom, par un lien physique, le temps d'un lancement.
//! - Ses réglages vivent dans `%APPDATA%\RustDesk\config\RustDesk2.toml`,
//!   le même fichier qu'un RustDesk installé, et rien ne permet d'en
//!   changer. Le temps de la session, ki-chat y pose la validation par
//!   clic et notre serveur (`custom-rendezvous-server` primerait sur le
//!   nom du fichier), et y coupe le son, après en avoir gardé une copie
//!   qu'il remet ensuite.
//! - Ce qu'il garde pour chaque PC distant vit dans
//!   `%APPDATA%\RustDesk\config\peers\<ID>.toml` : côté dépanneur, ki-chat
//!   y pose le clavier en mode « Traduire » la première fois.
//! - `--get-id` écrit l'identifiant sur la sortie standard, après les
//!   lignes du lanceur : la dernière ligne est la bonne.
//! - `--connect <ID> --request-approval` : se connecter sans mot de passe,
//!   en attendant que l'autre accepte.
//! - Il n'y a pas de `--quit` : RustDesk tourne dans un *job* Windows, que
//!   ki-chat ferme à la fin de la session — et que Windows ferme si
//!   ki-chat s'arrête, même brutalement.

use base64::Engine as _;
use ki_protocol::ConfigDepannage;

/// Le nom sous lequel lancer RustDesk pour qu'il se règle sur notre
/// serveur : `rustdesk--<config>--.exe`, ou `rustdesk-qs--<config>--.exe`
/// pour l'élévation au démarrage.
///
/// RustDesk découpe le nom sur `--` et essaie chaque morceau : la config ne
/// doit pas en contenir, ni finir par `-`. Sans élévation, elle ne doit pas
/// non plus contenir `-qs-` (le mode d'élévation se reconnaît n'importe où
/// dans le nom). Le base64 ne se choisit pas : on fait varier les espaces
/// du JSON jusqu'à tomber sur une forme qui convient.
pub(crate) fn nom_de_lancement(config: &ConfigDepannage, admin: bool) -> Option<String> {
    let json = serde_json::json!({ "host": config.hote, "key": config.cle }).to_string();
    (0..32).find_map(|espaces| {
        // Une espace de plus avant l'accolade fermante : un JSON identique,
        // un base64 tout autre.
        let variante = format!("{}{}}}", &json[..json.len() - 1], " ".repeat(espaces));
        let encode = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(variante.as_bytes());
        let config: String = encode.chars().rev().collect();
        let bas = config.to_ascii_lowercase();
        let propre = !config.contains("--")
            && !config.starts_with('-')
            && !config.ends_with('-')
            && !bas.contains("-qs-")
            && !bas.contains("licensed")
            && !bas.contains("host=");
        propre.then(|| format!("rustdesk{}--{config}--.exe", if admin { "-qs" } else { "" }))
    })
}

/// Les options posées dans `[options]` le temps d'une session : notre
/// serveur (le relais s'en déduit), la validation par clic, jamais de mot
/// de passe permanent, et pas de son. `None` retire l'option.
///
/// Le son : le PC aidé joue le vocal de ki-chat, et RustDesk enverrait au
/// dépanneur tout ce que ce PC fait entendre — sa propre voix comprise,
/// avec du retard. Tous deux se parlent déjà dans ki-chat. `access-mode`
/// retiré : à `full`, il ouvrirait le son malgré `enable-audio`.
pub(crate) fn options_de_session(config: &ConfigDepannage) -> Vec<(&'static str, Option<String>)> {
    vec![
        ("custom-rendezvous-server", Some(config.hote.clone())),
        ("key", Some(config.cle.clone())),
        ("relay-server", None),
        ("api-server", None),
        ("approve-mode", Some("click".into())),
        ("verification-method", Some("use-temporary-password".into())),
        ("access-mode", None),
        ("enable-audio", Some("N".into())),
    ]
}

/// Pose des options dans le texte d'un `RustDesk2.toml`, ligne à ligne :
/// le reste du fichier ne bouge pas.
pub(crate) fn poser_options(texte: &str, options: &[(&str, Option<String>)]) -> String {
    let mut lignes: Vec<String> = texte.lines().map(str::to_string).collect();
    let debut = match lignes.iter().position(|l| l.trim() == "[options]") {
        Some(i) => i + 1,
        None => {
            if lignes.last().is_some_and(|l| !l.trim().is_empty()) {
                lignes.push(String::new());
            }
            lignes.push("[options]".into());
            lignes.len()
        }
    };
    let fin = lignes[debut..].iter().position(|l| l.trim_start().starts_with('[')).map_or(lignes.len(), |i| debut + i);
    let cle_de = |l: &str| l.split_once('=').map(|(k, _)| k.trim().trim_matches(['\'', '"']).to_string());
    let mut section: Vec<String> = lignes[debut..fin]
        .iter()
        .filter(|l| cle_de(l).is_none_or(|k| !options.iter().any(|(o, _)| *o == k)))
        .cloned()
        .collect();
    // Les lignes vides de la fin de section restent à la fin.
    let vides = section.iter().rev().take_while(|l| l.trim().is_empty()).count();
    let reste = section.split_off(section.len() - vides);
    for (cle, valeur) in options {
        if let Some(valeur) = valeur {
            section.push(format!("{cle} = '{valeur}'"));
        }
    }
    section.extend(reste);
    lignes.splice(debut..fin, section);
    let mut sortie = lignes.join("\n");
    sortie.push('\n');
    sortie
}

/// La valeur d'une option de la section `[options]` d'un `RustDesk2.toml`.
pub(crate) fn option_dans(texte: &str, cle: &str) -> Option<String> {
    let mut dans = false;
    for ligne in texte.lines().map(str::trim) {
        if ligne.starts_with('[') {
            dans = ligne == "[options]";
        } else if let Some((k, v)) = ligne.split_once('=').filter(|_| dans) {
            if k.trim().trim_matches(['\'', '"']) == cle {
                return Some(v.trim().trim_matches(['\'', '"']).to_string());
            }
        }
    }
    None
}

/// L'hôte d'une adresse `hôte[:port]`, pour comparer deux serveurs.
pub(crate) fn hote(adresse: &str) -> &str {
    adresse.split(':').next().unwrap_or(adresse).trim()
}

/// L'identifiant dans ce qu'écrit `--get-id` : la dernière ligne non vide.
pub(crate) fn id_dans_la_sortie(sortie: &str) -> Option<String> {
    let id = sortie.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    ki_protocol::id_rustdesk_valide(id).then(|| id.to_string())
}

#[cfg(windows)]
pub(crate) use windows_seul::*;
#[cfg(not(windows))]
pub(crate) use ailleurs::*;

/// Ailleurs que sous Windows, l'aide à distance n'existe pas encore
/// (PLAN.md, étape 4) : les mêmes noms, qui refusent. L'interface ne propose
/// rien ; ceci ne sert qu'à compiler.
#[cfg(not(windows))]
mod ailleurs {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use ki_protocol::ConfigDepannage;

    const PAS_ICI: &str = "l'aide à distance n'existe encore que sous Windows";

    pub(crate) fn rustdesk_en_marche() -> bool {
        false
    }
    pub(crate) fn rustdesk_installe() -> Option<PathBuf> {
        None
    }
    pub(crate) fn serveur_regle() -> Option<String> {
        None
    }
    pub(crate) fn preparer_options(_: &Path, _: &ConfigDepannage) -> anyhow::Result<()> {
        anyhow::bail!(PAS_ICI)
    }
    pub(crate) fn restaurer_options(_: &Path) {}
    pub(crate) struct Lancement;
    impl Lancement {
        pub(crate) fn lancer(_: &Path, _: &ConfigDepannage, _: bool) -> anyhow::Result<Self> {
            anyhow::bail!(PAS_ICI)
        }
        pub(crate) fn en_marche(&self) -> bool {
            false
        }
        pub(crate) fn identifiant(&self, _: Duration) -> anyhow::Result<String> {
            anyhow::bail!(PAS_ICI)
        }
    }
    pub(crate) fn connecter(_: &Path, _: &ConfigDepannage, _: &str) -> anyhow::Result<()> {
        anyhow::bail!(PAS_ICI)
    }
}

#[cfg(windows)]
mod windows_seul {
    use std::io::Read as _;
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::process::CommandExt as _;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use ki_protocol::ConfigDepannage;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows::Win32::System::Threading::{
        CreateProcessW, ResumeThread, CREATE_NO_WINDOW, CREATE_SUSPENDED, PROCESS_INFORMATION, STARTUPINFOW,
    };

    /// Un RustDesk tourne-t-il sur ce PC (installé ou portable) ? Le nôtre
    /// ne pourrait pas se lancer à côté : son lancement n'afficherait que
    /// la fenêtre de l'autre.
    pub(crate) fn rustdesk_en_marche() -> bool {
        unsafe {
            let Ok(cliche) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return false;
            };
            let mut entree = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut encore = Process32FirstW(cliche, &mut entree).is_ok();
            let mut trouve = false;
            while encore && !trouve {
                let fin = entree.szExeFile.iter().position(|&c| c == 0).unwrap_or(entree.szExeFile.len());
                trouve = String::from_utf16_lossy(&entree.szExeFile[..fin]).eq_ignore_ascii_case("rustdesk.exe");
                encore = Process32NextW(cliche, &mut entree).is_ok();
            }
            let _ = CloseHandle(cliche);
            trouve
        }
    }

    /// RustDesk est-il installé sur ce PC ? Alors il ignore la demande
    /// d'élévation au démarrage, et sa config est celle de la personne.
    pub(crate) fn rustdesk_installe() -> Option<PathBuf> {
        ["ProgramW6432", "ProgramFiles"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|d| PathBuf::from(d).join("RustDesk").join("rustdesk.exe"))
            .find(|p| p.is_file())
    }

    fn fichier_options() -> Option<PathBuf> {
        let appdata = std::env::var_os("APPDATA")?;
        Some(PathBuf::from(appdata).join("RustDesk").join("config").join("RustDesk2.toml"))
    }

    /// Le serveur sur lequel RustDesk est réglé sur ce PC, s'il l'est. Il
    /// prime sur le nom du lanceur ; et un RustDesk déjà ouvert reçoit les
    /// connexions demandées par un autre, avec ses propres réglages.
    pub(crate) fn serveur_regle() -> Option<String> {
        let texte = std::fs::read_to_string(fichier_options()?).ok()?;
        super::option_dans(&texte, "custom-rendezvous-server").filter(|s| !s.trim().is_empty())
    }

    /// Les réglages d'avant la session : une copie, ou la trace qu'il n'y
    /// avait pas de fichier.
    fn copie(garde: &Path) -> PathBuf {
        garde.join("options-avant-aide.toml")
    }
    fn absent(garde: &Path) -> PathBuf {
        garde.join("options-avant-aide.absent")
    }

    /// Pose les options de la session dans les réglages de RustDesk, après
    /// en avoir gardé une copie dans `garde` — sauf s'il en reste une d'une
    /// session interrompue : c'est elle, la vraie.
    pub(crate) fn preparer_options(garde: &Path, config: &ConfigDepannage) -> anyhow::Result<()> {
        let fichier = fichier_options().ok_or_else(|| anyhow::anyhow!("dossier du profil introuvable"))?;
        std::fs::create_dir_all(garde)?;
        let actuel = std::fs::read_to_string(&fichier).ok();
        if !copie(garde).exists() && !absent(garde).exists() {
            match &actuel {
                Some(texte) => crate::modules::ecrire_atomique(&copie(garde), texte.as_bytes())?,
                None => crate::modules::ecrire_atomique(&absent(garde), b"")?,
            }
        }
        if let Some(dossier) = fichier.parent() {
            std::fs::create_dir_all(dossier)?;
        }
        let texte = super::poser_options(actuel.as_deref().unwrap_or(""), &super::options_de_session(config));
        crate::modules::ecrire_atomique(&fichier, texte.as_bytes())?;
        Ok(())
    }

    /// Remet les réglages de RustDesk tels qu'avant la session. Rien à
    /// faire s'il n'y a pas de copie. À n'appeler qu'une fois RustDesk
    /// arrêté : il réécrit son fichier en tournant.
    pub(crate) fn restaurer_options(garde: &Path) {
        let Some(fichier) = fichier_options() else { return };
        if let Ok(texte) = std::fs::read_to_string(copie(garde)) {
            if crate::modules::ecrire_atomique(&fichier, texte.as_bytes()).is_ok() {
                let _ = std::fs::remove_file(copie(garde));
            }
        } else if absent(garde).exists() {
            let _ = std::fs::remove_file(&fichier);
            let _ = std::fs::remove_file(absent(garde));
        }
    }

    /// Le second nom du module, à côté de lui (même volume : un lien
    /// physique, pas une copie).
    fn lanceur(module: &Path, nom: &str) -> anyhow::Result<PathBuf> {
        let lien = module.with_file_name(nom);
        let _ = std::fs::remove_file(&lien);
        std::fs::hard_link(module, &lien)
            .map_err(|e| anyhow::anyhow!("RustDesk n'a pas pu être préparé ({e})"))?;
        Ok(lien)
    }

    fn large(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Un RustDesk lancé par ki-chat chez la personne aidée, et tout ce
    /// qu'il lance : arrêté avec ce job.
    pub(crate) struct Lancement {
        job: HANDLE,
        pub(crate) lanceur: PathBuf,
    }

    // Le job n'appartient qu'à ce Lancement : le passer d'un fil à l'autre
    // ne le partage pas.
    unsafe impl Send for Lancement {}

    impl Lancement {
        /// Lance RustDesk, en attente de connexion, dans un job qui
        /// l'arrêtera. Le lanceur est créé suspendu : il entre dans le job
        /// avant d'avoir lancé quoi que ce soit.
        pub(crate) fn lancer(module: &Path, config: &ConfigDepannage, admin: bool) -> anyhow::Result<Self> {
            let nom = super::nom_de_lancement(config, admin)
                .ok_or_else(|| anyhow::anyhow!("configuration RustDesk impossible à écrire dans un nom de fichier"))?;
            let lanceur = lanceur(module, &nom)?;
            unsafe {
                let job = CreateJobObjectW(None, PCWSTR::null())?;
                let lancement = Self { job, lanceur: lanceur.clone() };
                let mut limites = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limites.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    &limites as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )?;
                let chemin = large(lanceur.as_os_str());
                let mut ligne = large(std::ffi::OsStr::new(&format!("\"{}\"", lanceur.display())));
                let dossier = large(lanceur.parent().unwrap_or(Path::new(".")).as_os_str());
                let demarrage = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
                let mut processus = PROCESS_INFORMATION::default();
                CreateProcessW(
                    PCWSTR(chemin.as_ptr()),
                    Some(PWSTR(ligne.as_mut_ptr())),
                    None,
                    None,
                    false,
                    CREATE_SUSPENDED | CREATE_NO_WINDOW,
                    None,
                    PCWSTR(dossier.as_ptr()),
                    &demarrage,
                    &mut processus,
                )?;
                let assigne = AssignProcessToJobObject(job, processus.hProcess);
                if assigne.is_err() {
                    let _ = windows::Win32::System::Threading::TerminateProcess(processus.hProcess, 1);
                }
                ResumeThread(processus.hThread);
                let _ = CloseHandle(processus.hThread);
                let _ = CloseHandle(processus.hProcess);
                assigne?;
                Ok(lancement)
            }
        }

        /// RustDesk tourne-t-il encore ? Faux quand la personne l'a fermé.
        pub(crate) fn en_marche(&self) -> bool {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            unsafe {
                QueryInformationJobObject(
                    Some(self.job),
                    JobObjectBasicAccountingInformation,
                    &mut info as *mut _ as *mut core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    None,
                )
                .is_ok_and(|()| info.ActiveProcesses > 0)
            }
        }

        /// L'identifiant RustDesk de ce PC, lu par `--get-id`. RustDesk
        /// vient d'être lancé : on réessaie un moment.
        pub(crate) fn identifiant(&self, patience: Duration) -> anyhow::Result<String> {
            let fin = Instant::now() + patience;
            loop {
                let erreur = match lire_id(&self.lanceur) {
                    Ok(id) => return Ok(id),
                    Err(e) => e,
                };
                if Instant::now() >= fin || !self.en_marche() {
                    anyhow::bail!("l'identifiant RustDesk reste introuvable ({erreur})");
                }
                std::thread::sleep(Duration::from_millis(800));
            }
        }
    }

    impl Drop for Lancement {
        fn drop(&mut self) {
            unsafe {
                let _ = TerminateJobObject(self.job, 0);
                let _ = CloseHandle(self.job);
            }
            // Le second nom ne sert plus ; s'il résiste, le prochain
            // lancement le remplacera.
            let _ = std::fs::remove_file(&self.lanceur);
        }
    }

    /// `--get-id`, sortie lue dans un tube, avec une borne de temps.
    fn lire_id(lanceur: &Path) -> anyhow::Result<String> {
        let mut enfant = std::process::Command::new(lanceur)
            .arg("--get-id")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()?;
        let mut sortie = enfant.stdout.take().ok_or_else(|| anyhow::anyhow!("pas de sortie"))?;
        let (tx, rx) = std::sync::mpsc::channel();
        // La lecture finit quand le dernier processus qui tient le tube
        // s'arrête : dans un fil, pour pouvoir abandonner.
        std::thread::spawn(move || {
            let mut texte = String::new();
            let _ = sortie.read_to_string(&mut texte);
            let _ = tx.send(texte);
        });
        let texte = rx.recv_timeout(Duration::from_secs(10));
        let _ = enfant.kill();
        let _ = enfant.wait();
        let texte = texte.map_err(|_| anyhow::anyhow!("RustDesk ne répond pas"))?;
        super::id_dans_la_sortie(&texte).ok_or_else(|| anyhow::anyhow!("réponse illisible"))
    }

    /// Les réglages que RustDesk garde pour un PC distant (taille de la
    /// fenêtre, qualité, clavier…), à côté de `RustDesk2.toml`.
    fn fichier_pair(id: &str) -> Option<PathBuf> {
        let appdata = std::env::var_os("APPDATA")?;
        Some(PathBuf::from(appdata).join("RustDesk").join("config").join("peers").join(format!("{id}.toml")))
    }

    /// La première fois qu'on aide un PC : le clavier en mode « Traduire »,
    /// où ce sont les caractères tapés qui passent. Dans le mode par défaut,
    /// ce sont les touches, que l'autre PC lit avec sa disposition : d'un
    /// clavier suisse vers un français, un z devient un y. Ensuite, c'est le
    /// choix du dépanneur que RustDesk garde dans ce fichier : on n'y touche
    /// plus.
    fn clavier_traduit(fichier: &Path) -> std::io::Result<()> {
        if fichier.exists() {
            return Ok(());
        }
        if let Some(dossier) = fichier.parent() {
            std::fs::create_dir_all(dossier)?;
        }
        crate::modules::ecrire_atomique(fichier, b"keyboard_mode = 'translate'\n")
    }

    /// Côté dépanneur : ouvre RustDesk vers `id`, en attendant que l'autre
    /// accepte. Pas de job : la fenêtre est à lui, il la ferme quand il veut.
    pub(crate) fn connecter(module: &Path, config: &ConfigDepannage, id: &str) -> anyhow::Result<()> {
        anyhow::ensure!(ki_protocol::id_rustdesk_valide(id), "identifiant RustDesk illisible");
        let nom = super::nom_de_lancement(config, false)
            .ok_or_else(|| anyhow::anyhow!("configuration RustDesk impossible à écrire dans un nom de fichier"))?;
        // Sans ce réglage, la session marche quand même : l'échec se note.
        if let Some(fichier) = fichier_pair(id) {
            if let Err(e) = clavier_traduit(&fichier) {
                tracing::warn!("aide à distance : mode clavier non posé ({e})");
            }
        }
        let lanceur = lanceur(module, &nom)?;
        std::process::Command::new(&lanceur)
            .args(["--connect", id, "--request-approval"])
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()
            .map_err(|e| anyhow::anyhow!("RustDesk ne s'est pas lancé ({e})"))?;
        Ok(())
    }

    #[cfg(test)]
    mod essais {
        use super::*;

        #[test]
        fn le_clavier_traduit_se_pose_une_fois_sans_ecraser_un_choix() {
            let dossier = std::env::temp_dir().join(format!("ki-chat-pairs-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dossier);
            // Le dossier des pairs n'existe pas encore : il se crée.
            let nouveau = dossier.join("peers").join("123456789.toml");
            clavier_traduit(&nouveau).unwrap();
            assert_eq!(std::fs::read_to_string(&nouveau).unwrap(), "keyboard_mode = 'translate'\n");
            // Un PC déjà vu garde le mode que le dépanneur a choisi.
            let connu = dossier.join("peers").join("987654321.toml");
            std::fs::write(&connu, "keyboard_mode = 'map'\n").unwrap();
            clavier_traduit(&connu).unwrap();
            assert_eq!(std::fs::read_to_string(&connu).unwrap(), "keyboard_mode = 'map'\n");
            let _ = std::fs::remove_dir_all(&dossier);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ConfigDepannage {
        ConfigDepannage { hote: "ts.baws.fun".into(), cle: "OeVuKk5nlHiXp+APNn0Y3pC1Iwpwn44JGqrQCsWqmBw=".into() }
    }

    /// La lecture du nom par RustDesk 1.5.4 (`custom_server.rs`,
    /// `get_custom_server_from_string`, forme encodée), refaite ici pour
    /// vérifier ce qu'on écrit.
    fn lu_par_rustdesk(nom: &str) -> Option<(String, String)> {
        let s = nom.strip_suffix(".exe")?;
        assert!(!s.to_lowercase().contains("host="), "la forme host= passerait avant");
        let s = s.replace("-licensed---", "--").replace("-licensed--", "--").replace("-licensed-", "--");
        s.split("--").find_map(|morceau| {
            let inverse: String = morceau.trim().chars().rev().collect();
            let brut = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&inverse).ok()?;
            let v: serde_json::Value = serde_json::from_slice(&brut).ok()?;
            Some((v["host"].as_str()?.to_string(), v["key"].as_str()?.to_string()))
        })
    }

    #[test]
    fn le_nom_de_lancement_se_relit_comme_rustdesk_le_lit() {
        // Des clés au hasard : le base64 tombe parfois sur `-` ou `--`.
        let mut graine = 0x9e37_79b9_7f4a_7c15_u64;
        for _ in 0..300 {
            let mut octets = [0u8; 32];
            for o in &mut octets {
                graine ^= graine << 13;
                graine ^= graine >> 7;
                graine ^= graine << 17;
                *o = graine as u8;
            }
            let cle = base64::engine::general_purpose::STANDARD.encode(octets);
            let config = ConfigDepannage { cle, ..config() };
            for admin in [false, true] {
                let nom = nom_de_lancement(&config, admin).expect("une variante convient toujours");
                assert_eq!(lu_par_rustdesk(&nom), Some((config.hote.clone(), config.cle.clone())), "{nom}");
                let bas = nom.to_lowercase();
                let rapide = bas.contains("-qs-") || bas.contains("-qs.exe") || bas.contains("_qs.exe");
                assert_eq!(rapide, admin, "{nom}");
                assert!(!bas.ends_with("install.exe"));
            }
        }
    }

    #[test]
    fn les_options_se_posent_sans_toucher_au_reste() {
        let avant = "rendezvous_server = 'rs-ny.rustdesk.com:21116'\nnat_type = 1\n\n[options]\nkey = 'ancienne'\nav1-test = 'Y'\n\
                     relay-server = 'ailleurs.fr'\naccess-mode = 'full'\nenable-audio = 'Y'\n";
        let apres = poser_options(avant, &options_de_session(&config()));
        assert_eq!(
            apres,
            "rendezvous_server = 'rs-ny.rustdesk.com:21116'\nnat_type = 1\n\n[options]\nav1-test = 'Y'\n\
             custom-rendezvous-server = 'ts.baws.fun'\nkey = 'OeVuKk5nlHiXp+APNn0Y3pC1Iwpwn44JGqrQCsWqmBw='\n\
             approve-mode = 'click'\nverification-method = 'use-temporary-password'\nenable-audio = 'N'\n"
        );
        // Deux fois de suite : rien ne se double.
        assert_eq!(poser_options(&apres, &options_de_session(&config())), apres);
        // Sans fichier, ou sans section.
        assert!(poser_options("", &options_de_session(&config())).starts_with("[options]\ncustom-rendezvous-server = "));
        let sans = poser_options("nat_type = 1\n", &options_de_session(&config()));
        assert!(sans.starts_with("nat_type = 1\n\n[options]\n"), "{sans}");
        // Une section qui suit reste intacte.
        let suite = poser_options("[options]\nav1-test = 'Y'\n\n[autre]\nx = 1\n", &[("approve-mode", Some("click".into()))]);
        assert_eq!(suite, "[options]\nav1-test = 'Y'\napprove-mode = 'click'\n\n[autre]\nx = 1\n");
    }

    #[test]
    fn une_option_se_lit_dans_sa_section() {
        let texte = "rendezvous_server = 'rs-ny.rustdesk.com:21116'\n\n[options]\ncustom-rendezvous-server = 'ts.baws.fun'\n\n[autre]\nkey = 'pas-celle-ci'\n";
        assert_eq!(option_dans(texte, "custom-rendezvous-server").as_deref(), Some("ts.baws.fun"));
        assert_eq!(option_dans(texte, "key"), None);
        assert_eq!(option_dans(texte, "rendezvous_server"), None, "hors de [options]");
        assert_eq!(hote("ts.baws.fun:21116"), "ts.baws.fun");
        assert_eq!(hote("ts.baws.fun"), "ts.baws.fun");
    }

    #[test]
    fn l_identifiant_est_la_derniere_ligne() {
        let sortie = "executing C:\\Users\\x\\AppData\\Local\\rustdesk\\rustdesk.exe\nis windows7: false\n123456789\r\n\n";
        assert_eq!(id_dans_la_sortie(sortie).as_deref(), Some("123456789"));
        assert_eq!(id_dans_la_sortie("executing x\n"), None);
        assert_eq!(id_dans_la_sortie(""), None);
    }
}
