//! Le changeur de voix sur un enregistrement : un WAV par personnage, et de
//! quoi comparer deux versions du moteur sans se fier qu'à l'oreille.
//!
//! ```text
//! cargo run --release -p ki-voice --example banc-changeur -- essai-brut.wav dossier-de-sortie suffixe
//! ```
//!
//! Aucun son n'est joué. Pour chaque voix :
//! - `hauteur` : l'écart entre la hauteur obtenue et la hauteur demandée, en
//!   centièmes de demi-ton (médiane sur les voyelles) ;
//! - `rugosité` : l'apériodicité médiane des voyelles (0 : lisse) ;
//! - `consonnes` : la ressemblance de la forme des aigus (3 à 14 kHz) des
//!   consonnes avec celles d'origine (1 : intactes) ;
//! - `cœur` : la part d'un cœur de processeur.

use ki_voice::changeur::{Changeur, ReglagesChangeur, PERSONNAGES};
use ki_voice::effects::load_wav_file;
use ki_voice::timbre::yin;

const TAUX: usize = 48_000;
const PAS: usize = 480;
const BLOC: usize = 2048;

fn mediane(mut v: Vec<f32>) -> f32 {
    if v.is_empty() {
        return f32::NAN;
    }
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

fn energie(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32
}

/// La hauteur et l'apériodicité d'un bloc.
fn hauteur(x: &[f32]) -> Option<(f32, f32)> {
    let reduit: Vec<f32> = x.chunks(4).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect();
    yin(&reduit, TAUX as f32 / 4.0, 60.0, 900.0)
}

/// L'énergie par bandes d'un tiers d'octave, de 3 à 14 kHz, en dB.
fn aigus(x: &[f32]) -> Vec<f32> {
    let mut bandes = Vec::new();
    let mut f = 3_000.0f32;
    while f < 14_000.0 {
        // Quelques raies par bande : une seule tomberait dans un creux.
        let mut e = 1e-12;
        for k in 0..8 {
            let hz = f * 2f32.powf(k as f32 / 24.0);
            let w = 2.0 * std::f32::consts::PI * hz / TAUX as f32;
            let (mut re, mut im) = (0f32, 0f32);
            for (i, v) in x.iter().enumerate() {
                let fen = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / x.len() as f32).cos();
                re += v * fen * (w * i as f32).cos();
                im += v * fen * (w * i as f32).sin();
            }
            e += re * re + im * im;
        }
        bandes.push(10.0 * e.log10());
        f *= 2f32.powf(1.0 / 3.0);
    }
    bandes
}

fn correlation(a: &[f32], b: &[f32]) -> f32 {
    let (ma, mb) = (a.iter().sum::<f32>() / a.len() as f32, b.iter().sum::<f32>() / b.len() as f32);
    let (mut p, mut ea, mut eb) = (0.0, 1e-9, 1e-9);
    for (x, y) in a.iter().zip(b) {
        p += (x - ma) * (y - mb);
        ea += (x - ma) * (x - ma);
        eb += (y - mb) * (y - mb);
    }
    p / (ea * eb).max(0.0f32).sqrt()
}

/// Le retard d'un signal sur l'autre, par la corrélation de leurs niveaux
/// (pas de 1 ms, 120 ms au plus), lissés sur 20 ms : plus court, on
/// suivrait les battements de la voix, que le changeur déplace.
fn retard(avant: &[f32], apres: &[f32]) -> usize {
    let niveaux = |x: &[f32]| x.windows(960).step_by(48).map(|c| energie(c).sqrt()).collect::<Vec<f32>>();
    let (a, b) = (niveaux(avant), niveaux(apres));
    if std::env::var_os("KI_BANC_DETAIL").is_some() {
        let c = |d: usize| correlation(&a[..a.len() - d], &b[d..]);
        println!("{:?}", (0..120).step_by(10).map(|d| (d, c(d))).collect::<Vec<_>>());
    }
    (0..120)
        .max_by(|&i, &j| {
            let c = |d: usize| correlation(&a[..a.len() - d], &b[d..]);
            c(i).total_cmp(&c(j))
        })
        .unwrap_or(0)
        * 48
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    anyhow::ensure!(args.len() == 3, "usage : banc-changeur <voix.wav> <dossier> <suffixe>");
    let voix = load_wav_file(&args[0])?;
    std::fs::create_dir_all(&args[1])?;
    println!("{:.1} s de voix", voix.len() as f32 / TAUX as f32);
    println!("{:<12} {:>8} {:>9} {:>10} {:>8} {:>7}", "", "hauteur", "rugosité", "consonnes", "retard", "cœur");

    let nus: [(&str, ReglagesChangeur); 2] = [
        ("Haut +7", ReglagesChangeur { hauteur: 7.0, ..Default::default() }),
        ("Bas -7", ReglagesChangeur { hauteur: -7.0, ..Default::default() }),
    ];
    let garder = ["Ingénieure", "Voix grave", "Enfant", "Géant", "Écureuil", "Spectre", "Démon"];
    let personnages = PERSONNAGES.iter().filter(|(n, _, _)| garder.contains(n)).map(|(n, _, r)| (*n, r()));
    for (nom, r) in nus.into_iter().chain(personnages) {
        let mut sortie = voix.clone();
        let mut c = Changeur::new(r);
        let depart = std::time::Instant::now();
        for trame in sortie.chunks_mut(960) {
            c.traiter_trame(trame);
        }
        let coeur = depart.elapsed().as_secs_f32() / (voix.len() as f32 / TAUX as f32) * 100.0;
        let d = retard(&voix, &sortie);
        let (mut ecarts, mut rugosites, mut consonnes) = (Vec::new(), Vec::new(), Vec::new());
        let mut i = 0;
        while i + BLOC + d <= voix.len() {
            let (a, b) = (&voix[i..i + BLOC], &sortie[i + d..i + d + BLOC]);
            i += PAS;
            if energie(a) < 1e-6 {
                continue;
            }
            match hauteur(a) {
                Some((hz, ap)) if ap < 0.15 => {
                    if let Some((hz2, ap2)) = hauteur(b) {
                        ecarts.push((1200.0 * (hz2 / hz).log2() - 100.0 * r.hauteur).abs());
                        rugosites.push(ap2);
                    }
                }
                Some((_, ap)) if ap > 0.5 => consonnes.push(correlation(&aigus(a), &aigus(b))),
                _ => {}
            }
        }
        println!(
            "{nom:<12} {:>8.0} {:>9.3} {:>10.2} {:>5} ms {:>5.1} %   ({} voyelles, {} consonnes)",
            mediane(ecarts.clone()),
            mediane(rugosites),
            mediane(consonnes.clone()),
            d / 48,
            coeur,
            ecarts.len(),
            consonnes.len()
        );
        let fichier = nom.replace(' ', "-").replace('+', "p").to_lowercase();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: TAUX as u32,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(format!("{}/{fichier}-{}.wav", args[1], args[2]), spec)?;
        for s in &sortie {
            w.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16)?;
        }
        w.finalize()?;
    }
    Ok(())
}
