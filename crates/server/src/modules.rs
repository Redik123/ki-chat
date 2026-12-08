//! Le catalogue des modules de ce serveur : la liste, signée, des programmes
//! que ses membres peuvent installer depuis ki-chat (PLAN.md, « Le
//! gestionnaire de modules »).
//!
//! Deux verrous, tenus par deux mains différentes. La **signature**, faite
//! par la chaîne de publication avec la clé des releases, que le serveur ne
//! détient pas : un serveur compromis ne peut pas fabriquer de catalogue. La
//! **publication**, que seul le propriétaire du serveur fait, depuis son
//! ki-chat : un dépôt compromis peut signer, il ne peut pas publier. Chaque
//! serveur a ainsi son catalogue, que son propriétaire a choisi de servir.
//!
//! Le serveur ne fait que garder et transmettre : chaque client revérifie
//! la signature avec la clé gravée dans son binaire.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ki_modules::ed25519_dalek::VerifyingKey;
use ki_protocol::CatalogueSigne;

pub struct Modules {
    fichier: PathBuf,
    /// La clé qui signe les catalogues — celle des releases. Illisible, rien
    /// ne se publie, et c'est dit à chaque essai.
    cle: Result<VerifyingKey, String>,
    /// Le catalogue publié, et sa série.
    courant: Mutex<Option<(CatalogueSigne, u64)>>,
}

impl Modules {
    /// Relit le catalogue publié, et le revérifie : un fichier retouché sur
    /// le disque, ou signé par une autre clé, n'est pas servi.
    pub fn charger(data_dir: &str) -> Self {
        Self::charger_avec(data_dir, ki_modules::cle_des_releases())
    }

    fn charger_avec(data_dir: &str, cle: Result<VerifyingKey, String>) -> Self {
        let fichier = Path::new(data_dir).join("modules").join("catalogue.json");
        let mut modules = Self { fichier, cle, courant: Mutex::new(None) };
        let relu = match std::fs::read(&modules.fichier) {
            Ok(octets) => match serde_json::from_slice::<CatalogueSigne>(&octets)
                .map_err(|e| e.to_string())
                .and_then(|c| modules.verifier(&c).map(|lu| (c, lu)))
            {
                Ok((catalogue, lu)) => {
                    tracing::info!("catalogue des modules : {}", lu.resume());
                    Some((catalogue, lu.serie))
                }
                Err(e) => {
                    tracing::warn!("catalogue des modules ignoré ({}) : {e}", modules.fichier.display());
                    None
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                tracing::warn!("catalogue des modules illisible ({}) : {e}", modules.fichier.display());
                None
            }
        };
        modules.courant = Mutex::new(relu);
        modules
    }

    /// Le catalogue à donner aux membres qui se connectent.
    pub fn courant(&self) -> Option<CatalogueSigne> {
        self.courant.lock().unwrap().as_ref().map(|(c, _)| c.clone())
    }

    /// Publie un catalogue : vérifié, d'une série plus haute que celle du
    /// serveur, puis écrit sur le disque avant d'être servi. Republier le
    /// même ne change rien et n'est pas une erreur. Écrit sur le disque :
    /// à appeler hors de la boucle asynchrone.
    pub fn publier(&self, catalogue: CatalogueSigne) -> Result<ki_modules::Catalogue, String> {
        if !catalogue.dans_les_bornes() {
            return Err("catalogue trop gros".into());
        }
        let lu = self.verifier(&catalogue)?;
        let mut courant = self.courant.lock().unwrap();
        if let Some((actuel, serie)) = courant.as_ref() {
            if *actuel == catalogue {
                return Ok(lu);
            }
            if lu.serie <= *serie {
                return Err(format!(
                    "série {} refusée : ce serveur sert déjà la série {serie}, il faut en publier une plus haute",
                    lu.serie
                ));
            }
        }
        let json = serde_json::to_vec_pretty(&catalogue).map_err(|e| e.to_string())?;
        if let Some(dossier) = self.fichier.parent() {
            std::fs::create_dir_all(dossier).map_err(|e| format!("dossier des modules : {e}"))?;
        }
        crate::store::write_atomic(&self.fichier, &json).map_err(|e| format!("écriture du catalogue : {e}"))?;
        *courant = Some((catalogue, lu.serie));
        Ok(lu)
    }

    fn verifier(&self, catalogue: &CatalogueSigne) -> Result<ki_modules::Catalogue, String> {
        let cle = self.cle.as_ref().map_err(|e| format!("clé des catalogues : {e}"))?;
        ki_modules::verifier(cle, catalogue.texte.as_bytes(), catalogue.signature.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ki_modules::ed25519_dalek::{Signer as _, SigningKey};

    fn cle() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }

    fn signe(par: &SigningKey, texte: String) -> CatalogueSigne {
        let signature = ki_modules::en_hex(&par.sign(texte.as_bytes()).to_bytes());
        CatalogueSigne { texte, signature }
    }

    fn catalogue(serie: u64, version: &str) -> CatalogueSigne {
        signe(
            &cle(),
            format!(
                "{}\nserie {serie}\n\nmodule rustdesk\nplateforme windows\nversion {version}\n\
                 url https://exemple.org/rustdesk.exe\ntaille 12\nsha256 {}\n",
                ki_modules::ENTETE,
                "ab".repeat(32)
            ),
        )
    }

    struct Dossier(PathBuf);

    impl Dossier {
        fn neuf(nom: &str) -> Self {
            let d = std::env::temp_dir().join(format!("ki-modules-{nom}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            Self(d)
        }
        fn ouvrir(&self) -> Modules {
            Modules::charger_avec(self.0.to_str().unwrap(), Ok(cle().verifying_key()))
        }
    }

    impl Drop for Dossier {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// La borne du protocole est celle du format : un catalogue que le
    /// signeur accepte doit tenir dans l'accueil.
    #[test]
    fn les_bornes_du_protocole_et_du_format_sont_les_memes() {
        assert_eq!(ki_protocol::MAX_CATALOGUE, ki_modules::MAX_OCTETS);
    }

    #[test]
    fn la_serie_ne_fait_que_monter_et_survit_au_redemarrage() {
        let dossier = Dossier::neuf("serie");
        let modules = dossier.ouvrir();
        assert!(modules.courant().is_none());
        assert_eq!(modules.publier(catalogue(3, "1.5.3")).unwrap().serie, 3);
        // Le même, republié : rien ne change, ce n'est pas une erreur.
        assert!(modules.publier(catalogue(3, "1.5.3")).is_ok());
        // Une autre série 3, ou une plus basse, bien signées : refusées.
        assert!(modules.publier(catalogue(3, "1.5.4")).is_err());
        assert!(modules.publier(catalogue(2, "1.5.4")).is_err());
        assert_eq!(modules.publier(catalogue(4, "1.5.4")).unwrap().serie, 4);
        // Au redémarrage, la série 4 est relue — et la 3 toujours refusée.
        let relu = dossier.ouvrir();
        assert_eq!(relu.courant(), Some(catalogue(4, "1.5.4")));
        assert!(relu.publier(catalogue(3, "1.5.3")).is_err());
    }

    #[test]
    fn un_catalogue_signe_par_une_autre_cle_est_refuse() {
        let dossier = Dossier::neuf("intrus");
        let modules = dossier.ouvrir();
        let intrus = signe(&SigningKey::from_bytes(&[9; 32]), catalogue(1, "1.5.3").texte);
        assert!(modules.publier(intrus).is_err());
        assert!(modules.courant().is_none());
        assert!(!dossier.0.join("modules").exists(), "rien n'est écrit pour un catalogue refusé");
    }

    /// Un fichier retouché sur le disque du serveur n'est pas servi.
    #[test]
    fn un_catalogue_retouche_sur_le_disque_n_est_pas_servi() {
        let dossier = Dossier::neuf("retouche");
        dossier.ouvrir().publier(catalogue(5, "1.5.3")).unwrap();
        let fichier = dossier.0.join("modules").join("catalogue.json");
        let texte = std::fs::read_to_string(&fichier).unwrap().replace("1.5.3", "1.5.2");
        std::fs::write(&fichier, texte).unwrap();
        assert!(dossier.ouvrir().courant().is_none());
    }
}
