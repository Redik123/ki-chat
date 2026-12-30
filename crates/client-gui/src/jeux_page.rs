//! La page « Jeux », à la place du chat : la bibliothèque du groupe, la fiche
//! d'un jeu, et la partie de mon salon vocal.
//!
//! Elle ne connaît aucun jeu : tout ce qu'elle montre vient de la liste. Un
//! jeu ajouté là-bas s'affiche ici sans rien changer au code, avec ou sans
//! image, qu'il soit seul ou qu'il y en ait quarante.
//!
//! Elle dessine un état qu'on lui prépare ([`Vue`]) et rend ce qu'on lui
//! demande ([`Action`]) ; elle ne télécharge rien, ne lance rien. Le banc
//! (`examples/banc_jeux.rs`) la montre ainsi dans tous ses états, sans serveur.

use std::sync::Arc;

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, FontId, Galley, Painter, Rect, Sense, Stroke, Ui, Vec2,
};
use ki_modules::jeux::Jeu;
use ki_ui::composants::{self as ui, Taille, Ton};
use ki_ui::flex::Flex;
use ki_ui::icones::{self, Icon};
use ki_ui::jetons::{couleur as c, espace, police, rayon, texte};
use ki_ui::typo::Texte;

use ki_protocol::ChannelId;

use crate::parties::Acces;

/// En dessous, une page étroite : la partie et les fiches s'empilent.
const ETROITE: f32 = 560.0;
/// À partir d'ici, l'image d'une fiche a son texte à côté d'elle.
const COTE_A_COTE: f32 = 720.0;
/// La largeur d'une vignette : jamais moins, jamais plus.
const VIGNETTE_MIN: f32 = 212.0;
const VIGNETTE_MAX: f32 = 470.0;
/// Le texte sous l'image d'une vignette : le nom, deux lignes de phrase, l'état.
const VIGNETTE_TEXTE: f32 = 112.0;
/// En dessous de ce nombre de jeux, on les voit tous : rien à chercher.
const DE_QUOI_CHERCHER: usize = 9;
/// Au-delà, une ligne de texte se perd.
const LECTURE: f32 = 680.0;

/// Où en est un jeu sur ce PC.
#[derive(Clone, Debug, PartialEq)]
pub enum Etat {
    AInstaller,
    Installe,
    /// Installé, et une nouvelle version l'attend.
    MiseAJour,
    EnAttente,
    /// `part` : ce qui est fait, de 0 à 1, quand ça se mesure.
    EnCours { quoi: &'static str, part: Option<f32> },
}

/// Un jeu de la bibliothèque.
#[derive(Clone)]
pub struct Case {
    pub jeu: Arc<Jeu>,
    pub etat: Etat,
    /// La version installée, et la place qu'elle prend.
    pub installee: Option<(String, u64)>,
    /// Encore dans la liste.
    pub propose: bool,
    /// J'y joue en ce moment.
    pub ouvert: bool,
    /// Pourquoi il ne s'est pas installé.
    pub echec: Option<String>,
    pub vignette: Option<egui::TextureHandle>,
    pub grande: Option<egui::TextureHandle>,
}

impl Case {
    fn occupee(&self) -> bool {
        matches!(self.etat, Etat::EnAttente | Etat::EnCours { .. })
    }
}

/// Un joueur de la partie.
#[derive(Clone)]
pub struct Personne {
    pub nom: String,
    pub photo: Option<egui::TextureHandle>,
}

/// Le salon vocal de la partie, et moi.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Vocal {
    /// J'y suis.
    DejaLa,
    /// Je peux y entrer ; `quitte` : le salon où je suis, que ça me fait
    /// quitter.
    Aussi { nom: String, quitte: Option<String> },
    /// Je ne peux pas y entrer, ou je ne le vois pas.
    Interdit,
}

/// Une partie que je connais : celle de mon salon, ou celle d'une fiche.
#[derive(Clone)]
pub struct Partie {
    pub id: u64,
    pub jeu: String,
    /// Le nom du jeu, si ma liste le connaît.
    pub nom: Option<String>,
    pub hote: Personne,
    pub dedans: Vec<Personne>,
    pub places: u8,
    pub acces: Acces,
    /// Le poids du jeu, quand il me manque.
    pub poids: u64,
    /// Ce que j'ai demandé n'est pas encore fait : le serveur n'a pas répondu,
    /// ou le jeu s'installe avant de rejoindre.
    pub en_route: bool,
    /// Le jeu s'installe : quoi, et où il en est.
    pub avance: Option<(&'static str, Option<f32>)>,
    pub vocal: Vocal,
    /// J'en suis : je peux y inviter d'autres.
    pub j_en_suis: bool,
    /// Je peux la fermer : c'est la mienne, ou je modère.
    pub fermable: bool,
}

/// Pourquoi il n'y a rien à montrer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Vide {
    PasOuverte,
    Attente,
    Aucun,
    Echec(String),
}

/// Tout ce que la page montre.
#[derive(Clone)]
pub struct Vue {
    pub jeux: Vec<Case>,
    pub vide: Vide,
    /// La liste montrée est celle d'avant : la dernière lecture a échoué.
    pub souci: Option<String>,
    pub lecture_en_cours: bool,
    /// Celle de mon salon d'abord, puis celles où une fiche m'invite.
    pub parties: Vec<Partie>,
    /// Où je peux poster une invitation, le meilleur choix en tête.
    pub salons: Vec<(ChannelId, String)>,
    /// Une invitation vient d'y partir : la partie, et le salon.
    pub invites: Vec<(u64, ChannelId)>,
    /// Poster l'invitation dès que la partie s'ouvre.
    pub inviter_en_ouvrant: bool,
    /// Pourquoi on ne peut pas ouvrir de partie dans son salon : une phrase.
    pub empechement: Option<&'static str>,
    /// Le jeu ouvert, lancé d'ici.
    pub jeu_ouvert: Option<String>,
    /// Un jeu vient de s'arrêter tout seul : ce qui s'est passé, en une phrase.
    pub arrete: Option<String>,
    /// La partie où l'on jouait à ce moment-là.
    pub arrete_dans: Option<u64>,
    /// Une phrase du serveur, ou d'ici : pourquoi ça n'a pas marché.
    pub refus: Option<String>,
    pub maj_auto: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Fermer,
    /// Relire la liste.
    Actualiser,
    /// Cette image se voit, et elle n'est pas là.
    Image { jeu: String, grande: bool },
    Installer(String),
    Annuler(String),
    Desinstaller(String),
    OublierEchec(String),
    JouerSeul(String),
    JouerAvecLeSalon(String),
    /// Rejoindre cette partie, en installant le jeu s'il le faut ; et son
    /// salon vocal, si on le veut.
    Rejoindre { partie: u64, vocal: bool },
    /// Rouvrir mon jeu dans la partie que j'héberge.
    Relancer(u64),
    FermerLaPartie(u64),
    /// Poster une invitation dans ce salon textuel.
    Inviter { partie: u64, salon: ChannelId },
    InviterEnOuvrant(bool),
    /// Rouvrir le jeu qui s'est arrêté tout seul.
    Reprendre,
    OublierLArret,
    OublierLeRefus,
    MajAuto(bool),
}

/// Fermer une partie, ici comme au clic droit de sa fiche : un clic, ce que ça
/// fait, un second clic.
pub const FERMER_LA_PARTIE: &str = "Fermer la partie";
pub const FERMER_POUR_TOUS: &str = "Fermer pour tous";
pub const FERMER_ARRETE: &str = "La partie s'arrêtera pour tout le monde";

/// Un geste qui se confirme d'un second clic.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Confirmer {
    Desinstaller(String),
    FermerLaPartie(u64),
}

/// L'état de la page elle-même.
#[derive(Default)]
pub struct PageJeux {
    pub ouverte: bool,
    /// Le jeu dont la fiche est ouverte.
    fiche: Option<String>,
    recherche: String,
    confirmer: Option<Confirmer>,
}

/// Un poids, tel qu'on le lit.
pub fn poids(octets: u64) -> String {
    let mo = octets as f64 / (1024.0 * 1024.0);
    if mo >= 1000.0 {
        format!("{:.1} Go", mo / 1024.0).replace('.', ",")
    } else {
        format!("{} Mo", (mo.round() as u64).max(1))
    }
}

fn joueurs((min, max): (u8, u8)) -> String {
    match (min, max) {
        (1, 1) => "1 joueur".into(),
        (a, b) if a == b => format!("{a} joueurs"),
        (a, b) => format!("{a} à {b} joueurs"),
    }
}

/// Une ou deux lettres pour un jeu sans image : celles de ses mots à
/// majuscule.
fn initiales(nom: &str) -> String {
    let debut = |mot: &str| mot.chars().find(|c| c.is_alphanumeric());
    let majuscules: String =
        nom.split_whitespace().filter_map(debut).filter(|c| c.is_uppercase() || c.is_numeric()).take(2).collect();
    if majuscules.is_empty() {
        nom.split_whitespace().find_map(debut).map_or("?".into(), |c| c.to_uppercase().to_string())
    } else {
        majuscules
    }
}

/// Sans les accents ni les majuscules : « ete » trouve « Été ».
pub fn simplifie(texte: &str) -> String {
    texte
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

/// Un texte mis en page sur `lignes` lignes au plus, fini par « … » s'il en
/// demande davantage.
fn borne(ui: &Ui, contenu: &str, police: FontId, couleur: Color32, largeur: f32, lignes: usize) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::simple(contenu.to_owned(), police, couleur, largeur);
    job.wrap.max_rows = lignes;
    ui.fonts_mut(|f| f.layout_job(job))
}

/// L'image d'un jeu, dans `rect`. Sans image, ou en l'attendant : ses
/// initiales, sur un fond de sa couleur à lui.
pub fn peindre_image(ui: &Ui, rect: Rect, id: &str, nom: &str, image: Option<&egui::TextureHandle>, coins: CornerRadius) {
    if let Some(image) = image {
        egui::Image::new(image).uv(couvrir(image.size_vec2(), rect.size())).corner_radius(coins).paint_at(ui, rect);
        return;
    }
    let teinte = c::d_insigne(id);
    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    p.rect_filled(rect, coins, c::melanger(c::BG_DEEP(), teinte, 0.17));
    let rond = rect.height() * 0.72;
    ui::glow(&p, rect.center(), rond, c::translucide(teinte, 46));
    p.circle_stroke(rect.center(), rect.height() * 0.33, Stroke::new(1.0_f32, c::translucide(teinte, 70)));
    let police = police::moyenne(ui.ctx(), rect.height() * 0.26);
    p.text(rect.center(), Align2::CENTER_CENTER, initiales(nom), police, ki_ui::theme::appuyer(teinte, 0.25));
}

/// La part d'une image qui remplit un cadre sans la déformer.
fn couvrir(image: Vec2, cadre: Vec2) -> Rect {
    let entiere = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    if image.x <= 0.0 || image.y <= 0.0 || cadre.x <= 0.0 || cadre.y <= 0.0 {
        return entiere;
    }
    let (ri, rc) = (image.x / image.y, cadre.x / cadre.y);
    let garde = if ri > rc { vec2(rc / ri, 1.0) } else { vec2(1.0, ri / rc) };
    Rect::from_center_size(entiere.center(), garde)
}

/// Une petite icône et son mot, au pinceau ; rend le bord droit.
fn mention(p: &Painter, gauche: egui::Pos2, icone: Icon, mot: &str, couleur: Color32) -> f32 {
    let cote = 13.0;
    icones::draw(p, Rect::from_center_size(pos2(gauche.x + cote / 2.0, gauche.y), Vec2::splat(cote)), icone, couleur);
    p.text(pos2(gauche.x + cote + espace::XS, gauche.y), Align2::LEFT_CENTER, mot, FontId::proportional(texte::PETIT), couleur)
        .right()
}

impl PageJeux {
    /// Ouvre la page ; sur la fiche d'un jeu, s'il y en a un à montrer.
    pub fn ouvrir(&mut self, fiche: Option<String>) {
        self.ouverte = true;
        self.fiche = fiche;
        self.confirmer = None;
    }

    pub fn fermer(&mut self) {
        self.ouverte = false;
        self.confirmer = None;
    }

    /// Échap : d'une fiche à la bibliothèque. Faux s'il n'y a plus qu'à fermer
    /// la page. `jeux` : combien elle en montre — d'un seul, la fiche est la
    /// bibliothèque.
    pub fn echap(&mut self, jeux: usize) -> bool {
        self.confirmer = None;
        self.fiche.take().is_some() && jeux > 1
    }

    /// La page entière, dans toute la place qu'on lui donne.
    pub fn show(&mut self, ui: &mut Ui, vue: &Vue) -> Vec<Action> {
        let mut actions = Vec::new();
        self.en_tete(ui, vue, &mut actions);
        ui.add_space(espace::L);
        // Une bibliothèque d'un seul jeu, c'est sa fiche.
        let seule = vue.jeux.len() == 1;
        let ouverte = match &self.fiche {
            _ if seule => vue.jeux.first(),
            Some(id) => vue.jeux.iter().find(|j| j.jeu.id == *id),
            None => None,
        };
        let defilement = ouverte.map_or("jeux", |c| c.jeu.id.as_str());
        egui::ScrollArea::vertical().id_salt(("jeux_page", defilement)).auto_shrink([false, false]).show(ui, |ui| {
            // La barre de défilement ne touche pas les vignettes.
            ui.set_width((ui.available_width() - espace::XS).max(0.0));
            self.avis(ui, vue, &mut actions);
            for partie in &vue.parties {
                ui.push_id(("partie", partie.id), |ui| self.partie(ui, vue, partie, &mut actions));
                ui.add_space(espace::M);
            }
            if !vue.parties.is_empty() {
                ui.add_space(espace::M);
            }
            match ouverte {
                Some(case) => self.fiche(ui, vue, case, seule, &mut actions),
                None if vue.jeux.is_empty() => rien(ui, &vue.vide, &mut actions),
                None => self.bibliotheque(ui, vue, &mut actions),
            }
            if !vue.jeux.is_empty() {
                pied(ui, vue, &mut actions);
            }
        });
        actions
    }

    fn en_tete(&mut self, ui: &mut Ui, vue: &Vue, actions: &mut Vec<Action>) {
        let serree = ui.available_width() < ETROITE;
        ui.horizontal(|ui| {
            ui.label(Texte::TitrePage.riche(ui, "Jeux"));
            if vue.jeux.len() > 1 && !serree {
                ui::hint(ui, format!("{} jeux", vue.jeux.len()));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui::Bouton::new("Fermer").icone(Icon::Close).bulle("retour au chat (Échap)").show(ui).clicked() {
                    actions.push(Action::Fermer);
                }
                // Sans liste à lire, rien à actualiser.
                if vue.vide == Vide::PasOuverte && vue.jeux.is_empty() {
                    return;
                }
                let bouton = if serree {
                    ui::Bouton::icone_seule(Icon::Refresh).bulle("Actualiser la liste des jeux")
                } else {
                    ui::Bouton::new("Actualiser").icone(Icon::Refresh).bulle("cherche de nouveaux jeux et des mises à jour")
                };
                if bouton.en_charge(vue.lecture_en_cours).show(ui).clicked() {
                    actions.push(Action::Actualiser);
                }
            });
        });
    }

    /// Ce qui vient de mal se passer, en haut de la page.
    fn avis(&mut self, ui: &mut Ui, vue: &Vue, actions: &mut Vec<Action>) {
        let relancer = a_relancer(vue.arrete_dans, &vue.parties);
        if let Some(phrase) = &vue.arrete {
            ui::encart(ui, c::WARN(), |ui| {
                Flex::ligne().ecart(espace::M).show(ui, "jeu_arrete", |f| {
                    f.ui(|ui| ui::glyph(ui, Icon::Warning, 16.0, c::WARN()));
                    f.grandit(|ui| {
                        ui.add(egui::Label::new(Texte::Corps.riche(ui, format!("{phrase}."))).wrap());
                    });
                    if relancer {
                        f.ui(|ui| {
                            if ui::Bouton::new("Relancer").icone(Icon::Refresh).show(ui).clicked() {
                                actions.push(Action::Reprendre);
                            }
                        });
                    }
                    f.ui(|ui| {
                        if ui::Bouton::icone_seule(Icon::Close).cote(22.0).bulle("Masquer").show(ui).clicked() {
                            actions.push(Action::OublierLArret);
                        }
                    });
                });
            });
            ui.add_space(espace::L);
        }
        if let Some(refus) = &vue.refus {
            if ui::bandeau_fermable(ui, Ton::Alerte, &majuscule(refus)) {
                actions.push(Action::OublierLeRefus);
            }
            ui.add_space(espace::L);
        }
        if let Some(souci) = &vue.souci {
            ui::hint(ui, format!("La liste des jeux n'est peut-être plus à jour : {souci}."));
            ui.add_space(espace::M);
        }
    }

    /// Une partie que je peux rejoindre, ou dont je suis.
    fn partie(&mut self, ui: &mut Ui, vue: &Vue, partie: &Partie, actions: &mut Vec<Action>) {
        let jeu = partie.nom.clone().unwrap_or_else(|| "un jeu".into());
        let mienne = matches!(partie.acces, Acces::Mienne { .. });
        let titre = if mienne { format!("Ta partie de {jeu}") } else { format!("{} joue à {jeu}", partie.hote.nom) };
        let n = partie.dedans.len();
        // « Ta partie de… » : le titre l'a déjà dit.
        let etat = etat_en_mots(partie).filter(|_| n == 0 || partie.acces != Acces::Mienne { relancer: false });
        let phrase = match etat {
            Some(etat) if n > 0 => format!("{} · {}", compte(partie), minuscule(&etat)),
            Some(etat) => etat,
            None => compte(partie),
        };
        // À la place de la phrase, pour que le bouton ne bouge pas sous la
        // souris.
        let phrase = if self.confirmer == Some(Confirmer::FermerLaPartie(partie.id)) { FERMER_ARRETE.into() } else { phrase };
        let vive = a_rejoindre(partie);
        let couleur = if vive { c::ACCENT() } else { c::TEXT_DIM() };
        // « Mettre à jour et rejoindre » et « Fermer la partie » côte à côte ne
        // laisseraient rien au titre.
        let charge = partie.fermable && matches!(partie.acces, Acces::AInstaller | Acces::AMettreAJour);
        let etroite = ui.available_width() < if charge { ETROITE + 200.0 } else { ETROITE };
        ui::encart(ui, couleur, |ui| {
            ui.set_width(ui.available_width());
            let texte = |ui: &mut Ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = espace::XXS;
                    ki_ui::emoji::label_avec(ui, Texte::TitreSection.riche(ui, &titre), |l| l.wrap());
                    ki_ui::emoji::label_avec(ui, Texte::Libelle.riche(ui, &phrase), |l| l.wrap());
                    if n > 0 {
                        ui.add_space(espace::S);
                        visages(ui, &partie.dedans);
                    }
                });
            };
            if etroite {
                texte(ui);
                ui.add_space(espace::M);
                ui.horizontal_wrapped(|ui| self.gestes_de_partie(ui, partie, actions));
                inviter(ui, vue, partie, actions);
            } else {
                Flex::ligne().ecart(espace::L).show(ui, "partie_du_salon", |f| {
                    f.grandit(texte);
                    f.ui(|ui| ui.horizontal(|ui| self.gestes_de_partie(ui, partie, actions)));
                });
                inviter(ui, vue, partie, actions);
            }
        });
    }

    fn gestes_de_partie(&mut self, ui: &mut Ui, partie: &Partie, actions: &mut Vec<Action>) {
        if let Some(vocal) = boutons_rejoindre(ui, partie) {
            actions.push(Action::Rejoindre { partie: partie.id, vocal });
        }
        if matches!(partie.acces, Acces::HoteArrive | Acces::Verification) {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
            ui::spinner(ui.painter(), rect.center(), 8.0, ui.input(|i| i.time), c::TEXT_DIM());
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        }
        if partie.acces == (Acces::Mienne { relancer: true }) {
            let bouton = ui::Bouton::new("Relancer").icone(Icon::Play).principal().en_charge(partie.en_route);
            if bouton.show(ui).clicked() {
                actions.push(Action::Relancer(partie.id));
            }
        }
        if !partie.fermable {
            return;
        }
        // Fermer coupe tout le monde : quand il y a du monde, ou que c'est la
        // partie d'un autre, on demande.
        let sur = self.confirmer == Some(Confirmer::FermerLaPartie(partie.id));
        let bouton = if sur {
            ui::Bouton::new(FERMER_POUR_TOUS).icone(Icon::Close).teinte(Ton::Danger)
        } else {
            ui::Bouton::new(FERMER_LA_PARTIE).icone(Icon::Close)
        };
        let bouton = bouton.show(ui);
        if bouton.clicked() {
            if sur || (matches!(partie.acces, Acces::Mienne { .. }) && partie.dedans.len() < 2) {
                self.confirmer = None;
                actions.push(Action::FermerLaPartie(partie.id));
            } else {
                self.confirmer = Some(Confirmer::FermerLaPartie(partie.id));
            }
        } else if sur && bouton.clicked_elsewhere() {
            self.confirmer = None;
        }
    }

    // --- La bibliothèque ---

    fn bibliotheque(&mut self, ui: &mut Ui, vue: &Vue, actions: &mut Vec<Action>) {
        if vue.jeux.len() >= DE_QUOI_CHERCHER {
            let largeur = ui.available_width().min(320.0);
            ui.add(ui::champ(&mut self.recherche, "Chercher un jeu").desired_width(largeur));
            ui.add_space(espace::L);
        } else {
            self.recherche.clear();
        }
        let cherche = simplifie(self.recherche.trim());
        let vus: Vec<&Case> = vue
            .jeux
            .iter()
            .filter(|c| cherche.is_empty() || simplifie(&format!("{} {}", c.jeu.nom, c.jeu.phrase)).contains(&cherche))
            .collect();
        if vus.is_empty() {
            ui::hint(ui, format!("Aucun jeu ne correspond à « {} ».", self.recherche.trim()));
            ui.add_space(espace::XL);
            return;
        }
        // Le nombre de colonnes se compte sur tous les jeux : chercher ne
        // change pas la taille des vignettes.
        let ecart = espace::L;
        let largeur = ui.available_width();
        let colonnes = ui::colonnes_de_grille(largeur, VIGNETTE_MIN, ecart, vue.jeux.len());
        let cote = ((largeur - ecart * (colonnes as f32 - 1.0)) / colonnes as f32).floor().min(VIGNETTE_MAX);
        let taille = vec2(cote, (cote * 9.0 / 16.0).round() + VIGNETTE_TEXTE);
        for rangee in vus.chunks(colonnes) {
            let (bande, _) = ui.allocate_exact_size(vec2(largeur, taille.y), Sense::hover());
            // Hors de vue, une rangée ne dessine rien et ne demande pas ses
            // images.
            if ui.is_rect_visible(bande) {
                for (i, case) in rangee.iter().enumerate() {
                    let coin = bande.min + vec2(i as f32 * (cote + ecart), 0.0);
                    let ici = vue.parties.iter().any(|p| p.jeu == case.jeu.id && p.vocal == Vocal::DejaLa);
                    if vignette(ui, Rect::from_min_size(coin, taille), case, ici, actions) {
                        self.fiche = Some(case.jeu.id.clone());
                    }
                }
            }
            ui.add_space(ecart - ui.spacing().item_spacing.y);
        }
    }

    // --- La fiche d'un jeu ---

    fn fiche(&mut self, ui: &mut Ui, vue: &Vue, case: &Case, seule: bool, actions: &mut Vec<Action>) {
        let jeu = &*case.jeu;
        if !seule {
            if ui::Bouton::new("Tous les jeux").icone(Icon::ChevronLeft).taille(Taille::S).show(ui).clicked() {
                self.fiche = None;
                self.confirmer = None;
            }
            ui.add_space(espace::M);
        }
        if jeu.image.is_some() && case.grande.is_none() {
            actions.push(Action::Image { jeu: jeu.id.clone(), grande: true });
        }
        let largeur = ui.available_width();
        // En attendant la grande, la vignette.
        let image = case.grande.as_ref().or(case.vignette.as_ref());
        let montrer = |ui: &mut Ui, cote: f32, place: f32| {
            let (rect, _) = ui.allocate_exact_size(vec2(cote, (cote * 9.0 / 16.0).min(place).round()), Sense::hover());
            if ui.is_rect_visible(rect) {
                peindre_image(ui, rect, &jeu.id, &jeu.nom, image, CornerRadius::same(rayon::XL));
            }
        };
        if largeur >= COTE_A_COTE {
            let cote = (largeur * 0.56).min(620.0).round();
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = espace::XXL;
                montrer(ui, cote, f32::INFINITY);
                ui.vertical(|ui| self.presentation(ui, vue, case, actions));
            });
        } else {
            // Pas plus de la moitié de ce qui se voit : le nom et de quoi jouer
            // tiennent dessous sans rien faire défiler.
            let place = (ui.clip_rect().height() * 0.5).max(160.0);
            montrer(ui, largeur, place);
            ui.add_space(espace::L);
            self.presentation(ui, vue, case, actions);
        }
        ui.add_space(espace::XXL);
        ui.scope(|ui| {
            ui.set_max_width(LECTURE.min(ui.available_width()));
            for paragraphe in &jeu.description {
                ui.add(egui::Label::new(Texte::Corps.riche(ui, paragraphe)).wrap());
                ui.add_space(espace::M);
            }
            if !jeu.nouveautes.is_empty() {
                ui.add_space(espace::M);
                ui.label(Texte::TitreSection.riche(ui, format!("Nouveau dans la version {}", jeu.version)));
                ui.add_space(espace::S);
                for nouveaute in &jeu.nouveautes {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = espace::M;
                        ui.label(Texte::Corps.riche_ton(ui, Ton::Pale, "•"));
                        ui.add(egui::Label::new(Texte::Corps.riche(ui, nouveaute)).wrap());
                    });
                    ui.add_space(espace::XXS);
                }
            }
        });
        if let Some((version, place)) = &case.installee {
            ui.add_space(espace::XL);
            ui::hairline(ui);
            ui.add_space(espace::M);
            self.sur_ce_pc(ui, case, version, *place, actions);
        }
    }

    /// À côté de l'image : le nom, la phrase, et de quoi jouer.
    fn presentation(&mut self, ui: &mut Ui, vue: &Vue, case: &Case, actions: &mut Vec<Action>) {
        let jeu = &*case.jeu;
        // Celui de la rangée, avec l'image, est bien plus large.
        ui.spacing_mut().item_spacing.x = espace::M;
        ui.add(egui::Label::new(Texte::TitrePage.riche(ui, &jeu.nom)).wrap());
        if !jeu.phrase.is_empty() {
            ui.add_space(espace::XXS);
            ui.add(egui::Label::new(Texte::Corps.riche_ton(ui, Ton::Discret, &jeu.phrase)).wrap());
        }
        ui.add_space(espace::M);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = espace::S;
            ui::glyph(ui, Icon::Membres, 14.0, c::TEXT_FAINT());
            ui.label(Texte::Libelle.riche(ui, joueurs(jeu.joueurs)));
        });
        ui.add_space(espace::L);
        self.de_quoi_jouer(ui, vue, case, actions);
    }

    fn de_quoi_jouer(&mut self, ui: &mut Ui, vue: &Vue, case: &Case, actions: &mut Vec<Action>) {
        let jeu = &*case.jeu;
        // Dans une page étroite, d'un bord à l'autre, comme l'image.
        let largeur = Some(ui.available_width()).filter(|l| *l < 460.0).unwrap_or(340.0);
        let bouton = |mot, icone| ui::Bouton::new(mot).icone(icone).taille(Taille::L).largeur(largeur);
        if let Some(echec) = &case.echec {
            ui.scope(|ui| {
                ui.set_max_width(largeur.max(300.0));
                if ui::bandeau_fermable(ui, Ton::Danger, &format!("Ça n'a pas marché : {echec}.")) {
                    actions.push(Action::OublierEchec(jeu.id.clone()));
                }
            });
            ui.add_space(espace::M);
        }
        match &case.etat {
            Etat::EnAttente | Etat::EnCours { .. } => {
                let (quoi, part) = match &case.etat {
                    Etat::EnCours { quoi, part } => (*quoi, *part),
                    _ => ("En attente, un autre jeu passe d'abord", None),
                };
                let combien = part.map_or(String::new(), |p| format!(" · {} %", (p * 100.0).floor()));
                ui.label(Texte::Corps.riche(ui, format!("{quoi}{combien}")));
                ui.add_space(espace::XS);
                ui::meter(ui, part.unwrap_or(0.0), vec2(largeur, 8.0), c::ACCENT());
                ui.add_space(espace::M);
                if ui::Bouton::new("Annuler").show(ui).clicked() {
                    actions.push(Action::Annuler(jeu.id.clone()));
                }
                return;
            }
            Etat::AInstaller => {
                let mot = format!("Installer · {}", poids(jeu.taille));
                if bouton(&mot, Icon::Download).principal().show(ui).clicked() {
                    actions.push(Action::Installer(jeu.id.clone()));
                }
                return;
            }
            Etat::Installe | Etat::MiseAJour => {}
        }
        if case.ouvert {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = espace::S;
                ui::glyph(ui, Icon::Play, 14.0, c::ACCENT());
                ui.label(Texte::Corps.riche_ton(ui, Ton::Accent, "Le jeu est ouvert"));
            });
            return;
        }
        let autre = vue.jeu_ouvert.as_ref().map(|nom| format!("{nom} est ouvert : ferme-le d'abord"));
        let salon = jeu.salon && case.propose;
        let pret = vue.empechement.is_none() && autre.is_none();
        // Dans un salon, l'invitation passe devant ; sinon, jouer seul.
        if salon && vue.empechement.is_none() {
            let bouton = bouton("Jouer avec le salon", Icon::Membres).principal().actif(pret);
            let bulle = autre.as_deref().unwrap_or("ceux de ton salon vocal pourront te rejoindre d'un clic");
            if bouton.bulle(bulle).show(ui).clicked() {
                actions.push(Action::JouerAvecLeSalon(jeu.id.clone()));
            }
            // Ceux qui ne sont pas dans le vocal ne voient que le fil : le
            // leur dire se propose, éteint d'origine.
            if let Some((_, nom)) = vue.salons.first().filter(|_| pret) {
                ui.add_space(espace::S);
                let mut oui = vue.inviter_en_ouvrant;
                ui.scope(|ui| {
                    ui.set_max_width(largeur);
                    if ui::interrupteur(ui, &mut oui, &format!("Inviter aussi dans #{nom}")).clicked() || oui != vue.inviter_en_ouvrant {
                        actions.push(Action::InviterEnOuvrant(oui));
                    }
                });
            }
            ui.add_space(espace::M);
        }
        if jeu.joueurs.0 <= 1 || !salon {
            // « Seul » n'apprend rien d'un jeu qui ne se joue pas à plusieurs.
            let mot = if jeu.salon { "Jouer seul" } else { "Jouer" };
            let mut seul = bouton(mot, Icon::Play).actif(autre.is_none());
            if !salon || vue.empechement.is_some() {
                seul = seul.principal();
            }
            if let Some(autre) = &autre {
                seul = seul.bulle(autre);
            }
            if seul.show(ui).clicked() {
                actions.push(Action::JouerSeul(jeu.id.clone()));
            }
        }
        if let Some(raison) = vue.empechement.filter(|_| salon) {
            ui.add_space(espace::M);
            ui.add(egui::Label::new(Texte::Aide.riche(ui, raison)).wrap());
        }
        if case.etat == Etat::MiseAJour {
            ui.add_space(espace::M);
            let mot = format!("Mettre à jour · {}", poids(jeu.taille));
            if bouton(&mot, Icon::Download).teinte(Ton::Info).show(ui).clicked() {
                actions.push(Action::Installer(jeu.id.clone()));
            }
        }
        if !case.propose {
            ui.add_space(espace::M);
            ui.add(egui::Label::new(Texte::Aide.riche(ui, "Ce jeu n'est plus dans la liste. Le tien marche toujours.")).wrap());
        }
    }

    /// En bas d'une fiche : ce que le jeu occupe, et de quoi s'en défaire.
    fn sur_ce_pc(&mut self, ui: &mut Ui, case: &Case, version: &str, place: u64, actions: &mut Vec<Action>) {
        let id = &case.jeu.id;
        ui.horizontal_wrapped(|ui| {
            let place = if place > 0 { format!(" · {} sur ce PC", poids(place)) } else { String::new() };
            ui.label(Texte::Libelle.riche(ui, format!("Version {version}{place}")));
            ui.add_space(espace::M);
            if case.occupee() || case.ouvert {
                return;
            }
            if self.confirmer.as_ref() == Some(&Confirmer::Desinstaller(id.clone())) {
                let oui = ui::Bouton::new("Oui, désinstaller").icone(Icon::Trash).teinte(Ton::Danger).taille(Taille::S);
                if oui.show(ui).clicked() {
                    self.confirmer = None;
                    actions.push(Action::Desinstaller(id.clone()));
                }
                if ui::Bouton::new("Garder").taille(Taille::S).show(ui).clicked() {
                    self.confirmer = None;
                }
            } else if ui::Bouton::new("Désinstaller").icone(Icon::Trash).taille(Taille::S).show(ui).clicked() {
                self.confirmer = Some(Confirmer::Desinstaller(id.clone()));
            }
        });
    }
}

/// Une phrase du serveur commence par une minuscule, comme toutes les siennes.
fn majuscule(phrase: &str) -> String {
    let mut lettres = phrase.chars();
    lettres.next().map_or(String::new(), |l| l.to_uppercase().chain(lettres).collect())
}

/// Le contraire, pour une phrase qui en continue une autre. Un nom propre en
/// tête garde sa majuscule : on ne touche qu'à nos propres débuts de phrase.
fn minuscule(phrase: &str) -> String {
    for debut in ["La ", "Le ", "Ton ", "Tu ", "Ce ", "Ferme ", "Je ", "Un ", "Il "] {
        if let Some(reste) = phrase.strip_prefix(debut) {
            return format!("{}{reste}", debut.to_lowercase());
        }
    }
    phrase.to_owned()
}

/// « 2 joueurs sur 8 ».
pub fn compte(partie: &Partie) -> String {
    let n = partie.dedans.len();
    format!("{n} joueur{} sur {}", if n > 1 { "s" } else { "" }, partie.places)
}

/// Le jeu s'est arrêté : l'avis propose-t-il de le relancer ? Seul, oui. Dans
/// une partie, seulement si elle dure encore, et si elle n'a pas déjà son
/// bouton juste en dessous.
fn a_relancer(arrete_dans: Option<u64>, parties: &[Partie]) -> bool {
    let Some(id) = arrete_dans else { return true };
    parties.iter().any(|p| {
        p.id == id && !a_rejoindre(p) && !matches!(p.acces, Acces::Mienne { relancer: true } | Acces::Dedans { d_ici: false })
    })
}

/// Un clic, et j'y suis — quitte à installer le jeu.
pub fn a_rejoindre(partie: &Partie) -> bool {
    matches!(partie.acces, Acces::Prete | Acces::AInstaller | Acces::AMettreAJour)
}

/// Où j'en suis avec cette partie, en une phrase courte ; rien quand le bouton
/// dit tout.
pub fn etat_en_mots(partie: &Partie) -> Option<String> {
    let hote = &partie.hote.nom;
    if let Some((quoi, part)) = partie.avance.filter(|_| partie.en_route) {
        let combien = part.map_or(String::new(), |p| format!(" · {} %", (p * 100.0).floor()));
        return Some(format!("{quoi}{combien}"));
    }
    Some(match partie.acces {
        Acces::Prete | Acces::AInstaller => return None,
        Acces::AMettreAJour => "Le jeu se met d'abord à jour".into(),
        Acces::Dedans { .. } => "Tu y joues".into(),
        Acces::HoteArrive => "La partie se prépare…".into(),
        Acces::Complete => "La partie est complète".into(),
        Acces::AutreJeu => "Ferme d'abord le jeu ouvert".into(),
        Acces::Verification => "Je cherche la bonne version…".into(),
        Acces::HoteEnRetard => format!("{hote} n'a pas la dernière version du jeu"),
        Acces::Inconnu => "Ce jeu n'est pas dans ta liste".into(),
        Acces::Mienne { relancer: true } => "Ton jeu n'est pas ouvert".into(),
        Acces::Mienne { relancer: false } if partie.dedans.is_empty() => "Ton jeu s'ouvre…".into(),
        Acces::Mienne { .. } => "C'est ta partie".into(),
    })
}

/// De quoi rejoindre une partie, sur la page comme sur une fiche du fil. Rend
/// le choix fait : avec son salon vocal, ou sans.
pub fn boutons_rejoindre(ui: &mut Ui, partie: &Partie) -> Option<bool> {
    let (verbe, icone) = match partie.acces {
        Acces::Prete => ("Rejoindre".to_string(), Icon::Play),
        Acces::AInstaller => (format!("Installer et rejoindre ({})", poids(partie.poids)), Icon::Download),
        Acces::AMettreAJour => (format!("Mettre à jour et rejoindre ({})", poids(partie.poids)), Icon::Download),
        Acces::Dedans { d_ici: false } => {
            let revenir = ui::Bouton::new("Rouvrir le jeu").icone(Icon::Play).en_charge(partie.en_route);
            let bulle = "si ton jeu n'est plus ouvert, ou ne répond plus";
            return revenir.bulle(bulle).show(ui).clicked().then_some(false);
        }
        _ => return None,
    };
    let principal = |ui: &mut Ui, mot: &str, bulle: &str| {
        ui::Bouton::new(mot).icone(icone).principal().en_charge(partie.en_route).bulle(bulle).show(ui).clicked()
    };
    match &partie.vocal {
        Vocal::DejaLa => principal(ui, &verbe, "ouvre le jeu dans cette partie").then_some(false),
        Vocal::Interdit => {
            let bulle = "tu ne peux pas entrer dans son salon vocal, mais tu peux jouer";
            principal(ui, &format!("{verbe} sans le vocal"), bulle).then_some(false)
        }
        Vocal::Aussi { nom, quitte } => {
            let bulle = match quitte {
                Some(avant) => format!("te fait passer du salon vocal «\u{a0}{avant}\u{a0}» à «\u{a0}{nom}\u{a0}», et ouvre le jeu"),
                None => format!("entre dans le salon vocal «\u{a0}{nom}\u{a0}», et ouvre le jeu"),
            };
            if principal(ui, &verbe, &bulle) {
                return Some(true);
            }
            // Une fois parti, il n'y a plus à choisir.
            if partie.en_route {
                return None;
            }
            let mot = Texte::Libelle.riche(ui, "Sans le vocal").underline();
            // D'un bloc : il passe à la ligne entier, ou pas.
            let sans = ui.add(egui::Label::new(mot).extend().selectable(false).sense(Sense::click()));
            let sans = sans.on_hover_cursor(egui::CursorIcon::PointingHand);
            sans.on_hover_text("ouvre seulement le jeu").clicked().then_some(false)
        }
    }
}

/// Inviter le reste du serveur, d'un salon textuel : pour qui est dans la
/// partie.
fn inviter(ui: &mut Ui, vue: &Vue, partie: &Partie, actions: &mut Vec<Action>) {
    let Some((premier, nom)) = vue.salons.first().filter(|_| partie.j_en_suis) else { return };
    let faite = |salon: &ChannelId| vue.invites.contains(&(partie.id, *salon));
    ui.add_space(espace::M);
    // La hauteur d'un bouton d'emblée : une ligne qui commence par un texte se
    // centrerait sur lui.
    ui.spacing_mut().interact_size.y = 32.0;
    ui.horizontal_wrapped(|ui| {
        if faite(premier) {
            ui::glyph(ui, Icon::Check, 14.0, c::ACCENT());
            ui.label(Texte::Libelle.riche(ui, format!("Invitation envoyée dans #{nom}")));
        } else if ui::Bouton::new(&format!("Inviter dans #{nom}"))
            .icone(Icon::Send)
            .bulle("poste une fiche dans ce salon : ceux qui la voient peuvent te rejoindre")
            .show(ui)
            .clicked()
        {
            actions.push(Action::Inviter { partie: partie.id, salon: *premier });
        }
        if vue.salons.len() < 2 {
            return;
        }
        let ailleurs = ui::Bouton::new("Ailleurs…").show(ui);
        egui::Popup::menu(&ailleurs).show(|ui| {
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for (salon, nom) in &vue.salons[1..] {
                    let mot = if faite(salon) { format!("✔ #{nom}") } else { format!("#{nom}") };
                    if ui.add_enabled(!faite(salon), egui::Button::new(mot)).clicked() {
                        actions.push(Action::Inviter { partie: partie.id, salon: *salon });
                        ui.close();
                    }
                }
            });
        });
    });
}

/// Les visages des joueurs, leur nom en bulle.
pub fn visages(ui: &mut Ui, personnes: &[Personne]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(espace::XS);
        for personne in personnes {
            let (rect, r) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
            if ui.is_rect_visible(rect) {
                ui::paint_avatar(ui.painter(), rect, &personne.nom, false, personne.photo.as_ref(), c::BG_BASE());
            }
            r.on_hover_text(&personne.nom);
        }
    });
}

/// Une vignette de la bibliothèque. Rend vrai si on l'a cliquée. `ici` : on y
/// joue dans mon salon.
fn vignette(ui: &mut Ui, rect: Rect, case: &Case, ici: bool, actions: &mut Vec<Action>) -> bool {
    let jeu = &*case.jeu;
    let r = ui.interact(rect, ui.scope_id().with(("jeu", &jeu.id)), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &jeu.nom));
    if jeu.image.is_some() && case.vignette.is_none() {
        actions.push(Action::Image { jeu: jeu.id.clone(), grande: false });
    }
    let vive = r.hovered() || r.has_focus();
    let p = ui.painter().clone();
    let coins = CornerRadius::same(rayon::XL);
    p.rect_filled(rect, coins, if vive { c::BG_HOVER() } else { c::BG_RAISED() });
    let image = Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom() - VIGNETTE_TEXTE));
    peindre_image(ui, image, &jeu.id, &jeu.nom, case.vignette.as_ref(), CornerRadius { sw: 0, se: 0, ..coins });
    // Ce qui n'est pas là se voit de loin, sans disparaître.
    if case.installee.is_none() && !case.occupee() {
        p.rect_filled(image, CornerRadius { sw: 0, se: 0, ..coins }, c::translucide(c::BG_DEEP(), if vive { 40 } else { 96 }));
    }
    if ici {
        ui::peindre_etiquette(&p, image.left_top() + vec2(espace::M, espace::M + 7.0), "DANS TON SALON", c::ACCENT());
    }
    let bord = if r.has_focus() { c::ACCENT() } else if vive { c::BORDER() } else { c::BORDER_SOFT() };
    p.rect_stroke(rect, coins, Stroke::new(1.0_f32, bord), egui::StrokeKind::Inside);

    let (gauche, largeur) = (rect.left() + espace::L, rect.width() - 2.0 * espace::L);
    let nom = borne(ui, &jeu.nom, police::moyenne(ui.ctx(), texte::TITRE), c::TEXT(), largeur, 1);
    p.galley(pos2(gauche, image.bottom() + espace::L), nom, c::TEXT());
    let phrase = borne(ui, &jeu.phrase, FontId::proportional(texte::COURANT), c::TEXT_DIM(), largeur, 2);
    p.galley(pos2(gauche, image.bottom() + 34.0), phrase, c::TEXT_DIM());

    let bas = rect.bottom() - espace::L - 7.0;
    mention(&p, pos2(gauche, bas), Icon::Membres, &joueurs(jeu.joueurs), c::TEXT_FAINT());
    let (icone, mot, couleur) = match &case.etat {
        _ if case.ouvert => (Icon::Play, "Ouvert".to_string(), c::ACCENT()),
        Etat::EnAttente => (Icon::Download, "En attente".into(), c::TEXT_DIM()),
        Etat::EnCours { quoi, part } => {
            (Icon::Download, part.map_or(quoi.to_string(), |p| format!("{} %", (p * 100.0).floor())), c::ACCENT())
        }
        Etat::AInstaller => (Icon::Download, poids(jeu.taille), c::TEXT_DIM()),
        Etat::MiseAJour => (Icon::Refresh, "Mise à jour".into(), c::INFO()),
        Etat::Installe => (Icon::Check, "Installé".into(), c::TEXT_DIM()),
    };
    let mot_large = borne(ui, &mot, FontId::proportional(texte::PETIT), couleur, largeur, 1).size().x;
    mention(&p, pos2(gauche + largeur - mot_large - 13.0 - espace::XS, bas), icone, &mot, couleur);
    if let Etat::EnCours { part, .. } = &case.etat {
        let barre = Rect::from_min_max(pos2(image.left(), image.bottom() - 4.0), image.max);
        p.rect_filled(barre, 0, ki_ui::theme::creux());
        let fait = barre.width() * part.unwrap_or(0.0).clamp(0.0, 1.0);
        p.rect_filled(Rect::from_min_size(barre.min, vec2(fait, barre.height())), 0, c::ACCENT());
    }
    if vive {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    r.clicked()
}

/// Rien à montrer : dire pourquoi, au milieu.
fn rien(ui: &mut Ui, vide: &Vide, actions: &mut Vec<Action>) {
    ui.add_space((ui.available_height() * 0.28).clamp(espace::XXL, 200.0));
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
        if *vide == Vide::Attente {
            ui::spinner(ui.painter(), rect.center(), 16.0, ui.input(|i| i.time), c::TEXT_DIM());
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        } else {
            icones::draw(ui.painter(), rect.shrink(6.0), Icon::Manette, c::TEXT_FAINT());
        }
        ui.add_space(espace::M);
        let (titre, phrase) = match vide {
            Vide::Attente => ("Je cherche les jeux…", String::new()),
            Vide::PasOuverte => ("Pas encore de jeux", "Ils arriveront ici avec une prochaine version de ki-chat.".into()),
            Vide::Aucun => ("Pas encore de jeux", "Ils apparaîtront ici tout seuls dès qu'il y en aura.".into()),
            Vide::Echec(pourquoi) => ("La liste des jeux ne vient pas", majuscule(&format!("{pourquoi}."))),
        };
        ui.label(Texte::TitreFenetre.riche(ui, titre));
        ui.add_space(espace::XS);
        ui.add(egui::Label::new(Texte::Corps.riche_ton(ui, Ton::Discret, phrase)).wrap());
        if matches!(vide, Vide::Echec(_)) {
            ui.add_space(espace::L);
            if ui::Bouton::new("Réessayer").icone(Icon::Refresh).show(ui).clicked() {
                actions.push(Action::Actualiser);
            }
        }
    });
}

/// Le réglage de la page, tout en bas.
fn pied(ui: &mut Ui, vue: &Vue, actions: &mut Vec<Action>) {
    ui.add_space(espace::XL);
    let mut oui = vue.maj_auto;
    if ui::interrupteur(ui, &mut oui, "Mettre les jeux à jour tout seuls").clicked() || oui != vue.maj_auto {
        actions.push(Action::MajAuto(oui));
    }
    ui.add_space(espace::M);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_poids_se_lit() {
        assert_eq!(poids(10), "1 Mo");
        assert_eq!(poids(162 * 1024 * 1024), "162 Mo");
        assert_eq!(poids(1200 * 1024 * 1024), "1,2 Go");
        assert_eq!([joueurs((1, 1)), joueurs((1, 8)), joueurs((2, 2))], ["1 joueur", "1 à 8 joueurs", "2 joueurs"]);
    }

    #[test]
    fn un_jeu_sans_image_a_ses_initiales() {
        for (nom, attendu) in [("Meules et Merveilles", "MM"), ("Trois Feux", "TF"), ("tetris", "T"), ("« 2048 »", "2"), ("…", "?")] {
            assert_eq!(initiales(nom), attendu, "{nom}");
        }
        assert_eq!(simplifie("Été à Çà"), "ete a ca");
    }

    #[test]
    fn relancer_ne_se_propose_que_s_il_peut_marcher() {
        let avec = |acces| {
            vec![Partie {
                id: 7,
                jeu: "moulins".into(),
                nom: None,
                hote: Personne { nom: "Kévin".into(), photo: None },
                dedans: Vec::new(),
                places: 4,
                acces,
                poids: 0,
                en_route: false,
                avance: None,
                vocal: Vocal::DejaLa,
                j_en_suis: false,
                fermable: false,
            }]
        };
        assert!(a_relancer(None, &avec(Acces::Prete)), "seul");
        // La partie est finie, ou une autre l'a remplacée.
        assert!(!a_relancer(Some(7), &[]) && !a_relancer(Some(6), &avec(Acces::Prete)));
        // Elle a déjà son bouton.
        for acces in [Acces::Prete, Acces::AMettreAJour, Acces::Dedans { d_ici: false }, Acces::Mienne { relancer: true }] {
            assert!(!a_relancer(Some(7), &avec(acces)), "{acces:?}");
        }
        assert!(a_relancer(Some(7), &avec(Acces::Mienne { relancer: false })));
    }

    #[test]
    fn echap_remonte_de_la_fiche_puis_ferme() {
        let mut p = PageJeux::default();
        p.ouvrir(Some("moulins".into()));
        assert!(p.echap(3) && p.ouverte);
        assert!(!p.echap(3));
        // Un seul jeu : sa fiche est la page.
        p.ouvrir(Some("moulins".into()));
        assert!(!p.echap(1));
    }

    #[test]
    fn les_phrases_s_enchainent() {
        assert_eq!(minuscule("La partie est complète"), "la partie est complète");
        assert_eq!(minuscule("Léa n'a pas la dernière version du jeu"), "Léa n'a pas la dernière version du jeu");
        assert_eq!(majuscule("plus de place"), "Plus de place");
    }

    #[test]
    fn une_image_remplit_son_cadre_sans_se_deformer() {
        let large = couvrir(vec2(200.0, 50.0), vec2(160.0, 90.0));
        assert!((large.height() - 1.0).abs() < 1e-6 && (large.width() * 200.0 / 50.0 - 16.0 / 9.0).abs() < 1e-4);
        assert_eq!(couvrir(Vec2::ZERO, vec2(1.0, 1.0)).size(), vec2(1.0, 1.0));
    }
}
