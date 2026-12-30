//! ki-server : serveur ki-chat (contrôle + relais vocal sur QUIC, partage
//! de fichiers en HTTPS).
//!
//! Configuration par variables d'environnement :
//!   KI_TOKEN            jeton d'accès partagé (obligatoire en prod)
//!   KI_HTTP_PORT        port HTTP (partage de fichiers, défaut 8080)
//!   KI_UDP_PORT         port QUIC (contrôle + voix, défaut 9987)
//!   KI_ECOUTE           adresse IP sur laquelle le serveur écoute, pour toutes
//!                       ses écoutes : QUIC, HTTPS et l'écoute publique (défaut
//!                       0.0.0.0, toutes les cartes réseau IPv4) ; 127.0.0.1
//!                       pour un serveur d'essai que personne d'autre ne voit
//!   KI_DATA_DIR         dossier de persistance (défaut ./data)
//!   KI_SAUVEGARDES      0 : pas d'instantané automatique de data/ (défaut :
//!                       un par nuit dans data/sauvegardes/, et un avant
//!                       chaque changement de version)
//!   KI_SCHEMA_FORCER    1 : démarrer quand même sur des données écrites par
//!                       une version plus récente (voir `sauvegarde`)
//!   KI_HENRIK_KEY       clé HenrikDev pour les fiches VALORANT (sinon data/henrik.key ; absente : liaisons fermées)
//!   KI_ANTHROPIC_KEY    clé d'API Anthropic pour le salon Claude (sinon
//!                       data/anthropic.key ; absente : pas de salon Claude)
//!   KI_RUSTDESK_HOST    le serveur RustDesk du groupe (ex. ts.baws.fun) et
//!   KI_RUSTDESK_KEY     sa clé publique, pour l'aide à distance ; il faut les
//!                       deux, sinon pas d'aide à distance (voir `aide`)
//!   KI_CLAUDE_WEB       les sites où Claude peut chercher sur internet, séparés
//!                       par des virgules (défaut : une liste de sites de
//!                       confiance, voir `claude`) ; 0 : pas de recherche
//!   KI_FILES_MAX_BYTES  plafond global de data/files/ (défaut 2 Gio, 0 =
//!                       illimité) — au-delà, les partages les plus anciens
//!                       sont supprimés et les nouveaux envois refusés
//!   KI_FILES_TTL_DAYS   durée de vie d'un fichier partagé (défaut 30 jours,
//!                       0 = conservation sans limite d'âge)
//!   KI_FILES_MAX_FILE_MB plafond d'un fichier envoyé par morceaux (défaut
//!                       512 Mo) — les vidéos ; un bloc simple reste à 25 Mo
//!   KI_CLIPS_MAX_BYTES  plafond de data/clips/, les clips partagés (défaut
//!                       8 Gio, 0 = illimité), purgé comme les fichiers
//!   KI_CLIPS_TTL_DAYS   durée de vie d'un clip partagé (défaut 60 jours)
//!   KI_POLICE           la police (.ttf) du titre des exports de clips
//!                       (défaut : DejaVu Sans Bold de l'image Docker)
//!   KI_FFMPEG, KI_FFPROBE  les outils vidéo (défaut : dans le PATH) ; sans
//!                       eux, les vidéos partagées ne sont pas converties
//!   KI_YTDLP            le yt-dlp du bot musique (défaut : data/outils/yt-dlp,
//!                       tenu à jour chaque jour depuis la release yt-dlp,
//!                       sinon celui du PATH) ; posé, plus de mise à jour
//!   KI_PUBLIC_URL       l'adresse publique du serveur (https://hote:port), pour
//!                       les liens que suit un téléphone ; sinon celle du client.
//!                       Les portes web en font leur lien (https://hote/salon1).
//!                       L'adresse réglée dans Admin → Serveur l'emporte
//!   KI_PUBLIC_QUIC      l'adresse à saisir dans ki-chat (« hote:9988 »), telle
//!                       qu'une invitation offerte par une porte web la donne ;
//!                       sinon l'hôte de KI_PUBLIC_URL et KI_UDP_PORT
//!   KI_WEB_PROXY_IP     adresse IP du mandataire des portes web, telle
//!                       que vue par ki-chat ; vide : ignorer X-Forwarded-For
//!   KI_TLS_CERT, KI_TLS_KEY  un certificat public et sa clé (PEM, Let's
//!                       Encrypt en pratique) : le serveur ouvre alors une
//!                       seconde écoute HTTPS, pour les navigateurs, sur
//!                       KI_TLS_PORT (défaut 8443), et relit les fichiers
//!                       chaque heure. L'écoute KI_HTTP_PORT, épinglée par
//!                       les clients, ne change pas. Absentes : rien de plus

mod accounts;
mod audit;
mod cartes;
mod channels;
mod claude;
mod clips;
mod diag;
#[cfg(test)]
mod essai;
mod export;
mod files;
mod history;
mod jeux;
mod limites_http;
mod lus;
mod pokes;
mod prives;
mod medias;
mod mesure_voix;
mod meta;
mod modules;
mod aide;
mod musique;
mod porte;
mod processus;
mod quic;
mod relance;
mod reseau;
mod roles;
mod salle;
mod soirees;
mod sauvegarde;
mod state;
mod store;
mod stream;
mod tactique;
mod tableau;
mod throttle;
mod valorant;
mod voeux;
mod ytdlp;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post};
use axum::Router;
use tracing_subscriber::EnvFilter;

use crate::state::AppState;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    // `ki-server sauvegarder | sauvegardes | verifier | restaurer` : un
    // outil, pas un serveur. Avant tout le reste — ni code maître tiré au
    // hasard, ni port ouvert.
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let donnees = std::env::var("KI_DATA_DIR").unwrap_or_else(|_| "data".into());
    if let Some(code) = sauvegarde::commande(&arguments, std::path::Path::new(&donnees)) {
        std::process::exit(code);
    }

    // Le code maître crée des comptes : jamais une valeur connue. Absent, il
    // est tiré au hasard à chaque démarrage et écrit au journal — de quoi
    // créer le premier compte d'un serveur de test, sans laisser à personne
    // un « changeme » que le dépôt publie. Vide ou resté à la valeur d'un
    // gabarit, il est ignoré (voir `accounts::code_maitre_utilisable`) : le
    // serveur démarre, les invitations des admins marchent, et le journal
    // dit quoi faire.
    let token = match std::env::var("KI_TOKEN") {
        Ok(token) => {
            if !accounts::code_maitre_utilisable(&token) {
                tracing::error!(
                    "KI_TOKEN est vide ou garde la valeur d'un gabarit : le code maître ne crée \
                     aucun compte. Donne-lui une valeur secrète ; en attendant, les invitations \
                     des admins restent le seul moyen d'entrer."
                );
            }
            token
        }
        Err(_) => {
            use rand::RngExt;
            let hasard: u64 = rand::rng().random();
            let token = format!("ki-{hasard:016x}");
            tracing::warn!(
                "KI_TOKEN non défini — code maître de cette session (change à chaque démarrage) : {token}"
            );
            token
        }
    };
    let http_port: u16 = env_port("KI_HTTP_PORT", 8080);
    let udp_port: u16 = env_port("KI_UDP_PORT", 9987);
    let ecoute = adresse_d_ecoute(std::env::var("KI_ECOUTE").ok().as_deref())?;
    let data_dir = std::env::var("KI_DATA_DIR").unwrap_or_else(|_| "data".into());
    let files_quota = files::Quota {
        max_bytes: env_u64("KI_FILES_MAX_BYTES", files::DEFAULT_MAX_BYTES),
        ttl_days: env_u64("KI_FILES_TTL_DAYS", files::DEFAULT_TTL_DAYS),
    };

    let fichier_max_mb = env_u64("KI_FILES_MAX_FILE_MB", medias::DEFAULT_FICHIER_MAX_MB);
    let clips_quota = files::Quota {
        max_bytes: env_u64("KI_CLIPS_MAX_BYTES", clips::DEFAULT_MAX_BYTES),
        ttl_days: env_u64("KI_CLIPS_TTL_DAYS", clips::DEFAULT_TTL_DAYS),
    };
    // Le dossier temporaire des outils externes, avant tout lancement : ce
    // qu'une exécution précédente y a laissé part d'abord.
    processus::init();
    // Avant de charger quoi que ce soit : des données d'un schéma plus récent
    // ne se relisent pas, et un changement de version garde l'état d'avant —
    // les magasins réécrivent leurs fichiers dès le chargement.
    let sauvegardes = sauvegarde::actives();
    let forcer = std::env::var("KI_SCHEMA_FORCER").is_ok_and(|v| v == "1");
    sauvegarde::au_demarrage(std::path::Path::new(&data_dir), env!("CARGO_PKG_VERSION"), sauvegardes, forcer)
        .map_err(anyhow::Error::msg)?;
    if sauvegardes {
        sauvegarde::veiller(std::path::PathBuf::from(&data_dir));
    } else {
        tracing::warn!("KI_SAUVEGARDES=0 : aucun instantané automatique de {data_dir}");
    }
    let state = Arc::new(AppState::new(token, &data_dir, files_quota, clips_quota, fichier_max_mb)?);

    // Purge du partage de fichiers, et des clips à part. Sans elle,
    // data/files/ ne fait que grandir : sur le petit VPS qui héberge le
    // serveur, le disque finit par se remplir, et ce n'est pas seulement le
    // partage qui tombe — plus d'historique écrit, plus de sauvegarde des
    // comptes.
    purger_en_boucle(&state, std::path::PathBuf::from(&data_dir).join("files"), files_quota, "partage");
    purger_en_boucle(&state, std::path::PathBuf::from(&data_dir).join("clips"), clips_quota, "clips");

    // Transport QUIC : contrôle + voix sur une seule connexion chiffrée.
    // Sans lui il ne reste qu'un serveur de fichiers : ni chat, ni voix, ni
    // authentification. On s'arrête donc au lieu de survivre à moitié — sous
    // systemd comme sous Docker, c'est ce qui déclenche le redémarrage (et ce
    // qui évite un conteneur « healthy » où plus personne ne peut se
    // connecter).
    // Une seule identité pour les deux transports, chargée une seule fois.
    let (cert, key) = quic::load_or_create_cert(&data_dir)?;
    let quic_state = state.clone();
    let (quic_cert, quic_key) = (cert.clone(), key.clone_key());
    let arret_state = state.clone();
    tokio::spawn(async move {
        match quic::run(quic_state, SocketAddr::new(ecoute, udp_port), quic_cert, quic_key).await {
            Ok(()) => tracing::error!("transport QUIC terminé sans erreur — arrêt"),
            Err(e) => tracing::error!("transport QUIC arrêté : {e:#}"),
        }
        quitter(&arret_state, 1).await;
    });

    // `docker stop` (SIGTERM) et Ctrl-C : le processus meurt sur-le-champ
    // si personne n'écoute, et les clients ne se déconnectent pas — c'est le
    // serveur qui disparaît. Ce qui attendait la passe de fond (jusqu'à cinq
    // secondes de repères de lecture) serait perdu : on l'écrit d'abord.
    {
        let state = state.clone();
        tokio::spawn(async move {
            attendre_signal_d_arret().await;
            tracing::info!("arrêt demandé");
            // Ceux qui sont là apprennent pourquoi la connexion tombe, avant
            // qu'elle tombe : le temps que la ligne parte.
            state.broadcast_all(&ki_protocol::ServerMsg::Info { message: relance::AVIS_ARRET.into() });
            jeux::tout_fermer(&state);
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            quitter(&state, 0).await;
        });
    }

    // HTTPS : uniquement le partage de fichiers. Chiffré avec le **même**
    // certificat que le QUIC, donc reconnu par la même empreinte : le client
    // n'a qu'une identité de serveur à vérifier, et le contenu des fichiers
    // comme le jeton de session cessent de voyager en clair.
    //
    // Un navigateur, lui, avertira une fois que le certificat est auto-signé —
    // c'est le prix d'un serveur privé sans nom de domaine.
    // Le jeton d'accès aux diagnostics existe dès le démarrage : l'admin
    // sait où le lire avant le premier besoin.
    diag::init(&state);
    // Le bot musique : sa tâche vit tant que le serveur tourne, et ne fait
    // rien tant qu'on ne lui demande rien.
    tokio::spawn(musique::boucle(state.clone()));
    // yt-dlp se tient à jour tout seul : peu après le démarrage, puis chaque
    // jour — c'est lui qui casse quand YouTube ou SoundCloud changent.
    tokio::spawn(ytdlp::boucle(state.clone()));
    // Les vidéos partagées : conversion en MP4 lisible partout, une à la
    // fois ; celles qu'un arrêt a laissées en plan repartent d'abord. Et les
    // téléversements par morceaux abandonnés sont balayés à leur rythme.
    medias::reprendre(&state);
    clips::reprendre(&state);
    tokio::spawn(medias::boucle(state.clone()));
    // Les portes web : chaque minute, celles qui ont expiré ou que plus
    // personne n'occupe ferment, et les demandes sans réponse sont
    // congédiées.
    tokio::spawn(porte::boucle(state.clone()));
    tokio::spawn(stream::boucle(state.clone()));
    // L'image du serveur : une nouvelle publiée, et Watchtower redémarre le
    // serveur dans les cinq minutes — les connectés sont prévenus avant.
    tokio::spawn(relance::boucle(state.clone()));
    // Les tables de cartes des salons vocaux : le tour qui expire, l'absent
    // qui ne revient pas.
    tokio::spawn(cartes::boucle(state.clone()));
    tokio::spawn(jeux::boucle(state.clone()));
    // Les soirées prévues : les rappels, qui est venu, et leur résumé.
    tokio::spawn(soirees::boucle(state.clone()));
    // Bonne année, à minuit le 1er janvier.
    tokio::spawn(voeux::boucle(state.clone()));
    // Le débit réseau du tableau de bord : un petit fichier du noyau relu
    // toutes les cinq secondes, rien sur le chemin des paquets.
    tokio::spawn(reseau::boucle(state.clone()));
    // Les repères de lecture : écrits à retardement, une fois toutes les
    // cinq secondes au plus, quand il y a du neuf. Une écriture disque, donc
    // sur le pool bloquant — jamais sur la boucle qui relaie la voix.
    {
        let state = state.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                if state.lus.a_ecrire(std::time::Instant::now()) {
                    let s = state.clone();
                    if let Err(e) = tokio::task::spawn_blocking(move || s.lus.ecrire_si_sale()).await {
                        tracing::error!("écriture des repères de lecture : {e}");
                    }
                }
            }
        });
    }
    // Les messages privés ne vivent que quarante-huit heures : chaque
    // minute, ce qui a fait son temps quitte la mémoire et le disque.
    {
        let state = state.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                let state = state.clone();
                let _ = tokio::task::spawn_blocking(move || state.prives.purger(state::now_millis())).await;
            }
        });
    }
    {
        let data_dir = data_dir.clone();
        let state = state.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(1800)).await;
                let d = data_dir.clone();
                match tokio::task::spawn_blocking(move || medias::purger_partiels(&d)).await {
                    Ok(n) if n > 0 => tracing::info!("médias : {n} téléversement(s) abandonné(s) jeté(s)"),
                    Ok(_) => {}
                    Err(e) => tracing::error!("purge des téléversements : {e}"),
                }
                // Ce que les outils externes auraient laissé derrière eux —
                // un yt-dlp tué avant d'avoir nettoyé son dossier extrait.
                // Six heures : un direct peut durer, et son dossier sert
                // tant qu'il joue.
                let jetes = tokio::task::spawn_blocking(|| {
                    processus::purger(std::time::Duration::from_secs(6 * 3600))
                })
                .await
                .unwrap_or(0);
                if jetes > 0 {
                    tracing::info!("outils : {jetes} reste(s) temporaire(s) jeté(s)");
                }
                // Les diagnostics aussi ont une fin : trop vieux, ou trop
                // nombreux pour le disque (voir `diag::purger`).
                let d = std::path::PathBuf::from(&data_dir).join("diag");
                match tokio::task::spawn_blocking(move || diag::purger(&d)).await {
                    Ok(n) if n > 0 => {
                        tracing::info!("diagnostics : {n} archive(s) jetée(s)");
                        state.audit.record("diag.purge", "serveur", "", &format!("{n} archive(s), trop vieilles ou trop nombreuses"));
                    }
                    Ok(_) => {}
                    Err(e) => tracing::error!("purge des diagnostics : {e}"),
                }
                // Les journaux des salons supprimés, passé six mois, et les
                // lignes de l'index des envois dont le fichier est parti.
                let d = data_dir.clone();
                let menage = tokio::task::spawn_blocking(move || {
                    let dossier = std::path::Path::new(&d);
                    let archives = channels::purger_archives(
                        dossier,
                        state::now_millis(),
                        channels::GARDE_DES_ARCHIVES,
                    );
                    (archives, files::compacter_envois(dossier))
                })
                .await;
                match menage {
                    Ok((archives, envois)) => {
                        if archives > 0 {
                            tracing::info!("salons supprimés : {archives} vieux journal(aux) effacé(s)");
                            state.audit.record(
                                "channel.purge",
                                "serveur",
                                "",
                                &format!("{archives} journal(aux) de salons supprimés depuis plus de six mois"),
                            );
                        }
                        if envois > 0 {
                            tracing::info!("index des envois : {envois} ligne(s) de fichiers partis retirée(s)");
                        }
                    }
                    Err(e) => tracing::error!("ménage des archives : {e}"),
                }
            }
        });
    }

    // Ce que le fil HenrikDev rapporte (liaison faite, fiche refaite) est
    // relayé d'ici : réponse à l'intéressé, roster à tout le monde. Et
    // chaque minute, les membres liés en ligne dont la fiche a plus d'une
    // demi-heure repassent en file.
    {
        let state = state.clone();
        tokio::spawn(async move {
            let mut tours: u32 = 0;
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                for r in state.valorant.resultats() {
                    match r {
                        valorant::Resultat::Liaison {
                            user_id,
                            ok,
                            message,
                            riot_id,
                        } => {
                            state.send_to(
                                user_id,
                                &ki_protocol::ServerMsg::LiaisonRiot {
                                    ok,
                                    message,
                                    riot_id,
                                },
                            );
                            state.send_to(
                                user_id,
                                &ki_protocol::ServerMsg::MesComptes { comptes: state.valorant.mes_comptes(user_id) },
                            );
                            state.broadcast_member(user_id);
                            if ok {
                                // Une fiche de plus sur la page du groupe.
                                state.valorant_a_change();
                            }
                        }
                        // Relue sans rien de neuf : personne n'a à le savoir.
                        valorant::Resultat::Fiche { neuf: false, .. } => {}
                        valorant::Resultat::Fiche { user_id, neuf: true } => {
                            // Un renommage chez Riot passe aussi par ici : son
                            // client garde le bon Riot ID de ses comptes.
                            state.send_to(
                                user_id,
                                &ki_protocol::ServerMsg::MesComptes { comptes: state.valorant.mes_comptes(user_id) },
                            );
                            state.broadcast_member(user_id);
                            state.valorant_a_change();
                        }
                    }
                }
                // Ce qui a changé dans les fiches se dit à ceux qui montrent
                // la page VALORANT, regroupé : ils la redemandent.
                let prevenues = state.dire_valorant();
                if prevenues > 0 {
                    tracing::debug!("VALORANT : fiches changées, {prevenues} connexion(s) prévenue(s)");
                }
                // Le fil de jeu : relances après une fin de partie, les
                // annonces prêtes, et le dimanche soir le récap de la semaine
                // — postés dans le salon choisi par l'admin.
                let annonces = state.valorant.tick();
                if let Some(channel) = state.meta.get().fil_valorant {
                    let recap = state.valorant.recap_hebdo();
                    if !annonces.is_empty() || recap.is_some() {
                        let pseudos: std::collections::HashMap<_, _> = state
                            .accounts
                            .list(&state.roles)
                            .into_iter()
                            .map(|a| (a.user_id, a.username))
                            .collect();
                        let pseudo = |id: ki_protocol::UserId| {
                            pseudos
                                .get(&id)
                                .cloned()
                                .unwrap_or_else(|| format!("membre {id}"))
                        };
                        for annonce in &annonces {
                            let texte = valorant::composer(annonce, pseudo);
                            state.poster_systeme(channel, valorant::PSEUDO_DU_FIL, &texte);
                        }
                        if let Some(r) = &recap {
                            let texte = valorant::composer_recap(r, pseudo);
                            state.poster_systeme(channel, valorant::PSEUDO_DU_FIL, &texte);
                        }
                    }
                }
                tours = tours.wrapping_add(1);
                if tours.is_multiple_of(120) {
                    let en_ligne: Vec<ki_protocol::UserId> =
                        state.users.lock().unwrap().keys().copied().collect();
                    for id in state
                        .valorant
                        .a_rafraichir(&en_ligne, std::time::Duration::from_secs(30 * 60))
                    {
                        state.valorant.rafraichir(id);
                    }
                    // Le calendrier esport, une fois par heure tant que
                    // quelqu'un est là pour le lire.
                    if !en_ligne.is_empty() {
                        state.valorant.rafraichir_esports();
                    }
                }
            }
        });
    }

    let app = Router::new()
        .route("/", get(|| async { "ki-chat server" }))
        .route(
            "/upload",
            post(files::upload).layer(DefaultBodyLimit::max(files::MAX_FILE_SIZE)),
        )
        // Par morceaux : chacun sous la limite du routeur, le serveur assemble.
        .route(
            "/upload/partiel",
            post(medias::upload_partiel).layer(DefaultBodyLimit::max(medias::MORCEAU_MAX + 1024)),
        )
        .route("/upload/fin", post(medias::upload_fin))
        // Un clip : les mêmes morceaux, un autre stock, et le message posté
        // au nom du membre dans le salon choisi. Ces routes-ci ne portent
        // qu'un petit JSON : 64 Kio au lieu des 2 Mio d'axum par défaut.
        .route(
            "/clips/fin",
            post(clips::fin).layer(DefaultBodyLimit::max(CORPS_JSON_MAX)),
        )
        // L'atelier : exporter d'après une recette, obtenir un lien pour le
        // téléphone, reposter, supprimer — par celui qui a déposé le clip.
        .route("/clips/{id}", axum::routing::delete(clips::supprimer))
        .route(
            "/clips/{id}/exporter",
            post(clips::exporter).layer(DefaultBodyLimit::max(CORPS_JSON_MAX)),
        )
        .route(
            "/clips/{id}/telephone",
            post(clips::telephone).layer(DefaultBodyLimit::max(CORPS_JSON_MAX)),
        )
        .route(
            "/clips/{id}/partager",
            post(clips::partager).layer(DefaultBodyLimit::max(CORPS_JSON_MAX)),
        )
        // Le lien du téléphone : un jeton, une heure, un fichier.
        .route("/tel/{jeton}", get(clips::tel))
        // Diagnostics partagés : dépôt par les clients volontaires (jeton
        // voix), classement par version, lecture et purge par l'admin
        // (session ADMINISTRATOR ou jeton data/diag.token).
        .route(
            "/diag",
            post(diag::upload)
                .layer(DefaultBodyLimit::max(diag::MAX_BATCH))
                .get(diag::lister),
        )
        // L'état des lieux compté par le serveur : une ligne par version,
        // joueurs, sessions, réouvertures, famines, erreurs, crashs, taille.
        .route("/diag-resume", get(diag::resume))
        .route("/admin/tableau", get(tableau::tableau))
        .route("/admin/reseau", get(tableau::reseau))
        // Les vignettes du bot musique : les clients ne parlent qu'à ki-chat.
        .route("/musique/vignette/{id}", get(musique::vignette))
        .route("/diag/{version}", axum::routing::delete(diag::supprimer))
        .route("/diag/{version}/{fichier}", get(diag::lire))
        .route("/files/{file_id}/{name}", get(files::download))
        // Les portes web : la page d'un salon temporaire, sous `/s/{slug}`
        // et sous sa forme courte `/{slug}` — après toutes les routes
        // statiques, qui gardent la priorité.
        .merge(porte::routes(mandataire_web()))
        .with_state(state);

    let addr = SocketAddr::new(ecoute, http_port);
    tracing::info!(
        "ki-chat en écoute : QUIC {udp_port}/udp (contrôle + voix), fichiers HTTPS {addr}"
    );
    let tls = axum_server::tls_rustls::RustlsConfig::from_der(
        vec![cert.to_vec()],
        key.secret_der().to_vec(),
    )
    .await?;
    // La seconde écoute, publique : le même routeur derrière un certificat
    // qu'un navigateur reconnaît, pour les portes web. Elle ne remplace pas
    // celle-ci — les clients ki-chat en épinglent le certificat.
    //
    // Les deux partagent un même plafond de connexions, posé sous TLS, et
    // hyper reçoit son horloge (voir `limites_http`).
    let limiteur = limites_http::Limiteur::default();
    ecouter_publique(app.clone(), SocketAddr::new(ecoute, env_port("KI_TLS_PORT", 8443)), limiteur.clone());
    let mut serveur = axum_server::bind_rustls(addr, tls).map(|rustls| rustls.acceptor(limiteur));
    limites_http::borner(serveur.http_builder());
    serveur
        .serve(app.into_make_service_with_connect_info::<SocketAddr>())
        .await?;
    Ok(())
}

/// Ce que peut peser le corps d'une route qui ne porte qu'un petit JSON.
const CORPS_JSON_MAX: usize = 64 * 1024;

fn mandataire_web() -> Option<IpAddr> {
    let valeur = std::env::var("KI_WEB_PROXY_IP").unwrap_or_default();
    if valeur.trim().is_empty() {
        return None;
    }
    match valeur.trim().parse() {
        Ok(ip) => Some(ip),
        Err(_) => {
            tracing::warn!("KI_WEB_PROXY_IP doit être une adresse IP ; X-Forwarded-For ignoré");
            None
        }
    }
}

/// Relecture du certificat public : toutes les heures. Let's Encrypt
/// renouvelle à trente jours de l'échéance, une heure de retard ne se voit
/// pas.
const TLS_RELECTURE: std::time::Duration = std::time::Duration::from_secs(60 * 60);
/// Certificat public annoncé mais illisible (pas encore délivré, le plus
/// souvent) : on réessaie à ce rythme, pour qu'un certificat qui arrive après
/// le démarrage — un sidecar certbot met une minute à l'obtenir — soit
/// servi sans redémarrer le conteneur.
const TLS_REESSAI: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// La seconde écoute HTTPS, publique, pour les navigateurs.
///
/// Les clients ki-chat épinglent l'empreinte du certificat auto-signé : la
/// remplacer sur l'écoute principale casserait les téléchargements de tout
/// le monde jusqu'à mise à jour. On n'y touche donc pas, et l'on sert le
/// **même** routeur une seconde fois, sur `KI_TLS_PORT`, derrière le
/// certificat de `KI_TLS_CERT` / `KI_TLS_KEY` (PEM, Let's Encrypt en
/// pratique) — c'est ce qui fait de `https://ts.baws.fun/salon1` un lien
/// qu'un inconnu peut ouvrir sans avertissement. Les fichiers sont relus
/// chaque heure ([`TLS_RELECTURE`]) : un renouvellement passe sans
/// redémarrage, et un fichier momentanément illisible laisse l'ancien
/// certificat en service.
///
/// Rien n'est fatal ici : sans les variables, rien ne change ; fichiers
/// illisibles ou port pris, le journal le dit et le serveur continue sur
/// son écoute principale — les portes y restent joignables, avec
/// l'avertissement du navigateur.
fn ecouter_publique(app: Router, addr: SocketAddr, limiteur: limites_http::Limiteur) {
    let variable = |nom: &str| std::env::var(nom).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let (cert, key) = match (variable("KI_TLS_CERT"), variable("KI_TLS_KEY")) {
        (Some(cert), Some(key)) => (cert, key),
        (None, None) => return,
        _ => {
            tracing::warn!(
                "KI_TLS_CERT et KI_TLS_KEY vont ensemble : l'un manque, pas d'écoute HTTPS publique"
            );
            return;
        }
    };
    tokio::spawn(async move {
        use axum_server::tls_rustls::RustlsConfig;
        let mut essais: u32 = 0;
        let tls = loop {
            match RustlsConfig::from_pem_file(&cert, &key).await {
                Ok(tls) => break tls,
                Err(e) => {
                    // Une fois en clair au démarrage ; ensuite en debug, un
                    // certificat qui n'arrive jamais ne doit pas noyer le
                    // journal.
                    let message = format!(
                        "certificat public illisible ({cert}, {key}) : {e} — pas d'écoute HTTPS publique pour l'instant, nouvel essai dans {} min",
                        TLS_REESSAI.as_secs() / 60
                    );
                    if essais == 0 {
                        tracing::warn!("{message}");
                    } else {
                        tracing::debug!("{message}");
                    }
                    essais = essais.saturating_add(1);
                    tokio::time::sleep(TLS_REESSAI).await;
                }
            }
        };
        tracing::info!(
            "écoute HTTPS publique {addr} avec le certificat {cert} (relu toutes les {} min)",
            TLS_RELECTURE.as_secs() / 60
        );
        {
            let tls = tls.clone();
            let (cert, key) = (cert.clone(), key.clone());
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(TLS_RELECTURE).await;
                    match tls.reload_from_pem_file(&cert, &key).await {
                        Ok(()) => tracing::debug!("certificat public relu ({cert})"),
                        Err(e) => tracing::warn!(
                            "certificat public non relu ({cert}) : {e} — l'ancien reste en service"
                        ),
                    }
                }
            });
        }
        let mut serveur =
            axum_server::bind_rustls(addr, tls).map(|rustls| rustls.acceptor(limiteur));
        limites_http::borner(serveur.http_builder());
        if let Err(e) = serveur
            .serve(app.into_make_service_with_connect_info::<SocketAddr>())
            .await
        {
            tracing::error!(
                "écoute HTTPS publique {addr} arrêtée : {e} — les portes web restent joignables sur l'écoute principale, avec l'avertissement du navigateur"
            );
        }
    });
}

/// SIGTERM (Docker, systemd) ou Ctrl-C, le premier arrivé.
async fn attendre_signal_d_arret() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = term.recv() => {}
                    _ = tokio::signal::ctrl_c() => {}
                }
            }
            Err(e) => {
                tracing::warn!("SIGTERM non écouté ({e}) : seul Ctrl-C arrête proprement");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Quitte le processus après avoir mis sur le disque ce qui n'y était pas
/// encore : les repères de lecture, et la file de l'historique. Des
/// écritures, donc sur le pool bloquant — et bornées, un disque qui ne
/// répond plus ne doit pas empêcher l'arrêt.
async fn quitter(state: &Arc<AppState>, code: i32) -> ! {
    let s = state.clone();
    let ecrit = tokio::task::spawn_blocking(move || {
        s.history.attendre_ecritures(std::time::Duration::from_secs(3));
        s.audit.attendre_ecritures(std::time::Duration::from_secs(1));
        s.lus.ecrire_si_sale();
        s.soirees.ecrire(state::now_millis(), true);
    });
    if tokio::time::timeout(std::time::Duration::from_secs(5), ecrit).await.is_err() {
        tracing::error!("arrêt : les écritures en attente n'ont pas fini à temps");
    }
    std::process::exit(code);
}

/// La purge d'un stock, toutes les heures, tant que le serveur tourne. Ce
/// qu'elle supprime se trace au journal d'audit : un fichier partagé qui
/// disparaît, c'est la purge, pas quelqu'un.
fn purger_en_boucle(state: &Arc<AppState>, root: std::path::PathBuf, quota: files::Quota, quoi: &'static str) {
    if !quota.enabled() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        loop {
            // Parcours de dossier et suppressions : sur le pool bloquant,
            // jamais sur la boucle qui relaie la voix.
            let dir = root.clone();
            match tokio::task::spawn_blocking(move || files::sweep(&dir, quota)).await {
                Ok((n, liberes)) if n > 0 => state.audit.record(
                    "files.purge",
                    "serveur",
                    quoi,
                    &format!("{n} fichier(s), {} Ko libérés (âge ou plafond)", liberes / 1024),
                ),
                Ok(_) => {}
                Err(e) => tracing::error!("purge ({quoi}) interrompue : {e}"),
            }
            tokio::time::sleep(files::SWEEP_INTERVAL).await;
        }
    });
}

/// L'adresse de toutes les écoutes (`KI_ECOUTE`). Illisible, le serveur
/// s'arrête : qui la pose veut se restreindre, et retomber sur « toutes les
/// cartes réseau » ferait en silence le contraire de ce qu'il a demandé.
fn adresse_d_ecoute(valeur: Option<&str>) -> anyhow::Result<IpAddr> {
    match valeur.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(IpAddr::from([0, 0, 0, 0])),
        Some(v) => v.parse().map_err(|_| anyhow::anyhow!("KI_ECOUTE doit être une adresse IP, sans port : « {v} » n'en est pas une")),
    }
}

fn env_port(var: &str, default: u16) -> u16 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn env_u64(var: &str, default: u64) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l_adresse_d_ecoute() {
        let toutes = IpAddr::from([0, 0, 0, 0]);
        assert_eq!(adresse_d_ecoute(None).unwrap(), toutes);
        assert_eq!(adresse_d_ecoute(Some("  ")).unwrap(), toutes, "vide, comme absente");
        assert_eq!(adresse_d_ecoute(Some(" 127.0.0.1 ")).unwrap(), IpAddr::from([127, 0, 0, 1]));
        assert!(adresse_d_ecoute(Some("::1")).unwrap().is_ipv6());
        assert!(adresse_d_ecoute(Some("127.0.0.1:9987")).is_err());
        assert!(adresse_d_ecoute(Some("localhost")).is_err());
    }
}
