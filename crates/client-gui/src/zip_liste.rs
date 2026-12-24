//! Ce qu'une archive ZIP contient, sans la décompresser ni même la
//! télécharger en entier.
//!
//! Le sommaire d'un ZIP est à sa fin : le « répertoire central » donne, pour
//! chaque fichier, son nom et ses tailles, et un petit enregistrement tout au
//! bout (EOCD) dit où ce répertoire commence. Il suffit donc de lire la fin
//! du fichier — le serveur sert des tranches (`Range`) — pour montrer ce
//! qu'il y a dedans. Rien n'est extrait : on montre, on n'ouvre pas.
//!
//! Deux exceptions, pour ce qu'une liste signée annonce et que l'on vient de
//! vérifier contre elle : [`extraire`] déballe à plat, en mémoire, le petit
//! paquet d'un pilote ; [`extraire_arbre`] déballe avec ses dossiers, de
//! disque à disque, un jeu qui peut peser des centaines de Mo. Toutes deux
//! sous plafonds, et sans croire l'archive sur parole.
//!
//! Les archives de plus de 4 Go ou de plus de 65 535 fichiers (ZIP64) sont
//! comprises, tant que leurs enregistrements tiennent dans la fin lue.

/// Ce qu'il faut lire de la fin d'un fichier pour trouver son EOCD : ses
/// 22 octets, et un commentaire de 65 535 octets au plus.
pub(crate) const FIN_A_LIRE: u64 = 22 + 65_535;

/// Au-delà, le répertoire central n'est pas lu : un sommaire de 16 Mo, c'est
/// des centaines de milliers de fichiers.
pub(crate) const REPERTOIRE_MAX: u64 = 16 * 1024 * 1024;

/// Au-delà, on n'en montre pas plus.
pub(crate) const ENTREES_MAX: usize = 5_000;

const SIG_EOCD: u32 = 0x0605_4b50;
const SIG_LOCATEUR_64: u32 = 0x0706_4b50;
const SIG_EOCD_64: u32 = 0x0606_4b50;
const SIG_ENTREE: u32 = 0x0201_4b50;
const SIG_LOCALE: u32 = 0x0403_4b50;

/// Les plafonds d'une archive que l'on déballe : le paquet d'un pilote,
/// c'est quelques dizaines de fichiers et quelques Mo.
const EXTRAIT_FICHIERS_MAX: usize = 200;
const EXTRAIT_OCTETS_MAX: u64 = 64 * 1024 * 1024;

/// Où est le répertoire central, et combien il a d'entrées.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Repertoire {
    pub(crate) debut: u64,
    pub(crate) taille: u64,
    pub(crate) entrees: u64,
}

/// Un fichier de l'archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entree {
    pub(crate) nom: String,
    /// Une fois décompressé.
    pub(crate) taille: u64,
    pub(crate) compresse: u64,
    pub(crate) dossier: bool,
    /// Protégé par un mot de passe.
    pub(crate) chiffre: bool,
}

impl Entree {
    /// Un programme, ou de quoi en lancer un : à ne pas ouvrir sans savoir
    /// d'où il vient.
    pub(crate) fn executable(&self) -> bool {
        const EXTENSIONS: [&str; 16] =
            ["exe", "msi", "bat", "cmd", "ps1", "vbs", "vbe", "js", "jse", "wsf", "scr", "com", "lnk", "hta", "reg", "dll"];
        let nom = self.nom.to_lowercase();
        nom.rsplit_once('.').is_some_and(|(_, ext)| EXTENSIONS.contains(&ext))
    }
}

fn u16_a(octets: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(octets.get(i..i + 2)?.try_into().ok()?))
}

fn u32_a(octets: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(octets.get(i..i + 4)?.try_into().ok()?))
}

fn u64_a(octets: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(octets.get(i..i + 8)?.try_into().ok()?))
}

/// Où est l'EOCD dans `fin`, les derniers octets d'une archive. C'est le
/// dernier : on le cherche depuis la fin, en vérifiant que son commentaire
/// mène pile au bout — une signature peut traîner dans un commentaire.
fn position_eocd(fin: &[u8]) -> Option<usize> {
    (0..=fin.len().checked_sub(22)?)
        .rev()
        .find(|&i| u32_a(fin, i) == Some(SIG_EOCD) && u16_a(fin, i + 20).is_some_and(|n| i + 22 + n as usize == fin.len()))
}

/// Trouve le répertoire central dans `fin`, les derniers octets d'un fichier
/// de `total` octets.
pub(crate) fn repertoire(fin: &[u8], total: u64) -> Result<Repertoire, String> {
    let pas_un_zip = || "ce n'est pas une archive ZIP lisible".to_string();
    let ou = position_eocd(fin).ok_or_else(pas_un_zip)?;
    let mut rep = Repertoire {
        debut: u32_a(fin, ou + 16).ok_or_else(pas_un_zip)? as u64,
        taille: u32_a(fin, ou + 12).ok_or_else(pas_un_zip)? as u64,
        entrees: u16_a(fin, ou + 10).ok_or_else(pas_un_zip)? as u64,
    };
    // ZIP64 : les champs trop petits valent leur maximum, et les vraies
    // valeurs sont dans un enregistrement plus haut, que désigne un
    // localisateur posé juste avant l'EOCD.
    if rep.debut == 0xFFFF_FFFF || rep.taille == 0xFFFF_FFFF || rep.entrees == 0xFFFF {
        let loc = ou.checked_sub(20).filter(|&l| u32_a(fin, l) == Some(SIG_LOCATEUR_64)).ok_or_else(pas_un_zip)?;
        let absolu = u64_a(fin, loc + 8).ok_or_else(pas_un_zip)?;
        // Sa place dans `fin`, qui commence à `total - fin.len()`.
        let depart = total.checked_sub(fin.len() as u64).ok_or_else(pas_un_zip)?;
        let i = absolu.checked_sub(depart).filter(|i| (*i as usize) < fin.len()).ok_or_else(|| {
            "le sommaire de cette archive est trop loin de sa fin pour être lu".to_string()
        })? as usize;
        if u32_a(fin, i) != Some(SIG_EOCD_64) {
            return Err(pas_un_zip());
        }
        rep = Repertoire {
            entrees: u64_a(fin, i + 32).ok_or_else(pas_un_zip)?,
            taille: u64_a(fin, i + 40).ok_or_else(pas_un_zip)?,
            debut: u64_a(fin, i + 48).ok_or_else(pas_un_zip)?,
        };
    }
    if rep.debut.checked_add(rep.taille).is_none_or(|f| f > total) {
        return Err(pas_un_zip());
    }
    Ok(rep)
}

/// Lit les entrées d'un répertoire central — au plus [`ENTREES_MAX`].
pub(crate) fn entrees(repertoire: &[u8]) -> Result<Vec<Entree>, String> {
    let abime = || "le sommaire de cette archive est abîmé".to_string();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 46 <= repertoire.len() && out.len() < ENTREES_MAX {
        if u32_a(repertoire, i) != Some(SIG_ENTREE) {
            return Err(abime());
        }
        let drapeaux = u16_a(repertoire, i + 8).ok_or_else(abime)?;
        let mut compresse = u32_a(repertoire, i + 20).ok_or_else(abime)? as u64;
        let mut taille = u32_a(repertoire, i + 24).ok_or_else(abime)? as u64;
        let n_nom = u16_a(repertoire, i + 28).ok_or_else(abime)? as usize;
        let n_extra = u16_a(repertoire, i + 30).ok_or_else(abime)? as usize;
        let n_comm = u16_a(repertoire, i + 32).ok_or_else(abime)? as usize;
        let nom = repertoire.get(i + 46..i + 46 + n_nom).ok_or_else(abime)?;
        let extra = repertoire.get(i + 46 + n_nom..i + 46 + n_nom + n_extra).ok_or_else(abime)?;
        // ZIP64 : les tailles trop grandes sont dans le champ « extra » 0x0001,
        // dans cet ordre, et seulement celles qui valent leur maximum.
        if taille == 0xFFFF_FFFF || compresse == 0xFFFF_FFFF {
            let mut j = 0;
            while j + 4 <= extra.len() {
                let (id, n) = (u16_a(extra, j).ok_or_else(abime)?, u16_a(extra, j + 2).ok_or_else(abime)? as usize);
                if id == 0x0001 {
                    let mut k = j + 4;
                    if taille == 0xFFFF_FFFF {
                        taille = u64_a(extra, k).ok_or_else(abime)?;
                        k += 8;
                    }
                    if compresse == 0xFFFF_FFFF {
                        compresse = u64_a(extra, k).ok_or_else(abime)?;
                    }
                    break;
                }
                j += 4 + n;
            }
        }
        // Bit 11 : le nom est en UTF-8. Sinon c'est la vieille page de code
        // des ZIP de Windows ; ses accents ne se liront pas toujours.
        let nom = String::from_utf8_lossy(nom).into_owned();
        out.push(Entree { dossier: nom.ends_with('/'), chiffre: drapeaux & 1 == 1, nom, taille, compresse });
        i += 46 + n_nom + n_extra + n_comm;
    }
    Ok(out)
}

/// Un nom de fichier que l'on accepte de poser : à plat, sans rien qui
/// sorte du dossier ni qui désigne un périphérique ou un flux de Windows.
fn nom_a_plat(nom: &str) -> bool {
    !nom.is_empty()
        && nom.len() <= 120
        && nom != "."
        && nom != ".."
        && !nom.ends_with(['.', ' '])
        && !["con", "prn", "aux", "nul"].contains(&nom.split('.').next().unwrap_or("").to_ascii_lowercase().as_str())
        && nom.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' ' | '(' | ')' | '+'))
}

/// Déballe dans `dest` une archive tenue en mémoire, et rend les noms posés.
///
/// Pour un paquet dont l'empreinte a déjà été vérifiée — et malgré ça sans
/// confiance : fichiers à plat seulement (un nom avec un dossier, `..` ou
/// un caractère douteux fait tout refuser), ni chiffrés ni ZIP64, stockés
/// ou compressés en « deflate », tailles et sommes de contrôle tenues,
/// nombre et poids plafonnés. Rien ne s'écrit avant que tout soit vérifié :
/// une archive refusée ne laisse aucun fichier.
pub(crate) fn extraire(archive: &[u8], dest: &std::path::Path) -> Result<Vec<String>, String> {
    use std::io::Read as _;
    let abime = || "cette archive est abîmée".to_string();
    let fin = &archive[archive.len().saturating_sub(FIN_A_LIRE as usize)..];
    let rep = repertoire(fin, archive.len() as u64)?;
    let central = archive.get(rep.debut as usize..(rep.debut + rep.taille) as usize).ok_or_else(abime)?;
    let (mut fichiers, mut total, mut i) = (Vec::<(String, Vec<u8>)>::new(), 0u64, 0usize);
    while i + 46 <= central.len() {
        if u32_a(central, i) != Some(SIG_ENTREE) {
            return Err(abime());
        }
        let drapeaux = u16_a(central, i + 8).ok_or_else(abime)?;
        let methode = u16_a(central, i + 10).ok_or_else(abime)?;
        let somme = u32_a(central, i + 16).ok_or_else(abime)?;
        let compresse = u32_a(central, i + 20).ok_or_else(abime)?;
        let taille = u32_a(central, i + 24).ok_or_else(abime)?;
        let n_nom = u16_a(central, i + 28).ok_or_else(abime)? as usize;
        let n_extra = u16_a(central, i + 30).ok_or_else(abime)? as usize;
        let n_comm = u16_a(central, i + 32).ok_or_else(abime)? as usize;
        let locale = u32_a(central, i + 42).ok_or_else(abime)?;
        let nom = central.get(i + 46..i + 46 + n_nom).ok_or_else(abime)?;
        let nom = std::str::from_utf8(nom).map_err(|_| abime())?.to_string();
        i += 46 + n_nom + n_extra + n_comm;

        // Windows ne distingue pas les majuscules : « A.txt » écraserait « a.txt ».
        if !nom_a_plat(&nom) || fichiers.iter().any(|(n, _)| n.eq_ignore_ascii_case(&nom)) {
            return Err(format!("un fichier de l'archive porte un nom refusé (« {nom} »)"));
        }
        if drapeaux & 1 == 1 || [compresse, taille, locale].contains(&0xFFFF_FFFF) || !matches!(methode, 0 | 8) {
            return Err(format!("« {nom} » est rangé d'une façon que ki-chat ne déballe pas"));
        }
        total += taille as u64;
        if fichiers.len() >= EXTRAIT_FICHIERS_MAX || total > EXTRAIT_OCTETS_MAX {
            return Err("cette archive est trop grosse pour être déballée ici".into());
        }
        // L'en-tête local : sa signature, puis son nom et son extra, de
        // longueurs propres ; les données suivent.
        let l = locale as usize;
        if u32_a(archive, l) != Some(SIG_LOCALE) {
            return Err(abime());
        }
        let depart = l + 30 + u16_a(archive, l + 26).ok_or_else(abime)? as usize + u16_a(archive, l + 28).ok_or_else(abime)? as usize;
        let donnees = archive.get(depart..depart + compresse as usize).ok_or_else(abime)?;
        let contenu = if methode == 0 {
            donnees.to_vec()
        } else {
            let mut sortie = Vec::with_capacity(taille as usize);
            flate2::read::DeflateDecoder::new(donnees)
                .take(taille as u64 + 1)
                .read_to_end(&mut sortie)
                .map_err(|_| abime())?;
            sortie
        };
        let mut crc = flate2::Crc::new();
        crc.update(&contenu);
        if contenu.len() != taille as usize || crc.sum() != somme {
            return Err(format!("« {nom} » ne correspond pas à ce que l'archive annonce"));
        }
        fichiers.push((nom, contenu));
    }
    if fichiers.len() as u64 != rep.entrees {
        return Err(abime());
    }
    for (nom, contenu) in &fichiers {
        std::fs::write(dest.join(nom), contenu).map_err(|e| format!("« {nom} » ne s'écrit pas : {e}"))?;
    }
    Ok(fichiers.into_iter().map(|(nom, _)| nom).collect())
}

// ---------------------------------------------------------------------
// Avec ses dossiers
// ---------------------------------------------------------------------

/// Les plafonds d'une archive déballée avec ses dossiers. Ses noms sont jugés
/// un morceau à la fois ([`ki_modules::nom_de_fichier_sur`]).
pub(crate) struct Bornes {
    /// Le poids de tous les fichiers, une fois déballés.
    pub(crate) octets: u64,
    pub(crate) fichiers: usize,
    /// Les dossiers qui se suivent au-dessus d'un fichier.
    pub(crate) profondeur: usize,
    /// La longueur d'un nom dans l'archive, dossiers compris.
    pub(crate) nom: usize,
}

/// Un fichier de l'archive, dont le nom et la place sont vérifiés.
struct ADeballer {
    nom: String,
    /// Où commence son en-tête local.
    locale: u64,
    compresse: u64,
    taille: u64,
    somme: u32,
    methode: u16,
}

/// Lit et vérifie tout le sommaire : ce qu'il faut créer, sans rien créer.
/// Rend les dossiers vides à part, eux n'ont pas de contenu.
fn sommaire_de_l_arbre(central: &[u8], rep: Repertoire, bornes: &Bornes) -> Result<(Vec<ADeballer>, Vec<String>), String> {
    use std::collections::HashSet;
    let abime = || "cette archive est abîmée".to_string();
    let refuse = |nom: &str| format!("un fichier de l'archive porte un nom refusé (« {} »)", nom.escape_debug());
    let (mut fichiers, mut dossiers, mut total, mut lus, mut i) = (Vec::new(), Vec::new(), 0u64, 0u64, 0usize);
    // Windows ne distingue pas les majuscules : « A.txt » et « a.txt » sont le
    // même fichier. On compare donc en minuscules, et un nom ne sert pas à la
    // fois de fichier et de dossier.
    let (mut pris, mut parents) = (HashSet::<String>::new(), HashSet::<String>::new());
    while i < central.len() {
        if u32_a(central, i) != Some(SIG_ENTREE) {
            return Err(abime());
        }
        let drapeaux = u16_a(central, i + 8).ok_or_else(abime)?;
        let methode = u16_a(central, i + 10).ok_or_else(abime)?;
        let somme = u32_a(central, i + 16).ok_or_else(abime)?;
        let compresse = u32_a(central, i + 20).ok_or_else(abime)?;
        let taille = u32_a(central, i + 24).ok_or_else(abime)?;
        let n_nom = u16_a(central, i + 28).ok_or_else(abime)? as usize;
        let n_extra = u16_a(central, i + 30).ok_or_else(abime)? as usize;
        let n_comm = u16_a(central, i + 32).ok_or_else(abime)? as usize;
        let disque = u16_a(central, i + 34).ok_or_else(abime)?;
        let attributs = u32_a(central, i + 38).ok_or_else(abime)?;
        let locale = u32_a(central, i + 42).ok_or_else(abime)?;
        let nom = central.get(i + 46..i + 46 + n_nom).ok_or_else(abime)?;
        let nom = std::str::from_utf8(nom).map_err(|_| abime())?;
        i += 46 + n_nom + n_extra + n_comm;
        lus += 1;

        // Le nom, et ses dossiers un par un.
        let (chemin, est_dossier) = match nom.strip_suffix('/') {
            Some(d) => (d, true),
            None => (nom, false),
        };
        let morceaux: Vec<&str> = chemin.split('/').collect();
        let profondeur = morceaux.len() - usize::from(!est_dossier);
        if nom.len() > bornes.nom || profondeur > bornes.profondeur || !morceaux.iter().all(|m| ki_modules::nom_de_fichier_sur(m)) {
            return Err(refuse(nom));
        }
        let cle = chemin.to_ascii_lowercase();
        for (fin, _) in cle.match_indices('/') {
            if pris.contains(&cle[..fin]) {
                return Err(refuse(nom));
            }
            parents.insert(cle[..fin].to_string());
        }

        // Ce qu'il est. Les 16 bits hauts des attributs portent la nature du
        // fichier quand l'archive vient d'Unix : un fichier, un dossier, ou
        // rien — un lien mènerait ailleurs. Drapeaux 0, 6 et 13 : chiffré ; 5 :
        // un correctif à appliquer.
        let nature = (attributs >> 16) & 0o170_000;
        let attendue = if est_dossier { 0o040_000 } else { 0o100_000 };
        if drapeaux & 0b0010_0000_0110_0001 != 0
            || [compresse, taille, locale].contains(&0xFFFF_FFFF)
            || disque != 0
            || !matches!(methode, 0 | 8)
            || (nature != 0 && nature != attendue)
        {
            return Err(format!("« {nom} » est rangé d'une façon que ki-chat ne déballe pas"));
        }
        if est_dossier {
            if taille != 0 || pris.contains(&cle) {
                return Err(refuse(nom));
            }
            parents.insert(cle);
            dossiers.push(chemin.to_string());
        } else {
            if parents.contains(&cle) || !pris.insert(cle) {
                return Err(refuse(nom));
            }
            total += u64::from(taille);
            fichiers.push(ADeballer {
                nom: chemin.to_string(),
                locale: u64::from(locale),
                compresse: u64::from(compresse),
                taille: u64::from(taille),
                somme,
                methode,
            });
        }
        if fichiers.len() > bornes.fichiers || dossiers.len() > bornes.fichiers || total > bornes.octets {
            return Err("cette archive est trop grosse pour être déballée ici".into());
        }
    }
    if lus != rep.entrees || fichiers.is_empty() {
        return Err(abime());
    }
    // Deux fichiers ne partagent pas les mêmes octets : c'est ainsi qu'une
    // petite archive en annonce d'énormes. L'en-tête local fait 30 octets et
    // son nom ; ce qui déborde sur le suivant se voit déjà ici.
    fichiers.sort_by_key(|f: &ADeballer| f.locale);
    let fin_de = |f: &ADeballer| f.locale + 30 + f.nom.len() as u64 + f.compresse;
    let bornees = fichiers.windows(2).all(|p| fin_de(&p[0]) <= p[1].locale);
    if !bornees || fichiers.last().is_some_and(|f| fin_de(f) > rep.debut) {
        return Err(abime());
    }
    Ok((fichiers, dossiers))
}

/// Déballe l'archive `archive` dans `dest`, un dossier qui ne doit pas encore
/// exister. Soit tout y est, soit `dest` n'existe pas.
///
/// Même méfiance que [`extraire`], pour une archive avec des dossiers : aucun
/// chemin absolu, ni `..`, ni `\`, ni lien, ni nom réservé de Windows ; pas
/// deux fois le même nom, même à la casse près ; ni chiffré ni ZIP64. Tout le
/// sommaire est jugé avant qu'un seul fichier ne soit créé. Le contenu passe
/// ensuite de disque à disque, par petits morceaux : ce qui dépasse la taille
/// annoncée s'arrête là, et la somme de contrôle est tenue.
///
/// `progression` reçoit les octets posés et le total.
pub(crate) fn extraire_arbre(
    archive: &std::path::Path,
    dest: &std::path::Path,
    bornes: &Bornes,
    progression: &dyn Fn(u64, u64),
) -> Result<(), String> {
    let mut source = std::fs::File::open(archive).map_err(|e| format!("l'archive ne s'ouvre pas : {e}"))?;
    let (fichiers, dossiers) = lire_le_sommaire(&mut source, bornes)?;
    std::fs::create_dir(dest).map_err(|e| format!("le dossier ne se crée pas : {e}"))?;
    let fait = deballer_dans(&mut source, &fichiers, &dossiers, dest, progression);
    if fait.is_err() {
        let _ = std::fs::remove_dir_all(dest);
    }
    fait
}

fn lire_le_sommaire(source: &mut std::fs::File, bornes: &Bornes) -> Result<(Vec<ADeballer>, Vec<String>), String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let illisible = |e: std::io::Error| format!("l'archive ne se lit pas : {e}");
    let total = source.metadata().map_err(illisible)?.len();
    let mut lire = |debut: u64, taille: u64| -> Result<Vec<u8>, String> {
        let mut octets = vec![0u8; taille as usize];
        source.seek(SeekFrom::Start(debut)).map_err(illisible)?;
        source.read_exact(&mut octets).map_err(illisible)?;
        Ok(octets)
    };
    let a_la_fin = total.min(FIN_A_LIRE);
    let fin = lire(total - a_la_fin, a_la_fin)?;
    let rep = repertoire(&fin, total)?;
    // Une archive ZIP64 le dit par des champs à leur maximum.
    let ou = position_eocd(&fin).ok_or("ce n'est pas une archive ZIP lisible")?;
    if u16_a(&fin, ou + 10) == Some(0xFFFF) || [12, 16].iter().any(|d| u32_a(&fin, ou + d) == Some(0xFFFF_FFFF)) {
        return Err("cette archive est rangée d'une façon que ki-chat ne déballe pas (ZIP64)".into());
    }
    if rep.taille > REPERTOIRE_MAX {
        return Err("cette archive est trop grosse pour être déballée ici".into());
    }
    sommaire_de_l_arbre(&lire(rep.debut, rep.taille)?, rep, bornes)
}

fn deballer_dans(
    source: &mut std::fs::File,
    fichiers: &[ADeballer],
    dossiers: &[String],
    dest: &std::path::Path,
    progression: &dyn Fn(u64, u64),
) -> Result<(), String> {
    use std::io::{BufReader, Read, Seek as _, SeekFrom, Write as _};
    let abime = || "cette archive est abîmée".to_string();
    let total = fichiers.iter().map(|f| f.taille).sum();
    let (mut pose, mut tampon) = (0u64, vec![0u8; 64 * 1024]);
    for d in dossiers {
        std::fs::create_dir_all(dest.join(d)).map_err(|e| format!("« {d} » ne se crée pas : {e}"))?;
    }
    for f in fichiers {
        // L'en-tête local redit ce que dit le sommaire. Un autre nom, une
        // autre méthode : l'archive ne montre pas la même chose à tous.
        let mut tete = [0u8; 30];
        source.seek(SeekFrom::Start(f.locale)).and_then(|_| source.read_exact(&mut tete)).map_err(|_| abime())?;
        let (n_nom, n_extra) = (u16_a(&tete, 26).ok_or_else(abime)?, u16_a(&tete, 28).ok_or_else(abime)?);
        let mut nom = vec![0u8; n_nom as usize];
        source.read_exact(&mut nom).map_err(|_| abime())?;
        if u32_a(&tete, 0) != Some(SIG_LOCALE) || u16_a(&tete, 8) != Some(f.methode) || nom != f.nom.as_bytes() {
            return Err(abime());
        }
        source.seek(SeekFrom::Current(i64::from(n_extra))).map_err(|_| abime())?;

        let chemin = dest.join(&f.nom);
        let ecriture = |e: std::io::Error| format!("« {} » ne s'écrit pas : {e}", f.nom);
        if let Some(parent) = chemin.parent() {
            std::fs::create_dir_all(parent).map_err(ecriture)?;
        }
        // `create_new` : quoi que Windows prenne pour le même nom (un nom
        // court « LONGNO~1 »), rien n'est écrit par-dessus un fichier posé.
        let mut sortie = std::fs::File::options().write(true).create_new(true).open(&chemin).map_err(ecriture)?;
        let brut = BufReader::with_capacity(64 * 1024, Read::by_ref(source).take(f.compresse));
        let mut contenu: Box<dyn Read> =
            if f.methode == 0 { Box::new(brut) } else { Box::new(flate2::bufread::DeflateDecoder::new(brut)) };
        let (mut crc, mut lus) = (flate2::Crc::new(), 0u64);
        loop {
            let n = contenu.read(&mut tampon).map_err(|_| abime())?;
            if n == 0 {
                break;
            }
            lus += n as u64;
            if lus > f.taille {
                break;
            }
            crc.update(&tampon[..n]);
            sortie.write_all(&tampon[..n]).map_err(ecriture)?;
            pose += n as u64;
            progression(pose, total);
        }
        if lus != f.taille || crc.sum() != f.somme {
            return Err(format!("« {} » ne correspond pas à ce que l'archive annonce", f.nom));
        }
    }
    Ok(())
}

/// De quoi fabriquer des archives dans les tests, ici et dans les modules qui
/// en déballent.
#[cfg(test)]
pub(crate) mod fabrique {
    use super::{SIG_ENTREE, SIG_EOCD, SIG_LOCALE};

    /// Un fichier à ranger. Ce que l'archive en dit se change après coup, un
    /// champ à la fois : c'est ainsi qu'on la piège.
    #[derive(Clone)]
    pub(crate) struct Piece {
        pub(crate) nom: String,
        /// Le nom de l'en-tête local, s'il doit différer.
        pub(crate) nom_local: Option<String>,
        pub(crate) contenu: Vec<u8>,
        pub(crate) deflate: bool,
        pub(crate) taille_dite: Option<u32>,
        pub(crate) somme_dite: Option<u32>,
        pub(crate) drapeaux: u16,
        pub(crate) attributs: u32,
        /// Range l'en-tête local à la place de celui du fichier précédent.
        pub(crate) superposee: bool,
    }

    pub(crate) fn piece(nom: &str, contenu: &[u8]) -> Piece {
        Piece {
            nom: nom.into(),
            nom_local: None,
            contenu: contenu.to_vec(),
            deflate: true,
            taille_dite: None,
            somme_dite: None,
            drapeaux: 0,
            attributs: 0,
            superposee: false,
        }
    }

    pub(crate) fn archive(pieces: &[Piece]) -> Vec<u8> {
        use std::io::Write as _;
        let (mut a, mut rep, mut derniere) = (Vec::new(), Vec::new(), 0u32);
        for p in pieces {
            let donnees = if p.deflate {
                let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                z.write_all(&p.contenu).unwrap();
                z.finish().unwrap()
            } else {
                p.contenu.clone()
            };
            let mut crc = flate2::Crc::new();
            crc.update(&p.contenu);
            let somme = p.somme_dite.unwrap_or_else(|| crc.sum());
            let taille = p.taille_dite.unwrap_or(p.contenu.len() as u32);
            let methode: u16 = if p.deflate { 8 } else { 0 };
            let locale = if p.superposee { derniere } else { a.len() as u32 };
            derniere = locale;
            let mut commun = Vec::new();
            commun.extend(p.drapeaux.to_le_bytes());
            commun.extend(methode.to_le_bytes());
            commun.extend([0, 0, 0, 0]);
            commun.extend(somme.to_le_bytes());
            commun.extend((donnees.len() as u32).to_le_bytes());
            commun.extend(taille.to_le_bytes());
            if !p.superposee {
                let nom = p.nom_local.as_ref().unwrap_or(&p.nom);
                a.extend(SIG_LOCALE.to_le_bytes());
                a.extend([20, 0]);
                a.extend(&commun);
                a.extend((nom.len() as u16).to_le_bytes());
                a.extend([0, 0]);
                a.extend(nom.as_bytes());
                a.extend(&donnees);
            }
            rep.extend(SIG_ENTREE.to_le_bytes());
            rep.extend([20, 3, 20, 0]);
            rep.extend(&commun);
            rep.extend((p.nom.len() as u16).to_le_bytes());
            // Extra, commentaire, disque, attributs internes.
            rep.extend([0; 8]);
            rep.extend(p.attributs.to_le_bytes());
            rep.extend(locale.to_le_bytes());
            rep.extend(p.nom.as_bytes());
        }
        let debut = a.len() as u32;
        a.extend(&rep);
        a.extend(SIG_EOCD.to_le_bytes());
        a.extend([0; 4]);
        a.extend((pieces.len() as u16).to_le_bytes());
        a.extend((pieces.len() as u16).to_le_bytes());
        a.extend((rep.len() as u32).to_le_bytes());
        a.extend(debut.to_le_bytes());
        a.extend([0, 0]);
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Une vraie petite archive : chaque fichier avec son en-tête local, puis
    /// le répertoire central et l'EOCD. `deflate` choisit la méthode.
    fn vraie_archive(fichiers: &[(&str, &[u8], bool)]) -> Vec<u8> {
        use std::io::Write as _;
        let (mut a, mut rep) = (Vec::new(), Vec::new());
        for (nom, contenu, deflate) in fichiers {
            let donnees = if *deflate {
                let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                z.write_all(contenu).unwrap();
                z.finish().unwrap()
            } else {
                contenu.to_vec()
            };
            let mut crc = flate2::Crc::new();
            crc.update(contenu);
            let methode: u16 = if *deflate { 8 } else { 0 };
            let locale = a.len() as u32;
            a.extend(SIG_LOCALE.to_le_bytes());
            a.extend([20, 0, 0, 0]);
            a.extend(methode.to_le_bytes());
            a.extend([0, 0, 0, 0]);
            a.extend(crc.sum().to_le_bytes());
            a.extend((donnees.len() as u32).to_le_bytes());
            a.extend((contenu.len() as u32).to_le_bytes());
            a.extend((nom.len() as u16).to_le_bytes());
            a.extend([0, 0]);
            a.extend(nom.as_bytes());
            a.extend(&donnees);
            rep.extend(SIG_ENTREE.to_le_bytes());
            rep.extend([20, 0, 20, 0, 0, 0]);
            rep.extend(methode.to_le_bytes());
            rep.extend([0, 0, 0, 0]);
            rep.extend(crc.sum().to_le_bytes());
            rep.extend((donnees.len() as u32).to_le_bytes());
            rep.extend((contenu.len() as u32).to_le_bytes());
            rep.extend((nom.len() as u16).to_le_bytes());
            rep.extend([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            rep.extend(locale.to_le_bytes());
            rep.extend(nom.as_bytes());
        }
        let debut = a.len() as u32;
        a.extend(&rep);
        a.extend(eocd(fichiers.len() as u16, rep.len() as u32, debut, b""));
        a
    }

    fn dossier_d_essai(nom: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ki-zip-{nom}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Un paquet à plat se déballe, compressé ou non, et chaque fichier
    /// retrouve son contenu.
    #[test]
    fn un_paquet_a_plat_se_deballe() {
        let long = b"un pilote, ".repeat(400);
        let a = vraie_archive(&[("readme.txt", b"bonjour", false), ("pilote64_win10.sys", &long, true)]);
        let d = dossier_d_essai("plat");
        assert_eq!(extraire(&a, &d).unwrap(), ["readme.txt", "pilote64_win10.sys"]);
        assert_eq!(std::fs::read(d.join("readme.txt")).unwrap(), b"bonjour");
        assert_eq!(std::fs::read(d.join("pilote64_win10.sys")).unwrap(), long);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Un nom qui sortirait du dossier, un contenu qui ne correspond pas à
    /// sa somme, un fichier en double : tout est refusé.
    #[test]
    fn un_paquet_piege_est_refuse() {
        let d = dossier_d_essai("piege");
        for nom in ["../dehors.exe", "sous/dossier.txt", "C:evil.exe", "flux.txt:cache", "nul.", "NUL.txt", ""] {
            let a = vraie_archive(&[(nom, b"x", false)]);
            assert!(extraire(&a, &d).is_err(), "{nom:?} aurait dû être refusé");
        }
        assert!(extraire(&vraie_archive(&[("a.txt", b"1", false), ("A.txt", b"2", false)]), &d).is_err());
        // Un octet du contenu changé après coup : la somme ne tient plus.
        let mut a = vraie_archive(&[("a.txt", b"contenu attendu", false)]);
        a[30 + "a.txt".len()] ^= 0xFF;
        assert!(extraire(&a, &d).is_err());
        assert!(extraire(b"pas une archive du tout, mais assez longue pour chercher", &d).is_err());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0, "rien n'a été posé");
        let _ = std::fs::remove_dir_all(&d);
    }

    const BORNES: Bornes = Bornes { octets: 1 << 20, fichiers: 6, profondeur: 3, nom: 60 };

    /// Essaie de déballer ces pièces ; rend le verdict, et le dossier.
    fn deballer(nom: &str, octets: &[u8]) -> (Result<(), String>, std::path::PathBuf) {
        let d = dossier_d_essai(nom);
        std::fs::write(d.join("a.zip"), octets).unwrap();
        let dest = d.join("dest");
        (extraire_arbre(&d.join("a.zip"), &dest, &BORNES, &|_, _| {}), d)
    }

    #[test]
    fn une_archive_avec_ses_dossiers_se_deballe() {
        use fabrique::{archive, piece, Piece};
        let long = b"un village, des moulins, ".repeat(9000);
        let fichiers = [
            piece("jeux.json", b"{}"),
            Piece { attributs: 0o040_755 << 16, deflate: false, ..piece("meules/", b"") },
            Piece { attributs: 0o100_644 << 16, ..piece("meules/assets/sons/roue (1).ogg", &long) },
            Piece { deflate: false, ..piece("meules/projet.json", b"[1]") },
            piece("vide.txt", b""),
        ];
        let d = dossier_d_essai("arbre");
        std::fs::write(d.join("a.zip"), archive(&fichiers)).unwrap();
        let vu = std::cell::Cell::new((0, 0));
        extraire_arbre(&d.join("a.zip"), &d.join("dest"), &BORNES, &|f, t| vu.set((f, t))).unwrap();
        let lu = |nom: &str| std::fs::read(d.join("dest").join(nom)).unwrap();
        assert_eq!(lu("jeux.json"), b"{}");
        assert_eq!(lu("meules/assets/sons/roue (1).ogg"), long);
        assert_eq!(lu("meules/projet.json"), b"[1]");
        assert_eq!(lu("vide.txt"), b"");
        let total = long.len() as u64 + 5;
        assert_eq!(vu.get(), (total, total), "la progression va au bout");
        // Le dossier existe déjà : on ne mélange pas deux versions.
        assert!(extraire_arbre(&d.join("a.zip"), &d.join("dest"), &BORNES, &|_, _| {}).is_err());
        assert_eq!(lu("jeux.json"), b"{}", "ce qui était là n'a pas bougé");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Un seul nom douteux, et rien n'est posé — pas même ce qui allait bien.
    #[test]
    fn un_nom_qui_sort_du_dossier_fait_tout_refuser() {
        use fabrique::{archive, piece};
        let trop_long = format!("{}/b", "a".repeat(60));
        let noms = [
            "../dehors.exe", "sous/../../dehors.exe", "/racine.txt", "sous//vide.txt", "./ici.txt", "sous/.", "sous\\fichier.txt",
            "C:evil.exe", "C:/evil.exe", "//serveur/part", "flux.txt:cache", "nul", "NUL.txt", "nul .txt", "sous/con.d/x", "com1",
            "Com9.log", "lpt0.txt", "aux.", "point.", "espace ", "sous /x", "éte.txt", "a\tb", "a\0b", "a*b", "a?b", "a|b", "a<b", "a\"b",
            "", "/", "un/deux/trois/quatre/x", trop_long.as_str(),
        ];
        for (n, nom) in noms.iter().enumerate() {
            let (verdict, d) = deballer(&format!("nom{n}"), &archive(&[piece("bon.txt", b"bon"), piece(nom, b"x")]));
            assert!(verdict.is_err(), "{nom:?} aurait dû être refusé");
            assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "{nom:?} : quelque chose a été posé");
            let _ = std::fs::remove_dir_all(&d);
        }
        // Ce qui ressemble à un nom réservé sans l'être passe.
        let (verdict, d) = deballer("presque", &archive(&["console.txt", "com10", "lpt", "nulle.part", "un/deux/trois/x"].map(|n| piece(n, b"x"))));
        assert_eq!(verdict, Ok(()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn deux_fois_le_meme_nom_est_refuse() {
        use fabrique::{archive, piece};
        for (n, noms) in [
            ["a.txt", "a.txt"],
            ["a.txt", "A.TXT"],
            ["Sous/a.txt", "sous/A.txt"],
            // Un fichier qui sert aussi de dossier, dans les deux ordres.
            ["sous", "sous/a.txt"],
            ["SOUS/a.txt", "sous"],
            ["sous/a.txt", "sous/a.txt/b"],
        ]
        .iter()
        .enumerate()
        {
            let (verdict, d) = deballer(&format!("double{n}"), &archive(&noms.map(|nom| piece(nom, b"x"))));
            assert!(verdict.is_err(), "{noms:?} aurait dû être refusé");
            assert!(!d.join("dest").exists());
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// L'archive ment sur ce qu'elle contient, ou le range autrement que prévu.
    #[test]
    fn une_archive_piegee_ne_pose_rien() {
        use fabrique::{archive, piece, Piece};
        let zeros = vec![0u8; 900_000];
        let bon = piece("bon.txt", b"un bon fichier");
        let cas: Vec<(&str, Vec<Piece>)> = vec![
            ("somme", vec![bon.clone(), Piece { somme_dite: Some(7), ..piece("a", b"abc") }]),
            ("plus que dit", vec![bon.clone(), Piece { taille_dite: Some(10), ..piece("a", &zeros) }]),
            ("moins que dit", vec![bon.clone(), Piece { taille_dite: Some(500), ..piece("a", b"abc") }]),
            ("bombe annoncée", vec![piece("a", &zeros), piece("b", &zeros)]),
            ("trop de fichiers", (0..7).map(|n| piece(&n.to_string(), b"x")).collect()),
            ("chiffré", vec![bon.clone(), Piece { drapeaux: 1, ..piece("a", b"abc") }]),
            ("chiffré autrement", vec![Piece { drapeaux: 1 << 6, ..piece("a", b"abc") }]),
            ("lien", vec![bon.clone(), Piece { attributs: 0o120_777 << 16, ..piece("a", b"C:/Windows") }]),
            ("dossier qui a un contenu", vec![Piece { deflate: false, ..piece("a/", b"abc") }]),
            ("fichier dit dossier", vec![Piece { attributs: 0o040_755 << 16, ..piece("a", b"abc") }]),
            ("autre nom sur place", vec![Piece { nom_local: Some("evil.exe".into()), ..piece("a", b"abc") }]),
            ("mêmes octets", vec![piece("a", b"abc"), Piece { superposee: true, ..piece("b", b"abc") }]),
            ("vide", vec![]),
        ];
        for (n, (quoi, pieces)) in cas.iter().enumerate() {
            let (verdict, d) = deballer(&format!("piege{n}"), &archive(pieces));
            assert!(verdict.is_err(), "{quoi} : aurait dû être refusé");
            assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "{quoi} : quelque chose est resté");
            let _ = std::fs::remove_dir_all(&d);
        }
        // Coupée, abîmée, ou d'un autre format.
        let entiere = archive(&[bon.clone(), piece("sous/a.txt", &zeros)]);
        let mut zip64 = entiere.clone();
        let n = zip64.len();
        zip64[n - 12..n - 6].fill(0xFF);
        let mut changee = entiere.clone();
        changee[30 + "bon.txt".len() + 3] ^= 0xFF;
        let coupee = entiere[..entiere.len() / 2].to_vec();
        let sans_debut = entiere[10..].to_vec();
        for (n, octets) in [zip64, changee, coupee, sans_debut, Vec::new(), vec![0; 5000]].iter().enumerate() {
            let (verdict, d) = deballer(&format!("abime{n}"), octets);
            assert!(verdict.is_err(), "archive {n}");
            assert!(!d.join("dest").exists());
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// Une entrée du répertoire central, comme un ZIP l'écrit.
    fn entree(nom: &str, compresse: u32, taille: u32, drapeaux: u16, extra: &[u8]) -> Vec<u8> {
        let mut e = Vec::new();
        e.extend(SIG_ENTREE.to_le_bytes());
        e.extend([20, 0, 20, 0]);
        e.extend(drapeaux.to_le_bytes());
        // Méthode, heure, date, CRC.
        e.extend([8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        e.extend(compresse.to_le_bytes());
        e.extend(taille.to_le_bytes());
        e.extend((nom.len() as u16).to_le_bytes());
        e.extend((extra.len() as u16).to_le_bytes());
        e.extend([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        e.extend(nom.as_bytes());
        e.extend(extra);
        e
    }

    fn eocd(entrees: u16, taille: u32, debut: u32, commentaire: &[u8]) -> Vec<u8> {
        let mut e = Vec::new();
        e.extend(SIG_EOCD.to_le_bytes());
        e.extend([0, 0, 0, 0]);
        e.extend(entrees.to_le_bytes());
        e.extend(entrees.to_le_bytes());
        e.extend(taille.to_le_bytes());
        e.extend(debut.to_le_bytes());
        e.extend((commentaire.len() as u16).to_le_bytes());
        e.extend(commentaire);
        e
    }

    /// Une archive dont le contenu compressé n'est que du remplissage : on
    /// ne lit que le sommaire.
    fn archive(rep: &[u8], commentaire: &[u8]) -> Vec<u8> {
        let mut a = vec![0xAA; 1000];
        let debut = a.len() as u32;
        a.extend(rep);
        a.extend(eocd(3, rep.len() as u32, debut, commentaire));
        a
    }

    #[test]
    fn le_sommaire_se_lit_a_la_fin() {
        let mut rep = entree("photos/", 0, 0, 0x0800, &[]);
        rep.extend(entree("photos/été.jpg", 900, 1200, 0x0800, &[]));
        rep.extend(entree("secret.txt", 10, 8, 0x0001, &[]));
        // Un commentaire qui contient la signature de l'EOCD ne trompe pas.
        let a = archive(&rep, b"PK\x05\x06 un commentaire");
        let total = a.len() as u64;
        let fin = &a[a.len().saturating_sub(FIN_A_LIRE as usize)..];
        let r = repertoire(fin, total).unwrap();
        assert_eq!((r.debut, r.taille, r.entrees), (1000, rep.len() as u64, 3));
        let liste = entrees(&a[r.debut as usize..(r.debut + r.taille) as usize]).unwrap();
        assert_eq!(liste.len(), 3);
        assert!(liste[0].dossier && !liste[1].dossier);
        assert_eq!((liste[1].nom.as_str(), liste[1].taille, liste[1].compresse), ("photos/été.jpg", 1200, 900));
        assert!(liste[2].chiffre && !liste[1].chiffre);
    }

    #[test]
    fn une_archive_de_plus_de_4_go() {
        // ZIP64 : la taille réelle est dans l'extra 0x0001.
        let grande: u64 = 6 * 1024 * 1024 * 1024;
        let mut extra = Vec::new();
        extra.extend(0x0001u16.to_le_bytes());
        extra.extend(16u16.to_le_bytes());
        extra.extend(grande.to_le_bytes());
        extra.extend((grande / 2).to_le_bytes());
        let rep = entree("film.mkv", 0xFFFF_FFFF, 0xFFFF_FFFF, 0, &extra);
        let liste = entrees(&rep).unwrap();
        assert_eq!((liste[0].taille, liste[0].compresse), (grande, grande / 2));

        // Et le répertoire désigné par l'enregistrement ZIP64.
        let mut a = vec![0u8; 500];
        let debut = a.len() as u64;
        a.extend(&rep);
        let eocd64 = a.len() as u64;
        a.extend(SIG_EOCD_64.to_le_bytes());
        a.extend(44u64.to_le_bytes());
        a.extend([45, 0, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        a.extend(1u64.to_le_bytes());
        a.extend(1u64.to_le_bytes());
        a.extend((rep.len() as u64).to_le_bytes());
        a.extend(debut.to_le_bytes());
        a.extend(SIG_LOCATEUR_64.to_le_bytes());
        a.extend([0, 0, 0, 0]);
        a.extend(eocd64.to_le_bytes());
        a.extend([1, 0, 0, 0]);
        a.extend(eocd(0xFFFF, 0xFFFF_FFFF, 0xFFFF_FFFF, b""));
        let r = repertoire(&a, a.len() as u64).unwrap();
        assert_eq!((r.debut, r.taille, r.entrees), (debut, rep.len() as u64, 1));
    }

    #[test]
    fn ce_qui_n_est_pas_un_zip_se_dit() {
        assert!(repertoire(b"", 0).is_err());
        assert!(repertoire(&[0u8; 100], 100).is_err());
        // Un répertoire qui sort du fichier.
        let a = eocd(1, 50, 900, b"");
        assert!(repertoire(&a, a.len() as u64).is_err());
        // Des entrées qui ne commencent pas par leur signature.
        assert!(entrees(&[0u8; 60]).is_err());
        // Un nom qui déborde du répertoire.
        let mut e = entree("abc", 1, 1, 0, &[]);
        e.truncate(48);
        assert!(entrees(&e).is_err());
    }

    #[test]
    fn un_programme_se_reconnait() {
        let e = |nom: &str| Entree { nom: nom.into(), taille: 1, compresse: 1, dossier: false, chiffre: false };
        assert!(e("setup.EXE").executable());
        assert!(e("dossier/lance.ps1").executable());
        assert!(!e("photo.jpg").executable());
        assert!(!e("exe").executable());
    }
}
