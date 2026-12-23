//! Le changeur de voix : hauteur, timbre (les formants, séparés de la
//! hauteur), chuchotement, vocodeur, couche une octave dessous, distorsion,
//! robot, talkie, filtre sombre, voile, écho, réverbération — et des
//! personnages tout prêts.
//!
//! Il se branche en fin de chaîne, après le limiteur, sur une **copie** de la
//! voix : la détection de parole continue d'écouter la vraie voix (une voix
//! de robot n'ouvrirait plus le micro en mode « à la voix »), et l'on choisit
//! où part la voix changée — ki-chat, les jeux, ou les deux. Un limiteur à
//! lui borne ce que distorsion et réverbération ajoutent.
//!
//! La hauteur et la bouche (`hauteur`) : la voix est découpée battement par
//! battement, et les battements reposés plus serrés ou plus espacés — une
//! voix plus grave mais humaine, une voix d'homme ou de femme crédible —,
//! relus plus vite ou plus lentement pour rapetisser ou agrandir la bouche.
//! Les consonnes n'ont pas de hauteur : elles passent telles quelles. 28 à
//! 41 ms de retard quand il sert ; aucun quand rien ne change.
//!
//! Le timbre, ensuite (`timbre`) : il souffle le chuchotement et fait parler
//! le vocodeur. 21 ms de plus, seulement quand il sert.

use crate::dynamique::Limiteur;
use crate::egaliseur::{Bande, Egaliseur, Forme, Q_NEUTRE};
use crate::hauteur::Hauteur;
use crate::timbre::{ReglagesTimbre, Timbre};
use crate::SAMPLE_RATE;

/// Où part la voix changée.
pub const VERS_TOUT: u8 = 0;
pub const VERS_JEUX: u8 = 1;
pub const VERS_KICHAT: u8 = 2;

/// Les réglages du changeur.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReglagesChangeur {
    /// Hauteur, en demi-tons (-12 à +12).
    pub hauteur: f32,
    /// Les formants — la taille de la bouche et de la gorge —, en fois leur
    /// place d'origine, quelle que soit la hauteur : 1,0 garde la bouche,
    /// 1,18 la rapetisse (une voix de femme, d'enfant), 0,85 l'agrandit (un
    /// homme massif). Pour l'ancien effet de bande accélérée, ils suivent la
    /// hauteur : 2^(hauteur/12).
    pub formants: f32,
    /// Chuchotement (0 à 1) : un souffle qui dit les mêmes mots, ajouté à
    /// la voix ; il la remplace tout à fait à 1.
    pub chuchotement: f32,
    /// Vocodeur (0 à 1) : une note de synthèse qui parle avec ta bouche.
    pub vocodeur: f32,
    /// La note du vocodeur suit ta voix (au demi-ton près) ; sinon elle
    /// reste sur `vocodeur_hz`.
    pub vocodeur_suit: bool,
    pub vocodeur_hz: f32,
    /// Une couche une octave sous la voix changée (0 à 1).
    pub sous_octave: f32,
    /// Distorsion (0 à 1).
    pub distorsion: f32,
    /// Robot : modulation en anneau (0 à 1), et sa fréquence.
    pub robot: f32,
    pub robot_hz: f32,
    /// Talkie : la bande d'une radio de poche (300 Hz – 3 kHz).
    pub talkie: bool,
    /// Filtre sombre : coupe au-dessus de cette fréquence (20 kHz : rien).
    pub sombre_hz: f32,
    /// Voile : un flanger lent, le chatoiement d'une voix d'outre-tombe (0 à 1).
    pub voile: f32,
    /// Écho : mélange (0 à 1) et délai.
    pub echo: f32,
    pub echo_ms: f32,
    /// Réverbération : mélange (0 à 1) et taille de la pièce (0 à 1).
    pub reverb: f32,
    pub reverb_taille: f32,
}

impl Default for ReglagesChangeur {
    fn default() -> Self {
        Self {
            hauteur: 0.0,
            formants: 1.0,
            chuchotement: 0.0,
            vocodeur: 0.0,
            vocodeur_suit: true,
            vocodeur_hz: 110.0,
            sous_octave: 0.0,
            distorsion: 0.0,
            robot: 0.0,
            robot_hz: 50.0,
            talkie: false,
            sombre_hz: 20_000.0,
            voile: 0.0,
            echo: 0.0,
            echo_ms: 250.0,
            reverb: 0.0,
            reverb_taille: 0.5,
        }
    }
}

/// Une voix IA, chargée et prête à servir (le module « Voix IA »).
#[derive(Clone)]
pub struct VoixIa {
    pub nom: String,
    pub modele: std::sync::Arc<ki_voix_ia::Modele>,
    pub voix: std::sync::Arc<ki_voix_ia::Voix>,
}

impl std::fmt::Debug for VoixIa {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "VoixIa({})", self.nom)
    }
}

impl PartialEq for VoixIa {
    fn eq(&self, autre: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.voix, &autre.voix)
    }
}

impl ReglagesChangeur {
    /// Ce qui reste au changeur quand une voix IA passe devant : elle a déjà
    /// placé la hauteur et la bouche, les effets s'ajoutent.
    pub fn apres_ia(self) -> Self {
        Self { hauteur: 0.0, formants: 1.0, ..self }
    }

    /// Les formants dans l'échelle des voix IA : -2 (massif) à +2 (fin).
    fn formants_ia(&self) -> f32 {
        (12.0 * self.formants.max(0.1).log2()).clamp(-2.0, 2.0)
    }

    /// Ramenés dans leurs plages (une préférence abîmée ne casse rien).
    pub fn bornes(self) -> Self {
        let ok = |v: f32, min: f32, max: f32, d: f32| if v.is_finite() { v.clamp(min, max) } else { d };
        let d = Self::default();
        Self {
            hauteur: ok(self.hauteur, -12.0, 12.0, 0.0),
            formants: ok(self.formants, 0.5, 2.0, 1.0),
            chuchotement: ok(self.chuchotement, 0.0, 1.0, 0.0),
            vocodeur: ok(self.vocodeur, 0.0, 1.0, 0.0),
            vocodeur_suit: self.vocodeur_suit,
            vocodeur_hz: ok(self.vocodeur_hz, 40.0, 500.0, d.vocodeur_hz),
            sous_octave: ok(self.sous_octave, 0.0, 1.0, 0.0),
            distorsion: ok(self.distorsion, 0.0, 1.0, 0.0),
            robot: ok(self.robot, 0.0, 1.0, 0.0),
            robot_hz: ok(self.robot_hz, 10.0, 300.0, d.robot_hz),
            talkie: self.talkie,
            sombre_hz: ok(self.sombre_hz, 800.0, 20_000.0, d.sombre_hz),
            voile: ok(self.voile, 0.0, 1.0, 0.0),
            echo: ok(self.echo, 0.0, 1.0, 0.0),
            echo_ms: ok(self.echo_ms, 40.0, 900.0, d.echo_ms),
            reverb: ok(self.reverb, 0.0, 1.0, 0.0),
            reverb_taille: ok(self.reverb_taille, 0.0, 1.0, d.reverb_taille),
        }
    }

    /// Ce que l'étage de timbre doit faire pour ces réglages.
    pub fn timbre(&self) -> ReglagesTimbre {
        ReglagesTimbre {
            // La bouche est déjà à sa place en sortant de l'étage de hauteur.
            etirement: 1.0,
            chuchotement: self.chuchotement,
            vocodeur: self.vocodeur,
            vocodeur_note: (!self.vocodeur_suit).then_some(self.vocodeur_hz),
        }
    }
}

/// Un personnage : (nom, en quelques mots, réglages).
pub type Personnage = (&'static str, &'static str, fn() -> ReglagesChangeur);

pub const PERSONNAGES: [Personnage; 12] = [
    ("Spectre", "façon Omen : grave, soufflé, d'outre-tombe", || ReglagesChangeur {
        hauteur: -4.0,
        formants: 0.86,
        chuchotement: 0.3,
        sous_octave: 0.25,
        distorsion: 0.08,
        voile: 0.35,
        sombre_hz: 7_000.0,
        reverb: 0.3,
        reverb_taille: 0.8,
        ..Default::default()
    }),
    ("Ingénieure", "façon Killjoy : une voix féminine, claire", || ReglagesChangeur {
        hauteur: 6.0,
        formants: 1.18,
        ..Default::default()
    }),
    ("Machine", "façon KAY/O : un robot qui parle avec ta voix", || ReglagesChangeur {
        vocodeur: 0.9,
        robot: 0.15,
        robot_hz: 90.0,
        distorsion: 0.12,
        sombre_hz: 9_000.0,
        ..Default::default()
    }),
    ("Fantôme", "un chuchotement qui flotte", || ReglagesChangeur {
        chuchotement: 1.0,
        voile: 0.3,
        echo: 0.12,
        echo_ms: 380.0,
        reverb: 0.4,
        reverb_taille: 0.7,
        ..Default::default()
    }),
    ("Démon", "très grave, saturé, qui gronde", || ReglagesChangeur {
        hauteur: -7.0,
        formants: 0.8,
        chuchotement: 0.15,
        sous_octave: 0.45,
        distorsion: 0.4,
        sombre_hz: 5_000.0,
        reverb: 0.2,
        reverb_taille: 0.6,
        ..Default::default()
    }),
    ("Robot", "machine rétro, modulée", || ReglagesChangeur {
        hauteur: -1.0,
        robot: 0.9,
        robot_hz: 55.0,
        distorsion: 0.1,
        ..Default::default()
    }),
    ("Voix grave", "un autre homme, plus grave", || ReglagesChangeur {
        hauteur: -5.0,
        formants: 0.88,
        ..Default::default()
    }),
    ("Enfant", "plus aiguë, plus petite", || ReglagesChangeur {
        hauteur: 8.0,
        formants: 1.3,
        ..Default::default()
    }),
    ("Géant", "grave et ample", || ReglagesChangeur {
        hauteur: -6.0,
        formants: 0.78,
        sous_octave: 0.15,
        reverb: 0.15,
        reverb_taille: 0.7,
        ..Default::default()
    }),
    ("Écureuil", "la bande accélérée", || ReglagesChangeur { hauteur: 8.0, formants: 1.587, ..Default::default() }),
    ("Talkie", "radio de poche", || ReglagesChangeur { talkie: true, distorsion: 0.3, ..Default::default() }),
    ("Grotte", "grande réverbération", || ReglagesChangeur {
        reverb: 0.55,
        reverb_taille: 0.9,
        echo: 0.2,
        echo_ms: 320.0,
        ..Default::default()
    }),
];

// ---------------------------------------------------------------------------
// Effets
// ---------------------------------------------------------------------------

/// Le voile : un flanger lent (retard de 1 à 4 ms, balancé à 0,25 Hz).
#[derive(Clone, Debug)]
struct Voile {
    tampon: Vec<f32>,
    ecriture: usize,
    phase: f32,
}

impl Voile {
    fn new() -> Self {
        Self { tampon: vec![0.0; 512], ecriture: 0, phase: 0.0 }
    }

    #[inline]
    fn traiter(&mut self, x: f32, melange: f32) -> f32 {
        let n = self.tampon.len();
        self.phase = (self.phase + 0.25 / SAMPLE_RATE as f32) % 1.0;
        let lfo = 0.5 + 0.5 * (2.0 * std::f32::consts::PI * self.phase).sin();
        let retard = 48.0 + 144.0 * lfo;
        let pos = (self.ecriture as f32 - retard).rem_euclid(n as f32);
        let i = pos as usize;
        let frac = pos - i as f32;
        let r = self.tampon[i % n] + (self.tampon[(i + 1) % n] - self.tampon[i % n]) * frac;
        self.tampon[self.ecriture] = x + 0.45 * r;
        self.ecriture = (self.ecriture + 1) % n;
        (x + melange * r) / (1.0 + 0.5 * melange)
    }
}

/// L'écho : une ligne à retard réinjectée.
#[derive(Clone, Debug)]
struct Echo {
    tampon: Vec<f32>,
    ecriture: usize,
}

impl Echo {
    fn new() -> Self {
        Self { tampon: vec![0.0; SAMPLE_RATE as usize], ecriture: 0 }
    }

    #[inline]
    fn traiter(&mut self, x: f32, melange: f32, retard: usize) -> f32 {
        let n = self.tampon.len();
        let r = self.tampon[(self.ecriture + n - retard.min(n - 1)) % n];
        self.tampon[self.ecriture] = x + 0.4 * r;
        self.ecriture = (self.ecriture + 1) % n;
        x + melange * r
    }
}

/// Réverbération à la Freeverb, en mono : quatre peignes amortis en
/// parallèle, deux passe-tout en série.
#[derive(Clone, Debug)]
struct Reverb {
    peignes: Vec<(Vec<f32>, usize, f32)>,
    passe_tout: Vec<(Vec<f32>, usize)>,
}

impl Reverb {
    fn new() -> Self {
        let echelle = SAMPLE_RATE as f32 / 44_100.0;
        let taille = |n: f32| (n * echelle) as usize;
        Self {
            peignes: [1557.0, 1617.0, 1491.0, 1422.0].iter().map(|&n| (vec![0.0; taille(n)], 0, 0.0)).collect(),
            passe_tout: [556.0, 441.0].iter().map(|&n| (vec![0.0; taille(n)], 0)).collect(),
        }
    }

    #[inline]
    fn traiter(&mut self, x: f32, melange: f32, taille: f32) -> f32 {
        let retour = 0.7 + 0.28 * taille;
        let amorti = 0.3;
        let mut humide = 0.0;
        for (buf, pos, memoire) in self.peignes.iter_mut() {
            let sortie = buf[*pos];
            *memoire = sortie * (1.0 - amorti) + *memoire * amorti;
            buf[*pos] = x * 0.3 + *memoire * retour;
            *pos = (*pos + 1) % buf.len();
            humide += sortie;
        }
        for (buf, pos) in self.passe_tout.iter_mut() {
            let b = buf[*pos];
            let sortie = -humide + b;
            buf[*pos] = humide + b * 0.5;
            *pos = (*pos + 1) % buf.len();
            humide = sortie;
        }
        x * (1.0 - 0.5 * melange) + humide * melange * 0.5
    }
}

// ---------------------------------------------------------------------------
// Le changeur
// ---------------------------------------------------------------------------

/// Le changeur de voix, réglé.
#[derive(Clone, Debug)]
pub struct Changeur {
    r: ReglagesChangeur,
    hauteur: Option<Hauteur>,
    timbre: Option<Timbre>,
    filtres: Egaliseur,
    phase_robot: f32,
    voile: Voile,
    echo: Echo,
    reverb: Reverb,
    limiteur: Limiteur,
}

impl Changeur {
    pub fn new(r: ReglagesChangeur) -> Self {
        let mut c = Self {
            r: ReglagesChangeur::default(),
            hauteur: None,
            timbre: None,
            filtres: Egaliseur::default(),
            phase_robot: 0.0,
            voile: Voile::new(),
            echo: Echo::new(),
            reverb: Reverb::new(),
            limiteur: Limiteur::new(),
        };
        c.regler(r);
        c
    }

    /// Change les réglages. L'étage de hauteur n'est jamais refait tant
    /// qu'il sert : glisser un réglage ne fait pas sauter la voix.
    pub fn regler(&mut self, r: ReglagesChangeur) {
        let r = r.bornes();
        let rapport = 2f32.powf(r.hauteur / 12.0);
        let veut_sous = r.sous_octave > 0.005;
        let somme = 1.0 + 0.5 * r.sous_octave;
        let deux = [(rapport, 1.0 / somme), (rapport / 2.0, r.sous_octave / somme)];
        let couches: &[(f32, f32)] = if veut_sous { &deux } else { &[(rapport, 1.0)] };
        let sert = r.hauteur.abs() >= 0.01 || (r.formants - 1.0).abs() >= 0.002 || veut_sous;
        match (sert, self.hauteur.as_mut()) {
            (false, _) => self.hauteur = None,
            (true, Some(h)) => h.regler(r.formants, couches),
            (true, None) => self.hauteur = Some(Hauteur::new(r.formants, couches)),
        }
        // L'étage de timbre ne sert que s'il a quelque chose à faire ; glisser
        // un de ses réglages le règle sans le refaire.
        let timbre = r.timbre();
        match (timbre.neutre(), self.timbre.as_mut()) {
            (true, _) => self.timbre = None,
            (false, Some(t)) => t.regler(timbre),
            (false, None) => self.timbre = Some(Timbre::new(timbre)),
        }
        let mut bandes = Vec::new();
        if r.talkie {
            bandes.push(Bande::new(Forme::PasseHaut, 300.0, 0.0, Q_NEUTRE).raide());
            bandes.push(Bande::new(Forme::PasseBas, 3_000.0, 0.0, Q_NEUTRE).raide());
            bandes.push(Bande::new(Forme::Cloche, 1_500.0, 4.0, 1.0));
        }
        if r.sombre_hz < 19_000.0 {
            bandes.push(Bande::new(Forme::PasseBas, r.sombre_hz, 0.0, Q_NEUTRE).raide());
        }
        self.filtres.regler(&bandes);
        self.r = r;
    }

    pub fn reglages(&self) -> ReglagesChangeur {
        self.r
    }

    pub fn traiter_trame(&mut self, trame: &mut [f32]) {
        let r = self.r;
        let pousse = 1.0 + 20.0 * r.distorsion;
        let pas_robot = r.robot_hz / SAMPLE_RATE as f32;
        if let Some(h) = self.hauteur.as_mut() {
            for s in trame.iter_mut() {
                *s = h.traiter(*s);
            }
        }
        // Le timbre, avant la distorsion : ce qu'elle ajoute brouillerait
        // l'enveloppe à mesurer.
        if let Some(t) = self.timbre.as_mut() {
            for s in trame.iter_mut() {
                *s = t.traiter(*s);
            }
        }
        for s in trame.iter_mut() {
            let mut y = *s;
            if r.distorsion > 0.005 {
                y = (1.0 - r.distorsion) * y + r.distorsion * (pousse * y).tanh() * 0.4;
            }
            if r.robot > 0.005 {
                self.phase_robot = (self.phase_robot + pas_robot) % 1.0;
                let porteuse = (2.0 * std::f32::consts::PI * self.phase_robot).sin();
                y *= 1.0 - r.robot + r.robot * porteuse;
            }
            *s = y;
        }
        self.filtres.traiter_trame(trame);
        let retard_echo = (r.echo_ms / 1000.0 * SAMPLE_RATE as f32) as usize;
        for s in trame.iter_mut() {
            let mut y = *s;
            if r.voile > 0.005 {
                y = self.voile.traiter(y, r.voile);
            }
            if r.echo > 0.005 {
                y = self.echo.traiter(y, r.echo, retard_echo);
            }
            if r.reverb > 0.005 {
                y = self.reverb.traiter(y, r.reverb, r.reverb_taille);
            }
            *s = y;
        }
        self.limiteur.traiter_trame(trame);
    }
}

/// Le changeur au complet : une voix IA devant, si elle est choisie et que
/// l'ordinateur suit, puis les effets.
pub struct Chaine {
    r: ReglagesChangeur,
    ia: Option<ki_voix_ia::Conduit>,
    effets: Changeur,
}

impl Chaine {
    pub fn new(r: ReglagesChangeur, ia: Option<&VoixIa>) -> Self {
        let mut c = Self { r, ia: None, effets: Changeur::new(r) };
        c.regler(r, ia);
        c
    }

    pub fn regler(&mut self, r: ReglagesChangeur, ia: Option<&VoixIa>) {
        let r = r.bornes();
        match (ia, self.ia.as_mut()) {
            (Some(v), Some(c)) => c.viser(v.voix.clone()),
            (Some(v), None) => self.ia = Some(ki_voix_ia::Conduit::new(v.modele.clone(), v.voix.clone())),
            (None, _) => self.ia = None,
        }
        if let Some(c) = self.ia.as_mut() {
            c.hauteur = r.hauteur;
            c.formants(r.formants_ia());
        }
        self.effets.regler(if self.ia.is_some() { r.apres_ia() } else { r });
        self.r = r;
    }

    /// Change une trame. Rend la part du temps réel que prend la voix IA, et
    /// `true` la fois où l'ordinateur ne suit plus : elle est alors lâchée,
    /// et la voix continue sans elle.
    pub fn traiter_trame(&mut self, trame: &mut [f32]) -> (f32, bool) {
        let mut etat = (0.0, false);
        if let Some(c) = self.ia.as_mut() {
            for bloc in trame.as_chunks_mut::<{ ki_voix_ia::BLOC }>().0 {
                c.bloc(bloc);
            }
            etat = (c.charge(), c.trop_lent());
        }
        if etat.1 {
            // Sans elle, les réglages reprennent la main en entier.
            self.ia = None;
            self.effets.regler(self.r);
        }
        self.effets.traiter_trame(trame);
        etat
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sans_voix_ia_la_chaine_est_le_changeur() {
        let r = ReglagesChangeur { hauteur: -4.0, formants: 0.9, echo: 0.3, ..Default::default() };
        let (mut seul, mut chaine) = (Changeur::new(r), Chaine::new(r, None));
        for t in 0..20 {
            let mut a: Vec<f32> = (0..960).map(|i| 0.2 * ((t * 960 + i) as f32 * 0.02).sin()).collect();
            let mut b = a.clone();
            seul.traiter_trame(&mut a);
            assert_eq!(chaine.traiter_trame(&mut b), (0.0, false));
            assert_eq!(a, b);
        }
    }

    #[test]
    fn apres_la_voix_ia_restent_les_effets() {
        let r = ReglagesChangeur { hauteur: 5.0, formants: 1.2, echo: 0.3, robot: 0.5, ..Default::default() };
        let apres = r.apres_ia();
        assert_eq!((apres.hauteur, apres.formants, apres.echo, apres.robot), (0.0, 1.0, 0.3, 0.5));
        // +20 % de formants : trois demi-tons, ramenés à l'échelle du modèle.
        assert_eq!(r.formants_ia(), 2.0);
        assert_eq!(ReglagesChangeur::default().formants_ia(), 0.0);
        assert!((ReglagesChangeur { formants: 0.94, ..r }.formants_ia() + 1.07).abs() < 0.01);
    }

    fn sinus(frequence: f32, amplitude: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| amplitude * (2.0 * std::f32::consts::PI * frequence * i as f32 / SAMPLE_RATE as f32).sin())
            .collect()
    }

    /// L'énergie d'un signal à une fréquence (Goertzel).
    fn energie_a(x: &[f32], f: f32) -> f32 {
        let k = 2.0 * (2.0 * std::f32::consts::PI * f / SAMPLE_RATE as f32).cos();
        let (mut s1, mut s2) = (0f32, 0f32);
        for &v in x {
            let s0 = v + k * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        s1 * s1 + s2 * s2 - k * s1 * s2
    }

    /// La hauteur bouge d'autant de demi-tons qu'on le demande : une octave
    /// au-dessus, 200 Hz devient 400 ; au-dessous, 100.
    #[test]
    fn la_hauteur_change_de_ce_qu_on_demande() {
        for (demi_tons, attendu) in [(12.0, 400.0), (-12.0, 100.0), (7.0, 200.0 * 2f32.powf(7.0 / 12.0))] {
            // Formants qui suivent : la bande accélérée.
            let formants = 2f32.powf(demi_tons / 12.0);
            let mut c = Changeur::new(ReglagesChangeur { hauteur: demi_tons, formants, ..Default::default() });
            let mut x = sinus(200.0, 0.3, SAMPLE_RATE as usize);
            c.traiter_trame(&mut x);
            let fin = &x[SAMPLE_RATE as usize / 2..];
            let voulu = energie_a(fin, attendu);
            let origine = energie_a(fin, 200.0);
            assert!(voulu > 20.0 * origine, "{demi_tons} demi-tons : {voulu:e} à {attendu} Hz contre {origine:e} à 200 Hz");
        }
    }

    /// Neutre, le changeur rend la voix telle quelle.
    #[test]
    fn neutre_il_ne_change_rien() {
        let mut c = Changeur::new(ReglagesChangeur::default());
        let entree = sinus(220.0, 0.5, 4_800);
        let mut sortie = entree.clone();
        c.traiter_trame(&mut sortie);
        assert_eq!(entree, sortie);
    }

    /// Chaque personnage garde une sortie finie et sous le plafond, même sur
    /// une voix forte.
    #[test]
    fn chaque_personnage_reste_borne() {
        for (nom, _, reglages) in PERSONNAGES {
            let mut c = Changeur::new(reglages());
            for _ in 0..20 {
                let mut x = sinus(180.0, 0.89, 960);
                c.traiter_trame(&mut x);
                assert!(x.iter().all(|s| s.is_finite() && s.abs() <= Limiteur::PLAFOND + 1e-4), "{nom}");
            }
        }
    }

    /// Des réglages abîmés sont ramenés dans leurs plages.
    #[test]
    fn des_reglages_abimes_sont_bornes() {
        let r = ReglagesChangeur {
            hauteur: 99.0,
            reverb: f32::NAN,
            echo_ms: 5.0,
            formants: 0.0,
            chuchotement: 7.0,
            vocodeur_hz: f32::INFINITY,
            ..Default::default()
        }
        .bornes();
        assert_eq!((r.hauteur, r.reverb, r.echo_ms), (12.0, 0.0, 40.0));
        assert_eq!((r.formants, r.chuchotement, r.vocodeur_hz), (0.5, 1.0, 110.0));
    }

    /// Une voix de synthèse : les harmoniques d'une fondamentale, pesés par
    /// une bosse de formant à `formant` Hz.
    fn voix(f0: f32, formant: f32, n: usize) -> Vec<f32> {
        let mut x = vec![0f32; n];
        let mut h = 1;
        while f0 * h as f32 <= 6_000.0 {
            let f = f0 * h as f32;
            let d = (f - formant) / 150.0;
            let a = 0.05 * (0.05 + (-d * d).exp());
            for (i, s) in x.iter_mut().enumerate() {
                *s += a * (2.0 * std::f32::consts::PI * f * i as f32 / SAMPLE_RATE as f32 + h as f32).sin();
            }
            h += 1;
        }
        x
    }

    /// Le centre de gravité spectral entre `bas` et `haut` Hz, sur la fin.
    fn centre(x: &[f32], bas: f32, haut: f32) -> f32 {
        let n = 8192;
        let fin = &x[x.len() - n..];
        let hz = SAMPLE_RATE as f32 / n as f32;
        let (mut somme, mut poids) = (0.0, 0.0);
        let mut f = bas;
        while f <= haut {
            let e = energie_a(fin, f);
            somme += f * e;
            poids += e;
            f += hz;
        }
        somme / poids
    }

    /// La hauteur monte d'une quinte, la bouche reste la même : les
    /// harmoniques s'écartent, la bosse de formant ne bouge pas.
    #[test]
    fn la_hauteur_garde_la_bouche() {
        let x = voix(140.0, 1_000.0, SAMPLE_RATE as usize);
        let mut garde = x.clone();
        Changeur::new(ReglagesChangeur { hauteur: 7.0, formants: 1.0, ..Default::default() }).traiter_trame(&mut garde);
        let mut bande = x.clone();
        Changeur::new(ReglagesChangeur { hauteur: 7.0, formants: 1.498, ..Default::default() })
            .traiter_trame(&mut bande);
        let (avant, apres_garde, apres_bande) =
            (centre(&x, 400.0, 3_000.0), centre(&garde, 400.0, 3_000.0), centre(&bande, 400.0, 3_000.0));
        // La bande accélérée emporte la bosse une quinte plus haut…
        assert!(apres_bande / avant > 1.3, "bande accélérée : {avant:.0} → {apres_bande:.0} Hz");
        // … le timbre la garde à sa place.
        assert!((apres_garde / avant - 1.0).abs() < 0.12, "formants gardés : {avant:.0} → {apres_garde:.0} Hz");
    }

    /// Chaque personnage a son nom à lui.
    #[test]
    fn les_personnages_ont_des_noms_distincts() {
        let noms: std::collections::HashSet<_> = PERSONNAGES.iter().map(|(n, _, _)| *n).collect();
        assert_eq!(noms.len(), PERSONNAGES.len());
    }
}
