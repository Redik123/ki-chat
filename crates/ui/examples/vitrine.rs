//! La vitrine de ki-ui : chaque composant, la palette et les échelles, sur
//! une seule page — pour voir d'un coup d'œil ce qu'une appli ki-* a sous
//! la main, et vérifier qu'un changement de ki-ui n'abîme rien.
//!
//! `cargo run -p ki-ui --example vitrine`
//!
//! `VITRINE_CAPTURE=dossier` : la vitrine se photographie page par page
//! (`vitrine-1.png`, `vitrine-2.png`…) puis se ferme — de quoi voir un
//! changement sans ouvrir la fenêtre soi-même. `VITRINE_THEME=clair` (ou
//! `clair/violet`, `noel`, `nouvel-an`) la montre dans un autre thème.

use eframe::egui::{self, vec2, Color32, CornerRadius, RichText, Sense};
use ki_ui::composants::{self as c, Bouton, Taille, Texte, Ton};
use ki_ui::flex::{Case, Flex, Repartit};
use ki_ui::icones::{self, Icon};
use ki_ui::jetons::{couleur, espace, largeur, police, rayon, texte};
use ki_ui::liste::Liste;
use ki_ui::tableau::{Colonne, Tableau};

fn main() -> eframe::Result {
    // Le mouchard de ki-ui parle au journal : on le veut dans le terminal.
    let _ = tracing_subscriber::fmt().try_init();
    let mut fenetre = egui::ViewportBuilder::default().with_inner_size([1100.0, 860.0]).with_title("Vitrine ki-ui");
    if std::env::var_os("VITRINE_CAPTURE").is_some() {
        // Personne ne regarde : loin des écrans, sans prendre le clavier.
        fenetre = fenetre.with_position([-12000.0, -12000.0]).with_taskbar(false).with_active(false);
    }
    let options = eframe::NativeOptions {
        viewport: fenetre,
        ..Default::default()
    };
    eframe::run_native(
        "vitrine-ki-ui",
        options,
        Box::new(|cc| {
            ki_ui::style::installer(&cc.egui_ctx);
            if let Ok(voulu) = std::env::var("VITRINE_THEME") {
                let (theme, accent) = voulu.split_once('/').unwrap_or((&voulu, ""));
                let palette = ki_ui::theme::Theme::depuis(theme).palette(ki_ui::theme::Accent::depuis(accent));
                ki_ui::theme::poser(&cc.egui_ctx, &palette);
            }
            let capture = std::env::var_os("VITRINE_CAPTURE").map(|d| Capture {
                dossier: d.into(),
                page: 0,
                attente: 0,
                demandee: false,
            });
            Ok(Box::new(Vitrine { capture, ..Default::default() }))
        }),
    )
}

#[derive(Default)]
struct Vitrine {
    actif: bool,
    mode: u8,
    qualite: u8,
    pseudo: String,
    volume: f32,
    onglet: u8,
    /// Le champ de la section emoji.
    message: String,
    bandeau_ferme: bool,
    /// Les clés des éléments de la liste virtualisée, et la prochaine à
    /// donner à ce qu'on ajoute au-dessus.
    elements: Vec<u64>,
    plus_ancien: u64,
    capture: Option<Capture>,
}

/// Le mode capture : une page d'écran à la fois, photographiée quand la
/// mise en page s'est posée.
struct Capture {
    dossier: std::path::PathBuf,
    page: usize,
    /// Images à laisser passer avant de photographier la page.
    attente: u32,
    demandee: bool,
}

impl eframe::App for Vitrine {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Les vumètres et le sablier bougent : une image par 30 ms.
        // En capture, l'heure est arrêtée : deux photos se comparent.
        let temps = if self.capture.is_some() { 1.0 } else { ui.input(|i| i.time) };
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(30));
        let niveau = ((temps * 1.7).sin() * 0.5 + 0.5) as f32;

        let mut zone = egui::ScrollArea::vertical().auto_shrink([false, false]);
        if let Some(c) = &self.capture {
            zone = zone.vertical_scroll_offset(c.page as f32 * (ui.available_height() - 80.0).max(200.0));
        }
        egui::CentralPanel::default().show(ui, |ui| {
            let sortie = zone.show(ui, |ui| {
                ui.label(RichText::new("Vitrine ki-ui").size(texte::GRAND).strong().color(couleur::TEXT()));
                c::hint(ui, "Tout ce qu'une appli ki-* a sous la main : jetons, composants, mise en page.");
                ui.add_space(espace::L);

                self.palette(ui);
                self.echelles(ui);
                self.boutons(ui);
                self.typage(ui);
                self.icones(ui);
                self.reglages(ui);
                self.bandeaux(ui);
                self.emoji(ui);
                self.mesures(ui, niveau, temps);
                self.flex(ui);
                self.tableau_de_bord(ui);
                self.liste(ui);
            });
            if self.capture.is_some() {
                self.photographier(ui, sortie.state.clamped_offset().y, sortie.content_size.y - sortie.inner_rect.height());
            }
        });
    }
}

/// La dernière capture rendue par egui : son rappel la dépose ici.
static CAPTURE: std::sync::Mutex<Option<std::sync::Arc<egui::ColorImage>>> = std::sync::Mutex::new(None);

impl Vitrine {
    /// Le mode capture, à chaque image : attendre que la page se pose, la
    /// demander à egui, l'écrire quand elle arrive, passer à la suivante.
    fn photographier(&mut self, ui: &egui::Ui, decalage: f32, fond: f32) {
        let Some(c) = &mut self.capture else { return };
        let image = CAPTURE.lock().ok().and_then(|mut c| c.take());
        if let Some(image) = image {
            c.page += 1;
            let chemin = c.dossier.join(format!("vitrine-{}.png", c.page));
            let fichier = std::fs::File::create(&chemin).expect("dossier de capture");
            let mut png = png::Encoder::new(std::io::BufWriter::new(fichier), image.width() as u32, image.height() as u32);
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            let octets: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
            png.write_header().and_then(|mut w| w.write_image_data(&octets)).expect("écriture du PNG");
            println!("{}", chemin.display());
            c.demandee = false;
            c.attente = 0;
            // La dernière page atteinte : c'est fini.
            if decalage >= fond - 1.0 {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        c.attente += 1;
        if !c.demandee && c.attente > 6 {
            c.demandee = true;
            ui.ctx().request_screenshot(|image| {
                if let Ok(mut c) = CAPTURE.lock() {
                    *c = Some(image);
                }
            });
        }
        ui.ctx().request_repaint();
    }

    fn palette(&mut self, ui: &mut egui::Ui) {
        c::section(ui, Icon::Star, "Palette", Some("ki_ui::jetons::couleur"), |ui| {
            Flex::ligne().ecart(espace::M).passer_a_la_ligne().show(ui, "teintes", |f| {
                for (nom, teinte) in couleur::NOMMEES() {
                    f.ui(|ui| {
                        ui.vertical(|ui| {
                            let (rect, _) = ui.allocate_exact_size(vec2(110.0, 34.0), Sense::hover());
                            ui.painter().rect_filled(rect, CornerRadius::same(rayon::M), teinte);
                            ui.label(RichText::new(nom).size(texte::MINUSCULE).color(couleur::TEXT_DIM()));
                        });
                    });
                }
            });
        });
    }

    fn echelles(&mut self, ui: &mut egui::Ui) {
        c::section(ui, Icon::Sliders, "Échelles", Some("espace, rayon, texte"), |ui| {
            c::section_label(ui, "espaces");
            for (nom, v) in [
                ("XXS", espace::XXS),
                ("XS", espace::XS),
                ("S", espace::S),
                ("M", espace::M),
                ("L", espace::L),
                ("XL", espace::XL),
                ("XXL", espace::XXL),
            ] {
                ui.horizontal(|ui| {
                    ui.add_sized(vec2(70.0, 14.0), egui::Label::new(RichText::new(format!("{nom} · {v}")).size(texte::PETIT)));
                    let (rect, _) = ui.allocate_exact_size(vec2(v * 4.0, 10.0), Sense::hover());
                    ui.painter().rect_filled(rect, CornerRadius::same(2), couleur::ACCENT());
                });
            }
            ui.add_space(espace::M);
            c::section_label(ui, "rayons");
            Flex::ligne().ecart(espace::L).show(ui, "rayons", |f| {
                for (nom, r) in [("S", rayon::S), ("M", rayon::M), ("L", rayon::L), ("XL", rayon::XL), ("PILULE", rayon::PILULE)] {
                    f.ui(|ui| {
                        ui.vertical(|ui| {
                            let (rect, _) = ui.allocate_exact_size(vec2(64.0, 40.0), Sense::hover());
                            ui.painter().rect_filled(rect, CornerRadius::same(r), couleur::BG_ACTIVE());
                            ui.label(RichText::new(format!("{nom} · {r}")).size(texte::MINUSCULE));
                        });
                    });
                }
            });
            ui.add_space(espace::M);
            c::section_label(ui, "texte");
            for (nom, t) in [
                ("MINUSCULE", texte::MINUSCULE),
                ("PETIT", texte::PETIT),
                ("COURANT", texte::COURANT),
                ("CORPS", texte::CORPS),
                ("TITRE", texte::TITRE),
                ("GRAND", texte::GRAND),
            ] {
                ui.label(RichText::new(format!("{nom} · {t} — Portez ce vieux whisky au juge blond")).size(t));
            }
        });
    }

    fn boutons(&mut self, ui: &mut egui::Ui) {
        c::section(ui, Icon::Play, "Boutons", Some("Bouton : surface, principal, teinté, icône seule"), |ui| {
            Flex::ligne().ecart(espace::S).passer_a_la_ligne().show(ui, "boutons", |f| {
                f.ui(|ui| c::Bouton::new("Lecture").icone(Icon::Play).show(ui));
                f.ui(|ui| c::Bouton::new("Envoyer").icone(Icon::Send).principal().show(ui));
                f.ui(|ui| c::Bouton::new("Accent").icone(Icon::Check).teinte(Ton::Accent).show(ui));
                f.ui(|ui| c::Bouton::new("Danger").icone(Icon::Close).teinte(Ton::Danger).show(ui));
                f.ui(|ui| c::Bouton::new("Attention").icone(Icon::Warning).teinte(Ton::Alerte).show(ui));
                f.ui(|ui| c::Bouton::new("Info").icone(Icon::Info).teinte(Ton::Info).show(ui));
                f.ui(|ui| c::Bouton::icone_seule(Icon::Gear).bulle("Réglages").show(ui));
                f.ui(|ui| c::Bouton::icone_seule(Icon::Send).couleur(couleur::ACCENT()).bulle("Envoyer, teinté").show(ui));
            });
        });
    }

    fn typage(&mut self, ui: &mut egui::Ui) {
        c::section(ui, Icon::Pencil, "Rôles de texte", Some("typo::Texte × typo::Ton — ce qu'un texte est, et ce qu'il dit"), |ui| {
            for role in Texte::TOUS {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(vec2(110.0, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_min_width(110.0);
                        c::texte(ui, Texte::Aide, format!("{role:?} · {}", role.taille()));
                    });
                    c::texte(ui, role, "Portez ce vieux whisky au juge blond");
                });
            }
            ui.add_space(espace::M);
            c::section_label(ui, "tons");
            Flex::ligne().ecart(espace::L).passer_a_la_ligne().show(ui, "tons", |f| {
                for ton in Ton::TOUS {
                    f.ui(|ui| c::texte_ton(ui, Texte::Corps, ton, format!("{ton:?}")));
                }
            });
        });
        c::section(ui, Icon::Play, "Bouton : tailles et états", Some("Bouton::new(…).taille(…).actif(…).en_charge(…).bulle(…)"), |ui| {
            Flex::ligne().ecart(espace::S).aligner(ki_ui::flex::Aligne::Centre).passer_a_la_ligne().show(ui, "tailles", |f| {
                for (taille, nom) in [(Taille::S, "Taille S"), (Taille::M, "Taille M"), (Taille::L, "Taille L")] {
                    f.ui(|ui| Bouton::new(nom).icone(Icon::Check).taille(taille).show(ui));
                    f.ui(|ui| Bouton::new(nom).principal().taille(taille).show(ui));
                }
            });
            ui.add_space(espace::M);
            Flex::ligne().ecart(espace::S).passer_a_la_ligne().show(ui, "etats", |f| {
                f.ui(|ui| Bouton::new("Désactivé").icone(Icon::Send).actif(false).bulle("il manque un destinataire").show(ui));
                f.ui(|ui| Bouton::new("Désactivé").principal().actif(false).show(ui));
                f.ui(|ui| Bouton::new("Désactivé").teinte(Ton::Danger).actif(false).show(ui));
                f.ui(|ui| Bouton::new("Export en cours").icone(Icon::Download).en_charge(true).show(ui));
                f.ui(|ui| Bouton::new("Envoi en cours").principal().en_charge(true).show(ui));
                f.ui(|ui| Bouton::new("Largeur imposée").largeur(220.0).show(ui));
            });
        });
    }

    fn icones(&mut self, ui: &mut egui::Ui) {
        c::section(ui, Icon::Star, "Icônes", Some("ki_ui::icones — 40 icônes vectorielles"), |ui| {
            Flex::ligne().ecart(espace::M).passer_a_la_ligne().show(ui, "icones", |f| {
                for icone in Icon::TOUTES {
                    f.case(Case::new().largeur(84.0), |ui| {
                        ui.vertical_centered(|ui| {
                            let (rect, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
                            icones::draw(ui.painter(), rect, icone, couleur::TEXT());
                            ui.label(RichText::new(format!("{icone:?}")).size(texte::MINUSCULE).color(couleur::TEXT_FAINT()));
                        });
                    });
                }
            });
        });
    }

    fn reglages(&mut self, ui: &mut egui::Ui) {
        c::section(ui, Icon::Gear, "Réglages", Some("onglets, section, ligne, interrupteur, segmente, pastilles, curseur"), |ui| {
            c::onglets(ui, &mut self.onglet, &[(0, "Audio"), (1, "Réseau"), (2, "Diffusion"), (3, "Overlay")]);
            ui.add_space(espace::M);
            c::ligne(ui, "Interrupteur", |ui| {
                c::interrupteur(ui, &mut self.actif, "Activer la chose");
                c::precision(ui, "Une précision sous le contrôle, qui passe à la ligne quand la colonne est étroite.");
            });
            c::ligne(ui, "Segments", |ui| {
                c::segmente(ui, &mut self.mode, &[(0, "Ouvert"), (1, "Push-to-talk"), (2, "À la voix")]);
            });
            c::ligne(ui, "Pastilles", |ui| {
                c::pastilles(ui, &mut self.qualite, &[(0, "720p"), (1, "1080p"), (2, "1440p")]);
            });
            c::ligne(ui, "Champ", |ui| {
                ui.add(c::champ(&mut self.pseudo, "Ton pseudo"));
            });
            c::ligne(ui, "Curseur", |ui| {
                c::curseur(ui, &mut self.volume, 0.0..=200.0, " %", Some(1.0));
            });
        });
    }

    fn bandeaux(&mut self, ui: &mut egui::Ui) {
        c::section(ui, Icon::Info, "Bandeaux et repères", Some("bandeau, encart, rappel, etiquette, card…"), |ui| {
            c::bandeau(ui, Ton::Info, "Un bandeau d'information.");
            ui.add_space(espace::S);
            c::bandeau(ui, Ton::Alerte, "Un bandeau d'avertissement.");
            ui.add_space(espace::S);
            c::bandeau(ui, Ton::Danger, "Un bandeau d'erreur.");
            ui.add_space(espace::S);
            if !self.bandeau_ferme
                && c::bandeau_fermable(
                    ui,
                    Ton::Accent,
                    "Un bandeau qu'on peut fermer, et dont le texte est assez long pour passer à la ligne \
                     quand la fenêtre se fait étroite : la croix garde sa place à droite.",
                )
            {
                self.bandeau_ferme = true;
            }
            ui.add_space(espace::S);
            c::encart(ui, couleur::INFO(), |ui| {
                ui.label(RichText::new("Un encart : ce qu'on veut, sur un fond teinté.").color(couleur::INFO()));
            });
            ui.add_space(espace::S);
            c::rappel(ui, "↩ Réponse à Kiwi — un rappel discret au-dessus d'un champ, tronqué s'il le faut", "Ne plus répondre");
            ui.add_space(espace::S);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Bastion").color(couleur::TEXT()));
                c::etiquette(ui, "BOT", couleur::ACCENT());
                ui.add_space(espace::M);
                ui.label(RichText::new("Visiteur").color(couleur::TEXT()));
                c::etiquette(ui, "INVITÉ", couleur::INVITE());
            });
            ui.add_space(espace::M);
            c::group_title(ui, Icon::Chat, "Titre de groupe");
            c::field_label(ui, "Libellé de champ");
            c::hint(ui, "Une aide discrète.");
            c::hairline(ui);
            ui.add_space(espace::S);
            c::card(ui, |ui| {
                ui.label("Une carte : une surface relevée pour regrouper.");
            });
        });
    }

    fn emoji(&mut self, ui: &mut egui::Ui) {
        if self.message.is_empty() {
            self.message = "Un champ aussi : 😂👍🏽🔥 — tape ou colle des emoji".to_owned();
        }
        c::section(ui, Icon::Chat, "Emoji en couleur", Some("ki_ui::emoji — la police emoji du système, en aplats"), |ui| {
            let phrase = "gg 🔥🔥 on a gagné 😂👍🏽 bravo l'équipe 👨‍💻❤️ à demain 🎉 (drapeaux : 🇫🇷)";
            c::section_label(ui, "ki-ui");
            ki_ui::emoji::label(ui, RichText::new(phrase).size(texte::CORPS).color(couleur::TEXT()));
            c::section_label(ui, "egui seul");
            ui.label(RichText::new(phrase).size(texte::CORPS).color(couleur::TEXT()));
            ui.add_space(espace::M);
            c::section_label(ui, "en grand");
            ki_ui::emoji::label(ui, RichText::new("🔥😂🎉👀").size(40.0));
            ui.add_space(espace::M);
            c::section_label(ui, "réactions");
            ui.horizontal(|ui| {
                for (e, n) in [("👍", 3), ("❤️", 2), ("😂", 5), ("🔥", 1), ("🎉", 4)] {
                    match ki_ui::emoji::image(ui.ctx(), e) {
                        Some(image) => ui.add(egui::Button::image_and_text(image.fit_to_exact_size(vec2(18.0, 18.0)), n.to_string())),
                        None => ui.button(format!("{e} {n}")),
                    };
                }
            });
            ui.add_space(espace::M);
            c::section_label(ui, "champ de saisie");
            let mut mise_en_page = |ui: &egui::Ui, tampon: &dyn egui::TextBuffer, largeur: f32| {
                ki_ui::emoji::mise_en_page(ui, tampon.as_str(), egui::FontId::proportional(texte::CORPS), largeur)
            };
            let sortie = egui::TextEdit::multiline(&mut self.message)
                .margin(egui::Margin::symmetric(4, 2))
                .layouter(&mut mise_en_page)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .show(ui);
            ki_ui::emoji::peindre(&ui.painter().with_clip_rect(sortie.text_clip_rect), sortie.galley_pos, &sortie.galley);
            ui.add_space(espace::M);
            c::section_label(ui, "sélecteur");
            ui.horizontal(|ui| {
                if let Some(e) = ki_ui::selecteur_emoji::bouton(ui, "Emoji") {
                    self.message.push_str(&e);
                }
                c::hint(ui, "le bouton ouvre ce panneau au-dessus de lui");
            });
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                if let Some(e) = ki_ui::selecteur_emoji::panneau(ui) {
                    self.message.push_str(&e);
                }
            });
        });
    }

    fn mesures(&mut self, ui: &mut egui::Ui, niveau: f32, temps: f64) {
        c::section(ui, Icon::Volume, "Mesures et présence", Some("meter, spinner, status_dot, avatar…"), |ui| {
            c::meter(ui, niveau, vec2(240.0, 8.0), couleur::ACCENT());
            ui.add_space(espace::S);
            c::meter_with_threshold(ui, niveau, Some(0.6), vec2(240.0, 10.0), couleur::SPEAK());
            ui.add_space(espace::M);
            Flex::ligne().ecart(espace::L).show(ui, "presence", |f| {
                f.ui(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                    c::spinner(ui.painter(), rect.center(), 9.0, temps, couleur::ACCENT());
                });
                f.ui(|ui| c::status_dot(ui, couleur::SPEAK(), "en ligne", texte::PETIT));
                f.ui(|ui| c::signal_badge(ui, 3, "12 ms", couleur::ACCENT()));
                f.ui(|ui| {
                    c::stat_row(
                        ui,
                        &[(Icon::ArrowUp, "64 kbit/s".into(), couleur::TEXT_DIM()), (Icon::ArrowDown, "70 kbit/s".into(), couleur::TEXT_DIM())],
                        texte::PETIT,
                    )
                });
                f.ui(|ui| c::Avatar::new("Redik_", 40.0).parle(niveau > 0.6).show(ui));
                f.ui(|ui| c::Avatar::new("mg4230", 40.0).show(ui));
                f.ui(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
                    c::paint_server_badge(ui.painter(), rect, "ki-chat", "ts.baws.fun", None);
                });
            });
        });
    }

    fn flex(&mut self, ui: &mut egui::Ui) {
        c::section(ui, Icon::Screen, "Mise en page flex", Some("ki_ui::flex"), |ui| {
            c::section_label(ui, "un champ qui prend la place qui reste");
            Flex::ligne().ecart(espace::S).show(ui, "saisie", |f| {
                f.ui(|ui| c::Bouton::icone_seule(Icon::Paperclip).bulle("Joindre").show(ui));
                f.grandit(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.pseudo).margin(egui::Margin::symmetric(4, 5)).desired_width(ui.available_width()));
                });
                f.ui(|ui| c::Bouton::icone_seule(Icon::Send).couleur(couleur::ACCENT()).bulle("Envoyer").show(ui));
            });
            ui.add_space(espace::M);
            c::section_label(ui, "répartis : le premier au début, le dernier à la fin");
            Flex::ligne().repartir(Repartit::Entre).show(ui, "entre", |f| {
                f.ui(|ui| c::Bouton::new("Précédent").icone(Icon::ChevronLeft).show(ui));
                f.ui(|ui| ui.label(RichText::new("page 2 / 5").color(couleur::TEXT_DIM())));
                f.ui(|ui| c::Bouton::new("Suivant").icone(Icon::ChevronRight).show(ui));
            });
            ui.add_space(espace::M);
            c::section_label(ui, "passer à la ligne");
            Flex::ligne().ecart(espace::S).passer_a_la_ligne().show(ui, "etiquettes", |f| {
                for mot in ["Valorant", "Ascent", "Diamant 3", "compétitive", "party 2/5", "Lotus", "Haven", "8-9", "Jett", "Chamber"] {
                    f.ui(|ui| {
                        egui::Frame::NONE
                            .fill(couleur::BG_ACTIVE())
                            .corner_radius(CornerRadius::same(rayon::PILULE))
                            .inner_margin(egui::Margin::symmetric(10, 4))
                            .show(ui, |ui| ui.label(RichText::new(mot).size(texte::PETIT).color(ki_ui::theme::voile(255))));
                    });
                }
            });
        });
    }

    fn tableau_de_bord(&mut self, ui: &mut egui::Ui) {
        c::section(
            ui,
            Icon::Target,
            "Tableaux de bord",
            Some("ki_ui::composants::{Kpi, grille, surface} · ki_ui::tableau · police::moyenne"),
            |ui| {
                c::section_label(ui, "des tuiles qui passent à la ligne");
                let serie = [12.0, 14.0, 13.0, 17.0, 16.0, 19.0, 18.0, 22.0];
                let tuiles: [(&str, &str, Option<c::Ecart>, &str); 5] = [
                    ("K/D", "1,24", Some(c::Ecart::new(0.12, "+0,12")), "médiane 1,05"),
                    ("ACS", "231", Some(c::Ecart::new(-14.0, "−14")), "médiane 218"),
                    ("Victoires", "58 %", Some(c::Ecart::new(0.0, "=")), "sur 40 matchs"),
                    ("Morts", "14,2", Some(c::Ecart::new(1.3, "+1,3").a_l_envers()), "par match"),
                    ("RR", "Platine 2", None, "≈ 2 victoires pour Platine 3"),
                ];
                c::grille(ui, tuiles.len(), largeur::TUILE_MIN, espace::L, |ui, i| {
                    let (intitule, valeur, ecart, precision) = tuiles[i].clone();
                    let mut tuile = c::Kpi::new(intitule, valeur).precision(precision).serie(&serie);
                    if let Some(e) = ecart {
                        tuile = tuile.ecart(e);
                    }
                    if i == 4 {
                        tuile = tuile.couleur(couleur::INFO());
                    }
                    tuile.show(ui);
                });
                ui.add_space(espace::L);
                c::section_label(ui, "un tableau : clic sur un en-tête pour trier, colonnes masquées quand la place manque");
                let mut lignes = [
                    ("Jerem", "Diamant 1", 142, "VVDVV"),
                    ("drion", "Platine 2", 88, "VDVVD"),
                    ("Pandora", "Or 3", 40, "DVVDV"),
                    ("Kevin", "Platine 1", -12, "DDVDV"),
                    ("Lina", "Argent 2", 0, "VDDVD"),
                ];
                #[derive(Clone, Copy, PartialEq)]
                enum Col {
                    Membre,
                    Rang,
                    Forme,
                    SeptJours,
                }
                let tableau = Tableau::new("vitrine-classement")
                    .colonne(Col::Membre, Colonne::new("Membre", 140.0).grandit().triable())
                    .colonne(Col::Rang, Colonne::new("Rang", 100.0).priorite(1))
                    .colonne(Col::Forme, Colonne::new("Forme", 90.0).priorite(2))
                    .colonne(Col::SeptJours, Colonne::new("7 j", 64.0).droite().triable().info("les RR gagnés sur 7 jours"))
                    .tri_par_defaut(Col::SeptJours, false);
                if let Some(tri) = tableau.tri(ui) {
                    match tri.colonne {
                        Col::Membre => lignes.sort_by_key(|l| l.0.to_lowercase()),
                        _ => lignes.sort_by_key(|l| l.2),
                    }
                    if !tri.croissant {
                        lignes.reverse();
                    }
                }
                c::surface(ui, |ui| {
                    tableau.show(ui, lignes.len(), |ui, i, colonne| {
                        let (nom, rang, rr, forme) = lignes[i];
                        match colonne {
                            Col::Membre => {
                                ui.label(RichText::new(nom).color(couleur::pour_pseudo(nom)));
                            }
                            Col::Rang => {
                                ui.label(RichText::new(rang).color(couleur::TEXT_DIM()));
                            }
                            Col::Forme => {
                                for r in forme.chars() {
                                    let teinte = if r == 'V' { couleur::ACCENT() } else { couleur::DANGER() };
                                    let (rect, _) = ui.allocate_exact_size(vec2(9.0, 9.0), Sense::hover());
                                    ui.painter().rect_filled(rect, CornerRadius::same(2), teinte);
                                }
                            }
                            Col::SeptJours => {
                                let teinte = match rr {
                                    r if r > 0 => couleur::ACCENT(),
                                    r if r < 0 => couleur::DANGER(),
                                    _ => couleur::TEXT_FAINT(),
                                };
                                ui.label(RichText::new(format!("{rr:+}")).font(police::moyenne(ui.ctx(), texte::CORPS)).color(teinte));
                            }
                        }
                    });
                });
                ui.add_space(espace::L);
                c::section_label(ui, "le poids du texte");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Ubuntu Light 3 – 1").size(texte::KPI).color(couleur::TEXT()));
                    ui.add_space(espace::XL);
                    ui.label(RichText::new("Ubuntu Medium 3 – 1").font(police::moyenne(ui.ctx(), texte::KPI)).color(couleur::TEXT()));
                });
            },
        );
    }

    fn liste(&mut self, ui: &mut egui::Ui) {
        if self.elements.is_empty() {
            self.plus_ancien = 1_000_000;
            self.elements = (self.plus_ancien..self.plus_ancien + 10_000).collect();
        }
        c::section(ui, Icon::Chat, "Liste virtualisée", Some("ki_ui::liste"), |ui| {
            let mut en_haut = false;
            let mut en_bas = false;
            ui.horizontal(|ui| {
                en_haut = c::Bouton::new("500 plus anciens").icone(Icon::ArrowUp).show(ui).clicked();
                en_bas = c::Bouton::new("Un nouveau").icone(Icon::ArrowDown).show(ui).clicked();
            });
            if en_haut {
                let debut = self.plus_ancien - 500;
                self.elements.splice(0..0, debut..self.plus_ancien);
                self.plus_ancien = debut;
            }
            if en_bas {
                let suivant = self.elements.last().map_or(0, |d| d + 1);
                self.elements.push(suivant);
            }
            ui.add_space(espace::S);
            let elements = &self.elements;
            let sortie = ui
                .allocate_ui(vec2(ui.available_width(), 320.0), |ui| {
                    Liste::new("vitrine-liste").coller_en_bas(true).show(
                        ui,
                        elements.len(),
                        |i| elements[i],
                        |ui, i| {
                            let cle = elements[i];
                            // Des longueurs variées : de quoi passer à la
                            // ligne, ou pas.
                            let mots = 3 + (cle * 7919 % 41) as usize;
                            let texte_ = std::iter::repeat_n("ki-chat", mots).collect::<Vec<_>>().join(" ");
                            ui.horizontal_top(|ui| {
                                ui.label(RichText::new(format!("#{cle}")).color(couleur::pour_pseudo(&cle.to_string())).strong());
                                ui.add(egui::Label::new(RichText::new(texte_).color(couleur::TEXT_DIM())).wrap());
                            });
                        },
                    )
                })
                .inner;
            c::hint(
                ui,
                format!(
                    "{} éléments, {} construits à cette image, {} mesurés d'avance — {}",
                    self.elements.len(),
                    sortie.dessines,
                    sortie.mesures,
                    if sortie.en_bas { "collée en bas" } else { "remontée" }
                ),
            );
        });
    }
}
