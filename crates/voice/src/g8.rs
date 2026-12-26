//! La Sound Blaster G8, réglée sans le logiciel de Creative.
//!
//! La carte garde ses réglages elle-même et les donne à qui les demande :
//! une interface HID à part (041E:329B, interface 4), des rapports de 64
//! octets. Le protocole a été relevé par deux projets libres pour Linux —
//! `scandinave/blaster-g8` (MIT) et `Xardas78/Sound-Blaster-G8-Control` —,
//! puis vérifié sur la carte de drion le 26/12/2026, Creative App fermée.
//!
//! ```text
//! lire      5a 11 03 01 <espace> <réglage>
//! réponse   5a 11 <long> <nombre:u16> puis <espace> <réglage> <f32> …
//! écrire    5a 12 07 01 <espace> <réglage> <f32>
//! ```
//!
//! Rien d'autre que les réglages nommés ici ne peut partir vers la carte :
//! [`Reglage`] ne se fabrique pas ailleurs. Le micrologiciel, en
//! particulier, n'est jamais touché.
//!
//! Comme pour [`crate::materiel`], un fil dédié parle à la carte : la page
//! lit le dernier état, envoie des ordres, et le tient éveillé.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Un réglage de la carte : son espace (0x95 le micro, 0x96 l'écoute) et son
/// numéro.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Reglage {
    espace: u8,
    numero: u8,
}

const fn micro(numero: u8) -> Reglage {
    Reglage { espace: 0x95, numero }
}

const fn ecoute(numero: u8) -> Reglage {
    Reglage { espace: 0x96, numero }
}

/// Un effet de la carte : un interrupteur, et sa force quand il en a une.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Effet {
    pub marche: Reglage,
    pub force: Option<Reglage>,
}

pub const SURROUND: Effet = Effet { marche: ecoute(0x00), force: Some(ecoute(0x01)) };
pub const DIALOGUES: Effet = Effet { marche: ecoute(0x02), force: Some(ecoute(0x03)) };
pub const VOLUME_AUTO: Effet = Effet { marche: ecoute(0x04), force: Some(ecoute(0x05)) };
pub const CRYSTALIZER: Effet = Effet { marche: ecoute(0x07), force: Some(ecoute(0x08)) };
pub const BASSES: Effet = Effet { marche: ecoute(0x18), force: Some(ecoute(0x19)) };
pub const BRUIT_MICRO: Effet = Effet { marche: micro(0x04), force: Some(micro(0x05)) };
pub const VOLUME_AUTO_MICRO: Effet = Effet { marche: micro(0x2c), force: None };
pub const ECHO_MICRO: Effet = Effet { marche: micro(0x00), force: None };

const EFFETS: [Effet; 8] =
    [SURROUND, DIALOGUES, VOLUME_AUTO, CRYSTALIZER, BASSES, BRUIT_MICRO, VOLUME_AUTO_MICRO, ECHO_MICRO];

pub const EGALISEUR: Reglage = ecoute(0x09);
/// Les fréquences des dix bandes de l'égaliseur, en Hz.
pub const FREQUENCES: [f32; 10] = [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
/// Une bande va de -12 à +12 dB, comme dans le logiciel de Creative.
pub const BANDE_MAX_DB: f32 = 12.0;

/// La bande `i` (0 : 31 Hz, 9 : 16 kHz) de l'égaliseur.
pub fn bande(i: usize) -> Reglage {
    ecoute(0x0b + i.min(9) as u8)
}

impl Reglage {
    fn est_une_bande(self) -> bool {
        self.espace == 0x96 && (0x0b..=0x14).contains(&self.numero)
    }

    /// La valeur ramenée dans ce que la carte accepte : des dB pour une
    /// bande de l'égaliseur, de 0 à 1 pour tout le reste.
    fn borner(self, v: f32) -> f32 {
        let v = if v.is_finite() { v } else { 0.0 };
        if self.est_une_bande() {
            v.clamp(-BANDE_MAX_DB, BANDE_MAX_DB)
        } else {
            v.clamp(0.0, 1.0)
        }
    }

    /// Tout ce que la page montre.
    fn tous() -> Vec<Reglage> {
        EFFETS
            .iter()
            .flat_map(|e| std::iter::once(e.marche).chain(e.force))
            .chain(std::iter::once(EGALISEUR))
            .chain((0..10).map(bande))
            .collect()
    }
}

/// La prise de la carte où sort le son.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prise {
    Casque,
    Enceintes,
}

/// Ce que la carte a dit d'elle, au dernier relevé.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EtatG8 {
    /// La carte est branchée et répond.
    pub presente: bool,
    /// Elle redémarre après un changement de Direct Mode.
    pub redemarre: bool,
    pub prise: Option<Prise>,
    pub direct: Option<bool>,
    /// La carte ne dit pas où en est Scout Mode : inconnu tant qu'on ne l'a
    /// pas réglé d'ici.
    pub scout: Option<bool>,
    pub erreur: Option<String>,
    valeurs: HashMap<Reglage, f32>,
}

impl EtatG8 {
    pub fn valeur(&self, r: Reglage) -> Option<f32> {
        self.valeurs.get(&r).copied()
    }

    /// Une carte pour les essais, réglée comme celle de drion.
    #[cfg(debug_assertions)]
    fn d_essai() -> Self {
        let mut valeurs: HashMap<_, _> = Reglage::tous().into_iter().map(|r| (r, 0.0)).collect();
        for e in EFFETS {
            if let Some(f) = e.force {
                valeurs.insert(f, 0.5);
            }
        }
        for (i, v) in [0.0, -3.0, 4.0, 3.0, 0.0, 0.0, 0.0, -2.0, 3.0, 0.0].into_iter().enumerate() {
            valeurs.insert(bande(i), v);
        }
        for (r, v) in [(SURROUND.marche, 1.0), (ecoute(0x01), 0.11), (BRUIT_MICRO.marche, 1.0), (micro(0x05), 0.99)] {
            valeurs.insert(r, v);
        }
        Self { presente: true, prise: Some(Prise::Casque), direct: Some(false), valeurs, ..Self::default() }
    }

    pub fn allume(&self, r: Reglage) -> bool {
        self.valeur(r).is_some_and(|v| v >= 0.5)
    }

    /// Les réglages ont été relevés au moins une fois.
    pub fn lue(&self) -> bool {
        self.presente && Reglage::tous().iter().all(|r| self.valeurs.contains_key(r))
    }
}

/// Ce que l'interface demande à la carte.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ordre {
    Regler(Reglage, f32),
    Prise(Prise),
    /// Le son sans aucun effet. La carte redémarre : le son coupe deux
    /// secondes.
    Direct(bool),
    Scout(bool),
    Eveil,
}

// ---------------------------------------------------------------------
// Les trames
// ---------------------------------------------------------------------

/// La taille d'un rapport, précédé de son numéro (0).
const RAPPORT: usize = 65;
type Rapport = [u8; RAPPORT];

fn rapport(trame: &[u8]) -> Rapport {
    let mut r = [0u8; RAPPORT];
    r[1..1 + trame.len()].copy_from_slice(trame);
    r
}

fn lire_reglage(r: Reglage) -> Rapport {
    rapport(&[0x5a, 0x11, 0x03, 0x01, r.espace, r.numero])
}

fn ecrire_reglage(r: Reglage, v: f32) -> Rapport {
    let v = r.borner(v).to_le_bytes();
    rapport(&[0x5a, 0x12, 0x07, 0x01, r.espace, r.numero, v[0], v[1], v[2], v[3]])
}

fn ecrire_direct(on: bool) -> Rapport {
    rapport(&[0x5a, 0x39, 0x03, 0x00, 0x05, on as u8])
}

fn lire_direct() -> Rapport {
    rapport(&[0x5a, 0x39, 0x05, 0x01, 0x20, 0x00, 0x00, 0x00])
}

fn ecrire_scout(on: bool) -> Rapport {
    rapport(&[0x5a, 0x26, 0x05, 0x07, 0x02, 0x00, on as u8, 0x00])
}

fn ecrire_prise(p: Prise) -> Rapport {
    let p = match p {
        Prise::Enceintes => 0x02,
        Prise::Casque => 0x04,
    };
    rapport(&[0x5a, 0x2c, 0x05, 0x00, p, 0x00, 0x00, 0x00])
}

fn lire_prise() -> Rapport {
    rapport(&[0x5a, 0x2c, 0x01, 0x01])
}

/// Ce qu'un rapport de la carte nous apprend.
#[derive(Clone, Debug, PartialEq)]
enum Nouvelle {
    Valeurs(Vec<(Reglage, f32)>),
    Direct(bool),
    Scout(bool),
    Prise(Prise),
    /// Une commande reçue : son type, et si la carte l'a acceptée.
    Accuse(u8, bool),
}

/// Lit un rapport (son numéro en tête). `None` : rien qui nous concerne.
fn comprendre(r: &[u8]) -> Option<Nouvelle> {
    let [_, 0x5a, genre, longueur, reste @ ..] = r else { return None };
    let corps = reste.get(..*longueur as usize)?;
    match (genre, corps) {
        // Le nombre d'entrées, puis les entrées. Deux relevés le donnent sur
        // deux octets ; seules comptent les entrées entières.
        (0x11, [_, _, entrees @ ..]) => {
            let v: Vec<_> = entrees
                .as_chunks::<6>()
                .0
                .iter()
                .map(|e| (Reglage { espace: e[0], numero: e[1] }, f32::from_le_bytes([e[2], e[3], e[4], e[5]])))
                .filter(|(_, v)| v.is_finite())
                .collect();
            Some(Nouvelle::Valeurs(v))
        }
        (0x39, [0x01, bits, _, _, _]) => Some(Nouvelle::Direct(bits & 0x20 != 0)),
        (0x2c, [0x01, 0x02, ..]) => Some(Nouvelle::Prise(Prise::Enceintes)),
        (0x2c, [0x01, 0x04, ..]) => Some(Nouvelle::Prise(Prise::Casque)),
        (0x02, [0x26, 0x00, 0x07, 0x02, 0x00, v, ..]) => Some(Nouvelle::Scout(*v != 0)),
        (0x02, [commande, statut, ..]) => Some(Nouvelle::Accuse(*commande, *statut == 0)),
        // Le bit de poids fort du type : la carte refuse la trame.
        (g, _) if g & 0x80 != 0 => Some(Nouvelle::Accuse(g & 0x7f, false)),
        _ => None,
    }
}

// ---------------------------------------------------------------------
// Le fil
// ---------------------------------------------------------------------

/// L'état publié, et les réglages que la page vient de toucher.
#[derive(Default)]
struct Partage {
    etat: EtatG8,
    /// Un relevé parti avant le geste ne doit pas faire reculer le curseur.
    gestes: HashMap<Reglage, Instant>,
}

/// Le temps qu'un geste l'emporte sur ce que dit la carte.
const GESTE: Duration = Duration::from_millis(500);
/// Au-delà, la page est considérée fermée.
const SOMMEIL: Duration = Duration::from_secs(2);

impl Partage {
    fn apprendre(&mut self, n: Nouvelle) {
        match n {
            Nouvelle::Valeurs(v) => {
                // En changeant de prise, la carte récite aussi ses paramètres
                // internes : ils ne regardent personne.
                let connus = Reglage::tous();
                for (r, v) in v.into_iter().filter(|(r, _)| connus.contains(r)) {
                    if self.gestes.get(&r).is_none_or(|t| t.elapsed() > GESTE) {
                        self.etat.valeurs.insert(r, v);
                    }
                }
            }
            Nouvelle::Direct(on) => self.etat.direct = Some(on),
            Nouvelle::Scout(on) => self.etat.scout = Some(on),
            Nouvelle::Prise(p) => self.etat.prise = Some(p),
            Nouvelle::Accuse(_, true) => {}
            Nouvelle::Accuse(c, false) => {
                self.etat.erreur = Some(format!("La G8 a refusé ce réglage (commande {c:02x})."));
            }
        }
    }
}

/// Le point d'entrée : l'état relevé, et le canal des ordres.
pub struct G8 {
    partage: Arc<Mutex<Partage>>,
    ordres: Option<mpsc::Sender<Ordre>>,
    /// Dernier signe de vie de la page, en ms depuis `depart`.
    eveil: Arc<AtomicU64>,
    depart: Instant,
}

impl G8 {
    /// L'instance du processus, créée (et son fil lancé) au premier appel.
    pub fn globale() -> &'static G8 {
        static CARTE: OnceLock<G8> = OnceLock::new();
        CARTE.get_or_init(G8::demarrer)
    }

    fn demarrer() -> Self {
        let partage = Arc::new(Mutex::new(Partage::default()));
        let eveil = Arc::new(AtomicU64::new(0));
        let depart = Instant::now();
        // Un ki-chat de test ne touche pas à la vraie carte : il en montre
        // une fausse, dont les réglages ne vont nulle part.
        #[cfg(debug_assertions)]
        if crate::coupe::est_coupee() {
            // `KI_ESSAI_SANS_G8` : la page de qui n'a pas cette carte.
            if std::env::var_os("KI_ESSAI_SANS_G8").is_none() {
                partage.lock().unwrap().etat = EtatG8::d_essai();
            }
            return Self { partage, ordres: None, eveil, depart };
        }
        #[cfg(windows)]
        let ordres = {
            let (tx, rx) = mpsc::channel();
            let (partage, eveil) = (partage.clone(), eveil.clone());
            std::thread::Builder::new()
                .name("g8".into())
                .spawn(move || windows_impl::boucle(partage, rx, eveil, depart))
                .ok()
                .map(|_| tx)
        };
        #[cfg(not(windows))]
        let ordres = None;
        Self { partage, ordres, eveil, depart }
    }

    /// Aucun fil ne parle à une vraie carte : c'est celle des essais.
    pub fn est_d_essai(&self) -> bool {
        self.ordres.is_none()
    }

    /// Le dernier état relevé.
    pub fn etat(&self) -> EtatG8 {
        self.partage.lock().unwrap().etat.clone()
    }

    /// Envoie un ordre, et l'inscrit aussitôt dans l'état : le curseur ne
    /// revient pas en arrière le temps que la carte réponde.
    pub fn ordonner(&self, ordre: Ordre) {
        if ordre != Ordre::Eveil {
            let mut p = self.partage.lock().unwrap();
            p.etat.erreur = None;
            match ordre {
                Ordre::Regler(r, v) => {
                    p.etat.valeurs.insert(r, r.borner(v));
                    p.gestes.insert(r, Instant::now());
                }
                Ordre::Prise(prise) => p.etat.prise = Some(prise),
                Ordre::Direct(on) => p.etat.direct = Some(on),
                Ordre::Scout(on) => p.etat.scout = Some(on),
                Ordre::Eveil => {}
            }
        }
        if let Some(tx) = &self.ordres {
            let _ = tx.send(ordre);
        }
    }

    /// À appeler à chaque image tant que la page est ouverte.
    pub fn tenir_eveillee(&self) {
        let maintenant = self.depart.elapsed().as_millis() as u64 + 1;
        let avant = self.eveil.swap(maintenant, Ordering::Relaxed);
        if avant == 0 || maintenant.saturating_sub(avant) > SOMMEIL.as_millis() as u64 {
            self.ordonner(Ordre::Eveil);
        }
    }
}

/// Un curseur qu'on glisse envoie un ordre par image : seul le dernier de
/// chaque réglage compte.
fn dernier_de_chaque(ordres: Vec<Ordre>) -> Vec<Ordre> {
    let mut garde: Vec<Ordre> = Vec::new();
    for o in ordres.into_iter().rev() {
        let meme = |a: &Ordre| match (a, &o) {
            (Ordre::Regler(x, _), Ordre::Regler(y, _)) => x == y,
            _ => std::mem::discriminant(a) == std::mem::discriminant(&o),
        };
        if !garde.iter().any(meme) {
            garde.push(o);
        }
    }
    garde.reverse();
    garde
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use anyhow::{bail, Context, Result};
    use windows::core::PCWSTR;
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_SizeW, CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CR_SUCCESS,
    };
    use windows::Win32::Devices::HumanInterfaceDevice::{HidD_GetHidGuid, HidD_SetOutputReport};
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

    /// L'interface de réglage de la G8, dans le chemin que Windows lui donne.
    const INTERFACE: &str = "vid_041e&pid_329b&mi_04";
    /// Ce qu'une réponse peut mettre à venir.
    const REPONSE: Duration = Duration::from_millis(60);
    /// D'un relevé complet au suivant, page ouverte : les boutons de la
    /// carte changent aussi ses réglages.
    const RELEVE: Duration = Duration::from_millis(1500);
    /// Après Direct Mode, la carte quitte l'USB puis revient.
    const REDEMARRAGE: Duration = Duration::from_secs(8);

    /// Le chemin de la G8, si elle est branchée.
    fn trouver() -> Option<String> {
        // SAFETY : la taille est demandée d'abord, le tampon a cette taille ;
        // si la liste grandit entre les deux, l'appel échoue sans déborder.
        let liste = unsafe {
            let guid = HidD_GetHidGuid();
            let mut n = 0u32;
            if CM_Get_Device_Interface_List_SizeW(&mut n, &guid, PCWSTR::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT)
                != CR_SUCCESS
            {
                return None;
            }
            let mut liste = vec![0u16; n as usize];
            if CM_Get_Device_Interface_ListW(&guid, PCWSTR::null(), &mut liste, CM_GET_DEVICE_INTERFACE_LIST_PRESENT)
                != CR_SUCCESS
            {
                return None;
            }
            liste
        };
        liste
            .split(|c| *c == 0)
            .map(String::from_utf16_lossy)
            .find(|chemin| chemin.to_lowercase().contains(INTERFACE))
    }

    /// La carte ouverte. Une lecture reste toujours en attente : son tampon
    /// et sa structure vivent donc sur le tas, à une adresse fixe, jusqu'à
    /// ce que Windows l'ait rendue.
    struct Carte {
        poignee: HANDLE,
        evenement: HANDLE,
        lecture: Box<OVERLAPPED>,
        tampon: Box<Rapport>,
        en_attente: bool,
    }

    impl Carte {
        fn ouvrir(chemin: &str) -> Result<Self> {
            let large: Vec<u16> = chemin.encode_utf16().chain(Some(0)).collect();
            // SAFETY : `large` finit par un zéro et vit le temps de l'appel.
            let poignee = unsafe {
                CreateFileW(
                    PCWSTR(large.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    None,
                )
            }
            .context("ouverture de la G8")?;
            // SAFETY : un événement anonyme, à remise à zéro manuelle.
            let evenement = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
                Ok(e) => e,
                Err(e) => {
                    // SAFETY : la poignée vient d'être ouverte, à nous seuls.
                    let _ = unsafe { CloseHandle(poignee) };
                    return Err(e).context("événement de lecture");
                }
            };
            Ok(Self {
                poignee,
                evenement,
                lecture: Box::new(OVERLAPPED { hEvent: evenement, ..Default::default() }),
                tampon: Box::new([0; RAPPORT]),
                en_attente: false,
            })
        }

        fn envoyer(&self, r: &Rapport) -> Result<()> {
            // SAFETY : la poignée est ouverte, le rapport a la taille annoncée.
            if unsafe { HidD_SetOutputReport(self.poignee, r.as_ptr().cast(), RAPPORT as u32) } {
                Ok(())
            } else {
                Err(windows::core::Error::from_thread()).context("envoi à la G8")
            }
        }

        /// Le prochain rapport de la carte, ou `None` si rien n'est venu.
        fn recevoir(&mut self, delai: Duration) -> Result<Option<Rapport>> {
            // SAFETY : le tampon et la structure sont sur le tas et ne sont
            // ni lus ni déplacés tant que la lecture est en attente ; `Drop`
            // l'annule et attend sa fin avant de les libérer.
            unsafe {
                if !self.en_attente {
                    match ReadFile(self.poignee, Some(&mut self.tampon[..]), None, Some(&mut *self.lecture)) {
                        Ok(()) => {}
                        Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {}
                        Err(e) => return Err(e).context("lecture de la G8"),
                    }
                    self.en_attente = true;
                }
                match WaitForSingleObject(self.evenement, delai.as_millis() as u32) {
                    WAIT_OBJECT_0 => {}
                    WAIT_TIMEOUT => return Ok(None),
                    autre => bail!("attente de la G8 ({autre:?})"),
                }
                let mut lus = 0u32;
                self.en_attente = false;
                GetOverlappedResult(self.poignee, &*self.lecture, &mut lus, false).context("lecture de la G8")?;
            }
            Ok(Some(*self.tampon))
        }

        /// Envoie, puis écoute jusqu'à la réponse attendue. Tout ce qui
        /// passe entre-temps est retenu aussi.
        fn echanger(
            &mut self,
            r: &Rapport,
            partage: &Mutex<Partage>,
            attendue: impl Fn(&Nouvelle) -> bool,
        ) -> Result<bool> {
            self.envoyer(r)?;
            let fin = Instant::now() + REPONSE;
            while let Some(reste) = fin.checked_duration_since(Instant::now()) {
                let Some(recu) = self.recevoir(reste)? else { break };
                if let Some(n) = comprendre(&recu) {
                    let la_bonne = attendue(&n);
                    partage.lock().unwrap().apprendre(n);
                    if la_bonne {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        }

        /// Relit tout ce que la page montre. Une carte qui ne répond à rien
        /// est tenue pour perdue.
        fn relever(&mut self, partage: &Mutex<Partage>) -> Result<()> {
            let mut reponses = self.echanger(&lire_prise(), partage, |n| matches!(n, Nouvelle::Prise(_)))? as usize;
            reponses += self.echanger(&lire_direct(), partage, |n| matches!(n, Nouvelle::Direct(_)))? as usize;
            for (i, r) in Reglage::tous().into_iter().enumerate() {
                if i == 2 && reponses == 0 {
                    bail!("la G8 ne répond pas");
                }
                reponses += self.echanger(
                    &lire_reglage(r),
                    partage,
                    |n| matches!(n, Nouvelle::Valeurs(v) if v.iter().any(|(x, _)| *x == r)),
                )? as usize;
            }
            Ok(())
        }

        fn appliquer(&mut self, ordre: Ordre, partage: &Mutex<Partage>) -> Result<()> {
            let (trame, commande) = match ordre {
                Ordre::Regler(r, v) => (ecrire_reglage(r, v), 0x12),
                Ordre::Prise(p) => (ecrire_prise(p), 0x2c),
                Ordre::Direct(on) => (ecrire_direct(on), 0x39),
                Ordre::Scout(on) => (ecrire_scout(on), 0x26),
                Ordre::Eveil => return Ok(()),
            };
            self.echanger(&trame, partage, |n| match n {
                Nouvelle::Accuse(c, _) => *c == commande,
                Nouvelle::Scout(_) => commande == 0x26,
                Nouvelle::Prise(_) => commande == 0x2c,
                _ => false,
            })?;
            Ok(())
        }
    }

    impl Drop for Carte {
        fn drop(&mut self) {
            // SAFETY : la lecture en attente est annulée, puis attendue —
            // Windows n'écrira plus dans le tampon quand il sera libéré.
            unsafe {
                if self.en_attente {
                    let _ = CancelIoEx(self.poignee, Some(&*self.lecture));
                    let mut lus = 0u32;
                    let _ = GetOverlappedResult(self.poignee, &*self.lecture, &mut lus, true);
                }
                let _ = CloseHandle(self.poignee);
                let _ = CloseHandle(self.evenement);
            }
        }
    }

    pub(super) fn boucle(
        partage: Arc<Mutex<Partage>>,
        rx: mpsc::Receiver<Ordre>,
        eveil: Arc<AtomicU64>,
        depart: Instant,
    ) {
        let mut carte: Option<Carte> = None;
        // Jusqu'à quand une carte absente est une carte qui redémarre.
        let mut redemarre: Option<Instant> = None;
        let mut releve: Option<Instant> = None;
        loop {
            let depuis = (depart.elapsed().as_millis() as u64).saturating_sub(eveil.load(Ordering::Relaxed));
            let eveille = depuis < SOMMEIL.as_millis() as u64;
            if !eveille {
                // Page fermée : la carte est rendue, elle reste libre pour
                // un autre logiciel.
                carte = None;
                releve = None;
            }
            let attente = if eveille { Duration::from_millis(250) } else { Duration::from_secs(3600) };
            let mut ordres = match rx.recv_timeout(attente) {
                Ok(o) => {
                    std::thread::sleep(Duration::from_millis(20));
                    vec![o]
                }
                Err(mpsc::RecvTimeoutError::Timeout) => Vec::new(),
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            ordres.extend(rx.try_iter());

            if redemarre.is_some_and(|t| Instant::now() > t) {
                redemarre = None;
            }
            if carte.is_none() {
                carte = trouver().and_then(|c| Carte::ouvrir(&c).map_err(|e| tracing::debug!("G8 : {e:#}")).ok());
                releve = None;
            }
            let Some(c) = carte.as_mut() else {
                let mut p = partage.lock().unwrap();
                let en_cours = redemarre.is_some();
                p.etat = EtatG8 { redemarre: en_cours, presente: en_cours, ..EtatG8::default() };
                continue;
            };

            let mut resultat = Ok(());
            let mut coupure = false;
            for o in dernier_de_chaque(ordres) {
                resultat = c.appliquer(o, &partage);
                if let Ordre::Direct(_) = o {
                    coupure = true;
                    break;
                }
                if resultat.is_err() {
                    break;
                }
                // Une prise a son propre jeu d'effets ; les effets se relisent.
                if !matches!(o, Ordre::Regler(..)) {
                    releve = None;
                }
            }
            if coupure {
                // La carte va quitter l'USB : on lâche la poignée, et on la
                // retrouve à son retour.
                redemarre = Some(Instant::now() + REDEMARRAGE);
                carte = None;
                partage.lock().unwrap().etat.redemarre = true;
                std::thread::sleep(Duration::from_millis(1500));
                continue;
            }
            if resultat.is_ok() && releve.is_none_or(|t| t.elapsed() > RELEVE) {
                resultat = c.relever(&partage);
                releve = Some(Instant::now());
            }
            match resultat {
                Ok(()) => {
                    redemarre = None;
                    let mut p = partage.lock().unwrap();
                    p.etat.presente = true;
                    p.etat.redemarre = false;
                }
                Err(e) => {
                    tracing::debug!("G8 perdue : {e:#}");
                    carte = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recu(trame: &[u8]) -> Option<Nouvelle> {
        comprendre(&rapport(trame))
    }

    #[test]
    fn les_trames_sont_celles_relevees() {
        assert_eq!(lire_reglage(BRUIT_MICRO.marche)[..7], [0, 0x5a, 0x11, 0x03, 0x01, 0x95, 0x04]);
        // -4 dB sur 31 Hz, l'exemple du protocole relevé.
        assert_eq!(ecrire_reglage(bande(0), -4.0)[..11], [0, 0x5a, 0x12, 0x07, 0x01, 0x96, 0x0b, 0x00, 0x00, 0x80, 0xc0]);
        assert_eq!(ecrire_direct(true)[..7], [0, 0x5a, 0x39, 0x03, 0x00, 0x05, 0x01]);
        assert_eq!(ecrire_scout(true)[..9], [0, 0x5a, 0x26, 0x05, 0x07, 0x02, 0x00, 0x01, 0x00]);
        assert_eq!(ecrire_prise(Prise::Casque)[..6], [0, 0x5a, 0x2c, 0x05, 0x00, 0x04]);
        assert_eq!(bande(9).numero, 0x14);
        assert_eq!(bande(42), bande(9));
    }

    #[test]
    fn une_valeur_reste_dans_ses_bornes() {
        assert_eq!(bande(3).borner(40.0), 12.0);
        assert_eq!(bande(3).borner(-40.0), -12.0);
        assert_eq!(SURROUND.force.unwrap().borner(3.0), 1.0);
        assert_eq!(BRUIT_MICRO.force.unwrap().borner(f32::NAN), 0.0);
    }

    /// Des réponses de la carte de drion, le 26/12/2026.
    #[test]
    fn les_reponses_de_la_carte_se_lisent() {
        let v = 0.99f32.to_le_bytes();
        assert_eq!(
            recu(&[0x5a, 0x11, 0x08, 0x01, 0x00, 0x95, 0x05, v[0], v[1], v[2], v[3]]),
            Some(Nouvelle::Valeurs(vec![(BRUIT_MICRO.force.unwrap(), 0.99)]))
        );
        assert_eq!(recu(&[0x5a, 0x2c, 0x05, 0x01, 0x04]), Some(Nouvelle::Prise(Prise::Casque)));
        assert_eq!(recu(&[0x5a, 0x02, 0x0a, 0x12]), Some(Nouvelle::Accuse(0x12, true)));
        assert_eq!(recu(&[0x5a, 0x02, 0x0a, 0x26, 0x00, 0x07, 0x02, 0x00, 0x01]), Some(Nouvelle::Scout(true)));
        assert_eq!(recu(&[0x5a, 0x39, 0x05, 0x01, 0x20, 0x40, 0x00, 0x10]), Some(Nouvelle::Direct(true)));
        assert_eq!(recu(&[0x5a, 0x39, 0x05, 0x01, 0x00, 0x40, 0x00, 0x10]), Some(Nouvelle::Direct(false)));
        assert_eq!(recu(&[0x5a, 0x91, 0x01, 0x0e]), Some(Nouvelle::Accuse(0x11, false)));
    }

    #[test]
    fn un_rapport_abime_ne_fait_rien() {
        assert_eq!(comprendre(&[]), None);
        assert_eq!(comprendre(&[0, 0x5a, 0x11]), None);
        // Une longueur qui dépasse le rapport.
        assert_eq!(recu(&[0x5a, 0x11, 0xff, 0x01, 0x00]), None);
        // Une entrée coupée en deux : ignorée.
        assert_eq!(recu(&[0x5a, 0x11, 0x05, 0x01, 0x00, 0x96, 0x00, 0x00]), Some(Nouvelle::Valeurs(vec![])));
    }

    #[test]
    fn un_releve_ne_defait_pas_un_geste() {
        let mut p = Partage::default();
        let r = SURROUND.force.unwrap();
        p.etat.valeurs.insert(r, 0.8);
        p.gestes.insert(r, Instant::now());
        p.apprendre(Nouvelle::Valeurs(vec![(r, 0.1), (SURROUND.marche, 1.0)]));
        assert_eq!(p.etat.valeur(r), Some(0.8));
        assert!(p.etat.allume(SURROUND.marche));
    }

    #[test]
    fn les_parametres_internes_ne_sont_pas_gardes() {
        let mut p = Partage::default();
        p.apprendre(Nouvelle::Valeurs(vec![(ecoute(0x16), 22.0), (SURROUND.marche, 1.0)]));
        assert_eq!(p.etat.valeurs.len(), 1);
    }

    #[test]
    fn seul_le_dernier_geste_de_chaque_curseur_part() {
        let r = |i, v| Ordre::Regler(bande(i), v);
        assert_eq!(
            dernier_de_chaque(vec![r(0, 1.0), r(1, 1.0), r(0, 2.0), Ordre::Scout(true)]),
            vec![r(1, 1.0), r(0, 2.0), Ordre::Scout(true)]
        );
    }
}
