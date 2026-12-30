//! Transport QUIC : contrôle (flux fiable, JSON ligne à ligne) + voix
//! (datagrammes non fiables) sur UNE connexion par client, chiffrée TLS 1.3.
//!
//! - Le certificat auto-signé est généré au premier démarrage et persisté
//!   dans data/ (les clients d'un serveur privé ne vérifient pas la chaîne :
//!   le transport est chiffré, et la voix reste en plus chiffrée de bout en
//!   bout — le serveur ne peut pas l'écouter).
//! - Plus de jeton dans les paquets voix : un datagramme arrive sur la
//!   connexion authentifiée de son émetteur, le serveur vérifie simplement
//!   que l'en-tête porte le bon user_id.
//! - Le serveur mesure les pertes montantes de chaque émetteur (trous de
//!   compteurs) et les lui signale toutes les 5 s (débit adaptatif client).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use ki_protocol::{parse_voice_packet, ChatRecord, ClientMsg, ServerMsg, UserId};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use crate::state::{now_millis, Accueil, AppState, ConnectedUser, JetonSas};

/// Longueur maximale d'un motif de modération ou d'une étiquette
/// d'invitation. Ces chaînes viennent du client et finissent dans un fichier
/// de journal ainsi que dans l'interface des autres : elles se bornent et se
/// nettoient comme n'importe quel texte reçu.
const MAX_REASON: usize = 200;

/// Ce qu'un inconnu peut nous faire garder, par connexion : de quoi
/// s'identifier, rien de plus. Les vraies bornes viennent une fois qu'on sait
/// qui parle ([`elargir`] pour un membre, `salle` pour un jeu) — quinn laisse
/// relever ces deux-là en cours de route, et le client reçoit la suite sans
/// rien avoir à demander. Un pair qui en envoie davantage d'ici là n'est pas
/// refusé : il attend.
const FENETRE_INCONNU: u32 = 16 * 1024;
/// La première ligne d'un client, `Auth` : pseudo, mot de passe et code
/// d'invitation, chacun à sa longueur maximale et tous leurs caractères
/// échappés, en font moins de trois Kio.
const LIGNE_INCONNU: usize = 8 * 1024;
/// La poignée de main finie, ou la connexion abandonnée. Moins longtemps
/// quand le sas se resserre ([`JetonSas::delai`]), comme les deux suivants.
const DELAI_POIGNEE: Duration = Duration::from_secs(10);
/// Le flux de contrôle ouvert, puis sa première ligne : autant pour chacun.
const DELAI_AUTH: Duration = Duration::from_secs(10);
/// Les datagrammes reçus et pas encore lus : ils se lisent à mesure, celui
/// qui attend est en retard. Une seconde de voix et de son de jeu en fait
/// trente Kio ; au-delà, les plus vieux partent. Ce réglage-ci ne se change
/// pas en cours de route.
const DATAGRAMMES_RECUS: usize = 128 * 1024;

/// Les bornes d'un membre identifié : la place de la vidéo.
fn elargir(conn: &quinn::Connection) {
    // Le défaut est ILLIMITÉ : un pair authentifié pouvait faire tamponner
    // des centaines de Mo par le serveur sans qu'il accepte un seul flux.
    conn.set_receive_window(quinn::VarInt::from_u32(16 * 1024 * 1024));
    // Le défaut (100) plafonnerait le relais vidéo à 100 trames en vol.
    conn.set_max_concurrent_uni_streams(quinn::VarInt::from_u32(256));
}

/// Le certificat est **reçu** et non chargé ici : il est aussi celui du
/// partage de fichiers, et le charger de chaque côté en produisait deux
/// différents au premier démarrage — les deux appels constatant l'absence
/// avant que l'autre n'ait écrit. Le serveur présentait alors deux identités,
/// puis refusait de redémarrer sur la paire incohérente restée sur le disque.
pub async fn run(
    state: Arc<AppState>,
    ecoute: std::net::SocketAddr,
    cert: rustls::pki_types::CertificateDer<'static>,
    key: rustls::pki_types::PrivateKeyDer<'static>,
) -> anyhow::Result<()> {
    let endpoint = ouvrir(ecoute, cert, key)?;
    tracing::info!("QUIC en écoute sur {ecoute}/udp (contrôle + voix)");
    accueillir(state, endpoint).await;
    Ok(())
}

/// Le point d'écoute, réglé.
pub(crate) fn ouvrir(
    ecoute: std::net::SocketAddr,
    cert: rustls::pki_types::CertificateDer<'static>,
    key: rustls::pki_types::PrivateKeyDer<'static>,
) -> anyhow::Result<quinn::Endpoint> {
    // *ring*, comme le client (`ki_client_quic::fournisseur_tls`) : rustls
    // 0.23.48 le dit obsolète faute d'échange de clés post-quantique, mais
    // il reste sûr pour l'échange classique ; le passage à aws-lc se fera
    // des deux côtés à la fois.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut crypto = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .context("TLS 1.3")?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .context("certificat TLS")?;
    // ki-chat, et les jeux qu'il lance : deux protocoles, un seul port. Celui
    // que la poignée de main retient décide de la suite.
    crypto.alpn_protocols = vec![b"ki-chat".to_vec(), ki_protocol::ALPN_SALLE.to_vec()];

    let mut server_config = quinn::ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(crypto)?,
    ));
    // Une arrivée attend ici le temps que la boucle d'accueil la prenne :
    // quelques microsecondes. Ces files n'ont pas à être profondes.
    server_config.max_incoming(crate::state::SAS_MAX as usize);
    server_config.incoming_buffer_size(u64::from(FENETRE_INCONNU));
    server_config.incoming_buffer_size_total(4 * 1024 * 1024);
    let transport = Arc::get_mut(&mut server_config.transport).expect("transport config unique");
    // L'inactivité tolérée est le plus court des deux délais annoncés. Le PC
    // annonce quinze secondes et bat lui-même toutes les deux (voir le
    // client) : un PC parti brutalement disparaît en quinze secondes, sans
    // rester en **fantôme** dans la liste et le salon vocal. Le téléphone
    // annonce quarante et bat à son rythme, lent en arrière-plan : le
    // serveur l'accepte, et ne bat plus lui-même — son battement toutes les
    // deux secondes réveillait la radio du téléphone sans arrêt.
    // Quarante secondes : `ki_client_quic::INACTIVITE_MOBILE`.
    transport.max_idle_timeout(Some(Duration::from_secs(40).try_into()?));
    transport.keep_alive_interval(None);
    // Anti-bufferbloat : le défaut d'1 Mio peut mettre ~2 minutes de voix en
    // file sous congestion. 32 Kio ≈ 1 s d'audio : au-delà, on jette du vieux.
    transport.datagram_send_buffer_size(32 * 1024);
    transport.datagram_receive_buffer_size(Some(DATAGRAMMES_RECUS));
    // Petit d'abord, large une fois identifié : voir [`elargir`]. Un client
    // n'ouvre jamais qu'un flux bidirectionnel, celui du contrôle ; un jeu,
    // de même, un seul fil.
    transport.receive_window(quinn::VarInt::from_u32(FENETRE_INCONNU));
    transport.max_concurrent_bidi_streams(quinn::VarInt::from_u32(1));
    transport.max_concurrent_uni_streams(quinn::VarInt::from_u32(0));
    // Ce que le serveur peut avoir envoyé sans accusé de réception : le
    // défaut (10 Mio) laissait, vers un spectateur dont le lien ne suit pas
    // la vidéo, s'empiler dix secondes de trames périmées — et la voix de
    // tout le salon faisait la queue derrière. 1 Mio à 30 ms d'aller-retour
    // suffit encore à 250 Mbit/s ; au-delà, la tâche de diffusion bloque,
    // jette, et fait repartir le spectateur d'une trame clé.
    transport.send_window(1024 * 1024);
    // BBR plutôt que Cubic : il vise le débit du goulot sans remplir les
    // tampons des routeurs, là où Cubic les gonfle jusqu'à la perte — et ces
    // tampons pleins, c'est du retard pour chaque paquet de voix.
    transport.congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()));

    let endpoint = quinn::Endpoint::server(server_config, ecoute)?;
    tune_socket();
    Ok(endpoint)
}

/// La boucle d'accueil : chaque arrivée passe par le sas, puis vit dans sa
/// tâche.
pub(crate) async fn accueillir(state: Arc<AppState>, endpoint: quinn::Endpoint) {
    // Les refus se disent une fois toutes les dix secondes au plus, avec
    // leur nombre : le journal d'un serveur assailli reste lisible. Sans
    // adresse : elle peut être celle d'un joueur dont le jeu frappe ici.
    let mut refus = 0u32;
    let mut dit: Option<Instant> = None;
    while let Some(incoming) = endpoint.accept().await {
        let peer = incoming.remote_address().ip();
        let jeton = match state.sas.accueillir(peer, incoming.remote_address_validated()) {
            Accueil::Entrer(jeton) => jeton,
            Accueil::Prouver => {
                // Déjà prouvée, `retry` rendrait l'arrivée en erreur, et la
                // lâcher la refuse : rien de plus à faire.
                let _ = incoming.retry();
                continue;
            }
            Accueil::Refuser => {
                incoming.refuse();
                refus += 1;
                if dit.is_none_or(|d| d.elapsed() >= Duration::from_secs(10)) {
                    tracing::warn!("sas plein : {refus} connexion(s) refusée(s)");
                    refus = 0;
                    dit = Some(Instant::now());
                }
                continue;
            }
        };
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_connection(state, incoming, jeton).await {
                tracing::debug!("connexion terminée : {e:#}");
            }
        });
    }
}

/// Le marquage DSCP EF et les buffers sont gérés par quinn/OS ; ce point
/// d'extension reste pour un réglage futur du socket de l'endpoint.
fn tune_socket() {}

/// Lit une ligne du flux de contrôle, en refusant celles qui dépassent
/// [`ki_protocol::MAX_LINE`].
///
/// `AsyncBufReadExt::lines()` ferait grandir son tampon jusqu'au prochain
/// saut de ligne, sans limite : un client qui n'en envoie jamais épuiserait
/// la mémoire du serveur avant même de s'authentifier. On borne donc chaque
/// lecture, et une ligne trop longue termine la connexion.
async fn read_line<R>(reader: &mut R) -> anyhow::Result<Option<String>>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    read_line_max(reader, ki_protocol::MAX_LINE).await
}

/// Comme [`read_line`], avec sa propre borne.
async fn read_line_max<R>(reader: &mut R, max: usize) -> anyhow::Result<Option<String>>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    use tokio::io::AsyncReadExt as _;

    let mut buf = Vec::new();
    let limit = max as u64 + 1;
    reader.take(limit).read_until(b'\n', &mut buf).await?;

    if buf.len() > max {
        anyhow::bail!("ligne de contrôle trop longue");
    }
    // Pas de saut de ligne : le flux s'est refermé (éventuellement au
    // milieu d'un message), il n'y a plus rien à lire.
    if buf.last() != Some(&b'\n') {
        return Ok(None);
    }
    buf.pop();
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(Some(String::from_utf8(buf)?))
}

/// Le protocole retenu par la poignée de main (ALPN).
fn protocole_de(conn: &quinn::Connection) -> Option<Vec<u8>> {
    let donnees = conn.handshake_data()?.downcast::<quinn::crypto::rustls::HandshakeData>().ok()?;
    donnees.protocol
}

/// Une connexion, de la poignée de main à la fin.
///
/// `jeton` : sa place dans le sas, réservée le temps de s'authentifier et
/// rendue par son `Drop` — donc sur TOUS les chemins de sortie de la phase 1,
/// refus et erreurs compris.
async fn handle_connection(
    state: Arc<AppState>,
    incoming: quinn::Incoming,
    jeton: JetonSas,
) -> anyhow::Result<()> {
    let conn = tokio::time::timeout(jeton.delai(DELAI_POIGNEE), incoming)
        .await
        .context("poignée de main trop longue")?
        .context("poignée de main QUIC")?;
    if protocole_de(&conn).as_deref() == Some(ki_protocol::ALPN_SALLE) {
        let relais = &state.jeux.relais;
        crate::salle::servir(relais, conn, jeton, |partie| crate::jeux::salle_a_change(&state, partie)).await;
        return Ok(());
    }
    let peer = conn.remote_address().ip();

    // Le client ouvre le flux de contrôle et parle en premier (Auth).
    //
    // Le délai porte sur l'OUVERTURE, et pas seulement sur la première ligne
    // qu'elle transporte. C'est toute la question : le délai de dix secondes
    // plus bas ne couvrait que la lecture, si bien qu'une connexion qui ne
    // demandait jamais de flux attendait ici pour toujours — les keep-alives
    // de QUIC tenant l'expiration d'inactivité en échec.
    let (mut send, recv) = tokio::time::timeout(jeton.delai(DELAI_AUTH), conn.accept_bi())
        .await
        .context("délai d'ouverture du flux de contrôle dépassé")?
        .context("flux de contrôle")?;
    // Le contrôle passe devant tout média : un KeyframeRequest ne doit
    // jamais attendre derrière 200 Ko de trame vidéo.
    let _ = send.set_priority(10);
    let mut lines = BufReader::new(recv);

    // --- Phase 1 : authentification ---
    let first = tokio::time::timeout(jeton.delai(DELAI_AUTH), read_line_max(&mut lines, LIGNE_INCONNU))
        .await
        .context("délai d'authentification dépassé")?
        .context("flux fermé")?
        .unwrap_or_default();
    let Ok(ClientMsg::Auth {
        username,
        password,
        invite,
        protocole,
        appareil,
        version,
    }) = serde_json::from_str::<ClientMsg>(&first)
    else {
        send_direct(
            &mut send,
            &ServerMsg::Error {
                message: "le premier message doit être auth".into(),
            },
        )
        .await;
        return Ok(());
    };
    // Bornes sur les champs d'authentification : ils arrivent avant tout
    // contrôle d'identité, donc de n'importe qui.
    let username = username.trim().to_string();
    // « (web) » à la fin est la marque des invités des portes web : un
    // compte ne peut pas la porter, sinon un membre se ferait passer pour
    // un inconnu — ou l'inverse.
    if username.is_empty()
        || username.chars().count() > ki_protocol::MAX_USERNAME
        || username.chars().any(|c| c.is_control())
        || username.to_lowercase().ends_with("(web)")
    {
        send_direct(
            &mut send,
            &ServerMsg::Error {
                message: "pseudo invalide".into(),
            },
        )
        .await;
        return Ok(());
    }
    if password.len() > ki_protocol::MAX_PASSWORD {
        send_direct(
            &mut send,
            &ServerMsg::Error {
                message: "mot de passe trop long".into(),
            },
        )
        .await;
        return Ok(());
    }
    if invite
        .as_ref()
        .is_some_and(|c| c.len() > ki_protocol::MAX_INVITE)
    {
        send_direct(
            &mut send,
            &ServerMsg::Error {
                message: "code d'invitation invalide".into(),
            },
        )
        .await;
        return Ok(());
    }
    // Anti-force brute. Le refus intervient **avant** le hachage : une
    // tentative bloquée ne coûte alors qu'une recherche dans une table,
    // là où un Argon2id coûte de la mémoire et du temps par essai. Et
    // l'essai admis est **réservé** du même geste : il compte parmi les
    // « en cours » jusqu'à son verdict (voir `Throttle::reserver`).
    let essai = match state.throttle.reserver(peer, &username) {
        Ok(essai) => essai,
        Err(refus) => {
            send_direct(
                &mut send,
                &ServerMsg::Error {
                    message: refus.message(),
                },
            )
            .await;
            tracing::warn!("tentative refusée : {username} depuis {peer} ({refus:?})");
            return Ok(());
        }
    };
    // Un jeton Argon2 avant de hacher : leur nombre est plafonné pour tout
    // le serveur (`state::ARGON2_SIMULTANES`). L'attente est bornée — au
    // pire, un serveur assiégé répond « occupé » plutôt que de mourir.
    let Ok(Ok(permis)) =
        tokio::time::timeout(Duration::from_secs(15), state.argon2.clone().acquire_owned()).await
    else {
        send_direct(
            &mut send,
            &ServerMsg::Error {
                message: "serveur occupé — réessaie dans un instant".into(),
            },
        )
        .await;
        return Ok(());
    };

    // Argon2id est volontairement lent : le lancer sur un ouvrier de la
    // boucle asynchrone bloquerait tout le trafic du serveur pendant ce
    // temps. Il part donc sur le pool bloquant.
    let auth = {
        let accounts = state.clone();
        let (user, pass, code) = (username.clone(), password.clone(), invite.clone());
        tokio::task::spawn_blocking(move || {
            let _permis = permis;
            accounts
                .accounts
                .authenticate(&user, &pass, code.as_deref(), &accounts.token)
        })
        .await
        .context("tâche d'authentification")?
    };
    let auth = match auth {
        Ok(a) => {
            essai.reussi();
            a
        }
        Err(e) => {
            essai.echoue();
            send_direct(&mut send, &ServerMsg::Error { message: e }).await;
            return Ok(());
        }
    };
    let user_id = auth.id;
    // Expulsé il y a peu : dehors jusqu'à l'échéance, et il apprend
    // pourquoi. Regardé **après** le mot de passe, comme un bannissement :
    // le motif n'est pas pour qui se contente de taper le pseudo.
    if let Some(message) = state.expulsion_en_cours(user_id) {
        send_direct(&mut send, &ServerMsg::Error { message }).await;
        return Ok(());
    }
    // Un lien d'invitation permanent n'est acceptable que s'il laisse une
    // trace : on consigne ici quel code a créé quel compte, depuis quelle
    // adresse. C'est la contrepartie de la permanence.
    if let Some(code) = &auth.created_with {
        state.audit.record(
            "invite.use",
            &username,
            "",
            &format!("{code} depuis {peer}"),
        );
    }
    // Un compte peut être ouvert sur un PC et sur un téléphone à la fois, une
    // connexion par appareil. Un appareil inconnu de cette version compte
    // comme un PC.
    let appareil = match appareil {
        ki_protocol::Appareil::Mobile => ki_protocol::Appareil::Mobile,
        _ => ki_protocol::Appareil::Pc,
    };
    // Une session déjà ouverte sur ce compte **depuis le même appareil** cède
    // la place à la nouvelle ; celle de l'autre appareil reste.
    //
    // Refuser était pire : quand l'application se ferme brutalement — ou
    // plante, ou perd le réseau — aucune fermeture propre ne part, et le
    // serveur gardait la session jusqu'à l'expiration d'inactivité de QUIC,
    // 30 secondes pendant lesquelles se reconnecter était impossible. Aucune
    // fermeture propre ne peut couvrir ces cas : c'est donc à l'ouverture
    // que la question se règle. C'est aussi ce que font Discord et Mumble.
    let previous = {
        let users = state.users.lock().unwrap();
        users
            .get(&user_id)
            .and_then(|u| u.liens.iter().find(|l| l.appareil == appareil))
            .map(|l| l.jeton)
    };
    if let Some(jeton) = previous {
        tracing::info!("{username} se reconnecte : la session précédente est fermée");
        state.disconnect_session(user_id, jeton);
    }

    // --- Phase 2 : enregistrement + tâches ---
    elargir(&conn);
    use rand::RngExt;
    let voice_token: u64 = rand::rng().random();
    let (raw_tx, mut rx) = mpsc::channel::<crate::state::Line>(crate::state::OUTBOX_CAP);
    let tx = crate::state::Outbox::new(raw_tx, conn.clone());
    // Les permissions se déduisent des rôles une fois pour toutes ici, et
    // sont rafraîchies à chaque changement : le chemin chaud n'a alors plus
    // à reprendre le magasin de rôles.
    let perms = state.roles.perms_of(&auth.roles);
    let rank = state.roles.rank_of(&auth.roles);
    let color = state.roles.color_of(&auth.roles);
    let is_admin = ki_protocol::perm::has(perms, ki_protocol::perm::ADMINISTRATOR);
    // Les sanctions vocales attendent leur destinataire dans son compte. Les
    // relire ici est ce qui fait qu'un micro coupé le reste après un
    // redémarrage du client — sans quoi la sanction ne durerait que jusqu'au
    // prochain Alt+F4.
    let (force_muted, force_deafened) = state.accounts.voice_sanctions(&username);
    let lien = crate::state::Lien {
        appareil,
        protocole,
        version: version_lisible(&version),
        jeton: voice_token,
        tx: tx.clone(),
        conn: conn.clone(),
        channel: None,
        suit_valorant: false,
    };
    // `Some` : le compte était déjà en ligne sur un autre appareil — il ne
    // « rejoint » pas le serveur, il y ajoute une connexion.
    // Ses budgets anti-abus, s'il vient de partir : une reconnexion ne les
    // remet pas à neuf. Pris avant le verrou des connectés, jamais dessous.
    let budgets = state.reprendre_budgets(user_id);
    let (evincee, deja_en_ligne) = {
        let mut users = state.users.lock().unwrap();
        match users.get_mut(&user_id) {
            Some(u) => {
                let evincee = u
                    .liens
                    .iter()
                    .position(|l| l.appareil == appareil)
                    .map(|i| u.liens.remove(i));
                u.liens.push(lien);
                (evincee.map(|l| (l.conn, l.jeton)), true)
            }
            None => {
                let budgets = budgets.unwrap_or_else(crate::state::BudgetsGardes::neufs);
                users.insert(user_id, ConnectedUser {
                username: username.clone(),
                liens: vec![lien],
                voice: None,
                voix_par: None,
                speaking: false,
                muted: false,
                streaming: None,
                jeu: None,
                en_jeu_depuis: None,
                compte_joue: None,
                pertes_voix: None,
                qualite_voix: None,
                journal_oui: false,
                force_muted,
                force_deafened,
                roles: auth.roles.clone(),
                perms,
                rank,
                color,
                admin: is_admin,
                chat_budget: budgets.chat,
                reaction_budget: budgets.reactions,
                // Les choix se redisent à chaque connexion : ce budget-là
                // repart, sans quoi une reconnexion rapide les ferait taire.
                choix_budget: crate::state::TokenBucket::des_choix(),
                voice_budget: budgets.vocal,
                pokes_ok: None,
                mdp_budget: budgets.mdp,
                photo_budget: budgets.photo,
                recherche_en_cours: budgets.recherche_en_cours,
                riot_budget: budgets.riot,
                });
                (None, false)
            }
        }
    };
    // Deux connexions du même compte arrivées ensemble passaient toutes
    // deux le contrôle de la session précédente, plus haut, avant que
    // l'une ou l'autre soit enregistrée : la seconde écrasait la première
    // dans la table sans la fermer, et celle-ci continuait d'agir au nom du
    // compte. L'écrasement se constate ici, sous le même verrou que
    // l'enregistrement, et la session évincée est fermée.
    //
    // La même chose vaut par appareil : la session évincée est celle du
    // même appareil. Si elle portait la voix, le compte sort du vocal.
    if let Some((ancienne, jeton)) = evincee {
        tracing::info!("{username} : session concurrente évincée");
        ancienne.close(0u32.into(), b"session remplacee");
        let voix_perdue = {
            let mut users = state.users.lock().unwrap();
            users.get_mut(&user_id).is_some_and(|u| {
                let perdue = u.voix_par == Some(jeton);
                if perdue {
                    u.voice = None;
                    u.voix_par = None;
                    u.speaking = false;
                }
                perdue
            })
        };
        if voix_perdue {
            state.fin_de_streams(user_id);
        }
    }
    state.rebuild_voice_routes();
    // Entré : la place du sas est rendue tout de suite. Le plafond borne ce
    // qu'une adresse peut faire ATTENDRE, pas combien de gens elle héberge —
    // trente joueurs derrière une même box ne doivent rien se disputer.
    drop(jeton);

    let _ = tx.send(ServerMsg::Welcome {
        user_id,
        voice_token,
        udp_port: 0, // transport unifié : plus de port voix séparé
        voice_key: ki_protocol::hex_encode(&state.voice_key),
        is_admin,
        perms,
        rank,
        roles: state.roles.list(),
        // Filtrée : un salon restreint ne doit pas seulement être
        // inaccessible, il ne doit pas même se deviner.
        channels: state.visible_channels(user_id),
        server: state.meta.get(),
        // La preuve que le client attend avant de parler de portes.
        portes: true,
        // Et avant d'envoyer ses médailles VALORANT.
        medailles: true,
        // Et son choix pour elles : ce serveur les lit chez HenrikDev.
        choix_medailles: true,
        // Et ses tables de cartes.
        cartes: true,
        // Et ses comptes Riot : il les reçoit, il dit lequel est ouvert.
        comptes_joues: true,
        // Et le journal de ses parties, s'il le veut.
        journal_parties: true,
        // Et la carte tactique de son salon vocal.
        tactique: true,
        // Et les parties de jeu de son salon vocal, avec leur relais.
        jeux: true,
        // Et le fil de la soirée du groupe.
        soiree: true,
        // Et la relecture de son journal des parties.
        journal_lecture: true,
        // Et l'avis quand des fiches VALORANT changent, à qui le demande.
        suivi_valorant: true,
        // Et les parties du groupe, page par page.
        matchs_groupe: true,
        // Et Claude, s'il a sa clé.
        claude: state.claude.actif(),
        // Et le catalogue des modules, à qui le demande.
        modules: true,
        // Et les messages privés entre membres.
        prives: true,
        // Et comment il affiche chaque stream, et leurs vignettes.
        streams_multiples: true,
        // Et le serveur RustDesk du groupe, s'il en a un.
        depannage: state.aide.config(),
        // Et les soirées prévues.
        soirees_prevues: true,
        // Sa version du protocole : un client en retard le dira.
        protocole: ki_protocol::PROTOCOLE,
    });
    // Ses comptes Riot, à lui seul : son client y reconnaîtra celui qu'il
    // a ouvert. Rien de lié, rien à envoyer.
    let mes_comptes = state.valorant.mes_comptes(user_id);
    if !mes_comptes.is_empty() {
        let _ = tx.send(ServerMsg::MesComptes { comptes: mes_comptes });
    }
    tracing::info!("connexion : {username} (id {user_id}, protocole {protocole})");
    // La liste du serveur vient de changer, pour tout le monde — sauf si le
    // compte était déjà là, sur un autre appareil.
    if !deja_en_ligne {
        state.broadcast_all(&ServerMsg::UserJoined {
            user_id,
            username: username.clone(),
        });
    }
    // Le nouveau venu reçoit la liste **entière** : il n'a rien à mettre à
    // jour, il part de rien. Les autres n'ont besoin que de la fiche qui
    // change — la leur n'a pas bougé, ni celle des deux cents comptes hors
    // ligne que porte le roster.
    let _ = tx.send(ServerMsg::Members {
        members: state.roster(),
    });
    // Où il en est dans chaque salon : les pastilles de ce qu'il a manqué.
    // Un client antérieur jette ce message ; un client neuf y lit aussi
    // « ce serveur tient les lus », et se met à envoyer les siens.
    let _ = tx.send(ServerMsg::NonLus {
        salons: non_lus_de(&state, user_id, &username),
    });
    // Ses conversations privées encore en vie, et ce qu'il n'y a pas lu. Un
    // client antérieur jette ce message.
    let prives = state.prives.apercus(user_id, now_millis());
    if !prives.is_empty() {
        let _ = tx.send(ServerMsg::PriveApercus { conversations: prives });
    }
    if let Some(member) = state.member_of(user_id) {
        if deja_en_ligne {
            // Sa fiche change (le badge mobile) : à tous, ses autres appareils
            // compris.
            state.broadcast_all(&ServerMsg::MemberUpdate { member });
        } else {
            state.broadcast_all_except(user_id, &ServerMsg::MemberUpdate { member });
        }
    }
    let _ = tx.send(ServerMsg::MusiqueEtat {
        etat: crate::musique::etat_pour(&state, user_id),
    });
    crate::jeux::accueillir(&state, user_id, &tx);

    // Tâche d'écriture : verse sur le flux de contrôle des lignes **déjà
    // prêtes**.
    //
    // Elle sérialisait chaque message pour son propre compte, si bien qu'une
    // diffusion à trente personnes produisait trente fois le même JSON. La
    // sérialisation — et le garde-fou de longueur qui l'accompagne — a
    // déménagé dans `state::encode`, à l'endroit unique où la ligne naît.
    let en_attente = tx.compteur_octets();
    let writer = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            let ecrit = send.write_all(&line).await;
            en_attente.fetch_sub(line.len(), std::sync::atomic::Ordering::Relaxed);
            if ecrit.is_err() {
                break;
            }
        }
    });

    // Tâche voix : datagrammes entrants -> relais + suivi des pertes.
    let voice = tokio::spawn(voice_task(state.clone(), conn.clone(), user_id, voice_token, tx.clone()));

    // Tâche vidéo : les trames du partage d'écran arrivent chacune dans son
    // flux QUIC unidirectionnel — ingestion durcie, puis relais.
    let stream_in = tokio::spawn(stream_ingest_task(
        state.clone(),
        conn.clone(),
        user_id,
        tx.clone(),
    ));

    // Boucle de contrôle.
    //
    // Le débit de **tout** le flux est borné, et pas seulement celui du chat.
    // Sans ça, un seul compte authentifié saturait le serveur avec des messages
    // minuscules mais coûteux — une requête d'historique relit le fichier du
    // salon sur le pool bloquant, un `request_avatars` engendre des
    // mégaoctets, une alternance `join_voice`/`leave_voice` un roster complet
    // pour tout le monde.
    //
    // Le dépassement **ne ferme pas la session** : la protection de la mémoire,
    // c'est la file d'envoi bornée, qui ne se déclenche que sur un client qui
    // ne lit réellement plus. Ce budget-ci ne protège que du coût de
    // traitement, et fermer sur ce critère atteindrait des clients légitimes —
    // remonter un fil enchaîne les requêtes au rythme des réponses, ce qui sur
    // un réseau local va vite. On refuse donc la requête, et la session
    // continue.
    let mut budget = crate::state::TokenBucket::new(100.0, 200.0);
    // Puis un seau par classe de coût (voir `classe_de`) : le budget commun
    // traitait une recherche dans tous les journaux comme un `Ping`.
    let mut budget_diffusion = crate::state::TokenBucket::new(10.0, 20.0);
    let mut budget_couteux = crate::state::TokenBucket::new(2.0, 10.0);
    let mut budget_dessin = crate::state::TokenBucket::new(30.0, 60.0);
    while let Ok(Some(line)) = read_line(&mut lines).await {
        let Ok(msg) = serde_json::from_str::<ClientMsg>(&line) else {
            let _ = tx.send(ServerMsg::Error {
                message: "message invalide".into(),
            });
            continue;
        };
        let admis = budget.take()
            && match classe_de(&msg) {
                Classe::Leger => true,
                Classe::Diffusion => budget_diffusion.take(),
                Classe::Couteux => budget_couteux.take(),
                Classe::Dessin => budget_dessin.take(),
            };
        if !admis {
            tracing::debug!("{username} dépasse le débit du flux de contrôle : requête ignorée");
            let _ = tx.send(ServerMsg::Error {
                message: "trop de requêtes — ralentis un peu".into(),
            });
            continue;
        }
        handle_msg(&state, user_id, voice_token, &username, msg, &tx);
    }

    // --- Phase 3 : nettoyage ---
    // Sous garde du jeton : si ce compte s'est déjà reconnecté ailleurs, la
    // session en place n'est plus la nôtre et ne doit pas être touchée.
    tracing::info!("déconnexion : {username} (id {user_id})");
    state.disconnect_session(user_id, voice_token);
    voice.abort();
    stream_in.abort();
    writer.abort();
    // Ses repères de lecture partent sur le disque sans attendre la passe
    // suivante : un redémarrage du serveur dans l'intervalle lui aurait
    // rendu ses pastilles. Sur le pool bloquant — c'est une écriture.
    let lus_state = state.clone();
    tokio::task::spawn_blocking(move || lus_state.lus.ecrire_si_sale());
    Ok(())
}

/// Ce qu'un message coûte au serveur, au-delà du budget commun du flux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Classe {
    /// Peu coûteux, ou déjà bridé par un seau propre (chat, vocal, pokes,
    /// photos, mots de passe), ou réservé aux rôles de confiance.
    Leger,
    /// Rediffusé à d'autres : chaque message part vers tout le serveur ou
    /// tout un salon. Dix par seconde, rafale de vingt : un client normal
    /// n'en envoie qu'aux changements d'état.
    Diffusion,
    /// Du disque, du calcul ou un gros envoi : relire des journaux, résumer
    /// le cache VALORANT, lister des comptes ou des fichiers. Deux par
    /// seconde, rafale de dix — de quoi remonter un fil sans attendre.
    Couteux,
    /// Un morceau de trait sur la carte tactique, rediffusé au salon : un
    /// client en envoie vingt par seconde pendant qu'il dessine. Trente par
    /// seconde, rafale de soixante, à part de `Diffusion` pour que dessiner
    /// ne prive pas du chat.
    Dessin,
}

/// La classe de coût de chaque message. Les **sorties** — du vocal, d'une
/// diffusion, d'un visionnage — restent légères quoi qu'il arrive : refuser
/// une sortie laisse quelqu'un dedans sans qu'il le sache.
/// La version annoncée par un client, telle qu'on la garde : elle arrive
/// avant toute authentification, donc de n'importe qui — des caractères
/// visibles seulement, et pas plus de 24.
pub(crate) fn version_lisible(version: &str) -> String {
    version.chars().filter(|c| c.is_ascii_graphic()).take(24).collect()
}

fn classe_de(msg: &ClientMsg) -> Classe {
    match msg {
        ClientMsg::Search { .. }
        | ClientMsg::History { .. }
        | ClientMsg::HistoryBefore { .. }
        | ClientMsg::StatsValorant
        | ClientMsg::SoireeValorant { .. }
        | ClientMsg::MatchsValorant { .. }
        | ClientMsg::MonJournal { .. }
        | ClientMsg::FicheValorant { .. }
        | ClientMsg::RequestAvatars { .. }
        | ClientMsg::AdminListUsers
        | ClientMsg::AdminAuditLog { .. }
        | ClientMsg::AdminListFichiers
        | ClientMsg::AdminListRoles
        | ClientMsg::ClaudeDemander { .. }
        | ClientMsg::ClaudeHistorique { .. }
        | ClientMsg::ClaudeMembres
        | ClientMsg::PriveHistorique { .. }
        | ClientMsg::VignetteDemander { .. }
        | ClientMsg::PorteOuvrir { .. } => Classe::Couteux,
        ClientMsg::Tactique { .. } => Classe::Dessin,
        ClientMsg::GameStatus { .. }
        | ClientMsg::VoiceState { .. }
        | ClientMsg::StreamStart { .. }
        | ClientMsg::StreamMetaUpdate { .. }
        | ClientMsg::Watch { .. }
        | ClientMsg::RegardAffichage { .. }
        | ClientMsg::StreamVignette { .. }
        | ClientMsg::SetAvatar { .. }
        | ClientMsg::Musique { .. }
        | ClientMsg::Cartes { .. }
        | ClientMsg::Jeux { .. }
        | ClientMsg::SoireePrevue { .. }
        | ClientMsg::DeleteMessage { .. }
        | ClientMsg::Join { .. }
        | ClientMsg::Leave => Classe::Diffusion,
        _ => Classe::Leger,
    }
}

/// Ce que `user_id` n'a pas lu, salon textuel visible par salon textuel
/// visible — la règle du repère absent est dans [`crate::lus::non_lus`].
fn non_lus_de(state: &Arc<AppState>, user_id: UserId, username: &str) -> Vec<ki_protocol::NonLuSalon> {
    let salons = state
        .visible_channels(user_id)
        .into_iter()
        .filter(|c| c.kind == ki_protocol::ChannelKind::Text)
        .map(|c| c.id);
    crate::lus::non_lus(&state.lus, &state.history, salons, user_id, username)
}

/// Ingestion des trames vidéo d'UN streamer : chaque flux unidirectionnel
/// entrant porte une trame (en-tête clair + charge chiffrée). Tout est borné
/// — cadence, taille, délai de lecture — parce que tout ce qui entre ici
/// vient d'un pair qu'on ne contrôle pas, authentifié ou non.
async fn stream_ingest_task(
    state: Arc<AppState>,
    conn: quinn::Connection,
    user_id: UserId,
    tx: crate::state::Outbox,
) {
    // 150 trames/s : la haute à 60 i/s, la basse à 30, plus les
    // rattrapages — au-delà, c'est un arrosage.
    let mut budget = crate::state::TokenBucket::new(150.0, 200.0);
    loop {
        let Ok(mut uni) = conn.accept_uni().await else {
            return;
        };
        // Un compte qui ne diffuse rien n'a rien à envoyer ici : coupé sans
        // lire un octet.
        if state.streams.stream_of(user_id).is_none() {
            let _ = uni.stop(quinn::VarInt::from_u32(1));
            continue;
        }
        if !budget.take() {
            let _ = uni.stop(quinn::VarInt::from_u32(2));
            continue;
        }
        // Une trame se lit en bien moins d'une seconde ; au-delà, le flux
        // est mort ou malveillant, et l'ingestion ne doit pas s'y pendre.
        let lu = tokio::time::timeout(
            Duration::from_secs(1),
            uni.read_to_end(ki_protocol::MEDIA_HEADER_LEN + ki_protocol::MEDIA_MAX_FRAME),
        )
        .await;
        let Ok(Ok(bytes)) = lu else { continue };
        let Some(header) = ki_protocol::parse_media_header(&bytes) else {
            continue;
        };
        // Un spectateur (nouveau, lent, déplacé d'une qualité à l'autre, ou
        // sacrifié par le plafond mémoire) attend une trame décodable : prier
        // le streamer ; le budget vient de changer : le lui dire.
        if let crate::stream::Ingest::Ok { ask_haute, ask_basse, budget } =
            state.streams.ingest(user_id, &header, bytes)
        {
            for msg in crate::stream::messages(header.stream_id, ask_haute, ask_basse, budget) {
                let _ = tx.send(msg);
            }
        }
    }
}

/// Relais des datagrammes voix d'UN émetteur vers son salon, avec mesure
/// des pertes montantes (trous de compteurs, fenêtres de 5 s).
async fn voice_task(
    state: Arc<AppState>,
    conn: quinn::Connection,
    user_id: UserId,
    // Le jeton de cette connexion : seule celle qui porte la voix du compte
    // est relayée (voir `Routes::jeton_of`).
    jeton: u64,
    tx: crate::state::Outbox,
) {
    let mut last_counter = 0u64;
    let mut expected = 0u64;
    let mut received = 0u64;
    let mut last_report = Instant::now();
    // Débit et mode d'Opus de cette voix, sur la même fenêtre : pour le
    // tableau de l'admin.
    let mut mesure = crate::mesure_voix::MesureVoix::new(&state.voice_key);

    // Le relais amplifie : un paquet reçu repart vers chaque autre occupant du
    // salon. Sans borne, un seul émetteur saturait la liaison montante du
    // serveur et rendait la voix inaudible pour tout le monde. Un client normal
    // émet 50 paquets de 20 ms par seconde ; le double laisse toute la marge
    // utile, y compris à une rafale de rattrapage.
    let mut relay_budget = crate::state::TokenBucket::new(100.0, 200.0);
    // Le son du jeu d'un streamer : 50 paquets de 20 ms par seconde, le
    // double en rafale — au-delà, ce n'est pas du son.
    let mut audio_budget = crate::state::TokenBucket::new(60.0, 120.0);

    while let Ok(dat) = conn.read_datagram().await {
        // Son du jeu : vers les spectateurs du stream de cet émetteur, tel
        // quel. Pas de compteur de pertes ici — c'est du son de jeu, pas la
        // voix, et le spectateur masque lui-même les trous.
        if ki_protocol::is_audio_datagram(&dat) {
            if dat.len() > ki_protocol::AUDIO_HEADER_LEN + ki_protocol::AUDIO_MAX_PACKET
                || !audio_budget.take()
            {
                continue;
            }
            if let Some(h) = ki_protocol::parse_audio_header(&dat) {
                // Les sanctions vocales valent pour le son du jeu comme pour
                // la voix, et se lisent dans la même table : un micro coupé
                // par un modérateur n'y a pas de salon (rien ne part), un
                // sourd n'est pas parmi ceux qui entendent (rien ne lui
                // arrive). Sans ça, un membre rendu muet diffusait quand même
                // le son de son jeu, et un membre rendu sourd l'entendait.
                let entendent: Option<Vec<UserId>> = {
                    let routes = state.voice_routes.read().unwrap();
                    let porte_la_voix = routes.jeton_of.get(&user_id) == Some(&jeton);
                    routes.channel_of.get(&user_id).filter(|_| porte_la_voix).map(|c| {
                        routes
                            .peers
                            .get(c)
                            .map(|p| p.iter().map(|(id, _)| *id).collect())
                            .unwrap_or_default()
                    })
                };
                if let Some(entendent) = entendent {
                    state.streams.relayer_audio(user_id, h.stream_id, &dat, &entendent);
                }
            }
            continue;
        }
        // `VOICE_MAX_PACKET` était déclaré par le protocole mais vérifié nulle
        // part côté serveur : rien n'empêchait de faire relayer des
        // datagrammes bien plus gros que ce que la voix produit.
        if dat.len() > ki_protocol::VOICE_MAX_PACKET {
            continue;
        }
        let Some(pkt) = parse_voice_packet(&dat) else {
            continue;
        };
        // Anti-usurpation : l'en-tête doit porter l'identité de la connexion.
        if pkt.id != user_id || pkt.payload.is_empty() {
            continue;
        }
        if !relay_budget.take() {
            continue;
        }

        // Un écart démesuré n'est pas une rafale de pertes : c'est que
        // l'émetteur a recommencé à compter. Son compteur sert de nonce, il
        // repart donc d'un tirage aléatoire à chaque nouveau moteur — un
        // changement de micro en pleine conversation suffit. Compter cet écart
        // comme des pertes annonçait 100 % au client, qui effondrait son débit
        // pour rien. Au-delà du plausible, on se resynchronise sans rien
        // conclure. Dix secondes de trames : bien au-delà d'une vraie coupure,
        // bien en deçà d'un redémarrage de compteur.
        const MAX_PLAUSIBLE_GAP: u64 = 500;
        match pkt.counter.checked_sub(last_counter) {
            Some(gap) if last_counter != 0 && gap <= MAX_PLAUSIBLE_GAP => expected += gap,
            _ => expected += 1,
        }
        received += 1;
        last_counter = pkt.counter;
        mesure.trame(pkt.id, pkt.counter, pkt.payload);

        // Relais : une lecture partagée de la table précalculée. Un autre
        // appareil du compte que celui qui porte sa voix n'a pas de salon.
        let channel = {
            let routes = state.voice_routes.read().unwrap();
            let channel = routes
                .channel_of
                .get(&user_id)
                .copied()
                .filter(|_| routes.jeton_of.get(&user_id) == Some(&jeton));
            if let Some(peers) = channel.and_then(|c| routes.peers.get(&c)) {
                for (peer_id, peer_conn) in peers {
                    if *peer_id != user_id {
                        // Clonage de Bytes : compteur de références, pas de copie.
                        let _ = peer_conn.send_datagram(dat.clone());
                    }
                }
            }
            channel
        };
        // Les invités web en vocal dans ce salon, s'il y en a : eux n'ont
        // pas la clé, le serveur déchiffre pour eux. Sans invité à
        // l'écoute, c'est une lecture partagée d'une table vide — le chemin
        // chaud ne paie rien de plus.
        if let Some(channel) = channel {
            state.portes.relayer(channel, &state.voice_key, &dat);
        }

        if last_report.elapsed() >= Duration::from_secs(5) {
            let qualite = mesure.bilan();
            if expected >= 50 {
                let loss_pct =
                    (100.0 * (1.0 - received as f64 / expected as f64)).clamp(0.0, 100.0);
                let _ = tx.send(ServerMsg::NetQuality {
                    loss_pct: loss_pct as f32,
                });
                // Pour le tableau de l'admin : qui perd, et ce que pèse sa
                // voix, en ce moment. Un changement de mode se note au
                // journal : l'historique de qui parle comment.
                if let Some(u) = state.users.lock().unwrap().get_mut(&user_id) {
                    u.pertes_voix = Some((loss_pct as f32, Instant::now()));
                    if let (Some(q), Some(salon)) = (qualite, channel) {
                        let avant = u.qualite_voix.as_ref().map(|(q, s)| (q.mode, *s));
                        if avant != Some((q.mode, salon)) {
                            tracing::info!("voix de {} : {}", u.username, q.libelle());
                        }
                        u.qualite_voix = Some((q, salon));
                    }
                }
                if loss_pct >= 5.0 {
                    tracing::info!("pertes montantes de l'utilisateur {user_id} : {loss_pct:.1} %");
                }
            }
            expected = 0;
            received = 0;
            last_report = Instant::now();
        }
    }
}

async fn send_direct(send: &mut quinn::SendStream, msg: &ServerMsg) {
    if let Ok(mut json) = serde_json::to_string(msg) {
        json.push('\n');
        // Borné : un pair qui ne lit pas tenait sinon la tâche — et sa place
        // dans le sas — jusqu'à l'expiration d'inactivité de la connexion.
        let _ = tokio::time::timeout(Duration::from_secs(5), send.write_all(json.as_bytes())).await;
        let _ = send.finish();
    }
}

/// Certificat TLS auto-signé, généré une fois et persisté dans data/.
pub fn load_or_create_cert(
    data_dir: &str,
) -> anyhow::Result<(
    rustls::pki_types::CertificateDer<'static>,
    rustls::pki_types::PrivateKeyDer<'static>,
)> {
    let dir = PathBuf::from(data_dir);
    std::fs::create_dir_all(&dir)?;
    let cert_path = dir.join("quic-cert.der");
    let key_path = dir.join("quic-key.der");

    if cert_path.exists() && key_path.exists() {
        let cert = std::fs::read(&cert_path)?;
        let key = std::fs::read(&key_path)?;
        return Ok((
            rustls::pki_types::CertificateDer::from(cert),
            rustls::pki_types::PrivateKeyDer::try_from(key)
                .map_err(|e| anyhow::anyhow!("clé TLS corrompue : {e}"))?,
        ));
    }

    tracing::info!("génération du certificat TLS auto-signé (premier démarrage)");
    let certified = rcgen::generate_simple_self_signed(vec!["ki-chat".into()])?;
    let cert_der = certified.cert.der().to_vec();
    let key_der = certified.signing_key.serialize_der();
    // La clé d'abord, lisible de son seul propriétaire, puis le certificat :
    // l'existence du second garantit celle de la première. Écrits d'un bloc
    // l'un et l'autre — une coupure au mauvais moment laissait une clé
    // tronquée, que le démarrage suivant refusait de lire.
    crate::store::write_atomic_prive(&key_path, &key_der)?;
    crate::store::write_atomic(&cert_path, &cert_der)?;
    Ok((
        rustls::pki_types::CertificateDer::from(cert_der),
        rustls::pki_types::PrivateKeyDer::try_from(key_der)
            .map_err(|e| anyhow::anyhow!("clé TLS invalide : {e}"))?,
    ))
}

// ---------------------------------------------------------------------------
// Logique métier, indépendante du transport
// ---------------------------------------------------------------------------

fn current_channel(
    state: &Arc<AppState>,
    user_id: UserId,
    jeton: u64,
) -> Option<ki_protocol::ChannelId> {
    let channel = state
        .users
        .lock()
        .unwrap()
        .get(&user_id)
        .and_then(|u| u.lien(jeton)?.channel)?;
    // Revérifié à chaque usage, et pas seulement au `Join` : ce champ a été
    // posé par un `Join` autrefois valide, qu'un changement de rôle ou une
    // restriction posée depuis a pu périmer. C'est ce qui protège d'un coup
    // l'écriture, la lecture de l'historique et la pagination.
    state.can_view(user_id, channel).then_some(channel)
}

/// Vérifie une permission, et prévient l'appelant en cas de refus.
fn require(
    state: &Arc<AppState>,
    user_id: UserId,
    tx: &crate::state::Outbox,
    need: ki_protocol::Perms,
) -> bool {
    let ok = {
        let users = state.users.lock().unwrap();
        users
            .get(&user_id)
            .is_some_and(|u| ki_protocol::perm::has(u.perms, need))
    };
    if !ok {
        let _ = tx.send(ServerMsg::Error {
            message: "tu n'as pas cette permission".into(),
        });
    }
    ok
}

/// Comme [`require`], mais une seule des permissions suffit.
fn require_une(
    state: &Arc<AppState>,
    user_id: UserId,
    tx: &crate::state::Outbox,
    une_de: &[ki_protocol::Perms],
) -> bool {
    let ok = une_de.iter().any(|p| state.holds(user_id, *p));
    if !ok {
        let _ = tx.send(ServerMsg::Error {
            message: "tu n'as pas cette permission".into(),
        });
    }
    ok
}

/// Ce qui donne droit à la liste des comptes : agir sur eux.
const SUR_LES_COMPTES: &[ki_protocol::Perms] =
    &[ki_protocol::perm::KICK, ki_protocol::perm::BAN, ki_protocol::perm::RESET_PASSWORD];

/// Consomme un jeton du budget d'entrées et sorties de vocal.
fn take_voice_budget(state: &Arc<AppState>, user_id: UserId) -> bool {
    let mut users = state.users.lock().unwrap();
    users
        .get_mut(&user_id)
        .is_some_and(|u| u.voice_budget.take())
}

/// Rang d'un connecté, et rang associé à un compte (même hors ligne).
fn rank_of(state: &Arc<AppState>, user_id: UserId) -> u16 {
    let users = state.users.lock().unwrap();
    users.get(&user_id).map(|u| u.rank).unwrap_or(0)
}

fn rank_of_account(state: &Arc<AppState>, username: &str) -> u16 {
    state.roles.rank_of(&state.accounts.roles_of(username))
}

/// La hiérarchie : on n'agit que sur strictement plus bas que soi.
///
/// `ADMINISTRATOR` ne la contourne **jamais** — c'est précisément ce qui
/// empêche un second administrateur de bannir le propriétaire.
fn outranks_account(
    state: &Arc<AppState>,
    actor: UserId,
    target: &str,
    tx: &crate::state::Outbox,
) -> bool {
    let ok = ki_protocol::perm::outranks(rank_of(state, actor), rank_of_account(state, target));
    if !ok {
        let _ = tx.send(ServerMsg::Error {
            message: "cette personne est d'un rang égal ou supérieur au tien".into(),
        });
    }
    ok
}

/// Identifiant d'un compte **connecté**, ou `None` s'il ne l'est pas.
fn id_of_connected(state: &Arc<AppState>, target: &str) -> Option<UserId> {
    let users = state.users.lock().unwrap();
    users
        .iter()
        .find(|(_, u)| u.username == target)
        .map(|(id, _)| *id)
}

/// Pose ou lève une sanction vocale : sur le compte d'abord, en mémoire
/// ensuite si la personne est là.
///
/// `None` laisse la sanction correspondante telle quelle — couper le micro de
/// quelqu'un ne doit pas lui rendre l'ouïe au passage.
///
/// L'écriture du compte passe par le pool bloquant : `users.json` porte les
/// photos de profil en base64, sa réécriture pèse plusieurs mégaoctets sur un
/// serveur bien rempli, et le relais vocal partage cette boucle.
fn sanctionner_la_voix(
    state: &Arc<AppState>,
    acteur: &str,
    cible: &str,
    muted: Option<bool>,
    deafened: Option<bool>,
    tx: &crate::state::Outbox,
) {
    let (state, tx) = (state.clone(), tx.clone());
    let (acteur, cible) = (acteur.to_string(), cible.to_string());
    tokio::task::spawn_blocking(move || {
        if let Err(e) = state.accounts.set_voice_sanction(&cible, muted, deafened) {
            let _ = tx.send(ServerMsg::Error { message: e });
            return;
        }
        // Le compte fait foi, la mémoire le suit. Dans cet ordre : si
        // l'écriture échoue, rien ne bouge — l'inverse laisserait quelqu'un
        // muet jusqu'au redémarrage, sans trace de pourquoi.
        {
            let mut users = state.users.lock().unwrap();
            if let Some(u) = users.values_mut().find(|u| u.username == cible) {
                if let Some(m) = muted {
                    u.force_muted = m;
                }
                if let Some(d) = deafened {
                    u.force_deafened = d;
                }
            }
        }
        // C'est cette reconstruction qui applique la sanction : le relais ne
        // teste rien, il suit la table.
        state.rebuild_voice_routes();
        let (quoi, pose) = match (muted, deafened) {
            (Some(m), _) => ("voice.mute", m),
            (_, Some(d)) => ("voice.deafen", d),
            _ => return,
        };
        state
            .audit
            .record(quoi, &acteur, &cible, if pose { "posé" } else { "levé" });
        state.broadcast_all(&ServerMsg::Members {
            members: state.roster(),
        });
    });
}

/// Invitations envoyées au panneau, les plus récentes : la liste n'est
/// jamais purgée — c'est l'historique des accès —, et sans plafond elle
/// finissait par dépasser `MAX_LINE`, et le panneau entier n'arrivait plus.
const INVITATIONS_AFFICHEES: usize = 200;

/// Envoie l'état admin à `demandeur` : les comptes avec leur statut en
/// ligne, et les invitations **s'il a le droit de les voir**.
///
/// Six permissions mènent à ce panneau (expulser, bannir, gérer les rôles…),
/// et toutes recevaient les codes d'invitation en clair — de quoi créer des
/// comptes sans en avoir le droit. Seuls CREATE_INVITE et MANAGE_INVITES
/// les reçoivent.
/// Le journal tel que ce lecteur peut le lire : les salons qu'il ne voit
/// pas n'y sont pas nommés.
///
/// `VIEW_AUDIT_LOG` est au modérateur par défaut, qui ne voit pas forcément
/// les salons privés : le journal lui donnait pourtant leur nom (création,
/// renommage, verrou, déplacement en vocal) et l'extrait des messages qu'on
/// y supprimait. Qui gère les salons les voit tous et lit tout.
fn journal_pour(
    state: &Arc<AppState>,
    lecteur: UserId,
    records: Vec<ki_protocol::AuditRecord>,
) -> Vec<ki_protocol::AuditRecord> {
    if state.holds(lecteur, ki_protocol::perm::MANAGE_CHANNELS) {
        return records;
    }
    let tous = state.channels.list();
    let visibles: Vec<ki_protocol::ChannelInfo> = state.visible_channels(lecteur);
    // Un nom de salon tel qu'il peut le lire : le sien s'il le voit ; un
    // salon supprimé ne dit plus s'il était privé, il reste anonyme.
    let nom = |n: &str| -> String {
        if visibles.iter().any(|c| c.name == n) {
            n.to_string()
        } else if tous.iter().any(|c| c.name == n) {
            "un salon privé".to_string()
        } else {
            "un salon supprimé".to_string()
        }
    };
    records
        .into_iter()
        .map(|mut r| {
            match r.action.as_str() {
                a if a.starts_with("channel.") => r.target = nom(&r.target),
                "voice.move" if r.detail != "hors du vocal" => r.detail = nom(&r.detail),
                "server.fil_valorant" => {
                    if let Some(n) = r.detail.strip_prefix('#') {
                        let lu = nom(n);
                        r.detail = if lu == n { format!("#{n}") } else { lu };
                    }
                }
                "message.delete" => {
                    // « salon 12 : l'extrait » : l'extrait d'un salon caché ne
                    // se lit pas.
                    let salon = r
                        .detail
                        .strip_prefix("salon ")
                        .and_then(|d| d.split(' ').next())
                        .and_then(|id| id.parse::<ki_protocol::ChannelId>().ok());
                    if salon.is_none_or(|c| !state.can_view(lecteur, c)) {
                        r.detail = "dans un salon que tu ne vois pas".to_string();
                    }
                }
                _ => {}
            }
            r
        })
        .collect()
}

/// La liste des comptes et des invitations, chacune à qui y a droit : les
/// comptes à qui peut agir dessus (expulser, bannir, réinitialiser), toutes
/// les invitations à qui les gère, et seulement les siennes à qui ne fait
/// qu'en créer. Elle partait entière après n'importe quelle action — créer
/// une invitation suffisait à recevoir tous les comptes et tous les codes.
fn send_admin_info(state: &Arc<AppState>, demandeur: UserId, tx: &crate::state::Outbox) {
    let users = if SUR_LES_COMPTES.iter().any(|p| state.holds(demandeur, *p)) {
        let mut users = state.accounts.list(&state.roles);
        let connected = state.users.lock().unwrap();
        for u in &mut users {
            u.online = connected.contains_key(&u.user_id);
        }
        users
    } else {
        Vec::new()
    };
    let invites = if state.holds(demandeur, ki_protocol::perm::MANAGE_INVITES) {
        state.accounts.invites()
    } else if state.holds(demandeur, ki_protocol::perm::CREATE_INVITE) {
        let moi = state.users.lock().unwrap().get(&demandeur).map(|u| u.username.clone()).unwrap_or_default();
        state.accounts.invites().into_iter().filter(|i| i.created_by == moi).collect()
    } else {
        Vec::new()
    };
    let mut invites = invites;
    invites.truncate(INVITATIONS_AFFICHEES);
    let _ = tx.send(ServerMsg::AdminInfo { users, invites });
}
/// Résume un changement d'identité pour le journal d'audit. Le logo n'y
/// entre que par sa présence : y recopier plusieurs dizaines de kilo-octets
/// de base64 rendrait le fichier illisible.
fn describe_server_change(name: &Option<String>, icon: &ki_protocol::IconChange) -> String {
    let mut parts = Vec::new();
    if let Some(name) = name {
        parts.push(format!("nom « {} »", name.trim()));
    }
    match icon {
        ki_protocol::IconChange::Keep => {}
        ki_protocol::IconChange::Clear => parts.push("logo retiré".into()),
        ki_protocol::IconChange::Set { .. } => parts.push("logo remplacé".into()),
    }
    parts.join(", ")
}

/// Applique un changement d'identité du serveur, après validation.
fn apply_server_info(
    state: &Arc<AppState>,
    name: Option<String>,
    icon: ki_protocol::IconChange,
) -> Result<(), String> {
    if let Some(name) = name {
        let name = name.trim();
        if name.chars().count() > ki_protocol::MAX_SERVER_NAME {
            return Err(format!(
                "nom trop long ({} caractères max)",
                ki_protocol::MAX_SERVER_NAME
            ));
        }
        state.meta.set_name(name).map_err(|e| format!("{e:#}"))?;
    }
    match icon {
        ki_protocol::IconChange::Keep => {}
        ki_protocol::IconChange::Clear => {
            state.meta.set_icon(None).map_err(|e| format!("{e:#}"))?;
        }
        ki_protocol::IconChange::Set { data } => {
            // Le serveur ne décode pas l'image, mais il en contrôle
            // l'en-tête : il redistribue ce blob à tous les membres, il
            // n'a pas le droit de leur transmettre n'importe quoi.
            ki_protocol::check_thumbnail(&data)?;
            state
                .meta
                .set_icon(Some(data))
                .map_err(|e| format!("{e:#}"))?;
        }
    }
    Ok(())
}

fn handle_msg(
    state: &Arc<AppState>,
    user_id: UserId,
    // Le jeton de la connexion d'où vient le message : un compte peut en
    // avoir une par appareil, et le salon lu ou la voix sont à l'une d'elles.
    jeton: u64,
    username: &str,
    msg: ClientMsg,
    tx: &crate::state::Outbox,
) {
    match msg {
        ClientMsg::Auth { .. } => {
            let _ = tx.send(ServerMsg::Error {
                message: "déjà authentifié".into(),
            });
        }
        ClientMsg::Join { channel } => {
            // Ouvrir un salon textuel ne concerne que celui qui le lit :
            // aucune présence à annoncer, personne n'a « rejoint » quoi que
            // ce soit du point de vue des autres.
            // Un salon restreint répond **exactement** comme un salon qui
            // n'existe pas : un message différent confirmerait son
            // existence, ce qui est déjà une fuite.
            if !state.channel_is(channel, ki_protocol::ChannelKind::Text)
                || !state.can_view(user_id, channel)
            {
                let _ = tx.send(ServerMsg::Error {
                    message: "salon textuel inconnu".into(),
                });
                return;
            }
            let ancien = {
                let mut users = state.users.lock().unwrap();
                match users.get_mut(&user_id).and_then(|u| u.lien_mut(jeton)) {
                    Some(l) => l.channel.replace(channel),
                    None => None,
                }
            };
            // Les invités web d'un salon de porte voient qui le lit : on
            // le leur dit pour le salon qu'on ouvre et pour celui qu'on
            // quitte. Sans porte, ces appels ne coûtent qu'une recherche.
            crate::porte::presents_changes(state, channel);
            if let Some(a) = ancien.filter(|a| *a != channel) {
                crate::porte::presents_changes(state, a);
            }
        }
        ClientMsg::Leave => {
            let ancien = {
                let mut users = state.users.lock().unwrap();
                users.get_mut(&user_id).and_then(|u| u.lien_mut(jeton)?.channel.take())
            };
            if let Some(a) = ancien {
                crate::porte::presents_changes(state, a);
            }
        }
        ClientMsg::JoinVoice { channel, password } => {
            if !require(state, user_id, tx, ki_protocol::perm::CONNECT_VOICE) {
                return;
            }
            // Un salon qu'on ne voit pas doit répondre comme un salon qui
            // n'existe pas : le message d'erreur ne doit rien confirmer.
            if !state.channel_is(channel, ki_protocol::ChannelKind::Voice)
                || !state.can_view(user_id, channel)
            {
                let _ = tx.send(ServerMsg::Error {
                    message: "salon vocal inconnu".into(),
                });
                return;
            }
            // Déjà dans ce salon : rien à faire, et surtout aucun jeton à
            // brûler. Le client s'est peut-être désynchronisé — on le recale
            // avec la liste des membres plutôt que de le laisser attendre une
            // confirmation qui ne viendrait jamais.
            // Déjà dans ce salon, **depuis cet appareil**. Depuis l'autre, c'est
            // un passage de la voix d'un appareil à l'autre : il a lieu.
            let already = {
                let users = state.users.lock().unwrap();
                users
                    .get(&user_id)
                    .is_some_and(|u| u.voice == Some(channel) && u.voix_par == Some(jeton))
            };
            if already {
                let _ = tx.send(ServerMsg::Members {
                    members: state.roster(),
                });
                return;
            }
            // Le budget **avant** le verrou : un mot de passe faux ne coûtait
            // rien, et le seul frein à la devinette était le débit général
            // du flux, cent essais par seconde.
            if !take_voice_budget(state, user_id) {
                let _ = tx.send(ServerMsg::Error {
                    message: "tu changes de salon vocal trop vite".into(),
                });
                return;
            }
            if let Err(wrong) = state.check_voice_lock(user_id, channel, password.as_deref()) {
                if wrong {
                    tracing::info!("{username} : mot de passe faux pour le salon vocal {channel}");
                }
                let _ = tx.send(ServerMsg::VoiceLocked { channel, wrong });
                return;
            }
            let ancien = {
                let mut users = state.users.lock().unwrap();
                let Some(u) = users.get_mut(&user_id) else {
                    return;
                };
                u.speaking = false;
                // Un compte n'a qu'une voix : elle passe à cet appareil, et
                // l'autre, s'il était en vocal, en sort.
                u.voix_par = Some(jeton);
                u.voice.replace(channel)
            };
            // Changer de salon, c'est quitter l'ancien : sa diffusion et
            // celles qu'il regardait s'arrêtent, comme par `LeaveVoice`.
            if ancien.is_some() {
                state.fin_de_streams(user_id);
            }
            state.rebuild_voice_routes();
            // La présence vocale intéresse tout le serveur : chacun voit qui
            // est où dans la liste de droite. Mais **une seule** personne a
            // bougé — inutile de rediffuser tous les comptes du serveur.
            state.broadcast_member(user_id);
            // Qui regarde les diffusions de ce salon : le nouveau venu ne l'a
            // pas entendu annoncer.
            for (stream_id, viewers) in state.streams.spectateurs_du_salon(channel) {
                let _ = tx.send(ServerMsg::StreamViewers { stream_id, viewers });
            }
        }
        ClientMsg::LeaveVoice => {
            // **Jamais** limité. Refuser une sortie laissait la personne dans
            // le salon côté serveur alors que son interface la montrait
            // dehors : elle continuait d'être entendue sans le savoir. Et une
            // rafale de sorties ne coûte rien — après la première, il n'y a
            // plus de salon à quitter, donc plus de rediffusion.
            //
            // Seul l'appareil qui porte la voix en sort : un client qui l'a vue
            // passer sur son autre appareil sans le comprendre (une version
            // antérieure) n'en tire pas l'autre dehors.
            let was_in_voice = {
                let mut users = state.users.lock().unwrap();
                match users.get_mut(&user_id) {
                    Some(u) if u.voix_par.is_none_or(|j| j == jeton) => {
                        u.speaking = false;
                        u.voix_par = None;
                        u.voice.take().is_some()
                    }
                    _ => false,
                }
            };
            if was_in_voice {
                // Sorti du vocal = plus de public ni de scène : sa diffusion
                // s'arrête, et il quitte celles qu'il regardait.
                state.fin_de_streams(user_id);
                state.rebuild_voice_routes();
                state.broadcast_member(user_id);
            }
        }
        ClientMsg::StreamStart { meta, stream_key, couches } => {
            // Diffuser exige d'être en vocal : le salon EST le public, et
            // c'est l'appartenance au salon qui donnera droit de regard.
            let channel = {
                let users = state.users.lock().unwrap();
                users.get(&user_id).and_then(|u| u.voice)
            };
            let Some(channel) = channel else {
                let _ = tx.send(ServerMsg::Error {
                    message: "entre d'abord dans un salon vocal pour diffuser".into(),
                });
                return;
            };
            // La clé est opaque pour le serveur, mais sa forme ne l'est pas :
            // 32 octets hex, sinon les spectateurs ne pourront jamais déchiffrer.
            if ki_protocol::hex_decode(&stream_key).map(|k| k.len()) != Some(32) {
                let _ = tx.send(ServerMsg::Error {
                    message: "clé de stream invalide".into(),
                });
                return;
            }
            match state.streams.start(user_id, channel, stream_key, meta, couches) {
                Ok(stream_id) => {
                    {
                        let mut users = state.users.lock().unwrap();
                        if let Some(u) = users.get_mut(&user_id) {
                            u.streaming = Some(stream_id);
                        }
                    }
                    let _ = tx.send(ServerMsg::StreamGranted { stream_id });
                    state.broadcast_all_except(
                        user_id,
                        &ServerMsg::StreamStarted {
                            stream_id,
                            user_id,
                            meta,
                        },
                    );
                    state.broadcast_member(user_id);
                    tracing::info!("{username} diffuse son écran (stream {stream_id})");
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e.into() });
                }
            }
        }
        ClientMsg::StreamStop => {
            // Sa diffusion seulement : celles qu'il regarde continuent.
            state.arreter_diffusion(user_id);
        }
        ClientMsg::StreamMetaUpdate { meta } => {
            if let Some(stream_id) = state.streams.meta_update(user_id, meta) {
                state.broadcast_all_except(
                    user_id,
                    &ServerMsg::StreamMetaChanged { stream_id, meta },
                );
            }
        }
        ClientMsg::Watch { stream_id, couches } => {
            let viewer = {
                let users = state.users.lock().unwrap();
                users.get(&user_id).and_then(|u| Some((u.voice, u.conn_media()?.clone())))
            };
            let Some((channel, conn)) = viewer else {
                return;
            };
            match state.streams.watch(stream_id, user_id, channel, conn, couches) {
                Ok((stream_key, meta, ask_idr, streamer)) => {
                    let _ = tx.send(ServerMsg::WatchAccepted {
                        stream_id,
                        stream_key,
                        meta,
                    });
                    if ask_idr {
                        // Le nouveau venu a besoin d'une trame décodable.
                        state.send_to(streamer, &ServerMsg::KeyframeNeeded { stream_id, basse: false });
                    }
                }
                Err(reason) => {
                    let _ = tx.send(ServerMsg::WatchDenied {
                        stream_id,
                        reason: reason.into(),
                    });
                }
            }
        }
        ClientMsg::Unwatch { stream_id } => {
            state.streams.unwatch(stream_id, user_id);
        }
        ClientMsg::RegardAffichage { stream_id, petit, cache } => {
            state.streams.affichage(stream_id, user_id, petit, cache);
        }
        // Une vignette refusée ne se dit pas : la suivante arrive dans dix
        // secondes, et personne n'a rien demandé.
        ClientMsg::StreamVignette { image } => match ki_protocol::check_vignette_stream(&image) {
            Ok(_) => {
                state.streams.poser_vignette(user_id, image);
            }
            Err(e) => tracing::debug!("vignette de {username} refusée : {e}"),
        },
        ClientMsg::VignetteDemander { stream_id, depuis } => {
            let salon = state.users.lock().unwrap().get(&user_id).and_then(|u| u.voice);
            if let Some((image, version)) = state.streams.vignette(stream_id, salon, depuis) {
                let _ = tx.send(ServerMsg::StreamVignette { stream_id, image, version });
            }
        }
        ClientMsg::Chat { text, reply_to, salon } => {
            if !require(state, user_id, tx, ki_protocol::perm::SEND_MESSAGE) {
                return;
            }
            // Le salon nommé, s'il l'est — aux mêmes conditions qu'une
            // entrée : textuel et visible, sinon il n'existe pas.
            let channel = match salon {
                Some(c) => (state.channel_is(c, ki_protocol::ChannelKind::Text) && state.can_view(user_id, c))
                    .then_some(c),
                None => current_channel(state, user_id, jeton),
            };
            let Some(channel) = channel else {
                let _ = tx.send(ServerMsg::Error {
                    message: if salon.is_some() {
                        "salon textuel inconnu".into()
                    } else {
                        "rejoins un salon d'abord".into()
                    },
                });
                return;
            };
            // Anti-spam : sans quoi un client modifié remplit l'historique
            // et la bande passante de tout le monde aussi vite qu'il veut.
            let allowed = {
                let mut users = state.users.lock().unwrap();
                users
                    .get_mut(&user_id)
                    .is_some_and(|u| u.chat_budget.take())
            };
            if !allowed {
                let _ = tx.send(ServerMsg::Error {
                    message: "tu écris trop vite".into(),
                });
                return;
            }
            // Le texte est relayé à tout le salon **et** gardé en mémoire
            // (1000 messages par salon) : sans borne, un seul message
            // suffirait à faire tomber le serveur.
            let text = match ki_protocol::clean_chat(&text) {
                Ok(text) => text,
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e });
                    return;
                }
            };
            // Unique dans le salon : c'est la clé du message, celle sur
            // laquelle les réactions et les réponses se posent.
            let ts = state.history.unique_ts(channel, now_millis());
            // La réponse rappelle l'original tel que le serveur le connaît,
            // pas tel que le client le raconte : un message qui n'existe
            // plus (ou pas) ne se cite pas.
            let reply_to = reply_to.and_then(|m| {
                state
                    .history
                    .resolve_reply(&state.data_dir, channel, m)
                    .map(|(username, excerpt)| ki_protocol::ReplyRef {
                        user_id: m.user_id,
                        ts: m.ts,
                        username,
                        excerpt,
                    })
            });
            let rec = ChatRecord {
                user_id,
                username: username.to_string(),
                text,
                ts,
                reply_to,
                reactions: Vec::new(),
                edited: false,
                partie: None,
                soiree: None,
            };
            state.history.append(channel, &rec);
            // Aux lecteurs le message, aux autres voyants un `Nouveau` :
            // c'est ce qui fait vivre les pastilles des autres salons.
            state.diffuser_message(channel, &rec);
        }
        ClientMsg::Lu { channel, ts } => {
            // Même silence qu'un `Join` refusé : un salon qu'on ne voit pas
            // n'existe pas, et l'on ne pose pas de repère dedans.
            if !state.channel_is(channel, ki_protocol::ChannelKind::Text)
                || !state.can_view(user_id, channel)
            {
                return;
            }
            // Borné au dernier message du salon : « j'ai tout lu » se dit
            // avec n'importe quel horodatage d'avance, et le repère ne peut
            // pas dépasser ce qui existe — sans quoi le prochain message
            // arriverait déjà lu.
            let Some(dernier) = state.history.dernier_ts(channel) else {
                return;
            };
            state.lus.marquer(user_id, channel, ts.min(dernier));
        }
        ClientMsg::React { message, emoji, on } => {
            let Some(channel) = current_channel(state, user_id, jeton) else {
                let _ = tx.send(ServerMsg::Error {
                    message: "rejoins un salon d'abord".into(),
                });
                return;
            };
            // Les réactions ont leur propre budget : réagir en rafale
            // remplirait le journal et la bande passante comme des messages,
            // mais une réaction n'est pas un message — elle ne doit ni
            // attendre derrière celui qu'on vient d'écrire, ni faire refuser
            // le suivant. Et un refus se dit : sans rien, le clic paraît
            // n'avoir pas pris. Une `Info`, pas une `Error` : le client rend
            // au champ de saisie le message en attente sur toute erreur, et
            // celui-là n'a rien à voir.
            let allowed = {
                let mut users = state.users.lock().unwrap();
                users
                    .get_mut(&user_id)
                    .is_some_and(|u| u.reaction_budget.take())
            };
            if !allowed {
                let _ = tx.send(ServerMsg::Info {
                    message: "tu réagis trop vite — encore un instant".into(),
                });
                return;
            }
            let Some(emoji) = ki_protocol::clean_emoji(&emoji) else {
                let _ = tx.send(ServerMsg::Error {
                    message: "réaction invalide".into(),
                });
                return;
            };
            // Rien n'a changé (déjà posée, déjà retirée, message inconnu) :
            // rien à dire à personne.
            if state
                .history
                .react(channel, message, emoji.clone(), user_id, on)
                .is_some()
            {
                state.broadcast(
                    channel,
                    None,
                    &ServerMsg::Reaction {
                        channel,
                        message,
                        emoji,
                        by: user_id,
                        on,
                    },
                );
            }
        }
        ClientMsg::DeleteMessage { message } => {
            let Some(channel) = current_channel(state, user_id, jeton) else {
                let _ = tx.send(ServerMsg::Error {
                    message: "rejoins un salon d'abord".into(),
                });
                return;
            };
            // Les siens, toujours ; ceux des autres, avec la permission.
            if message.user_id != user_id
                && !require(state, user_id, tx, ki_protocol::perm::DELETE_MESSAGES)
            {
                return;
            }
            // Ce qu'on efface, avant de l'effacer : le journal d'audit dit
            // qui a retiré quoi, pas seulement qu'un message a disparu.
            let origine = state.history.resolve_reply(&state.data_dir, channel, message);
            if !state.history.delete(channel, message) {
                let _ = tx.send(ServerMsg::Error {
                    message: "ce message n'existe plus".into(),
                });
                return;
            }
            if message.user_id != user_id {
                let (auteur, extrait) =
                    origine.unwrap_or_else(|| (message.user_id.to_string(), String::new()));
                state.audit.record(
                    "message.delete",
                    username,
                    &auteur,
                    &format!("salon {channel} : {extrait}"),
                );
            }
            state.broadcast(
                channel,
                None,
                &ServerMsg::MessageDeleted { channel, message },
            );
            // C'était peut-être une invitation à une partie.
            crate::jeux::message_efface(state, channel, message);
            crate::soirees::message_efface(state, message);
        }
        ClientMsg::EditMessage { message, text } => {
            // Réécrire, c'est écrire : sans ce droit, un membre privé de
            // parole pouvait remplacer ses anciens messages par quatre mille
            // caractères rediffusés à tout le salon.
            if !require(state, user_id, tx, ki_protocol::perm::SEND_MESSAGE) {
                return;
            }
            let Some(channel) = current_channel(state, user_id, jeton) else {
                let _ = tx.send(ServerMsg::Error {
                    message: "rejoins un salon d'abord".into(),
                });
                return;
            };
            // Les siens seulement : un modérateur supprime, il ne réécrit
            // pas ce que les autres ont dit.
            if message.user_id != user_id {
                let _ = tx.send(ServerMsg::Error {
                    message: "on ne modifie que ses propres messages".into(),
                });
                return;
            }
            // Même budget qu'un message : réécrire en rafale remplit le
            // journal et la bande passante comme écrire.
            let allowed = {
                let mut users = state.users.lock().unwrap();
                users
                    .get_mut(&user_id)
                    .is_some_and(|u| u.chat_budget.take())
            };
            if !allowed {
                let _ = tx.send(ServerMsg::Error {
                    message: "tu écris trop vite".into(),
                });
                return;
            }
            let text = match ki_protocol::clean_chat(&text) {
                Ok(text) => text,
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e });
                    return;
                }
            };
            if !state.history.edit(channel, message, text.clone()) {
                let _ = tx.send(ServerMsg::Error {
                    message: "ce message n'existe plus".into(),
                });
                return;
            }
            state.broadcast(
                channel,
                None,
                &ServerMsg::MessageEdited {
                    channel,
                    message,
                    text,
                },
            );
        }
        ClientMsg::LierRiot { riot_id } => {
            // Une liaison coûte sept requêtes à HenrikDev : même budget
            // qu'un message, un client modifié ne fait pas cliquer le fil
            // en rafale. (Et le service refuse de lui-même une seconde
            // liaison du même membre tant que la première attend.)
            // Et son budget propre : deux liaisons d'affilée, puis une toutes
            // les deux minutes. Le budget du chat seul laissait un membre
            // enchaîner les liaisons et accaparer les vingt requêtes par
            // minute que HenrikDev accorde à tout le serveur.
            let allowed = {
                let mut users = state.users.lock().unwrap();
                users
                    .get_mut(&user_id)
                    .is_some_and(|u| u.chat_budget.take() && u.riot_budget.take())
            };
            if !allowed {
                let _ = tx.send(ServerMsg::LiaisonRiot {
                    ok: false,
                    message: "trop de demandes de liaison — réessaie dans deux minutes".into(),
                    riot_id: None,
                });
                return;
            }
            let Some((nom, tag)) = ki_protocol::parser_riot_id(&riot_id) else {
                let _ = tx.send(ServerMsg::LiaisonRiot {
                    ok: false,
                    message: "écris ton Riot ID comme « Pseudo#TAG »".into(),
                    riot_id: None,
                });
                return;
            };
            // La réponse définitive vient du fil HenrikDev, par main.rs ;
            // ici on dit seulement que la recherche est partie.
            let (ok, message) = match state.valorant.lier(user_id, nom, tag) {
                Ok(()) => (true, "recherche du compte…".to_string()),
                Err(e) => (false, e),
            };
            let _ = tx.send(ServerMsg::LiaisonRiot {
                ok,
                message,
                riot_id: None,
            });
        }
        ClientMsg::DelierRiot { user_id: cible } => {
            let cible = cible.unwrap_or(user_id);
            if cible != user_id && !require(state, user_id, tx, ki_protocol::perm::MANAGE_SERVER) {
                return;
            }
            let qui = state
                .accounts
                .list(&state.roles)
                .into_iter()
                .find(|a| a.user_id == cible)
                .map(|a| a.username)
                .unwrap_or_else(|| cible.to_string());
            // Comme toute action sur quelqu'un d'autre : sur un rang
            // inférieur au sien seulement.
            if cible != user_id && !outranks_account(state, user_id, &qui, tx) {
                return;
            }
            let ancien = state.valorant.riot_id(cible);
            let ok = state.valorant.delier(cible);
            if ok {
                // Une fiche de moins sur la page du groupe.
                state.valorant_a_change();
            }
            if ok && cible != user_id {
                state.audit.record(
                    "valorant.unlink",
                    username,
                    &qui,
                    ancien.as_deref().unwrap_or(""),
                );
            }
            let message = if ok {
                "compte Riot délié".to_string()
            } else {
                "aucun compte Riot lié".to_string()
            };
            let _ = tx.send(ServerMsg::LiaisonRiot {
                ok,
                message,
                riot_id: None,
            });
            if ok {
                state.send_to(cible, &ServerMsg::MesComptes { comptes: state.valorant.mes_comptes(cible) });
                state.broadcast_member(cible);
            }
        }
        ClientMsg::FicheValorant { user_id: cible } => {
            let fiche = state.valorant.fiche(cible).map(Box::new);
            let _ = tx.send(ServerMsg::FicheValorant {
                user_id: cible,
                fiche,
            });
        }
        ClientMsg::Medailles { medailles } => {
            // Ses propres médailles, lues dans son client Riot : rangées
            // dans sa fiche s'il a lié son compte. fiches.json pèse un
            // mégaoctet : l'écriture se fait à côté du fil réseau.
            let state = state.clone();
            tokio::task::spawn_blocking(move || {
                if state.valorant.medailles(user_id, &medailles) {
                    tracing::debug!("VALORANT : médailles de {user_id} rangées ({} matchs)", medailles.matchs.len());
                    state.valorant_a_change();
                }
            });
        }
        ClientMsg::ChoixMedailles { oui } => {
            // Son choix pour ses médailles : non, celles de sa fiche
            // s'effacent et le serveur ne les lit plus chez HenrikDev. Le
            // même choix revient à chaque connexion ; un changement écrit
            // sur le disque, à côté du fil réseau — sur un budget à lui,
            // qu'un client modifié ne le fasse pas réécrire en rafale, et
            // sans rien prendre à celui des messages.
            let permis = state
                .users
                .lock()
                .unwrap()
                .get_mut(&user_id)
                .is_some_and(|u| u.choix_budget.take());
            if !permis {
                return;
            }
            let state = state.clone();
            tokio::task::spawn_blocking(move || {
                if state.valorant.choix_medailles(user_id, oui) {
                    tracing::debug!("VALORANT : médailles de {user_id} {}", if oui { "voulues" } else { "refusées" });
                    state.valorant_a_change();
                }
            });
        }
        ClientMsg::ChoixJournal { oui } => {
            // Son choix pour l'historique de ses parties, que son client
            // redit à chaque connexion. Non : ce qui était écrit s'efface,
            // au budget d'un message, qu'un client modifié ne fasse pas
            // effacer en rafale.
            let permis = {
                let mut users = state.users.lock().unwrap();
                let Some(u) = users.get_mut(&user_id) else {
                    return;
                };
                u.journal_oui = oui;
                oui || u.choix_budget.take()
            };
            // Ses parties quittent aussi les résumés des soirées passées.
            if !oui {
                crate::soirees::oublier_les_parties_de(state, user_id);
            }
            if !oui && permis {
                let state = state.clone();
                tokio::task::spawn_blocking(move || state.valorant.effacer_journal(user_id));
            }
        }
        ClientMsg::AdminSetMusique { membres_ajoutent } => {
            if !require(state, user_id, tx, ki_protocol::perm::MANAGE_SERVER) {
                return;
            }
            let (state, tx) = (state.clone(), tx.clone());
            let actor = username.to_string();
            tokio::task::spawn_blocking(move || match state.meta.set_musique_membres_ajoutent(membres_ajoutent) {
                Ok(()) => {
                    state.audit.record("server.musique", &actor, "", if membres_ajoutent { "les membres ajoutent" } else { "modérateurs seuls" });
                    state.broadcast_all(&ServerMsg::ServerInfo { server: state.meta.get() });
                    let _ = tx.send(ServerMsg::Info {
                        message: if membres_ajoutent {
                            "les membres peuvent ajouter des morceaux".into()
                        } else {
                            "seuls les modérateurs touchent au bot musique".into()
                        },
                    });
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e.to_string() });
                }
            });
        }
        ClientMsg::AdminSetTheme { theme } => {
            if !require(state, user_id, tx, ki_protocol::perm::ADMINISTRATOR) {
                return;
            }
            if theme.as_deref().is_some_and(|t| !ki_protocol::THEMES_IMPOSABLES.contains(&t)) {
                let _ = tx.send(ServerMsg::Error { message: "ce thème ne peut pas être mis à tout le monde".into() });
                return;
            }
            let (state, tx) = (state.clone(), tx.clone());
            let actor = username.to_string();
            tokio::task::spawn_blocking(move || match state.meta.set_theme_impose(theme.clone()) {
                Ok(()) => {
                    state.audit.record("server.theme", &actor, "", theme.as_deref().unwrap_or("aucun"));
                    state.broadcast_all(&ServerMsg::ServerInfo { server: state.meta.get() });
                    let _ = tx.send(ServerMsg::Info {
                        message: if theme.is_some() {
                            "tout le monde a le nouveau thème".into()
                        } else {
                            "chacun retrouve son thème".into()
                        },
                    });
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e.to_string() });
                }
            });
        }
        ClientMsg::AdminSetAdresseWeb { adresse } => {
            if !require(state, user_id, tx, ki_protocol::perm::MANAGE_SERVER) {
                return;
            }
            // Le client normalise déjà ; le serveur ne le croit pas.
            let adresse = match ki_protocol::normaliser_adresse_web(&adresse) {
                Ok(adresse) => adresse,
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: format!("adresse web : {e}") });
                    return;
                }
            };
            let (state, tx) = (state.clone(), tx.clone());
            let actor = username.to_string();
            tokio::task::spawn_blocking(move || match state.meta.set_adresse_web(&adresse) {
                Ok(()) => {
                    let dit = if adresse.is_empty() { "automatique" } else { adresse.as_str() };
                    state.audit.record("server.adresse_web", &actor, "", dit);
                    state.broadcast_all(&ServerMsg::ServerInfo { server: state.meta.get() });
                    // Les portes ouvertes changent de lien : ceux qui les
                    // gèrent le reçoivent, QR code compris.
                    crate::porte::liens_changes(&state);
                    let _ = tx.send(ServerMsg::Info {
                        message: if adresse.is_empty() {
                            "adresse web : automatique (celle de la connexion)".into()
                        } else {
                            format!("adresse web : {adresse} — les liens des portes en partent")
                        },
                    });
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e.to_string() });
                }
            });
        }
        ClientMsg::AdminListFichiers => {
            if !require(state, user_id, tx, ki_protocol::perm::DELETE_MESSAGES) {
                return;
            }
            // Le stock et les journaux se relisent sur le pool bloquant.
            let (state, tx) = (state.clone(), tx.clone());
            tokio::task::spawn_blocking(move || {
                let voit = |c| state.can_view(user_id, c);
                let _ = tx.send(crate::files::liste_admin(&state, &voit));
            });
        }
        ClientMsg::AdminSupprimerFichiers { ids, messages } => {
            if !require(state, user_id, tx, ki_protocol::perm::DELETE_MESSAGES) {
                return;
            }
            let mut ids: Vec<String> =
                ids.into_iter().filter(|id| ki_protocol::id_de_fichier_valide(id)).collect();
            ids.sort();
            ids.dedup();
            ids.truncate(ki_protocol::FICHIERS_PAR_LOT);
            if ids.is_empty() {
                let _ = tx.send(ServerMsg::Error { message: "aucun fichier à supprimer".into() });
                return;
            }
            let (state, tx) = (state.clone(), tx.clone());
            let actor = username.to_string();
            tokio::task::spawn_blocking(move || {
                let voit = |c| state.can_view(user_id, c);
                let bilan = crate::files::supprimer_admin(&state, &voit, &ids, messages);
                let mo = bilan.octets as f64 / (1024.0 * 1024.0);
                state.audit.record(
                    "fichiers.delete",
                    &actor,
                    "",
                    &format!(
                        "{} fichier(s), {mo:.1} Mo, {} message(s) retiré(s)",
                        bilan.fichiers, bilan.messages
                    ),
                );
                tracing::info!(
                    "{actor} supprime {} fichier(s) ({mo:.1} Mo) et {} message(s)",
                    bilan.fichiers,
                    bilan.messages
                );
                let _ = tx.send(ServerMsg::Info {
                    message: match bilan.messages {
                        0 => format!("{} fichier(s) supprimé(s), {mo:.1} Mo libérés", bilan.fichiers),
                        n => format!(
                            "{} fichier(s) supprimé(s), {mo:.1} Mo libérés — {n} message(s) retiré(s) du chat",
                            bilan.fichiers
                        ),
                    },
                });
                let _ = tx.send(crate::files::liste_admin(&state, &voit));
            });
        }
        ClientMsg::AdminSetFilValorant { channel } => {
            if !require(state, user_id, tx, ki_protocol::perm::MANAGE_SERVER) {
                return;
            }
            let nom = match channel {
                None => None,
                Some(id) => {
                    let salon = state
                        .channels
                        .list()
                        .into_iter()
                        .find(|c| c.id == id && c.kind == ki_protocol::ChannelKind::Text)
                        // Un salon qu'on ne voit pas répond comme un salon qui
                        // n'existe pas : sans ça, la réponse en donnait le nom
                        // à qui essayait les numéros un à un.
                        .filter(|c| state.can_view(user_id, c.id));
                    let Some(salon) = salon else {
                        let _ = tx.send(ServerMsg::Error {
                            message: "ce salon n'existe pas, ou n'est pas un salon texte".into(),
                        });
                        return;
                    };
                    Some(salon.name)
                }
            };
            // server.json porte aussi le logo : l'écriture sort de la boucle
            // asynchrone, comme pour l'identité.
            let (state, tx) = (state.clone(), tx.clone());
            let actor = username.to_string();
            tokio::task::spawn_blocking(move || match state.meta.set_fil_valorant(channel) {
                Ok(()) => {
                    let ou = nom
                        .as_deref()
                        .map(|n| format!("#{n}"))
                        .unwrap_or_else(|| "éteint".into());
                    state.audit.record("server.fil_valorant", &actor, "", &ou);
                    state.broadcast_all(&ServerMsg::ServerInfo {
                        server: state.meta.get(),
                    });
                    let _ = tx.send(ServerMsg::Info {
                        message: format!("fil de jeu VALORANT : {ou}"),
                    });
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error {
                        message: e.to_string(),
                    });
                }
            });
        }
        ClientMsg::Cartes { action } => {
            if let Err(message) = crate::cartes::agir(state, user_id, action) {
                let _ = tx.send(ServerMsg::CartesRefus { message: message.into() });
            }
        }
        ClientMsg::Tactique { action } => {
            if let Err(message) = crate::tactique::agir(state, user_id, action) {
                let _ = tx.send(ServerMsg::TactiqueRefus { message: message.into() });
            }
        }
        ClientMsg::Jeux { action } => match crate::jeux::agir(state, user_id, jeton, action) {
            Ok(None) => {}
            Ok(Some(reponse)) => {
                let _ = tx.send(reponse);
            }
            Err(message) => {
                let _ = tx.send(ServerMsg::JeuxRefus { message: message.into() });
            }
        },
        ClientMsg::SoireePrevue { action } => {
            if let Err(message) = crate::soirees::agir(state, user_id, action) {
                let _ = tx.send(ServerMsg::SoireeRefus { message: message.into() });
            }
        }
        ClientMsg::Musique { commande } => {
            use ki_protocol::CommandeMusique as C;
            // Piloter demande la permission ; chercher et ajouter en fin de
            // file peuvent être ouverts à tous par l'admin.
            let controle = {
                let users = state.users.lock().unwrap();
                users
                    .get(&user_id)
                    .is_some_and(|u| ki_protocol::perm::has(u.perms, ki_protocol::perm::CONTROL_MUSIC))
            };
            let ajout_simple = matches!(
                &commande,
                C::Chercher { .. } | C::Ajouter { maintenant: false, .. } | C::AjouterPiste { maintenant: false, .. }
            );
            if !controle && !(ajout_simple && state.meta.get().musique_membres_ajoutent) {
                let _ = tx.send(ServerMsg::Error {
                    message: "réservé aux modérateurs — l'admin peut autoriser les membres à ajouter des morceaux".into(),
                });
                return;
            }
            if !state.musique.disponible() {
                let _ = tx.send(ServerMsg::Error {
                    message: "le bot musique n'est pas installé sur ce serveur (yt-dlp ou ffmpeg absents)".into(),
                });
                return;
            }
            let mon_salon = state
                .users
                .lock()
                .unwrap()
                .get(&user_id)
                .and_then(|u| u.voice);
            // Le bot qui joue dans un salon qu'on ne voit pas ne se pilote
            // pas d'ici : ni sa file, ni sa lecture, ni le faire venir — il
            // quitterait ce salon pour le nôtre. Chercher, et gérer les
            // playlists du serveur, ne touchent pas à son salon.
            let hors_salon = matches!(
                &commande,
                C::Chercher { .. } | C::PlaylistSupprimer { .. } | C::PlaylistAjouterPiste { .. }
            );
            if !hors_salon {
                if let Some(salon) = state.musique.etat().salon {
                    if !state.can_view(user_id, salon) {
                        let _ = tx.send(ServerMsg::Error {
                            message: "le bot musique joue en ce moment dans un salon que tu ne vois pas".into(),
                        });
                        return;
                    }
                }
            }
            let quoi = match &commande {
                C::Rejoindre => "rejoindre",
                C::Ajouter { .. } | C::AjouterPiste { .. } => "ajouter",
                C::Retirer { .. } => "retirer",
                C::Deplacer { .. } => "déplacer",
                C::Chercher { .. } => "chercher",
                C::PlaylistEnregistrer { .. } => "playlist.enregistrer",
                C::PlaylistCharger { .. } => "playlist.charger",
                C::PlaylistSupprimer { .. } => "playlist.supprimer",
                C::PlaylistAjouterPiste { .. } => "playlist.ajouter",
                C::Lecture => "lecture",
                C::Pause => "pause",
                C::Suivant => "suivant",
                C::Position { .. } => "position",
                C::Vider => "vider",
                C::Volume { .. } => "volume",
                C::Arreter => "arrêter",
            };
            let detail = match &commande {
                C::Ajouter { url, .. } => url.clone(),
                C::AjouterPiste { piste, .. } => piste.url.clone(),
                C::Volume { pour_cent } => format!("{pour_cent} %"),
                C::Position { secondes } => format!("{secondes} s"),
                C::PlaylistEnregistrer { nom } | C::PlaylistCharger { nom, .. } | C::PlaylistSupprimer { nom } => nom.clone(),
                C::PlaylistAjouterPiste { nom, piste } => format!("{nom} ← {}", piste.url),
                _ => String::new(),
            };
            // Consigné **après** les contrôles qu'on peut faire ici, et jamais
            // pour la recherche, la position ni le volume : l'adresse ou le
            // nom de playlist, jusqu'à 160 Kio, entraient au journal avant
            // d'être validés, et trois cents gestes anodins suffisaient à en
            // faire tourner — donc effacer — toutes les archives.
            let nom_valide = |nom: &str| {
                !nom.trim().is_empty()
                    && nom.chars().count() <= ki_protocol::MAX_NOM_PLAYLIST
                    && !nom.chars().any(char::is_control)
            };
            let valide = match &commande {
                C::Ajouter { url, .. } => ki_protocol::url_musique_valide(url),
                C::AjouterPiste { piste, .. } => ki_protocol::url_musique_valide(&piste.url),
                C::PlaylistAjouterPiste { nom, piste } => {
                    nom_valide(nom) && ki_protocol::url_musique_valide(&piste.url)
                }
                C::PlaylistEnregistrer { nom }
                | C::PlaylistCharger { nom, .. }
                | C::PlaylistSupprimer { nom } => nom_valide(nom),
                _ => true,
            };
            let anodin = matches!(commande, C::Chercher { .. } | C::Position { .. } | C::Volume { .. });
            if valide && !anodin {
                state.audit.record(&format!("musique.{quoi}"), username, "", &detail);
            }
            match commande {
                C::Chercher { texte, source } => {
                    let texte = texte.trim().to_string();
                    if texte.is_empty()
                        || texte.chars().count() > ki_protocol::MAX_RECHERCHE_MUSIQUE
                        || texte.chars().any(char::is_control)
                    {
                        let _ = tx.send(ServerMsg::Error { message: "recherche vide ou trop longue".into() });
                        return;
                    }
                    let allowed = {
                        let mut users = state.users.lock().unwrap();
                        users.get_mut(&user_id).is_some_and(|u| u.chat_budget.take())
                    };
                    if !allowed {
                        let _ = tx.send(ServerMsg::Error { message: "doucement sur la recherche".into() });
                        return;
                    }
                    // Un yt-dlp de plus seulement s'il reste un jeton : ils
                    // sont plafonnés pour tout le serveur.
                    let Ok(permis) = state.musique.ytdlp.clone().try_acquire_owned() else {
                        let _ = tx.send(ServerMsg::Error {
                            message: "le bot est occupé — réessaie dans un instant".into(),
                        });
                        return;
                    };
                    let Some(outils) = state.musique.outils() else { return };
                    let (state, tx) = (state.clone(), tx.clone());
                    tokio::task::spawn_blocking(move || {
                        let trouvees = crate::musique::chercher(&outils, &texte, &source);
                        drop(permis);
                        match trouvees {
                            Ok(mut pistes) => {
                                for p in &mut pistes {
                                    state.musique.localiser_vignette(p);
                                }
                                let _ = tx.send(ServerMsg::MusiqueResultats { texte, pistes });
                            }
                            Err(e) => {
                                let _ = tx.send(ServerMsg::Error { message: format!("recherche impossible : {e}") });
                            }
                        }
                    });
                }
                C::AjouterPiste { mut piste, maintenant } => {
                    // Un résultat de recherche revient tel quel : on ne relit
                    // pas l'adresse, mais on n'en croit que ce qui est sûr.
                    if !ki_protocol::url_musique_valide(&piste.url) {
                        let _ = tx.send(ServerMsg::Error {
                            message: "adresse refusée : YouTube ou SoundCloud, en https".into(),
                        });
                        return;
                    }
                    if state.musique.etat().salon.is_none() {
                        let Some(salon) = mon_salon else {
                            let _ = tx.send(ServerMsg::Error { message: "rejoins un salon vocal d'abord".into() });
                            return;
                        };
                        state.musique.commander(crate::musique::Commande::Rejoindre { salon });
                    }
                    crate::musique::nettoyer_piste(&mut piste, username);
                    state.musique.commander(crate::musique::Commande::Ajouter { piste, maintenant });
                }
                C::Deplacer { de, vers } => state.musique.commander(crate::musique::Commande::Deplacer(de, vers)),
                C::PlaylistEnregistrer { nom }
                | C::PlaylistCharger { nom, .. }
                | C::PlaylistSupprimer { nom }
                | C::PlaylistAjouterPiste { nom, .. }
                    if nom.trim().is_empty()
                        || nom.chars().count() > ki_protocol::MAX_NOM_PLAYLIST
                        || nom.chars().any(char::is_control) =>
                {
                    let _ = tx.send(ServerMsg::Error { message: "nom de playlist vide ou trop long".into() });
                }
                C::PlaylistEnregistrer { nom } => {
                    state.musique.commander(crate::musique::Commande::PlaylistEnregistrer(nom.trim().to_string()))
                }
                C::PlaylistCharger { nom, remplacer } => {
                    if state.musique.etat().salon.is_none() {
                        let Some(salon) = mon_salon else {
                            let _ = tx.send(ServerMsg::Error { message: "rejoins un salon vocal d'abord".into() });
                            return;
                        };
                        state.musique.commander(crate::musique::Commande::Rejoindre { salon });
                    }
                    state.musique.commander(crate::musique::Commande::PlaylistCharger(nom.trim().to_string(), remplacer))
                }
                C::PlaylistSupprimer { nom } => {
                    state.musique.commander(crate::musique::Commande::PlaylistSupprimer(nom.trim().to_string()))
                }
                C::PlaylistAjouterPiste { nom, mut piste } => {
                    if !ki_protocol::url_musique_valide(&piste.url) {
                        let _ = tx.send(ServerMsg::Error { message: "adresse refusée".into() });
                        return;
                    }
                    crate::musique::nettoyer_piste(&mut piste, username);
                    state.musique.commander(crate::musique::Commande::PlaylistAjouterPiste(nom.trim().to_string(), piste))
                }
                C::Rejoindre => {
                    let Some(salon) = mon_salon else {
                        let _ = tx.send(ServerMsg::Error {
                            message: "rejoins un salon vocal d'abord".into(),
                        });
                        return;
                    };
                    state
                        .musique
                        .commander(crate::musique::Commande::Rejoindre { salon });
                }
                C::Ajouter { url, maintenant } => {
                    if !ki_protocol::url_musique_valide(&url) {
                        let _ = tx.send(ServerMsg::Error {
                            message: "adresse refusée : YouTube ou SoundCloud, en https".into(),
                        });
                        return;
                    }
                    // Sans salon, le bot vient dans le mien.
                    if state.musique.etat().salon.is_none() {
                        let Some(salon) = mon_salon else {
                            let _ = tx.send(ServerMsg::Error {
                                message: "rejoins un salon vocal d'abord".into(),
                            });
                            return;
                        };
                        state
                            .musique
                            .commander(crate::musique::Commande::Rejoindre { salon });
                    }
                    // Chaque ajout lance un yt-dlp : le budget du chat, comme
                    // la recherche, et un jeton du plafond commun. Sans eux,
                    // une rafale d'ajouts en lançait deux cents d'un coup.
                    let admis = {
                        let mut users = state.users.lock().unwrap();
                        users.get_mut(&user_id).is_some_and(|u| u.chat_budget.take())
                    };
                    if !admis {
                        let _ = tx.send(ServerMsg::Error { message: "doucement sur les ajouts".into() });
                        return;
                    }
                    let Ok(permis) = state.musique.ytdlp.clone().try_acquire_owned() else {
                        let _ = tx.send(ServerMsg::Error {
                            message: "le bot est occupé — réessaie dans un instant".into(),
                        });
                        return;
                    };
                    // Résoudre l'adresse prend quelques secondes de yt-dlp :
                    // hors de la boucle, puis la piste part en file. Une
                    // playlist arrive entière, dans l'ordre.
                    let Some(outils) = state.musique.outils() else {
                        return;
                    };
                    let state = state.clone();
                    let qui = username.to_string();
                    if crate::musique::est_liste(&url) {
                        tokio::task::spawn_blocking(move || {
                            let liste = crate::musique::resoudre_liste(&outils, &url);
                            drop(permis);
                            match liste {
                                Ok(mut pistes) => {
                                    for p in &mut pistes {
                                        p.ajoute_par = Some(qui.clone());
                                        state.musique.localiser_vignette(p);
                                    }
                                    state.musique.commander(crate::musique::Commande::AjouterPlusieurs(pistes, maintenant));
                                }
                                Err(e) => state.musique.commander(crate::musique::Commande::Erreur(format!("playlist illisible : {e}"))),
                            }
                        });
                        return;
                    }
                    tokio::task::spawn_blocking(move || {
                        let resolue = crate::musique::resoudre(&outils, &url);
                        drop(permis);
                        match resolue {
                            Ok(mut piste) => {
                                piste.ajoute_par = Some(qui);
                                state.musique.localiser_vignette(&mut piste);
                                state.musique.commander(crate::musique::Commande::Ajouter {
                                    piste,
                                    maintenant,
                                });
                            }
                            Err(e) => {
                                state
                                    .musique
                                    .commander(crate::musique::Commande::Erreur(format!(
                                        "adresse illisible : {e}"
                                    )))
                            }
                        }
                    });
                }
                C::Retirer { index } => state
                    .musique
                    .commander(crate::musique::Commande::Retirer(index)),
                C::Lecture => state.musique.commander(crate::musique::Commande::Lecture),
                C::Pause => state.musique.commander(crate::musique::Commande::Pause),
                C::Suivant => state.musique.commander(crate::musique::Commande::Suivant),
                C::Position { secondes } => state.musique.commander(crate::musique::Commande::Position(secondes)),
                C::Vider => state.musique.commander(crate::musique::Commande::Vider),
                C::Volume { pour_cent } => state
                    .musique
                    .commander(crate::musique::Commande::Volume(pour_cent)),
                C::Arreter => state.musique.commander(crate::musique::Commande::Arreter),
            }
        }
        ClientMsg::SuivreValorant { oui } => {
            // Cette connexion montre la page VALORANT, ou ne la montre
            // plus : rien à répondre, l'avis viendra quand une fiche change.
            state.suivre_valorant(user_id, jeton, oui);
        }
        ClientMsg::SoireeValorant { depuis } => {
            // Tirée des fiches du cache, comme la page du groupe : rien ne
            // part vers HenrikDev. Hors de la boucle asynchrone, comme les
            // parties du mois : elle relaie aussi la voix.
            let (state, tx) = (state.clone(), tx.clone());
            tokio::task::spawn_blocking(move || {
                let parties = state.valorant.soiree(depuis);
                let _ = tx.send(crate::valorant::message_soiree(depuis, parties));
            });
        }
        ClientMsg::MatchsValorant { depuis, apres } => {
            // Un curseur vient d'une page qu'on a rendue : un identifiant
            // plus long qu'un uuid n'en est pas un, et il reviendrait tel
            // quel dans la réponse.
            if apres.as_ref().is_some_and(|c| c.id.len() > ki_protocol::CurseurMatchs::ID_MAX) {
                return;
            }
            // Tirées des fiches du cache, hors de la boucle asynchrone :
            // trente fiches à ranger, et une page à peser.
            let (state, tx) = (state.clone(), tx.clone());
            tokio::task::spawn_blocking(move || {
                let parties = state.valorant.matchs_du_groupe(depuis);
                let _ = tx.send(crate::valorant::message_matchs(depuis, apres, parties));
            });
        }
        ClientMsg::MonJournal { decalage_min } => {
            // Son journal à lui, jamais celui d'un autre : relu sur le
            // disque, hors de la boucle asynchrone.
            let (state, tx) = (state.clone(), tx.clone());
            tokio::task::spawn_blocking(move || {
                let jours = state.valorant.mon_journal(user_id, decalage_min);
                let _ = tx.send(crate::valorant::message_journal(jours));
            });
        }
        ClientMsg::StatsValorant => {
            // Les fiches du cache, résumées et avec leur bilan, le pseudo
            // de chacun en tête : rien ne part vers HenrikDev pour ouvrir
            // la page. `message_stats` choisit combien de matchs et de
            // points par membre pour que la ligne tienne sous le budget —
            // plusieurs sérialisations de ~150 Ko : hors de la boucle
            // asynchrone, qui relaie aussi la voix.
            let (state, tx) = (state.clone(), tx.clone());
            tokio::task::spawn_blocking(move || {
            let pseudos: std::collections::HashMap<_, _> = state
                .accounts
                .list(&state.roles)
                .into_iter()
                .map(|a| (a.user_id, a.username))
                .collect();
            let resumes = |n_matchs: usize, n_points: usize| {
                state
                    .valorant
                    .resumes(n_matchs, n_points)
                    .into_iter()
                    .filter_map(|(user_id, fiche, bilan)| {
                        let username = pseudos.get(&user_id)?.clone();
                        Some(ki_protocol::FicheMembre {
                            user_id,
                            username,
                            fiche,
                            bilan: Some(bilan),
                        })
                    })
                    .collect()
            };
            let esports = state.valorant.esports();
            let activite = state.valorant.activite();
            let _ = tx.send(crate::valorant::message_stats(resumes, esports, activite));
            });
        }
        ClientMsg::History { limit } => {
            let Some(channel) = current_channel(state, user_id, jeton) else {
                let _ = tx.send(ServerMsg::Error {
                    message: "rejoins un salon d'abord".into(),
                });
                return;
            };
            let messages = state.history.recent(channel, limit.min(1000) as usize);
            let _ = tx.send(ServerMsg::History { messages });
        }
        ClientMsg::HistoryBefore {
            before_ts, limit, ..
        } => {
            let Some(channel) = current_channel(state, user_id, jeton) else {
                let _ = tx.send(ServerMsg::Error {
                    message: "rejoins un salon d'abord".into(),
                });
                return;
            };
            // Remonter le fil peut demander de relire tout le fichier du
            // salon : hors de la boucle asynchrone, comme les sauvegardes.
            let (state, tx) = (state.clone(), tx.clone());
            let limit = limit.clamp(1, 200) as usize;
            tokio::task::spawn_blocking(move || {
                let (messages, more) =
                    state
                        .history
                        .before(&state.data_dir, channel, before_ts, limit);
                // Le salon voyage avec la page : la réponse sort d'ici hors de
                // l'ordre du flux, et peut donc arriver après que le
                // destinataire a changé de salon.
                let _ = tx.send(ServerMsg::HistoryPage {
                    messages,
                    more,
                    channel,
                });
            });
        }
        ClientMsg::AdminVoiceMute {
            username: target,
            muted,
        } => {
            if require(state, user_id, tx, ki_protocol::perm::MUTE_MEMBERS)
                && outranks_account(state, user_id, &target, tx)
            {
                sanctionner_la_voix(state, username, &target, Some(muted), None, tx);
            }
        }
        ClientMsg::AdminVoiceDeafen {
            username: target,
            deafened,
        } => {
            if require(state, user_id, tx, ki_protocol::perm::MUTE_MEMBERS)
                && outranks_account(state, user_id, &target, tx)
            {
                sanctionner_la_voix(state, username, &target, None, Some(deafened), tx);
            }
        }
        ClientMsg::AdminVoiceMove {
            username: target,
            channel,
        } => {
            if !require(state, user_id, tx, ki_protocol::perm::MOVE_MEMBERS)
                || !outranks_account(state, user_id, &target, tx)
            {
                return;
            }
            let Some(target_id) = id_of_connected(state, &target) else {
                // Déplacer quelqu'un qui n'est pas là n'a pas de sens : le
                // salon vocal occupé n'existe qu'en mémoire, il n'y a rien à
                // écrire qui l'attendrait au retour.
                let _ = tx.send(ServerMsg::Error {
                    message: "cette personne n'est pas connectée".into(),
                });
                return;
            };
            if let Some(channel) = channel {
                // Un salon que le modérateur ne voit pas répond comme un
                // salon qui n'existe pas : sans ça, déplacer quelqu'un
                // servait à sonder les salons privés, et à y envoyer du monde.
                if !state.channel_is(channel, ki_protocol::ChannelKind::Voice)
                    || !state.can_view(user_id, channel)
                {
                    let _ = tx.send(ServerMsg::Error {
                        message: "salon vocal inconnu".into(),
                    });
                    return;
                }
                // Le déplacer là où il serait aussitôt ressorti ne rendrait
                // service à personne : `reconcile_memberships` le renverrait
                // dans la seconde, et le modérateur verrait son geste défait
                // sans comprendre pourquoi. On refuse en le disant.
                if !state.can_view(target_id, channel) {
                    let _ = tx.send(ServerMsg::Error {
                        message: "cette personne n'a pas accès à ce salon".into(),
                    });
                    return;
                }
                if !state.holds(target_id, ki_protocol::perm::CONNECT_VOICE) {
                    let _ = tx.send(ServerMsg::Error {
                        message: "cette personne n'a pas le droit d'entrer en vocal".into(),
                    });
                    return;
                }
                // Un salon fermé par un mot de passe n'est qu'à ceux qui ont
                // le code : déplacer quelqu'un dedans serait l'y faire entrer
                // sans. Seul le propriétaire, qui y entre lui-même sans code,
                // peut y amener du monde.
                if state.voice_locked(channel) && !state.est_proprietaire(user_id) {
                    let _ = tx.send(ServerMsg::Error {
                        message: "ce salon est fermé par un mot de passe : seul le propriétaire peut y amener quelqu'un"
                            .into(),
                    });
                    return;
                }
            }
            // Où il est : il faut y être — un déplacement ne fait entrer
            // personne en vocal, il n'aurait pas d'appareil pour porter sa
            // voix et y serait un fantôme, montré à tous et muet — et il faut
            // voir ce salon : sortir quelqu'un d'un vocal privé qu'on ne voit
            // pas, c'est agir dans un salon qui, pour soi, n'existe pas.
            let ou_est = {
                let users = state.users.lock().unwrap();
                users.get(&target_id).and_then(|u| u.voice)
            };
            match ou_est {
                Some(c) if state.can_view(user_id, c) => {}
                _ => {
                    let _ = tx.send(ServerMsg::Error {
                        message: "cette personne n'est pas en vocal".into(),
                    });
                    return;
                }
            }
            let bouge = {
                let mut users = state.users.lock().unwrap();
                match users.get_mut(&target_id) {
                    Some(u) if u.voice.is_some() && u.voice != channel => {
                        u.voice = channel;
                        if channel.is_none() {
                            u.voix_par = None;
                        }
                        u.speaking = false;
                        true
                    }
                    _ => false,
                }
            };
            if !bouge {
                return;
            }
            // Déplacé, ou sorti du vocal : ses diffusions restent dans le
            // salon qu'il quitte — elles s'arrêtent, comme pour une sortie.
            state.fin_de_streams(target_id);
            state.rebuild_voice_routes();
            let ou = match channel {
                Some(c) => state.channels.get(c).map(|c| c.name).unwrap_or_default(),
                None => "hors du vocal".to_string(),
            };
            state.audit.record("voice.move", username, &target, &ou);
            // Le client suit le roster pour savoir où il est : le diffuser
            // suffit à ce que la personne déplacée change de salon chez elle.
            state.broadcast_all(&ServerMsg::Members {
                members: state.roster(),
            });
        }
        ClientMsg::Search {
            query,
            channel,
            limit,
        } => {
            // Bornée avant tout le reste : une requête d'un mégaoctet ferait
            // parcourir tous les journaux avec une aiguille absurde.
            let query: String = query.chars().take(ki_protocol::MAX_SEARCH_QUERY).collect();
            if query.trim().is_empty() {
                let _ = tx.send(ServerMsg::SearchResults {
                    query,
                    hits: Vec::new(),
                    more: false,
                });
                return;
            }
            // **La** garde de cette fonctionnalité : on ne cherche que dans ce
            // que le demandeur a le droit de lire. Sans elle, la recherche
            // serait le moyen le plus simple de lire un salon privé — il
            // suffirait d'en deviner un mot.
            let salons: Vec<ki_protocol::ChannelId> = state
                .visible_channels(user_id)
                .into_iter()
                .filter(|c| c.kind == ki_protocol::ChannelKind::Text)
                .map(|c| c.id)
                // Un salon nommé qu'on n'a pas le droit de lire disparaît
                // ici : la réponse est alors vide, et non refusée. Refuser
                // aurait confirmé son existence.
                .filter(|id| channel.is_none_or(|voulu| voulu == *id))
                .collect();
            let limit = (limit as usize).clamp(1, ki_protocol::MAX_SEARCH_HITS);
            // Une recherche à la fois par membre : chacune relit les journaux
            // de tous ses salons, et en lancer cent d'un coup occupait cent
            // fils du pool bloquant, au détriment de tout le serveur.
            let en_cours = {
                let users = state.users.lock().unwrap();
                users.get(&user_id).map(|u| u.recherche_en_cours.clone())
            };
            let Some(en_cours) = en_cours else { return };
            if en_cours.swap(true, std::sync::atomic::Ordering::AcqRel) {
                let _ = tx.send(ServerMsg::Error {
                    message: "une recherche est déjà en cours — un instant".into(),
                });
                return;
            }
            // Relire les journaux, c'est du disque : hors de la boucle
            // asynchrone, comme la pagination.
            let (state, tx) = (state.clone(), tx.clone());
            tokio::task::spawn_blocking(move || {
                let (trouves, more) = state
                    .history
                    .search(&state.data_dir, &salons, &query, limit);
                en_cours.store(false, std::sync::atomic::Ordering::Release);
                let hits = trouves
                    .into_iter()
                    .map(|(channel, record)| ki_protocol::SearchHit { channel, record })
                    .collect();
                let _ = tx.send(ServerMsg::SearchResults { query, hits, more });
            });
        }
        ClientMsg::GameStatus { jeu } => {
            // Ce que le client raconte de sa partie : borné, assaini, et
            // relayé à tout le monde seulement s'il change — la liste des
            // membres l'affiche sous le pseudo.
            let jeu = jeu.map(|j| j.nettoyer());
            // Le compte Riot ouvert : le numéro de son client, vérifié
            // contre ses comptes liés et gardé à part ; le statut relayé ne
            // le porte plus.
            let compte = jeu
                .as_ref()
                .filter(|j| j.est_valorant())
                .and_then(|j| state.valorant.compte_joue(user_id, j.compte));
            let jeu = jeu.map(|j| ki_protocol::JeuStatut { compte: ki_protocol::CompteLocal::Inconnu, ..j });
            // Ce que la transition dit au fil de jeu — une partie de
            // VALORANT qui finit (et depuis quand elle durait), ou qui
            // reprend : voir `valorant::transition_de_jeu`, qui sait
            // qu'une présence perdue n'est pas un menu ni une session
            // neuve une entrée en partie.
            let mut transition = crate::valorant::TransitionJeu::default();
            let mut compte_avant = None;
            let journal;
            let changed = {
                let mut users = state.users.lock().unwrap();
                let Some(u) = users.get_mut(&user_id) else {
                    return;
                };
                journal = u.journal_oui;
                if u.jeu == jeu && u.compte_joue == compte {
                    false
                } else {
                    if u.jeu != jeu {
                        transition = crate::valorant::transition_de_jeu(
                            u.jeu.take(),
                            &jeu,
                            u.en_jeu_depuis,
                            Instant::now(),
                        );
                        u.en_jeu_depuis = transition.en_jeu_depuis;
                        u.jeu = jeu;
                    }
                    compte_avant = std::mem::replace(&mut u.compte_joue, compte);
                    true
                }
            };
            if changed {
                state.broadcast_member(user_id);
            }
            if let Some((ancien, duree)) = transition.fin.clone() {
                // Au journal de ses parties, s'il le veut — sur le disque,
                // à côté du fil réseau.
                if journal {
                    let (state, compte) = (state.clone(), compte_avant.clone());
                    tokio::task::spawn_blocking(move || {
                        state.valorant.noter_partie(user_id, &ancien, duree, compte.as_ref());
                    });
                }
            }
            if let Some((ancien, duree)) = transition.fin {
                // Une partie sur un compte qu'il n'a pas lié n'arrivera
                // jamais dans sa fiche : rien à relire.
                if crate::valorant::compte_a_relire(compte_avant.as_ref()) {
                    state.valorant.fin_de_partie(user_id, &ancien, duree);
                } else {
                    tracing::debug!("VALORANT : fin de partie de {user_id} sur un autre compte, pas de relance");
                }
            }
            if transition.reprise {
                state.valorant.reprise_de_partie(user_id);
            }
        }
        ClientMsg::AccepterPokes { accepter } => {
            // Son réglage, pour lui seul : rien à diffuser, les autres
            // l'apprendront au refus.
            let mut users = state.users.lock().unwrap();
            if let Some(u) = users.get_mut(&user_id) {
                u.pokes_ok = Some(accepter);
            }
        }
        ClientMsg::Poke { user_id: cible } => {
            let refus = |message: String| {
                let _ = tx.send(ServerMsg::PokeRefuse { user_id: cible, message });
            };
            if cible == user_id {
                refus("on ne se poke pas soi-même".into());
                return;
            }
            // Le serveur et le bot n'ont ni oreilles ni barre des tâches.
            if cible == 0 || cible == ki_protocol::MUSIQUE_ID {
                refus("utilisateur introuvable".into());
                return;
            }
            // Tout ce qu'il faut savoir de la cible, en une prise du verrou
            // des connectés — relâché avant les règles, les limites et
            // l'envoi : jamais d'envoi réseau ni d'autre verrou sous `users`.
            let lu = {
                let users = state.users.lock().unwrap();
                users.get(&cible).map(|u| {
                    (
                        u.username.clone(),
                        crate::pokes::Cible {
                            en_ligne: true,
                            en_vocal: u.voice.is_some(),
                            en_partie: u.jeu.as_ref().is_some_and(|j| {
                                matches!(j.etat, ki_protocol::JeuEtat::PreGame | ki_protocol::JeuEtat::EnJeu)
                            }),
                            client_recent: u.pokes_ok.is_some(),
                            accepte: u.pokes_ok.unwrap_or(true),
                        },
                        true,
                    )
                })
            };
            let (nom, etat, tx_cible) = match lu {
                Some(lu) => lu,
                None => {
                    // Pas connecté : on le nomme quand même, s'il existe.
                    let Some(nom) = state.accounts.username_of(cible) else {
                        refus("utilisateur introuvable".into());
                        return;
                    };
                    let absent = crate::pokes::Cible {
                        en_ligne: false,
                        en_vocal: false,
                        en_partie: false,
                        client_recent: true,
                        accepte: true,
                    };
                    (nom, absent, false)
                }
            };
            // Les règles d'abord : un refus de règle ne coûte rien.
            if let Err(motif) = crate::pokes::verdict(&etat) {
                refus(format!("{nom} {motif}"));
                return;
            }
            // Puis seulement les limites.
            match state.pokes.consommer(user_id, cible) {
                Ok(()) => {}
                Err(crate::pokes::Limite::DejaPoke { depuis }) => {
                    refus(format!("tu as déjà poké {nom} il y a {} min", crate::pokes::minutes(depuis)));
                    return;
                }
                Err(crate::pokes::Limite::TropDePokes) => {
                    refus("trop de pokes — attends un peu".into());
                    return;
                }
            }
            if !tx_cible {
                return;
            }
            tracing::info!("poke : {username} -> {nom}");
            // Un geste entre membres, pas une action d'administration : pas
            // d'audit, une trace suffit. À tous ses appareils.
            state.send_to(
                cible,
                &ServerMsg::Poke {
                    user_id,
                    username: username.to_string(),
                },
            );
        }
        ClientMsg::VoiceState { speaking, muted } => {
            let changed = {
                let mut users = state.users.lock().unwrap();
                let Some(u) = users.get_mut(&user_id) else {
                    return;
                };
                // On ne « parle » que depuis un salon vocal. Et on ne relaie
                // qu'un vrai changement : notre client ne transmet déjà que
                // les transitions, mais rien n'oblige l'autre bout à être lui.
                // Et seulement depuis l'appareil qui porte la voix.
                if u.voice.is_none()
                    || u.voix_par != Some(jeton)
                    || (u.speaking == speaking && u.muted == muted)
                {
                    false
                } else {
                    u.speaking = speaking;
                    u.muted = muted;
                    true
                }
            };
            // À diffuser à tout le serveur, pas au seul salon vocal : la barre
            // latérale liste les occupants de **tous** les salons vocaux et
            // allume leur anneau. Diffuser au salon aurait de toute façon été
            // sans effet, `broadcast` filtrant sur le salon **textuel** lu.
            if changed {
                state.broadcast_all_except(
                    user_id,
                    &ServerMsg::VoiceState {
                        user_id,
                        speaking,
                        muted,
                    },
                );
            }
        }
        ClientMsg::Kick {
            user_id: target,
            reason,
        } => {
            if !require(state, user_id, tx, ki_protocol::perm::KICK) {
                return;
            }
            // Son ki-chat fermé, il a peut-être laissé un jeu ouvert : on
            // l'atteint quand même, et son rang se lit de son compte.
            let connecte = state.users.lock().unwrap().get(&target).map(|u| (u.username.clone(), u.rank));
            let cible = connecte.or_else(|| {
                let pseudo = state.accounts.username_of(target).filter(|_| crate::jeux::joue(state, target))?;
                let rang = rank_of_account(state, &pseudo);
                Some((pseudo, rang))
            });
            // Le rang, en plus de la permission : c'est lui qui empêche
            // d'atteindre quelqu'un d'aussi haut placé que soi.
            let rang = cible.as_ref().map_or(0, |(_, rang)| *rang);
            if !ki_protocol::perm::outranks(rank_of(state, user_id), rang) {
                let _ = tx.send(ServerMsg::Error {
                    message: "cette personne est d'un rang égal ou supérieur au tien".into(),
                });
                return;
            }
            if target == user_id {
                let _ = tx.send(ServerMsg::Error {
                    message: "impossible de s'expulser soi-même".into(),
                });
                return;
            }
            let reason = ki_protocol::safe_display(&reason, MAX_REASON);
            match cible {
                Some((target_name, _)) => {
                    tracing::info!("expulsion de l'utilisateur {target} par {username}");
                    state
                        .audit
                        .record("member.kick", username, &target_name, &reason);
                    // Le message reste pour les clients antérieurs, qui ne
                    // lisent pas le code de fermeture — sans illusion : la
                    // connexion se ferme avant qu'il parte, le plus souvent.
                    state.send_to(target, &ServerMsg::Kicked { reason: reason.clone() });
                    // Dehors pour un temps : un client qui se reconnecte tout
                    // seul se voit refuser l'entrée, motif à l'appui. Et le
                    // motif part dans la fermeture elle-même.
                    state.expulser_pour_un_temps(target, username, &reason);
                    state.congedier(target, ki_protocol::FERMETURE_EXPULSE, &reason);
                }
                None => {
                    let _ = tx.send(ServerMsg::Error {
                        message: "utilisateur introuvable".into(),
                    });
                }
            }
        }
        ClientMsg::AdminListUsers => {
            // Débannir demande la liste (les bannis y sont), réinitialiser un
            // mot de passe aussi : `KICK` seul la donnait, et BAN ou
            // RESET_PASSWORD sans lui ne servaient à rien.
            let mut une_de = SUR_LES_COMPTES.to_vec();
            une_de.extend([ki_protocol::perm::CREATE_INVITE, ki_protocol::perm::MANAGE_INVITES]);
            if require_une(state, user_id, tx, &une_de) {
                send_admin_info(state, user_id, tx);
            }
        }
        ClientMsg::AdminAuditLog { limit } => {
            if require(state, user_id, tx, ki_protocol::perm::VIEW_AUDIT_LOG) {
                let limit = limit.clamp(1, 500) as usize;
                let _ = tx.send(ServerMsg::AuditLog {
                    records: journal_pour(state, user_id, state.audit.recent(limit)),
                });
            }
        }
        ClientMsg::AdminCreateInvite {
            uses,
            label,
            ttl_secs,
        } => {
            if require(state, user_id, tx, ki_protocol::perm::CREATE_INVITE) {
                let label = ki_protocol::safe_display(&label, MAX_REASON);
                let (state, tx) = (state.clone(), tx.clone());
                let actor = username.to_string();
                tokio::task::spawn_blocking(move || {
                    // Une invitation que le disque n'a pas acceptée est un
                    // lien qui meurt au prochain redémarrage : mieux vaut le
                    // dire tout de suite que le laisser circuler.
                    let code = match state.accounts.create_invite(&actor, uses, &label, ttl_secs) {
                        Ok(code) => code,
                        Err(e) => {
                            let _ = tx.send(ServerMsg::Error { message: e });
                            return;
                        }
                    };
                    tracing::info!("invitation {code} créée par {actor}");
                    state.audit.record(
                        "invite.create",
                        &actor,
                        "",
                        &format!(
                            "{} — {} usage(s){}",
                            crate::accounts::masquer_code(&code),
                            uses.map(|n| n.to_string()).unwrap_or_else(|| "∞".into()),
                            if label.is_empty() {
                                String::new()
                            } else {
                                format!(" « {label} »")
                            },
                        ),
                    );
                    let _ = tx.send(ServerMsg::InviteCreated { code });
                    send_admin_info(&state, user_id, &tx);
                });
            }
        }
        ClientMsg::AdminRevokeInvite { code } => {
            // Ses propres codes, qui sait en créer les révoque ; ceux des
            // autres, il faut gérer les invitations.
            let le_sien = state.holds(user_id, ki_protocol::perm::CREATE_INVITE)
                && state.accounts.invites().iter().any(|i| i.code == code && i.created_by == username);
            if le_sien || require(state, user_id, tx, ki_protocol::perm::MANAGE_INVITES) {
                let (state, tx) = (state.clone(), tx.clone());
                let actor = username.to_string();
                tokio::task::spawn_blocking(move || match state.accounts.revoke_invite(&code) {
                    Ok(()) => {
                        state.audit.record("invite.revoke", &actor, "", &crate::accounts::masquer_code(&code));
                        let _ = tx.send(ServerMsg::Info {
                            message: format!("invitation {code} révoquée"),
                        });
                        send_admin_info(&state, user_id, &tx);
                    }
                    Err(e) => {
                        let _ = tx.send(ServerMsg::Error { message: e });
                    }
                });
            }
        }
        ClientMsg::AdminResetPassword {
            username: target,
            new_password,
        } => {
            if require(state, user_id, tx, ki_protocol::perm::RESET_PASSWORD)
                && (target == username || outranks_account(state, user_id, &target, tx))
            {
                // Un hachage Argon2id, volontairement lent, suivi de la
                // réécriture de `users.json` : hors de la boucle asynchrone,
                // sans quoi la voix de tout le monde hoquette pendant ce
                // temps. Même idiome que `ChangePassword` ci-dessous, jeton
                // du plafond commun des hachages compris.
                let Ok(permis) = state.argon2.clone().try_acquire_owned() else {
                    let _ = tx.send(ServerMsg::Error {
                        message: "serveur occupé — réessaie dans un instant".into(),
                    });
                    return;
                };
                let (state, tx) = (state.clone(), tx.clone());
                let actor = username.to_string();
                tokio::task::spawn_blocking(move || {
                    let resultat = state.accounts.reset_password(&actor, &target, &new_password);
                    drop(permis);
                    match resultat {
                        Ok(()) => {
                            state
                                .audit
                                .record("member.password_reset", &actor, &target, "");
                            // Réinitialiser le mot de passe de quelqu'un, c'est
                            // souvent reprendre un compte qui a fuité : la
                            // session ouverte avec l'ancien ne doit pas
                            // survivre. Sauf la sienne propre.
                            // Ni son jeu, que son ki-chat soit ouvert ou non.
                            if target != actor {
                                if let Some(cible) = state.accounts.id_de(&target) {
                                    state.congedier(cible, ki_protocol::FERMETURE_MOT_DE_PASSE, "");
                                }
                            }
                            let _ = tx.send(ServerMsg::Info {
                                message: format!("mot de passe de {target} réinitialisé"),
                            });
                            send_admin_info(&state, user_id, &tx);
                        }
                        Err(e) => {
                            let _ = tx.send(ServerMsg::Error { message: e });
                        }
                    }
                });
            }
        }
        // Conservé pour les clients antérieurs à `AdminBan` : un blocage sans
        // motif ni durée, c'est-à-dire un bannissement définitif.
        ClientMsg::AdminSetBanned {
            username: target,
            banned,
        } => {
            if banned {
                let msg = ClientMsg::AdminBan {
                    username: target,
                    reason: String::new(),
                    duration_secs: 0,
                };
                handle_msg(state, user_id, jeton, username, msg, tx);
            } else {
                handle_msg(
                    state,
                    user_id,
                    jeton,
                    username,
                    ClientMsg::AdminUnban { username: target },
                    tx,
                );
            }
        }
        ClientMsg::AdminBan {
            username: target,
            reason,
            duration_secs,
        } => {
            if require(state, user_id, tx, ki_protocol::perm::BAN)
                && outranks_account(state, user_id, &target, tx)
            {
                let reason = ki_protocol::safe_display(&reason, MAX_REASON);
                // `users.json` porte les photos de profil en base64 : sa
                // réécriture pèse plusieurs mégaoctets sur un serveur bien
                // rempli. Hors de la boucle asynchrone, donc.
                let (state, tx) = (state.clone(), tx.clone());
                let actor = username.to_string();
                tokio::task::spawn_blocking(move || {
                    match state.accounts.ban(&actor, &target, &reason, duration_secs) {
                        Ok(()) => {
                            state.audit.record(
                                "member.ban",
                                &actor,
                                &target,
                                &format!(
                                    "{}{}",
                                    if duration_secs == 0 {
                                        "définitif".to_string()
                                    } else {
                                        format!("{} min", duration_secs / 60)
                                    },
                                    if reason.is_empty() {
                                        String::new()
                                    } else {
                                        format!(" — {reason}")
                                    },
                                ),
                            );
                            // Un compte banni alors qu'il est en ligne s'en
                            // va tout de suite : sans ça, il reste jusqu'à ce
                            // qu'il se déconnecte de lui-même. Son jeu aussi,
                            // que son ki-chat soit ouvert ou non.
                            if let Some(target_id) = state.accounts.id_de(&target) {
                                state.send_to(
                                    target_id,
                                    &ServerMsg::Kicked {
                                        reason: reason.clone(),
                                    },
                                );
                                state.congedier(target_id, ki_protocol::FERMETURE_BANNI, &reason);
                            }
                            let _ = tx.send(ServerMsg::Info {
                                message: format!("{target} banni"),
                            });
                            send_admin_info(&state, user_id, &tx);
                        }
                        Err(e) => {
                            let _ = tx.send(ServerMsg::Error { message: e });
                        }
                    }
                });
            }
        }
        ClientMsg::AdminUnban { username: target } => {
            // Le rang, comme pour bannir : sans lui, un modérateur pouvait
            // défaire le bannissement prononcé par le propriétaire et
            // réintroduire n'importe qui. Défaire une sanction demande la même
            // autorité que la poser.
            if require(state, user_id, tx, ki_protocol::perm::BAN)
                && outranks_account(state, user_id, &target, tx)
            {
                let (state, tx) = (state.clone(), tx.clone());
                let actor = username.to_string();
                tokio::task::spawn_blocking(move || match state.accounts.unban(&actor, &target) {
                    Ok(()) => {
                        state.audit.record("member.unban", &actor, &target, "");
                        let _ = tx.send(ServerMsg::Info {
                            message: format!("{target} débanni"),
                        });
                        send_admin_info(&state, user_id, &tx);
                    }
                    Err(e) => {
                        let _ = tx.send(ServerMsg::Error { message: e });
                    }
                });
            }
        }
        ClientMsg::AdminSetServerInfo { name, icon } => {
            if require(state, user_id, tx, ki_protocol::perm::MANAGE_SERVER) {
                let changed = describe_server_change(&name, &icon);
                // Le logo est un PNG en base64 : `server.json` pèse jusqu'à
                // une centaine de kilo-octets, réécrits en entier. Hors de la
                // boucle asynchrone, comme les autres écritures d'état.
                let (state, tx) = (state.clone(), tx.clone());
                let actor = username.to_string();
                tokio::task::spawn_blocking(move || {
                    match apply_server_info(&state, name, icon) {
                        Ok(()) => {
                            state.audit.record("server.info", &actor, "", &changed);
                            // L'identité est publique : tout le monde la reçoit.
                            state.broadcast_all(&ServerMsg::ServerInfo {
                                server: state.meta.get(),
                            });
                            let _ = tx.send(ServerMsg::Info {
                                message: "identité du serveur mise à jour".into(),
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(ServerMsg::Error { message: e });
                        }
                    }
                });
            }
        }
        ClientMsg::SetAvatar { avatar } => {
            // « Garder la photo », c'est ne rien faire — et surtout ne rien
            // diffuser. Ce cas rediffusait la photo actuelle à tous les
            // connectés : vingt-trois octets reçus, jusqu'à 96 Kio renvoyés à
            // chacun, et un membre qui en envoyait en boucle saturait le lien
            // du serveur, voix comprise.
            if matches!(avatar, ki_protocol::IconChange::Keep) {
                return;
            }
            // Un vrai changement réécrit `users.json` et part chez tout le
            // monde : il a son propre budget, bien plus lent que le reste.
            let admis = {
                let mut users = state.users.lock().unwrap();
                users.get_mut(&user_id).is_some_and(|u| u.photo_budget.take())
            };
            if !admis {
                let _ = tx.send(ServerMsg::Error {
                    message: "tu changes de photo trop souvent — attends quelques secondes".into(),
                });
                return;
            }
            // Décodage base64, contrôle de l'en-tête PNG et réécriture de
            // `users.json` : trop lourd pour la boucle asynchrone.
            let (state, tx) = (state.clone(), tx.clone());
            let actor = username.to_string();
            tokio::task::spawn_blocking(move || {
                let outcome = match avatar {
                    ki_protocol::IconChange::Keep => Ok(()),
                    ki_protocol::IconChange::Clear => state.accounts.set_avatar(&actor, None),
                    ki_protocol::IconChange::Set { data } => {
                        // Même contrôle que pour le logo : la photo part
                        // ensuite chez tout le monde.
                        match ki_protocol::check_thumbnail(&data) {
                            Ok(()) => state.accounts.set_avatar(&actor, Some(data)),
                            Err(e) => Err(e),
                        }
                    }
                };
                match outcome {
                    Ok(()) => {
                        // La nouvelle photo part à tout le monde : les autres
                        // n'ont pas à la redemander.
                        let data = state.accounts.avatar_of(user_id);
                        let hash = ki_protocol::avatar_hash(data.as_deref()).unwrap_or_default();
                        state.broadcast_all(&ServerMsg::Avatar {
                            user_id,
                            hash,
                            data,
                        });
                        let _ = tx.send(ServerMsg::Info {
                            message: "photo mise à jour".into(),
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(ServerMsg::Error { message: e });
                    }
                }
            });
        }
        ClientMsg::RequestAvatars { user_ids } => {
            // Bornée à la taille d'un salon : pas de moisson du carnet. Et
            // **dédoublonnée** : la même identité répétée 64 fois renvoyait
            // 64 copies d'une vignette pouvant peser 96 Kio, soit plusieurs
            // mégaoctets engendrés par une requête de deux cents octets.
            let mut seen = std::collections::HashSet::new();
            let unique: Vec<UserId> = user_ids.into_iter().filter(|id| seen.insert(*id)).collect();
            for target in unique.into_iter().take(64) {
                let data = state.accounts.avatar_of(target);
                let Some(hash) = ki_protocol::avatar_hash(data.as_deref()) else {
                    continue;
                };
                let _ = tx.send(ServerMsg::Avatar {
                    user_id: target,
                    hash,
                    data,
                });
            }
        }
        ClientMsg::ChangePassword {
            old_password,
            new_password,
        } => {
            // Chaque essai coûte un Argon2id, même avec un ancien mot de passe
            // faux : un essai toutes les cinq secondes par compte, et un jeton
            // du plafond commun des hachages — sans attendre : un serveur
            // occupé le dit.
            let admis = {
                let mut users = state.users.lock().unwrap();
                users.get_mut(&user_id).is_some_and(|u| u.mdp_budget.take())
            };
            if !admis {
                let _ = tx.send(ServerMsg::Error {
                    message: "trop d'essais — attends quelques secondes".into(),
                });
                return;
            }
            let Ok(permis) = state.argon2.clone().try_acquire_owned() else {
                let _ = tx.send(ServerMsg::Error {
                    message: "serveur occupé — réessaie dans un instant".into(),
                });
                return;
            };
            // Deux hachages Argon2id : hors de la boucle asynchrone.
            let (state, tx) = (state.clone(), tx.clone());
            let username = username.to_string();
            tokio::task::spawn_blocking(move || {
                let _permis = permis;
                let outcome =
                    state
                        .accounts
                        .change_password(&username, &old_password, &new_password);
                if outcome.is_ok() {
                    // Les autres appareils du compte sortent : qui avait
                    // l'ancien mot de passe ne reste pas connecté avec.
                    let fermees = state.fermer_les_autres(
                        user_id,
                        jeton,
                        ki_protocol::FERMETURE_MOT_DE_PASSE,
                        ki_protocol::MOTIF_MOT_DE_PASSE_CHANGE,
                    );
                    state.audit.record(
                        "member.password",
                        &username,
                        &username,
                        &format!("mot de passe changé par lui-même, {fermees} autre(s) connexion(s) fermée(s)"),
                    );
                }
                let _ = tx.send(match outcome {
                    Ok(()) => ServerMsg::Info {
                        message: "mot de passe changé".into(),
                    },
                    Err(e) => ServerMsg::Error { message: e },
                });
            });
        }
        ClientMsg::AdminListRoles => {
            let _ = tx.send(ServerMsg::Roles {
                roles: state.roles.list(),
            });
        }
        ClientMsg::AdminCreateRole {
            name,
            color,
            rank,
            perms,
        } => {
            if !require(state, user_id, tx, ki_protocol::perm::MANAGE_ROLES) {
                return;
            }
            // Deux gardes contre l'escalade en une étape : on ne crée pas un
            // rôle à son propre rang ou au-dessus (on ne pourrait plus y
            // toucher, et il pourrait agir sur nous), et l'on n'y met pas
            // une permission qu'on n'a pas soi-même — sans quoi « gérer les
            // rôles » suffirait à devenir administrateur.
            if !ki_protocol::perm::outranks(rank_of(state, user_id), rank) {
                let _ = tx.send(ServerMsg::Error {
                    message: "un rôle ne peut pas atteindre ton propre rang".into(),
                });
                return;
            }
            let Some(perms) = grantable(state, user_id, perms, tx) else {
                return;
            };
            match state.roles.create(&name, color, rank, perms) {
                Ok(role) => {
                    state.audit.record("role.create", username, &role.name, "");
                    state.broadcast_all(&ServerMsg::Roles {
                        roles: state.roles.list(),
                    });
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e });
                }
            }
        }
        ClientMsg::AdminEditRole { role } => {
            if !require(state, user_id, tx, ki_protocol::perm::MANAGE_ROLES) {
                return;
            }
            // Régler ce que reçoit **tout le monde** demande l'administration
            // complète. Avec « gérer les rôles » seul, on pouvait retirer à
            // `@everyone` les droits de base et se priver du même coup de
            // celui de les rendre : `grantable` compare aux permissions
            // effectives, qui incluent justement celles d'`@everyone`.
            if role.id == ki_protocol::ROLE_EVERYONE
                && !require(state, user_id, tx, ki_protocol::perm::ADMINISTRATOR)
            {
                return;
            }
            let mine = rank_of(state, user_id);
            let existing = state.roles.get(role.id);
            let current = existing.as_ref().map(|r| r.rank).unwrap_or(0);
            // Le rang **actuel** compte autant que le demandé : sinon on
            // baisserait d'abord un rôle trop haut pour ensuite le reprendre.
            // Une exception : le propriétaire règle la couleur de son propre
            // rôle — le magasin n'y laisse changer rien d'autre.
            let le_sien = role.id == ki_protocol::ROLE_OWNER && state.est_proprietaire(user_id);
            if (!ki_protocol::perm::outranks(mine, current) || !ki_protocol::perm::outranks(mine, role.rank))
                && !le_sien
            {
                let _ = tx.send(ServerMsg::Error {
                    message: "ce rôle est à ton rang ou au-dessus".into(),
                });
                return;
            }
            // Seules les permissions **ajoutées** doivent être à sa portée.
            // Exiger que tout le masque le soit rendait immodifiable — jusqu'au
            // simple renommage — tout rôle portant un droit qu'on n'a pas
            // soi-même : l'éditeur masque justement ces cases-là et renvoie le
            // masque entier, si bien qu'il n'y avait rien à décocher pour s'en
            // sortir. En garder un ne l'accorde à personne ; en retirer un
            // reste permis en toutes circonstances.
            // Les bits inconnus sont écartés avant la comparaison : le magasin
            // les jetterait de toute façon, et les compter ici ferait refuser
            // l'édition d'un client d'une version future avec un message qui
            // parle de permissions, ce qui n'aiderait personne.
            let held = existing.as_ref().map(|r| r.perms).unwrap_or(0);
            let wanted = role.perms & crate::roles::known_perms();
            if grantable(state, user_id, wanted & !held, tx).is_none() {
                return;
            }
            let name = role.name.clone();
            let id = role.id;
            match state.roles.edit(role) {
                Ok(()) => {
                    let detail = match (existing.as_ref(), state.roles.get(id)) {
                        (Some(avant), Some(apres)) => crate::audit::ecart_role(avant, &apres),
                        _ => String::new(),
                    };
                    state.audit.record("role.edit", username, &name, &detail);
                    state.broadcast_all(&ServerMsg::Roles {
                        roles: state.roles.list(),
                    });
                    refresh_everyone(state);
                    state.reconcile_memberships();
                    // Les rangs affichés dans le panneau viennent des comptes :
                    // sans ce rafraîchissement, ils restent ceux d'avant, et
                    // les boutons se décident sur une mesure périmée.
                    send_admin_info(state, user_id, tx);
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e });
                }
            }
        }
        ClientMsg::AdminDeleteRole { id } => {
            if !require(state, user_id, tx, ki_protocol::perm::MANAGE_ROLES) {
                return;
            }
            let current = state.roles.get(id).map(|r| r.rank).unwrap_or(0);
            if !ki_protocol::perm::outranks(rank_of(state, user_id), current) {
                let _ = tx.send(ServerMsg::Error {
                    message: "ce rôle est à ton rang ou au-dessus".into(),
                });
                return;
            }
            match state.roles.delete(id) {
                Ok(role) => {
                    // Le rôle disparaît de partout : des comptes, et des
                    // restrictions de salon. Un identifiant mort qui traîne
                    // dans un `allowed_roles` rendrait le salon inaccessible
                    // sans qu'on comprenne pourquoi.
                    // Le balayage peut échouer là où la suppression a réussi
                    // (disque plein entre les deux) : on le signale sans
                    // défaire ce qui est fait. Le rôle n'existe plus, mais son
                    // identifiant traîne encore dans des comptes ou des
                    // restrictions — `perms_of` ignore les inconnus, donc
                    // c'est sans danger, et un second essai le nettoiera.
                    let balayage = state
                        .accounts
                        .remove_role(id)
                        .err()
                        .or_else(|| state.channels.forget_role(id).err());
                    if let Some(e) = balayage {
                        let _ = tx.send(ServerMsg::Error {
                            message: format!("rôle supprimé, nettoyage incomplet : {e}"),
                        });
                    }
                    state.audit.record("role.delete", username, &role.name, "");
                    state.broadcast_all(&ServerMsg::Roles {
                        roles: state.roles.list(),
                    });
                    refresh_everyone(state);
                    state.reconcile_memberships();
                    send_admin_info(state, user_id, tx);
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e });
                }
            }
        }
        ClientMsg::AdminSetUserRoles {
            username: target,
            roles,
        } => {
            // Jamais sur soi-même. Le rang ne suffit pas à l'interdire : entre
            // l'enregistrement d'une rétrogradation et le rafraîchissement des
            // sessions, on se compare à une version périmée de soi et l'on
            // passe. C'est la même règle explicite que pour l'expulsion.
            if target == username {
                let _ = tx.send(ServerMsg::Error {
                    message: "impossible de changer ses propres rôles".into(),
                });
                return;
            }
            if !require(state, user_id, tx, ki_protocol::perm::MANAGE_ROLES)
                || !outranks_account(state, user_id, &target, tx)
            {
                return;
            }
            // On n'attribue que des rôles strictement sous son propre rang.
            let mine = rank_of(state, user_id);
            let wanted = state.roles.sanitize(&roles);
            if wanted
                .iter()
                .any(|id| {
                    state
                        .roles
                        .get(*id)
                        .is_some_and(|r| !ki_protocol::perm::outranks(mine, r.rank))
                })
            {
                let _ = tx.send(ServerMsg::Error {
                    message: "tu ne peux attribuer qu'un rôle sous ton rang".into(),
                });
                return;
            }
            // Et pas davantage de permissions que les siennes. Le rang seul ne
            // suffisait pas : « gérer les rôles » permettait alors de donner à
            // un compte de rang inférieur — donc à un second compte à soi — un
            // rôle portant des permissions qu'on ne détient pas, expulsion et
            // bannissement compris. C'est la même règle qu'à la création et à
            // l'édition d'un rôle, qui la vérifiaient déjà.
            // Seul ce que l'attribution **ajoute** est contrôlé. Exiger que
            // tout le lot soit à sa portée empêchait de toucher au moindre
            // compte portant déjà un droit qu'on n'a pas — jusqu'à lui poser
            // un simple rôle de couleur — alors que rien n'y est accordé de
            // neuf. C'est la même règle qu'à l'édition d'un rôle.
            let granted = wanted
                .iter()
                .filter_map(|id| state.roles.get(*id))
                .fold(0, |acc, r| acc | r.perms);
            let roles_avant = state.accounts.roles_of(&target);
            let held_before = state.roles.perms_of(&roles_avant);
            if grantable(state, user_id, granted & !held_before, tx).is_none() {
                return;
            }
            match state.accounts.set_roles(&target, wanted.clone()) {
                Ok(()) => {
                    let detail = crate::audit::ecart_roles_membre(&roles_avant, &wanted, |id| nom_de_role(state, id));
                    state.audit.record("member.roles", username, &target, &detail);
                    refresh_everyone(state);
                    state.reconcile_memberships();
                    send_admin_info(state, user_id, tx);
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e });
                }
            }
        }
        ClientMsg::AdminCreateChannel {
            name,
            kind,
            allowed_roles,
        } => {
            if !require(state, user_id, tx, ki_protocol::perm::MANAGE_CHANNELS) {
                return;
            }
            // Une nature que ce serveur ne connaît pas n'est pas un salon.
            if kind == ki_protocol::ChannelKind::Inconnu {
                let _ = tx.send(ServerMsg::Error {
                    message: "nature de salon inconnue".into(),
                });
                return;
            }
            // Journal ouvert avant l'annonce, comme pour le salon d'une
            // porte web : c'est `creer_salon` qui tient la séquence.
            match state.creer_salon(&name, kind, allowed_roles, None) {
                Ok(channel) => {
                    state
                        .audit
                        .record("channel.create", username, &channel.name, "");
                    state.push_channels();
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e });
                }
            }
        }
        ClientMsg::AdminEditChannel { channel } => {
            if !require(state, user_id, tx, ki_protocol::perm::MANAGE_CHANNELS) {
                return;
            }
            let name = channel.name.clone();
            let avant = state.channels.get(channel.id);
            let id = channel.id;
            match state.channels.edit(channel) {
                Ok(()) => {
                    let detail = match (avant, state.channels.get(id)) {
                        (Some(avant), Some(apres)) => {
                            crate::audit::ecart_salon(&avant, &apres, |id| nom_de_role(state, id))
                        }
                        _ => String::new(),
                    };
                    state.audit.record("channel.edit", username, &name, &detail);
                    state.reconcile_memberships();
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e });
                }
            }
        }
        ClientMsg::AdminDeleteChannel { channel } => {
            if !require(state, user_id, tx, ki_protocol::perm::MANAGE_CHANNELS) {
                return;
            }
            // Le salon d'une porte web : c'est la porte qu'on ferme — ses
            // invités congédiés, son journal effacé et non archivé, le lien
            // mort. Un client antérieur montre ce salon comme un autre, sans
            // garde ; c'est ici que le serveur sait ce qu'il est.
            if state.portes.slug_du_salon(channel).is_some() {
                let (state, tx) = (state.clone(), tx.clone());
                let acteur = username.to_string();
                tokio::task::spawn_blocking(move || {
                    if let Some(Err(message)) = crate::porte::fermer_salon(&state, &acteur, channel) {
                        let _ = tx.send(ServerMsg::Error { message });
                    }
                });
                return;
            }
            match state.channels.delete(&state.data_dir, channel) {
                Ok(removed) => {
                    state.history.close_channel(channel);
                    state.voice_locks.lock().unwrap().remove(&channel);
                    state.audit.record(
                        "channel.delete",
                        username,
                        &removed.name,
                        "journal archivé",
                    );
                    state.reconcile_memberships();
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e });
                }
            }
        }
        ClientMsg::AdminReorderChannels { order } => {
            if !require(state, user_id, tx, ki_protocol::perm::MANAGE_CHANNELS) {
                return;
            }
            match state.channels.reorder(&order) {
                Ok(()) => {
                    // Le nouvel ordre, tel qu'il se lit dans la liste.
                    let noms: Vec<String> = state.channels.list().into_iter().map(|c| c.name).collect();
                    state.audit.record("channel.reorder", username, "", &noms.join(", "));
                    state.push_channels();
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e });
                }
            }
        }
        // Le débit d'un salon HD : le serveur relaie la voix sans la décoder,
        // il n'a rien d'autre à faire que le garder et le dire à tous — chaque
        // client y règle son émission.
        ClientMsg::AdminSetChannelHd { channel, debit } => {
            if !require(state, user_id, tx, ki_protocol::perm::MANAGE_CHANNELS) {
                return;
            }
            match state.channels.set_hd(channel, debit) {
                Ok(avant) => {
                    if let Some(apres) = state.channels.get(channel) {
                        let detail = crate::audit::ecart_salon(&avant, &apres, |id| nom_de_role(state, id));
                        state.audit.record("channel.hd", username, &apres.name, &detail);
                    }
                    state.push_channels();
                }
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e });
                }
            }
        }
        ClientMsg::AdminSetVoicePassword {
            channel,
            password,
            ttl_secs,
        } => {
            if !require(state, user_id, tx, ki_protocol::perm::MANAGE_CHANNELS) {
                return;
            }
            if !state.channel_is(channel, ki_protocol::ChannelKind::Voice) {
                let _ = tx.send(ServerMsg::Error {
                    message: "salon vocal inconnu".into(),
                });
                return;
            }
            // Un verrou en place ne se change ni ne se retire que par qui l'a
            // posé, ou par le propriétaire. Gérer les salons suffisait : on
            // retirait le mot de passe, puis on entrait — alors que le verrou
            // n'admet que ceux qui ont le code, admins compris.
            let pose_par = state
                .voice_locks
                .lock()
                .unwrap()
                .get(&channel)
                .filter(|l| l.expires_at > Instant::now())
                .map(|l| l.par);
            if pose_par.is_some_and(|par| par != user_id) && !state.est_proprietaire(user_id) {
                let _ = tx.send(ServerMsg::Error {
                    message: "ce salon est déjà verrouillé : seul celui qui a posé le verrou, ou le propriétaire, peut le changer ou le retirer".into(),
                });
                return;
            }
            match password {
                Some(password) if !password.is_empty() => {
                    // Un mot de passe d'une lettre se devine en quelques
                    // essais, même au rythme du budget vocal.
                    let n = password.chars().count();
                    if !(4..=64).contains(&n) {
                        let _ = tx.send(ServerMsg::Error {
                            message: "mot de passe du salon : de 4 à 64 caractères".into(),
                        });
                        return;
                    }
                    // Bornée : un verrou « éphémère » d'une semaine n'en est
                    // plus un, et un verrou d'une seconde ne sert à rien.
                    let ttl = ttl_secs.clamp(60, 86_400) as u64;
                    state.voice_locks.lock().unwrap().insert(
                        channel,
                        crate::state::VoiceLock {
                            password,
                            expires_at: Instant::now() + Duration::from_secs(ttl),
                            par: user_id,
                            essais: Default::default(),
                        },
                    );
                    state.audit.record(
                        "channel.voice_password",
                        username,
                        &state
                            .channels
                            .get(channel)
                            .map(|c| c.name)
                            .unwrap_or_default(),
                        &format!("verrou posé pour {} min", ttl / 60),
                    );
                    let _ = tx.send(ServerMsg::Info {
                        message: format!("salon verrouillé pour {} min", ttl / 60),
                    });
                }
                _ => {
                    state.voice_locks.lock().unwrap().remove(&channel);
                    state.audit.record(
                        "channel.voice_password",
                        username,
                        &state
                            .channels
                            .get(channel)
                            .map(|c| c.name)
                            .unwrap_or_default(),
                        "verrou retiré",
                    );
                    let _ = tx.send(ServerMsg::Info {
                        message: "verrou retiré".into(),
                    });
                }
            }
            state.push_channels();
        }
        ClientMsg::Ping => {
            let _ = tx.send(ServerMsg::Pong);
        }
        // Claude : chacun dans son salon privé. La clé, les droits de
        // lecture et les plafonds sont dans `claude` ; ici, seulement qui a
        // le droit de demander quoi. Tout écrit sur le disque : pool
        // bloquant.
        ClientMsg::ClaudeDemander { texte, mise_en_forme } => {
            // L'appli d'où part la question (sa version, PC ou téléphone) :
            // Claude rappelle la mise à jour à qui est resté en arrière.
            let appli = {
                let users = state.users.lock().unwrap();
                users
                    .get(&user_id)
                    .and_then(|u| u.lien(jeton))
                    .map(|l| crate::claude::Appli { version: l.version.clone(), mobile: l.mobile() })
                    .unwrap_or_default()
            };
            let state = state.clone();
            let pseudo = username.to_string();
            tokio::task::spawn_blocking(move || crate::claude::demander(&state, user_id, pseudo, texte, mise_en_forme, appli));
        }
        // Les messages privés : une conversation par paire de membres, qui
        // ne part qu'à ces deux-là (`prives`). Aucun droit ne permet d'en
        // lire une autre : il n'y a pas de chemin pour le demander.
        ClientMsg::PriveEnvoyer { a, texte } => {
            if !require(state, user_id, tx, ki_protocol::perm::SEND_MESSAGE) {
                return;
            }
            let erreur = |message: &str| {
                let _ = tx.send(ServerMsg::Error { message: message.into() });
            };
            if a == user_id {
                erreur("on ne s'écrit pas à soi-même");
                return;
            }
            // Ni le serveur ni le bot ne lisent, et un compte qui n'existe
            // pas ne recevra jamais rien.
            if a == 0 || a == ki_protocol::MUSIQUE_ID || state.accounts.username_of(a).is_none() {
                erreur("utilisateur introuvable");
                return;
            }
            // Le même budget que les salons : un message privé s'écrit sur
            // le disque et part chez quelqu'un.
            let permis = state.users.lock().unwrap().get_mut(&user_id).is_some_and(|u| u.chat_budget.take());
            if !permis {
                erreur("tu écris trop vite");
                return;
            }
            let texte = match ki_protocol::clean_chat(&texte) {
                Ok(texte) => texte,
                Err(e) => {
                    let _ = tx.send(ServerMsg::Error { message: e });
                    return;
                }
            };
            let state = state.clone();
            tokio::task::spawn_blocking(move || {
                let message = state.prives.envoyer(user_id, a, texte, now_millis());
                // À tous les appareils de l'un et de l'autre, et à eux seuls.
                state.send_to(user_id, &ServerMsg::PriveMessage { avec: a, message: message.clone() });
                state.send_to(a, &ServerMsg::PriveMessage { avec: user_id, message });
            });
        }
        ClientMsg::PriveHistorique { avec } => {
            let _ = tx.send(ServerMsg::PriveConversation {
                avec,
                messages: state.prives.conversation(user_id, avec, now_millis()),
            });
        }
        ClientMsg::PriveLu { avec, ts } => {
            let state = state.clone();
            tokio::task::spawn_blocking(move || {
                if state.prives.lire(user_id, avec, ts) {
                    // Ses autres appareils éteignent la pastille.
                    state.send_to(
                        user_id,
                        &ServerMsg::PriveApercus { conversations: state.prives.apercus(user_id, now_millis()) },
                    );
                }
            });
        }
        ClientMsg::PriveEffacer { avec } => {
            let state = state.clone();
            tokio::task::spawn_blocking(move || {
                if state.prives.effacer(user_id, avec) {
                    // Vide chez les deux, sur tous leurs appareils.
                    state.send_to(user_id, &ServerMsg::PriveConversation { avec, messages: Vec::new() });
                    state.send_to(avec, &ServerMsg::PriveConversation { avec: user_id, messages: Vec::new() });
                }
            });
        }
        ClientMsg::ClaudeHistorique { de } => {
            let cible = de.unwrap_or(user_id);
            // La conversation d'un autre : le propriétaire, et lui seul.
            if cible != user_id && !state.est_proprietaire(user_id) {
                let _ = tx.send(ServerMsg::Error {
                    message: "réservé au propriétaire du serveur".into(),
                });
                return;
            }
            let _ = tx.send(ServerMsg::ClaudeConversation {
                de: cible,
                messages: state.claude.conversation(cible),
                etat: state.claude.etat(cible, state.est_proprietaire(cible)),
            });
        }
        ClientMsg::ClaudeEffacer => {
            let state = state.clone();
            tokio::task::spawn_blocking(move || {
                state.claude.effacer(user_id);
                // À tous ses appareils : la conversation est vide partout.
                state.send_to(
                    user_id,
                    &ServerMsg::ClaudeConversation {
                        de: user_id,
                        messages: Vec::new(),
                        etat: state.claude.etat(user_id, state.est_proprietaire(user_id)),
                    },
                );
            });
        }
        ClientMsg::ClaudeMembres => {
            if !state.est_proprietaire(user_id) {
                let _ = tx.send(ServerMsg::Error {
                    message: "réservé au propriétaire du serveur".into(),
                });
                return;
            }
            let _ = tx.send(crate::claude::membres(state));
        }
        ClientMsg::ClaudeAcces { user_id: cible, bloque } => {
            if !state.est_proprietaire(user_id) {
                let _ = tx.send(ServerMsg::Error {
                    message: "réservé au propriétaire du serveur".into(),
                });
                return;
            }
            let (state, tx) = (state.clone(), tx.clone());
            let acteur = username.to_string();
            tokio::task::spawn_blocking(move || {
                let Some(pseudo) = state.accounts.username_of(cible) else {
                    let _ = tx.send(ServerMsg::Error {
                        message: "compte introuvable".into(),
                    });
                    return;
                };
                state.claude.bloquer(cible, bloque);
                state.audit.record("claude.acces", &acteur, &pseudo, if bloque { "accès coupé" } else { "accès rendu" });
                // L'intéressé l'apprend tout de suite : sa saisie se ferme,
                // ou se rouvre.
                state.send_to(
                    cible,
                    &ServerMsg::ClaudeConversation {
                        de: cible,
                        messages: state.claude.conversation(cible),
                        etat: state.claude.etat(cible, state.est_proprietaire(cible)),
                    },
                );
                let _ = tx.send(crate::claude::membres(&state));
            });
        }
        ClientMsg::DemanderCatalogue => {
            // Tout membre connecté : le catalogue n'a rien de secret, et
            // chaque client le revérifie avec la clé de son binaire.
            let _ = tx.send(ServerMsg::CatalogueModules { catalogue: state.modules.courant() });
        }
        ClientMsg::PublierCatalogue { catalogue } => {
            // Le second verrou des modules (`modules.rs`) : la signature ne
            // suffit pas, il faut encore que le propriétaire veuille servir
            // ce catalogue-là.
            if !state.est_proprietaire(user_id) {
                let _ = tx.send(ServerMsg::CatalogueRefuse { raison: "réservé au propriétaire du serveur".into() });
                return;
            }
            if !catalogue.dans_les_bornes() {
                let _ = tx.send(ServerMsg::CatalogueRefuse { raison: "catalogue trop gros".into() });
                return;
            }
            let (state, tx) = (state.clone(), tx.clone());
            let acteur = username.to_string();
            tokio::task::spawn_blocking(move || match state.modules.publier(catalogue.clone()) {
                Ok(lu) => {
                    state.audit.record("modules.publier", &acteur, "", &lu.resume());
                    let _ = tx.send(ServerMsg::CatalogueModules { catalogue: Some(catalogue) });
                }
                Err(e) => {
                    tracing::warn!("catalogue des modules refusé ({acteur}) : {e}");
                    let _ = tx.send(ServerMsg::CatalogueRefuse { raison: e });
                }
            });
        }
        ClientMsg::DemanderAide { depanneur, id_rustdesk, admin } => {
            let refus = |raison: &str| {
                let _ = tx.send(ServerMsg::AideRefusee { raison: raison.into() });
            };
            // Le dépanneur doit être là, et avoir le droit de dépanner :
            // lus en une prise du verrou des connectés, relâché avant tout
            // envoi.
            let cible = {
                let users = state.users.lock().unwrap();
                users.get(&depanneur).map(|u| (u.username.clone(), ki_protocol::perm::has(u.perms, ki_protocol::perm::DEPANNER)))
            };
            let depanneur_nom = match cible {
                None => return refus("ce dépanneur n'est pas connecté"),
                Some((_, false)) => return refus("ce membre ne peut pas dépanner"),
                Some((nom, true)) => nom,
            };
            let session = crate::aide::Session {
                aide: user_id,
                aide_nom: username.to_string(),
                depanneur,
                depanneur_nom: depanneur_nom.clone(),
                id_rustdesk,
                creee: std::time::Instant::now(),
                prise: false,
            };
            match state.aide.ouvrir(session) {
                Ok(session) => {
                    let detail = if admin { "avec élévation" } else { "" };
                    state.audit.record("aide.demande", username, &depanneur_nom, detail);
                    let _ = tx.send(ServerMsg::AideEnvoyee { session, depanneur });
                    state.send_to(
                        depanneur,
                        &ServerMsg::AideDemandee { session, de: user_id, nom: username.to_string(), admin },
                    );
                }
                Err(raison) => refus(&raison),
            }
        }
        ClientMsg::PrendreLaMain { session } => match state.aide.prendre(session, user_id) {
            Ok(s) => {
                state.audit.record("aide.debut", username, &s.aide_nom, "");
                // L'identifiant à cet appareil seul : celui qui a cliqué.
                let _ = tx.send(ServerMsg::AideConnecter { session, id_rustdesk: s.id_rustdesk });
                state.send_to(s.aide, &ServerMsg::AidePrise { session });
                state.send_to(user_id, &ServerMsg::AidePrise { session });
            }
            Err(raison) => {
                let _ = tx.send(ServerMsg::AideRefusee { raison });
            }
        },
        ClientMsg::FinAide { session } => {
            if let Some(s) = state.aide.finir(session, user_id) {
                let raison = s.raison_de_fin(user_id);
                state.audit.record("aide.fin", &s.aide_nom, &s.depanneur_nom, &raison);
                let fin = ServerMsg::AideFinie { session, raison };
                state.send_to(s.aide, &fin);
                state.send_to(s.depanneur, &fin);
            }
        }
        ClientMsg::ClaudeRegler { modele, par_jour } => {
            if !state.est_proprietaire(user_id) {
                let _ = tx.send(ServerMsg::Error {
                    message: "réservé au propriétaire du serveur".into(),
                });
                return;
            }
            let (state, tx) = (state.clone(), tx.clone());
            let acteur = username.to_string();
            tokio::task::spawn_blocking(move || match state.claude.regler(&modele, par_jour) {
                Ok(()) => {
                    state.audit.record("claude.reglages", &acteur, "", &format!("{modele}, {par_jour} questions par jour"));
                    let _ = tx.send(crate::claude::membres(&state));
                }
                Err(message) => {
                    let _ = tx.send(ServerMsg::Error { message });
                }
            });
        }
        // Les portes web : ouvrir, c'est déjà inviter — la permission des
        // invitations. Le reste (répondre, expulser, fermer) revient à
        // l'hôte de la porte ou à qui peut expulser, ce que `porte` vérifie.
        ClientMsg::PorteOuvrir {
            slug,
            nom_salon,
            ttl_secs,
        } => {
            if !require(state, user_id, tx, ki_protocol::perm::CREATE_INVITE) {
                return;
            }
            match crate::porte::ouvrir(state, user_id, username, &slug, &nom_salon, ttl_secs) {
                Ok(ouverte) => {
                    let _ = tx.send(ouverte);
                }
                Err(message) => {
                    let _ = tx.send(ServerMsg::Error { message });
                }
            }
        }
        ClientMsg::PorteRepondre {
            demande_id,
            accepter,
            motif,
        } => {
            let motif = ki_protocol::safe_display(&motif, ki_protocol::MAX_PORTE_MOTIF);
            if let Err(message) =
                crate::porte::repondre(state, user_id, username, demande_id, accepter, &motif)
            {
                let _ = tx.send(ServerMsg::Error { message });
            }
        }
        ClientMsg::PorteExpulser { invite_id } => {
            if let Err(message) = crate::porte::expulser(state, user_id, username, invite_id) {
                let _ = tx.send(ServerMsg::Error { message });
            }
        }
        ClientMsg::PorteFermer { slug } => {
            // La fermeture efface un journal du disque : pool bloquant.
            let (state, tx) = (state.clone(), tx.clone());
            let acteur = username.to_string();
            tokio::task::spawn_blocking(move || {
                let motif = format!("fermée par {acteur}");
                if let Err(message) = crate::porte::fermer(&state, Some((user_id, &acteur)), &slug, &motif) {
                    let _ = tx.send(ServerMsg::Error { message });
                }
            });
        }
        ClientMsg::PorteOffrir { invite_id } => {
            if !require(state, user_id, tx, ki_protocol::perm::CREATE_INVITE) {
                return;
            }
            // L'invitation s'écrit dans users.json : pool bloquant, comme
            // `AdminCreateInvite`.
            let (state, tx) = (state.clone(), tx.clone());
            let acteur = username.to_string();
            tokio::task::spawn_blocking(move || match crate::porte::offrir(&state, &acteur, invite_id) {
                // Le code revient à qui l'offre, et à lui seul : le salon,
                // lu par des inconnus, n'en voit que le lien.
                Ok(code) => {
                    let _ = tx.send(ServerMsg::Info {
                        message: format!("invitation offerte : le lien est dans le salon, le code {code} sur sa page"),
                    });
                }
                Err(message) => {
                    let _ = tx.send(ServerMsg::Error { message });
                }
            });
        }
        // Un invité web en vocal : l'hôte de la porte, ou qui peut expulser,
        // l'amène dans le salon vocal où il se trouve lui-même, ou l'en sort
        // (`channel: None`). La voix passe alors par sa WebSocket, le
        // serveur chiffrant et déchiffrant à sa place.
        ClientMsg::PorteVocal { invite_id, channel } => {
            if let Err(message) = crate::porte::vocal(state, user_id, username, invite_id, channel) {
                let _ = tx.send(ServerMsg::Error { message });
            }
        }
    }
}

/// Retire d'un masque les permissions que l'appelant ne détient pas.
///
/// `None` = il a tenté d'en accorder une qu'il n'a pas, on refuse au lieu de
/// rogner en silence : mieux vaut un message clair qu'un rôle qui ne fait
/// pas ce que son auteur croyait.
fn grantable(
    state: &Arc<AppState>,
    user_id: UserId,
    wanted: ki_protocol::Perms,
    tx: &crate::state::Outbox,
) -> Option<ki_protocol::Perms> {
    let mine = {
        let users = state.users.lock().unwrap();
        users.get(&user_id).map(|u| u.perms).unwrap_or(0)
    };
    if ki_protocol::perm::has(mine, ki_protocol::perm::ADMINISTRATOR) || wanted & !mine == 0 {
        return Some(wanted);
    }
    let _ = tx.send(ServerMsg::Error {
        message: "tu ne peux pas accorder une permission que tu n'as pas".into(),
    });
    None
}

/// Recalcule les permissions de tous les connectés.
///
/// Un changement de rôle touche potentiellement tout le monde, et les
/// permissions sont mises en cache sur chaque connexion : sans ce
/// rafraîchissement, elles resteraient celles d'avant jusqu'à la
/// reconnexion.
fn refresh_everyone(state: &Arc<AppState>) {
    let ids: Vec<UserId> = { state.users.lock().unwrap().keys().copied().collect() };
    for id in ids {
        state.refresh_member(id);
    }
}

/// Le nom d'un rôle pour le journal ; un rôle disparu entre-temps se dit
/// par son numéro.
fn nom_de_role(state: &AppState, id: ki_protocol::RoleId) -> String {
    state.roles.get(id).map_or_else(|| format!("rôle {id}"), |r| r.name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::essai::{client, patienter, serveur, Membre};
    use crate::state::SAS_MAX_PAR_IP;

    /// Avant de savoir qui parle, le serveur n'accepte aucun flux de média ;
    /// le membre identifié en a, sans rien demander.
    #[tokio::test(flavor = "multi_thread")]
    async fn les_bornes_s_elargissent_une_fois_identifie() {
        let s = serveur("bornes");
        let endpoint = client(Some(b"ki-chat"), Duration::from_secs(15));
        let conn = patienter("la poignée de main", endpoint.connect(s.addr, "ki-chat").unwrap()).await.unwrap();
        let ouvert = tokio::time::timeout(Duration::from_millis(300), conn.open_uni()).await;
        assert!(ouvert.is_err(), "un inconnu n'ouvre pas de flux vidéo");
        // Ce qu'il envoie quand même s'arrête à la fenêtre, et le serveur
        // tient bon.
        let (mut envoi, _recv) = conn.open_bi().await.unwrap();
        let trop = vec![b'x'; 4 * 1024 * 1024];
        let _ = tokio::time::timeout(Duration::from_millis(300), envoi.write_all(&trop)).await;
        let recus = conn.stats().frame_tx.stream;
        assert!(recus < 200, "{recus} trames parties : la fenêtre ne retient rien");

        let membre = Membre::entrer(s.addr, "kevin").await;
        patienter("un flux vidéo", membre.conn.open_uni()).await.unwrap();
    }

    /// Le sas presque plein demande à chacun de prouver son adresse (`Retry`)
    /// : un client ordinaire le fait de lui-même et entre. Plein, il refuse ;
    /// une place rendue, on entre de nouveau.
    #[tokio::test(flavor = "multi_thread")]
    async fn on_entre_encore_quand_le_sas_se_remplit() {
        let s = serveur("sas");
        let ip = s.addr.ip();
        let mut places: Vec<_> = (1..SAS_MAX_PAR_IP).map(|_| s.state.sas.entrer(ip).unwrap()).collect();
        let membre = Membre::entrer(s.addr, "kevin").await;
        assert!(membre.id > 0);
        assert_eq!(s.state.sas.en_attente(ip), SAS_MAX_PAR_IP - 1, "identifié, il a rendu sa place");

        places.push(s.state.sas.entrer(ip).unwrap());
        let endpoint = client(Some(b"ki-chat"), Duration::from_secs(15));
        let refus = patienter("le refus", endpoint.connect(s.addr, "ki-chat").unwrap()).await.unwrap_err();
        assert!(matches!(refus, quinn::ConnectionError::ConnectionClosed(_)), "{refus:?}");

        places.pop();
        Membre::entrer(s.addr, "nono").await;
    }

    /// Une douzaine d'adresses se pressent à la porte sans jamais dire qui
    /// elles sont. Un membre dont la connexion coupe revient quand même.
    #[tokio::test(flavor = "multi_thread")]
    async fn un_membre_revient_dans_un_sas_assiege() {
        let s = serveur("sas-assiege");
        let nono = Membre::entrer(s.addr, "nono").await;
        let mut foule = Vec::new();
        for n in 1..=12 {
            let ip = std::net::Ipv4Addr::new(203, 0, 113, n).into();
            while let Some(place) = s.state.sas.entrer(ip) {
                foule.push(place);
            }
        }
        assert!(foule.len() >= 256, "{} places prises", foule.len());
        nono.conn.close(0u32.into(), b"");
        assert_eq!(Membre::entrer(s.addr, "nono").await.id, nono.id);
    }

    /// Un jeu annonce toujours `ki-salle` comme nom de serveur. Il doit
    /// recevoir le certificat que ki-chat a épinglé : son code en porte
    /// l'empreinte, et il n'en accepte pas d'autre.
    #[tokio::test(flavor = "multi_thread")]
    async fn un_jeu_recoit_le_certificat_de_ki_chat() {
        let s = serveur("certificat");
        let (attendu, _) = load_or_create_cert(&s.state.data_dir).unwrap();
        for (alpn, nom) in [(&b"ki-chat"[..], "ki-chat"), (ki_protocol::ALPN_SALLE, "ki-salle")] {
            let endpoint = client(Some(alpn), Duration::from_secs(6));
            let conn = patienter("la poignée de main", endpoint.connect(s.addr, nom).unwrap()).await.unwrap();
            let recu = conn.peer_identity().unwrap().downcast::<Vec<rustls::pki_types::CertificateDer>>().unwrap();
            assert_eq!(recu[0], attendu, "{nom}");
        }
    }

    /// Le thème de tout le monde : réservé aux administrateurs, parmi ceux
    /// qu'on connaît, reçu aussitôt par les connectés et à l'arrivée par les
    /// autres, puis retiré.
    #[tokio::test(flavor = "multi_thread")]
    async fn le_theme_impose_va_a_tout_le_monde() {
        let theme = |t: &str| ClientMsg::AdminSetTheme { theme: Some(t.into()) };
        let recu = |m| match m {
            ServerMsg::ServerInfo { server } => Some(server.theme_impose),
            _ => None,
        };
        let refus = |m| match m {
            ServerMsg::Error { message } => Some(message),
            ServerMsg::ServerInfo { .. } => panic!("le refus a changé l'identité"),
            _ => None,
        };
        let s = serveur("theme-impose");
        let mut admin = Membre::entrer(s.addr, "kevin").await;
        let mut nono = Membre::entrer(s.addr, "nono").await;

        // Gérer le serveur ne suffit pas : il faut être administrateur.
        s.state.users.lock().unwrap().get_mut(&nono.id).unwrap().perms = ki_protocol::perm::MANAGE_SERVER;
        nono.dire(&theme("noel")).await;
        assert!(nono.attendre(refus).await.contains("permission"));
        for inconnu in ["paques", "sombre", "Noel", ""] {
            admin.dire(&theme(inconnu)).await;
            assert!(admin.attendre(refus).await.contains("thème"), "{inconnu}");
        }
        assert_eq!(s.state.meta.get().theme_impose, None);

        for cle in ki_protocol::THEMES_IMPOSABLES {
            admin.dire(&theme(cle)).await;
            assert_eq!(admin.attendre(recu).await.as_deref(), Some(cle));
            assert_eq!(nono.attendre(recu).await.as_deref(), Some(cle));
        }
        let tard = Membre::entrer(s.addr, "lulu").await;
        let ServerMsg::Welcome { server, .. } = &tard.welcome else { panic!("{:?}", tard.welcome) };
        assert_eq!(server.theme_impose.as_deref(), Some("nouvel-an"));

        admin.dire(&ClientMsg::AdminSetTheme { theme: None }).await;
        assert_eq!(nono.attendre(recu).await, None);
        assert_eq!(s.state.meta.get().theme_impose, None);
        let journal: Vec<_> =
            s.state.audit.recent(50).into_iter().filter(|r| r.action == "server.theme").map(|r| r.detail).collect();
        assert_eq!(journal.len(), 3, "{journal:?}");
        assert!(journal.iter().any(|d| d == "aucun"), "{journal:?}");
    }

    /// Un protocole que le serveur ne parle pas, ou pas de protocole du tout :
    /// la poignée de main échoue.
    #[tokio::test(flavor = "multi_thread")]
    async fn sans_protocole_connu_on_n_entre_pas() {
        let s = serveur("alpn");
        for alpn in [None, Some(b"h3".as_slice())] {
            let endpoint = client(alpn, Duration::from_secs(15));
            assert!(patienter("le refus", endpoint.connect(s.addr, "ki-chat").unwrap()).await.is_err(), "{alpn:?}");
        }
    }
}
