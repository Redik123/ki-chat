//! Le débit de la voix et sa protection contre les pertes, pilotés par ce
//! que le serveur mesure de ce qui lui arrive — et par le salon HD où l'on
//! est. Le même pilote sur PC et sur téléphone : c'est le réseau d'un
//! téléphone qui perd le plus.

/// Débits Opus proposés (bits/s).
pub const BITRATES: [i32; 6] = [24_000, 32_000, 48_000, 64_000, 96_000, 128_000];

/// Le débit d'où part le réglage Auto, et qu'il ne dépasse pas : au-delà,
/// la voix n'y gagne rien d'audible — tant qu'elle reste en hybride (voir
/// `ki_voice::DEBIT_FIDELE`). Un salon HD lève ce plafond.
pub const DEBIT_AUTO_MAX: i32 = 64_000;

/// Le réglage « protection pertes (DRED) » : coupée, automatique (engagée
/// tant que le réseau perd), toujours là.
pub const DRED_COUPEE: u8 = 0;
pub const DRED_AUTO: u8 = 1;
pub const DRED_TOUJOURS: u8 = 2;

/// L'état du pilote, d'un vocal à l'autre de la session.
#[derive(Debug, Clone)]
pub struct PiloteDebit {
    /// Débit courant en mode Auto — et dans un salon HD, quel que soit le
    /// réglage.
    pub auto_bitrate: i32,
    /// Le débit qu'impose le salon vocal où l'on est, s'il est HD.
    pub salon_hd: Option<i32>,
    /// Rapports « propres » consécutifs (pour remonter le débit).
    pub good_reports: u8,
    /// Dernières pertes montantes signalées par le serveur (%).
    pub upstream_loss: Option<f32>,
    /// DRED actuellement engagé (mode auto).
    pub dred_active: bool,
}

impl Default for PiloteDebit {
    fn default() -> Self {
        Self::new()
    }
}

impl PiloteDebit {
    /// Hors vocal, rien de mesuré : on part du plafond ordinaire.
    pub const fn new() -> Self {
        Self {
            auto_bitrate: DEBIT_AUTO_MAX,
            salon_hd: None,
            good_reports: 0,
            upstream_loss: None,
            dred_active: false,
        }
    }

    /// Le débit envoyé au moteur : celui qu'on a choisi (`choisi`), ou celui
    /// que le réseau a fait choisir (réglage sur Auto, `choisi == 0`). Dans
    /// un salon HD, toujours le second : le débit du salon remplace le
    /// réglage de chacun, et le réseau l'abaisse s'il le faut.
    pub fn debit_effectif(&self, choisi: i32) -> i32 {
        if choisi == 0 || self.salon_hd.is_some() {
            self.auto_bitrate
        } else {
            choisi
        }
    }

    /// La protection contre les pertes (DRED) envoyée au moteur : coupée,
    /// toujours là, ou — en automatique — engagée tant que le réseau perd.
    pub fn dred_effectif(&self, mode: u8) -> i32 {
        match mode {
            DRED_COUPEE => 0,
            DRED_TOUJOURS => ki_voice::DRED_DEFAULT,
            _ if self.dred_active => ki_voice::DRED_DEFAULT,
            _ => 0,
        }
    }

    /// Le plafond du débit piloté : celui du salon HD, ou 64 kbit/s.
    fn plafond(&self) -> i32 {
        self.salon_hd.unwrap_or(DEBIT_AUTO_MAX)
    }

    /// Suit le débit qu'impose le salon vocal où l'on est (`None` : salon
    /// ordinaire, ou hors vocal). Rend vrai quand il a changé : les réglages
    /// sont alors à repousser au moteur.
    ///
    /// En entrant dans un salon HD, on part de son débit — sauf si le
    /// réseau avait déjà fait baisser le débit : on repart de là, et l'on
    /// remonte au calme, un cran par quinze secondes, plutôt que de
    /// retomber dans les pertes. En sortant, le débit revient sous les
    /// 64 kbit/s ordinaires.
    pub fn suivre_salon(&mut self, debit: Option<i32>) -> bool {
        // Sur l'échelle des débits proposés, sinon le pilotage s'y perdrait.
        let debit = debit.map(|d| BITRATES.iter().rev().copied().find(|&b| b <= d).unwrap_or(BITRATES[0]));
        if debit == self.salon_hd {
            return false;
        }
        self.salon_hd = debit;
        self.auto_bitrate = match debit {
            Some(d) if self.auto_bitrate >= DEBIT_AUTO_MAX => d,
            Some(d) => self.auto_bitrate.min(d),
            None => self.auto_bitrate.min(DEBIT_AUTO_MAX),
        };
        self.good_reports = 0;
        true
    }

    /// Le serveur rapporte les pertes montantes (en %), toutes les cinq
    /// secondes. Rend vrai quand le débit ou la protection a changé : les
    /// réglages sont alors à repousser au moteur.
    ///
    /// Un rapport est propre sous 1 % de pertes ; tout autre remet le compte
    /// des rapports propres à zéro. La protection automatique s'engage dès
    /// 2 % de pertes et se relâche sous 0,5 % après deux rapports propres,
    /// que le débit soit automatique ou choisi à la main. Le débit
    /// automatique baisse d'un cran au-dessus de 5 % de pertes et remonte
    /// d'un cran après trois rapports propres de suite (15 s), sans dépasser
    /// 64 kbit/s — ou le débit du salon HD. Un débit choisi à la main n'est
    /// jamais piloté, hors d'un salon HD.
    pub fn sur_rapport_reseau(&mut self, choisi: i32, dred_mode: u8, pertes: f32) -> bool {
        self.upstream_loss = Some(pertes);
        let mut change = false;
        if dred_mode == DRED_AUTO {
            let avant = self.dred_active;
            if pertes > 2.0 {
                self.dred_active = true;
            } else if pertes < 0.5 && self.good_reports >= 2 {
                self.dred_active = false;
            }
            change |= avant != self.dred_active;
        }
        // Les rapports propres se comptent quel que soit le débit : la
        // protection en a besoin pour se relâcher. Ils ne l'étaient qu'en
        // débit automatique, et avec un débit choisi à la main elle restait
        // engagée jusqu'à la fin de la session.
        let propre = pertes < 1.0;
        self.good_reports = if propre { self.good_reports.saturating_add(1) } else { 0 };
        if choisi != 0 && self.salon_hd.is_none() {
            return change;
        }
        let cran = BITRATES.iter().position(|&b| b == self.auto_bitrate).unwrap_or(3);
        if pertes > 5.0 {
            if cran > 0 {
                self.auto_bitrate = BITRATES[cran - 1];
                change = true;
            }
        } else if propre && self.good_reports >= 3 && self.auto_bitrate < self.plafond() {
            self.auto_bitrate = BITRATES[cran + 1].min(self.plafond());
            self.good_reports = 0;
            change = true;
        }
        change
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dans un salon HD, son débit remplace le réglage de chacun, même
    /// choisi à la main ; les pertes l'abaissent, le calme l'y ramène, et
    /// l'on retrouve son réglage en sortant.
    #[test]
    fn un_salon_hd_impose_son_debit_et_le_pilote() {
        let mut p = PiloteDebit::new();
        let choisi = 32_000;
        assert!(!p.suivre_salon(None), "hors salon HD, rien ne change");
        assert!(p.suivre_salon(Some(128_000)));
        assert!(!p.suivre_salon(Some(128_000)), "repoussé une seule fois");
        assert_eq!(p.debit_effectif(choisi), 128_000);
        // Des pertes : un cran plus bas, comme le débit automatique.
        assert!(p.sur_rapport_reseau(choisi, DRED_COUPEE, 8.0));
        assert_eq!(p.debit_effectif(choisi), 96_000);
        // Le calme le ramène au débit du salon, pas à 64 kbit/s.
        for _ in 0..3 {
            p.sur_rapport_reseau(choisi, DRED_COUPEE, 0.0);
        }
        assert_eq!(p.debit_effectif(choisi), 128_000);
        for _ in 0..6 {
            assert!(!p.sur_rapport_reseau(choisi, DRED_COUPEE, 0.0), "ne dépasse pas le salon");
        }
        // Un débit hors de l'échelle se range au cran du dessous.
        assert!(p.suivre_salon(Some(100_000)));
        assert_eq!(p.debit_effectif(choisi), 96_000);
        // Dehors : son réglage revient.
        assert!(p.suivre_salon(None));
        assert_eq!(p.debit_effectif(choisi), 32_000);
        assert_eq!(p.debit_effectif(0), 64_000, "l'automatique revient sous 64 kbit/s");
    }

    /// Un réseau qui avait déjà fait baisser le débit : en entrant dans un
    /// salon HD, on repart de là, et l'on remonte au calme.
    #[test]
    fn un_salon_hd_ne_saute_pas_par_dessus_les_pertes() {
        let mut p = PiloteDebit::new();
        p.auto_bitrate = 32_000;
        assert!(p.suivre_salon(Some(96_000)));
        assert_eq!(p.debit_effectif(0), 32_000);
        for _ in 0..9 {
            p.sur_rapport_reseau(0, DRED_AUTO, 0.0);
        }
        assert_eq!(p.debit_effectif(0), 96_000);
    }

    /// Des pertes engagent la protection — c'est elle qui fait repasser une
    /// voix HD en hybride protégé — et le calme la relâche.
    #[test]
    fn des_pertes_engagent_la_protection_et_le_calme_la_relache() {
        let mut p = PiloteDebit::new();
        p.suivre_salon(Some(128_000));
        assert_eq!(p.dred_effectif(DRED_AUTO), 0);
        assert!(p.sur_rapport_reseau(0, DRED_AUTO, 3.0));
        assert_eq!(p.dred_effectif(DRED_AUTO), ki_voice::DRED_DEFAULT);
        assert_eq!(p.debit_effectif(0), 128_000, "3 % : la protection, pas encore le débit");
        // Relâchée au troisième rapport propre : il en faut deux avant.
        assert!(!p.sur_rapport_reseau(0, DRED_AUTO, 0.0));
        assert!(!p.sur_rapport_reseau(0, DRED_AUTO, 0.0));
        assert!(p.sur_rapport_reseau(0, DRED_AUTO, 0.0));
        assert_eq!(p.dred_effectif(DRED_AUTO), 0);
    }
}
