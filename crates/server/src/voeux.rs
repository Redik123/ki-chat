//! À minuit le 1ᵉʳ janvier, ki-chat souhaite la bonne année dans le salon
//! textuel général.
//!
//! Une seule fois par an : l'année fêtée est notée dans `voeux.json` avant de
//! poster, et un redémarrage ne la refait pas. Si le serveur était arrêté à
//! minuit pile, il se rattrape au matin ; l'après-midi, c'est trop tard.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Datelike, FixedOffset, TimeZone, Utc};
use ki_protocol::{voeux, ChannelId, ChannelInfo, ChannelKind};

use crate::state::AppState;

/// Passé ce délai après minuit, on ne se rattrape plus.
const RATTRAPAGE: chrono::Duration = chrono::Duration::hours(10);

/// L'attente la plus longue d'une traite : l'horloge du serveur peut être
/// remise à l'heure entre-temps.
const PAS: Duration = Duration::from_secs(600);

/// L'heure de Suisse et de France, en hiver : une heure de plus que l'heure
/// universelle. Le conteneur, lui, vit souvent à l'heure universelle.
fn heure_d_ici(t: DateTime<Utc>) -> DateTime<FixedOffset> {
    t.with_timezone(&FixedOffset::east_opt(3600).expect("une heure"))
}

/// Minuit, le 1ᵉʳ janvier de cette année-là.
fn minuit(annee: i32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(annee - 1, 12, 31, 23, 0, 0).single().expect("une date qui existe")
}

/// L'année à fêter maintenant, si c'est le moment.
fn a_feter(maintenant: DateTime<Utc>, derniere: Option<i32>) -> Option<i32> {
    let annee = heure_d_ici(maintenant).year();
    let depuis = maintenant - minuit(annee);
    (depuis <= RATTRAPAGE && derniere != Some(annee)).then_some(annee)
}

/// Combien dormir avant de regarder de nouveau : jusqu'à minuit pile quand
/// il approche.
fn attente(maintenant: DateTime<Utc>) -> Duration {
    let prochain = minuit(heure_d_ici(maintenant).year() + 1);
    (prochain - maintenant).to_std().unwrap_or(PAS).min(PAS)
}

/// Le salon où souhaiter la bonne année : « général », ou à défaut le premier
/// salon textuel que tout le monde voit. Jamais un salon réservé.
fn salon(salons: &[ChannelInfo]) -> Option<ChannelId> {
    let mut ouverts: Vec<&ChannelInfo> = salons
        .iter()
        .filter(|c| c.kind == ChannelKind::Text && c.allowed_roles.is_none() && c.expire_le.is_none())
        .collect();
    ouverts.sort_by_key(|c| (c.position, c.id));
    let general = |c: &&&ChannelInfo| {
        let nom = c.name.to_lowercase().replace('é', "e");
        nom.split(|l: char| !l.is_alphanumeric()).any(|mot| mot == "general")
    };
    ouverts.iter().find(general).or(ouverts.first()).map(|c| c.id)
}

fn fichier(data_dir: &str) -> PathBuf {
    Path::new(data_dir).join("voeux.json")
}

fn lire(chemin: &Path) -> Option<i32> {
    serde_json::from_slice(&std::fs::read(chemin).ok()?).ok()
}

/// Souhaite la bonne année si c'est le moment. Rend l'année fêtée.
fn passer(state: &AppState, maintenant: DateTime<Utc>) -> Option<i32> {
    let chemin = fichier(&state.data_dir);
    let annee = a_feter(maintenant, lire(&chemin))?;
    let salon = salon(&state.channels.list())?;
    // Noté d'abord : mieux vaut un oubli qu'un message à chaque redémarrage.
    if let Err(e) = crate::store::write_atomic(&chemin, annee.to_string().as_bytes()) {
        tracing::error!("vœux : écriture de voeux.json impossible, rien n'est posté : {e}");
        return None;
    }
    state.poster_systeme(salon, voeux::PSEUDO, &voeux::message(annee));
    tracing::info!("bonne année {annee} !");
    Some(annee)
}

pub async fn boucle(state: Arc<AppState>) {
    loop {
        passer(&state, Utc::now());
        tokio::time::sleep(attente(Utc::now())).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn le(texte: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(texte).unwrap().with_timezone(&Utc)
    }

    fn salon_nomme(id: ChannelId, nom: &str, position: u32) -> ChannelInfo {
        let json = serde_json::json!({ "id": id, "name": nom, "position": position });
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn a_minuit_pile_heure_de_suisse() {
        assert_eq!(a_feter(le("2026-12-31T23:59:59+01:00"), None), None);
        assert_eq!(a_feter(le("2027-01-01T00:00:00+01:00"), None), Some(2027));
    }

    #[test]
    fn une_seule_fois_et_pas_l_apres_midi() {
        assert_eq!(a_feter(le("2027-01-01T00:05:00+01:00"), Some(2027)), None);
        assert_eq!(a_feter(le("2027-01-01T08:00:00+01:00"), Some(2026)), Some(2027));
        assert_eq!(a_feter(le("2027-01-01T15:00:00+01:00"), None), None);
        assert_eq!(a_feter(le("2027-07-14T00:00:00+02:00"), None), None);
    }

    #[test]
    fn on_se_reveille_a_minuit_sans_le_depasser() {
        assert_eq!(attente(le("2026-12-31T23:59:30+01:00")), Duration::from_secs(30));
        assert_eq!(attente(le("2026-12-30T12:00:00+01:00")), PAS);
        assert_eq!(attente(le("2027-01-01T00:00:00+01:00")), PAS);
    }

    #[test]
    fn le_salon_general_et_jamais_un_salon_reserve() {
        let mut prive = salon_nomme(3, "general-admins", 0);
        prive.allowed_roles = Some(vec![7]);
        let salons = [prive, salon_nomme(5, "clips", 1), salon_nomme(1, "💬 Général", 2)];
        assert_eq!(salon(&salons), Some(1));
        assert_eq!(salon(&salons[..2]), Some(5));
        assert_eq!(salon(&salons[..1]), None);
    }

    #[test]
    fn le_message_part_une_fois_et_survit_au_redemarrage() {
        let state = crate::essai::etat("voeux");
        let minuit = le("2027-01-01T00:00:00+01:00");
        assert_eq!(passer(&state, minuit - chrono::Duration::seconds(1)), None);
        assert_eq!(passer(&state, minuit), Some(2027));
        assert_eq!(passer(&state, minuit + chrono::Duration::minutes(1)), None);
        assert_eq!(lire(&fichier(&state.data_dir)), Some(2027));
        assert_eq!(passer(&state, le("2028-01-01T00:00:00+01:00")), Some(2028));
    }
}
