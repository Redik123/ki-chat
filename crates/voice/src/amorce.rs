//! L'amorce : le premier mot entier, quand le micro s'ouvre à la voix.
//!
//! La détection de la voix ne se décide qu'après avoir entendu un peu de
//! parole : sans rien faire, ce peu-là ne part jamais, et « salut » arrive
//! « alut ». On garde donc les dernières trames d'un micro fermé, et
//! l'ouverture les envoie en tête.
//!
//! Elles ne coûtent pas de retard durable. Le débit ne change pas — une trame
//! par tour, jamais de rafale : le tampon de celui qui écoute n'y voit rien, et
//! un ki-chat d'avant non plus. C'est la voix qui est un peu resserrée le temps
//! de rattraper le direct : on y retire des périodes entières, là où elle se
//! ressemble le plus d'une période à l'autre, si bien que la hauteur ne bouge
//! pas. En quelques syllabes, on est de retour à l'heure.
//!
//! Rien de ce qui précède l'armement du micro n'est gardé : couper son micro
//! vide l'amorce (voir [`Amorce::vider`]).

use std::collections::VecDeque;

use crate::{FRAME_SAMPLES, SAMPLE_RATE};

/// Ce qu'on garde d'un micro fermé, en trames de 20 ms. Mesuré par
/// `examples/banc-premier-mot.rs`.
const GARDE: usize = 8;

/// Ce qu'un tour retire au plus : 10 ms sur 30, soit une voix une fois et
/// demie plus rapide pendant le rattrapage.
const RETRAIT_MAX: usize = SAMPLE_RATE as usize / 100;
/// Le plus petit retrait : 2,5 ms, une période de voix aiguë (400 Hz).
const RETRAIT_MIN: usize = SAMPLE_RATE as usize / 400;
/// Le fondu qui recoud, et la longueur sur laquelle on se ressemble : 5 ms.
const COUTURE: usize = SAMPLE_RATE as usize / 200;
/// Une trame dont la crête est sous celle-ci n'a rien à dire (-54 dB).
const SILENCE: f32 = 0.002;

/// La voix d'un micro qui s'ouvre et se ferme, son début compris.
#[derive(Default)]
pub struct Amorce {
    /// Micro fermé : les dernières trames entendues. Ouvert : ce qui n'est
    /// pas encore parti, dans l'ordre.
    file: VecDeque<f32>,
    ouvert: bool,
}

impl Amorce {
    pub fn new() -> Self {
        Self { file: VecDeque::with_capacity((GARDE + 2) * FRAME_SAMPLES), ouvert: false }
    }

    /// Oublie tout : le micro vient d'être coupé, ou change d'usage.
    pub fn vider(&mut self) {
        self.file.clear();
        self.ouvert = false;
    }

    /// Une trame de plus, et la décision pour elle. Rend vrai s'il y a une
    /// trame à envoyer — `trame` devient alors celle-là, qui n'est pas
    /// forcément celle qu'on a donnée.
    pub fn trame(&mut self, trame: &mut [f32; FRAME_SAMPLES], parle: bool) -> bool {
        if parle && !self.ouvert {
            self.ouvert = true;
            self.commencer();
        }
        // Rien en retard : le direct passe tel quel, sans un calcul.
        if self.ouvert && self.file.is_empty() {
            self.ouvert = parle;
            if !parle {
                self.file.extend(trame.iter());
            }
            return parle;
        }
        self.file.extend(trame.iter());
        if !self.ouvert {
            let trop = self.file.len().saturating_sub(GARDE * FRAME_SAMPLES);
            self.file.drain(..trop);
            return false;
        }
        self.resserrer();
        for (s, garde) in trame.iter_mut().zip(self.file.drain(..FRAME_SAMPLES)) {
            *s = garde;
        }
        true
    }

    /// Le micro s'ouvre : des trames gardées, on ne prend qu'à partir de la
    /// première qui dit quelque chose — moins il y en a, plus vite on est à
    /// l'heure — et on y entre en douceur.
    fn commencer(&mut self) {
        let muettes = (0..self.file.len() / FRAME_SAMPLES)
            .take_while(|t| {
                let debut = t * FRAME_SAMPLES;
                self.file.range(debut..debut + FRAME_SAMPLES).all(|s| s.abs() < SILENCE)
            })
            .count();
        self.file.drain(..muettes * FRAME_SAMPLES);
        let pas = 1.0 / COUTURE as f32;
        for (i, s) in self.file.iter_mut().take(COUTURE).enumerate() {
            *s *= i as f32 * pas;
        }
    }

    /// Retire de la tête de file une période de voix, en recousant : le début
    /// se fond dans ce qui lui ressemble le plus, un peu plus loin.
    fn resserrer(&mut self) {
        // Ce qui dépasse la trame du tour : c'est cela, le retard.
        let retard = self.file.len() - FRAME_SAMPLES;
        let max = RETRAIT_MAX.min(retard);
        if retard == 0 {
            return;
        }
        let voix = self.file.make_contiguous();
        // Moins qu'une période : le reste part d'un coup, sous le fondu.
        let retrait = if max <= RETRAIT_MIN {
            max
        } else {
            let (tete, mut meilleur) = (&voix[..COUTURE], (f32::MIN, max));
            // Un échantillon sur deux : assez pour une période, moitié moins
            // de calcul.
            for ecart in (RETRAIT_MIN..=max).rev().step_by(2) {
                let (mut croise, mut energie) = (0f32, 1e-9f32);
                for (a, b) in tete.iter().zip(&voix[ecart..ecart + COUTURE]).step_by(2) {
                    croise += a * b;
                    energie += b * b;
                }
                let ressemblance = croise / energie.sqrt();
                if ressemblance > meilleur.0 {
                    meilleur = (ressemblance, ecart);
                }
            }
            meilleur.1
        };
        for i in 0..COUTURE {
            let part = (i + 1) as f32 / (COUTURE + 1) as f32;
            voix[retrait + i] = voix[i] + (voix[retrait + i] - voix[i]) * part;
        }
        self.file.drain(..retrait);
    }

    /// Le retard restant sur le direct, en échantillons.
    #[cfg(test)]
    fn retard(&self) -> usize {
        if self.ouvert { self.file.len() } else { 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Trame = [f32; FRAME_SAMPLES];

    /// Une voyelle : 150 Hz et trois harmoniques, à partir de l'échantillon
    /// `depuis`.
    fn voyelle(depuis: usize) -> Trame {
        std::array::from_fn(|i| {
            let t = (depuis + i) as f32 / SAMPLE_RATE as f32;
            (1..=4).map(|h| (std::f32::consts::TAU * 150.0 * h as f32 * t).sin() / h as f32).sum::<f32>() * 0.15
        })
    }

    /// Fait parler : `muettes` trames de silence, la voix, et une détection
    /// qui a `retard` trames de retard sur elle. Rend ce qui part, tour par
    /// tour.
    fn parler(a: &mut Amorce, muettes: usize, retard: usize, voix: usize) -> Vec<Option<Trame>> {
        (0..muettes + voix)
            .map(|n| {
                let mut t = if n < muettes { [0.0; FRAME_SAMPLES] } else { voyelle((n - muettes) * FRAME_SAMPLES) };
                a.trame(&mut t, n >= muettes + retard).then_some(t)
            })
            .collect()
    }

    /// Ce que l'amorce existe pour faire : la première trame qui part est la
    /// première de la voix, pas celle où la détection s'est décidée.
    #[test]
    fn le_debut_du_mot_part_avec_le_reste() {
        let mut a = Amorce::new();
        let parti = parler(&mut a, 20, 5, 10);
        assert!(parti[..25].iter().all(Option::is_none), "rien avant la décision");
        let premiere = parti[25].unwrap();
        let voix = [voyelle(0), voyelle(FRAME_SAMPLES)].concat();
        // Au-delà de l'entrée en douceur, et avant la première couture.
        let ecart = |de: usize, vers: usize| {
            (0..400).map(|i| (premiere[de + i] - voix[vers + i]).powi(2)).sum::<f32>()
                / (0..400).map(|i| voix[vers + i].powi(2)).sum::<f32>()
        };
        let meilleur = (0..=RETRAIT_MAX).map(|r| ecart(300, 300 + r)).fold(f32::MAX, f32::min);
        assert!(meilleur < 0.05, "la voix part de son début : écart {meilleur}");
    }

    /// Le retard se résorbe vite, une trame par tour et jamais plus.
    #[test]
    fn on_revient_au_direct() {
        let mut a = Amorce::new();
        for (n, t) in parler(&mut a, 20, GARDE, 60).iter().enumerate() {
            assert_eq!(t.is_some(), n >= 20 + GARDE, "tour {n} : une trame par tour, sans trou");
        }
        assert_eq!(a.retard(), 0);
        // Et de retour au direct, la voix passe intacte.
        let mut t = voyelle(7);
        assert!(a.trame(&mut t, true));
        assert_eq!(t, voyelle(7));

        let mut b = Amorce::new();
        parler(&mut b, 20, GARDE, GARDE + 1);
        let mut tours = 1;
        while b.retard() > 0 {
            b.trame(&mut voyelle((GARDE + tours) * FRAME_SAMPLES), true);
            tours += 1;
            assert!(tours <= 40, "le rattrapage n'en finit pas");
        }
        assert!(tours * 20 <= 600, "de retour à l'heure en {} ms", tours * 20);
    }

    /// Resserrer la voix ne la fait ni claquer ni changer de hauteur.
    #[test]
    fn la_couture_ne_s_entend_pas() {
        let mut a = Amorce::new();
        let sorti: Vec<f32> =
            parler(&mut a, 20, GARDE, 60).into_iter().flatten().flatten().collect();
        let saut = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        let temoin: Vec<f32> = (0..20).flat_map(|n| voyelle(n * FRAME_SAMPLES)).collect();
        assert!(saut(&sorti) < saut(&temoin) * 1.2, "{} contre {}", saut(&sorti), saut(&temoin));
        // La hauteur : les passages par zéro vers le haut, par seconde.
        let hauteur = |x: &[f32]| {
            x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f32 * SAMPLE_RATE as f32 / x.len() as f32
        };
        // Pendant le rattrapage seulement.
        let (h, juste) = (hauteur(&sorti[480..15_000]), hauteur(&temoin));
        assert!((h / juste - 1.0).abs() < 0.06, "hauteur {h} contre {juste}");
    }

    /// Un mot si court que la détection retombe avant le rattrapage part
    /// quand même jusqu'au bout.
    #[test]
    fn un_mot_bref_part_en_entier() {
        let mut a = Amorce::new();
        parler(&mut a, 20, GARDE, GARDE + 1);
        assert!(a.retard() > 0);
        let mut tours = 0;
        while a.trame(&mut [0.0; FRAME_SAMPLES], false) {
            tours += 1;
            assert!(tours < 40, "la queue ne finit jamais");
        }
        assert!(tours >= GARDE / 2, "le reste du mot est parti : {tours}");
        // Refermé pour de bon, et prêt pour le mot suivant.
        assert!(!a.trame(&mut [0.0; FRAME_SAMPLES], false));
        let suite = parler(&mut a, 0, 3, 6);
        assert_eq!(suite.iter().filter(|t| t.is_some()).count(), 3);
    }

    /// Couper son micro efface ce qui était gardé : rien de ce qui s'est dit
    /// micro coupé ne part à la réouverture.
    #[test]
    fn rien_d_avant_la_coupure_ne_part() {
        let mut a = Amorce::new();
        for n in 0..10 {
            a.trame(&mut voyelle(n * FRAME_SAMPLES), false);
        }
        a.vider();
        let mut t = voyelle(0);
        assert!(a.trame(&mut t, true));
        assert_eq!(t, voyelle(0), "le direct, et lui seul");
    }

    /// Une ouverture sur du silence gardé n'ajoute aucun retard.
    #[test]
    fn le_silence_garde_n_est_pas_envoye() {
        let mut a = Amorce::new();
        parler(&mut a, 20, 0, 1);
        assert_eq!(a.retard(), 0);
    }
}
