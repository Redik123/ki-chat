//! Une partie de jeu sans jeu : de quoi éprouver le relais du serveur de bout
//! en bout, ou le charger pendant qu'on mesure la voix à côté (`ki-load`).
//!
//! ```text
//! cargo run -p ki-load --example partie_jeux -- <serveur> --invite CODE
//!       [--salon 101] [--invites 1] [--secondes 5] [--octets 200]
//!       [--pointe 0] [--prefixe jeu]
//! ```
//!
//! Des membres d'essai entrent dans le salon vocal ; le premier ouvre une
//! partie, les autres demandent leur billet, et chacun connecte un jeu factice
//! au relais — vrai QUIC, vrai protocole de salle. Vingt fois par seconde,
//! l'hôte envoie `--octets` à tous, un paquet sûr puis un rapide, et chaque
//! invité répond un petit paquet de chaque sorte. `--pointe` : des Kio de plus
//! à chacun à l'arrivée, comme une partie qui commence.
//!
//! À la fin, chacun a dû recevoir **tous** les paquets sûrs, dans l'ordre ;
//! les rapides perdus se comptent, et le délai se mesure — tout est dans un
//! seul programme, donc à une seule horloge. Le programme rend une erreur si
//! un paquet sûr manque.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, ensure, Context};
use ki_client_quic::{quinn, ControlReader, ControlWriter, QuicClient};
use ki_protocol::{ActionJeux, ClientMsg, PartieJeux, PhaseJeux, ServerMsg, UserId};
use tokio::time::Instant;

struct Options {
    serveur: String,
    invite: String,
    salon: u32,
    invites: usize,
    secondes: u64,
    octets: usize,
    pointe: usize,
    prefixe: String,
}

fn options() -> anyhow::Result<Options> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let valeur = |nom: &str| args.iter().position(|a| a == nom).and_then(|i| args.get(i + 1)).cloned();
    let nombre = |nom: &str, defaut: u64| -> anyhow::Result<u64> {
        valeur(nom).map_or(Ok(defaut), |v| v.parse().map_err(|_| anyhow::anyhow!("{nom} attend un nombre")))
    };
    Ok(Options {
        serveur: args
            .first()
            .filter(|a| !a.starts_with("--"))
            .cloned()
            .context("usage : partie_jeux <serveur> --invite CODE [--invites 1] [--secondes 5]")?,
        invite: valeur("--invite")
            .or_else(|| std::env::var("KI_TOKEN").ok().filter(|t| !t.is_empty()))
            .context("--invite CODE (ou KI_TOKEN) : le code d'invitation du serveur")?,
        salon: nombre("--salon", 101)? as u32,
        invites: nombre("--invites", 1)?.clamp(1, u64::from(ki_protocol::MAX_PLACES_JEUX) - 1) as usize,
        secondes: nombre("--secondes", 5)?.max(1),
        octets: nombre("--octets", 200)?.clamp(ENTETE as u64, 1100) as usize,
        pointe: nombre("--pointe", 0)?.min(16 * 1024) as usize * 1024,
        prefixe: valeur("--prefixe").unwrap_or_else(|| "jeu".into()),
    })
}

/// En tête de chaque contenu d'essai : son rang, et l'instant de son envoi en
/// microsecondes.
const ENTETE: usize = 16;

fn contenu(rang: u64, depuis: Instant, taille: usize) -> Vec<u8> {
    let mut c = vec![0x5a; taille.max(ENTETE)];
    c[..8].copy_from_slice(&rang.to_be_bytes());
    c[8..16].copy_from_slice(&(depuis.elapsed().as_micros() as u64).to_be_bytes());
    c
}

#[derive(Default)]
struct Bilan {
    surs: AtomicU64,
    rapides: AtomicU64,
    rapides_partis: AtomicU64,
    /// Les délais, en microsecondes : sûrs, puis rapides.
    delais: [Mutex<Vec<u64>>; 2],
}

impl Bilan {
    fn noter(&self, sorte: usize, contenu: &[u8], depuis: Instant) -> anyhow::Result<u64> {
        ensure!(contenu.len() >= ENTETE, "un contenu est revenu abîmé");
        let lire = |de: usize| u64::from_be_bytes(contenu[de..de + 8].try_into().unwrap_or_default());
        let delai = (depuis.elapsed().as_micros() as u64).saturating_sub(lire(8));
        self.delais[sorte].lock().unwrap().push(delai);
        Ok(lire(0))
    }

    fn dire(&self, sorte: usize, nom: &str) {
        let mut d = self.delais[sorte].lock().unwrap();
        d.sort_unstable();
        let q = |p: f64| d.get(((d.len() as f64 * p) as usize).min(d.len().saturating_sub(1))).map_or(0.0, |v| *v as f64 / 1000.0);
        println!("{nom} : médiane {:.2} ms · p99 {:.2} · pire {:.2} ({} mesures)", q(0.5), q(0.99), q(1.0), d.len());
    }
}

/// Un membre d'essai, dans le salon vocal.
struct Membre {
    nom: String,
    id: UserId,
    empreinte: String,
    ecrire: ControlWriter,
    lire: ControlReader,
}

impl Membre {
    async fn entrer(opts: &Options, n: usize) -> anyhow::Result<Self> {
        let nom = format!("{}-{n}", opts.prefixe);
        let mut client = QuicClient::connect(&opts.serveur, None).await?;
        let empreinte = client.fingerprint.clone();
        client
            .send_msg(&ClientMsg::Auth {
                username: nom.clone(),
                password: "partie-d-essai".into(),
                invite: Some(opts.invite.clone()),
                protocole: ki_protocol::PROTOCOLE,
                appareil: ki_protocol::Appareil::Pc,
                version: env!("CARGO_PKG_VERSION").to_string(),
            })
            .await?;
        let (ecrire, lire) = client.split();
        let mut membre = Self { nom, id: 0, empreinte, ecrire, lire };
        membre.id = membre
            .attendre(|msg| match msg {
                ServerMsg::Welcome { user_id, jeux, .. } => Some(jeux.then_some(user_id)),
                _ => None,
            })
            .await?
            .context("ce serveur ne tient pas de partie de jeu")?;
        membre.ecrire.send_msg(&ClientMsg::JoinVoice { channel: opts.salon, password: None }).await?;
        Ok(membre)
    }

    /// Le premier message que `choix` retient. Un refus est une erreur.
    async fn attendre<T>(&mut self, mut choix: impl FnMut(ServerMsg) -> Option<T>) -> anyhow::Result<T> {
        let nom = self.nom.clone();
        let lecture = async {
            loop {
                match self.lire.next_msg().await {
                    None => bail!("{nom} : connexion fermée"),
                    Some(ServerMsg::JeuxRefus { message } | ServerMsg::Error { message }) => {
                        bail!("{nom} : refusé — {message}")
                    }
                    Some(msg) => {
                        if let Some(v) = choix(msg) {
                            return Ok(v);
                        }
                    }
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(15), lecture).await.context("le serveur ne répond pas")?
    }

    async fn partie(&mut self, choix: impl Fn(&PartieJeux) -> bool) -> anyhow::Result<PartieJeux> {
        self.attendre(|msg| match msg {
            ServerMsg::Jeux { partie } => partie.filter(&choix),
            _ => None,
        })
        .await
    }

    async fn billet(&mut self, action: ActionJeux) -> anyhow::Result<Vec<u8>> {
        self.ecrire.send_msg(&ClientMsg::Jeux { action }).await?;
        self.attendre(|msg| match msg {
            ServerMsg::JeuxBillet { billet, .. } => Some(ki_protocol::hex_decode(&billet)),
            _ => None,
        })
        .await?
        .context("billet illisible")
    }
}

/// Le jeu factice : une connexion au relais, sous le protocole de salle.
struct Jeu {
    conn: quinn::Connection,
    envoi: quinn::SendStream,
    recu: quinn::RecvStream,
    _endpoint: quinn::Endpoint,
}

impl Jeu {
    async fn entrer(serveur: &str, empreinte: &str, billet: &[u8]) -> anyhow::Result<(Self, u16)> {
        let adresse = if serveur.contains(':') { serveur.into() } else { format!("{serveur}:{}", ki_client_quic::DEFAULT_PORT) };
        let adresse = tokio::net::lookup_host(adresse).await?.find(|a| a.is_ipv4()).context("adresse introuvable")?;
        let mut tls = (*ki_client_quic::pinned_tls_config(Some(empreinte))).clone();
        tls.alpn_protocols = vec![ki_protocol::ALPN_SALLE.to_vec()];
        let mut config =
            quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(tls)?));
        let mut transport = quinn::TransportConfig::default();
        transport.max_idle_timeout(Some(Duration::from_secs(6).try_into()?));
        transport.keep_alive_interval(Some(Duration::from_millis(1500)));
        config.transport_config(Arc::new(transport));
        let local = if adresse.ip().is_loopback() { "127.0.0.1:0" } else { "0.0.0.0:0" };
        let mut endpoint = quinn::Endpoint::client(local.parse()?)?;
        endpoint.set_default_client_config(config);
        let conn = endpoint.connect(adresse, "ki-salle")?.await.context("le relais ne répond pas")?;
        let (envoi, recu) = conn.open_bi().await?;
        let mut jeu = Self { conn, envoi, recu, _endpoint: endpoint };
        jeu.dire(0x01, billet).await?;
        match trame(&mut jeu.recu).await?.context("le relais a raccroché")? {
            (0x02, n) if n.len() == 2 => Ok((jeu, u16::from_be_bytes([n[0], n[1]]))),
            (0x03, raison) => bail!("le relais refuse, raison {raison:?}"),
            (genre, _) => bail!("trame inattendue à l'entrée : {genre:#x}"),
        }
    }

    async fn dire(&mut self, genre: u8, corps: &[u8]) -> anyhow::Result<()> {
        dire(&mut self.envoi, genre, corps).await
    }
}

async fn dire(envoi: &mut quinn::SendStream, genre: u8, corps: &[u8]) -> anyhow::Result<()> {
    let trame = [&(1 + corps.len() as u32).to_be_bytes()[..], &[genre], corps].concat();
    Ok(envoi.write_all(&trame).await?)
}

/// La prochaine trame ; `None` quand le fil est fini.
async fn trame(recu: &mut quinn::RecvStream) -> anyhow::Result<Option<(u8, Vec<u8>)>> {
    let mut longueur = [0; 4];
    match recu.read_exact(&mut longueur).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let n = u32::from_be_bytes(longueur) as usize;
    ensure!((1..=65_539).contains(&n), "longueur interdite : {n}");
    let mut corps = vec![0; n];
    recu.read_exact(&mut corps).await?;
    let genre = corps.remove(0);
    Ok(Some((genre, corps)))
}

const TIC: Duration = Duration::from_millis(50);

/// Un jeu qui joue : il envoie à `a` à chaque tic, et vérifie ce qu'il reçoit
/// de chacun de `d_en_face`.
async fn jouer(
    jeu: Jeu,
    a: u16,
    d_en_face: Vec<u16>,
    (octets, pointe): (usize, usize),
    tics: u64,
    depuis: Instant,
    bilan: Arc<Bilan>,
) -> anyhow::Result<()> {
    let Jeu { conn, mut envoi, mut recu, _endpoint } = jeu;
    let copies = if a == 0 { d_en_face.len() as u64 } else { 1 };
    let rapides = {
        let (conn, bilan) = (conn.clone(), bilan.clone());
        tokio::spawn(async move {
            while let Ok(dat) = conn.read_datagram().await {
                if dat.len() >= 2 && bilan.noter(1, &dat[2..], depuis).is_ok() {
                    bilan.rapides.fetch_add(1, Ordering::Relaxed);
                }
            }
        })
    };
    let ecrire = async {
        let numero = a.to_be_bytes();
        // La pointe d'arrivée porte le rang 0 : elle ne se mesure pas.
        let mut reste = pointe;
        while reste > 0 {
            let n = reste.min(65_536 - ENTETE);
            dire(&mut envoi, 0x10, &[&numero[..], &vec![0; n + ENTETE]].concat()).await?;
            reste -= n;
        }
        let mut tic = tokio::time::interval(TIC);
        for rang in 1..=tics {
            tic.tick().await;
            dire(&mut envoi, 0x10, &[&numero[..], &contenu(rang, depuis, octets)].concat()).await?;
            conn.send_datagram([&numero[..], &contenu(rang, depuis, octets)].concat().into())?;
            bilan.rapides_partis.fetch_add(copies, Ordering::Relaxed);
        }
        anyhow::Ok(())
    };
    let lire = async {
        let mut rangs: Vec<(u16, u64)> = d_en_face.iter().map(|n| (*n, 0)).collect();
        while rangs.iter().any(|(_, r)| *r < tics) {
            let Some((genre, corps)) = trame(&mut recu).await? else { bail!("fil fini trop tôt") };
            if genre != 0x10 {
                continue;
            }
            ensure!(corps.len() >= 2 + ENTETE, "paquet abîmé");
            if corps[2..10] == [0; 8] {
                continue;
            }
            let de = u16::from_be_bytes([corps[0], corps[1]]);
            let rang = bilan.noter(0, &corps[2..], depuis)?;
            let (_, dernier) = rangs.iter_mut().find(|(n, _)| *n == de).context("expéditeur inconnu")?;
            ensure!(rang == *dernier + 1, "paquet sûr {rang} après {dernier} : l'ordre est rompu");
            *dernier = rang;
            bilan.surs.fetch_add(1, Ordering::Relaxed);
        }
        anyhow::Ok(())
    };
    let limite = TIC * tics as u32 + Duration::from_secs(30);
    tokio::time::timeout(limite, async { tokio::try_join!(ecrire, lire) }).await.context("des paquets sûrs manquent")??;
    // Les derniers rapides ont le temps d'arriver, et les autres de finir.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let _ = envoi.finish();
    conn.close(0u32.into(), b"");
    rapides.abort();
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let opts = options()?;
    let mut hote = Membre::entrer(&opts, 0).await?;
    let mut autres = Vec::new();
    for n in 1..=opts.invites {
        autres.push(Membre::entrer(&opts, n).await?);
    }

    let places = (opts.invites + 1) as u8;
    let ouvrir = ActionJeux::Ouvrir { jeu: "essai".into(), version: "1.0".into(), places };
    let billet = hote.billet(ouvrir).await?;
    let (jeu_hote, numero) = Jeu::entrer(&opts.serveur, &hote.empreinte, &billet).await?;
    ensure!(numero == 1, "l'hôte a reçu le numéro {numero}");
    let mut jeux = Vec::new();
    for membre in &mut autres {
        let partie = membre.partie(|p| p.phase == PhaseJeux::Ouverte).await?;
        let entrer = ActionJeux::Entrer { partie: partie.id };
        let billet = membre.billet(entrer.clone()).await?;
        ensure!(billet == membre.billet(entrer).await?, "le billet a changé d'une demande à l'autre");
        jeux.push(Jeu::entrer(&opts.serveur, &membre.empreinte, &billet).await?);
    }
    let pleine = hote.partie(|p| p.dedans.len() == usize::from(places)).await?;
    ensure!(pleine.dedans[0] == hote.id, "l'hôte n'est pas le premier de la partie");
    println!("partie ouverte : {} dedans, {} s à {} octets", pleine.dedans.len(), opts.secondes, opts.octets);

    let depuis = Instant::now();
    let tics = opts.secondes * 1000 / TIC.as_millis() as u64;
    let bilan = Arc::new(Bilan::default());
    let numeros: Vec<u16> = jeux.iter().map(|(_, n)| *n).collect();
    let mut taches = vec![tokio::spawn(jouer(
        jeu_hote,
        0,
        numeros,
        (opts.octets, opts.pointe),
        tics,
        depuis,
        bilan.clone(),
    ))];
    for (jeu, _) in jeux {
        taches.push(tokio::spawn(jouer(jeu, 1, vec![1], (ENTETE, 0), tics, depuis, bilan.clone())));
    }
    for tache in taches {
        tache.await??;
    }

    let attendus = 2 * tics * opts.invites as u64;
    let (surs, rapides) = (bilan.surs.load(Ordering::Relaxed), bilan.rapides.load(Ordering::Relaxed));
    println!("paquets sûrs    {surs} / {attendus}, tous dans l'ordre");
    println!("paquets rapides {rapides} / {}", bilan.rapides_partis.load(Ordering::Relaxed));
    bilan.dire(0, "délai des sûrs   ");
    bilan.dire(1, "délai des rapides");
    ensure!(surs == attendus, "des paquets sûrs manquent");
    // L'hôte parti, le salon apprend que la partie est finie.
    hote.attendre(|msg| matches!(msg, ServerMsg::Jeux { partie: None }).then_some(())).await?;
    println!("partie finie : tout est passé");
    hote.ecrire.close_gracefully().await;
    for membre in autres {
        membre.ecrire.close_gracefully().await;
    }
    Ok(())
}
