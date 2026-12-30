//! Les jeux dans ki-chat : ce qui relie la page (`jeux_page.rs`), les fiches
//! du fil (`jeux_fiche.rs`), la bibliothèque sur le disque
//! (`bibliotheque.rs`), les parties (`parties.rs`) et le jeu ouvert
//! (`lancement.rs`) au reste de l'application.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use eframe::egui;
use ki_protocol::{
    ActionJeux, CartePartie, ChannelId, ChannelInfo, ChannelKind, ClientMsg, Member, PartieJeux, PhaseJeux, UserId,
};
use ki_ui::icones::Icon;
use ki_ui::jetons::{couleur as theme, espace, marge};
use ki_ui::typo::Texte;

use crate::bibliotheque::{Bibliotheque, Etape, EtatListe, Travail};
use crate::jeux_fiche;
use crate::jeux_page::{self, Action, Case, Etat, PageJeux, Partie, Personne, Vide, Vocal, Vue};
use crate::lancement::{self, Code, Ouvert, Role};
use crate::parties::{Acces, Depart, Moi, Parties, Suite};
use crate::ui::{self, Ton};
use crate::{modules, sfx, KiApp};

/// Une partie dont la version n'est ni la mienne ni celle de la liste fait
/// relire la liste ; pas plus souvent que ça.
const RELECTURE: Duration = Duration::from_secs(5 * 60);
/// Et jamais deux relectures de suite pour ça, quel que soit le nombre de
/// parties : n'importe qui peut en ouvrir.
const ENTRE_DEUX_RELECTURES: Duration = Duration::from_secs(60);
/// Une partie s'annonce d'un son et d'un clignotement ; les suivantes, dans la
/// minute, se voient seulement.
const ENTRE_DEUX_SIGNAUX: Duration = Duration::from_secs(60);
/// Le serveur ne prend qu'une fiche par partie et par salon en une minute : le
/// bouton le dit pendant ce temps.
const ENTRE_DEUX_FICHES: Duration = Duration::from_secs(60);
/// Un refus qui arrive si tôt après une fiche parle d'elle.
const REFUS_DE_FICHE: Duration = Duration::from_secs(5);

/// Un jeu qui s'est arrêté tout seul, et ce qu'on y faisait.
struct Arret {
    jeu: String,
    /// Ce qui s'est passé, en une phrase.
    phrase: String,
    /// La partie où l'on jouait ; `None`, seul.
    partie: Option<u64>,
}

/// Ce que d'autres que moi peuvent provoquer, et qui ne se fait pas plus
/// souvent que son délai.
#[derive(Default)]
struct Cadence(Option<Instant>);

impl Cadence {
    /// Est-ce permis maintenant ? Si oui, le délai repart.
    fn passe(&mut self, maintenant: Instant, delai: Duration) -> bool {
        let libre = self.0.is_none_or(|avant| maintenant.saturating_duration_since(avant) >= delai);
        if libre {
            self.0 = Some(maintenant);
        }
        libre
    }
}

pub(crate) struct Jeux {
    pub(crate) page: PageJeux,
    biblio: Bibliotheque,
    pub(crate) parties: Parties,
    ouvert: Option<Ouvert>,
    arret: Option<Arret>,
    /// Le salon vocal au dernier passage : le quitter fait oublier sa partie.
    salon: Option<ChannelId>,
    /// Les parties pour lesquelles la liste a été relue, et quand.
    relues: HashMap<u64, Instant>,
    relectures: Cadence,
    signaux: Cadence,
    /// Poster une fiche dès que la partie que j'ouvre est prête.
    inviter_en_ouvrant: bool,
    /// Où la poster, une fois qu'elle l'est.
    a_inviter: Option<ChannelId>,
    /// Les fiches postées d'ici : la partie, le salon, quand.
    invites: Vec<(u64, ChannelId, Instant)>,
}

impl Jeux {
    pub(crate) fn charger() -> Self {
        Self::avec(Bibliotheque::charger())
    }

    fn avec(biblio: Bibliotheque) -> Self {
        Self {
            page: PageJeux::default(),
            biblio,
            parties: Parties::default(),
            ouvert: None,
            arret: None,
            salon: None,
            relues: HashMap::new(),
            relectures: Cadence::default(),
            signaux: Cadence::default(),
            inviter_en_ouvrant: false,
            a_inviter: None,
            invites: Vec::new(),
        }
    }

    /// Combien de jeux la page montre.
    pub(crate) fn nombre(&self) -> usize {
        self.biblio.fiches().len()
    }

    /// Le nom de tous les jeux que je connais.
    pub(crate) fn noms(&self) -> impl Iterator<Item = String> + '_ {
        self.biblio.fiches().iter().map(|f| f.jeu.nom.clone())
    }

    /// Le jeu ouvert d'ici : de quoi dire aux autres à quoi je joue.
    pub(crate) fn nom_du_jeu_ouvert(&self) -> Option<&str> {
        self.ouvert.as_ref().map(|o| o.nom.as_str())
    }

    /// Ce que l'outil de test rapporte : l'état, sans aucun secret.
    #[cfg(all(debug_assertions, windows))]
    pub(crate) fn pour_l_essai(&self, moi: Option<UserId>) -> serde_json::Value {
        let jeux: Vec<_> = self
            .biblio
            .fiches()
            .iter()
            .map(|f| {
                serde_json::json!({
                    "id": f.jeu.id,
                    "version": f.jeu.version,
                    "installee": f.installe.as_ref().map(|i| i.jeu.version.clone()),
                    "echec": self.biblio.echec(&f.jeu.id),
                })
            })
            .collect();
        serde_json::json!({
            "page": self.page.ouverte,
            "liste": format!("{:?}", self.biblio.etat()),
            "jeux": jeux,
            "travail": self.biblio.travail().map(|t| format!("{} {:?} {}/{}", t.id, t.etape, t.fait, t.total)),
            "ouvert": self.ouvert.as_ref().map(|o| format!("{} {:?}", o.jeu, o.role)),
            "arrete": self.arret.as_ref().map(|a| a.jeu.clone()),
            "partie": self.parties.partie().map(|p| p.id),
            "parties": self.parties.toutes().map(|p| serde_json::json!({
                "partie": format!("{p:?}"),
                "acces": moi.map(|id| format!("{:?}", self.acces(p, id))),
            })).collect::<Vec<_>>(),
            "refus": self.parties.refus(),
        })
    }

    fn acces(&self, p: &PartieJeux, id: UserId) -> Acces {
        let mut m = moi(&self.biblio, &p.jeu, self.ouvert.is_some(), id);
        // Sa relecture attend son tour : d'ici là, on ne sait pas encore si
        // c'est l'hôte qui est en retard, ou ma liste.
        m.liste_en_lecture |= !self.relues.contains_key(&p.id);
        self.parties.acces(p, &m)
    }

    /// Des hôtes ont un jeu ou une version que je ne connais pas : ma liste a
    /// peut-être changé depuis que je l'ai lue. Rend vrai s'il faut la relire
    /// maintenant ; une seule lecture répond pour toutes ces parties.
    fn liste_a_relire(&mut self, id: UserId, maintenant: Instant) -> bool {
        self.relues.retain(|_, quand| maintenant.saturating_duration_since(*quand) < RELECTURE);
        let inconnues: Vec<u64> = self
            .parties
            .toutes()
            .filter(|p| {
                let m = moi(&self.biblio, &p.jeu, false, id);
                let connue = [m.installee, m.proposee].contains(&Some(p.version.as_str()));
                p.hote != id && !connue && !self.relues.contains_key(&p.id)
            })
            .map(|p| p.id)
            .collect();
        if inconnues.is_empty() || !self.relectures.passe(maintenant, ENTRE_DEUX_RELECTURES) {
            return false;
        }
        self.relues.extend(inconnues.into_iter().map(|partie| (partie, maintenant)));
        true
    }

    fn est_ouvert(&self, id: &str) -> bool {
        self.ouvert.as_ref().is_some_and(|o| o.jeu == id)
    }

    /// Le nom d'un jeu, si la liste le connaît.
    fn nom(&self, id: &str) -> Option<String> {
        self.biblio.fiche(id).map(|f| f.jeu.nom.clone())
    }

    /// Installé, et à la version de la liste : ce qu'il faut pour ouvrir une
    /// partie que les autres pourront rejoindre.
    fn a_jour(&self, id: &str) -> bool {
        a_jour(&self.biblio, id)
    }
}

fn a_jour(biblio: &Bibliotheque, id: &str) -> bool {
    biblio.fiche(id).is_some_and(|f| f.propose && f.installe.is_some() && !f.a_mettre_a_jour())
}

/// Ce que je suis, face à une partie de ce jeu.
fn moi<'a>(biblio: &'a Bibliotheque, jeu: &str, jeu_ouvert: bool, id: UserId) -> Moi<'a> {
    let fiche = biblio.fiche(jeu);
    Moi {
        id,
        installee: fiche.and_then(|f| f.installe.as_ref()).map(|i| i.jeu.version.as_str()),
        proposee: fiche.filter(|f| f.propose).map(|f| f.jeu.version.as_str()),
        liste_en_lecture: biblio.lecture_en_cours(),
        jeu_ouvert,
    }
}

/// De quoi montrer une partie : ma bibliothèque, et les gens et les salons du
/// serveur. Emprunté champ par champ : le fil dessine ses fiches pendant que
/// ses messages et ses membres sont sortis de l'état.
pub(crate) struct Regard<'a> {
    pub(crate) jeux: &'a Jeux,
    pub(crate) membres: &'a [Member],
    pub(crate) photos: &'a HashMap<UserId, (String, egui::TextureHandle)>,
    pub(crate) salons: &'a [ChannelInfo],
    pub(crate) moi: UserId,
    /// Le salon vocal où je suis.
    pub(crate) vocal: Option<ChannelId>,
    pub(crate) vocal_permis: bool,
    /// J'ai le droit d'expulser : le serveur me laisse fermer n'importe quelle
    /// partie.
    pub(crate) modere: bool,
}

impl Regard<'_> {
    pub(crate) fn personne(&self, id: UserId) -> Personne {
        Personne { nom: nom_du_membre(self.membres, id), photo: self.photos.get(&id).map(|(_, t)| t.clone()) }
    }

    fn partie(&self, p: &PartieJeux) -> Partie {
        let biblio = &self.jeux.biblio;
        let nom_du_salon = |id: ChannelId| self.salons.iter().find(|s| s.id == id).map(|s| s.name.clone());
        let vocal = match p.salon.and_then(|id| Some((id, nom_du_salon(id)?))) {
            Some((id, _)) if self.vocal == Some(id) => Vocal::DejaLa,
            Some((_, nom)) if self.vocal_permis => Vocal::Aussi { nom, quitte: self.vocal.and_then(nom_du_salon) },
            _ => Vocal::Interdit,
        };
        Partie {
            id: p.id,
            jeu: p.jeu.clone(),
            nom: self.jeux.nom(&p.jeu),
            hote: self.personne(p.hote),
            dedans: p.dedans.iter().map(|id| self.personne(*id)).collect(),
            places: p.places,
            acces: self.jeux.acces(p, self.moi),
            poids: biblio.fiche(&p.jeu).map_or(0, |f| f.jeu.taille),
            en_route: self.jeux.parties.en_route(p.id),
            avance: biblio.travail().filter(|t| t.id == p.jeu).map(|t| avance(&t)),
            vocal,
            j_en_suis: p.hote == self.moi || p.dedans.contains(&self.moi),
            fermable: self.modere || p.hote == self.moi,
        }
    }

    /// La fiche d'un message : le jeu selon ma liste — son nom et son image —,
    /// et la partie selon le serveur.
    pub(crate) fn fiche(&self, carte: &CartePartie) -> jeux_fiche::Fiche {
        let connu = self.jeux.biblio.fiche(&carte.jeu).map(|f| &f.jeu);
        let etat = match self.jeux.parties.connue(carte.id) {
            Some(_) if !modules::PRIS_EN_CHARGE => jeux_fiche::Etat::PasIci,
            Some(p) => jeux_fiche::Etat::EnCours(Box::new(self.partie(p))),
            None if self.jeux.parties.finie(carte.id) == Some(true) => jeux_fiche::Etat::Finie,
            None => jeux_fiche::Etat::Attente,
        };
        jeux_fiche::Fiche {
            jeu: carte.jeu.clone(),
            nom: connu.map_or_else(|| carte.nom.clone(), |j| j.nom.clone()),
            image: connu.and_then(|j| self.jeux.biblio.image_prete(j, false)),
            etat,
        }
    }
}

fn nom_du_membre(membres: &[Member], id: UserId) -> String {
    let membre = membres.iter().find(|m| m.user_id == id);
    membre.map_or("Quelqu'un".into(), |m| ki_protocol::safe_display(&m.username, ki_protocol::MAX_USERNAME))
}

/// Un travail, tel qu'on le lit : ce qu'il fait, et où il en est.
fn avance(t: &Travail) -> (&'static str, Option<f32>) {
    let part = (t.total > 0).then(|| t.fait as f32 / t.total as f32);
    match t.etape {
        Etape::Telechargement => ("Téléchargement", part),
        Etape::MiseEnPlace => ("Mise en place", part),
        Etape::Retrait => ("Désinstallation", None),
    }
}

/// Où poster une invitation : « général » d'abord, sinon le salon qu'on lit,
/// puis les autres. Pas les salons d'une porte web, qui s'effacent.
fn salons_ou_inviter(salons: &[ChannelInfo], courant: Option<ChannelId>) -> Vec<(ChannelId, String)> {
    let mut ou: Vec<_> = salons.iter().filter(|s| s.kind == ChannelKind::Text && s.expire_le.is_none()).collect();
    ou.sort_by_key(|s| {
        let general = jeux_page::simplifie(&s.name).starts_with("general");
        (!general, courant != Some(s.id))
    });
    ou.into_iter().map(|s| (s.id, s.name.clone())).collect()
}

impl KiApp {
    /// La page tient la place du chat.
    pub(crate) fn jeux_au_centre(&self) -> bool {
        self.jeux.page.ouverte
    }

    pub(crate) fn ouvrir_les_jeux(&mut self, ctx: &egui::Context) {
        self.retour_au_chat();
        // Les réglages en page passeraient devant.
        if self.reglages.en_page {
            self.show_settings = false;
        }
        self.jeux.page.ouvrir(None);
        self.jeux.biblio.page_ouverte(ctx);
    }

    pub(crate) fn fermer_les_jeux(&mut self) {
        if self.jeux.page.ouverte {
            self.jeux.page.fermer();
        }
    }

    pub(crate) fn jeux_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let vue = self.vue_des_jeux();
        let actions = egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(theme::BG_BASE()).inner_margin(marge::egale(espace::XL)))
            .show(ui, |ui| self.jeux.page.show(ui, &vue))
            .inner;
        for action in actions {
            self.executer_jeux(action, &ctx);
        }
    }

    /// Le bouton de la barre : « Rejoindre » quand on m'attend.
    pub(crate) fn bouton_des_jeux(&mut self, ui: &mut egui::Ui, etroite: bool) {
        if !modules::PRIS_EN_CHARGE {
            return;
        }
        if let Some(invitation) = self.invitation_aux_jeux() {
            // Barre tout en icônes : la phrase est au-dessus du fil.
            let icones = self.rupture < crate::mise_en_page::Rupture::Normale;
            let bouton = if icones {
                ui::Bouton::icone_seule(Icon::Manette).couleur(theme::ACCENT())
            } else {
                ui::Bouton::new("Rejoindre").icone(Icon::Manette).teinte(Ton::Accent)
            };
            let bouton = bouton.show(ui);
            if bouton.on_hover_text(invitation).clicked() {
                self.repondre_a_l_invitation(&ui.ctx().clone());
            }
            return;
        }
        let bulle = "les jeux du groupe, seul ou avec ceux de ton salon vocal";
        if crate::barre::bouton_de_barre(ui, etroite, Icon::Manette, "Jeux").on_hover_text(bulle).clicked() {
            if self.jeux_au_centre() {
                self.fermer_les_jeux();
            } else {
                self.ouvrir_les_jeux(&ui.ctx().clone());
            }
        }
    }

    /// Au-dessus du fil : on joue dans mon salon, et je n'y suis pas encore.
    pub(crate) fn bandeau_des_jeux(&mut self, ui: &mut egui::Ui) {
        let Some(phrase) = self.invitation_aux_jeux() else { return };
        egui::Panel::top("chat_jeux")
            .frame(egui::Frame::NONE.fill(theme::BG_RAISED()).inner_margin(marge::symetrique(espace::XL, espace::M)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui::glyph(ui, Icon::Manette, 16.0, theme::ACCENT());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui::Bouton::new("Rejoindre").icone(Icon::Play).show(ui).clicked() {
                            self.repondre_a_l_invitation(&ui.ctx().clone());
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ki_ui::emoji::label_tronque(ui, Texte::Libelle.riche_ton(ui, Ton::Neutre, phrase));
                        });
                    });
                });
            });
    }

    /// « Kévin joue à Moulins dans ton salon », tant qu'on m'y attend.
    fn invitation_aux_jeux(&self) -> Option<String> {
        let id = self.session.my_id?;
        let j = &self.jeux;
        let partie = j.parties.partie().filter(|p| j.parties.invite(&moi(&j.biblio, &p.jeu, j.ouvert.is_some(), id)))?;
        Some(self.phrase_de_partie(partie.hote, &partie.jeu))
    }

    fn phrase_de_partie(&self, hote: UserId, jeu: &str) -> String {
        let jeu = self.jeux.nom(jeu).unwrap_or_else(|| "un jeu".into());
        format!("{} joue à {jeu} dans ton salon", nom_du_membre(&self.session.members, hote))
    }

    /// Un clic sur l'invitation : la page, et le jeu avec elle si tout est
    /// prêt. S'il faut installer, la page le propose d'abord.
    fn repondre_a_l_invitation(&mut self, ctx: &egui::Context) {
        self.ouvrir_les_jeux(ctx);
        let Some((partie, id)) = self.jeux.parties.partie().zip(self.session.my_id) else { return };
        if self.jeux.acces(partie, id) == Acces::Prete {
            let partie = partie.id;
            self.executer_jeux(Action::Rejoindre { partie, vocal: false }, ctx);
        }
    }

    /// Ce que la page montre en ce moment.
    fn vue_des_jeux(&self) -> Vue {
        let j = &self.jeux;
        let travail = j.biblio.travail();
        let jeux = j
            .biblio
            .fiches()
            .iter()
            .map(|f| {
                let id = &f.jeu.id;
                let etat = match travail.as_ref().filter(|t| t.id == *id) {
                    Some(t) => {
                        let (quoi, part) = avance(t);
                        Etat::EnCours { quoi, part }
                    }
                    None if j.biblio.attend(id) => Etat::EnAttente,
                    None if f.installe.is_none() => Etat::AInstaller,
                    None if f.a_mettre_a_jour() => Etat::MiseAJour,
                    None => Etat::Installe,
                };
                Case {
                    etat,
                    installee: f.installe.as_ref().map(|i| (i.jeu.version.clone(), i.place)),
                    propose: f.propose,
                    ouvert: j.est_ouvert(id),
                    echec: j.biblio.echec(id).map(str::to_string),
                    vignette: j.biblio.image_prete(&f.jeu, false),
                    grande: j.biblio.image_prete(&f.jeu, true),
                    jeu: f.jeu.clone(),
                }
            })
            .collect();
        let regard = self.session.my_id.map(|moi| Regard {
            jeux: j,
            membres: &self.session.members,
            photos: &self.avatars,
            salons: &self.session.channels,
            moi,
            vocal: self.session.voice_channel,
            vocal_permis: self.can(ki_protocol::perm::CONNECT_VOICE),
            modere: self.can(ki_protocol::perm::KICK),
        });
        let parties = regard.map_or(Vec::new(), |r| j.parties.toutes().map(|p| r.partie(p)).collect());
        let empechement = if !j.parties.servi {
            Some("Pour jouer à plusieurs, ton serveur doit d'abord être mis à jour.")
        } else if self.session.voice_channel.is_none() {
            Some("Pour jouer à plusieurs, rejoins d'abord un salon vocal.")
        } else if j.parties.partie().is_some() {
            Some("Une partie est déjà ouverte dans ton salon.")
        } else {
            None
        };
        Vue {
            jeux,
            vide: match j.biblio.etat() {
                EtatListe::PasOuverte => Vide::PasOuverte,
                EtatListe::Attente => Vide::Attente,
                EtatListe::Absente | EtatListe::Prete => Vide::Aucun,
                EtatListe::Echec(e) => Vide::Echec(e.clone()),
            },
            souci: j.biblio.souci.clone(),
            lecture_en_cours: j.biblio.lecture_en_cours(),
            parties,
            salons: salons_ou_inviter(&self.session.channels, self.session.current),
            invites: j.invites.iter().map(|(partie, salon, _)| (*partie, *salon)).collect(),
            inviter_en_ouvrant: j.inviter_en_ouvrant,
            empechement,
            jeu_ouvert: j.ouvert.as_ref().map(|o| o.nom.clone()),
            arrete: j.arret.as_ref().map(|a| a.phrase.clone()),
            arrete_dans: j.arret.as_ref().and_then(|a| a.partie),
            refus: j.parties.refus().map(str::to_string),
            maj_auto: self.reglages.jeux_maj_auto,
        }
    }

    pub(crate) fn executer_jeux(&mut self, action: Action, ctx: &egui::Context) {
        let j = &mut self.jeux;
        let demande = match action {
            Action::Fermer => {
                self.fermer_les_jeux();
                None
            }
            Action::Actualiser => {
                j.biblio.lire_la_liste(ctx);
                None
            }
            Action::Image { jeu, grande } => {
                j.biblio.demander_image(ctx, &jeu, grande);
                None
            }
            Action::Installer(id) => {
                j.biblio.installer(&id);
                None
            }
            Action::Annuler(id) => {
                j.biblio.annuler(&id);
                j.parties.renoncer();
                None
            }
            Action::Desinstaller(id) => {
                j.biblio.desinstaller(&id);
                None
            }
            Action::OublierEchec(id) => {
                j.biblio.oublier_l_echec(&id);
                None
            }
            Action::JouerSeul(id) => {
                self.lancer_le_jeu(&id, Role::Seul, None, ctx);
                None
            }
            Action::JouerAvecLeSalon(id) => {
                let salon = salons_ou_inviter(&self.session.channels, self.session.current).first().map(|(id, _)| *id);
                j.a_inviter = salon.filter(|_| j.inviter_en_ouvrant);
                self.ouvrir_une_partie(&id)
            }
            Action::Rejoindre { partie, vocal } => self.rejoindre_la_partie(partie, vocal),
            Action::Relancer(partie) => self.session.my_id.and_then(|id| j.parties.entrer(partie, id)),
            Action::FermerLaPartie(partie) => {
                let modere = ki_protocol::perm::has(self.session.my_perms, ki_protocol::perm::KICK);
                self.session.my_id.and_then(|id| j.parties.fermer(partie, id, modere))
            }
            Action::Inviter { partie, salon } => self.poster_une_fiche(partie, salon),
            Action::InviterEnOuvrant(oui) => {
                j.inviter_en_ouvrant = oui;
                None
            }
            Action::Reprendre => match j.arret.take() {
                Some(Arret { jeu, partie: None, .. }) => {
                    self.lancer_le_jeu(&jeu, Role::Seul, None, ctx);
                    None
                }
                Some(Arret { partie: Some(partie), .. }) => {
                    if j.parties.connue(partie).is_none() {
                        j.parties.refuser("la partie s'est terminée".into());
                    }
                    self.session.my_id.and_then(|id| j.parties.entrer(partie, id))
                }
                None => None,
            },
            Action::OublierLArret => {
                j.arret = None;
                None
            }
            Action::OublierLeRefus => {
                j.parties.oublier_le_refus();
                None
            }
            Action::MajAuto(oui) => {
                self.reglages.jeux_maj_auto = oui;
                None
            }
        };
        self.demander_aux_jeux(demande);
    }

    /// Cette partie dure encore, et je l'héberge ou je modère.
    pub(crate) fn je_peux_fermer(&self, partie: u64) -> bool {
        let modere = self.can(ki_protocol::perm::KICK);
        self.session.my_id.is_some_and(|id| self.jeux.parties.fermer(partie, id, modere).is_some())
    }

    fn demander_aux_jeux(&self, demande: Option<ActionJeux>) {
        if let Some(action) = demande {
            self.send(ClientMsg::Jeux { action });
        }
    }

    /// Rejoint une partie, et son salon vocal si on l'a voulu. Le vocal
    /// d'abord : si le serveur le refuse, il le dit, et le jeu s'ouvre quand
    /// même — une fiche n'en a pas besoin.
    fn rejoindre_la_partie(&mut self, partie: u64, vocal: bool) -> Option<ActionJeux> {
        let id = self.session.my_id?;
        let p = self.jeux.parties.connue(partie)?;
        let (jeu, salon, acces) = (p.jeu.clone(), p.salon, self.jeux.acces(p, id));
        if let Some(salon) = salon.filter(|_| vocal) {
            self.join_voice(salon);
        }
        let j = &mut self.jeux;
        match acces {
            Acces::AInstaller | Acces::AMettreAJour => {
                j.biblio.installer(&jeu);
                j.parties.puis(Suite::Rejoindre { partie });
                None
            }
            Acces::Prete | Acces::Dedans { d_ici: false } => j.parties.entrer(partie, id),
            _ => None,
        }
    }

    /// Poste une fiche dans un salon textuel. Le serveur ne connaît du jeu que
    /// son identifiant : le nom vient d'ici.
    fn poster_une_fiche(&mut self, partie: u64, salon: ChannelId) -> Option<ActionJeux> {
        let id = self.session.my_id?;
        let j = &mut self.jeux;
        let nom = j.nom(&j.parties.connue(partie)?.jeu)?;
        let action = j.parties.inviter(partie, salon, &nom, id)?;
        j.invites.push((partie, salon, Instant::now()));
        Some(action)
    }

    /// Ouvre une partie dans mon salon ; met d'abord le jeu à jour s'il ne
    /// l'est pas, sans quoi personne ne pourrait la rejoindre.
    fn ouvrir_une_partie(&mut self, id: &str) -> Option<ActionJeux> {
        let j = &mut self.jeux;
        if !j.a_jour(id) {
            j.biblio.installer(id);
            j.parties.puis(Suite::Ouvrir { jeu: id.to_string() });
            return None;
        }
        let jeu = j.biblio.fiche(id)?.jeu.clone();
        j.parties.ouvrir(&jeu.id, &jeu.version, jeu.joueurs.1)
    }

    /// Lance le jeu, avec son code s'il va dans une partie.
    fn lancer_le_jeu(&mut self, id: &str, role: Role, code: Option<Code>, ctx: &egui::Context) {
        let j = &mut self.jeux;
        if let Some(ouvert) = &j.ouvert {
            let deja = format!("{} est ouvert : ferme-le d'abord", ouvert.nom);
            return j.parties.refuser(deja);
        }
        let (Some((dossier, programme)), Some(nom)) = (j.biblio.programme(id), j.nom(id)) else {
            return j.parties.refuser("ce jeu n'est plus sur ce PC : réinstalle-le".into());
        };
        let pseudo = self
            .session
            .my_id
            .and_then(|moi| self.session.members.iter().find(|m| m.user_id == moi))
            .map_or(self.username.trim(), |m| m.username.as_str());
        match lancement::lancer((&dossier, &programme), (id, &nom), pseudo, role, code, ctx) {
            Ok(ouvert) => {
                j.ouvert = Some(ouvert);
                j.arret = None;
                j.parties.oublier_le_refus();
            }
            Err(e) => j.parties.refuser(e),
        }
    }

    // --- Ce que dit le serveur ---

    pub(crate) fn recevoir_partie(&mut self, partie: Option<PartieJeux>) {
        let Some(moi) = self.session.my_id else { return };
        let invitation = self.jeux.parties.recevoir(partie, moi);
        // La mienne est prête : la fiche promise part, ceux qui la lisent
        // peuvent venir tout de suite.
        let prete = self.jeux.parties.partie().filter(|p| p.hote == moi && p.phase == PhaseJeux::Ouverte).map(|p| p.id);
        if let Some((partie, salon)) = prete.and_then(|p| Some((p, self.jeux.a_inviter.take()?))) {
            let demande = self.poster_une_fiche(partie, salon);
            self.demander_aux_jeux(demande);
        }
        // Une fois par partie, avec les moyens de ki-chat, et rien pour qui
        // ne veut pas être dérangé — ou joue déjà.
        let Some(i) = invitation.filter(|_| self.jeux.ouvert.is_none() && self.reglages.notif.previent(true)) else {
            return;
        };
        // Ouvrir et fermer en boucle ne fait pas sonner en boucle : le bandeau
        // et le bouton « Rejoindre » suffisent.
        if !self.jeux.signaux.passe(Instant::now(), ENTRE_DEUX_SIGNAUX) {
            return;
        }
        let phrase = self.phrase_de_partie(i.hote, &i.jeu);
        self.play_sfx(sfx::JEU);
        self.wants_attention = true;
        self.overlay.annoncer(phrase);
    }

    /// Mon billet est arrivé : le jeu part avec. Il ne s'écrit nulle part.
    pub(crate) fn recevoir_billet(&mut self, partie: u64, billet: &str) {
        let Some(Depart { jeu, role, billet }) = self.jeux.parties.billet(partie, billet) else { return };
        // L'adresse où ce ki-chat est vraiment connecté, et l'empreinte qu'il
        // a vérifiée : pas ce que quelqu'un a tapé, ni ce qu'un nom de domaine
        // dirait à présent.
        let serveur = self.session.conn.as_ref().and_then(|c| c.connexion()).map(|c| c.remote_address());
        let code = serveur
            .zip(lancement::trente_deux(&self.server_fingerprint))
            .and_then(|(serveur, empreinte)| Code::nouveau(serveur, &empreinte, &billet));
        match code {
            Some(code) => self.lancer_le_jeu(&jeu, role, Some(code), &self.app_ctx.clone()),
            None => self.jeux.parties.refuser("la connexion au serveur s'est coupée : réessaie".into()),
        }
    }

    pub(crate) fn recevoir_refus_des_jeux(&mut self, message: &str) {
        self.jeux.invites.retain(|(_, _, quand)| quand.elapsed() > REFUS_DE_FICHE);
        self.jeux.a_inviter = None;
        self.jeux.parties.refuser(ki_protocol::safe_display(message, 200));
    }

    // --- Le tour de garde ---

    /// À chaque passage de la logique, fenêtre réduite comprise.
    pub(crate) fn tick_jeux(&mut self, ctx: &egui::Context) {
        if !modules::PRIS_EN_CHARGE {
            return;
        }
        let j = &mut self.jeux;
        if let Some(fin) = j.ouvert.as_ref().and_then(Ouvert::fini) {
            if let Some((o, phrase)) = j.ouvert.take().and_then(|o| fin.phrase(&o.nom).map(|p| (o, p))) {
                let partie = j.parties.entree().filter(|_| o.role != Role::Seul);
                // La page le dit, avec de quoi reprendre ; ailleurs, une ligne.
                if !j.page.ouverte {
                    self.info = Some(phrase.clone());
                }
                j.arret = Some(Arret { jeu: o.jeu, phrase, partie });
            }
        }
        let ouvert = j.ouvert.as_ref().map(|o| o.jeu.clone());
        j.biblio.avancer(ctx, self.reglages.jeux_maj_auto, &|id| ouvert.as_deref() == Some(id));

        let salon = self.session.voice_channel;
        if salon.is_none() && j.salon.is_some() {
            j.parties.hors_salon();
        }
        j.salon = salon;
        j.invites.retain(|(_, _, quand)| quand.elapsed() < ENTRE_DEUX_FICHES);
        let Some(id) = self.session.my_id else { return };

        if j.liste_a_relire(id, Instant::now()) {
            j.biblio.lire_la_liste(ctx);
        }

        // Ce qui devait suivre une installation.
        let jeu = match j.parties.suite() {
            Some(Suite::Ouvrir { jeu }) => Some(jeu.clone()),
            Some(Suite::Rejoindre { partie }) => j.parties.connue(*partie).map(|p| p.jeu.clone()),
            None => None,
        };
        if let Some(echec) = jeu.as_ref().and_then(|jeu| j.biblio.echec(jeu).map(str::to_string)) {
            j.parties.refuser(echec);
        }
        let biblio = &j.biblio;
        let m = moi(biblio, jeu.as_deref().unwrap_or_default(), j.ouvert.is_some(), id);
        let suite = j.parties.avancer(&m, |jeu| a_jour(biblio, jeu));
        let demande = match suite {
            Some(Suite::Rejoindre { partie }) => self.jeux.parties.entrer(partie, id),
            Some(Suite::Ouvrir { jeu }) => self.ouvrir_une_partie(&jeu),
            None => None,
        };
        self.demander_aux_jeux(demande);

        // Page fermée, le clic venait d'une fiche du fil : la raison se dit là
        // où l'on est.
        let j = &mut self.jeux;
        if !j.page.ouverte && j.parties.refus().is_some() {
            self.info = j.parties.refus().map(str::to_string);
            j.parties.oublier_le_refus();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn des_parties_en_boucle_ne_sonnent_pas_en_boucle() {
        let (mut signaux, t) = (Cadence::default(), Instant::now());
        let passent = (0..125).filter(|s| signaux.passe(t + Duration::from_secs(*s), ENTRE_DEUX_SIGNAUX)).count();
        assert_eq!(passent, 3, "à 0, 60 et 120 s");
    }

    /// Une relecture répond pour toutes les parties inconnues du moment ; les
    /// suivantes attendent leur tour, et le disent.
    #[test]
    fn la_liste_ne_se_relit_pas_a_chaque_partie() {
        let (moi, kevin, t) = (1, 2, Instant::now());
        let partie = |id, hote| PartieJeux {
            id,
            salon: None,
            jeu: "inconnu".into(),
            version: "1.0".into(),
            hote,
            places: 4,
            phase: PhaseJeux::Ouverte,
            dedans: vec![hote],
        };
        let dans = |s| t + Duration::from_secs(s);
        let mut j = Jeux::avec(Bibliotheque::neuve(None, None));
        j.parties.recevoir_invitations(vec![partie(1, moi)]);
        assert!(!j.liste_a_relire(moi, t), "la mienne n'apprend rien");
        j.parties.recevoir_invitations(vec![partie(2, kevin), partie(3, kevin)]);
        assert_eq!(j.acces(&partie(2, kevin), moi), Acces::Verification);
        assert!(j.liste_a_relire(moi, t));
        assert_eq!([2, 3].map(|id| j.acces(&partie(id, kevin), moi)), [Acces::Inconnu; 2]);
        // Un numéro neuf toutes les secondes : une lecture par minute.
        let lues = (1..=120)
            .filter(|s| {
                j.parties.recevoir_invitations(vec![partie(100 + s, kevin)]);
                j.liste_a_relire(moi, dans(*s))
            })
            .count();
        assert_eq!(lues, 2);
        j.parties.recevoir_invitations(vec![partie(500, kevin)]);
        assert!(!j.liste_a_relire(moi, dans(130)));
        assert_eq!(j.acces(&partie(500, kevin), moi), Acces::Verification);
        assert!(j.liste_a_relire(moi, dans(180)), "son tour est venu");
        // La même partie ne se redemande pas avant longtemps.
        assert!(!j.liste_a_relire(moi, dans(300)));
        assert!(j.liste_a_relire(moi, dans(180) + RELECTURE));
    }

    #[test]
    fn general_est_propose_d_abord() {
        let salon = |id, nom: &str, kind| ChannelInfo {
            id,
            name: nom.into(),
            kind,
            position: 0,
            locked: false,
            allowed_roles: None,
            expire_le: None,
            debit_hd: None,
        };
        let mut salons = vec![
            salon(1, "annonces", ChannelKind::Text),
            salon(2, "Général", ChannelKind::Text),
            salon(3, "Général", ChannelKind::Voice),
            salon(4, "clips", ChannelKind::Text),
            ChannelInfo { expire_le: Some(9), ..salon(5, "porte", ChannelKind::Text) },
        ];
        let ids = |s: &[ChannelInfo], courant| salons_ou_inviter(s, courant).into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(ids(&salons, Some(4)), [2, 4, 1]);
        // Sans « général », celui qu'on lit.
        salons.remove(1);
        assert_eq!(ids(&salons, Some(4)), [4, 1]);
        assert_eq!(ids(&salons, None), [1, 4]);
    }
}
