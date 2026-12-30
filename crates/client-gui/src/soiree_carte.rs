//! La carte « On joue ce soir ? » du fil, son formulaire et son rappel.
//!
//! C'est un message ordinaire avec un champ en plus : qui ne connaît pas les
//! soirées lit son texte. Ici, la carte le remplace — la feuille du
//! calendrier, le jeu, l'heure de chez soi, et trois réponses où se rangent
//! les visages. La soirée passée, la même carte en devient le résumé.
//!
//! Comme la fiche d'un jeu (`jeux_fiche.rs`), elle dessine un état qu'on lui
//! prépare et rend ce qu'on lui demande : le banc la montre dans tous ses
//! états.

use chrono::{DateTime, Datelike, Local, Timelike};
use eframe::egui::{self, pos2, vec2, Align2, Color32, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind, Ui};
use ki_protocol::{MotifSoiree, PhaseSoiree, ReponseSoiree, SOIREE_JEU_MAX, SOIREE_MOT_MAX};
use ki_ui::composants::{self as ui, Ton};
use ki_ui::icones::{self, Icon};
use ki_ui::jetons::{couleur as c, espace, marge, rayon, texte};
use ki_ui::typo::Texte;

use crate::jeux_page::Personne;
use crate::soiree_dates as dates;

/// En dessous, les réponses s'empilent.
const EMPILEE: f32 = 430.0;
/// En dessous, la feuille du calendrier laisse sa place au texte.
const SANS_CALENDRIER: f32 = 250.0;
const VISAGE: f32 = 26.0;
const JOUR: u64 = 24 * 3600 * 1000;
/// Au-delà, « + 8 ».
const RANGS_DE_VISAGES: usize = 2;
/// Un résumé se lit d'un coup d'œil ; le reste se compte.
const PRESENTS_MONTRES: usize = 16;

/// Une soirée, prête à dessiner.
#[derive(Clone)]
pub struct Carte {
    pub jeu: String,
    pub quand: u64,
    pub mot: String,
    pub phase: PhaseSoiree,
    /// Dans l'ordre de [`REPONSES`].
    pub reponses: [Vec<Personne>; 3],
    pub la_mienne: Option<ReponseSoiree>,
    pub resume: Option<Resume>,
}

#[derive(Clone)]
pub struct Resume {
    pub debut: u64,
    pub fin: u64,
    pub presents: Vec<(Personne, u32)>,
    pub clips: Vec<Clip>,
    pub parties: Vec<Partie>,
}

#[derive(Clone)]
pub struct Clip {
    pub titre: String,
    pub par: String,
    pub url: String,
}

/// Une partie VALORANT, vue du groupe.
#[derive(Clone)]
pub struct Partie {
    pub carte: String,
    pub manches: (u8, u8),
    pub gagne: Option<bool>,
    /// Une ligne par joueur : « Kévin · Jett · 21/14/5 ».
    pub joueurs: Vec<String>,
}

/// Ce qu'on demande depuis la carte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Geste {
    Repondre(ReponseSoiree),
    /// Ouvrir un clip du résumé.
    Clip(String),
}

pub const REPONSES: [(ReponseSoiree, &str); 3] =
    [(ReponseSoiree::Oui, "Je viens"), (ReponseSoiree::PeutEtre, "Peut-être"), (ReponseSoiree::Non, "Pas là")];

/// Dessine la carte ; rend ce qu'un clic a demandé.
pub fn dessiner(ui: &mut Ui, carte: &Carte, maintenant: DateTime<Local>) -> Option<Geste> {
    let largeur = ui.available_width() - espace::XL;
    let en_vie = carte.phase == PhaseSoiree::Prevue;
    let bord = if en_vie { c::translucide(c::ACCENT(), 110) } else { c::BORDER_SOFT() };
    let mut geste = None;
    ui.add_space(espace::XXS);
    egui::Frame::NONE
        .fill(c::BG_RAISED())
        .stroke(Stroke::new(1.0_f32, bord))
        .corner_radius(CornerRadius::same(rayon::XL))
        .inner_margin(marge::egale(espace::L))
        .show(ui, |ui| {
            let dedans = largeur - 2.0 * espace::L - 2.0;
            ui.set_width(dedans);
            ui.vertical(|ui| {
                entete(ui, carte, maintenant);
                if en_vie {
                    ui.add_space(espace::L);
                    geste = reponses(ui, carte);
                    // « dans 2 h » se tient à jour, une fois par minute.
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs(60));
                } else if let Some(resume) = carte.resume.as_ref().filter(|_| carte.phase == PhaseSoiree::Passee) {
                    geste = dessiner_resume(ui, resume);
                }
            });
        });
    ui.add_space(espace::XXS);
    geste
}

/// La feuille du calendrier, ce qu'on fait, et quand.
fn entete(ui: &mut Ui, carte: &Carte, maintenant: DateTime<Local>) {
    let quand = dates::ici(carte.quand, &maintenant);
    let en_vie = carte.phase == PhaseSoiree::Prevue;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = espace::L;
        if ui.available_width() >= SANS_CALENDRIER {
            calendrier(ui, quand, en_vie);
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = espace::XXS;
            let commencee = en_vie && dates::millis(&maintenant) >= carte.quand;
            let (annonce, ton) = match (carte.phase, &carte.resume) {
                (PhaseSoiree::Prevue, _) if commencee => ("C'est l'heure !".to_string(), Ton::Accent),
                (PhaseSoiree::Prevue, _) => (format!("On joue {} ?", dates::quel_jour(&quand, &maintenant)), Ton::Accent),
                (PhaseSoiree::Annulee, _) => ("Soirée annulée".into(), Ton::Danger),
                (_, Some(_)) => ("La soirée est finie".into(), Ton::Discret),
                _ => ("La soirée est passée".into(), Ton::Discret),
            };
            ui.label(Texte::Libelle.gras_ton(ui, ton, annonce));
            let ton = if en_vie || carte.resume.is_some() { Ton::Neutre } else { Ton::Discret };
            let jeu = Texte::TitreFenetre.riche_ton(ui, ton, &carte.jeu);
            ki_ui::emoji::label_avec(ui, jeu, |l| l.wrap());
            let ligne = match &carte.resume {
                Some(r) if carte.phase == PhaseSoiree::Passee => {
                    let (debut, fin) = (dates::ici(r.debut, &maintenant), dates::ici(r.fin, &maintenant));
                    let jour = dates::majuscule(&dates::quel_jour(&debut, &maintenant));
                    format!("{jour}, de {} à {}", dates::a_quelle_heure(&debut), dates::a_quelle_heure(&fin))
                }
                _ => dates::majuscule(&dates::quand(&quand, &maintenant)),
            };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = espace::M;
                ui.label(Texte::Corps.riche_ton(ui, if en_vie { Ton::Neutre } else { Ton::Discret }, ligne));
                // Au-delà d'un jour, la date le dit mieux.
                let dans = dates::dans(carte.quand, dates::millis(&maintenant));
                if en_vie && carte.quand < dates::millis(&maintenant) + JOUR {
                    ui.label(Texte::Corps.riche_ton(ui, Ton::Accent, dans));
                }
            });
            if !carte.mot.is_empty() && en_vie {
                ui.add_space(espace::XXS);
                ki_ui::emoji::label_avec(ui, Texte::Corps.riche_ton(ui, Ton::Discret, format!("« {} »", carte.mot)), |l| l.wrap());
            }
        });
    });
}

/// Une feuille de calendrier, à la date de la soirée.
fn calendrier(ui: &mut Ui, quand: DateTime<Local>, en_vie: bool) {
    let (rect, r) = ui.allocate_exact_size(vec2(56.0, 62.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter();
    let feuille = Rect::from_min_max(pos2(rect.left(), rect.top() + 4.0), rect.max);
    let coins = CornerRadius::same(rayon::L);
    p.rect_filled(feuille, coins, if en_vie { c::BG_ACTIVE() } else { ki_ui::theme::neutre() });
    let bandeau = Rect::from_min_max(feuille.min, pos2(feuille.right(), feuille.top() + 20.0));
    let (fond, encre) = if en_vie { (c::ACCENT(), c::BG_DEEP()) } else { (c::BORDER_STRONG(), c::TEXT()) };
    p.rect_filled(bandeau, CornerRadius { sw: 0, se: 0, ..coins }, fond);
    let jour: String = dates::nom_du_jour(quand.date_naive()).chars().take(3).collect();
    let police = |taille| FontId::new(taille, ki_ui::typo::Texte::TitreSection.police(ui.ctx()).family);
    p.text(bandeau.center() + vec2(0.0, 1.0), Align2::CENTER_CENTER, jour.to_uppercase(), police(texte::PETIT), encre);
    let centre = pos2(rect.center().x, (bandeau.bottom() + feuille.bottom()) / 2.0);
    let chiffre = if en_vie { c::TEXT() } else { c::TEXT_DIM() };
    p.text(centre, Align2::CENTER_CENTER, quand.day().to_string(), police(texte::TITRE_PAGE), chiffre);
    // Les deux anneaux qui la tiennent.
    for x in [-13.0, 13.0] {
        let anneau = Rect::from_center_size(pos2(rect.center().x + x, feuille.top()), vec2(4.0, 9.0));
        p.rect(anneau, CornerRadius::same(2), c::TEXT(), Stroke::new(1.5_f32, c::BG_RAISED()), StrokeKind::Outside);
    }
    r.on_hover_text(crate::formats::date_complete(dates::millis(&quand)));
}

/// Les trois réponses : on clique la sienne, les visages s'y rangent.
fn reponses(ui: &mut Ui, carte: &Carte) -> Option<Geste> {
    let largeur = ui.available_width();
    let ecart = espace::M;
    let empilees = largeur < EMPILEE;
    let large = if empilees { largeur } else { (largeur - 2.0 * ecart) / 3.0 };
    let par_rang = ((large - 2.0 * espace::L + espace::XS) / (VISAGE + espace::XS)).floor().max(1.0) as usize;
    let rangs = carte.reponses.iter().map(|v| v.len().div_ceil(par_rang).min(RANGS_DE_VISAGES)).max().unwrap_or(0);
    let haute = |rangs: usize| 38.0 + if rangs > 0 { rangs as f32 * (VISAGE + espace::XS) + espace::S } else { 0.0 };
    let mut geste = None;
    let mut poser = |ui: &mut Ui, i: usize, taille: egui::Vec2| {
        let mienne = carte.la_mienne == Some(REPONSES[i].0);
        if case_de_reponse(ui, i, taille, &carte.reponses[i], mienne, par_rang) {
            // Recliquer la sienne la retire.
            geste = Some(Geste::Repondre(if mienne { ReponseSoiree::Aucune } else { REPONSES[i].0 }));
        }
    };
    if empilees {
        ui.spacing_mut().item_spacing.y = espace::S;
        for (i, qui) in carte.reponses.iter().enumerate() {
            let rangs = qui.len().div_ceil(par_rang).min(RANGS_DE_VISAGES);
            poser(ui, i, vec2(large, haute(rangs)));
        }
    } else {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = ecart;
            for i in 0..3 {
                poser(ui, i, vec2(large, haute(rangs)));
            }
        });
    }
    geste
}

fn case_de_reponse(ui: &mut Ui, i: usize, taille: egui::Vec2, qui: &[Personne], mienne: bool, par_rang: usize) -> bool {
    let (rect, r) = ui.allocate_exact_size(taille, Sense::click());
    let (reponse, mot) = REPONSES[i];
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, mienne, format!("{mot} ({})", qui.len())));
    if !ui.is_rect_visible(rect) {
        return r.clicked();
    }
    let teinte = match reponse {
        ReponseSoiree::Oui => c::ACCENT(),
        ReponseSoiree::PeutEtre => c::WARN(),
        _ => c::TEXT_DIM(),
    };
    let vive = r.hovered() || r.has_focus();
    let p = ui.painter().clone();
    let fond = match (mienne, vive) {
        (true, _) => c::melanger(c::BG_BASE(), teinte, 0.14),
        (false, true) => c::BG_HOVER(),
        _ => c::BG_BASE(),
    };
    let bord = if mienne { c::translucide(teinte, 170) } else { c::BORDER() };
    p.rect(rect, CornerRadius::same(rayon::L), fond, Stroke::new(1.0_f32, bord), StrokeKind::Inside);

    let y = rect.top() + 19.0;
    let gauche = rect.left() + espace::L;
    let rond = pos2(gauche + 8.0, y);
    if mienne {
        p.circle_filled(rond, 8.0, teinte);
    } else {
        p.circle_stroke(rond, 7.5, Stroke::new(1.0_f32, c::translucide(teinte, 150)));
    }
    let encre = if mienne { c::BG_DEEP() } else { teinte };
    match reponse {
        ReponseSoiree::Oui => icones::draw(&p, Rect::from_center_size(rond, vec2(11.0, 11.0)), Icon::Check, encre),
        ReponseSoiree::PeutEtre => {
            p.text(rond, Align2::CENTER_CENTER, "?", FontId::proportional(texte::PETIT), encre);
        }
        _ => icones::draw(&p, Rect::from_center_size(rond, vec2(9.0, 9.0)), Icon::Close, encre),
    }
    let encre = if mienne || vive { c::TEXT() } else { c::TEXT_DIM() };
    p.text(pos2(gauche + 24.0, y), Align2::LEFT_CENTER, mot, FontId::proportional(texte::CORPS), encre);
    if !qui.is_empty() {
        let droite = pos2(rect.right() - espace::L, y);
        p.text(droite, Align2::RIGHT_CENTER, qui.len().to_string(), FontId::proportional(texte::CORPS), encre);
    }

    // Les visages ; la dernière place compte ceux qui n'en ont pas.
    let places = par_rang * RANGS_DE_VISAGES;
    let montres = if qui.len() > places { places - 1 } else { qui.len() };
    let ou = |n: usize| {
        let (rang, colonne) = (n / par_rang, n % par_rang);
        let pas = VISAGE + espace::XS;
        Rect::from_min_size(pos2(gauche + colonne as f32 * pas, rect.top() + 38.0 + rang as f32 * pas), vec2(VISAGE, VISAGE))
    };
    for (n, personne) in qui[..montres].iter().enumerate() {
        ui::paint_avatar(&p, ou(n), &personne.nom, false, personne.photo.as_ref(), fond);
    }
    if montres < qui.len() {
        let reste = ou(montres);
        p.circle_filled(reste.center(), VISAGE / 2.0, ki_ui::theme::neutre());
        let mot = format!("+{}", qui.len() - montres);
        p.text(reste.center(), Align2::CENTER_CENTER, mot, FontId::proportional(texte::PETIT), c::TEXT());
    }
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    let r = if qui.is_empty() { r } else { r.on_hover_text(noms(qui)) };
    r.clicked()
}

/// « Kévin, Lina et Tom » ; au-delà de douze, on compte.
fn noms(qui: &[Personne]) -> String {
    const MAX: usize = 12;
    let mut noms: Vec<String> = qui.iter().take(MAX).map(|p| p.nom.clone()).collect();
    if qui.len() > MAX {
        noms.push(format!("{} autres", qui.len() - MAX));
    }
    match noms.pop() {
        Some(dernier) if !noms.is_empty() => format!("{} et {dernier}", noms.join(", ")),
        seul => seul.unwrap_or_default(),
    }
}

/// Un petit titre, et ce qu'il range dessous.
fn rubrique(ui: &mut Ui, titre: String, contenu: impl FnOnce(&mut Ui)) {
    ui.add_space(espace::L);
    ui.label(Texte::Libelle.riche(ui, titre));
    ui.add_space(espace::XS);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(espace::S, espace::S);
        contenu(ui);
    });
}

fn dessiner_resume(ui: &mut Ui, r: &Resume) -> Option<Geste> {
    let mut geste = None;
    let nombre = match r.presents.len() {
        1 => "1 personne en vocal".to_string(),
        n => format!("{n} personnes en vocal"),
    };
    rubrique(ui, nombre, |ui| {
        for (personne, secondes) in r.presents.iter().take(PRESENTS_MONTRES) {
            jeton(ui, &personne.nom, Some(&dates::duree(u64::from(*secondes))), Sense::hover(), VISAGE, |p, rond| {
                ui::paint_avatar(p, rond, &personne.nom, false, personne.photo.as_ref(), c::BG_BASE());
            });
        }
        if r.presents.len() > PRESENTS_MONTRES {
            let reste = &r.presents[PRESENTS_MONTRES..];
            let qui: Vec<Personne> = reste.iter().map(|(p, _)| p.clone()).collect();
            jeton(ui, &format!("et {} autres", reste.len()), None, Sense::hover(), 0.0, |_, _| {}).on_hover_text(noms(&qui));
        }
    });
    if !r.clips.is_empty() {
        let titre = if r.clips.len() == 1 { "1 clip".into() } else { format!("{} clips", r.clips.len()) };
        rubrique(ui, titre, |ui| {
            for clip in &r.clips {
                let reponse = jeton(ui, &clip.titre, Some(&clip.par), Sense::click(), VISAGE, |p, rond| {
                    p.circle_filled(rond.center(), rond.width() / 2.0, c::translucide(c::ACCENT(), 40));
                    icones::draw(p, rond.shrink(6.0), Icon::Play, c::ACCENT());
                });
                if reponse.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Regarder").clicked() {
                    geste = Some(Geste::Clip(clip.url.clone()));
                }
            }
        });
    }
    if !r.parties.is_empty() {
        rubrique(ui, bilan(&r.parties), |ui| {
            for partie in &r.parties {
                let teinte = match partie.gagne {
                    Some(true) => c::SPEAK(),
                    Some(false) => c::DANGER(),
                    None => c::TEXT_DIM(),
                };
                let score = (partie.manches != (0, 0)).then(|| format!("{}-{}", partie.manches.0, partie.manches.1));
                let r = jeton(ui, &partie.carte, score.as_deref(), Sense::hover(), 14.0, |p, rond| {
                    p.circle_filled(rond.center(), 4.0, teinte);
                });
                if !partie.joueurs.is_empty() {
                    r.on_hover_text(partie.joueurs.join("\n"));
                }
            }
        });
    }
    geste
}

/// « VALORANT · 3 parties, 2 gagnées ».
fn bilan(parties: &[Partie]) -> String {
    let n = parties.len();
    let gagnees = parties.iter().filter(|p| p.gagne == Some(true)).count();
    let s = |n: usize| if n > 1 { "s" } else { "" };
    match gagnees {
        0 => format!("VALORANT · {n} partie{}", s(n)),
        g => format!("VALORANT · {n} partie{}, {g} gagnée{}", s(n), s(g)),
    }
}

/// Une pastille du résumé : un rond peint (`large` points, 0 sans), un nom,
/// une précision. Le nom se coupe s'il ne tient pas.
fn jeton(
    ui: &mut Ui,
    nom: &str,
    precision: Option<&str>,
    sens: Sense,
    large: f32,
    rond: impl FnOnce(&egui::Painter, Rect),
) -> egui::Response {
    const HAUT: f32 = 34.0;
    let place = ui.max_rect().width();
    let police = FontId::proportional(texte::COURANT);
    let precision = precision.map(|t| ui.painter().layout_no_wrap(t.to_owned(), police.clone(), c::TEXT_DIM()));
    let reserve = large + 3.0 * espace::M + precision.as_ref().map_or(0.0, |g| g.size().x + espace::S);
    let mut tache = egui::text::LayoutJob::simple_singleline(nom.to_owned(), police, c::TEXT());
    tache.wrap = egui::text::TextWrapping::truncate_at_width((place - reserve).clamp(40.0, 280.0));
    let nom = ui.painter().layout_job(tache);
    let (rect, r) = ui.allocate_exact_size(vec2((reserve + nom.size().x).min(place), HAUT), sens);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fond = if sens.senses_click() && r.hovered() { c::BG_HOVER() } else { c::BG_BASE() };
        p.rect_filled(rect, CornerRadius::same(rayon::XL), fond);
        let place_du_rond = Rect::from_center_size(pos2(rect.left() + espace::XS + large / 2.0, rect.center().y), vec2(large, large));
        rond(p, place_du_rond);
        let x = place_du_rond.right() + espace::M;
        let fin = x + nom.size().x + espace::S;
        p.galley(pos2(x, rect.center().y - nom.size().y / 2.0), nom, c::TEXT());
        if let Some(g) = precision {
            p.galley(pos2(fin, rect.center().y - g.size().y / 2.0), g, c::TEXT_DIM());
        }
    }
    r
}

// --- Le formulaire ---

/// Ce qu'on remplit pour proposer une soirée, ou la changer.
pub struct Formulaire {
    pub jeu: String,
    pub jour: u8,
    pub heure: String,
    pub mot: String,
    /// L'heure d'une soirée qui existe, et comment le formulaire la montrait :
    /// tant qu'on n'y touche pas, elle ne bouge pas, même déjà passée.
    pub origine: Option<(u64, u8, String)>,
    /// Les jeux à proposer.
    pub jeux: Vec<String>,
    /// La soirée existe déjà : on la change, ou on l'annule.
    pub existe: bool,
    /// Pourquoi elle n'est pas partie.
    pub refus: Option<String>,
    /// Partie : on attend le serveur.
    pub envoye: bool,
    /// « Annuler la soirée » demande un second clic.
    pub confirmer: bool,
}

/// Ce que demande le formulaire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Demande {
    Envoyer { quand: u64, decalage_min: i32 },
    AnnulerLaSoiree,
    Fermer,
}

impl Formulaire {
    pub fn nouveau(jeu: &str, jeux: Vec<String>, maintenant: DateTime<Local>) -> Self {
        let (h, m) = dates::proposee(&maintenant);
        let jeu = jeu.chars().take(SOIREE_JEU_MAX).collect();
        let heure = dates::heure(h, m);
        Self { jeu, jour: 0, heure, mot: String::new(), origine: None, jeux, existe: false, refus: None, envoye: false, confirmer: false }
    }

    /// Repart d'une soirée qui existe.
    pub fn de(jeu: &str, mot: &str, quand: u64, jeux: Vec<String>, maintenant: DateTime<Local>) -> Self {
        let mut f = Self { mot: mot.into(), existe: true, ..Self::nouveau(jeu, jeux, maintenant) };
        let t = dates::ici(quand, &maintenant);
        // Commencée hier : aucun des jours proposés.
        let passee = if t.date_naive() == maintenant.date_naive() { 0 } else { u8::MAX };
        f.jour = dates::choix(&t, &maintenant).map_or(passee, |(jour, _)| jour);
        f.heure = dates::heure(t.hour(), t.minute());
        f.origine = Some((quand, f.jour, f.heure.clone()));
        f
    }

    /// L'instant choisi, ou ce qui ne va pas.
    fn quand(&self, maintenant: &DateTime<Local>) -> Result<DateTime<Local>, &'static str> {
        if let Some((quand, _, _)) = self.origine.as_ref().filter(|(_, jour, heure)| (*jour, heure) == (self.jour, &self.heure)) {
            return Ok(dates::ici(*quand, maintenant));
        }
        if self.jour == u8::MAX {
            return Err("Choisis un jour");
        }
        let hm = dates::lire_l_heure(&self.heure).ok_or("Écris l'heure comme « 21 h » ou « 21 h 30 »")?;
        let t = dates::instant(maintenant, self.jour, hm).ok_or("Cette heure n'existe pas ce jour-là")?;
        // Le temps de remplir la carte : le serveur en laisse autant.
        if t + chrono::Duration::minutes(4) < *maintenant {
            return Err("Cette heure est déjà passée");
        }
        Ok(t)
    }
}

/// Le formulaire, dans sa modale.
pub fn formulaire(ui: &mut Ui, f: &mut Formulaire, maintenant: DateTime<Local>) -> Option<Demande> {
    let mut demande = None;
    let large = ui.available_width();
    ui.spacing_mut().item_spacing.y = espace::S;
    ui::field_label(ui, "On joue à quoi ?");
    let champ = ui.add(ui::champ(&mut f.jeu, "Un jeu, ou ce que tu veux").char_limit(SOIREE_JEU_MAX).desired_width(large));
    if !f.existe && f.jeu.is_empty() && ui.memory(|m| m.focused().is_none()) {
        champ.request_focus();
    }
    // Ceux qui correspondent à ce qu'on tape ; plus rien une fois choisi.
    let cherche = f.jeu.trim().to_lowercase();
    let proposes: Vec<&String> =
        f.jeux.iter().filter(|j| j.to_lowercase().contains(&cherche) && j.to_lowercase() != cherche).take(6).collect();
    let mut choisi = None;
    if !proposes.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(espace::S, espace::S);
            for jeu in proposes {
                if ui::Bouton::new(jeu).show(ui).clicked() {
                    choisi = Some(jeu.clone());
                }
            }
        });
    }
    if let Some(jeu) = choisi {
        f.jeu = jeu;
    }

    ui.add_space(espace::M);
    ui::field_label(ui, "Quand ?");
    let jours = dates::jours(&maintenant);
    let choix: Vec<(u8, &str)> = jours.iter().map(|(n, nom)| (*n, nom.as_str())).collect();
    ui::pastilles(ui, &mut f.jour, &choix);
    ui.add_space(espace::XXS);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(espace::S, espace::S);
        ui.add(ui::champ(&mut f.heure, "21 h 30").char_limit(8).desired_width(78.0));
        let mut choisie = dates::lire_l_heure(&f.heure).map_or(u32::MAX, |(h, m)| h * 60 + m);
        let heures: Vec<(u32, String)> = (19..24).map(|h| (h * 60, dates::heure(h, 0))).collect();
        let heures: Vec<(u32, &str)> = heures.iter().map(|(m, t)| (*m, t.as_str())).collect();
        if ui::pastilles(ui, &mut choisie, &heures) {
            f.heure = dates::heure(choisie / 60, choisie % 60);
        }
    });
    let quand = f.quand(&maintenant);
    match &quand {
        Ok(t) => {
            let mut dit = dates::majuscule(&dates::quand(t, &maintenant));
            if dates::millis(t) < dates::millis(&maintenant) + JOUR {
                dit = format!("{dit}, {}", dates::dans(dates::millis(t), dates::millis(&maintenant)));
            }
            ui.label(Texte::Corps.riche_ton(ui, Ton::Accent, dit));
        }
        Err(e) => {
            ui.label(Texte::Corps.riche_ton(ui, Ton::Alerte, *e));
        }
    }

    ui.add_space(espace::M);
    ui::field_label(ui, "Un mot, si tu veux");
    ui.add(ui::champ(&mut f.mot, "Il manque deux personnes…").char_limit(SOIREE_MOT_MAX).desired_width(large));
    if let Some(refus) = &f.refus {
        ui::bandeau(ui, Ton::Alerte, &dates::majuscule(refus));
    }

    ui.add_space(espace::L);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(espace::M, espace::S);
        let pret = quand.is_ok() && !f.jeu.trim().is_empty() && !f.envoye;
        let mot = if f.existe { "Enregistrer" } else { "Proposer" };
        let envoyer = ui.add_enabled_ui(pret, |ui| {
            let bouton = ui::Bouton::new(mot).en_charge(f.envoye);
            // Éteint, le vert plein rend son mot illisible.
            let bouton = if pret { bouton.principal() } else { bouton };
            bouton.show(ui).clicked()
        });
        let envoyer = envoyer.inner;
        if let (true, Ok(t)) = (envoyer, &quand) {
            demande = Some(Demande::Envoyer { quand: dates::millis(t), decalage_min: dates::decalage(t) });
        }
        if ui::Bouton::new("Fermer").show(ui).clicked() {
            demande = Some(Demande::Fermer);
        }
        if f.existe {
            let mot = if f.confirmer { "Oui, annuler la soirée" } else { "Annuler la soirée…" };
            if ui::Bouton::new(mot).teinte(Ton::Danger).show(ui).clicked() {
                if f.confirmer {
                    demande = Some(Demande::AnnulerLaSoiree);
                }
                f.confirmer = true;
            }
        }
    });
    demande
}

// --- Le rappel ---

/// Ce qu'un rappel dit : une phrase, pour le panneau et l'affichage en jeu.
pub fn phrase_du_rappel(jeu: &str, quand: u64, motif: MotifSoiree, maintenant: DateTime<Local>) -> String {
    let t = dates::ici(quand, &maintenant);
    match motif {
        MotifSoiree::Bientot => format!("{jeu} {}", dates::dans(quand, dates::millis(&maintenant))),
        MotifSoiree::Maintenant => format!("{jeu} : c'est l'heure !"),
        MotifSoiree::Annulee => format!("{jeu} : la soirée est annulée"),
        MotifSoiree::Deplacee | MotifSoiree::Inconnu => format!("{jeu}, c'est {}", dates::quand(&t, &maintenant)),
    }
}

/// Le panneau d'un rappel ; rend `Some(true)` pour aller au salon, `Some(false)`
/// pour le ranger.
pub fn rappel(ui: &mut Ui, phrase: &str, salon: &str, annulee: bool) -> Option<bool> {
    let mut choix = None;
    let teinte: Color32 = if annulee { c::BORDER_STRONG() } else { c::translucide(c::ACCENT(), 150) };
    egui::Frame::NONE
        .fill(c::BG_RAISED())
        .stroke(Stroke::new(1.0_f32, teinte))
        .shadow(ki_ui::jetons::ombre::MENU())
        .corner_radius(CornerRadius::same(rayon::XL))
        .inner_margin(marge::egale(espace::L))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = espace::L;
                let (rond, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                let encre = if annulee { c::TEXT_DIM() } else { c::ACCENT() };
                ui.painter().circle_filled(rond.center(), 18.0, c::translucide(encre, 40));
                icones::draw(ui.painter(), rond.shrink(8.0), Icon::Calendrier, encre);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = espace::XXS;
                    ki_ui::emoji::label_avec(ui, Texte::TitreSection.riche(ui, phrase), |l| l.wrap());
                    ui.label(Texte::Libelle.riche(ui, format!("Soirée prévue dans #{salon}")));
                    ui.add_space(espace::S);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = espace::M;
                        if ui::Bouton::new("Voir").principal().show(ui).clicked() {
                            choix = Some(true);
                        }
                        if ui::Bouton::new("Fermer").show(ui).clicked() {
                            choix = Some(false);
                        }
                    });
                });
            });
        });
    choix
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn personnes(n: usize) -> Vec<Personne> {
        (0..n).map(|i| Personne { nom: format!("Joueur {i}"), photo: None }).collect()
    }

    fn le(jour: u32, h: u32, m: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2027, 1, jour, h, m, 0).unwrap()
    }

    #[test]
    fn les_noms_se_comptent_au_dela_de_douze() {
        assert_eq!(noms(&personnes(1)), "Joueur 0");
        assert_eq!(noms(&personnes(3)), "Joueur 0, Joueur 1 et Joueur 2");
        assert!(noms(&personnes(20)).ends_with("Joueur 11 et 8 autres"));
    }

    #[test]
    fn un_rappel_se_lit_sans_son_salon() {
        let (maintenant, quand) = (le(1, 20, 45), dates::millis(&le(1, 21, 0)));
        let dit = |motif| phrase_du_rappel("Essai", quand, motif, maintenant);
        assert_eq!(dit(MotifSoiree::Bientot), "Essai dans 15 min");
        assert_eq!(dit(MotifSoiree::Maintenant), "Essai : c'est l'heure !");
        assert_eq!(dit(MotifSoiree::Deplacee), "Essai, c'est ce soir à 21 h");
        assert_eq!(dit(MotifSoiree::Annulee), "Essai : la soirée est annulée");
    }

    #[test]
    fn le_formulaire_dit_ce_qui_ne_va_pas() {
        let maintenant = le(1, 19, 0);
        let mut f = Formulaire::nouveau("", vec![], maintenant);
        assert_eq!(f.quand(&maintenant), Ok(le(1, 21, 0)));
        f.heure = "ce soir".into();
        assert!(f.quand(&maintenant).unwrap_err().contains("21 h 30"));
        f.heure = "18".into();
        assert!(f.quand(&maintenant).unwrap_err().contains("passée"));
        f.heure = "18 h 58".into();
        assert!(f.quand(&maintenant).is_ok(), "à peine passée, elle va encore");
        // Changer une soirée repart de son jour et de son heure.
        let f = Formulaire::de("Essai", "venez", dates::millis(&le(4, 20, 30)), vec![], maintenant);
        assert_eq!((f.jour, f.heure.as_str(), f.existe), (3, "20 h 30", true));
        assert_eq!(f.quand(&maintenant), Ok(le(4, 20, 30)));
    }

    /// Corriger le mot d'une soirée commencée ne la déplace pas.
    #[test]
    fn changer_le_mot_ne_deplace_pas_la_soiree() {
        let debut = le(1, 21, 0);
        let de = |maintenant| Formulaire::de("Essai", "", dates::millis(&debut), vec![], maintenant);
        let mut f = de(le(1, 22, 15));
        assert_eq!((f.jour, f.heure.as_str()), (0, "21 h"));
        assert_eq!(f.quand(&le(1, 22, 15)), Ok(debut));
        f.heure = "23 h".into();
        assert_eq!(f.quand(&le(1, 22, 15)), Ok(le(1, 23, 0)), "on peut encore la décaler");
        // Minuit passé, son jour n'est plus à choisir.
        let mut f = de(le(2, 0, 30));
        assert_eq!(f.quand(&le(2, 0, 30)), Ok(debut));
        f.heure = "1 h".into();
        assert!(f.quand(&le(2, 0, 30)).unwrap_err().contains("jour"));
        f.jour = 0;
        assert_eq!(f.quand(&le(2, 0, 30)), Ok(le(2, 1, 0)));
    }

    #[test]
    fn le_bilan_s_accorde() {
        let p = |gagne| Partie { carte: "Ascent".into(), manches: (13, 7), gagne, joueurs: vec![] };
        assert_eq!(bilan(&[p(None)]), "VALORANT · 1 partie");
        assert_eq!(bilan(&[p(Some(true)), p(Some(false)), p(Some(true))]), "VALORANT · 3 parties, 2 gagnées");
    }
}
