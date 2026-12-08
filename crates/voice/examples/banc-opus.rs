//! Ce que l'encodeur Opus fait d'une voix selon le débit et le mode : la
//! part des trames en SILK, en hybride et en CELT, le débit réellement
//! produit, et l'écart de spectre entre la voix d'origine et la voix
//! décodée. Rien ne se joue : les voix décodées sont écrites en WAV, à
//! écouter soi-même.
//!
//! ```text
//! cargo run --release -p ki-voice --example banc-opus -- essai-brut.wav [dossier de sortie]
//! ```
//!
//! Le WAV : une voix mono 48 kHz, par exemple l'essai « Enregistrer 5 s »
//! de la page Casque (`essai-brut.wav`). Les voix décodées vont dans
//! `target/diag/opus/` par défaut, toutes au même volume que l'original.

use ki_opus as opus;
use ki_voice::effects::{ecrire_wav, load_wav_file};
use realfft::RealFftPlanner;

const TRAME: usize = 960;

/// Une façon d'encoder : ce que fait l'émetteur, et ses variantes.
struct Facon {
    nom: &'static str,
    application: opus::Application,
    fec: bool,
    /// La perte annoncée à l'encodeur, en % : l'émetteur annonce 10.
    perte: i32,
}

const FACONS: [Facon; 5] = [
    Facon { nom: "voip-fec", application: opus::Application::Voip, fec: true, perte: 10 },
    Facon { nom: "voip-fec-0", application: opus::Application::Voip, fec: true, perte: 0 },
    Facon { nom: "voip", application: opus::Application::Voip, fec: false, perte: 10 },
    Facon { nom: "audio-fec", application: opus::Application::Audio, fec: true, perte: 10 },
    Facon { nom: "audio", application: opus::Application::Audio, fec: false, perte: 10 },
];

const DEBITS: [i32; 5] = [32_000, 48_000, 64_000, 96_000, 128_000];

/// Le mode et la bande d'une trame Opus, lus dans son premier octet (RFC
/// 6716, 3.1).
fn mode_et_bande(toc: u8) -> (&'static str, &'static str) {
    let config = toc >> 3;
    match config {
        0..=3 => ("silk", "étroite"),
        4..=7 => ("silk", "moyenne"),
        8..=11 => ("silk", "large"),
        12..=13 => ("hybride", "super-large"),
        14..=15 => ("hybride", "pleine"),
        16..=19 => ("celt", "étroite"),
        20..=23 => ("celt", "large"),
        24..=27 => ("celt", "super-large"),
        _ => ("celt", "pleine"),
    }
}

/// Le retard de la voix décodée sur l'original, en échantillons : celui
/// qui maximise la corrélation sur la partie la plus forte.
fn retard(original: &[f32], decode: &[f32]) -> usize {
    let n = original.len().min(decode.len()).saturating_sub(2000);
    (0..1500)
        .max_by(|&a, &b| {
            let c = |d: usize| -> f64 {
                (0..n).step_by(3).map(|i| original[i] as f64 * decode[i + d] as f64).sum()
            };
            c(a).total_cmp(&c(b))
        })
        .unwrap_or(0)
}

/// Les bornes des bandes de mesure (tiers d'octave, 100 Hz à 20 kHz).
fn bandes() -> Vec<(f32, f32)> {
    let mut v = Vec::new();
    let mut centre = 100.0f32;
    while centre <= 20_000.0 {
        let k = 2f32.powf(1.0 / 6.0);
        v.push((centre / k, (centre * k).min(23_999.0)));
        centre *= 2f32.powf(1.0 / 3.0);
    }
    v
}

/// L'écart de spectre moyen trame par trame, en dB, sous et au-dessus de
/// 4 kHz : seules comptent les trames de voix, et dans chacune les bandes
/// à moins de 50 dB de la plus forte (le fond de silence n'a rien à dire).
fn ecart_spectral(original: &[f32], decode: &[f32]) -> (f32, f32) {
    let mut plan = RealFftPlanner::<f32>::new();
    let fft = plan.plan_fft_forward(TRAME);
    let hann: Vec<f32> = (0..TRAME)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / TRAME as f32).cos())
        .collect();
    let bandes = bandes();
    let hz_par_case = 48_000.0 / TRAME as f32;
    let energies = |pcm: &[f32]| -> Vec<f32> {
        let mut entree = fft.make_input_vec();
        let mut sortie = fft.make_output_vec();
        for (e, (s, h)) in entree.iter_mut().zip(pcm.iter().zip(&hann)) {
            *e = s * h;
        }
        fft.process(&mut entree, &mut sortie).expect("tailles du plan");
        bandes
            .iter()
            .map(|&(bas, haut)| {
                let (a, b) = ((bas / hz_par_case) as usize, ((haut / hz_par_case) as usize).min(sortie.len() - 1));
                10.0 * (sortie[a..=b].iter().map(|c| c.norm_sqr()).sum::<f32>() + 1e-12).log10()
            })
            .collect()
    };
    // Les trames de voix : à moins de 25 dB de la plus forte.
    let n = original.len().min(decode.len()) / TRAME;
    let niveaux: Vec<f32> = (0..n)
        .map(|t| original[t * TRAME..(t + 1) * TRAME].iter().map(|s| s * s).sum::<f32>())
        .collect();
    let crete = niveaux.iter().copied().fold(0.0f32, f32::max);
    let (mut bas, mut nb_bas, mut haut, mut nb_haut) = (0.0f32, 0usize, 0.0f32, 0usize);
    for t in 0..n {
        if niveaux[t] < crete / 316.0 {
            continue;
        }
        let o = energies(&original[t * TRAME..(t + 1) * TRAME]);
        let d = energies(&decode[t * TRAME..(t + 1) * TRAME]);
        let max = o.iter().copied().fold(f32::MIN, f32::max);
        for (k, &(b, _)) in bandes.iter().enumerate() {
            if o[k] < max - 50.0 {
                continue;
            }
            let ecart = (d[k] - o[k]).abs();
            if b < 4_000.0 {
                bas += ecart;
                nb_bas += 1;
            } else {
                haut += ecart;
                nb_haut += 1;
            }
        }
    }
    (bas / nb_bas.max(1) as f32, haut / nb_haut.max(1) as f32)
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    anyhow::ensure!(!args.is_empty(), "usage : banc-opus <voix.wav> [dossier de sortie]");
    let voix = load_wav_file(&args[0])?;
    let dossier = std::path::PathBuf::from(args.get(1).map(String::as_str).unwrap_or("target/diag/opus"));
    std::fs::create_dir_all(&dossier)?;
    ecrire_wav(dossier.join("0-original.wav"), &voix)?;
    println!(
        "{} : {:.1} s de voix ; décodées dans {}\n",
        args[0],
        voix.len() as f32 / 48_000.0,
        dossier.display()
    );
    println!("façon      | débit | réel  | silk | hybride | celt | bande          | écart <4 kHz | écart >4 kHz");
    for facon in &FACONS {
        for &debit in &DEBITS {
            let mut enc = opus::Encoder::new(48_000, opus::Channels::Mono, facon.application)?;
            enc.set_bitrate(opus::Bitrate::Bits(debit))?;
            // Comme l'émetteur : la perte annoncée qui fait vivre la FEC.
            enc.set_inband_fec(facon.fec)?;
            enc.set_packet_loss_perc(facon.perte)?;
            let mut dec = opus::Decoder::new(48_000, opus::Channels::Mono)?;
            let _ = dec.set_complexity(10);
            let mut paquet = [0u8; 1500];
            let mut sortie = vec![0f32; TRAME];
            let mut decode = Vec::with_capacity(voix.len());
            let (mut octets, mut trames) = (0usize, 0usize);
            let mut modes = std::collections::HashMap::<&str, usize>::new();
            let mut bandes_vues = std::collections::BTreeMap::<&str, usize>::new();
            for trame in voix.as_chunks::<TRAME>().0 {
                let n = enc.encode_float(trame, &mut paquet)?;
                octets += n;
                trames += 1;
                let (mode, bande) = mode_et_bande(paquet[0]);
                *modes.entry(mode).or_default() += 1;
                *bandes_vues.entry(bande).or_default() += 1;
                let m = dec.decode_float(&paquet[..n], &mut sortie, false)?;
                decode.extend_from_slice(&sortie[..m]);
            }
            let r = retard(&voix, &decode);
            let aligne = &decode[r..];
            let (bas, haut) = ecart_spectral(&voix, aligne);
            let part = |m: &str| 100.0 * *modes.get(m).unwrap_or(&0) as f32 / trames as f32;
            let bande = bandes_vues.iter().max_by_key(|(_, n)| **n).map(|(b, _)| *b).unwrap_or("?");
            println!(
                "{:10} | {:5} | {:5.1} | {:3.0} % | {:5.0} % | {:3.0} % | {:15} | {:9.1} dB | {:9.1} dB",
                facon.nom,
                debit / 1000,
                octets as f32 * 8.0 / (trames as f32 * 0.02) / 1000.0,
                part("silk"),
                part("hybride"),
                part("celt"),
                bande,
                bas,
                haut
            );
            ecrire_wav(dossier.join(format!("{}-{}k.wav", facon.nom, debit / 1000)), aligne)?;
        }
    }
    Ok(())
}
