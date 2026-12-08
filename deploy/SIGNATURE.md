# Signer les mises à jour

L'application **remplace son propre exécutable**. Jusqu'à la mise en place
décrite ici, la seule garantie d'intégrité était TLS jusqu'à GitHub : quiconque
obtenait le droit de publier une release — compte compromis, jeton d'action
fuité, actif remplacé après coup — exécutait du code arbitraire sur les
machines de tout le monde. Le contrôle de taille qui existait n'attrape qu'un
téléchargement tronqué, pas un binaire hostile.

Une signature Ed25519 ferme cette porte. La clé **privée** ne quitte jamais ta
machine et le coffre de GitHub ; la **publique** est gravée dans le binaire déjà
installé chez les gens. Un attaquant qui contrôle les releases ne peut alors
plus signer : il ne peut que faire échouer la mise à jour, ce qui se voit.

## État actuel

**Armé depuis la version 0.1.12.** Le secret `RELEASE_SIGNING_KEY` est déposé
dans le dépôt, la clé publique correspondante est gravée dans
`crates/client-gui/src/update.rs`, et chaque release publie `ki-chat.exe.sig`
à côté de l'exécutable.

À partir de 0.1.12, un client refuse d'installer une mise à jour qu'il ne peut
pas vérifier, et le dit. Les installations plus anciennes (0.1.11 et avant) ne
portent pas la clé : elles continuent d'installer sans vérifier, jusqu'à ce
qu'elles passent en 0.1.12.

À partir de 0.1.52, chaque actif est aussi accompagné d'un **manifeste signé**
(`ki-chat.exe.manifeste` et sa `.sig`) : plateforme, version et empreinte
SHA-256. Un client 0.1.52 ne se met à jour qu'avec lui — une ancienne version
signée resservie sous une étiquette neuve, ou l'archive macOS renommée en
`ki-chat.exe`, passaient la vérification de la seule signature.

## Où la signature a lieu

Dans son propre travail de `release.yml` (`signature`), sur un coureur Linux
qui ne compile que le signeur — le crate `crates/signer`, une poignée de
crates de cryptographie, même `Cargo.lock` que le client qui vérifie — sans
cache. Les travaux qui compilent l'application (un millier de crates, leurs
scripts de build, un cache restauré) ne voient plus la clé. Le signeur refuse
de signer si la clé privée ne correspond pas à la clé publique gravée dans le
client (`--cle-attendue`) : une release que personne ne pourrait installer ne
sort pas.

**Ce qui est signé est ce que le travail Windows a compilé, et rien
d'autre.** Chaque travail de compilation annonce l'empreinte SHA-256 de ce
qu'il dépose (une sortie de travail, qu'un autre travail ne peut pas
réécrire) ; la signature et la publication ne prennent chaque artefact que
par son nom, et vérifient son empreinte avant d'y toucher. Un outil piégé
dans le travail Android ou macOS ne peut donc ni faire signer son propre
`ki-chat.exe`, ni glisser un installeur dans la release. Le signeur est
compilé avant que la clé n'entre dans l'environnement, et la clé ne sert que
sur un tag `v*` : un essai lancé à la main sort sans signature.

Ce travail tourne dans l'**environnement `release`**. À régler une fois, dans
*Settings* → *Environments* → `release` (GitHub le crée au premier passage) :

- **Required reviewers** : toi. Chaque signature attend alors ton accord —
  un jeton d'action volé ne suffit plus à signer.
- **Deployment branches and tags** : *Selected*, règle `v*` sur les tags.
  Un `workflow_dispatch` sur une branche quelconque ne signe plus rien.
- Déplace le secret `RELEASE_SIGNING_KEY` des secrets du dépôt vers ceux de
  l'environnement : seul ce travail peut alors le lire.

> **La clé privée ne se retrouve pas.** Perdue, il faudrait graver une nouvelle
> clé publique dans le client — donc publier une version que les installations
> existantes refuseraient de vérifier, et qu'elles n'installeraient donc
> jamais. Sauvegarde-la comme tu sauvegardes `data/quic-key.der`.

## Comment cela a été mis en place

Pour mémoire, et pour le jour où il faudra recommencer sur un autre dépôt.

### 1. Fabriquer la clé privée

Sur ta machine, hors du dépôt. En PowerShell, sans outil externe — c'est le
générateur cryptographique de Windows, celui qui sert à TLS :

```powershell
$b = New-Object byte[] 32
(New-Object System.Security.Cryptography.RNGCryptoServiceProvider).GetBytes($b)
(($b | ForEach-Object { $_.ToString('x2') }) -join '') |
  Set-Content "$env:USERPROFILE\ki-release.key" -Encoding ascii -NoNewline
```

Avec `openssl` sous la main, `openssl rand -hex 32` fait la même chose. Il
n'est pas dans le `PATH` de `cmd.exe` sur une installation Git pour Windows
ordinaire — d'où la variante ci-dessus.

### 2. La déposer dans GitHub

*Settings* → *Secrets and variables* → *Actions* → *New repository secret* :

| Nom | Contenu |
| :--- | :--- |
| `RELEASE_SIGNING_KEY` | le contenu de `ki-release.key` (64 caractères hexadécimaux) |

### 3. Graver la clé publique dans le client

Le signeur imprime la clé publique à chaque exécution — inutile de la dériver à
la main. En local :

```powershell
$env:SIGNING_KEY = (Get-Content "$env:USERPROFILE\ki-release.key" -Raw).Trim()
cargo run -p ki-signer -- Cargo.toml "$env:TEMP\essai.sig"
```

Relève la ligne `clé publique : …` et colle-la dans
`crates/client-gui/src/update.rs` :

```rust
const RELEASE_PUBKEY_HEX: &str = "collée ici";
```

**L'ordre compte.** Le secret doit être dans GitHub *avant* de publier la
version qui porte la clé publique : dans le cas contraire, on livre des clients
qui exigent une signature que la chaîne ne produit pas encore, et ils refusent
alors toutes les mises à jour suivantes — y compris celle qui corrigerait le
problème.

## Ce qui se passe ensuite

- Chaque release porte `ki-chat.exe`, `ki-chat.exe.sig`, et le manifeste
  signé `ki-chat.exe.manifeste` (+ `.sig`) ; de même pour l'archive macOS.
- Le client télécharge le tout, vérifie, et n'installe que si ça correspond.
- Une signature absente ou fausse fait échouer la mise à jour avec un message
  explicite, sans rien remplacer.

## Ce que ça ne protège pas

- **L'installation initiale.** `ki-chat-setup.exe` est téléchargé à la main
  depuis GitHub : c'est TLS et rien d'autre. Un certificat de signature de code
  Windows y répondrait, mais il coûte quelques centaines d'euros par an et
  supprimerait au passage l'avertissement SmartScreen.
- **Le serveur.** L'image Docker se vérifie par son étiquette et son empreinte
  de registre, ce qui est un autre sujet.

## Le catalogue des modules

Les modules sont les programmes que les membres d'un serveur ki-chat
installent en un clic, dans **Réglages → Modules** : RustDesk d'abord. Le
catalogue dit lesquels, dans quelle version, où les télécharger, et quelle
empreinte ils doivent avoir. Le format est décrit dans
[`crates/modules/src/lib.rs`](../crates/modules/src/lib.rs).

### Deux verrous

1. **La signature** : le workflow « catalogue » (`.github/workflows/catalogue.yml`)
   signe `catalogue.txt` avec la clé des releases, après ton accord dans
   l'environnement `release`.
2. **La publication** : c'est toi, propriétaire du serveur, qui donnes le
   catalogue signé à ton serveur, depuis ki-chat. Le serveur ne sert que ça.

Un GitHub piraté peut faire signer un catalogue, il ne peut pas le publier
sur ton serveur. Un serveur piraté peut servir ce qu'il veut, aucun ki-chat
ne l'acceptera sans la signature. Et chaque serveur a son propre catalogue :
un autre serveur, pour un autre projet, peut proposer d'autres modules.

Chaque ki-chat vérifie encore, lui-même : la signature du catalogue avec la
clé gravée dans son binaire, une série jamais plus basse que la dernière vue
sur ce serveur, puis la taille et l'empreinte de chaque fichier téléchargé.

### Publier une nouvelle version d'un module

1. Dans `catalogue.txt`, monter la `serie` d'un cran, changer `version` et
   `url`.
2. Remplir la taille et l'empreinte depuis le fichier publié :
   `python deploy/modules/verifier-catalogue.py --remplir`, puis **relire**
   (pour RustDesk, comparer avec l'empreinte que GitHub affiche à côté de
   l'actif). Laisser passer quelques jours après une sortie : les antivirus
   signalent souvent à tort ce genre d'outil juste après.
3. Commiter, puis poser et pousser le tag `modules-<série>` :
   `git tag modules-2` puis `git push origin modules-2`.
4. Sur GitHub, approuver le travail « signer » du workflow « catalogue ».
5. Télécharger `catalogue.txt` et `catalogue.txt.sig` depuis la pré-version
   « Catalogue des modules, série N », dans le même dossier.
6. Dans ki-chat : **Administration → Modules → Choisir un catalogue signé**,
   relire la liste (chaque adresse est affichée), **Publier sur ce serveur**.

Les membres reçoivent le catalogue à leur connexion suivante. Ceux qui ont
le module installé se voient proposer la nouvelle version ; un refus vaut
pour cette version.

Pour retirer un module, ou revenir à une version d'avant pour tout le
monde : publier une série plus haute qui l'enlève, ou qui donne l'ancienne
version. Pour tout retirer : une série plus haute sans aucun bloc `module`.

### Le pack KI pour Horizon

Le module `horizon-ki` n'est pas un programme : c'est `pack-ki.txt`, la
liste des mods du serveur Minecraft, chacun avec sa taille et son
empreinte. Le catalogue signe le pack, le pack signe ainsi chaque mod.

Le pack vit dans son dépôt, `git.baws.fun/Drion/ki-pack-horizon` : tous
les `.hmod` de `mods/` sont installés chez tous, et `jeu.txt` donne la
version du jeu, l'instance et le serveur.

1. Poser dans `mods/` les `.hmod` compilés pour la version du jeu du
   serveur (ajouter un mod = y déposer son fichier) ; ajuster `jeu.txt`.
2. Fabriquer le pack, puis le **relire** :
   `python deploy/modules/pack-horizon.py <dépôt> <version>
   --catalogue deploy/modules/catalogue.txt`. La version (en date, par
   exemple `2026.12.6`) monte à chaque changement ; le script écrit
   `pack-ki.txt` et remplit le bloc `horizon-ki` du catalogue.
3. Commiter et pousser le dépôt du pack, puis poser et pousser le tag
   `<version>` : les adresses du pack et des mods pointent sur ce tag.
4. Faire comme pour un autre module : `verifier-catalogue.py`, puis le tag
   `modules-<série>`.

`verifier-catalogue.py` télécharge aussi chaque mod du pack : un mod qui ne
correspond pas empêche la signature.

### À régler une fois sur GitHub

Dans *Settings* → *Environments* → `release` → *Deployment branches and
tags* : ajouter la règle `modules-*` sur les tags, à côté de `v*`. Sans
elle, le travail de signature est refusé.
