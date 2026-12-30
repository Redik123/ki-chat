//! Le banc des pages VALORANT, dans ki-chat même — en version de debug
//! seulement : `KI_BANC_VALO=dossier ki-chat` ouvre une fenêtre sur un
//! groupe inventé, photographie chaque scène (`valo-1-profil-riche.png`…)
//! dans `dossier`, puis se ferme. Il prend les vrais modules — la page, le
//! catalogue, les icônes de rang — et non des copies : ce qu'il montre est
//! ce que ki-chat dessine. Les images viennent du cache du catalogue sur
//! le disque, s'il y en a ; sinon le texte tient leur place, comme hors
//! ligne. `BANC_THEME=clair` les prend dans un autre thème.
//!
//! Chaque scène pose la page dans une colonne de la largeur donnée, sur
//! une fenêtre assez haute pour la montrer entière.

use std::path::PathBuf;

use super::*;
use ki_protocol::{
    CompteMedaille, DetailManches, JourDeJeu, JoueurSoiree, MedailleGagnee, MedaillesDuMatch, PartieSoiree, RangValorant,
    StatsSaison,
};

/// La fenêtre : assez large pour la plus large scène, assez haute pour
/// une page entière.
const FENETRE: [f32; 2] = [1500.0, 3300.0];

/// Le dossier des photos, si le banc est demandé.
pub(crate) fn demande() -> Option<PathBuf> {
    std::env::var_os("KI_BANC_VALO").map(PathBuf::from)
}

pub(crate) fn lancer(dossier: PathBuf) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: ki_ui::banc::hors_ecran(egui::ViewportBuilder::default().with_inner_size(FENETRE).with_title("Banc VALORANT")),
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "ki-chat-banc-valo",
        options,
        Box::new(|cc| {
            theme::install(&cc.egui_ctx);
            ki_ui::banc::poser_le_theme(&cc.egui_ctx);
            Ok(Box::new(Banc::new(dossier)))
        }),
    )
}

/// Ce qu'une scène montre : l'accueil de la page au centre, un autre de
/// ses onglets, ou un profil dans une de ses vues.
#[derive(Clone, Copy)]
enum Quoi {
    Accueil { soiree: bool },
    Onglet(centre::OngletCentre),
    /// L'onglet Matchs sur les parties que le serveur rend — ici la soirée
    /// inventée — au lieu du résumé des fiches.
    MatchsDuServeur,
    Profil(profil::VueProfil),
}

/// Une scène : son nom de fichier, la fiche ouverte, la largeur de la
/// colonne et ce qu'elle montre.
struct Scene {
    nom: &'static str,
    fiche: usize,
    largeur: f32,
    quoi: Quoi,
}

const SCENES: [Scene; 22] = [
    Scene { nom: "accueil", fiche: 0, largeur: 980.0, quoi: Quoi::Accueil { soiree: true } },
    Scene { nom: "accueil-etroit", fiche: 0, largeur: 720.0, quoi: Quoi::Accueil { soiree: true } },
    Scene { nom: "accueil-serveur-d-avant", fiche: 0, largeur: 980.0, quoi: Quoi::Accueil { soiree: false } },
    Scene { nom: "classement", fiche: 0, largeur: 980.0, quoi: Quoi::Onglet(centre::OngletCentre::Classement) },
    Scene { nom: "classement-etroit", fiche: 0, largeur: 720.0, quoi: Quoi::Onglet(centre::OngletCentre::Classement) },
    Scene { nom: "classement-large", fiche: 0, largeur: 1440.0, quoi: Quoi::Onglet(centre::OngletCentre::Classement) },
    Scene { nom: "matchs", fiche: 0, largeur: 980.0, quoi: Quoi::Onglet(centre::OngletCentre::Matchs) },
    Scene { nom: "matchs-etroit", fiche: 0, largeur: 720.0, quoi: Quoi::Onglet(centre::OngletCentre::Matchs) },
    Scene { nom: "profil-riche", fiche: 0, largeur: 980.0, quoi: Quoi::Profil(profil::VueProfil::Ensemble) },
    Scene { nom: "profil-etroit", fiche: 0, largeur: 720.0, quoi: Quoi::Profil(profil::VueProfil::Ensemble) },
    Scene { nom: "profil-large", fiche: 0, largeur: 1440.0, quoi: Quoi::Profil(profil::VueProfil::Ensemble) },
    Scene { nom: "profil-matchs", fiche: 0, largeur: 980.0, quoi: Quoi::Profil(profil::VueProfil::Matchs) },
    Scene { nom: "profil-medailles", fiche: 0, largeur: 980.0, quoi: Quoi::Profil(profil::VueProfil::Medailles) },
    Scene { nom: "profil-progression", fiche: 0, largeur: 980.0, quoi: Quoi::Profil(profil::VueProfil::Progression) },
    Scene { nom: "profil-progression-etroit", fiche: 0, largeur: 720.0, quoi: Quoi::Profil(profil::VueProfil::Progression) },
    Scene { nom: "profil-comparer", fiche: 0, largeur: 980.0, quoi: Quoi::Profil(profil::VueProfil::Comparer) },
    Scene { nom: "profil-comparer-etroit", fiche: 0, largeur: 720.0, quoi: Quoi::Profil(profil::VueProfil::Comparer) },
    Scene { nom: "profil-pauvre", fiche: 1, largeur: 980.0, quoi: Quoi::Profil(profil::VueProfil::Ensemble) },
    Scene { nom: "profil-vide", fiche: 2, largeur: 980.0, quoi: Quoi::Profil(profil::VueProfil::Ensemble) },
    Scene { nom: "esport", fiche: 0, largeur: 980.0, quoi: Quoi::Onglet(centre::OngletCentre::Esport) },
    Scene { nom: "esport-etroit", fiche: 0, largeur: 720.0, quoi: Quoi::Onglet(centre::OngletCentre::Esport) },
    Scene { nom: "matchs-du-serveur", fiche: 0, largeur: 980.0, quoi: Quoi::MatchsDuServeur },
];

struct Banc {
    dossier: PathBuf,
    scene: usize,
    images: u32,
    demandee: bool,
    page: PageValo,
    stats: Vec<FicheMembre>,
    membres: Vec<Member>,
    activite: Vec<u16>,
    ouvertes: Vec<FicheOuverte>,
    soiree: Vec<PartieSoiree>,
    /// Jerem, à qui drion se compare ; le journal de drion.
    comparee: FicheOuverte,
    journal: Vec<JourDeJeu>,
    esports: Vec<MatchEsport>,
    photos: HashMap<UserId, (String, egui::TextureHandle)>,
    rangs: rangs::Rangs,
    catalogue: Catalogue,
    boutique: boutique::Lecteur,
}

/// La dernière capture rendue par egui : son rappel la dépose ici.
static CAPTURE: std::sync::Mutex<Option<std::sync::Arc<egui::ColorImage>>> = std::sync::Mutex::new(None);

impl Banc {
    fn new(dossier: PathBuf) -> Self {
        let maintenant = maintenant_ms();
        let noms = ["drion", "Jerem", "Pandora", "Kevin", "Lina"];
        let fiches: Vec<FicheValorant> = [
            (1.08, (16, 64), 40, 0x5eed),
            (1.22, (19, 30), 36, 0xbeef),
            (0.95, (13, 72), 30, 0xcafe),
            (0.88, (11, 15), 24, 0xf00d),
            (1.0, (14, 48), 28, 0xabba),
        ]
        .iter()
        .zip(noms)
        .map(|(&(niveau, rang, n, graine), nom)| fiche_inventee(nom, niveau, rang, n, graine, maintenant))
        .collect();
        let mut fiches = fiches;
        // Des parties jouées ensemble : Jerem avec drion une partie sur
        // deux, Kevin de temps en temps, et Lina une fois en face.
        for k in (0..12).step_by(2) {
            jouer_avec_drion(&mut fiches, 1, k, true);
        }
        for k in [0, 4, 9] {
            jouer_avec_drion(&mut fiches, 3, k, true);
        }
        jouer_avec_drion(&mut fiches, 4, 3, false);
        let stats: Vec<FicheMembre> = fiches
            .iter()
            .zip(noms)
            .enumerate()
            .map(|(i, (f, nom))| FicheMembre {
                user_id: i as UserId + 1,
                username: nom.to_string(),
                bilan: Some(bilan_local(f, maintenant)),
                // Le premier palier du serveur pour un groupe de cinq.
                fiche: f.resume(30, 30),
            })
            .collect();
        let mut membres: Vec<Member> = noms.iter().enumerate().map(|(i, nom)| membre(i as UserId + 1, nom)).collect();
        // Pandora joue en ce moment, Lina est en file, Kevin est parti.
        membres[2].jeu = Some(JeuStatut {
            etat: JeuEtat::EnJeu,
            file: "competitive".into(),
            carte: "Split".into(),
            score_allie: 7,
            score_adverse: 5,
            party_taille: 1,
            party_max: 5,
            rang: 13,
            ..Default::default()
        });
        membres[4].jeu = Some(JeuStatut { etat: JeuEtat::Menus, file: "competitive".into(), party_taille: 2, party_max: 5, ..Default::default() });
        membres[3].online = false;
        // Une soirée pauvre : trois classés ; puis rien du tout.
        let pauvre = FicheValorant { matchs: fiches[3].matchs[..3].to_vec(), historique_rr: fiches[3].historique_rr[..3].to_vec(), saisons: Vec::new(), medailles: None, ..fiches[3].clone() };
        let comparee = FicheOuverte { user_id: 2, username: "Jerem".into(), recue: true, fiche: Some(Arc::new(fiches[1].clone())) };
        let ouvertes = vec![
            FicheOuverte { user_id: 1, username: "drion".into(), recue: true, fiche: Some(Arc::new(fiches[0].clone())) },
            FicheOuverte { user_id: 4, username: "Kevin".into(), recue: true, fiche: Some(Arc::new(pauvre)) },
            FicheOuverte { user_id: 9, username: "Nouveau".into(), recue: true, fiche: Some(Arc::new(FicheValorant { riot_id: "Nouveau#EUW".into(), ..Default::default() })) },
        ];
        let mut page = PageValo::load(|_, defaut| defaut.to_string());
        page.fiche_classe = true;
        page.fiche_periode = PeriodeFiche::TrenteJours;
        Self {
            dossier,
            scene: 0,
            images: 0,
            demandee: false,
            page,
            stats,
            membres,
            activite: activite_du_groupe(),
            ouvertes,
            soiree: soiree_inventee(maintenant),
            comparee,
            journal: journal_invente(maintenant),
            esports: esports_inventes(maintenant),
            photos: HashMap::new(),
            rangs: rangs::Rangs::new(),
            catalogue: Catalogue::new(),
            boutique: boutique::Lecteur::new(),
        }
    }
}

impl eframe::App for Banc {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.catalogue.preparer(&ctx);
        self.catalogue.demarrer();
        for tier in 3..=27 {
            self.rangs.preparer(&ctx, tier);
        }
        let Some(scene) = SCENES.get(self.scene) else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        let soiree_servie = !matches!(scene.quoi, Quoi::Accueil { soiree: false });
        let cx = Contexte {
            stats: &self.stats,
            recu: true,
            chargement: crate::valo_donnees::Chargement::Repos,
            esports: &self.esports,
            activite: &self.activite,
            moi: Some(1),
            membres: &self.membres,
            rangs: &self.rangs,
            catalogue: &self.catalogue,
            soiree: if soiree_servie { &self.soiree } else { &[] },
            soiree_servie,
            ma_fiche: self.ouvertes[0].fiche.as_deref(),
            photos: &self.photos,
            comparee: Some(&self.comparee),
            journal: Journal { servi: true, coche: true, jours: Some(&self.journal) },
            matchs: if matches!(scene.quoi, Quoi::MatchsDuServeur) { MatchsVus::DuServeur(&self.soiree) } else { MatchsVus::DesFiches },
        };
        let ouverte = &self.ouvertes[scene.fiche];
        let page = &mut self.page;
        let boutique = &mut self.boutique;
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(theme::BG_BASE())).show(ui, |ui| {
            let colonne = Rect::from_min_size(ui.max_rect().min, Vec2::new(scene.largeur, ui.max_rect().height()));
            ui.painter().rect_filled(colonne, 0.0, theme::BG_BASE());
            let mut dedans = ui.new_child(egui::UiBuilder::new().max_rect(colonne.shrink(espace::XL)));
            match scene.quoi {
                Quoi::Accueil { .. } => {
                    page.vers_accueil();
                    page.heures = accueil::Heures::LesDeux;
                    let _ = page.centre(&mut dedans, &cx, Some(ouverte), boutique);
                }
                Quoi::Onglet(onglet) => {
                    page.onglet_centre = onglet;
                    // drion et Jerem cochés : le bouton « Comparer » se voit.
                    page.a_comparer = vec![1, 2];
                    let _ = page.centre(&mut dedans, &cx, Some(ouverte), boutique);
                }
                Quoi::MatchsDuServeur => {
                    page.onglet_centre = centre::OngletCentre::Matchs;
                    let _ = page.centre(&mut dedans, &cx, Some(ouverte), boutique);
                }
                Quoi::Profil(vue) => {
                    page.vue_profil = vue;
                    page.profil(&mut dedans, ouverte, &cx);
                }
            }
        });

        let image = CAPTURE.lock().ok().and_then(|mut c| c.take());
        if let Some(image) = image {
            let largeur = (scene.largeur as usize + 2).min(image.width());
            let chemin = self.dossier.join(format!("valo-{}-{}.png", self.scene + 1, scene.nom));
            if let Err(e) = ecrire_png(&chemin, &image, largeur) {
                eprintln!("{} : {e}", chemin.display());
            } else {
                println!("{}", chemin.display());
            }
            self.scene += 1;
            self.images = 0;
            self.demandee = false;
            ctx.request_repaint();
            return;
        }
        self.images += 1;
        // Le temps que les images du disque montent et que l'anneau glisse.
        if !self.demandee && self.images > 30 {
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

/// La photo, rognée à la largeur de la colonne et à la hauteur de ce qui
/// est dessiné (le bas vide de la fenêtre en moins).
fn ecrire_png(chemin: &std::path::Path, image: &egui::ColorImage, largeur: usize) -> anyhow::Result<()> {
    let [w, h] = image.size;
    let fond = theme::BG_BASE();
    let vide = |y: usize| (0..largeur).all(|x| image.pixels[y * w + x] == fond);
    let hauteur = (0..h).rev().find(|&y| !vide(y)).map_or(h, |y| (y + 24).min(h));
    let mut rgba = Vec::with_capacity(largeur * hauteur * 4);
    for y in 0..hauteur {
        for x in 0..largeur {
            rgba.extend_from_slice(&image.pixels[y * w + x].to_array());
        }
    }
    let rogne = image::RgbaImage::from_raw(largeur as u32, hauteur as u32, rgba).ok_or_else(|| anyhow::anyhow!("image"))?;
    rogne.save(chemin)?;
    Ok(())
}

fn membre(user_id: UserId, nom: &str) -> Member {
    Member {
        user_id,
        username: nom.into(),
        speaking: false,
        muted: false,
        streaming: None,
        force_muted: false,
        force_deafened: false,
        admin: false,
        avatar: None,
        voice: None,
        jeu: None,
        riot_id: Some(format!("{nom}#EUW")),
        rang_valorant: None,
        compte_joue: None,
        roles: Vec::new(),
        online: true,
        color: None,
        rank: 0,
        invite: false,
        mobile: false,
    }
}

/// Un tirage déterministe : la même graine, la même soirée.
struct Des(u64);

impl Des {
    fn suivant(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    /// Entre 0 et 1.
    fn part(&mut self) -> f32 {
        (self.suivant() % 10_000) as f32 / 10_000.0
    }

    fn entre(&mut self, a: u32, b: u32) -> u32 {
        a + (self.suivant() % u64::from(b - a + 1)) as u32
    }

    fn parmi<'a>(&mut self, choix: &[&'a str]) -> &'a str {
        choix[(self.suivant() % choix.len() as u64) as usize]
    }
}

const CARTES: [&str; 7] = ["Ascent", "Lotus", "Haven", "Sunset", "Bind", "Split", "Icebox"];

/// Une fiche de `n` classés sur trente jours, jouée en soirée, au
/// `niveau` donné (1 : la moyenne), et finie au `rang` (palier, RR).
fn fiche_inventee(nom: &str, niveau: f32, rang: (u8, u16), n: usize, graine: u64, maintenant: u64) -> FicheValorant {
    let mut des = Des(graine);
    let agents: [&str; 6] = match nom {
        "drion" => ["Jett", "Jett", "Jett", "Omen", "Sova", "Gekko"],
        "Jerem" => ["Raze", "Raze", "Jett", "Reyna", "Omen", "Raze"],
        "Pandora" => ["Sage", "Killjoy", "Sage", "Cypher", "Viper", "Sage"],
        "Kevin" => ["Sova", "Fade", "Skye", "Sova", "Breach", "KAY/O"],
        _ => ["Omen", "Brimstone", "Viper", "Astra", "Omen", "Clove"],
    };
    let mut matchs = Vec::new();
    let mut points = Vec::new();
    // Minuit, ce soir, à l'heure locale.
    let minuit = chrono::Local::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|t| t.and_local_timezone(chrono::Local).single())
        .map_or(maintenant, |t| t.timestamp_millis() as u64);
    for i in 0..n {
        // Trois soirs sur quatre, une à trois parties de 20 h à 1 h.
        let jour = (i as u64 * 3) / 4 + 1;
        let heure = 20 + u64::from(des.entre(0, 5));
        let date = (minuit + heure * 3_600_000 + u64::from(des.entre(0, 50)) * 60_000).saturating_sub(jour * JOUR_MS).min(maintenant);
        let gagne = des.part() < 0.42 + 0.14 * niveau;
        let perdu = des.entre(3, 11) as u8;
        let manches = if gagne { (13, perdu) } else { (perdu, 13) };
        let total = u16::from(manches.0 + manches.1);
        let kills = ((f32::from(total) * 0.75 * niveau) * (0.7 + 0.6 * des.part())).round() as u16;
        let deaths = ((f32::from(total) * 0.72 / niveau) * (0.8 + 0.4 * des.part())).round().max(4.0) as u16;
        let assists = des.entre(2, 9) as u16;
        let deroule: String = {
            let mut v: Vec<char> = std::iter::repeat_n('V', manches.0 as usize).chain(std::iter::repeat_n('D', manches.1 as usize)).collect();
            for k in (1..v.len()).rev() {
                v.swap(k, des.entre(0, k as u32) as usize);
            }
            // La dernière manche revient au vainqueur.
            if let Some(p) = v.iter().rposition(|&c| c == if gagne { 'V' } else { 'D' }) {
                let fin = v.len() - 1;
                v.swap(p, fin);
            }
            v.into_iter().collect()
        };
        let id = format!("{nom}-{i}");
        let perf = (240.0 + 160.0 * niveau * (0.6 + 0.5 * des.part())).min(480.0) as u16;
        let mvp = if perf > 420 && gagne { ki_protocol::MVP_DU_MATCH } else if perf > 380 { ki_protocol::MVP_D_EQUIPE } else { 0 };
        let saison = if jour < 12 { "e10a3" } else { "e10a2" };
        matchs.push(MatchResume {
            id: id.clone(),
            date,
            carte: des.parmi(&CARTES).into(),
            mode: MODE_CLASSE.into(),
            agent: des.parmi(&agents).into(),
            kills,
            deaths,
            assists,
            score: u32::from(kills) * 210 + u32::from(assists) * 60 + des.entre(400, 1_800),
            tete_pct: 0,
            manches,
            gagne: Some(gagne),
            tier: rang.0,
            duree_s: u32::from(total) * 100,
            saison: saison.into(),
            degats: u32::from(total) * (110 + (40.0 * niveau) as u32 + des.entre(0, 30)),
            degats_recus: u32::from(total) * 130,
            tetes: des.entre(12, 30) as u16,
            tirs: des.entre(80, 120) as u16,
            party: des.entre(2, 5) as u8,
            avec: Vec::new(),
            contre: Vec::new(),
            manches_detail: Some(DetailManches {
                manches: total as u8,
                kast: (f32::from(total) * (0.62 + 0.1 * niveau)).round() as u8,
                premiers_sangs: des.entre(0, 5) as u8,
                premieres_morts: des.entre(0, 4) as u8,
                triples: des.entre(0, 2) as u8,
                quadruples: u8::from(des.part() < 0.2),
                aces: u8::from(des.part() < 0.04),
                clutchs_tentes: des.entre(0, 3) as u8,
                clutchs: des.entre(0, 1) as u8,
                meilleur_clutch: des.entre(0, 3) as u8,
                poses: des.entre(0, 4) as u8,
                desamorcages: des.entre(0, 2) as u8,
                deroule,
            }),
            perf,
            mvp,
        });
        let delta = if gagne { des.entre(15, 24) as i32 } else { -(des.entre(12, 19) as i32) };
        points.push(PointRR { match_id: id, date, tier: rang.0, rr: 0, delta, saison: saison.into(), carte: String::new(), ..Default::default() });
    }
    // Les RR remontés depuis le rang de fin, du plus récent au plus ancien.
    let mut valeur = i32::from(rang.0) * 100 + i32::from(rang.1);
    for (p, m) in points.iter_mut().zip(&matchs) {
        p.tier = (valeur / 100).clamp(3, 27) as u8;
        p.rr = valeur.rem_euclid(100) as u16;
        p.carte = m.carte.clone();
        valeur -= p.delta;
    }
    for m in matchs.iter_mut() {
        m.tier = points.iter().find(|p| p.match_id == m.id).map_or(rang.0, |p| p.tier);
    }
    // Kevin n'en a pas : sa ligne manque au tableau des médailles.
    let medailles = (nom != "Kevin").then(|| medailles_inventees(nom, &matchs, maintenant));
    // Sa maîtrise : les agents qu'il a joués, au niveau de ce qu'il les a
    // joués ; le premier sur deux pistes. Kevin n'en a pas encore de lue.
    let maitrise = (nom != "Kevin").then(|| {
        let mut joues: Vec<(String, u16)> = Vec::new();
        for m in &matchs {
            match joues.iter_mut().find(|(a, _)| *a == m.agent) {
                Some((_, n)) => *n += 1,
                None => joues.push((m.agent.clone(), 1)),
            }
        }
        joues.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ki_protocol::MaitriseAgents {
            maj: maintenant - 3 * 3_600_000,
            agents: joues
                .into_iter()
                .enumerate()
                .map(|(k, (agent, n))| ki_protocol::MaitriseAgent {
                    agent,
                    pistes: if k == 0 {
                        vec![
                            ki_protocol::PisteMaitrise { nom: "Combat".into(), niveau: n.min(25) },
                            ki_protocol::PisteMaitrise { nom: "Utilitaire".into(), niveau: (n / 2).max(1) },
                        ]
                    } else {
                        vec![ki_protocol::PisteMaitrise { nom: String::new(), niveau: n.min(25) }]
                    },
                })
                .collect(),
        }
    });
    // drion et Jerem jouent ensemble en Premier ; les autres n'ont pas
    // d'équipe.
    let premier = Some(ki_protocol::PremierLu {
        maj: maintenant - 5 * 3_600_000,
        equipe: matches!(nom, "drion" | "Jerem").then(|| ki_protocol::EquipePremier {
            nom: "Les Kikis".into(),
            tag: "KIKI".into(),
            effectif: 6,
            du_groupe: vec![1, 2],
            saison: Some(ki_protocol::SaisonPremier {
                nom: "V26".into(),
                victoires: 5,
                defaites: 2,
                points: 375,
                division: 12,
                conference: "EU_CENTRAL_EAST".into(),
                provisoire: false,
                promotion: true,
                prestige: false,
            }),
        }),
    });
    FicheValorant {
        riot_id: format!("{nom}#EUW"),
        region: "eu".into(),
        plateforme: "pc".into(),
        niveau: 140 + (graine % 120) as u32,
        rang: RangValorant { tier: rang.0, rr: rang.1, delta: points.first().map_or(0, |p| p.delta), boucliers: 1, ..Default::default() },
        pic: Some(RangValorant { tier: rang.0, rr: (rang.1 + 7).min(99), saison: "e10a3".into(), ..Default::default() }),
        historique_rr: points,
        matchs,
        maj: maintenant - 4 * 60_000,
        // Six actes, du plus ancien au plus récent ; les deux derniers sont
        // ceux des points de RR.
        saisons: [(9, "e9a1"), (10, "e9a2"), (12, "e9a3"), (13, "e10a1"), (14, "e10a2"), (rang.0, "e10a3")]
            .iter()
            .enumerate()
            .map(|(k, &(tier, acte))| StatsSaison {
                saison: acte.into(),
                victoires: 18 + k as u16 * 3,
                parties: 34 + k as u16 * 2,
                tier_fin: tier.min(rang.0),
                rr_fin: 40 + k as u16 * 9,
            })
            .collect(),
        carte_joueur: String::new(),
        titre_joueur: String::new(),
        medailles,
        maitrise,
        premier,
    }
}

/// Le match `k` de `qui` devient le `k`-ième de drion — le même id, la
/// même carte, la même heure —, dans son camp ou en face : ses manches,
/// son résultat et son point de RR suivent.
fn jouer_avec_drion(fiches: &mut [FicheValorant], qui: usize, k: usize, meme_camp: bool) {
    let Some(modele) = fiches[0].matchs.get(k).cloned() else { return };
    let f = &mut fiches[qui];
    let Some(m) = f.matchs.get_mut(k) else { return };
    let ancien = std::mem::replace(&mut m.id, modele.id.clone());
    m.date = modele.date;
    m.carte = modele.carte.clone();
    m.duree_s = modele.duree_s;
    let inverser = |d: &str| d.chars().map(|c| if c == 'V' { 'D' } else { 'V' }).collect::<String>();
    m.gagne = if meme_camp { modele.gagne } else { modele.gagne.map(|g| !g) };
    m.manches = if meme_camp { modele.manches } else { (modele.manches.1, modele.manches.0) };
    if let (Some(d), Some(dm)) = (m.manches_detail.as_mut(), modele.manches_detail.as_ref()) {
        d.manches = dm.manches;
        d.deroule = if meme_camp { dm.deroule.clone() } else { inverser(&dm.deroule) };
    }
    let gagne = m.gagne == Some(true);
    if let Some(p) = f.historique_rr.iter_mut().find(|p| p.match_id == ancien) {
        p.match_id = modele.id.clone();
        p.date = modele.date;
        p.carte = modele.carte.clone();
        p.delta = if gagne { p.delta.abs() } else { -p.delta.abs() };
    }
    f.matchs.sort_by_key(|m| std::cmp::Reverse(m.date));
    f.historique_rr.sort_by_key(|p| std::cmp::Reverse(p.date));
}

/// Les médailles de l'acte : celles de drion, détaillées ; pour les autres,
/// des comptes qui ne se ressemblent pas — chacun a ses colonnes vides —,
/// et Lina lue il y a trois jours.
fn medailles_inventees(nom: &str, matchs: &[MatchResume], maintenant: u64) -> ki_protocol::Medailles {
    let compte = |medaille, fois, meilleur| CompteMedaille { medaille, fois, meilleur };
    let cet_acte = match nom {
        "Jerem" => vec![
            compte(Medaille::Mvp, 7, 481.0),
            compte(Medaille::TopFrag, 12, 31.0),
            compte(Medaille::Degats, 10, 212.0),
            compte(Medaille::Kills, 9, 31.0),
            compte(Medaille::Poses, 2, 5.0),
            compte(Medaille::Aces, 2, 1.0),
            compte(Medaille::Clutchs, 3, 2.0),
            compte(Medaille::Echanges, 5, 6.0),
        ],
        "Pandora" => vec![
            compte(Medaille::Distinction, 2, 431.0),
            compte(Medaille::Assists, 8, 14.0),
            compte(Medaille::Poses, 6, 7.0),
            compte(Medaille::Clutchs, 1, 2.0),
            compte(Medaille::Echanges, 7, 8.0),
        ],
        "Lina" => vec![
            compte(Medaille::Mvp, 1, 441.0),
            compte(Medaille::TopFrag, 2, 24.0),
            compte(Medaille::Tetes, 6, 38.0),
            compte(Medaille::PremiersSangs, 4, 5.0),
        ],
        _ => vec![
            compte(Medaille::Mvp, 4, 468.0),
            compte(Medaille::Distinction, 5, 452.0),
            compte(Medaille::TopFrag, 9, 27.0),
            compte(Medaille::PremiersSangs, 11, 6.0),
            compte(Medaille::Degats, 7, 196.0),
            compte(Medaille::Tetes, 3, 41.0),
            compte(Medaille::Kills, 6, 27.0),
            compte(Medaille::Aces, 1, 1.0),
        ],
    };
    ki_protocol::Medailles {
        maj: maintenant - if nom == "Lina" { 3 * 24 * 3_600_000 } else { 3_600_000 },
        acte: "V26 · ACTE V".into(),
        cet_acte,
        carriere: vec![compte(Medaille::Mvp, 31, 482.0), compte(Medaille::PremiersSangs, 118, 7.0), compte(Medaille::Aces, 4, 1.0)],
        matchs: matchs
            .iter()
            .take(6)
            .enumerate()
            .filter(|(k, _)| k % 2 == 0)
            .map(|(k, m)| MedaillesDuMatch {
                id: m.id.clone(),
                debut: m.date,
                medailles: vec![MedailleGagnee { medaille: if k == 0 { Medaille::Mvp } else { Medaille::PremiersSangs }, valeur: 4.0, record: k == 0 }],
            })
            .collect(),
    }
}

/// Six affiches d'esport : une en cours, puis les suivantes sur trois jours ;
/// une ligue sans région, un format inconnu, un nom de tournoi qui déborde.
fn esports_inventes(maintenant: u64) -> Vec<MatchEsport> {
    let heure = 3_600_000u64;
    let affiche = |dans_h: u64, a: &str, b: &str, ligue: &str, region: &str, tournoi: &str, format: &str| MatchEsport {
        date: maintenant + dans_h * heure,
        ligue: ligue.into(),
        region: region.into(),
        tournoi: tournoi.into(),
        equipes: vec![a.into(), b.into()],
        etat: if dans_h == 0 { "inProgress".into() } else { "unstarted".into() },
        format: format.into(),
    };
    vec![
        affiche(0, "FNC", "TH", "VCT EMEA", "EMEA", "Stage 2 — Playoffs", "BO3"),
        affiche(3, "KC", "VIT", "VCT EMEA", "EMEA", "Stage 2 — Playoffs", "BO3"),
        affiche(22, "SEN", "G2", "VCT Americas", "AMER", "Stage 2 — Playoffs", "BO5"),
        affiche(27, "MDH", "JL", "Challengers France", "", "Revolution — Split 3, saison régulière, semaine 7", "BO3"),
        affiche(49, "PRX", "DRX", "VCT Pacific", "APAC", "Stage 2 — Finale", "BO5"),
        affiche(70, "GX", "NAVI", "VCT EMEA", "EMEA", "Stage 2 — Petite finale", ""),
    ]
}

/// Une soirée de cinq parties, la plus récente il y a vingt minutes : trois
/// jouées ensemble, une seule pour Pandora, et Jerem qui passe Diamant 1.
fn soiree_inventee(maintenant: u64) -> Vec<PartieSoiree> {
    let mut des = Des(0x50_1e);
    let mut joueur = |user_id: UserId, agent: &str, gagne: bool, manches: (u8, u8), mvp: u8, tiers: (u8, u8)| {
        let deroule: String = (0..manches.0 + manches.1).map(|k| if k % 3 == 1 { 'D' } else { 'V' }).collect();
        let kills = des.entre(12, 26) as u16;
        JoueurSoiree {
            user_id,
            agent: agent.into(),
            kills,
            deaths: des.entre(10, 19) as u16,
            assists: des.entre(2, 9) as u16,
            score: u32::from(kills) * 230,
            manches,
            gagne: Some(gagne),
            deroule: if gagne { deroule } else { deroule.replace('V', "x").replace('D', "V").replace('x', "D") },
            perf: des.entre(260, 470) as u16,
            mvp,
            delta_rr: Some(if gagne { des.entre(15, 23) as i32 } else { -(des.entre(12, 18) as i32) }),
            tier_avant: tiers.0,
            tier: tiers.1,
            medailles: if mvp == ki_protocol::MVP_DU_MATCH {
                vec![MedailleGagnee { medaille: Medaille::PremiersSangs, valeur: 4.0, record: false }]
            } else {
                Vec::new()
            },
        }
    };
    let minutes = |m: u64| maintenant.saturating_sub(m * 60_000);
    let partie = |date, carte: &str, joueurs: Vec<JoueurSoiree>| PartieSoiree {
        id: format!("soir-{date}"),
        date,
        carte: carte.into(),
        mode: MODE_CLASSE.into(),
        duree_s: 2_100,
        joueurs,
    };
    vec![
        partie(
            minutes(20),
            "Lotus",
            vec![
                joueur(2, "Raze", true, (13, 11), ki_protocol::MVP_DU_MATCH, (18, 19)),
                joueur(1, "Jett", true, (13, 11), 0, (16, 16)),
                joueur(4, "Sova", true, (13, 11), 0, (11, 11)),
            ],
        ),
        partie(minutes(65), "Haven", vec![joueur(1, "Jett", false, (10, 13), 0, (16, 16)), joueur(2, "Raze", false, (10, 13), 0, (18, 18))]),
        partie(minutes(80), "Sunset", vec![joueur(3, "Sage", true, (13, 8), ki_protocol::MVP_D_EQUIPE, (13, 13))]),
        partie(
            minutes(115),
            "Ascent",
            vec![
                joueur(1, "Jett", true, (13, 6), ki_protocol::MVP_DU_MATCH, (16, 16)),
                joueur(2, "Jett", true, (13, 6), 0, (18, 18)),
                joueur(4, "Fade", true, (13, 6), 0, (11, 11)),
                joueur(5, "Omen", true, (13, 6), 0, (14, 14)),
            ],
        ),
        partie(minutes(160), "Bind", vec![joueur(5, "Omen", false, (8, 13), 0, (14, 14)), joueur(4, "Sova", false, (8, 13), 0, (11, 11))]),
    ]
}

/// Douze semaines de journal pour drion : trois soirs sur quatre, des
/// classées surtout, du swiftplay et du deathmatch parfois, et un second
/// compte de temps en temps.
fn journal_invente(maintenant: u64) -> Vec<JourDeJeu> {
    let mut des = Des(0x10_0a);
    let aujourd_hui = progression::jour_de_journal(maintenant, decalage_journal());
    let mut jours = Vec::new();
    for jour in (aujourd_hui - 84)..=aujourd_hui {
        if des.part() < 0.25 {
            continue;
        }
        let mut ajouter = |file: &str, compte: &str, parties: u16, minutes: u32| {
            jours.push(JourDeJeu { jour, file: file.into(), compte: compte.into(), parties, secondes: minutes * 60 });
        };
        let classees = des.entre(1, 4) as u16;
        ajouter("competitive", "principal", classees, u32::from(classees) * des.entre(30, 42));
        if des.part() < 0.35 {
            ajouter("swiftplay", "principal", 1, des.entre(12, 18));
        }
        if des.part() < 0.25 {
            ajouter("deathmatch", "principal", 2, 18);
        }
        if des.part() < 0.12 {
            ajouter("competitive", "second", 1, 36);
        }
        if des.part() < 0.05 {
            ajouter("hurm", "autre", 1, 12);
        }
    }
    jours
}

/// Les parties du groupe par heure de la semaine, en UTC : le soir, plus
/// le week-end — la forme de la vraie carte de chaleur.
fn activite_du_groupe() -> Vec<u16> {
    (0..168)
        .map(|i| {
            let (jour, heure) = (i / 24, i % 24);
            let soir = matches!(heure, 18..=23 | 0..=1);
            let poids = if soir { 6 } else if heure >= 12 { 1 } else { 0 };
            let week_end = if jour >= 5 { 2 } else { 1 };
            (poids * week_end + (i * 7 % 3)) as u16 * u16::from(soir || heure >= 12)
        })
        .collect()
}
