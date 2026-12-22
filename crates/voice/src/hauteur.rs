//! La hauteur et la bouche d'une voix, changées au rythme de la voix
//! elle-même.
//!
//! Une voyelle est la même petite forme d'onde répétée à chaque battement
//! des cordes vocales. On découpe un grain autour de chaque battement — deux
//! périodes, en fondu —, et on les repose plus serrés (plus aigu) ou plus
//! espacés (plus grave) : c'est la méthode dite TD-PSOLA. Le grain n'est pas
//! accéléré, donc la bouche ne change pas ; elle ne change que si on le
//! demande, en relisant le grain plus vite ou plus lentement.
//!
//! Une consonne, un souffle n'a pas de battement : ses grains sont reposés
//! là où ils étaient, à la même vitesse. Leurs fondus se complètent, et la
//! consonne ressort telle qu'elle est entrée.
//!
//! La relecture entre deux échantillons se fait au sinus cardinal fenêtré
//! (seize points), avec sa coupure abaissée quand le grain est accéléré : ni
//! aigus ternis, ni repliement.
//!
//! Le retard est fixe pour un réglage donné : 28 ms quand la bouche ne
//! change pas ou rapetisse, 41 ms au plus quand elle s'agrandit du double.

use std::sync::OnceLock;

use crate::egaliseur::{Bande, Egaliseur, Forme, Q_NEUTRE};
use crate::timbre::yin;
use crate::SAMPLE_RATE;

/// Le tampon d'entrée et celui de sortie : 170 ms, puissance de deux.
const TAILLE: usize = 8192;
/// La plus longue période suivie : 75 Hz.
const PERIODE_MAX: f64 = 640.0;
/// L'écart entre les grains d'une consonne : 5 ms.
const PAS_CONSONNE: f64 = 240.0;

/// L'analyse de hauteur : tous les 256 échantillons (5 ms), sur 43 ms.
const BLOC: usize = 256;
const DECIMATION: usize = 4;
const HISTOIRE: usize = 2048 / DECIMATION;
/// Sous cette part de l'énergie, le grave d'un « s » n'est que du bruit de
/// fond : un ronflement secteur ne doit pas passer pour une voyelle.
const PART_GRAVE_MIN: f32 = 0.03;
/// Une voyelle commence sous la première apériodicité, finit au-dessus de
/// la seconde : l'écart évite de hacher une voix éraillée.
const VOISEE_DEBUT: f32 = 0.25;
const VOISEE_FIN: f32 = 0.4;

/// Le sinus cardinal : huit lobes de chaque côté, 256 points par lobe.
const LOBES: usize = 8;
const FINESSE: usize = 256;

fn noyau() -> &'static [f32] {
    static NOYAU: OnceLock<Vec<f32>> = OnceLock::new();
    NOYAU.get_or_init(|| {
        let n = LOBES * FINESSE;
        (0..=n + 1)
            .map(|i| {
                if i == 0 {
                    return 1.0;
                }
                if i >= n {
                    return 0.0;
                }
                let x = i as f64 / FINESSE as f64;
                let p = std::f64::consts::PI * x;
                let fenetre = (std::f64::consts::PI * x / (2.0 * LOBES as f64)).cos();
                (p.sin() / p * fenetre * fenetre) as f32
            })
            .collect()
    })
}

/// Une couche : la voix à un rapport de hauteur donné.
#[derive(Clone, Debug)]
struct Couche {
    rapport: f64,
    niveau: f32,
    sortie: Vec<f32>,
    /// L'instant de sortie du prochain grain, et du précédent.
    prochain: f64,
    precedent: f64,
}

/// Un battement repéré dans l'entrée, et la période qui y mène.
#[derive(Clone, Copy, Debug)]
struct Battement {
    ou: f64,
    periode: f64,
}

/// Le changeur de hauteur et de bouche.
#[derive(Clone, Debug)]
pub struct Hauteur {
    entree: Vec<f32>,
    /// L'instant du prochain échantillon à entrer.
    temps: u64,
    formants: f64,
    couches: Vec<Couche>,
    /// Les derniers battements, du plus ancien au plus récent : les couches
    /// n'avancent pas au même pas.
    battements: [Battement; 16],
    nb_battements: usize,
    /// La période de la voyelle en cours (`None` : une consonne, un silence).
    periode: Option<f64>,
    /// La dernière mesure sautait d'une octave : à confirmer.
    saut_douteux: bool,
    passe_bas: Egaliseur,
    bloc: Vec<f32>,
    histoire: Vec<f32>,
    /// L'énergie des derniers blocs, toutes fréquences puis grave seul.
    energies: [(f32, f32); HISTOIRE * DECIMATION / BLOC],
    blocs: usize,
}

impl Hauteur {
    /// `couches` : les rapports de hauteur à jouer ensemble, et leur niveau.
    pub fn new(formants: f32, couches: &[(f32, f32)]) -> Self {
        noyau();
        let mut h = Self {
            entree: vec![0.0; TAILLE],
            temps: 0,
            formants: 1.0,
            couches: Vec::new(),
            battements: [Battement { ou: 0.0, periode: PAS_CONSONNE }; 16],
            nb_battements: 0,
            periode: None,
            saut_douteux: false,
            passe_bas: Egaliseur::new(&[Bande::new(Forme::PasseBas, 1_000.0, 0.0, Q_NEUTRE).raide()]),
            bloc: Vec::with_capacity(BLOC),
            histoire: vec![0.0; HISTOIRE],
            energies: [(0.0, 0.0); HISTOIRE * DECIMATION / BLOC],
            blocs: 0,
        };
        h.regler(formants, couches);
        h
    }

    /// Change les réglages sans couper la voix : les grains déjà posés
    /// finissent leur fondu, les suivants prennent la suite.
    pub fn regler(&mut self, formants: f32, couches: &[(f32, f32)]) {
        self.formants = (formants as f64).clamp(0.5, 2.0);
        self.couches.truncate(couches.len());
        for (i, &(rapport, niveau)) in couches.iter().enumerate() {
            let rapport = (rapport as f64).clamp(0.2, 2.0);
            match self.couches.get_mut(i) {
                Some(c) => (c.rapport, c.niveau) = (rapport, niveau),
                None => self.couches.push(Couche {
                    rapport,
                    niveau,
                    sortie: vec![0.0; TAILLE],
                    prochain: self.temps as f64,
                    precedent: self.temps as f64 - PAS_CONSONNE,
                }),
            }
        }
    }

    /// L'avance à laquelle un grain se prépare : sa moitié la plus longue.
    fn avance(&self) -> f64 {
        (PERIODE_MAX / self.formants).max(PERIODE_MAX)
    }

    /// Le retard de la voix, en échantillons.
    pub fn retard(&self) -> usize {
        (self.avance() + PERIODE_MAX + 2.0 * (LOBES * 2 + 2) as f64).ceil() as usize
    }

    #[inline]
    fn a(&self, i: i64) -> f32 {
        self.entree[i.rem_euclid(TAILLE as i64) as usize]
    }

    /// L'entrée à un instant quelconque ; `vitesse` est celle de la lecture,
    /// au-delà de 1 la coupure descend d'autant.
    fn lire(&self, instant: f64, vitesse: f64) -> f32 {
        let coupure = (1.0 / vitesse).min(1.0);
        let base = instant.floor();
        let frac = instant - base;
        let base = base as i64;
        if coupure == 1.0 && frac < 1e-6 {
            return self.a(base);
        }
        let demi = (LOBES as f64 / coupure).ceil() as i64;
        let n = noyau();
        let echelle = coupure * FINESSE as f64;
        let mut y = 0.0f32;
        for k in (1 - demi)..=demi {
            let p = ((k as f64 - frac).abs() * echelle) as f32;
            let i = p as usize;
            if i >= LOBES * FINESSE {
                continue;
            }
            y += self.a(base + k) * (n[i] + (n[i + 1] - n[i]) * (p - i as f32));
        }
        y * coupure as f32
    }

    /// Les seize poids d'une lecture à vitesse normale, décalée de `frac`.
    fn poids(frac: f64) -> [f32; 2 * LOBES] {
        let n = noyau();
        std::array::from_fn(|k| {
            let p = (((k as f64 + 1.0 - LOBES as f64) - frac).abs() * FINESSE as f64) as f32;
            let i = p as usize;
            if i >= LOBES * FINESSE { 0.0 } else { n[i] + (n[i + 1] - n[i]) * (p - i as f32) }
        })
    }

    /// Un échantillon entre, un échantillon sort — celui d'il y a
    /// [`Hauteur::retard`].
    pub fn traiter(&mut self, x: f32) -> f32 {
        let i = (self.temps % TAILLE as u64) as usize;
        self.entree[i] = x;
        self.bloc.push(x);
        if self.bloc.len() == BLOC {
            self.suivre();
        }
        let limite = self.temps as f64 + self.avance();
        for c in 0..self.couches.len() {
            while self.couches[c].prochain <= limite {
                self.grain(c);
            }
        }
        let mut y = 0.0;
        for c in &mut self.couches {
            y += c.niveau * std::mem::take(&mut c.sortie[i]);
        }
        self.temps += 1;
        y
    }

    /// Voyelle ou consonne, et la période de la voyelle.
    fn suivre(&mut self) {
        let totale: f32 = self.bloc.iter().map(|v| v * v).sum();
        self.passe_bas.traiter_trame(&mut self.bloc);
        let grave: f32 = self.bloc.iter().map(|v| v * v).sum();
        let case = self.blocs % self.energies.len();
        self.energies[case] = (totale, grave);
        self.blocs += 1;
        let n = BLOC / DECIMATION;
        self.histoire.rotate_left(n);
        let debut = HISTOIRE - n;
        for (k, h) in self.histoire[debut..].iter_mut().enumerate() {
            *h = self.bloc[k * DECIMATION];
        }
        self.bloc.clear();
        let (totale, grave) = self.energies.iter().fold((0.0, 0.0), |(t, g), e| (t + e.0, g + e.1));
        let assez = grave / (HISTOIRE * DECIMATION) as f32 > 1e-7 && grave > PART_GRAVE_MIN * totale;
        let mesure = if assez { yin(&self.histoire, (SAMPLE_RATE as usize / DECIMATION) as f32, 75.0, 600.0) } else { None };
        let seuil = if self.periode.is_some() { VOISEE_FIN } else { VOISEE_DEBUT };
        let nouvelle = mesure
            .filter(|(_, aperiodicite)| *aperiodicite < seuil)
            .map(|(hz, _)| (SAMPLE_RATE as f64 / hz as f64).min(PERIODE_MAX));
        // Une voix ne saute pas d'une octave en 5 ms : la mesure, si. Elle
        // doit se répéter pour être crue.
        let saute = matches!((self.periode, nouvelle), (Some(a), Some(n)) if !(0.6..1.7).contains(&(n / a)));
        self.saut_douteux = saute && !self.saut_douteux;
        if !self.saut_douteux {
            self.periode = nouvelle;
        }
        if self.periode.is_none() {
            self.nb_battements = 0;
        }
    }

    fn noter(&mut self, b: Battement) {
        if self.nb_battements == self.battements.len() {
            self.battements.rotate_left(1);
            self.nb_battements -= 1;
        }
        self.battements[self.nb_battements] = b;
        self.nb_battements += 1;
    }

    /// Le battement le plus récent qui ne dépasse pas `cible`, en
    /// prolongeant la piste jusque-là.
    fn battement(&mut self, cible: f64, periode: f64) -> Battement {
        let trop_loin = match self.nb_battements {
            0 => true,
            n => cible - self.battements[n - 1].ou > 4.0 * PERIODE_MAX,
        };
        if trop_loin {
            self.nb_battements = 0;
            self.noter(Battement { ou: self.crete(cible, periode), periode });
        }
        loop {
            let dernier = self.battements[self.nb_battements - 1];
            if dernier.ou + 0.8 * periode > cible {
                break;
            }
            let suivant = match self.repetition(dernier.ou, periode) {
                Some(ou) => Battement { ou, periode: ou - dernier.ou },
                // La forme d'onde a changé d'un coup : on repart d'une crête.
                None => Battement { ou: self.crete(dernier.ou + 1.5 * periode, periode), periode },
            };
            if suivant.ou > cible {
                break;
            }
            self.noter(suivant);
        }
        let n = self.nb_battements;
        self.battements[..n].iter().rev().find(|b| b.ou <= cible).copied().unwrap_or(self.battements[0])
    }

    /// La crête de la dernière période avant `fin` : le cœur du battement.
    fn crete(&self, fin: f64, periode: f64) -> f64 {
        let fin = fin.floor() as i64;
        let debut = fin - periode as i64;
        (debut..=fin).max_by(|&i, &j| self.a(i).abs().total_cmp(&self.a(j).abs())).unwrap_or(fin) as f64
    }

    /// Où la forme d'onde autour de `ou` se répète, à une période près
    /// (±20 %). `None` : elle ne se répète pas.
    fn repetition(&self, ou: f64, periode: f64) -> Option<f64> {
        let origine = ou.round() as i64;
        let demi = (periode / 2.0) as i64;
        // Sur les longues périodes, un échantillon sur deux ou quatre suffit.
        let saut = (periode / 160.0).max(1.0) as usize;
        let ressemblance = |d: i64| {
            let (mut p, mut ea, mut eb) = (0f32, 1e-12f32, 1e-12f32);
            for k in (-demi..=demi).step_by(saut) {
                let (a, b) = (self.a(origine + k), self.a(origine + d + k));
                p += a * b;
                ea += a * a;
                eb += b * b;
            }
            p / (ea * eb).sqrt()
        };
        let (bas, haut) = ((0.8 * periode) as i64, (1.2 * periode).ceil() as i64);
        let (d, r) = (bas..=haut).map(|d| (d, ressemblance(d))).max_by(|x, y| x.1.total_cmp(&y.1))?;
        if r < 0.4 {
            return None;
        }
        // Entre deux échantillons : à 400 Hz, un échantillon de travers fait
        // déjà trembler la note.
        let (a, c) = (ressemblance(d - 1), ressemblance(d + 1));
        let courbure = a + c - 2.0 * r;
        let fin = if courbure < -1e-9 { (0.5 * (a - c) / courbure).clamp(-0.5, 0.5) } else { 0.0 };
        Some(ou + d as f64 + fin as f64)
    }

    /// Pose le prochain grain de la couche `c`.
    fn grain(&mut self, c: usize) {
        let retard = self.retard() as f64;
        let (instant, precedent, rapport) = {
            let c = &self.couches[c];
            (c.prochain, c.precedent, c.rapport)
        };
        let cible = instant - retard;
        let (centre, gauche, droite, pas, vitesse, gain) = match self.periode {
            Some(periode) => {
                let b = self.battement(cible, periode);
                let demi = b.periode / self.formants;
                // Des grains plus serrés s'ajoutent, plus espacés laissent
                // des creux : le niveau, lui, ne doit pas bouger.
                let gain = (self.formants / rapport).sqrt();
                (b.ou, demi, demi, b.periode / rapport, self.formants, gain)
            }
            // La consonne : au même endroit, à la même vitesse. Le fondu de
            // gauche rejoint le grain d'avant, où qu'il soit.
            None => (cible, (instant - precedent).clamp(1.0, PERIODE_MAX), PAS_CONSONNE, PAS_CONSONNE, 1.0, 1.0),
        };
        let debut = ((instant - gauche).ceil() as i64).max(self.temps as i64);
        let fin = (instant + droite).floor() as i64;
        // À vitesse normale, tout le grain se lit au même décalage : les poids
        // ne se calculent qu'une fois.
        let depart = centre - instant;
        let frac = depart - depart.floor();
        let poids = (vitesse == 1.0 && frac >= 1e-6).then(|| Self::poids(frac));
        for t in debut..=fin {
            let ecart = t as f64 - instant;
            let cote = if ecart < 0.0 { gauche } else { droite };
            let fenetre = 0.5 + 0.5 * (std::f64::consts::PI * ecart / cote).cos();
            let lu = match &poids {
                Some(p) => {
                    let base = t + depart.floor() as i64 + 1 - LOBES as i64;
                    p.iter().enumerate().map(|(k, w)| w * self.a(base + k as i64)).sum()
                }
                None if vitesse == 1.0 => self.a(t + depart.round() as i64),
                None => self.lire(centre + ecart * vitesse, vitesse),
            };
            let y = lu * (fenetre * gain) as f32;
            self.couches[c].sortie[t.rem_euclid(TAILLE as i64) as usize] += y;
        }
        let couche = &mut self.couches[c];
        couche.precedent = instant;
        couche.prochain = instant + pas;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passer(h: &mut Hauteur, x: &[f32]) -> Vec<f32> {
        x.iter().map(|&s| h.traiter(s)).collect()
    }

    fn bruit(n: usize) -> Vec<f32> {
        let mut a = 0x1234_5678u32;
        let mut avant = 0.0;
        (0..n)
            .map(|_| {
                a ^= a << 13;
                a ^= a >> 17;
                a ^= a << 5;
                // Dérivé : l'énergie dans les aigus, comme un « s ».
                let b = (a as f32 / u32::MAX as f32 - 0.5) * 0.2;
                let y = b - avant;
                avant = b;
                y
            })
            .collect()
    }

    /// Une voix : des impulsions douces à `f0`, qui glisse de `glisse` Hz
    /// par seconde.
    fn voix(f0: f32, glisse: f32, n: usize) -> Vec<f32> {
        let mut phase = 0f32;
        (0..n)
            .map(|i| {
                let t = i as f32 / SAMPLE_RATE as f32;
                phase += (f0 + glisse * t) / SAMPLE_RATE as f32;
                (1..20).map(|h| 0.1 / h as f32 * (2.0 * std::f32::consts::PI * phase * h as f32 + h as f32).sin()).sum()
            })
            .collect()
    }

    /// Une consonne ressort telle qu'elle est entrée, quelle que soit la
    /// hauteur demandée.
    #[test]
    fn une_consonne_ressort_intacte() {
        for (rapport, formants) in [(1.5, 1.0), (0.6, 1.0), (1.5, 1.3), (0.6, 0.78)] {
            let mut h = Hauteur::new(formants, &[(rapport, 1.0)]);
            let x = bruit(24_000);
            let y = passer(&mut h, &x);
            let d = h.retard();
            let (mut ecart, mut energie) = (0f32, 0f32);
            for i in 9_600..24_000 {
                ecart += (y[i] - x[i - d]).powi(2);
                energie += x[i - d].powi(2);
            }
            assert!(ecart < 1e-4 * energie, "rapport {rapport} : écart {:.1} dB", 10.0 * (ecart / energie).log10());
        }
    }

    /// La note demandée, juste et sans tremblement, même sur une voix qui
    /// glisse.
    #[test]
    fn la_note_est_juste() {
        for (f0, glisse) in [(95.0, 0.0), (130.0, 40.0), (233.0, 0.0), (310.0, -50.0)] {
            for rapport in [0.6f32, 0.8, 1.35, 1.7] {
                let mut h = Hauteur::new(1.0, &[(rapport, 1.0)]);
                let x = voix(f0, glisse, 48_000);
                let y = passer(&mut h, &x);
                for debut in [24_000usize, 32_000, 40_000] {
                    let bloc: Vec<f32> = y[debut..debut + 3_600].iter().step_by(4).copied().collect();
                    let t = (debut + 1_800 - h.retard()) as f32 / SAMPLE_RATE as f32;
                    let voulu = (f0 + glisse * t) * rapport;
                    // Autour de la note voulue : une voix parfaitement
                    // régulière se répète aussi bien une octave dessous.
                    let (hz, aperiodicite) = yin(&bloc, 12_000.0, voulu * 0.6, voulu * 1.6).unwrap();
                    assert!((hz / voulu - 1.0).abs() < 0.03, "{f0} Hz × {rapport} : {hz:.1} au lieu de {voulu:.1}");
                    assert!(aperiodicite < 0.12, "{f0} Hz × {rapport} : apériodicité {aperiodicite:.2}");
                }
            }
        }
    }

    /// Changer les réglages en parlant ne fait ni saut ni silence.
    #[test]
    fn regler_ne_coupe_pas_la_voix() {
        let x = voix(140.0, 0.0, 96_000);
        let mut h = Hauteur::new(1.0, &[(1.2, 1.0)]);
        let mut y = Vec::new();
        for (i, bloc) in x.chunks(960).enumerate() {
            let f = 0.6 + 0.01 * i as f32;
            h.regler(f, &[(0.7 + 0.008 * i as f32, 1.0), (0.5, 0.3)]);
            y.extend(passer(&mut h, bloc));
        }
        assert!(y.iter().all(|s| s.is_finite() && s.abs() < 1.5));
        for bloc in y[9_600..].chunks(1_920) {
            assert!(bloc.iter().any(|s| s.abs() > 0.02), "un trou dans la voix");
        }
    }
}
