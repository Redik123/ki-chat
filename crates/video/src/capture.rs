//! Capture d'écran ou de fenêtre : ce que l'on diffuse, et d'où.
//!
//! Les types que l'interface manipule (source, écrans, fenêtres, trames,
//! drapeaux) vivent ici et sont les mêmes partout. La capture elle-même est
//! une affaire de système : Windows.Graphics.Capture sous Windows
//! (`wgc.rs`) ; ailleurs, rien encore — `absent.rs` le dit au lieu de
//! planter, et le reste du pipeline (décodage, visionnage) reste entier.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::Arc;
use std::time::Duration;

use crate::stats::StageStats;

#[cfg(windows)]
mod wgc;
#[cfg(windows)]
pub use wgc::{list_monitors, list_windows, start_capture, Control, ScreenGrab};
#[cfg(windows)]
pub(crate) use wgc::retrouver;

#[cfg(not(windows))]
mod absent;
#[cfg(not(windows))]
pub use absent::{list_monitors, list_windows, start_capture, Control};

/// Ce que l'on diffuse : un écran entier ou une seule fenêtre.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureSource {
    /// Un moniteur par son rang d'énumération (1 = premier) ; 0 = le
    /// principal, quel que soit son rang.
    Monitor(usize),
    /// Une fenêtre : retrouvée par son handle tant qu'elle vit, sinon par
    /// son titre, sinon par son programme.
    Window(Fenetre),
}

/// La fenêtre qu'on capture, et de quoi la retrouver quand son titre
/// change : un onglet de navigateur, un jeu qui écrit la carte en cours. Le
/// titre seul la perdait au premier redémarrage de la capture (un réglage
/// changé, l'encodeur qui baisse d'un cran) : « fenêtre introuvable », et le
/// stream s'arrêtait.
#[derive(Clone, Debug, Default)]
pub struct Fenetre {
    /// Son titre au moment du choix, sans espaces de bord.
    pub titre: String,
    /// Le programme qui la tient (« valorant.exe ») ; vide si inconnu.
    pub processus: String,
    /// Son handle Windows au moment du choix ; 0 si inconnu — un réglage
    /// relu d'un lancement précédent : le handle meurt avec sa fenêtre.
    pub handle: isize,
}

impl Fenetre {
    /// Une fenêtre connue par son seul titre (un réglage d'avant).
    pub fn par_titre(titre: impl Into<String>) -> Self {
        Self { titre: titre.into(), ..Self::default() }
    }
}

/// Deux handles connus se comparent entre eux : c'est la même fenêtre,
/// même si son titre a changé. Sinon, le titre.
impl PartialEq for Fenetre {
    fn eq(&self, autre: &Self) -> bool {
        if self.handle != 0 && autre.handle != 0 {
            self.handle == autre.handle
        } else {
            self.titre == autre.titre
        }
    }
}

impl Eq for Fenetre {}

impl Default for CaptureSource {
    fn default() -> Self {
        Self::Monitor(0)
    }
}

/// Un écran tel que le sélecteur le présente.
#[derive(Clone, Debug)]
pub struct MonitorInfo {
    /// Rang d'énumération, à donner à `CaptureSource::Monitor`.
    pub index: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

/// Une fenêtre capturable, telle que le sélecteur la présente.
#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub title: String,
    /// Nom de l'exécutable (« valorant.exe »), pour reconnaître le jeu
    /// derrière un titre de fenêtre obscur.
    pub process: String,
    /// Son handle Windows.
    pub handle: isize,
}

impl WindowInfo {
    /// La fenêtre à donner à `CaptureSource::Window`.
    pub fn cible(&self) -> Fenetre {
        Fenetre { titre: self.title.clone(), processus: self.process.clone(), handle: self.handle }
    }
}


/// Une trame BGRA serrée, dimensions comprises.
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    /// L'instant où la capture l'a reçue du compositeur : c'est lui qui
    /// date l'image, pas celui où le pipeline s'en saisit.
    pub instant: std::time::Instant,
}

/// Tout ce que le thread de capture reçoit à sa création.
pub struct CaptureFlags {
    pub stats: Arc<StageStats>,
    pub tx: SyncSender<CapturedFrame>,
    /// Tampons rendus par le pipeline, à réutiliser.
    pub recycle: Receiver<Vec<u8>>,
    /// Levé quand la source disparaît (fenêtre fermée) : plus aucune trame
    /// ne viendra, c'est à l'appelant de conclure.
    pub closed: Arc<AtomicBool>,
    /// Écart minimal entre deux trames retenues : la cadence demandée,
    /// tenue ici quel que soit le rythme auquel Windows livre.
    pub interval: Duration,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Le même handle, c'est la même fenêtre, quel que soit son titre du
    /// moment ; sans handle d'un côté, le titre décide.
    #[test]
    fn une_fenetre_reste_elle_meme_quand_son_titre_change() {
        let choisie = Fenetre { titre: "YouTube - Brave".into(), processus: "brave.exe".into(), handle: 42 };
        let plus_tard = Fenetre { titre: "Twitch - Brave".into(), processus: "brave.exe".into(), handle: 42 };
        let une_autre = Fenetre { titre: "YouTube - Brave".into(), processus: "brave.exe".into(), handle: 7 };
        assert_eq!(choisie, plus_tard);
        assert_ne!(choisie, une_autre);
        assert_eq!(Fenetre::par_titre("YouTube - Brave"), choisie);
        assert_ne!(Fenetre::par_titre("Twitch - Brave"), choisie);
        assert_eq!(CaptureSource::Window(plus_tard), CaptureSource::Window(choisie));
    }
}
