//! Les dates d'une soirée : « ce soir à 21 h », « dans 2 h », et l'inverse —
//! un jour et une heure choisis, dans l'heure de ce PC, en un instant précis.
//!
//! Tout prend le fuseau de l'instant qu'on lui donne : l'appli passe l'heure
//! d'ici, les essais un fuseau qui change d'heure.

use chrono::{DateTime, Datelike, Days, Duration, LocalResult, NaiveDate, Offset, TimeZone, Timelike};

/// Avant cette heure-là, on est encore la nuit d'avant : « ce soir, 0 h 30 »
/// se passe demain.
const FIN_DE_NUIT: u32 = 5;
/// Les jours proposés, aujourd'hui compris.
const JOURS: u8 = 7;

const NOMS: [&str; 7] = ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"];
const MOIS: [&str; 12] = [
    "janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre",
    "décembre",
];

pub fn millis<Tz: TimeZone>(t: &DateTime<Tz>) -> u64 {
    t.timestamp_millis().max(0) as u64
}

/// L'instant `ms`, dans le fuseau de `maintenant`.
pub fn ici<Tz: TimeZone>(ms: u64, maintenant: &DateTime<Tz>) -> DateTime<Tz> {
    let ms = i64::try_from(ms).unwrap_or(i64::MAX);
    maintenant.timezone().timestamp_millis_opt(ms).single().unwrap_or_else(|| maintenant.clone())
}

/// « 21 h », « 21 h 05 ».
pub fn heure(h: u32, m: u32) -> String {
    if m == 0 {
        format!("{h} h")
    } else {
        format!("{h} h {m:02}")
    }
}

/// L'heure d'un instant.
pub fn a_quelle_heure<Tz: TimeZone>(t: &DateTime<Tz>) -> String {
    heure(t.hour(), t.minute())
}

/// « samedi 2 janvier ».
fn jour_en_mots(jour: NaiveDate) -> String {
    let quantieme = if jour.day() == 1 { "1er".to_string() } else { jour.day().to_string() };
    format!("{} {quantieme} {}", nom_du_jour(jour), MOIS[jour.month0() as usize])
}

pub fn nom_du_jour(jour: NaiveDate) -> &'static str {
    NOMS[jour.weekday().num_days_from_monday() as usize]
}

/// Le jour où `t` se passe, comme on le dit : « ce soir », « cette nuit »,
/// « demain », « samedi 2 janvier ».
pub fn quel_jour<Tz: TimeZone>(t: &DateTime<Tz>, maintenant: &DateTime<Tz>) -> String {
    let (jour, auj) = (t.date_naive(), maintenant.date_naive());
    let ecart = (jour - auj).num_days();
    let nuit = t.hour() < FIN_DE_NUIT;
    match ecart {
        0 if nuit => "cette nuit".into(),
        0 if t.hour() >= 18 => "ce soir".into(),
        0 => "aujourd'hui".into(),
        1 if nuit && maintenant.hour() >= FIN_DE_NUIT => "cette nuit".into(),
        1 => "demain".into(),
        -1 => "hier".into(),
        _ => jour_en_mots(jour),
    }
}

/// « ce soir à 21 h ».
pub fn quand<Tz: TimeZone>(t: &DateTime<Tz>, maintenant: &DateTime<Tz>) -> String {
    format!("{} à {}", quel_jour(t, maintenant), a_quelle_heure(t))
}

/// « dans 2 h », « dans 1 h 20 », « dans 3 jours » ; passé, « depuis 12 min ».
pub fn dans(quand: u64, maintenant: u64) -> String {
    // À la minute la plus proche : à 20 h 00 min 02 s, 21 h est dans une heure.
    let minutes = (quand.abs_diff(maintenant) + 30_000) / 60_000;
    if minutes == 0 {
        return "maintenant".into();
    }
    let mot = if quand > maintenant { "dans" } else { "depuis" };
    let combien = match minutes {
        ..60 => format!("{minutes} min"),
        60..1440 => heure((minutes / 60) as u32, (minutes % 60) as u32),
        _ if minutes / 1440 == 1 => "1 jour".into(),
        _ => format!("{} jours", minutes / 1440),
    };
    format!("{mot} {combien}")
}

/// Combien de temps : « 3 h 38 », « 42 min ».
pub fn duree(secondes: u64) -> String {
    match secondes / 60 {
        m @ ..60 => format!("{} min", m.max(1)),
        m => heure((m / 60) as u32, (m % 60) as u32),
    }
}

/// L'heure tapée : « 21 », « 21h », « 21 h 30 », « 21:30 », « 2130 ».
pub fn lire_l_heure(texte: &str) -> Option<(u32, u32)> {
    let texte: String = texte.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    let (h, m) = match texte.split_once(['h', ':', '.']) {
        Some((h, "")) => (h, "0"),
        Some((h, m)) => (h, m),
        None if texte.len() == 4 && texte.is_ascii() => texte.split_at(2),
        None => (texte.as_str(), "0"),
    };
    let nombre = |s: &str| (s.len() <= 2 && s.chars().all(|c| c.is_ascii_digit())).then(|| s.parse::<u32>().ok())?;
    let (h, m) = (nombre(h)?, nombre(m)?);
    (h < 24 && m < 60).then_some((h, m))
}

/// L'instant d'un choix : `jour` compte à partir d'aujourd'hui. Une heure de
/// la nuit suit la soirée du jour choisi — sauf s'il est minuit passé et
/// qu'elle est encore à venir.
///
/// Une heure que le changement d'heure saute glisse à la suivante ; une heure
/// qu'il répète est la première des deux.
pub fn instant<Tz: TimeZone>(maintenant: &DateTime<Tz>, jour: u8, (h, m): (u32, u32)) -> Option<DateTime<Tz>> {
    let auj = maintenant.date_naive();
    let encore_cette_nuit =
        jour == 0 && maintenant.hour() < FIN_DE_NUIT && (h, m) >= (maintenant.hour(), maintenant.minute());
    let lendemain = u64::from(h < FIN_DE_NUIT && !encore_cette_nuit);
    let voulu = auj.checked_add_days(Days::new(u64::from(jour) + lendemain))?.and_hms_opt(h, m, 0)?;
    let fuseau = maintenant.timezone();
    match fuseau.from_local_datetime(&voulu) {
        LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => Some(t),
        LocalResult::None => fuseau.from_local_datetime(&(voulu + Duration::hours(1))).earliest(),
    }
}

/// Le choix qui mène à `t`, s'il est de ceux qu'on propose.
pub fn choix<Tz: TimeZone>(t: &DateTime<Tz>, maintenant: &DateTime<Tz>) -> Option<(u8, (u32, u32))> {
    let hm = (t.hour(), t.minute());
    (0..JOURS).map(|jour| (jour, hm)).find(|(jour, hm)| instant(maintenant, *jour, *hm).as_ref() == Some(t))
}

/// Les jours à proposer : aujourd'hui, demain, puis leur nom.
pub fn jours<Tz: TimeZone>(maintenant: &DateTime<Tz>) -> Vec<(u8, String)> {
    let auj = maintenant.date_naive();
    (0..JOURS)
        .map(|n| {
            let nom = match n {
                0 => "Aujourd'hui".into(),
                1 => "Demain".into(),
                _ => majuscule(nom_du_jour(auj + Days::new(u64::from(n)))),
            };
            (n, nom)
        })
        .collect()
}

/// Ce qu'on propose d'abord : 21 h ce soir, ou la prochaine demi-heure qui
/// laisse le temps d'arriver.
pub fn proposee<Tz: TimeZone>(maintenant: &DateTime<Tz>) -> (u32, u32) {
    let minutes = maintenant.hour() * 60 + maintenant.minute();
    if (FIN_DE_NUIT * 60..20 * 60 + 30).contains(&minutes) {
        return (21, 0);
    }
    let arrondie = (minutes + 30).div_ceil(30) * 30 % 1440;
    (arrondie / 60, arrondie % 60)
}

/// Le décalage de l'instant avec UTC, en minutes : celui de ce jour-là.
pub fn decalage<Tz: TimeZone>(t: &DateTime<Tz>) -> i32 {
    t.offset().fix().local_minus_utc() / 60
}

pub fn majuscule(texte: &str) -> String {
    let mut lettres = texte.chars();
    lettres.next().map_or(String::new(), |l| l.to_uppercase().chain(lettres).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, NaiveDateTime, Utc};

    /// L'heure de Paris en 2027 : l'été du 28 mars au 31 octobre, à 1 h UTC.
    #[derive(Clone, Copy, Debug)]
    struct Paris;

    impl Paris {
        fn ecart(utc: NaiveDateTime) -> FixedOffset {
            let le = |mois, jour| NaiveDate::from_ymd_opt(2027, mois, jour).unwrap().and_hms_opt(1, 0, 0).unwrap();
            let ete = le(3, 28) <= utc && utc < le(10, 31);
            FixedOffset::east_opt(if ete { 7200 } else { 3600 }).unwrap()
        }
    }

    impl TimeZone for Paris {
        type Offset = FixedOffset;
        fn from_offset(_: &FixedOffset) -> Self {
            Paris
        }
        fn offset_from_local_date(&self, d: &NaiveDate) -> LocalResult<FixedOffset> {
            self.offset_from_local_datetime(&d.and_hms_opt(12, 0, 0).unwrap())
        }
        fn offset_from_local_datetime(&self, d: &NaiveDateTime) -> LocalResult<FixedOffset> {
            let possible: Vec<_> = [7200, 3600]
                .map(|s| FixedOffset::east_opt(s).unwrap())
                .into_iter()
                .filter(|o| Paris::ecart(*d - *o) == *o)
                .collect();
            match possible[..] {
                [] => LocalResult::None,
                [un] => LocalResult::Single(un),
                [un, deux, ..] => LocalResult::Ambiguous(un, deux),
            }
        }
        fn offset_from_utc_date(&self, d: &NaiveDate) -> FixedOffset {
            Paris::ecart(d.and_hms_opt(12, 0, 0).unwrap())
        }
        fn offset_from_utc_datetime(&self, d: &NaiveDateTime) -> FixedOffset {
            Paris::ecart(*d)
        }
    }

    fn le(mois: u32, jour: u32, h: u32, m: u32) -> DateTime<Paris> {
        Paris.with_ymd_and_hms(2027, mois, jour, h, m, 0).unwrap()
    }

    #[test]
    fn l_heure_se_tape_comme_on_veut() {
        for (tape, lu) in [("21", (21, 0)), ("21h", (21, 0)), ("21 h 30", (21, 30)), ("21:05", (21, 5)), ("2130", (21, 30)), ("0h30", (0, 30)), ("9", (9, 0))] {
            assert_eq!(lire_l_heure(tape), Some(lu), "{tape}");
        }
        for tape in ["", "h", "24", "21h60", "ce soir", "-1", "213", "é1h2", "99999999999", "éé"] {
            assert_eq!(lire_l_heure(tape), None, "{tape}");
        }
    }

    #[test]
    fn la_nuit_appartient_a_la_soiree() {
        let soir = le(1, 1, 21, 40);
        assert_eq!(instant(&soir, 0, (0, 30)), Some(le(1, 2, 0, 30)));
        assert_eq!(instant(&soir, 1, (0, 30)), Some(le(1, 3, 0, 30)));
        assert_eq!(instant(&soir, 0, (22, 0)), Some(le(1, 1, 22, 0)));
        // Minuit passé, « aujourd'hui, 1 h » est dans une demi-heure ; et
        // « 0 h 15 », la nuit prochaine.
        let nuit = le(1, 2, 0, 30);
        assert_eq!(instant(&nuit, 0, (1, 0)), Some(le(1, 2, 1, 0)));
        assert_eq!(instant(&nuit, 0, (0, 15)), Some(le(1, 3, 0, 15)));
        assert_eq!(instant(&nuit, 0, (21, 0)), Some(le(1, 2, 21, 0)));
        // Et l'on retrouve le choix d'un instant.
        for t in [le(1, 1, 22, 0), le(1, 2, 0, 30), le(1, 5, 19, 15)] {
            let (jour, hm) = choix(&t, &soir).unwrap();
            assert_eq!(instant(&soir, jour, hm), Some(t));
        }
        assert_eq!(choix(&le(1, 20, 21, 0), &soir), None);
    }

    /// 21 h reste 21 h d'un côté à l'autre d'un changement d'heure ; l'heure
    /// sautée glisse, l'heure répétée est la première.
    #[test]
    fn le_changement_d_heure_ne_decale_pas_la_soiree() {
        let veille = le(3, 27, 20, 0);
        let lendemain = instant(&veille, 1, (21, 0)).unwrap();
        assert_eq!((lendemain.hour(), decalage(&lendemain), decalage(&veille)), (21, 120, 60));
        assert_eq!((lendemain - veille).num_hours(), 24);
        assert_eq!(dans(millis(&lendemain), millis(&veille)), "dans 1 jour");
        assert_eq!(quand(&lendemain, &veille), "demain à 21 h");
        // 2 h 30 n'existe pas cette nuit-là.
        assert_eq!(a_quelle_heure(&instant(&veille, 0, (2, 30)).unwrap()), "3 h 30");
        // Le 31 octobre, 2 h 30 vient deux fois.
        let double = instant(&le(10, 30, 20, 0), 0, (2, 30)).unwrap();
        assert_eq!(double.with_timezone(&Utc).to_rfc3339(), "2027-10-31T00:30:00+00:00");
    }

    #[test]
    fn les_dates_se_disent_comme_on_parle() {
        let soir = le(1, 1, 19, 0);
        for (t, dit) in [
            (le(1, 1, 21, 0), "ce soir à 21 h"),
            (le(1, 1, 14, 5), "aujourd'hui à 14 h 05"),
            (le(1, 2, 0, 30), "cette nuit à 0 h 30"),
            (le(1, 2, 21, 0), "demain à 21 h"),
            (le(1, 3, 0, 30), "dimanche 3 janvier à 0 h 30"),
            (le(1, 5, 21, 0), "mardi 5 janvier à 21 h"),
        ] {
            assert_eq!(quand(&t, &soir), dit);
        }
        assert_eq!(quand(&le(1, 1, 21, 0), &le(1, 2, 9, 0)), "hier à 21 h");
        // Un autre fuseau lit le même instant à son heure.
        let ailleurs = FixedOffset::west_opt(5 * 3600).unwrap();
        let la_bas = soir.with_timezone(&ailleurs);
        assert_eq!(quand(&ici(millis(&le(1, 1, 21, 0)), &la_bas), &la_bas), "aujourd'hui à 15 h");
        assert_eq!(jours(&soir)[..3], [(0, "Aujourd'hui".into()), (1, "Demain".into()), (2, "Dimanche".to_string())]);
    }

    #[test]
    fn les_durees_se_lisent_d_un_coup() {
        let min = 60_000;
        for (ecart, dit) in [(120, "dans 2 h"), (80, "dans 1 h 20"), (15, "dans 15 min"), (3 * 1440, "dans 3 jours")] {
            assert_eq!(dans(1_000 * min + ecart * min, 1_000 * min), dit);
        }
        assert_eq!(dans(2 * 3_600_000, 2_000), "dans 2 h", "à deux secondes près");
        assert_eq!(dans(min, 13 * min), "depuis 12 min");
        assert_eq!(dans(min, min + 9_000), "maintenant");
        assert_eq!((duree(13_080), duree(2_520), duree(5)), ("3 h 38".into(), "42 min".into(), "1 min".into()));
    }

    #[test]
    fn l_heure_proposee_laisse_le_temps_de_venir() {
        for (t, hm) in [((14, 0), (21, 0)), ((20, 29), (21, 0)), ((20, 40), (21, 30)), ((22, 0), (22, 30)), ((23, 20), (0, 0)), ((0, 10), (1, 0))] {
            let maintenant = le(1, 1, t.0, t.1);
            assert_eq!(proposee(&maintenant), hm, "à {t:?}");
            assert!(instant(&maintenant, 0, hm).unwrap() > maintenant);
        }
    }
}
