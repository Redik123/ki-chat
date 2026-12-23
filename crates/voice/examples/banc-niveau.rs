//! Le banc du niveau : passe un WAV mono à 48 kHz dans le gain automatique,
//! réglé comme par défaut, et écrit ce qui en sort.
//!
//! ```text
//! cargo run --release -p ki-voice --example banc-niveau -- entree.wav sortie.wav [cible]
//! ```

use ki_voice::agc::{Adaptation, Agc};
use ki_voice::dynamique::{Compresseur, Limiteur, COMPRESSION_DOUCE};
use ki_voice::effects::load_wav_file;
use ki_voice::FRAME_SAMPLES;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [entree, sortie, reste @ ..] = &args[..] else {
        anyhow::bail!("banc-niveau <entree.wav> <sortie.wav> [cible]");
    };
    let cible: f32 = reste.first().map(|c| c.parse()).transpose()?.unwrap_or(0.30);
    let mut x = load_wav_file(std::path::Path::new(entree))?;
    let (mut agc, mut limiteur) = (Agc::new(), Limiteur::new());
    let mut compresseur = Compresseur::emission(COMPRESSION_DOUCE);
    for trame in x.as_chunks_mut::<FRAME_SAMPLES>().0 {
        agc.process(trame, cible, Adaptation::Sure);
        if let Some(c) = compresseur.as_mut() {
            c.traiter_trame(trame);
        }
        limiteur.traiter_trame(trame);
    }
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut f = hound::WavWriter::create(sortie, spec)?;
    for s in &x {
        f.write_sample(*s)?;
    }
    Ok(f.finalize()?)
}
