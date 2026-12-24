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
}
