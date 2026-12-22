//! VB-CABLE, le câble audio virtuel de VB-Audio, proposé comme module.
//!
//! Ce n'est pas un programme comme les autres modules : c'est un pilote de
//! Windows. ki-chat télécharge le paquet officiel tel que VB-Audio le
//! publie, le vérifie contre le catalogue signé, le déballe, puis ouvre le
//! programme d'installation de VB-Audio — c'est lui qui installe, avec
//! l'accord que Windows demande, et c'est lui qui désinstalle. Rien n'est
//! fait en silence : la licence de VB-CABLE (un « donationware ») veut que
//! l'on voie d'où il vient, et un pilote ne s'installe pas dans le dos de
//! quelqu'un.
//!
//! Une fois le PC redémarré, la page Casque trouve le câble toute seule
//! ([`crate::reglages_casque::cable_virtuel`]).

use std::path::Path;

/// L'identifiant du module dans le catalogue, et le nom de son dossier.
pub(crate) const MODULE: &str = "vb-cable";
/// Le paquet officiel, gardé sous ce nom dans le dossier de sa version :
/// son programme sert aussi à désinstaller.
pub(crate) const FICHIER: &str = "VBCABLE_Driver_Pack.zip";
/// Le programme d'installation des Windows 64 bits, dans le paquet.
const SETUP: &str = "VBCABLE_Setup_x64.exe";
/// Le plus long que l'on attende la fenêtre de VB-Audio.
#[cfg(windows)]
const ATTENTE_MS: u32 = 15 * 60 * 1000;

/// Déballe le paquet posé dans `dossier`, à côté de lui : le programme
/// d'installation veut ses fichiers autour de lui. Refait à chaque fois
/// avant de l'ouvrir, depuis le paquet : c'est lui que le catalogue a
/// vérifié.
pub(crate) fn deballer(dossier: &Path) -> anyhow::Result<()> {
    let paquet = std::fs::read(dossier.join(FICHIER))?;
    let noms = crate::zip_liste::extraire(&paquet, dossier).map_err(|e| anyhow::anyhow!("paquet de VB-CABLE : {e}"))?;
    anyhow::ensure!(
        noms.iter().any(|n| n == SETUP),
        "le paquet de VB-CABLE n'a pas son programme d'installation ({SETUP})"
    );
    let debut = std::fs::read(dossier.join(SETUP))?;
    anyhow::ensure!(debut.starts_with(b"MZ"), "{SETUP} n'est pas un programme Windows — refusé");
    Ok(())
}

/// Le pilote est-il installé sur ce PC — par ki-chat ou non ? Son service
/// est inscrit au registre dès l'installation, avant même le redémarrage.
#[cfg(windows)]
pub(crate) fn present() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE};
    let mut cle = HKEY::default();
    let ouvert = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            w!("SYSTEM\\CurrentControlSet\\Services\\VBAudioVACMME"),
            None,
            KEY_QUERY_VALUE,
            &mut cle,
        )
    };
    if ouvert.is_ok() {
        unsafe {
            let _ = RegCloseKey(cle);
        }
    }
    ouvert.is_ok()
}

#[cfg(not(windows))]
pub(crate) fn present() -> bool {
    false
}

/// Ouvre le programme de VB-Audio rangé dans `dossier` et attend qu'il se
/// ferme. Windows demande l'accord de la personne avant de le laisser
/// toucher aux pilotes ; un refus est dit comme tel.
#[cfg(windows)]
pub(crate) fn ouvrir_programme(dossier: &Path) -> anyhow::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::WaitForSingleObject;
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let large = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (fichier, ou) = (large(&dossier.join(SETUP)), large(dossier));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(fichier.as_ptr()),
        lpDirectory: PCWSTR(ou.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        anyhow::ensure!(
            e.code() != ERROR_CANCELLED.to_hresult(),
            "Windows n'a pas eu ton accord : rien n'a changé"
        );
        anyhow::bail!("le programme de VB-Audio ne s'ouvre pas ({e})");
    }
    if info.hProcess.is_invalid() {
        return Ok(());
    }
    let fin = unsafe { WaitForSingleObject(info.hProcess, ATTENTE_MS) };
    unsafe {
        let _ = CloseHandle(info.hProcess);
    }
    anyhow::ensure!(fin == WAIT_OBJECT_0, "le programme de VB-Audio est resté ouvert trop longtemps");
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn ouvrir_programme(_dossier: &Path) -> anyhow::Result<()> {
    anyhow::bail!("VB-CABLE est un pilote de Windows")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Contre le vrai paquet de VB-Audio, téléchargé à la main — ignorée :
    /// `KI_VBCABLE_PAQUET=<chemin du zip> cargo test -p ki-client-gui -- --ignored le_vrai_paquet`.
    /// Rien n'est lancé : on déballe, c'est tout.
    #[test]
    #[ignore]
    fn le_vrai_paquet_se_deballe() {
        let paquet = std::env::var_os("KI_VBCABLE_PAQUET").expect("KI_VBCABLE_PAQUET");
        let dossier = std::env::temp_dir().join(format!("ki-cable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dossier);
        std::fs::create_dir_all(&dossier).unwrap();
        std::fs::copy(paquet, dossier.join(FICHIER)).unwrap();
        deballer(&dossier).unwrap();
        let noms: Vec<String> =
            std::fs::read_dir(&dossier).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        println!("{} fichiers : {noms:?}", noms.len());
        assert!(noms.iter().any(|n| n == SETUP) && noms.iter().any(|n| n.ends_with("_win10.sys")));
        let _ = std::fs::remove_dir_all(&dossier);
    }

    /// Un paquet sans son programme d'installation ne sert à rien : refusé.
    #[test]
    fn un_paquet_sans_programme_est_refuse() {
        let dossier = std::env::temp_dir().join(format!("ki-cable-vide-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dossier);
        std::fs::create_dir_all(&dossier).unwrap();
        // Une archive vide, mais valide : seulement son enregistrement de fin.
        let mut vide = vec![0x50, 0x4b, 0x05, 0x06];
        vide.extend([0u8; 18]);
        std::fs::write(dossier.join(FICHIER), vide).unwrap();
        assert!(deballer(&dossier).is_err());
        let _ = std::fs::remove_dir_all(&dossier);
    }
}
