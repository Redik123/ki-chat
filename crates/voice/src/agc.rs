//! Le gain automatique de sa voix : une crête de parole constante, et une
//! adaptation qui ne se fait que sur **sa** voix (verdict de proximité).

/// Gain automatique : ramène la voix à un volume constant — et ne s'ajuste
/// que sur la **voix**. Un plancher de bruit glissant sépare les deux : il
/// suit la crête vers le bas sans délai (une respiration suffit), remonte
/// lentement, et la voix doit le dominer nettement. Le bruit stable n'est
/// donc jamais amplifié.
///
/// Il visait la crête de chaque trame. Deux voix à la même crête ne
/// s'entendent pas au même volume : sur huit voix captées de -35 à -14 dBFS,
/// il restait 4,5 dB d'écart de l'une à l'autre, et jusqu'à 6,7 dB entre deux
/// phrases de la même. Désormais il suit l'énergie des syllabes portées, qui
/// fait le volume perçu (2,7 et 3,1 dB), et retient le niveau de la voix
/// pendant les silences : le gain appliqué redescend au neutre — la pièce
/// n'est pas remontée — et revient à sa place dès la première trame parlée.
///
/// Le gain glisse d'un bout à l'autre de la trame au lieu de sauter d'une
/// trame à la suivante : ces marches de 20 ms s'entendaient comme un grain.
/// Et il n'écrête pas lui-même : le compresseur et le limiteur de fin de
/// chaîne (`dynamique`) prennent les attaques, à l'échantillon près.
pub struct Agc {
    /// Le gain appliqué à la fin de la dernière trame.
    gain: f32,
    /// Plancher de bruit estimé (crête des moments les plus calmes).
    floor: f32,
    /// Le niveau de la voix (énergie de ses syllabes fortes, dBFS), une fois
    /// entendu.
    voix_db: Option<f32>,
    /// Combien de trames parlées ont fait ce niveau : les premières pèsent
    /// plus, pour que le gain soit juste dès la première phrase.
    entendues: u32,
    /// Le gain visé sur la dernière trame **sûre** (sa voix, à coup sûr) :
    /// une trame seulement proche ne peut pas monter plus de 6 dB au-dessus.
    gain_sur: f32,
    /// De combien le gain peut s'écarter du neutre, vers le bas et le haut.
    bornes: (f32, f32),
}

/// La crête visée tant que personne n'a réglé la sienne — et celle où l'on
/// ramène les voix reçues.
pub const CIBLE: f32 = 0.30;

/// Sur quoi le gain peut s'adapter pour la trame en cours — le verdict de
/// proximité, traduit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adaptation {
    /// Sa voix, à coup sûr : le gain vise la cible et retient où il en est.
    Sure,
    /// Proche, mais nettement sous sa voix (une fin de mot, une voix douce —
    /// ou une voix d'à côté un peu forte) : le gain peut suivre, mais pas
    /// plus de 6 dB au-dessus de celui de sa voix sûre. C'est ce qui empêche
    /// de remonter la voisine au niveau de la sienne dès qu'elle hausse le
    /// ton.
    Proche,
    /// Lointaine, ou rien : le gain ne s'adapte pas et reflue vers le neutre.
    Non,
}

impl Agc {
    /// En-dessous, silence absolu : ni voix, ni bruit exploitable.
    const GATE: f32 = 0.015;
    /// La voix doit dominer le plancher de bruit d'au moins ce facteur.
    const VOICE_OVER_FLOOR: f32 = 3.0;
    /// Le plancher ne descend jamais sous GATE/3 : sans ce garde-fou, un
    /// vrai silence l'écrasait à zéro et le premier bruit venu redevenait
    /// « de la voix ».
    const FLOOR_MIN: f32 = Self::GATE / 3.0;
    /// Crête qu'aucune trame ne dépasse à la sortie du gain automatique.
    const CRETE_MAX: f32 = 0.9;

    /// Ce qui sépare la crête d'une voix du volume de ses syllabes : la cible
    /// reste donnée en crête, comme le réglage « Ton volume » l'a toujours
    /// été.
    const CRETE_SUR_VOLUME_DB: f32 = 10.0;
    /// Une trame plus basse que la voix de tout cela est une fin de syllabe
    /// ou une consonne : elle compte moins.
    const SOUS_LA_VOIX_DB: f32 = 9.0;
    /// Les trames de la mise en route (0,8 s de parole).
    const MISE_EN_ROUTE: u32 = 40;

    pub fn new() -> Self {
        Self::entre(0.2, 8.0)
    }

    /// Pour une voix reçue : elle est déjà passée par le gain de celui qui
    /// parle, il ne reste qu'à rattraper ce qui dépasse — 9 dB au plus.
    pub fn ecoute() -> Self {
        Self::entre(0.35, 2.8)
    }

    fn entre(bas: f32, haut: f32) -> Self {
        Self { gain: 1.0, floor: Self::FLOOR_MIN, voix_db: None, entendues: 0, gain_sur: 1.0, bornes: (bas, haut) }
    }

    /// Le gain en vigueur (1 : neutre).
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// Le niveau de la voix, `db` venant de s'entendre dans une trame parlée.
    fn suivre(&mut self, db: f32) -> f32 {
        let debut = self.entendues < Self::MISE_EN_ROUTE;
        self.entendues = self.entendues.saturating_add(1);
        let voix = match self.voix_db {
            None => db,
            Some(v) => {
                // Monte vite (un éclat de voix baisse tout de suite), descend
                // lentement : on se cale sur les syllabes fortes, celles qui
                // font le volume.
                let pas = if db > v {
                    if debut { 0.4 } else { 0.3 }
                } else if db > v - Self::SOUS_LA_VOIX_DB {
                    0.08
                } else {
                    0.03
                };
                v + (db - v) * pas
            }
        };
        self.voix_db = Some(voix);
        voix
    }

    /// `adapter` : la trame est bien SA voix (verdict de proximité) ; sinon
    /// le gain ne s'adapte pas — une voix lointaine n'est jamais remontée.
    pub fn process(&mut self, frame: &mut [f32], target: f32, adaptation: Adaptation) {
        let mut avant = self.gain;
        let peak = frame.iter().fold(0f32, |m, s| m.max(s.abs()));
        // Plancher : tombe immédiatement sur une trame calme, remonte
        // lentement (~2 % par trame) — il s'établit en une seconde ou deux,
        // et une seule respiration le remet en place.
        if peak < self.floor {
            self.floor = peak.max(Self::FLOOR_MIN);
        } else {
            self.floor = (self.floor * 1.02).min(0.25);
        }
        let voiced =
            adaptation != Adaptation::Non && peak >= Self::GATE && peak >= self.floor * Self::VOICE_OVER_FLOOR;
        if voiced {
            let energie = frame.iter().map(|s| s * s).sum::<f32>() / frame.len().max(1) as f32;
            let voix = self.suivre(10.0 * energie.max(1e-12).log10());
            let volume_db = 20.0 * target.max(1e-3).log10() - Self::CRETE_SUR_VOLUME_DB;
            let mut desired = 10f32.powf((volume_db - voix) / 20.0).clamp(self.bornes.0, self.bornes.1);
            if adaptation == Adaptation::Proche {
                desired = desired.min(self.gain_sur * 2.0);
            } else {
                self.gain_sur = desired;
            }
            // Le niveau suivi est déjà lissé : le gain y va presque droit,
            // pour être à sa place dès la première syllabe après un silence.
            self.gain += (desired - self.gain) * 0.6;
        } else {
            // Bruit ou silence : retour progressif au neutre. Le niveau de
            // la voix, lui, reste en mémoire.
            self.gain += (1.0 - self.gain) * 0.005;
        }
        // Attaque instantanée contre la saturation : la trame entière est là,
        // sa crête est connue avant d'appliquer quoi que ce soit. Le gain n'y
        // dépasse jamais ce qui la porterait au-delà de 90 % de la pleine
        // échelle — la phrase forte qui suit une douce n'arrive plus
        // multipliée par le gain d'avant.
        if peak > 0.0 {
            let plafond = Self::CRETE_MAX / peak;
            self.gain = self.gain.min(plafond);
            avant = avant.min(plafond);
        }
        if (avant - 1.0).abs() > 0.001 || (self.gain - 1.0).abs() > 0.001 {
            let n = frame.len().max(1) as f32;
            let pas = (self.gain - avant) / n;
            for (i, s) in frame.iter_mut().enumerate() {
                *s *= avant + pas * (i as f32 + 1.0);
            }
        }
    }
}

impl Default for Agc {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FRAME_SAMPLES;

    /// Sa voix fixe le gain ; une voix seulement « proche », 25 dB plus bas
    /// et vivante (des salves, des respirations), ne gagne pas plus de 6 dB
    /// au-dessus de ce gain-là — alors qu'elle serait remontée bien plus si
    /// on la tenait pour sûre.
    #[test]
    fn une_trame_proche_ne_monte_pas_plus_de_six_db() {
        let salves = |agc: &mut Agc, amplitude: f32, adaptation: Adaptation| {
            let mut crete = 0f32;
            for _ in 0..12 {
                for _ in 0..20 {
                    let mut f = [amplitude; FRAME_SAMPLES];
                    agc.process(&mut f, 0.30, adaptation);
                    crete = crete.max(f[FRAME_SAMPLES - 1].abs());
                }
                for _ in 0..5 {
                    let mut f = [0.001f32; FRAME_SAMPLES];
                    agc.process(&mut f, 0.30, adaptation);
                }
            }
            crete
        };
        let mut agc = Agc::new();
        salves(&mut agc, 0.3, Adaptation::Sure);
        let gain_voix = agc.gain();
        let faible = 0.3 * 10f32.powf(-25.0 / 20.0);
        let crete = salves(&mut agc, faible, Adaptation::Proche);
        // La marge : le retour au neutre des trames entre deux salves.
        assert!(agc.gain() <= gain_voix * 2.0 + 0.01, "gain {} pour une voix sûre à {gain_voix}", agc.gain());
        assert!(crete <= faible * gain_voix * 2.0 + 1e-3, "crête {crete}");
        // La même voix tenue pour sûre : remontée bien plus haut.
        let mut agc2 = Agc::new();
        let crete2 = salves(&mut agc2, faible, Adaptation::Sure);
        assert!(crete2 > crete * 2.0, "sûre {crete2} contre proche {crete}");
    }

    /// Des syllabes de 200 ms à l'amplitude donnée, puis un silence.
    fn parler(agc: &mut Agc, amplitude: f32, syllabes: usize, silence: usize) -> f32 {
        let mut energie = 0.0;
        for s in 0..syllabes {
            for t in 0..14 {
                let a = if t < 10 { amplitude } else { 0.0 };
                let mut f = [0f32; FRAME_SAMPLES];
                for (i, x) in f.iter_mut().enumerate() {
                    *x = a * (0.03 * (t * FRAME_SAMPLES + i) as f32).sin();
                }
                agc.process(&mut f, CIBLE, Adaptation::Sure);
                if s + 1 == syllabes && t < 10 {
                    energie += f.iter().map(|x| x * x).sum::<f32>() / (10 * FRAME_SAMPLES) as f32;
                }
            }
        }
        for _ in 0..silence {
            agc.process(&mut [0f32; FRAME_SAMPLES], CIBLE, Adaptation::Sure);
        }
        10.0 * energie.log10()
    }

    #[test]
    fn un_micro_faible_et_un_micro_fort_finissent_pareil() {
        let (faible, fort) = (parler(&mut Agc::new(), 0.05, 8, 0), parler(&mut Agc::new(), 0.6, 8, 0));
        assert!((faible - fort).abs() < 1.0, "{faible:.1} et {fort:.1} dB");
        // À l'écoute, seulement ce qui dépasse : 9 dB au plus.
        let mut ecoute = Agc::ecoute();
        parler(&mut ecoute, 0.02, 8, 0);
        assert!(ecoute.gain() <= 2.8);
    }

    #[test]
    fn le_niveau_tient_pendant_un_silence() {
        let mut agc = Agc::new();
        let avant = parler(&mut agc, 0.06, 10, 1000);
        assert!((agc.gain() - 1.0).abs() < 0.1, "la pièce reste remontée : {}", agc.gain());
        let apres = parler(&mut agc, 0.06, 1, 0);
        assert!((avant - apres).abs() < 1.5, "{avant:.1} puis {apres:.1} dB");
    }
}
