//! Les soirées prévues dans ki-chat : ce qui relie la carte du fil
//! (`soiree_carte.rs`) au serveur, au formulaire et aux rappels.
//!
//! Rien ne se garde ici : la soirée vit dans son message, et c'est le serveur
//! qui sait l'heure de prévenir. Un rappel passe par les moyens des autres
//! notifications, se tait pour qui ne veut pas être dérangé, et ne fait pas de
//! bruit pendant une partie.

use std::time::{Duration, Instant};

use chrono::Local;
use eframe::egui;
use ki_protocol::{
    ActionSoiree, ChannelId, ChatRecord, ClientMsg, JeuEtat, MotifSoiree, MsgRef, PartieSoiree, PhaseSoiree,
    ReponseSoiree, SoireeDuSalon, SoireePrevue, UserId, SOIREE_JEU_MAX, SOIREE_MOT_MAX,
};
use ki_ui::fenetre::Modale;
use ki_ui::jetons::espace;

use crate::jeux_ui::Regard;
use crate::soiree_carte::{self as carte, Carte, Clip, Demande, Formulaire, Geste, Partie, Resume};
use crate::{medias, sfx, soiree_dates as dates, visionneuse, KiApp};

/// Un rappel reste sous les yeux jusque-là, ou jusqu'à ce qu'on le ferme.
const RESTE: Duration = Duration::from_secs(10 * 60);
const RAPPELS_MAX: usize = 3;

struct Rappel {
    salon: ChannelId,
    message: MsgRef,
    jeu: String,
    quand: u64,
    motif: MotifSoiree,
    recu: Instant,
}

/// Le formulaire ouvert, et ce qu'il change.
struct Ouvert {
    salon: ChannelId,
    /// La soirée à changer ; `None`, une nouvelle.
    message: Option<MsgRef>,
    formulaire: Formulaire,
}

#[derive(Default)]
pub(crate) struct Soirees {
    /// Ce serveur les connaît.
    pub(crate) servies: bool,
    ouvert: Option<Ouvert>,
    rappels: Vec<Rappel>,
}

impl Soirees {
    /// Connecté : une demande partie juste avant une coupure n'aura pas de
    /// réponse, son bouton se rend.
    pub(crate) fn sur_bienvenue(&mut self, servies: bool) {
        self.servies = servies;
        if let Some(o) = &mut self.ouvert {
            o.formulaire.envoye = false;
        }
    }

    pub(crate) fn oublier(&mut self) {
        *self = Self::default();
    }
}

/// Ce que je peux faire des soirées d'un salon.
#[derive(Clone, Copy)]
pub(crate) struct Droits {
    moi: Option<UserId>,
    propose: bool,
    modere: bool,
}

impl Droits {
    /// Cette soirée est à moi de la changer : la mienne, ou celle d'un autre
    /// quand je peux supprimer ses messages.
    pub(crate) fn peut_changer(&self, msg: &ChatRecord) -> bool {
        let en_vie = msg.soiree.as_ref().is_some_and(|s| s.phase == PhaseSoiree::Prevue);
        en_vie && (self.modere || self.propose && Some(msg.user_id) == self.moi)
    }
}

/// Ce que dit le serveur vient d'autrui : mêmes règles d'affichage que le
/// reste. `None` : une soirée d'un état qu'on ne connaît pas, le message
/// redevient son texte.
pub(crate) fn nettoyer(mut s: SoireePrevue) -> Option<SoireePrevue> {
    if s.phase == PhaseSoiree::Inconnue {
        return None;
    }
    s.jeu = ki_protocol::safe_display(&s.jeu, SOIREE_JEU_MAX);
    if s.jeu.trim().is_empty() {
        s.jeu = "Une soirée".into();
    }
    s.mot = ki_protocol::safe_display(&s.mot, SOIREE_MOT_MAX);
    if let Some(r) = &mut s.resume {
        r.clips.retain(|c| medias::looks_like_video(&c.url));
        for clip in &mut r.clips {
            clip.titre = ki_protocol::safe_display(&clip.titre, 80);
        }
        for p in &mut r.parties {
            p.carte = ki_protocol::safe_display(&p.carte, 20);
            for j in &mut p.joueurs {
                j.agent = ki_protocol::safe_display(&j.agent, 20);
            }
        }
    }
    Some(s)
}

impl Regard<'_> {
    /// La carte d'un message : les gens de ce serveur, et ma réponse.
    pub(crate) fn soiree(&self, s: &SoireePrevue) -> Carte {
        let gens = |ids: &[UserId]| ids.iter().map(|id| self.personne(*id)).collect();
        let resume = s.resume.as_ref().map(|r| Resume {
            debut: r.debut,
            fin: r.fin,
            presents: r.presents.iter().map(|p| (self.personne(p.user_id), p.secondes)).collect(),
            clips: r
                .clips
                .iter()
                .map(|c| Clip {
                    titre: if c.titre.is_empty() { medias::nom_du_fichier(&c.url) } else { c.titre.clone() },
                    par: self.personne(c.message.user_id).nom,
                    url: c.url.clone(),
                })
                .collect(),
            parties: r.parties.iter().map(|p| self.partie_valorant(p)).collect(),
        });
        Carte {
            jeu: s.jeu.clone(),
            quand: s.quand,
            mot: s.mot.clone(),
            phase: s.phase,
            reponses: [gens(&s.oui), gens(&s.peut_etre), gens(&s.non)],
            la_mienne: s.reponse_de(self.moi),
            resume,
        }
    }

    fn partie_valorant(&self, p: &PartieSoiree) -> Partie {
        let premier = p.joueurs.first();
        // Les uns contre les autres : ni gagnée, ni perdue.
        let ensemble = p.joueurs.iter().all(|j| Some(j.gagne) == premier.map(|j| j.gagne));
        Partie {
            carte: if p.carte.is_empty() { "Une partie".into() } else { p.carte.clone() },
            manches: premier.map_or((0, 0), |j| j.manches),
            gagne: premier.and_then(|j| j.gagne).filter(|_| ensemble),
            joueurs: p
                .joueurs
                .iter()
                .map(|j| {
                    let agent = if j.agent.is_empty() { String::new() } else { format!(" · {}", j.agent) };
                    format!("{}{agent} · {}/{}/{}", self.personne(j.user_id).nom, j.kills, j.deaths, j.assists)
                })
                .collect(),
        }
    }
}

/// Sans doublon, casse ignorée, dans l'ordre.
fn uniques(noms: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut vus = std::collections::HashSet::new();
    noms.into_iter()
        .filter(|n| {
            let n = n.trim();
            !n.is_empty() && n.chars().count() <= SOIREE_JEU_MAX && vus.insert(n.to_lowercase())
        })
        .collect()
}

impl KiApp {
    /// Ce salon peut recevoir une soirée de ma part.
    pub(crate) fn peut_proposer_une_soiree(&self) -> bool {
        self.soirees.servies && self.session.current.is_some() && self.can(ki_protocol::perm::SEND_MESSAGE)
    }

    /// Ouvre le formulaire d'une nouvelle soirée dans le salon qu'on lit.
    pub(crate) fn proposer_une_soiree(&mut self, jeu: &str) {
        let Some(salon) = self.session.current else { return };
        let formulaire = Formulaire::nouveau(jeu, self.jeux_connus(), Local::now());
        self.soirees.ouvert = Some(Ouvert { salon, message: None, formulaire });
    }

    /// Les jeux du moment d'abord : ceux auxquels on joue, ceux des dernières
    /// soirées de ce salon, puis ceux de la page « Jeux ».
    fn jeux_connus(&self) -> Vec<String> {
        const VALORANT: &str = "VALORANT";
        let en_cours = self.session.members.iter().filter_map(|m| m.jeu.as_ref()).map(|j| match j.est_valorant() {
            true => VALORANT.to_string(),
            false => ki_protocol::safe_display(&j.nom, SOIREE_JEU_MAX),
        });
        let dernieres = self.session.messages.iter().rev().filter_map(|m| m.soiree.as_ref()).map(|s| s.jeu.clone());
        uniques(en_cours.chain(dernieres).chain(self.jeux.noms()).chain([VALORANT.to_string()]))
    }

    pub(crate) fn droits_de_soiree(&self) -> Droits {
        Droits {
            moi: self.session.my_id,
            propose: self.peut_proposer_une_soiree(),
            modere: self.soirees.servies && self.can(ki_protocol::perm::DELETE_MESSAGES),
        }
    }

    pub(crate) fn changer_la_soiree(&mut self, msg: &ChatRecord) {
        let (Some(salon), Some(s)) = (self.session.current, &msg.soiree) else { return };
        let formulaire = Formulaire::de(&s.jeu, &s.mot, s.quand, self.jeux_connus(), Local::now());
        let message = Some(MsgRef { user_id: msg.user_id, ts: msg.ts });
        self.soirees.ouvert = Some(Ouvert { salon, message, formulaire });
    }

    /// Un clic sur la carte de ce message.
    pub(crate) fn geste_de_soiree(&mut self, message: MsgRef, geste: Geste) {
        match geste {
            Geste::Repondre(reponse) => self.repondre_a_la_soiree(message, reponse),
            Geste::Clip(url) => self.ouvrir_visionneuse(visionneuse::Cible::Video(url)),
        }
    }

    fn repondre_a_la_soiree(&mut self, message: MsgRef, reponse: ReponseSoiree) {
        if let Some(salon) = self.session.current.filter(|_| self.soirees.servies) {
            self.send(ClientMsg::SoireePrevue { action: ActionSoiree::Repondre { salon, message, reponse } });
        }
    }

    // --- Ce que dit le serveur ---

    pub(crate) fn recevoir_soiree(&mut self, recue: SoireeDuSalon) {
        let SoireeDuSalon { salon, message, soiree } = recue;
        let soiree = nettoyer(soiree);
        let en_vie = soiree.as_ref().is_some_and(|s| s.phase == PhaseSoiree::Prevue);
        // Ce que j'ai demandé est fait : le formulaire se range.
        let moi = self.session.my_id;
        self.soirees.ouvert.take_if(|o| {
            o.salon == salon
                && match o.message {
                    Some(change) => change == message && (o.formulaire.envoye || !en_vie),
                    None => o.formulaire.envoye && Some(message.user_id) == moi,
                }
        });
        // Finie ou annulée, il n'est plus temps de rappeler qu'elle commence.
        if !en_vie {
            self.soirees
                .rappels
                .retain(|r| r.message != message || r.salon != salon || r.motif == MotifSoiree::Annulee);
        }
        if self.session.current == Some(salon) {
            let cible = self.session.messages.iter_mut().find(|m| m.user_id == message.user_id && m.ts == message.ts);
            if let Some(m) = cible {
                m.soiree = soiree.map(Box::new);
            }
        }
    }

    pub(crate) fn recevoir_refus_de_soiree(&mut self, message: &str) {
        let message = ki_protocol::safe_display(message, 200);
        match self.soirees.ouvert.as_mut().filter(|o| o.formulaire.envoye) {
            Some(o) => {
                o.formulaire.envoye = false;
                o.formulaire.refus = Some(message);
            }
            None => self.info = Some(message),
        }
    }

    pub(crate) fn recevoir_rappel(&mut self, salon: ChannelId, message: MsgRef, jeu: &str, quand: u64, motif: MotifSoiree) {
        if !self.session.channels.iter().any(|c| c.id == salon) {
            return;
        }
        let jeu = ki_protocol::safe_display(jeu, SOIREE_JEU_MAX);
        let phrase = carte::phrase_du_rappel(&jeu, quand, motif, Local::now());
        // Le dernier mot sur une soirée remplace les précédents.
        let rappels = &mut self.soirees.rappels;
        rappels.retain(|r| r.message != message || r.salon != salon);
        if rappels.len() >= RAPPELS_MAX {
            rappels.remove(0);
        }
        rappels.push(Rappel { salon, message, jeu, quand, motif, recu: Instant::now() });
        if !self.reglages.notif.previent(true) {
            return;
        }
        // En pleine partie : une ligne par-dessus le jeu, sans bruit.
        if !self.en_pleine_partie() {
            self.play_sfx(sfx::MENTION);
            self.wants_attention = true;
        }
        self.overlay.annoncer(phrase);
    }

    fn en_pleine_partie(&self) -> bool {
        let joue = |j: &ki_protocol::JeuStatut| !j.est_valorant() || matches!(j.etat, JeuEtat::PreGame | JeuEtat::EnJeu);
        self.jeux.nom_du_jeu_ouvert().is_some() || self.jeu_envoye.as_ref().is_some_and(joue)
    }

    // --- À l'écran ---

    pub(crate) fn soirees_ui(&mut self, ctx: &egui::Context) {
        self.formulaire_de_soiree(ctx);
        self.rappels_de_soiree(ctx);
    }

    fn formulaire_de_soiree(&mut self, ctx: &egui::Context) {
        let Some(o) = &mut self.soirees.ouvert else { return };
        let titre = if o.message.is_some() { "Changer la soirée" } else { "Proposer une soirée" };
        let maintenant = Local::now();
        let sortie = Modale::new("soiree", titre)
            .largeur(560.0)
            .show(ctx, |ui| carte::formulaire(ui, &mut o.formulaire, maintenant));
        let demande = if sortie.fermee { Some(Demande::Fermer) } else { sortie.inner };
        let (salon, message) = (o.salon, o.message);
        let action = match demande {
            None => return,
            Some(Demande::Fermer) => {
                self.soirees.ouvert = None;
                return;
            }
            Some(Demande::AnnulerLaSoiree) => {
                let Some(message) = message else { return };
                ActionSoiree::Annuler { salon, message, decalage_min: dates::decalage(&maintenant) }
            }
            Some(Demande::Envoyer { quand, decalage_min }) => {
                let (jeu, mot) = (o.formulaire.jeu.trim().to_string(), o.formulaire.mot.trim().to_string());
                match message {
                    None => ActionSoiree::Creer { salon, jeu, quand, mot, decalage_min },
                    Some(message) => ActionSoiree::Modifier { salon, message, jeu, quand, mot, decalage_min },
                }
            }
        };
        o.formulaire.envoye = true;
        o.formulaire.refus = None;
        self.send(ClientMsg::SoireePrevue { action });
    }

    fn rappels_de_soiree(&mut self, ctx: &egui::Context) {
        self.soirees.rappels.retain(|r| r.recu.elapsed() < RESTE + Duration::from_millis(match r.motif {
            // Celui du quart d'heure tient jusqu'à celui de l'heure.
            MotifSoiree::Bientot => ki_protocol::SOIREE_RAPPEL_MS,
            _ => 0,
        }));
        if self.soirees.rappels.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_secs(30));
        let maintenant = Local::now();
        let mut choix = None;
        egui::Area::new(egui::Id::unique("rappels-de-soiree"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 56.0])
            .show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 2.0 * espace::XL).min(380.0));
                ui.spacing_mut().item_spacing.y = espace::S;
                for (i, r) in self.soirees.rappels.iter().enumerate() {
                    let motif = match r.motif {
                        MotifSoiree::Bientot if dates::millis(&maintenant) >= r.quand => MotifSoiree::Maintenant,
                        motif => motif,
                    };
                    let phrase = carte::phrase_du_rappel(&r.jeu, r.quand, motif, maintenant);
                    let salon = self.session.channels.iter().find(|c| c.id == r.salon).map_or("", |c| c.name.as_str());
                    if let Some(voir) = ui.push_id(i, |ui| carte::rappel(ui, &phrase, salon, motif == MotifSoiree::Annulee)).inner {
                        choix = Some((i, voir));
                    }
                }
            });
        let Some((i, voir)) = choix else { return };
        let r = self.soirees.rappels.remove(i);
        if voir {
            self.retour_au_chat();
            let ici = self.session.current == Some(r.salon);
            let derniere = self.session.messages.last().is_some_and(|m| m.user_id == r.message.user_id && m.ts == r.message.ts);
            if ici && derniere {
                self.fil_au_bas = true;
            } else {
                self.sauter_a(r.salon, r.message.ts);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ki_protocol::{ClipSoiree, ResumeSoiree};

    #[test]
    fn une_soiree_recue_se_nettoie() {
        let message = MsgRef { user_id: 1, ts: 1 };
        let clip = |url: &str| ClipSoiree { message, titre: "a\u{202e}b".into(), url: url.into() };
        let s = SoireePrevue {
            jeu: "\u{202e}".into(),
            mot: "x".repeat(5000),
            phase: PhaseSoiree::Passee,
            resume: Some(ResumeSoiree {
                clips: vec![clip("https://exemple.test/files/a/clip.mp4"), clip("javascript:alert(1)")],
                ..Default::default()
            }),
            ..Default::default()
        };
        let propre = nettoyer(s.clone()).unwrap();
        assert_eq!(propre.jeu, "Une soirée");
        assert!(propre.mot.chars().count() <= SOIREE_MOT_MAX + 1);
        let clips = propre.resume.unwrap().clips;
        assert_eq!(clips.len(), 1);
        assert!(!clips[0].titre.contains('\u{202e}'));
        // Un état d'une version plus récente : le message redevient son texte.
        assert_eq!(nettoyer(SoireePrevue { phase: PhaseSoiree::Inconnue, ..s }), None);
    }

    #[test]
    fn chacun_change_la_sienne() {
        let msg = |phase| ChatRecord {
            user_id: 7,
            soiree: Some(Box::new(SoireePrevue { phase, ..Default::default() })),
            ..Default::default()
        };
        let droits = |moi, propose, modere| Droits { moi: Some(moi), propose, modere };
        let prevue = msg(PhaseSoiree::Prevue);
        assert!(droits(7, true, false).peut_changer(&prevue));
        assert!(!droits(7, false, false).peut_changer(&prevue), "privé de parole");
        assert!(!droits(8, true, false).peut_changer(&prevue));
        assert!(droits(8, false, true).peut_changer(&prevue));
        assert!(!droits(7, true, true).peut_changer(&msg(PhaseSoiree::Passee)));
        assert!(!droits(7, true, true).peut_changer(&ChatRecord { user_id: 7, ..Default::default() }));
    }

    #[test]
    fn les_jeux_proposes_ne_se_repetent_pas() {
        let noms = ["VALORANT", "Meules", "valorant", " ", "meules", "Banquise"].map(String::from);
        assert_eq!(uniques(noms), ["VALORANT", "Meules", "Banquise"]);
        assert!(uniques([String::from_utf8(vec![b'x'; 60]).unwrap()]).is_empty());
    }
}
