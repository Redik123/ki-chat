//! Le modèle branché sur un micro : 48 kHz des deux côtés, la hauteur de la
//! voix visée retrouvée toute seule, et le temps que tout cela prend.

use std::sync::Arc;
use std::time::Instant;

use crate::calcul::scalaire;
use crate::modele::{Flux, Modele, Voix, PAS_ENTREE, PAS_SORTIE};

/// Un bloc : 10 ms à 48 kHz.
pub const BLOC: usize = 3 * PAS_ENTREE;

/// Au-delà de cette part du temps réel, l'ordinateur ne suit plus : la voix
/// d'origine reprend, plutôt que des trous.
const TROP: f32 = 0.7;

/// Un passe-bas à phase nulle (sinus cardinal fenêtré), coupé un peu avant la
/// moitié de la plus basse des deux cadences.
fn passe_bas(moitie: usize, coupure: f32) -> Vec<f32> {
    let n = 2 * moitie + 1;
    let mut h: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 - moitie as f32;
            let x = std::f32::consts::PI * t;
            let sinus = if t == 0.0 { 2.0 * coupure } else { (2.0 * coupure * x).sin() / x };
            let w = (i as f32 + 0.5) / n as f32 * std::f32::consts::TAU;
            sinus * (0.42 - 0.5 * w.cos() + 0.08 * (2.0 * w).cos())
        })
        .collect();
    let somme: f32 = h.iter().sum();
    h.iter_mut().for_each(|v| *v /= somme);
    h
}

/// Une voix changée au fil du micro.
pub struct Conduit {
    flux: Flux,
    voix: Arc<Voix>,
    /// Ce qu'on ajoute à la hauteur calée, en demi-tons.
    pub hauteur: f32,
    bas_16: Vec<f32>,
    bas_24: [Vec<f32>; 2],
    entree: Vec<f32>,
    sortie: Vec<f32>,
    x: Vec<f32>,
    son: Vec<f32>,
    /// La hauteur ordinaire de celui qui parle : la moyenne de ses
    /// logarithmes, et sur combien de trames.
    moyenne: f32,
    trames: f32,
    /// La part du temps réel que le calcul prend, lissée sur une seconde.
    charge: f32,
    lent: bool,
}

impl Conduit {
    pub fn new(modele: Arc<Modele>, voix: Arc<Voix>) -> Self {
        let bas_24 = passe_bas(48, 11_000.0 / 48_000.0);
        // Un échantillon sur deux est à deviner : chaque phase a sa moitié
        // du filtre, le temps à l'envers.
        let phase = |p: usize| -> Vec<f32> { bas_24.iter().skip(p).step_by(2).rev().map(|v| 2.0 * v).collect() };
        let bas_24 = [phase(0), phase(1)];
        Self {
            flux: Flux::new(modele, voix.clone()),
            voix,
            hauteur: 0.0,
            entree: vec![0.0; 97 + BLOC],
            sortie: vec![0.0; 49 + PAS_SORTIE],
            bas_16: passe_bas(48, 7_300.0 / 48_000.0),
            bas_24,
            x: vec![0.0; PAS_ENTREE],
            son: Vec::with_capacity(PAS_SORTIE),
            moyenne: 130f32.log2(),
            trames: 0.0,
            charge: 0.0,
            lent: false,
        }
    }

    /// Le retard ajouté à la voix, en secondes, sans compter le bloc à
    /// attendre : celui du modèle, et celui des deux filtres.
    pub const RETARD: f32 = Flux::RETARD - 0.01 + 0.002;

    pub fn viser(&mut self, voix: Arc<Voix>) {
        self.flux.viser(voix.clone());
        self.voix = voix;
    }

    /// Les formants, de -2 (plus massif) à +2 (plus fin).
    pub fn formants(&mut self, f: f32) {
        self.flux.formants = f.clamp(-2.0, 2.0);
    }

    pub fn charge(&self) -> f32 {
        self.charge
    }

    /// Le calcul a trop pris, trop longtemps.
    pub fn trop_lent(&self) -> bool {
        self.lent
    }

    /// Change un bloc de 10 ms, en place.
    pub fn bloc(&mut self, trame: &mut [f32]) {
        let debut = Instant::now();
        self.entree.copy_within(BLOC.., 0);
        let n = self.entree.len();
        self.entree[n - BLOC..].copy_from_slice(trame);
        for (i, x) in self.x.iter_mut().enumerate() {
            *x = scalaire(&self.entree[3 * i + 3..][..97], &self.bas_16);
        }
        // Le calage : la moyenne d'abord vite, puis sur vingt secondes de
        // voix, pour ne pas suivre la mélodie d'une phrase.
        if let Some(hz) = self.flux.voisee() {
            self.trames = (self.trames + 1.0).min(2_000.0);
            // Les trente premières trames ne pèsent pas tout.
            self.moyenne += (hz.log2() - self.moyenne) / (self.trames + 30.0);
        }
        self.flux.demi_tons = ((self.voix.hz.log2() - self.moyenne) * 12.0 + self.hauteur).clamp(-24.0, 24.0);
        self.son.clear();
        self.flux.trame(&self.x, &mut self.son);
        self.sortie.copy_within(PAS_SORTIE.., 0);
        self.sortie[49..].copy_from_slice(&self.son);
        for (i, paire) in trame.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let passe = &self.sortie[i + 1..];
            for (y, h) in paire.iter_mut().zip(&self.bas_24) {
                // Un son abîmé ne sort pas d'ici.
                let v = scalaire(&passe[49 - h.len()..49], h);
                *y = if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
            }
        }
        let part = debut.elapsed().as_secs_f32() / 0.01;
        self.charge += (part - self.charge) / 100.0;
        self.lent |= self.charge > TROP;
    }
}

/// Combien coûte une voix sur ce PC : la part du temps réel, mesurée sur une
/// seconde de bruit (les deux premiers dixièmes ne comptent pas, le temps que
/// les mémoires se remplissent).
pub fn mesurer(modele: &Arc<Modele>, voix: &Arc<Voix>) -> f32 {
    let mut c = Conduit::new(modele.clone(), voix.clone());
    let mut bloc = [0f32; BLOC];
    let mut temps = Vec::new();
    for t in 0..120 {
        for (i, x) in bloc.iter_mut().enumerate() {
            *x = 0.1 * ((t * BLOC + i) as f32 * 0.0157).sin();
        }
        let debut = Instant::now();
        c.bloc(&mut bloc);
        if t >= 20 {
            temps.push(debut.elapsed().as_secs_f32() / 0.01);
        }
    }
    temps.iter().sum::<f32>() / temps.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn les_filtres_gardent_la_voix() {
        // Une note de 1 kHz, 48 → 16 → (rien) et 24 → 48 : au même niveau.
        let h = passe_bas(48, 7_300.0 / 48_000.0);
        let gain = |hz: f32| {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, v) in h.iter().enumerate() {
                let a = std::f32::consts::TAU * hz / 48_000.0 * i as f32;
                re += v * a.cos();
                im += v * a.sin();
            }
            (re * re + im * im).sqrt()
        };
        assert!((gain(1_000.0) - 1.0).abs() < 0.01);
        assert!((gain(6_000.0) - 1.0).abs() < 0.05, "{}", gain(6_000.0));
        assert!(gain(9_500.0) < 0.01, "{}", gain(9_500.0));
        // Les deux phases du second filtre laissent passer le continu pareil.
        let c = passe_bas(48, 11_000.0 / 48_000.0);
        for p in 0..2 {
            let s: f32 = c.iter().skip(p).step_by(2).map(|v| 2.0 * v).sum();
            assert!((s - 1.0).abs() < 0.01, "{s}");
        }
    }
}
