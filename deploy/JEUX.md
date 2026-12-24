# Publier un jeu dans la page « Jeux »

La page « Jeux » de ki-chat montre les jeux d'**une liste signée**, `jeux.txt`,
lue sur un dépôt GitHub public. Ajouter un jeu ou en publier une nouvelle
version, c'est remplacer ce fichier : ni nouveau ki-chat, ni nouveau serveur.

ki-chat lit la liste à son ouverture, à l'ouverture de la page, puis toutes les
six heures. GitHub garde l'ancienne jusqu'à cinq minutes.

## Une seule fois : la clé des jeux

Elle ne signe que des listes de jeux. Ce n'est **pas** la clé des versions de
ki-chat, qui ne quitte pas GitHub ([SIGNATURE.md](SIGNATURE.md)).

```bash
cargo run --release -p ki-signer -- --creer-cle-jeux "D:\Clés\jeux.cle"
```

Le signeur écrit la clé privée dans ce fichier, dit où, et n'affiche que la clé
publique. Il refuse d'écraser un fichier, et d'écrire dans un dépôt git.

- Copie le fichier en lieu sûr. Perdu, il faut une nouvelle clé, donc un nouveau
  ki-chat pour tout le monde.
- Colle la clé **publique** dans `CLE_JEUX_HEX` (`crates/modules/src/jeux.rs`) et
  publie cette version de ki-chat. Tant que la constante est vide, la page dit
  qu'il n'y a pas encore de jeux et ne demande rien à Internet.

Dans le dépôt des jeux, un fichier `.gitattributes` d'une ligne empêche git de
changer les fins de ligne de la liste, ce qui casserait sa signature :

```text
jeux.txt -text
```

## À chaque version d'un jeu

**1. L'archive.** Un `.zip` qui contient le jeu complet : son programme à la
racine, ses données, ses licences. ki-chat le déballe tel quel dans un dossier à
lui, et le lance depuis ce dossier. Sont refusés, avant d'écrire quoi que ce
soit : un chemin qui sort du dossier, un nom que Windows ne prend pas, deux noms
qui ne diffèrent que par la casse, une archive chiffrée ou ZIP64, plus de 1 Go
ou de 10 000 fichiers déballés, plus de 8 dossiers l'un dans l'autre, un nom de
plus de 120 octets.

**2. L'image**, si tu en as une : un PNG de 1280 × 720 au plus, de 2 Mo au plus,
de préférence en 16/9. Sans image, ki-chat dessine les initiales du jeu.

**3. Une release** du dépôt des jeux, avec ces deux fichiers.

**4. La liste.** Dans un fichier à toi, `liste.txt` :

```text
ki-chat-jeux 1
serie 4

jeu moulins
nom Les Moulins
phrase Fais tourner la roue avant les autres.
description Un paragraphe par ligne, six au plus.
version 2026.12.24
plateforme windows
joueurs 1 4
salon oui
programme Les Moulins.exe
url https://github.com/…/releases/download/…/moulins.zip
taille 41234567
sha256 523ba0efbf62a21739961b62c7daaffb44d3da86139c546b364fd4e1333ed249
image https://github.com/…/releases/download/…/moulins.png 183004 8f43…
nouveaute Ce qui change dans cette version.
```

- `serie` monte à chaque publication. ki-chat refuse une liste plus ancienne
  que la dernière qu'il a lue.
- Les jeux s'affichent dans l'ordre du fichier.
- `salon oui` : le jeu sait jouer à plusieurs, par le serveur de ki-chat.
- `taille` et `sha256` (et ceux de `image` : adresse, taille, empreinte) se
  lisent dans PowerShell : `(Get-Item jeu.zip).Length` et
  `(Get-FileHash jeu.zip).Hash.ToLower()`.

**5. La signature.**

```bash
cargo run --release -p ki-signer -- --signer-jeux liste.txt jeux.txt --cle "D:\Clés\jeux.cle"
```

Le signeur relit la liste comme ki-chat la lira, et refuse d'en signer une qu'il
ne comprend pas, ou dont la série ne monte pas.

**6. La publication.** `jeux.txt` à la racine du dépôt des jeux, sur `main`. Les
archives d'abord, la liste ensuite.

Retirer un jeu de la liste ne l'enlève à personne : ceux qui l'ont peuvent
toujours y jouer seuls.

## Ce que ki-chat demande au programme

```text
<programme> --pseudo NOM                       seul
<programme> --pseudo NOM --heberger-salle -    ouvrir la partie du salon
<programme> --pseudo NOM --rejoindre -         y entrer
```

Le dossier courant est celui du jeu. Dans les deux derniers cas, un code arrive
par l'entrée standard, sur une ligne, puis l'entrée se ferme ; il ne passe jamais
par les options, que les autres programmes du PC peuvent lire. Un code de sortie
autre que 0 veut dire que le jeu s'est arrêté tout seul : ki-chat propose alors de
le relancer.

## Essayer une liste sans la publier

Avec un ki-chat de **développement** seulement (`cargo run`, jamais une version
publiée), une clé jetable et un petit serveur local :

```bash
KI_CLE_JEUX_ESSAI=<clé publique jetable>
KI_LISTE_JEUX_ESSAI=http://127.0.0.1:8000/jeux.txt    # ou le chemin d'un fichier
```

Les adresses de la liste peuvent alors être en `http://127.0.0.1:…`, pour ki-chat
comme pour le signeur, qui lit la même variable `KI_CLE_JEUX_ESSAI`.
