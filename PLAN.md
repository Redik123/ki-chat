# Plan — ce qui reste à faire dans ki-chat

Le seul plan du dépôt. Il remplace, le 8 décembre 2026, les huit plans et
audits d'avant (liste et moyen de les relire à la fin). État rapproché de
`main` (`09b3486`, v0.2.3), des releases et de la forge le 8 décembre 2026.
Il ne reste ici que les travaux ouverts, les essais à faire et les décisions
à prendre.

La règle pour la suite : **un point livré sort de ce fichier**, dans le
commit qui le livre. Ce qui est fait se lit dans le README, dans `git log`
et dans les commentaires du code.

## Dans quel ordre

1. **Les durcissements de sécurité** avant toute fonction neuve (voir
   « Sécurité »).
2. **Les restes des chantiers livrés**, par domaine, au fil de l'eau.
3. **Plus tard** : voir la feuille de route en fin de plan.

---

## Dépannage à distance — en pause

- **macOS** : ajouter la prise en charge du `.dmg` (monter, copier
  `RustDesk.app`, démonter) et guider les autorisations d'enregistrement
  de l'écran et d'accessibilité. La compilation du client macOS ne couvre
  pas cette intégration ; la release v0.2.3 ne contient pas de binaire macOS.
- **Aux prochains essais Windows** : vérifier l'arrêt du service lancé
  avec élévation à la fin de la session, le cas d'un RustDesk déjà installé
  et la prise en main entre deux box différentes.

---

## Sécurité

Le dépôt GitHub est public : les durcissements encore ouverts sont suivis
**hors du dépôt**, dans les notes locales de drion
(`notes/tour-de-securite.md`, état revu le 8 décembre). Ils passent avant
les fonctions neuves. Quand l'un est corrigé, il sort de la liste locale ;
le commit qui le corrige dit ce qu'il corrige.

## Jeux

- **La clé des jeux** : la créer (`deploy/JEUX.md`) et coller sa partie
  publique dans `CLE_JEUX_HEX` (`crates/modules/src/jeux.rs`). D'ici là, la
  page dit qu'il n'y a pas encore de jeux et ne demande rien à Internet.
- **macOS** : la page ne s'y ouvre pas. Le format de la liste prévoit une
  plateforme par jeu, une seule pour l'instant (`windows`).

## Porte web

- **Les portes au tableau de bord** : le serveur envoie déjà
  `TableauAdmin.portes` (`tableau.rs`), `peindre_tableau`
  (`admin_ui.rs`) n'a pas de section Portes.
- **Répondre à une demande depuis la zone de notification** : le menu de
  l'icône (`zone.rs`) ne le propose pas ; aujourd'hui une demande ne fait
  qu'un son, l'attention de la fenêtre et une ligne d'overlay.
- **Réactions et réponses pour l'invité** : la page les affiche
  (`porte.js`) mais ne peut pas en envoyer (`MsgInvite` : `Hello`,
  `Chat`, `Ping`, `Vocal`).
- À essayer avant de décider : le vocal sur Safari (sans WebCodecs, la
  page se dit indisponible ; repli WASM ou non), WebTransport à la place
  de la WebSocket si la latence gêne en jeu.

## Voix

- **Écouter ce qui part** : enregistrer la sortie de la chaîne (l'essai
  « Enregistrer 5 s » de la page Casque le fait déjà pour son propre
  micro) et comparer, à débit égal, avec la chaîne coupée. Si RNNoise,
  la porte ou l'AGC abîment la voix, monter le débit n'y changera rien.
- **Le temps passé sous 64 kbit/s** : le tableau de bord montre le débit,
  le mode Opus et la bande pendant que le membre parle. Mesurer la durée
  passée sous le seuil sur une vraie session.
- **La réception** : gigue et masquage des pertes (`jitter.rs`) font
  aussi « moins bien », quel que soit le débit.
- **Les salons HD en vrai** : le coût côté serveur, qui relaie sans
  décoder (six personnes qui parlent en même temps dans un salon HD à
  128 kbit/s, c'est 6 × 5 × 128 kbit/s ≈ 3,8 Mbit/s sortants), et la
  tenue de CELT sans FEC intra-bande sur un Wi-Fi qui perd un peu, sous
  le seuil où DRED s'engage (2 %).

## Partage d'écran

- **Arrêter vite un stream dont le diffuseur disparaît** (processus tué,
  PC éteint, réseau perdu) : les spectateurs gardent une image figée
  jusqu'au délai de la connexion, 15 s pour un PC, 40 s pour un
  téléphone. `stream.rs` (`battre`) pourrait regarder l'âge de la
  dernière trame. Objectif d'origine : moins d'une seconde.
- **Prévenir le diffuseur quand sa capture ne voit plus le jeu** (plein
  écran exclusif, vu le 12/11 avec Minecraft 1.8.9) et lui proposer en un
  clic l'écran entier. `overlay.rs` sait déjà détecter le plein écran
  exclusif ; `partage.rs` et `diffusion_ui.rs` n'en font rien.
- **Des vignettes dans le sélecteur de source** (aujourd'hui une liste de
  titres, `partage.rs`, `WindowInfo` dans `video/src/capture.rs`).
- **Borner en octets ce qu'un diffuseur envoie** au serveur (deux fois le
  débit annoncé, avec un plafond dur ; `stream_ingest_task`, `quic.rs`).
  Seules les bornes en trames et en mémoire existent.
- **Android** : le diffuseur ne produit pas la qualité basse
  (`couches: false`, `mobile/src/flux.rs`), et la diffusion depuis un
  téléphone n'a jamais été essayée.
- Idées sans demande du terrain : intra-refresh NVENC (les champs
  existent dans `nvenc_ffi.rs`), conversion NV12 → RGBA par la carte chez
  le spectateur, réserve de 4 Kio pour la voix dans le tampon de
  datagrammes, rééchantillonnage de la dérive du son du jeu (`aux_push`
  jette ce qui dépasse 300 ms).
- À mesurer en vrai : latence et gigue vocale en réseau local (objectifs
  < 150 ms et < 10 ms), un spectateur bridé qui passe en qualité basse
  sans gêner les autres, des pertes simulées (voix intacte, image/son à
  moins de 100 ms).

## Clips

- **Envoyer sur le téléphone un clip déjà partagé**, sans repasser par
  l'atelier : le serveur l'accepte déjà (`POST /clips/{id}/telephone`),
  le PC ne montre le QR code qu'après un export (`atelier.rs`,
  `clips_ui.rs`).
- **Un nom horodaté pour chaque export** : les exports s'appellent
  toujours `export.mp4` ou `telephone.mp4` (`server/src/export.rs`), et le
  cache des PC est rangé par adresse (`medias.rs`) — qui a vu le premier
  export revoit l'ancien.
- **Reprendre un envoi par morceaux qui échoue** : un morceau refusé fait
  tout échouer, et un nouvel essai repart de zéro sous un autre
  identifiant (`televersement.rs`). Le README promet « avec reprise sur
  erreur » : à corriger dans un sens ou dans l'autre.
- **La galerie** (`clips_ui.rs`) : la durée et « avec les voix » sur les
  vignettes (une ligne rouge le demande), « Renommer », une jauge
  d'espace libre, un bouton « Partager » juste après la prise, et
  l'info-bulle du REC (`barre.rs`) qui dit la durée gardée, la
  résolution et l'encodeur.
- **Horodater le son du jeu par la position QPC de WASAPI** plutôt qu'à
  son arrivée (piste notée pendant le chantier tout-GPU, jamais faite).

## Musique

- **Le bot en stéréo chez l'auditeur** : le serveur encode en stéréo,
  mais le récepteur décode tout en mono (`voice/src/jitter.rs`,
  `Channels::Mono`, sans cas pour `MUSIQUE_ID`). Le mélangeur sort déjà
  de la stéréo pour le son du jeu.
- **Une bannière qui dit ce qui manque** quand YouTube refuse : laquelle
  des marches (clients sans jeton, cookies, fournisseur de jetons) au
  lieu de la dernière ligne de yt-dlp (`resume_erreur`, `musique.rs`).
- **Les échecs comptés par source** (YouTube, SoundCloud), au lieu d'un
  compteur unique (`Compteurs`, `musique.rs`).
- **Un plafond de mémoire par processus** pour yt-dlp et ffmpeg
  (`processus::preparer` ne pose qu'un groupe de processus ; seules les
  bornes du conteneur existent).
- **Un délai pour un yt-dlp ou un ffmpeg figé en pleine piste** sans
  fermer le tube : rien ne le surveille dans `pas()`.
- Seulement si YouTube bloque encore malgré les cookies : le fournisseur
  de jetons PO (`bgutil`) dans son conteneur.
- **Le README** doit dire ce que le plan d'origine exigeait : télécharger
  depuis YouTube va contre ses conditions, c'est un usage privé et la
  décision de l'admin.
- **La fiche et le symbole du bot VALORANT** : la fiche est codée
  (`membres.rs`) mais ne s'ouvre que depuis la liste des membres, où le
  bot (identifiant 0) n'apparaît pas ; dans le fil, son avatar est une
  initiale (`fil.rs`).

## VALORANT

- **Un compte Riot n'appartient qu'à un membre, vérifié au puuid** : `lier`
  ne compare que nom#tag, sans la casse (`server/src/valorant.rs`) ; un
  compte renommé et pas encore relu peut être lié deux fois. Petit,
  indépendant du reste.
- **« ≈ » devant le badge** quand le rang vient de la présence et non de
  HenrikDev (`palier_de`, `membres.rs`).
- **Plusieurs comptes par membre** (V8.2, la plus grosse pièce, pas
  commencée ; drion avait dit « pas urgent ») :
  - `comptes.json` en liste par membre (3 au plus), avec migration et
    copie de l'ancien fichier ; un fichier par fiche
    (`fiches/<puuid>.json`) au lieu de `fiches.json` réécrit en entier ;
  - protocole : `LierRiot { second }`, `DelierRiot { riot_id }`,
    `ReglerCompte`, `Welcome.comptes`, une fiche par compte ;
  - onglets de compte et vue « Tous les comptes » dans le profil,
    « (sur Smurf#EUW) » dans le fil de jeu, comptes visibles dans la
    détection des co-membres, ⚙ → Jeu → Comptes Riot, bouton « L'ajouter
    à mes comptes » sur la bannière ;
  - puis V8.3 : relire seulement le compte vu dans la présence, les
    autres une fois par jour.
- **Attaque et défense par carte** dans le profil : vérifier d'abord, sur
  deux vrais matchs, la règle « l'équipe Red attaque en première
  mi-temps », puis `DetailManches.attaque_d_abord` et la vue Cartes.
- **La soirée** : « X arrive dans le salon vocal » dans le fil de
  l'accueil (`accueil.rs`).
- **La progression** : la courbe du MMR estimé dans le temps
  (`progression.rs` n'a que le MMR par acte et celui du jour).
- **La carte tactique, le confort** (V10.3 ; seule la fenêtre détachée
  est faite) :
  - l'outil Icône : portraits d'agents et leurs quatre sorts (12 icônes
    par joueur au plus) ;
  - laser (20 envois par seconde au plus) et ping avec son — le
    double-clic sert déjà à recadrer, choisir un autre geste ;
  - chez les autres, la bannière « X a ouvert la carte tactique —
    Ascent [Voir] » ;
  - le plan choisi d'après la partie en cours (`Tactique::choisi` prend
    le premier du catalogue) ;
  - le pseudo une seconde au début d'un trait, F11 dans la fenêtre
    détachée, ouvrir la carte depuis la ligne « En direct ».
- En option : la carte tactique sur le téléphone (V10.4).
- Petits restes : le commentaire de `lier` (« sept » requêtes, il en
  coûte environ neuf aujourd'hui), un `ComboBox` et un `egui::Grid` bruts
  dans `valo/profil.rs`.
- À essayer en vrai : changer de compte sans fermer le client Riot ; la
  bannière d'un second compte en moins de 4 s ; la carte tactique à cinq
  (moins de 150 ms par trait, un retardataire voit les traits, ni le chat
  ni la voix ne ralentissent) ; la page à 720 et 1 600 px de large.

## Fichiers partagés

Le travail existe sur des branches locales, ni versées ni poussées :

- **Protéger les liens des fichiers partagés** (aujourd'hui, qui a le lien
  a le fichier) : preuve par jeton de session, liens temporaires signés.
  Sur `fable/ki-protect`, qui contient aussi `fable/liens-fichiers`.
  Remettre la branche à jour sur `main`, essayer sur le serveur d'essai,
  revoir la portée et la durée des liens avant le mode strict.
- **Le second temps** (`KI_FICHIERS_PREUVE=1`, refuser les anciens liens)
  quand l'onglet Tableau montre tout le monde en 0.2.x, et sur ordre de
  drion seulement.
- **ki-protect** : VirusTotal par empreinte, côté serveur, avertissement
  sur la carte du fichier (`crates/server/src/protect.rs`, même branche).
  Jamais essayé contre le vrai service ; la clé `KI_VIRUSTOTAL_KEY` est à
  créer par drion. Rien de lourd chez les joueurs : pas d'antivirus local.

## Interface et moteur

- **Les pages « Audio » et « Voix et effets » refaites**, avec un
  assistant de premier réglage.
- **Apparence** : typographie, thème clair et thème à fort contraste,
  couleur d'accent, densité, « Réduire les animations ».
- **Le demi-écran, la fin** : voir à 480 points les fenêtres
  d'administration, des cartes, de la carte tactique et de Claude ; les
  jetons `PAGE_ETROITE` et `PAGE_REFERENCE` (`ui-base`) ne servent nulle
  part.
- **Le moteur vocal à la demande sur PC** (le micro n'est ouvert qu'en
  vocal) : fait sur la branche locale `claude/sweet-napier-a5e10f`
  (`7920b00`). Remettre la branche à jour sur `main`, recompiler et réessayer.
- **La détection vocale coupe le premier mot** : pas de pré-roll
  (`voice/src/parole.rs`).
- **Ce qui attend encore sur le fil de l'interface** : le démarrage de la
  chaîne GPU des clips (`ClipGpu::demarrer`), la liste des périphériques
  au clic (`reglages_audio.rs`), `photos::load` et `photos::store`, le
  docteur audio sous le verrou du moteur.

## Robustesse et dette

- **Étendre le filet Forgejo** : décider si Clippy et l'essai de charge
  doivent aussi bloquer la publication de l'image ; ils tournent dans la
  CI GitHub. Voir aussi la décision « déployer sur tag ».
- **Contre les paniques** : `clippy::string_slice`, un profil `unwind`
  pour le serveur (tout est en `panic = "abort"`), le lint
  `undocumented_unsafe_blocks` (384 blocs `unsafe`, 49 commentaires de
  sûreté) ; aucune section `[lints]` dans `Cargo.toml` aujourd'hui.
- **Le serveur à découper** : `handle_msg` fait environ 2 700 lignes dans
  `quic.rs` (3 991 lignes, aucun test) ; aucun test d'intégration QUIC
  (`quic::run` ne rend pas son adresse d'écoute).
- **Les comptes** : ni plafond ni suppression ; au-delà de quelques
  centaines, `Members` et `AdminInfo.users` dépassent la taille d'une
  ligne et sont jetés sans rien dire (`state.rs`, `quic.rs`).
- **Un identifiant de message** : deux appareils du même compte peuvent
  produire deux messages de même clé `(user_id, ts)` (`history.rs`,
  `unique_ts`).
- **État en mémoire non annulé** quand l'écriture sur disque échoue (par
  exemple `accounts.rs::revoke_invite`).
- **`next_id` des rôles** recalé au démarrage, comme celui des comptes
  (`roles.rs::open`).
- **Les messages reçus en direct** passent par le même nettoyage que
  l'historique (`reception.rs`).
- **Audio temps réel** : le rappel de sortie prend encore des verrous et
  alloue (anneau SPSC, `assert_no_alloc`) ; un verrou empoisonné fait
  tomber l'appli (`lock().unwrap()` partout dans `voice` et `client-gui`) ;
  `VoiceEngine::drop` n'attend pas ses fils.
- **Le stockage qui grossit** : les photos de profil vivent encore dans
  `users.json`, les `.jsonl` des salons actifs grossissent sans fin,
  `messages.remove(0)` au-delà de 500 messages côté client.
- **Les gros fichiers** : `protocol/src/lib.rs` (7 483 lignes),
  `voice/src/lib.rs` (5 043), `client-gui/src/main.rs` (4 731, objectif
  sous 1 500) ; un moteur GPU commun à `clip_gpu.rs` et
  `diffusion_gpu.rs` ; un réducteur testable sans fenêtre côté PC (il
  existe pour le téléphone, `core/src/etat.rs`) ; un seul `Scelleur`
  partagé par la voix, le serveur et `ki-load`.
- **Les outils de test** : compléter les graines de fuzzing avec des
  `ServerMsg`, des images et des datagrammes, garder le corpus entre les
  runs ; le test NVENC qui réussit sans carte ; `ki-video` et `ki-media`
  jamais testés sous Linux ; `ki-load`
  (RTT non mesuré, comptes de charge jamais supprimés) ;
  `cargo fmt --check` absent de la CI.
- **Une image du serveur reproductible** : yt-dlp et deno en `latest`,
  images de base non épinglées par empreinte.

## Documentation

- `deploy/DEPLOY-DOCKER.md` décrit encore Jelastic, l'add-on Let's
  Encrypt et certbot : la production tourne sur le VPS derrière Caddy.
- `deploy/docker-compose.yml` pointe encore vers l'image GHCR en
  `latest`, alors que l'image se construit sur la forge.
- Le README : la reprise des envois par morceaux et l'usage privé de la
  musique (voir plus haut).

## Décisions attendues de drion

- **La voix des salons ordinaires en CELT** (voir « Voix ») : à
  64 kbit/s, le mode `Audio` sans FEC intra-bande la rend nettement plus
  fidèle, au prix de cette FEC tant que le réseau ne perd rien (DRED
  prend le relais quand il perd). À écouter d'abord : `voip-fec-64k.wav`
  contre `audio-64k.wav`, que le banc `banc-opus` écrit.
- **Déployer sur tag** plutôt qu'à chaque poussée sur `main` — ou garder
  la poussée, avec le filet de tests.
- **Une `LICENSE`** à la racine (MIT n'est déclaré que dans `Cargo.toml`)
  et les notices des binaires tiers (l'image embarque un ffmpeg sous
  GPL). La piste de signature Certum Open Source l'exige aussi.
- **Encodeur AMD/Intel** pour la diffusion et les clips, et **une seule
  capture** pour les deux. La décision du 14/09 disait « NVIDIA et
  Windows partout » ; le README les affichait encore en perspective. À
  rouvrir seulement si quelqu'un du groupe n'a pas de carte NVIDIA (les
  diagnostics partagés le disent).
- **La lecture des vidéos sur macOS** (`ki_media` est Windows seulement).
- **Le chiffrement de bout en bout des streams** (enveloppes par
  spectateur) : le README assume aujourd'hui que la clé passe par le
  serveur. Le faire, ou l'abandonner pour de bon.
- **Prévenir le salon vocal** quand quelqu'un garde la voix des copains
  dans ses clips (c'est le réglage par défaut, `clips.rs`).
- **Prévenir les joueurs** que les endpoints VALORANT utilisés ne sont pas
  publics (les médailles sont facultatives mais cochées par défaut).
- **Piloter le bot musique à la voix** (M5), voir « Règles » pour ce qui
  était décidé.
- **Le score de sa partie** dans l'overlay et dans la fenêtre d'un stream
  (sa propre équipe seulement).
- **Plusieurs comptes Riot par membre** : toujours voulu ?
- **IPv6** (client et serveur ne parlent qu'IPv4, `http_base` suppose le
  port 8080), **SQLite** pour les statistiques, **un formatage global**
  du code.
- **Les valeurs posées pendant les corrections de novembre**, à
  confirmer : 4 envois à la fois par membre (`limites_http.rs`), 10
  essais par verrou vocal (`state.rs`), Claude à 2 $ par jour et 0,5 $
  par question (`claude.rs`), un tableau de plus de 100 lignes reste du
  texte (`markup.rs`).

## Plus tard

- **Le stream** : débit réglé à chaud, qualité choisie par le
  spectateur (le client demande toujours les deux couches), plusieurs
  streams à la fois, coût du trafic mesuré par stream.
- **La console d'admin** : mesures gardées 13 mois, onglets Santé,
  Serveur et Usage, alertes dans un salon admin.
- **Autres pistes** : recherche indexée, messages privés, fils,
  sondages, Android à parité, AV1, pair à pair.

---

## Règles qui tiennent toujours

Elles viennent des anciens plans et gouvernent encore le code.

**Protocole et serveur**

- Champs nouveaux en `#[serde(default)]`, jamais de nouvelle variante dans
  un enum imbriqué : un client déjà installé doit toujours pouvoir se
  connecter et se reconnecter sans mise à jour.
- Aucun verrou tenu à travers un `.await`, et un ordre des verrous
  constant.
- Un salon caché répond exactement comme un salon qui n'existe pas, et
  `broadcast` revérifie `can_view`.
- Les fichiers servis passent par une liste blanche ; seuls les liens
  `http(s)` sont cliquables.
- Derrière un mandataire, `X-Forwarded-For` ne se lit que si la connexion
  vient de l'adresse de ce mandataire.
- La page des invités : `innerHTML` seulement pour le champ `html` rendu
  et échappé par le serveur (`rendu_html`), `textContent` pour tout le
  reste, CSP sans `unsafe-inline`.
- DPAPI et Trousseau sans repli en clair.

**Modules et aide à distance**

- Le propriétaire publie dans Administration → Modules un catalogue
  approuvé et signé séparément. Chaque client revérifie sa signature et
  le SHA-256 avant exécution. Le format du catalogue reste distinct des
  mises à jour ki-chat (`ki-chat-maj 1`). Les mises à jour sont proposées,
  jamais imposées ; pas d'exécutables tiers proposés par des membres.
- RustDesk reste un programme externe officiel, avec un serveur OSS
  séparé ; les comptes, les permissions et l'audit restent dans ki-chat.
  La clé du serveur RustDesk reste réservée aux membres.
- Seule la personne aidée peut lancer la demande ; RustDesk exige ensuite
  son acceptation, à chaque session. L'élévation reste à son choix. Pas
  d'accès sans surveillance, de mot de passe permanent ni de processus
  laissé en service hors session. Connaître l'identifiant ne suffit pas.
- Modules natifs sur desktop uniquement : Windows d'abord, macOS ensuite,
  Linux si simple. Pour une nouvelle version de RustDesk, attendre quelques
  jours et vérifier les remontées antivirus avant de la proposer.

**Jeux**

- ki-chat ne connaît aucun jeu d'avance : tout vient de la liste signée. Sa
  clé ne signe que des jeux, jamais un ki-chat.
- Un code d'entrée dans une partie ne s'écrit nulle part : ni journal, ni
  ligne de commande, ni état de l'essai.
- Rien ne se lance tout seul : une invitation se voit, on clique.

**Partage d'écran**

- Voix > son du jeu > vidéo : la voix n'est jamais retardée pour la
  synchro de l'image et du son.

**Clips et vie privée**

- L'enregistreur est éteint par défaut, et visible quand il tourne
  (point REC).
- Il filme la fenêtre du jeu, pas l'écran.
- Rien ne quitte le PC sans « Partager ».
- Les diagnostics ne contiennent ni image, ni son, ni clip.
- Les voix des copains ne sont jamais servies par le serveur.

**Musique et bots**

- Rien n'est stocké : yt-dlp et ffmpeg en flux, cookies copiés puis
  effacés pour chaque processus, `--` avant les URL, liste blanche
  d'hôtes en https.
- Le compte Google des cookies est un compte jetable, jamais le principal.
- Un bot ne passe jamais pour un membre : identifiant réservé, nom,
  symbole et fiche, jamais un compte.
- La voix pour le bot (si M5 se fait) : commandes de base seulement, pas
  de recherche de titre à la voix ; grammaire fermée (Vosk, repli
  sherpa-onnx), ouverte seulement quand la détection de parole entend
  quelqu'un, tout chez soi ; touche maintenue d'abord, mot d'appel
  ensuite ; décoché par défaut, modèle téléchargé à l'activation.

**VALORANT et Riot**

- Pas d'aide pour voir l'équipe adverse avant ou pendant une partie, pas
  d'aide en temps réel en jeu, aucune écriture par les endpoints non
  officiels, jamais de mot de passe Riot demandé ; les jetons Riot ne
  quittent pas le PC.
- Rien n'est gardé sur les non-membres ; tout est sur accord de chacun,
  et délier efface tout.
- Un compte non lié ne quitte jamais la machine : le serveur ne reçoit
  qu'un numéro ou « autre ». Un second compte est privé par défaut ; un
  compte privé n'est ni annoncé, ni dans le récap, ni dans la détection
  des co-membres. « Autre compte » s'affiche sans nom.
- HenrikDev : la clé du groupe reste sur le serveur (`KI_HENRIK_KEY` ou
  `data/henrik.key`), jamais dans le client ni dans le dépôt ; 20
  requêtes par minute glissante, sous les 30 de la clé ; usage non
  commercial, avec mention du service.
- Le journal des parties est décoché, proposé une fois ; le classement se
  fait sur le compte principal.
- La carte tactique ne lit rien du jeu et n'entre jamais dans l'overlay ;
  ses traits s'effacent au bout de 15 s et ne vont ni sur le disque ni
  dans l'audit ; un membre rendu muet regarde mais ne dessine pas.

## Écarté volontairement

Pour ne pas y revenir sans raison neuve.

- **Stream** : découper les trames vidéo en datagrammes (19 % des trames
  clés perdues à 1 % de perte, et la voix évincée de la file) ; un flux
  par groupe d'images façon MoQ (le champ `group_id` reste dans l'en-tête
  pour garder la porte ouverte) ; un flux long unique ; SVC ; NACK
  applicatifs ; tampon de groupes d'images sur le serveur ; 1080p60 dans
  l'échelle automatique ; `StreamDegraded` (remplacé par la qualité basse
  par spectateur).
- **Clips** : l'export sur le PC quand le serveur ne suit pas ; le
  décodage par la carte dans la visionneuse (à moins qu'un portable en
  ait besoin) ; la touche de clip à la manette ; un récap « clips de la
  semaine » ; la rotation d'une vidéo locale ; la piste « système » pour
  Windows 10 d'avant 2004.
- **Musique** : un bot par salon ; le glisser-déposer dans la file
  (remplacé par des flèches) ; le cache des recherches, la reprise à la
  position exacte, la complexité Opus réglable ; le canal `nightly` de
  yt-dlp ; le vote pour passer une piste (jamais demandé).
- **Porte web** : une porte permanente « accueil » (une porte par soirée
  suffit) ; ACME dans le serveur (Caddy s'en charge) ; « ignorer cette
  adresse 24 h ».
- **VALORANT** : paginer les statistiques au-delà de 40 comptes ; un
  bouton admin pour rejouer le rattrapage (relier le compte suffit) ; les
  statistiques d'armes, d'économie et d'elo, sauf si quelqu'un les
  demande.

## Les anciens plans

Supprimés le 8 décembre 2026. Les commentaires du code y renvoient encore
(« voir PLAN-CLIPS.md, jalon C0 ») : on les relit dans l'historique, par
exemple `git show 91acd61:PLAN-CLIPS.md`.

| Fichier | Sujet | Jalons |
|---|---|---|
| `PLAN-STREAM.md` | partage d'écran « Go Live » | S0 à S4 |
| `PLAN-VALORANT.md` | VALORANT, saison 1 | V1 à V7 |
| `PLAN-VALORANT-2.md` | comptes, tableau de bord, carte tactique | V8 à V10 |
| `PLAN-MUSIQUE.md` | le bot musique | M1 à M5 |
| `PLAN-CLIPS.md` | clips, visionneuse, atelier | C0 à C4 |
| `PLAN-PORTE.md` | la porte web des invités | V1, V2 |
| `AUDIT.md` | audit de la 0.1.3 (août 2026) | C1 à C6, M1 à M34 |
| `AUDIT-0.1.51.md` | audit de la 0.1.51 (septembre 2026) | SRV, WEB, MUS, CLI, OPS… |
