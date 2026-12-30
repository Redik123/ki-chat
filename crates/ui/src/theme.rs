//! Le thème en cours : les couleurs que lisent tous les écrans, et de quoi
//! en changer à chaud.
//!
//! Les palettes viennent de [`ki_ui_base::theme`]. [`poser`] en installe
//! une : les couleurs que rendent les fonctions de [`crate::jetons::couleur`]
//! (`ACCENT()`, `BG_BASE()`…), et l'allure d'egui avec. Un écran n'a rien à
//! faire pour suivre ; il ne doit seulement pas garder une couleur d'une
//! image à l'autre.
//!
//! Lire une couleur coûte deux lectures en mémoire, sans verrou : les
//! teintes vivent dans des atomiques, une par couleur.
//!
//! Ce qui reste sombre quel que soit le thème — la barre posée sur un
//! stream, l'écran d'un Loupedeck — passe par
//! [`toujours_sombre`] et ses deux variantes.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use egui::Color32;
use ki_ui_base::Couleur;

pub use ki_ui_base::theme::{Accent, Palette, Theme, CLAIR, NOEL, NOUVEL_AN, SOMBRE};

use crate::jetons::en_egui;

const NOMMEES: usize = 19;
const PSEUDOS: usize = 8;
const SERIES: usize = 8;
const TOTAL: usize = NOMMEES + PSEUDOS + SERIES + 1;
/// Sa place : le fond le plus exigeant de la palette.
const EXIGEANT: usize = TOTAL - 1;

/// Les noms de la palette, dans l'ordre où leurs teintes sont rangées.
const NOMS: [&str; NOMMEES] = {
    let nommees = SOMBRE.nommees();
    let mut noms = [""; NOMMEES];
    let mut i = 0;
    while i < NOMMEES {
        noms[i] = nommees[i].0;
        i += 1;
    }
    noms
};

/// La palette d'origine, rangée : ce que lisent un test, un banc, ou une
/// appli qui ne pose jamais de thème.
const ORIGINE: [Color32; TOTAL] = {
    let mut t = [Color32::TRANSPARENT; TOTAL];
    let nommees = SOMBRE.nommees();
    let mut i = 0;
    while i < NOMMEES {
        t[i] = en_egui(nommees[i].1);
        i += 1;
    }
    let mut i = 0;
    while i < PSEUDOS {
        t[NOMMEES + i] = en_egui(SOMBRE.pseudos[i]);
        i += 1;
    }
    let mut i = 0;
    while i < SERIES {
        t[NOMMEES + PSEUDOS + i] = en_egui(ki_ui_base::couleur::SERIES[i]);
        i += 1;
    }
    t[EXIGEANT] = en_egui(SOMBRE.bg_raised);
    t
};

static TEINTES: [AtomicU32; TOTAL] = {
    let mut t = [const { AtomicU32::new(0) }; TOTAL];
    let mut i = 0;
    while i < TOTAL {
        t[i] = AtomicU32::new(u32::from_ne_bytes(ORIGINE[i].to_array()));
        i += 1;
    }
    t
};
static EN_CLAIR: AtomicBool = AtomicBool::new(false);
/// La palette posée n'est pas celle d'origine.
static CHANGEE: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Ce fil dessine en ce moment quelque chose de toujours sombre.
    static SOMBRE_ICI: Cell<bool> = const { Cell::new(false) };
}

#[inline]
fn teinte(i: usize) -> Color32 {
    if SOMBRE_ICI.get() {
        return ORIGINE[i];
    }
    let [r, g, b, a] = TEINTES[i].load(Ordering::Relaxed).to_ne_bytes();
    Color32::from_rgba_premultiplied(r, g, b, a)
}

/// Le thème en cours a-t-il des fonds clairs ?
#[inline]
pub fn est_clair() -> bool {
    !SOMBRE_ICI.get() && EN_CLAIR.load(Ordering::Relaxed)
}

/// Le fond où un texte ressort le moins, parmi ceux du thème : une couleur
/// venue d'ailleurs qui se lit là se lit partout.
#[inline]
pub fn fond_exigeant() -> Color32 {
    teinte(EXIGEANT)
}

/// Pose une palette : les couleurs de tous les écrans, l'allure d'egui, et
/// une image de plus pour chaque fenêtre. À appeler entre deux images —
/// au milieu d'une, le haut de l'écran aurait l'ancien thème et le bas le
/// nouveau.
pub fn poser(ctx: &egui::Context, palette: &Palette) {
    let nommees = palette.nommees().map(|(_, c)| c);
    let toutes = nommees.iter().chain(&palette.pseudos).copied().chain(palette.series()).chain([palette.fond_exigeant()]);
    for (case, c) in TEINTES.iter().zip(toutes) {
        case.store(u32::from_ne_bytes(en_egui(c).to_array()), Ordering::Relaxed);
    }
    EN_CLAIR.store(palette.clair, Ordering::Relaxed);
    CHANGEE.store(*palette != SOMBRE, Ordering::Relaxed);
    crate::style::rafraichir(ctx);
    // Les fenêtres détachées dorment tant que rien n'y bouge.
    let fenetres: Vec<egui::ViewportId> = ctx.input(|i| i.raw.viewports.keys().copied().collect());
    for fenetre in fenetres {
        ctx.request_repaint_of(fenetre);
    }
}

/// Lit la palette sombre d'origine, quel que soit le thème : pour ce qui
/// part vers un autre écran (les touches d'un Loupedeck). Pour une partie de
/// la fenêtre, [`contexte_toujours_sombre`] ou [`ui_toujours_sombre`], qui
/// changent aussi l'allure des widgets d'egui.
pub fn toujours_sombre<R>(dessiner: impl FnOnce() -> R) -> R {
    /// Rend l'état d'avant même si le dessin panique.
    struct Remettre(bool);
    impl Drop for Remettre {
        fn drop(&mut self) {
            SOMBRE_ICI.set(self.0);
        }
    }
    let _remettre = Remettre(SOMBRE_ICI.replace(true));
    dessiner()
}

/// [`toujours_sombre`], pour ce qui s'ouvre par-dessus la fenêtre — la
/// visionneuse, l'atelier : un écran noir, quel que soit le thème. Ses
/// menus et ses bulles le sont aussi.
pub fn contexte_toujours_sombre<R>(ctx: &egui::Context, dessiner: impl FnOnce() -> R) -> R {
    // Le thème d'origine l'est déjà : rien à changer, rien à copier.
    if SOMBRE_ICI.get() || !CHANGEE.load(Ordering::Relaxed) {
        return dessiner();
    }
    toujours_sombre(|| {
        let avant = ctx.global_style();
        let mut sombre = (*avant).clone();
        sombre.visuals = crate::style::allure();
        ctx.set_global_style(sombre);
        let rendu = dessiner();
        ctx.set_global_style(avant);
        rendu
    })
}

/// [`contexte_toujours_sombre`], pour un `Ui` déjà ouvert.
pub fn ui_toujours_sombre<R>(ui: &mut egui::Ui, dessiner: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let ctx = ui.ctx().clone();
    contexte_toujours_sombre(&ctx, || {
        let avant = std::mem::replace(ui.visuals_mut(), crate::style::allure());
        let rendu = dessiner(ui);
        *ui.visuals_mut() = avant;
        rendu
    })
}

/// Un trait ou un voile posé sur un fond sans en connaître la couleur : du
/// blanc translucide sur un thème sombre, du noir sur un clair.
pub fn voile(alpha: u8) -> Color32 {
    if est_clair() {
        Color32::from_black_alpha(alpha)
    } else {
        crate::jetons::couleur::translucide(Color32::WHITE, alpha)
    }
}

/// Le fond d'un rail fin — un curseur, un vumètre, une barre de progression :
/// `BG_DEEP` sur un thème sombre ; sur un clair, où il se perdrait dans le
/// blanc d'une carte, un gris qui se voit.
pub fn creux() -> Color32 {
    if est_clair() {
        courantes::BG_ACTIVE()
    } else {
        courantes::BG_DEEP()
    }
}

/// Le gris d'une jauge vide, d'un anneau, d'une case : `BG_ACTIVE`, sauf dans
/// un thème qui le teinte. Le rouge de Noël, à côté d'un vert, s'y lirait
/// comme une défaite.
pub fn neutre() -> Color32 {
    let c = courantes::BG_ACTIVE();
    let (fort, faible) = (c.r().max(c.g()).max(c.b()), c.r().min(c.g()).min(c.b()));
    if c.r() == fort && fort - faible > 40 {
        courantes::BORDER()
    } else {
        c
    }
}

/// La même couleur, un peu plus présente (un survol) : éclaircie sur un
/// thème sombre, foncée sur un clair.
pub fn appuyer(couleur: Color32, t: f32) -> Color32 {
    let vers = if est_clair() { Color32::BLACK } else { Color32::WHITE };
    crate::jetons::couleur::melanger(couleur, vers, t)
}

/// Une couleur fixe qui porte un sens (un rang VALORANT, la teinte d'un
/// graphe) telle qu'elle se lira ici : intacte dans les thèmes sombres,
/// pour lesquels elle a été choisie ; foncée juste assez dans le clair.
pub fn adapter(couleur: Color32) -> Color32 {
    if est_clair() {
        crate::jetons::couleur::lisible_sur(couleur, fond_exigeant())
    } else {
        couleur
    }
}

/// Une couleur de la base, pour dessiner une palette qui n'est pas celle en
/// cours (la vignette d'un thème).
pub const fn egui_de(c: Couleur) -> Color32 {
    en_egui(c)
}

/// Les couleurs du thème en cours, en fonctions. Leurs noms sont ceux des
/// constantes qu'elles remplacent, capitales comprises : partout où l'on
/// écrivait `theme::ACCENT`, on écrit `theme::ACCENT()`.
#[allow(non_snake_case)]
pub mod courantes {
    use super::*;

    macro_rules! couleurs {
        ($($place:literal $nom:ident $(#[$doc:meta])*;)*) => {
            $(
                $(#[$doc])*
                #[inline]
                pub fn $nom() -> Color32 {
                    teinte($place)
                }
            )*
            /// Chaque fonction lit bien la case qui porte son nom.
            #[cfg(test)]
            pub(super) const PLACES: [(usize, &str, fn() -> Color32); super::NOMMEES] =
                [$(($place, stringify!($nom), $nom)),*];
        };
    }

    couleurs! {
        0 BG_DEEP #[doc = "Fond le plus profond : zone de conversation, champs « creusés »."];
        1 BG_SIDE #[doc = "Colonne de gauche (salons, membres)."];
        2 BG_BASE #[doc = "Fond général des panneaux."];
        3 BG_RAISED #[doc = "Surfaces en relief : fenêtres, cartes, boutons."];
        4 BG_HOVER;
        5 BG_ACTIVE;
        6 BG_GHOST #[doc = "Survol très discret (lignes de message)."];
        7 BORDER;
        8 BORDER_SOFT;
        9 BORDER_STRONG #[doc = "Trait ou texte très en retrait, mais encore lisible."];
        10 TEXT;
        11 TEXT_DIM;
        12 TEXT_FAINT;
        13 ACCENT #[doc = "L'accent du thème : vert ki-chat, ou celui qu'on a choisi."];
        14 SPEAK #[doc = "Vert « quelqu'un parle », dans tous les thèmes."];
        15 DANGER;
        16 WARN;
        17 INFO;
        18 INVITE #[doc = "Les invités web : ni l'accent ni une couleur de rôle."];
    }

    /// Les huit teintes des pseudos, dans l'ordre du hachage.
    pub fn PSEUDOS() -> [Color32; 8] {
        std::array::from_fn(|i| teinte(super::NOMMEES + i))
    }

    /// Les couleurs d'une série — bandes d'un égaliseur, courbes d'un
    /// graphe.
    pub fn SERIES() -> [Color32; 8] {
        std::array::from_fn(|i| teinte(super::NOMMEES + super::PSEUDOS + i))
    }

    /// La palette, nommée : pour la montrer (la vitrine) et pour vérifier
    /// que ses copies hors de Rust la suivent.
    pub fn NOMMEES() -> [(&'static str, Color32); 19] {
        std::array::from_fn(|i| (NOMS[i], teinte(i)))
    }
}

/// Les ombres du thème en cours, en fonctions comme les [`courantes`] : sur
/// un fond clair, une ombre faite pour le sombre paraît sale.
#[allow(non_snake_case)]
pub mod ombres_courantes {
    use egui::epaint::Shadow;
    use egui::Color32;

    fn noir(alpha: u8) -> Color32 {
        Color32::from_black_alpha(if super::est_clair() { alpha / 4 } else { alpha })
    }

    /// Une carte posée sur la page.
    pub fn DOUCE() -> Shadow {
        Shadow { offset: [0, 10], blur: 30, spread: 0, color: noir(90) }
    }
    /// Un menu, une bulle : juste au-dessus.
    pub fn MENU() -> Shadow {
        Shadow { offset: [0, 6], blur: 20, spread: 0, color: noir(120) }
    }
    /// Une fenêtre, au-dessus de tout.
    pub fn LEVEE() -> Shadow {
        Shadow { offset: [0, 14], blur: 40, spread: 0, color: noir(140) }
    }
    /// Ce qui assombrit la page sous une modale ou un tiroir : on voit
    /// qu'elle est là, et qu'elle attend.
    pub fn VOILE() -> Color32 {
        Color32::from_black_alpha(if super::est_clair() { 90 } else { 150 })
    }
    /// Le bord d'un tiroir, du côté de la page : une ombre qui ne descend
    /// pas, elle s'étale de côté.
    pub fn TIROIR() -> Shadow {
        Shadow { offset: [0, 0], blur: 24, spread: 0, color: noir(140) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chaque fonction rend la couleur de son nom, et sans thème posé c'est
    /// la palette d'origine. (Poser un thème change ce que lisent tous les
    /// tests du programme : ceux qui le font vivent dans `tests/themes.rs`,
    /// un programme à part.)
    #[test]
    fn chaque_fonction_lit_sa_couleur() {
        let base = ki_ui_base::couleur::NOMMEES;
        for (place, nom, lire) in courantes::PLACES {
            assert_eq!(base[place].0, nom);
            assert_eq!(lire(), en_egui(base[place].1), "{nom}");
        }
        assert_eq!(courantes::PSEUDOS(), ki_ui_base::couleur::PSEUDOS.map(en_egui));
        assert_eq!(courantes::SERIES(), ki_ui_base::couleur::SERIES.map(en_egui));
        assert_eq!(fond_exigeant(), courantes::BG_RAISED());
        assert!(!est_clair());
    }
}
