//! Le banc des jeux : la page « Jeux » et les fiches d'invitation du fil, sur
//! une bibliothèque inventée, sans serveur, ni liste, ni ki-chat autour.
//!
//! `cargo run -p ki-client-gui --example banc_jeux`
//!
//! `BANC_CAPTURE=dossier` : le banc photographie chaque scène, à sa taille,
//! dans un fichier à son nom, puis se ferme. Sans capture, Espace passe à la
//! suivante. `BANC_SCENE=début` : seulement les scènes dont le nom commence
//! ainsi.

#[allow(dead_code)]
#[path = "../src/jeux_fiche.rs"]
mod jeux_fiche;
#[allow(dead_code)]
#[path = "../src/jeux_page.rs"]
mod jeux_page;
#[allow(dead_code)]
#[path = "../src/lancement.rs"]
mod lancement;
#[allow(dead_code)]
#[path = "../src/parties.rs"]
mod parties;

use std::sync::Arc;

use eframe::egui;
use jeux_fiche::Fiche;
use jeux_page::{Case, Etat, PageJeux, Partie, Personne, Vide, Vocal, Vue};
use ki_modules::jeux::{Image, Jeu};
use ki_ui::jetons::{couleur, espace, marge};
use parties::Acces;

static CAPTURE: std::sync::Mutex<Option<Arc<egui::ColorImage>>> = std::sync::Mutex::new(None);

const MO: u64 = 1024 * 1024;
const LARGE: [f32; 2] = [1060.0, 760.0];
const ETROIT: [f32; 2] = [430.0, 760.0];

fn main() -> eframe::Result {
    let mut fenetre = egui::ViewportBuilder::default()
        .with_inner_size(LARGE)
        .with_title("Banc des jeux")
        // Jamais devant ce qu'on est en train de faire.
        .with_active(false);
    if std::env::var_os("BANC_CAPTURE").is_some() {
        fenetre = ki_ui::banc::hors_ecran(fenetre);
    }
    let options = eframe::NativeOptions {
        viewport: fenetre,
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "banc-jeux",
        options,
        Box::new(|cc| {
            ki_ui::style::installer(&cc.egui_ctx);
            ki_ui::banc::poser_le_theme(&cc.egui_ctx);
            let debut = std::env::var("BANC_SCENE").unwrap_or_default();
            let scenes: Vec<Scene> = scenes(&cc.egui_ctx).into_iter().filter(|s| s.nom.starts_with(&debut)).collect();
            let mut banc = Banc {
                scenes,
                n: 0,
                images: 0,
                demandee: false,
                capture: std::env::var_os("BANC_CAPTURE").map(Into::into),
                page: PageJeux::default(),
            };
            banc.poser(&cc.egui_ctx);
            Ok(Box::new(banc))
        }),
    )
}

enum Quoi {
    /// La page, et le jeu dont la fiche est ouverte.
    Page(Box<Vue>, Option<&'static str>),
    Fil(Vec<Fiche>),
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
    page: PageJeux,
}

/// Une image de jeu inventée : un ciel, un soleil, des collines.
fn paysage(ctx: &egui::Context, nom: &str, ciel: [u8; 3], terre: [u8; 3], soleil: f32) -> egui::TextureHandle {
    let (l, h) = (640usize, 360usize);
    let mut image = egui::ColorImage::filled([l, h], egui::Color32::BLACK);
    let melange = |a: u8, b: u8, t: f32| (a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0)) as u8;
    for y in 0..h {
        for x in 0..l {
            let (fx, fy) = (x as f32 / l as f32, y as f32 / h as f32);
            let colline = 0.62 + 0.09 * (fx * 7.0 + soleil * 9.0).sin() + 0.05 * (fx * 17.0).sin();
            let c = if fy > colline {
                let t = (fy - colline) * 2.2;
                [0, 1, 2].map(|i| melange(terre[i], 12, t))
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

fn jeu(id: &str, nom: &str, phrase: &str, joueurs: (u8, u8), taille: u64, avec_image: bool) -> Jeu {
    Jeu {
        id: id.into(),
        nom: nom.into(),
        phrase: phrase.into(),
        description: vec![
            "Bâtis un village autour de son moulin, sème, récolte, et garde tes greniers pleins jusqu'au printemps. \
             Les saisons passent, les marchands aussi."
                .into(),
            "Seul, ou à plusieurs sur la même île : chacun son métier, un seul grenier.".into(),
        ],
        version: "2026.12.24".into(),
        plateforme: "windows-x86_64".into(),
        joueurs,
        salon: joueurs.1 > 1,
        programme: "Jeu.exe".into(),
        url: "https://exemple.org/jeu.zip".into(),
        taille,
        sha256: "ab".repeat(32),
        image: avec_image.then(|| Image {
            url: "https://exemple.org/jeu.png".into(),
            taille: 1000,
            sha256: "cd".repeat(32),
        }),
        nouveautes: vec![
            "Les marchands passent aussi en hiver.".into(),
            "Une partie enregistrée se rouvre avec ceux du salon, chacun retrouve sa place et ses outils là où il \
             les avait laissés."
                .into(),
        ],
    }
}

fn case(jeu: Jeu, etat: Etat, image: Option<&egui::TextureHandle>) -> Case {
    let installee = !matches!(etat, Etat::AInstaller | Etat::EnAttente | Etat::EnCours { .. });
    Case {
        installee: installee.then(|| (if etat == Etat::MiseAJour { "2026.12.1" } else { "2026.12.24" }.into(), jeu.taille * 2)),
        jeu: Arc::new(jeu),
        etat,
        propose: true,
        ouvert: false,
        echec: None,
        vignette: image.cloned(),
        grande: image.cloned(),
    }
}

fn personne(nom: &str) -> Personne {
    Personne { nom: nom.into(), photo: None }
}

fn partie(acces: Acces, dedans: &[&str]) -> Partie {
    let mienne = matches!(acces, Acces::Mienne { .. });
    Partie {
        id: 7,
        jeu: "meules".into(),
        nom: Some("Meules et Merveilles".into()),
        hote: personne(if mienne { "Ana" } else { "Kévin" }),
        dedans: dedans.iter().map(|n| personne(n)).collect(),
        places: 8,
        acces,
        poids: 41 * MO,
        en_route: false,
        avance: None,
        vocal: Vocal::Aussi { nom: "Soirée".into(), quitte: None },
        j_en_suis: mienne || matches!(acces, Acces::Dedans { .. }),
        fermable: mienne,
    }
}

fn vue(jeux: Vec<Case>) -> Vue {
    Vue {
        jeux,
        vide: Vide::Aucun,
        souci: None,
        lecture_en_cours: false,
        parties: Vec::new(),
        salons: vec![(1, "général".into()), (2, "clips".into())],
        invites: Vec::new(),
        inviter_en_ouvrant: false,
        empechement: None,
        jeu_ouvert: None,
        arrete: None,
        arrete_dans: None,
        refus: None,
        maj_auto: true,
    }
}

fn scenes(ctx: &egui::Context) -> Vec<Scene> {
    let vallee = paysage(ctx, "vallee", [96, 140, 190], [70, 104, 52], 0.7);
    let soir = paysage(ctx, "soir", [92, 50, 78], [52, 34, 40], 0.3);
    let glace = paysage(ctx, "glace", [120, 170, 200], [150, 176, 190], 0.55);
    let meules = |etat| {
        case(jeu("meules", "Meules et Merveilles", "Un village, un moulin, et l'hiver qui vient.", (1, 8), 41 * MO, true), etat, Some(&vallee))
    };
    let feux = |etat| {
        case(jeu("feux", "Trois Feux", "Cinq contre cinq, des tirs précis et des plans qui tiennent.", (1, 10), 162 * MO, true), etat, Some(&soir))
    };
    let long = |etat| {
        let nom = "Les Extraordinaires Aventures du Capitaine Hippolyte et de son Équipage";
        case(jeu("long", nom, "Une phrase qui prend toute la place qu'on lui laisse et même davantage, pour voir où elle s'arrête.", (2, 2), 1300 * MO, false), etat, None)
    };
    let douze = |n: usize| {
        const NOMS: [&str; 8] =
            ["Banquise", "Le Phare", "Cartes sur table", "tour de garde", "Rail 9", "Ombres", "Potager", "Dernier Tram"];
        let mut jeux = vec![
            meules(Etat::Installe),
            feux(Etat::MiseAJour),
            long(Etat::AInstaller),
            case(jeu("glace", "Banquise", "Glisse, saute, ne tombe pas.", (1, 1), 12 * MO, true), Etat::EnCours { quoi: "Téléchargement", part: Some(0.43) }, Some(&glace)),
            case(jeu("attente", "Le Phare", "Une nuit, une lampe.", (1, 4), 88 * MO, false), Etat::EnAttente, None),
        ];
        for i in jeux.len()..n {
            let nom = NOMS[i % 8];
            let etat = if i % 3 == 0 { Etat::Installe } else { Etat::AInstaller };
            jeux.push(case(jeu(&format!("j{i}"), nom, "Un petit jeu pour patienter.", (1, 4), (9 + i as u64) * MO, false), etat, None));
        }
        jeux
    };
    let page = |nom, taille, vue, fiche| Scene { nom, taille, quoi: Quoi::Page(Box::new(vue), fiche) };
    let avec = |p: Partie, jeux: Vec<Case>| Vue { parties: vec![p], ..vue(jeux) };
    let fiche = |etat| Fiche { jeu: "meules".into(), nom: "Meules et Merveilles".into(), image: Some(vallee.clone()), etat };
    let en_cours = |p: Partie| fiche(jeux_fiche::Etat::EnCours(Box::new(p)));
    let tous = ["Kévin", "Lina", "Tom", "Sacha", "Zoé", "Marc", "Inès", "Paul"];
    let fil_1 = || {
        vec![
            en_cours(partie(Acces::Prete, &["Kévin", "Lina"])),
            en_cours(Partie {
                vocal: Vocal::Aussi { nom: "Soirée".into(), quitte: Some("Boulot".into()) },
                ..partie(Acces::AInstaller, &["Kévin"])
            }),
            en_cours(Partie { en_route: true, avance: Some(("Téléchargement", Some(0.43))), ..partie(Acces::AInstaller, &["Kévin"]) }),
            en_cours(Partie { vocal: Vocal::Interdit, ..partie(Acces::Prete, &["Kévin", "Tom"]) }),
            en_cours(partie(Acces::AMettreAJour, &["Kévin"])),
            fiche(jeux_fiche::Etat::Finie),
        ]
    };
    let fil_2 = || {
        let nom = "Les Extraordinaires Aventures du Capitaine Hippolyte et de son Équipage";
        vec![
            en_cours(partie(Acces::Complete, &tous)),
            en_cours(partie(Acces::Dedans { d_ici: true }, &["Kévin", "Ana"])),
            en_cours(partie(Acces::Dedans { d_ici: false }, &["Kévin", "Ana"])),
            en_cours(partie(Acces::HoteEnRetard, &["Kévin"])),
            Fiche { jeu: "autre".into(), nom: "Un jeu inconnu".into(), image: None, ..en_cours(partie(Acces::Inconnu, &["Kévin"])) },
            Fiche { jeu: "long".into(), nom: nom.into(), image: None, ..en_cours(partie(Acces::Prete, &["Kévin", "Lina"])) },
        ]
    };
    let fil_3 = || {
        vec![
            en_cours(partie(Acces::HoteArrive, &[])),
            en_cours(partie(Acces::AutreJeu, &["Kévin"])),
            en_cours(partie(Acces::Verification, &["Kévin"])),
            en_cours(partie(Acces::Mienne { relancer: false }, &["Ana", "Kévin"])),
            fiche(jeux_fiche::Etat::PasIci),
            fiche(jeux_fiche::Etat::Attente),
        ]
    };
    let fil = |nom, taille, fiches| Scene { nom, taille, quoi: Quoi::Fil(fiches) };
    vec![
        page("page-vide", LARGE, vue(vec![]), None),
        page("page-pas-ouverte", LARGE, Vue { vide: Vide::PasOuverte, ..vue(vec![]) }, None),
        page("page-attente", LARGE, Vue { vide: Vide::Attente, lecture_en_cours: true, ..vue(vec![]) }, None),
        page("page-echec", ETROIT, Vue { vide: Vide::Echec("pas de connexion à Internet, ou le site ne répond pas".into()), ..vue(vec![]) }, None),
        page("page-1-a-installer", LARGE, vue(vec![meules(Etat::AInstaller)]), None),
        page("page-1-installe", LARGE, vue(vec![meules(Etat::Installe)]), None),
        page("page-1-etroit", ETROIT, vue(vec![meules(Etat::Installe)]), None),
        page("page-2", LARGE, vue(vec![meules(Etat::Installe), feux(Etat::AInstaller)]), None),
        page("page-2-etroit", ETROIT, vue(vec![meules(Etat::Installe), feux(Etat::AInstaller)]), None),
        page("page-12", LARGE, avec(partie(Acces::Prete, &["Kévin", "Lina"]), douze(12)), None),
        page("page-12-etroit", ETROIT, avec(partie(Acces::AInstaller, &["Kévin"]), douze(12)), None),
        page("page-40", [1400.0, 900.0], vue(douze(40)), None),
        page(
            "fiche-telechargement",
            LARGE,
            vue(vec![meules(Etat::EnCours { quoi: "Téléchargement", part: Some(0.43) }), feux(Etat::AInstaller)]),
            Some("meules"),
        ),
        page(
            "fiche-mise-a-jour-sans-vocal",
            LARGE,
            Vue { empechement: Some("Pour jouer à plusieurs, rejoins d'abord un salon vocal."), ..vue(vec![meules(Etat::MiseAJour), feux(Etat::Installe)]) },
            Some("meules"),
        ),
        page("fiche-longue-sans-image", LARGE, vue(vec![long(Etat::AInstaller), feux(Etat::Installe)]), Some("long")),
        page("fiche-longue-etroite", ETROIT, vue(vec![long(Etat::Installe), feux(Etat::Installe)]), Some("long")),
        page(
            "fiche-echec",
            LARGE,
            vue(vec![Case { echec: Some("la connexion s'est coupée avant la fin".into()), ..meules(Etat::AInstaller) }, feux(Etat::Installe)]),
            Some("meules"),
        ),
        page(
            "fiche-retiree",
            LARGE,
            vue(vec![Case { propose: false, ..meules(Etat::Installe) }, feux(Etat::Installe)]),
            Some("meules"),
        ),
        page(
            "partie-la-mienne",
            LARGE,
            avec(Partie { vocal: Vocal::DejaLa, ..partie(Acces::Mienne { relancer: false }, &["Ana", "Kévin", "Lina"]) }, vec![Case { ouvert: true, ..meules(Etat::Installe) }]),
            None,
        ),
        page(
            "partie-a-relancer",
            ETROIT,
            Vue {
                arrete: Some("Meules et Merveilles s'est arrêté tout seul".into()),
                arrete_dans: Some(7),
                empechement: Some("Une partie est déjà ouverte dans ton salon."),
                invites: vec![(7, 1)],
                ..avec(Partie { vocal: Vocal::DejaLa, ..partie(Acces::Mienne { relancer: true }, &[]) }, vec![meules(Etat::Installe)])
            },
            None,
        ),
        page("partie-moderateur", [660.0, 760.0], avec(Partie { fermable: true, ..partie(Acces::AMettreAJour, &["Kévin", "Lina"]) }, vec![meules(Etat::MiseAJour), feux(Etat::Installe)]), None),
        page("partie-moderateur-etroit", ETROIT, avec(Partie { fermable: true, ..partie(Acces::AInstaller, &["Kévin", "Lina"]) }, vec![meules(Etat::AInstaller), feux(Etat::Installe)]), None),
        page(
            "partie-hote-en-retard",
            LARGE,
            Vue {
                refus: Some("la partie est complète".into()),
                souci: Some("le site répond 500".into()),
                ..avec(Partie { vocal: Vocal::DejaLa, ..partie(Acces::HoteEnRetard, &["Kévin", "Lina"]) }, vec![meules(Etat::Installe), feux(Etat::Installe)])
            },
            None,
        ),
        fil("fil-1", [760.0, 980.0], fil_1()),
        fil("fil-1-etroit", [360.0, 2000.0], fil_1()),
        fil("fil-2", [760.0, 980.0], fil_2()),
        fil("fil-2-etroit", [360.0, 2000.0], fil_2()),
        fil("fil-3", [760.0, 980.0], fil_3()),
    ]
}

impl Banc {
    fn poser(&mut self, ctx: &egui::Context) {
        (self.images, self.demandee) = (0, false);
        let Some(scene) = self.scenes.get(self.n) else { return };
        if let Quoi::Page(_, fiche) = &scene.quoi {
            self.page = PageJeux::default();
            self.page.ouvrir(fiche.map(str::to_string));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(scene.taille.into()));
    }
}

impl eframe::App for Banc {
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let Some(scene) = self.scenes.get(self.n) else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        let nom = scene.nom;
        let page = &mut self.page;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(couleur::BG_BASE()).inner_margin(marge::egale(espace::XL)))
            .show(ui, |ui| match &scene.quoi {
                Quoi::Page(vue, _) => {
                    page.show(ui, vue);
                }
                Quoi::Fil(fiches) => {
                    for (i, fiche) in fiches.iter().enumerate() {
                        ui.push_id(i, |ui| jeux_fiche::dessiner(ui, fiche));
                        ui.add_space(espace::S);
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
