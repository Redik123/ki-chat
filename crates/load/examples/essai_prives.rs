//! Essai de bout en bout des messages privés, contre un vrai serveur :
//!
//! ```text
//! cargo run -p ki-load --example essai_prives -- <serveur> <code d'invitation>
//! ```
//!
//! Trois comptes se connectent. Le premier écrit au deuxième : eux deux
//! reçoivent le message, le troisième ne reçoit rien et ne peut rien relire.
//! Puis la pastille, la relecture, le repère de lecture et l'effacement. À
//! lancer contre un serveur d'essai : il y crée trois comptes.
//!
//! Avec `--a <identifiant> <texte>` à la suite, un seul compte se crée et
//! écrit ce texte à ce membre : de quoi voir arriver un message privé dans
//! une appli ouverte à côté.

use std::time::Duration;

use ki_client_quic::QuicClient;
use ki_protocol::{ClientMsg, ServerMsg, UserId};

struct Membre {
    id: UserId,
    client: QuicClient,
}

async fn entrer(serveur: &str, pseudo: &str, invite: &str) -> anyhow::Result<Membre> {
    let mut client = QuicClient::connect(serveur, None).await?;
    client
        .send_msg(&ClientMsg::Auth {
            username: pseudo.to_string(),
            password: "essai-des-prives".into(),
            invite: Some(invite.to_string()),
            protocole: ki_protocol::PROTOCOLE,
            appareil: ki_protocol::Appareil::Pc,
            version: env!("CARGO_PKG_VERSION").to_string(),
        })
        .await?;
    loop {
        match tokio::time::timeout(Duration::from_secs(20), client.next_msg()).await {
            Ok(Some(ServerMsg::Welcome { user_id, prives, .. })) => {
                anyhow::ensure!(prives, "ce serveur n'annonce pas les messages privés");
                return Ok(Membre { id: user_id, client });
            }
            Ok(Some(ServerMsg::Error { message })) => anyhow::bail!("{pseudo} refusé : {message}"),
            Ok(Some(_)) => {}
            Ok(None) => anyhow::bail!("{pseudo} : connexion fermée avant l'accueil"),
            Err(_) => anyhow::bail!("{pseudo} : pas d'accueil en 20 s"),
        }
    }
}

/// Les messages privés qui arrivent à ce membre pendant `duree`.
async fn prives_recus(m: &mut Membre, duree: Duration) -> Vec<ServerMsg> {
    let fin = tokio::time::Instant::now() + duree;
    let mut recus = Vec::new();
    while let Ok(Some(msg)) = tokio::time::timeout_at(fin, m.client.next_msg()).await {
        if matches!(
            msg,
            ServerMsg::PriveMessage { .. } | ServerMsg::PriveConversation { .. } | ServerMsg::PriveApercus { .. }
        ) {
            recus.push(msg);
        }
    }
    recus
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut arguments = std::env::args().skip(1);
    let (Some(serveur), Some(invite)) = (arguments.next(), arguments.next()) else {
        anyhow::bail!("usage : essai_prives <serveur> <code d'invitation>");
    };
    let suffixe = std::process::id();
    let attente = Duration::from_millis(1500);
    if arguments.next().as_deref() == Some("--a") {
        let (Some(a), Some(texte)) = (arguments.next().and_then(|a| a.parse::<UserId>().ok()), arguments.next()) else {
            anyhow::bail!("usage : essai_prives <serveur> <code d'invitation> --a <identifiant> <texte>");
        };
        let mut auteur = entrer(&serveur, &format!("prive{suffixe}"), &invite).await?;
        auteur.client.send_msg(&ClientMsg::PriveEnvoyer { a, texte }).await?;
        let recus = prives_recus(&mut auteur, attente).await;
        anyhow::ensure!(recus.len() == 1, "le serveur n'a pas retenu le message : {recus:?}");
        println!("ok  message privé parti pour {a}");
        return Ok(());
    }
    let mut a = entrer(&serveur, &format!("priveA{suffixe}"), &invite).await?;
    let mut b = entrer(&serveur, &format!("priveB{suffixe}"), &invite).await?;
    let mut c = entrer(&serveur, &format!("priveC{suffixe}"), &invite).await?;
    let secret = "identifiant : essai / mot de passe : essai";

    // 1. A écrit à B : A et B le reçoivent, C ne reçoit rien.
    a.client.send_msg(&ClientMsg::PriveEnvoyer { a: b.id, texte: secret.into() }).await?;
    let (chez_a, chez_b, chez_c) =
        tokio::join!(prives_recus(&mut a, attente), prives_recus(&mut b, attente), prives_recus(&mut c, attente));
    let ts = match chez_b.as_slice() {
        [ServerMsg::PriveMessage { avec, message }] if *avec == a.id && message.de == a.id && message.texte == secret => message.ts,
        autre => anyhow::bail!("B devait recevoir le message de A, et lui seul : {autre:?}"),
    };
    anyhow::ensure!(
        matches!(chez_a.as_slice(), [ServerMsg::PriveMessage { avec, message }] if *avec == b.id && message.ts == ts),
        "A devait recevoir son propre message, retenu par le serveur : {chez_a:?}"
    );
    anyhow::ensure!(chez_c.is_empty(), "C ne devait rien recevoir : {chez_c:?}");
    println!("ok  le message n'arrive qu'à ses deux membres");

    // 2. C ne peut relire ni avec A ni avec B : sa conversation est vide.
    c.client.send_msg(&ClientMsg::PriveHistorique { avec: a.id }).await?;
    c.client.send_msg(&ClientMsg::PriveHistorique { avec: b.id }).await?;
    let chez_c = prives_recus(&mut c, attente).await;
    anyhow::ensure!(
        chez_c.len() == 2 && chez_c.iter().all(|m| matches!(m, ServerMsg::PriveConversation { messages, .. } if messages.is_empty())),
        "C ne devait relire que du vide : {chez_c:?}"
    );
    println!("ok  un tiers ne relit rien");

    // 3. B se reconnecte : sa pastille l'attend, et il relit le message.
    let b_id = b.id;
    drop(b);
    let mut b = {
        let mut client = QuicClient::connect(&serveur, None).await?;
        client
            .send_msg(&ClientMsg::Auth {
                username: format!("priveB{suffixe}"),
                password: "essai-des-prives".into(),
                invite: None,
                protocole: ki_protocol::PROTOCOLE,
                appareil: ki_protocol::Appareil::Pc,
                version: env!("CARGO_PKG_VERSION").to_string(),
            })
            .await?;
        Membre { id: b_id, client }
    };
    let a_la_connexion = prives_recus(&mut b, attente).await;
    anyhow::ensure!(
        matches!(a_la_connexion.as_slice(), [ServerMsg::PriveApercus { conversations }]
            if conversations.len() == 1 && conversations[0].avec == a.id && conversations[0].non_lus == 1),
        "B devait retrouver un message non lu de A : {a_la_connexion:?}"
    );
    b.client.send_msg(&ClientMsg::PriveHistorique { avec: a.id }).await?;
    let relu = prives_recus(&mut b, attente).await;
    anyhow::ensure!(
        matches!(relu.as_slice(), [ServerMsg::PriveConversation { messages, .. }] if messages.len() == 1 && messages[0].texte == secret),
        "B devait relire le message : {relu:?}"
    );
    println!("ok  un membre absent retrouve son message et sa pastille");

    // 4. B lit : sa pastille s'éteint.
    b.client.send_msg(&ClientMsg::PriveLu { avec: a.id, ts }).await?;
    let lu = prives_recus(&mut b, attente).await;
    anyhow::ensure!(
        matches!(lu.as_slice(), [ServerMsg::PriveApercus { conversations }] if conversations.len() == 1 && conversations[0].non_lus == 0),
        "la pastille de B devait s'éteindre : {lu:?}"
    );
    println!("ok  la lecture éteint la pastille");

    // 5. A efface : la conversation est vide chez les deux, et le reste.
    a.client.send_msg(&ClientMsg::PriveEffacer { avec: b.id }).await?;
    let (chez_a, chez_b) = tokio::join!(prives_recus(&mut a, attente), prives_recus(&mut b, attente));
    let vide = |recus: &[ServerMsg]| matches!(recus, [ServerMsg::PriveConversation { messages, .. }] if messages.is_empty());
    anyhow::ensure!(vide(&chez_a) && vide(&chez_b), "l'effacement devait vider la conversation chez les deux : {chez_a:?} / {chez_b:?}");
    b.client.send_msg(&ClientMsg::PriveHistorique { avec: a.id }).await?;
    let apres = prives_recus(&mut b, attente).await;
    anyhow::ensure!(vide(&apres), "la conversation devait rester vide : {apres:?}");
    println!("ok  l'effacement vide la conversation chez les deux");

    // 6. Ce qui se refuse : à soi-même, à un compte qui n'existe pas.
    a.client.send_msg(&ClientMsg::PriveEnvoyer { a: a.id, texte: "x".into() }).await?;
    a.client.send_msg(&ClientMsg::PriveEnvoyer { a: 4_000_000_000, texte: "x".into() }).await?;
    let refuses = prives_recus(&mut a, attente).await;
    anyhow::ensure!(refuses.is_empty(), "rien ne devait partir : {refuses:?}");
    println!("ok  on n'écrit ni à soi ni à un inconnu");
    println!("tout est bon");
    Ok(())
}
