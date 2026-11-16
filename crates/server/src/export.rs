//! L'export d'un clip partagé : coupe, format téléphone, titre, mixage
//! (PLAN-CLIPS.md, jalon C3).
//!
//! Le client envoie une **recette** : des bornes, un cadre, un titre, des
//! niveaux — jamais un filtre ni une ligne de commande. Chaque champ est
//! validé ici contre ce que ffprobe dit de la source, et c'est ce module qui
//! compose les arguments de ffmpeg (ligne rouge du plan : le serveur ne fait
//! tourner que ce qu'il construit lui-même). Le texte du titre ne passe même
//! pas par la ligne de commande : il est écrit dans un fichier que
//! `drawtext` lit, sans expansion.
//!
//! Le résultat est `telephone.mp4` (9:16, 1080×1920) ou `export.mp4`
//! (16:9) dans le dossier du clip, avec `export.json` qui dit où l'on en
//! est — le client le relit comme la fiche d'une vidéo, et ffmpeg lui donne
//! sa progression (`-progress pipe:1`).
//!
//! Une simple coupe (16:9, sans titre, sans changement de cadence, sur une
//! source déjà en H.264 1080p) ne réencode pas la vidéo : `-c:v copy`, contre
//! des minutes de x264 sur un conteneur à un cœur. Une vidéo copiée ne peut
//! partir que d'une trame clé : l'export commence à celle qui précède le
//! début demandé (une seconde au plus sur un clip de ki-chat), **le son
//! aussi** — voir [`debut_copie_us`]. Tout le reste passe par x264, coupé à
//! l'image près, sur un nombre de fils borné, avec un délai qui suit la
//! durée de la sortie.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::medias::{Outils, Sonde};

/// Un export ne dépasse pas trois minutes : Reels et TikTok n'en veulent
/// pas davantage, et le serveur non plus.
pub const DUREE_MAX_MS: u64 = 180_000;
const DUREE_MIN_MS: u64 = 500;
const TITRE_MAX: usize = 80;
/// Le téléphone : 1080×1920.
const TEL_LARGEUR: u32 = 1080;
const TEL_HAUTEUR: u32 = 1920;

/// Ce que le membre demande.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Recette {
    pub debut_ms: u64,
    pub fin_ms: u64,
    pub format: Format,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub titre: Option<Titre>,
    #[serde(default)]
    pub audio: Audio,
    /// Images par seconde ; 0 = celles de la source.
    #[serde(default)]
    pub cadence: u32,
    /// Le son décalé par rapport à l'image, en millisecondes : positif, il
    /// arrive plus tard ; négatif, plus tôt. De quoi rattraper à la main un
    /// clip dont le son est parti de travers (0.2.1) ; 0, tel quel.
    #[serde(default, skip_serializing_if = "est_nul")]
    pub decalage_son_ms: i32,
}

fn est_nul(v: &i32) -> bool {
    *v == 0
}

/// Le décalage du son, de part et d'autre : deux secondes.
pub const DECALAGE_SON_MAX_MS: i32 = 2_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Format {
    /// 16:9, coupé, 1080p au plus.
    Original,
    /// 9:16 pour TikTok et Instagram, selon un cadre.
    Telephone { cadre: Cadre },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Cadre {
    /// Une fenêtre 9:16 de toute la hauteur, posée à `x` (pixels de la
    /// source, bord gauche) — et, pour suivre l'action, où elle finit.
    Recadre {
        x: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fin_x: Option<u32>,
    },
    /// La vidéo entière au milieu, elle-même floutée et agrandie derrière.
    FondFlou,
    /// Une fenêtre plus large que le 9:16 (de toute la hauteur, `largeur`
    /// pixels de la source, posée à `x`), serrée dans le cadre : on garde
    /// presque tout, un peu déformé.
    Resserre { x: u32, largeur: u32 },
    /// Une fenêtre 9:16 plus petite (facteur 1 à 2), posée à (x, y).
    Zoom { x: u32, y: u32, facteur: f32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Titre {
    pub texte: String,
    #[serde(default)]
    pub position: Position,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Position {
    #[default]
    Haut,
    Bas,
}

/// Les niveaux, 0 (coupé) à 2 ; 1 = tel quel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Audio {
    pub jeu: f32,
    pub micro: f32,
    pub copains: f32,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            jeu: 1.0,
            micro: 1.0,
            copains: 1.0,
        }
    }
}

/// Ce que l'export doit savoir de la source.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub largeur: u32,
    pub hauteur: u32,
    pub duree_ms: u64,
    /// Images par seconde de la source.
    pub cadence: f32,
    /// Les pistes après le mélange, dans l'ordre, si le clip les a dites.
    pub pistes: Option<Vec<String>>,
    pub pistes_audio: u32,
    /// Le codec de la piste vidéo (« h264 ») : décide si une coupe peut se
    /// faire en copie.
    pub codec: String,
    /// Les trames clés de la vidéo, en microsecondes croissantes
    /// (`medias::trames_cles`) : d'où une coupe en copie peut partir. Vide
    /// tant qu'on ne les a pas lues — et alors, pas de copie.
    pub trames_cles_us: Vec<u64>,
}

impl Source {
    pub fn depuis(sonde: &Sonde, pistes: Option<Vec<String>>) -> Option<Self> {
        let (codec, largeur, hauteur) = sonde.video.clone()?;
        Some(Self {
            largeur,
            hauteur,
            duree_ms: (sonde.duree_s * 1000.0) as u64,
            cadence: if sonde.cadence > 1.0 {
                sonde.cadence
            } else {
                30.0
            },
            pistes,
            pistes_audio: sonde.pistes_audio,
            codec,
            trames_cles_us: Vec::new(),
        })
    }
}

/// Où en est l'export, dans `export.json`. Les quatre états et leur sens
/// sont ceux que les clients 0.1.42 connaissent ; ce qui s'est ajouté
/// depuis est facultatif et se lit avec un défaut.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Etat {
    /// `en_attente`, `en_cours`, `pret` ou `erreur`.
    pub etat: String,
    #[serde(default)]
    pub pour_cent: u8,
    /// Le fichier produit, dans le dossier du clip.
    #[serde(default)]
    pub fichier: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub duree_s: f32,
    #[serde(default)]
    pub largeur: u32,
    #[serde(default)]
    pub hauteur: u32,
    #[serde(default)]
    pub taille: u64,
    /// En attente : combien de tâches la fabrique traite avant celle-ci.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derriere: Option<u32>,
    /// Comment la vidéo est faite : « copie » (coupe sans réencodage) ou
    /// « x264 ».
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Une coupe en copie part de la trame clé qui précède le début
    /// demandé : de combien plus tôt, en millisecondes (0.1.51).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avance_ms: Option<u64>,
    /// L'instant (secondes Unix) de la dernière écriture : le client sait
    /// si l'état bouge encore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depuis: Option<u64>,
}

/// Écrit l'état. L'échec remonte, parce qu'un disque plein ou un dossier aux
/// mauvais droits laisserait le client relire un 404 sans fin : la route qui
/// accepte l'export doit pouvoir répondre 500 à la place.
pub fn ecrire_etat(dossier: &Path, etat: &Etat) -> std::io::Result<()> {
    let mut etat = etat.clone();
    etat.depuis = Some(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    );
    let json = serde_json::to_vec_pretty(&etat).map_err(std::io::Error::other)?;
    crate::store::write_atomic(&dossier.join("export.json"), &json).inspect_err(|e| {
        tracing::error!("export.json non écrit dans {} : {e}", dossier.display());
    })
}

pub fn lire_etat(dossier: &Path) -> Option<Etat> {
    let octets = std::fs::read(dossier.join("export.json")).ok()?;
    serde_json::from_slice(&octets).ok()
}

/// La police du titre : `KI_POLICE`, sinon celle de l'image Docker
/// (DejaVu Sans Bold), sinon ce qu'une machine de développement a.
pub fn police() -> Option<PathBuf> {
    let candidates: Vec<PathBuf> = std::env::var("KI_POLICE")
        .ok()
        .map(PathBuf::from)
        .into_iter()
        .chain(
            [
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
                "/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf",
                "C:/Windows/Fonts/arialbd.ttf",
                "C:/Windows/Fonts/segoeuib.ttf",
                "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
            ]
            .iter()
            .map(PathBuf::from),
        )
        .collect();
    candidates.into_iter().find(|p| p.is_file())
}

/// Les noms que l'atelier sait produire : le 16:9 coupé, et le téléphone.
pub const EXPORTS: [&str; 2] = ["export.mp4", "telephone.mp4"];

/// Le nom du fichier produit par une recette.
pub fn nom_sortie(recette: &Recette) -> &'static str {
    match recette.format {
        Format::Original => EXPORTS[0],
        Format::Telephone { .. } => EXPORTS[1],
    }
}

/// Un nombre pair, jamais nul : ce que les encodeurs veulent.
fn pair(v: u32) -> u32 {
    (v & !1).max(2)
}

/// La fenêtre 9:16 de toute la hauteur de la source : sa largeur.
fn largeur_fenetre(source: &Source) -> u32 {
    pair(source.hauteur * 9 / 16)
}

/// La recette contre la source : tout ce qui sort des bornes est refusé,
/// avec la raison.
pub fn valider(recette: &Recette, source: &Source, police_disponible: bool) -> Result<(), String> {
    if recette.fin_ms <= recette.debut_ms {
        return Err("la fin doit venir après le début".into());
    }
    let duree = recette.fin_ms - recette.debut_ms;
    if duree < DUREE_MIN_MS {
        return Err("moins d'une demi-seconde, ce n'est pas un clip".into());
    }
    if duree > DUREE_MAX_MS {
        return Err("trois minutes au plus".into());
    }
    if recette.fin_ms > source.duree_ms + 500 {
        return Err("la fin dépasse la vidéo".into());
    }
    if source.largeur < 64 || source.hauteur < 64 {
        return Err("source trop petite".into());
    }
    if let Format::Telephone { cadre } = &recette.format {
        let largeur = largeur_fenetre(source);
        if largeur > source.largeur {
            return Err("la source est déjà plus étroite qu'un téléphone".into());
        }
        match cadre {
            Cadre::Recadre { x, fin_x } => {
                for x in std::iter::once(x).chain(fin_x.iter()) {
                    if x + largeur > source.largeur {
                        return Err("le cadre sort de l'image".into());
                    }
                }
            }
            Cadre::FondFlou => {}
            Cadre::Resserre { x, largeur: l } => {
                if *l < largeur || *l > source.largeur {
                    return Err("la largeur resserrée sort des bornes".into());
                }
                if x + l > source.largeur {
                    return Err("le cadre sort de l'image".into());
                }
            }
            Cadre::Zoom { x, y, facteur } => {
                if !(1.0..=2.0).contains(facteur) || !facteur.is_finite() {
                    return Err("le zoom va de 1 à 2".into());
                }
                let (l, h) = (
                    pair((largeur as f32 / facteur) as u32),
                    pair((source.hauteur as f32 / facteur) as u32),
                );
                if x + l > source.largeur || y + h > source.hauteur {
                    return Err("le cadre du zoom sort de l'image".into());
                }
            }
        }
    }
    if let Some(t) = &recette.titre {
        let texte = t.texte.trim();
        if texte.is_empty() {
            return Err("titre vide".into());
        }
        if texte.chars().count() > TITRE_MAX {
            return Err(format!("titre trop long ({TITRE_MAX} caractères au plus)"));
        }
        if texte.chars().any(|c| c.is_control()) {
            return Err("titre : caractères interdits".into());
        }
        if !police_disponible {
            return Err("pas de police sur le serveur : pas de titre".into());
        }
    }
    for (nom, v) in [
        ("jeu", recette.audio.jeu),
        ("micro", recette.audio.micro),
        ("copains", recette.audio.copains),
    ] {
        if !(0.0..=2.0).contains(&v) || !v.is_finite() {
            return Err(format!("niveau « {nom} » hors bornes (0 à 2)"));
        }
    }
    if !matches!(recette.cadence, 0 | 24 | 25 | 30 | 50 | 60) {
        return Err("cadence inconnue".into());
    }
    if recette.decalage_son_ms.abs() > DECALAGE_SON_MAX_MS {
        return Err("décalage du son hors bornes (deux secondes au plus)".into());
    }
    Ok(())
}

/// Un chemin dans un graphe de filtres : barres droites, deux-points
/// échappés, entre apostrophes.
fn chemin_filtre(p: &Path) -> Result<String, String> {
    let s = p.to_string_lossy().replace('\\', "/");
    if s.contains('\'') {
        return Err("chemin avec une apostrophe".into());
    }
    Ok(format!("'{}'", s.replace(':', "\\:")))
}

/// La chaîne vidéo du graphe, de `[0:v:0]` à `[v]`.
fn chaine_video(
    recette: &Recette,
    source: &Source,
    titre: Option<(&Path, &Path)>,
) -> Result<String, String> {
    let duree_s = (recette.fin_ms - recette.debut_ms) as f32 / 1000.0;
    let hauteur_sortie;
    let mut chaine = String::from("[0:v:0]");
    match &recette.format {
        Format::Original => {
            hauteur_sortie = source.hauteur.min(1080);
            chaine.push_str("scale='min(1920,iw)':'min(1080,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2");
        }
        Format::Telephone { cadre } => {
            hauteur_sortie = TEL_HAUTEUR;
            let largeur = largeur_fenetre(source);
            match cadre {
                Cadre::Recadre { x, fin_x } => {
                    let x_expr = match fin_x {
                        // La fenêtre glisse d'un bord à l'autre au fil des
                        // images : `n` compte depuis la première de la coupe.
                        Some(fx) if fx != x => {
                            let images = (duree_s * source.cadence).max(1.0);
                            format!("'{x}+({fx}-{x})*min(n/{images:.1}\\,1)'")
                        }
                        _ => x.to_string(),
                    };
                    chaine.push_str(&format!(
                        "crop={largeur}:{}:{x_expr}:0,scale={TEL_LARGEUR}:{TEL_HAUTEUR}",
                        source.hauteur
                    ));
                }
                Cadre::FondFlou => {
                    chaine.push_str(&format!(
                        "split=2[fond0][devant0];[fond0]scale={TEL_LARGEUR}:{TEL_HAUTEUR}:force_original_aspect_ratio=increase,crop={TEL_LARGEUR}:{TEL_HAUTEUR},boxblur=luma_radius=24:luma_power=2:chroma_radius=12:chroma_power=2[fond];[devant0]scale={TEL_LARGEUR}:-2[devant];[fond][devant]overlay=(W-w)/2:(H-h)/2"
                    ));
                }
                Cadre::Resserre { x, largeur: l } => {
                    // `scale` sans garder le rapport : c'est le serrage voulu.
                    chaine.push_str(&format!(
                        "crop={}:{}:{x}:0,scale={TEL_LARGEUR}:{TEL_HAUTEUR}",
                        pair(*l),
                        source.hauteur
                    ));
                }
                Cadre::Zoom { x, y, facteur } => {
                    let l = pair((largeur as f32 / facteur) as u32);
                    let h = pair((source.hauteur as f32 / facteur) as u32);
                    chaine.push_str(&format!(
                        "crop={l}:{h}:{x}:{y},scale={TEL_LARGEUR}:{TEL_HAUTEUR}"
                    ));
                }
            }
        }
    }
    if recette.cadence > 0 {
        chaine.push_str(&format!(",fps={}", recette.cadence));
    }
    if let (Some(t), Some((police, fichier))) = (&recette.titre, titre) {
        let taille = (hauteur_sortie / 26).max(18);
        let y = match t.position {
            Position::Haut => "h*0.07".to_string(),
            Position::Bas => "h-text_h-h*0.07".to_string(),
        };
        chaine.push_str(&format!(
            ",drawtext=fontfile={}:textfile={}:expansion=none:fontsize={taille}:fontcolor=white:borderw=4:bordercolor=black@0.8:x=(w-text_w)/2:y={y}",
            chemin_filtre(police)?,
            chemin_filtre(fichier)?
        ));
    }
    chaine.push_str("[v]");
    Ok(chaine)
}

/// D'où vient le son d'un export, et ce qu'on lui fait au bout de la
/// chaîne.
#[derive(Clone, Debug, Default, PartialEq)]
struct PlanSon {
    /// L'entrée qui le donne : 0, celle de l'image ; 1, le même fichier
    /// ouvert une seconde fois et cherché ailleurs (le son décalé).
    entree: u32,
    /// Les options de cette seconde entrée, jusqu'à `-i` exclu.
    options: Option<Vec<String>>,
    /// Le silence à mettre devant, en millisecondes : un son retardé plus
    /// que la vidéo n'a de passé avant la coupe.
    silence_ms: u64,
    /// Un son avancé finit avant l'image : on le prolonge de silence, que
    /// `-t` coupe à la durée de l'export.
    prolonger: bool,
}

impl PlanSon {
    /// Ce qui se colle au bout de la chaîne, avant `[son]`.
    fn queue(&self) -> String {
        let mut s = String::new();
        if self.silence_ms > 0 {
            s.push_str(&format!(",adelay=delays={}:all=1", self.silence_ms));
        }
        if self.prolonger {
            s.push_str(",apad");
        }
        s
    }
}

/// Le plan du son d'une coupe qui commence à `debut_us` dans la source.
/// Sans décalage, le son vient de l'entrée de l'image. Décalé de `d`, il se
/// lit dans une seconde entrée cherchée à `debut − d` — avec la précision
/// d'un son décodé, que ffmpeg rogne à l'échantillon près —, et ce qui
/// tomberait avant le début du fichier devient du silence.
fn plan_son(recette: &Recette, debut_us: u64) -> PlanSon {
    let d_us = i64::from(recette.decalage_son_ms) * 1000;
    if d_us == 0 {
        return PlanSon::default();
    }
    let cible = debut_us as i64 - d_us;
    let (cherche, silence_us) = if cible < 0 { (0, cible.unsigned_abs()) } else { (cible as u64, 0) };
    PlanSon {
        entree: 1,
        options: Some(
            ["-ss", &secondes_us(cherche), "-protocol_whitelist", "file"]
                .map(String::from)
                .to_vec(),
        ),
        silence_ms: (silence_us + 500) / 1000,
        prolonger: d_us < 0,
    }
}

/// La chaîne son du graphe, jusqu'à `[son]` — `None` : muet.
fn chaine_audio(recette: &Recette, source: &Source, plan: &PlanSon) -> Option<String> {
    let (e, queue) = (plan.entree, plan.queue());
    let Some(pistes) = &source.pistes else {
        // Pistes inconnues : le mélange tel quel, s'il y en a un.
        return (source.pistes_audio > 0).then(|| format!("[{e}:a:0]volume=1{queue}[son]"));
    };
    let niveau = |nom: &str| match nom {
        "jeu" => recette.audio.jeu,
        "micro" => recette.audio.micro,
        "copains" => recette.audio.copains,
        _ => 0.0,
    };
    // Le mélange en première piste quand le clip a plusieurs sources ; une
    // source seule est la seule piste du fichier (l'enregistreur n'écrit
    // pas de mélange d'une piste) — la viser en `0:a:1` faisait échouer
    // ffmpeg.
    let decalage = u32::from(source.pistes_audio as usize > pistes.len());
    let gardees: Vec<(u32, f32)> = pistes
        .iter()
        .enumerate()
        .map(|(i, nom)| (i as u32 + decalage, niveau(nom)))
        .filter(|(_, v)| *v > 0.001)
        .collect();
    match gardees.len() {
        0 => None,
        1 => Some(format!(
            "[{e}:a:{}]volume={:.3}{queue}[son]",
            gardees[0].0, gardees[0].1
        )),
        n => {
            let mut s = String::new();
            for (k, (i, v)) in gardees.iter().enumerate() {
                s.push_str(&format!("[{e}:a:{i}]volume={v:.3}[a{k}];"));
            }
            for k in 0..n {
                s.push_str(&format!("[a{k}]"));
            }
            s.push_str(&format!("amix=inputs={n}:normalize=0{queue}[son]"));
            Some(s)
        }
    }
}

/// Vrai si la recette n'est qu'une coupe d'une source déjà bonne : ni
/// titre, ni cadence imposée, ni format téléphone, du H.264 qui tient dans
/// le 1080p. La vidéo peut alors se copier au lieu de se réencoder.
pub fn copie_possible(recette: &Recette, source: &Source) -> bool {
    recette.format == Format::Original
        && recette.titre.is_none()
        && recette.cadence == 0
        && source.codec == "h264"
        && source.largeur <= 1920
        && source.hauteur <= 1080
}

/// Une copie possible, et une trame clé d'où la faire partir : la coupe se
/// fait en copie. Sans trames clés connues, x264 coupe à l'image près.
pub fn coupe_en_copie(recette: &Recette, source: &Source) -> bool {
    copie_possible(recette, source) && debut_copie_us(recette, source).is_some()
}

/// Une trame clé à moins de ça après le début demandé compte comme le
/// début : l'atelier règle à la milliseconde, pas à l'image.
const TOLERANCE_TRAME_US: u64 = 10_000;

/// Là où une coupe en copie commence vraiment, en microsecondes : la
/// dernière trame clé à ou avant le début demandé. La vidéo copiée ne peut
/// partir que d'elle — et **le son part du même instant**. Avant 0.1.51, le
/// son partait du début demandé et ne tenait en place que par une liste
/// d'édition du MP4 (un blanc devant la piste), que Media Foundation — la
/// visionneuse de ki-chat, les lecteurs de Windows — ignore : le son y
/// jouait jusqu'à une seconde en avance sur l'image (0,878 s sur un export
/// de drion, le 2026-09-27). L'export commence donc un peu plus tôt que
/// demandé, et l'état le dit (`Etat::avance_ms`).
pub fn debut_copie_us(recette: &Recette, source: &Source) -> Option<u64> {
    let debut_us = recette.debut_ms * 1000;
    source.trames_cles_us.iter().copied().take_while(|t| *t <= debut_us + TOLERANCE_TRAME_US).last()
}

/// Des microsecondes comme ffmpeg les lit (`-ss`, `-t`), sans arrondi.
fn secondes_us(us: u64) -> String {
    format!("{}.{:06}", us / 1_000_000, us % 1_000_000)
}

/// La ligne de ffmpeg d'une recette validée, sans les options générales ni
/// le nom de sortie.
#[derive(Clone, Debug, PartialEq)]
pub struct Ligne {
    /// Les options de la première entrée — le fichier du clip, qui donne
    /// l'image —, jusqu'à `-i` exclu.
    pub avant: Vec<String>,
    /// Le son décalé se lit dans une seconde entrée, le même fichier,
    /// cherchée ailleurs : ses options, jusqu'à `-i` exclu. `None` : le son
    /// vient de la première.
    pub son: Option<Vec<String>>,
    /// Les options de sortie.
    pub apres: Vec<String>,
}

/// Les arguments de ffmpeg pour une recette validée.
pub fn composer(recette: &Recette, source: &Source, titre: Option<(&Path, &Path)>) -> Result<Ligne, String> {
    if let Some(debut_us) = debut_copie_us(recette, source).filter(|_| copie_possible(recette, source)) {
        // La coupe seule : la vidéo se copie depuis la trame clé, le son se
        // compose comme d'habitude (c'est le pas cher) et part du même
        // instant — `-ss` avant l'entrée vise la trame clé, et le son,
        // réencodé, est rogné exactement là. Les instants de trame clé sont
        // arrondis vers le haut à la microseconde : `-ss` cherche la trame
        // clé à ou avant sa cible, une cible arrondie juste en dessous
        // retomberait sur la précédente. `-avoid_negative_ts` efface ce
        // reste de moins d'une microseconde.
        //
        // Mais où ffmpeg tombe en cherchant, c'est son affaire : celui du
        // serveur de novembre 2026 retombait sur la trame clé d'avant, une
        // seconde plus tôt, et **gardait** les images d'avant la cible
        // derrière une liste d'édition — que Media Foundation ignore : le
        // son jouait 0,99 s en avance sur l'image (clip de drion, le
        // 2026-11-16). `-copypriorss 0` jette ce qui précède la cible : la
        // vidéo copiée commence à la première trame clé à ou après elle,
        // quelle que soit la façon de chercher. Et l'export est relu ensuite
        // (`ecart_son_image_ms`).
        let avant = vec!["-ss".to_string(), secondes_us(debut_us)];
        let fin_us = recette.fin_ms * 1000;
        let mut apres: Vec<String> = vec!["-t".into(), secondes_us(fin_us.saturating_sub(debut_us))];
        let plan = plan_son(recette, debut_us);
        let audio = chaine_audio(recette, source, &plan);
        match &audio {
            Some(a) => apres.extend(
                [
                    "-filter_complex", a, "-map", "0:v:0", "-map", "[son]", "-c:a", "aac",
                    "-b:a", "160k", "-ar", "48000", "-ac", "2",
                ]
                .map(String::from),
            ),
            None => apres.extend(["-map", "0:v:0", "-an"].map(String::from)),
        }
        apres.extend(
            [
                "-c:v", "copy", "-copypriorss", "0", "-avoid_negative_ts", "make_zero", "-movflags",
                "+faststart", "-progress", "pipe:1", "-nostats",
            ]
            .map(String::from),
        );
        let son = audio.and(plan.options);
        return Ok(Ligne { avant, son, apres });
    }
    // Réencodé : image et son rognés ensemble au début demandé, à l'image
    // près.
    let debut_s = recette.debut_ms as f64 / 1000.0;
    let duree_s = (recette.fin_ms - recette.debut_ms) as f64 / 1000.0;
    let avant = vec!["-ss".to_string(), format!("{debut_s:.3}")];
    let video = chaine_video(recette, source, titre)?;
    let plan = plan_son(recette, recette.debut_ms * 1000);
    let audio = chaine_audio(recette, source, &plan);
    let graphe = match &audio {
        Some(a) => format!("{video};{a}"),
        None => video,
    };
    let son = audio.as_ref().and(plan.options);
    let mut apres: Vec<String> = vec![
        "-t".into(),
        format!("{duree_s:.3}"),
        "-filter_complex".into(),
        graphe,
        "-map".into(),
        "[v]".into(),
    ];
    match audio {
        Some(_) => apres.extend(
            [
                "-map", "[son]", "-c:a", "aac", "-b:a", "160k", "-ar", "48000", "-ac", "2",
            ]
            .map(String::from),
        ),
        None => apres.push("-an".into()),
    }
    // x264 `superfast` : un cran plus vite que `veryfast` pour un export
    // qu'on regarde sur un téléphone, et des fils bornés à ce que le
    // conteneur a vraiment (voir `medias::fils_ffmpeg`). Sans images B :
    // leur retard ne se rattrape que par une liste d'édition, que Media
    // Foundation ignore — l'image y arrivait deux images après le son
    // (45 ms à 30 i/s, mesuré dans la visionneuse le 2026-11-16).
    let fils = crate::medias::fils_ffmpeg().to_string();
    apres.extend(
        [
            "-c:v",
            "libx264",
            "-preset",
            "superfast",
            "-bf",
            "0",
            "-crf",
            "22",
            "-profile:v",
            "high",
            "-pix_fmt",
            "yuv420p",
            "-threads",
            &fils,
            "-filter_threads",
            &fils,
            "-movflags",
            "+faststart",
            "-progress",
            "pipe:1",
            "-nostats",
        ]
        .map(String::from),
    );
    Ok(Ligne { avant, son, apres })
}

/// Au-delà, un export a son son à côté de l'image : il est refait (en
/// x264 s'il était copié) ou refusé. Une coupe juste en est très loin —
/// 20 à 35 ms, le préambule de l'AAC et le retard des images B de x264 —,
/// le défaut qu'elle attrape en est à une trame clé (une seconde).
const ECART_MAX_MS: i64 = 100;

/// L'écart entre le début du son et celui de l'image d'un fichier, en
/// millisecondes — positif : le son commence après l'image —, lu deux fois :
/// selon ses listes d'édition (ce que montrent ffmpeg et les navigateurs),
/// et sans elles (ce que joue Media Foundation : la visionneuse de ki-chat,
/// les lecteurs de Windows). Le pire des deux ; `None` sans son ou sans
/// image.
pub(crate) fn ecart_son_image_ms(outils: &Outils, chemin: &Path) -> Result<Option<i64>, String> {
    let mut pire: Option<i64> = None;
    for sans_listes in [false, true] {
        let mut cmd = Command::new(&outils.ffprobe);
        cmd.args(["-v", "error", "-protocol_whitelist", "file"]);
        if sans_listes {
            cmd.args(["-ignore_editlist", "1"]);
        }
        cmd.args(["-show_entries", "stream=codec_type,start_time", "-of", "json"]).arg(chemin);
        let sortie = crate::musique::executer_borne(&mut cmd, Duration::from_secs(60))?;
        if let Some(e) = ecart_des_debuts(&String::from_utf8_lossy(&sortie)) {
            if pire.is_none_or(|p| e.abs() > p.abs()) {
                pire = Some(e);
            }
        }
    }
    Ok(pire)
}

/// L'écart d'une sortie JSON de ffprobe (`stream=codec_type,start_time`) :
/// le début de la première piste son moins celui de la première piste
/// vidéo, en millisecondes.
fn ecart_des_debuts(json: &str) -> Option<i64> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let debut = |genre: &str| {
        v["streams"]
            .as_array()?
            .iter()
            .find(|s| s["codec_type"] == genre)
            .and_then(|s| s["start_time"].as_str()?.parse::<f64>().ok())
    };
    let (image, son) = (debut("video")?, debut("audio")?);
    Some(((son - image) * 1000.0).round() as i64)
}

/// Fait l'export dans le dossier du clip : `source.mp4` → le fichier de la
/// recette, `export.json` tenu à jour en chemin. Sur le pool bloquant.
pub fn executer(outils: &Outils, dossier: &Path, recette: &Recette) -> Result<Etat, String> {
    let sortie = nom_sortie(recette);
    let mut etat = Etat {
        etat: "en_cours".into(),
        fichier: Some(sortie.to_string()),
        ..Default::default()
    };
    ecrire_etat(dossier, &etat).map_err(|e| format!("export.json : {e}"))?;
    let resultat = (|| -> Result<(), String> {
        let source_chemin = dossier.join("source.mp4");
        let sonde = crate::medias::sonder(outils, &source_chemin)?;
        let pistes = crate::medias::lire_meta(dossier).and_then(|m| m.pistes);
        let mut source = Source::depuis(&sonde, pistes).ok_or("source sans image")?;
        let police = police();
        valider(recette, &source, police.is_some())?;
        if copie_possible(recette, &source) {
            // Les trames clés, lues dans les en-têtes des paquets : sans
            // elles, x264 coupe à l'image près.
            source.trames_cles_us = crate::medias::trames_cles(outils, &source_chemin).unwrap_or_else(|e| {
                tracing::warn!("export : trames clés illisibles ({e}), coupe réencodée");
                Vec::new()
            });
        }
        if coupe_en_copie(recette, &source) {
            etat.mode = Some("copie".into());
            etat.avance_ms = debut_copie_us(recette, &source)
                .map(|k| (recette.debut_ms * 1000).saturating_sub(k) / 1000)
                .filter(|a| *a > 0);
        } else {
            etat.mode = Some("x264".into());
        }
        let _ = ecrire_etat(dossier, &etat);
        // Le titre, dans un fichier que drawtext lit tel quel.
        let fichier_titre = dossier.join("titre.txt");
        let titre = match (&recette.titre, &police) {
            (Some(t), Some(p)) => {
                std::fs::write(&fichier_titre, t.texte.trim()).map_err(|e| e.to_string())?;
                Some((p.as_path(), fichier_titre.as_path()))
            }
            _ => None,
        };
        let chemin_sortie = dossier.join(sortie);
        let duree_us = (recette.fin_ms - recette.debut_ms) * 1000;
        let delai = crate::medias::delai_pour(duree_us as f32 / 1_000_000.0);
        // Fabrique, puis relit où commencent le son et l'image.
        let fabriquer = |source: &Source, etat: &mut Etat| -> Result<Option<i64>, String> {
            let ligne = composer(recette, source, titre)?;
            let _ = std::fs::remove_file(&chemin_sortie);
            let mut cmd = crate::medias::commande_ffmpeg(outils);
            cmd.args(["-y", "-nostdin", "-hide_banner", "-loglevel", "error"])
                .args(&ligne.avant)
                // Le fichier du clip, et rien d'autre : ni réseau, ni autre chemin.
                .args(["-protocol_whitelist", "file"])
                .arg("-i")
                .arg(&source_chemin);
            if let Some(son) = &ligne.son {
                cmd.args(son).arg("-i").arg(&source_chemin);
            }
            cmd.args(&ligne.apres).arg(&chemin_sortie);
            lancer_avec_progression(&mut cmd, duree_us, delai, |pc| {
                etat.pour_cent = pc;
                let _ = ecrire_etat(dossier, etat);
            })?;
            // Une relecture qui échoue ne coûte pas l'export : elle se dit
            // au journal, et l'export part tel que ffmpeg l'a fait.
            Ok(ecart_son_image_ms(outils, &chemin_sortie).unwrap_or_else(|e| {
                tracing::warn!("export de {} : synchro non relue ({e})", dossier.display());
                None
            }))
        };
        let mut ecart = fabriquer(&source, &mut etat)?;
        if etat.mode.as_deref() == Some("copie") && ecart.is_some_and(|e| e.abs() > ECART_MAX_MS) {
            // La copie n'a pas coupé où il fallait : x264 coupe à l'image
            // près, image et son ensemble. Plus long, mais juste.
            tracing::warn!(
                "export de {} : son et image décalés de {} ms en copie, réencodage",
                dossier.display(),
                ecart.unwrap_or(0)
            );
            source.trames_cles_us.clear();
            etat.mode = Some("x264".into());
            etat.avance_ms = None;
            etat.pour_cent = 0;
            let _ = ecrire_etat(dossier, &etat);
            ecart = fabriquer(&source, &mut etat)?;
        }
        if let Some(e) = ecart.filter(|e| e.abs() > ECART_MAX_MS) {
            tracing::error!("export de {} : son et image décalés de {e} ms", dossier.display());
            return Err(format!("le son et l'image sont décalés de {e} ms"));
        }
        let apres = crate::medias::sonder(outils, &chemin_sortie)?;
        let (_, l, h) = apres.video.ok_or("l'export n'a pas produit d'image")?;
        etat.largeur = l;
        etat.hauteur = h;
        etat.duree_s = apres.duree_s;
        etat.taille = std::fs::metadata(&chemin_sortie)
            .map(|m| m.len())
            .unwrap_or(0);
        Ok(())
    })();
    match resultat {
        Ok(()) => {
            etat.etat = "pret".into();
            etat.pour_cent = 100;
            etat.message = None;
            ecrire_etat(dossier, &etat).map_err(|e| format!("export.json : {e}"))?;
            Ok(etat)
        }
        Err(e) => {
            // Un fichier à moitié écrit (ffmpeg tué au délai) n'est pas
            // un export : il ne doit pas se servir ni se partager.
            let _ = std::fs::remove_file(dossier.join(sortie));
            etat.etat = "erreur".into();
            etat.message = Some(e.chars().take(200).collect());
            let _ = ecrire_etat(dossier, &etat);
            Err(e)
        }
    }
}

/// Lance ffmpeg et suit `-progress pipe:1` : `out_time_us=…` à chaque
/// seconde environ, `progress=end` à la fin. `avancer` reçoit le pourcentage
/// quand il change ; passé `delai`, ffmpeg est tué.
fn lancer_avec_progression(
    cmd: &mut Command,
    duree_us: u64,
    delai: Duration,
    mut avancer: impl FnMut(u8),
) -> Result<(), String> {
    // Environnement sans secret et groupe de processus à lui : voir
    // `processus`.
    let mut enfant = crate::processus::preparer(cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("lancement impossible : {e}"))?;
    let sortie = enfant.stdout.take().expect("stdout");
    let erreur = enfant.stderr.take().expect("stderr");
    let (tx, rx) = std::sync::mpsc::channel::<u64>();
    let lecteur = crate::processus::fil("export-progression", move || {
        for ligne in BufReader::new(sortie).lines().map_while(Result::ok) {
            // `out_time_us` (ffmpeg récent) ou `out_time_ms` (qui, malgré
            // son nom, est en microsecondes) : les deux disent la même chose.
            if let Some(v) = ligne
                .strip_prefix("out_time_us=")
                .or_else(|| ligne.strip_prefix("out_time_ms="))
            {
                if let Ok(us) = v.trim().parse::<i64>() {
                    let _ = tx.send(us.max(0) as u64);
                }
            }
        }
    });
    let lecteur = match lecteur {
        Ok(l) => l,
        Err(e) => {
            crate::processus::arreter(&mut enfant);
            return Err(e);
        }
    };
    // La sortie d'erreur, bornée : de quoi dire pourquoi, pas davantage.
    let lecteur_err =
        match crate::processus::fil("export-erreur", move || crate::processus::lire_borne(erreur, 64 * 1024).0) {
            Ok(l) => l,
            Err(e) => {
                crate::processus::arreter(&mut enfant);
                return Err(e);
            }
        };
    let debut = Instant::now();
    let mut dernier: u8 = 0;
    let statut = loop {
        while let Ok(us) = rx.try_recv() {
            let pc = ((us * 100) / duree_us.max(1)).min(99) as u8;
            if pc != dernier {
                dernier = pc;
                avancer(pc);
            }
        }
        match enfant.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if debut.elapsed() > delai => {
                crate::processus::arreter(&mut enfant);
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => {
                crate::processus::arreter(&mut enfant);
                break None;
            }
        }
    };
    let _ = lecteur.join();
    let erreur = lecteur_err.join().unwrap_or_default();
    match statut {
        Some(s) if s.success() => Ok(()),
        Some(_) => {
            let texte = String::from_utf8_lossy(&erreur);
            let derniere = texte
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("ffmpeg a échoué");
            Err(format!(
                "ffmpeg : {}",
                derniere.chars().take(160).collect::<String>()
            ))
        }
        None => Err("délai dépassé".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> Source {
        Source {
            largeur: 1920,
            hauteur: 1080,
            duree_ms: 30_000,
            cadence: 60.0,
            pistes: Some(vec!["jeu".into(), "micro".into(), "copains".into()]),
            pistes_audio: 4,
            codec: "h264".into(),
            // Une trame clé par seconde, comme l'enregistreur de ki-chat.
            trames_cles_us: (0..=30).map(|s| s * 1_000_000).collect(),
        }
    }

    fn recette(format: Format) -> Recette {
        Recette {
            debut_ms: 1_000,
            fin_ms: 11_000,
            format,
            titre: None,
            audio: Audio::default(),
            cadence: 0,
            decalage_son_ms: 0,
        }
    }

    #[test]
    fn la_recette_se_lit_en_json() {
        let json = r#"{"debut_ms":1000,"fin_ms":5000,"format":{"type":"telephone","cadre":{"type":"recadre","x":420,"fin_x":900}},"titre":{"texte":"ACE","position":"bas"},"audio":{"jeu":1.0,"micro":0.8,"copains":0.0},"cadence":30}"#;
        let r: Recette = serde_json::from_str(json).unwrap();
        assert_eq!(
            r.format,
            Format::Telephone {
                cadre: Cadre::Recadre {
                    x: 420,
                    fin_x: Some(900)
                }
            }
        );
        assert_eq!(r.titre.as_ref().map(|t| t.position), Some(Position::Bas));
        assert_eq!(r.cadence, 30);
        let r: Recette =
            serde_json::from_str(r#"{"debut_ms":0,"fin_ms":5000,"format":{"type":"original"}}"#)
                .unwrap();
        assert_eq!(r.format, Format::Original);
        assert_eq!(r.audio, Audio::default());
        assert_eq!(nom_sortie(&r), "export.mp4");
    }

    #[test]
    fn une_recette_hors_bornes_est_refusee() {
        let s = source();
        let ok = recette(Format::Original);
        assert!(valider(&ok, &s, false).is_ok());
        let mut r = ok.clone();
        r.fin_ms = r.debut_ms;
        assert!(valider(&r, &s, false).is_err());
        r.fin_ms = r.debut_ms + 200;
        assert!(valider(&r, &s, false).is_err());
        r.fin_ms = r.debut_ms + DUREE_MAX_MS + 1;
        assert!(valider(&r, &s, false).is_err());
        let mut r = ok.clone();
        r.fin_ms = 40_000;
        assert!(valider(&r, &s, false).is_err(), "la fin dépasse la vidéo");
        // Le cadre : 1080 de haut → 606 de large (pair), x jusqu'à 1314.
        let cadre = |x, fin_x| {
            recette(Format::Telephone {
                cadre: Cadre::Recadre { x, fin_x },
            })
        };
        assert!(valider(&cadre(1314, None), &s, false).is_ok());
        assert!(valider(&cadre(1315, None), &s, false).is_err());
        assert!(valider(&cadre(0, Some(2000)), &s, false).is_err());
        let zoom = |x, y, facteur| {
            recette(Format::Telephone {
                cadre: Cadre::Zoom { x, y, facteur },
            })
        };
        assert!(valider(&zoom(0, 0, 1.5), &s, false).is_ok());
        assert!(valider(&zoom(0, 0, 2.5), &s, false).is_err());
        assert!(valider(&zoom(1700, 0, 1.5), &s, false).is_err());
        // Le titre : borné, sans contrôle, et seulement avec une police.
        let mut r = ok.clone();
        r.titre = Some(Titre {
            texte: "ACE".into(),
            position: Position::Haut,
        });
        assert!(valider(&r, &s, true).is_ok());
        assert!(valider(&r, &s, false).is_err());
        r.titre = Some(Titre {
            texte: "a\u{7}".into(),
            position: Position::Haut,
        });
        assert!(valider(&r, &s, true).is_err());
        r.titre = Some(Titre {
            texte: "x".repeat(81),
            position: Position::Haut,
        });
        assert!(valider(&r, &s, true).is_err());
        // Les niveaux et la cadence.
        let mut r = ok.clone();
        r.audio.micro = 2.5;
        assert!(valider(&r, &s, false).is_err());
        r.audio.micro = f32::NAN;
        assert!(valider(&r, &s, false).is_err());
        let mut r = ok;
        r.cadence = 45;
        assert!(valider(&r, &s, false).is_err());
    }

    #[test]
    fn la_ligne_ffmpeg_se_compose_pour_chaque_cadre() {
        // Une source HEVC : la coupe 16:9 elle-même doit repasser par x264.
        let mut s = source();
        s.codec = "hevc".into();
        let Ligne { avant, apres, .. } = composer(&recette(Format::Original), &s, None).unwrap();
        assert_eq!(avant, ["-ss", "1.000"]);
        assert_eq!(&apres[..2], ["-t", "10.000"]);
        let graphe = &apres[3];
        assert!(graphe.starts_with("[0:v:0]scale="), "{graphe}");
        // Trois pistes à 1 : un mélange des trois.
        assert!(
            graphe.contains("amix=inputs=3:normalize=0[son]"),
            "{graphe}"
        );
        assert!(apres.contains(&"[son]".to_string()));
        assert!(apres.contains(&"libx264".to_string()));
        assert!(apres.contains(&"-threads".to_string()));

        let glisse = recette(Format::Telephone {
            cadre: Cadre::Recadre {
                x: 100,
                fin_x: Some(700),
            },
        });
        let Ligne { apres, .. } = composer(&glisse, &s, None).unwrap();
        let graphe = &apres[3];
        assert!(
            graphe.contains("crop=606:1080:'100+(700-100)*min(n/600.0\\,1)':0,scale=1080:1920"),
            "{graphe}"
        );

        let flou = recette(Format::Telephone {
            cadre: Cadre::FondFlou,
        });
        let Ligne { apres, .. } = composer(&flou, &s, None).unwrap();
        assert!(apres[3].contains("boxblur") && apres[3].contains("overlay=(W-w)/2:(H-h)/2"));

        let mut zoom = recette(Format::Telephone {
            cadre: Cadre::Zoom {
                x: 300,
                y: 100,
                facteur: 1.5,
            },
        });
        zoom.cadence = 30;
        zoom.audio = Audio {
            jeu: 1.0,
            micro: 0.0,
            copains: 0.0,
        };
        let Ligne { apres, .. } = composer(&zoom, &s, None).unwrap();
        let graphe = &apres[3];
        assert!(
            graphe.contains("crop=404:720:300:100,scale=1080:1920,fps=30"),
            "{graphe}"
        );
        // Une seule piste gardée : pas de mélange, un simple volume.
        assert!(graphe.ends_with("[0:a:1]volume=1.000[son]"), "{graphe}");

        // Tout coupé : muet.
        let mut muet = recette(Format::Original);
        muet.audio = Audio {
            jeu: 0.0,
            micro: 0.0,
            copains: 0.0,
        };
        let Ligne { apres, .. } = composer(&muet, &s, None).unwrap();
        assert!(apres.contains(&"-an".to_string()) && !apres[3].contains("[son]"));

        // Pistes inconnues : le mélange tel quel.
        let mut inconnue = s.clone();
        inconnue.pistes = None;
        let Ligne { apres, .. } = composer(&recette(Format::Original), &inconnue, None).unwrap();
        assert!(apres[3].ends_with("[0:a:0]volume=1[son]"));

        // Une source seule : pas de mélange dans le fichier, elle est la
        // piste 0 — pas `0:a:1`, qui n'existe pas.
        let mut seule = s.clone();
        seule.pistes = Some(vec!["jeu".into()]);
        seule.pistes_audio = 1;
        let mut r = recette(Format::Original);
        r.audio.jeu = 0.5;
        let Ligne { apres, .. } = composer(&r, &seule, None).unwrap();
        assert!(apres[3].ends_with("[0:a:0]volume=0.500[son]"), "{}", apres[3]);

        // Le titre : police et texte par leurs fichiers, deux-points échappés.
        let mut titre = recette(Format::Telephone {
            cadre: Cadre::FondFlou,
        });
        titre.titre = Some(Titre {
            texte: "ACE".into(),
            position: Position::Bas,
        });
        let Ligne { apres, .. } = composer(
            &titre,
            &s,
            Some((
                Path::new("C:\\Fonts\\a.ttf"),
                Path::new("/data/clips/x/titre.txt"),
            )),
        )
        .unwrap();
        let graphe = &apres[3];
        assert!(graphe.contains("drawtext=fontfile='C\\:/Fonts/a.ttf':textfile='/data/clips/x/titre.txt':expansion=none"), "{graphe}");
        assert!(graphe.contains("y=h-text_h-h*0.07"));
    }

    /// La coupe seule d'un clip H.264 1080p ne réencode pas : la vidéo se
    /// copie, le son se compose ; un titre, une cadence, un téléphone ou
    /// une source qui n'est pas du H.264 ramènent x264.
    #[test]
    fn une_coupe_seule_se_fait_en_copie() {
        let s = source();
        let simple = recette(Format::Original);
        assert!(coupe_en_copie(&simple, &s));
        let Ligne { avant, apres, .. } = composer(&simple, &s, None).unwrap();
        assert_eq!(avant, ["-ss", "1.000000"]);
        assert_eq!(&apres[..2], ["-t", "10.000000"]);
        let copie = apres.windows(2).any(|w| w == ["-c:v", "copy"]);
        assert!(copie, "{apres:?}");
        assert!(!apres.contains(&"libx264".to_string()));
        assert!(apres.contains(&"make_zero".to_string()));
        // Ce qui précède la trame clé visée est jeté, jamais gardé derrière
        // une liste d'édition.
        assert!(apres.windows(2).any(|w| w == ["-copypriorss", "0"]), "{apres:?}");
        // Le son passe quand même par le mélange demandé.
        assert!(apres.iter().any(|a| a.contains("amix=inputs=3")), "{apres:?}");
        // Muet : ni graphe ni piste.
        let mut muet = simple.clone();
        muet.audio = Audio { jeu: 0.0, micro: 0.0, copains: 0.0 };
        let Ligne { apres, .. } = composer(&muet, &s, None).unwrap();
        assert!(apres.contains(&"-an".to_string()) && !apres.contains(&"-filter_complex".to_string()));

        let mut titre = simple.clone();
        titre.titre = Some(Titre { texte: "ACE".into(), position: Position::Haut });
        assert!(!coupe_en_copie(&titre, &s));
        let mut cadence = simple.clone();
        cadence.cadence = 30;
        assert!(!coupe_en_copie(&cadence, &s));
        let tel = recette(Format::Telephone { cadre: Cadre::FondFlou });
        assert!(!coupe_en_copie(&tel, &s));
        let mut hevc = s.clone();
        hevc.codec = "hevc".into();
        assert!(!coupe_en_copie(&simple, &hevc));
        let mut grande = s.clone();
        grande.largeur = 2560;
        grande.hauteur = 1440;
        assert!(!coupe_en_copie(&simple, &grande));
    }

    /// Une coupe en copie part de la trame clé qui précède le début, **le
    /// son comme l'image** : un son parti du début exact ne tenait que par
    /// une liste d'édition que Media Foundation ignore — il jouait 0,878 s
    /// en avance sur l'export de drion (coupe à 12,676 s, trame clé à
    /// 11,797883 s).
    #[test]
    fn la_coupe_en_copie_part_de_la_trame_cle_pour_l_image_et_le_son() {
        let s = source();
        let mut r = recette(Format::Original);
        r.debut_ms = 12_676;
        r.fin_ms = 30_000;
        assert_eq!(debut_copie_us(&r, &s), Some(12_000_000));
        let Ligne { avant, apres, .. } = composer(&r, &s, None).unwrap();
        assert_eq!(avant, ["-ss", "12.000000"], "image et son partent de la trame clé");
        assert_eq!(&apres[..2], ["-t", "18.000000"], "jusqu'à la fin demandée");
        // Une trame clé à quelques millisecondes après le début demandé
        // compte comme le début : pas une seconde de plus pour si peu.
        r.debut_ms = 12_995;
        assert_eq!(debut_copie_us(&r, &s), Some(13_000_000));
        // Les vraies trames clés du clip de drion, arrondies vers le haut :
        // la cible tombe sur la trame, jamais juste avant.
        let mut vraie = s.clone();
        vraie.trames_cles_us = vec![0, 10_716_650, 11_797_884, 12_867_700];
        r.debut_ms = 12_676;
        assert_eq!(composer(&r, &vraie, None).unwrap().avant, ["-ss", "11.797884"]);
        // Sans trames clés connues : pas de copie, x264 coupe à l'image près.
        let mut sans = s.clone();
        sans.trames_cles_us.clear();
        assert!(copie_possible(&r, &sans) && !coupe_en_copie(&r, &sans));
        let Ligne { avant, apres, .. } = composer(&r, &sans, None).unwrap();
        assert_eq!(avant, ["-ss", "12.676"]);
        assert!(apres.contains(&"libx264".to_string()));
    }

    /// Le son décalé se lit dans une seconde entrée, le même fichier,
    /// cherchée à `début − décalage` ; ce qui tomberait avant le fichier
    /// devient du silence, un son avancé se prolonge.
    #[test]
    fn le_son_decale_se_lit_dans_une_seconde_entree() {
        let s = source();
        // En copie : la coupe part de la trame clé de 3 s.
        let mut r = recette(Format::Original);
        r.debut_ms = 3_400;
        r.fin_ms = 8_000;
        r.decalage_son_ms = 300;
        assert!(valider(&r, &s, false).is_ok());
        let l = composer(&r, &s, None).unwrap();
        assert_eq!(l.avant, ["-ss", "3.000000"], "l'image ne bouge pas");
        assert_eq!(l.son.as_deref().unwrap(), ["-ss", "2.700000", "-protocol_whitelist", "file"]);
        let graphe = &l.apres[3];
        assert!(graphe.starts_with("[1:a:1]volume=1.000[a0];[1:a:2]"), "{graphe}");
        assert!(graphe.ends_with("amix=inputs=3:normalize=0[son]"), "{graphe}");
        // Plus tôt : cherché plus loin, prolongé de silence.
        r.decalage_son_ms = -250;
        let l = composer(&r, &s, None).unwrap();
        assert_eq!(l.son.as_deref().unwrap()[..2], ["-ss", "3.250000"]);
        assert!(l.apres[3].ends_with("normalize=0,apad[son]"), "{}", l.apres[3]);
        // Plus tard que le début du fichier : du silence devant.
        r.debut_ms = 500;
        r.decalage_son_ms = 1_500;
        let l = composer(&r, &s, None).unwrap();
        assert_eq!(l.avant, ["-ss", "0.000000"]);
        assert_eq!(l.son.as_deref().unwrap()[..2], ["-ss", "0.000000"]);
        assert!(l.apres[3].ends_with("normalize=0,adelay=delays=1500:all=1[son]"), "{}", l.apres[3]);
        // Réencodé : depuis le début demandé, une piste seule.
        let mut t = recette(Format::Telephone { cadre: Cadre::FondFlou });
        t.debut_ms = 2_000;
        t.decalage_son_ms = 120;
        t.audio = Audio { jeu: 1.0, micro: 0.0, copains: 0.0 };
        let l = composer(&t, &s, None).unwrap();
        assert_eq!(l.avant, ["-ss", "2.000"]);
        assert_eq!(l.son.as_deref().unwrap()[..2], ["-ss", "1.880000"]);
        assert!(l.apres[3].ends_with(";[1:a:1]volume=1.000[son]"), "{}", l.apres[3]);
        // Muet : pas de seconde entrée, quel que soit le décalage.
        t.audio = Audio { jeu: 0.0, micro: 0.0, copains: 0.0 };
        assert_eq!(composer(&t, &s, None).unwrap().son, None);
        // Sans décalage : une seule entrée, comme avant.
        r.decalage_son_ms = 0;
        assert_eq!(composer(&r, &s, None).unwrap().son, None);
        // Bornes : deux secondes de part et d'autre.
        r.decalage_son_ms = 2_000;
        assert!(valider(&r, &s, false).is_ok());
        r.decalage_son_ms = -2_001;
        assert!(valider(&r, &s, false).is_err());
        // Le JSON : absent chez les clients d'avant, absent quand il est nul.
        let lu: Recette = serde_json::from_str(r#"{"debut_ms":0,"fin_ms":5000,"format":{"type":"original"}}"#).unwrap();
        assert_eq!(lu.decalage_son_ms, 0);
        assert!(!serde_json::to_string(&lu).unwrap().contains("decalage"));
        let lu: Recette =
            serde_json::from_str(r#"{"debut_ms":0,"fin_ms":5000,"format":{"type":"original"},"decalage_son_ms":-40}"#)
                .unwrap();
        assert_eq!(lu.decalage_son_ms, -40);
    }

    /// L'écart entre son et image se lit dans ffprobe : celui de l'export
    /// du 2026-11-16 (image à 0, son à 0,988521 s derrière une liste
    /// d'édition), et ceux d'une coupe juste.
    #[test]
    fn l_ecart_du_son_se_lit_dans_ffprobe() {
        let json = |v: &str, a: &str| {
            format!(
                r#"{{"programs":[],"stream_groups":[],"streams":[{{"codec_type":"video","start_time":"{v}"}},{{"codec_type":"audio","start_time":"{a}"}}]}}"#
            )
        };
        assert_eq!(ecart_des_debuts(&json("0.000000", "0.988521")), Some(989));
        assert_eq!(ecart_des_debuts(&json("0.022000", "0.000000")), Some(-22));
        assert_eq!(ecart_des_debuts(&json("0.033333", "0.000000")), Some(-33));
        // Sans son, sans image, ou illisible : rien à juger.
        assert_eq!(ecart_des_debuts(r#"{"streams":[{"codec_type":"video","start_time":"0.0"}]}"#), None);
        assert_eq!(ecart_des_debuts("pas du json"), None);
    }

    /// Une source comme celles de l'enregistreur — H.264 sans images B, une
    /// trame clé par seconde, base de temps 1/60000, le mélange puis trois
    /// pistes —, noire et muette sauf un éclair et un bip **au même
    /// instant**, à 4,5 s. `None` si ffmpeg ou libx264 manquent.
    fn source_a_repere(nom: &str) -> Option<(Outils, PathBuf)> {
        let outils = crate::medias::detecter()?;
        let dossier = std::env::temp_dir().join(format!("ki-synchro-{nom}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dossier);
        std::fs::create_dir_all(&dossier).ok()?;
        let bip = "aevalsrc=exprs='if(between(t\\,4.5\\,4.6)\\,0.5*sin(2*PI*1000*t)\\,0)':s=48000:d=8";
        let statut = Command::new(&outils.ffmpeg)
            .args(["-y", "-loglevel", "error"])
            .args(["-f", "lavfi", "-i", "color=c=black:s=320x180:r=60:d=8,drawbox=c=white:t=fill:enable='between(t,4.5,4.6)'"])
            .args(["-f", "lavfi", "-i", bip, "-f", "lavfi", "-i", bip])
            .args(["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo:d=8"])
            .args(["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo:d=8"])
            .args(["-map", "0:v", "-map", "1:a", "-map", "2:a", "-map", "3:a", "-map", "4:a"])
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-bf", "0"])
            .args(["-g", "60", "-keyint_min", "60", "-sc_threshold", "0", "-video_track_timescale", "60000"])
            .args(["-c:a", "aac", "-ac", "2", "-t", "8"])
            .arg(dossier.join("source.mp4"))
            .status();
        if !statut.map(|s| s.success()).unwrap_or(false) {
            eprintln!("ffmpeg ou libx264 absent : test sauté");
            return None;
        }
        crate::medias::ecrire_meta(
            &dossier,
            &crate::medias::Meta {
                etat: "pret".into(),
                clip: true,
                pistes: Some(vec!["jeu".into(), "micro".into(), "copains".into()]),
                ..Default::default()
            },
        )
        .ok()?;
        Some((outils, dossier))
    }

    /// Où tombent l'éclair et le bip dans un fichier, en secondes : selon
    /// ses listes d'édition, ou sans elles — comme Media Foundation.
    fn eclair_et_bip(outils: &Outils, chemin: &Path, sans_listes: bool) -> (f64, f64) {
        let mut cmd = Command::new(&outils.ffmpeg);
        cmd.args(["-hide_banner", "-nostdin", "-loglevel", "info"]);
        if sans_listes {
            cmd.args(["-ignore_editlist", "1"]);
        }
        cmd.arg("-i").arg(chemin).args([
            "-vf",
            "blackdetect=d=0.05:pix_th=0.10",
            "-af",
            "silencedetect=n=-30dB:d=0.05",
            "-f",
            "null",
            "-",
        ]);
        let sortie = cmd.output().expect("ffmpeg");
        let journal = String::from_utf8_lossy(&sortie.stderr);
        let lire = |cle: &str| -> f64 {
            journal
                .split(cle)
                .nth(1)
                .and_then(|s| s.trim_start().split(|c: char| !(c.is_ascii_digit() || c == '.')).next())
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| panic!("« {cle} » absent :\n{journal}"))
        };
        (lire("black_end:"), lire("silence_end:"))
    }

    /// Le bip suit l'éclair de `attendu_ms` (à 40 ms près), avec et sans les
    /// listes d'édition.
    fn assert_synchro(outils: &Outils, chemin: &Path, attendu_ms: i64, quoi: &str) {
        for sans_listes in [false, true] {
            let (eclair, bip) = eclair_et_bip(outils, chemin, sans_listes);
            let ecart = ((bip - eclair) * 1000.0).round() as i64;
            assert!(
                (ecart - attendu_ms).abs() <= 40,
                "{quoi}{} : éclair à {eclair:.3} s, bip à {bip:.3} s ({ecart} ms au lieu de {attendu_ms})",
                if sans_listes { ", sans listes d'édition" } else { "" }
            );
        }
    }

    /// La coupe en copie reste synchrone même quand ffmpeg retombe sur la
    /// trame clé d'avant, comme celui du serveur le 2026-11-16 : on le
    /// provoque en visant une milliseconde avant la trame clé — le ffmpeg
    /// de développement, lui, tombe juste sur une cible exacte. Sans
    /// `-copypriorss 0`, l'image partait une seconde plus tôt que le son.
    #[test]
    fn la_coupe_en_copie_garde_le_son_sur_l_image() {
        let Some((outils, dossier)) = source_a_repere("copie") else {
            return;
        };
        let source_chemin = dossier.join("source.mp4");
        let sonde = crate::medias::sonder(&outils, &source_chemin).unwrap();
        let pistes = crate::medias::lire_meta(&dossier).and_then(|m| m.pistes);
        let mut source = Source::depuis(&sonde, pistes).unwrap();
        source.trames_cles_us = crate::medias::trames_cles(&outils, &source_chemin).unwrap();
        assert_eq!(&source.trames_cles_us[..5], [0, 1_000_000, 2_000_000, 3_000_000, 4_000_000]);
        // La cible juste avant la trame clé de 3 s : ffmpeg cherche la
        // trame clé d'avant, à 2 s.
        source.trames_cles_us.iter_mut().for_each(|t| *t = t.saturating_sub(1_000));
        let mut r = recette(Format::Original);
        r.debut_ms = 3_400;
        r.fin_ms = 7_000;
        let l = composer(&r, &source, None).unwrap();
        assert_eq!(l.avant, ["-ss", "2.999000"]);
        let sortie = dossier.join("export.mp4");
        let statut = Command::new(&outils.ffmpeg)
            .args(["-y", "-nostdin", "-loglevel", "error"])
            .args(&l.avant)
            .arg("-i")
            .arg(&source_chemin)
            .args(l.apres.iter().filter(|a| !["-progress", "pipe:1", "-nostats"].contains(&a.as_str())))
            .arg(&sortie)
            .status()
            .unwrap();
        assert!(statut.success());
        assert_synchro(&outils, &sortie, 0, "coupe en copie");
        assert!(ecart_son_image_ms(&outils, &sortie).unwrap().unwrap().abs() <= ECART_MAX_MS);
        // L'éclair est à 4,5 s : 1,5 s après la trame clé de 3 s, d'où la
        // vidéo copiée part — pas 2,5 s après celle de 2 s.
        let (eclair, _) = eclair_et_bip(&outils, &sortie, true);
        assert!((eclair - 1.5).abs() < 0.05, "éclair à {eclair:.3} s");
        let _ = std::fs::remove_dir_all(&dossier);
    }

    /// Le décalage demandé se retrouve dans l'export, en copie comme en
    /// x264, retard comme avance, jusqu'au silence mis devant quand le son
    /// retardé n'a pas de passé.
    #[test]
    fn le_decalage_du_son_se_retrouve_dans_l_export() {
        let Some((outils, dossier)) = source_a_repere("decalage") else {
            return;
        };
        let cas = [
            // (début, fin, décalage, cadence) — la cadence impose x264.
            (3_400, 7_000, 300, 0),
            (3_400, 7_000, -200, 30),
            (3_900, 7_000, 1_500, 0),
            // Le son cherché à −0,5 s : une demi-seconde de silence devant.
            (500, 7_000, 1_000, 30),
        ];
        for (debut_ms, fin_ms, decalage, cadence) in cas {
            let mut r = recette(Format::Original);
            (r.debut_ms, r.fin_ms, r.decalage_son_ms, r.cadence) = (debut_ms, fin_ms, decalage, cadence);
            let etat = executer(&outils, &dossier, &r).expect("export");
            let mode = if cadence == 0 { "copie" } else { "x264" };
            assert_eq!(etat.mode.as_deref(), Some(mode));
            let quoi = format!("{mode}, décalage {decalage} ms");
            assert_synchro(&outils, &dossier.join("export.mp4"), i64::from(decalage), &quoi);
        }
        let _ = std::fs::remove_dir_all(&dossier);
    }

    /// Ce que le client lit dans `export.json` : les états et les champs
    /// de 0.1.42 gardent leur sens, les nouveaux sont facultatifs.
    #[test]
    fn l_etat_d_export_reste_lisible_par_les_clients_d_avant() {
        // Un état d'avant, sans les champs nouveaux.
        let ancien: Etat = serde_json::from_str(
            r#"{"etat":"en_cours","pour_cent":42,"fichier":"telephone.mp4","message":null,"duree_s":0.0,"largeur":0,"hauteur":0,"taille":0}"#,
        )
        .unwrap();
        assert_eq!(ancien.etat, "en_cours");
        assert_eq!(ancien.pour_cent, 42);
        assert_eq!(ancien.derriere, None);
        assert_eq!(ancien.mode, None);
        // Un état d'aujourd'hui : les nouveaux champs ne s'écrivent que
        // s'ils sont posés, et ce qu'un client 0.1.42 lit ne change pas.
        let dossier = std::env::temp_dir().join(format!("ki-export-etat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dossier);
        std::fs::create_dir_all(&dossier).unwrap();
        ecrire_etat(
            &dossier,
            &Etat {
                etat: "en_attente".into(),
                fichier: Some("export.mp4".into()),
                derriere: Some(2),
                ..Default::default()
            },
        )
        .unwrap();
        let texte = std::fs::read_to_string(dossier.join("export.json")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&texte).unwrap();
        assert_eq!(v["etat"], "en_attente");
        assert_eq!(v["fichier"], "export.mp4");
        assert_eq!(v["pour_cent"], 0);
        assert_eq!(v["derriere"], 2);
        assert!(v["depuis"].as_u64().is_some_and(|t| t > 1_700_000_000));
        assert!(v.get("mode").is_none());
        let relu = lire_etat(&dossier).unwrap();
        assert_eq!(relu.derriere, Some(2));
        // Un dossier qu'on ne peut pas écrire : l'erreur remonte.
        assert!(ecrire_etat(&dossier.join("absent"), &Etat::default()).is_err());
        let _ = std::fs::remove_dir_all(&dossier);
    }

    #[test]
    fn le_cadre_resserre_serre_une_fenetre_plus_large() {
        let s = source();
        let serre = |x, largeur| {
            recette(Format::Telephone {
                cadre: Cadre::Resserre { x, largeur },
            })
        };
        // Entre la fenêtre 9:16 (606) et toute la largeur, sans sortir.
        assert!(valider(&serre(300, 1200), &s, false).is_ok());
        assert!(valider(&serre(0, 1920), &s, false).is_ok());
        assert!(valider(&serre(0, 600), &s, false).is_err());
        assert!(valider(&serre(800, 1200), &s, false).is_err());
        assert!(valider(&serre(0, 2000), &s, false).is_err());
        let Ligne { apres, .. } = composer(&serre(300, 1201), &s, None).unwrap();
        assert!(
            apres[3].contains("crop=1200:1080:300:0,scale=1080:1920"),
            "{}",
            apres[3]
        );
        let r: Recette = serde_json::from_str(
            r#"{"debut_ms":0,"fin_ms":5000,"format":{"type":"telephone","cadre":{"type":"resserre","x":300,"largeur":1200}}}"#,
        )
        .unwrap();
        assert_eq!(
            r.format,
            Format::Telephone {
                cadre: Cadre::Resserre {
                    x: 300,
                    largeur: 1200
                }
            }
        );
    }

    #[test]
    fn un_export_telephone_sort_en_1080x1920_avec_une_piste() {
        let Some(outils) = crate::medias::detecter() else {
            eprintln!("ffmpeg absent : test sauté");
            return;
        };
        let dossier = std::env::temp_dir().join(format!("ki-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dossier);
        std::fs::create_dir_all(&dossier).unwrap();
        let statut = Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error"])
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=30",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=660:sample_rate=48000",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:sample_rate=48000",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=1100:sample_rate=48000",
                "-t",
                "3",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-map",
                "3:a",
                "-map",
                "4:a",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-ac",
                "2",
            ])
            .arg(dossier.join("source.mp4"))
            .status();
        if !statut.map(|s| s.success()).unwrap_or(false) {
            eprintln!("libx264 absent : test sauté");
            return;
        }
        crate::medias::ecrire_meta(
            &dossier,
            &crate::medias::Meta {
                etat: "pret".into(),
                clip: true,
                pistes: Some(vec!["jeu".into(), "micro".into(), "copains".into()]),
                ..Default::default()
            },
        )
        .unwrap();
        let recette = Recette {
            debut_ms: 500,
            fin_ms: 2_000,
            format: Format::Telephone {
                cadre: Cadre::FondFlou,
            },
            titre: police().map(|_| Titre {
                texte: "ACE de rédik".into(),
                position: Position::Haut,
            }),
            audio: Audio {
                jeu: 1.0,
                micro: 0.7,
                copains: 0.0,
            },
            cadence: 30,
            decalage_son_ms: 0,
        };
        let etat = executer(&outils, &dossier, &recette).expect("export");
        assert_eq!(etat.etat, "pret");
        assert_eq!((etat.largeur, etat.hauteur), (1080, 1920));
        assert!(
            (1.3..=1.7).contains(&etat.duree_s),
            "durée {}",
            etat.duree_s
        );
        let sonde = crate::medias::sonder(&outils, &dossier.join("telephone.mp4")).unwrap();
        assert_eq!(sonde.pistes_audio, 1);
        assert_eq!(sonde.video.as_ref().map(|v| v.0.as_str()), Some("h264"));
        let relu = lire_etat(&dossier).unwrap();
        assert_eq!(relu.fichier.as_deref(), Some("telephone.mp4"));
        assert_eq!(relu.pour_cent, 100);
        // Une recette hors bornes est refusée, et l'état le dit.
        let mut mauvaise = recette;
        mauvaise.fin_ms = 60_000;
        assert!(executer(&outils, &dossier, &mauvaise).is_err());
        assert_eq!(lire_etat(&dossier).unwrap().etat, "erreur");
        let _ = std::fs::remove_dir_all(&dossier);
    }
}
