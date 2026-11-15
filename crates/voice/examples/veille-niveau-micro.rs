//! Chaque changement du niveau des micros de Windows pendant N secondes,
//! daté, avec l'empreinte que le programme qui l'a fait a donnée à Windows :
//! pour voir qui le modifie (le contrôle automatique du gain d'une voix de
//! jeu, d'un logiciel de carte son) et si la garde de ki-chat le remet.
//! **En lecture seule** : rien n'est réglé.
//!
//! ```text
//! cargo run -p ki-voice --example veille-niveau-micro -- [secondes] [nom du micro]
//! ```
//!
//! Sans nom, tous les micros actifs sont suivis.

#[cfg(windows)]
mod veille {
    use std::time::Instant;

    use windows::core::{implement, Interface, GUID, PWSTR};
    use windows::Win32::Devices::Properties::DEVPKEY_Device_FriendlyName;
    use windows::Win32::Foundation::{CloseHandle, PROPERTYKEY};
    use windows::Win32::Media::Audio::{AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::Media::Audio::Endpoints::{
        IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
    };
    use windows::Win32::Media::Audio::{
        eCapture, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, AUDIO_VOLUME_NOTIFICATION_DATA,
        DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};

    /// L'empreinte des réglages de ki-chat (voir `materiel.rs`).
    const KI_CHAT: GUID = GUID::from_u128(0x6b69_6368_6174_4e69_7665_6175_4d69_6372);

    #[implement(IAudioEndpointVolumeCallback)]
    struct Veilleur {
        nom: String,
        debut: Instant,
    }

    impl IAudioEndpointVolumeCallback_Impl for Veilleur_Impl {
        fn OnNotify(&self, p: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
            // SAFETY : Windows passe une notification valide le temps de l'appel.
            if let Some(n) = unsafe { p.as_ref() } {
                let qui = if n.guidEventContext == KI_CHAT {
                    "ki-chat".to_string()
                } else if n.guidEventContext == GUID::zeroed() {
                    "sans empreinte".to_string()
                } else {
                    format!("{:?}", n.guidEventContext)
                };
                println!(
                    "{:>8.2} s  {} : {:.1} %{}  ← {qui}",
                    self.debut.elapsed().as_secs_f32(),
                    self.nom,
                    n.fMasterVolume * 100.0,
                    if n.bMuted.as_bool() { " (coupé)" } else { "" },
                );
            }
            Ok(())
        }
    }

    /// Les programmes qui ont une session ouverte sur ce micro : le coupable
    /// d'un changement sans empreinte est parmi eux (il faut écouter le micro
    /// pour en régler le gain d'après la voix).
    fn programmes(d: &IMMDevice) -> Vec<String> {
        unsafe {
            let Ok(m) = d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { return Vec::new() };
            let Ok(e) = m.GetSessionEnumerator() else { return Vec::new() };
            (0..e.GetCount().unwrap_or(0))
                .filter_map(|i| e.GetSession(i).ok())
                .map(|c| {
                    let pid = c.cast::<IAudioSessionControl2>().and_then(|c| c.GetProcessId()).unwrap_or(0);
                    let actif = c.GetState().is_ok_and(|s| s == AudioSessionStateActive);
                    format!("{} (pid {pid}){}", processus(pid), if actif { ", actif" } else { "" })
                })
                .collect()
        }
    }

    fn processus(pid: u32) -> String {
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return "?".into() };
            let mut tampon = [0u16; 512];
            let mut long = tampon.len() as u32;
            let lu = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(tampon.as_mut_ptr()), &mut long);
            let _ = CloseHandle(h);
            match lu {
                Ok(()) => String::from_utf16_lossy(&tampon[..long as usize]).rsplit('\\').next().unwrap_or("?").to_string(),
                Err(_) => "?".into(),
            }
        }
    }

    fn nom(d: &IMMDevice) -> String {
        unsafe {
            d.OpenPropertyStore(STGM_READ)
                .and_then(|s| s.GetValue(&DEVPKEY_Device_FriendlyName as *const _ as *const PROPERTYKEY))
                .map(|v| v.to_string())
                .unwrap_or_default()
        }
    }

    pub fn veiller(secondes: u64, voulu: Option<String>) -> windows::core::Result<()> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enu: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let liste = enu.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
            let debut = Instant::now();
            let mut inscrits = Vec::new();
            for i in 0..liste.GetCount()? {
                let d = liste.Item(i)?;
                let n = nom(&d);
                if voulu.as_ref().is_some_and(|v| *v != n) {
                    continue;
                }
                let v: IAudioEndpointVolume = d.Activate(CLSCTX_ALL, None)?;
                println!("suivi : {n} — {:.1} % au départ", v.GetMasterVolumeLevelScalar()? * 100.0);
                for p in programmes(&d) {
                    println!("    ouvert par {p}");
                }
                let r: IAudioEndpointVolumeCallback = Veilleur { nom: n, debut }.into();
                v.RegisterControlChangeNotify(&r)?;
                inscrits.push((v, r));
            }
            if inscrits.is_empty() {
                println!("aucun micro actif à ce nom");
            }
            std::thread::sleep(std::time::Duration::from_secs(secondes));
            for (v, r) in &inscrits {
                let _ = v.UnregisterControlChangeNotify(r);
            }
        }
        Ok(())
    }
}

fn main() {
    let secondes: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(60);
    #[cfg(windows)]
    if let Err(e) = veille::veiller(secondes, std::env::args().nth(2)) {
        eprintln!("veille impossible : {e}");
    }
    #[cfg(not(windows))]
    {
        let _ = secondes;
        eprintln!("Windows seulement");
    }
}
