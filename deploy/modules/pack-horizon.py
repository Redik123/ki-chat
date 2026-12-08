"""Fabrique le pack KI pour Horizon depuis le dépôt ki-pack-horizon.

    python deploy/modules/pack-horizon.py <dossier du dépôt> <version> \
        [--catalogue deploy/modules/catalogue.txt]

Le dépôt (git.baws.fun/Drion/ki-pack-horizon) tient :

    jeu.txt         la version du jeu, l'instance, le serveur (lignes
                    « horizon … », « instance … », « serveur <adresse> <nom> »)
    mods/*.hmod     TOUS les mods du pack : chacun est installé chez tous

Le script écrit pack-ki.txt à la racine du dépôt : l'en-tête, jeu.txt, puis
une ligne par mod, avec son identifiant et sa version lus dans son
horizon-mod.toml, sa taille et son empreinte SHA-256. L'adresse de chaque mod
est celle du fichier dans le dépôt, au tag <version> :
<dépôt>/raw/tag/<version>/mods/<fichier>.

Avec --catalogue, il remplit aussi le bloc `module horizon-ki` du catalogue
(version, adresse de pack-ki.txt au tag, taille, empreinte), ou l'ajoute.

Ensuite : relire pack-ki.txt, commiter et pousser le dépôt, poser et pousser
le tag <version> ; puis le catalogue, comme pour un autre module
(deploy/SIGNATURE.md). Les mods d'un client Horizon sont compilés pour une
version exacte du jeu : celle de jeu.txt, celle du serveur.

Les mêmes règles que ki-chat (crates/client-gui/src/horizon.rs) : un pack
qu'il refuserait n'est pas écrit. Sans dépendance : la bibliothèque standard
seule (Python 3.11 au moins, pour tomllib).
"""

import argparse
import hashlib
import re
import sys
import tomllib
import zipfile
from pathlib import Path

ENTETE = "ki-horizon-pack 1"
MODULE = "horizon-ki"
DEPOT = "https://git.baws.fun/Drion/ki-pack-horizon"
MAX_MODS = 32
MAX_TAILLE_MOD = 64 * 1024 * 1024
MAX_PACK = 16 * 1024
ETIQUETTE = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}")
# La version du pack, telle que le catalogue l'accepte (un chiffre d'abord).
VERSION = re.compile(r"[0-9][A-Za-z0-9.+-]{0,31}")
ID_DE_MOD = re.compile(r"[a-z][a-z0-9_]{0,47}")
ADRESSE = re.compile(r"[A-Za-z0-9][A-Za-z0-9.:-]{0,252}")


def nom_lisible(valeur):
    return 0 < len(valeur) <= 48 and not valeur.startswith("-") and valeur.isprintable()


def lire_jeu(chemin):
    """Les lignes `horizon`, `instance` et `serveur` de jeu.txt, vérifiées."""
    lu = {}
    for ligne in chemin.read_text(encoding="utf-8").splitlines():
        ligne = ligne.strip()
        if not ligne or ligne.startswith("#"):
            continue
        cle, _, valeur = ligne.partition(" ")
        valeur = valeur.strip()
        if cle in lu or cle not in ("horizon", "instance", "serveur"):
            sys.exit(f"{chemin} : « {cle} » inconnu ou en double")
        lu[cle] = valeur
    if not ETIQUETTE.fullmatch(lu.get("horizon", "")):
        sys.exit(f"{chemin} : la ligne « horizon <version du jeu> » manque ou est mal formée")
    if not nom_lisible(lu.get("instance", "")):
        sys.exit(f"{chemin} : la ligne « instance <nom> » manque ou est mal formée")
    lignes = [f"horizon {lu['horizon']}", f"instance {lu['instance']}"]
    if "serveur" in lu:
        adresse, _, nom = lu["serveur"].partition(" ")
        nom = nom.strip() or "ki-chat"
        if not ADRESSE.fullmatch(adresse) or not nom_lisible(nom):
            sys.exit(f"{chemin} : serveur « {lu['serveur']} » mal formé")
        lignes.append(f"serveur {adresse} {nom}")
    return lignes


def ligne_de_mod(chemin, base):
    """La ligne `mod …` d'un fichier .hmod, et son identifiant."""
    octets = chemin.read_bytes()
    if not octets.startswith(b"PK\x03\x04"):
        sys.exit(f"{chemin} : ce n'est pas un mod Horizon (une archive .hmod)")
    if not 0 < len(octets) <= MAX_TAILLE_MOD:
        sys.exit(f"{chemin} : {len(octets)} octets, hors des bornes du pack")
    with zipfile.ZipFile(chemin) as archive:
        manifeste = tomllib.loads(archive.read("horizon-mod.toml").decode("utf-8"))
    ident, version = manifeste.get("id", ""), manifeste.get("version", "")
    if not ID_DE_MOD.fullmatch(ident):
        sys.exit(f"{chemin} : identifiant « {ident} » refusé (minuscules, chiffres, _)")
    if not ETIQUETTE.fullmatch(version):
        sys.exit(f"{chemin} : version « {version} » refusée")
    if manifeste.get("side", "client") == "server":
        sys.exit(f"{chemin} : {ident} est un mod du serveur, pas des joueurs")
    url = f"{base}/{chemin.name}"
    if len(url) > 512 or not url.isascii() or " " in url:
        sys.exit(f"{url} : adresse refusée (ASCII, sans espace, 512 caractères au plus)")
    empreinte = hashlib.sha256(octets).hexdigest()
    return ident, f"mod {ident} {version} {len(octets)} {empreinte} {url}"


def remplir_catalogue(chemin, version, url, taille, empreinte):
    """Le bloc `module horizon-ki` du catalogue : remplacé, ou ajouté."""
    brut = chemin.read_bytes().decode("utf-8")
    fin = "\r\n" if "\r\n" in brut else "\n"
    lignes = brut.splitlines()
    bloc = [
        f"module {MODULE}",
        "plateforme windows",
        f"version {version}",
        f"url {url}",
        f"taille {taille}",
        f"sha256 {empreinte}",
    ]
    if f"module {MODULE}" in lignes:
        debut = lignes.index(f"module {MODULE}")
        fin_bloc = debut
        while fin_bloc < len(lignes) and lignes[fin_bloc].strip():
            fin_bloc += 1
        lignes[debut:fin_bloc] = bloc
    else:
        lignes += [
            "",
            "# Le pack KI pour Horizon : les mods du serveur Minecraft du groupe",
            "# (git.baws.fun/Drion/ki-pack-horizon), fabriqué par pack-horizon.py.",
        ] + bloc
    chemin.write_bytes((fin.join(lignes) + fin).encode("utf-8"))


def main():
    parser = argparse.ArgumentParser(description="Fabrique le pack KI pour Horizon depuis son dépôt.")
    parser.add_argument("depot", type=Path, help="le dossier du dépôt ki-pack-horizon")
    parser.add_argument("version", help="la version du pack, qui sera aussi son tag (ex. 2026.12.6)")
    parser.add_argument("--catalogue", type=Path, help="remplir le bloc horizon-ki de ce catalogue")
    parser.add_argument("--adresse", default=DEPOT, help=f"l'adresse du dépôt (par défaut {DEPOT})")
    args = parser.parse_args()

    if not VERSION.fullmatch(args.version) or ".." in args.version:
        sys.exit(f"version « {args.version} » refusée (un chiffre d'abord, puis lettres, chiffres, . + -)")
    if not args.adresse.startswith("https://"):
        sys.exit("le dépôt doit être servi en HTTPS")
    racine = f"{args.adresse.rstrip('/')}/raw/tag/{args.version}"

    mods = sorted((args.depot / "mods").glob("*.hmod"))
    if not mods:
        sys.exit(f"aucun .hmod dans {args.depot / 'mods'}")
    if len(mods) > MAX_MODS:
        sys.exit(f"{len(mods)} mods : le pack en prend {MAX_MODS} au plus")

    lignes = [ENTETE] + lire_jeu(args.depot / "jeu.txt")
    vus = set()
    for chemin in mods:
        ident, ligne = ligne_de_mod(chemin, f"{racine}/mods")
        if ident in vus:
            sys.exit(f"le mod {ident} est là deux fois")
        vus.add(ident)
        lignes.append(ligne)
        print(ligne.split(" https://")[0])

    contenu = ("\n".join(lignes) + "\n").encode("utf-8")
    if len(contenu) > MAX_PACK:
        sys.exit(f"pack de {len(contenu)} octets, au-delà de {MAX_PACK}")
    (args.depot / "pack-ki.txt").write_bytes(contenu)
    taille, empreinte = len(contenu), hashlib.sha256(contenu).hexdigest()
    url = f"{racine}/pack-ki.txt"
    print(f"pack-ki.txt : {len(mods)} mods, {taille} octets, sha256 {empreinte}")
    print(f"adresse une fois le tag {args.version} poussé : {url}")
    if args.catalogue:
        remplir_catalogue(args.catalogue, args.version, url, taille, empreinte)
        print(f"{args.catalogue} : bloc {MODULE} rempli — relis-le")


if __name__ == "__main__":
    main()
