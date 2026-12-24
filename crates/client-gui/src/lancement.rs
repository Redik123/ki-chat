//! Lancer un jeu, et savoir quand il se ferme.
//!
//! Un jeu est un programme à part. ki-chat lui donne le pseudo en option et,
//! pour jouer avec le salon, un code par son entrée standard :
//!
//! ```text
//! <jeu> --pseudo NOM                       seul
//! <jeu> --pseudo NOM --heberger-salle -    ouvrir la partie ; code sur l'entrée
//! <jeu> --pseudo NOM --rejoindre -         y entrer ; code sur l'entrée
//! ```
//!
//! Le code contient le billet que le serveur vient de donner. C'est un secret
//! — il vaut une place dans la partie, au nom de celui qui l'a reçu — et la
//! liste des programmes de Windows montre à tous les autres les options de
//! chacun : il passe donc par l'entrée, qui se referme aussitôt. Il n'est ni
//! gardé, ni affichable ([`Code`] n'a pas de `Debug`), ni écrit dans le
//! journal.
//!
//! Le jeu ne dépend plus de ki-chat une fois lancé : fermer ki-chat, ou le
//! mettre à jour, ne coupe pas une partie.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui;

/// Le début d'un code de partie.
const PREFIXE: &str = "KIB1-";
/// Ce que ki-chat passe comme pseudo quand il n'en reste rien.
const SANS_NOM: &str = "Joueur";

/// Ce que l'on demande au jeu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Seul,
    /// Ouvrir la partie de son salon : c'est ce PC qui la calcule.
    Hote,
    Invite,
}

/// Le code qui fait entrer un jeu dans une partie. Un secret : rien ici ne
/// permet de l'afficher.
pub(crate) struct Code(String);

impl Code {
    /// Le code d'une partie : où est le serveur — l'adresse à laquelle ce
    /// ki-chat est connecté, pas celle qu'on a tapée —, l'empreinte du
    /// certificat qu'il a vérifié, et le billet reçu.
    ///
    /// La forme est celle du jeu : famille, adresse, port, empreinte, billet,
    /// et quatre octets de contrôle qui disent « mal recopié ».
    pub(crate) fn nouveau(serveur: SocketAddr, empreinte: &[u8; 32], billet: &[u8; 32]) -> Option<Self> {
        use base64::Engine as _;
        use sha2::Digest as _;
        if serveur.port() == 0 {
            return None;
        }
        let mut octets = Vec::with_capacity(87);
        // Une adresse IPv4 vue par une prise IPv6 redevient ce qu'elle est.
        match serveur.ip().to_canonical() {
            IpAddr::V4(ip) => {
                octets.push(4);
                octets.extend(ip.octets());
            }
            IpAddr::V6(ip) => {
                octets.push(6);
                octets.extend(ip.octets());
            }
        }
        octets.extend(serveur.port().to_be_bytes());
        octets.extend(empreinte);
        octets.extend(billet);
        let controle = sha2::Sha256::digest(&octets);
        octets.extend(&controle[..4]);
        Some(Self(format!("{PREFIXE}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(octets))))
    }
}

/// Trente-deux octets en hexadécimal, groupés ou non par des « : » : une
/// empreinte de certificat, un billet.
pub(crate) fn trente_deux(hex: &str) -> Option<[u8; 32]> {
    ki_protocol::hex_decode(&hex.replace(':', ""))?.try_into().ok()
}

/// Le pseudo tel qu'on le passe au jeu. Un pseudo contient presque n'importe
/// quoi ; en tête, un tiret le ferait prendre pour une option (« --rejoindre »
/// est un pseudo permis).
fn pseudo(nom: &str) -> String {
    let nom: String = nom.chars().filter(|c| !ki_protocol::caractere_de_nom_refuse(*c)).collect();
    let nom = nom.trim_start_matches(|c: char| c == '-' || c.is_whitespace()).trim_end();
    if nom.is_empty() { SANS_NOM.into() } else { nom.chars().take(ki_protocol::MAX_USERNAME).collect() }
}

fn options(nom: &str, role: Role) -> Vec<String> {
    let mut options = vec!["--pseudo".to_string(), pseudo(nom)];
    let salle = match role {
        Role::Seul => return options,
        Role::Hote => "--heberger-salle",
        Role::Invite => "--rejoindre",
    };
    options.extend([salle.to_string(), "-".to_string()]);
    options
}

/// Comment un jeu s'est fermé.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fin {
    /// On l'a quitté.
    Quitte,
    /// Il s'est arrêté tout seul.
    Arrete,
}

/// Un jeu lancé d'ici, et encore ouvert.
pub(crate) struct Ouvert {
    pub(crate) jeu: String,
    pub(crate) nom: String,
    pub(crate) role: Role,
    fin: Receiver<Fin>,
}

impl Ouvert {
    /// S'est-il fermé ?
    pub(crate) fn fini(&self) -> Option<Fin> {
        match self.fin.try_recv() {
            Ok(fin) => Some(fin),
            Err(TryRecvError::Empty) => None,
            // Le fil qui l'attendait n'est plus là : on ne le suit plus.
            Err(TryRecvError::Disconnected) => Some(Fin::Quitte),
        }
    }
}

/// Lance le programme `programme` de `dossier`. `code` : pour jouer avec le
/// salon, et seulement alors.
pub(crate) fn lancer(
    (dossier, programme): (&Path, &str),
    (jeu, nom): (&str, &str),
    joueur: &str,
    role: Role,
    code: Option<Code>,
    ctx: &egui::Context,
) -> Result<Ouvert, String> {
    use std::io::Write as _;
    use std::process::Stdio;
    if (role == Role::Seul) != code.is_none() {
        return Err("la partie n'est pas prête".into());
    }
    let mut commande = std::process::Command::new(dossier.join(programme));
    commande
        .args(options(joueur, role))
        .current_dir(dossier)
        .stdin(if code.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // Un jeu qui garderait une console n'en ouvre pas à l'écran.
        commande.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    }
    let mut enfant = commande.spawn().map_err(|e| {
        tracing::warn!("jeu {jeu} : {e}");
        match e.kind() {
            std::io::ErrorKind::NotFound => format!("{nom} n'est plus sur ce PC : réinstalle-le"),
            _ => format!("{nom} ne s'ouvre pas : {e}"),
        }
    })?;
    if let (Some(mut entree), Some(code)) = (enfant.stdin.take(), code) {
        // Un jeu déjà refermé ne lit plus : sa fin le dira. L'entrée se ferme
        // ici, en sortant.
        let _ = entree.write_all(code.0.as_bytes()).and_then(|()| entree.write_all(b"\n"));
    }
    tracing::info!("jeu {jeu} lancé ({role:?})");
    let (dire, fin) = std::sync::mpsc::channel();
    let (id, ctx) = (jeu.to_string(), ctx.clone());
    // Un fil qui attend : le jeu peut durer des heures, et ki-chat apprend sa
    // fin même réduit.
    std::thread::spawn(move || {
        let etat = enfant.wait();
        let bien = etat.as_ref().is_ok_and(|e| e.success());
        tracing::info!("jeu {id} fermé ({})", etat.map_or_else(|e| e.to_string(), |e| e.to_string()));
        let _ = dire.send(if bien { Fin::Quitte } else { Fin::Arrete });
        ctx.request_repaint();
    });
    Ok(Ouvert { jeu: jeu.into(), nom: nom.into(), role, fin })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deux codes calculés à part (Python, `hashlib` et `base64`), pour les
    /// adresses d'exemple des RFC 5737 et 3849.
    #[test]
    fn le_code_a_la_forme_que_le_jeu_attend() {
        let empreinte: [u8; 32] = std::array::from_fn(|i| i as u8);
        let billet: [u8; 32] = std::array::from_fn(|i| 224 + i as u8);
        let code = |a: &str| Code::nouveau(a.parse().unwrap(), &empreinte, &billet).unwrap().0;
        let v4 = "KIB1-BMAAAgcnAwABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f4OHi4-Tl5ufo6err7O3u7_Dx8vP09fb3-Pn6-_z9_v-Zfvzz";
        assert_eq!(code("192.0.2.7:9987"), v4);
        // La même, vue par une prise IPv6.
        assert_eq!(code("[::ffff:192.0.2.7]:9987"), v4);
        assert_eq!(code("[2001:db8::7]:443"), "KIB1-BiABDbgAAAAAAAAAAAAAAAcBuwABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f4OHi4-Tl5ufo6err7O3u7_Dx8vP09fb3-Pn6-_z9_v8LFQ9q");
        assert!(Code::nouveau("192.0.2.7:0".parse().unwrap(), &empreinte, &billet).is_none());
    }

    #[test]
    fn une_empreinte_se_lit_groupee_ou_non() {
        let groupee = vec!["0a"; 32].join(":");
        assert_eq!(trente_deux(&groupee), Some([10; 32]));
        assert_eq!(trente_deux(&"0a".repeat(32)), Some([10; 32]));
        for non in ["", "0a", &"0a".repeat(33), &"zz".repeat(32)] {
            assert_eq!(trente_deux(non), None);
        }
    }

    /// Un pseudo ne devient jamais une option.
    #[test]
    fn un_pseudo_ne_se_prend_pas_pour_une_option() {
        for (nom, passe) in [
            ("Kévin", "Kévin"),
            ("Jean Claude", "Jean Claude"),
            ("--rejoindre", "rejoindre"),
            ("-", SANS_NOM),
            (" - -x", "x"),
            ("", SANS_NOM),
            ("a\"b\\", "a\"b\\"),
            ("a\0b\n", "ab"),
            ("\u{202e}-x", "x"),
        ] {
            assert_eq!(pseudo(nom), passe, "{nom:?}");
        }
        assert_eq!(options("--rejoindre", Role::Seul), ["--pseudo", "rejoindre"]);
        assert_eq!(options("Léa", Role::Hote), ["--pseudo", "Léa", "--heberger-salle", "-"]);
        assert_eq!(options("Léa", Role::Invite), ["--pseudo", "Léa", "--rejoindre", "-"]);
    }

    /// Un vrai processus, et sa fin se sait. `findstr` prend les options d'un
    /// jeu pour des fichiers à lire, n'en trouve aucun, et s'arrête mal.
    #[cfg(windows)]
    #[test]
    fn un_jeu_lance_se_suit_jusqu_a_sa_fin() {
        let systeme = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let ctx = egui::Context::default();
        let attendre = |o: Ouvert| {
            let debut = std::time::Instant::now();
            loop {
                if let Some(fin) = o.fini() {
                    return fin;
                }
                assert!(debut.elapsed().as_secs() < 30, "la fin du jeu ne se sait pas");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        let code = Code::nouveau("192.0.2.7:9987".parse().unwrap(), &[1; 32], &[2; 32]);
        let jeu = lancer((&systeme, "findstr.exe"), ("a", "A"), "Léa", Role::Invite, code, &ctx).unwrap();
        assert_eq!((jeu.role, attendre(jeu)), (Role::Invite, Fin::Arrete));
        let e = lancer((&systeme, "pas-la.exe"), ("a", "Moulins"), "Léa", Role::Seul, None, &ctx).err().unwrap();
        assert!(e.contains("réinstalle-le"), "{e}");
        // Sans code, pas de partie ; et pas de code pour jouer seul.
        assert!(lancer((&systeme, "findstr.exe"), ("a", "A"), "Léa", Role::Hote, None, &ctx).is_err());
    }
}
