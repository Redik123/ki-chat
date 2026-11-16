# Plan : partage d'écran « Go Live » — ki-chat

> **▶ CHANTIER REPRIS** (01/09/2026) : S0 ✅, S0.5 ✅, S1a ✅, **S1b livré
> en 0.1.17** — protocole média, relais SFU, émission chiffrée, visionnage.
> La validation chiffrée de S1b (latence, gigue vocale) attend le test LAN
> du groupe. S2 en cours : réglages de diffusion + badge livrés en 0.1.18.

*Version 2 du 16/08/2026 — nourrie par trois rapports de recherche (capture
Windows, codec, transport QUIC lu dans les sources de quinn), puis passée au
crible par une revue adversariale (15 amendements intégrés). Statut :
**prêt à exécuter après validation**. Estimation honnête : 6-8 sessions.*

## Objectif

Un membre d'un salon vocal clique « Go Live », choisit un jeu (fenêtre) ou un
écran, et les membres du salon peuvent le regarder — image + son du jeu — avec
une latence < 300 ms, pour 2 à 10 spectateurs. Windows uniquement, 1080p30
cible (60 fps plus tard).

## Décisions d'architecture (validées par la revue)

| Sujet | Décision | Pourquoi (résumé) |
|---|---|---|
| Capture vidéo | **windows-capture 2.0.1** (Windows.Graphics.Capture, secours DXGI) | Maintenu (08/2026), fenêtre OU moniteur, buffer CPU prêt à encoder ET texture GPU pour l'avenir ; capture les fenêtres recouvertes |
| Bordure jaune | Désactivée sur Windows 11 (build 20348+), assumée sur Windows 10 | Limitation OS |
| Audio du jeu | **wasapi 0.24** en *process loopback* mode EXCLUDE (tout le système sauf ki-chat) | Technique Discord : le son du jeu SANS renvoyer les voix des copains ; Win10 2004+ |
| Codec | **H.264 via openh264 0.9** (feature `source`, nasm requis), mode `ScreenContentRealTime` | 8-20 ms/frame encode, ~3 ms decode, from-source MSVC comme libopus ; brevets caducs fin 2027, risque nul à notre échelle |
| Encodage matériel | Plus tard (S4), derrière un trait `VideoEncoder` | Aucun wrapper Rust mûr pour Media Foundation ; le logiciel tient le 1080p30 |
| Transport vidéo | **Un flux QUIC unidirectionnel par trame**, `RESET_STREAM` des trames en vol à chaque nouvelle IDR | Fiabilité par trame sans HOL entre trames, délestage par trame au relais ; fragmentation datagramme disqualifiée (19 % d'échec des IDR à 1 % de perte + éviction de la VOIX de la file datagramme) |
| Priorité des flux | Par-stream : `base − (seq − seq_départ)` en **arithmétique saturante**, même `base` pour tous les streams | Le plus ancien d'abord DANS un stream ; round-robin naturel ENTRE streams (deux streamers ne s'écrasent pas) ; le cast `as i32` naïf s'inverserait à 2³¹ |
| Audio du jeu (transport) | Datagrammes `KA` (Opus 48 k stéréo mode musique, 96-128 kbps), jamais muxé | Muxé = hérite du HOL vidéo (200 ms derrière une IDR) ; réutilise jitter buffer et mixeur existants |
| Priorité des médias | Vocal > audio du jeu > vidéo | DATAGRAM écrits avant STREAM dans chaque paquet quinn (composition) + réserve de 4 Kio du tampon datagramme pour la voix. ⚠ Ce n'est PAS une garantie de bout en bout : la vidéo gonfle la file du goulot → validation **chiffrée** (voir S1b) |
| Relais SFU | Une tâche par viewer, file `mpsc(2)`, « jeter les P jusqu'à la prochaine IDR + la demander » | Contre-pression indépendante ; serveur sans état média, ne décode jamais. **Dès S1b** (une diffusion naïve laisserait un viewer lent bloquer tout le monde) |
| Adaptation débit | Goodput mesuré par viewer, min (2ᵉ min si ≥4), × 0,9 du montant streamer ; descente immédiate, montée 1 palier / 5 s | Ladder 8000/4000/2500/1500/1000 kbps ; débit d'abord, résolution ensuite ; fps avant résolution sur contenu écran |
| Sync A/V | `pts_us` de capture commun ; audio du jeu retardé vers la vidéo (D = p95 gigue, 60-200 ms) ; **le vocal n'est jamais retardé** | Comme Discord |
| Chiffrement | XChaCha20-Poly1305 par trame, en-tête clair (32 o vidéo / 24 o audio) = AAD, nonce à octet de domaine (voix 0, vidéo 1, audio jeu 2), `seq` u64 jamais réinitialisé | Une op AEAD par trame ; le serveur route sans pouvoir réécrire ni forger |
| Clé de stream | Générée par le **streamer**. `StreamStarted` (annonce au salon, **sans clé**) distinct de `WatchAccepted { stream_key }` (au seul abonné, après vérif. qu'il est dans le salon vocal du streamer) | La v1 du plan envoyait la clé à tout le salon — corrigé. Niveau 2 (enveloppes X25519 par viewer) possible en S4 |
| Rejoindre en cours | `Watch` → le serveur demande une IDR (≤1/500 ms) → jette les P pour CE viewer jusqu'à l'IDR | ~60-100 ms avant la première image, serveur sans tampon |

## Modèle de threads — explicite (exigence de la revue)

Le point où ce chantier peut casser l'existant : la GUI a UN runtime tokio
`current_thread` qui porte le contrôle ET la pompe de datagrammes voix, et la
boucle de repeint est plafonnée par `request_repaint_after(50 ms)` → 20 fps.

**Streamer** :
- *Thread capture* (windows-capture) : `on_frame_arrived` → pousse le buffer
  BGRA vers le thread encodeur (canal borné à 1, on jette si plein = skip).
- *Thread encodeur* (std) : BGRA→I420 (SIMD) → openh264 → chiffrement →
  `mpsc(2)` vers la tâche d'émission (politique : jeter la plus ancienne).
- *Tâche d'émission* (runtime réseau) : possède la table `seq → SendStream`
  des trames en vol ; `open_uni` + `set_priority` + `write_all` par sous-tâche
  (`FuturesUnordered`) ; au passage d'une IDR : `reset(RESET_STALE)` de masse.
  **L'interface n'est PAS une closure type `DatagramSend`** (un fire-and-forget
  perdrait la contre-pression et rendrait le reset impossible).

**Viewer** :
- *Tâches réseau* (runtime existant) : `accept_uni` + `read_to_end` (I/O pur),
  chiffré transmis par canal std au…
- *Thread décodeur* (std, calque de `voice_feed`) : déchiffre → réordonne par
  `seq` → openh264 decode → YUV→RGB (SIMD) → dépose la `ColorImage` dans un
  `Arc<Mutex<…>>` (pool de 2-3 images réutilisées, pas d'allocation 8 Mo/frame)
  → **`ctx.request_repaint()`** (seul moyen de dépasser le plafond de 20 fps).
- *Thread UI* : prend l'image, `TextureHandle::set`, peint. Compteur de frames
  **réellement peintes** dans les stats.

**Serveur** : tâche d'ingestion par streamer (permis de sémaphore acquis
**avant** de reboucler sur `accept_uni`), tâche de diffusion par viewer.

## Cycle de vie et cas limites (exigence de la revue)

- `end_stream(stream_id)` : appelée depuis `StopStream`, `LeaveVoice` du
  streamer, `disconnect`, et l'échec d'ingestion. `drop_viewer(user_id)` :
  depuis `Unwatch`, `LeaveVoice` du viewer, `disconnect`.
- **Un stream actif max par utilisateur** ; `StartStream` répété = idempotent
  (renvoie le `stream_id` existant). **2 streams max par salon** en v1.
- **Aperçu local du streamer** : depuis le chemin de capture (jamais un
  aller-retour serveur). L'encodeur tourne dès `StartStream` ; zéro viewer =
  pas d'émission réseau (mais l'aperçu vit).
- **Changement de dimensions** (resize fenêtre, jeu qui passe en fenêtré,
  moniteur débranché) : événement de premier plan dès S1a — dimensions
  arrondies aux paires (crop), encodeur recréé, IDR forcée,
  `StreamMetaChanged`, texture et décodeur réinitialisés côté viewer ;
  `on_closed()` → `StopStream` propre + message UI.
- `ConnectedUser.streaming: Option<u32>` pour alimenter le roster.

## Durcissement de l'ingestion (exigence de la revue)

- `max_concurrent_uni_streams(256)` des deux côtés (défaut quinn : 100 —
  plafonnerait le relais).
- Flux entrant d'un compte **sans stream actif** → `stop_sending` immédiat.
- `timeout(1 s)` autour de chaque `read_to_end` ; trame ≤ 4 Mio.
- Limite de débit d'ingestion : 2 × `meta.kbps` (plafond dur 16 Mbps) et
  ≤ 90 trames/s.
- Plafond mémoire global du relais : 32 Mio — **en S1b**, pas après.

## Jalons (redécoupés par la revue)

### S0 — Correctifs transport & sécurité ✅ (livré le 16/08/2026)
1. `datagram_send_buffer_size(32 Kio)` — le défaut d'1 Mio peut mettre
   **2 minutes de voix** en file sous congestion (bufferbloat).
2. `receive_window(16 Mio)` — le défaut est ILLIMITÉ : un compte authentifié
   peut faire tamponner ~250 Mo au serveur sans qu'il accepte un seul flux.
   **Correctif de sécurité actif, pas une préparation.**
3. `set_priority(+10)` sur le flux de contrôle, des deux côtés.
4. `max_concurrent_uni_streams(256)` des deux côtés.

### S0.5 — Porte de build ✅ GO (livré le 16/08/2026 — openh264 compile en
release + crt-static, aller-retour encode/décode vert, binaire sans CRT
dynamique ; nasm ajouté à la CI ; ⚠ nasm absent en local → encodage ~3× plus
lent en dev, `winget install nasm` recommandé avant S1a)
`openh264` feature `source` dans un crate d'essai : compile en release +
crt-static (le C++ d'openh264 doit passer l'étape dumpbin anti-CRT-dynamique
de la CI), **nasm dans le workflow** (`ilammy/setup-nasm`) — sans nasm,
l'encodage est 3× plus lent, silencieusement. Log au démarrage si le mode
accéléré est absent. Si cette porte casse : on revoit le codec AVANT d'avoir
investi trois sessions.

### S1a — Boucle locale ✅ (livré le 16/08/2026 — mesures sur la machine de
dev : 1920×1080, 26,3 fps capturés = encodés = décodés = peints, **0 sautée**,
conv 1,0 ms + enc 10,2 ms (nasm) + déc 3,2 ms = 14,4 ms/trame ; bouton
« Se voir (test local) » dans ⚙ → 🧪 labo vidéo ; reste à observer pendant
une partie réelle — à faire par l'utilisateur)
Capture WGC → BGRA→I420 → encode → decode → affichage egui **dans le même
processus**. Bouton de test caché : « se voir soi-même », avec
instrumentation par étage (fps capturés / encodés / décodés / **peints**,
ms/frame, débit encodé). Le resize et le plafond de repeint se règlent ici.
**Validation** : 1080p30 affichés (compteur de frames peintes) pendant qu'un
jeu tourne, resize de la fenêtre capturée sans crash ni image cassée.

### S1b — Ça passe sur le fil ✅ (0.1.17)
Protocole (`KF`, `nonce_for_media`, StreamStart/Watch/WatchAccepted/…,
`StreamMeta`, `Member.streaming`) ; serveur (table des streams, ingestion
durcie, **tâche par viewer + `mpsc(2)` + needs_idr**, plafond 32 Mio, cycle
de vie complet) ; client (émission chiffrée, viewer en fenêtre flottante de
la fenêtre principale).
Écarts assumés sur le plan : `Welcome.features` écarté (le groupe met à
jour en bloc, les vieux clients ne comprennent pas les nouveaux messages) ;
l'émission est séquentielle sur un canal borné à 2 (trame jetée → IDR
forcée) — **complétée en 0.1.26 par la table de trames en vol avec
`RESET_STREAM`** (voir S3) après un retour du terrain ; pas d'horodatage incrusté (le
`pts_us` transite, l'affichage de latence ira dans l'overlay S2).
**Validation chiffrée — reste à faire sur le terrain** : 1 streamer +
2 viewers en LAN, latence < 150 ms ; gigue vocale p95 avant / pendant :
dégradation < 10 ms ; « le streamer tue son client → les viewers reçoivent
`StreamStopped` en < 1 s ».

### S2 — Multi-viewers robuste + UX — en cours
Livré en 0.1.18 : badge « diffuse » cliquable à côté du pseudo ; sélecteur
de source (écran au choix ou fenêtre par titre, curseur ou non) ; réglages
persistants — résolution plafond 1080p/720p/480p par réduction I420 maison
(moitiés exactes puis bilinéaire séparable), 15/30/60 i/s, débit 1-20 Mbit/s,
aperçu débrayable — appliqués à chaud (la capture repart sur le même stream,
la séquence continue, les spectateurs ne voient qu'une IDR de plus) ; stats
instantanées côté streamer, cadence côté spectateur ; arrêt propre quand la
fenêtre diffusée se ferme. `KeyframeNeeded` est limité à 1 par 500 ms côté
relais depuis S1b.
En 0.1.23, sur retour du terrain (« la diffusion ne marche pas pour tout
le monde ») : les options de capture ne se demandent que si le Windows de
la machine les connaît — windows-capture refuse de démarrer sinon, et
l'intervalle minimal entre images n'existe qu'en 24H2 — la cadence étant
tenue par nous ; le journal partagé reçoit les événements de diffusion et
une ligne de stats toutes les dix secondes, plus l'inventaire des cartes
graphiques et l'état de NVENC.
Reste : `StreamDegraded` + clause du quantile, vignettes dans le sélecteur,
fenêtre de visionnage **détachée** + plein écran.
**Validation** : un viewer bridé (limiteur de débit) ne dégrade ni les autres
ni la voix, et récupère par IDR.

### S3 — Réseau réel — entamé
**Livré en 0.1.25 : le son du jeu.** Boucle par processus maison (windows
0.61, `ActivateAudioInterfaceAsync` sur `VAD\Process_Loopback`, mode
EXCLUDE du processus ki-chat — les spectateurs n'entendent pas leurs voix
en retour), float 48 kHz stéréo, Opus stéréo « audio » 96 kbit/s en trames
de 20 ms, en-tête `KA` (24 o, AAD) + XChaCha20 sous la clé du stream
(domaine 2), un datagramme par paquet relayé tel quel par le serveur aux
spectateurs du stream (`Streams::relayer_audio`, 60 pkt/s max, ≤ 1224 o).
Côté spectateur : `ki_voice::jeu::Lecteur` (PLC jusqu'à 5 trames, paquets
en retard jetés) → **mixé en mono dans la sortie du moteur vocal**
(`aux_push`, avance bornée à 300 ms — pas de rééchantillonnage de dérive
encore), donc même volume général, même sourdine, même annulateur d'écho ;
curseur « son du jeu » dans la fenêtre de visionnage. Écarts assumés :
mono (la sortie du moteur est mono ; stéréo = S4), pas de synchronisation
A/V par `pts_us` (transmis, non exploité), pas de tampon de gigue dédié
(l'avance du mixeur en tient lieu), pas de réserve vocale de 4 Kio dans le
tampon datagramme.
**Livré en 0.1.26 : le retard ne s'accumule plus.** Retour du terrain
(0.1.24) : pendant un stream, les spectateurs entendaient une voix
horrible au bout d'une minute, le streamer rien, et ça durait 10–15 s
après la fin. Cause : `send_window` de quinn à 10 Mio par défaut — vers
un spectateur dont le lien ne suit pas la vidéo, dix secondes de trames
périmées s'empilaient, et Cubic remplissait les tampons des routeurs, où
la voix faisait la queue. Correctifs : `send_window(1 Mio)` serveur et
client, BBR des deux côtés, table de trames en vol par spectateur avec
`RESET_STREAM` des périmées à chaque trame clé (+ plafond de 90 en vol),
écriture bornée à 400 ms (au-delà : trame annulée, spectateur remis en
attente de trame clé), et le spectateur saute immédiatement à une trame
clé en attente au lieu d'attendre trente trames derrière un trou.
**Livré en 0.1.29 : la synchronisation image/son par `pts_us`.** Une
origine d'horodatage commune au streamer (`GoLive.origine`, passée à la
boucle vidéo et au son du jeu, qui survit aux relances de capture), le son
daté de sa capture ; chez le spectateur, le fil du son publie l'horodatage
en cours de lecture (trame versée + 20 ms − avance du mixeur, extrapolé
entre deux relevés), le fil de l'image retient chaque image décodée dans
une file jusqu'à cet instant (tolérance 15 ms, file bornée à 12, image
immédiate sans son ou son tari depuis 1,5 s).
**Livré le 2026-09-15 (commit local, après 0.1.38) : le palier de débit.**
Le serveur mesure par spectateur et par seconde les octets acceptés par
sa connexion (fenêtre d'envoi bornée à 1 Mio : accepté ≈ parti) et ses
saturations (écriture hors délai, trame annulée par la borne en vol, file
pleine). Un spectateur saturé → palier juste sous 0,9 × ce qu'il avale,
dans l'échelle {réglage, 8000, 6000, 4000, 2500, 1500, 1000} ; à partir
de quatre spectateurs, c'est le second plus lent qui compte ; cinq
secondes sans saturation → un cran de plus ; plus de spectateur → le
réglage. `Ingest::Ok { ask_idr, palier }` → `ServerMsg::StreamBudget
{ stream_id, kbps }` au streamer ; le client plafonne `kbps` dans ses
réglages effectifs et relance la capture comme pour un changement de
réglages (`rediffuser`), tableau de bord et journal le disent. Fixé par
le test `le_palier_descend_sous_le_spectateur_sature_et_remonte_cran_par_cran`.
**Livré le 2026-09-15 aussi (commit local) : la stéréo chez le spectateur.**
Le mélangeur de sortie du moteur vocal rend des trames stéréo entrelacées
(voix, effets, vidéo au milieu ; le son du jeu garde gauche et droite ; un
rééchantillonneur et un limiteur par canal ; l'AEC reçoit le mélange
ramené en mono) ; les écrivains natif et cpal et la sortie autonome des
vidéos répartissent sur les voies du périphérique (`canal`) ; le lecteur
du son du jeu pousse le stéréo décodé tel quel, `aux_pending` compte en
trames. À écouter en vrai.
**Livré le 2026-09-15 aussi (commit local) : l'encodeur qui se règle tout
seul.** Côté streamer cette fois : `partage::Regulateur` relève une fois
par seconde le temps par trame (conversion + encodage + décodage de
l'aperçu) face au budget d'une trame, et les trames que la capture jette
faute d'encodeur libre (`stats.skipped`) ; cinq secondes de saturation →
un cran plus bas dans `paliers_encodeur(hauteur émise, fps)` — la cadence
à 30 d'abord, puis 1080p, puis 720p, jamais moins —, quinze secondes de
repos, deux minutes de calme → une remontée (deux par diffusion au plus,
une remontée qui sature verrouille le cran). Le cran s'applique dans
`reglages_effectifs` à côté du palier de débit, `rediffuser` relance la
capture, le tableau de bord et le journal le disent. Fixé par deux tests
sans horloge. À valider chez Cheekyyyy (GTX 1080 à 1080p60).
**Livré aussi : la fenêtre de visionnage détachée** (viewport immédiat,
plein écran F11/double-clic/Échap, barre de commandes qui s'efface).
**Livré en 0.1.46 : deux qualités, et la connexion du streamer.** Retour
du terrain : « pour certains ça lag énormément mais la qualité est bien,
pour d'autres la qualité est infâme mais fluide, et ceux qui ont une bonne
fibre, aucun problème ». C'était la limite d'un débit unique : descendu
pour le plus lent, il rendait du 1080p à 1 Mbit/s à tout le monde ;
ignoré (le plus lent ne comptait plus à partir de quatre spectateurs), il
laissait ce dernier geler. Désormais :
- **Une seconde qualité, basse**, encodée à la demande du serveur
  (`StreamBudget.basse`) à partir de la même image I420 pleine taille,
  réduite par un second `Scaler` et encodée par un second encodeur (une
  seconde session NVENC, ou le logiciel), à 30 i/s au plus — sa propre
  séquence, son domaine de nonce (`MEDIA_DOMAIN_VIDEO_BASSE`), son drapeau
  d'en-tête (`MEDIA_FLAG_BASSE`), sa file et sa tâche d'envoi. Échelle
  2500/1500/1000/700/450 kbit/s, la résolution suivant le débit.
- **Le serveur place chaque spectateur** (`Watch.couches`) : qui sature
  sous le plancher de la haute (la moitié du réglage, 2500 au moins) passe
  en basse au lieu de tirer tout le monde vers le bas ; il retente la haute
  au bout de 30 s, puis 60, 120… (480 au plus) s'il échoue ; la haute garde
  le palier commun pour les connexions moyennes, la basse a le sien ; une
  basse demandée qui n'arrive pas en 4 s est abandonnée deux minutes.
  Chez le spectateur, une file par qualité, et la bascule à la trame clé de
  l'autre si elle est plus récente que ce qu'il a lu ; « qualité réduite
  pour ta connexion » s'affiche.
- **La haute suspendue** quand personne ne la regarde (budget 0) : la
  liaison montante du streamer ne porte plus une image que personne ne
  voit ; elle repart d'une trame clé. Un battement serveur (250 ms) prend
  ces décisions même quand rien n'arrive.
- **La connexion du streamer** : trous de séquence, ou retard (arrivée −
  capture) à plus de 200 ms au-dessus de son plancher glissant de deux
  minutes deux secondes de suite → palier sous 0,85 × ce qui arrive (moins
  la basse), remontée d'un cran après 10 s de calme ; `StreamBudget.montant`
  le dit au streamer. Plus de spirale « trame perdue → trame clé → encore
  plus perdues ».
- **La résolution et la cadence suivent le débit** quand le réseau le bride
  (`qualite_pour_debit` : 1080p30 sous 7 Mbit/s, 720p30 sous 3,5, 540p30
  sous 1,5, 480p30 sous 900 kbit/s, 360p30 sous 650) ; échelle prolongée à
  700 et 450 kbit/s.
**Livré en 0.1.50 : le flou à plusieurs, 60 Mbit/s, et qui regarde.**
Retour du terrain : « 20 Mbit/s c'est trop limite, s'il y a plusieurs
personnes sur le stream ça devient flou pour eux, et on ne voit pas qui
nous regarde ». Les diagnostics de Redik_ (2026-09-27) montraient la
cause, côté serveur : la file de deux trames par spectateur débordait à
chaque trame clé (plusieurs fois le poids d'une trame ordinaire à
20 Mbit/s) ; chaque débordement comptait une saturation, le plancher de
la haute (la moitié du réglage) tombait, et tout le monde partait en
basse — les essais de retour échouaient en deux secondes, avec un délai
qui doublait. Désormais :
- **Le retard se juge au temps, pas à la file** : 30 trames de file par
  spectateur, et c'est l'âge d'une trame au moment de l'envoyer qui
  compte (`RETARD_MAX`, 500 ms) — plus vieille, elle est jetée, le
  spectateur attend la prochaine trame clé et une saturation est
  comptée. Une trame clé qui passe n'est plus une saturation.
- **Une saturation se confirme** : un spectateur n'est « saturé » que
  sur deux des trois dernières secondes (`juger`), et pas pendant les
  trois premières secondes après son placement (`GRACE`) ; il ne
  retente la haute que sur trois secondes calmes.
- **Des échelles jusqu'à 60 Mbit/s** : le réglage lui-même, puis
  40/30/20/15/12/10/8/6/4/2,5 Mbit/s… ; le plancher de la haute est la
  moitié du réglage entre 2,5 et 8 Mbit/s (`plancher_haute`), la basse
  monte à 5 Mbit/s (`PALIERS_BASSE`). Curseur 1 à 60 Mbit/s.
  **Plus vrai depuis 0.1.58** (b0ae188, 03/10) : le débit est plafonné à
  20 Mbit/s (`ki_protocol::STREAM_KBPS_MAX`, décision de drion : « on n'a
  pas besoin de plus »). Le curseur va de 1 à 20, le serveur borne ce
  qu'on lui annonce ; les échelles au-dessus de 20 ne servent plus.
- **Qui regarde** : `StreamViewers` (le stream, la liste entière)
  part au salon vocal du streamer une première fois puis à chaque
  changement, et à qui entre dans le salon. Le streamer lit « 3
  spectateurs : a, b, c » dans sa fenêtre de diffusion, le salon voit
  le nombre à côté de l'icône d'écran. Un client d'avant l'ignore.
- **Le débit du serveur au tableau de bord** (`/admin/reseau`) :
  entrant et sortant, courbe sur dix minutes — le sortant, c'est une
  copie de chaque stream par spectateur, de quoi voir quand la liaison
  du serveur devient le plafond.
Fixé par `une_saturation_compte_quand_elle_revient_pas_pour_un_hoquet`
et `le_public_s_annonce_une_fois_puis_a_chaque_changement`.
**Reste** : la validation sur un vrai lien bridé (limiteur de débit chez
un spectateur : il doit passer en basse en quelques secondes, et les
autres garder la haute) ; les vignettes dans le sélecteur.
**Validation** : WAN réel (Jelastic) + pertes simulées : la vidéo s'adapte,
la voix reste parfaite, écart A/V < 100 ms.

### S4 — Perf & options — entamé
**Livré en 0.1.19, avancé sur retour du terrain (« 10 images/s max »)** :
encodage matériel **NVENC** derrière le trait `VideoEncoder` — pas Media
Foundation, et pas le crate `nvidia-video-codec-sdk` (il lie
`nvEncodeAPI.lib`/`nvcuvid.lib` à la compilation et impose CUDA : la CI
n'a ni l'un ni l'autre). À la place : `nvEncodeAPI64.dll` du pilote chargée
au vol, structures du SDK 12.0 (en-têtes MIT de FFmpeg) traduites à la
main avec gardes de taille à la compilation, session Direct3D 11 ouverte
sur l'adaptateur NVIDIA (pas le premier venu — sur un portable c'est
l'iGPU), tampons d'entrée I420 du pilote, P4 « faible latence », CBR à VBV
d'une image, profil Main pour que tout décodeur suive. Choix « Auto /
NVENC / logiciel » dans les réglages, repli logiciel automatique et dit au
journal. Les stats du streamer nomment l'encodeur et distinguent les
trames sautées par la capture, l'encodeur et le réseau — de quoi lire le
prochain goulot.
**Livré en 0.1.51 : la diffusion sur la carte** (`diffusion_gpu.rs`).
Retour du terrain : Pandora (GTX 1050 Ti, Windows 10, VALORANT sur un
écran de 3440×1440) diffusait à 25 Mbit/s mais à 13-20 images par
seconde. Ses diagnostics du 2026-09-27 : zéro trame perdue par le réseau
ou l'encodeur, des milliers « sautées : capture », un encodage de 31 à
39 ms par image en pleine taille et encore 11 à 30 ms en 720p — le
régulateur descendait jusqu'à 720p30 sans jamais tenir la cadence. La
cause : l'ancien chemin rapatriait chaque image (20 Mo) de la carte vers
la mémoire centrale, en attendant que la carte ait fini derrière le jeu,
la convertissait et la réduisait sur un cœur, la renvoyait à la carte, et
NVENC passait par CUDA (deux passes, AQ) — les cœurs du jeu. Désormais,
comme les clips depuis 0.1.47 :
- **Capture, conversion, encodage sur la carte** : un device Direct3D 11
  NVIDIA, la capture Windows.Graphics.Capture prise à l'échéance, le
  processeur vidéo de la carte pour convertir et réduire (en **BT.601**,
  ce que le décodeur openh264 des spectateurs reconvertit — mesuré : un
  rouge pur sort à Y 82, Cb 90, Cr 240), NVENC sur la texture. Seul le
  flux H.264 remonte. La taille émise est fixée à l'ouverture : une
  fenêtre qui oscille de deux lignes (3440×1438 ↔ 1440 chez Pandora) ne
  relance plus l'encodeur, elle est cadrée dedans.
- **La basse** : une seconde conversion de la même surface, une seconde
  session NVENC, à sa cadence. **La haute** que plus personne ne regarde
  n'est plus encodée du tout.
- **L'aperçu** : une vignette 854×480 au plus, faite par la carte et
  relue sans l'attendre (trois textures en rotation, `DO_NOT_WAIT`), 15
  fois par seconde — au lieu du décodage de tout le flux sur un cœur. Il
  montre l'image capturée plutôt que le flux décodé.
- **NVENC sans CUDA** pour la diffusion aussi (chemin du processeur
  compris) : une passe, sans AQ.
- **Les secours** : pas de carte NVIDIA, capture refusée → l'ancien
  chemin au démarrage ; la carte perdue trois fois en une minute → la
  chaîne prend l'ancien chemin elle-même, sans couper le stream.
- **Les spectateurs** disent désormais, toutes les dix secondes, ce qu'ils
  reçoivent, décodent et affichent, et le temps de décodage : de quoi voir
  si un stream très grand (3440×1440 à 60 i/s) dépasse leur processeur.
Mesuré sur la RTX 3080 de drion : 2,5 à 4 ms d'encodage par image en
1080p, 0,2 ms de conversion, aucune image sautée. À valider chez Pandora.
Reste : shader YUV (`PaintCallback`) et décodage matériel chez le
spectateur pour les très grandes images, intra-refresh (supprime les pics
d'IDR), enveloppes X25519 (niveau 2), qualité manuelle par viewer,
AMD/Intel (AMF / QuickSync) si des joueurs sans NVIDIA le demandent.

## Risques et parades

| Risque | Parade |
|---|---|
| Jeu plein écran exclusif capturé noir | Fallback capture moniteur (un clic) |
| CPU streamer saturé (jeu + encode) | `skip_frames`, canal capture→encode borné à 1, ladder, S4 matériel |
| IDR 200 Ko = 200 ms sur le fil | Taille d'IDR plafonnée, GOP 2 s, IDR à la demande ; intra-refresh S4 |
| 8 Mbps × 10 viewers = 80 Mbps sortants serveur | Documenté déploiement ; ladder ; plafond streams/salon |
| Windows 10 : bordure jaune, pas de process-loopback (<2004) | Assumé + affiché ; fallback loopback global avec avertissement |
| Deux streamers, priorités croisées | Priorité par-stream relative (même base), test unitaire de saturation |

## Écarté volontairement

Fragmentation sur datagrammes, flux par GOP (MoQ — `group_id` conservé en
en-tête pour garder la porte ouverte), flux long unique, SVC, NACK
applicatifs, tampon de GOP serveur, 1080p60 en ladder automatique. (Le
simulcast à deux qualités, écarté en v1, est venu en 0.1.46 : le terrain
l'a demandé.)
