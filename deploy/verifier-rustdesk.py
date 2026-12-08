"""Vérifie le serveur RustDesk du groupe (hbbs + hbbr) depuis l'extérieur.

    python deploy/verifier-rustdesk.py <hôte> [clé publique]

À lancer après chaque déploiement ou montée de version de
deploy/rustdesk-server-stack.yml. La clé se lit dans le journal :
`docker logs rustdesk-hbbs | grep Key` (et la même chez rustdesk-hbbr).

Sans la clé : ports joignables, enregistrement UDP, et refus d'une clé
fausse par hbbs (21116) et par hbbr (21117).
Avec la clé : en plus, la bonne clé est acceptée des deux côtés, et le
relais met en relation deux connexions et fait passer des octets.

Protocole lu dans hbb_common (protos/rendezvous.proto, src/bytes_codec.rs)
et rustdesk-server (relay_server.rs, rendezvous_server.rs) : en TCP, des
trames à en-tête de longueur (1 à 4 octets, petit-boutiste, longueur << 2,
2 bits bas = taille de l'en-tête - 1) ; en UDP, du protobuf brut.
"""
import os
import socket
import sys
import time

# --- protobuf minimal -------------------------------------------------------


def varint(n):
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def champ_octets(numero, valeur):
    if isinstance(valeur, str):
        valeur = valeur.encode()
    return varint(numero << 3 | 2) + varint(len(valeur)) + valeur


def champ_entier(numero, valeur):
    return varint(numero << 3 | 0) + varint(valeur)


def lire_varint(data, i):
    n = decalage = 0
    while True:
        b = data[i]
        i += 1
        n |= (b & 0x7F) << decalage
        decalage += 7
        if not b & 0x80:
            return n, i


def decoder(data):
    """{numéro: [valeurs]} : entiers pour le type 0, octets pour le type 2."""
    champs, i = {}, 0
    while i < len(data):
        cle, i = lire_varint(data, i)
        numero, genre = cle >> 3, cle & 7
        if genre == 0:
            valeur, i = lire_varint(data, i)
        elif genre == 2:
            taille, i = lire_varint(data, i)
            valeur, i = data[i:i + taille], i + taille
        elif genre == 5:
            valeur, i = data[i:i + 4], i + 4
        elif genre == 1:
            valeur, i = data[i:i + 8], i + 8
        else:
            raise ValueError(f"type de champ inconnu {genre}")
        champs.setdefault(numero, []).append(valeur)
    return champs


# RendezvousMessage (oneof union)
REGISTER_PEER, REGISTER_PEER_RESPONSE = 6, 7
PUNCH_HOLE_REQUEST, PUNCH_HOLE_RESPONSE = 8, 11
CONFIGURE_UPDATE = 14
REQUEST_RELAY = 18
# PunchHoleResponse.Failure
ECHECS = {0: "ID_NOT_EXIST", 2: "OFFLINE", 3: "LICENSE_MISMATCH", 4: "LICENSE_OVERUSE"}

# --- trames TCP -------------------------------------------------------------


def trame(data):
    n = len(data)
    if n <= 0x3F:
        return bytes([n << 2]) + data
    if n <= 0x3FFF:
        return ((n << 2) | 1).to_bytes(2, "little") + data
    if n <= 0x3FFFFF:
        return ((n << 2) | 2).to_bytes(3, "little") + data
    return ((n << 2) | 3).to_bytes(4, "little") + data


def recevoir_exactement(s, n):
    buf = b""
    while len(buf) < n:
        morceau = s.recv(n - len(buf))
        if not morceau:
            return None
        buf += morceau
    return buf


def lire_trame(s):
    tete = recevoir_exactement(s, 1)
    if tete is None:
        return None
    taille_tete = (tete[0] & 3) + 1
    if taille_tete > 1:
        reste = recevoir_exactement(s, taille_tete - 1)
        if reste is None:
            return None
        tete += reste
    n = int.from_bytes(tete, "little") >> 2
    return recevoir_exactement(s, n)


# --- les essais -------------------------------------------------------------

resultats = []


def noter(ok, texte):
    resultats.append(ok)
    print(("  OK    " if ok else "  ÉCHEC ") + texte)


def ports(hote):
    print("Ports TCP")
    for port, role in ((21115, "test de NAT"), (21116, "mise en relation"), (21117, "relais")):
        try:
            with socket.create_connection((hote, port), timeout=5):
                noter(True, f"{port}/tcp joignable ({role})")
        except OSError as e:
            noter(False, f"{port}/tcp injoignable ({role}) : {e}")
    for port, role in ((21118, "client web"), (21119, "client web")):
        try:
            with socket.create_connection((hote, port), timeout=3):
                noter(False, f"{port}/tcp OUVERT alors qu'il devrait être fermé ({role})")
        except OSError:
            noter(True, f"{port}/tcp fermé ({role})")


def enregistrement_udp(hote):
    print("Enregistrement UDP (21116)")
    message = champ_octets(REGISTER_PEER, champ_octets(1, "essai-ki-chat") + champ_entier(2, 0))
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.settimeout(4)
    try:
        s.sendto(message, (hote, 21116))
        reponse, _ = s.recvfrom(4096)
        champs = decoder(reponse)
        if REGISTER_PEER_RESPONSE in champs or CONFIGURE_UPDATE in champs:
            noter(True, "21116/udp répond à un RegisterPeer")
        else:
            noter(False, f"21116/udp répond, mais pas ce qu'on attend : {sorted(champs)}")
    except socket.timeout:
        noter(False, "21116/udp : aucune réponse en 4 s (pare-feu ?)")
    finally:
        s.close()


def mise_en_relation(hote, cle, attendu):
    """PunchHoleRequest en TCP pour un ID qui n'existe pas."""
    demande = champ_octets(PUNCH_HOLE_REQUEST, champ_octets(1, "999999999") + champ_octets(3, cle))
    with socket.create_connection((hote, 21116), timeout=5) as s:
        s.sendall(trame(demande))
        data = lire_trame(s)
    if data is None:
        return None
    champs = decoder(data)
    if PUNCH_HOLE_RESPONSE not in champs:
        return f"autre réponse {sorted(champs)}"
    reponse = decoder(champs[PUNCH_HOLE_RESPONSE][0])
    return ECHECS.get(reponse.get(3, [0])[0], "inconnu")


def demande_relais(hote, uuid, cle):
    s = socket.create_connection((hote, 21117), timeout=5)
    corps = champ_octets(2, uuid) + champ_octets(6, cle)
    s.sendall(trame(champ_octets(REQUEST_RELAY, corps)))
    return s


def ferme_vite(s, delai):
    """Vrai si le serveur ferme la connexion avant `delai` secondes."""
    s.settimeout(delai)
    try:
        return s.recv(1) == b""
    except socket.timeout:
        return False
    except OSError:
        return True


def relais(hote, cle):
    print("Relais (hbbr, 21117)")
    s = demande_relais(hote, os.urandom(8).hex(), "mauvaise-cle")
    noter(ferme_vite(s, 5), "une clé fausse : connexion fermée aussitôt")
    s.close()
    if cle is None:
        return
    uuid = os.urandom(8).hex()
    a = demande_relais(hote, uuid, cle)
    noter(not ferme_vite(a, 3), "la bonne clé : la connexion attend son pair")
    b = demande_relais(hote, uuid, cle)
    time.sleep(1)
    a.sendall(b"bonjour du relais")
    b.settimeout(5)
    recu = b""
    try:
        while b"bonjour du relais" not in recu:
            morceau = b.recv(4096)
            if not morceau:
                break
            recu += morceau
    except socket.timeout:
        pass
    noter(b"bonjour du relais" in recu, "deux connexions de même uuid : les octets passent de l'une à l'autre")
    a.close()
    b.close()


def main():
    if len(sys.argv) < 2:
        print(__doc__)
        sys.exit(2)
    hote = sys.argv[1]
    cle = sys.argv[2] if len(sys.argv) > 2 else None
    print(f"Serveur RustDesk : {hote}" + ("" if cle else " (sans la clé : essais de refus seulement)"))
    ports(hote)
    enregistrement_udp(hote)
    print("Mise en relation (hbbs, 21116/tcp)")
    try:
        echec = mise_en_relation(hote, "mauvaise-cle", "LICENSE_MISMATCH")
        noter(echec == "LICENSE_MISMATCH", f"une clé fausse est refusée (réponse : {echec})")
        if cle is not None:
            echec = mise_en_relation(hote, cle, "ID_NOT_EXIST")
            noter(echec == "ID_NOT_EXIST", f"la bonne clé est acceptée (réponse pour un ID inconnu : {echec})")
    except OSError as e:
        noter(False, f"21116/tcp : {e}")
    try:
        relais(hote, cle)
    except OSError as e:
        noter(False, f"21117/tcp : {e}")
    print()
    print("Tout est bon." if all(resultats) else f"{resultats.count(False)} essai(s) en échec.")
    sys.exit(0 if all(resultats) else 1)


if __name__ == "__main__":
    main()
