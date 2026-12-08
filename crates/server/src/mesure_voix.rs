//! Ce que pèse la voix d'un membre et comment Opus la code, mesuré au
//! relais, pour le tableau de l'admin : qui parle en pleine fidélité, qui
//! est resté en hybride, quel micro ne monte pas au-dessus de 8 kHz.
//!
//! Le poids se lit sans rien ouvrir : la taille de chaque paquet. Le mode et
//! la bande sont dans le premier octet de la trame Opus, sous le
//! chiffrement : une trame sur cinquante (une par seconde de parole) est
//! déchiffrée pour le lire, puis jetée. Rien du son n'est gardé ni écrit.

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::XChaCha20Poly1305;
use ki_protocol::{ModeOpus, QualiteVoix, UserId};

/// Le tag d'authentification de chaque paquet (Poly1305).
const TAG: usize = 16;

/// Une trame sur combien est déchiffrée pour lire son mode.
const ECHANTILLON: u64 = 50;

/// La mesure en cours sur la fenêtre de cinq secondes de `voice_task`.
pub struct MesureVoix {
    chiffre: XChaCha20Poly1305,
    octets: u64,
    trames: u64,
    /// Trames lues par mode (SILK, hybride, CELT) et par bande (4, 6, 8,
    /// 12, 20 kHz).
    modes: [u32; 3],
    bandes: [u32; 5],
}

const BANDES_KHZ: [u8; 5] = [4, 6, 8, 12, 20];

impl MesureVoix {
    pub fn new(cle: &[u8; 32]) -> Self {
        Self { chiffre: XChaCha20Poly1305::new(cle.into()), octets: 0, trames: 0, modes: [0; 3], bandes: [0; 5] }
    }

    /// Une trame relayée : son poids, et une sur cinquante — la première de
    /// la fenêtre comprise — déchiffrée pour en lire le mode.
    pub fn trame(&mut self, id: UserId, compteur: u64, charge: &[u8]) {
        let toc = if self.trames.is_multiple_of(ECHANTILLON) {
            self.chiffre
                .decrypt(&crate::porte::nonce_voix(id, compteur), charge)
                .ok()
                .and_then(|opus| opus.first().copied())
        } else {
            None
        };
        if let Some(toc) = toc {
            let (mode, khz) = ModeOpus::depuis_toc(toc);
            match mode {
                ModeOpus::Silk => self.modes[0] += 1,
                ModeOpus::Hybride => self.modes[1] += 1,
                ModeOpus::Celt => self.modes[2] += 1,
                ModeOpus::Inconnu => {}
            }
            if let Some(i) = BANDES_KHZ.iter().position(|&b| b == khz) {
                self.bandes[i] += 1;
            }
        }
        self.octets += charge.len().saturating_sub(TAG) as u64;
        self.trames += 1;
    }

    /// Le bilan de la fenêtre, et la remise à zéro. Une trame fait 20 ms :
    /// le débit est celui de la voix pendant qu'elle parle, les silences
    /// (où rien ne part) n'y comptent pas.
    pub fn bilan(&mut self) -> Option<QualiteVoix> {
        let bilan = (self.trames > 0).then(|| {
            let le_plus_vu = |compte: &[u32]| {
                compte.iter().enumerate().filter(|(_, n)| **n > 0).max_by_key(|(_, n)| **n).map(|(i, _)| i)
            };
            QualiteVoix {
                kbps: (self.octets as f64 * 8.0 / (self.trames as f64 * 0.020) / 1000.0).round() as u32,
                mode: match le_plus_vu(&self.modes) {
                    Some(0) => ModeOpus::Silk,
                    Some(1) => ModeOpus::Hybride,
                    Some(2) => ModeOpus::Celt,
                    _ => ModeOpus::Inconnu,
                },
                bande_khz: le_plus_vu(&self.bandes).map_or(0, |i| BANDES_KHZ[i]),
            }
        });
        self.octets = 0;
        self.trames = 0;
        self.modes = [0; 3];
        self.bandes = [0; 5];
        bilan
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paquet(chiffre: &XChaCha20Poly1305, id: UserId, compteur: u64, opus: &[u8]) -> Vec<u8> {
        chiffre.encrypt(&crate::porte::nonce_voix(id, compteur), opus).unwrap()
    }

    /// Une voix de 128 kbit/s en CELT pleine bande : 320 octets toutes les
    /// 20 ms, le mode lu sous le chiffrement.
    #[test]
    fn le_relais_lit_le_debit_et_le_mode_de_la_voix() {
        let cle = [7u8; 32];
        let chiffre = XChaCha20Poly1305::new((&cle).into());
        let mut m = MesureVoix::new(&cle);
        let mut opus = vec![0u8; 320];
        opus[0] = 31 << 3; // CELT, pleine bande
        for c in 1000..1250 {
            m.trame(42, c, &paquet(&chiffre, 42, c, &opus));
        }
        assert_eq!(m.bilan(), Some(QualiteVoix { kbps: 128, mode: ModeOpus::Celt, bande_khz: 20 }));
        assert_eq!(m.bilan(), None, "remise à zéro : rien de neuf, rien à dire");
        // 64 kbit/s en hybride super-large bande.
        opus.truncate(160);
        opus[0] = 13 << 3;
        for c in 2000..2250 {
            m.trame(42, c, &paquet(&chiffre, 42, c, &opus));
        }
        assert_eq!(m.bilan(), Some(QualiteVoix { kbps: 64, mode: ModeOpus::Hybride, bande_khz: 12 }));
    }

    /// Un paquet d'une autre clé : son poids compte, son mode reste inconnu.
    #[test]
    fn un_paquet_illisible_ne_dit_pas_son_mode() {
        let mut m = MesureVoix::new(&[1u8; 32]);
        let autre = XChaCha20Poly1305::new((&[2u8; 32]).into());
        for c in 0..50 {
            m.trame(9, c, &paquet(&autre, 9, c, &[0u8; 100]));
        }
        let q = m.bilan().unwrap();
        assert_eq!((q.kbps, q.mode, q.bande_khz), (40, ModeOpus::Inconnu, 0));
    }
}
