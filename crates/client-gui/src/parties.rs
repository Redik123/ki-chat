//! Les parties de jeu que je connais — celle de mon salon vocal, et celles où
//! une fiche m'invite d'un salon textuel : ce que le serveur en dit,
//! l'invitation, et ce que l'on peut y faire.
//!
//! Le serveur redit toutes les parties à fiche à chaque changement : une fiche
//! dont la partie n'y est plus est finie, pour toujours — un numéro ne sert
//! jamais deux fois.
//!
//! Rien ne se lance tout seul. Un jeu ne s'ouvre qu'au bout d'un clic d'ici :
//! le clic demande un billet au serveur, le billet arrive, le jeu part avec.
//! Un billet que l'on n'attendait pas est jeté.
//!
//! Tous doivent avoir la même version du jeu. Quand la mienne n'est pas celle
//! de l'hôte, rejoindre commence par l'installer, et continue tout seul
//! ([`Suite`]) : le clic a déjà eu lieu. Si c'est l'hôte qui n'est pas à jour,
//! rien à faire d'ici, et la page le dit.
//!
//! Ce module ne fait que décider ; il ne dessine rien, ne lance rien et
//! n'envoie rien. Le reste de ki-chat lui demande quoi faire
//! (`jeux_ui.rs`).

use std::time::{Duration, Instant};

use ki_protocol::{
    id_de_jeu_valide, version_de_jeux_valide, ActionJeux, ChannelId, PartieJeux, PhaseJeux, UserId, MAX_NOM_JEU,
    MAX_PLACES_JEUX,
};

use crate::lancement::{trente_deux, Role};

/// Le serveur répond dans la seconde ; passé ça, on ne l'attend plus.
const REPONSE: Duration = Duration::from_secs(10);
/// Une partie par salon vocal : bien plus qu'il n'y en aura.
const MAX_INVITATIONS: usize = 200;
/// Combien de temps un refus reste affiché.
const REFUS_VISIBLE: Duration = Duration::from_secs(12);

/// Le geste qui attend son billet.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Attente {
    Ouvrir { jeu: String },
    Entrer { partie: u64, jeu: String, role: Role },
}

/// Ce que l'on fera dès que le jeu sera installé, à la bonne version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Suite {
    Ouvrir { jeu: String },
    Rejoindre { partie: u64 },
}

/// Ce que l'on sait de mon côté, pour dire ce que je peux faire.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Moi<'a> {
    pub(crate) id: UserId,
    /// La version installée du jeu de la partie.
    pub(crate) installee: Option<&'a str>,
    /// Celle que donne la liste.
    pub(crate) proposee: Option<&'a str>,
    /// La liste se relit : la version de l'hôte y sera peut-être.
    pub(crate) liste_en_lecture: bool,
    /// Un jeu est ouvert, lancé d'ici.
    pub(crate) jeu_ouvert: bool,
}

/// Ce que je peux faire de la partie de mon salon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Acces {
    /// J'y joue. `d_ici` : le jeu a été lancé par ce ki-chat ; sinon il
    /// l'avait été avant un redémarrage, et l'on peut y revenir d'ici.
    Dedans { d_ici: bool },
    /// Je l'héberge. `relancer` : mon jeu n'est pas encore venu, et il n'est
    /// plus ouvert.
    Mienne { relancer: bool },
    /// Un clic, et j'y suis.
    Prete,
    /// D'abord installer le jeu.
    AInstaller,
    /// D'abord le mettre à jour.
    AMettreAJour,
    /// Le jeu de l'hôte s'ouvre.
    HoteArrive,
    Complete,
    /// Un autre jeu est ouvert chez moi.
    AutreJeu,
    /// La liste se relit.
    Verification,
    /// L'hôte n'a pas la dernière version.
    HoteEnRetard,
    /// Ce jeu n'est pas dans ma liste.
    Inconnu,
}

/// Une partie vient de s'ouvrir dans mon salon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Invitation {
    pub(crate) hote: UserId,
    pub(crate) jeu: String,
}

/// De quoi lancer le jeu : le billet reçu, et pour quoi.
pub(crate) struct Depart {
    pub(crate) jeu: String,
    pub(crate) role: Role,
    pub(crate) billet: [u8; 32],
}

#[derive(Default)]
pub(crate) struct Parties {
    /// Le serveur sait tenir des parties.
    pub(crate) servi: bool,
    /// Celle de mon salon vocal.
    partie: Option<PartieJeux>,
    /// Celles où une fiche m'invite. `None` : le serveur ne l'a pas encore dit,
    /// et l'on ne sait pas si une fiche est finie.
    invitations: Option<Vec<PartieJeux>>,
    /// La partie où je suis déjà entré d'ici : le bouton de la barre ne
    /// m'y invite plus. En sortir, c'est un choix.
    entree: Option<u64>,
    attente: Option<(Attente, Instant)>,
    suite: Option<Suite>,
    refus: Option<(String, Instant)>,
}

/// Une partie telle que l'annonce le serveur, si elle se tient.
fn propre(mut p: PartieJeux) -> Option<PartieJeux> {
    if !id_de_jeu_valide(&p.jeu) || !version_de_jeux_valide(&p.version) {
        return None;
    }
    p.places = p.places.clamp(1, MAX_PLACES_JEUX);
    let mut vus = std::collections::HashSet::new();
    p.dedans.retain(|id| vus.insert(*id));
    p.dedans.truncate(p.places as usize);
    Some(p)
}

impl Parties {
    /// La partie de mon salon vocal.
    pub(crate) fn partie(&self) -> Option<&PartieJeux> {
        self.partie.as_ref()
    }

    /// Une partie, d'où qu'on la connaisse. Celle de mon salon d'abord : le
    /// serveur l'annonce la première.
    pub(crate) fn connue(&self, id: u64) -> Option<&PartieJeux> {
        self.toutes().find(|p| p.id == id)
    }

    /// Toutes les parties que je connais, celle de mon salon en tête, chacune
    /// une fois.
    pub(crate) fn toutes(&self) -> impl Iterator<Item = &PartieJeux> {
        let ici = self.partie.as_ref().map(|p| p.id);
        self.partie.iter().chain(self.invitations.iter().flatten().filter(move |p| Some(p.id) != ici))
    }

    /// Cette partie est-elle finie ? `None` tant que le serveur ne l'a pas dit.
    pub(crate) fn finie(&self, id: u64) -> Option<bool> {
        if self.connue(id).is_some() {
            return Some(false);
        }
        self.invitations.as_ref().map(|_| true)
    }

    /// La partie où je suis entré en dernier, d'ici.
    pub(crate) fn entree(&self) -> Option<u64> {
        self.entree
    }

    pub(crate) fn recevoir_invitations(&mut self, parties: Vec<PartieJeux>) {
        self.invitations = Some(parties.into_iter().take(MAX_INVITATIONS).filter_map(propre).collect());
    }

    /// La déconnexion : plus rien de ce serveur. Le jeu ouvert, lui, continue.
    pub(crate) fn oublier(&mut self) {
        *self = Self::default();
    }

    /// J'ai quitté le salon vocal. Ce qu'une fiche m'a fait demander continue :
    /// elle n'en a pas besoin.
    pub(crate) fn hors_salon(&mut self) {
        self.partie = None;
        let continue_sans = match &self.suite {
            Some(Suite::Rejoindre { partie }) => self.connue(*partie).is_some(),
            _ => false,
        };
        if !continue_sans {
            self.suite = None;
        }
    }

    /// Ce que dit le serveur de la partie de mon salon. Rend l'invitation à
    /// signaler : une partie que j'ai vue se préparer vient de s'ouvrir. Celle
    /// qui était déjà ouverte à mon arrivée se voit, mais ne sonne pas.
    pub(crate) fn recevoir(&mut self, partie: Option<PartieJeux>, moi: UserId) -> Option<Invitation> {
        let partie = partie.and_then(propre);
        let en_preparation = |p: &PartieJeux| p.phase == PhaseJeux::Preparation;
        let s_ouvre = match (&self.partie, &partie) {
            (Some(avant), Some(p)) => {
                avant.id == p.id && en_preparation(avant) && p.phase == PhaseJeux::Ouverte && p.hote != moi
            }
            _ => false,
        };
        self.partie = partie;
        self.partie.as_ref().filter(|_| s_ouvre).map(|p| Invitation { hote: p.hote, jeu: p.jeu.clone() })
    }

    /// Le bouton de la barre m'invite-t-il ?
    pub(crate) fn invite(&self, moi: &Moi) -> bool {
        self.partie.as_ref().is_some_and(|p| {
            p.phase == PhaseJeux::Ouverte
                && p.hote != moi.id
                && !p.dedans.contains(&moi.id)
                && p.place_pour(moi.id)
                && self.entree != Some(p.id)
                && !moi.jeu_ouvert
                && self.attente.is_none()
        })
    }

    /// Ce que je peux faire de cette partie. `moi` : ce que je suis face à
    /// elle — c'est la version de son jeu à elle qui compte.
    pub(crate) fn acces(&self, p: &PartieJeux, moi: &Moi) -> Acces {
        if p.hote == moi.id {
            return Acces::Mienne { relancer: p.phase != PhaseJeux::Ouverte && !moi.jeu_ouvert };
        }
        let y_suis = p.dedans.contains(&moi.id);
        // Après une coupure, on a oublié par où l'on est entré, mais le jeu est
        // toujours là.
        let d_ici = moi.jeu_ouvert && (y_suis || self.entree == Some(p.id));
        if y_suis || d_ici {
            return Acces::Dedans { d_ici };
        }
        if moi.jeu_ouvert {
            return Acces::AutreJeu;
        }
        if !p.place_pour(moi.id) {
            return Acces::Complete;
        }
        let version = Some(p.version.as_str());
        if moi.installee == version {
            if p.phase == PhaseJeux::Ouverte { Acces::Prete } else { Acces::HoteArrive }
        } else if moi.proposee == version {
            // On n'entre pas chez un hôte dont le jeu n'est pas là : même pour
            // installer d'abord, le bouton attend.
            if p.phase != PhaseJeux::Ouverte {
                Acces::HoteArrive
            } else if moi.installee.is_some() { Acces::AMettreAJour } else { Acces::AInstaller }
        } else if moi.liste_en_lecture {
            Acces::Verification
        } else if moi.proposee.is_some() {
            Acces::HoteEnRetard
        } else {
            Acces::Inconnu
        }
    }

    // --- Les gestes ---

    /// Ouvrir une partie dans mon salon. Rend ce qu'il faut envoyer.
    pub(crate) fn ouvrir(&mut self, jeu: &str, version: &str, places: u8) -> Option<ActionJeux> {
        if self.attente.is_some() {
            return None;
        }
        if self.partie.is_some() {
            self.refuser("une partie est déjà ouverte dans ton salon".into());
            return None;
        }
        self.demander(Attente::Ouvrir { jeu: jeu.into() });
        Some(ActionJeux::Ouvrir { jeu: jeu.into(), version: version.into(), places: places.clamp(2, MAX_PLACES_JEUX) })
    }

    /// Entrer dans une partie — ou y revenir, ou relancer mon jeu si je
    /// l'héberge.
    pub(crate) fn entrer(&mut self, partie: u64, moi: UserId) -> Option<ActionJeux> {
        let p = self.connue(partie)?;
        if self.attente.is_some() {
            return None;
        }
        let role = if p.hote == moi { Role::Hote } else { Role::Invite };
        self.demander(Attente::Entrer { partie, jeu: p.jeu.clone(), role });
        Some(ActionJeux::Entrer { partie })
    }

    /// Fermer une partie : la mienne, ou celle d'un autre si je modère.
    pub(crate) fn fermer(&self, partie: u64, moi: UserId, modere: bool) -> Option<ActionJeux> {
        self.connue(partie).filter(|p| modere || p.hote == moi).map(|p| ActionJeux::Fermer { partie: p.id })
    }

    /// Quelqu'un est-il dans une partie que je connais ? Son jeu peut y rester
    /// après son ki-chat.
    pub(crate) fn y_joue(&self, id: UserId) -> bool {
        self.toutes().any(|p| p.hote == id || p.dedans.contains(&id))
    }

    /// Poster une fiche dans un salon textuel : à qui est dans la partie.
    pub(crate) fn inviter(&self, partie: u64, salon: ChannelId, nom: &str, moi: UserId) -> Option<ActionJeux> {
        let p = self.connue(partie).filter(|p| p.hote == moi || p.dedans.contains(&moi))?;
        Some(ActionJeux::Inviter { partie: p.id, salon, nom: nom.chars().take(MAX_NOM_JEU).collect() })
    }

    fn demander(&mut self, attente: Attente) {
        self.attente = Some((attente, Instant::now()));
        self.suite = None;
        self.refus = None;
    }

    /// J'ai demandé à rejoindre cette partie, et ce n'est pas encore fait : le
    /// serveur n'a pas répondu, ou le jeu s'installe d'abord.
    pub(crate) fn en_route(&self, partie: u64) -> bool {
        matches!(&self.attente, Some((Attente::Entrer { partie: p, .. }, _)) if *p == partie)
            || matches!(&self.suite, Some(Suite::Rejoindre { partie: p }) if *p == partie)
    }

    /// Le billet reçu, s'il répond à mon geste : le jeu peut partir.
    pub(crate) fn billet(&mut self, partie: u64, billet: &str) -> Option<Depart> {
        let billet = trente_deux(billet)?;
        let (jeu, role) = match self.attente.as_ref().map(|(a, _)| a)? {
            // Le serveur peut donner le billet avant d'annoncer la partie.
            Attente::Ouvrir { jeu } => (jeu.clone(), Role::Hote),
            Attente::Entrer { partie: voulue, jeu, role } if *voulue == partie => (jeu.clone(), *role),
            Attente::Entrer { .. } => return None,
        };
        self.attente = None;
        self.entree = Some(partie);
        Some(Depart { jeu, role, billet })
    }

    /// Un geste refusé, par le serveur ou d'ici.
    pub(crate) fn refuser(&mut self, message: String) {
        self.attente = None;
        self.suite = None;
        self.refus = Some((message, Instant::now()));
    }

    pub(crate) fn refus(&self) -> Option<&str> {
        self.refus.as_ref().filter(|(_, quand)| quand.elapsed() < REFUS_VISIBLE).map(|(m, _)| m.as_str())
    }

    pub(crate) fn oublier_le_refus(&mut self) {
        self.refus = None;
    }

    // --- Après une installation ---

    /// Dès que le jeu sera installé, continuer.
    pub(crate) fn puis(&mut self, suite: Suite) {
        self.suite = Some(suite);
        self.refus = None;
    }

    pub(crate) fn suite(&self) -> Option<&Suite> {
        self.suite.as_ref()
    }

    /// L'installation a échoué, ou l'on n'en veut plus.
    pub(crate) fn renoncer(&mut self) {
        self.suite = None;
    }

    /// Un tour de garde : le serveur qui ne répond pas, la partie qui a fini
    /// pendant qu'on installait. `moi` : ce que je suis face au jeu de la
    /// suite. Rend la suite à faire maintenant.
    pub(crate) fn avancer(&mut self, moi: &Moi, installe: impl Fn(&str) -> bool) -> Option<Suite> {
        if self.attente.as_ref().is_some_and(|(_, quand)| quand.elapsed() > REPONSE) {
            self.refuser("le serveur ne répond pas : réessaie".into());
        }
        match self.suite.clone()? {
            Suite::Rejoindre { partie } => {
                let Some(p) = self.connue(partie) else {
                    self.refuser("la partie s'est terminée".into());
                    return None;
                };
                match self.acces(p, moi) {
                    Acces::Prete => self.suite.take(),
                    Acces::AInstaller | Acces::AMettreAJour | Acces::HoteArrive | Acces::Verification => None,
                    _ => {
                        self.suite = None;
                        None
                    }
                }
            }
            Suite::Ouvrir { jeu } => {
                if self.partie.is_some() {
                    self.refuser("une partie s'est ouverte entre-temps dans ton salon".into());
                    return None;
                }
                if installe(&jeu) && !moi.jeu_ouvert { self.suite.take() } else { None }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOI: UserId = 1;
    const KEVIN: UserId = 2;

    fn partie(id: u64, hote: UserId, phase: PhaseJeux) -> PartieJeux {
        let dedans = if phase == PhaseJeux::Ouverte { vec![hote] } else { vec![] };
        PartieJeux { id, jeu: "moulins".into(), version: "1.1".into(), hote, places: 3, phase, dedans, salon: Some(4) }
    }

    /// Ce que je peux faire de la partie de mon salon.
    fn ici(p: &Parties, moi: &Moi) -> Option<Acces> {
        p.partie().map(|la| p.acces(la, moi))
    }

    fn a_jour() -> Moi<'static> {
        Moi { id: MOI, installee: Some("1.1"), proposee: Some("1.1"), ..Default::default() }
    }

    fn billet() -> String {
        "ab".repeat(32)
    }

    /// Une partie que j'ai vue se préparer m'invite quand elle s'ouvre, une
    /// fois ; la mienne, jamais ; celle d'avant mon arrivée se voit sans bruit.
    #[test]
    fn l_invitation_sonne_une_fois() {
        let mut p = Parties::default();
        assert_eq!(p.recevoir(Some(partie(1, KEVIN, PhaseJeux::Preparation)), MOI), None);
        assert!(!p.invite(&a_jour()));
        let i = p.recevoir(Some(partie(1, KEVIN, PhaseJeux::Ouverte)), MOI);
        assert_eq!(i, Some(Invitation { hote: KEVIN, jeu: "moulins".into() }));
        assert_eq!(p.recevoir(Some(partie(1, KEVIN, PhaseJeux::Ouverte)), MOI), None);
        assert!(p.invite(&a_jour()));
        // Un jeu ouvert, ou plus de place : le bouton ne m'invite pas.
        assert!(!p.invite(&Moi { jeu_ouvert: true, ..a_jour() }));
        p.recevoir(Some(PartieJeux { dedans: vec![2, 3, 4], ..partie(1, KEVIN, PhaseJeux::Ouverte) }), MOI);
        assert!(!p.invite(&a_jour()));
        // En arrivant dans un salon.
        let mut p = Parties::default();
        assert_eq!(p.recevoir(Some(partie(2, KEVIN, PhaseJeux::Ouverte)), MOI), None);
        assert!(p.invite(&a_jour()));
        // La mienne.
        let mut p = Parties::default();
        p.recevoir(Some(partie(3, MOI, PhaseJeux::Preparation)), MOI);
        assert_eq!(p.recevoir(Some(partie(3, MOI, PhaseJeux::Ouverte)), MOI), None);
        assert!(!p.invite(&a_jour()));
        // Une partie mal formée n'en est pas une.
        let tordue = PartieJeux { jeu: "../moulins".into(), ..partie(4, KEVIN, PhaseJeux::Ouverte) };
        p.recevoir(Some(tordue), MOI);
        assert!(p.partie().is_none());
    }

    #[test]
    fn ce_que_je_peux_faire_d_une_partie() {
        let mut p = Parties::default();
        assert_eq!(ici(&p, &a_jour()), None);
        p.recevoir(Some(partie(1, KEVIN, PhaseJeux::Preparation)), MOI);
        assert_eq!(ici(&p, &a_jour()), Some(Acces::HoteArrive));
        for installee in [None, Some("1.0")] {
            assert_eq!(ici(&p, &Moi { installee, ..a_jour() }), Some(Acces::HoteArrive));
        }
        p.recevoir(Some(partie(1, KEVIN, PhaseJeux::Ouverte)), MOI);
        let avec = |installee, proposee, liste_en_lecture| {
            ici(&p, &Moi { installee, proposee, liste_en_lecture, ..a_jour() }).unwrap()
        };
        assert_eq!(avec(Some("1.1"), Some("1.1"), false), Acces::Prete);
        // La bonne version suffit, même si la liste en donne déjà une autre.
        assert_eq!(avec(Some("1.1"), Some("1.2"), false), Acces::Prete);
        assert_eq!(avec(None, Some("1.1"), false), Acces::AInstaller);
        assert_eq!(avec(Some("1.0"), Some("1.1"), false), Acces::AMettreAJour);
        // La liste ne donne pas la version de l'hôte : on la relit, puis on
        // sait que c'est lui qui est en retard.
        assert_eq!(avec(Some("1.2"), Some("1.2"), true), Acces::Verification);
        assert_eq!(avec(Some("1.2"), Some("1.2"), false), Acces::HoteEnRetard);
        assert_eq!(avec(None, None, false), Acces::Inconnu);
        assert_eq!(ici(&p, &Moi { jeu_ouvert: true, ..a_jour() }), Some(Acces::AutreJeu));
        p.recevoir(Some(PartieJeux { dedans: vec![2, 3, 4], ..partie(1, KEVIN, PhaseJeux::Ouverte) }), MOI);
        assert_eq!(ici(&p, &a_jour()), Some(Acces::Complete));
        p.recevoir(Some(PartieJeux { dedans: vec![2, 1], ..partie(1, KEVIN, PhaseJeux::Ouverte) }), MOI);
        assert_eq!(ici(&p, &a_jour()), Some(Acces::Dedans { d_ici: false }));
        // La mienne : la relancer tant que mon jeu n'est pas venu.
        p.recevoir(Some(partie(2, MOI, PhaseJeux::Preparation)), MOI);
        assert_eq!(ici(&p, &a_jour()), Some(Acces::Mienne { relancer: true }));
        assert_eq!(ici(&p, &Moi { jeu_ouvert: true, ..a_jour() }), Some(Acces::Mienne { relancer: false }));
        p.recevoir(Some(partie(2, MOI, PhaseJeux::Ouverte)), MOI);
        assert_eq!(ici(&p, &a_jour()), Some(Acces::Mienne { relancer: false }));
    }

    /// Un billet ne fait partir un jeu que s'il répond à un clic.
    #[test]
    fn un_billet_que_l_on_n_attend_pas_est_jete() {
        let mut p = Parties::default();
        p.recevoir(Some(partie(7, KEVIN, PhaseJeux::Ouverte)), MOI);
        assert!(p.billet(7, &billet()).is_none());
        assert_eq!(p.entrer(7, MOI), Some(ActionJeux::Entrer { partie: 7 }));
        assert_eq!(p.entrer(7, MOI), None, "un second clic n'envoie rien de plus");
        assert!(p.billet(8, &billet()).is_none(), "pas celui-là");
        assert!(p.billet(7, "ab").is_none(), "mal formé");
        let d = p.billet(7, &billet()).unwrap();
        assert_eq!((d.jeu.as_str(), d.role, d.billet), ("moulins", Role::Invite, [0xab; 32]));
        assert!(p.billet(7, &billet()).is_none(), "un clic, un jeu");
        // Entré une fois, le bouton n'insiste plus.
        assert!(!p.invite(&a_jour()));
        assert_eq!(ici(&p, &a_jour()), Some(Acces::Prete), "mais on peut y revenir");
    }

    /// Le serveur peut répondre au clic « Jouer avec le salon » dans les deux
    /// ordres : le billet, la partie.
    #[test]
    fn ouvrir_une_partie_dans_les_deux_ordres() {
        for billet_d_abord in [true, false] {
            let mut p = Parties::default();
            let a = p.ouvrir("moulins", "1.1", 4);
            assert_eq!(a, Some(ActionJeux::Ouvrir { jeu: "moulins".into(), version: "1.1".into(), places: 4 }));
            if !billet_d_abord {
                p.recevoir(Some(partie(9, MOI, PhaseJeux::Preparation)), MOI);
            }
            let d = p.billet(9, &billet()).unwrap();
            assert_eq!((d.jeu.as_str(), d.role), ("moulins", Role::Hote));
            p.recevoir(Some(partie(9, MOI, PhaseJeux::Preparation)), MOI);
            // Mon jeu n'a pas démarré : relancer redemande le même billet.
            assert_eq!(p.entrer(9, MOI), Some(ActionJeux::Entrer { partie: 9 }));
            assert_eq!(p.billet(9, &billet()).unwrap().role, Role::Hote);
            assert_eq!(p.fermer(9, MOI, false), Some(ActionJeux::Fermer { partie: 9 }));
            assert_eq!(p.fermer(9, KEVIN, false), None);
            // Qui modère ferme celle d'un autre — si elle existe.
            assert_eq!(p.fermer(9, KEVIN, true), Some(ActionJeux::Fermer { partie: 9 }));
            assert_eq!(p.fermer(8, KEVIN, true), None);
            assert_eq!(p.ouvrir("tours", "1.0", 2), None);
            assert!(p.refus().is_some());
        }
    }

    /// Son ki-chat fermé, son jeu peut rester : on le sait par les parties, de
    /// mon salon comme des fiches.
    #[test]
    fn qui_joue_se_sait() {
        let mut p = Parties::default();
        assert!(!p.y_joue(KEVIN));
        p.recevoir(Some(partie(1, KEVIN, PhaseJeux::Preparation)), MOI);
        assert!(p.y_joue(KEVIN) && !p.y_joue(3));
        p.recevoir_invitations(vec![PartieJeux { dedans: vec![5, 3], ..partie(2, 5, PhaseJeux::Ouverte) }]);
        assert!(p.y_joue(3) && p.y_joue(5) && !p.y_joue(MOI));
        p.recevoir_invitations(Vec::new());
        assert!(!p.y_joue(3));
    }

    /// Installer puis rejoindre : la suite attend la bonne version, l'hôte,
    /// et tombe si la partie finit.
    #[test]
    fn rejoindre_continue_apres_l_installation() {
        let mut p = Parties::default();
        p.recevoir(Some(partie(5, KEVIN, PhaseJeux::Preparation)), MOI);
        let suite = Suite::Rejoindre { partie: 5 };
        p.puis(suite.clone());
        let vieux = Moi { installee: Some("1.0"), ..a_jour() };
        assert_eq!(p.avancer(&vieux, |_| true), None);
        assert_eq!(p.avancer(&a_jour(), |_| true), None, "l'hôte n'est pas là");
        p.recevoir(Some(partie(5, KEVIN, PhaseJeux::Ouverte)), MOI);
        assert_eq!(p.avancer(&a_jour(), |_| true), Some(suite.clone()));
        assert_eq!(p.avancer(&a_jour(), |_| true), None, "une seule fois");
        // La partie finit pendant l'installation.
        p.puis(suite.clone());
        p.recevoir(None, MOI);
        assert_eq!(p.avancer(&vieux, |_| true), None);
        assert!(p.refus().unwrap().contains("terminée") && p.suite().is_none());
        // Elle se remplit.
        p.recevoir(Some(PartieJeux { dedans: vec![2, 3, 4], ..partie(5, KEVIN, PhaseJeux::Ouverte) }), MOI);
        p.puis(suite);
        assert_eq!(p.avancer(&a_jour(), |_| true), None);
        assert_eq!(p.suite(), None);
        // Ouvrir après une mise à jour.
        p.recevoir(None, MOI);
        p.puis(Suite::Ouvrir { jeu: "moulins".into() });
        assert_eq!(p.avancer(&a_jour(), |_| false), None);
        assert_eq!(p.avancer(&a_jour(), |j| j == "moulins"), Some(Suite::Ouvrir { jeu: "moulins".into() }));
    }

    /// Une fiche mène à sa partie sans passer par le vocal, et le dit quand
    /// elle est finie.
    #[test]
    fn une_fiche_mene_a_sa_partie_sans_le_vocal() {
        let mut p = Parties::default();
        assert_eq!(p.finie(8), None, "le serveur n'a encore rien dit");
        p.recevoir_invitations(vec![partie(8, KEVIN, PhaseJeux::Ouverte)]);
        assert_eq!((p.finie(8), p.finie(3)), (Some(false), Some(true)));
        assert!(!p.invite(&a_jour()), "la barre n'invite qu'à la partie de mon salon");
        assert_eq!(p.acces(p.connue(8).unwrap(), &a_jour()), Acces::Prete);
        assert_eq!(p.entrer(8, MOI), Some(ActionJeux::Entrer { partie: 8 }));
        assert!(p.en_route(8) && !p.en_route(3));
        // « Rejoindre » me fait aussi changer de salon : la partie du salon
        // d'avant s'en va, celle-ci arrive, et mon billet reste attendu.
        p.recevoir(None, MOI);
        p.recevoir(Some(partie(8, KEVIN, PhaseJeux::Ouverte)), MOI);
        assert_eq!(p.toutes().count(), 1, "la même, une seule fois");
        p.hors_salon();
        assert_eq!(p.billet(8, &billet()).unwrap().role, Role::Invite);
        // Installer d'abord : la suite tient sans le vocal.
        p.puis(Suite::Rejoindre { partie: 8 });
        p.hors_salon();
        assert!(p.en_route(8));
        // Dedans, je peux inviter à mon tour ; dehors, non.
        assert_eq!(p.inviter(8, 1, "Moulins", MOI), None);
        p.recevoir_invitations(vec![PartieJeux { dedans: vec![2, 1], ..partie(8, KEVIN, PhaseJeux::Ouverte) }]);
        let nom = "M".repeat(80);
        assert_eq!(
            p.inviter(8, 1, &nom, MOI),
            Some(ActionJeux::Inviter { partie: 8, salon: 1, nom: "M".repeat(MAX_NOM_JEU) })
        );
        // Finie : la suite tombe, et la raison se dit.
        p.recevoir_invitations(vec![]);
        assert_eq!(p.finie(8), Some(true));
        assert_eq!(p.avancer(&a_jour(), |_| true), None);
        assert!(p.refus().unwrap().contains("terminée"));
    }

    #[test]
    fn un_serveur_muet_se_dit() {
        let mut p = Parties::default();
        p.ouvrir("moulins", "1.1", 4).unwrap();
        let Some(tot) = Instant::now().checked_sub(REPONSE + Duration::from_secs(1)) else { return };
        p.attente.as_mut().unwrap().1 = tot;
        assert_eq!(p.avancer(&a_jour(), |_| true), None);
        assert!(p.refus().unwrap().contains("ne répond pas") && p.attente.is_none());
        // En quittant le salon, tout ce qui attendait tombe.
        p.recevoir(Some(partie(5, KEVIN, PhaseJeux::Ouverte)), MOI);
        p.puis(Suite::Rejoindre { partie: 5 });
        p.hors_salon();
        assert!(p.partie().is_none() && p.suite().is_none());
    }
}
