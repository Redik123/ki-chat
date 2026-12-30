//! Les images des streams offertes au reste de l'interface : l'aperçu d'un
//! stream que l'on ne regarde pas forcément, et la mosaïque de ceux que l'on
//! regarde. La scène du salon vocal s'en sert sans connaître les tuyaux.

use eframe::egui;

use crate::KiApp;

impl KiApp {
    /// La dernière image connue du stream `stream_id` : celle que l'on
    /// regarde, sinon sa vignette. `None` : pas encore d'image.
    #[allow(dead_code)]
    pub(crate) fn apercu_du_stream(&self, _stream_id: u32) -> Option<egui::TextureHandle> {
        None
    }

    /// Dessine dans `ui` la mosaïque des streams regardés, commandes
    /// comprises. Rend faux — et ne prend aucune place — s'il n'y en a pas.
    #[allow(dead_code)]
    pub(crate) fn mosaique_des_streams(&mut self, _ui: &mut egui::Ui) -> bool {
        false
    }
}
