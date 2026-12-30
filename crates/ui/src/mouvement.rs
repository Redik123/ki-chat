//! Les animations, et la demande de s'en passer.
//!
//! Tout ce qui bouge **pour faire joli** — un décor, une transition, un
//! halo qui respire — demande d'abord [`reduit`] :
//!
//! ```ignore
//! if ki_ui::mouvement::reduit() {
//!     // La même chose, posée : l'état final, sans le trajet.
//! } else {
//!     ctx.request_repaint_after(…);
//! }
//! ```
//!
//! Ce qui bouge pour **dire** quelque chose (un vumètre, l'anneau de qui
//! parle, le sablier d'une attente) n'est pas concerné.

use std::sync::atomic::{AtomicBool, Ordering};

static REDUIT: AtomicBool = AtomicBool::new(false);

/// Faut-il se passer des animations d'agrément ? Vrai si « Réduire les
/// animations » est coché dans la page Apparence, ou si Windows le demande
/// (Accessibilité → Effets visuels → Effets d'animation). Une simple
/// lecture : à appeler à chaque image sans se retenir, depuis n'importe
/// quel fil.
pub fn reduit() -> bool {
    REDUIT.load(Ordering::Relaxed)
}

/// Pose la réponse de [`reduit`], et règle les transitions d'egui avec.
/// Réservé à l'appli, qui connaît le réglage.
pub fn regler(ctx: &egui::Context, reduit: bool) {
    REDUIT.store(reduit, Ordering::Relaxed);
    crate::style::rafraichir(ctx);
}
