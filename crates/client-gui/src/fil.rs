//! Le fil d'un salon : ses messages, leurs images et vidéos, les séparateurs de
//! jour et de nouveaux messages, le menu d'un message.
//!
//! Les fonctions de dessin ne tiennent aucun état : elles reçoivent une ligne à
//! peindre et rendent ce qu'on y a fait ([`MessageAction`]).

use ki_ui::typo::Texte;
use eframe::egui::{self, Color32, RichText, Sense, Vec2};
use ki_core::markup;
use ki_protocol::{CartePartie, ChannelId, ChatRecord, ClientMsg, MsgRef, Reaction, ReplyRef, UserId};
use ki_ui::jetons::{espace, marge, rayon, texte};
use ki_ui::liste::Liste;

use crate::{
    icons, images, jeux_fiche, jeux_ui, medias, porte_ui, prendre_echap, safe_name, soiree_carte, soiree_ui, theme, ui, visionneuse, voeux_carte, KiApp,
    COMPTES_TUS_MAX, PIED_MARGE,
};
use crate::formats::{date_complete, day_key, day_label, format_time, shorten};
use crate::icons::Icon;
use crate::jeux_page::{self, Action};
use crate::membres::{empreinte_compte, est_bot, pastille_bot};
use crate::mise_en_page::Colonne;
use crate::theme::{color_for, ACCENT, TEXT, TEXT_DIM, TEXT_FAINT};
use crate::ui::Ton;

/// Deux messages du même auteur espacés de moins de ça sont regroupés.
pub(crate) const GROUP_WINDOW_MS: u64 = 5 * 60 * 1000;

/// Assainit un message reçu avant affichage : pseudo et texte viennent
/// d'autrui et passent par les mêmes règles que partout ailleurs.
pub(crate) fn clean_record(mut record: ChatRecord) -> ChatRecord {
    record.username = safe_name(&record.username);
    record.text = ki_protocol::safe_display(&record.text, ki_protocol::MAX_CHAT_TEXT);
    record.reply_to = record.reply_to.map(clean_reply);
    record.reactions.retain(|r| ki_protocol::clean_emoji(&r.emoji).is_some());
    record.partie = record.partie.and_then(clean_partie);
    record.soiree = record.soiree.and_then(|s| soiree_ui::nettoyer(*s)).map(Box::new);
    record
}

/// Une fiche d'invitation : un identifiant qui n'en est pas un ne mène à aucun
/// jeu, et le message redevient son texte.
fn clean_partie(mut carte: CartePartie) -> Option<CartePartie> {
    if !ki_protocol::id_de_jeu_valide(&carte.jeu) {
        return None;
    }
    carte.nom = ki_protocol::safe_display(&carte.nom, ki_protocol::MAX_NOM_JEU);
    if carte.nom.trim().is_empty() {
        carte.nom = "Un jeu".into();
    }
    Some(carte)
}

/// Le rappel d'une réponse vient du serveur, qui l'a composé d'après
/// autrui : mêmes règles d'affichage que le reste.
pub(crate) fn clean_reply(mut r: ReplyRef) -> ReplyRef {
    r.username = safe_name(&r.username);
    r.excerpt = ki_protocol::safe_display(&r.excerpt, ki_protocol::MAX_EXCERPT + 1);
    r
}

/// Applique chez nous ce que le serveur annonce : une réaction posée ou
/// retirée par quelqu'un. Même règle que le serveur, pour afficher la même
/// chose que lui.
pub(crate) fn reaction_locale(reactions: &mut Vec<Reaction>, emoji: &str, by: UserId, on: bool) {
    match reactions.iter_mut().position(|r| r.emoji == emoji) {
        Some(i) => {
            let r = &mut reactions[i];
            if on {
                if !r.users.contains(&by) {
                    r.users.push(by);
                }
            } else {
                r.users.retain(|u| *u != by);
                if r.users.is_empty() {
                    reactions.remove(i);
                }
            }
        }
        None if on => reactions.push(Reaction { emoji: emoji.to_string(), users: vec![by] }),
        None => {}
    }
}

/// Le menu d'un message, ouvert d'un clic droit ou depuis la barre qui
/// apparaît sous la souris.
#[derive(Clone)]
pub(crate) struct MenuMessage {
    pub(crate) message: MsgRef,
    pub(crate) pos: egui::Pos2,
    /// « Supprimer » demande un second clic : le premier arme, le second fait.
    pub(crate) confirmer: bool,
    /// Pareil pour « Fermer la partie », sur une fiche d'invitation.
    pub(crate) confirmer_la_fin: bool,
    /// Ouvert par « Réagir » : les emojis, et rien d'autre.
    pub(crate) reactions_seules: bool,
    /// Ouvert d'un clic gauche, à l'image même : ce clic-là n'est pas un
    /// clic ailleurs, il ne le referme pas.
    pub(crate) neuf: bool,
    /// « Un autre emoji » : le sélecteur complet, déplié sous les dix
    /// réactions d'un clic.
    pub(crate) tous_les_emojis: bool,
}

pub(crate) enum MessageAction {
    Rien,
    /// Clic droit, ou « le reste » de la barre : ouvrir le menu à cette
    /// position.
    Menu(egui::Pos2),
    /// « Réagir » de la barre : les emojis seuls, à cette position.
    Reactions(egui::Pos2),
    /// « Répondre » de la barre.
    Repondre,
    /// « Modifier » de la barre, sur un message à soi.
    Modifier,
    /// « Enregistrer » sur la carte d'un fichier partagé : son adresse.
    Enregistrer(String),
    /// « Ouvrir » sur la carte : le lire sans quitter ki-chat.
    Lire(String),
    /// Clic sur une pastille : poser (`true`) ou retirer sa réaction.
    Reagir(String, bool),
    /// Clic sur le rappel d'une réponse : aller au message d'origine.
    Aller(u64),
    /// Clic sur une image ou une vidéo : l'ouvrir dans la visionneuse.
    Ouvrir(visionneuse::Cible),
    /// « Rejoindre » sur une fiche d'invitation : la partie, et son salon vocal
    /// si on le veut.
    RejoindreUnJeu { partie: u64, vocal: bool },
    /// Un clic sur la carte d'une soirée.
    Soiree(soiree_carte::Geste),
}

/// Séparateur de journée dans la conversation.
pub(crate) fn day_separator(ui: &mut egui::Ui, label: &str) {
    ui.add_space(espace::XL);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.0), Sense::hover());
    // Avant de sortir : hors de vue, la hauteur doit rester la même.
    ui.add_space(espace::S);
    if !ui.is_rect_visible(rect) {
        return;
    }
    let galley = ui.fonts_mut(|f| {
        f.layout_no_wrap(
            label.to_owned(),
            egui::FontId::proportional(texte::PETIT),
            TEXT_FAINT(),
        )
    });
    let painter = ui.painter();
    let half = galley.size().x / 2.0;
    let y = rect.center().y;
    let stroke = egui::Stroke::new(1.0_f32, theme::BORDER_SOFT());
    painter.line_segment(
        [
            egui::pos2(rect.left() + 16.0, y),
            egui::pos2(rect.center().x - half - 10.0, y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(rect.center().x + half + 10.0, y),
            egui::pos2(rect.right() - 16.0, y),
        ],
        stroke,
    );
    painter.galley(
        egui::pos2(rect.center().x - half, y - galley.size().y / 2.0),
        galley,
        TEXT_FAINT(),
    );
}

/// « — nouveaux messages — » : le même dessin qu'un changement de jour, à
/// l'accent — c'est le seul filet du fil qu'on cherche des yeux.
/// Regarde-t-on vraiment `channel` ? C'est ce qui tient un salon pour lu :
/// le salon ouvert, fenêtre au premier plan, fil collé en bas — la règle
/// même qui décide qu'un message reçu est « vu ». Fenêtre à l'arrière-plan
/// ou fil remonté dans le passé, rien n'est lu, quoi qu'on ait programmé.
pub(crate) fn lecture_effective(
    window_focused: bool,
    fil_en_bas: bool,
    current: Option<ChannelId>,
    channel: ChannelId,
) -> bool {
    window_focused && fil_en_bas && current == Some(channel)
}

/// Ce qui identifie une ligne du fil d'une image à l'autre — même quand une
/// page plus ancienne s'ajoute au-dessus.
#[derive(Hash, Debug)]
pub(crate) enum CleFil {
    EnTete,
    Message(UserId, u64),
    Pied,
}

pub(crate) fn separateur_nouveaux(ui: &mut egui::Ui) {
    ui.add_space(espace::L);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.0), Sense::hover());
    // Avant de sortir : hors de vue, la hauteur doit rester la même.
    ui.add_space(espace::XS);
    if !ui.is_rect_visible(rect) {
        return;
    }
    let galley = ui.fonts_mut(|f| {
        f.layout_no_wrap("nouveaux messages".to_owned(), egui::FontId::proportional(texte::PETIT), ACCENT())
    });
    let painter = ui.painter();
    let half = galley.size().x / 2.0;
    let y = rect.center().y;
    let stroke = egui::Stroke::new(1.0_f32, theme::alpha(ACCENT(), 140));
    painter.line_segment(
        [egui::pos2(rect.left() + 16.0, y), egui::pos2(rect.center().x - half - 10.0, y)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(rect.center().x + half + 10.0, y), egui::pos2(rect.right() - 16.0, y)],
        stroke,
    );
    painter.galley(egui::pos2(rect.center().x - half, y - galley.size().y / 2.0), galley, ACCENT());
}

/// Un message : en-tête (avatar + pseudo + heure) si c'est le premier du
/// groupe, puis le corps. Les messages consécutifs du même auteur se
/// collent, comme sur Discord.
/// Ce qu'il faut pour peindre un message, en plus du message lui-même.
///
/// Groupé plutôt qu'énuméré : à sept paramètres positionnels, on ne sait plus
/// lequel est lequel — et il en faut deux de plus depuis les mentions.
pub(crate) struct MessageRow<'a> {
    pub(crate) msg: &'a ChatRecord,
    pub(crate) with_header: bool,
    pub(crate) photo: Option<&'a egui::TextureHandle>,
    /// Couleur de l'auteur, résolue depuis son rôle par l'appelant. Elle
    /// n'est pas figée dans l'historique : changer un rôle doit recolorer les
    /// anciens messages, pas seulement les nouveaux.
    pub(crate) color: egui::Color32,
    /// Pseudos connus, pour reconnaître les mentions. Sans eux, `@` n'importe
    /// quoi passerait pour une mention.
    pub(crate) membres: &'a [&'a str],
    /// Le pseudo de celui qui lit, pour distinguer sa propre mention.
    pub(crate) moi: Option<&'a str>,
    /// Son identifiant, pour reconnaître ses propres réactions.
    pub(crate) moi_id: Option<UserId>,
    /// La fiche d'une invitation à jouer : elle remplace le texte, qui dit la
    /// même chose à ceux qui ne la voient pas.
    pub(crate) fiche: Option<jeux_fiche::Fiche>,
    /// La carte d'une soirée prévue, à la place du texte elle aussi.
    pub(crate) soiree: Option<soiree_carte::Carte>,
    /// « Modifier » a un sens ici, pour moi.
    pub(crate) modifiable: bool,
}

pub(crate) fn message_block(
    ui: &mut egui::Ui,
    row: MessageRow<'_>,
    previews: &mut images::Previews,
) -> MessageAction {
    let MessageRow { msg, with_header, photo, color, membres, moi, moi_id, fiche, soiree, modifiable } = row;
    const GUTTER: f32 = 36.0;
    let bg_slot = ui.painter().add(egui::Shape::Noop);
    let mut action = MessageAction::Rien;
    // La marge d'un message groupé : son heure s'y écrit sous la souris.
    let mut marge_vide = None;

    let inner = ui.vertical(|ui| {
        ui.add_space(if with_header { 7.0 } else { 1.0 });
        ui.horizontal_top(|ui| {
            ui.add_space(espace::XL);
            if with_header {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(GUTTER), Sense::hover());
                ui::paint_avatar(ui.painter(), rect, &msg.username, false, photo, theme::BG_BASE());
            } else {
                marge_vide = Some(ui.allocate_exact_size(Vec2::new(GUTTER, 1.0), Sense::hover()).0);
            }
            ui.add_space(espace::L);
            ui.vertical(|ui| {
                if with_header {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = espace::M;
                        ui.label(
                            Texte::Corps.gras(ui, &msg.username).color(color),
                        );
                        if est_bot(msg.user_id) {
                            pastille_bot(ui).on_hover_text(
                                "le serveur lui-même : il poste le fil de jeu, il n'a pas de compte",
                            );
                        } else if ki_protocol::est_invite(msg.user_id) {
                            porte_ui::pastille_invite(ui);
                        }
                        ui.label(Texte::Aide.riche(ui, format_time(msg.ts))).on_hover_text(date_complete(msg.ts));
                    });
                    ui.add_space(1.0);
                }
                // En réponse à… : le rappel de l'original, cliquable pour y
                // aller.
                if let Some(r) = &msg.reply_to {
                    let rappel = ki_ui::emoji::label_avec(
                        ui,
                        Texte::Aide.riche_ton(ui, Ton::Discret, format!("↩ {} — {}", r.username, r.excerpt)),
                        |l| l.sense(Sense::click()).truncate(),
                    );
                    if rappel
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text("aller au message d'origine")
                        .clicked()
                    {
                        action = MessageAction::Aller(r.ts);
                    }
                }
                match (&msg.partie, &fiche) {
                    _ if soiree.is_some() => {
                        let geste = ui.push_id(("soiree", msg.ts), |ui| {
                            soiree.as_ref().and_then(|s| soiree_carte::dessiner(ui, s, chrono::Local::now()))
                        });
                        if let Some(geste) = geste.inner {
                            action = MessageAction::Soiree(geste);
                        }
                    }
                    (Some(carte), Some(fiche)) => {
                        let choix = ui.push_id(("fiche", msg.ts), |ui| jeux_fiche::dessiner(ui, fiche)).inner;
                        if let Some(vocal) = choix {
                            action = MessageAction::RejoindreUnJeu { partie: carte.id, vocal };
                        }
                    }
                    _ => match ki_protocol::voeux::annee(msg.user_id, &msg.username, &msg.text) {
                        Some(annee) => voeux_carte::dessiner(ui, annee, crate::valo::maintenant_ms().saturating_sub(msg.ts), ki_ui::mouvement::reduit()),
                        None => message_body(ui, &msg.text, membres, moi, (msg.user_id, msg.ts)),
                    },
                }
                if msg.edited && soiree.is_none() {
                    ui.label(Texte::Minuscule.riche(ui, "(modifié)"));
                }
                // Les images partagées s'affichent sous le message. Sans
                // « http », pas de lien : inutile de redécouper le message.
                let liens = if msg.text.contains("http") { markup::liens(&msg.text) } else { Vec::new() };
                for chunk in liens {
                    if images::looks_like_image(chunk) {
                        if image_preview(ui, chunk, previews) {
                            action =
                                MessageAction::Ouvrir(visionneuse::Cible::Image(chunk.to_string()));
                        }
                    } else if medias::looks_like_video(chunk) {
                        if video_card(ui, chunk, previews) {
                            action = MessageAction::Ouvrir(visionneuse::Cible::Video(chunk.to_string()));
                        }
                    } else if let Some(nom) = medias::fichier_partage(chunk).filter(|_| previews.is_ours(chunk)) {
                        // Ni image ni vidéo : une carte, pour ne pas laisser
                        // une archive ou un document à l'état d'adresse.
                        match carte_de_fichier(ui, &nom) {
                            Some(GesteFichier::Enregistrer) => action = MessageAction::Enregistrer(chunk.to_string()),
                            Some(GesteFichier::Ouvrir) => action = MessageAction::Lire(chunk.to_string()),
                            None => {}
                        }
                    }
                }
                // Les réactions, en pastilles : la sienne se distingue, et
                // un clic la pose ou la retire.
                if !msg.reactions.is_empty() {
                    ui.add_space(espace::XS);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = espace::XS;
                        for r in &msg.reactions {
                            let mienne = moi_id.is_some_and(|me| r.users.contains(&me));
                            let encre = if mienne { ACCENT() } else { TEXT_DIM() };
                            let pastille = match ki_ui::emoji::image(ui.ctx(), &r.emoji) {
                                Some(image) => egui::Button::image_and_text(
                                    image.fit_to_exact_size(Vec2::splat(16.0)),
                                    RichText::new(r.users.len().to_string()).size(texte::COURANT).color(encre),
                                ),
                                None => egui::Button::new(
                                    RichText::new(format!("{} {}", r.emoji, r.users.len()))
                                        .size(texte::COURANT)
                                        .color(encre),
                                ),
                            };
                            let pastille = pastille
                                .corner_radius(egui::CornerRadius::same(rayon::XL))
                                .fill(if mienne { theme::alpha(ACCENT(), 40) } else { theme::BG_RAISED() })
                                .stroke(egui::Stroke::new(
                                    1.0_f32,
                                    if mienne { theme::alpha(ACCENT(), 160) } else { theme::BORDER() },
                                ));
                            if ui.add(pastille).clicked() {
                                action = MessageAction::Reagir(r.emoji.clone(), !mienne);
                            }
                        }
                    });
                }
            });
        });
        ui.add_space(espace::XXS);
    });

    let row = egui::Rect::from_min_max(
        egui::pos2(ui.max_rect().left() + 6.0, inner.response.rect.top()),
        egui::pos2(ui.max_rect().right() - 6.0, inner.response.rect.bottom()),
    );
    if ui.rect_contains_pointer(row) {
        ui.painter().set(
            bg_slot,
            egui::epaint::RectShape::filled(row, egui::CornerRadius::same(rayon::L), theme::BG_GHOST()),
        );
        // Un message groupé n'affiche pas son heure : sous la souris, elle
        // s'écrit dans sa marge, à la hauteur de sa première ligne.
        if let Some(marge) = marge_vide {
            ui.painter().text(
                egui::pos2(marge.center().x, row.top() + HAUTEUR_DE_LIGNE / 2.0),
                egui::Align2::CENTER_CENTER,
                format_time(msg.ts),
                egui::FontId::proportional(texte::MINUSCULE),
                TEXT_FAINT(),
            );
        }
        if let Some(geste) = barre_d_actions(ui, row, modifiable) {
            action = geste;
        }
        // Clic droit n'importe où sur le message : son menu. Détecté à la
        // main plutôt que par un widget englobant, qui volerait les clics
        // des liens et des pastilles qu'il recouvre.
        if ui.input(|i| i.pointer.secondary_clicked()) {
            if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                action = MessageAction::Menu(pos);
            }
        }
    }
    action
}

/// Ce que dit le bouton qui redescend : combien de messages sont arrivés.
fn libelle_redescendre(arrives: u32) -> String {
    match arrives {
        0 => "Revenir en bas".to_string(),
        1 => "1 nouveau message".to_string(),
        n => format!("{n} nouveaux messages"),
    }
}

/// Au bas du fil, par-dessus lui : redescendre d'un clic. Dit combien de
/// messages sont arrivés pendant qu'on relisait le passé. Rend vrai au clic.
fn bouton_redescendre(ui: &mut egui::Ui, fil: egui::Rect, arrives: u32) -> bool {
    const HAUTEUR: f32 = 34.0;
    let libelle = libelle_redescendre(arrives);
    let place = egui::Rect::from_center_size(
        egui::pos2(fil.center().x, fil.bottom() - espace::L - HAUTEUR / 2.0),
        Vec2::new(fil.width().min(320.0), HAUTEUR),
    );
    let mut ui = ui.new_child(
        egui::UiBuilder::new().max_rect(place).layout(egui::Layout::top_down(egui::Align::Center)),
    );
    let bouton = ui::Bouton::new(&libelle).icone(Icon::ArrowDown);
    let bouton = if arrives > 0 { bouton.principal() } else { bouton };
    bouton.show(&mut ui).on_hover_text("Échap fait la même chose").clicked()
}

/// La hauteur de la première ligne d'un message groupé, marge du haut
/// comprise : là où s'alignent son heure et sa barre d'actions.
const HAUTEUR_DE_LIGNE: f32 = 26.0;

/// Les gestes d'un message, sous la souris : réagir, répondre, modifier le
/// sien, et le reste — le menu du clic droit. Posée dans le coin du message,
/// par-dessus : elle ne déplace rien.
fn barre_d_actions(ui: &mut egui::Ui, row: egui::Rect, le_mien: bool) -> Option<MessageAction> {
    const COTE: f32 = 24.0;
    let boutons = if le_mien { 4.0 } else { 3.0 };
    let taille = Vec2::new(boutons * COTE + 2.0 * espace::XXS, COTE + 2.0 * espace::XXS);
    let cadre = egui::Rect::from_min_size(egui::pos2(row.right() - espace::M - taille.x, row.top() + 1.0), taille);
    ui.painter().rect(
        cadre,
        egui::CornerRadius::same(rayon::M),
        theme::BG_RAISED(),
        egui::Stroke::new(1.0_f32, theme::BORDER()),
        egui::StrokeKind::Inside,
    );
    let mut barre = ui.new_child(
        egui::UiBuilder::new().max_rect(cadre.shrink(espace::XXS)).layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    barre.spacing_mut().item_spacing.x = 0.0;
    let mut bouton =
        |icone: Icon, bulle: &str| ui::Bouton::icone_seule(icone).cote(COTE).bulle(bulle).show(&mut barre).clicked();
    // Ce qui s'ouvre s'ouvre sous la barre.
    let dessous = cadre.left_bottom() + egui::vec2(0.0, espace::XXS);
    if bouton(Icon::Sourire, "Réagir") {
        return Some(MessageAction::Reactions(dessous));
    }
    if bouton(Icon::Repondre, "Répondre") {
        return Some(MessageAction::Repondre);
    }
    if le_mien && bouton(Icon::Pencil, "Modifier") {
        return Some(MessageAction::Modifier);
    }
    if bouton(Icon::Points, "Copier, supprimer…") {
        return Some(MessageAction::Menu(dessous));
    }
    None
}

/// Ce qu'on demande depuis la carte d'un fichier.
enum GesteFichier {
    Ouvrir,
    Enregistrer,
}

/// Un fichier partagé qui n'est ni une image ni une vidéo : son nom, son
/// genre, de quoi l'ouvrir ici s'il se lit (texte, archive, PDF), et de quoi
/// l'enregistrer.
fn carte_de_fichier(ui: &mut egui::Ui, nom: &str) -> Option<GesteFichier> {
    ui.add_space(espace::S);
    egui::Frame::NONE
        .fill(theme::BG_RAISED())
        .stroke(egui::Stroke::new(1.0_f32, theme::BORDER()))
        .corner_radius(egui::CornerRadius::same(rayon::M))
        .inner_margin(marge::symetrique(espace::M, espace::S))
        .show(ui, |ui| {
            // Le nom laisse la place des deux boutons : tronqué, il se lit
            // en entier au survol.
            let place = (ui.available_width() - 300.0).clamp(140.0, 360.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = espace::M;
                ui::glyph(ui, Icon::Paperclip, 18.0, TEXT_DIM());
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.set_max_width(place);
                    ui.add(egui::Label::new(Texte::Corps.gras(ui, nom)).truncate()).on_hover_text(nom);
                    ui.label(Texte::Aide.riche(ui, medias::genre_du_fichier(nom)));
                });
                let mut geste = None;
                if crate::lecteur::genre(nom).is_some()
                    && ui::Bouton::new("Ouvrir").icone(Icon::Loupe).show(ui).on_hover_text("le lire ici, sans le télécharger dans tes fichiers").clicked()
                {
                    geste = Some(GesteFichier::Ouvrir);
                }
                if ui::Bouton::new("Enregistrer").icone(Icon::Download).show(ui).clicked() {
                    geste = Some(GesteFichier::Enregistrer);
                }
                geste
            })
            .inner
        })
        .inner
}

/// Corps d'un message : texte simple, ou texte + liens cliquables.
/// Vignette d'une image partagée, cliquable pour l'ouvrir dans la
/// visionneuse. Rend vrai au clic.
pub(crate) fn image_preview(ui: &mut egui::Ui, url: &str, previews: &mut images::Previews) -> bool {
    const MAX_W: f32 = 420.0;
    const MAX_H: f32 = 320.0;

    let Some(state) = previews.get(ui.ctx(), url) else { return false };
    ui.add_space(espace::S);
    match state {
        images::Preview::Loading => {
            // Un aperçu déjà vu, oublié depuis, garde sa place : le fil ne
            // saute pas quand il revient.
            let place = previews.taille_connue(url).map_or(Vec2::new(180.0, 24.0), |[l, h]| {
                let source = Vec2::new(l as f32, h as f32);
                let scale = (MAX_W / source.x).min(MAX_H / source.y).min(1.0);
                (source * scale).max(Vec2::new(180.0, 24.0))
            });
            let (rect, _) = ui.allocate_exact_size(place, Sense::hover());
            let rect = egui::Rect::from_min_size(rect.min, Vec2::new(180.0, 24.0));
            let center = egui::pos2(rect.left() + 9.0, rect.center().y);
            ui::spinner(ui.painter(), center, 6.0, ui.input(|i| i.time), TEXT_FAINT());
            ui.painter().text(
                egui::pos2(rect.left() + 24.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                "chargement de l'image…",
                egui::FontId::proportional(texte::COURANT),
                TEXT_FAINT(),
            );
            false
        }
        images::Preview::Failed => {
            ui::hint(ui, "image illisible");
            false
        }
        images::Preview::Ready(texture) => vignette(ui, &texture, MAX_W, MAX_H, "Ouvrir l'image"),
        images::Preview::Anime(animation) => {
            // Une image animée : on repeint au rythme de ses images, fenêtre
            // au premier plan seulement. Sans le focus (derrière un jeu, sur
            // l'autre écran), elle n'avance qu'aux images qui se font de
            // toute façon : sinon toute l'interface se redessinait 25 fois
            // par seconde pour un GIF que personne ne regardait.
            let texture = animation.image_a(ui.input(|i| i.time)).clone();
            if ui.input(|i| i.focused) {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
            }
            vignette(ui, &texture, MAX_W, MAX_H, "Ouvrir l'image")
        }
    }
}

/// Une texture dans un cadre borné, aux bonnes proportions, cliquable.
pub(crate) fn vignette(ui: &mut egui::Ui, texture: &egui::TextureHandle, max_w: f32, max_h: f32, bulle: &str) -> bool {
    // On respecte les proportions, sans jamais dépasser le cadre.
    let source = texture.size_vec2();
    let scale = (max_w / source.x).min(max_h / source.y).min(1.0);
    let size = source * scale;
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter().image(texture.id(), rect, uv, Color32::WHITE);
        if response.hovered() {
            ui.painter().rect_stroke(
                rect,
                egui::CornerRadius::same(rayon::M),
                egui::Stroke::new(1.0_f32, theme::alpha(ACCENT(), 160)),
                egui::StrokeKind::Inside,
            );
        }
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(bulle).clicked()
}

/// La carte d'une vidéo partagée : son poster, sa durée, un bouton de
/// lecture — et « en préparation » tant que le serveur y travaille. Rend
/// vrai au clic.
pub(crate) fn video_card(ui: &mut egui::Ui, url: &str, previews: &mut images::Previews) -> bool {
    const MAX_W: f32 = 420.0;
    const MAX_H: f32 = 240.0;

    let Some(etat) = previews.meta(ui.ctx(), url) else { return false };
    ui.add_space(espace::S);
    let (poster, duree_s, dims): (Option<String>, f32, (u32, u32)) = match etat {
        images::EtatMeta::Chargement | images::EtatMeta::EnPreparation => {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(220.0, 24.0), Sense::hover());
            let center = egui::pos2(rect.left() + 9.0, rect.center().y);
            ui::spinner(ui.painter(), center, 6.0, ui.input(|i| i.time), TEXT_FAINT());
            let texte = if matches!(etat, images::EtatMeta::Chargement) {
                "vidéo…"
            } else {
                "vidéo en préparation sur le serveur…"
            };
            ui.painter().text(
                egui::pos2(rect.left() + 24.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                texte,
                egui::FontId::proportional(texte::COURANT),
                TEXT_FAINT(),
            );
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            return false;
        }
        images::EtatMeta::Erreur(message) => {
            ui::hint(ui, &message);
            return false;
        }
        // Pas de fiche : un partage d'avant la visionneuse. Le fichier se
        // lit quand même, s'il est dans un format que le décodeur connaît.
        images::EtatMeta::Absente => (None, 0.0, (16, 9)),
        images::EtatMeta::Prete(meta) => {
            let dims = if meta.largeur > 0 && meta.hauteur > 0 { (meta.largeur, meta.hauteur) } else { (16, 9) };
            (meta.poster, meta.duree_s, dims)
        }
    };
    let source = Vec2::new(dims.0 as f32, dims.1 as f32);
    let scale = (MAX_W / source.x).min(MAX_H / source.y);
    let size = source * scale;
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, egui::CornerRadius::same(rayon::M), theme::BG_DEEP());
        let texture = poster.and_then(|p| match previews.chez_nous(ui.ctx(), &p) {
            Some(images::Preview::Ready(t)) => Some(t),
            _ => None,
        });
        if let Some(t) = texture {
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            painter.image(t.id(), rect, uv, Color32::WHITE);
        } else {
            let c = rect.center() - Vec2::new(0.0, 18.0);
            icons::draw(painter, egui::Rect::from_center_size(c, Vec2::splat(28.0)), Icon::Film, TEXT_FAINT());
        }
        // Le bouton de lecture, au centre.
        let c = rect.center();
        let r = 22.0;
        // Posé sur une image : de l'encre claire, quel que soit le thème.
        let encre = ki_ui::theme::toujours_sombre(TEXT);
        let fond = if response.hovered() { theme::alpha(ACCENT(), 230) } else { Color32::from_black_alpha(150) };
        painter.circle_filled(c, r, fond);
        painter.circle_stroke(c, r, egui::Stroke::new(1.0_f32, theme::alpha(encre, 120)));
        icons::draw(painter, egui::Rect::from_center_size(c + Vec2::new(2.0, 0.0), Vec2::splat(22.0)), Icon::Play, encre);
        if duree_s > 0.0 {
            let texte = visionneuse::mmss((duree_s * 1000.0) as u64);
            let galley = painter.layout_no_wrap(texte, egui::FontId::proportional(texte::PETIT), encre);
            let pos = egui::pos2(rect.right() - 8.0 - galley.size().x, rect.bottom() - 8.0 - galley.size().y);
            let fond = egui::Rect::from_min_size(pos, galley.size()).expand2(Vec2::new(5.0, 2.0));
            painter.rect_filled(fond, egui::CornerRadius::same(rayon::S), Color32::from_black_alpha(170));
            painter.galley(pos, galley, encre);
        }
        if response.hovered() {
            painter.rect_stroke(
                rect,
                egui::CornerRadius::same(rayon::M),
                egui::Stroke::new(1.0_f32, theme::alpha(ACCENT(), 160)),
                egui::StrokeKind::Inside,
            );
        }
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Lire la vidéo").clicked()
}

/// Peint le corps d'un message : liens, mentions, gras, italique, barré,
/// souligné, spoilers, code, citations, listes et titres.
///
/// Le découpage vit dans `markup`, qui se teste sans ouvrir de fenêtre ; ici,
/// on ne fait que peindre ce qu'il rend.
///
/// `membres` sert à reconnaître les mentions — `@` suivi d'un pseudo **connu**
/// — et `moi` à distinguer la sienne. Sans la liste, une adresse électronique
/// écrite dans un message deviendrait un surlignage.
pub(crate) fn message_body(
    ui: &mut egui::Ui,
    text: &str,
    membres: &[&str],
    moi: Option<&str>,
    // De quoi identifier le message d'une image a l'autre. Un bloc de code
    // defile horizontalement, et egui range ce defilement sous une cle : si
    // elle change a chaque image, le bloc revient au debut des qu'on scrute
    // autre chose. L'auteur et l'horodatage, eux, ne bougent pas.
    cle: (UserId, u64),
) {
    let blocs = markup::decouper(text, membres, moi);

    // Le cas de loin le plus fréquent : une ligne, aucun balisage. On évite
    // alors toute la machinerie de mise en page horizontale, qui coûte un
    // widget par fragment.
    if let [markup::Bloc::Ligne(frags)] = blocs.as_slice() {
        if let [markup::Fragment::Texte(t)] = frags.as_slice() {
            ki_ui::emoji::label(ui, Texte::Corps.riche(ui, *t));
            return;
        }
    }

    ui.scope(|ui| {
        // Espacement nul : les espaces font partie des fragments de texte,
        // le retour à la ligne tombe donc au bon endroit.
        ui.spacing_mut().item_spacing.x = 0.0;
        // De quoi retrouver un fragment d'une image à l'autre : un spoiler
        // dévoilé le reste.
        let ou = |i: usize| egui::Id::unique(("corps-de-message", cle, i));
        let mut i = 0;
        while i < blocs.len() {
            match &blocs[i] {
                markup::Bloc::Code { langue: Some(langue), code } if langue.eq_ignore_ascii_case("graphique") => {
                    // Un graphique mal formé reste un bloc de code : rien ne
                    // se perd, et son auteur voit ce qui cloche.
                    match graphique_lu(ui, code, (cle, i)) {
                        Some(g) => crate::graphique::dessiner(ui, &g, (cle, i)),
                        None => bloc_de_code(ui, Some(langue), code, (cle, i)),
                    }
                }
                markup::Bloc::Code { langue, code } => bloc_de_code(ui, *langue, code, (cle, i)),
                markup::Bloc::Ligne(frags) => ligne(ui, frags, Habit::ORDINAIRE, ou(i)),
                markup::Bloc::Citation(_) => {
                    // Les lignes citées qui se suivent, sous un seul filet.
                    let n = blocs[i..].iter().take_while(|b| matches!(b, markup::Bloc::Citation(_))).count();
                    citation(ui, &blocs[i..i + n], |k| ou(i + k));
                    i += n;
                    continue;
                }
                markup::Bloc::Puce(frags) => en_liste(ui, "•", frags, ou(i)),
                markup::Bloc::Numero { numero, ligne } => en_liste(ui, &format!("{numero}."), ligne, ou(i)),
                markup::Bloc::Titre { niveau, ligne: frags } => ligne(ui, frags, Habit::titre(*niveau), ou(i)),
                markup::Bloc::Tableau(tableau) => tableau_de_message(ui, tableau, (cle, i), ou(i)),
            }
            i += 1;
        }
    });
}

/// Le graphique décrit par `code`, lu une fois et gardé d'une image à
/// l'autre : le JSON ne se relit que si le message change.
fn graphique_lu(ui: &egui::Ui, code: &str, cle: ((UserId, u64), usize)) -> Option<std::sync::Arc<markup::Graphique>> {
    let id = egui::Id::unique(("graphique-lu", cle, empreinte(code)));
    if let Some(g) = ui.data(|d| d.get_temp::<Option<std::sync::Arc<markup::Graphique>>>(id)) {
        return g;
    }
    let g = markup::graphique(code).map(std::sync::Arc::new);
    ui.data_mut(|d| d.insert_temp(id, g.clone()));
    g
}

/// Une empreinte du texte, pour qu'un message modifié ne reprenne pas ce
/// qu'on avait calculé pour l'ancien.
fn empreinte(texte: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    texte.hash(&mut h);
    h.finish()
}

/// Ce qu'un bloc impose à tous ses fragments : la taille et le gras d'un
/// titre, le ton effacé d'une citation.
#[derive(Clone, Copy)]
pub(crate) struct Habit {
    taille: f32,
    gras: bool,
    ton: Ton,
}

impl Habit {
    pub(crate) const ORDINAIRE: Self = Self { taille: texte::CORPS, gras: false, ton: Ton::Neutre };
    const CITE: Self = Self { ton: Ton::Discret, ..Self::ORDINAIRE };

    /// Trois niveaux de titre, du plus grand au texte courant en gras : un
    /// titre de message reste à l'échelle d'un message.
    fn titre(niveau: u8) -> Self {
        let taille = match niveau {
            1 => texte::GRAND,
            2 => (texte::GRAND + texte::CORPS) / 2.0,
            _ => texte::TITRE,
        };
        Self { taille, gras: true, ton: Ton::Neutre }
    }

    /// Le texte dans cet habit ; `gras` : celui d'un fragment en gras.
    fn riche(self, ui: &egui::Ui, t: &str, gras: bool) -> RichText {
        let riche = if self.gras || gras {
            Texte::Corps.gras_ton(ui, self.ton, t)
        } else {
            Texte::Corps.riche_ton(ui, self.ton, t)
        };
        riche.size(self.taille)
    }
}

/// Une ligne de fragments, qui revient à la ligne quand elle déborde.
fn ligne(ui: &mut egui::Ui, frags: &[markup::Fragment<'_>], habit: Habit, ou: egui::Id) {
    ui.horizontal_wrapped(|ui| {
        for (k, frag) in frags.iter().enumerate() {
            peindre_fragment(ui, frag, habit, ou.with(k));
        }
    });
}

/// Un élément de liste : sa marque, puis son texte en retrait — la ligne
/// qui déborde revient sous le texte, pas sous la marque.
fn en_liste(ui: &mut egui::Ui, marque: &str, frags: &[markup::Fragment<'_>], ou: egui::Id) {
    ui.horizontal_top(|ui| {
        // La marque dans sa propre rangée, haute comme la première ligne du
        // texte : les deux se centrent à la même hauteur.
        ui.horizontal(|ui| {
            ui.add_space(espace::S);
            ui.label(Texte::Corps.riche_ton(ui, Ton::Discret, marque));
            ui.add_space(espace::S);
        });
        ui.vertical(|ui| ligne(ui, frags, Habit::ORDINAIRE, ou));
    });
}

/// Des lignes citées : en retrait, d'un ton effacé, un filet à gauche sur
/// toute leur hauteur.
fn citation(ui: &mut egui::Ui, blocs: &[markup::Bloc<'_>], ou: impl Fn(usize) -> egui::Id) {
    const FILET: f32 = 3.0;
    let cadre = egui::Frame::NONE
        .inner_margin(egui::Margin { left: (FILET + espace::M) as i8, ..egui::Margin::ZERO })
        .show(ui, |ui| {
            for (k, bloc) in blocs.iter().enumerate() {
                ligne(ui, bloc.fragments(), Habit::CITE, ou(k));
            }
        })
        .response
        .rect;
    let filet = egui::Rect::from_min_size(cadre.min, egui::vec2(FILET, cadre.height()));
    ui.painter().rect_filled(filet, FILET / 2.0, ki_ui::jetons::couleur::BORDER_STRONG());
}

/// Un spoiler : un pavé opaque tant qu'on n'a pas cliqué dessus. Le clic le
/// dévoile, un autre le recouvre. Ce qu'on a dévoilé le reste le temps de la
/// session, pas d'un lancement à l'autre.
fn spoiler(ui: &mut egui::Ui, riche: RichText, ou: egui::Id) {
    let vu = ui.data(|d| d.get_temp::<bool>(ou)).unwrap_or(false);
    let reponse = if vu {
        ki_ui::emoji::label_avec(ui, riche.background_color(theme::BG_RAISED()), |l| l.sense(Sense::click()))
    } else {
        // L'encre de la couleur du pavé : rien ne se lit, et le texte ne se
        // sélectionne pas — on ne le copie pas sans l'avoir dévoilé.
        let pave = ki_ui::jetons::couleur::BORDER_STRONG();
        ui.add(egui::Label::new(riche.color(pave).background_color(pave)).sense(Sense::click()).selectable(false))
            .on_hover_text("Spoiler : clique pour le voir")
    };
    if reponse.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        ui.data_mut(|d| d.insert_temp(ou, !vu));
    }
}

/// `ou` : de quoi retrouver ce fragment d'une image à l'autre.
pub(crate) fn peindre_fragment(ui: &mut egui::Ui, frag: &markup::Fragment<'_>, habit: Habit, ou: egui::Id) {
    use markup::Fragment as F;
    match frag {
        F::Texte(t) => {
            ki_ui::emoji::label(ui, habit.riche(ui, t, false));
        }
        F::Lien(url) => {
            ui.hyperlink_to(RichText::new(shorten(url)).size(habit.taille), *url)
                .on_hover_text(*url);
        }
        F::LienNomme { texte, url } => {
            // L'adresse vraie au survol : le nom ne dit pas où l'on va.
            ui.hyperlink_to(RichText::new(*texte).size(habit.taille), *url)
                .on_hover_text(*url);
        }
        F::Gras(t) => {
            ki_ui::emoji::label(ui, habit.riche(ui, t, true));
        }
        F::Italique(t) => {
            ki_ui::emoji::label(ui, habit.riche(ui, t, false).italics());
        }
        F::Barre(t) => {
            ki_ui::emoji::label(ui, habit.riche(ui, t, false).strikethrough());
        }
        F::Souligne(t) => {
            ki_ui::emoji::label(ui, habit.riche(ui, t, false).underline());
        }
        F::Spoiler(t) => spoiler(ui, habit.riche(ui, t, false), ou),
        F::Code(t) => {
            // Fond discret : ce qui distingue du code d'une phrase, c'est
            // la chasse fixe et un léger relief, pas une couleur criarde.
            ui.label(
                habit.riche(ui, t, false).monospace().background_color(theme::BG_RAISED()),
            );
        }
        F::Mention { pseudo, moi } => {
            // Sa propre mention attire l'œil ; celle de quelqu'un d'autre
            // se contente d'être reconnaissable. Sans cette distinction, un
            // salon actif devient un sapin de Noël et l'on cesse de voir
            // celles qui nous concernent.
            let (couleur, fond) = if *moi {
                (theme::BG_DEEP(), ACCENT())
            } else {
                (ACCENT(), theme::BG_RAISED())
            };
            ui.label(
                RichText::new(format!("@{pseudo}"))
                    .size(habit.taille)
                    .color(couleur)
                    .background_color(fond),
            );
        }
    }
}

/// Un bloc de code : chasse fixe, fond propre, et **pas** de retour à la
/// ligne automatique — un extrait de code coupé au milieu ne se lit plus. Il
/// défile horizontalement dans son cadre. Sa langue, s'il en dit une, est
/// rappelée au-dessus ; survolé, il offre de se copier.
pub(crate) fn bloc_de_code(ui: &mut egui::Ui, langue: Option<&str>, code: &str, cle: ((UserId, u64), usize)) {
    ui.add_space(espace::XS);
    let cadre = egui::Frame::NONE
        .fill(theme::BG_RAISED())
        .stroke(egui::Stroke::new(1.0_f32, theme::BORDER()))
        .corner_radius(egui::CornerRadius::same(rayon::M))
        .inner_margin(marge::symetrique(espace::M, espace::S))
        .show(ui, |ui| {
            ui.set_min_width((BOUTON_COPIER * 4.0).min(ui.available_width()));
            if let Some(langue) = langue {
                ui.label(Texte::Minuscule.riche_ton(ui, Ton::Pale, langue.to_lowercase()));
            }
            egui::ScrollArea::horizontal()
                .id_salt(("bloc-code", cle))
                .max_height(260.0)
                .show(ui, |ui| {
                    ui.label(Texte::Corps.riche(ui, code).monospace());
                });
        })
        .response
        .rect;
    copier_au_survol(ui, cadre, egui::Id::unique(("bloc-code-copie", cle)), "Copier le code", || code.to_string());
    ui.add_space(espace::XS);
}

/// Le côté du bouton « copier » d'un bloc, et ce que le bloc lui garde de
/// large.
const BOUTON_COPIER: f32 = 24.0;

/// « Copier », tant que la souris est sur le bloc `cadre` — et un instant
/// après le clic, le temps de dire que c'est fait. Il ne déplace rien : à
/// droite du bloc s'il y a la place, sinon dans son coin, par-dessus ce
/// qu'il couvre.
pub(crate) fn copier_au_survol(ui: &mut egui::Ui, cadre: egui::Rect, id: egui::Id, bulle: &str, contenu: impl FnOnce() -> String) {
    const BOUTON: f32 = BOUTON_COPIER;
    let maintenant = ui.input(|i| i.time);
    let copie_le = ui.data(|d| d.get_temp::<f64>(id));
    let vient_d_etre_copie = copie_le.is_some_and(|t| maintenant - t < 1.5);
    let dehors = cadre.right() + espace::XS + BOUTON <= ui.max_rect().right();
    let coin = if dehors {
        egui::Rect::from_min_size(egui::pos2(cadre.right() + espace::XS, cadre.top()), Vec2::splat(BOUTON))
    } else {
        egui::Rect::from_min_size(
            egui::pos2(cadre.right() - BOUTON - espace::XS, cadre.top() + espace::XS),
            Vec2::splat(BOUTON),
        )
    };
    if ui.rect_contains_pointer(cadre.union(coin)) || vient_d_etre_copie {
        if !dehors {
            ui.painter().rect_filled(coin, egui::CornerRadius::same(rayon::M), theme::BG_RAISED());
        }
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(coin));
        let (icone, bulle) = if vient_d_etre_copie { (Icon::Check, "Copié") } else { (Icon::Copy, bulle) };
        if ui::Bouton::icone_seule(icone).cote(BOUTON).bulle(bulle).show(&mut ui).clicked() {
            ui.ctx().copy_text(contenu());
            ui.data_mut(|d| d.insert_temp(id, maintenant));
        }
        if vient_d_etre_copie {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
        }
    }
}

/// Un tableau dans un message : ses colonnes à la largeur de ce qu'elles
/// contiennent, un clic sur un en-tête pour trier — par valeur si la colonne
/// n'a que des nombres —, et, survolé, de quoi le copier pour un tableur.
/// Trop large, il défile dans son cadre.
fn tableau_de_message(ui: &mut egui::Ui, t: &markup::Tableau<'_>, cle: ((UserId, u64), usize), ou: egui::Id) {
    use ki_ui::tableau::{Colonne, Tableau};
    const LIGNE: f32 = 28.0;
    /// Ce qu'une colonne prend au plus : au-delà, la case se tronque.
    const LARGEUR_MAX: f32 = 320.0;
    let colonnes = t.entetes.len();
    let mesure = |ui: &egui::Ui, texte: &str, taille: f32| {
        ui.fonts_mut(|f| f.layout_no_wrap(texte.to_owned(), egui::FontId::proportional(taille), TEXT()).size().x)
    };
    // La largeur des colonnes et ce qu'elles contiennent ne changent qu'avec
    // le message : mesurées une fois — une mise en page par case, à chaque
    // image, pour chaque tableau à l'écran, coûtait plus que tout le reste.
    let empreinte_tableau = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        t.entetes.iter().for_each(|e| e.brut.hash(&mut h));
        t.lignes.iter().flatten().for_each(|c| c.brut.hash(&mut h));
        h.finish()
    };
    let id_mesures = egui::Id::unique(("tableau-de-message-mesures", cle, empreinte_tableau));
    let (largeurs, chiffrees) = match ui.data(|d| d.get_temp::<std::sync::Arc<(Vec<f32>, Vec<bool>)>>(id_mesures)) {
        Some(m) => m,
        None => {
            let largeurs: Vec<f32> = (0..colonnes)
                .map(|c| {
                    // L'en-tête s'écrit en petites capitales, et garde la
                    // place de la flèche du tri.
                    let tete = mesure(ui, &t.entetes[c].brut.to_uppercase(), texte::MINUSCULE) + 16.0;
                    let corps = t.lignes.iter().map(|l| mesure(ui, l[c].brut, texte::CORPS)).fold(0.0, f32::max);
                    tete.max(corps).clamp(36.0, LARGEUR_MAX).ceil()
                })
                .collect();
            let chiffrees: Vec<bool> = (0..colonnes).map(|c| t.est_chiffree(c)).collect();
            let m = std::sync::Arc::new((largeurs, chiffrees));
            ui.data_mut(|d| d.insert_temp(id_mesures, m.clone()));
            m
        }
    }
    .as_ref()
    .clone();
    let mut tableau = Tableau::new(("tableau-de-message", cle)).hauteur_ligne(LIGNE);
    let mut large = 2.0 * espace::M + espace::M * colonnes.saturating_sub(1) as f32;
    for c in 0..colonnes {
        let largeur = largeurs[c];
        large += largeur;
        let mut colonne = Colonne::new(t.entetes[c].brut, largeur).triable();
        if chiffrees[c] {
            colonne = colonne.droite().chiffre();
        } else if t.alignements[c] == markup::Alignement::Droite {
            colonne = colonne.droite();
        }
        tableau = tableau.colonne(c, colonne);
    }
    let ordre: Vec<usize> = match tableau.tri(ui) {
        Some(tri) => t.ordre(tri.colonne, tri.croissant),
        None => (0..t.lignes.len()).collect(),
    };
    ui.add_space(espace::XS);
    let cadre = egui::Frame::NONE
        .stroke(egui::Stroke::new(1.0_f32, theme::BORDER()))
        .corner_radius(egui::CornerRadius::same(rayon::M))
        .inner_margin(marge::symetrique(0.0, espace::XS))
        .show(ui, |ui| {
            egui::ScrollArea::horizontal().id_salt(("tableau-de-message-defile", cle)).show(ui, |ui| {
                ui.set_width(large);
                tableau.show(ui, ordre.len(), |ui, rang, colonne| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let ligne = ordre[rang];
                    let fragments = &t.lignes[ligne][colonne].fragments;
                    // Une case alignée à droite se remplit de droite à
                    // gauche : ses fragments aussi.
                    let peindre = |ui: &mut egui::Ui, k: usize| {
                        peindre_fragment(ui, &fragments[k], Habit::ORDINAIRE, ou.with((ligne, colonne, k)));
                    };
                    if chiffrees[colonne] || t.alignements[colonne] == markup::Alignement::Droite {
                        (0..fragments.len()).rev().for_each(|k| peindre(ui, k));
                    } else {
                        (0..fragments.len()).for_each(|k| peindre(ui, k));
                    }
                });
            });
        })
        .response
        .rect;
    copier_au_survol(ui, cadre, egui::Id::unique(("tableau-de-message-copie", cle)), "Copier le tableau, pour le coller dans un tableur", || {
        t.en_tabulations()
    });
    ui.add_space(espace::XS);
}

/// Salon vide : on n'affiche pas une page blanche.
pub(crate) fn empty_state(ui: &mut egui::Ui, channel: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.32).max(40.0));
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
        icons::draw(ui.painter(), rect, Icon::Chat, theme::BORDER());
        ui.add_space(espace::L);
        ui.label(
            Texte::Corps.riche_ton(ui, Ton::Discret, format!("Personne n'a encore parlé dans #{channel}")),
        );
        ui.add_space(espace::XS);
        ui.label(
            Texte::Libelle.riche_ton(ui, Ton::Pale, "Lance la conversation."),
        );
    });
}


impl KiApp {
    /// Zone centrale : en-tête du salon, conversation, saisie.
    pub(crate) fn chat_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = &ui.ctx().clone();
        let channel_name = self.session
            .current
            .and_then(|id| self.session.channels.iter().find(|c| c.id == id))
            .map(|c| c.name.clone())
            .unwrap_or_default();

        // Un fichier lâché sur la fenêtre part dans le salon, par le même
        // chemin que le trombone ; en survol, la conversation le dit.
        let laches: Vec<std::path::PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if !laches.is_empty() {
            if self.can(ki_protocol::perm::UPLOAD_FILE) {
                self.televerser(laches);
            } else {
                self.info = Some("tu n'as pas le droit de partager des fichiers".into());
            }
        }
        let survol = ctx.input(|i| !i.raw.hovered_files.is_empty());
        // Un fichier qu'on enregistrait a fini, ou n'a pas pu : le dire.
        if let Some(avis) = self.avis_enregistrement.lock().unwrap().take() {
            self.info = Some(avis);
        }
        // Ce que les bannières de porte demandent : appliqué une fois
        // l'en-tête rendu, hors de sa fermeture.
        let mut actions_porte: Vec<porte_ui::Action> = Vec::new();

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(theme::BG_BASE()))
            .show(ui, |ui| {
                // --- En-tête ---
                egui::Panel::top("chat_head")
                    .frame(
                        egui::Frame::NONE
                            .fill(theme::BG_BASE())
                            .inner_margin(marge::symetrique(espace::XL, espace::L)),
                    )
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            self.bouton_de_colonne(ui, Colonne::Salons);
                            ui::glyph(ui, Icon::Hash, 17.0, TEXT_FAINT());
                            // Plus de compteur ici : un salon textuel n'a pas
                            // de membres, et la colonne de droite dit déjà qui
                            // est connecté au serveur.
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                self.bouton_de_colonne(ui, Colonne::Membres);
                                self.bouton_de_la_scene(ui);
                                self.recherche_en_tete(ui);
                                // Le nom du salon prend ce qui reste entre les
                                // deux, coupé s'il le faut : la fenêtre étroite
                                // ne pousse plus les boutons dehors.
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.add(egui::Label::new(Texte::TitreSection.riche(ui, &channel_name)).truncate());
                                });
                            });
                        });

                        let status = self.upload_status.lock().unwrap().clone();
                        if let Some(status) = status {
                            ui.add_space(espace::M);
                            ui::bandeau(ui, Ton::Info, &status);
                        }
                        if let Some(err) = self.error.clone() {
                            ui.add_space(espace::M);
                            if ui::bandeau_fermable(ui, Ton::Alerte, &err) {
                                self.error = None;
                            }
                        }
                        if let Some(nom) = self.poke_en_cours() {
                            ui.add_space(espace::M);
                            if ui::bandeau_fermable(ui, Ton::Accent, &format!("{nom} te poke")) {
                                self.poke_recu = None;
                            }
                        }
                        // « Kevin veut rejoindre par le web » — une par
                        // demande, empilées, avec Accepter / Refuser.
                        actions_porte.extend(self.portes.bannieres(ui));
                    });
                self.appliquer_portes(std::mem::take(&mut actions_porte));

                // --- Musique : la bannière, quand le bot est quelque part — ou
                // quand on peut le faire venir : en vocal, avec la permission.
                let en_vocal = self.session
                    .my_id
                    .and_then(|me| self.session.members.iter().find(|m| m.user_id == me))
                    .is_some_and(|m| m.voice.is_some());
                let peut_appeler = self.musique.etat.disponible && en_vocal && self.can(ki_protocol::perm::CONTROL_MUSIC);
                if self.musique.etat.salon.is_some() || peut_appeler {
                    egui::Panel::top("chat_musique")
                        .frame(
                            egui::Frame::NONE
                                .fill(theme::BG_RAISED())
                                .inner_margin(marge::symetrique(espace::XL, espace::M)),
                        )
                        .show(ui, |ui| self.bandeau_musique(ui));
                }

                // --- Cartes : une table dans mon salon, fenêtre fermée ---
                let table_cartes = {
                    let cartes = self.cartes.lock().unwrap();
                    let moi = self.session.my_id;
                    cartes.table().filter(|_| !cartes.ouvert).map(|t| {
                        (t.phase, t.joueurs.len(), cartes.mon_tour(moi), cartes.place_libre(moi), cartes.ma_place_au_bot(moi))
                    })
                };
                if let Some((phase, assis, mon_tour, place_libre, au_bot)) = table_cartes {
                    egui::Panel::top("chat_cartes")
                        .frame(
                            egui::Frame::NONE
                                .fill(theme::BG_RAISED())
                                .inner_margin(marge::symetrique(espace::XL, espace::M)),
                        )
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui::glyph(ui, Icon::Cartes, 16.0, if mon_tour { ACCENT() } else { TEXT_DIM() });
                                let phrase = if mon_tour {
                                    "À toi de jouer aux cartes !".to_string()
                                } else if au_bot {
                                    "Un bot joue ta main à la table de cartes : reprends ta place quand tu veux".to_string()
                                } else if place_libre {
                                    "Un bot tient une place à la table de cartes de ton salon : prends-la !".to_string()
                                } else {
                                    match phase {
                                        ki_protocol::PhaseCartes::Attente => {
                                            format!("Une table de cartes est ouverte dans ton salon · {assis} assis")
                                        }
                                        ki_protocol::PhaseCartes::EnCours => {
                                            format!("Une manche de cartes est en cours dans ton salon · {assis} joueurs")
                                        }
                                        ki_protocol::PhaseCartes::Finie => {
                                            "La manche de cartes de ton salon est finie".to_string()
                                        }
                                    }
                                };
                                ui.label(
                                    RichText::new(phrase)
                                        .color(if mon_tour { ACCENT() } else { TEXT() })
                                        .size(texte::COURANT),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui::Bouton::new("Voir la table").icone(Icon::Cartes).show(ui).clicked() {
                                        self.cartes.lock().unwrap().ouvert = true;
                                    }
                                });
                            });
                        });
                }

                // --- Jeux : une partie dans mon salon, où l'on m'attend ---
                self.bandeau_des_jeux(ui);

                // --- Le journal des parties, proposé une fois ---
                if self.donnees_valo.serveur_journal
                    && !self.reglages.journal_propose
                    && !self.reglages.journal_parties
                    && self.jeu_envoye.as_ref().is_some_and(|j| j.est_valorant())
                {
                    egui::Panel::top("chat_journal")
                        .frame(
                            egui::Frame::NONE
                                .fill(theme::BG_RAISED())
                                .inner_margin(marge::symetrique(espace::XL, espace::M)),
                        )
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui::glyph(ui, Icon::Target, 16.0, theme::INFO());
                                ui.add(
                                    egui::Label::new(
                                        Texte::Libelle.riche_ton(ui, Ton::Neutre, "Garder l'historique de tes parties pour tes statistiques ? Durée, mode, carte, compte — rien d'autre",),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui::Bouton::new("Non merci").icone(Icon::Close).show(ui).clicked() {
                                        self.reglages.journal_propose = true;
                                    }
                                    if ui::Bouton::new("Oui").icone(Icon::Check).principal().show(ui)
                                        .on_hover_text("ça se décoche quand tu veux : ⚙ → Jeu")
                                        .clicked()
                                    {
                                        self.reglages.journal_parties = true;
                                        self.reglages.journal_propose = true;
                                    }
                                });
                            });
                        });
                }

                // --- Un compte Riot non lié ---
                // Pour soi seul : on joue sur un compte que ki-chat ne
                // connaît pas. Sans compte lié, on propose de le lier ;
                // sinon on le dit, une fois par compte si l'on veut.
                if let Some(session) = self.compte_non_lie() {
                    let rien_de_lie = self.donnees_valo.mes_comptes.is_empty();
                    egui::Panel::top("chat_compte_riot")
                        .frame(
                            egui::Frame::NONE
                                .fill(theme::BG_RAISED())
                                .inner_margin(marge::symetrique(espace::XL, espace::M)),
                        )
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui::glyph(ui, Icon::Target, 16.0, theme::WARN());
                                let phrase = if rien_de_lie {
                                    format!("Tu joues sur {} : le lier à ki-chat pour avoir ta fiche VALORANT ?", session.riot_id)
                                } else {
                                    format!(
                                        "Tu joues sur {}, qui n'est pas lié à ki-chat : ses parties ne vont pas dans ta fiche",
                                        session.riot_id
                                    )
                                };
                                ui.add(egui::Label::new(Texte::Libelle.riche_ton(ui, Ton::Neutre, phrase)).truncate());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let taire = if rien_de_lie { "Non merci" } else { "Ne plus me le dire" };
                                    if ui::Bouton::new(taire).icone(Icon::Close).show(ui)
                                        .on_hover_text("ki-chat ne t'en reparlera plus pour ce compte, sur cet ordinateur")
                                        .clicked()
                                    {
                                        self.reglages.comptes_tus.push(empreinte_compte(&session.puuid));
                                        // Les plus anciens s'oublient : la liste reste courte.
                                        let trop = self.reglages.comptes_tus.len().saturating_sub(COMPTES_TUS_MAX);
                                        self.reglages.comptes_tus.drain(..trop);
                                    }
                                    if rien_de_lie
                                        && ui::Bouton::new("Lier ce compte").icone(Icon::Check).principal().show(ui)
                                            .on_hover_text("le serveur le retrouve chez HenrikDev et ouvre ta fiche")
                                            .clicked()
                                    {
                                        self.send(ClientMsg::LierRiot { riot_id: session.riot_id.clone() });
                                    }
                                });
                            });
                        });
                }

                // --- Saisie ---
                egui::Panel::bottom("chat_input")
                    .frame(
                        egui::Frame::NONE
                            .fill(theme::BG_BASE())
                            .inner_margin(egui::Margin {
                                left: 16,
                                right: 16,
                                top: PIED_MARGE as i8,
                                bottom: PIED_MARGE as i8,
                            }),
                    )
                    .show(ui, |ui| self.chat_input(ui, &channel_name));

                // --- Conversation ---
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(theme::BG_BASE()))
                    .show(ui, |ui| self.chat_log(ui, &channel_name));
            });

        if survol {
            let rect = ctx.content_rect();
            egui::Area::new(egui::Id::unique("depot-fichier"))
                .order(egui::Order::Foreground)
                .fixed_pos(rect.min)
                .show(ctx, |ui| {
                    let p = ui.painter();
                    p.rect_filled(rect, 0.0, theme::alpha(theme::BG_DEEP(), 200));
                    p.rect_stroke(
                        rect.shrink(18.0),
                        14.0,
                        egui::Stroke::new(2.0_f32, ACCENT()),
                        egui::StrokeKind::Inside,
                    );
                    p.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        format!("Lâche pour envoyer dans #{channel_name}"),
                        egui::FontId::proportional(texte::GRAND),
                        TEXT(),
                    );
                    ui.allocate_rect(rect, Sense::hover());
                });
        }
    }

    pub(crate) fn chat_log(&mut self, ui: &mut egui::Ui, channel_name: &str) {
        if self.session.messages.is_empty() {
            empty_state(ui, channel_name);
            return;
        }
        let mut want_older = false;
        let mut revenir = false;
        self.perf.debut_fil();

        // Les pseudos connus, empruntés le temps du rendu comme les
        // messages : c'est ce qui permet de reconnaître une mention
        // sans allouer une chaîne par membre et par image.
        let membres_source = std::mem::take(&mut self.session.members);
        let membres: Vec<&str> = membres_source.iter().map(|m| m.username.as_str()).collect();
        let moi = self.session
            .my_id
            .and_then(|id| membres_source.iter().find(|m| m.user_id == id))
            .map(|m| m.username.clone());
        let moi_id = self.session.my_id;
        let vocal_permis = self.can(ki_protocol::perm::CONNECT_VOICE);
        let modere = self.can(ki_protocol::perm::KICK);
        let droits = self.droits_de_soiree();
        // Les images des jeux dont une fiche se voit, et qui ne sont pas là.
        let mut images_de_jeux: Vec<String> = Vec::new();
        // PageHaut, PageBas, Échap : lus ici, la saisie étant déjà passée.
        let pages = self.fil_au_clavier(ui.ctx());
        // Ce qu'un clic sur un message a demandé : exécuté après le
        // rendu, quand les messages sont revenus dans l'état.
        let mut demande: Option<(MsgRef, MessageAction)> = None;

        let messages = std::mem::take(&mut self.session.messages);
        let n = messages.len();
        // « Nouveaux messages » : avant le premier message postérieur au
        // repère. Posé à l'entrée du salon, il reste jusqu'au prochain
        // changement de salon — on veut le retrouver en remontant.
        let nouveaux = self.separateur_nouveaux.and_then(|depuis| messages.iter().position(|m| m.ts > depuis));
        let (history_pending, history_more) = (self.session.history_pending, self.session.history_more);
        // On a sauté au milieu du passé : ce qui a suivi n'est pas affiché.
        let retour = self.recherche.retour_present == self.session.current;
        let previews = &mut self.previews;
        let avatars = &self.avatars;
        let author_colors = &self.author_colors;
        let regard = moi_id.map(|moi| jeux_ui::Regard {
            jeux: &self.jeux,
            membres: &membres_source,
            photos: avatars,
            salons: &self.session.channels,
            moi,
            vocal: self.session.voice_channel,
            vocal_permis,
            modere,
        });

        // Le fil : un en-tête, les messages, un pied. Seul ce qui est à
        // l'écran est construit — on construisait jusqu'à cinq cents blocs
        // à chaque image pour en montrer une vingtaine —, et la ligne qu'on
        // lit ne bouge pas d'un pixel quand une page plus ancienne s'ajoute
        // au-dessus.
        let sortie = Liste::new("fil")
            .coller_en_bas(true)
            .aller_en_bas(std::mem::take(&mut self.fil_au_bas))
            .defiler_de(pages)
            .hauteur_estimee(48.0)
            .show(
                ui,
                n + 2,
                |i| match i {
                    0 => CleFil::EnTete,
                    i if i > n => CleFil::Pied,
                    i => CleFil::Message(messages[i - 1].user_id, messages[i - 1].ts),
                },
                |ui, i| {
                    if i == 0 {
                        // En-tête du fil : c'est là que se remonte le passé.
                        // Un bouton explicite en plus du chargement au
                        // défilement — le défilement seul laisse croire qu'on
                        // est au début alors qu'il reste des mois de
                        // conversation.
                        if history_pending {
                            ui.vertical_centered(|ui| {
                                ui.add_space(espace::S);
                                ui.label(
                                    Texte::Aide.riche(ui, "Chargement des messages plus anciens…"),
                                );
                                ui.add_space(espace::S);
                            });
                        } else if history_more {
                            ui.vertical_centered(|ui| {
                                ui.add_space(espace::S);
                                if ui
                                    .button(
                                        Texte::Aide.riche_ton(ui, Ton::Discret, "Charger les messages plus anciens"),
                                    )
                                    .clicked()
                                {
                                    want_older = true;
                                }
                                ui.add_space(espace::S);
                            });
                        } else {
                            day_separator(ui, &format!("Début de #{channel_name}"));
                        }
                        return;
                    }
                    if i > n {
                        // Le pied. Sans « revenir au présent » après un saut
                        // dans le passé, on croirait le salon mort depuis ce
                        // jour-là.
                        if retour {
                            ui.add_space(espace::S);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    Texte::Aide.riche(ui, "tu regardes un message retrouvé"),
                                );
                                if ui
                                    .button(Texte::Aide.riche_ton(ui, Ton::Discret, "Revenir au présent"))
                                    .clicked()
                                {
                                    revenir = true;
                                }
                            });
                        }
                        ui.add_space(espace::L);
                        return;
                    }

                    let k = i - 1;
                    let msg = &messages[k];
                    let precedent = k.checked_sub(1).map(|j| &messages[j]);
                    let jour_change = precedent.is_none_or(|p| day_key(p.ts) != day_key(msg.ts));
                    let grouped = !jour_change
                        && precedent.is_some_and(|p| {
                            p.user_id == msg.user_id && msg.ts.saturating_sub(p.ts) < GROUP_WINDOW_MS
                        });
                    let photo = avatars.get(&msg.user_id).map(|(_, t)| t.clone());
                    // L'auteur peut avoir quitté le serveur : on retombe
                    // alors sur son pseudo, plutôt que de perdre la couleur.
                    // Le serveur lui-même (le fil de jeu, identifiant 0)
                    // parle en couleur d'accent : ce n'est pas un membre.
                    let color = if msg.user_id == 0 {
                        ACCENT()
                    } else if ki_protocol::est_invite(msg.user_id) {
                        // Un invité web, même parti depuis : sa couleur
                        // ne dépend pas du roster.
                        theme::INVITE()
                    } else {
                        author_colors.get(&msg.user_id).map_or_else(|| color_for(&msg.username), |a| a.couleur())
                    };

                    if jour_change {
                        day_separator(ui, &day_label(msg.ts));
                    }
                    if nouveaux == Some(k) {
                        separateur_nouveaux(ui);
                    }
                    let fiche = msg.partie.as_ref().zip(regard.as_ref()).map(|(carte, regard)| regard.fiche(carte));
                    if let Some(f) = fiche.as_ref().filter(|f| f.image.is_none()) {
                        images_de_jeux.push(f.jeu.clone());
                    }
                    // Une fiche ne se modifie pas : son texte ne se voit pas
                    // ici. Une soirée se change, par son formulaire.
                    let modifiable = match &msg.soiree {
                        Some(_) => droits.peut_changer(msg),
                        None => moi_id == Some(msg.user_id) && msg.partie.is_none(),
                    };
                    let action = message_block(
                        ui,
                        MessageRow {
                            msg,
                            with_header: !grouped,
                            photo: photo.as_ref(),
                            color,
                            membres: &membres,
                            moi: moi.as_deref(),
                            moi_id,
                            fiche,
                            soiree: msg.soiree.as_ref().zip(regard.as_ref()).map(|(s, regard)| regard.soiree(s)),
                            modifiable,
                        },
                        previews,
                    );
                    if !matches!(action, MessageAction::Rien) {
                        demande = Some((MsgRef { user_id: msg.user_id, ts: msg.ts }, action));
                    }
                },
            );
        self.session.messages = messages;
        drop(membres);
        self.session.members = membres_source;
        self.perf.fin_fil(sortie.dessines, self.session.messages.len());
        for jeu in images_de_jeux {
            self.executer_jeux(Action::Image { jeu, grande: false }, &ui.ctx().clone());
        }

        if let Some((message, action)) = demande {
            match action {
                MessageAction::Menu(pos) => {
                    self.menu_message = Some(MenuMessage {
                        message,
                        pos,
                        confirmer: false,
                        confirmer_la_fin: false,
                        reactions_seules: false,
                        neuf: true,
                        tous_les_emojis: false,
                    });
                }
                MessageAction::Reactions(pos) => {
                    self.menu_message = Some(MenuMessage {
                        message,
                        pos,
                        confirmer: false,
                        confirmer_la_fin: false,
                        reactions_seules: true,
                        neuf: true,
                        tous_les_emojis: false,
                    });
                }
                MessageAction::Repondre => {
                    if let Some(msg) = self.message_du_fil(message) {
                        self.repondre_a(&msg);
                    }
                }
                MessageAction::Modifier => {
                    match self.message_du_fil(message) {
                        Some(msg) if msg.soiree.is_some() => self.changer_la_soiree(&msg),
                        Some(msg) => self.commencer_edition(&msg),
                        None => {}
                    }
                }
                MessageAction::Enregistrer(url) => self.enregistrer_fichier(ui.ctx(), &url),
                MessageAction::Lire(url) => self.lire_fichier(ui.ctx(), &url),
                MessageAction::Reagir(emoji, on) => {
                    self.send(ClientMsg::React { message, emoji, on });
                }
                MessageAction::Aller(ts) => {
                    if let Some(c) = self.session.current {
                        self.sauter_a(c, ts);
                    }
                }
                MessageAction::Ouvrir(cible) => self.ouvrir_visionneuse(cible),
                MessageAction::RejoindreUnJeu { partie, vocal } => {
                    self.executer_jeux(Action::Rejoindre { partie, vocal }, &ui.ctx().clone());
                }
                MessageAction::Soiree(geste) => self.geste_de_soiree(message, geste),
                MessageAction::Rien => {}
            }
        }

        // Collé en bas, à quelques points près : c'est ce qui décide si un
        // message qui arrive est vu, ou s'il pose une pastille.
        let fond = (sortie.hauteur_contenu - sortie.rect.height()).max(0.0);
        let etait_en_bas = self.fil_en_bas;
        self.fil_en_bas = sortie.decalage >= fond - 8.0;
        // Remonté dans le passé : de quoi redescendre d'un clic — dès que
        // des messages sont arrivés depuis, ou qu'on est à plus d'un écran
        // du bas. Pas après un saut au milieu du passé : le pied du fil a
        // alors son propre retour au présent.
        if !self.fil_en_bas && !retour {
            let arrives = self.session.current.and_then(|c| self.session.non_lus.get(&c)).map_or(0, |n| n.nb);
            let loin = fond - sortie.decalage > sortie.rect.height();
            if (arrives > 0 || loin) && bouton_redescendre(ui, sortie.rect, arrives) {
                self.fil_au_bas = true;
            }
        }
        // Redescendu en bas, fenêtre au premier plan : ce qui est arrivé
        // pendant qu'on relisait le passé est sous les yeux maintenant. Sans
        // ça, la pastille posée sur le salon courant restait jusqu'au message
        // suivant.
        if self.fil_en_bas && !etait_en_bas && self.window_focused {
            if let Some(c) = self.session.current {
                if self.session.non_lus.contains_key(&c) {
                    self.programmer_lu(c);
                }
            }
        }

        // Arrivé tout en haut, on charge sans attendre le clic : c'est le
        // geste naturel pour remonter une conversation. Mais seulement si l'on
        // défile **réellement** : rester en haut ne doit pas suffire, sinon la
        // demande repart à chaque image. Le bouton explicite couvre le cas où
        // l'on est déjà en haut sans rien toucher. Une page arrivée, la liste
        // recale la vue sur la ligne qu'on lisait : on n'est plus en haut, la
        // demande ne s'enchaîne pas.
        let scrolling = ui.input(|i| {
            i.is_scrolling() || i.smooth_scroll_delta.y.abs() > 0.0
        });
        if sortie.decalage <= 24.0 && scrolling {
            want_older = true;
        }
        if want_older {
            self.load_older_history();
        }
        if revenir {
            if let Some(channel) = self.session.current {
                self.join(channel);
            }
        }
    }

    /// « Enregistrer » sur la carte d'un fichier partagé : le dialogue natif
    /// puis le téléchargement, sur un fil ; ce qu'il en est se dit à la fin.
    pub(crate) fn enregistrer_fichier(&mut self, ctx: &egui::Context, url: &str) {
        let Some(adresse) = self.previews.pinned_url(url) else { return };
        let nom = medias::nom_du_fichier(url);
        let (agent, avis, ctx) = (self.http_agent(), self.avis_enregistrement.clone(), ctx.clone());
        std::thread::spawn(move || {
            let Some(destination) = rfd::FileDialog::new().set_file_name(&nom).save_file() else { return };
            let resultat = (|| -> Result<(), String> {
                // Dix minutes : un fichier de 512 Mo sur une petite ligne.
                let reponse = agent
                    .get(&adresse)
                    .timeout(std::time::Duration::from_secs(600))
                    .call()
                    .map_err(|e| e.to_string())?;
                let mut fichier = std::fs::File::create(&destination).map_err(|e| e.to_string())?;
                std::io::copy(&mut reponse.into_reader(), &mut fichier).map_err(|e| e.to_string())?;
                Ok(())
            })();
            *avis.lock().unwrap() = Some(match resultat {
                Ok(()) => format!("enregistré : {}", destination.display()),
                Err(e) => format!("enregistrement de {nom} impossible : {e}"),
            });
            ctx.request_repaint();
        });
    }

    /// Ce message, s'il est encore dans le fil.
    fn message_du_fil(&self, message: MsgRef) -> Option<ChatRecord> {
        self.session.messages.iter().find(|m| m.user_id == message.user_id && m.ts == message.ts).cloned()
    }

    /// Je réponds à ce message : son rappel se pose au-dessus de la saisie,
    /// qui prend le clavier.
    fn repondre_a(&mut self, msg: &ChatRecord) {
        self.reponse_a = Some(ReplyRef {
            user_id: msg.user_id,
            ts: msg.ts,
            username: msg.username.clone(),
            excerpt: ki_protocol::excerpt_of(&msg.text),
        });
        self.focus_input = true;
    }

    /// Le menu d'un message, ouvert d'un clic droit ou depuis sa barre :
    /// réagir, répondre, et supprimer — le sien, ou celui d'un autre avec la
    /// permission. Il se ferme sur Échap, sur un clic ailleurs, ou une fois
    /// la chose faite.
    pub(crate) fn menu_message_ui(&mut self, ctx: &egui::Context) {
        let Some(menu) = self.menu_message.clone() else { return };
        if let Some(m) = self.menu_message.as_mut() {
            m.neuf = false;
        }
        let Some(msg) = self.message_du_fil(menu.message) else {
            self.menu_message = None;
            return;
        };
        let peut_supprimer =
            Some(msg.user_id) == self.session.my_id || self.can(ki_protocol::perm::DELETE_MESSAGES);
        let partie_a_fermer = msg.partie.as_ref().map(|carte| carte.id).filter(|id| self.je_peux_fermer(*id));
        let mut fermer = false;
        let zone = egui::Area::new(egui::Id::unique("menu-message"))
            .order(egui::Order::Foreground)
            .fixed_pos(menu.pos)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(if menu.tous_les_emojis { ki_ui::selecteur_emoji::LARGEUR } else { 232.0 });
                    if !menu.reactions_seules {
                        ui.label(Texte::Corps.gras(ui, &msg.username));
                        ki_ui::emoji::label_tronque(
                            ui,
                            Texte::Aide.riche(ui, ki_protocol::excerpt_of(&msg.text)),
                        );
                        ui.add_space(espace::XS);
                    }
                    // Réagir : les emojis du protocole, d'un clic. Celui
                    // qu'on a déjà posé se retire.
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = espace::XS;
                        for emoji in ki_protocol::REACTIONS {
                            let deja = msg
                                .reactions
                                .iter()
                                .any(|r| r.emoji == *emoji && self.session.my_id.is_some_and(|me| r.users.contains(&me)));
                            let bouton = match ki_ui::emoji::image(ui.ctx(), emoji) {
                                Some(image) => egui::Button::image(image.fit_to_exact_size(Vec2::splat(22.0))),
                                None => egui::Button::new(RichText::new(*emoji).size(texte::TITRE)),
                            };
                            let bouton = bouton
                                .fill(if deja { theme::alpha(ACCENT(), 40) } else { theme::BG_RAISED() })
                                .corner_radius(egui::CornerRadius::same(rayon::M));
                            if ui.add(bouton).clicked() {
                                self.send(ClientMsg::React {
                                    message: menu.message,
                                    emoji: (*emoji).to_string(),
                                    on: !deja,
                                });
                                fermer = true;
                            }
                        }
                        // Les dix ne suffisent pas toujours : le serveur
                        // accepte n'importe quel emoji.
                        let bulle = if menu.tous_les_emojis { "Replier" } else { "Un autre emoji" };
                        if ui::Bouton::icone_seule(Icon::Plus).bulle(bulle).show(ui).clicked() {
                            if let Some(m) = self.menu_message.as_mut() {
                                m.tous_les_emojis = !m.tous_les_emojis;
                            }
                        }
                    });
                    if menu.tous_les_emojis {
                        ui.add_space(espace::XS);
                        if let Some(choisi) = ki_ui::selecteur_emoji::panneau(ui) {
                            match ki_protocol::clean_emoji(&choisi) {
                                Some(emoji) => {
                                    let deja = msg
                                        .reactions
                                        .iter()
                                        .any(|r| r.emoji == emoji && self.session.my_id.is_some_and(|me| r.users.contains(&me)));
                                    self.send(ClientMsg::React { message: menu.message, emoji, on: !deja });
                                    fermer = true;
                                }
                                // Certains emoji composés dépassent ce que le
                                // serveur prend pour une réaction.
                                None => self.info = Some("cet emoji ne peut pas servir de réaction".into()),
                            }
                        }
                    }
                    if menu.reactions_seules {
                        return;
                    }
                    ui.add_space(espace::XS);
                    // Des boutons de toute la largeur du menu, leur icône
                    // dessinée : « ⧉ » et « ✎ » n'existent pas dans la police.
                    let largeur = ui.available_width();
                    if ui::Bouton::new("Copier le texte").icone(Icon::Copy).largeur(largeur).show(ui).clicked() {
                        ctx.copy_text(msg.text.clone());
                        fermer = true;
                    }
                    if ui::Bouton::new("Répondre").icone(Icon::Repondre).largeur(largeur).show(ui).clicked() {
                        self.repondre_a(&msg);
                        fermer = true;
                    }
                    // Les siens seulement : le serveur refuse le reste, et
                    // un bouton qui échoue n'apprend rien.
                    if Some(msg.user_id) == self.session.my_id
                        && msg.partie.is_none()
                        && msg.soiree.is_none()
                        && ui::Bouton::new("Modifier").icone(Icon::Pencil).largeur(largeur).show(ui).clicked()
                    {
                        self.commencer_edition(&msg);
                        fermer = true;
                    }
                    if self.droits_de_soiree().peut_changer(&msg)
                        && ui::Bouton::new("Modifier la soirée").icone(Icon::Pencil).largeur(largeur).show(ui).clicked()
                    {
                        self.changer_la_soiree(&msg);
                        fermer = true;
                    }
                    // Une fiche : fermer sa partie, pour qui l'héberge ou modère.
                    if let Some(partie) = partie_a_fermer {
                        let bouton = |mot| ui::Bouton::new(mot).icone(Icon::Close).teinte(Ton::Danger).largeur(largeur);
                        if menu.confirmer_la_fin {
                            ui::hint(ui, format!("{}.", jeux_page::FERMER_ARRETE));
                            if bouton(jeux_page::FERMER_POUR_TOUS).show(ui).clicked() {
                                self.executer_jeux(Action::FermerLaPartie(partie), ctx);
                                fermer = true;
                            }
                        } else if bouton(jeux_page::FERMER_LA_PARTIE).show(ui).clicked() {
                            if let Some(m) = self.menu_message.as_mut() {
                                (m.confirmer_la_fin, m.confirmer) = (true, false);
                            }
                        }
                    }
                    if peut_supprimer {
                        let supprimer = |libelle| ui::Bouton::new(libelle).icone(Icon::Trash).teinte(Ton::Danger).largeur(largeur);
                        if menu.confirmer {
                            if supprimer("Confirmer la suppression").show(ui).clicked() {
                                self.send(ClientMsg::DeleteMessage { message: menu.message });
                                fermer = true;
                            }
                        } else if supprimer("Supprimer…").show(ui).clicked() {
                            if let Some(m) = self.menu_message.as_mut() {
                                (m.confirmer, m.confirmer_la_fin) = (true, false);
                            }
                        }
                    }
                });
            });
        // Le clic droit qui vient d'ouvrir le menu n'est pas un clic
        // ailleurs : seul un clic gauche hors du menu le ferme.
        let ailleurs = !menu.neuf
            && ctx.input(|i| i.pointer.primary_clicked())
            && !zone.response.contains_pointer();
        // Échap est **pris** : sans ça, la même touche fermait le menu et
        // annulait la modification en cours derrière lui.
        if fermer || ailleurs || prendre_echap(ctx) {
            self.menu_message = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_bouton_qui_redescend_compte_ce_qui_est_arrive() {
        assert_eq!(libelle_redescendre(0), "Revenir en bas");
        assert_eq!(libelle_redescendre(1), "1 nouveau message");
        assert_eq!(libelle_redescendre(12), "12 nouveaux messages");
    }

    /// Le fil mesure un message sans le montrer avant de le poser : ce qui
    /// n'a pas la même hauteur dans les deux cas le fait trembler, d'une
    /// image à l'autre, tant qu'il est en haut de l'écran.
    #[test]
    fn un_filet_a_la_meme_hauteur_mesure_et_montre() {
        fn hauteur(montrer: bool, filet: fn(&mut egui::Ui)) -> f32 {
            let ctx = egui::Context::default();
            ki_ui::style::installer(&ctx);
            let mut h = 0.0;
            for _ in 0..2 {
                let entree = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(600.0, 400.0))),
                    ..Default::default()
                };
                let mut fin = ctx.run_ui(entree, |ui| {
                    let cadre = egui::UiBuilder::new().max_rect(ui.max_rect());
                    let mut enfant = ui.new_child(if montrer { cadre } else { cadre.invisible() });
                    filet(&mut enfant);
                    h = enfant.min_rect().height();
                });
                fin.textures_delta.clear();
            }
            h
        }
        type Filet = fn(&mut egui::Ui);
        let filets: [(&str, Filet); 2] =
            [("nouveaux messages", separateur_nouveaux), ("changement de jour", |ui| day_separator(ui, "Aujourd'hui"))];
        for (nom, filet) in filets {
            assert_eq!(hauteur(false, filet), hauteur(true, filet), "« {nom} »");
        }
    }
}
