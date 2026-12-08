"""Fabrique le pack KI pour Horizon (pack-ki.txt) à partir des mods compilés.

    python deploy/modules/pack-horizon.py --horizon <version du jeu> \
        --base <adresse où les mods seront publiés> \
        [--instance "KI · Horizon"] [--serveur "mc.baws.fun baws"] \
        mod1.hmod mod2.hmod … > pack-ki.txt

L'identifiant et la version de chaque mod sont lus dans son
horizon-mod.toml ; sa taille et son empreinte SHA-256 sont calculées ici.
Son adresse : <base>/<nom du fichier>. Le pack sort sur la sortie standard.

Relis-le avant de le publier : le catalogue signe le pack par sa taille et
son empreinte, et le pack signe ainsi chaque mod. Les mods d'un client
Horizon sont compilés pour une version exacte du jeu : --horizon doit être
celle pour laquelle ils l'ont été (celle du serveur).

Les mêmes règles que ki-chat (crates/client-gui/src/horizon.rs) : un pack
qu'il refuserait n'est pas écrit. Sans dépendance : la bibliothèque
standard seule (Python 3.11 au moins, pour tomllib).
"""

import argparse
import hashlib
import re
import sys
import tomllib
import zipfile
from pathlib import Path

ENTETE = "ki-horizon-pack 1"
MAX_MODS = 32
MAX_TAILLE_MOD = 64 * 1024 * 1024
ETIQUETTE = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}")
ID_DE_MOD = re.compile(r"[a-z][a-z0-9_]{0,47}")
ADRESSE = re.compile(r"[A-Za-z0-9][A-Za-z0-9.:-]{0,252}")


def nom_lisible(valeur):
    return 0 < len(valeur) <= 48 and not valeur.startswith("-") and valeur.isprintable()


def lire_mod(chemin, base):
    """La ligne `mod …` d'un fichier .hmod."""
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
    if chemin.stem != ident:
        print(f"attention : {chemin.name} contient le mod {ident}", file=sys.stderr)
    url = f"{base.rstrip('/')}/{chemin.name}"
    if not url.startswith("https://") or len(url) > 512 or not url.isascii() or " " in url:
        sys.exit(f"{url} : adresse refusée (HTTPS, ASCII, sans espace)")
    empreinte = hashlib.sha256(octets).hexdigest()
    return ident, f"mod {ident} {version} {len(octets)} {empreinte} {url}"


def main():
    parser = argparse.ArgumentParser(description="Fabrique le pack KI pour Horizon.")
    parser.add_argument("--horizon", required=True, help="la version du jeu, telle que le lanceur la nomme")
    parser.add_argument("--base", required=True, help="l'adresse HTTPS où les mods seront publiés")
    parser.add_argument("--instance", default="KI · Horizon", help="le nom de l'instance dédiée")
    parser.add_argument("--serveur", default="mc.baws.fun baws", help="« adresse nom » du serveur à mettre dans la liste")
    parser.add_argument("mods", nargs="+", type=Path)
    args = parser.parse_args()

    if not ETIQUETTE.fullmatch(args.horizon):
        sys.exit(f"version du jeu « {args.horizon} » refusée")
    if not nom_lisible(args.instance):
        sys.exit(f"nom d'instance « {args.instance} » refusé")
    adresse, _, nom = args.serveur.partition(" ")
    nom = nom.strip() or "ki-chat"
    if not ADRESSE.fullmatch(adresse) or not nom_lisible(nom):
        sys.exit(f"serveur « {args.serveur} » refusé")
    if len(args.mods) > MAX_MODS:
        sys.exit(f"plus de {MAX_MODS} mods")

    lignes = [ENTETE, f"horizon {args.horizon}", f"instance {args.instance}", f"serveur {adresse} {nom}"]
    vus = set()
    for chemin in args.mods:
        ident, ligne = lire_mod(chemin, args.base)
        if ident in vus:
            sys.exit(f"le mod {ident} est donné deux fois")
        vus.add(ident)
        lignes.append(ligne)
    sys.stdout.buffer.write(("\n".join(lignes) + "\n").encode("utf-8"))


if __name__ == "__main__":
    main()
