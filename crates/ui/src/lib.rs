//! ki-ui : la boîte à outils d'interface de ki-chat, par-dessus egui.
//!
//! - [`jetons`] : les couleurs, et les échelles des espacements, des rayons
//!   et des tailles de texte. Une seule source, pour que les écrans se
//!   ressemblent — le code en comptait douze tailles de texte et neuf
//!   espacements, souvent à un demi-point les uns des autres.
//! - [`flex`] : la mise en page flexbox (rangées, colonnes, retour à la
//!   ligne, répartition, éléments qui grandissent), calculée par taffy.
//! - [`composants`] : les briques dessinées à la main — boutons à icône,
//!   onglets, sections et lignes de réglage, choix segmentés et en
//!   pastilles, interrupteurs, curseurs, champs, bandeaux, encarts,
//!   rappels, étiquettes, vumètres, avatars —, et [`icones`], le jeu
//!   d'icônes vectorielles qu'ils emploient.
//! - [`emoji`] : les emoji en couleur, peints avec la police emoji du
//!   système, par-dessus le texte qu'egui met en page.
//! - [`selecteur_emoji`] : le bouton sourire et son panneau — recherche
//!   en français, récents, catégories, teintes de peau.
//! - [`liste`] : la liste virtualisée, qui ne construit que ce qui se voit
//!   et garde immobile la ligne qu'on lit quand le reste bouge.
//! - [`tableau`] : un tableau de données décrit par ses colonnes — tri,
//!   colonnes masquées par priorité, rayures, survol, clic.
//! - [`fenetre`] : les fenêtres et les modales — identifiant fixe, taille
//!   bornée à l'écran, confirmations qui bloquent ce qui est derrière — et
//!   la touche Échap, qui ferme ce qui est au-dessus.
//! - [`toasts`] : les courts messages qui se posent dans un coin, se lisent
//!   et s'en vont seuls.
//! - [`typo`] : les rôles de texte (aide, libellé, corps, titres) et les
//!   tons (neutre, discret, alerte, danger…), à la place d'une taille et
//!   d'une couleur recomposées à chaque ligne.
//! - [`style`] : l'allure d'ensemble (polices, palette, espacements),
//!   installée en un appel.
//! - [`theme`] : les couleurs du thème en cours, et de quoi en changer à
//!   chaud (Sombre, Clair, Noël, Nouvel an).
//! - [`mouvement`] : « Réduire les animations » — [`mouvement::reduit`],
//!   à demander avant tout ce qui bouge pour faire joli.
//! - [`banc`] : ce qu'il faut aux bancs d'images pour se photographier dans
//!   n'importe quel thème, sans gêner.
//!
//! egui reste dessous : tout ce qui n'a pas besoin de ki-ui continue de
//! s'écrire en egui ordinaire, et ki-ui s'y mêle sans rien imposer.

pub mod banc;
pub mod composants;
pub mod emoji;
pub mod fenetre;
pub mod flex;
pub mod icones;
pub mod jetons;
pub mod liste;
pub mod mouvement;
pub mod selecteur_emoji;
pub mod style;
pub mod tableau;
pub mod theme;
pub mod toasts;
pub mod typo;
#[cfg(debug_assertions)]
mod mouchard;

pub use egui;
