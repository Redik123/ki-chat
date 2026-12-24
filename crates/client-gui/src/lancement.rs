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
//!
//! Ce qu'il écrit sur sa sortie d'erreur va dans un fichier à côté de lui, et
//! non dans un tube : ki-chat fermé, un tube rompu arrêterait le jeu à sa
//! première ligne. S'il s'arrête mal, la fin de ce fichier passe dans le
//! journal ; à l'écran, une phrase suffit.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui;

/// Le début d'un code de partie.
const PREFIXE: &str = "KIB1-";
/// Ce que ki-chat passe comme pseudo quand il n'en reste rien.
const SANS_NOM: &str = "Joueur";
/// Où va la sortie d'erreur du jeu, à côté du dossier de sa version.
const ERREURS: &str = ".erreurs.txt";
/// La fin de ce fichier qu'on relit, et ce qui en passe dans le journal.
const ERREURS_LUES: u64 = 16 * 1024;
const LIGNES_AU_JOURNAL: usize = 20;
/// Arrêté en erreur avant ce délai, un jeu ne s'est pas vraiment ouvert.
const AUSSITOT: Duration = Duration::from_secs(10);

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
    /// Pareil, à peine lancé.
    PasOuvert,
}

impl Fin {
    /// Ce qu'on en dit à l'écran ; rien quand on l'a quitté.
    pub(crate) fn phrase(self, nom: &str) -> Option<String> {
        match self {
            Fin::Quitte => None,
            Fin::Arrete => Some(format!("{nom} s'est arrêté tout seul")),
            Fin::PasOuvert => Some(format!("{nom} n'a pas réussi à s'ouvrir")),
        }
    }
}

/// Les dernières lignes de la sortie d'erreur d'un jeu, bonnes pour le
/// journal : sans les couleurs d'un terminal, ni rien d'invisible, ni le code
/// de la partie si le jeu l'a répété.
fn lignes_pour_le_journal(texte: &str) -> Vec<String> {
    let mut lignes: Vec<String> = texte.lines().rev().map(ligne_propre).filter(|l| !l.is_empty()).take(LIGNES_AU_JOURNAL).collect();
    lignes.reverse();
    lignes
}

fn ligne_propre(ligne: &str) -> String {
    let mut sans_couleurs = String::new();
    let mut suite = ligne.chars();
    while let Some(c) = suite.next() {
        if c == '\u{1b}' {
            // Une couleur : de l'échappement jusqu'à sa lettre.
            let _ = suite.by_ref().find(char::is_ascii_alphabetic);
        } else {
            sans_couleurs.push(c);
        }
    }
    let mut morceaux = sans_couleurs.split(PREFIXE);
    let mut propre = morceaux.next().unwrap_or_default().to_string();
    for apres in morceaux {
        propre.push_str("(code)");
        propre.push_str(apres.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }
    ki_protocol::safe_display(&propre, 300).trim().to_string()
}

/// La fin d'un fichier, en texte. Coupée quelque part, sa première ligne est
/// jetée : un code dont il manque le début ne se reconnaîtrait plus.
fn fin_du_fichier(chemin: &Path) -> std::io::Result<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut fichier = std::fs::File::open(chemin)?;
    let debut = fichier.metadata()?.len().saturating_sub(ERREURS_LUES);
    fichier.seek(SeekFrom::Start(debut))?;
    let mut octets = Vec::new();
    fichier.take(ERREURS_LUES).read_to_end(&mut octets)?;
    let entieres = match debut {
        0 => &octets[..],
        _ => octets.iter().position(|o| *o == b'\n').map_or(&[][..], |i| &octets[i + 1..]),
    };
    Ok(String::from_utf8_lossy(entieres).into_owned())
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
/// salon, et seulement alors. Ses erreurs s'écrivent dans le dossier du
/// dessus, celui du jeu.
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
    let erreurs = dossier.with_file_name(ERREURS);
    // Vidé à chaque lancement. Pas de fichier, pas de détail : le jeu s'ouvre
    // quand même.
    let sortie = std::fs::File::create(&erreurs).map_or_else(|_| Stdio::null(), Stdio::from);
    let mut commande = std::process::Command::new(dossier.join(programme));
    commande
        .args(options(joueur, role))
        .current_dir(dossier)
        .stdin(if code.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::null())
        .stderr(sortie);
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
    let (id, ctx, debut) = (jeu.to_string(), ctx.clone(), Instant::now());
    // Un fil qui attend : le jeu peut durer des heures, et ki-chat apprend sa
    // fin même réduit.
    std::thread::spawn(move || {
        let etat = enfant.wait();
        let bien = etat.as_ref().is_ok_and(|e| e.success());
        tracing::info!("jeu {id} fermé ({})", etat.map_or_else(|e| e.to_string(), |e| e.to_string()));
        if !bien {
            for ligne in lignes_pour_le_journal(&fin_du_fichier(&erreurs).unwrap_or_default()) {
                tracing::warn!("jeu {id} : {ligne}");
            }
        }
        let _ = std::fs::remove_file(&erreurs);
        let _ = dire.send(match bien {
            true => Fin::Quitte,
            false if debut.elapsed() < AUSSITOT => Fin::PasOuvert,
            false => Fin::Arrete,
        });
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
        let racine = std::env::temp_dir().join(format!("ki-chat-lancement-{}", std::process::id()));
        let systeme = racine.join("1.0");
        std::fs::create_dir_all(&systeme).unwrap();
        let findstr = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("findstr.exe");
        std::fs::copy(findstr, systeme.join("findstr.exe")).unwrap();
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
        assert_eq!((jeu.role, attendre(jeu)), (Role::Invite, Fin::PasOuvert));
        assert!(!racine.join(ERREURS).exists(), "le détail est passé au journal, le fichier part");
        let e = lancer((&systeme, "pas-la.exe"), ("a", "Moulins"), "Léa", Role::Seul, None, &ctx).err().unwrap();
        assert!(e.contains("réinstalle-le"), "{e}");
        // Sans code, pas de partie ; et pas de code pour jouer seul.
        assert!(lancer((&systeme, "findstr.exe"), ("a", "A"), "Léa", Role::Hote, None, &ctx).is_err());
        let _ = std::fs::remove_dir_all(&racine);
    }

    #[test]
    fn les_erreurs_d_un_jeu_vont_au_journal_sans_le_code() {
        let texte = "\u{1b}[31mERREUR\u{1b}[0m : pas de salle\r\n\n  code KIB1-BMAAAgcn_AwAB-x refusé (KIB1-abc)\u{202e}\n";
        assert_eq!(lignes_pour_le_journal(texte), ["ERREUR : pas de salle", "code (code) refusé ((code))"]);
        assert!(lignes_pour_le_journal("").is_empty());
        // Un jeu bavard : les dernières lignes, et pas plus longues qu'il ne faut.
        let long = (0..500).map(|i| format!("{i} {}\n", "x".repeat(900))).collect::<String>();
        let gardees = lignes_pour_le_journal(&long);
        assert_eq!((gardees.len(), gardees[0].starts_with("480 "), gardees[19].starts_with("499 ")), (LIGNES_AU_JOURNAL, true, true));
        assert!(gardees.iter().all(|l| l.chars().count() <= 301));
        // Du fichier, la fin seulement.
        let chemin = std::env::temp_dir().join(format!("ki-chat-erreurs-{}.txt", std::process::id()));
        std::fs::write(&chemin, [vec![b'a'; ERREURS_LUES as usize], b"\xff\nfin\n".to_vec()].concat()).unwrap();
        let lu = fin_du_fichier(&chemin).unwrap();
        assert_eq!(lu, "fin\n");
        // La coupure tombe au milieu d'un code : ce qu'il en reste ne sort pas.
        let coupe = [b"KIB1-secret".to_vec(), vec![b'z'; ERREURS_LUES as usize - 8], b"\nfin KIB1-abc\n".to_vec()].concat();
        std::fs::write(&chemin, coupe).unwrap();
        let lu = fin_du_fichier(&chemin).unwrap();
        assert_eq!(lignes_pour_le_journal(&lu), ["fin (code)"]);
        // Une seule ligne sans fin : rien n'en est sûr. Un petit fichier, lui,
        // se lit depuis son début.
        std::fs::write(&chemin, vec![b'a'; 2 * ERREURS_LUES as usize]).unwrap();
        assert_eq!(fin_du_fichier(&chemin).unwrap(), "");
        std::fs::write(&chemin, "une\ndeux").unwrap();
        assert_eq!(fin_du_fichier(&chemin).unwrap(), "une\ndeux");
        let _ = std::fs::remove_file(&chemin);
    }

    #[test]
    fn la_fin_d_un_jeu_se_dit_en_une_phrase() {
        assert_eq!(Fin::Quitte.phrase("Moulins"), None);
        assert_eq!(Fin::Arrete.phrase("Moulins").unwrap(), "Moulins s'est arrêté tout seul");
        assert_eq!(Fin::PasOuvert.phrase("Moulins").unwrap(), "Moulins n'a pas réussi à s'ouvrir");
    }
}
