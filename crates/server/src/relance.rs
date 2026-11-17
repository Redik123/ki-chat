//! Prévenir avant un redémarrage du serveur.
//!
//! Chaque poussée sur `main` publie une nouvelle image, que Watchtower
//! installe dans les cinq minutes : le serveur redémarre, une trentaine de
//! secondes de coupure, souvent en pleine partie — et personne ne savait
//! pourquoi le vocal tombait. Le serveur surveille donc la même image que
//! Watchtower (`KI_IMAGE`, posée à la construction de l'image) et prévient
//! tout le monde dès qu'une nouvelle est publiée. À l'arrêt lui-même
//! (SIGTERM), il dit encore pourquoi la connexion tombe.
//!
//! L'avis est un `ServerMsg::Info` : un toast chez tous les ki-chat depuis
//! la 0.1.71, sans rien de neuf dans le protocole.
//!
//! Sans `KI_IMAGE` (serveur lancé à la main, image construite ailleurs que
//! par la CI), pas de veille : seul l'avis d'arrêt reste.

use std::sync::Arc;
use std::time::Duration;

use ki_protocol::ServerMsg;

use crate::state::AppState;

/// Une nouvelle image vient d'être publiée : Watchtower la prend dans les
/// cinq minutes.
pub const AVIS_MISE_A_JOUR: &str = "Une mise à jour du serveur vient d'être publiée : il redémarre d'ici cinq minutes, \
     une trentaine de secondes de coupure. ki-chat se reconnecte tout seul.";

/// Le serveur s'arrête, là, maintenant.
pub const AVIS_ARRET: &str = "Le serveur redémarre : ki-chat se reconnecte tout seul dans une trentaine de secondes.";

/// Le rythme de la veille. Watchtower sonde toutes les cinq minutes : à
/// trente secondes, l'avis part presque toujours avant lui. Deux petites
/// requêtes au registre, sans rien télécharger.
const SONDE: Duration = Duration::from_secs(30);

/// Les formats sous lesquels le registre peut décrire l'image : la liste
/// multi-plateforme (amd64 et arm64) que la CI publie, ou une image seule.
const FORMATS: &str = "application/vnd.oci.image.index.v1+json, \
     application/vnd.docker.distribution.manifest.list.v2+json, \
     application/vnd.oci.image.manifest.v1+json, \
     application/vnd.docker.distribution.manifest.v2+json";

/// Une image de registre : `ghcr.io/proprio/nom:latest`.
#[derive(Debug, PartialEq, Eq)]
struct Image {
    registre: String,
    depot: String,
    etiquette: String,
}

impl Image {
    /// `registre/dépôt[:étiquette]`, l'étiquette `latest` par défaut. Le
    /// registre est nommé (il a un point) : pas de Docker Hub implicite.
    fn lire(texte: &str) -> Option<Self> {
        let (registre, reste) = texte.trim().split_once('/')?;
        if !registre.contains('.') {
            return None;
        }
        let (depot, etiquette) = match reste.rsplit_once(':') {
            Some((depot, etiquette)) if !etiquette.contains('/') => (depot, etiquette),
            _ => (reste, "latest"),
        };
        (!depot.is_empty() && !etiquette.is_empty()).then(|| Self {
            registre: registre.to_string(),
            depot: depot.to_lowercase(),
            etiquette: etiquette.to_string(),
        })
    }
}

/// Ce que la veille a vu. La première empreinte lue est la nôtre : on
/// vient de démarrer sur la dernière image publiée. Chaque autre ensuite
/// s'annonce, une fois.
#[derive(Default)]
struct Veille {
    notre: Option<String>,
    annoncee: Option<String>,
}

impl Veille {
    /// Rend vrai quand cette empreinte est une image nouvelle, à annoncer.
    fn voir(&mut self, empreinte: String) -> bool {
        match &self.notre {
            None => {
                self.notre = Some(empreinte);
                false
            }
            Some(notre) if *notre == empreinte => false,
            _ if self.annoncee.as_deref() == Some(empreinte.as_str()) => false,
            _ => {
                self.annoncee = Some(empreinte);
                true
            }
        }
    }
}

/// L'empreinte de l'image publiée sous cette étiquette, lue comme le fait
/// un `docker pull` anonyme : l'en-tête du manifeste, sans en télécharger
/// le contenu. Le registre qui demande un jeton dit où le prendre
/// (`WWW-Authenticate`) : ghcr.io l'a sur `/token`, la forge du groupe
/// (Forgejo) sur `/v2/token` — on suit ce qu'il annonce.
fn empreinte(agent: &ureq::Agent, image: &Image) -> Result<String, String> {
    let manifeste = format!("https://{}/v2/{}/manifests/{}", image.registre, image.depot, image.etiquette);
    let lire = |reponse: ureq::Response| {
        reponse
            .header("docker-content-digest")
            .filter(|e| e.starts_with("sha256:"))
            .map(str::to_string)
            .ok_or_else(|| "manifeste : pas d'empreinte".to_string())
    };
    let defi = match agent.head(&manifeste).set("Accept", FORMATS).call() {
        Ok(reponse) => return lire(reponse),
        Err(ureq::Error::Status(401, reponse)) => reponse.header("www-authenticate").unwrap_or("").to_string(),
        Err(e) => return Err(format!("manifeste : {e}")),
    };
    let (royaume, service) = defi_bearer(&defi).ok_or_else(|| format!("manifeste : jeton demandé sans adresse ({defi})"))?;
    let mut demande = agent.get(&royaume).query("scope", &format!("repository:{}:pull", image.depot));
    if let Some(service) = &service {
        demande = demande.query("service", service);
    }
    let jeton: serde_json::Value = demande
        .call()
        .map_err(|e| format!("jeton : {e}"))?
        .into_json()
        .map_err(|e| format!("jeton : {e}"))?;
    let jeton = jeton["token"]
        .as_str()
        .or_else(|| jeton["access_token"].as_str())
        .ok_or("jeton : réponse sans jeton")?;
    let reponse = agent
        .head(&manifeste)
        .set("Authorization", &format!("Bearer {jeton}"))
        .set("Accept", FORMATS)
        .call()
        .map_err(|e| format!("manifeste : {e}"))?;
    lire(reponse)
}

/// `Bearer realm="https://…/token",service="…",scope="…"` → l'adresse du
/// jeton (en HTTPS seulement) et le service à nommer. `None` si le défi
/// n'est pas un « Bearer » avec un royaume HTTPS.
fn defi_bearer(defi: &str) -> Option<(String, Option<String>)> {
    let reste = defi.trim().strip_prefix("Bearer ").or_else(|| defi.trim().strip_prefix("bearer "))?;
    let mut royaume = None;
    let mut service = None;
    for morceau in reste.split(',') {
        let (cle, valeur) = morceau.trim().split_once('=')?;
        let valeur = valeur.trim().trim_matches('"').to_string();
        match cle.trim() {
            "realm" => royaume = Some(valeur),
            "service" => service = Some(valeur),
            _ => {}
        }
    }
    royaume.filter(|r| r.starts_with("https://")).map(|r| (r, service))
}

/// La veille, tant que le serveur tourne.
pub async fn boucle(state: Arc<AppState>) {
    let Some(image) = std::env::var("KI_IMAGE").ok().as_deref().and_then(Image::lire) else {
        return;
    };
    tracing::info!(
        "mises à jour : veille de {}/{}:{} — un avis part aux connectés avant chaque redémarrage",
        image.registre,
        image.depot,
        image.etiquette
    );
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).build();
    let image = Arc::new(image);
    let mut veille = Veille::default();
    let mut en_echec = false;
    loop {
        let (a, i) = (agent.clone(), image.clone());
        match tokio::task::spawn_blocking(move || empreinte(&a, &i)).await {
            Ok(Ok(e)) => {
                if en_echec {
                    tracing::info!("mises à jour : le registre répond de nouveau");
                }
                en_echec = false;
                if veille.voir(e) {
                    tracing::info!("mises à jour : nouvelle image publiée, redémarrage annoncé aux connectés");
                    state.broadcast_all(&ServerMsg::Info { message: AVIS_MISE_A_JOUR.into() });
                }
            }
            Ok(Err(e)) => {
                // Une fois par panne, pas toutes les trente secondes.
                if !en_echec {
                    tracing::warn!("mises à jour : registre illisible ({e}) — pas d'avis avant le prochain redémarrage");
                }
                en_echec = true;
            }
            Err(_) => {}
        }
        tokio::time::sleep(SONDE).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn une_image_se_lit_avec_ou_sans_etiquette() {
        let attendue = |depot: &str, etiquette: &str| {
            Some(Image { registre: "ghcr.io".into(), depot: depot.into(), etiquette: etiquette.into() })
        };
        assert_eq!(Image::lire("ghcr.io/redik123/ki-chat-server:latest"), attendue("redik123/ki-chat-server", "latest"));
        assert_eq!(Image::lire(" ghcr.io/Redik123/ki-chat-server "), attendue("redik123/ki-chat-server", "latest"));
        assert_eq!(Image::lire("ghcr.io/redik123/ki-chat-server:0.2"), attendue("redik123/ki-chat-server", "0.2"));
        assert_eq!(Image::lire("ki-chat-server:latest"), None, "pas de registre nommé");
        assert_eq!(Image::lire("redik123/ki-chat-server"), None, "pas de Docker Hub implicite");
        assert_eq!(Image::lire("ghcr.io/"), None);
        assert_eq!(Image::lire(""), None);
    }

    /// La première image vue est la nôtre ; une nouvelle s'annonce une
    /// fois ; une autre encore s'annonce aussi.
    #[test]
    fn une_nouvelle_image_s_annonce_une_fois() {
        let mut v = Veille::default();
        assert!(!v.voir("sha256:a".into()), "la nôtre");
        assert!(!v.voir("sha256:a".into()));
        assert!(v.voir("sha256:b".into()), "une nouvelle image");
        assert!(!v.voir("sha256:b".into()), "déjà annoncée");
        assert!(v.voir("sha256:c".into()), "une poussée de plus avant le redémarrage");
        assert!(!v.voir("sha256:a".into()), "revenir à la nôtre n'annonce rien");
    }

    /// Le défi d'un registre dit où prendre le jeton : ghcr.io et Forgejo
    /// ne le mettent pas au même endroit.
    #[test]
    fn le_defi_du_registre_donne_l_adresse_du_jeton() {
        assert_eq!(
            defi_bearer(r#"Bearer realm="https://git.baws.fun/v2/token",service="container_registry",scope="*""#),
            Some(("https://git.baws.fun/v2/token".into(), Some("container_registry".into())))
        );
        assert_eq!(
            defi_bearer(r#"Bearer realm="https://ghcr.io/token",scope="repository:a/b:pull""#),
            Some(("https://ghcr.io/token".into(), None))
        );
        assert_eq!(defi_bearer(r#"Bearer realm="http://en-clair/token""#), None, "jamais un jeton en clair");
        assert_eq!(defi_bearer(r#"Basic realm="x""#), None);
        assert_eq!(defi_bearer(""), None);
    }

    /// Le vrai registre de la forge, sans compte : l'empreinte de l'image du
    /// serveur.
    #[test]
    #[ignore = "réseau : lit git.baws.fun"]
    fn l_empreinte_se_lit_sur_le_registre() {
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).build();
        let image = Image::lire("git.baws.fun/drion/ki-chat-server:latest").unwrap();
        let e = empreinte(&agent, &image).unwrap();
        assert!(e.starts_with("sha256:") && e.len() == 71, "{e}");
    }
}
