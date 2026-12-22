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


def telecharger(url, garder=False):
    """Taille et empreinte de ce que sert l'adresse, en HTTPS seulement ;
    et son contenu si on le garde (le pack KI d'Horizon, quelques lignes)."""
    if not url.startswith("https://"):
        raise ValueError(f"adresse non chiffrée : {url}")
    requete = urllib.request.Request(url, headers={"User-Agent": AGENT})
    empreinte = hashlib.sha256()
    taille = 0
    garde = bytearray()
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
            if garder and len(garde) <= MAX_PACK:
                garde.extend(morceau)
    return taille, empreinte.hexdigest(), bytes(garde)


# Le pack KI d'Horizon liste ses mods, chacun avec sa taille et son
# empreinte (crates/client-gui/src/horizon.rs) : on les vérifie aussi.
MODULE_PACK = "horizon-ki"
MAX_PACK = 16 * 1024


def verifier_pack(contenu):
    """Le nombre de différences entre les mods annoncés par le pack et ce
    que servent leurs adresses."""
    if len(contenu) > MAX_PACK:
        print("  ERREUR : pack trop gros")
        return 1
    lignes = contenu.decode("utf-8").splitlines()
    if not lignes or lignes[0].strip() != "ki-horizon-pack 1":
        print("  ERREUR : ce n'est pas un pack « ki-horizon-pack 1 »")
        return 1
    fautes = 0
    for ligne in lignes[1:]:
        champs = ligne.split()
        if not champs or champs[0] != "mod":
            continue
        if len(champs) != 6:
            print(f"  ERREUR : ligne de mod mal formée : {ligne}")
            fautes += 1
            continue
        _, ident, version, taille_annoncee, empreinte_annoncee, url = champs
        taille, empreinte, _ = telecharger(url)
        print(f"  mod {ident} {version} : {taille} octets, sha256 {empreinte}")
        if str(taille) != taille_annoncee or empreinte != empreinte_annoncee:
            print(f"  ERREUR : le pack annonce {taille_annoncee} octets, sha256 {empreinte_annoncee}")
            fautes += 1
    return fautes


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
        pack = bloc["module"] == MODULE_PACK
        taille, empreinte, contenu = telecharger(url, garder=pack)
        print(f"  téléchargé : {taille} octets, sha256 {empreinte}")
        if pack:
            fautes += verifier_pack(contenu)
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
        if bloc.get("plateforme") == "windows" and not pack and not url.endswith((".exe", ".zip")):
            print("  attention : un module Windows qui n'est ni un .exe ni le paquet d'un pilote")

    # En remplissant aussi : les mods d'un pack ne se remplissent pas ici,
    # un pack qui ne correspond pas à ses mods se refait (pack-horizon.py).
    if fautes:
        sys.exit(f"{fautes} différence(s) : rien ne sera signé")
    if remplir:
        chemin.write_bytes("".join(lignes).encode("utf-8"))
        print(f"{chemin} : tailles et empreintes écrites — relis avant de pousser")
    else:
        print("tout correspond")


if __name__ == "__main__":
    main()
