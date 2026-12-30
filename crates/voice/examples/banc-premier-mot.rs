//! Le banc du premier mot : passe des WAV mono à 48 kHz dans la détection de
//! la voix, réglée comme par défaut, et dit combien de parole précède chaque
//! ouverture du micro — ce que les autres n'entendent pas sans amorce — puis
//! ce qui en manque encore avec elle.
//!
//! ```text
//! cargo run --release -p ki-voice --example banc-premier-mot -- voix.wav...
//! ```

use ki_voice::amorce::Amorce;
use ki_voice::effects::load_wav_file;
use ki_voice::parole::{maintien_trames, Decision, Parole};
use ki_voice::silero::Silero;
use ki_voice::FRAME_SAMPLES;

/// Le niveau d'une tranche de 5 ms, en dB.
fn niveau(t: &[f32]) -> f32 {
    10.0 * (t.iter().map(|s| s * s).sum::<f32>() / t.len() as f32 + 1e-9).log10()
}

fn main() -> anyhow::Result<()> {
    let mut pertes: Vec<f32> = Vec::new();
    let (mut entree, mut sortie) = (0usize, 0usize);
    for chemin in std::env::args().skip(1) {
        let x = load_wav_file(std::path::Path::new(&chemin))?;
        // Une demi-seconde de silence devant : le micro part fermé.
        let mut son = vec![0f32; 24_000];
        son.extend(&x);
        let tranches: Vec<f32> = son.as_chunks::<240>().0.iter().map(|t| niveau(t)).collect();
        let mut triees = tranches.clone();
        triees.sort_by(f32::total_cmp);
        let haut = triees[triees.len() * 9 / 10];
        // Une tranche porte de la voix à moins de 35 dB sous les plus fortes.
        let voix = |i: usize| tranches[i] > haut - 35.0;
        let mut amorce = Amorce::new();
        let (mut vad, mut decision, mut ouvert) = (Silero::new()?, Decision::new(), false);
        for (n, trame) in son.as_chunks::<FRAME_SAMPLES>().0.iter().enumerate() {
            vad.traiter(trame);
            let parole = Parole::Neuronale { p: vad.derniere(), sens: 0.5, niveau: 0.0, garde: 0.0 };
            let part = decision.trame(parole, true, maintien_trames(400));
            if part && !ouvert {
                // Remonter la voix, sans s'arrêter aux trous de 40 ms (une
                // occlusive en a).
                let (debut, mut i, mut premier, mut trou) = (n * 4, n * 4, n * 4, 0);
                while i > 0 && trou < 8 {
                    i -= 1;
                    if voix(i) { (premier, trou) = (i, 0) } else { trou += 1 }
                }
                pertes.push((debut - premier) as f32 * 5.0);
            }
            ouvert = part;
            let mut t = *trame;
            entree += part as usize;
            sortie += amorce.trame(&mut t, part) as usize;
        }
    }
    pertes.sort_by(f32::total_cmp);
    let q = |p: f32| pertes[((pertes.len() - 1) as f32 * p) as usize];
    println!("{} ouvertures ; perdu avant l'ouverture : médiane {} ms, 75 % {} ms, 90 % {} ms, 95 % {} ms, pire {} ms",
        pertes.len(), q(0.5), q(0.75), q(0.9), q(0.95), q(1.0));
    println!("avec l'amorce : {} ouvertures sur {} encore entamées ; {} trames parties contre {}",
        pertes.iter().filter(|p| **p > 160.0).count(), pertes.len(), sortie, entree);
    Ok(())
}
