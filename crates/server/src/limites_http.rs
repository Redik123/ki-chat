//! Les bornes des écoutes HTTPS : qui a le droit de faire lire un corps de
//! requête au serveur, combien de connexions une adresse peut tenir ouvertes,
//! et combien de temps une connexion a pour dire ce qu'elle veut.
//!
//! # Authentifier avant de lire
//!
//! Un gestionnaire qui prend `body: Bytes` (ou `Json<…>`) fait lire **tout**
//! le corps à axum avant de s'exécuter — donc avant de regarder le jeton.
//! Sans compte, des envois concurrents de 25 Mo faisaient ainsi monter la
//! mémoire du serveur jusqu'à ce que le système le tue. Les extracteurs de
//! [`Session`] et de [`PlaceEnvoi`] travaillent sur les seuls en-têtes, et
//! axum les exécute **avant** l'extracteur du corps : un refus ici, et le
//! corps n'est jamais lu.
//!
//! # Tenir la porte
//!
//! axum-server construit hyper sans horloge : sans elle, hyper n'applique
//! aucun délai de lecture des en-têtes, et une connexion qui les envoie au
//! compte-gouttes reste ouverte indéfiniment. [`borner`] lui en donne une ;
//! [`Limiteur`] plafonne en plus le nombre de connexions, au total et par
//! adresse, **avant** même la poignée de main TLS.

use std::collections::HashMap;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::StatusCode;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

use ki_protocol::UserId;

use crate::state::AppState;

/// Le membre d'une requête HTTP, reconnu à son jeton de session
/// (`x-ki-token`, en hexadécimal) — sans rien lire du corps.
pub struct Session {
    pub user_id: UserId,
    pub username: String,
}

impl FromRequestParts<Arc<AppState>> for Session {
    type Rejection = (StatusCode, &'static str);

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let token = parts
            .headers
            .get("x-ki-token")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| u64::from_str_radix(s, 16).ok());
        match token.and_then(|t| state.user_by_voice_token(t)) {
            Some((user_id, username)) => Ok(Session { user_id, username }),
            None => Err((StatusCode::UNAUTHORIZED, "jeton invalide")),
        }
    }
}

/// Envois de fichiers lus en même temps, tout le serveur confondu. Chacun
/// tient son corps en mémoire — jusqu'à 25 Mo pour `/upload`, 8 Mo pour un
/// morceau : huit à la fois, c'est au pire 200 Mo, et jamais davantage.
pub const ENVOIS_SIMULTANES: usize = 8;

/// Et par membre : quatre, comme les envois par morceaux qu'il peut tenir
/// ouverts. Sans cette borne, un seul compte prenait les huit places — et
/// les gardait, en annonçant un corps qu'il n'envoyait jamais.
pub const ENVOIS_PAR_MEMBRE: usize = 4;

/// Le temps laissé au corps d'un envoi : pas plus de trente secondes sans
/// un octet, pas plus de dix minutes en tout. hyper ne borne que les
/// en-têtes ; sans ces deux délais, une place d'envoi se tenait indéfiniment.
const CORPS_SILENCE: Duration = Duration::from_secs(30);
const CORPS_TOTAL: Duration = Duration::from_secs(10 * 60);

/// Une place parmi les envois en cours, prise **avant** de lire le corps et
/// rendue avec la requête. Elle dit aussi **qui** envoie : la session et le
/// droit de partager sont vérifiés ici, sur les seuls en-têtes — un membre
/// sans ce droit ne prend pas de place, et ne fait rien lire.
///
/// Plus de place : 503 (le serveur) ou 429 (ce membre), et le client réessaie.
pub struct PlaceEnvoi {
    pub user_id: UserId,
    pub username: String,
    _permis: tokio::sync::OwnedSemaphorePermit,
    _sienne: PlaceDuMembre,
}

/// La place d'un membre parmi ses propres envois, rendue en tombant.
struct PlaceDuMembre {
    compte: Arc<Mutex<HashMap<UserId, usize>>>,
    user_id: UserId,
}

impl PlaceDuMembre {
    fn prendre(compte: &Arc<Mutex<HashMap<UserId, usize>>>, user_id: UserId) -> Option<Self> {
        let mut c = compte.lock().unwrap();
        let siennes = c.entry(user_id).or_insert(0);
        if *siennes >= ENVOIS_PAR_MEMBRE {
            return None;
        }
        *siennes += 1;
        Some(PlaceDuMembre { compte: compte.clone(), user_id })
    }
}

impl Drop for PlaceDuMembre {
    fn drop(&mut self) {
        let mut c = self.compte.lock().unwrap();
        if let Some(n) = c.get_mut(&self.user_id) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                c.remove(&self.user_id);
            }
        }
    }
}

impl FromRequestParts<Arc<AppState>> for PlaceEnvoi {
    type Rejection = (StatusCode, &'static str);

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let Session { user_id, username } = Session::from_request_parts(parts, state).await?;
        if !state.holds(user_id, ki_protocol::perm::UPLOAD_FILE) {
            tracing::warn!("envoi refusé : {username} (id {user_id}) n'a pas le droit de partager");
            return Err((StatusCode::FORBIDDEN, "tu n'as pas le droit de partager des fichiers"));
        }
        let Some(sienne) = PlaceDuMembre::prendre(&state.envois_par_membre, user_id) else {
            return Err((
                StatusCode::TOO_MANY_REQUESTS,
                "trop d'envois en cours de ta part — attends qu'ils finissent",
            ));
        };
        match state.envois_http.clone().try_acquire_owned() {
            Ok(permis) => Ok(PlaceEnvoi { user_id, username, _permis: permis, _sienne: sienne }),
            Err(_) => Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "trop d'envois en cours sur le serveur — réessaie dans un instant",
            )),
        }
    }
}

/// Lit le corps d'un envoi, `max` octets au plus, sans attendre
/// indéfiniment : [`CORPS_SILENCE`] sans rien recevoir, ou [`CORPS_TOTAL`]
/// en tout, et la requête est rendue — avec sa place.
pub async fn lire_corps(corps: axum::body::Body, max: usize) -> Result<bytes::Bytes, (StatusCode, &'static str)> {
    lire_corps_sous(corps, max, CORPS_SILENCE, CORPS_TOTAL).await
}

/// [`lire_corps`], avec ses deux délais en clair — pour les tests.
async fn lire_corps_sous(
    corps: axum::body::Body,
    max: usize,
    silence: Duration,
    total: Duration,
) -> Result<bytes::Bytes, (StatusCode, &'static str)> {
    use futures_util::StreamExt as _;
    let mut flux = corps.into_data_stream();
    let mut lu: Vec<u8> = Vec::new();
    let fin = tokio::time::Instant::now() + total;
    loop {
        let reste = fin.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(silence.min(reste), flux.next()).await {
            Err(_) => return Err((StatusCode::REQUEST_TIMEOUT, "envoi trop lent ou interrompu — réessaie")),
            Ok(None) => return Ok(bytes::Bytes::from(lu)),
            Ok(Some(Err(_))) => return Err((StatusCode::BAD_REQUEST, "envoi interrompu")),
            Ok(Some(Ok(bloc))) => {
                if lu.len() + bloc.len() > max {
                    return Err((StatusCode::PAYLOAD_TOO_LARGE, "fichier trop gros"));
                }
                lu.extend_from_slice(&bloc);
            }
        }
    }
}

/// Connexions HTTPS ouvertes au plus, toutes adresses confondues.
const CONNEXIONS_MAX: usize = 1024;
/// Et d'une même adresse. Large : trente joueurs derrière une même box, un
/// navigateur par porte web et les clients ki-chat qui gardent leurs
/// connexions ouvertes. Il ne vise que les milliers de connexions lentes.
const CONNEXIONS_PAR_ADRESSE: usize = 128;
/// Le temps laissé à une connexion pour envoyer les en-têtes d'une requête —
/// y compris la suivante, sur une connexion gardée ouverte.
const DELAI_EN_TETES: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Compte {
    total: usize,
    par_adresse: HashMap<IpAddr, usize>,
}

/// Le plafond des connexions, posé sous TLS : une connexion refusée ne coûte
/// ni poignée de main ni tampon. Partagé par les deux écoutes.
#[derive(Clone, Default)]
pub struct Limiteur {
    compte: Arc<Mutex<Compte>>,
}

impl Limiteur {
    fn prendre(&self, ip: IpAddr) -> Option<Place> {
        let mut compte = self.compte.lock().unwrap();
        let de_l_adresse = compte.par_adresse.get(&ip).copied().unwrap_or(0);
        if compte.total >= CONNEXIONS_MAX || de_l_adresse >= CONNEXIONS_PAR_ADRESSE {
            return None;
        }
        compte.total += 1;
        compte.par_adresse.insert(ip, de_l_adresse + 1);
        Some(Place {
            compte: self.compte.clone(),
            ip,
        })
    }
}

/// Une connexion comptée : rendue quand la connexion se ferme.
pub struct Place {
    compte: Arc<Mutex<Compte>>,
    ip: IpAddr,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut compte = self.compte.lock().unwrap();
        compte.total = compte.total.saturating_sub(1);
        if let Some(n) = compte.par_adresse.get_mut(&self.ip) {
            *n = n.saturating_sub(1);
            // L'adresse disparaît avec sa dernière connexion : la table ne
            // garde pas une ligne par visiteur passé.
            if *n == 0 {
                compte.par_adresse.remove(&self.ip);
            }
        }
    }
}

/// Le flux d'une connexion admise, avec sa place : tout est délégué.
pub struct AvecPlace {
    flux: TcpStream,
    _place: Place,
}

impl AsyncRead for AvecPlace {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.flux).poll_read(cx, buf)
    }
}

impl AsyncWrite for AvecPlace {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.flux).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.flux).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.flux).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.flux).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.flux.is_write_vectored()
    }
}

impl<S> axum_server::accept::Accept<TcpStream, S> for Limiteur {
    type Stream = AvecPlace;
    type Service = S;
    type Future = std::future::Ready<io::Result<(AvecPlace, S)>>;

    fn accept(&self, flux: TcpStream, service: S) -> Self::Future {
        let ip = match flux.peer_addr() {
            Ok(adresse) => adresse.ip(),
            Err(e) => return std::future::ready(Err(e)),
        };
        std::future::ready(match self.prendre(ip) {
            Some(place) => Ok((AvecPlace { flux, _place: place }, service)),
            None => {
                tracing::debug!("connexion HTTPS refusée : trop de connexions ({ip})");
                Err(io::Error::other("trop de connexions"))
            }
        })
    }
}

/// Donne une horloge à hyper, donc un délai de lecture des en-têtes
/// ([`DELAI_EN_TETES`]) qui vaut aussi pour l'attente de la requête
/// suivante sur une connexion gardée ouverte. L'horloge **avant** le délai :
/// hyper panique sur un délai sans horloge.
pub fn borner(builder: &mut hyper_util::server::conn::auto::Builder<hyper_util::rt::TokioExecutor>) {
    builder
        .http1()
        .timer(hyper_util::rt::TokioTimer::new())
        .header_read_timeout(DELAI_EN_TETES);
    builder.http2().timer(hyper_util::rt::TokioTimer::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    const IP: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 7));

    /// Un membre ne tient pas plus de places d'envoi que son plafond, et une
    /// requête finie rend la sienne.
    #[test]
    fn un_membre_ne_prend_pas_toutes_les_places_d_envoi() {
        let compte: Arc<Mutex<HashMap<UserId, usize>>> = Default::default();
        let siennes: Vec<PlaceDuMembre> =
            (0..ENVOIS_PAR_MEMBRE).map(|_| PlaceDuMembre::prendre(&compte, 7).expect("sous le plafond")).collect();
        assert!(PlaceDuMembre::prendre(&compte, 7).is_none());
        assert!(PlaceDuMembre::prendre(&compte, 8).is_some(), "un autre membre passe");
        drop(siennes);
        assert!(PlaceDuMembre::prendre(&compte, 7).is_some());
        assert!(compte.lock().unwrap().is_empty(), "rien ne traîne une fois tout rendu");
    }

    /// Un corps qui n'arrive pas ne tient pas la requête : le silence est
    /// borné, la durée totale aussi, et la taille comme avant.
    #[tokio::test]
    async fn le_corps_d_un_envoi_ne_se_fait_pas_attendre() {
        use axum::body::Body;
        use futures_util::StreamExt as _;
        type Bloc = Result<bytes::Bytes, std::io::Error>;
        let bloc = |n: usize| -> Bloc { Ok(bytes::Bytes::from(vec![7u8; n])) };
        // Les délais du test : 150 ms de silence, 600 ms en tout.
        let (silence, total) = (Duration::from_millis(150), Duration::from_millis(600));
        let lire = |corps: Body, max: usize| lire_corps_sous(corps, max, silence, total);

        let entier = Body::from_stream(futures_util::stream::iter([bloc(10), bloc(20)]));
        assert_eq!(lire(entier, 100).await.unwrap().len(), 30);
        let trop = Body::from_stream(futures_util::stream::iter([bloc(60), bloc(60)]));
        assert_eq!(lire(trop, 100).await.unwrap_err().0, StatusCode::PAYLOAD_TOO_LARGE);

        // Dix octets, puis plus rien : le silence est borné.
        let muet = Body::from_stream(futures_util::stream::iter([bloc(10)]).chain(futures_util::stream::pending::<Bloc>()));
        let debut = std::time::Instant::now();
        assert_eq!(lire(muet, 100).await.unwrap_err().0, StatusCode::REQUEST_TIMEOUT);
        assert!(debut.elapsed() < total, "rendu au silence, pas à la durée totale : {:?}", debut.elapsed());

        // Un octet toutes les 50 ms : jamais muet, mais pas éternel.
        let goutte = Body::from_stream(futures_util::stream::unfold((), |()| async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Some((Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"x")), ()))
        }));
        let debut = std::time::Instant::now();
        assert_eq!(lire(goutte, 1 << 20).await.unwrap_err().0, StatusCode::REQUEST_TIMEOUT);
        assert!(debut.elapsed() >= total && debut.elapsed() < total * 4, "{:?}", debut.elapsed());
    }

    /// Une adresse ne tient pas plus de connexions que son plafond, et une
    /// connexion fermée rend sa place.
    #[test]
    fn une_adresse_est_plafonnee_et_recupere_ses_places() {
        let limiteur = Limiteur::default();
        let places: Vec<Place> = (0..CONNEXIONS_PAR_ADRESSE)
            .map(|_| limiteur.prendre(IP).expect("sous le plafond"))
            .collect();
        assert!(limiteur.prendre(IP).is_none());
        let autre = IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 9));
        assert!(limiteur.prendre(autre).is_some(), "une autre adresse passe");
        drop(places);
        assert!(limiteur.prendre(IP).is_some());
        // Rien ne traîne dans la table une fois tout rendu.
        assert!(limiteur.compte.lock().unwrap().par_adresse.is_empty());
    }
}
