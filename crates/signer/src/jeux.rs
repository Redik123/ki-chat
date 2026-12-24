//! La liste des jeux : créer sa clé, la signer.
//!
//! Rien à voir avec la clé des releases, qui vit sur GitHub et ne sort pas de
//! son travail de signature : celle-ci est au propriétaire des jeux, sur son
//! PC, dans un fichier. Elle ne signe que des listes de jeux
//! (`ki_modules::jeux`), et le signeur refuse de prendre l'une pour l'autre.
//!
//! La clé privée ne passe ni par la ligne de commande, que les autres
//! programmes du PC peuvent lire, ni par l'écran, qu'on photographie et qu'on
//! recopie : on donne le chemin de son fichier, et c'est ce chemin qui
//! s'affiche.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use ed25519_dalek::SigningKey;

use crate::{decode_hex_32, to_hex};

/// Fait ce que demandent ces arguments s'ils parlent des jeux.
pub fn commande(args: &[String]) -> Option<Result<(), String>> {
    let mots: Vec<&str> = args.iter().map(String::as_str).collect();
    match mots[..] {
        ["--creer-cle-jeux", fichier] => Some(creer_et_dire(Path::new(fichier))),
        ["--signer-jeux", liste, sortie, "--cle", cle] => {
            Some(signer(Path::new(liste), Path::new(sortie), Path::new(cle)).map(|dit| println!("{dit}")))
        }
        _ => None,
    }
}

fn creer_et_dire(fichier: &Path) -> Result<(), String> {
    let (ou, publique) = creer_cle(fichier)?;
    println!("clé privée écrite dans : {}", ou.display());
    println!("  Garde ce fichier hors de tout dépôt, copie-le en lieu sûr, ne le montre à personne.");
    println!("  Perdu, il faut une nouvelle clé, donc un nouveau ki-chat.");
    println!("clé publique (celle-ci se publie) : {publique}");
    println!("  À coller dans crates/modules/src/jeux.rs : CLE_JEUX_HEX.");
    Ok(())
}

/// Tire une clé et l'écrit dans `fichier`, qui ne doit pas exister. Rend son
/// chemin complet, et la clé publique.
fn creer_cle(fichier: &Path) -> Result<(PathBuf, String), String> {
    let absolu = std::path::absolute(fichier).map_err(|e| format!("{} : {e}", fichier.display()))?;
    // Une clé dans un dépôt finit publiée avec lui.
    if let Some(depot) = absolu.ancestors().skip(1).find(|d| d.join(".git").exists()) {
        return Err(format!("{} est un dépôt git : la clé privée se range ailleurs", depot.display()));
    }
    let mut graine = [0u8; 32];
    getrandom::fill(&mut graine).map_err(|e| format!("pas de hasard : {e}"))?;
    let cle = SigningKey::from_bytes(&graine);
    let mut options = std::fs::OpenOptions::new();
    // Jamais par-dessus une clé qui existe : elle ne se retrouverait pas.
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut f = options.open(&absolu).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => {
            format!("{} existe déjà : rien n'est écrasé, choisis un autre nom", absolu.display())
        }
        _ => format!("{} : {e}", absolu.display()),
    })?;
    f.write_all(to_hex(&graine).as_bytes())
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("{} : {e}", absolu.display()))?;
    Ok((absolu, to_hex(cle.verifying_key().as_bytes())))
}

fn lire_cle(fichier: &Path) -> Result<SigningKey, String> {
    // 64 caractères et de quoi finir la ligne : autre chose n'est pas une clé.
    let mut texte = String::new();
    std::fs::File::open(fichier)
        .and_then(|f| f.take(256).read_to_string(&mut texte))
        .map_err(|e| format!("clé {} : {e}", fichier.display()))?;
    // Le message ne redit pas ce qu'il a lu.
    let graine = Some(texte.trim())
        .filter(|t| t.is_ascii())
        .and_then(|t| decode_hex_32(t).ok())
        .ok_or_else(|| format!("{} n'est pas un fichier de clé", fichier.display()))?;
    let cle = SigningKey::from_bytes(&graine);
    if to_hex(cle.verifying_key().as_bytes()) == ki_modules::CLE_RELEASES_HEX {
        return Err("c'est la clé des releases de ki-chat : les jeux ont la leur".into());
    }
    Ok(cle)
}

/// Signe `liste` et écrit le fichier à publier. Rend ce qu'il faut en dire.
fn signer(liste: &Path, sortie: &Path, cle: &Path) -> Result<String, String> {
    // La liste d'abord, la clé ensuite, comme pour le reste du signeur.
    let texte = std::fs::read_to_string(liste).map_err(|e| format!("{} : {e}", liste.display()))?;
    let lue = ki_modules::jeux::lire(texte.trim_start_matches('\u{feff}'), ki_modules::Lecture::Stricte)
        .map_err(|e| format!("liste refusée : {e}"))?;
    let cle = lire_cle(cle)?;
    let publique = cle.verifying_key();
    // Une série qui ne monte pas serait refusée par tous ceux qui ont vu la
    // précédente : autant le savoir ici.
    match std::fs::read(sortie) {
        Ok(avant) => {
            let avant = ki_modules::jeux::verifier(&publique, &avant)
                .map_err(|e| format!("{} existe, et ce n'est pas une liste signée par cette clé ({e})", sortie.display()))?;
            if lue.serie <= avant.serie {
                return Err(format!("la liste déjà signée est la série {} : donne à celle-ci la {}", avant.serie, avant.serie + 1));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{} : {e}", sortie.display())),
    }
    let signee = ki_modules::jeux::signer(&texte, &cle)?;
    std::fs::write(sortie, signee).map_err(|e| format!("{} : {e}", sortie.display()))?;
    let hex = to_hex(publique.as_bytes());
    let avis = if hex == ki_modules::jeux::CLE_JEUX_HEX {
        ""
    } else {
        "\nattention : ce n'est pas la clé gravée dans ce ki-chat, il refusera cette liste"
    };
    Ok(format!("liste signée : {}\n{}\nclé publique : {hex}{avis}", sortie.display(), lue.resume()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dossier(nom: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ki-signer-{nom}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn liste(serie: u64) -> String {
        format!(
            "{}\r\nserie {serie}\r\n\r\njeu moulins\r\nnom Les Moulins\r\nphrase Tourne.\r\nversion 1.0\r\nplateforme windows\r\n\
             joueurs 1 4\r\nsalon oui\r\nprogramme Moulins.exe\r\nurl https://exemple.org/m.zip\r\ntaille 9\r\nsha256 {}\r\n",
            ki_modules::jeux::ENTETE,
            "ab".repeat(32)
        )
    }

    /// Du début à la fin : la clé se crée une fois, signe, et la liste se
    /// vérifie avec la clé publique annoncée.
    #[test]
    fn une_cle_neuve_signe_une_liste_que_le_client_accepte() {
        let d = dossier("jeux");
        let (ou, publique) = creer_cle(&d.join("jeux.key")).unwrap();
        assert!(ou.is_absolute());
        let secret = std::fs::read_to_string(&ou).unwrap();
        assert_eq!(secret.len(), 64);
        // Une clé qui existe ne se remplace pas.
        assert!(creer_cle(&d.join("jeux.key")).unwrap_err().contains("existe déjà"));
        assert_eq!(std::fs::read_to_string(&ou).unwrap(), secret);
        // Deux clés ne se ressemblent pas.
        assert_ne!(creer_cle(&d.join("autre.key")).unwrap().1, publique);

        let (source, sortie) = (d.join("liste.txt"), d.join("jeux.txt"));
        std::fs::write(&source, liste(1)).unwrap();
        let dit = signer(&source, &sortie, &ou).unwrap();
        assert!(dit.contains("série 1 : moulins 1.0 (windows)") && dit.contains(&publique));
        assert!(!dit.contains(&secret), "la clé privée ne s'affiche pas");
        let cle = ki_modules::cle_depuis_hex(&publique).unwrap();
        assert_eq!(ki_modules::jeux::verifier(&cle, &std::fs::read(&sortie).unwrap()).unwrap().jeux.len(), 1);

        // La série monte, ou rien n'est écrit.
        let avant = std::fs::read(&sortie).unwrap();
        assert!(signer(&source, &sortie, &ou).unwrap_err().contains("la 2"));
        assert!(signer(&source, &sortie, &d.join("autre.key")).is_err());
        assert_eq!(std::fs::read(&sortie).unwrap(), avant);
        std::fs::write(&source, liste(2)).unwrap();
        signer(&source, &sortie, &ou).unwrap();
        // Une faute, un fichier qui n'est pas une clé : rien non plus.
        std::fs::write(&source, liste(3).replace("salon oui", "salon ?")).unwrap();
        assert!(signer(&source, &sortie, &ou).is_err());
        std::fs::write(d.join("pas.key"), format!("{secret} et la suite")).unwrap();
        std::fs::write(&source, liste(3)).unwrap();
        let e = signer(&source, &sortie, &d.join("pas.key")).unwrap_err();
        assert!(e.contains("pas un fichier de clé") && !e.contains(&secret), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn la_cle_ne_se_range_pas_dans_un_depot() {
        let d = dossier("depot");
        std::fs::create_dir_all(d.join(".git")).unwrap();
        std::fs::create_dir_all(d.join("cles")).unwrap();
        assert!(creer_cle(&d.join("cles").join("jeux.key")).unwrap_err().contains("dépôt git"));
        assert!(!d.join("cles").join("jeux.key").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn seules_les_commandes_des_jeux_arrivent_ici() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(commande(&args(&["ki-chat.exe", "ki-chat.exe.sig"])).is_none());
        assert!(commande(&args(&["catalogue.txt", "catalogue.txt.sig", "--catalogue"])).is_none());
        assert!(commande(&args(&["--signer-jeux", "a", "b"])).is_none());
    }
}
