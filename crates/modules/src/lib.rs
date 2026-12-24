//! Le catalogue des modules : la liste, signée, des programmes qu'un
//! ki-chat sait installer en un clic — RustDesk d'abord, ki-studio ensuite
//! (PLAN.md, « Le gestionnaire de modules »).
//!
//! Un texte, dans l'esprit du manifeste des mises à jour :
//!
//! ```text
//! ki-chat-modules 1
//! serie 7
//!
//! # RustDesk 1.5.3, sorti le 9 novembre
//! module rustdesk
//! plateforme windows
//! version 1.5.3
//! url https://github.com/rustdesk/rustdesk/releases/download/1.5.3/rustdesk-1.5.3-x86_64.exe
//! taille 26233712
//! sha256 523ba0efbf62a21739961b62c7daaffb44d3da86139c546b364fd4e1333ed249
//! ```
//!
//! Trois lecteurs, un seul code : le signeur refuse de signer un catalogue
//! mal formé, le serveur refuse d'en garder un mal signé ou plus ancien que
//! le sien, et le client refuse d'installer quoi que ce soit qui n'y est
//! pas, à l'octet près.
//!
//! # Ce que la signature garantit, et ce qu'elle ne garantit pas
//!
//! Signé par la clé des releases (la même que celle des mises à jour de
//! ki-chat), le catalogue lie un module, une plateforme et une version à une
//! adresse, une taille et une empreinte SHA-256. L'adresse peut être celle
//! de la release officielle du programme : c'est l'empreinte qui fait foi,
//! pas l'hébergeur. Un GitHub compromis peut remplacer le fichier, pas faire
//! accepter le remplaçant.
//!
//! La `serie` ne fait que monter : le serveur refuse une série qui ne
//! dépasse pas la sienne, le client une série plus basse que la dernière
//! vue. Personne ne peut donc resservir un vieux catalogue, signé et
//! authentique, qui pointerait vers une version vulnérable.
//!
//! # Domaines séparés
//!
//! La première ligne est exigée telle quelle, et ce n'est jamais celle d'un
//! manifeste de mise à jour (`ki-chat-maj 1`) : sans cela, un exécutable
//! RustDesk signé dans un catalogue, qui commence lui aussi par `MZ`,
//! pourrait passer pour un nouveau `ki-chat.exe` — ou l'inverse.
//!
//! La liste des jeux du groupe ([`jeux`]) suit les mêmes règles, avec sa
//! propre première ligne et sa propre clé.

pub mod jeux;

use sha2::Digest as _;

/// La cryptographie du catalogue, pour qui doit nommer une clé (le serveur,
/// le client, leurs tests) sans dépendre lui-même d'`ed25519-dalek` : la
/// même version, à coup sûr.
pub use ed25519_dalek;

/// La première ligne d'un catalogue, exigée à l'octet près.
pub const ENTETE: &str = "ki-chat-modules 1";

/// Un catalogue tient en quelques blocs. Au-delà, ce n'en est pas un — et
/// le serveur le transporte dans son accueil, qui a sa propre borne.
pub const MAX_OCTETS: usize = 16 * 1024;

/// Le plus gros fichier qu'un module peut annoncer. RustDesk pèse 26 Mo ;
/// ki-studio, avec ses moteurs, quelques centaines.
pub const MAX_TAILLE: u64 = 512 * 1024 * 1024;

/// La clé publique des releases, la même que celle des mises à jour
/// (`RELEASE_PUBKEY_HEX` de client-gui, `CLE_RELEASES_HEX` de ki-core) : une
/// seule clé signe tout ce que ki-chat installe.
pub const CLE_RELEASES_HEX: &str = "a739c476c6515dcb7937489e39753349ba2d878822565352ea8bd2328ba0e345";

/// Une clé d'essai, pour les builds de développement seulement : avec elle,
/// un serveur et un client de test acceptent un catalogue signé par une clé
/// jetable, sans jamais approcher la vraie. Un build de release l'ignore.
pub const VARIABLE_CLE_ESSAI: &str = "KI_CLE_MODULES_ESSAI";

/// Un programme, pour une plateforme, dans une version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entree {
    /// L'identifiant du module (`rustdesk`) : ce que le client connaît.
    pub module: String,
    /// `windows`, `macos`, `linux`.
    pub plateforme: String,
    pub version: String,
    /// D'où le télécharger, en HTTPS.
    pub url: String,
    /// Sa taille exacte, en octets : le téléchargement s'arrête net au-delà.
    pub taille: u64,
    /// Son empreinte, en hexadécimal minuscule.
    pub sha256: String,
}

/// Un catalogue lu, et vérifié s'il vient de [`verifier`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalogue {
    pub serie: u64,
    pub entrees: Vec<Entree>,
}

impl Catalogue {
    /// Ce que le catalogue propose de ce module pour cette plateforme.
    pub fn entree(&self, module: &str, plateforme: &str) -> Option<&Entree> {
        self.entrees.iter().find(|e| e.module == module && e.plateforme == plateforme)
    }

    /// Une ligne pour un journal : « série 7 : rustdesk 1.5.3 (windows) ».
    pub fn resume(&self) -> String {
        let entrees: Vec<String> =
            self.entrees.iter().map(|e| format!("{} {} ({})", e.module, e.version, e.plateforme)).collect();
        if entrees.is_empty() {
            format!("série {} : aucun module", self.serie)
        } else {
            format!("série {} : {}", self.serie, entrees.join(", "))
        }
    }
}

/// Jusqu'où la lecture est exigeante.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lecture {
    /// Le signeur : une clé inconnue est une faute de frappe, et un
    /// catalogue signé avec une faute de frappe ne se corrige plus.
    Stricte,
    /// Le serveur et le client : une clé inconnue vient d'un catalogue plus
    /// récent qu'eux, et s'ignore. Les clés connues, elles, restent
    /// vérifiées comme en lecture stricte.
    Souple,
}

/// Lit un catalogue. Ne vérifie **pas** sa signature : voir [`verifier`].
pub fn lire(texte: &str, lecture: Lecture) -> Result<Catalogue, String> {
    if texte.len() > MAX_OCTETS {
        return Err(format!("catalogue de {} octets, au-delà de {MAX_OCTETS}", texte.len()));
    }
    let mut lignes = texte.lines().enumerate();
    match lignes.next() {
        Some((_, premiere)) if premiere == ENTETE => {}
        _ => return Err(format!("ce n'est pas un catalogue de modules (première ligne attendue : « {ENTETE} »)")),
    }
    let mut serie = None;
    let mut entrees: Vec<Entree> = Vec::new();
    let mut bloc: Option<Bloc> = None;
    for (index, ligne) in lignes {
        let numero = index + 1;
        if ligne.trim().is_empty() {
            if let Some(fini) = bloc.take() {
                entrees.push(fini.fermer()?);
            }
            continue;
        }
        if ligne.starts_with('#') {
            continue;
        }
        let (cle, valeur) = ligne
            .split_once(' ')
            .ok_or_else(|| format!("ligne {numero} : « clé valeur » attendu, lu « {ligne} »"))?;
        // Toute valeur connue tient en un mot ; une clé inconnue, venue
        // d'un catalogue plus récent, peut avoir les siennes.
        if CLES.contains(&cle) && (valeur.is_empty() || valeur.chars().any(char::is_whitespace)) {
            return Err(format!("ligne {numero} : la valeur de « {cle} » doit tenir en un mot"));
        }
        match cle {
            "module" => {
                if let Some(fini) = bloc.take() {
                    entrees.push(fini.fermer()?);
                }
                identifiant(valeur, 32).map_err(|e| format!("ligne {numero} : module {e}"))?;
                bloc = Some(Bloc::new(valeur, numero));
            }
            "serie" => {
                if bloc.is_some() || !entrees.is_empty() {
                    return Err(format!("ligne {numero} : la série se donne en tête, avant le premier module"));
                }
                if serie.is_some() {
                    return Err(format!("ligne {numero} : série donnée deux fois"));
                }
                serie = Some(nombre(valeur).map_err(|e| format!("ligne {numero} : série {e}"))?);
            }
            _ => match bloc.as_mut() {
                Some(b) => b.poser(cle, valeur, numero, lecture)?,
                None if lecture == Lecture::Stricte => {
                    return Err(format!("ligne {numero} : « {cle} » inconnu en tête du catalogue"));
                }
                None => {}
            },
        }
    }
    if let Some(fini) = bloc.take() {
        entrees.push(fini.fermer()?);
    }
    let serie = serie.ok_or("catalogue sans série")?;
    for (i, e) in entrees.iter().enumerate() {
        if entrees[..i].iter().any(|avant| avant.module == e.module && avant.plateforme == e.plateforme) {
            return Err(format!("{} pour {} figure deux fois", e.module, e.plateforme));
        }
    }
    Ok(Catalogue { serie, entrees })
}

/// Vérifie la signature d'un catalogue, puis le lit (en lecture souple).
///
/// La signature d'abord : rien de ce qui n'est pas signé n'est interprété.
/// Puis la première ligne : une signature valide sur un manifeste de mise à
/// jour ne fait pas un catalogue.
pub fn verifier(cle: &ed25519_dalek::VerifyingKey, texte: &[u8], signature: &[u8]) -> Result<Catalogue, String> {
    if texte.len() > MAX_OCTETS {
        return Err(format!("catalogue de {} octets, au-delà de {MAX_OCTETS}", texte.len()));
    }
    let signature = lire_signature(signature)?;
    cle.verify_strict(texte, &signature).map_err(|_| "signature du catalogue invalide".to_string())?;
    let texte = std::str::from_utf8(texte).map_err(|_| "catalogue illisible (UTF-8 attendu)".to_string())?;
    lire(texte, Lecture::Souple)
}

/// La clé qui signe les catalogues : celle des releases. Un build de
/// développement accepte à la place une clé d'essai
/// ([`VARIABLE_CLE_ESSAI`]), pour les essais de bout en bout.
pub fn cle_des_releases() -> Result<ed25519_dalek::VerifyingKey, String> {
    #[cfg(debug_assertions)]
    if let Some(essai) = std::env::var(VARIABLE_CLE_ESSAI).ok().filter(|v| !v.trim().is_empty()) {
        return cle_depuis_hex(essai.trim());
    }
    cle_depuis_hex(CLE_RELEASES_HEX)
}

/// Une clé publique Ed25519, en hexadécimal.
pub fn cle_depuis_hex(hex: &str) -> Result<ed25519_dalek::VerifyingKey, String> {
    let octets: [u8; 32] = decoder_hex(hex)
        .and_then(|o| o.try_into().ok())
        .ok_or_else(|| "clé publique illisible (64 caractères hexadécimaux attendus)".to_string())?;
    ed25519_dalek::VerifyingKey::from_bytes(&octets).map_err(|_| "clé publique invalide".to_string())
}

/// Une signature, brute (64 octets) ou en hexadécimal — le format qu'écrit
/// le signeur.
pub fn lire_signature(brut: &[u8]) -> Result<ed25519_dalek::Signature, String> {
    if let Ok(octets) = <[u8; 64]>::try_from(brut) {
        return Ok(ed25519_dalek::Signature::from_bytes(&octets));
    }
    let octets: [u8; 64] = std::str::from_utf8(brut)
        .ok()
        .and_then(|t| decoder_hex(t.trim()))
        .and_then(|o| o.try_into().ok())
        .ok_or_else(|| format!("signature de {} octets, ni brute ni hexadécimale", brut.len()))?;
    Ok(ed25519_dalek::Signature::from_bytes(&octets))
}

/// L'empreinte SHA-256 d'un contenu, en hexadécimal minuscule : la forme
/// qu'elle a dans le catalogue.
pub fn empreinte(octets: &[u8]) -> String {
    en_hex(&sha2::Sha256::digest(octets))
}

/// Des octets en hexadécimal minuscule.
pub fn en_hex(octets: &[u8]) -> String {
    octets.iter().map(|b| format!("{b:02x}")).collect()
}

fn decoder_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) || !hex.is_ascii() {
        return None;
    }
    (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok()).collect()
}

/// Les clés que cette version connaît.
const CLES: [&str; 7] = ["serie", "module", "plateforme", "version", "url", "taille", "sha256"];

/// Un bloc en cours de lecture : ce qui commence à `module`.
struct Bloc {
    module: String,
    ligne: usize,
    plateforme: Option<String>,
    version: Option<String>,
    url: Option<String>,
    taille: Option<u64>,
    sha256: Option<String>,
}

impl Bloc {
    fn new(module: &str, ligne: usize) -> Self {
        Self { module: module.to_string(), ligne, plateforme: None, version: None, url: None, taille: None, sha256: None }
    }

    fn poser(&mut self, cle: &str, valeur: &str, numero: usize, lecture: Lecture) -> Result<(), String> {
        let deja = |present: bool| -> Result<(), String> {
            if present {
                Err(format!("ligne {numero} : « {cle} » donné deux fois pour le même module"))
            } else {
                Ok(())
            }
        };
        let faute = |e: String| format!("ligne {numero} : {cle} {e}");
        match cle {
            "plateforme" => {
                deja(self.plateforme.is_some())?;
                identifiant(valeur, 16).map_err(faute)?;
                self.plateforme = Some(valeur.to_string());
            }
            "version" => {
                deja(self.version.is_some())?;
                version(valeur).map_err(faute)?;
                self.version = Some(valeur.to_string());
            }
            "url" => {
                deja(self.url.is_some())?;
                adresse(valeur).map_err(faute)?;
                self.url = Some(valeur.to_string());
            }
            "taille" => {
                deja(self.taille.is_some())?;
                let taille = nombre(valeur).map_err(faute)?;
                if taille == 0 || taille > MAX_TAILLE {
                    return Err(faute(format!("hors bornes (1 à {MAX_TAILLE} octets)")));
                }
                self.taille = Some(taille);
            }
            "sha256" => {
                deja(self.sha256.is_some())?;
                if valeur.len() != 64 || !valeur.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                    return Err(faute("attendu : 64 caractères hexadécimaux minuscules".into()));
                }
                self.sha256 = Some(valeur.to_string());
            }
            _ if lecture == Lecture::Stricte => {
                return Err(format!("ligne {numero} : « {cle} » inconnu"));
            }
            _ => {}
        }
        Ok(())
    }

    fn fermer(self) -> Result<Entree, String> {
        let manque = |cle: &str| format!("module {} (ligne {}) : « {cle} » manque", self.module, self.ligne);
        Ok(Entree {
            plateforme: self.plateforme.clone().ok_or_else(|| manque("plateforme"))?,
            version: self.version.clone().ok_or_else(|| manque("version"))?,
            url: self.url.clone().ok_or_else(|| manque("url"))?,
            taille: self.taille.ok_or_else(|| manque("taille"))?,
            sha256: self.sha256.clone().ok_or_else(|| manque("sha256"))?,
            module: self.module,
        })
    }
}

/// Un nom (de fichier, de dossier) que l'on accepte de créer, venu
/// d'ailleurs. Ni ce que Windows interdit, ni ce qu'il lirait autrement qu'il
/// n'est écrit : un nom de périphérique, un point ou un espace final qu'il
/// efface. En ASCII, sans séparateur : un nom, jamais un chemin.
pub fn nom_de_fichier_sur(nom: &str) -> bool {
    // « NUL », mais aussi « nul.txt » et « nul .txt ».
    let base = nom.split('.').next().unwrap_or("").trim_end().to_ascii_lowercase();
    let numerote = |prefixe: &str| base.strip_prefix(prefixe).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    !nom.is_empty()
        && nom != "."
        && nom != ".."
        && !nom.ends_with(['.', ' '])
        && !["con", "prn", "aux", "nul"].contains(&base.as_str())
        && !numerote("com")
        && !numerote("lpt")
        && nom.chars().all(|c| (c.is_ascii_graphic() || c == ' ') && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
}

/// Un identifiant : minuscules, chiffres et tirets, une lettre d'abord. Il
/// finit en nom de dossier chez chacun : rien qui sorte du dossier prévu.
fn identifiant(valeur: &str, max: usize) -> Result<(), String> {
    let bon = !valeur.is_empty()
        && valeur.len() <= max
        && valeur.starts_with(|c: char| c.is_ascii_lowercase())
        && valeur.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if bon {
        Ok(())
    } else {
        Err(format!("« {valeur} » : minuscules, chiffres et tirets, {max} au plus, une lettre d'abord"))
    }
}

/// Une version : chiffres, lettres, points, `+` et `-`, un chiffre d'abord.
/// Elle aussi finit en nom de dossier.
fn version(valeur: &str) -> Result<(), String> {
    let bon = valeur.len() <= 32
        && valeur.starts_with(|c: char| c.is_ascii_digit())
        && valeur.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'))
        && !valeur.contains("..");
    if bon {
        Ok(())
    } else {
        Err(format!("« {valeur} » : un chiffre d'abord, puis chiffres, lettres, points, + et -"))
    }
}

/// Une adresse HTTPS, sans espace ni caractère de contrôle.
fn adresse(valeur: &str) -> Result<(), String> {
    let hote = valeur.strip_prefix("https://").ok_or("doit commencer par https://")?;
    if hote.is_empty() || hote.starts_with('/') {
        return Err("sans hôte".into());
    }
    if valeur.len() > 512 || !valeur.chars().all(|c| c.is_ascii_graphic()) {
        return Err("trop longue, ou avec des caractères hors ASCII".into());
    }
    Ok(())
}

/// Un entier positif écrit en chiffres seuls.
fn nombre(valeur: &str) -> Result<u64, String> {
    if valeur.is_empty() || !valeur.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("« {valeur} » : un nombre en chiffres attendu"));
    }
    valeur.parse().map_err(|_| format!("« {valeur} » : trop grand"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::Signer as _;

    const EXE: &str = "523ba0efbf62a21739961b62c7daaffb44d3da86139c546b364fd4e1333ed249";

    fn bloc(module: &str, plateforme: &str, version: &str) -> String {
        format!(
            "module {module}\nplateforme {plateforme}\nversion {version}\n\
             url https://github.com/rustdesk/rustdesk/releases/download/{version}/rustdesk-{version}-x86_64.exe\n\
             taille 26233712\nsha256 {EXE}\n"
        )
    }

    fn catalogue(serie: u64, blocs: &[String]) -> String {
        format!("{ENTETE}\nserie {serie}\n\n{}", blocs.join("\n"))
    }

    fn cle() -> ed25519_dalek::SigningKey {
        ed25519_dalek::SigningKey::from_bytes(&[7; 32])
    }

    #[test]
    fn un_catalogue_bien_forme_se_lit() {
        let texte = catalogue(7, &[bloc("rustdesk", "windows", "1.5.3"), bloc("rustdesk", "macos", "1.5.3")]);
        let lu = lire(&texte, Lecture::Stricte).unwrap();
        assert_eq!(lu.serie, 7);
        assert_eq!(lu.entrees.len(), 2);
        let e = lu.entree("rustdesk", "windows").unwrap();
        assert_eq!(e.version, "1.5.3");
        assert_eq!(e.taille, 26_233_712);
        assert_eq!(e.sha256, EXE);
        assert_eq!(lu.resume(), "série 7 : rustdesk 1.5.3 (windows), rustdesk 1.5.3 (macos)");
    }

    /// Les commentaires, les fins de ligne de Windows, et deux blocs collés
    /// sans ligne vide entre eux.
    #[test]
    fn commentaires_crlf_et_blocs_colles() {
        let texte = format!(
            "{ENTETE}\r\n# le catalogue de test\r\nserie 3\r\n# RustDesk\r\n{}{}",
            bloc("rustdesk", "windows", "1.5.3").replace('\n', "\r\n"),
            bloc("ki-studio", "windows", "0.4.0"),
        );
        let lu = lire(&texte, Lecture::Stricte).unwrap();
        assert_eq!(lu.entrees.len(), 2);
        assert_eq!(lu.entree("ki-studio", "windows").unwrap().version, "0.4.0");
    }

    #[test]
    fn un_catalogue_vide_de_modules_est_permis() {
        // C'est ainsi qu'on retire tous les modules : une série plus haute,
        // sans bloc.
        let lu = lire(&format!("{ENTETE}\nserie 9\n"), Lecture::Stricte).unwrap();
        assert!(lu.entrees.is_empty());
        assert_eq!(lu.resume(), "série 9 : aucun module");
    }

    #[test]
    fn les_fautes_de_forme_sont_refusees() {
        let bon = bloc("rustdesk", "windows", "1.5.3");
        let refuse = |texte: String| assert!(lire(&texte, Lecture::Souple).is_err(), "accepté : {texte}");
        // Pas d'en-tête, ou celui d'un manifeste de mise à jour.
        refuse(format!("serie 1\n\n{bon}"));
        refuse(format!("ki-chat-maj 1\nserie 1\n\n{bon}"));
        refuse(format!("{ENTETE} \nserie 1\n\n{bon}"));
        // Sans série, série deux fois, série après un module, série en lettres.
        refuse(format!("{ENTETE}\n\n{bon}"));
        refuse(format!("{ENTETE}\nserie 1\nserie 2\n\n{bon}"));
        refuse(format!("{ENTETE}\n{bon}\nserie 1\n"));
        refuse(format!("{ENTETE}\nserie sept\n\n{bon}"));
        refuse(format!("{ENTETE}\nserie -1\n\n{bon}"));
        // Une clé manquante, une clé en double.
        refuse(catalogue(1, &[bon.replace("taille 26233712\n", "")]));
        refuse(catalogue(1, &[format!("{bon}version 1.5.4\n")]));
        // Le même module deux fois pour la même plateforme.
        refuse(catalogue(1, &[bon.clone(), bon.clone()]));
        // Des valeurs hors forme.
        refuse(catalogue(1, &[bon.replace("https://", "http://")]));
        refuse(catalogue(1, &[bon.replace("module rustdesk", "module ../rustdesk")]));
        refuse(catalogue(1, &[bon.replace("module rustdesk", "module RustDesk")]));
        refuse(catalogue(1, &[bon.replace("version 1.5.3", "version ..")]));
        refuse(catalogue(1, &[bon.replace("version 1.5.3", "version 1.5.3/..")]));
        refuse(catalogue(1, &[bon.replace(EXE, &EXE.to_uppercase())]));
        refuse(catalogue(1, &[bon.replace(EXE, &EXE[..63])]));
        refuse(catalogue(1, &[bon.replace("taille 26233712", "taille 0")]));
        refuse(catalogue(1, &[bon.replace("taille 26233712", &format!("taille {}", MAX_TAILLE + 1))]));
        refuse(catalogue(1, &[bon.replace("plateforme windows", "plateforme windows 64")]));
        // Trop gros.
        refuse(format!("{ENTETE}\nserie 1\n#{}\n", "x".repeat(MAX_OCTETS)));
    }

    /// Une clé inconnue : faute de frappe pour le signeur, nouveauté pour
    /// les autres.
    #[test]
    fn une_cle_inconnue_ne_passe_qu_en_lecture_souple() {
        let texte = catalogue(1, &[format!("{}arguments --portable\n", bloc("rustdesk", "windows", "1.5.3"))]);
        assert!(lire(&texte, Lecture::Stricte).is_err());
        assert_eq!(lire(&texte, Lecture::Souple).unwrap().entrees.len(), 1);
        let en_tete = format!("{ENTETE}\nserie 1\nnom Les modules du groupe\n");
        assert!(lire(&en_tete, Lecture::Stricte).is_err());
        assert!(lire(&en_tete, Lecture::Souple).is_ok());
    }

    #[test]
    fn un_catalogue_signe_passe_une_alteration_non() {
        let texte = catalogue(7, &[bloc("rustdesk", "windows", "1.5.3")]);
        let signature = cle().sign(texte.as_bytes());
        let publique = cle().verifying_key();
        let hex = en_hex(&signature.to_bytes());
        assert_eq!(verifier(&publique, texte.as_bytes(), hex.as_bytes()).unwrap().serie, 7);
        assert!(verifier(&publique, texte.as_bytes(), &signature.to_bytes()).is_ok());
        // Un octet changé : l'empreinte du fichier, ici.
        let altere = texte.replace("523ba0ef", "523ba0ee");
        assert!(verifier(&publique, altere.as_bytes(), hex.as_bytes()).is_err());
        // Une autre clé ne signe pas pour nous.
        let intrus = ed25519_dalek::SigningKey::from_bytes(&[9; 32]).sign(texte.as_bytes());
        assert!(verifier(&publique, texte.as_bytes(), &intrus.to_bytes()).is_err());
        // Une signature mal formée.
        assert!(verifier(&publique, texte.as_bytes(), b"pas une signature").is_err());
    }

    /// Le manifeste d'une mise à jour, bien signé, n'est pas un catalogue :
    /// l'exécutable qu'il annonce ne s'installe pas comme un module.
    #[test]
    fn un_manifeste_de_mise_a_jour_signe_n_est_pas_un_catalogue() {
        let manifeste = format!("ki-chat-maj 1\nplateforme windows\nversion 0.2.2\nsha256 {EXE}\n");
        let signature = cle().sign(manifeste.as_bytes());
        let lu = verifier(&cle().verifying_key(), manifeste.as_bytes(), &signature.to_bytes());
        assert!(lu.unwrap_err().contains("pas un catalogue"));
    }

    #[test]
    fn la_cle_des_releases_se_lit() {
        // Sans clé d'essai dans l'environnement, c'est la vraie.
        if std::env::var_os(VARIABLE_CLE_ESSAI).is_none() {
            assert_eq!(en_hex(cle_des_releases().unwrap().as_bytes()), CLE_RELEASES_HEX);
        }
        assert!(cle_depuis_hex("abcd").is_err());
    }

    #[test]
    fn l_empreinte_est_en_hexadecimal_minuscule() {
        assert_eq!(empreinte(b"ki-chat"), "216ea5d2c5aad9b8df30ca48251f99b8cbe839931061be17f444adc9e0439f13");
    }
}
