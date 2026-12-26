//! Le ki-chat de test (`--mcp`), à part de celui de l'utilisateur.
//!
//! Il s'ouvre sur la machine de quelqu'un dont le vrai ki-chat tourne
//! peut-être. Il ne partage donc rien avec lui : ni les réglages, ni le
//! journal, ni les caches, ni l'icône près de l'horloge, ni le Loupedeck, ni
//! le compte Riot — et il n'approche pas la carte son ([`ki_voice::coupe`]).
//!
//! Deux dossiers suffisent à ki-chat : [`dossier`], ce qui suit
//! l'utilisateur, et [`dossier_local`], ce qui se refait (caches, modules).
//! Tout le client passe par eux ; en test, les deux mènent au même dossier
//! temporaire. Rien ne change pour les versions publiées, où le mode n'existe
//! pas : l'argument y est ignoré.
//!
//! `--mcp=ana` en ouvre un second, à côté de `--mcp` : son nom change son
//! dossier, son tube et ses verrous. C'est ainsi que deux personnes se
//! retrouvent dans le même salon sur une seule machine.

use std::path::PathBuf;

/// L'argument qui l'ouvre, seul ou suivi de `=nom`.
pub const ARG: &str = "--mcp";

/// Cet argument est-il le nôtre, avec ou sans nom ? Un ki-chat qui se
/// relance le transmet tel quel : son successeur reste le même essai.
pub fn est_l_argument(a: &str) -> bool {
    a.strip_prefix(ARG).is_some_and(|reste| reste.is_empty() || reste.starts_with('='))
}

#[cfg(all(debug_assertions, windows))]
mod reel {
    use super::{est_l_argument, ARG};
    use std::path::PathBuf;
    use std::sync::OnceLock;

    /// Le nom d'un essai va dans un chemin et dans le nom d'un tube.
    const NOM_MAX: usize = 24;

    /// Ce que disent les arguments.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(super) enum Demande {
        Aucune,
        /// Un essai, avec son nom s'il en a un.
        Essai(Option<String>),
        /// Un nom qu'on refuse. Surtout pas « aucune » : ki-chat s'ouvrirait
        /// alors sur les réglages de l'utilisateur.
        Refusee,
    }

    pub(super) fn lire(args: impl Iterator<Item = String>) -> Demande {
        let mut args = args.filter(|a| est_l_argument(a));
        let Some(premier) = args.next() else { return Demande::Aucune };
        if args.any(|a| a != premier) {
            return Demande::Refusee;
        }
        let Some(nom) = premier.strip_prefix(ARG).and_then(|r| r.strip_prefix('=')) else {
            return Demande::Essai(None);
        };
        let correct = (1..=NOM_MAX).contains(&nom.len())
            && nom.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if correct { Demande::Essai(Some(nom.to_string())) } else { Demande::Refusee }
    }

    pub(super) fn demande() -> &'static Demande {
        static DEMANDE: OnceLock<Demande> = OnceLock::new();
        DEMANDE.get_or_init(|| lire(std::env::args()))
    }

    /// `ki-chat-mcp`, ou `ki-chat-mcp-ana` : le nom de tout ce qui est à lui.
    pub(super) fn racine_de(nom: Option<&str>) -> String {
        match nom {
            None => "ki-chat-mcp".into(),
            Some(nom) => format!("ki-chat-mcp-{nom}"),
        }
    }

    pub(super) fn racine() -> Option<String> {
        match demande() {
            Demande::Aucune => None,
            Demande::Essai(nom) => Some(racine_de(nom.as_deref())),
            // `preparer` a déjà arrêté ce ki-chat-là.
            Demande::Refusee => Some(racine_de(Some("refuse"))),
        }
    }

    pub(super) fn dossier() -> Option<PathBuf> {
        Some(std::env::temp_dir().join(racine()?))
    }
}

/// Ce ki-chat est-il un ki-chat de test ?
pub fn actif() -> bool {
    #[cfg(all(debug_assertions, windows))]
    {
        *reel::demande() != reel::Demande::Aucune
    }
    #[cfg(not(all(debug_assertions, windows)))]
    {
        false
    }
}

/// Un essai que personne ne regarde : sa fenêtre s'ouvre loin des écrans et
/// sans bouton dans la barre des tâches. Il se pilote et se photographie comme
/// un autre, sans rien poser devant qui se sert du PC.
pub fn hors_ecran() -> bool {
    actif() && std::env::var_os("KI_ESSAI_HORS_ECRAN").is_some()
}

/// Un essai qui fait semblant de parler (`KI_ESSAI_PARLE`) : la carte son y
/// est coupée, et sans voix les pages du micro se jugeraient au repos.
pub fn parle() -> bool {
    actif() && std::env::var_os("KI_ESSAI_PARLE").is_some()
}

/// Les mesures d'une voix qui parle, `temps` en secondes.
pub fn fausse_voix(stats: &mut ki_voice::VoiceStats, temps: f32) {
    let v = 0.6 + 0.4 * (temps * 7.0).sin() * (temps * 2.3).cos();
    stats.mic_peak = 0.24 * v;
    stats.niveau_decision = 0.2 * v;
    stats.crete_brute = 0.3 * v;
    stats.vad_prob = 0.55 + 0.45 * v;
    stats.vad_ouvert = true;
    stats.porte_ouverte = true;
    stats.porte_gain = 1.0;
    stats.reduction_deesser_db = -6.0 * v;
    stats.reduction_compresseur_db = -10.0 * v;
}

/// La toute première chose que fait `main` : si c'est un essai, la carte son
/// est coupée et son dossier créé avant que quoi que ce soit d'autre ne
/// démarre. Faux si l'essai demandé n'est pas possible — ki-chat s'arrête là.
pub fn preparer() -> bool {
    #[cfg(all(debug_assertions, windows))]
    if actif() {
        ki_voice::coupe::couper();
        if *reel::demande() == reel::Demande::Refusee {
            eprintln!("{ARG}=nom : un seul nom, en minuscules, chiffres et tirets, 24 au plus");
            return false;
        }
        return reel::dossier().is_some_and(|d| std::fs::create_dir_all(d).is_ok());
    }
    true
}

/// Le dossier de ki-chat : réglages, journal, avatars… `%APPDATA%\ki-chat`,
/// ou celui de l'essai.
pub fn dossier() -> Option<PathBuf> {
    #[cfg(all(debug_assertions, windows))]
    if let Some(d) = reel::dossier() {
        return Some(d);
    }
    // Les tests non plus n'écrivent pas chez celui qui les lance. L'aperçu du
    // Loupedeck fait exception : il se lance à la main, pour voir ses propres
    // photos sur les touches.
    #[cfg(test)]
    if std::env::var_os("KI_APERCU").is_none() {
        return Some(std::env::temp_dir().join("ki-chat-tests"));
    }
    eframe::storage_dir("ki-chat")
}

/// Le dossier de ce qui se refait, et qui ne suit pas l'utilisateur d'un PC à
/// l'autre : `%LOCALAPPDATA%\ki-chat`. Celui de l'essai est le même que
/// [`dossier`].
pub fn dossier_local() -> Option<PathBuf> {
    if actif() || cfg!(test) {
        return dossier();
    }
    match std::env::var_os("LOCALAPPDATA") {
        Some(local) => Some(PathBuf::from(local).join("ki-chat")),
        None => dossier(),
    }
}

/// La racine des noms partagés de la session Windows (verrou, réveil) : un
/// essai ne réveille pas le ki-chat de l'utilisateur, et n'en est pas réveillé.
#[cfg(windows)]
pub fn racine_des_noms() -> String {
    #[cfg(debug_assertions)]
    if let Some(racine) = reel::racine() {
        return racine;
    }
    "ki-chat".into()
}

/// Le tube que tient l'essai, et qu'ouvre le relais (`crates/mcp-relais`).
#[cfg(all(debug_assertions, windows))]
pub fn tube() -> String {
    format!(r"\\.\pipe\{}", racine_des_noms())
}

/// Ce que dit le titre de la fenêtre après « ki-chat » : rien, sauf en test,
/// où deux fenêtres se ressembleraient trop — et ressembleraient à la vraie.
pub fn suffixe_du_titre() -> String {
    #[cfg(all(debug_assertions, windows))]
    if let reel::Demande::Essai(nom) = reel::demande() {
        return nom.as_ref().map_or_else(|| " — test".into(), |n| format!(" — test {n}"));
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l_argument_se_reconnait_avec_ou_sans_nom() {
        assert!(est_l_argument("--mcp") && est_l_argument("--mcp=ana"));
        // Un nom vide est le nôtre aussi : c'est à la lecture de le refuser.
        assert!(est_l_argument("--mcp="));
        for a in ["--mcpx", "mcp", "--reduit", "", "-mcp=ana"] {
            assert!(!est_l_argument(a), "{a}");
        }
    }

    /// Les tests n'écrivent pas dans les dossiers de qui les lance.
    #[test]
    fn les_tests_ont_leur_dossier() {
        if std::env::var_os("KI_APERCU").is_some() {
            return;
        }
        let temp = std::env::temp_dir();
        assert!(dossier().unwrap().starts_with(&temp));
        assert!(dossier_local().unwrap().starts_with(&temp));
    }

    #[cfg(all(debug_assertions, windows))]
    #[test]
    fn le_nom_d_un_essai_est_verifie() {
        use reel::{lire, racine_de, Demande};
        let lu = |v: &[&str]| lire(v.iter().map(|s| s.to_string()).collect::<Vec<_>>().into_iter());
        assert_eq!(lu(&["ki-chat.exe", "--reduit"]), Demande::Aucune);
        assert_eq!(lu(&["ki-chat.exe", "--mcp", "--nouvelle-instance"]), Demande::Essai(None));
        assert_eq!(lu(&["ki-chat.exe", "--mcp=ana"]), Demande::Essai(Some("ana".into())));
        assert_eq!(lu(&["ki-chat.exe", "--mcp=pc-2"]), Demande::Essai(Some("pc-2".into())));
        // Le nom finit dans un chemin et dans un nom de tube. Refusé, il ne
        // vaut jamais « pas un essai » : ce serait ouvrir le vrai profil.
        for nom in ["", "Ana", "..", "../ailleurs", r"a\b", "a b", "é", "a.b", "a:b", &"a".repeat(25)] {
            assert_eq!(lu(&["ki-chat.exe", &format!("--mcp={nom}")]), Demande::Refusee, "{nom:?}");
        }
        assert_eq!(lu(&["ki-chat.exe", "--mcp=ana", "--mcp=bob"]), Demande::Refusee);
        // `--mcp` seul garde le dossier et le tube qu'il a toujours eus.
        assert_eq!(racine_de(None), "ki-chat-mcp");
        assert_eq!(racine_de(Some("ana")), "ki-chat-mcp-ana");
    }
}
