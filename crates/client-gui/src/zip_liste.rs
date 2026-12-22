//! Ce qu'une archive ZIP contient, sans la décompresser ni même la
//! télécharger en entier.
//!
//! Le sommaire d'un ZIP est à sa fin : le « répertoire central » donne, pour
//! chaque fichier, son nom et ses tailles, et un petit enregistrement tout au
//! bout (EOCD) dit où ce répertoire commence. Il suffit donc de lire la fin
//! du fichier — le serveur sert des tranches (`Range`) — pour montrer ce
//! qu'il y a dedans. Rien n'est extrait : on montre, on n'ouvre pas.
//!
//! Une seule exception, [`extraire`] : le paquet d'un module, déjà vérifié
//! contre le catalogue signé, que l'on déballe à plat et sous plafonds.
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

/// Trouve le répertoire central dans `fin`, les derniers octets d'un fichier
/// de `total` octets.
pub(crate) fn repertoire(fin: &[u8], total: u64) -> Result<Repertoire, String> {
    let pas_un_zip = || "ce n'est pas une archive ZIP lisible".to_string();
    if fin.len() < 22 {
        return Err(pas_un_zip());
    }
    // L'EOCD est le dernier : on le cherche depuis la fin, en vérifiant que
    // son commentaire mène pile au bout — une signature peut traîner dans
    // un commentaire.
    let ou = (0..=fin.len() - 22)
        .rev()
        .find(|&i| u32_a(fin, i) == Some(SIG_EOCD) && u16_a(fin, i + 20).is_some_and(|n| i + 22 + n as usize == fin.len()))
        .ok_or_else(pas_un_zip)?;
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
