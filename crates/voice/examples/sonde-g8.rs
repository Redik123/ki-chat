//! Ce que la page Casque voit de la Sound Blaster G8, **en lecture seule**.
//!
//! ```text
//! cargo run -p ki-voice --example sonde-g8
//! cargo run -p ki-voice --example sonde-g8 -- essai    (change tout, vérifie, remet tout)
//! cargo run -p ki-voice --example sonde-g8 -- prise    (l'autre prise, puis retour)
//! cargo run -p ki-voice --example sonde-g8 -- scout    (Scout Mode, puis retour)
//! cargo run -p ki-voice --example sonde-g8 -- direct   (allume Direct Mode puis l'éteint : le son coupe)
//! ```

use std::time::{Duration, Instant};

use ki_voice::g8::{self, EtatG8, Ordre, Prise, G8};

/// Le temps qu'un relevé complet passe après le dernier geste.
const RELEVE: Duration = Duration::from_millis(2600);

/// L'état une fois la carte relue, la page tenue ouverte.
fn relu(carte: &G8, delai: Duration) -> EtatG8 {
    let debut = Instant::now();
    while debut.elapsed() < delai {
        carte.tenir_eveillee();
        std::thread::sleep(Duration::from_millis(20));
    }
    carte.etat()
}

/// Change tous les réglages, vérifie que la carte les a pris, les remet.
fn essai(carte: &G8, avant: &EtatG8) -> bool {
    let effets = [
        g8::SURROUND, g8::CRYSTALIZER, g8::BASSES, g8::VOLUME_AUTO, g8::DIALOGUES,
        g8::BRUIT_MICRO, g8::VOLUME_AUTO_MICRO, g8::ECHO_MICRO,
    ];
    let mut reglages: Vec<_> = effets.iter().map(|e| (e.marche, true)).collect();
    reglages.extend(effets.iter().filter_map(|e| e.force).map(|r| (r, false)));
    reglages.push((g8::EGALISEUR, true));
    reglages.extend((0..10).map(|i| (g8::bande(i), false)));
    let ancien = |r| avant.valeur(r).unwrap_or(0.0);
    let autre = |r, bascule: bool| {
        let v = ancien(r);
        if bascule { 1.0 - v } else if v > 0.5 { v - 0.1 } else { v + 0.1 }
    };
    let compte = |e: &EtatG8, voulu: &dyn Fn(g8::Reglage, bool) -> f32| {
        reglages.iter().filter(|(r, b)| e.valeur(*r).is_some_and(|v| (v - voulu(*r, *b)).abs() < 0.001)).count()
    };

    for (r, b) in &reglages {
        carte.ordonner(Ordre::Regler(*r, autre(*r, *b)));
    }
    let e = relu(carte, RELEVE);
    let pris = compte(&e, &autre);
    println!("changés : {pris}/{} · prise {:?} · Scout {:?} · erreur {:?}", reglages.len(), e.prise, e.scout, e.erreur);
    let mut bon = pris == reglages.len() && e.erreur.is_none();

    for (r, _) in &reglages {
        carte.ordonner(Ordre::Regler(*r, ancien(*r)));
    }
    let e = relu(carte, RELEVE);
    let remis = compte(&e, &|r, _| ancien(r));
    println!("remis   : {remis}/{} · prise {:?} · Scout {:?} · erreur {:?}", reglages.len(), e.prise, e.scout, e.erreur);
    bon &= remis == reglages.len() && e.prise == avant.prise && e.erreur.is_none();
    bon
}

/// Ce qui diffère entre deux relevés, réglage par réglage.
fn ecarts(a: &EtatG8, b: &EtatG8) -> String {
    let (a, b) = (format!("{a:#?}"), format!("{b:#?}"));
    let (a, b): (Vec<_>, Vec<_>) = (a.lines().collect(), b.lines().collect());
    let neuf = |x: &[&str], y: &[&str]| x.iter().filter(|l| !y.contains(l)).map(|l| l.trim().to_string()).collect::<Vec<_>>();
    format!("avant {:?} · après {:?}", neuf(&a, &b), neuf(&b, &a))
}

/// Scout Mode allumé, puis éteint : ce que la carte change toute seule.
fn scout(carte: &G8, avant: &EtatG8) -> bool {
    carte.ordonner(Ordre::Scout(true));
    let allume = relu(carte, RELEVE);
    montrer(&allume);
    carte.ordonner(Ordre::Scout(false));
    let eteint = relu(carte, RELEVE);
    let mut rendu = eteint;
    rendu.scout = avant.scout;
    println!("Scout éteint, réglages rendus : {}", rendu == *avant);
    allume.scout == Some(true) && rendu == *avant
}

/// L'autre prise, puis retour : la carte garde un jeu de réglages par prise,
/// et rend celui d'avant.
fn prise(carte: &G8, avant: &EtatG8) -> bool {
    let Some(depart) = avant.prise else { return false };
    let autre = if depart == Prise::Casque { Prise::Enceintes } else { Prise::Casque };
    carte.ordonner(Ordre::Prise(autre));
    let la_bas = relu(carte, RELEVE);
    println!("{autre:?} : la carte dit {:?}", la_bas.prise);
    montrer(&la_bas);
    carte.ordonner(Ordre::Prise(depart));
    let retour = relu(carte, RELEVE);
    println!("{depart:?} : la carte dit {:?}, réglages rendus : {} {}", retour.prise, retour == *avant, ecarts(avant, &retour));
    la_bas.prise == Some(autre) && retour == *avant
}

/// Direct Mode allumé, puis remis : la carte redémarre à chaque fois.
fn direct(carte: &G8, avant: &EtatG8) -> bool {
    let depart = avant.direct == Some(true);
    let mut bon = true;
    for voulu in [!depart, depart] {
        carte.ordonner(Ordre::Direct(voulu));
        let debut = Instant::now();
        let mut e = relu(carte, Duration::from_millis(300));
        while (e.redemarre || !e.lue()) && debut.elapsed() < Duration::from_secs(12) {
            e = relu(carte, Duration::from_millis(50));
        }
        println!("Direct Mode {voulu} : la carte dit {:?}, revenue en {} ms", e.direct, debut.elapsed().as_millis());
        bon &= e.lue() && e.direct == Some(voulu);
    }
    bon
}

fn main() {
    let carte = G8::globale();
    let debut = Instant::now();
    let mut e = carte.etat();
    while !e.lue() && debut.elapsed().as_secs() < 5 {
        carte.tenir_eveillee();
        std::thread::sleep(Duration::from_millis(20));
        e = carte.etat();
    }
    if !e.lue() {
        println!("pas de G8, ou elle ne répond pas (présente : {})", e.presente);
        return;
    }
    println!("relevée en {} ms · prise {:?} · Direct Mode {:?}", debut.elapsed().as_millis(), e.prise, e.direct);
    montrer(&e);
    let bon = match std::env::args().nth(1).as_deref() {
        Some("essai") => essai(carte, &e),
        Some("prise") => prise(carte, &e),
        Some("scout") => scout(carte, &e),
        Some("direct") => direct(carte, &e),
        _ => return,
    };
    println!("{}", if bon { "tout est bon" } else { "ÉCHEC" });
    std::process::exit(!bon as i32);
}

fn montrer(e: &EtatG8) {
    for (nom, effet) in [
        ("surround", g8::SURROUND),
        ("crystalizer", g8::CRYSTALIZER),
        ("basses", g8::BASSES),
        ("volume auto", g8::VOLUME_AUTO),
        ("dialogues", g8::DIALOGUES),
        ("bruit du micro", g8::BRUIT_MICRO),
        ("volume auto du micro", g8::VOLUME_AUTO_MICRO),
        ("écho du micro", g8::ECHO_MICRO),
    ] {
        let force = effet.force.and_then(|r| e.valeur(r)).map(|v| format!(" à {:.0} %", v * 100.0)).unwrap_or_default();
        println!("  {nom} : {}{force}", if e.allume(effet.marche) { "allumé" } else { "éteint" });
    }
    let bandes: Vec<_> = (0..10).map(|i| format!("{:+.0}", e.valeur(g8::bande(i)).unwrap_or(0.0))).collect();
    println!("  égaliseur : {} [{}]", if e.allume(g8::EGALISEUR) { "allumé" } else { "éteint" }, bandes.join(" "));
}
