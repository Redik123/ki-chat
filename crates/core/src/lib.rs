//! ki-core : le cœur du client ki-chat, sans interface.
//!
//! - [`net`] : la connexion au serveur (QUIC) et le moteur voix qu'elle
//!   alimente, pilotés depuis un fil à part ;
//! - [`etat`] : l'état du client (salons, membres, fil, non-lus, vocal),
//!   tenu à jour d'après les messages du serveur ;
//! - [`prives`] : les messages privés, à deux, effacés au bout de 48 heures ;
//! - [`flux`] : les trames d'un partage d'écran, scellées, ouvertes, remises en
//!   ordre ;
//! - [`markup`] : la mise en forme des messages et la détection des
//!   mentions ;
//! - [`apparence`] : les couleurs des pseudos et des rangs, celles du PC ;
//! - [`debit`] : le débit de la voix et sa protection, selon les pertes et
//!   le salon HD ;
//! - [`maj`] : la vérification des mises à jour signées.

pub mod apparence;
pub mod debit;
pub mod etat;
pub mod flux;
pub mod fmp4;
pub mod maj;
pub mod net;
pub mod prives;

// Le découpage d'un message et son rendu en HTML vivent avec le protocole :
// le serveur les lit aussi, pour la page des invités. Les clients les
// trouvent ici, comme avant.
pub use ki_protocol::{markup, rendu_html};
