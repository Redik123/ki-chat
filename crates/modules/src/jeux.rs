//! La liste des jeux du groupe : ce que montre la page « Jeux » de ki-chat.
//!
//! Un seul fichier, `jeux.txt`, que le client va lire à une adresse gravée
//! dans son code. Ajouter un jeu ou le mettre à jour, c'est publier une liste
//! de plus : jamais un nouveau ki-chat, qui ne connaît aucun jeu d'avance.
//!
//! ```text
//! ki-chat-jeux 1
//! serie 3
//!
//! jeu moulins
//! nom Les Moulins
//! phrase Fais tourner la roue avant les autres.
//! description Un paragraphe par ligne, six au plus.
//! version 2026.12.24
//! plateforme windows
//! joueurs 1 4
//! salon oui
//! programme Les Moulins.exe
//! url https://exemple.org/moulins-2026.12.24.zip
//! taille 41234567
//! sha256 523ba0efbf62a21739961b62c7daaffb44d3da86139c546b364fd4e1333ed249
//! image https://exemple.org/moulins.png 183004 8f43…
//! nouveaute Ce qui change dans cette version, huit lignes au plus.
//!
//! signature <Ed25519 de tous les octets qui précèdent cette ligne>
//! ```
//!
//! Ici, avec le catalogue des modules, parce que ce sont les mêmes règles
//! pour les mêmes choses : un identifiant, une version, une adresse, une
//! empreinte. Rien d'autre n'est commun. La première ligne n'est pas la même,
//! et surtout **la clé non plus** : celle des jeux ne signe que des jeux. Si
//! elle fuit, elle ne permet pas de publier un faux ki-chat ; et la clé des
//! releases, qui ne quitte pas GitHub, n'a pas à servir pour un jeu.
//!
//! La signature est dans le fichier : deux fichiers pourraient arriver
//! dépareillés, l'un à jour et l'autre encore dans un cache.
//!
//! # Ce qui vient plus tard
//!
//! Une clé inconnue s'ignore, un jeu que cette version ne comprend pas aussi,
//! sans cacher les autres. Un changement que les anciens clients ne doivent
//! pas ignorer demande une nouvelle première ligne (`ki-chat-jeux 2`) : ils
//! disent alors de mettre ki-chat à jour. La ligne `signature`, elle, reste
//! ce qu'elle est — on la vérifie avant de lire quoi que ce soit.

use ed25519_dalek::{Signer as _, SigningKey, VerifyingKey};

use crate::{adresse, cle_depuis_hex, en_hex, identifiant, lire_signature, nom_de_fichier_sur, nombre, Lecture};

/// La première ligne d'une liste.
pub const ENTETE: &str = "ki-chat-jeux 1";
/// Ce que toute version de la liste a en tête, avant son numéro.
const FAMILLE: &str = "ki-chat-jeux ";
/// Une liste tient dans cette taille, signature comprise.
pub const MAX_OCTETS: usize = 64 * 1024;
pub const MAX_JEUX: usize = 60;
/// L'archive d'un jeu.
pub const MAX_TAILLE: u64 = 512 * 1024 * 1024;
/// L'image d'un jeu : un PNG.
pub const MAX_IMAGE: u64 = 2 * 1024 * 1024;
pub const MAX_IMAGE_PX: [u32; 2] = [1280, 720];
/// Les places d'une partie de salon ; plus de joueurs, le serveur refuserait.
pub const MAX_JOUEURS: u8 = 16;

const MAX_NOM: usize = 40;
const MAX_PHRASE: usize = 140;
const MAX_PARAGRAPHE: usize = 600;
const MAX_DESCRIPTION: usize = 6;
const MAX_NOUVEAUTE: usize = 200;
const MAX_NOUVEAUTES: usize = 8;
const MAX_PROGRAMME: usize = 80;

/// La clé publique des jeux. La privée est chez le propriétaire, jamais ici ni
/// sur GitHub (`ki-signer --creer-cle-jeux`, voir deploy/JEUX.md). Vide, la page
/// « Jeux » dirait que la liste n'est pas encore ouverte, et ki-chat ne
/// demanderait rien à personne.
pub const CLE_JEUX_HEX: &str = "6136123781daeeaa28620c424b6a82691db84d2528fe9c754f97e6226773f5c8";

/// Une clé d'essai, pour les builds de développement seulement, comme
/// [`crate::VARIABLE_CLE_ESSAI`]. Avec elle, et avec elle seulement, une
/// adresse peut aussi être `http://127.0.0.1:…` : un essai sur une seule
/// machine, sans certificat et sans Internet.
pub const VARIABLE_CLE_ESSAI: &str = "KI_CLE_JEUX_ESSAI";

/// Un jeu, pour une plateforme, dans une version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Jeu {
    /// Son identifiant : un nom de dossier chez chacun, et ce que le serveur
    /// fait circuler quand une partie s'ouvre.
    pub id: String,
    pub nom: String,
    /// Une ligne sous son nom.
    pub phrase: String,
    /// Ses paragraphes, pour sa fiche.
    pub description: Vec<String>,
    pub version: String,
    pub plateforme: String,
    /// De combien à combien on y joue.
    pub joueurs: (u8, u8),
    /// Il se joue avec ceux du salon vocal.
    pub salon: bool,
    /// Le programme à lancer, à la racine de l'archive.
    pub programme: String,
    pub url: String,
    pub taille: u64,
    pub sha256: String,
    pub image: Option<Image>,
    /// Ce qui change dans cette version.
    pub nouveautes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub url: String,
    pub taille: u64,
    pub sha256: String,
}

/// Une liste lue, et vérifiée si elle vient de [`verifier`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Liste {
    pub serie: u64,
    pub jeux: Vec<Jeu>,
    /// Les jeux laissés de côté en lecture souple, et pourquoi — pour le
    /// journal.
    pub ignores: Vec<String>,
}

impl Liste {
    pub fn jeu(&self, id: &str, plateforme: &str) -> Option<&Jeu> {
        self.jeux.iter().find(|j| j.id == id && j.plateforme == plateforme)
    }

    /// Une ligne pour un journal : « série 3 : moulins 2026.12.24 (windows) ».
    pub fn resume(&self) -> String {
        if self.jeux.is_empty() {
            return format!("série {} : aucun jeu", self.serie);
        }
        let jeux: Vec<String> = self.jeux.iter().map(|j| format!("{} {} ({})", j.id, j.version, j.plateforme)).collect();
        format!("série {} : {}", self.serie, jeux.join(", "))
    }
}

impl Jeu {
    /// Une liste qui ne contient que ce jeu, sans signature : ce que le client
    /// garde à côté d'un jeu installé, pour savoir le lancer hors ligne, ou
    /// une fois retiré de la liste. [`lire`] la relit.
    pub fn fiche(&self) -> String {
        let mut t = format!("{ENTETE}\nserie 0\n\njeu {}\nnom {}\nphrase {}\n", self.id, self.nom, self.phrase);
        let mut ligne = |cle: &str, valeur: &str| {
            t.push_str(cle);
            t.push(' ');
            t.push_str(valeur);
            t.push('\n');
        };
        for d in &self.description {
            ligne("description", d);
        }
        ligne("version", &self.version);
        ligne("plateforme", &self.plateforme);
        ligne("joueurs", &format!("{} {}", self.joueurs.0, self.joueurs.1));
        ligne("salon", if self.salon { "oui" } else { "non" });
        ligne("programme", &self.programme);
        ligne("url", &self.url);
        ligne("taille", &self.taille.to_string());
        ligne("sha256", &self.sha256);
        if let Some(i) = &self.image {
            ligne("image", &format!("{} {} {}", i.url, i.taille, i.sha256));
        }
        for n in &self.nouveautes {
            ligne("nouveaute", n);
        }
        t
    }
}

/// Une version de jeu : ce que `ki_protocol::version_de_jeux_valide` admet
/// aussi (le serveur la compare d'un joueur à l'autre), un chiffre d'abord, et
/// qui fait un nom de dossier.
pub fn version_valide(v: &str) -> bool {
    v.len() <= 32
        && v.starts_with(|c: char| c.is_ascii_digit())
        && v.ends_with(|c: char| c.is_ascii_alphanumeric())
        && v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        && !v.contains("..")
}

/// Lit une liste, sans sa ligne de signature. Ne vérifie rien de celle-ci :
/// voir [`verifier`].
///
/// En lecture stricte (le signeur), la moindre faute est une erreur. En
/// lecture souple, un jeu mal décrit est laissé de côté : il vient sans doute
/// d'une liste plus récente, et les autres n'y sont pour rien.
pub fn lire(texte: &str, lecture: Lecture) -> Result<Liste, String> {
    if texte.len() > MAX_OCTETS {
        return Err(format!("liste de {} octets, au-delà de {MAX_OCTETS}", texte.len()));
    }
    let mut lignes = texte.lines().enumerate();
    match lignes.next().map(|(_, l)| l) {
        Some(ENTETE) => {}
        Some(l) if l.strip_prefix(FAMILLE).and_then(|n| nombre(n).ok()).is_some_and(|n| n > 1) => {
            return Err("cette liste demande un ki-chat plus récent : mets ki-chat à jour".into());
        }
        _ => return Err(format!("ce n'est pas une liste de jeux (première ligne attendue : « {ENTETE} »)")),
    }
    let mut serie = None;
    let mut blocs: Vec<Bloc> = Vec::new();
    // Une ligne vide ferme le jeu en cours, comme le jeu suivant.
    let mut ouvert = false;
    for (index, ligne) in lignes {
        let numero = index + 1;
        if ligne.trim().is_empty() {
            ouvert = false;
            continue;
        }
        if ligne.starts_with('#') {
            continue;
        }
        let (cle, valeur) = ligne.split_once(' ').unwrap_or((ligne, ""));
        let valeur = valeur.trim();
        match cle {
            "jeu" => {
                blocs.push(Bloc::new(valeur, numero));
                ouvert = true;
                if blocs.len() > MAX_JEUX {
                    return Err(format!("plus de {MAX_JEUX} jeux"));
                }
            }
            "serie" if blocs.is_empty() => {
                if serie.is_some() {
                    return Err(format!("ligne {numero} : série donnée deux fois"));
                }
                serie = Some(nombre(valeur).map_err(|e| format!("ligne {numero} : série {e}"))?);
            }
            "signature" if lecture == Lecture::Stricte => {
                return Err(format!("ligne {numero} : cette liste est déjà signée ; donne celle d'avant la signature"));
            }
            _ => match blocs.last_mut().filter(|_| ouvert) {
                Some(b) => b.poser(cle, valeur, numero, lecture),
                None if lecture == Lecture::Stricte => {
                    return Err(format!("ligne {numero} : « {cle} » hors d'un jeu"));
                }
                None => {}
            },
        }
    }
    let serie = serie.ok_or("liste sans série")?;
    let (mut jeux, mut ignores) = (Vec::<Jeu>::new(), Vec::new());
    for bloc in blocs {
        let lu = bloc.fermer().and_then(|j| {
            if jeux.iter().any(|d| d.id == j.id && d.plateforme == j.plateforme) {
                return Err(format!("{} pour {} figure deux fois", j.id, j.plateforme));
            }
            Ok(j)
        });
        match lu {
            Ok(j) => jeux.push(j),
            Err(e) if lecture == Lecture::Stricte => return Err(e),
            Err(e) => ignores.push(e),
        }
    }
    Ok(Liste { serie, jeux, ignores })
}

/// Sépare ce qui est signé de la dernière ligne, `signature <hexadécimal>`.
fn separer(octets: &[u8]) -> Result<(&[u8], ed25519_dalek::Signature), String> {
    let fin = octets.iter().rposition(|b| !b.is_ascii_whitespace()).map_or(0, |i| i + 1);
    let debut = octets[..fin].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let signature = octets[debut..fin].strip_prefix(b"signature ").ok_or("liste sans signature")?;
    Ok((&octets[..debut], lire_signature(signature)?))
}

/// Vérifie la signature d'une liste, puis la lit (en lecture souple). Rien de
/// ce qui n'est pas signé n'est interprété.
pub fn verifier(cle: &VerifyingKey, octets: &[u8]) -> Result<Liste, String> {
    if octets.len() > MAX_OCTETS {
        return Err(format!("liste de {} octets, au-delà de {MAX_OCTETS}", octets.len()));
    }
    let (corps, signature) = separer(octets)?;
    cle.verify_strict(corps, &signature).map_err(|_| "signature de la liste invalide".to_string())?;
    let texte = std::str::from_utf8(corps).map_err(|_| "liste illisible (UTF-8 attendu)".to_string())?;
    lire(texte, Lecture::Souple)
}

/// Signe une liste, si elle est sans faute : rend le fichier à publier.
///
/// Les fins de ligne sont ramenées à celles d'Unix. Un éditeur de Windows
/// écrit les siennes, et git les change en route selon son réglage : la
/// signature porterait alors sur d'autres octets que ceux publiés.
pub fn signer(texte: &str, cle: &SigningKey) -> Result<String, String> {
    let texte = texte.strip_prefix('\u{feff}').unwrap_or(texte).replace("\r\n", "\n");
    lire(&texte, Lecture::Stricte)?;
    let corps = format!("{}\n\n", texte.trim_end());
    let signee = format!("{corps}signature {}\n", en_hex(&cle.sign(corps.as_bytes()).to_bytes()));
    // Relue comme le fera un client : on ne publie rien que l'on n'ait vu
    // passer par là.
    verifier(&cle.verifying_key(), signee.as_bytes())?;
    Ok(signee)
}

/// La clé publique qui vérifie la liste, ou rien si elle n'existe pas encore.
/// Un build de développement accepte une clé d'essai
/// ([`VARIABLE_CLE_ESSAI`]).
pub fn cle_des_jeux() -> Result<Option<VerifyingKey>, String> {
    if let Some(essai) = cle_d_essai() {
        return cle_depuis_hex(&essai).map(Some);
    }
    if CLE_JEUX_HEX.is_empty() {
        return Ok(None);
    }
    cle_depuis_hex(CLE_JEUX_HEX).map(Some)
}

fn cle_d_essai() -> Option<String> {
    #[cfg(debug_assertions)]
    {
        std::env::var(VARIABLE_CLE_ESSAI).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    }
    #[cfg(not(debug_assertions))]
    {
        None
    }
}

/// `http://127.0.0.1:port/…` : cette machine, et elle seule.
pub fn adresse_locale(valeur: &str) -> bool {
    valeur.strip_prefix("http://127.0.0.1:").is_some_and(|reste| {
        let port = reste.split('/').next().unwrap_or("");
        !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
    })
}

/// Une adresse où télécharger : en HTTPS, sauf pour un essai.
fn source(valeur: &str) -> Result<(), String> {
    if cle_d_essai().is_some() && adresse_locale(valeur) && valeur.chars().all(|c| c.is_ascii_graphic()) {
        return Ok(());
    }
    adresse(valeur)
}

/// Un texte à montrer : sur une ligne, borné, et sans caractère qui ne se voit
/// pas ou qui retourne le sens de lecture.
fn phrase(valeur: &str, max: usize) -> Result<(), String> {
    if valeur.is_empty() {
        return Err("est vide".into());
    }
    let n = valeur.chars().count();
    if n > max {
        return Err(format!("trop long ({n} caractères, {max} au plus)"));
    }
    let interdit = |c: char| {
        c.is_control() || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    if valeur.chars().any(interdit) {
        return Err("contient un caractère invisible".into());
    }
    Ok(())
}

/// Un jeu en cours de lecture. La première faute est gardée : c'est en le
/// fermant qu'on sait si elle emporte la liste, ou ce jeu seul.
struct Bloc {
    ligne: usize,
    faute: Option<String>,
    id: String,
    nom: Option<String>,
    phrase: Option<String>,
    description: Vec<String>,
    version: Option<String>,
    plateforme: Option<String>,
    joueurs: Option<(u8, u8)>,
    salon: Option<bool>,
    programme: Option<String>,
    url: Option<String>,
    taille: Option<u64>,
    sha256: Option<String>,
    image: Option<Image>,
    nouveautes: Vec<String>,
}

impl Bloc {
    fn new(id: &str, ligne: usize) -> Self {
        let mauvais = identifiant(id, 32).err().or_else(|| (!nom_de_fichier_sur(id)).then(|| "réservé par Windows".to_string()));
        Self {
            ligne,
            faute: mauvais.map(|e| format!("ligne {ligne} : jeu {e}")),
            id: id.to_string(),
            nom: None,
            phrase: None,
            description: Vec::new(),
            version: None,
            plateforme: None,
            joueurs: None,
            salon: None,
            programme: None,
            url: None,
            taille: None,
            sha256: None,
            image: None,
            nouveautes: Vec::new(),
        }
    }

    fn poser(&mut self, cle: &str, valeur: &str, numero: usize, lecture: Lecture) {
        if self.faute.is_some() {
            return;
        }
        if let Err(e) = self.poser_ou_dire(cle, valeur, lecture) {
            self.faute = Some(format!("ligne {numero} : {cle} {e}"));
        }
    }

    fn poser_ou_dire(&mut self, cle: &str, valeur: &str, lecture: Lecture) -> Result<(), String> {
        /// Une clé qui ne se donne qu'une fois.
        fn une<T>(place: &mut Option<T>, valeur: T) -> Result<(), String> {
            if place.is_some() {
                return Err("est donné deux fois pour le même jeu".into());
            }
            *place = Some(valeur);
            Ok(())
        }
        match cle {
            "nom" => {
                phrase(valeur, MAX_NOM)?;
                une(&mut self.nom, valeur.to_string())
            }
            "phrase" => {
                phrase(valeur, MAX_PHRASE)?;
                une(&mut self.phrase, valeur.to_string())
            }
            "description" => plusieurs(&mut self.description, valeur, MAX_PARAGRAPHE, MAX_DESCRIPTION),
            "nouveaute" => plusieurs(&mut self.nouveautes, valeur, MAX_NOUVEAUTE, MAX_NOUVEAUTES),
            "version" => {
                if !version_valide(valeur) {
                    return Err(format!("« {valeur} » : un chiffre d'abord, puis chiffres, lettres, points et -"));
                }
                une(&mut self.version, valeur.to_string())
            }
            "plateforme" => {
                identifiant(valeur, 16)?;
                une(&mut self.plateforme, valeur.to_string())
            }
            "joueurs" => {
                let lu = valeur.split_once(' ').and_then(|(a, b)| Some((a.parse::<u8>().ok()?, b.parse::<u8>().ok()?)));
                let (min, max) = lu.ok_or("attend deux nombres, comme « 1 4 »")?;
                if min == 0 || min > max || max > MAX_JOUEURS {
                    return Err(format!("de 1 à {MAX_JOUEURS}, le plus petit d'abord"));
                }
                une(&mut self.joueurs, (min, max))
            }
            "salon" => {
                let oui = match valeur {
                    "oui" => true,
                    "non" => false,
                    _ => return Err("attend « oui » ou « non »".into()),
                };
                une(&mut self.salon, oui)
            }
            "programme" => {
                // Pas de tiret en tête : rien qui ressemble à une option.
                let bon = valeur.len() <= MAX_PROGRAMME
                    && nom_de_fichier_sur(valeur)
                    && !valeur.starts_with(['-', '.'])
                    && valeur.len() > 4;
                if !bon {
                    return Err(format!("« {valeur} » n'est pas un nom de programme à la racine de l'archive"));
                }
                une(&mut self.programme, valeur.to_string())
            }
            "url" => {
                source(valeur)?;
                une(&mut self.url, valeur.to_string())
            }
            "taille" => une(&mut self.taille, taille(valeur, MAX_TAILLE)?),
            "sha256" => {
                empreinte_valide(valeur)?;
                une(&mut self.sha256, valeur.to_string())
            }
            "image" => {
                let mots: Vec<&str> = valeur.split(' ').collect();
                let [url, poids, sha256] = mots[..] else {
                    return Err("attend une adresse, une taille et une empreinte".into());
                };
                source(url)?;
                empreinte_valide(sha256)?;
                let image = Image { url: url.to_string(), taille: taille(poids, MAX_IMAGE)?, sha256: sha256.to_string() };
                une(&mut self.image, image)
            }
            _ if lecture == Lecture::Stricte => Err("est inconnu".into()),
            _ => Ok(()),
        }
    }

    fn fermer(self) -> Result<Jeu, String> {
        if let Some(faute) = self.faute {
            return Err(faute);
        }
        let (id, ligne) = (self.id, self.ligne);
        let manque = |cle: &str| format!("jeu {id} (ligne {ligne}) : « {cle} » manque");
        let plateforme = self.plateforme.ok_or_else(|| manque("plateforme"))?;
        let programme = self.programme.ok_or_else(|| manque("programme"))?;
        if plateforme == "windows" && !programme.to_ascii_lowercase().ends_with(".exe") {
            return Err(format!("jeu {id} (ligne {ligne}) : le programme d'un jeu Windows finit par .exe"));
        }
        let joueurs = self.joueurs.ok_or_else(|| manque("joueurs"))?;
        let salon = self.salon.ok_or_else(|| manque("salon"))?;
        if salon && joueurs.1 < 2 {
            return Err(format!("jeu {id} (ligne {ligne}) : à un seul joueur, il ne se joue pas avec le salon"));
        }
        Ok(Jeu {
            nom: self.nom.ok_or_else(|| manque("nom"))?,
            phrase: self.phrase.ok_or_else(|| manque("phrase"))?,
            description: self.description,
            version: self.version.ok_or_else(|| manque("version"))?,
            plateforme,
            joueurs,
            salon,
            programme,
            url: self.url.ok_or_else(|| manque("url"))?,
            taille: self.taille.ok_or_else(|| manque("taille"))?,
            sha256: self.sha256.ok_or_else(|| manque("sha256"))?,
            image: self.image,
            nouveautes: self.nouveautes,
            id,
        })
    }
}

/// Une clé qui se répète, une ligne à la fois.
fn plusieurs(place: &mut Vec<String>, valeur: &str, max: usize, lignes: usize) -> Result<(), String> {
    phrase(valeur, max)?;
    if place.len() == lignes {
        return Err(format!("plus de {lignes} lignes"));
    }
    place.push(valeur.to_string());
    Ok(())
}

fn taille(valeur: &str, max: u64) -> Result<u64, String> {
    let taille = nombre(valeur)?;
    if taille == 0 || taille > max {
        return Err(format!("hors bornes (1 à {max} octets)"));
    }
    Ok(taille)
}

fn empreinte_valide(valeur: &str) -> Result<(), String> {
    if valeur.len() != 64 || !valeur.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err("attend 64 caractères hexadécimaux minuscules".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "523ba0efbf62a21739961b62c7daaffb44d3da86139c546b364fd4e1333ed249";

    fn bloc(id: &str) -> String {
        format!(
            "jeu {id}\nnom Les Moulins d'été\nphrase Fais tourner la roue.\ndescription Un.\ndescription Deux.\n\
             version 2026.12.24\nplateforme windows\njoueurs 1 4\nsalon oui\nprogramme Les Moulins.exe\n\
             url https://exemple.org/{id}.zip\ntaille 4123\nsha256 {SHA}\nimage https://exemple.org/{id}.png 99 {SHA}\n\
             nouveaute La roue tourne.\n"
        )
    }

    fn liste(serie: u64, blocs: &[String]) -> String {
        format!("{ENTETE}\nserie {serie}\n\n{}", blocs.join("\n"))
    }

    fn cle() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }

    #[test]
    fn une_liste_bien_formee_se_lit() {
        let lue = lire(&liste(3, &[bloc("moulins"), bloc("trois-tours")]), Lecture::Stricte).unwrap();
        assert_eq!((lue.serie, lue.jeux.len()), (3, 2));
        let j = lue.jeu("moulins", "windows").unwrap();
        assert_eq!((j.nom.as_str(), j.programme.as_str(), j.joueurs, j.salon), ("Les Moulins d'été", "Les Moulins.exe", (1, 4), true));
        assert_eq!((j.description.len(), j.nouveautes.len(), j.image.as_ref().unwrap().taille), (2, 1, 99));
        assert_eq!(lue.resume(), "série 3 : moulins 2026.12.24 (windows), trois-tours 2026.12.24 (windows)");
        assert!(lue.jeu("moulins", "macos").is_none());
        // Une liste sans jeu retire tout.
        assert_eq!(lire(&liste(4, &[]), Lecture::Stricte).unwrap().resume(), "série 4 : aucun jeu");
        // Commentaires, fins de ligne de Windows, blocs collés.
        let collee = format!("{ENTETE}\n# essai\nserie 3\n{}{}", bloc("a"), bloc("b")).replace('\n', "\r\n");
        assert_eq!(lire(&collee, Lecture::Stricte).unwrap().jeux.len(), 2);
    }

    /// Ce que le client garde à côté d'un jeu installé redit tout.
    #[test]
    fn une_fiche_redonne_le_jeu() {
        let mut j = lire(&liste(3, &[bloc("moulins")]), Lecture::Stricte).unwrap().jeux.remove(0);
        for _ in 0..2 {
            let relue = lire(&j.fiche(), Lecture::Stricte).unwrap();
            assert_eq!(relue.jeux, [j.clone()]);
            j = Jeu { image: None, nouveautes: vec![], description: vec![], salon: false, ..j };
        }
    }

    #[test]
    fn les_fautes_sont_refusees_au_signeur() {
        let bon = bloc("moulins");
        let refuse = |texte: String| assert!(lire(&texte, Lecture::Stricte).is_err(), "accepté : {texte}");
        for (de, vers) in [
            ("jeu moulins", "jeu Moulins"),
            ("jeu moulins", "jeu ../moulins"),
            ("jeu moulins", "jeu con"),
            ("jeu moulins", "jeu"),
            ("nom Les Moulins d'été", "nom"),
            ("nom Les Moulins d'été", "nom L\u{202e}es"),
            ("nom Les Moulins d'été", "nom Un nom qui n'en finit pas de ne pas finir, vraiment"),
            ("version 2026.12.24", "version ../1"),
            ("version 2026.12.24", "version 1+2"),
            ("version 2026.12.24", "version 1."),
            ("joueurs 1 4", "joueurs 4"),
            ("joueurs 1 4", "joueurs 0 4"),
            ("joueurs 1 4", "joueurs 4 1"),
            ("joueurs 1 4", "joueurs 1 17"),
            ("joueurs 1 4", "joueurs 1 1"),
            ("salon oui", "salon peut-être"),
            ("programme Les Moulins.exe", "programme Les Moulins"),
            ("programme Les Moulins.exe", "programme bin/Moulins.exe"),
            ("programme Les Moulins.exe", "programme ..\\Moulins.exe"),
            ("programme Les Moulins.exe", "programme C:Moulins.exe"),
            ("programme Les Moulins.exe", "programme --aide.exe"),
            ("programme Les Moulins.exe", "programme .exe"),
            ("programme Les Moulins.exe", "programme nul.exe"),
            ("url https://", "url http://"),
            ("url https://exemple.org", "url http://127.0.0.1:80"),
            ("taille 4123", "taille 0"),
            ("taille 4123", "taille 536870913"),
            ("sha256 523b", "sha256 523B"),
            (" 99 ", " 2097153 "),
            (" 99 ", " "),
            ("salon oui\n", ""),
            ("salon oui\n", "salon oui\nsalon oui\n"),
            ("salon oui\n", "salon oui\nsalom oui\n"),
            ("salon oui\n", "salon oui\n\nnouveaute hors du jeu\n"),
        ] {
            let texte = bon.replacen(de, vers, 1);
            assert_ne!(texte, bon, "{de}");
            refuse(liste(1, &[texte]));
        }
        refuse(liste(1, &[format!("{bon}{}", "description x\n".repeat(5))]));
        refuse(liste(1, &[format!("{bon}{}", "nouveaute x\n".repeat(8))]));
        refuse(liste(1, &[bon.clone(), bon.clone()]));
        refuse(liste(1, &(0..=MAX_JEUX).map(|n| bloc(&format!("j{n}"))).collect::<Vec<_>>()));
        refuse(format!("{ENTETE}\n\n{bon}"));
        refuse(format!("{ENTETE}\nserie 1\nserie 2\n\n{bon}"));
        refuse(format!("{}\nserie 1\n\n{bon}", crate::ENTETE));
        refuse(format!("{ENTETE}\nserie 1\n#{}\n", "x".repeat(MAX_OCTETS)));
    }

    /// Chez le client, un jeu qu'il ne comprend pas n'emporte pas les autres,
    /// et une clé de plus ne gêne personne.
    #[test]
    fn un_jeu_incompris_ne_cache_pas_les_autres() {
        let drole = bloc("drole").replace("salon oui", "salon a-moitie");
        let neuf = format!("{}manette conseillee\n", bloc("neuf"));
        let lue = lire(&liste(5, &[bloc("moulins"), drole, neuf, bloc("moulins")]), Lecture::Souple).unwrap();
        assert_eq!(lue.jeux.iter().map(|j| j.id.as_str()).collect::<Vec<_>>(), ["moulins", "neuf"]);
        assert_eq!(lue.ignores.len(), 2);
        // Une liste d'un autre format, elle, se dit.
        let e = lire("ki-chat-jeux 2\nserie 9\n", Lecture::Souple).unwrap_err();
        assert!(e.contains("mets ki-chat à jour"), "{e}");
    }

    #[test]
    fn une_liste_signee_passe_une_alteration_non() {
        let texte = liste(7, &[bloc("moulins")]);
        let signee = signer(&texte, &cle()).unwrap();
        let publique = cle().verifying_key();
        let verifie = |t: &str| verifier(&publique, t.as_bytes());
        assert_eq!(verifie(&signee).unwrap().serie, 7);
        // Les blancs d'après la signature n'y changent rien ; tout le reste, si.
        assert!(verifie(&format!("{signee}\n\n")).is_ok());
        assert!(verifie(signee.trim_end()).is_ok());
        for autre in [
            signee.replace("taille 4123", "taille 4124"),
            signee.replace("serie 7", "serie 8"),
            signee.replace("\n\nsignature", "\nsignature"),
            format!("\n{signee}"),
            format!("{signee}nom Autre\n"),
            texte.clone(),
            String::new(),
            "signature ab".into(),
        ] {
            assert!(verifie(&autre).is_err(), "{autre}");
        }
        assert!(verifier(&SigningKey::from_bytes(&[8; 32]).verifying_key(), signee.as_bytes()).is_err());
        // Écrite sous Windows, elle se signe avec les fins de ligne d'Unix.
        assert_eq!(signer(&format!("\u{feff}{}", texte.replace('\n', "\r\n")), &cle()).unwrap(), signee);
        // On ne signe ni une faute, ni deux fois.
        assert!(signer(&texte.replace("salon oui", "salon ?"), &cle()).is_err());
        assert!(signer(&signee, &cle()).unwrap_err().contains("déjà signée"));
    }

    /// Un catalogue de modules et une liste de jeux, signés par la même clé,
    /// ne se prennent pas l'un pour l'autre.
    #[test]
    fn les_deux_listes_ne_se_confondent_pas() {
        let corps = format!("{}\nserie 9\n\n", crate::ENTETE);
        let deguisee = format!("{corps}signature {}\n", en_hex(&cle().sign(corps.as_bytes()).to_bytes()));
        assert!(verifier(&cle().verifying_key(), deguisee.as_bytes()).unwrap_err().contains("pas une liste de jeux"));
        let jeux = liste(1, &[]);
        let sig = cle().sign(jeux.as_bytes()).to_bytes();
        assert!(crate::verifier(&cle().verifying_key(), jeux.as_bytes(), &sig).is_err());
    }

    #[test]
    fn la_cle_gravee_se_lit_si_elle_existe() {
        if std::env::var_os(VARIABLE_CLE_ESSAI).is_none() {
            assert_eq!(cle_des_jeux().unwrap().is_some(), !CLE_JEUX_HEX.is_empty());
        }
        assert_ne!(CLE_JEUX_HEX, crate::CLE_RELEASES_HEX, "une clé à part, c'est tout l'intérêt");
    }

    #[test]
    fn une_adresse_locale_est_cette_machine() {
        assert!(adresse_locale("http://127.0.0.1:8080/jeux.txt"));
        for non in ["http://127.0.0.1/x", "http://127.0.0.1:80@exemple.org/", "http://127.0.0.10:80/", "https://127.0.0.1:80/", "http://127.0.0.1:/"] {
            assert!(!adresse_locale(non), "{non}");
        }
    }
}
