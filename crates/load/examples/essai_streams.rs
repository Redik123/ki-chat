//! Des streams de synthèse, pour essayer la mosaïque sans diffuser d'écran :
//!
//! ```text
//! cargo run -p ki-load --example essai_streams -- <serveur> <code d'invitation> <dossier> [secondes]
//! ```
//!
//! Chaque fichier `<nom>.h264` du dossier devient un membre `<nom>`, entré
//! dans le premier salon vocal, qui diffuse ce fichier en boucle ; à côté,
//! s'ils existent, `<nom>.basse.h264` est sa qualité basse et `<nom>.vignette`
//! sa vignette (un JPEG en base64, sans retour à la ligne). Le flux est du
//! H.264 brut avec des AUD, comme ffmpeg l'écrit :
//!
//! ```text
//! ffmpeg -f lavfi -i testsrc2=size=1920x1080:rate=30 -t 6 -c:v libx264 -bf 0 -g 60 \
//!        -x264-params aud=1:repeat-headers=1 -pix_fmt yuv420p -f h264 mire.h264
//! ```
//!
//! À lancer contre un serveur d'essai : il y crée un compte par fichier.
//! Aucun son, aucune capture.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use ki_client_quic::QuicClient;
use ki_protocol::{ClientMsg, MediaHeader, ServerMsg, StreamMeta};

const FPS: u64 = 30;

/// Le fichier, trame par trame : (trame clé ?, octets).
fn trames(chemin: &Path) -> anyhow::Result<Vec<(bool, Vec<u8>)>> {
    let octets = std::fs::read(chemin)?;
    let debuts: Vec<usize> = (0..octets.len().saturating_sub(4))
        .filter(|i| octets[*i..].starts_with(&[0, 0, 0, 1]) && octets[i + 4] & 0x1f == 9)
        .collect();
    let fins = debuts.iter().skip(1).copied().chain([octets.len()]);
    let trames: Vec<_> = debuts
        .iter()
        .zip(fins)
        .map(|(a, b)| {
            let trame = octets[*a..b].to_vec();
            let cle = trame.windows(4).any(|f| f[..3] == [0, 0, 1] && f[3] & 0x1f == 5);
            (cle, trame)
        })
        .collect();
    anyhow::ensure!(trames.first().is_some_and(|t| t.0), "{} : pas de trame clé au début", chemin.display());
    Ok(trames)
}

/// Ce que le serveur demande au streamer.
#[derive(Default)]
struct Demandes {
    haute_suspendue: AtomicBool,
    basse: AtomicBool,
    cle: [AtomicBool; 2],
    envoyees: [AtomicU64; 2],
    octets: AtomicU64,
    spectateurs: AtomicU32,
}

async fn diffuser(
    envoyer: impl Fn(Vec<u8>),
    stream_id: u32,
    cle: [u8; 32],
    qualites: [Vec<(bool, Vec<u8>)>; 2],
    d: Arc<Demandes>,
) {
    let chiffre = XChaCha20Poly1305::new(&cle.into());
    let mut horloge = tokio::time::interval(Duration::from_micros(1_000_000 / FPS));
    let (mut place, mut seq) = ([0usize; 2], [0u64; 2]);
    for n in 0u64.. {
        horloge.tick().await;
        for (q, trames) in qualites.iter().enumerate() {
            let basse = q == 1;
            let active = if basse { d.basse.load(Relaxed) } else { !d.haute_suspendue.load(Relaxed) };
            if !active || trames.is_empty() {
                continue;
            }
            if d.cle[q].swap(false, Relaxed) {
                // La prochaine trame clé du fichier, en boucle.
                let suite = (0..trames.len()).map(|i| (place[q] + i) % trames.len());
                place[q] = suite.into_iter().find(|i| trames[*i].0).unwrap_or(0);
            }
            let (idr, donnees) = &trames[place[q]];
            place[q] = (place[q] + 1) % trames.len();
            let entete = MediaHeader {
                idr: *idr,
                basse,
                stream_id,
                seq: seq[q],
                pts_us: n * 1_000_000 / FPS,
                group_id: 0,
                width: 1280,
                height: 720,
            };
            let domaine =
                if basse { ki_protocol::MEDIA_DOMAIN_VIDEO_BASSE } else { ki_protocol::MEDIA_DOMAIN_VIDEO };
            let nonce = ki_protocol::nonce_for_media(domaine, stream_id, seq[q]);
            seq[q] += 1;
            let mut octets = vec![0u8; ki_protocol::MEDIA_HEADER_LEN];
            ki_protocol::write_media_header(&mut octets, &entete);
            let Ok(scelle) = chiffre.encrypt(&XNonce::from(nonce), Payload { msg: donnees, aad: &octets }) else {
                return;
            };
            octets.extend_from_slice(&scelle);
            d.envoyees[q].fetch_add(1, Relaxed);
            d.octets.fetch_add(octets.len() as u64, Relaxed);
            envoyer(octets);
        }
    }
}

async fn streamer(serveur: String, invite: String, fichier: PathBuf, numero: u8) -> anyhow::Result<()> {
    let nom = fichier.file_stem().and_then(|n| n.to_str()).unwrap_or("stream").to_string();
    let haute = trames(&fichier)?;
    let basse = trames(&fichier.with_file_name(format!("{nom}.basse.h264"))).unwrap_or_default();
    let vignette = std::fs::read_to_string(fichier.with_extension("vignette")).ok();
    let mut client = QuicClient::connect(&serveur, None).await?;
    let auth = |invite: Option<String>| ClientMsg::Auth {
        username: nom.clone(),
        password: "essai-des-streams".into(),
        invite,
        protocole: ki_protocol::PROTOCOLE,
        appareil: ki_protocol::Appareil::Pc,
        version: env!("CARGO_PKG_VERSION").to_string(),
    };
    client.send_msg(&auth(Some(invite))).await?;
    let cle = [numero + 1; 32];
    let couches = !basse.is_empty();
    let mut qualites = Some([haute, basse]);
    let d = Arc::new(Demandes::default());
    let mut pouls = tokio::time::interval(Duration::from_secs(5));
    loop {
        let msg = tokio::select! {
            msg = client.next_msg() => msg,
            _ = pouls.tick() => {
                if let (None, Some(image)) = (&qualites, &vignette) {
                    client.send_msg(&ClientMsg::StreamVignette { image: image.trim().to_string() }).await?;
                }
                println!(
                    "{nom} : {} spectateur(s), {} trames hautes, {} basses, {} Ko",
                    d.spectateurs.load(Relaxed),
                    d.envoyees[0].swap(0, Relaxed),
                    d.envoyees[1].swap(0, Relaxed),
                    d.octets.swap(0, Relaxed) / 1024,
                );
                continue;
            }
        };
        match msg {
            Some(ServerMsg::Welcome { channels, .. }) => {
                let vocal = channels.iter().find(|c| c.kind == ki_protocol::ChannelKind::Voice);
                let channel = vocal.ok_or_else(|| anyhow::anyhow!("pas de salon vocal"))?.id;
                client.send_msg(&ClientMsg::JoinVoice { channel, password: None }).await?;
                let meta = StreamMeta { width: 1280, height: 720, fps: FPS as u8, kbps: 6000, machine: 0, reglage: 6000 };
                let stream_key = ki_protocol::hex_encode(&cle);
                client.send_msg(&ClientMsg::StreamStart { meta, stream_key, couches }).await?;
            }
            Some(ServerMsg::StreamGranted { stream_id }) => {
                if let Some(qualites) = qualites.take() {
                    println!("{nom} : stream {stream_id}");
                    // Un flux par trame, comme ki-chat.
                    let conn = client.conn.clone();
                    let envoyer = move |octets: Vec<u8>| {
                        let conn = conn.clone();
                        tokio::spawn(async move {
                            if let Ok(mut flux) = conn.open_uni().await {
                                let _ = flux.write_all(&octets).await;
                                let _ = flux.finish();
                            }
                        });
                    };
                    tokio::spawn(diffuser(envoyer, stream_id, cle, qualites, d.clone()));
                    pouls.reset_immediately();
                }
            }
            Some(ServerMsg::KeyframeNeeded { basse, .. }) => d.cle[usize::from(basse)].store(true, Relaxed),
            Some(ServerMsg::StreamBudget { kbps, basse, .. }) => {
                println!("{nom} : le serveur demande {kbps} kbit/s, basse {basse:?}");
                if d.haute_suspendue.swap(kbps == 0, Relaxed) && kbps > 0 {
                    d.cle[0].store(true, Relaxed);
                }
                if d.basse.swap(basse.is_some(), Relaxed) != basse.is_some() {
                    d.cle[1].store(true, Relaxed);
                }
            }
            Some(ServerMsg::StreamViewers { viewers, .. }) => d.spectateurs.store(viewers.len() as u32, Relaxed),
            Some(ServerMsg::Error { message }) if qualites.is_some() => anyhow::bail!("{nom} : {message}"),
            Some(_) => {}
            None => anyhow::bail!("{nom} : connexion fermée"),
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut arguments = std::env::args().skip(1);
    let (Some(serveur), Some(invite), Some(dossier)) = (arguments.next(), arguments.next(), arguments.next()) else {
        anyhow::bail!("usage : essai_streams <serveur> <code d'invitation> <dossier> [secondes]");
    };
    let duree = arguments.next().and_then(|s| s.parse().ok()).unwrap_or(3600);
    let mut fichiers: Vec<PathBuf> = std::fs::read_dir(&dossier)?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.to_string_lossy().ends_with(".h264") && !p.to_string_lossy().ends_with(".basse.h264"))
        .collect();
    fichiers.sort();
    let mut taches = tokio::task::JoinSet::new();
    for (i, f) in fichiers.into_iter().enumerate() {
        taches.spawn(streamer(serveur.clone(), invite.clone(), f, i as u8));
    }
    let _ = tokio::time::timeout(Duration::from_secs(duree), async {
        while let Some(fin) = taches.join_next().await {
            println!("{:?}", fin.map(|r| r.map_err(|e| e.to_string())));
        }
    })
    .await;
    Ok(())
}
