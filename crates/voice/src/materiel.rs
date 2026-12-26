//! Les réglages matériels du casque et du micro : ce que la carte son où ils
//! sont branchés expose à Windows.
//!
//! Un casque analogique (en jack) n'a rien à régler en lui-même : pas de
//! puce, donc pas de logiciel possible. Tout vit dans la carte son — le
//! volume de la sortie casque, et côté micro deux gains à la suite : le
//! « niveau » et, souvent, une « amplification » (« Ampli microphone »,
//! « Microphone Boost »). C'est leur somme qui fait saturer un micro à
//! condensateur quand on parle fort : +12 dB de niveau et +10 dB
//! d'amplification chez drion, mesurés le 29/09. La page Casque les règle
//! ici, sans passer par le panneau de Windows.
//!
//! Les appels COM vivent sur un fil dédié : l'interface ne peut pas rester
//! suspendue derrière un pilote lent. Elle lit le dernier état relevé,
//! envoie des ordres, et tient le fil éveillé tant que la page est ouverte —
//! il relit alors l'état deux fois par seconde (un réglage changé ailleurs,
//! un casque rebranché), puis se rendort.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Un volume de la carte son, tel que Windows le présente.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Volume {
    /// Le « % » de Windows (0 à 1) — sa courbe n'est pas linéaire en dB.
    pub scalaire: f32,
    pub db: f32,
    pub min_db: f32,
    pub max_db: f32,
    /// Balance, de -1 (tout à gauche) à +1 (tout à droite), sur deux canaux.
    pub balance: Option<f32>,
}

/// Un gain supplémentaire sur le chemin du micro (l'amplification).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gain {
    /// Le nom que lui donne le pilote (« Ampli microphone »).
    pub nom: String,
    pub db: f32,
    pub min_db: f32,
    pub max_db: f32,
    /// Le pas du réglage (souvent 10 dB) ; 0 s'il est continu.
    pub pas_db: f32,
    /// Son identifiant dans la topologie de la carte, pour le retrouver.
    pub id: String,
}

/// Ce que la carte son expose, au dernier relevé.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EtatMateriel {
    /// Faux hors Windows, et tant que rien n'a été relevé.
    pub disponible: bool,
    /// Le nom Windows de la sortie (« Casque (Realtek USB Audio) »).
    pub sortie_nom: Option<String>,
    pub sortie: Option<Volume>,
    pub entree_nom: Option<String>,
    /// Le niveau du micro.
    pub entree: Option<Volume>,
    /// Les gains en plus du niveau, dans l'ordre du chemin.
    pub amplis: Vec<Gain>,
    /// Les amplifications ont été cherchées : faux au tout premier relevé
    /// d'une carte, publié avant (voir `lire`).
    pub topologie_lue: bool,
    /// Le périphérique demandé est introuvable : ce qui est relevé (et
    /// réglé) est le défaut de Windows, pas lui.
    pub entree_repli: bool,
    pub sortie_repli: bool,
    /// Le dernier ordre que la carte a refusé, en clair — sinon l'interface
    /// affichait « réglé » sur un réglage qui n'avait pas pris.
    pub derniere_erreur: Option<String>,
    /// Le niveau du micro que ki-chat garde (« % » Windows), s'il en garde
    /// un : voir [`Ordre::Garder`].
    pub niveau_garde: Option<f32>,
}

#[cfg(debug_assertions)]
impl EtatMateriel {
    /// Une carte son pour les essais.
    fn d_essai() -> Self {
        let carte = if std::env::var_os("KI_ESSAI_SANS_G8").is_none() { "Sound Blaster G8" } else { "Realtek" };
        Self {
            disponible: true,
            sortie_nom: Some(format!("Haut-parleurs ({carte} d'essai)")),
            sortie: Some(Volume { scalaire: 0.79, db: -3.5, min_db: -64.0, max_db: 0.0, balance: Some(0.0) }),
            entree_nom: Some(format!("External Mic ({carte} d'essai)")),
            entree: Some(Volume { scalaire: 0.53, db: -3.8, min_db: -48.0, max_db: 9.0, balance: None }),
            topologie_lue: true,
            ..Self::default()
        }
    }
}

/// Ce que l'interface demande au fil du matériel.
#[derive(Clone, Debug, PartialEq)]
pub enum Ordre {
    /// Les périphériques à suivre, par nom (`None` : le défaut de Windows).
    Suivre { entree: Option<String>, sortie: Option<String> },
    /// Volume du casque, en « % » Windows (0 à 1).
    VolumeSortie(f32),
    /// Balance du casque, de -1 à +1.
    Balance(f32),
    /// Niveau du micro, en « % » Windows (0 à 1).
    NiveauMicro(f32),
    /// Niveau du micro en dB (le calibrage raisonne en dB).
    NiveauMicroDb(f32),
    /// Un gain d'amplification du micro, en dB.
    Ampli { id: String, db: f32 },
    /// Garder le niveau du micro, en « % » Windows : un autre programme qui
    /// le change — le contrôle automatique du gain d'une voix de jeu, le
    /// logiciel d'une carte son — le voit remis aussitôt. Les réglages faits
    /// par ki-chat (curseur, calibrage) déplacent le niveau gardé avec eux.
    /// `None` : ne plus rien garder.
    Garder(Option<f32>),
    /// Windows signale qu'un autre programme a changé le niveau du micro
    /// (envoyé par le gardien, pas par l'interface) : `contexte` est
    /// l'empreinte que ce programme a donnée.
    Change { niveau: f32, contexte: String },
    /// Réveil : la page vient de s'ouvrir.
    Eveil,
}

/// Le point d'entrée : l'état relevé, et le canal des ordres.
pub struct Materiel {
    etat: Arc<Mutex<EtatMateriel>>,
    ordres: Option<mpsc::Sender<Ordre>>,
    /// Dernier signe de vie de la page, en ms depuis `depart`.
    eveil: Arc<AtomicU64>,
    depart: Instant,
}

/// Au-delà, la page est considérée fermée : le fil cesse de relire.
const SOMMEIL: Duration = Duration::from_secs(2);

impl Materiel {
    /// L'instance du processus, créée (et son fil lancé) au premier appel.
    pub fn global() -> &'static Materiel {
        static MATERIEL: OnceLock<Materiel> = OnceLock::new();
        MATERIEL.get_or_init(Materiel::demarrer)
    }

    fn demarrer() -> Self {
        let etat = Arc::new(Mutex::new(EtatMateriel::default()));
        let eveil = Arc::new(AtomicU64::new(0));
        let depart = Instant::now();
        // Un ki-chat de test ne voit pas la vraie carte son : il en montre
        // une fausse, pour que ses pages se jugent en image.
        #[cfg(debug_assertions)]
        if crate::coupe::est_coupee() {
            *etat.lock().unwrap() = EtatMateriel::d_essai();
            return Self { etat, ordres: None, eveil, depart };
        }
        #[cfg(windows)]
        let ordres = {
            let (tx, rx) = mpsc::channel();
            let (etat_fil, eveil_fil, soi) = (etat.clone(), eveil.clone(), tx.clone());
            std::thread::Builder::new()
                .name("materiel-audio".into())
                .spawn(move || windows_impl::boucle(etat_fil, rx, eveil_fil, depart, soi))
                .ok()
                .map(|_| tx)
        };
        #[cfg(not(windows))]
        let ordres = None;
        Self { etat, ordres, eveil, depart }
    }

    /// Le dernier état relevé.
    pub fn etat(&self) -> EtatMateriel {
        self.etat.lock().unwrap().clone()
    }

    /// Envoie un ordre au fil — et l'inscrit aussitôt dans l'état : un
    /// curseur qu'on glisse ne doit pas revenir en arrière le temps que le
    /// fil l'applique et relise la carte.
    pub fn ordonner(&self, ordre: Ordre) {
        {
            let mut e = self.etat.lock().unwrap();
            match &ordre {
                Ordre::VolumeSortie(s) => {
                    if let Some(v) = e.sortie.as_mut() {
                        v.scalaire = s.clamp(0.0, 1.0);
                    }
                }
                Ordre::Balance(b) => {
                    if let Some(v) = e.sortie.as_mut() {
                        v.balance = v.balance.map(|_| b.clamp(-1.0, 1.0));
                    }
                }
                Ordre::NiveauMicro(s) => {
                    if let Some(v) = e.entree.as_mut() {
                        v.scalaire = s.clamp(0.0, 1.0);
                    }
                    if e.niveau_garde.is_some() {
                        e.niveau_garde = Some(s.clamp(0.0, 1.0));
                    }
                }
                Ordre::Garder(n) => e.niveau_garde = n.map(|n| n.clamp(0.0, 1.0)),
                Ordre::NiveauMicroDb(db) => {
                    if let Some(v) = e.entree.as_mut() {
                        v.db = db.clamp(v.min_db, v.max_db);
                    }
                }
                Ordre::Ampli { id, db } => {
                    if let Some(g) = e.amplis.iter_mut().find(|g| &g.id == id) {
                        g.db = caler(*db, g.min_db, g.max_db, g.pas_db);
                    }
                }
                Ordre::Suivre { .. } | Ordre::Change { .. } | Ordre::Eveil => {}
            }
        }
        if let Some(tx) = &self.ordres {
            let _ = tx.send(ordre);
        }
    }

    /// À appeler à chaque image tant que la page est ouverte : le fil relit
    /// l'état tant qu'on le lui demande, et se rendort ensuite.
    pub fn tenir_eveille(&self) {
        let maintenant = self.depart.elapsed().as_millis() as u64 + 1;
        let avant = self.eveil.swap(maintenant, Ordering::Relaxed);
        if avant == 0 || maintenant.saturating_sub(avant) > SOMMEIL.as_millis() as u64 {
            self.ordonner(Ordre::Eveil);
        }
    }
}

/// La balance d'après les volumes des deux canaux : 0 au centre, négative
/// quand la gauche domine.
pub fn balance_de(gauche: f32, droite: f32) -> f32 {
    if gauche <= 0.0 && droite <= 0.0 {
        return 0.0;
    }
    if gauche >= droite {
        -(1.0 - droite / gauche)
    } else {
        1.0 - gauche / droite
    }
}

/// Les volumes des deux canaux pour une balance et un volume d'ensemble
/// donnés : le côté fort garde le volume, l'autre baisse.
pub fn canaux_pour(balance: f32, volume: f32) -> (f32, f32) {
    let b = balance.clamp(-1.0, 1.0);
    let gauche = if b > 0.0 { volume * (1.0 - b) } else { volume };
    let droite = if b < 0.0 { volume * (1.0 + b) } else { volume };
    (gauche, droite)
}

/// Un gain ramené dans sa plage et sur son pas.
pub fn caler(db: f32, min: f32, max: f32, pas: f32) -> f32 {
    let db = db.clamp(min, max);
    if pas > 0.0 {
        (min + ((db - min) / pas).round() * pas).clamp(min, max)
    } else {
        db
    }
}

/// « Casque (Realtek USB Audio) » → (« Casque », « Realtek USB Audio ») : le
/// point de terminaison, et la carte son qui le porte — la parenthèse finale,
/// prise entière même quand le nom de la carte en contient d'autres.
pub fn scinder_nom(nom: &str) -> (&str, Option<&str>) {
    if !nom.ends_with(')') {
        return (nom, None);
    }
    let mut profondeur = 0i32;
    for (i, c) in nom.char_indices().rev() {
        match c {
            ')' => profondeur += 1,
            '(' => {
                profondeur -= 1;
                if profondeur == 0 {
                    let avant = nom[..i].trim_end();
                    if avant.is_empty() {
                        break;
                    }
                    return (avant, Some(&nom[i + 1..nom.len() - 1]));
                }
            }
            _ => {}
        }
    }
    (nom, None)
}

/// Le premier champ du sous-type d'un élément de la topologie : un
/// convertisseur vers l'analogique (`KSNODETYPE_DAC`), ou une prise de sortie
/// (`KSNODETYPE_SPEAKER` et la suite : casque, enceintes…).
#[cfg_attr(not(windows), allow(dead_code))]
fn sous_type_de_sortie(data1: u32) -> bool {
    data1 == 0x507A_E360 || (0xDFF2_1CE0..=0xDFF2_1CEF).contains(&data1)
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use crate::wasapi;
    use std::collections::HashMap;
    use windows::core::{Interface, GUID, PWSTR};
    use windows::core::implement;
    use windows::Win32::Media::Audio::Endpoints::{
        IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
    };
    use windows::Win32::Media::Audio::{
        IAudioVolumeLevel, IConnector, IDeviceTopology, IMMDevice, IPart, AUDIO_VOLUME_NOTIFICATION_DATA,
    };

    /// L'empreinte que ki-chat donne à Windows quand il règle le niveau du
    /// micro : un changement qui la porte est le sien, le gardien le laisse
    /// passer.
    const CONTEXTE_KI_CHAT: GUID = GUID::from_u128(0x6b69_6368_6174_4e69_7665_6175_4d69_6372);

    /// Prévenu par Windows de chaque changement du volume du micro ; ceux
    /// d'un autre programme partent au fil du matériel.
    #[implement(IAudioEndpointVolumeCallback)]
    struct Gardien {
        ordres: mpsc::Sender<Ordre>,
    }

    impl IAudioEndpointVolumeCallback_Impl for Gardien_Impl {
        fn OnNotify(&self, pnotify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
            // SAFETY : Windows passe une notification valide le temps de
            // l'appel ; elle n'est lue que pendant celui-ci.
            if let Some(n) = unsafe { pnotify.as_ref() } {
                if n.guidEventContext != CONTEXTE_KI_CHAT {
                    let _ = self.ordres.send(Ordre::Change { niveau: n.fMasterVolume, contexte: format!("{:?}", n.guidEventContext) });
                }
            }
            Ok(())
        }
    }

    /// Le gardien inscrit sur un micro, désinscrit en partant.
    struct Garde {
        volume: IAudioEndpointVolume,
        rappel: IAudioEndpointVolumeCallback,
    }

    impl Garde {
        fn poser(suivis: &(Option<String>, Option<String>), soi: &mpsc::Sender<Ordre>) -> anyhow::Result<Self> {
            let volume = volume_de(&peripherique(suivis.0.as_deref(), true)?.0)?;
            let rappel: IAudioEndpointVolumeCallback = Gardien { ordres: soi.clone() }.into();
            // SAFETY : le rappel vit aussi longtemps que la garde, qui le
            // désinscrit avant de le lâcher.
            unsafe { volume.RegisterControlChangeNotify(&rappel)? };
            Ok(Self { volume, rappel })
        }
    }

    impl Drop for Garde {
        fn drop(&mut self) {
            // SAFETY : désinscrit le rappel inscrit par `poser`.
            unsafe {
                let _ = self.volume.UnregisterControlChangeNotify(&self.rappel);
            }
        }
    }
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};

    /// Le fil du matériel : dort tant que la page est fermée, relit l'état
    /// deux fois par seconde quand elle est ouverte, applique les ordres dès
    /// qu'ils arrivent — les plus récents seulement, quand un curseur en
    /// envoie un par image.
    pub(super) fn boucle(
        etat: Arc<Mutex<EtatMateriel>>,
        rx: mpsc::Receiver<Ordre>,
        eveil: Arc<AtomicU64>,
        depart: Instant,
        soi: mpsc::Sender<Ordre>,
    ) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut suivis: (Option<String>, Option<String>) = (None, None);
        let mut prises = Prises::new();
        // Le niveau du micro gardé, et le gardien inscrit sur ce micro.
        let mut niveau_garde: Option<f32> = None;
        let mut garde: Option<Garde> = None;
        let mut dernier_journal: Option<Instant> = None;
        loop {
            let depuis = (depart.elapsed().as_millis() as u64).saturating_sub(eveil.load(Ordering::Relaxed));
            let eveille = depuis < SOMMEIL.as_millis() as u64;
            let attente = if eveille { Duration::from_millis(500) } else { Duration::from_secs(3600) };
            let mut ordres = match rx.recv_timeout(attente) {
                Ok(o) => {
                    // Un curseur envoie un ordre par image : on laisse les
                    // suivants arriver, et seul le dernier sera appliqué.
                    // Pas pour un niveau changé par un autre programme : il
                    // est remis tout de suite.
                    if !matches!(o, Ordre::Change { .. }) {
                        std::thread::sleep(Duration::from_millis(30));
                    }
                    vec![o]
                }
                Err(mpsc::RecvTimeoutError::Timeout) => Vec::new(),
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            ordres.extend(rx.try_iter());
            if !eveille && ordres.is_empty() {
                continue;
            }
            let mut erreur = None;
            for ordre in dernier_de_chaque(ordres) {
                let ordre = match ordre {
                    Ordre::Suivre { entree, sortie } => {
                        suivis = (entree, sortie);
                        // Le gardien suit le micro : il se repose plus bas.
                        garde = None;
                        continue;
                    }
                    Ordre::Garder(n) => {
                        niveau_garde = n.map(|n| n.clamp(0.0, 1.0));
                        if niveau_garde.is_none() {
                            garde = None;
                        }
                        continue;
                    }
                    Ordre::Change { niveau, contexte } => {
                        let Some(voulu) = niveau_garde else { continue };
                        if (niveau - voulu).abs() < 0.005 {
                            continue;
                        }
                        // Une fois par minute au plus dans le journal : un
                        // programme qui baisse en boucle n'y écrit pas à chaque fois.
                        if dernier_journal.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
                            dernier_journal = Some(Instant::now());
                            crate::journal(format!(
                                "niveau du micro changé par un autre programme ({:.0} % → {:.0} %, empreinte {contexte}) : remis à {:.0} %",
                                voulu * 100.0,
                                niveau * 100.0,
                                voulu * 100.0
                            ));
                        }
                        // Par le volume que le gardien tient déjà : sans
                        // rechercher le micro, quelques millisecondes au lieu
                        // de soixante (VALORANT baisse à chaque éclat de voix).
                        if let Some(g) = &garde {
                            // SAFETY : volume activé par la garde, vivant avec elle.
                            if unsafe { g.volume.SetMasterVolumeLevelScalar(voulu, &CONTEXTE_KI_CHAT) }.is_ok() {
                                continue;
                            }
                        }
                        Ordre::NiveauMicro(voulu)
                    }
                    autre => autre,
                };
                if let (Ordre::NiveauMicro(s), Some(_)) = (&ordre, niveau_garde) {
                    niveau_garde = Some(s.clamp(0.0, 1.0));
                }
                if let Err(e) = appliquer(&ordre, &suivis, &mut prises) {
                    tracing::warn!("réglage matériel refusé ({ordre:?}) : {e:#}");
                    erreur = Some(format!("la carte a refusé le réglage : {e}"));
                }
                // Un calibrage raisonne en dB : le niveau gardé le suit.
                if let (Ordre::NiveauMicroDb(_), Some(_)) = (&ordre, niveau_garde) {
                    if let Some(s) = lire_niveau(&suivis) {
                        niveau_garde = Some(s);
                    }
                }
            }
            // Le gardien posé sur le micro suivi, et le niveau remis s'il a
            // bougé pendant que personne ne gardait (ki-chat fermé).
            if let (Some(voulu), None) = (niveau_garde, garde.as_ref()) {
                match Garde::poser(&suivis, &soi) {
                    Ok(g) => {
                        garde = Some(g);
                        if lire_niveau(&suivis).is_some_and(|s| (s - voulu).abs() >= 0.005) {
                            if let Err(e) = appliquer(&Ordre::NiveauMicro(voulu), &suivis, &mut prises) {
                                tracing::warn!("niveau du micro gardé, mais pas remis : {e:#}");
                            }
                        }
                    }
                    Err(e) => tracing::warn!("garde du niveau du micro impossible : {e:#}"),
                }
            }
            let mut releve = lire(&suivis, &mut prises, &etat);
            releve.derniere_erreur = erreur;
            releve.niveau_garde = niveau_garde;
            *etat.lock().unwrap() = releve;
        }
    }

    /// Un curseur qu'on glisse envoie un ordre par image : seul le dernier de
    /// chaque sorte compte (et de chaque gain, pour les amplifications).
    fn dernier_de_chaque(ordres: Vec<Ordre>) -> Vec<Ordre> {
        let mut garde: Vec<Ordre> = Vec::new();
        for o in ordres.into_iter().rev() {
            let meme = |a: &Ordre| match (a, &o) {
                (Ordre::Ampli { id: x, .. }, Ordre::Ampli { id: y, .. }) => x == y,
                _ => std::mem::discriminant(a) == std::mem::discriminant(&o),
            };
            if !garde.iter().any(meme) {
                garde.push(o);
            }
        }
        garde.reverse();
        garde
    }

    /// Le périphérique à suivre, et s'il s'agit d'un repli : le nom demandé
    /// est introuvable et c'est le défaut de Windows qu'on a pris.
    fn peripherique(nom: Option<&str>, entree: bool) -> anyhow::Result<(IMMDevice, bool)> {
        let enu = wasapi::enumerator()?;
        wasapi::pick(&enu, nom, entree)
    }

    fn volume_de(device: &IMMDevice) -> anyhow::Result<IAudioEndpointVolume> {
        Ok(unsafe { device.Activate(CLSCTX_ALL, None)? })
    }

    /// Le niveau du micro suivi, en « % » Windows.
    fn lire_niveau(suivis: &(Option<String>, Option<String>)) -> Option<f32> {
        let v = volume_de(&peripherique(suivis.0.as_deref(), true).ok()?.0).ok()?;
        // SAFETY : lecture seule d'un volume tout juste activé.
        unsafe { v.GetMasterVolumeLevelScalar() }.ok()
    }

    fn lire_volume(v: &IAudioEndpointVolume) -> anyhow::Result<Volume> {
        unsafe {
            let (mut min_db, mut max_db, mut pas) = (0f32, 0f32, 0f32);
            v.GetVolumeRange(&mut min_db, &mut max_db, &mut pas)?;
            let balance = if v.GetChannelCount()? == 2 {
                Some(balance_de(v.GetChannelVolumeLevelScalar(0)?, v.GetChannelVolumeLevelScalar(1)?))
            } else {
                None
            };
            Ok(Volume {
                scalaire: v.GetMasterVolumeLevelScalar()?,
                db: v.GetMasterVolumeLevel()?,
                min_db,
                max_db,
                balance,
            })
        }
    }

    fn texte(p: PWSTR) -> String {
        unsafe {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.as_ptr() as *const _));
            s
        }
    }

    /// Les prises micro déjà trouvées, par point de terminaison (`None` : sa
    /// carte n'en montre pas). Les chercher traverse vers la topologie de la
    /// carte (`GetConnectedTo`), ce qui prend huit secondes la première fois
    /// sur certaines cartes USB (NICEHCK NK1 MAX) : une fois par carte.
    /// La prise micro de chaque carte (par identifiant), ou l'échec à la
    /// trouver, daté : une carte USB qui ne répond pas encore juste après son
    /// branchement n'est pas condamnée pour la session.
    type Prises = HashMap<String, (Option<IPart>, Instant)>;

    /// Au-delà, un échec à trouver la prise est retenté.
    const NOUVEL_ESSAI_PRISE: Duration = Duration::from_secs(10);

    fn identifiant(device: &IMMDevice) -> String {
        unsafe { device.GetId().map(texte).unwrap_or_default() }
    }

    /// La prise micro de ce périphérique, cherchée une fois — et de nouveau
    /// après un échec un peu ancien.
    fn prise_connue(device: &IMMDevice, prises: &mut Prises) -> Option<IPart> {
        let id = identifiant(device);
        match prises.get(&id) {
            // Une carte débranchée puis rebranchée garde son identifiant,
            // mais l'ancienne topologie ne répond plus : on la cherche de
            // nouveau.
            Some((Some(p), _)) if unsafe { p.GetGlobalId() }.map(texte).is_err() => {
                prises.remove(&id);
            }
            // Un échec transitoire (carte USB qui s'installe encore) n'est
            // pas définitif.
            Some((None, quand)) if quand.elapsed() > NOUVEL_ESSAI_PRISE => {
                prises.remove(&id);
            }
            _ => {}
        }
        prises.entry(id).or_insert_with(|| (prise_micro(device).ok(), Instant::now())).0.clone()
    }

    /// Le premier élément du chemin du micro dans la topologie de la carte :
    /// la prise micro, d'où l'on descend vers le logiciel.
    fn prise_micro(device: &IMMDevice) -> anyhow::Result<IPart> {
        unsafe {
            let topo: IDeviceTopology = device.Activate(CLSCTX_ALL, None)?;
            let connecteur = topo.GetConnector(0)?;
            let en_face: IConnector = connecteur.GetConnectedTo()?;
            Ok(en_face.cast::<IPart>()?)
        }
    }

    /// La commande de volume d'un élément de la topologie, s'il en a une.
    /// `IPart::Activate` n'a pas de forme générique : on passe l'IID et l'on
    /// reprend le pointeur rendu.
    fn activer_volume(part: &IPart) -> anyhow::Result<IAudioVolumeLevel> {
        unsafe {
            let mut brut: *mut core::ffi::c_void = std::ptr::null_mut();
            part.Activate(CLSCTX_ALL.0, &IAudioVolumeLevel::IID, Some(&mut brut))?;
            anyhow::ensure!(!brut.is_null(), "pas de commande de volume");
            Ok(IAudioVolumeLevel::from_raw(brut))
        }
    }

    /// Tous les volumes du chemin du micro, de la prise vers le logiciel.
    ///
    /// Le chemin peut se dédoubler : une carte qui sait faire entendre le
    /// micro au casque (Sound Blaster G8) en tire une branche vers sa sortie.
    /// Les volumes de cette branche — celui de ce retour, puis celui du
    /// casque lui-même — ne changent rien à ce que le PC reçoit : la page les
    /// montrait comme deux « amplifications », et le calibrage les réglait.
    fn volumes_du_chemin(depart: &IPart) -> Vec<(IPart, Gain)> {
        let mut out = Vec::new();
        parcourir(depart, 0, &mut HashMap::new(), &mut out);
        out
    }

    /// Un convertisseur vers l'analogique, ou une prise de sortie (casque,
    /// haut-parleurs) : le son ne va plus vers le PC.
    fn va_au_casque(part: &IPart) -> bool {
        unsafe { part.GetSubType() }.is_ok_and(|t| super::sous_type_de_sortie(t.data1))
    }

    /// Range les volumes qui mènent au PC ; rend vrai si `part` y mène.
    fn parcourir(
        part: &IPart,
        profondeur: usize,
        vus: &mut HashMap<String, bool>,
        out: &mut Vec<(IPart, Gain)>,
    ) -> bool {
        if profondeur > 16 || va_au_casque(part) {
            return false;
        }
        unsafe {
            let Ok(id) = part.GetGlobalId().map(texte) else { return false };
            if let Some(mene) = vus.get(&id) {
                return *mene;
            }
            vus.insert(id.clone(), false);
            // L'ordre de la page est celui du câble : la place est prise
            // avant de descendre, et rendue si la branche va au casque.
            let place = out.len();
            if let Ok(v) = activer_volume(part) {
                let (mut min_db, mut max_db, mut pas_db) = (0f32, 0f32, 0f32);
                if v.GetLevelRange(0, &mut min_db, &mut max_db, &mut pas_db).is_ok() {
                    if let Ok(db) = v.GetLevel(0) {
                        let nom = part.GetName().map(texte).unwrap_or_default();
                        out.push((part.clone(), Gain { nom, db, min_db, max_db, pas_db, id: id.clone() }));
                    }
                }
            }
            // Rien après : c'est la prise du PC.
            let suivants = part.EnumPartsOutgoing().ok();
            let combien = suivants.as_ref().map_or(0, |s| s.GetCount().unwrap_or(0));
            let mut mene = combien == 0;
            for i in 0..combien {
                if let Some(p) = suivants.as_ref().and_then(|s| s.GetPart(i).ok()) {
                    mene |= parcourir(&p, profondeur + 1, vus, out);
                }
            }
            if !mene {
                out.truncate(place);
            }
            vus.insert(id, mene);
            mene
        }
    }

    /// Les amplifications : les volumes du chemin, sauf celui que Windows
    /// présente comme niveau du micro — même plage que le volume du point de
    /// terminaison.
    fn amplis(prise: &IPart, niveau: &Volume) -> Vec<(IPart, Gain)> {
        let mut volumes = volumes_du_chemin(prise);
        let meme_plage =
            |g: &Gain| (g.min_db - niveau.min_db).abs() < 0.1 && (g.max_db - niveau.max_db).abs() < 0.1;
        if let Some(i) = volumes.iter().position(|(_, g)| meme_plage(g)) {
            volumes.remove(i);
        }
        volumes
    }

    /// Relève l'état. Quand la prise du micro reste à chercher (lent sur
    /// certaines cartes), les volumes sont publiés d'abord : la page ne reste
    /// pas vide le temps que les amplifications arrivent.
    fn lire(
        suivis: &(Option<String>, Option<String>),
        prises: &mut Prises,
        publier: &Mutex<EtatMateriel>,
    ) -> EtatMateriel {
        let mut e = EtatMateriel { disponible: true, ..Default::default() };
        if let Ok((d, repli)) = peripherique(suivis.1.as_deref(), false) {
            e.sortie_nom = wasapi::friendly_name(&d).ok();
            e.sortie = volume_de(&d).and_then(|v| lire_volume(&v)).ok();
            e.sortie_repli = repli;
        }
        if let Ok((d, repli)) = peripherique(suivis.0.as_deref(), true) {
            e.entree_nom = wasapi::friendly_name(&d).ok();
            e.entree = volume_de(&d).and_then(|v| lire_volume(&v)).ok();
            e.entree_repli = repli;
            if let Some(niveau) = &e.entree {
                if !prises.contains_key(&identifiant(&d)) {
                    *publier.lock().unwrap() = e.clone();
                }
                if let Some(prise) = prise_connue(&d, prises) {
                    e.amplis = amplis(&prise, niveau).into_iter().map(|(_, g)| g).collect();
                }
            }
        }
        e.topologie_lue = true;
        e
    }

    fn appliquer(ordre: &Ordre, suivis: &(Option<String>, Option<String>), prises: &mut Prises) -> anyhow::Result<()> {
        let aucun = std::ptr::null::<GUID>();
        unsafe {
            match ordre {
                Ordre::VolumeSortie(s) => {
                    let v = volume_de(&peripherique(suivis.1.as_deref(), false)?.0)?;
                    v.SetMasterVolumeLevelScalar(s.clamp(0.0, 1.0), aucun)?;
                }
                Ordre::Balance(b) => {
                    let v = volume_de(&peripherique(suivis.1.as_deref(), false)?.0)?;
                    if v.GetChannelCount()? == 2 {
                        let (g, d) = canaux_pour(*b, v.GetMasterVolumeLevelScalar()?);
                        v.SetChannelVolumeLevelScalar(0, g, aucun)?;
                        v.SetChannelVolumeLevelScalar(1, d, aucun)?;
                    }
                }
                // Les réglages du micro portent l'empreinte de ki-chat : le
                // gardien ne les prend pas pour ceux d'un autre programme.
                Ordre::NiveauMicro(s) => {
                    let v = volume_de(&peripherique(suivis.0.as_deref(), true)?.0)?;
                    v.SetMasterVolumeLevelScalar(s.clamp(0.0, 1.0), &CONTEXTE_KI_CHAT)?;
                }
                Ordre::NiveauMicroDb(db) => {
                    let v = volume_de(&peripherique(suivis.0.as_deref(), true)?.0)?;
                    let (mut min, mut max, mut pas) = (0f32, 0f32, 0f32);
                    v.GetVolumeRange(&mut min, &mut max, &mut pas)?;
                    v.SetMasterVolumeLevel(caler(*db, min, max, 0.0), &CONTEXTE_KI_CHAT)?;
                }
                Ordre::Ampli { id, db } => {
                    let (d, _) = peripherique(suivis.0.as_deref(), true)?;
                    let Some(prise) = prise_connue(&d, prises) else {
                        anyhow::bail!("pas de prise micro dans la topologie de la carte");
                    };
                    let Some((part, g)) = volumes_du_chemin(&prise).into_iter().find(|(_, g)| &g.id == id) else {
                        anyhow::bail!("gain introuvable sur le chemin du micro");
                    };
                    let v = activer_volume(&part)?;
                    v.SetLevelUniform(caler(*db, g.min_db, g.max_db, g.pas_db), None)?;
                }
                Ordre::Suivre { .. } | Ordre::Garder(_) | Ordre::Change { .. } | Ordre::Eveil => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Relevé sur la Sound Blaster G8 : ce qui mène au casque, et ce qui
    /// mène au PC.
    #[test]
    fn la_branche_du_casque_se_reconnait() {
        assert!(sous_type_de_sortie(0x507A_E360), "DAC");
        assert!(sous_type_de_sortie(0xDFF2_1CE1), "haut-parleurs");
        assert!(sous_type_de_sortie(0xDFF2_1CE2), "casque");
        for (nom, t) in [
            ("ADC", 0x4D83_7FE0),
            ("volume", 0x3A5A_CC00),
            ("sourdine", 0x02B2_23C0),
            ("sélecteur", 0x2CEA_F780),
            ("somme", 0xDA44_1A60),
            ("prise micro", 0xDFF2_1BE1),
            ("contrôle d'enregistrement", 0xFB6C_4281),
        ] {
            assert!(!sous_type_de_sortie(t), "{nom}");
        }
    }


    #[test]
    fn la_balance_fait_l_aller_retour() {
        assert_eq!(balance_de(0.8, 0.8), 0.0);
        for b in [-1.0f32, -0.5, -0.1, 0.0, 0.3, 1.0] {
            let (g, d) = canaux_pour(b, 0.8);
            assert!((balance_de(g, d) - b).abs() < 1e-5, "{b} → ({g}, {d})");
            // Le côté fort garde le volume d'ensemble.
            assert!((g.max(d) - 0.8).abs() < 1e-6);
        }
        assert_eq!(balance_de(0.0, 0.0), 0.0);
    }

    #[test]
    fn un_gain_se_cale_sur_son_pas() {
        // L'« Ampli microphone » de drion : 0 à 30 dB par pas de 10.
        assert_eq!(caler(13.0, 0.0, 30.0, 10.0), 10.0);
        assert_eq!(caler(16.0, 0.0, 30.0, 10.0), 20.0);
        assert_eq!(caler(-5.0, 0.0, 30.0, 10.0), 0.0);
        assert_eq!(caler(99.0, 0.0, 30.0, 10.0), 30.0);
        // Continu : seulement borné.
        assert_eq!(caler(3.3, -17.25, 12.0, 0.0), 3.3);
        assert_eq!(caler(20.0, -17.25, 12.0, 0.0), 12.0);
    }

    #[test]
    fn le_nom_windows_se_scinde() {
        assert_eq!(scinder_nom("Casque (Realtek USB Audio)"), ("Casque", Some("Realtek USB Audio")));
        assert_eq!(
            scinder_nom("Haut-parleurs (JBL Quantum Stream Talk)"),
            ("Haut-parleurs", Some("JBL Quantum Stream Talk"))
        );
        assert_eq!(scinder_nom("Micro sans carte"), ("Micro sans carte", None));
        // Des parenthèses dans le nom de la carte : elle reste entière.
        assert_eq!(scinder_nom("Casque (2- Arctis 7 (Chat))"), ("Casque", Some("2- Arctis 7 (Chat)")));
        assert_eq!(scinder_nom("(rien devant)"), ("(rien devant)", None));
    }
}
