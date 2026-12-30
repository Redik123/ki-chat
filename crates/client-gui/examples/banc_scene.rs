//! Le banc de la scène du salon vocal : 1, 2, 5 et 10 personnes inventées,
//! avec et sans streams, en grand et en demi-écran, sans serveur ni micro.
//!
//! `cargo run -p ki-client-gui --example banc_scene`
//!
//! `BANC_CAPTURE=dossier` : le banc photographie chaque scène, à sa taille,
//! dans un fichier à son nom, loin des écrans, puis se ferme. Sans capture,
//! Espace passe à la suivante. `BANC_SCENE=début` : seulement les scènes dont
//! le nom commence ainsi. `BANC_THEME=clair` (`noel`, `nouvel-an`) : le thème.

#[allow(dead_code)]
#[path = "../src/scene_vocale.rs"]
mod scene_vocale;

use std::sync::Arc;

use eframe::egui;
use ki_ui::composants as ui;
use ki_ui::jetons::{couleur, espace, marge};
use scene_vocale::{Action, Coupure, Genre, Jeu, Personne, Scene, Stream};

static CAPTURE: std::sync::Mutex<Option<Arc<egui::ColorImage>>> = std::sync::Mutex::new(None);

const LARGE: [f32; 2] = [822.0, 800.0];
const DEMI: [f32; 2] = [480.0, 760.0];

fn main() -> eframe::Result {
    let capture: Option<std::path::PathBuf> = std::env::var_os("BANC_CAPTURE").map(Into::into);
    let mut fenetre = egui::ViewportBuilder::default().with_inner_size(LARGE).with_title("Banc de la scène").with_active(false);
    if capture.is_some() {
        // Personne ne la regarde : elle ne se pose devant rien.
        fenetre = ki_ui::banc::hors_ecran(fenetre);
    }
    let options = eframe::NativeOptions { viewport: fenetre, persist_window: false, ..Default::default() };
    eframe::run_native(
        "banc-scene",
        options,
        Box::new(|cc| {
            ki_ui::style::installer(&cc.egui_ctx);
            ki_ui::banc::poser_le_theme(&cc.egui_ctx);
            let debut = std::env::var("BANC_SCENE").unwrap_or_default();
            let scenes = scenes(&cc.egui_ctx).into_iter().filter(|s| s.nom.starts_with(&debut)).collect();
            let mut banc = Banc { scenes, n: 0, images: 0, demandee: false, capture, scene: Scene::default() };
            banc.poser(&cc.egui_ctx);
            Ok(Box::new(banc))
        }),
    )
}

struct Cas {
    nom: &'static str,
    taille: [f32; 2],
    personnes: Vec<Personne>,
    /// Les streams qu'on regarde tiennent la grande place.
    mosaique: bool,
    souris: Option<egui::Pos2>,
    fige: bool,
}

struct Banc {
    scenes: Vec<Cas>,
    n: usize,
    images: u32,
    demandee: bool,
    capture: Option<std::path::PathBuf>,
    scene: Scene,
}

/// Une image de stream inventée : un ciel, un soleil, des collines.
fn paysage(ctx: &egui::Context, nom: &str, [l, h]: [usize; 2], ciel: [u8; 3], terre: [u8; 3], soleil: f32) -> egui::TextureHandle {
    let mut image = egui::ColorImage::filled([l, h], egui::Color32::BLACK);
    let melange = |a: u8, b: u8, t: f32| (a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0)) as u8;
    for y in 0..h {
        for x in 0..l {
            let (fx, fy) = (x as f32 / l as f32, y as f32 / h as f32);
            let colline = 0.62 + 0.09 * (fx * 7.0 + soleil * 9.0).sin() + 0.05 * (fx * 17.0).sin();
            let c = if fy > colline {
                [0, 1, 2].map(|i| melange(terre[i], 12, (fy - colline) * 2.2))
            } else {
                let d = ((fx - soleil).powi(2) * 3.0 + (fy - 0.4).powi(2)).sqrt();
                let t = if d < 0.09 { 0.0 } else { 0.35 + d * 0.9 };
                [0, 1, 2].map(|i| melange([255, 236, 190][i], ciel[i], t))
            };
            image[(x, y)] = egui::Color32::from_rgb(c[0], c[1], c[2]);
        }
    }
    ctx.load_texture(nom, image, egui::TextureOptions::LINEAR)
}

fn personne(id: u64, nom: &str) -> Personne {
    Personne {
        id,
        nom: nom.into(),
        couleur: couleur::pour_pseudo(nom),
        photo: None,
        genre: Genre::Membre,
        moi: id == 1,
        mobile: false,
        parle: false,
        niveau: 0.0,
        micro: Coupure::Non,
        sourd: Coupure::Non,
        jeu: None,
        volume: 1.0,
        stream: None,
    }
}

fn scenes(ctx: &egui::Context) -> Vec<Cas> {
    let photo = |nom: &str, ciel, terre, soleil| paysage(ctx, nom, [64, 64], ciel, terre, soleil);
    let (p1, p2) = (photo("p1", [96, 140, 190], [70, 104, 52], 0.7), photo("p2", [150, 60, 98], [52, 34, 40], 0.4));
    let ecran = paysage(ctx, "ecran", [640, 360], [92, 50, 78], [52, 34, 40], 0.3);
    let ultra = paysage(ctx, "ultra", [840, 360], [96, 140, 190], [70, 104, 52], 0.65);
    let valo = |ligne: &str, score| Some(Jeu { ligne: ligne.into(), score });
    let parle = |p: Personne, niveau| Personne { parle: true, niveau, ..p };
    let diffuse = |p: Personne, apercu: Option<&egui::TextureHandle>, spectateurs| Personne {
        stream: Some(Stream { apercu: apercu.cloned(), spectateurs, regarde: false }),
        ..p
    };

    let ana = Personne { photo: Some(p1), ..personne(1, "Ana") };
    let kevin = parle(personne(2, "Kévin"), 0.32);
    let lina = Personne { photo: Some(p2), jeu: valo("compétitive · Ascent", Some((7, 5))), ..personne(3, "Lina") };
    let tom = Personne { micro: Coupure::Soi, ..personne(4, "Tom") };
    let sacha = Personne { jeu: valo("joue à Rocket League", None), volume: 1.3, mobile: true, ..personne(5, "Sacha") };
    let cinq = vec![ana.clone(), kevin.clone(), lina.clone(), tom.clone(), sacha.clone()];
    let mut dix = cinq.clone();
    dix.extend([
        parle(personne(6, "Le Capitaine Hippolyte de la Tour"), 0.08),
        Personne { genre: Genre::Invite, couleur: couleur::INVITE(), ..personne(7, "Marc (web)") },
        Personne { sourd: Coupure::Moderateur, micro: Coupure::Moderateur, ..personne(8, "Inès") },
        Personne { jeu: valo("non classé · Icebox · party 2/5", Some((3, 11))), ..personne(9, "Paul") },
        parle(Personne { genre: Genre::Bot, couleur: couleur::ACCENT(), volume: 0.35, ..personne(10, "Musique") }, 0.18),
    ]);
    let avec_streams = |mut qui: Vec<Personne>| {
        qui[1] = diffuse(qui[1].clone(), Some(&ecran), 3);
        if qui.len() > 3 {
            qui[2] = diffuse(qui[2].clone(), None, 0);
        }
        if qui.len() > 5 {
            qui[4] = diffuse(qui[4].clone(), Some(&ultra), 1);
        }
        qui
    };
    let deux = vec![ana.clone(), kevin.clone()];
    let cas = |nom, taille, personnes| Cas { nom, taille, personnes, mosaique: false, souris: None, fige: false };
    let sur = |x, y| Some(egui::pos2(x, y));
    let mut regardes = avec_streams(cinq.clone());
    if let Some(s) = regardes[1].stream.as_mut() {
        s.regarde = true;
    }
    vec![
        cas("1-seul", LARGE, vec![ana.clone()]),
        cas("1-seul-qui-parle", LARGE, vec![parle(ana.clone(), 0.25)]),
        cas("1-seul-demi", DEMI, vec![ana.clone()]),
        cas("1-seul-diffuse", LARGE, vec![diffuse(ana.clone(), None, 0)]),
        cas("2", LARGE, deux.clone()),
        Cas { souris: sur(600.0, 400.0), ..cas("2-volume", LARGE, deux.clone()) },
        cas("2-demi", DEMI, deux.clone()),
        cas("2-stream", LARGE, avec_streams(deux.clone())),
        cas("2-stream-demi", DEMI, avec_streams(deux)),
        cas("5", LARGE, cinq.clone()),
        cas("5-demi", DEMI, cinq.clone()),
        Cas { fige: true, ..cas("5-sans-animation", LARGE, cinq.clone()) },
        cas("5-stream", LARGE, avec_streams(cinq.clone())),
        cas("5-stream-demi", DEMI, avec_streams(cinq)),
        Cas { mosaique: true, ..cas("5-regarde", LARGE, regardes.clone()) },
        Cas { mosaique: true, ..cas("5-regarde-demi", DEMI, regardes) },
        cas("10", LARGE, dix.clone()),
        Cas { souris: sur(700.0, 150.0), ..cas("10-grand-ecran", [1500.0, 860.0], dix.clone()) },
        cas("10-demi", DEMI, dix.clone()),
        cas("10-stream", LARGE, avec_streams(dix.clone())),
        cas("10-stream-demi", DEMI, avec_streams(dix.clone())),
        Cas { mosaique: true, ..cas("10-regarde", LARGE, avec_streams(dix)) },
    ]
}

/// Une voix inventée : des syllabes, à peu près.
fn babil(temps: f32, graine: u64) -> f32 {
    let t = temps + graine as f32 * 1.7;
    0.55 + 0.45 * (t * 6.3).sin() * (t * 2.1).cos()
}

impl Banc {
    fn poser(&mut self, ctx: &egui::Context) {
        (self.images, self.demandee) = (0, false);
        let Some(cas) = self.scenes.get(self.n) else { return };
        self.scene = Scene::default();
        self.scene.anime = !cas.fige;
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(cas.taille.into()));
    }
}

impl eframe::App for Banc {
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, brut: &mut egui::RawInput) {
        if self.capture.is_none() {
            return;
        }
        // La souris du scénario, pas celle qui passe.
        brut.events.retain(|e| !matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerGone));
        brut.events.push(match self.scenes.get(self.n).and_then(|c| c.souris) {
            Some(ou) => egui::Event::PointerMoved(ou),
            None => egui::Event::PointerGone,
        });
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let Some(cas) = self.scenes.get_mut(self.n) else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        let nom = cas.nom;
        let (temps, dt) = ctx.input(|i| (i.time as f32, i.unstable_dt));
        let mut personnes = cas.personnes.clone();
        if self.capture.is_none() {
            for p in personnes.iter_mut().filter(|p| p.parle) {
                p.niveau *= babil(temps, p.id);
            }
        }
        self.scene.suivre(&personnes, dt);
        let sortie = egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(couleur::BG_DEEP()).inner_margin(marge::egale(espace::L)))
            .show(ui, |ui| {
                if !cas.mosaique {
                    return self.scene.grille(ui, &personnes);
                }
                let place = ui.available_rect_before_wrap();
                let bas = place.bottom() - Scene::HAUTEUR_BANDE;
                let haut = egui::Rect::from_min_max(place.min, egui::pos2(place.right(), bas - espace::L));
                ui.painter().rect_filled(haut, 8.0, couleur::BG_RAISED());
                ui::glow(ui.painter(), haut.center(), 200.0, couleur::translucide(couleur::INFO(), 30));
                ui.painter().text(haut.center(), egui::Align2::CENTER_CENTER, "la mosaïque des streams", egui::FontId::proportional(14.0), couleur::TEXT_DIM());
                let bande = egui::Rect::from_min_max(egui::pos2(place.left(), bas), place.max);
                ui.scope_builder(egui::UiBuilder::new().max_rect(bande), |ui| self.scene.bande(ui, &personnes)).inner
            })
            .inner;
        for action in sortie.actions {
            match action {
                Action::Volume(id, v) => {
                    if let Some(p) = cas.personnes.iter_mut().find(|p| p.id == id) {
                        p.volume = v;
                    }
                }
                Action::Regarder(id) => println!("regarder {id}"),
            }
        }

        let Some(dossier) = &self.capture else {
            if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                self.n = (self.n + 1) % self.scenes.len();
                self.poser(&ctx);
            }
            if sortie.vivante {
                ctx.request_repaint_after(std::time::Duration::from_millis(33));
            }
            return;
        };
        let image = CAPTURE.lock().ok().and_then(|mut c| c.take());
        if let Some(image) = image {
            let chemin = dossier.join(format!("{nom}.png"));
            let fichier = std::fs::File::create(&chemin).expect("dossier de capture");
            let mut png = png::Encoder::new(std::io::BufWriter::new(fichier), image.width() as u32, image.height() as u32);
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            let octets: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
            png.write_header().and_then(|mut w| w.write_image_data(&octets)).expect("écriture du PNG");
            println!("{}", chemin.display());
            self.n += 1;
            self.poser(&ctx);
        }
        self.images += 1;
        if !self.demandee && self.images > 40 {
            self.demandee = true;
            ctx.request_screenshot(|image| {
                if let Ok(mut c) = CAPTURE.lock() {
                    *c = Some(image);
                }
            });
        }
        ctx.request_repaint();
    }
}
