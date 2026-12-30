//! Le banc des soirées : la carte « On joue ce soir ? » dans tous ses états,
//! son formulaire et son rappel, sur des données inventées, sans serveur ni
//! ki-chat autour.
//!
//! `cargo run -p ki-client-gui --example banc_soiree`
//!
//! `BANC_CAPTURE=dossier` : le banc photographie chaque scène, à sa taille,
//! dans un fichier à son nom, puis se ferme. Sans capture, Espace passe à la
//! suivante. `BANC_SCENE=début` : seulement les scènes dont le nom commence
//! ainsi ; `BANC_THEME=clair`, `noel` ou `nouvel-an` : un autre thème, noté
//! au bout du nom des fichiers. `KI_ESSAI_HORS_ECRAN=1` : la fenêtre reste loin de l'écran.

#[allow(dead_code)]
#[path = "../src/formats.rs"]
mod formats;
#[allow(dead_code)]
#[path = "../src/jeux_page.rs"]
mod jeux_page;
#[allow(dead_code)]
#[path = "../src/lancement.rs"]
mod lancement;
#[allow(dead_code)]
#[path = "../src/parties.rs"]
mod parties;
#[allow(dead_code)]
#[path = "../src/soiree_carte.rs"]
mod soiree_carte;
#[allow(dead_code)]
#[path = "../src/soiree_dates.rs"]
mod soiree_dates;

use std::sync::Arc;

use chrono::{DateTime, Local, TimeZone};
use eframe::egui;
use jeux_page::Personne;
use ki_protocol::{MotifSoiree, PhaseSoiree, ReponseSoiree};
use ki_ui::jetons::{couleur, espace, marge};
use soiree_carte::{Carte, Clip, Formulaire, Partie, Resume};

static CAPTURE: std::sync::Mutex<Option<Arc<egui::ColorImage>>> = std::sync::Mutex::new(None);

const LARGE: f32 = 860.0;
const ETROIT: f32 = 380.0;

enum Quoi {
    Fil(Vec<Carte>),
    Formulaire(Box<Formulaire>),
    Rappels(Vec<(&'static str, u64, MotifSoiree)>),
}

struct Scene {
    nom: &'static str,
    taille: [f32; 2],
    quoi: Quoi,
}

struct Banc {
    scenes: Vec<Scene>,
    n: usize,
    images: u32,
    demandee: bool,
    capture: Option<std::path::PathBuf>,
    theme: &'static str,
}

/// Vendredi 1er janvier 2027, 19 h.
fn maintenant() -> DateTime<Local> {
    le(1, 19, 0)
}

fn le(jour: u32, h: u32, m: u32) -> DateTime<Local> {
    Local.with_ymd_and_hms(2027, 1, jour, h, m, 0).unwrap()
}

fn gens(noms: &[&str]) -> Vec<Personne> {
    noms.iter().map(|n| Personne { nom: (*n).into(), photo: None }).collect()
}

fn prevue(jeu: &str, quand: DateTime<Local>, mot: &str, reponses: [&[&str]; 3], la_mienne: Option<ReponseSoiree>) -> Carte {
    Carte {
        jeu: jeu.into(),
        quand: soiree_dates::millis(&quand),
        mot: mot.into(),
        phase: PhaseSoiree::Prevue,
        reponses: reponses.map(gens),
        la_mienne,
        resume: None,
    }
}

const FOULE: [&str; 22] = [
    "Ana", "Kévin", "Lina", "Tom", "Sacha", "Zoé", "Marc", "Inès", "Paul", "Nora", "Hugo", "Léa", "Yanis", "Emma", "Noé",
    "Jade", "Axel", "Mila", "Théo", "Lou", "Samir", "Rose",
];

fn a_venir() -> Vec<Carte> {
    vec![
        prevue("Meules et Merveilles", le(1, 21, 0), "On finit le moulin, il manque deux personnes.", [&["Kévin", "Lina", "Tom"], &["Sacha"], &["Zoé"]], Some(ReponseSoiree::Oui)),
        prevue("VALORANT", le(2, 20, 30), "", [&["Kévin"], &[], &[]], None),
        prevue("Trois Feux", le(1, 18, 48), "", [&["Kévin", "Lina", "Tom", "Ana"], &["Marc", "Inès"], &[]], Some(ReponseSoiree::PeutEtre)),
        prevue("Les Extraordinaires Aventures du Capit", le(2, 0, 30), "", [&FOULE, &FOULE[..9], &["Paul", "Nora"]], Some(ReponseSoiree::Non)),
    ]
}

fn resume(presents: &[(&str, u32)], clips: &[(&str, &str)], parties: &[(&str, (u8, u8), Option<bool>)]) -> Option<Resume> {
    Some(Resume {
        debut: soiree_dates::millis(&le(1, 21, 4)),
        fin: soiree_dates::millis(&le(2, 0, 42)),
        presents: presents.iter().map(|(n, s)| (Personne { nom: (*n).into(), photo: None }, *s)).collect(),
        clips: clips.iter().map(|(t, p)| Clip { titre: (*t).into(), par: (*p).into(), url: String::new() }).collect(),
        parties: parties
            .iter()
            .map(|(c, m, g)| Partie { carte: (*c).into(), manches: *m, gagne: *g, joueurs: vec!["Kévin · Jett · 21/14/5".into()] })
            .collect(),
    })
}

fn passees() -> Vec<Carte> {
    let hier = |jeu: &str, phase, resume| Carte { phase, resume, ..prevue(jeu, le(1, 21, 0), "", [&["Kévin"], &[], &[]], None) };
    let foule: Vec<(&str, u32)> = FOULE.iter().enumerate().map(|(i, n)| (*n, 13_080 - i as u32 * 540)).collect();
    vec![
        hier(
            "VALORANT",
            PhaseSoiree::Passee,
            resume(
                &[("Kévin", 13_080), ("Lina", 12_600), ("Tom", 7_320), ("Sacha", 1_500)],
                &[("Le mur de Tom", "Lina"), ("clip-2027-01-01.mp4", "Kévin"), ("Quand Sacha croit que la voie est libre et qu'elle ne l'est pas du tout", "Tom")],
                &[("Ascent", (13, 7), Some(true)), ("Bind", (11, 13), Some(false)), ("Lotus", (13, 10), Some(true)), ("Haven", (0, 0), None)],
            ),
        ),
        hier("Meules et Merveilles", PhaseSoiree::Passee, resume(&[("Kévin", 2_520)], &[], &[])),
        hier("Trois Feux", PhaseSoiree::Passee, resume(&foule, &[], &[])),
        hier("Banquise", PhaseSoiree::Passee, None),
        hier("Le Phare", PhaseSoiree::Annulee, None),
    ]
}

fn scenes() -> Vec<Scene> {
    let fil = |nom, taille, cartes| Scene { nom, taille, quoi: Quoi::Fil(cartes) };
    let jeux = || ["VALORANT", "Meules et Merveilles", "Trois Feux", "Rocket League", "Banquise"].map(String::from).to_vec();
    let neuf = Formulaire::nouveau("", jeux(), maintenant());
    let rempli = Formulaire {
        jeu: "Meules et Merveilles".into(),
        mot: "On finit le moulin, il manque deux personnes.".into(),
        jour: 1,
        heure: "20h30".into(),
        ..Formulaire::nouveau("", jeux(), maintenant())
    };
    let mut change = Formulaire::de("Trois Feux", "", soiree_dates::millis(&le(3, 21, 0)), jeux(), maintenant());
    (change.heure, change.jour, change.confirmer) = ("18".into(), 0, true);
    change.refus = Some("tu écris trop vite".into());
    let formulaire = |nom, taille, f| Scene { nom, taille, quoi: Quoi::Formulaire(Box::new(f)) };
    let quand = soiree_dates::millis(&le(1, 19, 15));
    let rappels = || {
        vec![
            ("Meules et Merveilles", quand, MotifSoiree::Bientot),
            ("VALORANT", quand, MotifSoiree::Maintenant),
            ("Trois Feux", soiree_dates::millis(&le(2, 21, 0)), MotifSoiree::Deplacee),
            ("Banquise", quand, MotifSoiree::Annulee),
        ]
    };
    vec![
        fil("carte-a-venir-large", [LARGE, 900.0], a_venir()),
        fil("carte-a-venir-etroit", [ETROIT, 1470.0], a_venir()),
        fil("carte-tres-large", [1500.0, 880.0], a_venir()),
        fil("carte-passee-large", [LARGE, 1040.0], passees()),
        fil("carte-passee-etroit", [ETROIT, 1440.0], passees()),
        formulaire("formulaire-vide", [570.0, 440.0], neuf),
        formulaire("formulaire-rempli", [570.0, 440.0], rempli),
        formulaire("formulaire-changer", [570.0, 440.0], change),
        Scene { nom: "rappels", taille: [420.0, 480.0], quoi: Quoi::Rappels(rappels()) },
    ]
}

fn main() -> eframe::Result {
    let mut fenetre = egui::ViewportBuilder::default()
        .with_inner_size([LARGE, 800.0])
        .with_title("Banc des soirées")
        // Jamais devant ce qu'on est en train de faire.
        .with_active(false);
    if std::env::var_os("KI_ESSAI_HORS_ECRAN").is_some() {
        fenetre = fenetre.with_position([-12_000.0, -12_000.0]).with_taskbar(false);
    }
    let options = eframe::NativeOptions { viewport: fenetre, persist_window: false, ..Default::default() };
    eframe::run_native(
        "banc-soiree",
        options,
        Box::new(|cc| {
            ki_ui::style::installer(&cc.egui_ctx);
            let (theme, palette) = match std::env::var("BANC_THEME").as_deref() {
                Ok("clair") => ("-clair", ki_ui::theme::CLAIR),
                Ok("noel") => ("-noel", ki_ui::theme::NOEL),
                Ok("nouvel-an") => ("-nouvel-an", ki_ui::theme::NOUVEL_AN),
                _ => ("", ki_ui::theme::SOMBRE),
            };
            ki_ui::theme::poser(&cc.egui_ctx, &palette);
            let debut = std::env::var("BANC_SCENE").unwrap_or_default();
            let mut banc = Banc {
                scenes: scenes().into_iter().filter(|s| s.nom.starts_with(&debut)).collect(),
                n: 0,
                images: 0,
                demandee: false,
                capture: std::env::var_os("BANC_CAPTURE").map(Into::into),
                theme,
            };
            banc.poser(&cc.egui_ctx);
            Ok(Box::new(banc))
        }),
    )
}

impl Banc {
    fn poser(&mut self, ctx: &egui::Context) {
        (self.images, self.demandee) = (0, false);
        if let Some(scene) = self.scenes.get(self.n) {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(scene.taille.into()));
        }
    }
}

impl eframe::App for Banc {
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let Some(scene) = self.scenes.get_mut(self.n) else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        let nom = scene.nom;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(couleur::BG_BASE()).inner_margin(marge::egale(espace::XL)))
            .show(ui, |ui| match &mut scene.quoi {
                Quoi::Fil(cartes) => {
                    // Celles qui sont passées se lisent le lendemain.
                    let vu = if nom.contains("passee") { le(2, 14, 0) } else { maintenant() };
                    for (i, carte) in cartes.iter().enumerate() {
                        ui.push_id(i, |ui| soiree_carte::dessiner(ui, carte, vu));
                        ui.add_space(espace::S);
                    }
                }
                Quoi::Formulaire(f) => {
                    ui.vertical(|ui| soiree_carte::formulaire(ui, f, maintenant()));
                }
                Quoi::Rappels(rappels) => {
                    for (jeu, quand, motif) in rappels.iter() {
                        let phrase = soiree_carte::phrase_du_rappel(jeu, *quand, *motif, maintenant());
                        ui.push_id(jeu, |ui| soiree_carte::rappel(ui, &phrase, "général", *motif == MotifSoiree::Annulee));
                        ui.add_space(espace::M);
                    }
                }
            });

        let Some(dossier) = &self.capture else {
            if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                self.n = (self.n + 1) % self.scenes.len();
                self.poser(&ctx);
            }
            return;
        };
        let image = CAPTURE.lock().ok().and_then(|mut c| c.take());
        if let Some(image) = image {
            let chemin = dossier.join(format!("{nom}{}.png", self.theme));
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
        if !self.demandee && self.images > 14 {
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
