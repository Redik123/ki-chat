//! La carte de vœux du Nouvel an, arrêtée, large et étroite.
//!
//! `cargo run -p ki-client-gui --example banc_voeux`
//! `BANC_CAPTURE=fichier.png` : la photographie, puis se ferme.

#[path = "../src/voeux_carte.rs"]
mod voeux_carte;

use std::sync::{Arc, Mutex};

use eframe::egui;
use ki_ui::jetons::{couleur, espace, marge};

static CAPTURE: Mutex<Option<Arc<egui::ColorImage>>> = Mutex::new(None);

struct Banc(u32);

impl eframe::App for Banc {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(couleur::BG_BASE()).inner_margin(marge::egale(espace::XL)))
            .show(ui, |ui| {
                voeux_carte::dessiner(ui, 2027, u64::MAX, false);
                ui.add_space(espace::L);
                ui.scope(|ui| {
                    ui.set_max_width(300.0);
                    voeux_carte::dessiner(ui, 2027, u64::MAX, true);
                });
            });
        let Some(chemin) = std::env::var_os("BANC_CAPTURE") else { return };
        if let Some(image) = CAPTURE.lock().ok().and_then(|mut c| c.take()) {
            let fichier = std::fs::File::create(&chemin).expect("dossier de capture");
            let mut png = png::Encoder::new(std::io::BufWriter::new(fichier), image.width() as u32, image.height() as u32);
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            let octets: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
            png.write_header().and_then(|mut w| w.write_image_data(&octets)).expect("écriture du PNG");
            std::process::exit(0);
        }
        self.0 += 1;
        if self.0 == 10 {
            ui.ctx().request_screenshot(|image| {
                if let Ok(mut c) = CAPTURE.lock() {
                    *c = Some(image);
                }
            });
        }
        ui.ctx().request_repaint();
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([600.0, 540.0])
            .with_title("Banc des vœux")
            .with_position([-4000.0, 100.0])
            .with_active(false),
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "banc-voeux",
        options,
        Box::new(|cc| {
            ki_ui::style::installer(&cc.egui_ctx);
            Ok(Box::new(Banc(0)))
        }),
    )
}
