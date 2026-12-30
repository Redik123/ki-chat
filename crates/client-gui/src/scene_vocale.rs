//! La scène du salon vocal, à la place du fil : tout le monde en grand, une
//! tuile par personne, et la voix qui se voit autour de son avatar.
//!
//! Elle dessine un état qu'on lui prépare ([`Personne`]) et rend ce qu'on lui
//! demande ([`Sortie`]) ; `scene_ui.rs` fait le lien avec l'application. Le
//! banc (`examples/banc_scene.rs`) la montre ainsi à 1, 2, 5 ou 10, avec ou
//! sans stream, sans serveur ni micro.
//!
//! Tout ce qui bouge passe par [`Voix`] : une seule porte, que
//! `Scene::anime` ferme. Au silence, rien ne bouge et rien ne se redessine.

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::Arc;

use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, FontId, Galley, Painter, Pos2, Rect, Response, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2,
};
use ki_ui::composants::{self as ui, Taille};
use ki_ui::icones::{self, Icon};
use ki_ui::jetons::{couleur as c, espace, police, rayon, texte};

/// Entre deux tuiles.
const ECART: f32 = espace::L;
/// Une tuile n'est jamais plus petite : au-delà, la grille défile.
const TUILE_MIN: Vec2 = vec2(150.0, 124.0);
/// Une tuile de la bande, sous les streams.
const TUILE_BANDE: Vec2 = vec2(140.0, 122.0);
/// À partir de là, un stream a la place de montrer son image.
const TUILE_ECRAN: Vec2 = vec2(200.0, 176.0);
/// Le rayon d'un avatar : les photos font 64 pixels, plus grand serait flou.
const AVATAR_MIN: f32 = 20.0;
const AVATAR_MAX: f32 = 80.0;
/// Jusqu'où l'onde de la voix s'écarte de l'avatar, en part de son rayon.
const ONDE: f32 = 0.62;
/// La hauteur que prend le réglage du volume, au bas d'une tuile.
const PIED: f32 = 28.0;
/// Le volume le plus fort, comme dans le menu d'un membre.
const VOLUME_MAX: f32 = 2.0;

// ---------------------------------------------------------------------
// L'état qu'on lui prépare
// ---------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Genre {
    Membre,
    Invite,
    Bot,
}

/// Le micro ou l'écoute : ouvert, coupé par l'intéressé, ou par un
/// modérateur — l'un se défait d'un clic, l'autre non.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coupure {
    Non,
    Soi,
    Moderateur,
}

impl Coupure {
    pub fn de(soi: bool, moderateur: bool) -> Self {
        match (soi, moderateur) {
            (_, true) => Coupure::Moderateur,
            (true, false) => Coupure::Soi,
            (false, false) => Coupure::Non,
        }
    }
}

/// À quoi quelqu'un joue. Le score à part : c'est lui qu'on cherche.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Jeu {
    pub ligne: String,
    /// Le sien, puis celui d'en face.
    pub score: Option<(u8, u8)>,
}

#[derive(Clone)]
pub struct Stream {
    /// Sa dernière image. Aucune : la tuile dessine un écran.
    pub apercu: Option<egui::TextureHandle>,
    pub spectateurs: usize,
    /// On le regarde déjà.
    pub regarde: bool,
}

#[derive(Clone)]
pub struct Personne {
    pub id: u64,
    pub nom: String,
    pub couleur: Color32,
    pub photo: Option<egui::TextureHandle>,
    pub genre: Genre,
    pub moi: bool,
    pub mobile: bool,
    pub parle: bool,
    /// Le niveau crête de sa voix, tel que le moteur le mesure (0 à 1).
    pub niveau: f32,
    pub micro: Coupure,
    pub sourd: Coupure,
    pub jeu: Option<Jeu>,
    /// Le volume qu'on lui a réglé : 1 = 100 %.
    pub volume: f32,
    pub stream: Option<Stream>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Volume(u64, f32),
    /// Regarder son stream, ou arrêter.
    Regarder(u64),
}

/// Ce que la scène rend : la réponse de chaque tuile, pour le menu du clic
/// droit, et ce qu'on lui a demandé.
#[derive(Default)]
pub struct Sortie {
    pub tuiles: Vec<(u64, Response)>,
    pub actions: Vec<Action>,
    /// Une voix bouge à l'écran : il faut une image de plus.
    pub vivante: bool,
    /// Le curseur posé sur la tuile qu'on dessine : un clic droit dessus
    /// ouvre le menu de la tuile, comme à côté.
    dessus: Option<Response>,
}

// ---------------------------------------------------------------------
// La voix, d'une image à l'autre
// ---------------------------------------------------------------------

/// Une voix à l'écran : elle monte vite, retombe doucement, et son onde ne
/// tourne que quand elle parle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Voix {
    niveau: f32,
    phase: f32,
}

impl Voix {
    fn avancer(&mut self, cible: f32, dt: f32) {
        let temps = if cible > self.niveau { 0.05 } else { 0.22 };
        self.niveau += (cible - self.niveau) * (1.0 - (-dt / temps).exp());
        if cible <= 0.0 && self.niveau < 0.01 {
            self.niveau = 0.0;
        }
        if self.niveau > 0.0 {
            // Un tour complet de toutes les harmoniques de l'onde.
            self.phase = (self.phase + dt * (1.1 + 2.4 * self.niveau)) % (10.0 * TAU);
        }
    }
}

/// Le niveau crête du moteur, ramené à ce que l'oreille en dit : de −38 dB,
/// à peine audible, à −6 dB, quelqu'un qui s'emballe.
fn force(crete: f32) -> f32 {
    if crete <= 0.0 {
        return 0.0;
    }
    ((20.0 * crete.log10() + 38.0) / 32.0).clamp(0.0, 1.0)
}

/// Ce que l'onde doit montrer. Quelqu'un qui parle se voit toujours un peu,
/// même quand on ne l'entend pas (volume à zéro, sourd) ; un niveau sans
/// parole ne montre rien.
fn cible(p: &Personne) -> f32 {
    if p.parle {
        force(p.niveau).max(0.2)
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------
// La place de chacun
// ---------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
struct Disposition {
    colonnes: usize,
    rangees: usize,
    tuile: Vec2,
}

impl Disposition {
    fn hauteur(&self) -> f32 {
        self.rangees as f32 * (self.tuile.y + ECART) - ECART
    }

    /// La place de la tuile `i` sur `n`, depuis le coin de la grille. La
    /// dernière rangée, si elle n'est pas pleine, se centre.
    fn place(&self, i: usize, n: usize, largeur: f32) -> Rect {
        let (rangee, colonne) = (i / self.colonnes, i % self.colonnes);
        let dans_la_rangee = (n - rangee * self.colonnes).min(self.colonnes);
        let prise = dans_la_rangee as f32 * (self.tuile.x + ECART) - ECART;
        let coin = pos2(
            (largeur - prise) * 0.5 + colonne as f32 * (self.tuile.x + ECART),
            rangee as f32 * (self.tuile.y + ECART),
        );
        Rect::from_min_size(coin, self.tuile)
    }
}

/// Le découpage qui donne à chacun la plus grande tuile, toute la place
/// prise. Trop de monde pour elle : les tuiles gardent leur minimum, et la
/// grille dépasse.
fn disposer(n: usize, place: Vec2) -> Disposition {
    let n = n.max(1);
    let decoupe = |colonnes: usize| {
        let rangees = n.div_ceil(colonnes);
        let part = |total: f32, nombre: usize| (total - ECART * (nombre - 1) as f32) / nombre as f32;
        (rangees, vec2(part(place.x, colonnes), part(place.y, rangees)))
    };
    let colonnes = (1..=n)
        .filter(|&k| k == 1 || decoupe(k).1.x >= TUILE_MIN.x)
        // La taille de l'avatar qui y tient ; à égalité, le moins de rangées.
        .max_by(|&a, &b| {
            let cote = |k: usize| {
                let t = decoupe(k).1;
                (t.x / 1.15).min(t.y)
            };
            cote(a).total_cmp(&cote(b)).then(a.cmp(&b))
        })
        .unwrap_or(1);
    let (rangees, tuile) = decoupe(colonnes);
    Disposition { colonnes, rangees, tuile: vec2(tuile.x.max(1.0), tuile.y.max(TUILE_MIN.y)) }
}

// ---------------------------------------------------------------------
// La scène
// ---------------------------------------------------------------------

pub struct Scene {
    /// Elle tient la place du fil.
    pub ouverte: bool,
    /// Les ondes bougent. Faux : qui parle s'allume, sans mouvement.
    pub anime: bool,
    voix: HashMap<u64, Voix>,
}

impl Default for Scene {
    fn default() -> Self {
        Self { ouverte: false, anime: true, voix: HashMap::new() }
    }
}

impl Scene {
    /// La hauteur de la bande des personnes, sous les streams.
    pub const HAUTEUR_BANDE: f32 = TUILE_BANDE.y;

    /// Fait vivre les voix d'une image. À appeler une fois par image, avant
    /// de dessiner.
    pub fn suivre(&mut self, personnes: &[Personne], dt: f32) {
        self.voix.retain(|id, _| personnes.iter().any(|p| p.id == *id));
        for p in personnes {
            let voix = self.voix.entry(p.id).or_default();
            if self.anime {
                voix.avancer(cible(p), dt.clamp(0.0, 0.25));
            } else {
                *voix = Voix { niveau: if p.parle { 0.5 } else { 0.0 }, phase: 0.0 };
            }
        }
    }

    fn vivante(&self) -> bool {
        self.anime && self.voix.values().any(|v| v.niveau > 0.0)
    }

    /// Tout le monde, sur toute la place.
    pub fn grille(&self, ui: &mut Ui, personnes: &[Personne]) -> Sortie {
        let mut sortie = Sortie { vivante: self.vivante(), ..Sortie::default() };
        let place = ui.available_size();
        let d = disposer(personnes.len(), place);
        egui::ScrollArea::vertical().id_salt("scene-grille").auto_shrink(false).show(ui, |ui| {
            let (zone, _) = ui.allocate_exact_size(vec2(place.x, d.hauteur()), Sense::hover());
            for (i, p) in personnes.iter().enumerate() {
                let rect = d.place(i, personnes.len(), place.x).translate(zone.min.to_vec2());
                self.tuile(ui, rect, p, personnes.len() == 1, &mut sortie);
            }
        });
        sortie
    }

    /// Tout le monde sur une rangée : la grande place est aux streams.
    pub fn bande(&self, ui: &mut Ui, personnes: &[Personne]) -> Sortie {
        let mut sortie = Sortie { vivante: self.vivante(), ..Sortie::default() };
        let place = ui.available_width();
        let n = personnes.len().max(1) as f32;
        // Peu de monde : des tuiles un peu plus larges, au milieu.
        let largeur = ((place + ECART) / n - ECART).clamp(TUILE_BANDE.x, TUILE_BANDE.x * 1.4);
        let prise = n * (largeur + ECART) - ECART;
        egui::ScrollArea::horizontal().id_salt("scene-bande").auto_shrink(false).show(ui, |ui| {
            let (zone, _) = ui.allocate_exact_size(vec2(prise.max(place), TUILE_BANDE.y), Sense::hover());
            let gauche = zone.left() + (zone.width() - prise) * 0.5;
            for (i, p) in personnes.iter().enumerate() {
                let coin = pos2(gauche + i as f32 * (largeur + ECART), zone.top());
                self.tuile(ui, Rect::from_min_size(coin, vec2(largeur, TUILE_BANDE.y)), p, false, &mut sortie);
            }
        });
        sortie
    }

    fn tuile(&self, ui: &mut Ui, rect: Rect, p: &Personne, seul: bool, sortie: &mut Sortie) {
        let id = ui.scope_id().with(("tuile", p.id));
        let zone = ui.interact(rect, id, Sense::click());
        zone.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &p.nom));
        if !ui.is_rect_visible(rect) {
            sortie.tuiles.push((p.id, zone));
            return;
        }
        let voix = self.voix.get(&p.id).copied().unwrap_or_default();
        // La souris est sur la tuile, ou sur l'un de ses boutons.
        let survol = ui.rect_contains_pointer(rect);
        let coins = CornerRadius::same(rayon::XL);
        ui.painter().rect_filled(rect, coins, fond_de_tuile(survol));

        let avatar = match &p.stream {
            Some(s) if rect.width() >= TUILE_ECRAN.x && rect.height() >= TUILE_ECRAN.y => {
                tuile_qui_diffuse(ui, rect, p, s, voix, survol, sortie)
            }
            _ => tuile_simple(ui, rect, p, voix, survol, seul, sortie),
        };

        // Le bord s'éclaire avec la voix.
        let bord = c::melanger(c::BORDER_SOFT(), c::SPEAK(), 0.55 * voix.niveau);
        ui.painter().rect_stroke(rect, coins, Stroke::new(1.0_f32, bord), StrokeKind::Inside);
        let zone = match sortie.dessus.take().filter(|r| r.secondary_clicked()) {
            Some(r) => zone.union(r),
            None => zone,
        };
        // Chez soi, le clic ouvre son compte : seul l'avatar le fait, pas
        // toute la tuile.
        let reponse = if p.moi {
            ui.interact(avatar, id.with("avatar"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            zone
        };
        sortie.tuiles.push((p.id, reponse));
    }
}

// ---------------------------------------------------------------------
// Les tuiles
// ---------------------------------------------------------------------

/// Plus claire que la page dans les thèmes sombres, blanche dans le clair :
/// une carte posée dessus. Le survol la relève, ou l'enfonce.
fn fond_de_tuile(survol: bool) -> Color32 {
    if survol != ki_ui::theme::est_clair() {
        c::BG_RAISED()
    } else {
        c::BG_BASE()
    }
}

/// Un avatar au milieu, son nom dessous. Rend la place de l'avatar.
fn tuile_simple(ui: &mut Ui, rect: Rect, p: &Personne, voix: Voix, survol: bool, seul: bool, sortie: &mut Sortie) -> Rect {
    let grande = rect.height() >= 220.0 && rect.width() >= 200.0;
    let largeur = rect.width() - 2.0 * espace::M;
    let (corps, petit) = if grande { (texte::GRAND, texte::CORPS) } else { (texte::CORPS, texte::PETIT) };
    let detail = Detail::de(p, seul);
    // La ligne du bas a sa place même vide : d'une tuile à l'autre, les
    // avatars ont la même taille et les noms s'alignent.
    let textes = corps + espace::XS + petit + espace::S;
    // L'onde de la voix a sa place autour de l'avatar.
    let libre = rect.height() - textes - PIED - espace::S;
    let r = (libre / (2.0 + 2.0 * ONDE * 0.7)).min(rect.width() * 0.25).clamp(AVATAR_MIN, AVATAR_MAX);
    let ecart = r * 0.42;
    let haut = rect.top() + ((rect.height() - PIED - (2.0 * r + ecart + textes)) * 0.5).max(r * 0.35);
    let centre = pos2(rect.center().x, haut + r);

    let peintre = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    if seul && grande {
        silhouettes(&peintre, centre, r, rect);
    }
    avatar(&peintre, centre, r, p, voix, fond_de_tuile(survol));

    let y = centre.y + r + ecart;
    let nom_y = y + corps * 0.6;
    nom(ui, &peintre, pos2(rect.center().x, nom_y), p, corps, largeur);
    let detail_y = nom_y + corps * 0.6 + espace::XS + petit * 0.6;
    detail.peindre(ui, &peintre, Ancre::Milieu(rect.center().x), detail_y, petit, largeur);

    // En petit, le stream n'a pas la place d'une image : un bouton suffit.
    if let Some(s) = &p.stream {
        // Les mots, si l'avatar leur laisse la place ; sinon le signe.
        if rect.width() * 0.5 - r * 1.3 >= 100.0 {
            en_direct(ui, &peintre, rect.min + vec2(espace::M, espace::M), s.spectateurs);
        } else {
            let ou = Rect::from_min_size(rect.min + vec2(espace::M, espace::M), Vec2::splat(16.0));
            icones::draw(&peintre, ou, Icon::Screen, c::DANGER());
        }
        if !p.moi {
            let coin = Rect::from_min_size(pos2(rect.right() - 30.0 - espace::XS, rect.top() + espace::XS), Vec2::splat(30.0));
            let bulle = if s.regarde { "Arrêter de regarder" } else { "Regarder son écran" };
            let bouton = ui::Bouton::icone_seule(if s.regarde { Icon::Close } else { Icon::Play });
            let bouton = bouton.cote(28.0).couleur(c::ACCENT()).bulle(bulle);
            if ui.scope_builder(egui::UiBuilder::new().max_rect(coin), |ui| bouton.show(ui)).inner.clicked() {
                sortie.actions.push(Action::Regarder(p.id));
            }
        }
    }
    let largeur = (rect.width() - 2.0 * espace::L).min(240.0);
    let pied = Rect::from_center_size(pos2(rect.center().x, rect.bottom() - PIED * 0.5 - espace::XXS), vec2(largeur, 20.0));
    volume(ui, pied, p, survol, true, sortie);
    Rect::from_center_size(centre, Vec2::splat(2.0 * r))
}

/// Son écran en grand, et lui dessous. Rend la place de l'avatar.
fn tuile_qui_diffuse(
    ui: &mut Ui,
    rect: Rect,
    p: &Personne,
    s: &Stream,
    voix: Voix,
    survol: bool,
    sortie: &mut Sortie,
) -> Rect {
    const LIGNE: f32 = 46.0;
    let marge = espace::M;
    let place = vec2(rect.width() - 2.0 * marge, rect.height() - 3.0 * marge - LIGNE);
    let l = place.x.min(place.y * 16.0 / 9.0);
    let ecran = vec2(l, l * 9.0 / 16.0);
    let haut = rect.top() + (rect.height() - ecran.y - marge - LIGNE) * 0.5;
    let ecran = Rect::from_min_size(pos2(rect.center().x - l * 0.5, haut), ecran);
    let peintre = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));

    // --- L'écran ---
    let coins = CornerRadius::same(rayon::L);
    peintre.rect_filled(ecran, coins, c::BG_DEEP());
    match &s.apercu {
        Some(image) => {
            // Un écran plus large ou plus haut que 16/9 se montre entier.
            let [il, ih] = image.size().map(|v| v.max(1) as f32);
            let e = (ecran.width() / il).min(ecran.height() / ih);
            let cadre = Rect::from_center_size(ecran.center(), vec2(il * e, ih * e));
            image_arrondie(&peintre, cadre, rayon::L, image);
        }
        None => ecran_sans_image(&peintre, ecran, p.couleur),
    }
    peintre.rect_stroke(ecran, coins, Stroke::new(1.0_f32, c::BORDER()), StrokeKind::Inside);
    en_direct(ui, &peintre, ecran.min + vec2(espace::M, espace::M), s.spectateurs);
    if p.moi {
        let y = ecran.bottom() - espace::L - texte::COURANT * 0.5;
        if s.apercu.is_none() {
            let g = une_ligne(ui, "tu diffuses ton écran", FontId::proportional(texte::COURANT), c::TEXT_DIM(), ecran.width() - 2.0 * marge);
            peintre.galley(pos2(ecran.center().x - g.size().x * 0.5, y - g.size().y * 0.5), g, c::TEXT_DIM());
        }
    } else {
        // Sur une image, le bouton se range dans le coin : on doit la voir.
        let (libelle, icone) = if s.regarde { ("Arrêter", Icon::Close) } else { ("Regarder", Icon::Play) };
        let bouton = ui::Bouton::new(libelle).icone(icone).taille(Taille::S);
        let bouton = if s.regarde { bouton } else { bouton.principal() };
        let coin = Rect::from_min_max(pos2(ecran.left(), ecran.bottom() - 28.0 - espace::M), ecran.max - vec2(espace::M, espace::M));
        let (zone, sens) = if s.apercu.is_some() {
            (coin, egui::Layout::right_to_left(egui::Align::Center))
        } else {
            let y = ecran.center().y + ecran.height() * 0.27;
            (Rect::from_center_size(pos2(ecran.center().x, y), vec2(ecran.width(), 28.0)), egui::Layout::top_down(egui::Align::Center))
        };
        let clic = ui.scope_builder(egui::UiBuilder::new().max_rect(zone).layout(sens), |ui| bouton.show(ui)).inner.clicked();
        if clic {
            sortie.actions.push(Action::Regarder(p.id));
        }
    }

    // --- Qui ---
    let r = 16.0;
    let centre = pos2(ecran.left() + r * 1.45, ecran.bottom() + marge + LIGNE * 0.5);
    avatar(&peintre, centre, r, p, voix, fond_de_tuile(survol));
    let gauche = centre.x + r * 1.45 + espace::S;
    let largeur = ecran.right() - gauche - espace::XS;
    let detail = Detail::de(p, false);
    let seul = matches!(detail, Detail::Rien) && (p.moi || !(survol || volume_change(p)));
    let y = if seul { centre.y } else { centre.y - 9.0 };
    nom_a_gauche(ui, &peintre, pos2(gauche, y), p, texte::CORPS, largeur);
    // Le réglage du volume prend la ligne du jeu, le temps d'un survol.
    let ligne = Rect::from_min_size(pos2(gauche, centre.y), vec2(largeur.min(240.0), 20.0));
    if !volume(ui, ligne, p, survol, matches!(detail, Detail::Rien), sortie) {
        detail.peindre(ui, &peintre, Ancre::Gauche(gauche), centre.y + 10.0, texte::PETIT, largeur);
    }
    Rect::from_center_size(centre, Vec2::splat(2.0 * r))
}

// ---------------------------------------------------------------------
// Les morceaux
// ---------------------------------------------------------------------

fn une_ligne(ui: &Ui, t: &str, police: FontId, couleur: Color32, largeur: f32) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(t.to_owned(), police, couleur);
    job.wrap = egui::text::TextWrapping::truncate_at_width(largeur.max(0.0));
    ui.fonts_mut(|f| f.layout_job(job))
}

fn image_arrondie(p: &Painter, rect: Rect, rayon: u8, image: &egui::TextureHandle) {
    let entiere = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
    p.add(egui::epaint::RectShape::filled(rect, CornerRadius::same(rayon), Color32::WHITE).with_texture(image.id(), entiere));
}

/// L'avatar, l'onde de sa voix derrière lui, et la pastille de ce qu'il a
/// coupé. `fond` : la couleur de la tuile.
fn avatar(p: &Painter, centre: Pos2, r: f32, qui: &Personne, voix: Voix, fond: Color32) {
    // Sa couleur éclaire la tuile, un peu plus fort quand il parle.
    // Deux halos l'un sur l'autre : le bord du grand ne se devine plus.
    let lueur = 9.0 + 15.0 * voix.niveau;
    ui::glow(p, centre, r * 3.4, c::translucide(qui.couleur, lueur as u8));
    ui::glow(p, centre, r * 2.1, c::translucide(qui.couleur, lueur as u8));
    if voix.niveau > 0.0 {
        let ampleur = r * ONDE * voix.niveau;
        onde(p, centre, r, ampleur, voix.phase, c::translucide(c::SPEAK(), 70));
        onde(p, centre, r, ampleur * 0.62, 2.1 - voix.phase, c::translucide(c::SPEAK(), 130));
    }

    match (&qui.photo, qui.genre) {
        (Some(photo), Genre::Membre | Genre::Invite) => {
            image_arrondie(p, Rect::from_center_size(centre, Vec2::splat(2.0 * r)), r.round() as u8, photo);
        }
        (_, genre) => {
            p.circle_filled(centre, r, c::melanger(c::BG_RAISED(), qui.couleur, 0.24));
            let signe = match genre {
                Genre::Bot => "♪".to_string(),
                _ => qui.nom.chars().find(|c| c.is_alphanumeric()).map_or("?".into(), |c| c.to_uppercase().to_string()),
            };
            p.text(centre, egui::Align2::CENTER_CENTER, signe, FontId::proportional(r * 0.95), qui.couleur);
        }
    }
    let anneau = c::melanger(c::melanger(fond, qui.couleur, 0.45), c::SPEAK(), (voix.niveau * 3.0).min(1.0));
    p.circle_stroke(centre, r, Stroke::new(1.5 + 1.5 * (voix.niveau * 3.0).min(1.0), anneau));

    let (icone, coupure) = match (qui.sourd, qui.micro) {
        (Coupure::Non, Coupure::Non) => return,
        (Coupure::Non, micro) => (Icon::MicOff, micro),
        (sourd, _) => (Icon::HeadphonesOff, sourd),
    };
    let teinte = if coupure == Coupure::Moderateur { c::WARN() } else { c::DANGER() };
    let rp = (r * 0.3).clamp(8.0, 16.0);
    let ou = centre + Vec2::splat(r * 0.74);
    p.circle_filled(ou, rp + 2.5, fond);
    p.circle_filled(ou, rp, c::melanger(c::BG_DEEP(), teinte, 0.18));
    icones::draw(p, Rect::from_center_size(ou, Vec2::splat(rp * 1.2)), icone, teinte);
}

/// Un contour souple autour de l'avatar, plein contre lui et fondu au bord.
fn onde(p: &Painter, centre: Pos2, r: f32, ampleur: f32, phase: f32, couleur: Color32) {
    const COTES: usize = 72;
    let mut maille = egui::Mesh::default();
    for i in 0..=COTES {
        let a = i as f32 / COTES as f32 * TAU;
        let bosse = (2.0 * a + phase).sin() + 0.7 * (3.0 * a - 1.3 * phase).sin() + 0.45 * (5.0 * a + 0.7 * phase).sin();
        let bord = r + 1.0 + ampleur * (0.68 + 0.32 * bosse / 2.15);
        let dir = vec2(a.cos(), a.sin());
        maille.colored_vertex(centre + dir * (r - 2.0), couleur);
        maille.colored_vertex(centre + dir * bord, Color32::TRANSPARENT);
    }
    for i in 0..COTES as u32 {
        let k = 2 * i;
        maille.add_triangle(k, k + 1, k + 2);
        maille.add_triangle(k + 1, k + 3, k + 2);
    }
    p.add(Shape::mesh(maille));
}

/// Les places vides, de part et d'autre de qui est seul.
fn silhouettes(p: &Painter, centre: Pos2, r: f32, rect: Rect) {
    for (i, part) in [(1.0, 0.74), (2.0, 0.56)] {
        let rs = r * part;
        let x = r * (0.9 + 1.55 * i);
        if x + rs + espace::L > rect.width() * 0.5 {
            return;
        }
        for cote in [-1.0, 1.0] {
            let c0 = centre + vec2(cote * x, r * 0.12 * i);
            let filet = c::melanger(c::BG_BASE(), c::BORDER_STRONG(), 0.75 / i);
            p.circle_stroke(c0, rs, Stroke::new(1.5_f32, filet));
            icones::draw(p, Rect::from_center_size(c0, Vec2::splat(rs * 0.95)), Icon::User, filet);
        }
    }
}

/// L'écran d'un stream dont on n'a pas encore d'image.
fn ecran_sans_image(p: &Painter, rect: Rect, couleur: Color32) {
    let p = p.with_clip_rect(rect.intersect(p.clip_rect()));
    ui::glow(&p, rect.center() - vec2(0.0, rect.height() * 0.1), rect.width() * 0.55, c::translucide(couleur, 34));
    let cote = (rect.height() * 0.34).clamp(28.0, 84.0);
    let ou = Rect::from_center_size(rect.center() - vec2(0.0, rect.height() * 0.1), Vec2::splat(cote));
    icones::draw(&p, ou, Icon::Screen, c::melanger(c::BG_RAISED(), couleur, 0.6));
}

/// « EN DIRECT », et combien regardent.
fn en_direct(ui: &Ui, p: &Painter, coin: Pos2, spectateurs: usize) {
    let mot = match spectateurs {
        0 => "EN DIRECT".to_string(),
        n => format!("EN DIRECT · {n}"),
    };
    let g = une_ligne(ui, &mot, police::moyenne(ui.ctx(), texte::MINUSCULE), c::BG_DEEP(), f32::INFINITY);
    let cadre = Rect::from_min_size(coin, g.size() + vec2(2.0 * espace::S, espace::XS));
    p.rect_filled(cadre, CornerRadius::same(rayon::S), c::DANGER());
    p.galley(cadre.center() - g.size() * 0.5, g, c::BG_DEEP());
}

/// Ce qui suit le nom : « INVITÉ », « BOT », ou un téléphone.
fn largeur_du_signe(p: &Personne) -> f32 {
    match (p.genre, p.mobile) {
        (Genre::Invite, _) => 46.0,
        (Genre::Bot, _) => 32.0,
        (Genre::Membre, true) => 20.0,
        (Genre::Membre, false) => 0.0,
    }
}

fn nom(ui: &Ui, p: &Painter, centre: Pos2, qui: &Personne, taille: f32, largeur: f32) {
    let signe = largeur_du_signe(qui);
    let g = une_ligne(ui, &qui.nom, police::moyenne(ui.ctx(), taille), qui.couleur, largeur - signe);
    let gauche = centre.x - (g.size().x + signe) * 0.5;
    poser_le_nom(p, pos2(gauche, centre.y), qui, g);
}

fn nom_a_gauche(ui: &Ui, p: &Painter, gauche: Pos2, qui: &Personne, taille: f32, largeur: f32) {
    let g = une_ligne(ui, &qui.nom, police::moyenne(ui.ctx(), taille), qui.couleur, largeur - largeur_du_signe(qui));
    poser_le_nom(p, gauche, qui, g);
}

fn poser_le_nom(p: &Painter, gauche: Pos2, qui: &Personne, g: Arc<Galley>) {
    let apres = pos2(gauche.x + g.size().x + espace::S, gauche.y);
    p.galley(pos2(gauche.x, gauche.y - g.size().y * 0.5), g, qui.couleur);
    match qui.genre {
        Genre::Invite => {
            ui::peindre_etiquette(p, apres, "INVITÉ", c::INVITE());
        }
        Genre::Bot => {
            ui::peindre_etiquette(p, apres, "BOT", c::ACCENT());
        }
        Genre::Membre if qui.mobile => {
            icones::draw(p, Rect::from_min_size(apres - vec2(0.0, 7.0), Vec2::splat(14.0)), Icon::Telephone, c::TEXT_DIM());
        }
        Genre::Membre => {}
    }
}

/// La ligne sous le nom : la partie en cours, sinon ce qui est coupé.
enum Detail<'a> {
    Rien,
    Jeu(&'a Jeu),
    Mot(&'static str, Color32),
}

enum Ancre {
    Gauche(f32),
    Milieu(f32),
}

impl<'a> Detail<'a> {
    fn de(p: &'a Personne, seul: bool) -> Self {
        if let Some(jeu) = &p.jeu {
            return Detail::Jeu(jeu);
        }
        match (p.sourd, p.micro) {
            (Coupure::Moderateur, _) => Detail::Mot("rendu sourd par un modérateur", c::WARN()),
            (_, Coupure::Moderateur) => Detail::Mot("micro coupé par un modérateur", c::WARN()),
            (Coupure::Soi, _) => Detail::Mot("n'écoute pas", c::TEXT_FAINT()),
            (_, Coupure::Soi) => Detail::Mot("micro coupé", c::TEXT_FAINT()),
            _ if seul => Detail::Mot("personne d'autre ici pour l'instant", c::TEXT_FAINT()),
            _ => Detail::Rien,
        }
    }

    fn peindre(&self, ui: &Ui, p: &Painter, ancre: Ancre, y: f32, taille: f32, largeur: f32) {
        let (texte, couleur, score) = match self {
            Detail::Rien => return,
            Detail::Mot(mot, couleur) => (*mot, *couleur, None),
            Detail::Jeu(jeu) => (jeu.ligne.as_str(), c::TEXT_DIM(), jeu.score),
        };
        // Le score d'abord : une ligne trop longue se coupe avant lui.
        let score = score.map(|(nous, eux)| {
            let teinte = match nous.cmp(&eux) {
                std::cmp::Ordering::Greater => c::ACCENT(),
                std::cmp::Ordering::Less => c::DANGER(),
                std::cmp::Ordering::Equal => c::TEXT(),
            };
            (une_ligne(ui, &format!("{nous} – {eux}"), police::moyenne(ui.ctx(), taille), teinte, largeur), teinte)
        });
        let pris = score.as_ref().map_or(0.0, |(g, _)| g.size().x + espace::M);
        let g = une_ligne(ui, texte, FontId::proportional(taille), couleur, largeur - pris);
        let mut x = match ancre {
            Ancre::Gauche(x) => x,
            Ancre::Milieu(x) => x - (g.size().x + pris) * 0.5,
        };
        let suite = g.size().x + espace::M;
        p.galley(pos2(x, y - g.size().y * 0.5), g, couleur);
        x += suite;
        if let Some((g, teinte)) = score {
            p.galley(pos2(x, y - g.size().y * 0.5), g, teinte);
        }
    }
}

/// Le volume de quelqu'un : une piste au survol de sa tuile ; `au_repos`, sa
/// valeur, si on l'a changée. Rien pour soi. Vrai si la piste se montre.
fn volume(ui: &mut Ui, rect: Rect, p: &Personne, survol: bool, au_repos: bool, sortie: &mut Sortie) -> bool {
    if p.moi {
        return false;
    }
    const BOUTON: f32 = 6.0;
    let id = ui.scope_id().with(("volume", p.id));
    // Le clavier y arrive aussi, et un glisser peut sortir de la tuile.
    let tenu = ui.ctx().is_being_dragged(id) || ui.memory(|m| m.has_focus(id));
    let dit = format!("{:.0} %", p.volume * 100.0);
    let change = volume_change(p);
    let teinte = if change { c::TEXT() } else { c::TEXT_DIM() };
    let icone = |centre: Pos2, couleur| icones::draw(ui.painter(), Rect::from_center_size(centre, Vec2::splat(14.0)), Icon::Volume, couleur);
    if !(survol || tenu) {
        // La piste reste joignable au clavier sans se montrer.
        ui.interact(rect, id, Sense::click_and_drag());
        if change && au_repos {
            let g = une_ligne(ui, &dit, FontId::proportional(texte::PETIT), c::TEXT_DIM(), rect.width());
            let gauche = rect.center().x - (g.size().x + 18.0) * 0.5;
            icone(pos2(gauche + 7.0, rect.center().y), c::TEXT_FAINT());
            ui.painter().galley(pos2(gauche + 18.0, rect.center().y - g.size().y * 0.5), g, c::TEXT_DIM());
        }
        return false;
    }

    let r = ui.interact(rect, id, Sense::click_and_drag());
    let g = une_ligne(ui, &dit, FontId::proportional(texte::PETIT), teinte, rect.width());
    let (gauche, droite) = (rect.left() + 20.0 + BOUTON, rect.right() - 38.0 - BOUTON);
    let course = (droite - gauche).max(1.0);
    let mut v = p.volume;
    if let Some(pos) = r.interact_pointer_pos().filter(|_| r.dragged() || r.clicked()) {
        v = volume_au_point((pos.x - gauche) / course);
    }
    if r.double_clicked() {
        v = 1.0;
    }
    if r.has_focus() {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
        let pas = ui.input(|i| i.num_presses(egui::Key::ArrowRight) as f32 - i.num_presses(egui::Key::ArrowLeft) as f32);
        v = (v + pas * 0.05).clamp(0.0, VOLUME_MAX);
    }
    r.widget_info(|| egui::WidgetInfo::slider(true, f64::from(v * 100.0), format!("volume de {}", p.nom)));
    if v != p.volume {
        sortie.actions.push(Action::Volume(p.id, v));
    }

    let y = rect.center().y;
    icone(pos2(rect.left() + 7.0, y), teinte);
    let x = |v: f32| gauche + (v / VOLUME_MAX).clamp(0.0, 1.0) * course;
    let piste = |a: f32, b: f32| Rect::from_min_max(pos2(a, y - 2.0), pos2(b, y + 2.0));
    let peintre = ui.painter();
    peintre.rect_filled(piste(gauche, droite), CornerRadius::same(2), ki_ui::theme::creux());
    peintre.rect_filled(piste(gauche, x(v)), CornerRadius::same(2), c::ACCENT());
    // Le repère des 100 %, où la piste accroche.
    peintre.rect_filled(Rect::from_center_size(pos2(x(1.0), y), vec2(2.0, 8.0)), CornerRadius::ZERO, c::BORDER_STRONG());
    if r.hovered() || tenu {
        peintre.circle_filled(pos2(x(v), y), BOUTON + 4.0, c::translucide(c::ACCENT(), 50));
    }
    peintre.circle_filled(pos2(x(v), y), BOUTON, c::TEXT());
    peintre.galley(pos2(rect.right() - g.size().x, y - g.size().y * 0.5), g, teinte);
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("son volume, pour toi seul — double-clic : 100 %");
    sortie.dessus = Some(r);
    true
}

fn volume_change(p: &Personne) -> bool {
    (p.volume - 1.0).abs() > 0.004
}

/// Le volume sous la souris, à `part` de la piste : par pas de 1 %, et 100 %
/// accroche un peu.
fn volume_au_point(part: f32) -> f32 {
    let v = (part.clamp(0.0, 1.0) * VOLUME_MAX * 100.0).round() / 100.0;
    if (v - 1.0).abs() <= 0.04 {
        1.0
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn personne(id: u64) -> Personne {
        Personne {
            id,
            nom: format!("joueur {id}"),
            couleur: c::INFO(),
            photo: None,
            genre: Genre::Membre,
            moi: id == 1,
            mobile: false,
            parle: false,
            niveau: 0.0,
            micro: Coupure::Non,
            sourd: Coupure::Non,
            jeu: None,
            volume: 1.0,
            stream: None,
        }
    }

    /// De 1 à 12, en grand comme en demi-écran : chaque tuile garde sa taille
    /// minimale, reste dans la largeur, et n'en recouvre aucune autre.
    #[test]
    fn la_grille_tient_dans_sa_place() {
        for place in [vec2(1400.0, 860.0), vec2(780.0, 640.0), vec2(456.0, 620.0), vec2(456.0, 260.0)] {
            for n in 1..=12 {
                let d = disposer(n, place);
                let tuiles: Vec<Rect> = (0..n).map(|i| d.place(i, n, place.x)).collect();
                for (i, t) in tuiles.iter().enumerate() {
                    assert!(t.width() >= TUILE_MIN.x && t.height() >= TUILE_MIN.y, "{n} dans {place:?} : {t:?}");
                    assert!(t.left() >= -0.1 && t.right() <= place.x + 0.1, "{n} dans {place:?} : {t:?}");
                    assert!(t.bottom() <= d.hauteur() + 0.1);
                    assert!(tuiles[..i].iter().all(|u| !u.shrink(0.5).intersects(t.shrink(0.5))));
                }
            }
        }
    }

    #[test]
    fn la_grille_remplit_la_place_sans_defiler_quand_elle_peut() {
        let large = vec2(780.0, 640.0);
        for n in 1..=12 {
            let d = disposer(n, large);
            assert!((d.hauteur() - large.y).abs() < 0.5, "{n} : {d:?}");
        }
        assert_eq!(disposer(1, large).colonnes, 1);
        assert_eq!(disposer(2, large).colonnes, 2, "côte à côte sur un écran large");
        assert_eq!(disposer(2, vec2(456.0, 700.0)).colonnes, 1, "l'un sous l'autre en demi-écran");
        let bas = vec2(456.0, 260.0);
        assert!(disposer(10, bas).hauteur() > bas.y, "trop de monde : ça défile");
    }

    /// Une rangée qui n'est pas pleine se centre.
    #[test]
    fn la_derniere_rangee_se_centre() {
        let place = vec2(780.0, 640.0);
        let d = disposer(5, place);
        assert_eq!((d.colonnes, d.rangees), (3, 2));
        let (gauche, droite) = (d.place(3, 5, place.x), d.place(4, 5, place.x));
        assert!((gauche.left() - (place.x - droite.right())).abs() < 0.1);
    }

    #[test]
    fn la_voix_monte_vite_retombe_doucement_et_s_arrete() {
        let mut v = Voix::default();
        v.avancer(0.8, 0.05);
        let montee = v.niveau;
        assert!(montee > 0.45, "{montee}");
        v.avancer(0.0, 0.05);
        assert!(v.niveau > montee * 0.7, "elle ne tombe pas d'un coup");
        for _ in 0..60 {
            v.avancer(0.0, 0.05);
        }
        assert_eq!(v.niveau, 0.0);
        let phase = v.phase;
        v.avancer(0.0, 0.05);
        assert_eq!(v.phase, phase, "au silence, rien ne tourne");
    }

    #[test]
    fn l_onde_suit_la_voix_et_seulement_la_voix() {
        assert_eq!(force(0.0), 0.0);
        assert!(force(0.02) < force(0.1) && force(0.1) < force(0.4));
        assert_eq!(force(1.0), 1.0);
        let bruit = Personne { niveau: 0.3, ..personne(2) };
        assert_eq!(cible(&bruit), 0.0, "un niveau sans parole ne montre rien");
        let inaudible = Personne { parle: true, ..personne(2) };
        assert!(cible(&inaudible) > 0.0, "il parle, même si on ne l'entend pas");
    }

    /// Sans mouvement : qui parle s'allume, et rien ne redemande d'image.
    #[test]
    fn sans_animation_rien_ne_bouge() {
        let mut scene = Scene { anime: false, ..Scene::default() };
        let qui = [Personne { parle: true, niveau: 0.4, ..personne(2) }];
        scene.suivre(&qui, 0.05);
        let avant = scene.voix[&2];
        scene.suivre(&[Personne { niveau: 0.1, ..qui[0].clone() }], 0.05);
        assert_eq!(scene.voix[&2], avant);
        assert!(avant.niveau > 0.0 && !scene.vivante());
        scene.suivre(&[], 0.05);
        assert!(scene.voix.is_empty(), "parti, on l'oublie");
    }

    #[test]
    fn le_volume_accroche_a_cent() {
        assert_eq!(volume_au_point(0.5), 1.0);
        assert_eq!(volume_au_point(0.515), 1.0);
        assert_eq!(volume_au_point(-1.0), 0.0);
        assert_eq!(volume_au_point(3.0), VOLUME_MAX);
        assert_eq!(volume_au_point(0.3), 0.6);
    }

    /// Montrer la scène ne règle rien : un volume venu d'ailleurs, même mal
    /// rond, ne repart pas arrondi. Et chacun a sa tuile, en grille ou en
    /// bande.
    #[test]
    fn dessiner_ne_demande_rien() {
        let ctx = egui::Context::default();
        let stream = |regarde| Some(Stream { apercu: None, spectateurs: 2, regarde });
        let qui = [
            personne(1),
            Personne { volume: 0.7312, stream: stream(false), ..personne(2) },
            Personne { parle: true, niveau: 0.2, stream: stream(true), genre: Genre::Invite, ..personne(3) },
        ];
        let mut scene = Scene::default();
        scene.suivre(&qui, 0.05);
        ctx.run_ui(Default::default(), |ui| {
            for sortie in [scene.grille(ui, &qui), scene.bande(ui, &qui)] {
                assert!(sortie.actions.is_empty());
                assert!(sortie.vivante);
                assert_eq!(sortie.tuiles.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [1, 2, 3]);
            }
        })
        .drop_without_applying_deltas();
    }
}
