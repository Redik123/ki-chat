# Plan — ce qui reste à faire dans ki-chat

Le seul plan du dépôt. Il remplace, le 8 décembre 2026, les huit plans et
audits d'avant (liste et moyen de les relire à la fin). Chaque point a été
revérifié dans le code de `main` à cette date (commit `91acd61`) : n'est
ici que ce qui n'est **pas fait**, ou fait à moitié, ou qui attend une
décision de drion.

La règle pour la suite : **un point livré sort de ce fichier**, dans le
commit qui le livre. Ce qui est fait se lit dans le README, dans `git log`
et dans les commentaires du code.

## Dans quel ordre

1. **Les urgences**, avant toute fonction neuve :
   - les durcissements de sécurité encore ouverts, suivis hors du dépôt
     (voir « Sécurité ») ;
   - vérifier l'adresse réelle des invités web derrière Caddy (voir
     « Porte web ») ;
   - un filet de tests avant que l'image du serveur parte en production
     (voir « Robustesse »).
2. **Le prochain chantier : les modules et le dépannage à distance**
   (RustDesk piloté par ki-chat), ci-dessous en entier.
3. **Les restes des chantiers livrés**, par domaine, au fil de l'eau.
4. **Plus tard** : la feuille de route 0.2.2 et suivantes.

---

## Le prochain chantier : les modules et le dépannage à distance

C'est souvent drion qui répare les PC de ses potes. Aujourd'hui, ça passe
par TeamViewer chez l'un, par un partage d'écran commenté chez l'autre. Le
but : depuis ki-chat, un pote clique « Demander de l'aide », drion clique
« Prendre la main », le pote accepte, et c'est parti — sans que le pote ait
installé ou configuré quoi que ce soit à la main. Le moteur de la prise en
main, c'est RustDesk, piloté par ki-chat.

Pour que RustDesk arrive chez les potes sans prise de tête, ki-chat gagne
un **gestionnaire de modules** : un petit catalogue, rempli par drion seul,
d'où l'on installe et met à jour des programmes externes en un clic, déjà
configurés. RustDesk est le premier module ; ki-studio et d'autres suivront
avec le même format.

Écrit le 8 décembre 2026 à partir d'une discussion avec drion. Ce qui a été
vu dans le code est marqué **vérifié** (sur `main` au 8 décembre).

### Ce qu'on veut

- **Aucune prise en main sans l'accord de la personne, à chaque fois.**
  C'est l'exigence n° 1, avant le confort.
- **Zéro configuration pour le pote** : installer le module, cliquer
  « Demander de l'aide ». Serveur, clé, réglages de sécurité : ki-chat
  s'en charge.
- **Des modules qui se mettent à jour depuis ki-chat**, comme ki-chat
  lui-même : proposé, jamais imposé.
- **Un seul format de module** : RustDesk aujourd'hui, ki-studio demain.
- **Un serveur RustDesk à nous**, auto-hébergé, que personne d'autre ne
  peut utiliser.

### Ce que ki-chat a déjà (**vérifié** le 8 décembre)

- **L'updater signé** (`crates/client-gui/src/update.rs`,
  `deploy/SIGNATURE.md`) : clé publique Ed25519 gravée
  (`RELEASE_PUBKEY_HEX`), manifeste signé qui lie plateforme, version et
  SHA-256 de l'actif (`verifier_manifeste`), première ligne exigée
  `ki-chat-maj 1`, contrôle de la forme du fichier (`MZ` sous Windows,
  gzip sous macOS), refus explicite sans rien remplacer. Les releases sont
  lues sur la forge du groupe d'abord, puis sur GitHub
  (`ki_core::maj::SOURCES`). Installation dans le profil (`%LOCALAPPDATA%`,
  `~/Applications`), remplacement par renommage, accord de l'utilisateur,
  refus mémorisé par version (`update_skipped` dans les prefs).
- **Le signeur** (`crates/signer`, mode
  `--manifeste <plateforme> <version> <sortie> --cle-attendue`), dans un
  travail isolé de `release.yml`, environnement GitHub `release` ; la
  release est ensuite copiée sur la forge.
- **Les permissions** en bits `u64` dans `crates/protocol/src/lib.rs`
  (dernière : `CONTROL_MUSIC = 1 << 16` ; `ADMINISTRATOR = 1 << 63` ;
  liste `NOT_FOR_EVERYONE`).
- **L'audit append-only** (`crates/server/src/audit.rs`,
  `data/audit.jsonl`) et ses verbes stables non traduits (`invite.create`,
  `member.ban`, `musique.ajouter`…), consultable avec `VIEW_AUDIT_LOG`.
- **La stack Portainer** (`deploy/docker-compose.yml`,
  `deploy/stack.env.example`) et sa convention : une variable
  d'environnement vide coupe la fonction, sans rien casser d'autre
  (`KI_HENRIK_KEY`, `KI_ANTHROPIC_KEY`…).

### Décisions prises avec drion

1. **RustDesk reste un programme à part** : binaire officiel, non
   modifié, lancé et piloté par ki-chat en ligne de commande. Aucun code
   RustDesk dans ki-chat : RustDesk est sous AGPL-3.0, et le lier à
   ki-chat rendrait ki-chat AGPL, ce qui fermerait la porte à la brique
   intégrable dans les applis des autres.
2. **Serveur : RustDesk Server OSS** (hbbs + hbbr), dans sa propre stack
   Portainer (`deploy/rustdesk-server-stack.yml`). Il ne connaît aucun
   utilisateur et n'en connaîtra pas : comptes, droits et journal restent
   dans ki-chat. Pas de Server Pro, et pas d'API communautaire greffée
   dessus (ce serait une deuxième base d'utilisateurs à tenir synchro).
3. **Le catalogue est réservé à drion** : lui seul publie. Un module est
   un exécutable natif sans bac à sable, qui peut tout ce que peut
   l'utilisateur — donc pas de modules tiers. Si un jour on ouvre aux
   autres, ce sera des plugins WASM, pas des exécutables.
4. **On réutilise la chaîne de signature existante** : même clé, même
   signeur, même environnement `release`. Pas de nouvel outil de mise à
   jour (Velopack écarté : l'updater existe).
5. **Desktop seulement** : Windows d'abord, macOS ensuite, Linux si c'est
   simple. Rien sur iOS (RustDesk n'y sert qu'à contrôler un autre
   appareil, et iOS ne lance pas d'exécutable téléchargé), rien sur
   Android pour l'instant.
6. **Le catalogue est servi par le serveur ki-chat, derrière deux
   verrous** (8 décembre) : le workflow GitHub le signe après l'accord de
   drion, puis le propriétaire du serveur le publie lui-même depuis
   Administration → Modules ; chaque client revérifie la signature. Un
   GitHub piraté peut signer des liens douteux, pas les publier ; un
   serveur piraté peut publier, pas signer. Et un autre serveur, pour un
   autre projet, pourra servir d'autres modules.

### Lignes rouges

- **Jamais d'accès sans surveillance.** Pas de mot de passe permanent,
  pas de RustDesk installé en service, aucun processus RustDesk qui tourne
  chez le pote en dehors d'une session qu'il a lancée.
- **C'est toujours la personne aidée qui lance la demande.** Un dépanneur
  ne peut pas « appeler » quelqu'un pour prendre la main.
- **Double consentement** : la demande dans ki-chat, puis la fenêtre
  d'acceptation de RustDesk lui-même (`approve-mode=click`). Même avec un
  compte ki-chat volé, personne n'ouvre de session seul.
- **Rien ne s'exécute sans être passé par le catalogue signé** et la
  vérification du SHA-256.
- **Des formats séparés** : le catalogue a sa propre première ligne,
  jamais `ki-chat-maj 1`. Un manifeste de module ne doit jamais passer
  pour une mise à jour de ki-chat, ni l'inverse — sinon un `.exe` RustDesk
  signé, qui commence lui aussi par `MZ`, serait accepté comme nouveau
  `ki-chat.exe`.

### Le flux « Demander de l'aide » — écrit et essayé avec un pote le 8 décembre

Sous Windows (`crates/client-gui/src/aide.rs`, `aide_ui.rs`,
`rustdesk.rs` ; `crates/server/src/aide.rs`) :

1. Le pote ouvre le menu d'un dépanneur connecté (un membre qui a la
   permission **Dépanner**, `perm::DEPANNER`, ou administrateur) et clique
   **Demander de l'aide**. Il coche, s'il le veut, **Autoriser les actions
   administrateur** (décision de drion : le pote choisit). RustDesk pas
   encore installé : la fenêtre l'installe.
2. Son ki-chat lance le module sous un second nom (un lien physique) qui
   porte la config du serveur du groupe : `rustdesk--<config>--.exe`, ou
   `rustdesk-qs--<config>--.exe` pour l'élévation, que Windows fait
   confirmer au lancement. Le temps de la session, ki-chat pose dans
   `%APPDATA%\RustDesk\config\RustDesk2.toml` notre serveur, la
   validation par clic, le mot de passe à usage unique et le son coupé
   (sinon le dépanneur s'entend en écho : le PC du pote joue le vocal de
   ki-chat, et RustDesk le lui renvoie), après en avoir
   gardé une copie (`%LOCALAPPDATA%\ki-chat\aide-a-distance`) qu'il remet
   à la fin — ou au démarrage suivant, si ki-chat s'est arrêté net.
3. Un RustDesk déjà ouvert chez le pote (décision de drion : **lui faire
   quitter le sien**) : ki-chat le lui dit et ne lance rien. Installé sur
   la machine, RustDesk ignore l'élévation : la fenêtre le dit.
4. ki-chat lit l'ID (`--get-id`) et envoie la demande ; le serveur la
   montre au dépanneur (son, clignotement, overlay), sans l'ID.
5. Le dépanneur clique **Prendre la main** : le serveur donne l'ID à cet
   appareil seul, qui lance `--connect <ID> --request-approval`. Chez le
   pote, RustDesk demande d'accepter. Un RustDesk du dépanneur réglé sur
   un autre serveur raterait la connexion : sa fenêtre le signale. La
   première fois qu'il aide ce PC, ki-chat met le clavier en mode
   « Traduire » (`peers\<ID>.toml`) : un clavier suisse tape juste sur un
   PC français ; ensuite, RustDesk garde le choix du dépanneur.
6. La fin : **Terminer** d'un côté ou de l'autre, RustDesk fermé par le
   pote, 5 minutes sans réponse, départ du pote, fermeture de ki-chat.
   RustDesk tourne dans un job Windows : il s'arrête avec la session, ou
   avec ki-chat, même tué. Pendant la session, le module ne bouge pas
   (ni mise à jour, ni désinstallation).
7. L'audit : `aide.demande` (« avec élévation » si cochée), `aide.debut`,
   `aide.fin` (avec la raison).

La stack : `KI_RUSTDESK_HOST` et `KI_RUSTDESK_KEY`, les deux ou rien
(vides : pas de dépannage, rien d'autre ne change). L'accueil les donne
aux membres connectés ; l'ID RustDesk ne vit que dans la mémoire du
serveur, le temps de la session. La clé ne protège rien du chiffrement,
mais c'est elle qui tient les inconnus à l'écart du serveur RustDesk :
jamais dans le dépôt, jamais à qui n'est pas membre.

### Le gestionnaire de modules — livré le 8 décembre

Le catalogue (format et règles dans `crates/modules`), sa signature
(`ki-signer --catalogue`, workflow `catalogue.yml` lancé par un tag
`modules-<série>`, mode d'emploi dans `deploy/SIGNATURE.md`), sa
publication par le propriétaire (Administration → Modules, gardé dans
`data/modules/catalogue.json`) et le gestionnaire du client (Réglages →
Modules : installer, passer à une autre version, revenir à la précédente,
désinstaller ; mises à jour proposées comme celles de ki-chat, refus
mémorisé par version). Essayé de bout en bout le 8 décembre avec les
vrais RustDesk 1.5.3 et 1.5.4, sur le serveur d'essai, avec une clé
jetable (`KI_CLE_MODULES_ESSAI`, lue en debug seulement).

Ce qui en reste pour la suite :

- **macOS** (étape 4) : RustDesk est livré en `.dmg`, pas en archive :
  monter, copier `RustDesk.app`, démonter. Au premier lancement, macOS
  demande Enregistrement de l'écran et Accessibilité : prévoir un écran
  qui guide le pote.
- **Quelques jours de recul** avant de publier une nouvelle version de
  RustDesk : les antivirus signalent souvent à tort ce genre d'outil
  juste après une sortie (RustDesk 1.4.1 pour Android l'a été par
  Sophos).

Le serveur RustDesk n'a aucun lien avec le serveur ki-chat : il met les
PC en relation et relaie, c'est tout.

### Le serveur RustDesk — en place depuis le 8 décembre

Sur le VPS, stack Portainer « rustdesk » d'après
`deploy/rustdesk-server-stack.yml` (RustDesk Server OSS 1.1.16) : hbbs +
hbbr, réseau de l'hôte, `-k _` des deux côtés (même clé, lue dans le
volume `rustdesk_donnees`), aucun privilège, pas de Watchtower. Les
clients le joignent par `ts.baws.fun`. Ouverts dans le pare-feu
d'Infomaniak et dans ufw : 21115-21117/tcp et 21116/udp ; 21118, 21119 et
21114 restent fermés. La clé se lit avec
`docker logs rustdesk-hbbs | grep Key`.

`python deploy/verifier-rustdesk.py ts.baws.fun <clé>` le vérifie depuis
un PC, après chaque montée de version : ports, enregistrement UDP, clé
fausse refusée par hbbs (`LICENSE_MISMATCH`) et par hbbr (connexion
fermée), bonne clé acceptée, relais qui fait passer des octets. Tout
était vert le 8 décembre.

Essayé en vrai le 8 décembre : deux RustDesk configurés à la main
(`ts.baws.fun` et la clé), prise en main réussie, passée par le relais
(les deux PC derrière la même box). Une copie de la clé du serveur
(`id_ed25519`, l'identité du serveur) est gardée hors du VPS, chez
drion.

### Étapes

1. ~~Le serveur RustDesk~~ : fait et essayé le 8 décembre.
2. ~~Le catalogue et le gestionnaire~~ : fait et essayé le 8 décembre.
3. **Le flux « Demander de l'aide »**, sous Windows : écrit le
   8 décembre, essayé le même jour avec un pote (build local, catalogue
   `modules-1` publié) ; l'écho du vocal et le clavier corrigés ensuite.
   Reste la publication.
4. **macOS** : `.dmg`, autorisations guidées.
5. **KI Studio et Horizon** dans le catalogue : écrits le 8 décembre (voir
   ci-dessous). Reste à les publier.

### KI Studio et Horizon — écrits le 8 décembre

Choix de drion : KI Studio a son dépôt public sur la forge
(`git.baws.fun/Drion/ki-studio`, `main` poussé le 8 décembre), lien donné
dans la description du module (GPLv3) ; Horizon passe par son lanceur
officiel, plus un pack KI ; le pack vise la nightly du 6 décembre, celle
des mods et du serveur.

- **KI Studio** (`ki-studio.exe`) : un module comme RustDesk, avec un
  bouton « Ouvrir ». Ses données restent dans `%APPDATA%\KI Studio`.
  Release `v2026.12.8` de son dépôt (commit 6a734841), dans le catalogue
  série 2 avec le lanceur d'Horizon.
- **Horizon** : le programme d'installation officiel
  (`horizon-launcher-setup.exe`), lancé sans fenêtre (`setup --quiet
  --desktop-shortcut`) puis effacé. Le lanceur se met à jour tout seul ;
  ki-chat le trouve par le registre (`HKCU\Software\Horizon\Launcher`),
  l'ouvre, et ouvre sa propre fenêtre de désinstallation.
- **Le pack KI** (`horizon-ki`, `pack-ki.txt`, format dans
  `crates/client-gui/src/horizon.rs`, fabriqué par
  `deploy/modules/pack-horizon.py`) : la version du jeu, l'instance
  dédiée « KI · Horizon », le serveur, et chaque mod avec sa taille et son
  empreinte. ki-chat télécharge les mods avec le pack, puis, par la ligne
  de commande du lanceur et jeu fermé : installe la version du jeu, crée
  l'instance et la fige dessus, y pose les mods (les autres lignes de
  `horizon-mods.txt` restent), ajoute le serveur, et la choisit pour
  « Jouer » la première fois. Le retirer enlève les mods et rend
  l'instance aux mises à jour ; l'instance et ses mondes restent.
  `verifier-catalogue.py` vérifie aussi les mods du pack avant de signer.
  Le pack a son dépôt public, `git.baws.fun/Drion/ki-pack-horizon` (choix
  de drion) : **tous les `.hmod` de `mods/` vont chez tous**, `jeu.txt`
  donne la version, l'instance et le serveur. Le 8 décembre : les cinq
  mods du 6 décembre (`ki_admin_client`, `ki_map_client`, `ki_recettes`,
  `ki_regard`, `ki_vitrine`), pack `2026.12.6` dans le catalogue série 2.

Avant de publier :

- une version de ki-chat qui connaisse ces modules : les clients
  d'aujourd'hui ne montrent pas un module qu'ils ne connaissent pas ;
- les mods du 6 décembre vérifiés en jeu, et mc.baws.fun passé sur
  cette nightly (session Horizon) ; puis poser et pousser le tag
  `2026.12.6` du dépôt du pack : les adresses du pack pointent sur ce
  tag, et sans lui `verifier-catalogue.py` refuse le catalogue ;
- un essai réel sur un PC sans Horizon : installation, préparation par
  le lanceur, connexion à mc.baws.fun.

### Comment on saura que c'est fini

- Un pote qui n'a rien configuré installe le module en un clic, demande
  de l'aide, et drion prend la main après son acceptation.
- **En dehors d'une session, RustDesk ne tourne pas chez le pote**, et
  connaître son ID ne suffit pas pour se connecter.

### Ce qui reste ouvert

- **À voir lors des prochains essais** : que le service lancé par
  l'élévation (hors du job de ki-chat) s'arrête bien avec la session ;
  un pote qui a RustDesk installé (son service à arrêter le temps de
  l'aide, puis à relancer) ; la connexion entre deux box différentes.
- **Pas sur mobile** : l'appli Android ne demande ni ne donne d'aide, et
  une demande adressée à un dépanneur connecté depuis son seul téléphone
  n'y apparaît pas (elle expire au bout de 5 minutes).

---

## Sécurité

Le dépôt GitHub est public : les durcissements encore ouverts sont suivis
**hors du dépôt**, dans les notes locales de drion
(`notes/tour-de-securite.md`, état revu le 8 décembre). Ils passent avant
les fonctions neuves. Quand l'un est corrigé, il sort de la liste locale ;
le commit qui le corrige dit ce qu'il corrige.

## Porte web

- **Vérifier l'adresse réelle des invités derrière Caddy.** Publiée le
  8 décembre, `KI_WEB_PROXY_IP` posée par drion dans la stack de
  production (voir `deploy/DEPLOY-DOCKER.md`). Reste à essayer avec deux
  invités d'adresses différentes : leurs demandes arrivent ensemble, et
  l'audit indique les bonnes adresses.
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

**Retour du terrain (8 décembre)** : des membres trouvent la voix de
ki-chat moins bonne que celle de Discord. drion soupçonne la qualité
variable.

Ce que fait la voix aujourd'hui (vérifié le 8 décembre dans
`voice/src/lib.rs` et `core/src/debit.rs`) :

- Opus **mono**, en mode `Voip`, trames de 20 ms, FEC intra-bande, DRED
  quand le serveur mesure des pertes.
- Débit **Auto** par défaut : part de 64 kbit/s et ne monte jamais
  au-dessus ; descend d'un cran au-dessus de 5 % de pertes (jusqu'à
  24 kbit/s), remonte d'un cran par 15 s sans pertes, donc 45 s pour
  revenir de 32 à 64. À la main : 24 à 128 kbit/s, mais c'est l'émetteur
  qui choisit ce que les autres entendent, et personne ne le sait. Les
  salons vocaux HD imposent le leur.
- Chaîne du micro par défaut : réduction de bruit RNNoise, AGC,
  annulation d'écho, compression douce, « adoucir les cris ».

**Ce que le banc a montré** (`cargo run --release -p ki-voice --example
banc-opus -- essai-brut.wav`, sur un essai de drion) : le mode d'Opus ne
se joue pas entre `Voip` et `Audio` mais sur la perte annoncée à
l'encodeur. L'émetteur annonce 10 % en permanence pour faire vivre la FEC
intra-bande, qui n'existe que dans SILK : Opus garde alors la voix en
**hybride** (SILK, un codeur de parole, jusqu'à 8 kHz) à tous les débits,
dans les deux modes. Écart de spectre avec l'original, trame par trame, à
64 kbit/s : 0,9 dB sous 4 kHz et 2,1 au-dessus en hybride, 0,5 et 0,5 en
CELT (mode `Audio`, sans FEC). Le banc écrit les voix décodées en WAV,
pour les écouter.

**Reste à mesurer** :

- **Écouter ce qui part** : enregistrer la sortie de la chaîne (l'essai
  « Enregistrer 5 s » de la page Casque le fait déjà pour son propre
  micro) et comparer, à débit égal, avec la chaîne coupée. Si RNNoise,
  la porte ou l'AGC abîment la voix, monter le débit n'y changera rien.
- **Le temps passé sous 64 kbit/s** : les journaux disent chaque
  changement (`débit Opus : … kbps`), et les diagnostics partagés
  peuvent le remonter.
- **La réception** : gigue et masquage des pertes (`jitter.rs`) font
  aussi « moins bien », quel que soit le débit.
- **Les salons HD en vrai** : le coût côté serveur, qui relaie sans
  décoder (six personnes qui parlent en même temps dans un salon HD à
  128 kbit/s, c'est 6 × 5 × 128 kbit/s ≈ 3,8 Mbit/s sortants), et la
  tenue de CELT sans FEC intra-bande sur un Wi-Fi qui perd un peu, sous
  le seuil où DRED s'engage (2 %).
- Les invités web d'un salon HD parlent à leur propre débit (WebCodecs).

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
  Sur `fable/ki-protect`, qui contient aussi `fable/liens-fichiers` ;
  28 commits de retard sur `main`, 5 blocs en conflit (`files.rs`,
  `state.rs`, `client-gui/src/main.rs`). Remettre à jour, essayer sur le
  serveur d'essai, revoir la portée et la durée des liens avant le mode
  strict.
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
  (`7920b00`, 48 commits de retard, pas de conflit de texte mais six
  fichiers bougés des deux côtés : recompiler et réessayer). Android l'a
  déjà.
- **Saisie** : Entrée au milieu du texte envoie le message avec un saut de
  ligne intérieur, ou écrase la sélection (`saisie.rs`).
- **Confirmer** avant de supprimer un salon ou un rôle (`admin_ui.rs`).
- **La détection vocale coupe le premier mot** : pas de pré-roll
  (`voice/src/parole.rs`).
- **Ce qui attend encore sur le fil de l'interface** : le démarrage de la
  chaîne GPU des clips (`ClipGpu::demarrer`), la liste des périphériques
  au clic (`reglages_audio.rs`), `photos::load` et `photos::store`, le
  docteur audio sous le verrou du moteur.

## Robustesse et dette

- **Un filet avant la production.** Chaque poussée sur `main` de la forge
  qui touche au serveur reconstruit l'image et Watchtower la déploie en
  cinq minutes, sans clippy, sans tests, sans l'essai de charge
  (`.forgejo/workflows/serveur.yml` ne fait que construire et pousser ;
  la CI GitHub ne conditionne plus l'image). Au minimum : les tests du
  serveur et du protocole dans `serveur.yml` avant l'image. Voir aussi la
  décision « déployer sur tag ».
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
- **Les outils de test** : graines de fuzzing pour `ServerMsg`, les
  images et les datagrammes, corpus gardé ; le test NVENC qui réussit sans
  carte ; `ki-video` et `ki-media` jamais testés sous Linux ; `ki-load`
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

- **0.2.2, le stream** : débit réglé à chaud, qualité choisie par le
  spectateur (le client demande toujours les deux couches), plusieurs
  streams à la fois, coût du trafic mesuré par stream.
- **0.2.3, la console d'admin** : mesures gardées 13 mois, onglets Santé,
  Serveur et Usage, alertes dans un salon admin.
- **0.2.4 et suivantes** : recherche indexée, messages privés, fils,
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
