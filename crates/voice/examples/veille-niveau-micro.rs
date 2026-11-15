//! Le niveau du micro de Windows, relevé quatre fois par seconde pendant N
//! secondes, chaque changement daté : pour voir si un autre programme le
//! modifie — le contrôle automatique du gain d'une voix de jeu ou d'un
//! logiciel de carte son. **En lecture seule** : rien n'est réglé.
//!
//! ```text
//! cargo run -p ki-voice --example veille-niveau-micro -- [secondes] [nom du micro]
//! ```

use std::time::{Duration, Instant};

use ki_voice::materiel::{Materiel, Ordre};

fn main() {
    let secondes: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(60);
    let m = Materiel::global();
    m.ordonner(Ordre::Suivre { entree: std::env::args().nth(2), sortie: None });
    let debut = Instant::now();
    let mut avant: Option<f32> = None;
    while debut.elapsed().as_secs() < secondes {
        m.tenir_eveille();
        let e = m.etat();
        if let Some(v) = &e.entree {
            if avant.is_none_or(|a| (a - v.scalaire).abs() > 0.001) {
                println!(
                    "{:>7.1} s  {} : {:.0} % ({:+.1} dB)",
                    debut.elapsed().as_secs_f32(),
                    e.entree_nom.as_deref().unwrap_or("?"),
                    v.scalaire * 100.0,
                    v.db
                );
                avant = Some(v.scalaire);
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}
