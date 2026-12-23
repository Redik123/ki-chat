//! Le changeur de voix par réseau de neurones, au fil de l'eau et en Rust pur.
//!
//! Le modèle est celui de Beatrice 2 (Project Beatrice, licence MIT) : il
//! reconnaît ce qui se dit et à quelle hauteur, puis le redit avec une autre
//! voix. Seule l'exécution est ici ; les poids se téléchargent à part.

mod calcul;
mod conduit;
mod couches;
mod modele;
mod poids;

pub use conduit::{mesurer, Conduit, BLOC};
pub use modele::{Flux, Modele, Voix};
pub use poids::Poids;
