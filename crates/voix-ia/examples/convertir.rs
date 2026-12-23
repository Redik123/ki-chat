//! Passe un WAV par une voix, au fil de l'eau — à 16 kHz, le modèle seul ; à
//! 48 kHz, le conduit du micro, hauteur calée :
//! `convertir <poids.kiv> <voix> <entree.wav> <sortie.wav> [demi-tons]`.

use std::sync::Arc;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().collect();
    let [_, poids, voix, entree, sortie, reste @ ..] = a.as_slice() else {
        return Err("convertir <poids.kiv> <voix> <entree.wav> <sortie.wav> [demi-tons]".into());
    };
    let poids = ki_voix_ia::Poids::lire(&std::fs::read(poids)?)?;
    println!("voix : {}", poids.voix.join(", "));
    let modele = Arc::new(ki_voix_ia::Modele::lire(&poids)?);
    let voix = Arc::new(modele.voix(&poids, voix)?);
    let mut lecteur = hound::WavReader::open(entree)?;
    let x: Vec<f32> = match lecteur.spec().sample_format {
        hound::SampleFormat::Float => lecteur.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            lecteur.samples::<i16>().map(|s| s.map(|s| s as f32 / 32_768.0)).collect::<Result<_, _>>()?
        }
    };
    let decalage = reste.first().map(|d| d.parse()).transpose()?.unwrap_or(0.0);
    let cadence = lecteur.spec().sample_rate;
    if cadence == 48_000 {
        let mut conduit = ki_voix_ia::Conduit::new(modele, voix);
        conduit.hauteur = decalage;
        let mut son = x;
        for bloc in son.as_chunks_mut::<{ ki_voix_ia::BLOC }>().0 {
            conduit.bloc(bloc);
        }
        println!("{:.0} % d'un cœur", conduit.charge() * 100.0);
        return ecrire(sortie, 48_000, &son);
    }
    let mut flux = ki_voix_ia::Flux::new(modele, voix);
    flux.demi_tons = decalage;
    let debut = std::time::Instant::now();
    let mut son = Vec::new();
    for t in x.as_chunks::<160>().0 {
        flux.trame(t, &mut son);
    }
    println!("{:.1} s en {:.1} s", x.len() as f32 / 16_000.0, debut.elapsed().as_secs_f32());
    ecrire(sortie, 24_000, &son)
}

fn ecrire(sortie: &str, sample_rate: u32, son: &[f32]) -> Result<(), Box<dyn std::error::Error>> {
    let spec = hound::WavSpec { channels: 1, sample_rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let mut ecrivain = hound::WavWriter::create(sortie, spec)?;
    for s in son {
        ecrivain.write_sample(*s)?;
    }
    ecrivain.finalize()?;
    Ok(())
}
