//! Le banc d'essai du transport QUIC : un vrai serveur et de vrais clients,
//! dans les tests, sur la boucle locale seulement — rien n'écoute ailleurs.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use ki_protocol::{ClientMsg, ServerMsg, UserId};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::state::AppState;

/// Large : une machine occupée ne doit pas faire échouer un test. Rien
/// n'attend tout ce temps quand tout va bien.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// Attend, mais pas pour toujours.
pub async fn patienter<F: std::future::Future>(quoi: &str, f: F) -> F::Output {
    match tokio::time::timeout(PATIENCE, f).await {
        Ok(v) => v,
        Err(_) => panic!("trop long : {quoi}"),
    }
}

/// Attend qu'une condition devienne vraie.
pub async fn jusqu_a(quoi: &str, mut vrai: impl FnMut() -> bool) {
    patienter(quoi, async {
        while !vrai() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}

/// Le code maître du serveur d'essai : il crée les comptes.
const CODE: &str = "code-du-banc-d-essai";
const MOT_DE_PASSE: &str = "un-mot-de-passe-d-essai";

/// Un serveur sur un dossier jetable, sans rien à l'écoute.
pub fn etat(nom: &str) -> Arc<AppState> {
    let dir = std::env::temp_dir().join(format!("ki-essai-{nom}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let quota = crate::files::Quota { max_bytes: 0, ttl_days: 0 };
    Arc::new(AppState::new(CODE.into(), dir.to_str().unwrap(), quota, quota, 512).unwrap())
}

/// Le même, son transport QUIC à l'écoute sur un port libre de la boucle
/// locale.
pub struct Serveur {
    pub state: Arc<AppState>,
    pub addr: SocketAddr,
}

pub fn serveur(nom: &str) -> Serveur {
    let state = etat(nom);
    let (cert, cle) = crate::quic::load_or_create_cert(&state.data_dir).unwrap();
    let endpoint = crate::quic::ouvrir(SocketAddr::from(([127, 0, 0, 1], 0)), cert, cle).unwrap();
    let addr = endpoint.local_addr().unwrap();
    tokio::spawn(crate::quic::accueillir(state.clone(), endpoint));
    Serveur { state, addr }
}

/// Accepte n'importe quel certificat : le banc parle à son propre serveur.
#[derive(Debug)]
struct ToutCertificat(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for ToutCertificat {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2".into()))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Le certificat du banc, pour un point d'écoute sans serveur autour.
pub fn certificat() -> (rustls::pki_types::CertificateDer<'static>, rustls::pki_types::PrivateKeyDer<'static>) {
    let fait = rcgen::generate_simple_self_signed(vec!["ki-chat".into()]).unwrap();
    let cle = rustls::pki_types::PrivatePkcs8KeyDer::from(fait.signing_key.serialize_der());
    (fait.cert.der().clone(), cle.into())
}

/// Un client QUIC nu : le protocole qu'il annonce, et son silence toléré.
pub fn client(alpn: Option<&[u8]>, silence: Duration) -> quinn::Endpoint {
    client_avec(alpn, |t| {
        t.max_idle_timeout(Some(silence.try_into().unwrap()));
        t.keep_alive_interval(Some(silence / 5));
    })
}

/// Le même, réglé à la main.
pub fn client_avec(alpn: Option<&[u8]>, regler: impl FnOnce(&mut quinn::TransportConfig)) -> quinn::Endpoint {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut crypto = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(ToutCertificat(provider)))
        .with_no_client_auth();
    crypto.alpn_protocols = alpn.map(|a| a.to_vec()).into_iter().collect();
    let mut config =
        quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(crypto).unwrap()));
    let mut transport = quinn::TransportConfig::default();
    regler(&mut transport);
    config.transport_config(Arc::new(transport));
    let mut endpoint = quinn::Endpoint::client(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
    endpoint.set_default_client_config(config);
    endpoint
}

/// Un ki-chat d'essai, connecté à son compte.
pub struct Membre {
    pub id: UserId,
    pub conn: quinn::Connection,
    pub welcome: ServerMsg,
    envoi: quinn::SendStream,
    lignes: BufReader<quinn::RecvStream>,
    _endpoint: quinn::Endpoint,
}

impl Membre {
    /// Crée le compte au premier passage, s'y connecte ensuite.
    pub async fn entrer(addr: SocketAddr, pseudo: &str) -> Self {
        let endpoint = client(Some(b"ki-chat"), Duration::from_secs(15));
        let conn = patienter("la poignée de main", endpoint.connect(addr, "ki-chat").unwrap()).await.unwrap();
        let (envoi, recv) = patienter("le flux de contrôle", conn.open_bi()).await.unwrap();
        let bidon = ServerMsg::Info { message: String::new() };
        let mut membre =
            Self { id: 0, conn, welcome: bidon, envoi, lignes: BufReader::new(recv), _endpoint: endpoint };
        membre
            .dire(&ClientMsg::Auth {
                username: pseudo.into(),
                password: MOT_DE_PASSE.into(),
                invite: Some(CODE.into()),
                protocole: ki_protocol::PROTOCOLE,
                appareil: Default::default(),
                version: "essai".into(),
            })
            .await;
        membre.id = match membre.suivant().await {
            m @ ServerMsg::Welcome { user_id, .. } => {
                membre.welcome = m;
                user_id
            }
            autre => panic!("{pseudo} n'entre pas : {autre:?}"),
        };
        membre
    }

    pub async fn dire(&mut self, msg: &ClientMsg) {
        let ligne = serde_json::to_string(msg).unwrap() + "\n";
        self.envoi.write_all(ligne.as_bytes()).await.unwrap();
    }

    /// Le prochain message, `None` quand le serveur a raccroché.
    pub async fn peut_etre(&mut self) -> Option<ServerMsg> {
        let mut ligne = String::new();
        match patienter("un message du serveur", self.lignes.read_line(&mut ligne)).await {
            Ok(n) if n > 0 => Some(serde_json::from_str(&ligne).unwrap()),
            _ => None,
        }
    }

    pub async fn suivant(&mut self) -> ServerMsg {
        self.peut_etre().await.expect("le serveur a raccroché")
    }

    /// Lit jusqu'au premier message que `choix` retient.
    pub async fn attendre<T>(&mut self, mut choix: impl FnMut(ServerMsg) -> Option<T>) -> T {
        loop {
            let msg = self.suivant().await;
            if let Some(v) = choix(msg) {
                return v;
            }
        }
    }
}

/// Le nombre avec lequel le relais a fermé, sans un mot.
fn raison_de(fin: quinn::ConnectionError) -> u8 {
    match fin {
        quinn::ConnectionError::ApplicationClosed(f) => {
            assert!(f.reason.is_empty());
            f.error_code.into_inner() as u8
        }
        autre => panic!("fermé autrement : {autre:?}"),
    }
}

/// Un jeu d'essai, réduit au protocole de salle : des trames `longueur u32,
/// type u8, corps`, et des datagrammes.
#[derive(Debug)]
pub struct Jeu {
    pub conn: quinn::Connection,
    pub envoi: quinn::SendStream,
    recu: quinn::RecvStream,
    _endpoint: quinn::Endpoint,
}

impl Jeu {
    /// Connecté, sans avoir encore rien dit.
    pub async fn connecter(addr: SocketAddr) -> Self {
        Self::par(client(Some(ki_protocol::ALPN_SALLE), Duration::from_secs(6)), addr).await
    }

    pub async fn par(endpoint: quinn::Endpoint, addr: SocketAddr) -> Self {
        Self::ouvrir(endpoint, addr).await.unwrap()
    }

    /// Connecté, son fil ouvert. Le relais peut fermer dès la poignée de main,
    /// avant même le fil : c'est un refus comme un autre, avec sa raison.
    async fn ouvrir(endpoint: quinn::Endpoint, addr: SocketAddr) -> Result<Self, u8> {
        let conn = patienter("la poignée de main", endpoint.connect(addr, "ki-salle").unwrap()).await.unwrap();
        match patienter("le fil", conn.open_bi()).await {
            Ok((envoi, recu)) => Ok(Self { conn, envoi, recu, _endpoint: endpoint }),
            Err(e) => Err(raison_de(e)),
        }
    }

    /// Montre son billet. Rend son numéro, ou la raison du refus.
    pub async fn entrer(addr: SocketAddr, billet: &[u8]) -> Result<(Self, u16), u8> {
        let mut jeu = Self::ouvrir(client(Some(ki_protocol::ALPN_SALLE), Duration::from_secs(6)), addr).await?;
        let trame = [&33u32.to_be_bytes()[..], &[0x01], billet].concat();
        let _ = jeu.envoi.write_all(&trame).await;
        match jeu.trame().await {
            Some((0x02, n)) => Ok((jeu, u16::from_be_bytes([n[0], n[1]]))),
            Some((0x03, raison)) => Err(raison[0]),
            None => Err(jeu.fermeture().await),
            autre => panic!("ni bienvenue ni refus : {autre:?}"),
        }
    }

    pub async fn dire(&mut self, genre: u8, corps: &[u8]) {
        let trame = [&(1 + corps.len() as u32).to_be_bytes()[..], &[genre], corps].concat();
        patienter("l'envoi d'une trame", self.envoi.write_all(&trame)).await.unwrap();
    }

    pub async fn paquet(&mut self, a: u16, contenu: &[u8]) {
        self.dire(0x10, &[&a.to_be_bytes()[..], contenu].concat()).await;
    }

    /// La prochaine trame, `None` quand le fil est fini ou perdu.
    pub async fn trame(&mut self) -> Option<(u8, Vec<u8>)> {
        patienter("une trame", async {
            let mut longueur = [0; 4];
            self.recu.read_exact(&mut longueur).await.ok()?;
            let mut trame = vec![0; u32::from_be_bytes(longueur) as usize];
            self.recu.read_exact(&mut trame).await.ok()?;
            Some((trame.remove(0), trame))
        })
        .await
    }

    /// Le prochain paquet : son expéditeur et son contenu.
    pub async fn paquet_recu(&mut self) -> (u16, Vec<u8>) {
        match self.trame().await {
            Some((0x10, mut corps)) => {
                let contenu = corps.split_off(2);
                (u16::from_be_bytes([corps[0], corps[1]]), contenu)
            }
            autre => panic!("pas un paquet : {autre:?}"),
        }
    }

    pub fn rapide(&self, a: u16, contenu: &[u8]) {
        self.conn.send_datagram([&a.to_be_bytes()[..], contenu].concat().into()).unwrap();
    }

    pub async fn rapide_recu(&self) -> (u16, Vec<u8>) {
        let recu = patienter("un datagramme", self.conn.read_datagram()).await.unwrap();
        (u16::from_be_bytes([recu[0], recu[1]]), recu[2..].to_vec())
    }

    /// Le nombre avec lequel le relais a fermé.
    pub async fn fermeture(&mut self) -> u8 {
        raison_de(patienter("la fermeture", self.conn.closed()).await)
    }

    /// S'en va comme il se doit : le fil fini et lu, puis la connexion.
    pub async fn partir(&mut self) {
        self.envoi.finish().unwrap();
        let _ = patienter("la fin du fil", self.envoi.stopped()).await;
        self.conn.close(0u32.into(), b"");
    }
}
