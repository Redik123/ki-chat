//! Les trois réseaux, bout à bout : ce qui se dit (les phonèmes), à quelle
//! hauteur, et la voix visée qui le redit.

use std::collections::VecDeque;
use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use crate::calcul::{exp, gelu, normaliser, scalaire, silu, softmax};
use crate::couches::{Cles, EtatPile, Genre, Lineaire, Pile};
use crate::poids::Poids;

/// Une trame : 10 ms, à 16 kHz en entrée et 24 kHz en sortie.
pub const PAS_ENTREE: usize = 160;
pub const PAS_SORTIE: usize = 240;
/// Ce que les phonèmes regardent au-delà de leur trame : 2,5 ms.
const AVANCE: usize = 40;
/// Les phonèmes lisent 240 échantillons ; la hauteur, 560 : jusqu'où remonte
/// l'entrée gardée, la hauteur ayant une trame de retard.
const FENETRE_PHONEME: usize = 240;
const FENETRE_HAUTEUR: usize = 560;

const PHONEMES: usize = 128;
const CASES_HAUTEUR: usize = 448;
const PAR_OCTAVE: usize = 96;
const CACHE: usize = 256;
const RI: usize = 512;
const RETARDS: usize = 256;
const CORRELEES: usize = 304;
const RAIES: usize = 64;
/// La voix visée : 384 vecteurs de 128.
const VECTEURS: usize = 384;
const LARGEUR: usize = 128;
/// La pile d'entrée du vocodeur regarde deux trames plus loin.
const AVANCE_VOCODEUR: usize = 2;
/// Le filtre final est centré : 5 ms.
const RECUL_FILTRE: usize = 120;
const TFD_FILTRE: usize = 768;

/// Une des petites convolutions d'entrée, calculée d'un bloc.
struct ConvPas {
    m: Vec<f32>,
    entree: usize,
    sortie: usize,
    large: usize,
    pas: usize,
}

impl ConvPas {
    fn lire(p: &Poids, i: usize, entree: usize, sortie: usize, large: usize, pas: usize) -> Result<Self, String> {
        let m = p.prendre(&format!("phone.feature_extractor.conv{i}.weight"), &[sortie, entree, large])?;
        // Le retard d'abord, puis les canaux : la même disposition que les
        // trames, pour un seul produit scalaire par sortie.
        let mut t = vec![0.0; m.len()];
        for s in 0..sortie {
            for e in 0..entree {
                for k in 0..large {
                    t[(s * large + k) * entree + e] = m[(s * entree + e) * large + k];
                }
            }
        }
        Ok(Self { m: t, entree, sortie, large, pas })
    }

    fn appliquer(&self, x: &[f32], y: &mut Vec<f32>) {
        y.clear();
        let taille = self.large * self.entree;
        let mut debut = 0;
        while debut + taille <= x.len() {
            let morceau = &x[debut..debut + taille];
            y.extend((0..self.sortie).map(|s| scalaire(&self.m[s * taille..(s + 1) * taille], morceau)));
            debut += self.pas * self.entree;
        }
        gelu(y);
    }
}

/// Le modèle, partagé entre toutes les voix en cours.
pub struct Modele {
    convs: Vec<ConvPas>,
    phonemes: Pile,
    tete: Lineaire,
    raies: [Lineaire; 2],
    correlation: [Lineaire; 2],
    hauteur: Pile,
    hauteur_tete: Lineaire,
    plonge_phoneme: Lineaire,
    plonge_hauteur: Vec<f32>,
    plonge_traits: Lineaire,
    plonge_formants: Vec<f32>,
    avant: Pile,
    ri: Pile,
    ri_sortie: Lineaire,
    ri_fenetre: Vec<f32>,
    souffle: Pile,
    souffle_sortie: Lineaire,
    filtre: Pile,
    filtre_sortie: Lineaire,
}

/// Une voix à prendre.
pub struct Voix {
    signature: Vec<f32>,
    cles: Cles,
    /// Sa hauteur ordinaire, en Hz.
    pub hz: f32,
}

impl Modele {
    pub fn lire(p: &Poids) -> Result<Self, String> {
        let tailles = [(1, 16, 10, 5), (16, 32, 3, 2), (32, 64, 3, 2), (64, 128, 3, 2), (128, 128, 3, 2), (128, 128, 2, 2)];
        let convs = tailles
            .iter()
            .enumerate()
            .map(|(i, &(e, s, l, pas))| ConvPas::lire(p, i, e, s, l, pas))
            .collect::<Result<_, _>>()?;
        let conv = |n: &str, e, s, b| Lineaire::lire_conv(p, n, e, s, b);
        let nue = |n: &str, blocs| Pile::lire(p, n, CACHE, CACHE, 2, blocs, 3, 33, Genre::Nue);
        Ok(Self {
            convs,
            phonemes: Pile::lire(p, "phone.backbone", PHONEMES, PHONEMES, 3, 20, 9, 17, Genre::Soi)?,
            tete: conv("phone.head", PHONEMES, PHONEMES, true)?,
            raies: [conv("pitch.instfreq_embed_0", 192, 192, true)?, conv("pitch.instfreq_embed_1", 192, 192, true)?],
            correlation: [conv("pitch.corr_embed_0", 256, 192, true)?, conv("pitch.corr_embed_1", 192, 192, true)?],
            hauteur: Pile::lire(p, "pitch.backbone", 192, 192, 2, 9, 3, 33, Genre::Sans)?,
            hauteur_tete: conv("pitch.head", 192, CASES_HAUTEUR, true)?,
            plonge_phoneme: conv("embed_phone", PHONEMES, CACHE, true)?,
            plonge_hauteur: p.prendre("embed_quantized_pitch.weight", &[CASES_HAUTEUR, CACHE])?.to_vec(),
            plonge_traits: conv("embed_pitch_features", 4, CACHE, true)?,
            plonge_formants: p.prendre("embed_formant_shift.weight", &[9, CACHE])?.to_vec(),
            avant: Pile::lire(p, "voc.prenet", CACHE, CACHE, 2, 4, 7, 33, Genre::Voix(LARGEUR))?,
            ri: nue("voc.ir_generator", 2)?,
            ri_sortie: conv("voc.ir_generator_post", CACHE, RI, true)?,
            ri_fenetre: p.prendre("voc.ir_window", &[RI])?.to_vec(),
            souffle: nue("voc.aperiodicity_generator", 1)?,
            souffle_sortie: conv("voc.aperiodicity_generator_post", CACHE, PAS_SORTIE, false)?,
            filtre: nue("voc.post_filter_generator", 1)?,
            filtre_sortie: conv("voc.post_filter_generator_post", CACHE, RI, false)?,
        })
    }

    /// La voix rangée sous `nom` dans un fichier.
    pub fn voix(&self, p: &Poids, nom: &str) -> Result<Voix, String> {
        Ok(Voix {
            signature: p.prendre(&format!("{nom}.e"), &[CACHE])?.to_vec(),
            cles: self.avant.projeter(p.prendre(&format!("{nom}.kv"), &[VECTEURS, LARGEUR])?),
            hz: p.prendre(&format!("{nom}.hz"), &[1])?[0].clamp(60.0, 500.0),
        })
    }
}

/// Ce que le vocodeur prépare pour une trame.
#[derive(Clone, Default)]
struct Recette {
    ri: Vec<f32>,
    souffle: Vec<f32>,
    filtre: Vec<f32>,
}

/// Une voix en cours de changement.
pub struct Flux {
    modele: Arc<Modele>,
    voix: Arc<Voix>,
    /// La hauteur ajoutée, en demi-tons, et les formants (-2 à +2).
    pub demi_tons: f32,
    pub formants: f32,
    entree: Vec<f32>,
    conv: (Vec<f32>, Vec<f32>),
    phonemes: EtatPile,
    hauteur: EtatPile,
    avant: EtatPile,
    ri: EtatPile,
    souffle: EtatPile,
    filtre: EtatPile,
    tfd_hauteur: Arc<dyn RealToComplex<f32>>,
    spectre_passe: Vec<Complex32>,
    hz: VecDeque<f32>,
    synthese: Synthese,
    trames: usize,
    /// La hauteur lue dans la dernière trame, si elle était chantée.
    voisee: Option<f32>,
}

/// Le son, à partir des recettes : des impulsions à la hauteur voulue, un
/// souffle, et un filtre par-dessus.
struct Synthese {
    phase: f64,
    alea: u32,
    impulsions: Vec<f32>,
    bruit: Vec<f32>,
    /// La seconde moitié du souffle de la trame d'avant.
    reste: Vec<f32>,
    sortie: Vec<f32>,
    ri: Arc<dyn ComplexToReal<f32>>,
    bruit_avant: Arc<dyn RealToComplex<f32>>,
    bruit_arriere: Arc<dyn ComplexToReal<f32>>,
    filtre_avant: Arc<dyn RealToComplex<f32>>,
    filtre_arriere: Arc<dyn ComplexToReal<f32>>,
    fenetre: Vec<f32>,
    grain: Vec<f32>,
    long: (Vec<f32>, Vec<f32>),
    spectres: [Vec<Complex32>; 4],
}

impl Synthese {
    fn new() -> Self {
        let mut plan = RealFftPlanner::<f32>::new();
        let zero = Complex32::new(0.0, 0.0);
        let bruit = 2 * PAS_SORTIE;
        Self {
            phase: 0.0,
            alea: 0x2545_F491,
            impulsions: vec![0.0; PAS_SORTIE + RI],
            bruit: vec![0.0; bruit],
            reste: vec![0.0; PAS_SORTIE],
            sortie: vec![0.0; TFD_FILTRE],
            ri: plan.plan_fft_inverse(RI),
            bruit_avant: plan.plan_fft_forward(bruit),
            bruit_arriere: plan.plan_fft_inverse(bruit),
            filtre_avant: plan.plan_fft_forward(TFD_FILTRE),
            filtre_arriere: plan.plan_fft_inverse(TFD_FILTRE),
            fenetre: (0..bruit)
                .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / bruit as f32).cos())
                .collect(),
            grain: vec![0.0; bruit.max(RI)],
            long: (vec![0.0; TFD_FILTRE], vec![0.0; TFD_FILTRE]),
            spectres: [
                vec![zero; RI / 2 + 1],
                vec![zero; bruit / 2 + 1],
                vec![zero; TFD_FILTRE / 2 + 1],
                vec![zero; TFD_FILTRE / 2 + 1],
            ],
        }
    }

    /// Une trame de son : 240 échantillons, 5 ms en retard sur la recette.
    fn trame(&mut self, r: &Recette, fenetre: &[f32], hz: f32, son: &mut Vec<f32>) {
        let [grain_s, bruit_s, x_s, f_s] = &mut self.spectres;
        // Les impulsions : à chaque tour de phase, la réponse de la bouche.
        let pas = (hz / 24_000.0) as f64;
        for i in 0..PAS_SORTIE {
            let suivante = self.phase + pas;
            if suivante < 1.0 {
                self.phase = suivante;
                continue;
            }
            // L'impulsion tombe entre deux échantillons : le retard passe
            // dans les phases.
            let retard = ((1.0 - self.phase) / pas) as f32;
            self.phase = suivante - 1.0;
            let demi = RI / 2;
            for (k, s) in grain_s.iter_mut().enumerate() {
                let propre = if k == 0 || k == demi { 0.0 } else { r.ri[demi + k] };
                let tour = if k % 2 == 1 { std::f32::consts::PI } else { 0.0 };
                let phase = propre + tour - std::f32::consts::TAU * k as f32 * retard / RI as f32;
                *s = Complex32::from_polar(exp(r.ri[k]) / RI as f32, phase);
            }
            grain_s[0].im = 0.0;
            grain_s[demi] = Complex32::new(grain_s[demi].re, 0.0);
            // Les tailles sont fixes : la transformée ne peut pas échouer.
            let _ = self.ri.process(grain_s, &mut self.grain[..RI]);
            for ((y, x), f) in self.impulsions[i..].iter_mut().zip(&self.grain[..RI]).zip(fenetre) {
                *y += x * f;
            }
        }
        // Le souffle : du bruit blanc, sculpté.
        self.bruit.copy_within(PAS_SORTIE.., 0);
        for b in &mut self.bruit[PAS_SORTIE..] {
            self.alea ^= self.alea << 13;
            self.alea ^= self.alea >> 17;
            self.alea ^= self.alea << 5;
            *b = self.alea as f32 / u32::MAX as f32 - 0.5;
        }
        let bruit = 2 * PAS_SORTIE;
        self.grain[..bruit].copy_from_slice(&self.bruit);
        let _ = self.bruit_avant.process(&mut self.grain[..bruit], bruit_s);
        bruit_s[0] = Complex32::new(0.0, 0.0);
        for (s, a) in bruit_s[1..].iter_mut().zip(&r.souffle) {
            *s *= a / bruit as f32;
        }
        bruit_s[PAS_SORTIE].im = 0.0;
        let _ = self.bruit_arriere.process(bruit_s, &mut self.grain[..bruit]);
        self.grain[..bruit].iter_mut().zip(&self.fenetre).for_each(|(g, f)| *g *= f);

        // Le tout, à travers le filtre.
        let (x, f) = &mut self.long;
        x.fill(0.0);
        for i in 0..PAS_SORTIE {
            x[i] = self.impulsions[i] + self.reste[i] + self.grain[i];
        }
        self.reste.copy_from_slice(&self.grain[PAS_SORTIE..bruit]);
        self.impulsions.copy_within(PAS_SORTIE.., 0);
        self.impulsions[RI..].fill(0.0);
        f.fill(0.0);
        f[..RI].copy_from_slice(&r.filtre);
        f[0] += 1.0;
        let _ = self.filtre_avant.process(x, x_s);
        let _ = self.filtre_avant.process(f, f_s);
        for (x, f) in x_s.iter_mut().zip(f_s.iter()) {
            *x *= f / TFD_FILTRE as f32;
        }
        x_s[0].im = 0.0;
        x_s[TFD_FILTRE / 2].im = 0.0;
        let _ = self.filtre_arriere.process(x_s, x);
        self.sortie.iter_mut().zip(x.iter()).for_each(|(s, x)| *s += x);
        son.extend_from_slice(&self.sortie[..PAS_SORTIE]);
        self.sortie.copy_within(PAS_SORTIE.., 0);
        self.sortie[TFD_FILTRE - PAS_SORTIE..].fill(0.0);
    }
}

impl Flux {
    pub fn new(modele: Arc<Modele>, voix: Arc<Voix>) -> Self {
        let zero = Complex32::new(0.0, 0.0);
        Self {
            demi_tons: 0.0,
            formants: 0.0,
            entree: vec![0.0; FENETRE_HAUTEUR + PAS_ENTREE + 2 * AVANCE],
            conv: Default::default(),
            phonemes: modele.phonemes.etat(),
            hauteur: modele.hauteur.etat(),
            avant: modele.avant.etat(),
            ri: modele.ri.etat(),
            souffle: modele.souffle.etat(),
            filtre: modele.filtre.etat(),
            tfd_hauteur: RealFftPlanner::new().plan_fft_forward(FENETRE_HAUTEUR),
            spectre_passe: vec![zero; RAIES],
            hz: VecDeque::from(vec![110.0; AVANCE_VOCODEUR]),
            synthese: Synthese::new(),
            trames: 0,
            voisee: None,
            voix,
            modele,
        }
    }

    /// Le retard du modèle lui-même, en secondes : la trame qu'on attend,
    /// l'avance des phonèmes, celle du vocodeur, et le filtre.
    pub const RETARD: f32 = 0.01
        + AVANCE as f32 / 16_000.0
        + AVANCE_VOCODEUR as f32 * 0.01
        + RECUL_FILTRE as f32 / 24_000.0;

    /// La hauteur de celui qui parle, en Hz, dans la dernière trame ; rien
    /// sur une consonne sourde ou un silence.
    pub fn voisee(&self) -> Option<f32> {
        self.voisee
    }

    /// Change de voix sans rien couper : seul le vocodeur la connaît.
    pub fn viser(&mut self, voix: Arc<Voix>) {
        self.voix = voix;
    }

    /// Ce qui se dit dans la trame qui vient d'arriver.
    fn phoneme(&mut self, sortie: &mut [f32]) {
        let (a, b) = &mut self.conv;
        a.clear();
        a.extend_from_slice(&self.entree[self.entree.len() - FENETRE_PHONEME..]);
        for c in &self.modele.convs {
            c.appliquer(a, b);
            std::mem::swap(a, b);
        }
        normaliser(a);
        let mut x = [0f32; PHONEMES];
        self.modele.phonemes.trame(&mut self.phonemes, a, None, &mut x);
        gelu(&mut x);
        self.modele.tete.appliquer(&x, sortie);
    }

    /// Les scores de hauteur, une trame après l'entrée lue ; et l'énergie de
    /// celle-ci.
    fn scores(&mut self, sortie: &mut [f32]) -> f32 {
        // La trame d'avant celle des phonèmes, plus 200 échantillons de
        // chaque côté.
        let fin = self.entree.len();
        let y = &self.entree[fin - FENETRE_HAUTEUR..];
        let mut raies = [0f32; 3 * RAIES];
        let mut x = y.to_vec();
        let mut spectre = self.tfd_hauteur.make_output_vec();
        let _ = self.tfd_hauteur.process(&mut x, &mut spectre);
        for k in 0..RAIES {
            let s = spectre[k];
            raies[k] = (s.norm() + 1e-5).log10();
            if self.trames > 0 {
                let d = s * self.spectre_passe[k].conj();
                let d = d / (d.norm() + 1e-5);
                raies[RAIES + k] = d.re;
                raies[2 * RAIES + k] = d.im;
            }
            self.spectre_passe[k] = s;
        }
        let mut ecarts = [0f32; RETARDS];
        let recente = &y[RETARDS..];
        let ici = scalaire(recente, recente);
        for (l, e) in ecarts.iter_mut().enumerate() {
            let avant = &y[RETARDS - 1 - l..][..CORRELEES];
            let difference = ici + scalaire(avant, avant) - 2.0 * scalaire(recente, avant);
            *e = (difference.max(0.0) * 2.0 / CORRELEES as f32).sqrt();
        }
        let energie: f32 = y
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let w = v * (std::f32::consts::PI * (i as f32 + 0.5) / FENETRE_HAUTEUR as f32).sin();
                w * w
            })
            .sum();
        let m = &self.modele;
        let (mut a, mut b, mut c) = ([0f32; 192], [0f32; 192], [0f32; 192]);
        m.raies[0].appliquer(&raies, &mut c);
        gelu(&mut c);
        m.raies[1].appliquer(&c, &mut a);
        m.correlation[0].appliquer(&ecarts, &mut c);
        gelu(&mut c);
        m.correlation[1].appliquer(&c, &mut b);
        a.iter_mut().zip(&b).for_each(|(a, b)| *a += b);
        gelu(&mut a);
        m.hauteur.trame(&mut self.hauteur, &a, None, &mut b);
        m.hauteur_tete.appliquer(&b, sortie);
        energie.max(1e-3).log10() * 0.5
    }

    /// Une trame de 160 échantillons entre, une trame de 240 sort.
    pub fn trame(&mut self, entree: &[f32], son: &mut Vec<f32>) {
        let n = self.entree.len();
        self.entree.copy_within(PAS_ENTREE.., 0);
        self.entree[n - PAS_ENTREE..].copy_from_slice(entree);
        let mut phoneme = [0f32; PHONEMES];
        self.phoneme(&mut phoneme);
        let mut scores = [0f32; CASES_HAUTEUR];
        let energie = self.scores(&mut scores);
        self.trames += 1;
        let (case, traits) = lire_hauteur(&mut scores, energie);
        self.voisee = (traits[1] < 0.3 && energie > -1.0).then(|| hz_de(case));
        let case = (case as i32 + (self.demi_tons * PAR_OCTAVE as f32 / 12.0).round() as i32)
            .clamp(1, CASES_HAUTEUR as i32 - 1) as usize;
        let force = 1.0 / (scalaire(&phoneme, &phoneme) / PHONEMES as f32 + f32::EPSILON).sqrt();
        phoneme.iter_mut().for_each(|p| *p *= force);

        let m = self.modele.clone();
        let (mut x, mut y) = ([0f32; CACHE], [0f32; CACHE]);
        m.plonge_phoneme.appliquer(&phoneme, &mut x);
        m.plonge_traits.appliquer(&traits, &mut y);
        let formant = (((self.formants + 2.0) * 2.0).round().clamp(0.0, 8.0)) as usize;
        for (i, x) in x.iter_mut().enumerate() {
            *x += y[i]
                + m.plonge_hauteur[case * CACHE + i]
                + m.plonge_formants[formant * CACHE + i]
                + self.voix.signature[i];
        }
        silu(&mut x);
        self.hz.push_back(hz_de(case));
        let hz = self.hz.pop_front().unwrap_or(110.0);
        let recette = self.recette(&x);
        self.synthese.trame(&recette, &m.ri_fenetre, hz, son);
    }

    /// Le vocodeur : la réponse de la bouche, le souffle et le filtre, deux
    /// trames après l'entrée.
    fn recette(&mut self, x: &[f32]) -> Recette {
        let m = &self.modele;
        let (mut avant, mut y) = ([0f32; CACHE], [0f32; CACHE]);
        m.avant.trame(&mut self.avant, x, Some(&self.voix.cles), &mut avant);
        let mut une = |pile: &Pile, etat: &mut EtatPile, fin: &Lineaire| {
            pile.trame(etat, &avant, None, &mut y);
            silu(&mut y);
            let mut s = vec![0.0; fin.sortie];
            fin.appliquer(&y, &mut s);
            s
        };
        Recette {
            ri: une(&m.ri, &mut self.ri, &m.ri_sortie),
            souffle: une(&m.souffle, &mut self.souffle, &m.souffle_sortie),
            filtre: une(&m.filtre, &mut self.filtre, &m.filtre_sortie),
        }
    }
}

/// La hauteur d'une case, en Hz.
fn hz_de(case: usize) -> f32 {
    55.0 * 2f32.powf(case as f32 / PAR_OCTAVE as f32)
}

/// La hauteur la plus probable (par bandes de quatre cases), et ce que le
/// vocodeur veut savoir d'elle : l'énergie, la part de non-voisé, et la
/// tentation de l'octave au-dessous ou au-dessus.
fn lire_hauteur(scores: &mut [f32], energie: f32) -> (usize, [f32; 4]) {
    const BANDE: usize = 4;
    softmax(scores);
    let sourde = scores[0];
    scores[0] = -100.0;
    let bande = |i: usize| scores[i..i + BANDE].iter().sum::<f32>();
    let q = (0..=CASES_HAUTEUR - BANDE).max_by(|&a, &b| bande(a).total_cmp(&bande(b))).unwrap_or(1);
    let force = bande(q) + 1e-6;
    let moitie = if q <= PAR_OCTAVE { 0.0 } else { bande(q - PAR_OCTAVE) / force };
    let double = if q > CASES_HAUTEUR - BANDE - PAR_OCTAVE { 0.0 } else { bande(q + PAR_OCTAVE) / force };
    let case = (q..q + BANDE).max_by(|&a, &b| scores[a].total_cmp(&scores[b])).unwrap_or(q);
    (case, [energie, sourde, moitie, double])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Contre le modèle d'origine, étage par étage — ignorée, il lui faut les
    /// fichiers écrits par `exporter.py` :
    /// `KI_VOIX_REF=<dossier> cargo test --release -p ki-voix-ia -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn comme_l_original() {
        let dossier = std::env::var("KI_VOIX_REF").expect("KI_VOIX_REF");
        let lire = |n: &str| Poids::lire(&std::fs::read(format!("{dossier}/{n}")).unwrap()).unwrap();
        let (poids, voix, reference) = (lire("poids.kiv"), lire("voix.kiv"), lire("ref.kiv"));
        let m = Arc::new(Modele::lire(&poids).unwrap());
        let v = Voix {
            signature: voix.prendre("e", &[CACHE]).unwrap().to_vec(),
            cles: m.avant.projeter(voix.prendre("kv", &[VECTEURS, LARGEUR]).unwrap()),
            hz: 120.0,
        };
        let x: Vec<f32> = hound::WavReader::open(format!("{dossier}/x.wav")).unwrap().samples::<f32>().flatten().collect();
        let trames = x.len() / PAS_ENTREE;
        let colonne = |nom: &str, c: usize, t: usize| -> Vec<f32> {
            let m = reference.prendre(nom, &[c, trames]).unwrap();
            (0..c).map(|i| m[i * trames + t]).collect()
        };
        // L'écart relatif cumulé d'un étage.
        let mut ecarts: std::collections::BTreeMap<(&str, usize), (f64, f64)> = Default::default();
        let mut noter = |nom, t: usize, a: &[f32], b: &[f32]| {
            let e = ecarts.entry((nom, t / 100)).or_default();
            for (a, b) in a.iter().zip(b) {
                e.0 += ((a - b) as f64).powi(2);
                e.1 += (*b as f64).powi(2);
            }
        };
        let mut f = Flux::new(m.clone(), Arc::new(v));
        let n = f.entree.len();
        f.entree[n - AVANCE..].copy_from_slice(&x[..AVANCE]);
        let (mut phoneme, mut scores) = ([0f32; PHONEMES], [0f32; CASES_HAUTEUR]);
        let mut son = Vec::new();
        for t in 0..trames - 3 {
            f.entree.copy_within(PAS_ENTREE.., 0);
            f.entree[n - PAS_ENTREE..].copy_from_slice(&x[t * PAS_ENTREE + AVANCE..][..PAS_ENTREE]);
            f.phoneme(&mut phoneme);
            noter("phonèmes", t, &phoneme, &colonne("phone", PHONEMES, t));
            let energie = f.scores(&mut scores);
            f.trames += 1;
            if t >= 20 {
                noter("énergie", t, &[energie], &colonne("energie", 1, t - 1));
                noter("hauteur", t, &scores, &colonne("pitch", CASES_HAUTEUR, t - 2));
            }
            // Le vocodeur, nourri de l'entrée de référence.
            let recette = f.recette(&colonne("entree", CACHE, t));
            if t >= AVANCE_VOCODEUR {
                noter("impulsions", t, &recette.ri, &colonne("ir", RI, t - 2));
                noter("souffle", t, &recette.souffle, &colonne("aper", PAS_SORTIE, t - 2).iter().map(|v| v * 0.005).collect::<Vec<_>>());
                noter("filtre", t, &recette.filtre, &colonne("filtre", RI, t - 2).iter().map(|v| v * 0.01).collect::<Vec<_>>());
                if son.is_empty() {
                    // L'original compte sa phase à partir du second
                    // échantillon.
                    f.synthese.phase = -(colonne("hz", 1, 0)[0] / 24_000.0) as f64;
                }
                let sans = Recette { souffle: vec![0.0; PAS_SORTIE], ..recette };
                f.synthese.trame(&sans, &m.ri_fenetre, colonne("hz", 1, t - 2)[0], &mut son);
            }
        }
        let attendu = reference.prendre("son", &[trames * PAS_SORTIE]).unwrap();
        // Une impulsion tombe chez nous un échantillon plus tard.
        let recul = RECUL_FILTRE + 1;
        let taille = son.len() - recul;
        for (t, (a, b)) in son[recul..].chunks(240).zip(attendu[..taille].chunks(240)).enumerate() {
            noter("son", t, a, b);
        }
        for ((nom, s), (e, r)) in &ecarts {
            println!("{nom:<12} {s} s : {:.1} dB", 10.0 * (e / r).log10());
        }
        // Les premières secondes diffèrent : l'original n'a rien avant sa
        // première trame, nous si. Ensuite il reste l'arrondi des poids sur
        // huit bits, de -22 à -45 dB selon l'étage ; avec les poids entiers,
        // les réseaux tombaient à -110 dB et le son à -44.
        for ((nom, s), (e, r)) in &ecarts {
            assert!(*s != 3 || e / r < 1e-2, "{nom} s'écarte de l'original");
        }
    }
}
