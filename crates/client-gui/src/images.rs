//! Aperçu des images partagées dans le fil de discussion — et, depuis la
//! visionneuse, la fiche des vidéos.
//!
//! # Pourquoi on ne télécharge pas n'importe quelle adresse
//!
//! Une adresse écrite dans un message vient d'un autre utilisateur. Si le
//! client allait chercher tout ce qui ressemble à une image, il suffirait
//! d'écrire `http://192.168.1.1/admin?reboot=1#a.png` pour que **chaque
//! membre du salon** émette silencieusement cette requête depuis son propre
//! réseau local. Le même mécanisme sert de mouchard : une adresse contrôlée
//! par l'auteur révèle l'adresse IP et l'heure de connexion de tous ceux qui
//! affichent le message.
//!
//! On ne télécharge donc que ce qui est hébergé par **le serveur auquel on
//! est connecté** — c'est-à-dire les fichiers passés par le partage de
//! l'application. Tout le reste demeure un lien cliquable, que l'utilisateur
//! ouvre s'il le décide.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::medias::{self, Meta};

/// Poids maximal téléchargé pour un aperçu.
const MAX_BYTES: usize = 12 * 1024 * 1024;
/// Côté maximal admis par le décodeur.
const MAX_PX: u32 = 8_000;
/// Nombre d'aperçus gardés en mémoire.
const MAX_CACHED: usize = 120;
/// Ce qu'un aperçu garde de l'image, au plus : deux fois le cadre où le fil
/// le montre (420 × 320 points), pour rester net sur un écran dense.
///
/// L'image entière était montée telle quelle : une capture d'écran de
/// 2560 × 1440 pesait 15 Mo de texture pour une vignette de 420 points, et
/// le pilote OpenGL en garde autant de son côté. Au banc (18/12/2026, pilote
/// NVIDIA 32.0.16.2140), dix-sept captures montées réservaient 418 Mo de plus
/// dont 144 en RAM ; réduites à 800 × 450, 48 et 29.
const APERCU_MAX: [u32; 2] = [840, 640];
/// Un aperçu que le fil ne montre plus depuis ce temps s'en va, texture
/// comprise ; il se recharge s'il revient à l'écran.
const OUBLI_APERCU: Duration = Duration::from_secs(600);
/// L'image entière ne sert qu'à la visionneuse : elle s'en va dès qu'on l'a
/// fermée ou qu'on est passé à une autre.
const OUBLI_ENTIERE: Duration = Duration::from_secs(20);
/// Un aperçu demandé il y a moins longtemps que ça est à l'écran.
const A_L_ECRAN: Duration = Duration::from_secs(2);
/// Devant l'adresse, dans la clé du cache : l'image entière.
const CLE_ENTIERE: &str = "entiere\u{1f}";
/// Les tailles d'aperçus retenues au plus (seize octets chacune).
const TAILLES_MAX: usize = 4096;
/// Temps accordé à un téléchargement.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Une animation ne dépasse pas ça, toutes images confondues : au-delà, on
/// n'en garde que la première — un GIF de 1080p sur trente secondes serait
/// un gigaoctet de textures.
///
/// Seize millions de pixels (64 Mo en RGBA), et non quarante-huit : un GIF
/// de 181 octets — six sous-images d'un pixel sur un canevas de 4000×2000 —
/// en réclamait 192 Mo, et quarante liens vers lui dans un seul message,
/// 7,7 Go chez chaque membre qui ouvrait le salon.
const MAX_PIXELS_ANIMATION: u64 = 16_000_000;
/// Ce que tous les aperçus montés peuvent peser ensemble, en pixels (96 Mo
/// en RGBA) : au-delà, ceux qu'on a vus il y a le plus longtemps sont
/// évincés. Les aperçus fixes sont réduits ([`APERCU_MAX`]) et n'y arrivent
/// pas ; ce sont les images animées qui pèsent. L'image entière de la
/// visionneuse n'y compte pas : il n'y en a qu'une ou deux à la fois.
const BUDGET_PIXELS: u64 = 24_000_000;
/// Décodages simultanés, tous aperçus confondus : chacun tient ses images
/// en mémoire le temps du décodage.
const DECODAGES_MAX: usize = 2;
const MAX_IMAGES_ANIMATION: usize = 400;
/// Une fiche de vidéo qui n'est pas prête se redemande à ce rythme.
const RELANCE_META: Duration = Duration::from_secs(3);
/// Les fiches de vidéos gardées au plus. Une par vidéo vue, petites, mais
/// une longue session dans un salon de clips les accumulait sans fin.
const METAS_MAX: usize = 512;

/// Extensions reconnues comme des images.
const IMAGE_SUFFIXES: [&str; 6] = [".png", ".jpg", ".jpeg", ".bmp", ".gif", ".webp"];

/// Vrai si l'adresse désigne une image, d'après son extension.
pub fn looks_like_image(url: &str) -> bool {
    // On coupe une éventuelle requête ou ancre avant de regarder la fin.
    let path = url.split(['?', '#']).next().unwrap_or(url).to_lowercase();
    IMAGE_SUFFIXES.iter().any(|suffix| path.ends_with(suffix))
}

/// Une image animée (GIF, WebP) : ses images et leur durée, en secondes.
pub struct Animation {
    pub images: Vec<(egui::TextureHandle, f32)>,
    pub total: f32,
}

impl Animation {
    /// L'image à montrer à l'instant `temps` (l'horloge de l'interface).
    pub fn image_a(&self, temps: f64) -> &egui::TextureHandle {
        let mut t = (temps % f64::from(self.total.max(0.001))) as f32;
        for (image, duree) in &self.images {
            if t < *duree {
                return image;
            }
            t -= duree;
        }
        &self.images[self.images.len() - 1].0
    }
}

#[derive(Clone)]
pub enum Preview {
    /// Téléchargement en cours.
    Loading,
    Ready(egui::TextureHandle),
    /// Animée : plusieurs images, à faire défiler.
    Anime(Arc<Animation>),
    /// Illisible, trop lourde, ou serveur injoignable.
    Failed,
}

/// Ce que le décodeur rend.
pub enum Decodee {
    Fixe(egui::ColorImage),
    /// Chaque image et sa durée, en secondes.
    Animee(Vec<(egui::ColorImage, f32)>),
}

/// Ce que le fil de téléchargement rend : l'adresse, et l'image **déjà
/// décodée**. `None` = illisible, trop lourde, ou serveur injoignable.
///
/// Le décodage se faisait dans `mount()`, donc sur le fil de l'interface :
/// borné à 8000 px et 64 Mio d'allocation, il pouvait figer la fenêtre
/// plusieurs secondes à l'arrivée d'une photo un peu grande. Le fil qui a
/// téléchargé, lui, n'a plus rien à faire — c'est là que ça se passe.
///
/// L'« adresse » est la clé du cache : celle du salon, précédée de
/// [`CLE_ENTIERE`] pour l'image entière.
type Delivery = (String, Option<Decodee>);
/// Une fiche de vidéo lue : l'adresse de la fiche, et son contenu (`None`
/// = pas de fiche, ou serveur injoignable).
type LivraisonMeta = (String, Option<Meta>);

/// La fiche d'une vidéo, telle qu'on la connaît.
#[derive(Clone, Debug)]
pub enum EtatMeta {
    Chargement,
    Prete(Meta),
    /// Le serveur y travaille encore (conversion, poster).
    EnPreparation,
    Erreur(String),
    /// Pas de fiche (un lien d'avant la visionneuse, ou un fichier disparu).
    Absente,
}

/// Un aperçu au cache, et la dernière fois qu'on l'a demandé.
struct Entree {
    apercu: Preview,
    vu: Instant,
}

#[derive(Default)]
pub struct Previews {
    cache: HashMap<String, Entree>,
    /// La taille de chaque aperçu déjà monté, par adresse : rechargé après
    /// un oubli, il réserve sa place dans le fil au lieu de le faire sauter.
    tailles: HashMap<String, [usize; 2]>,
    incoming: Arc<Mutex<Vec<Delivery>>>,
    /// Les fiches de vidéos, par adresse de fiche, et l'heure de la lecture.
    metas: HashMap<String, (EtatMeta, Instant)>,
    /// Les fiches redemandées dont la réponse n'est pas encore là.
    metas_en_vol: HashSet<String>,
    incoming_metas: Arc<Mutex<Vec<LivraisonMeta>>>,
    /// Racine HTTP du serveur courant : seule origine autorisée.
    origin: Option<String>,
    /// Client HTTP épinglé sur l'empreinte du serveur. Par défaut celui de
    /// `ureq`, remplacé dès qu'on connaît l'empreinte : un aperçu ne doit pas
    /// être l'occasion de parler à quelqu'un d'autre que le serveur.
    agent: Option<ureq::Agent>,
}

impl Previews {
    /// Fixe le client HTTP à utiliser (épinglé sur l'empreinte du serveur).
    pub fn set_agent(&mut self, agent: ureq::Agent) {
        self.agent = Some(agent);
    }

    /// Fixe le serveur dont on accepte les images. Changer de serveur vide
    /// le cache : les adresses d'un autre serveur n'ont plus cours.
    pub fn set_origin(&mut self, origin: String) {
        if self.origin.as_deref() == Some(origin.as_str()) {
            return;
        }
        self.origin = Some(origin);
        self.cache.clear();
        self.tailles.clear();
        self.metas.clear();
        self.metas_en_vol.clear();
    }

    /// Vrai si cette adresse est servie par notre serveur.
    pub fn is_ours(&self, url: &str) -> bool {
        self.to_pinned(url).is_some()
    }

    /// La même adresse, ramenée en TLS si elle vise notre serveur.
    /// Sert aussi à l'ouverture dans le navigateur.
    pub fn pinned_url(&self, url: &str) -> Option<String> {
        self.to_pinned(url)
    }

    /// Une image servie par notre serveur, désignée par son chemin
    /// (« /musique/vignette/… ») : l'origine est celle de la connexion.
    pub fn chez_nous(&mut self, ctx: &egui::Context, chemin: &str) -> Option<Preview> {
        let origin = self.origin.clone()?;
        self.get(ctx, &format!("{origin}{chemin}"))
    }

    /// L'URL ramenée au serveur courant, en TLS, ou `None` si elle vise
    /// ailleurs.
    ///
    /// Les liens déjà écrits dans l'historique commencent par `http://` : le
    /// partage de fichiers a longtemps été en clair. Les rejeter ferait
    /// disparaître toutes les images déjà partagées, sans un mot. On les
    /// reconnaît donc, et on les récupère en TLS — c'est le même serveur, sur
    /// le même port, et lui seul écoute désormais.
    fn to_pinned(&self, url: &str) -> Option<String> {
        let origin = self.origin.as_ref()?;
        // La barre oblique évite qu'un hôte du genre « monserveur.evil.com »
        // passe pour « monserveur ».
        let prefix = format!("{origin}/");
        if url.starts_with(&prefix) {
            return Some(url.to_string());
        }
        let clear = prefix.replacen("https://", "http://", 1);
        url.starts_with(&clear)
            .then(|| url.replacen("http://", "https://", 1))
    }

    /// Tient le budget en pixels des aperçus montés ([`BUDGET_PIXELS`]) :
    /// au-delà, ceux qu'on a vus il y a le plus longtemps s'en vont. Un
    /// aperçu hors de l'écran quitte le cache et se rechargera ; un aperçu à
    /// l'écran y reste, sans image (« trop lourd ») : l'en retirer
    /// relancerait son téléchargement à chaque image.
    fn tenir_le_budget(&mut self) {
        let mut total: u64 = 0;
        let mut montes: Vec<(Instant, String, u64)> = Vec::new();
        for (cle, entree) in &self.cache {
            let p = poids(&entree.apercu);
            if p > 0 && !cle.starts_with(CLE_ENTIERE) {
                total += p;
                montes.push((entree.vu, cle.clone(), p));
            }
        }
        if total <= BUDGET_PIXELS {
            return;
        }
        montes.sort_unstable();
        for (vu, cle, p) in montes {
            if total <= BUDGET_PIXELS {
                break;
            }
            if vu.elapsed() < A_L_ECRAN {
                if let Some(entree) = self.cache.get_mut(&cle) {
                    entree.apercu = Preview::Failed;
                }
            } else {
                self.cache.remove(&cle);
            }
            total -= p;
        }
    }

    /// Oublie ce qu'on ne montre plus : la texture part avec l'entrée, et le
    /// pilote graphique rend sa place. Un échec s'oublie aussi, ce qui lui
    /// donne une nouvelle chance la prochaine fois qu'on passe devant.
    fn oublier_les_perdus_de_vue(&mut self) {
        self.cache.retain(|cle, entree| {
            let delai = if cle.starts_with(CLE_ENTIERE) { OUBLI_ENTIERE } else { OUBLI_APERCU };
            matches!(entree.apercu, Preview::Loading) || entree.vu.elapsed() < delai
        });
    }

    /// Monte en textures les images arrivées depuis le dernier rendu.
    ///
    /// Ne fait plus que téléverser vers le GPU : le décodage a eu lieu sur le
    /// fil de téléchargement.
    pub fn mount(&mut self, ctx: &egui::Context) {
        let arrived = std::mem::take(&mut *self.incoming.lock().unwrap());
        for (url, image) in arrived {
            // Une livraison dont l'entrée a disparu du cache est une livraison
            // orpheline : on a changé de serveur pendant le téléchargement.
            // L'insérer créerait une texture que rien ne compte, donc que rien
            // n'évincera jamais — une fuite de mémoire graphique.
            let Some(vu) = self.cache.get(&url).map(|e| e.vu) else {
                continue;
            };
            let state = match image {
                Some(Decodee::Fixe(image)) => Preview::Ready(ctx.load_texture(
                    format!("apercu-{url}"),
                    image,
                    egui::TextureOptions::LINEAR,
                )),
                Some(Decodee::Animee(images)) => {
                    let total: f32 = images.iter().map(|(_, d)| *d).sum();
                    let images = images
                        .into_iter()
                        .enumerate()
                        .map(|(i, (image, duree))| {
                            let texture = ctx.load_texture(
                                format!("apercu-{url}-{i}"),
                                image,
                                egui::TextureOptions::LINEAR,
                            );
                            (texture, duree)
                        })
                        .collect();
                    Preview::Anime(Arc::new(Animation { images, total }))
                }
                None => Preview::Failed,
            };
            if let Some(taille) = taille(&state).filter(|_| !url.starts_with(CLE_ENTIERE)) {
                if self.tailles.len() >= TAILLES_MAX {
                    self.tailles.clear();
                }
                self.tailles.insert(url.clone(), taille);
            }
            self.cache.insert(url, Entree { apercu: state, vu });
            self.tenir_le_budget();
        }
        self.oublier_les_perdus_de_vue();
        let metas = std::mem::take(&mut *self.incoming_metas.lock().unwrap());
        for (url, meta) in metas {
            // Une fiche qu'on n'attendait plus : on a changé de serveur
            // pendant la requête.
            if !self.metas_en_vol.remove(&url) {
                continue;
            }
            let etat = match meta {
                Some(m) if m.prete() => EtatMeta::Prete(m),
                Some(m) if m.en_erreur() => {
                    EtatMeta::Erreur(m.message.unwrap_or_else(|| "vidéo illisible".into()))
                }
                Some(_) => EtatMeta::EnPreparation,
                None => EtatMeta::Absente,
            };
            self.metas.insert(url, (etat, Instant::now()));
        }
        self.tenir_les_metas();
    }

    /// Au-delà de [`METAS_MAX`], les fiches les plus anciennement lues s'en
    /// vont — jamais une qu'on attend : sa réponse n'aurait plus où aller.
    fn tenir_les_metas(&mut self) {
        let Some(trop) = self.metas.len().checked_sub(METAS_MAX).filter(|&n| n > 0) else {
            return;
        };
        let mut vieilles: Vec<(Instant, String)> = self
            .metas
            .iter()
            .filter(|(url, _)| !self.metas_en_vol.contains(*url))
            .map(|(url, (_, lue))| (*lue, url.clone()))
            .collect();
        vieilles.sort_unstable();
        for (_, url) in vieilles.into_iter().take(trop) {
            self.metas.remove(&url);
        }
    }

    /// État d'un aperçu, en lançant son téléchargement si besoin. L'image
    /// y est réduite à [`APERCU_MAX`] : c'est ce que le fil montre.
    pub fn get(&mut self, ctx: &egui::Context, url: &str) -> Option<Preview> {
        self.demander(ctx, url, false)
    }

    /// L'image entière, pour la visionneuse.
    pub fn entiere(&mut self, ctx: &egui::Context, url: &str) -> Option<Preview> {
        self.demander(ctx, url, true)
    }

    /// La taille d'un aperçu déjà monté une fois, en pixels de sa texture.
    pub fn taille_connue(&self, url: &str) -> Option<[usize; 2]> {
        self.tailles.get(url).copied()
    }

    fn demander(&mut self, ctx: &egui::Context, url: &str, entiere: bool) -> Option<Preview> {
        if !self.is_ours(url) {
            return None;
        }
        let cle = if entiere { format!("{CLE_ENTIERE}{url}") } else { url.to_string() };
        if let Some(entree) = self.cache.get_mut(&cle) {
            entree.vu = Instant::now();
            return Some(entree.apercu.clone());
        }
        // Rien n'est mis en cache tant qu'on n'a pas de quoi télécharger :
        // marquer « en chargement » sans lancer la requête figerait l'aperçu
        // dans cet état, l'entrée en cache empêchant tout nouvel essai.
        let Some(agent) = self.agent.clone() else {
            return Some(Preview::Loading);
        };
        // Téléchargé en TLS, même si le lien du salon est resté en clair.
        let target = self.to_pinned(url)?;
        if self.cache.len() >= MAX_CACHED {
            // On n'évince **jamais** un chargement en vol, ni un aperçu à
            // l'écran : il serait redemandé à l'image suivante.
            //
            // C'était le défaut : l'aperçu est demandé pour chaque message du
            // fil, visible ou non, vingt fois par seconde. Passé une
            // quarantaine d'images, l'éviction retirait des entrées encore en
            // `Loading` ; l'image redevenait inconnue, on relançait un
            // `thread::spawn`, qui évinçait à son tour — une tempête de fils
            // et de téléchargements, et des textures que plus rien ne
            // comptait.
            let evincee = self
                .cache
                .iter()
                .filter(|(_, e)| !matches!(e.apercu, Preview::Loading) && e.vu.elapsed() >= A_L_ECRAN)
                .min_by_key(|(_, e)| e.vu)
                .map(|(cle, _)| cle.clone());
            let Some(evincee) = evincee else {
                // Tout est en cours de chargement ou à l'écran : on ne lance
                // rien de plus. Le nombre de fils en vol est ainsi borné par
                // MAX_CACHED, et la demande repassera à la prochaine image
                // sans rien coûter.
                return Some(Preview::Loading);
            };
            self.cache.remove(&evincee);
        }
        self.cache.insert(cle.clone(), Entree { apercu: Preview::Loading, vu: Instant::now() });
        fetch(
            target,
            cle,
            (!entiere).then_some(APERCU_MAX),
            self.incoming.clone(),
            ctx.clone(),
            agent,
        );
        Some(Preview::Loading)
    }

    /// La fiche d'une vidéo de notre serveur, en la demandant si besoin —
    /// et en la redemandant tant qu'elle n'est pas prête. `None` : la vidéo
    /// ne vient pas de notre serveur.
    pub fn meta(&mut self, ctx: &egui::Context, url_video: &str) -> Option<EtatMeta> {
        let url = medias::url_meta(url_video)?;
        let target = self.to_pinned(&url)?;
        if let Some((etat, depuis)) = self.metas.get(&url) {
            let definitif = matches!(etat, EtatMeta::Prete(_) | EtatMeta::Erreur(_));
            if definitif || self.metas_en_vol.contains(&url) || depuis.elapsed() < RELANCE_META {
                return Some(etat.clone());
            }
        }
        let Some(agent) = self.agent.clone() else {
            return Some(EtatMeta::Chargement);
        };
        // Redemandée, la fiche garde ce qu'on en savait jusqu'à la réponse.
        // Elle repassait par « Chargement » : la carte d'une vidéo sans
        // fiche fondait à 24 points le temps d'un aller-retour, toutes les
        // trois secondes, et le fil tremblait avec elle.
        let ancien = self
            .metas
            .entry(url.clone())
            .or_insert((EtatMeta::Chargement, Instant::now()))
            .0
            .clone();
        self.metas_en_vol.insert(url.clone());
        let slot = self.incoming_metas.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let meta = (|| -> Option<Meta> {
                let reponse = agent.get(&target).timeout(TIMEOUT).call().ok()?;
                let mut bytes = Vec::new();
                reponse
                    .into_reader()
                    .take(64 * 1024)
                    .read_to_end(&mut bytes)
                    .ok()?;
                serde_json::from_slice(&bytes).ok()
            })();
            slot.lock().unwrap().push((url, meta));
            ctx.request_repaint();
        });
        Some(ancien)
    }
}

/// Télécharge une image, en bornant son poids.
///
/// `target` est l'adresse réellement interrogée, toujours en TLS ; `url` est
/// la clé de cache, faite de l'adresse qui figure dans le salon. Les deux ne
/// coïncident pas pour un lien d'avant le passage en TLS. `borne` : la taille
/// à ne pas dépasser une fois décodée (`None` = l'image entière).
fn fetch(
    target: String,
    url: String,
    borne: Option<[u32; 2]>,
    slot: Arc<Mutex<Vec<Delivery>>>,
    ctx: egui::Context,
    agent: ureq::Agent,
) {
    std::thread::spawn(move || {
        let octets = (|| -> Result<Vec<u8>, String> {
            // Agent épinglé sur l'empreinte du serveur : un aperçu ne doit
            // pas être l'occasion de parler à quelqu'un d'autre.
            let response = agent
                .get(&target)
                .timeout(TIMEOUT)
                .call()
                .map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            response
                .into_reader()
                .take(MAX_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() > MAX_BYTES {
                return Err("image trop lourde".into());
            }
            Ok(bytes)
        })();
        // Le décodage a lieu ICI, et plus dans `mount()` : ce fil a fini son
        // téléchargement et ne fait plus rien, là où le fil de l'interface a
        // une image à peindre dans les seize millisecondes. Deux à la fois
        // au plus : quarante fils décodant ensemble tenaient chacun leurs
        // images en mémoire.
        let image = octets.ok().and_then(|bytes| {
            let _place = Decodage::attendre();
            decoder(&bytes, borne)
        });
        slot.lock().unwrap().push((url, image));
        ctx.request_repaint();
    });
}

/// Ce qu'un aperçu monté pèse, en pixels de texture.
fn poids(apercu: &Preview) -> u64 {
    let pixels = |t: &egui::TextureHandle| {
        let [w, h] = t.size();
        (w * h) as u64
    };
    match apercu {
        Preview::Ready(t) => pixels(t),
        Preview::Anime(a) => a.images.iter().map(|(t, _)| pixels(t)).sum(),
        Preview::Loading | Preview::Failed => 0,
    }
}

/// La taille de la texture d'un aperçu monté (sa première image s'il est
/// animé).
fn taille(apercu: &Preview) -> Option<[usize; 2]> {
    match apercu {
        Preview::Ready(t) => Some(t.size()),
        Preview::Anime(a) => a.images.first().map(|(t, _)| t.size()),
        Preview::Loading | Preview::Failed => None,
    }
}

/// Ramène une image dans `borne` en gardant ses proportions ; ne l'agrandit
/// jamais.
pub(crate) fn reduire(image: image::RgbaImage, borne: Option<[u32; 2]>) -> image::RgbaImage {
    let Some([max_l, max_h]) = borne else { return image };
    let (l, h) = image.dimensions();
    if l <= max_l && h <= max_h {
        return image;
    }
    let echelle = (f64::from(max_l) / f64::from(l)).min(f64::from(max_h) / f64::from(h));
    let cote = |c: u32| ((f64::from(c) * echelle).round() as u32).max(1);
    image::imageops::resize(&image, cote(l), cote(h), image::imageops::FilterType::Triangle)
}

/// Les places de décodage : voir [`DECODAGES_MAX`].
static DECODAGES: (Mutex<usize>, std::sync::Condvar) = (Mutex::new(0), std::sync::Condvar::new());

/// Une place de décodage, rendue en tombant.
struct Decodage;

impl Decodage {
    fn attendre() -> Self {
        let (places, libre) = &DECODAGES;
        let mut prises = places.lock().unwrap();
        while *prises >= DECODAGES_MAX {
            prises = libre.wait(prises).unwrap();
        }
        *prises += 1;
        Decodage
    }
}

impl Drop for Decodage {
    fn drop(&mut self) {
        let (places, libre) = &DECODAGES;
        *places.lock().unwrap() -= 1;
        libre.notify_one();
    }
}

fn limites() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_PX);
    limits.max_image_height = Some(MAX_PX);
    limits.max_alloc = Some(64 * 1024 * 1024);
    limits
}

/// Pose une image qui change à chaque trame : stream regardé, aperçu de sa
/// propre diffusion, lecture d'un clip dans l'atelier.
///
/// À taille égale, la texture est mise à jour sur place. `set` la recréerait
/// à chaque trame (un `glTexImage2D` au lieu d'un `glTexSubImage2D`), et le
/// pilote OpenGL de NVIDIA garde la place de ces recréations : au banc, une
/// image 1080p changée 60 fois par seconde réservait 152 à 163 Mo par `set`,
/// 97 à 106 Mo sur place (18/12/2026, pilote 32.0.16.2140).
pub(crate) fn poser_trame(
    ctx: &egui::Context,
    texture: &mut Option<egui::TextureHandle>,
    nom: &str,
    image: egui::ColorImage,
) {
    match texture {
        Some(t) if t.size() == image.size => t.set_partial([0, 0], image, egui::TextureOptions::LINEAR),
        Some(t) => t.set(image, egui::TextureOptions::LINEAR),
        None => *texture = Some(ctx.load_texture(nom, image, egui::TextureOptions::LINEAR)),
    }
}

/// Décode une image téléchargée, décodeur borné.
///
/// Le format n'est pas imposé — le partage de fichiers accepte ce que
/// l'utilisateur y met — mais les dimensions et l'allocation le sont : une
/// image de quelques kilo-octets peut sinon en réclamer plusieurs
/// gigaoctets au décodage.
pub(crate) fn decode(bytes: &[u8]) -> Option<egui::ColorImage> {
    decode_borne(bytes, None)
}

/// Comme [`decode`], l'image ramenée dans `borne`.
fn decode_borne(bytes: &[u8], borne: Option<[u32; 2]>) -> Option<egui::ColorImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(limites());
    let rgba = reduire(reader.decode().ok()?.into_rgba8(), borne);
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(
        size,
        rgba.as_raw(),
    ))
}

/// Décode une image, animée si elle l'est (GIF, WebP) et si elle tient dans
/// les bornes — sinon sa première image seule. `borne` : la taille à ne pas
/// dépasser (`None` = telle quelle).
pub(crate) fn decoder(bytes: &[u8], borne: Option<[u32; 2]>) -> Option<Decodee> {
    let format = image::guess_format(bytes).ok();
    if matches!(
        format,
        Some(image::ImageFormat::Gif | image::ImageFormat::WebP)
    ) {
        if let Some(images) = decoder_animation(bytes, format?, borne) {
            if images.len() > 1 {
                return Some(Decodee::Animee(images));
            }
            if let Some((image, _)) = images.into_iter().next() {
                return Some(Decodee::Fixe(image));
            }
        }
    }
    decode_borne(bytes, borne).map(Decodee::Fixe)
}

fn decoder_animation(
    bytes: &[u8],
    format: image::ImageFormat,
    borne: Option<[u32; 2]>,
) -> Option<Vec<(egui::ColorImage, f32)>> {
    use image::AnimationDecoder as _;
    // Le canevas avant tout décodage : chaque image d'une animation en a la
    // taille. Au-delà de la borne d'une animation entière, on n'en décode
    // aucune — l'aperçu fixe prend le relais, avec ses propres limites. Le
    // WebP n'applique aucune limite d'allocation à ses images : ce contrôle
    // est le seul qui tienne pour lui.
    let canevas_trop_grand = |(w, h): (u32, u32)| u64::from(w) * u64::from(h) > MAX_PIXELS_ANIMATION;
    let cursor = std::io::Cursor::new(bytes);
    let frames = match format {
        image::ImageFormat::Gif => {
            let mut d = image::codecs::gif::GifDecoder::new(cursor).ok()?;
            if canevas_trop_grand(image::ImageDecoder::dimensions(&d)) {
                return None;
            }
            image::ImageDecoder::set_limits(&mut d, limites()).ok()?;
            d.into_frames()
        }
        image::ImageFormat::WebP => {
            let mut d = image::codecs::webp::WebPDecoder::new(cursor).ok()?;
            if canevas_trop_grand(image::ImageDecoder::dimensions(&d)) {
                return None;
            }
            image::ImageDecoder::set_limits(&mut d, limites()).ok()?;
            if !d.has_animation() {
                return None;
            }
            d.into_frames()
        }
        _ => return None,
    };
    let mut images = Vec::new();
    let mut pixels: u64 = 0;
    for frame in frames {
        let frame = frame.ok()?;
        let (num, den) = frame.delay().numer_denom_ms();
        // Une image sans délai déclaré défile à dix par seconde, comme dans
        // les navigateurs.
        let mut duree = if den == 0 {
            0.1
        } else {
            num as f32 / den as f32 / 1000.0
        };
        if duree < 0.02 {
            duree = 0.1;
        }
        let rgba = frame.into_buffer();
        // Le compte se fait avant la réduction : c'est le décodage qu'il
        // borne.
        pixels += u64::from(rgba.width()) * u64::from(rgba.height());
        if pixels > MAX_PIXELS_ANIMATION || images.len() >= MAX_IMAGES_ANIMATION {
            break;
        }
        let rgba = reduire(rgba, borne);
        let size = [rgba.width() as usize, rgba.height() as usize];
        images.push((
            egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
            duree,
        ));
    }
    (!images.is_empty()).then_some(images)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un GIF de quelques centaines d'octets : un grand canevas, des
    /// sous-images d'un pixel. Chacune se décode à la taille du canevas.
    fn gif_piege(w: u16, h: u16, sous_images: usize) -> Vec<u8> {
        let mut g = Vec::new();
        g.extend_from_slice(b"GIF89a");
        g.extend_from_slice(&w.to_le_bytes());
        g.extend_from_slice(&h.to_le_bytes());
        g.extend_from_slice(&[0x80, 0, 0, 0, 0, 0, 255, 255, 255]);
        for i in 0..sous_images {
            g.extend_from_slice(&[0x21, 0xF9, 0x04, 0x00, 10, 0, 0, 0]);
            g.push(0x2C);
            g.extend_from_slice(&(i as u16).to_le_bytes());
            g.extend_from_slice(&0u16.to_le_bytes());
            g.extend_from_slice(&1u16.to_le_bytes());
            g.extend_from_slice(&1u16.to_le_bytes());
            g.push(0);
            g.extend_from_slice(&[0x02, 0x02, 0x44, 0x01, 0x00]);
        }
        g.push(0x3B);
        g
    }

    /// Le GIF de 181 octets qui réclamait 192 Mo : il ne passe plus en
    /// animation, et ce qui en reste tient dans la borne d'une animation.
    #[test]
    fn un_gif_piege_ne_reclame_plus_des_centaines_de_mo() {
        let octets = gif_piege(4000, 2000, 7);
        assert!(octets.len() < 400, "{} octets", octets.len());
        let pixels = match decoder(&octets, None) {
            Some(Decodee::Animee(images)) => images.iter().map(|(i, _)| (i.size[0] * i.size[1]) as u64).sum(),
            Some(Decodee::Fixe(i)) => (i.size[0] * i.size[1]) as u64,
            None => 0,
        };
        assert!(pixels <= MAX_PIXELS_ANIMATION, "{pixels} pixels décodés");
        // Un canevas modeste reste une vraie animation.
        assert!(matches!(decoder(&gif_piege(64, 64, 3), None), Some(Decodee::Animee(_))));
    }

    #[test]
    fn image_extensions_are_recognised() {
        assert!(looks_like_image("http://s/files/ab/photo.png"));
        assert!(looks_like_image("http://s/files/ab/PHOTO.JPG"));
        assert!(looks_like_image("http://s/files/ab/a.jpeg?v=2"));
        assert!(looks_like_image("http://s/files/ab/anim.webp"));
        assert!(!looks_like_image("http://s/files/ab/notes.txt"));
        assert!(!looks_like_image("http://s/files/ab/archive.zip"));
        // Une extension glissée dans l'ancre ne fait pas une image.
        assert!(!looks_like_image("http://192.168.1.1/admin#a.png"));
    }

    #[test]
    fn only_our_own_server_is_fetched() {
        let mut previews = Previews::default();
        // Sans serveur connu, rien n'est téléchargeable.
        assert!(!previews.is_ours("http://127.0.0.1:8080/files/ab/a.png"));

        previews.set_origin("http://127.0.0.1:8080".into());
        assert!(previews.is_ours("http://127.0.0.1:8080/files/ab/a.png"));

        // Autre hôte, autre port, ou hôte qui commence pareil : refusés.
        assert!(!previews.is_ours("http://192.168.1.1/admin.png"));
        assert!(!previews.is_ours("http://127.0.0.1:9999/files/ab/a.png"));
        assert!(!previews.is_ours("http://127.0.0.1:8080.evil.com/a.png"));
        assert!(!previews.is_ours("https://127.0.0.1:8080/files/ab/a.png"));
    }

    #[test]
    fn changing_server_forgets_the_previous_previews() {
        let mut previews = Previews::default();
        previews.set_origin("http://a:8080".into());
        previews.cache.insert(
            "http://a:8080/x.png".into(),
            Entree { apercu: Preview::Failed, vu: Instant::now() },
        );

        // Même serveur : le cache reste.
        previews.set_origin("http://a:8080".into());
        assert_eq!(previews.cache.len(), 1);

        // Serveur différent : on repart à zéro.
        previews.set_origin("http://b:8080".into());
        assert!(previews.cache.is_empty());
    }

    /// Une capture d'écran devient un aperçu à la taille du fil, proportions
    /// gardées ; une petite image reste telle quelle.
    #[test]
    fn un_apercu_est_reduit_a_la_taille_du_fil() {
        let png = |l: u32, h: u32| {
            let mut octets = Vec::new();
            image::RgbaImage::from_pixel(l, h, image::Rgba([10, 20, 30, 255]))
                .write_to(&mut std::io::Cursor::new(&mut octets), image::ImageFormat::Png)
                .unwrap();
            octets
        };
        let taille = |octets: &[u8], borne| match decoder(octets, borne) {
            Some(Decodee::Fixe(i)) => i.size,
            _ => panic!("une image fixe"),
        };
        let capture = png(2560, 1440);
        assert_eq!(taille(&capture, Some(APERCU_MAX)), [840, 473]);
        assert_eq!(taille(&capture, None), [2560, 1440]);
        assert_eq!(taille(&png(500, 900), Some(APERCU_MAX)), [356, 640]);
        assert_eq!(taille(&png(300, 200), Some(APERCU_MAX)), [300, 200]);
    }

    /// Ce que le fil ne montre plus s'en va, sauf un chargement en vol : sa
    /// réponse n'aurait plus où aller.
    #[test]
    fn un_apercu_perdu_de_vue_s_oublie() {
        let Some(jadis) = Instant::now().checked_sub(OUBLI_APERCU + Duration::from_secs(1)) else {
            return;
        };
        let recent = Instant::now().checked_sub(OUBLI_ENTIERE + Duration::from_secs(1)).unwrap();
        let mut previews = Previews::default();
        let mut poser = |cle: String, apercu, vu| {
            previews.cache.insert(cle, Entree { apercu, vu });
        };
        poser("vieux".into(), Preview::Failed, jadis);
        poser("en-vol".into(), Preview::Loading, jadis);
        poser("frais".into(), Preview::Failed, recent);
        poser(format!("{CLE_ENTIERE}grande"), Preview::Failed, recent);
        previews.oublier_les_perdus_de_vue();
        let mut restent: Vec<&str> = previews.cache.keys().map(String::as_str).collect();
        restent.sort_unstable();
        assert_eq!(restent, ["en-vol", "frais"]);
    }

    #[test]
    fn a_video_meta_is_only_asked_for_our_server() {
        let mut previews = Previews::default();
        let ctx = egui::Context::default();
        assert!(previews
            .meta(&ctx, "https://x:8080/files/ab/clip.mp4")
            .is_none());
        previews.set_origin("https://x:8080".into());
        // Sans agent : « en chargement », sans rien lancer.
        assert!(matches!(
            previews.meta(&ctx, "https://x:8080/files/ab/clip.mp4"),
            Some(EtatMeta::Chargement)
        ));
        assert!(previews
            .meta(&ctx, "https://ailleurs:8080/files/ab/clip.mp4")
            .is_none());
    }

    /// Une vidéo sans fiche se redemande toutes les trois secondes : le
    /// temps de la réponse, elle garde sa carte, au lieu de fondre en « vidéo… »
    /// et de faire sauter le fil.
    #[test]
    fn une_fiche_redemandee_garde_ce_qu_on_savait() {
        // Un serveur qui raccroche aussitôt : pas de fiche.
        let ecoute = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = ecoute.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for flux in ecoute.incoming() {
                drop(flux);
            }
        });
        let mut previews = Previews::default();
        let ctx = egui::Context::default();
        previews.set_origin(format!("https://127.0.0.1:{port}"));
        previews.set_agent(ureq::agent());
        let video = format!("https://127.0.0.1:{port}/files/ab/clip.mp4");
        let fiche = medias::url_meta(&video).unwrap();
        let attendre = |previews: &mut Previews| {
            let debut = Instant::now();
            while previews.metas_en_vol.contains(&fiche) {
                assert!(debut.elapsed() < Duration::from_secs(20), "pas de réponse");
                std::thread::sleep(Duration::from_millis(10));
                previews.mount(&ctx);
            }
        };

        assert!(matches!(previews.meta(&ctx, &video), Some(EtatMeta::Chargement)));
        attendre(&mut previews);
        assert!(matches!(previews.meta(&ctx, &video), Some(EtatMeta::Absente)));

        // Trois secondes plus tard : redemandée, et toujours « absente ».
        previews.metas.get_mut(&fiche).unwrap().1 -= RELANCE_META * 2;
        assert!(matches!(previews.meta(&ctx, &video), Some(EtatMeta::Absente)));
        assert!(previews.metas_en_vol.contains(&fiche));
        assert!(matches!(previews.meta(&ctx, &video), Some(EtatMeta::Absente)));
        attendre(&mut previews);
        assert!(matches!(previews.meta(&ctx, &video), Some(EtatMeta::Absente)));
    }

    /// Les fiches de vidéos ne s'accumulent pas : au-delà du plafond, les
    /// plus vieilles partent, celle qu'on attend reste.
    #[test]
    fn les_fiches_de_videos_restent_en_nombre_borne() {
        let mut previews = Previews::default();
        let debut = Instant::now();
        for k in 0..METAS_MAX + 10 {
            previews.metas.insert(format!("fiche-{k}"), (EtatMeta::Absente, debut + Duration::from_millis(k as u64)));
        }
        previews.metas_en_vol.insert("fiche-0".into());
        previews.tenir_les_metas();
        assert_eq!(previews.metas.len(), METAS_MAX);
        assert!(previews.metas.contains_key("fiche-0"), "attendue : gardée");
        assert!(!previews.metas.contains_key("fiche-1"));
        assert!(!previews.metas.contains_key("fiche-10"));
        assert!(previews.metas.contains_key("fiche-11"));
        assert!(previews.metas.contains_key(&format!("fiche-{}", METAS_MAX + 9)));
    }

    /// Un GIF de deux images (2×2 px), écrit à la main : assez pour prouver
    /// que l'animation est reconnue et que les durées sont lues.
    #[test]
    fn an_animated_gif_yields_its_frames() {
        let mut gif = Vec::new();
        {
            let mut enc = gif_encoder(&mut gif);
            for couleur in [[255u8, 0, 0, 255], [0, 0, 255, 255]] {
                let pixels = couleur.repeat(4);
                let tampon = image::RgbaImage::from_raw(2, 2, pixels).unwrap();
                let frame = image::Frame::from_parts(
                    tampon,
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(200, 1),
                );
                enc.encode_frame(frame).unwrap();
            }
        }
        match decoder(&gif, None) {
            Some(Decodee::Animee(images)) => {
                assert_eq!(images.len(), 2);
                assert!((images[0].1 - 0.2).abs() < 1e-3);
                assert_eq!(images[0].0.pixels[0], egui::Color32::from_rgb(255, 0, 0));
                assert_eq!(images[1].0.pixels[0], egui::Color32::from_rgb(0, 0, 255));
            }
            _ => panic!("animation attendue"),
        }
    }

    fn gif_encoder(sortie: &mut Vec<u8>) -> image::codecs::gif::GifEncoder<&mut Vec<u8>> {
        let mut enc = image::codecs::gif::GifEncoder::new(sortie);
        enc.set_repeat(image::codecs::gif::Repeat::Infinite)
            .unwrap();
        enc
    }

    #[test]
    fn the_animation_clock_wraps_around() {
        let ctx = egui::Context::default();
        let img = |c: egui::Color32| egui::ColorImage::new([1, 1], vec![c]);
        let a = ctx.load_texture("a", img(egui::Color32::RED), egui::TextureOptions::LINEAR);
        let b = ctx.load_texture("b", img(egui::Color32::BLUE), egui::TextureOptions::LINEAR);
        let anim = Animation {
            images: vec![(a.clone(), 0.5), (b.clone(), 0.25)],
            total: 0.75,
        };
        assert_eq!(anim.image_a(0.1).id(), a.id());
        assert_eq!(anim.image_a(0.6).id(), b.id());
        assert_eq!(anim.image_a(0.8).id(), a.id());
    }
}
