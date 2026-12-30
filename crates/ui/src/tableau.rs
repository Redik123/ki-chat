//! Un tableau de données, décrit par ses colonnes : un classement, une
//! liste de matchs.
//!
//! - Chaque colonne a une largeur minimale et une priorité : quand la
//!   place manque, les moins prioritaires se masquent d'abord, et ce qui
//!   reste se partage entre celles qui grandissent.
//! - Un clic sur l'en-tête d'une colonne triable la trie, un second
//!   renverse le tri. Le tableau ne trie rien lui-même : il dit le tri
//!   choisi ([`Tableau::tri`]), et l'appelant range ses lignes.
//! - Un titre abrégé pour tenir dans sa colonne se dit en entier au survol
//!   ([`Colonne::info`]).
//! - Les lignes sont rayées, s'éclairent au survol, et se cliquent.
//! - Chaque colonne porte un identifiant, que le tri et le dessin des
//!   cases rendent tel quel : le plus souvent une variante d'enum. Elles
//!   se désignaient par leur rang, et en déplacer une changeait, sans une
//!   erreur, ce que le tri triait et ce que chaque case montrait.
//!
//! ```ignore
//! #[derive(Clone, Copy, PartialEq)]
//! enum Col { Membre, Rang, Sept }
//!
//! let tableau = Tableau::new("classement")
//!     .colonne(Col::Membre, Colonne::new("Membre", 160.0).grandit())
//!     .colonne(Col::Rang, Colonne::new("Rang", 90.0).priorite(2))
//!     .colonne(Col::Sept, Colonne::new("7 j", 56.0).droite().triable())
//!     .tri_par_defaut(Col::Sept, false);
//! let tri = tableau.tri(ui);
//! // … ranger `lignes` selon `tri.colonne` …
//! if let Some(i) = tableau.show(ui, lignes.len(), |ui, ligne, colonne| match colonne {
//!     Col::Membre => { … }
//!     …
//! }) { … }
//! ```

use egui::{self, Align, Align2, Color32, CornerRadius, FontId, Id, Layout, Rect, Sense, Stroke, Ui, UiBuilder, Vec2};

use crate::jetons::couleur as theme;
use crate::jetons::{espace, rayon, texte};

/// Une colonne : son titre, sa largeur minimale, et comment elle se tient.
#[derive(Clone, Debug)]
pub struct Colonne<'a> {
    titre: &'a str,
    largeur: f32,
    grandit: bool,
    priorite: u8,
    droite: bool,
    chiffre: bool,
    triable: bool,
    info: Option<&'a str>,
}

impl<'a> Colonne<'a> {
    pub fn new(titre: &'a str, largeur: f32) -> Self {
        Self { titre, largeur, grandit: false, priorite: 0, droite: false, chiffre: false, triable: false, info: None }
    }

    /// Elle prend la place qui reste (le nom d'un membre).
    pub fn grandit(mut self) -> Self {
        self.grandit = true;
        self
    }

    /// Plus elle est haute, plus tôt la colonne se masque quand la place
    /// manque ; 0 : jamais.
    pub fn priorite(mut self, priorite: u8) -> Self {
        self.priorite = priorite;
        self
    }

    /// Alignée à droite : un chiffre.
    pub fn droite(mut self) -> Self {
        self.droite = true;
        self.chiffre = true;
        self
    }

    /// Elle se trie comme un chiffre — du plus grand au plus petit d'abord —
    /// sans être alignée à droite : un rang, son icône devant.
    pub fn chiffre(mut self) -> Self {
        self.chiffre = true;
        self
    }

    /// Son en-tête se clique pour trier.
    pub fn triable(mut self) -> Self {
        self.triable = true;
        self
    }

    /// Ce que dit le survol de son en-tête : le titre en entier quand il
    /// est abrégé, ou ce que la colonne compte.
    pub fn info(mut self, info: &'a str) -> Self {
        self.info = Some(info);
        self
    }
}

/// Le tri choisi : une colonne, par son identifiant, dans un sens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tri<C> {
    pub colonne: C,
    pub croissant: bool,
}

/// Un clic sur l'en-tête de `colonne` : la trier — les chiffres du plus
/// grand au plus petit d'abord, les mots dans l'ordre —, ou renverser son
/// tri si elle l'est déjà.
pub fn basculer<C: Copy + PartialEq>(tri: Option<Tri<C>>, colonne: C, chiffre: bool) -> Tri<C> {
    match tri {
        Some(t) if t.colonne == colonne => Tri { colonne, croissant: !t.croissant },
        _ => Tri { colonne, croissant: !chiffre },
    }
}

/// Les colonnes montrées dans `largeur`, avec `ecart` entre elles : pour
/// chacune, son rang parmi toutes, son abscisse et sa largeur. Les plus
/// hautes priorités se masquent d'abord (la dernière déclarée avant les
/// autres, à priorité égale) ; la place qui reste va à celles qui
/// grandissent, ou à toutes s'il n'y en a pas.
pub fn disposer(colonnes: &[Colonne<'_>], largeur: f32, ecart: f32) -> Vec<(usize, f32, f32)> {
    let mut montrees: Vec<usize> = (0..colonnes.len()).collect();
    let besoin = |m: &[usize]| {
        m.iter().map(|&i| colonnes[i].largeur).sum::<f32>() + ecart * m.len().saturating_sub(1) as f32
    };
    while besoin(&montrees) > largeur {
        let Some(k) = montrees
            .iter()
            .enumerate()
            .filter(|(_, &i)| colonnes[i].priorite > 0)
            .max_by_key(|(k, &i)| (colonnes[i].priorite, *k))
            .map(|(k, _)| k)
        else {
            break;
        };
        montrees.remove(k);
    }
    let reste = (largeur - besoin(&montrees)).max(0.0);
    let qui_grandit: Vec<usize> = montrees.iter().copied().filter(|&i| colonnes[i].grandit).collect();
    let part = if qui_grandit.is_empty() { reste / montrees.len().max(1) as f32 } else { reste / qui_grandit.len() as f32 };
    let mut x = 0.0;
    montrees
        .into_iter()
        .map(|i| {
            let plus = if qui_grandit.is_empty() || colonnes[i].grandit { part } else { 0.0 };
            let w = colonnes[i].largeur + plus;
            let case = (i, x, w);
            x += w + ecart;
            case
        })
        .collect()
}

/// Un tableau, le temps d'une image. `C` : ce qui identifie une colonne.
pub struct Tableau<'a, C> {
    id: Id,
    identifiants: Vec<C>,
    colonnes: Vec<Colonne<'a>>,
    hauteur_ligne: f32,
    tri_defaut: Option<Tri<C>>,
    surlignee: Option<usize>,
}

impl<'a, C: Copy + PartialEq + Send + Sync + 'static> Tableau<'a, C> {
    /// La hauteur de l'en-tête.
    pub const HAUTEUR_TETE: f32 = 26.0;

    pub fn new(id_salt: impl egui::AsIdSalt) -> Self {
        Self {
            id: Id::unique(("ki-tableau", id_salt)),
            identifiants: Vec::new(),
            colonnes: Vec::new(),
            hauteur_ligne: 32.0,
            tri_defaut: None,
            surlignee: None,
        }
    }

    /// Une colonne de plus, à droite des précédentes. `identifiant` est ce
    /// que [`Tableau::tri`] et le dessin des cases rendront pour elle.
    pub fn colonne(mut self, identifiant: C, colonne: Colonne<'a>) -> Self {
        debug_assert!(!self.identifiants.contains(&identifiant), "deux colonnes portent le même identifiant");
        self.identifiants.push(identifiant);
        self.colonnes.push(colonne);
        self
    }

    pub fn hauteur_ligne(mut self, hauteur: f32) -> Self {
        self.hauteur_ligne = hauteur;
        self
    }

    /// La ligne à mettre en avant, s'il y en a une : celle dont on parle
    /// ailleurs sur la page — le point survolé d'une courbe, par exemple.
    pub fn surlignee(mut self, ligne: Option<usize>) -> Self {
        self.surlignee = ligne;
        self
    }

    /// Le tri tant qu'on n'a cliqué sur aucun en-tête.
    pub fn tri_par_defaut(mut self, colonne: C, croissant: bool) -> Self {
        self.tri_defaut = Some(Tri { colonne, croissant });
        self
    }

    /// Le tri d'origine, celui de [`Tableau::tri_par_defaut`].
    pub fn tri_d_origine(&self) -> Option<Tri<C>> {
        self.tri_defaut
    }

    /// Le tri choisi, gardé d'une image à l'autre.
    pub fn tri(&self, ui: &Ui) -> Option<Tri<C>> {
        ui.data(|d| d.get_temp::<Tri<C>>(self.id)).or(self.tri_defaut)
    }

    /// L'en-tête puis `n` lignes ; `cellule(ui, ligne, colonne)` remplit
    /// chaque case montrée, `colonne` étant l'identifiant donné à
    /// [`Tableau::colonne`]. Rend la ligne cliquée.
    pub fn show(self, ui: &mut Ui, n: usize, mut cellule: impl FnMut(&mut Ui, usize, C)) -> Option<usize> {
        let largeur = ui.available_width();
        let ecart = espace::M;
        let cases = disposer(&self.colonnes, largeur - 2.0 * espace::M, ecart);
        let hauteur = Self::HAUTEUR_TETE + n as f32 * self.hauteur_ligne;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(largeur, hauteur), Sense::hover());
        let gauche = rect.left() + espace::M;
        let tri = self.tri(ui);

        // L'en-tête : les titres en capitales, la flèche du tri.
        let tete = Rect::from_min_size(rect.min, Vec2::new(largeur, Self::HAUTEUR_TETE));
        ui.painter().line_segment([tete.left_bottom(), tete.right_bottom()], Stroke::new(1.0_f32, theme::BORDER_SOFT()));
        for &(i, x, w) in &cases {
            let c = &self.colonnes[i];
            let case = Rect::from_min_size(egui::pos2(gauche + x, tete.top()), Vec2::new(w, Self::HAUTEUR_TETE));
            let mut clic = false;
            if c.triable || c.info.is_some() {
                let sens = if c.triable { Sense::click() } else { Sense::hover() };
                let mut reponse = ui.interact(case, self.id.with(("tete", i)), sens);
                if c.triable {
                    reponse = reponse.on_hover_cursor(egui::CursorIcon::PointingHand);
                }
                if let Some(info) = c.info {
                    reponse = reponse.on_hover_text(info);
                }
                clic = c.triable && reponse.clicked();
            }
            if clic {
                let nouveau = basculer(tri, self.identifiants[i], c.chiffre);
                ui.data_mut(|d| d.insert_temp(self.id, nouveau));
            }
            let trie = tri.filter(|t| t.colonne == self.identifiants[i]);
            let couleur = if trie.is_some() { theme::TEXT_DIM() } else { theme::TEXT_FAINT() };
            let (ancre, px) = if c.droite { (Align2::RIGHT_CENTER, case.right()) } else { (Align2::LEFT_CENTER, case.left()) };
            let titre = ui.painter().text(
                egui::pos2(px, case.center().y),
                ancre,
                c.titre.to_uppercase(),
                FontId::proportional(texte::MINUSCULE),
                couleur,
            );
            if let Some(t) = trie {
                // La flèche, du côté où le titre a de la place.
                let cx = if c.droite { titre.left() - 7.0 } else { titre.right() + 7.0 };
                let cy = case.center().y;
                let pointe = if t.croissant {
                    vec![egui::pos2(cx, cy - 3.0), egui::pos2(cx + 3.5, cy + 2.5), egui::pos2(cx - 3.5, cy + 2.5)]
                } else {
                    vec![egui::pos2(cx, cy + 3.0), egui::pos2(cx - 3.5, cy - 2.5), egui::pos2(cx + 3.5, cy - 2.5)]
                };
                ui.painter().add(egui::Shape::convex_polygon(pointe, couleur, Stroke::NONE));
            }
        }

        // Les lignes : rayées, éclairées au survol, cliquables. Le texte
        // n'y est pas sélectionnable : il prendrait le clic de la ligne.
        let mut cliquee = None;
        for ligne in 0..n {
            let haut = tete.bottom() + ligne as f32 * self.hauteur_ligne;
            let bande = Rect::from_min_size(egui::pos2(rect.left(), haut), Vec2::new(largeur, self.hauteur_ligne));
            if !ui.is_rect_visible(bande) {
                continue;
            }
            let reponse = ui.interact(bande, self.id.with(("ligne", ligne)), Sense::click());
            let fond = if self.surlignee == Some(ligne) {
                theme::translucide(theme::ACCENT(), 30)
            } else if reponse.hovered() {
                theme::BG_HOVER()
            } else if ligne % 2 == 1 {
                theme::translucide(Color32::WHITE, 5)
            } else {
                Color32::TRANSPARENT
            };
            if fond != Color32::TRANSPARENT {
                ui.painter().rect_filled(bande, CornerRadius::same(rayon::M), fond);
            }
            if reponse.clicked() {
                cliquee = Some(ligne);
            }
            for &(i, x, w) in &cases {
                let case = Rect::from_min_size(egui::pos2(gauche + x, haut), Vec2::new(w, self.hauteur_ligne));
                let mise = if self.colonnes[i].droite {
                    Layout::right_to_left(Align::Center)
                } else {
                    Layout::left_to_right(Align::Center)
                };
                let mut dedans = ui.new_child(UiBuilder::new().max_rect(case).layout(mise).id_salt((self.id, ligne, i)));
                dedans.set_clip_rect(case.intersect(ui.clip_rect()));
                dedans.style_mut().interaction.selectable_labels = false;
                dedans.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                cellule(&mut dedans, ligne, self.identifiants[i]);
            }
        }
        cliquee
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colonnes() -> Vec<Colonne<'static>> {
        vec![
            Colonne::new("Membre", 160.0).grandit(),
            Colonne::new("Rang", 90.0).priorite(1),
            Colonne::new("Forme", 80.0).priorite(2),
            Colonne::new("7 j", 50.0).droite().triable(),
        ]
    }

    /// Tout tient : la place qui reste va à la colonne qui grandit.
    #[test]
    fn la_place_qui_reste_va_a_qui_grandit() {
        let cases = disposer(&colonnes(), 600.0, 8.0);
        assert_eq!(cases.iter().map(|c| c.0).collect::<Vec<_>>(), [0, 1, 2, 3]);
        let total: f32 = cases.iter().map(|c| c.2).sum::<f32>() + 3.0 * 8.0;
        assert!((total - 600.0).abs() < 0.01, "{total}");
        assert!(cases[0].2 > 160.0 && cases[1].2 == 90.0, "{cases:?}");
        assert!((cases[3].1 + cases[3].2 - 600.0).abs() < 0.01, "la dernière finit au bord");
    }

    /// La place manque : la plus haute priorité part d'abord, puis la
    /// suivante ; celles à 0 restent quoi qu'il arrive.
    #[test]
    fn les_colonnes_se_masquent_par_priorite() {
        let montrees = |l| disposer(&colonnes(), l, 8.0).iter().map(|c| c.0).collect::<Vec<_>>();
        assert_eq!(montrees(400.0), [0, 1, 3], "la forme part la première");
        assert_eq!(montrees(250.0), [0, 3]);
        assert_eq!(montrees(50.0), [0, 3], "le nom et le chiffre restent");
        let sans_grandir = [Colonne::new("a", 50.0), Colonne::new("b", 50.0)];
        let cases = disposer(&sans_grandir, 200.0, 0.0);
        assert_eq!((cases[0].2, cases[1].2), (100.0, 100.0), "sans colonne qui grandit, toutes se partagent");
    }

    /// Un premier clic trie les chiffres du plus grand au plus petit et les
    /// mots dans l'ordre ; un second renverse.
    #[test]
    fn un_clic_trie_un_second_renverse() {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Col {
            Membre,
            Sept,
        }
        let t = basculer(None, Col::Sept, true);
        assert_eq!(t, Tri { colonne: Col::Sept, croissant: false });
        assert_eq!(basculer(Some(t), Col::Sept, true), Tri { colonne: Col::Sept, croissant: true });
        assert_eq!(basculer(Some(t), Col::Membre, false), Tri { colonne: Col::Membre, croissant: true });
        // Un rang, à gauche, se trie pourtant comme un chiffre.
        let rang = Colonne::new("Rang", 90.0).chiffre();
        assert!(rang.chiffre && !rang.droite);
        assert!(Colonne::new("7 j", 50.0).droite().chiffre);
    }

    /// La bulle d'un en-tête ne le rend pas cliquable : un clic dessus ne
    /// trie rien. Une colonne qui trie et porte une bulle trie toujours.
    #[test]
    fn la_bulle_d_un_en_tete_ne_trie_pas() {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Col {
            Membre,
            Sept,
        }
        let tableau = || {
            Tableau::new("bulle")
                .colonne(Col::Membre, Colonne::new("Membre", 160.0).grandit().info("le pseudo"))
                .colonne(Col::Sept, Colonne::new("7 j", 50.0).droite().triable().info("les RR gagnés sur 7 jours"))
                .tri_par_defaut(Col::Sept, false)
        };
        let ctx = egui::Context::default();
        // Une image : le coin et la largeur du tableau, et le tri du moment.
        let image = |evenements: Vec<egui::Event>| {
            let entree = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(600.0, 300.0))),
                events: evenements,
                ..Default::default()
            };
            let mut vu = None;
            ctx.run_ui(entree, |ui| {
                vu = Some((ui.cursor().min, ui.available_width(), tableau().tri(ui)));
                tableau().show(ui, 1, |_, _, _| {});
            })
            .drop_without_applying_deltas();
            vu.expect("l'image a été dessinée")
        };
        let cliquer = |pos: egui::Pos2| {
            let bouton = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            };
            image(vec![egui::Event::PointerMoved(pos)]);
            image(vec![bouton(true)]);
            image(vec![bouton(false)]);
            image(Vec::new()).2
        };
        let (coin, largeur, tri) = image(Vec::new());
        let origine = Some(Tri { colonne: Col::Sept, croissant: false });
        assert_eq!(tri, origine);
        let milieu = Tableau::<Col>::HAUTEUR_TETE / 2.0;
        let sur_membre = coin + Vec2::new(espace::M + 20.0, milieu);
        let sur_sept = coin + Vec2::new(largeur - espace::M - 10.0, milieu);
        assert_eq!(cliquer(sur_membre), origine, "une bulle seule ne trie pas");
        assert_eq!(cliquer(sur_sept), Some(Tri { colonne: Col::Sept, croissant: true }), "la colonne qui trie, bulle ou pas");
    }

    /// Le tableau rend à chaque case l'identifiant de sa colonne, et au tri
    /// celui de la colonne triée — pas un rang : une colonne masquée par
    /// manque de place, ou déplacée dans la déclaration, n'y change rien.
    #[test]
    fn les_cases_et_le_tri_parlent_par_identifiant() {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Col {
            Membre,
            Rang,
            Forme,
            Sept,
        }
        let tableau = || {
            Tableau::new("essai")
                .colonne(Col::Membre, Colonne::new("Membre", 160.0).grandit())
                .colonne(Col::Rang, Colonne::new("Rang", 90.0).priorite(1))
                .colonne(Col::Forme, Colonne::new("Forme", 80.0).priorite(2))
                .colonne(Col::Sept, Colonne::new("7 j", 50.0).droite().triable())
                .tri_par_defaut(Col::Sept, false)
        };
        assert_eq!(tableau().tri_d_origine(), Some(Tri { colonne: Col::Sept, croissant: false }));
        for (largeur, attendues) in [
            (700.0, vec![Col::Membre, Col::Rang, Col::Forme, Col::Sept]),
            (400.0, vec![Col::Membre, Col::Rang, Col::Sept]),
            (260.0, vec![Col::Membre, Col::Sept]),
        ] {
            let ctx = egui::Context::default();
            let mut vues = Vec::new();
            let entree = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(largeur, 300.0))),
                ..Default::default()
            };
            ctx.run_ui(entree, |ui| {
                assert_eq!(tableau().tri(ui).map(|t| t.colonne), Some(Col::Sept));
                vues.clear();
                tableau().show(ui, 1, |_, _, colonne| vues.push(colonne));
            })
            .drop_without_applying_deltas();
            assert_eq!(vues, attendues, "à {largeur} px");
        }
    }
}
