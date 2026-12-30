//! Lire un fichier partagé sans quitter ki-chat : un texte ou un journal,
//! ce que contient une archive ZIP, les pages d'un PDF.
//!
//! Rien ne se fait sans un clic sur « Ouvrir » : le fichier n'est lu que
//! chez celui qui veut le voir, jamais chez tout le salon parce que
//! quelqu'un l'a posté (voir la note « rien de lourd chez les joueurs »).
//! Et chacun ne prend que ce qu'il lui faut : le début d'un texte, la fin
//! d'une archive — son sommaire —, un PDF entier mais borné. Rien n'est
//! extrait ni lancé.

use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use ki_ui::jetons::{espace, texte};
use ki_ui::typo::Texte;

use crate::icons::Icon;
use crate::ui::{self, Ton};
use crate::zip_liste::{self, Entree};
use crate::KiApp;

/// Ce qu'on lit d'un texte au plus : au-delà, on montre le début.
const TEXTE_MAX: u64 = 256 * 1024;
/// Un PDF plus gros ne s'ouvre pas ici : il s'enregistre.
#[cfg(windows)]
const PDF_MAX: u64 = 64 * 1024 * 1024;
/// Une archive servie d'un bloc par un serveur qui ne sert pas de tranches.
const ARCHIVE_ENTIERE_MAX: u64 = 32 * 1024 * 1024;

/// Ce que le lecteur sait ouvrir.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Genre {
    Texte,
    Archive,
    /// Par le moteur PDF de Windows : ailleurs, le PDF s'enregistre.
    #[cfg(windows)]
    Pdf,
}

/// Le genre d'un fichier d'après son extension, s'il s'ouvre ici.
pub(crate) fn genre(nom: &str) -> Option<Genre> {
    const TEXTES: [&str; 30] = [
        "txt", "log", "md", "json", "toml", "yaml", "yml", "ini", "cfg", "conf", "csv", "tsv", "xml", "html", "css", "rs",
        "py", "js", "ts", "c", "h", "cpp", "java", "kt", "go", "lua", "sh", "ps1", "bat", "sql",
    ];
    let ext = nom.rsplit_once('.')?.1.to_lowercase();
    match ext.as_str() {
        "zip" | "jar" | "apk" => Some(Genre::Archive),
        #[cfg(windows)]
        "pdf" => Some(Genre::Pdf),
        e if TEXTES.contains(&e) => Some(Genre::Texte),
        _ => None,
    }
}

/// Une taille, lisible : « 820 o », « 12 Ko », « 3,4 Mo », « 1,2 Go ».
pub(crate) fn taille_lisible(octets: u64) -> String {
    const UNITES: [&str; 4] = ["Ko", "Mo", "Go", "To"];
    if octets < 1024 {
        return format!("{octets} o");
    }
    let mut v = octets as f64 / 1024.0;
    let mut u = 0;
    while v >= 1024.0 && u + 1 < UNITES.len() {
        v /= 1024.0;
        u += 1;
    }
    let chiffres = if v >= 10.0 { format!("{v:.0}") } else { format!("{v:.1}").replace('.', ",") };
    format!("{chiffres} {}", UNITES[u])
}

/// Le total d'un en-tête `Content-Range: bytes a-b/total`.
fn total_de_la_tranche(en_tete: &str) -> Option<u64> {
    en_tete.rsplit_once('/')?.1.trim().parse().ok()
}

/// Ce que le fil de chargement rend.
enum Charge {
    Texte { lignes: Vec<String>, tronque: bool },
    Archive { entrees: Vec<Entree>, annoncees: u64 },
    #[cfg(windows)]
    Pdf(Vec<u8>),
    Erreur(String),
}

/// Le début d'un texte : `TEXTE_MAX` octets au plus, par une tranche.
fn charger_texte(agent: &ureq::Agent, url: &str) -> Result<Charge, String> {
    let reponse = agent
        .get(url)
        .set("Range", &format!("bytes=0-{}", TEXTE_MAX - 1))
        .timeout(Duration::from_secs(30))
        .call()
        .map_err(|e| e.to_string())?;
    let total = reponse.header("Content-Range").and_then(total_de_la_tranche);
    let mut octets = Vec::new();
    reponse.into_reader().take(TEXTE_MAX + 1).read_to_end(&mut octets).map_err(|e| e.to_string())?;
    let tronque = octets.len() as u64 > TEXTE_MAX || total.is_some_and(|t| t > TEXTE_MAX);
    octets.truncate(TEXTE_MAX as usize);
    // Des octets nuls au début : ce n'est pas du texte, malgré son nom.
    if octets.iter().take(8192).any(|o| *o == 0) {
        return Err("ce fichier n'est pas du texte, malgré son nom".into());
    }
    let texte = String::from_utf8_lossy(&octets);
    let lignes = texte.lines().map(|l| l.replace('\t', "    ")).collect();
    Ok(Charge::Texte { lignes, tronque })
}

/// Le sommaire d'une archive : sa fin d'abord, puis son répertoire central
/// s'il commence plus haut.
fn charger_archive(agent: &ureq::Agent, url: &str) -> Result<Charge, String> {
    let tranche = |plage: String, plafond: u64| -> Result<(Vec<u8>, Option<u64>), String> {
        let reponse = agent.get(url).set("Range", &plage).timeout(Duration::from_secs(60)).call().map_err(|e| e.to_string())?;
        let partiel = reponse.status() == 206;
        let total = reponse.header("Content-Range").and_then(total_de_la_tranche);
        let mut octets = Vec::new();
        reponse.into_reader().take(plafond + 1).read_to_end(&mut octets).map_err(|e| e.to_string())?;
        if octets.len() as u64 > plafond {
            return Err("archive trop grosse pour en lire le sommaire ici : enregistre-la".into());
        }
        Ok((octets, if partiel { total } else { None }))
    };
    let (fin, total) = tranche(format!("bytes=-{}", zip_liste::FIN_A_LIRE), ARCHIVE_ENTIERE_MAX)?;
    // Un serveur qui ne sert pas de tranches a rendu le fichier entier.
    let total = total.unwrap_or(fin.len() as u64);
    let rep = zip_liste::repertoire(&fin, total)?;
    let depart = total - fin.len() as u64;
    let repertoire = if rep.debut >= depart {
        let i = (rep.debut - depart) as usize;
        fin[i..i + rep.taille as usize].to_vec()
    } else if rep.taille > zip_liste::REPERTOIRE_MAX {
        return Err("le sommaire de cette archive est trop gros pour être lu ici : enregistre-la".into());
    } else {
        tranche(format!("bytes={}-{}", rep.debut, rep.debut + rep.taille - 1), zip_liste::REPERTOIRE_MAX)?.0
    };
    Ok(Charge::Archive { entrees: zip_liste::entrees(&repertoire)?, annoncees: rep.entrees })
}

#[cfg(windows)]
fn charger_pdf(agent: &ureq::Agent, url: &str) -> Result<Charge, String> {
    let reponse = agent.get(url).timeout(Duration::from_secs(300)).call().map_err(|e| e.to_string())?;
    let trop = || format!("PDF trop gros pour l'ouvrir ici ({} au plus) : enregistre-le", taille_lisible(PDF_MAX));
    if reponse.header("Content-Length").and_then(|l| l.parse::<u64>().ok()).is_some_and(|l| l > PDF_MAX) {
        return Err(trop());
    }
    let mut octets = Vec::new();
    reponse.into_reader().take(PDF_MAX + 1).read_to_end(&mut octets).map_err(|e| e.to_string())?;
    if octets.len() as u64 > PDF_MAX {
        return Err(trop());
    }
    Ok(Charge::Pdf(octets))
}

/// Un PDF ouvert : son fil, ses pages rendues, celle qu'on regarde.
#[cfg(windows)]
struct Pdf {
    demandes: std::sync::mpsc::Sender<crate::pdf::Demande>,
    reponses: std::sync::mpsc::Receiver<crate::pdf::Reponse>,
    pages: Option<u32>,
    page: u32,
    /// Les pages rendues, à leur largeur en pixels.
    rendues: std::collections::HashMap<u32, (u32, egui::TextureHandle)>,
    /// Ce qui a été demandé au fil et n'est pas encore revenu.
    en_vol: Option<(u32, u32)>,
    erreur: Option<String>,
}

enum Contenu {
    Chargement,
    Erreur(String),
    Texte { lignes: Vec<String>, tronque: bool },
    Archive { entrees: Vec<Entree>, annoncees: u64 },
    #[cfg(windows)]
    Pdf(Box<Pdf>),
}

/// Ce qui est ouvert dans le lecteur.
struct Ouvert {
    nom: String,
    /// L'adresse telle qu'elle est dans le message : « Enregistrer » la
    /// reprend.
    url: String,
    genre: Genre,
    recu: Arc<Mutex<Option<Charge>>>,
    contenu: Contenu,
}

/// La fenêtre du lecteur : un fichier à la fois.
#[derive(Default)]
pub(crate) struct Lecteur {
    ouvert: Option<Ouvert>,
}

impl Lecteur {
    /// Ouvre `nom` (à l'adresse `url` du message, téléchargée par
    /// `url_http`) et lance sa lecture sur un fil.
    pub(crate) fn ouvrir(&mut self, ctx: &egui::Context, agent: ureq::Agent, url: &str, url_http: String, nom: String, genre: Genre) {
        let recu = Arc::new(Mutex::new(None));
        let (boite, ctx_fil) = (recu.clone(), ctx.clone());
        std::thread::Builder::new()
            .name("ki-lecteur".into())
            .spawn(move || {
                let charge = match genre {
                    Genre::Texte => charger_texte(&agent, &url_http),
                    Genre::Archive => charger_archive(&agent, &url_http),
                    #[cfg(windows)]
                    Genre::Pdf => charger_pdf(&agent, &url_http),
                }
                .unwrap_or_else(Charge::Erreur);
                *boite.lock().unwrap() = Some(charge);
                ctx_fil.request_repaint();
            })
            .ok();
        self.ouvert = Some(Ouvert { nom, url: url.to_string(), genre, recu, contenu: Contenu::Chargement });
    }

    /// Pour l'outil de test, qui dit à Claude ce qui est ouvert.
    #[cfg(all(debug_assertions, windows))]
    pub(crate) fn est_ouvert(&self) -> bool {
        self.ouvert.is_some()
    }
}

impl Ouvert {
    /// Ce que le fil de chargement a rendu, s'il a fini.
    fn recevoir(&mut self, ctx: &egui::Context) {
        let Some(charge) = self.recu.lock().unwrap().take() else { return };
        self.contenu = match charge {
            Charge::Texte { lignes, tronque } => Contenu::Texte { lignes, tronque },
            Charge::Archive { entrees, annoncees } => Contenu::Archive { entrees, annoncees },
            Charge::Erreur(e) => Contenu::Erreur(e),
            #[cfg(windows)]
            Charge::Pdf(octets) => {
                let reveil = ctx.clone();
                let (demandes, reponses) = crate::pdf::ouvrir(octets, move || reveil.request_repaint());
                Contenu::Pdf(Box::new(Pdf {
                    demandes,
                    reponses,
                    pages: None,
                    page: 0,
                    rendues: Default::default(),
                    en_vol: None,
                    erreur: None,
                }))
            }
        };
        let _ = ctx;
    }

    /// Ce qu'on dit sous le titre.
    fn sous_titre(&self) -> String {
        let extension = self.nom.rsplit_once('.').map_or(String::new(), |(_, e)| format!(" · .{}", e.to_lowercase()));
        match (&self.contenu, self.genre) {
            (Contenu::Archive { entrees, annoncees }, _) => {
                let fichiers = entrees.iter().filter(|e| !e.dossier).count();
                let decompresse: u64 = entrees.iter().map(|e| e.taille).sum();
                let plus = if *annoncees as usize > entrees.len() { format!(" (sur {annoncees} entrées)") } else { String::new() };
                format!("archive{extension} · {fichiers} fichier{}{plus} · {} une fois décompressée", if fichiers > 1 { "s" } else { "" }, taille_lisible(decompresse))
            }
            (Contenu::Texte { lignes, .. }, _) => format!("texte{extension} · {} ligne{}", lignes.len(), if lignes.len() > 1 { "s" } else { "" }),
            #[cfg(windows)]
            (Contenu::Pdf(pdf), _) => match pdf.pages {
                Some(n) => format!("PDF · {n} page{}", if n > 1 { "s" } else { "" }),
                None => "PDF".into(),
            },
            _ => format!("fichier{extension}"),
        }
    }
}

/// Le texte, ligne par ligne, numéros à gauche : seules les lignes à
/// l'écran sont posées.
fn montrer_texte(ui: &mut egui::Ui, lignes: &[String], tronque: bool) {
    if tronque {
        ui::bandeau(ui, Ton::Info, &format!("seul le début est montré ({}) : enregistre le fichier pour tout lire", taille_lisible(TEXTE_MAX)));
        ui.add_space(espace::S);
    }
    let police = egui::FontId::monospace(texte::COURANT);
    let hauteur = ui.fonts_mut(|f| f.row_height(&police)) + 2.0;
    let chiffres = lignes.len().max(1).to_string().len();
    // Sans espace entre les lignes, et chacune haute de `hauteur` pile :
    // c'est sur cette hauteur que la zone calcule les lignes à poser.
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::both().auto_shrink([false, false]).show_rows(ui, hauteur, lignes.len(), |ui, rangees| {
        for i in rangees {
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), hauteur), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_height(hauteur);
                ui.spacing_mut().item_spacing.x = espace::M;
                ui.label(egui::RichText::new(format!("{:>chiffres$}", i + 1)).font(police.clone()).color(crate::theme::TEXT_FAINT()));
                ui.add(egui::Label::new(egui::RichText::new(&lignes[i]).font(police.clone()).color(crate::theme::TEXT_DIM())).extend());
            });
        }
    });
}

/// Le sommaire d'une archive : un tableau trié, et ce qu'il faut savoir
/// avant d'ouvrir ce qu'il y a dedans.
fn montrer_archive(ui: &mut egui::Ui, entrees: &[Entree]) {
    use ki_ui::tableau::{Colonne, Tableau};
    if entrees.iter().any(Entree::executable) {
        ui::bandeau(ui, Ton::Alerte, "elle contient des programmes ou des scripts : ne les lance que si tu sais d'où ils viennent");
        ui.add_space(espace::S);
    }
    if entrees.iter().any(|e| e.chiffre) {
        ui::bandeau(ui, Ton::Info, "certains fichiers sont protégés par un mot de passe");
        ui.add_space(espace::S);
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Col {
        Nom,
        Taille,
    }
    let tableau = Tableau::new("lecteur-archive")
        .colonne(Col::Nom, Colonne::new("Fichier", 200.0).grandit().triable())
        .colonne(Col::Taille, Colonne::new("Taille", 90.0).droite().chiffre().triable())
        .hauteur_ligne(28.0);
    let mut ordre: Vec<usize> = (0..entrees.len()).collect();
    if let Some(tri) = tableau.tri(ui) {
        match tri.colonne {
            Col::Nom => ordre.sort_by(|&a, &b| entrees[a].nom.to_lowercase().cmp(&entrees[b].nom.to_lowercase())),
            Col::Taille => ordre.sort_by_key(|&i| entrees[i].taille),
        }
        if !tri.croissant {
            ordre.reverse();
        }
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        tableau.show(ui, ordre.len(), |ui, rang, col| {
            let e = &entrees[ordre[rang]];
            match col {
                Col::Nom => {
                    let ton = if e.executable() { Ton::Alerte } else if e.dossier { Ton::Discret } else { Ton::Neutre };
                    let cadenas = if e.chiffre { " (mot de passe)" } else { "" };
                    ui.label(Texte::Corps.riche_ton(ui, ton, format!("{}{cadenas}", e.nom)));
                }
                Col::Taille if !e.dossier => {
                    ui.label(Texte::Corps.riche_ton(ui, Ton::Discret, taille_lisible(e.taille)));
                }
                Col::Taille => {}
            }
        });
    });
}

/// Les pages d'un PDF, une à la fois, à la largeur de la fenêtre.
#[cfg(windows)]
fn montrer_pdf(ui: &mut egui::Ui, pdf: &mut Pdf) {
    use crate::pdf::{Demande, Reponse};
    // Ce que le fil a rendu depuis la dernière image.
    while let Ok(r) = pdf.reponses.try_recv() {
        match r {
            Reponse::Ouvert { pages } => pdf.pages = Some(pages),
            Reponse::Page { page, largeur, png } => {
                pdf.en_vol = None;
                if let Some(image) = crate::images::decode(&png) {
                    let texture = ui.ctx().load_texture(format!("lecteur-pdf-{page}"), image, egui::TextureOptions::LINEAR);
                    pdf.rendues.insert(page, (largeur, texture));
                    // Les pages loin de celle qu'on lit s'oublient.
                    let garde = pdf.page;
                    pdf.rendues.retain(|p, _| p.abs_diff(garde) <= 2);
                }
            }
            Reponse::Erreur(e) => {
                pdf.en_vol = None;
                pdf.erreur = Some(e);
            }
        }
    }
    if let Some(e) = &pdf.erreur {
        ui::bandeau(ui, Ton::Danger, e);
        ui.add_space(espace::S);
    }
    let Some(pages) = pdf.pages else {
        if pdf.erreur.is_none() {
            ui.label(Texte::Aide.riche_ton(ui, Ton::Discret, "ouverture du PDF…"));
        }
        return;
    };
    if pages == 0 {
        ui::bandeau(ui, Ton::Info, "ce PDF n'a aucune page");
        return;
    }
    // La navigation : boutons, et les flèches du clavier.
    ui.horizontal(|ui| {
        let avant = ui.add_enabled_ui(pdf.page > 0, |ui| ui::Bouton::icone_seule(Icon::ChevronLeft).bulle("Page précédente (←)").show(ui)).inner;
        ui.label(Texte::Corps.riche(ui, format!("page {} / {pages}", pdf.page + 1)));
        let apres = ui
            .add_enabled_ui(pdf.page + 1 < pages, |ui| ui::Bouton::icone_seule(Icon::ChevronRight).bulle("Page suivante (→)").show(ui))
            .inner;
        let (gauche, droite) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::PageUp),
                i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::PageDown),
            )
        });
        if (avant.clicked() || gauche) && pdf.page > 0 {
            pdf.page -= 1;
        }
        if (apres.clicked() || droite) && pdf.page + 1 < pages {
            pdf.page += 1;
        }
    });
    ui.add_space(espace::S);
    // La largeur voulue, en pixels de l'écran, par crans de 200 : redimen-
    // sionner la fenêtre ne fait pas rendre la page à chaque image.
    // La barre de défilement se pose sur le bord droit : la page s'arrête avant.
    let largeur_points = ui.available_width() - 14.0;
    let voulue = ((largeur_points * ui.ctx().pixels_per_point() / 200.0).ceil() * 200.0).clamp(400.0, 2400.0) as u32;
    let a_jour = pdf.rendues.get(&pdf.page).is_some_and(|(l, _)| *l == voulue);
    if !a_jour && pdf.en_vol.is_none() && pdf.demandes.send(Demande { page: pdf.page, largeur: voulue }).is_ok() {
        pdf.en_vol = Some((pdf.page, voulue));
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt(("lecteur-pdf", pdf.page)).show(ui, |ui| {
        match pdf.rendues.get(&pdf.page) {
            Some((_, texture)) => {
                let [l, h] = texture.size();
                let taille = egui::vec2(largeur_points, largeur_points * h as f32 / l.max(1) as f32);
                ui.add(egui::Image::new((texture.id(), taille)));
            }
            None => {
                ui.label(Texte::Aide.riche_ton(ui, Ton::Discret, format!("page {}…", pdf.page + 1)));
            }
        }
    });
}

impl KiApp {
    /// « Ouvrir » sur la carte d'un fichier partagé.
    pub(crate) fn lire_fichier(&mut self, ctx: &egui::Context, url: &str) {
        let nom = crate::medias::nom_du_fichier(url);
        let (Some(genre), Some(url_http)) = (genre(&nom), self.previews.pinned_url(url)) else { return };
        self.lecteur.ouvrir(ctx, self.http_agent(), url, url_http, nom, genre);
    }

    /// La fenêtre du lecteur, tant qu'un fichier y est ouvert.
    pub(crate) fn lecteur_window(&mut self, ctx: &egui::Context) {
        let Some(ouvert) = self.lecteur.ouvert.as_mut() else { return };
        ouvert.recevoir(ctx);
        let mut garder = true;
        let mut enregistrer = false;
        let sous_titre = ouvert.sous_titre();
        ki_ui::fenetre::Fenetre::new("lecteur", ouvert.nom.clone())
            .ouverte(&mut garder)
            .largeur(780.0)
            .hauteur(640.0)
            .taille_min(420.0, 300.0)
            .centree()
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(Texte::Aide.riche_ton(ui, Ton::Discret, &sous_titre));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        enregistrer = ui::Bouton::new("Enregistrer").icone(Icon::Download).show(ui).clicked();
                    });
                });
                ui.add_space(espace::S);
                match &mut ouvert.contenu {
                    Contenu::Chargement => {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
                            ui::spinner(ui.painter(), r.center(), 6.0, ui.input(|i| i.time), crate::theme::TEXT_FAINT());
                            ui.label(Texte::Aide.riche_ton(ui, Ton::Discret, "lecture du fichier…"));
                        });
                        ui.ctx().request_repaint_after(Duration::from_millis(100));
                    }
                    Contenu::Erreur(e) => ui::bandeau(ui, Ton::Danger, e),
                    Contenu::Texte { lignes, tronque } => montrer_texte(ui, lignes, *tronque),
                    Contenu::Archive { entrees, .. } => montrer_archive(ui, entrees),
                    #[cfg(windows)]
                    Contenu::Pdf(pdf) => montrer_pdf(ui, pdf),
                }
            });
        let url = ouvert.url.clone();
        if !garder {
            self.lecteur.ouvert = None;
        }
        if enregistrer {
            self.enregistrer_fichier(ctx, &url);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ce_qui_s_ouvre_ici() {
        assert_eq!(genre("journal.LOG"), Some(Genre::Texte));
        assert_eq!(genre("config.json"), Some(Genre::Texte));
        assert_eq!(genre("sauvegarde.zip"), Some(Genre::Archive));
        #[cfg(windows)]
        assert_eq!(genre("regles.pdf"), Some(Genre::Pdf));
        assert_eq!(genre("film.mkv"), None);
        assert_eq!(genre("sans_extension"), None);
        assert_eq!(genre("setup.exe"), None, "un programme ne s'ouvre pas ici");
    }

    #[test]
    fn une_taille_se_lit() {
        assert_eq!(taille_lisible(820), "820 o");
        assert_eq!(taille_lisible(12 * 1024), "12 Ko");
        assert_eq!(taille_lisible(3_565_158), "3,4 Mo");
        assert_eq!(taille_lisible(5 * 1024 * 1024 * 1024), "5,0 Go");
    }

    #[test]
    fn le_total_d_une_tranche() {
        assert_eq!(total_de_la_tranche("bytes 0-99/1234"), Some(1234));
        assert_eq!(total_de_la_tranche("bytes 10-20/*"), None);
        assert_eq!(total_de_la_tranche("n'importe quoi"), None);
    }
}
