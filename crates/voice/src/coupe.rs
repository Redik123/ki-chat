//! L'essai sans carte son : ni micro ouvert, ni son joué.
//!
//! Un ki-chat de test tourne sur la machine de quelqu'un, dont le micro et le
//! casque servent peut-être à autre chose. Couper le micro dans l'interface ne
//! suffit pas : le moteur l'ouvre quand même, et les autres programmes voient
//! leur son changer. Ici, tout le processus renonce à la carte son, et pour
//! toujours : [`couper`] se pose au tout début, rien ne la lève.
//!
//! Deux barrières, l'une derrière l'autre. Le moteur ne lance ni capture ni
//! lecture (`VoiceEngine::start`) : il reçoit et compte les paquets, sans plus.
//! Et ce qui ouvre un flux, d'où que vienne l'appel — visionneuse, clips, son
//! du jeu, page Casque —, passe par une fonction de ce crate qui demande
//! [`permise`] d'abord.
//!
//! Les versions publiées n'ont pas l'interrupteur : [`couper`] n'y existe pas,
//! et [`est_coupee`] y vaut toujours faux.

#[cfg(debug_assertions)]
static COUPEE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Coupe la carte son pour tout ce processus, jusqu'à sa fin. À appeler avant
/// tout le reste : un flux déjà ouvert ne se referme pas pour autant.
#[cfg(debug_assertions)]
pub fn couper() {
    COUPEE.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// La carte son est-elle coupée ?
pub fn est_coupee() -> bool {
    #[cfg(debug_assertions)]
    {
        COUPEE.load(std::sync::atomic::Ordering::SeqCst)
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

/// À demander avant d'ouvrir quoi que ce soit de la carte son.
pub(crate) fn permise() -> anyhow::Result<()> {
    anyhow::ensure!(!est_coupee(), "carte son coupée : ki-chat de test");
    Ok(())
}
