//! Les messages privés : une conversation à deux, que personne d'autre ne
//! voit et que le serveur efface au bout de quarante-huit heures.
//!
//! Rien ne se décide ici : c'est le serveur qui ne les porte qu'aux deux
//! membres et qui les efface. Le client montre ce qu'il en reçoit, et cesse
//! de montrer un message dès qu'il a fait son temps.

use std::collections::HashMap;

use eframe::egui::{self, Sense, Vec2};
use ki_protocol::{ApercuPrive, ClientMsg, MessagePrive, UserId, PRIVE_DUREE_MS};
use ki_ui::fenetre::Modale;
use ki_ui::flex::Flex;
use ki_ui::jetons::{espace, marge, rayon};
use ki_ui::typo::Texte;

use crate::formats::{day_label, format_time};
use crate::icons::Icon;
use crate::porte_ui::maintenant_ms;
use crate::saisie::menu_edition;
use crate::theme::{self, ACCENT};
use crate::ui::Ton;
use crate::{fil, icons, safe_name, ui, KiApp, PIED_MARGE};

/// Une conversation avec un membre, telle que ce client la connaît.
#[derive(Default)]
struct Conversation {
    messages: Vec<MessagePrive>,
    /// Ce qu'on n'y a pas lu.
    non_lus: u32,
    /// L'heure de son dernier message : l'ordre de la liste.
    dernier_ts: u64,
    /// Demandée au serveur depuis cette connexion.
    demandee: bool,
    /// Ce qu'on était en train d'y écrire.
    saisie: String,
}

/// Ce que le client retient des messages privés.
#[derive(Default)]
pub(crate) struct Prives {
    /// Le serveur porte les messages privés (`Welcome.prives`).
    pub(crate) servi: bool,
    /// La conversation qui tient la place du chat.
    pub(crate) ouvert: Option<UserId>,
    conversations: HashMap<UserId, Conversation>,
    focus: bool,
    /// La confirmation d'effacement est à l'écran.
    effacement: bool,
}

fn propre(mut message: MessagePrive) -> MessagePrive {
    message.texte = ki_protocol::safe_display(&message.texte, 64 * 1024);
    message
}

fn vivant(ts: u64, maintenant: u64) -> bool {
    maintenant.saturating_sub(ts) < PRIVE_DUREE_MS
}

/// Ce qu'il reste à vivre à un message, en clair : « 47 h », « 12 min ».
fn reste(ts: u64, maintenant: u64) -> String {
    let ms = (ts + PRIVE_DUREE_MS).saturating_sub(maintenant);
    match ms / 60_000 {
        0 => "moins d'une minute".into(),
        m @ 1..=59 => format!("{m} min"),
        m => format!("{} h", m / 60),
    }
}

impl Prives {
    /// La session se ferme : ce qui venait du serveur s'oublie. La
    /// conversation ouverte et les textes en cours restent — une reconnexion
    /// les retrouve.
    pub(crate) fn oublier(&mut self) {
        self.servi = false;
        self.effacement = false;
        for c in self.conversations.values_mut() {
            c.messages.clear();
            c.non_lus = 0;
            c.dernier_ts = 0;
            c.demandee = false;
        }
        self.conversations.retain(|id, c| Some(*id) == self.ouvert || !c.saisie.trim().is_empty());
    }

    /// Un serveur vient de nous accueillir. Rend la conversation restée
    /// ouverte, à lui redemander.
    pub(crate) fn sur_bienvenue(&mut self, servi: bool) -> Option<UserId> {
        self.servi = servi;
        let ouvert = self.ouvert.filter(|_| servi)?;
        self.conversations.entry(ouvert).or_default().demandee = true;
        Some(ouvert)
    }

    /// Les conversations en vie d'après le serveur, et ce qu'on n'y a pas
    /// lu : à la connexion, et quand un autre de nos appareils a lu.
    pub(crate) fn sur_apercus(&mut self, apercus: Vec<ApercuPrive>) {
        for c in self.conversations.values_mut() {
            c.non_lus = 0;
        }
        for a in apercus {
            let c = self.conversations.entry(a.avec).or_default();
            c.non_lus = a.non_lus;
            c.dernier_ts = c.dernier_ts.max(a.dernier_ts);
        }
    }

    /// Un message de plus. Rend vrai s'il vient de l'autre et qu'on ne
    /// l'avait pas sous les yeux : de quoi prévenir. `sous_les_yeux` : la
    /// fenêtre est au premier plan.
    pub(crate) fn sur_message(&mut self, moi: Option<UserId>, avec: UserId, message: MessagePrive, sous_les_yeux: bool) -> bool {
        let lue = self.ouvert == Some(avec) && sous_les_yeux;
        let c = self.conversations.entry(avec).or_default();
        if c.messages.iter().any(|m| m.ts == message.ts) {
            return false;
        }
        let de_l_autre = Some(message.de) != moi;
        c.dernier_ts = c.dernier_ts.max(message.ts);
        c.messages.push(propre(message));
        if de_l_autre && !lue {
            c.non_lus = c.non_lus.saturating_add(1);
        }
        de_l_autre && !lue
    }

    /// La conversation entière, telle que le serveur la tient — vide s'il
    /// vient de l'effacer.
    pub(crate) fn sur_conversation(&mut self, avec: UserId, messages: Vec<MessagePrive>) {
        let c = self.conversations.entry(avec).or_default();
        c.messages = messages.into_iter().map(propre).collect();
        c.dernier_ts = c.messages.last().map_or(0, |m| m.ts);
        if c.messages.is_empty() {
            c.non_lus = 0;
        }
    }

    /// Ce qui a fait son temps ne se montre plus, sans attendre le serveur.
    fn purger(&mut self, maintenant: u64) {
        for c in self.conversations.values_mut() {
            c.messages.retain(|m| vivant(m.ts, maintenant));
            if !vivant(c.dernier_ts, maintenant) {
                c.dernier_ts = 0;
                c.non_lus = 0;
            }
        }
    }

    /// Ce qu'on n'a pas lu de ce membre : le chiffre de la pastille, sur sa
    /// ligne dans la liste des membres. Rien pour des messages expirés.
    pub(crate) fn non_lus(&self, avec: UserId) -> u32 {
        let maintenant = maintenant_ms();
        self.conversations.get(&avec).filter(|c| vivant(c.dernier_ts, maintenant)).map_or(0, |c| c.non_lus)
    }

    /// Ce qu'on n'a pas lu en tout : de quoi le signaler quand la liste des
    /// membres est rangée.
    pub(crate) fn a_lire(&self) -> u32 {
        let maintenant = maintenant_ms();
        self.conversations
            .values()
            .filter(|c| vivant(c.dernier_ts, maintenant))
            .fold(0, |total, c| total.saturating_add(c.non_lus))
    }
}

impl KiApp {
    /// Le pseudo d'un membre, connecté ou non.
    fn pseudo_de(&self, id: UserId) -> String {
        self.session
            .members
            .iter()
            .find(|m| m.user_id == id)
            .map_or_else(|| "membre parti".to_string(), |m| safe_name(&m.username))
    }

    /// Ouvre la conversation privée avec ce membre à la place du chat, et la
    /// demande au serveur la première fois.
    pub(crate) fn ouvrir_prive(&mut self, avec: UserId) {
        if !self.prives.servi || Some(avec) == self.session.my_id || crate::membres::est_bot(avec) {
            return;
        }
        self.retour_au_chat();
        self.prives.ouvert = Some(avec);
        self.prives.focus = true;
        let c = self.prives.conversations.entry(avec).or_default();
        if !std::mem::replace(&mut c.demandee, true) {
            self.send(ClientMsg::PriveHistorique { avec });
        }
    }

    /// La conversation privée ouverte, dans la colonne des salons : elle dit
    /// où l'on est, puisqu'aucun salon n'est alors « celui qu'on lit ». Les
    /// autres conversations ne s'y listent pas — elles s'ouvrent depuis la
    /// liste des membres, où leur pastille attend.
    pub(crate) fn ligne_du_prive_ouvert(&mut self, ui: &mut egui::Ui) {
        let Some(avec) = self.prives.ouvert.filter(|_| self.prives.servi) else { return };
        ui.add_space(espace::M);
        ui::section_label(ui, "Message privé");
        let pseudo = self.pseudo_de(avec);
        crate::salons::ligne_de_salon(ui, &pseudo, true, Icon::Chat, None, crate::salons::Marque::Aucune)
            .on_hover_text("entre vous deux seulement — effacé au bout de 48 heures");
    }

    /// Une conversation privée : en-tête, messages, saisie.
    pub(crate) fn prive_panel(&mut self, ui: &mut egui::Ui, avec: UserId) {
        let ctx = &ui.ctx().clone();
        let maintenant = maintenant_ms();
        self.prives.purger(maintenant);
        let moi = self.session.my_id.unwrap_or(0);
        let mon_pseudo = self.username.clone();
        let son_pseudo = self.pseudo_de(avec);
        let existe = self.session.members.iter().any(|m| m.user_id == avec);
        let focus = std::mem::take(&mut self.prives.focus);
        let au_premier_plan = self.window_focused;
        let mut fermer = false;
        let mut a_envoyer = None;
        let mut lu_jusqu_a = None;

        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(theme::BG_BASE())).show(ui, |ui| {
            let c = self.prives.conversations.entry(avec).or_default();
            // Sous les yeux : c'est lu, ici et sur nos autres appareils.
            if au_premier_plan && c.non_lus > 0 {
                c.non_lus = 0;
                lu_jusqu_a = Some(c.dernier_ts);
            }
            egui::Panel::top("prive_tete")
                .frame(egui::Frame::NONE.fill(theme::BG_BASE()).inner_margin(marge::symetrique(espace::XL, espace::L)))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui::glyph(ui, Icon::Chat, 17.0, ACCENT());
                        ui.label(Texte::TitreSection.riche(ui, &son_pseudo));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui::Bouton::icone_seule(Icon::Close).bulle("Revenir au chat (Échap)").show(ui).clicked() {
                                fermer = true;
                            }
                            if !c.messages.is_empty()
                                && ui::Bouton::icone_seule(Icon::Trash)
                                    .bulle("Effacer la conversation maintenant, chez vous deux")
                                    .show(ui)
                                    .clicked()
                            {
                                self.prives.effacement = true;
                            }
                        });
                    });
                    ui.add_space(espace::XS);
                    ui.label(Texte::Aide.riche(
                        ui,
                        format!(
                            "Entre toi et {son_pseudo} seulement : ni les autres membres ni les administrateurs ne le lisent dans ki-chat. \
                             Chaque message s'efface tout seul 48 heures après son envoi."
                        ),
                    ));
                    // Ce que le serveur refuse (« tu écris trop vite ») se
                    // dit ici aussi : le chat est caché.
                    if let Some(erreur) = self.error.clone() {
                        ui.add_space(espace::M);
                        if ui::bandeau_fermable(ui, Ton::Alerte, &erreur) {
                            self.error = None;
                        }
                    }
                });

            egui::Panel::bottom("prive_saisie")
                .frame(egui::Frame::NONE.fill(theme::BG_BASE()).inner_margin(egui::Margin {
                    left: 16,
                    right: 16,
                    top: PIED_MARGE as i8,
                    bottom: PIED_MARGE as i8,
                }))
                .show(ui, |ui| {
                    if existe {
                        a_envoyer = zone_de_saisie(ui, avec, &son_pseudo, &mut c.saisie, focus);
                    } else {
                        ui.label(Texte::Libelle.riche(ui, "Ce membre n'est plus sur le serveur."));
                    }
                });

            egui::CentralPanel::default().frame(egui::Frame::NONE.fill(theme::BG_BASE())).show(ui, |ui| {
                if c.messages.is_empty() {
                    accueil(ui, &son_pseudo);
                    return;
                }
                let photo = |id: UserId| self.avatars.get(&id).map(|(_, t)| t);
                egui::ScrollArea::vertical().id_salt(("prive-fil", avec)).auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = espace::XS;
                    let mut jour = String::new();
                    for m in &c.messages {
                        let du_jour = day_label(m.ts);
                        if du_jour != jour {
                            fil::day_separator(ui, &du_jour);
                            jour = du_jour;
                        }
                        let (pseudo, image) = if m.de == moi { (mon_pseudo.as_str(), photo(moi)) } else { (son_pseudo.as_str(), photo(avec)) };
                        tour(ui, pseudo, image, m.ts, maintenant, |ui| {
                            fil::message_body(ui, &m.texte, &[], None, (m.de, m.ts));
                        });
                    }
                    ui.add_space(espace::L);
                });
            });
        });
        // Les durées restantes avancent d'elles-mêmes, et un message qui
        // expire s'en va sans qu'on touche à rien.
        ctx.request_repaint_after(std::time::Duration::from_secs(30));

        if self.prives.effacement {
            let (mut oui, mut non) = (false, false);
            let boite = Modale::new("prive-effacer", "Effacer la conversation ?").largeur(340.0).show(ctx, |ui| {
                ui.label(Texte::Libelle.riche(
                    ui,
                    format!("Tous vos messages disparaissent tout de suite, chez toi comme chez {son_pseudo}. On ne peut pas revenir en arrière."),
                ));
                ui.add_space(espace::L);
                ui.horizontal(|ui| {
                    oui = ui::Bouton::new("Effacer").icone(Icon::Trash).teinte(Ton::Danger).show(ui).clicked();
                    non = ui::Bouton::new("Annuler").icone(Icon::Close).show(ui).clicked();
                });
            });
            if oui {
                self.send(ClientMsg::PriveEffacer { avec });
            }
            if oui || non || boite.fermee {
                self.prives.effacement = false;
            }
        }
        if let Some(ts) = lu_jusqu_a {
            self.send(ClientMsg::PriveLu { avec, ts });
        }
        if let Some(texte) = a_envoyer {
            self.send(ClientMsg::PriveEnvoyer { a: avec, texte });
        }
        if fermer {
            self.prives.ouvert = None;
        }
    }
}

/// Un message : l'avatar, qui parle, l'heure, ce qu'il lui reste à vivre,
/// puis `corps`.
fn tour(ui: &mut egui::Ui, pseudo: &str, photo: Option<&egui::TextureHandle>, ts: u64, maintenant: u64, corps: impl FnOnce(&mut egui::Ui)) {
    const GOUTTIERE: f32 = 36.0;
    ui.add_space(7.0);
    ui.horizontal_top(|ui| {
        ui.add_space(espace::XL);
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(GOUTTIERE), Sense::hover());
        ui::paint_avatar(ui.painter(), rect, pseudo, false, photo, theme::BG_BASE());
        ui.add_space(espace::L);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = espace::M;
                ui.label(Texte::Corps.gras(ui, pseudo).color(theme::color_for(pseudo)));
                ui.label(Texte::Aide.riche(ui, format_time(ts)));
                ui.label(Texte::Aide.riche_ton(ui, Ton::Pale, format!("s'efface dans {}", reste(ts, maintenant))));
            });
            ui.add_space(1.0);
            corps(ui);
        });
    });
    ui.add_space(espace::XXS);
}

/// Devant une conversation vide : ce que c'est, en deux lignes.
fn accueil(ui: &mut egui::Ui, pseudo: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.25).max(30.0));
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
        icons::draw(ui.painter(), rect, Icon::Chat, theme::BORDER());
        ui.add_space(espace::L);
        ui.label(Texte::Corps.riche_ton(ui, Ton::Discret, format!("Écris à {pseudo}")));
        ui.add_space(espace::XS);
        ui.label(Texte::Libelle.riche_ton(
            ui,
            Ton::Pale,
            "Un compte à partager, un mot à dire à part : personne d'autre ne le verra, et il s'effacera dans 48 heures.",
        ));
    });
}

/// La zone de saisie. Rend le message à envoyer.
fn zone_de_saisie(ui: &mut egui::Ui, avec: UserId, pseudo: &str, saisie: &mut String, focus: bool) -> Option<String> {
    let mut envoyer = false;
    egui::Frame::NONE
        .fill(theme::BG_RAISED())
        .stroke(egui::Stroke::new(1.0_f32, theme::BORDER()))
        .corner_radius(egui::CornerRadius::same(rayon::XL))
        .inner_margin(marge::symetrique(espace::S, espace::S))
        .show(ui, |ui| {
            let ecart = ui.spacing().item_spacing.x;
            Flex::ligne().ecart(ecart).show(ui, "prive-saisie", |f| {
                f.grandit(|ui| {
                    let lignes = saisie.lines().count().clamp(1, 6);
                    let taille = Vec2::new(ui.available_width(), 18.0 * lignes as f32 + 8.0);
                    let disposition = egui::Layout::centered_and_justified(ui.layout().main_dir());
                    let reponse = ui
                        .allocate_ui_with_layout(taille, disposition, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(saisie)
                                    .id(egui::Id::unique(("prive-saisie-champ", avec)))
                                    .char_limit(ki_protocol::MAX_CHAT_TEXT)
                                    .desired_rows(lignes)
                                    .frame(egui::Frame::new().inner_margin(marge::symetrique(espace::XS, espace::XS)))
                                    .hint_text(format!("Message privé à {pseudo}")),
                            )
                        })
                        .inner;
                    menu_edition(&reponse, saisie, false);
                    // Entrée envoie, Maj+Entrée va à la ligne — comme dans
                    // un salon : le saut qu'egui vient d'écrire s'enlève.
                    let entree = reponse.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                    if entree {
                        if saisie.ends_with('\n') {
                            saisie.pop();
                        }
                        envoyer = true;
                    }
                    if focus || entree {
                        reponse.request_focus();
                    }
                });
                f.ui(|ui| {
                    let pret = !saisie.trim().is_empty();
                    if ui::Bouton::icone_seule(Icon::Send)
                        .couleur_si(pret.then_some(ACCENT()))
                        .bulle("Envoyer (Entrée) — Maj+Entrée pour aller à la ligne")
                        .show(ui)
                        .clicked()
                    {
                        envoyer = true;
                    }
                });
            });
        });
    let texte = saisie.trim().to_string();
    if !envoyer || texte.is_empty() {
        return None;
    }
    saisie.clear();
    Some(texte)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(de: UserId, ts: u64) -> MessagePrive {
        MessagePrive { de, texte: "x".into(), ts }
    }

    /// Un message de l'autre compte comme non lu, sauf dans la conversation
    /// qu'on a sous les yeux ; le sien ne compte jamais, et un doublon non
    /// plus.
    #[test]
    fn les_non_lus_ne_comptent_que_ce_qu_on_n_a_pas_vu() {
        let maintenant = maintenant_ms();
        let mut p = Prives { servi: true, ..Prives::default() };
        assert!(p.sur_message(Some(1), 2, message(2, maintenant), true));
        assert!(!p.sur_message(Some(1), 2, message(2, maintenant), true), "le même message deux fois");
        assert!(!p.sur_message(Some(1), 2, message(1, maintenant + 1), true), "le sien");
        assert_eq!((p.non_lus(2), p.a_lire()), (1, 1));
        p.ouvert = Some(2);
        assert!(!p.sur_message(Some(1), 2, message(2, maintenant + 2), true), "sous les yeux");
        assert!(p.sur_message(Some(1), 2, message(2, maintenant + 3), false), "fenêtre en arrière-plan");
        assert_eq!((p.non_lus(2), p.non_lus(3)), (2, 0));
    }

    /// Un message qui a fait son temps ne se montre plus, et sa conversation
    /// quitte la colonne.
    #[test]
    fn un_message_expire_quitte_l_ecran() {
        let maintenant = maintenant_ms();
        let mut p = Prives { servi: true, ..Prives::default() };
        p.sur_conversation(7, vec![message(7, maintenant - PRIVE_DUREE_MS - 1000), message(7, maintenant - 1000)]);
        p.sur_apercus(vec![ApercuPrive { avec: 7, dernier_ts: maintenant - 1000, non_lus: 1 }]);
        p.purger(maintenant);
        assert_eq!(p.non_lus(7), 1);
        assert_eq!(p.conversations[&7].messages.len(), 1);
        p.sur_conversation(8, vec![message(8, maintenant - PRIVE_DUREE_MS - 1)]);
        p.sur_apercus(vec![
            ApercuPrive { avec: 7, dernier_ts: maintenant - 1000, non_lus: 1 },
            ApercuPrive { avec: 8, dernier_ts: maintenant - PRIVE_DUREE_MS - 1, non_lus: 4 },
        ]);
        assert_eq!((p.non_lus(8), p.a_lire()), (0, 1), "une conversation expirée ne réclame rien");
    }

    #[test]
    fn le_reste_a_vivre_se_lit() {
        assert_eq!(reste(0, 0), "48 h");
        assert_eq!(reste(0, PRIVE_DUREE_MS - 30 * 60_000), "30 min");
        assert_eq!(reste(0, PRIVE_DUREE_MS - 10_000), "moins d'une minute");
        assert_eq!(reste(0, PRIVE_DUREE_MS + 5), "moins d'une minute");
    }
}
