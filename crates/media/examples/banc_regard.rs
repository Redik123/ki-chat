//! Le banc du décodeur des spectateurs : le même flux H.264 décodé par
//! openh264 (l'ancien, un cœur), puis par le décodeur de Windows sur le
//! processeur et sur la carte graphique — en millisecondes par image,
//! conversion en RGBA comprise, et l'écart de leurs pixels avec openh264.
//!
//! Le flux : du H.264 brut (Annex B) avec des AUD, comme ffmpeg l'écrit avec
//! `-x264-params aud=1:repeat-headers=1 -bf 0 -f h264`.
//!
//! `cargo run --release -p ki-media --example banc_regard -- flux.h264`
//!
//! Plusieurs flux : ceux d'une mosaïque, décodés ensemble, chacun sur son fil
//! et à sa cadence (30 i/s) — le temps par image, et le processeur que ça
//! prend en tout.

use std::time::Instant;

use ki_media::h264::DecodeurH264;

fn main() -> anyhow::Result<()> {
    let chemins: Vec<String> = std::env::args().skip(1).collect();
    if chemins.len() > 1 {
        return ensemble(&chemins);
    }
    let chemin = chemins.first().ok_or_else(|| anyhow::anyhow!("le chemin d'un flux .h264"))?;
    let octets = std::fs::read(chemin)?;
    let trames = ki_media::annexb::unites_d_acces(&octets);
    println!("{} trames", trames.len());

    // openh264 : comme `ViewerDecoder`, décodage puis RGBA sur un cœur.
    let mut ancien = openh264::decoder::Decoder::new()?;
    let mut durees = Vec::new();
    let mut reference = Vec::new();
    for t in &trames {
        let debut = Instant::now();
        if let Some(image) = ancien.decode(t)? {
            use openh264::formats::YUVSource;
            let (l, h) = image.dimensions();
            let mut rgba = vec![0u8; l * h * 4];
            image.write_rgba8(&mut rgba);
            durees.push(debut.elapsed().as_secs_f64() * 1000.0);
            reference.push(rgba);
        }
    }
    resume("openh264                ", &durees);

    for (nom, decodeur) in [
        ("Windows, processeur      ", DecodeurH264::logiciel()),
        ("Windows, carte graphique ", DecodeurH264::new()),
    ] {
        let mut decodeur = decodeur?;
        let mut durees = Vec::new();
        let (mut somme, mut compte, mut pire) = (0u64, 0u64, 0u8);
        for t in &trames {
            let debut = Instant::now();
            if let Some(image) = decodeur.decoder(t)? {
                durees.push(debut.elapsed().as_secs_f64() * 1000.0);
                if let Some(attendu) = reference.get(durees.len() - 1) {
                    for (a, b) in image.rgba.iter().zip(attendu) {
                        let d = a.abs_diff(*b);
                        somme += u64::from(d);
                        pire = pire.max(d);
                    }
                    compte += image.rgba.len() as u64;
                }
            }
        }
        resume(nom, &durees);
        println!(
            "    sur la carte : {:?} ; écart des pixels avec openh264 : {:.3} en moyenne (sur 255), {pire} au pire",
            decodeur.sur_la_carte(),
            somme as f64 / compte.max(1) as f64,
        );
    }
    Ok(())
}

/// Une trame, et vrai s'il en est sorti une image.
type Decoder = Box<dyn FnMut(&[u8]) -> bool>;

/// Plusieurs flux à la fois, comme les streams d'une mosaïque.
fn ensemble(chemins: &[String]) -> anyhow::Result<()> {
    let flux: Vec<Vec<u8>> = chemins.iter().map(std::fs::read).collect::<Result<_, _>>()?;
    let openh264 = || -> anyhow::Result<Decoder> {
        let mut d = openh264::decoder::Decoder::new()?;
        let mut rgba = Vec::new();
        Ok(Box::new(move |t| {
            use openh264::formats::YUVSource;
            let Ok(Some(image)) = d.decode(t) else { return false };
            let (l, h) = image.dimensions();
            rgba.resize(l * h * 4, 0);
            image.write_rgba8(&mut rgba);
            true
        }))
    };
    let windows = |sur_la_carte: bool| -> anyhow::Result<Decoder> {
        let mut d = if sur_la_carte { DecodeurH264::new()? } else { DecodeurH264::logiciel()? };
        Ok(Box::new(move |t| matches!(d.decoder(t), Ok(Some(_)))))
    };
    for (nom, moteur) in [("carte graphique", 0), ("processeur (Windows)", 1), ("openh264", 2)] {
        let avant = processeur_ms();
        let debut = Instant::now();
        let durees: Vec<anyhow::Result<Vec<f64>>> = std::thread::scope(|s| {
            let fils: Vec<_> = flux
                .iter()
                .map(|octets| {
                    s.spawn(move || {
                        let mut decoder = if moteur == 2 { openh264()? } else { windows(moteur == 0)? };
                        let mut durees = Vec::new();
                        for (i, t) in ki_media::annexb::unites_d_acces(octets).iter().enumerate() {
                            let heure = debut + std::time::Duration::from_micros(33_333 * i as u64);
                            std::thread::sleep(heure.saturating_duration_since(Instant::now()));
                            let t0 = Instant::now();
                            if decoder(t) {
                                durees.push(t0.elapsed().as_secs_f64() * 1000.0);
                            }
                        }
                        Ok(durees)
                    })
                })
                .collect();
            fils.into_iter().map(|f| f.join().expect("un fil du banc")).collect()
        });
        let ecoule = debut.elapsed().as_secs_f64() * 1000.0;
        let coeurs = (processeur_ms() - avant) / ecoule;
        println!("--- {} flux ensemble, {nom} : {:.0} % d'un cœur en tout", flux.len(), coeurs * 100.0);
        for (chemin, d) in chemins.iter().zip(durees) {
            let nom = std::path::Path::new(chemin).file_stem().unwrap_or_default().to_string_lossy().into_owned();
            resume(&format!("{nom:<16}"), &d?);
        }
    }
    Ok(())
}

/// Le temps de processeur pris par ce programme, en millisecondes.
#[cfg(windows)]
fn processeur_ms() -> f64 {
    // Quatre FILETIME : naissance, fin, noyau, utilisateur, en 100 ns.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(p: isize, naissance: *mut u64, fin: *mut u64, noyau: *mut u64, utilisateur: *mut u64) -> i32;
    }
    let mut t = [0u64; 4];
    let [a, b, noyau, utilisateur] = &mut t;
    unsafe { GetProcessTimes(GetCurrentProcess(), a, b, noyau, utilisateur) };
    (t[2] + t[3]) as f64 / 10_000.0
}

#[cfg(not(windows))]
fn processeur_ms() -> f64 {
    0.0
}

fn resume(nom: &str, durees: &[f64]) {
    let mut triees = durees.to_vec();
    triees.sort_by(f64::total_cmp);
    let rang = |q: f64| triees.get(((triees.len() as f64 - 1.0) * q).round() as usize).copied().unwrap_or(0.0);
    let moyenne = durees.iter().sum::<f64>() / durees.len().max(1) as f64;
    let en_retard = durees.iter().filter(|d| **d > 33.3).count();
    println!(
        "{nom}: {} images, {moyenne:.1} ms en moyenne, médiane {:.1}, 95 % sous {:.1}, pire {:.1} ; {en_retard} au-delà de 33 ms",
        durees.len(),
        rang(0.5),
        rang(0.95),
        rang(1.0),
    );
}
