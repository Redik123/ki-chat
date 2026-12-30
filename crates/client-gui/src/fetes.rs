//! Le passage à la nouvelle année : le compte à rebours du 31 décembre et
//! l'heure du feu d'artifice.
//!
//! Des fonctions du seul calendrier, à l'heure de la machine. Rien ne
//! s'affiche ici (voir `decor` et `apparence`).

use chrono::{Datelike, NaiveDateTime, Timelike};

/// L'heure locale. En développement, `KI_ESSAI_HEURE=2026-12-31T23:59:50`
/// fait partir l'horloge de là : le Nouvel an ne s'essaie pas autrement.
pub(crate) fn maintenant() -> NaiveDateTime {
    #[cfg(debug_assertions)]
    {
        use std::sync::OnceLock;
        use std::time::Instant;
        static ESSAI: OnceLock<Option<(NaiveDateTime, Instant)>> = OnceLock::new();
        let depart = ESSAI.get_or_init(|| {
            let voulue = std::env::var("KI_ESSAI_HEURE").ok()?;
            Some((voulue.parse().ok()?, Instant::now()))
        });
        if let Some((heure, depuis)) = depart {
            return *heure + depuis.elapsed();
        }
    }
    chrono::Local::now().naive_local()
}

/// Où l'on en est du passage à l'année suivante.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Passage {
    /// Un jour comme un autre.
    Loin,
    /// Le 31 décembre au soir : il reste tant de secondes avant `annee`.
    Attente { annee: i32, secondes: u32 },
    /// Le 1er janvier d'`annee`, depuis tant de secondes.
    Passe { annee: i32, secondes: u32 },
}

/// L'heure où le compte à rebours se montre, le 31 décembre.
const SOIR: u32 = 18;
const JOUR: u32 = 24 * 3600;

pub(crate) fn passage(t: NaiveDateTime) -> Passage {
    let ecoulees = t.num_seconds_from_midnight();
    match (t.month(), t.day()) {
        (12, 31) if t.hour() >= SOIR => Passage::Attente { annee: t.year() + 1, secondes: JOUR - ecoulees },
        (1, 1) => Passage::Passe { annee: t.year(), secondes: ecoulees },
        _ => Passage::Loin,
    }
}

/// Le feu d'artifice part-il ? À minuit, ou dans les cinq minutes pour qui
/// n'avait pas ki-chat sous les yeux — une seule fois par an (`tire` :
/// l'année du dernier).
pub(crate) fn feu_a_tirer(passage: Passage, tire: i32) -> Option<i32> {
    match passage {
        Passage::Passe { annee, secondes } if secondes < 300 && annee != tire => Some(annee),
        _ => None,
    }
}

/// Le reste à attendre, en mots : à la minute de loin, à la seconde dans la
/// dernière heure.
pub(crate) fn reste_en_mots(secondes: u32) -> String {
    let (h, m, s) = (secondes / 3600, secondes % 3600 / 60, secondes % 60);
    if h > 0 {
        format!("{h} h {m:02}")
    } else if m > 0 {
        format!("{m} min {s:02}")
    } else {
        format!("{s} s")
    }
}

/// Dans combien de temps ce texte change : de quoi ne pas redessiner entre
/// deux.
pub(crate) fn prochain_changement(secondes: u32) -> std::time::Duration {
    let attente = if secondes > 3600 { secondes % 60 + 1 } else { 1 };
    std::time::Duration::from_secs(u64::from(attente))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heure(texte: &str) -> NaiveDateTime {
        texte.parse().unwrap()
    }

    #[test]
    fn le_compte_a_rebours_commence_le_soir_et_finit_a_minuit() {
        assert_eq!(passage(heure("2026-12-31T17:59:59")), Passage::Loin);
        assert_eq!(passage(heure("2026-12-31T18:00:00")), Passage::Attente { annee: 2027, secondes: 6 * 3600 });
        assert_eq!(passage(heure("2026-12-31T23:59:59")), Passage::Attente { annee: 2027, secondes: 1 });
        assert_eq!(passage(heure("2027-01-01T00:00:00")), Passage::Passe { annee: 2027, secondes: 0 });
        assert_eq!(passage(heure("2027-01-02T00:00:00")), Passage::Loin);
        assert_eq!(passage(heure("2026-12-30T23:00:00")), Passage::Loin);
    }

    #[test]
    fn le_feu_part_une_fois_a_minuit() {
        let a = |t: &str, tire| feu_a_tirer(passage(heure(t)), tire);
        assert_eq!(a("2026-12-31T23:59:59", 0), None);
        assert_eq!(a("2027-01-01T00:00:00", 2026), Some(2027));
        assert_eq!(a("2027-01-01T00:00:03", 2027), None, "déjà tiré");
        assert_eq!(a("2027-01-01T00:04:59", 0), Some(2027), "de retour devant ki-chat");
        assert_eq!(a("2027-01-01T00:05:00", 0), None, "trop tard");
    }

    #[test]
    fn le_reste_se_lit_et_ne_reveille_que_quand_il_change() {
        assert_eq!(reste_en_mots(6 * 3600), "6 h 00");
        assert_eq!(reste_en_mots(3 * 3600 + 12 * 60 + 40), "3 h 12");
        assert_eq!(reste_en_mots(12 * 60 + 5), "12 min 05");
        assert_eq!(reste_en_mots(9), "9 s");
        assert_eq!(prochain_changement(3 * 3600 + 40).as_secs(), 41);
        assert_eq!(prochain_changement(600).as_secs(), 1);
    }
}
