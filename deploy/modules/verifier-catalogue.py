"""Vérifie que chaque fichier annoncé par le catalogue des modules est bien
celui qu'on croit : on le télécharge, et sa taille et son empreinte SHA-256
doivent être celles écrites dans le catalogue.

    python deploy/modules/verifier-catalogue.py [catalogue] [--remplir]

Sans argument, le catalogue du dépôt (deploy/modules/catalogue.txt).
--remplir écrit dans le catalogue la taille et l'empreinte de ce qui a été
téléchargé, au lieu de les comparer : pour préparer une nouvelle version.
Relis alors le résultat avant de le pousser : c'est le moment où l'on fait
confiance au fichier.

Le workflow « Catalogue des modules » le lance avant de signer. Sans
dépendance : la bibliothèque standard seule.
"""

import hashlib
import sys
import urllib.request
from pathlib import Path

# La même borne que ki_modules::MAX_TAILLE.
MAX_TAILLE = 512 * 1024 * 1024
AGENT = "ki-chat-catalogue"


def blocs(lignes):
    """Les blocs `module …` du catalogue, chacun avec ses clés et le numéro
    de ligne de chacune (pour --remplir)."""
    tous, courant = [], None
    for i, ligne in enumerate(lignes):
        texte = ligne.rstrip("\r\n")
        if not texte.strip():
            courant = None
            continue
        if texte.startswith("#") or " " not in texte:
            continue
        cle, valeur = texte.split(" ", 1)
        if cle == "module":
            courant = {"module": valeur, "lignes": {}}
            tous.append(courant)
        elif courant is not None:
            courant[cle] = valeur
            courant["lignes"][cle] = i
    return tous


def telecharger(url):
    """Taille et empreinte de ce que sert l'adresse, en HTTPS seulement."""
    if not url.startswith("https://"):
        raise ValueError(f"adresse non chiffrée : {url}")
    requete = urllib.request.Request(url, headers={"User-Agent": AGENT})
    empreinte = hashlib.sha256()
    taille = 0
    with urllib.request.urlopen(requete, timeout=60) as reponse:
        if not reponse.geturl().startswith("https://"):
            raise ValueError(f"redirigé hors de HTTPS : {reponse.geturl()}")
        while True:
            morceau = reponse.read(1 << 16)
            if not morceau:
                break
            taille += len(morceau)
            if taille > MAX_TAILLE:
                raise ValueError("fichier plus gros que la borne des modules")
            empreinte.update(morceau)
    return taille, empreinte.hexdigest()


def main():
    args = [a for a in sys.argv[1:] if a != "--remplir"]
    remplir = "--remplir" in sys.argv[1:]
    chemin = Path(args[0]) if args else Path(__file__).with_name("catalogue.txt")
    brut = chemin.read_bytes().decode("utf-8")
    lignes = brut.splitlines(keepends=True)
    fin = "\r\n" if "\r\n" in brut else "\n"
    if not lignes or lignes[0].rstrip("\r\n") != "ki-chat-modules 1":
        sys.exit(f"{chemin} : ce n'est pas un catalogue de modules")

    fautes = 0
    for bloc in blocs(lignes):
        nom = f"{bloc['module']} {bloc.get('version', '?')} ({bloc.get('plateforme', '?')})"
        url = bloc.get("url")
        if not url:
            sys.exit(f"{nom} : pas d'adresse")
        print(f"{nom} : {url}")
        taille, empreinte = telecharger(url)
        print(f"  téléchargé : {taille} octets, sha256 {empreinte}")
        if remplir:
            for cle, valeur in (("taille", str(taille)), ("sha256", empreinte)):
                if cle in bloc["lignes"]:
                    lignes[bloc["lignes"][cle]] = f"{cle} {valeur}{fin}"
                else:
                    sys.exit(f"{nom} : ajoute une ligne « {cle} » (n'importe quelle valeur) pour que je la remplisse")
            continue
        if bloc.get("taille") != str(taille):
            print(f"  ERREUR : le catalogue annonce {bloc.get('taille')} octets")
            fautes += 1
        if bloc.get("sha256") != empreinte:
            print(f"  ERREUR : le catalogue annonce sha256 {bloc.get('sha256')}")
            fautes += 1
        if bloc.get("plateforme") == "windows" and not url.endswith(".exe"):
            print("  attention : un module Windows qui n'est pas un .exe")

    if remplir:
        chemin.write_bytes("".join(lignes).encode("utf-8"))
        print(f"{chemin} : tailles et empreintes écrites — relis avant de pousser")
    elif fautes:
        sys.exit(f"{fautes} différence(s) : rien ne sera signé")
    else:
        print("tout correspond")


if __name__ == "__main__":
    main()
