//! Le débit réseau du serveur, pour le tableau de bord : les compteurs que
//! le noyau Linux tient déjà pour chaque interface (`/proc/net/dev`),
//! relus toutes les cinq secondes. `/proc` est en mémoire : une lecture de
//! quelques centaines d'octets, sans disque, quelques microsecondes — rien
//! sur le chemin de la voix ni des streams, rien qui compte des paquets.
//!
//! Ce qui se lit : le débit entrant et sortant des cinq dernières secondes,
//! la courbe et la pointe sur dix minutes, le total depuis le démarrage. Le
//! sortant est ce qui porte les streams — chaque spectateur reçoit sa
//! copie : quand il plafonne alors qu'on diffuse, c'est la liaison du
//! serveur qui limite.
//!
//! Seule compte l'interface de la route par défaut, celle qui mène à
//! Internet : dans le conteneur, c'est `eth0` ; sur une machine qui
//! héberge aussi Docker, les ponts et les paires virtuelles recompteraient
//! le même trafic. Faute de route par défaut lisible, toutes comptent sauf
//! la boucle locale.
//!
//! Le total depuis le démarrage repart de zéro à chaque redéploiement — à
//! chaque push. Les octets de chaque jour (UTC) se gardent donc aussi dans
//! `data/reseau.json`, écrit toutes les minutes : le trafic du jour et du
//! mois, celui qu'on paie, survit aux redémarrages.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ki_protocol::TableauReseau;

/// Un relevé toutes les cinq secondes.
pub const PERIODE: Duration = Duration::from_secs(5);
/// La courbe et les pointes : dix minutes de relevés.
const FENETRE: usize = 120;

#[derive(Default)]
struct Etat {
    /// Le relevé précédent : instant, octets reçus, octets émis.
    dernier: Option<(Instant, u64, u64)>,
    /// Les compteurs au premier relevé : l'origine des totaux.
    origine: Option<(u64, u64)>,
    /// Les débits des derniers relevés (entrant, sortant), en kbit/s.
    debits: VecDeque<(u32, u32)>,
    totaux: (u64, u64),
    /// Les octets (reçus, émis) de chaque jour UTC, « AAAA-MM-JJ ».
    jours: BTreeMap<String, (u64, u64)>,
    /// Des jours ont changé depuis la dernière écriture.
    sale: bool,
}

/// Les jours gardés : un peu plus d'un an.
const JOURS_GARDES: usize = 400;

/// Le débit du serveur, relevé par [`boucle`].
#[derive(Default)]
pub struct Reseau {
    etat: Mutex<Etat>,
    /// `data/reseau.json` ; rien d'écrit sans lui (les tests).
    fichier: Option<PathBuf>,
}

impl Reseau {
    /// Sans fichier : pour les tests. Le serveur passe par [`ouvrir`](Self::ouvrir).
    #[cfg(test)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Les jours déjà comptés, relus de `data/reseau.json`.
    pub fn ouvrir(data_dir: &str) -> Self {
        let fichier = PathBuf::from(data_dir).join("reseau.json");
        let jours = match std::fs::read_to_string(&fichier) {
            Ok(texte) => serde_json::from_str(&texte).unwrap_or_else(|e| {
                crate::store::mettre_de_cote(&fichier, &e);
                BTreeMap::new()
            }),
            Err(_) => BTreeMap::new(),
        };
        Self { etat: Mutex::new(Etat { jours, ..Etat::default() }), fichier: Some(fichier) }
    }

    /// Un relevé : les compteurs (octets reçus, émis) à cet instant.
    pub fn noter(&self, maintenant: Instant, recus: u64, emis: u64) {
        self.noter_au(maintenant, &chrono::Utc::now().format("%Y-%m-%d").to_string(), recus, emis);
    }

    /// [`noter`](Self::noter), le jour donné.
    fn noter_au(&self, maintenant: Instant, jour: &str, recus: u64, emis: u64) {
        let mut e = self.etat.lock().unwrap();
        let (r0, e0) = *e.origine.get_or_insert((recus, emis));
        e.totaux = (recus.saturating_sub(r0), emis.saturating_sub(e0));
        // Ce qui est passé depuis le relevé d'avant va au jour. Un compteur
        // qui recule (interface recréée) n'apporte rien.
        if let Some((_, r, s)) = e.dernier {
            let (dr, ds) = (recus.saturating_sub(r), emis.saturating_sub(s));
            if dr > 0 || ds > 0 {
                let j = e.jours.entry(jour.to_string()).or_default();
                j.0 = j.0.saturating_add(dr);
                j.1 = j.1.saturating_add(ds);
                while e.jours.len() > JOURS_GARDES {
                    e.jours.pop_first();
                }
                e.sale = true;
            }
        }
        if let Some((avant, r, s)) = e.dernier {
            let secondes = maintenant.duration_since(avant).as_secs_f64();
            if secondes > 0.0 {
                // Un compteur qui recule (interface recréée) vaut zéro, pas
                // un débit absurde.
                let kbps = |delta: u64| (delta as f64 * 8.0 / 1000.0 / secondes).min(f64::from(u32::MAX)) as u32;
                e.debits.push_back((kbps(recus.saturating_sub(r)), kbps(emis.saturating_sub(s))));
                while e.debits.len() > FENETRE {
                    e.debits.pop_front();
                }
            }
        }
        e.dernier = Some((maintenant, recus, emis));
    }

    /// Ce que le tableau de bord montre ; `None` tant qu'il n'y a pas deux
    /// relevés (ou hors Linux).
    pub fn tableau(&self) -> Option<TableauReseau> {
        let e = self.etat.lock().unwrap();
        let &(entrant, sortant) = e.debits.back()?;
        Some(TableauReseau {
            entrant_kbps: entrant,
            sortant_kbps: sortant,
            pointe_entrant_kbps: e.debits.iter().map(|d| d.0).max().unwrap_or(0),
            pointe_sortant_kbps: e.debits.iter().map(|d| d.1).max().unwrap_or(0),
            fenetre_s: (e.debits.len() as u64 * PERIODE.as_secs()) as u32,
            historique: e.debits.iter().copied().collect(),
            periode_s: PERIODE.as_secs() as u32,
            total_entrant_octets: e.totaux.0,
            total_sortant_octets: e.totaux.1,
            ..Default::default()
        })
        .map(|mut t| {
            let aujourd_hui = chrono::Utc::now().format("%Y-%m-%d").to_string();
            let (jour, mois) = e.jour_et_mois(&aujourd_hui);
            (t.jour_entrant_octets, t.jour_sortant_octets) = jour;
            (t.mois_entrant_octets, t.mois_sortant_octets) = mois;
            t
        })
    }

    /// Écrit les jours s'ils ont changé — toutes les minutes, depuis
    /// [`boucle`], sur le pool bloquant.
    pub fn sauver(&self) {
        let Some(fichier) = &self.fichier else { return };
        let octets = {
            let mut e = self.etat.lock().unwrap();
            if !e.sale {
                return;
            }
            e.sale = false;
            serde_json::to_vec_pretty(&e.jours)
        };
        match octets {
            Ok(o) => {
                if let Err(err) = crate::store::write_atomic(fichier, &o) {
                    tracing::warn!("réseau : {} non écrit ({err})", fichier.display());
                }
            }
            Err(err) => tracing::warn!("réseau : jours non sérialisés ({err})"),
        }
    }
}

impl Etat {
    /// Les octets (reçus, émis) du jour donné, et de son mois jusqu'à lui.
    fn jour_et_mois(&self, jour: &str) -> ((u64, u64), (u64, u64)) {
        let du_jour = self.jours.get(jour).copied().unwrap_or_default();
        let mois = jour.get(..7).unwrap_or(jour);
        let du_mois = self
            .jours
            .range(format!("{mois}-00")..=jour.to_string())
            .fold((0u64, 0u64), |acc, (_, (r, s))| (acc.0.saturating_add(*r), acc.1.saturating_add(*s)));
        (du_jour, du_mois)
    }
}

/// Les interfaces qui portent la route par défaut (IPv4), d'après
/// `/proc/net/route` : une ligne d'en-tête, puis `Iface Destination Gateway
/// Flags RefCnt Use Metric Mask …`, adresses en hexadécimal. La route par
/// défaut va partout : destination et masque nuls.
fn interfaces_par_defaut(routes: &str) -> Vec<&str> {
    routes
        .lines()
        .skip(1)
        .filter_map(|ligne| match ligne.split_whitespace().collect::<Vec<_>>().as_slice() {
            [nom, "00000000", _, _, _, _, _, "00000000", ..] => Some(*nom),
            _ => None,
        })
        .collect()
}

/// Les octets reçus et émis, dans le format de `/proc/net/dev` : deux
/// lignes d'en-tête, puis `nom: reçus paquets … émis …` — les octets émis
/// sont le neuvième champ. Seulement les interfaces `retenues` quand il y
/// en a, sinon toutes sauf la boucle locale.
fn analyser(texte: &str, retenues: &[&str]) -> Option<(u64, u64)> {
    let mut total: Option<(u64, u64)> = None;
    for ligne in texte.lines().skip(2) {
        let Some((nom, champs)) = ligne.split_once(':') else { continue };
        let nom = nom.trim();
        let compte = if retenues.is_empty() { nom != "lo" } else { retenues.contains(&nom) };
        if !compte {
            continue;
        }
        let champs: Vec<&str> = champs.split_whitespace().collect();
        let (Some(r), Some(e)) = (champs.first(), champs.get(8)) else { continue };
        let (Ok(r), Ok(e)) = (r.parse::<u64>(), e.parse::<u64>()) else { continue };
        let t = total.get_or_insert((0, 0));
        t.0 = t.0.saturating_add(r);
        t.1 = t.1.saturating_add(e);
    }
    total
}

/// Les compteurs de la machine, là où le noyau Linux les donne. Ailleurs,
/// `/proc` n'existe pas : `None`, sans condition de compilation — le même
/// code se compile et se vérifie partout.
fn lire_compteurs() -> Option<(u64, u64)> {
    let routes = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
    let dev = std::fs::read_to_string("/proc/net/dev").ok()?;
    let retenues = interfaces_par_defaut(&routes);
    // Une route par défaut vers une interface que `dev` ne montre pas
    // (tunnel, espace de noms) : on retombe sur toutes.
    analyser(&dev, &retenues).or_else(|| analyser(&dev, &[]))
}

/// Le relevé, toutes les cinq secondes tant que le serveur tourne. Hors
/// Linux, il n'y a rien à lire : la tâche s'arrête d'elle-même.
pub async fn boucle(state: Arc<crate::state::AppState>) {
    if lire_compteurs().is_none() {
        return;
    }
    let mut tic = tokio::time::interval(PERIODE);
    tic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut ecrit = Instant::now();
    loop {
        tic.tick().await;
        if let Some((recus, emis)) = lire_compteurs() {
            state.reseau.noter(Instant::now(), recus, emis);
        }
        if ecrit.elapsed() >= Duration::from_secs(60) {
            ecrit = Instant::now();
            let s = state.clone();
            let _ = tokio::task::spawn_blocking(move || s.reseau.sauver()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEV: &str = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 1000000     100    0    0    0     0          0         0  1000000     100    0    0    0     0       0          0
  eth0: 2500000    2000    0    0    0     0          0         0 90000000   60000    0    0    0     0       0          0
docker0:  500000     400    0    0    0     0          0         0 10000000    7000    0    0    0     0       0          0
";

    const ROUTES: &str = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
eth0\t00000000\t010011AC\t0003\t0\t0\t0\t00000000\t0\t0\t0
eth0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0
docker0\t000012AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0
";

    #[test]
    fn seule_compte_l_interface_de_la_route_par_defaut() {
        let retenues = interfaces_par_defaut(ROUTES);
        assert_eq!(retenues, ["eth0"]);
        assert_eq!(analyser(DEV, &retenues), Some((2_500_000, 90_000_000)), "le pont docker0 ne recompte pas");
        // Sans route lisible : tout sauf la boucle locale.
        assert_eq!(analyser(DEV, &[]), Some((3_000_000, 100_000_000)));
        assert!(interfaces_par_defaut("").is_empty());
        // Une route vers une interface absente : rien, et l'appelant retombe
        // sur toutes.
        assert_eq!(analyser(DEV, &["tun0"]), None);
        assert_eq!(analyser("Inter-|\n face |\n", &[]), None, "aucune interface");
        assert_eq!(analyser("", &[]), None);
    }

    #[test]
    fn le_debit_se_calcule_entre_deux_releves_et_la_pointe_se_garde() {
        let r = Reseau::new();
        let t0 = Instant::now();
        r.noter(t0, 1_000_000, 5_000_000);
        assert!(r.tableau().is_none(), "un seul relevé : pas encore de débit");
        // Cinq secondes plus tard : 625 000 octets reçus (1 Mbit/s),
        // 25 000 000 émis (40 Mbit/s).
        r.noter(t0 + PERIODE, 1_625_000, 30_000_000);
        let t = r.tableau().unwrap();
        assert_eq!((t.entrant_kbps, t.sortant_kbps), (1000, 40_000));
        assert_eq!((t.total_entrant_octets, t.total_sortant_octets), (625_000, 25_000_000));
        // Le débit retombe : la pointe reste, la courbe garde les deux.
        r.noter(t0 + PERIODE * 2, 1_687_500, 30_625_000);
        let t = r.tableau().unwrap();
        assert_eq!((t.entrant_kbps, t.sortant_kbps), (100, 1000));
        assert_eq!((t.pointe_entrant_kbps, t.pointe_sortant_kbps), (1000, 40_000));
        assert_eq!(t.historique, [(1000, 40_000), (100, 1000)]);
        assert_eq!((t.fenetre_s, t.periode_s), (10, 5));
        // Un compteur qui recule (interface recréée) : zéro, pas l'infini.
        r.noter(t0 + PERIODE * 3, 10, 10);
        assert_eq!(r.tableau().unwrap().sortant_kbps, 0);
    }

    /// Chaque jour garde ses octets ; le mois les additionne, sans ceux du
    /// mois d'avant ; le fichier les rend après un redémarrage.
    #[test]
    fn les_jours_et_le_mois_survivent_au_redemarrage() {
        let dir = std::env::temp_dir().join(format!("ki-reseau-jours-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let data = dir.to_string_lossy().into_owned();
        let r = Reseau::ouvrir(&data);
        let t0 = Instant::now();
        r.noter_au(t0, "2026-10-31", 0, 0);
        r.noter_au(t0 + PERIODE, "2026-10-31", 100, 1_000);
        r.noter_au(t0 + PERIODE * 2, "2026-11-01", 150, 3_000);
        r.noter_au(t0 + PERIODE * 3, "2026-11-02", 200, 6_000);
        // Un compteur qui recule n'enlève rien.
        r.noter_au(t0 + PERIODE * 4, "2026-11-02", 10, 10);
        r.noter_au(t0 + PERIODE * 5, "2026-11-02", 20, 1_010);
        let e = r.etat.lock().unwrap();
        assert_eq!(e.jour_et_mois("2026-11-02"), ((60, 4_000), (110, 6_000)));
        assert_eq!(e.jour_et_mois("2026-10-31"), ((100, 1_000), (100, 1_000)));
        drop(e);
        r.sauver();
        let relu = Reseau::ouvrir(&data);
        assert_eq!(relu.etat.lock().unwrap().jour_et_mois("2026-11-02"), ((60, 4_000), (110, 6_000)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn la_courbe_ne_garde_que_dix_minutes() {
        let r = Reseau::new();
        let t0 = Instant::now();
        for i in 0..=(FENETRE as u64 + 30) {
            r.noter(t0 + PERIODE * i as u32, i * 1000, i * 1000);
        }
        let t = r.tableau().unwrap();
        assert_eq!(t.historique.len(), FENETRE);
        assert_eq!(t.fenetre_s, 600);
    }
}
