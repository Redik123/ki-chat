//! Ce qu'il reste d'une soirée : qui est venu et combien de temps, les clips
//! partagés, les parties VALORANT. Pas de message en plus : sa carte le porte.
//!
//! Rien que des faits que tous les lecteurs du salon voyaient déjà
//! ([`lu_par_les_memes`]) : pas de clip d'un salon plus étroit. Les parties
//! VALORANT, celles que ki-chat montre déjà au groupe, n'y sont que pour qui
//! garde l'historique des siennes.

use std::collections::BTreeSet;

use ki_protocol::{
    ChannelId, ChannelKind, ClipSoiree, MsgRef, PartieSoiree, PresentSoiree, ResumeSoiree, SoireeDuSalon, UserId,
    SOIREE_CLIPS_MAX, SOIREE_MATCHS_MAX, SOIREE_PRESENTS_MAX,
};

use super::{lu_par_les_memes, Registre, Suivi, MINUTE};
use crate::state::AppState;

/// Passer dire bonjour n'est pas être de la soirée.
const PRESENCE_MIN: u64 = 2 * MINUTE;
/// Un clip se partage souvent juste après.
const CLIP_TARDIF: u64 = 30 * MINUTE;

/// Ceux qui sont venus, les plus longtemps là d'abord.
fn venus(suivi: &Suivi) -> Vec<PresentSoiree> {
    let mut venus: Vec<PresentSoiree> = suivi
        .presences
        .iter()
        .filter(|(_, ms)| **ms >= PRESENCE_MIN)
        .map(|(qui, ms)| PresentSoiree { user_id: *qui, secondes: (*ms / 1000) as u32 })
        .collect();
    venus.sort_by_key(|p| std::cmp::Reverse(p.secondes));
    venus.truncate(SOIREE_PRESENTS_MAX);
    venus
}

/// Ce qu'il reste de la soirée ; `None` si personne n'est venu.
pub(super) fn resumer(state: &AppState, s: &SoireeDuSalon, suivi: &Suivi) -> Option<ResumeSoiree> {
    let presents = venus(suivi);
    let (debut, fin) = (suivi.debut?, suivi.dernier.filter(|d| *d >= s.soiree.quand)?);
    if presents.is_empty() {
        return None;
    }
    let des_leurs: BTreeSet<UserId> = presents.iter().map(|p| p.user_id).chain(s.soiree.attendus()).collect();
    let clips = clips_de(state, s.salon, &des_leurs, debut, fin + CLIP_TARDIF);
    let parties = parties_de(state, suivi, debut, fin);
    Some(ResumeSoiree { debut, fin, presents, clips, parties })
}

/// Les clips qu'ils ont partagés entre ces deux heures, dans les salons que
/// lisent tous ceux qui lisent la carte.
fn clips_de(state: &AppState, salon: ChannelId, qui: &BTreeSet<UserId>, debut: u64, fin: u64) -> Vec<ClipSoiree> {
    let dossier = crate::clips::dossier(state);
    let mut clips: Vec<ClipSoiree> = Vec::new();
    let textuels = state.channels.list().into_iter().filter(|c| c.kind == ChannelKind::Text).map(|c| c.id);
    for autre in textuels.filter(|c| lu_par_les_memes(state, salon, *c)) {
        for rec in state.history.depuis(autre, debut.saturating_sub(1)) {
            if rec.ts > fin || !qui.contains(&rec.user_id) {
                continue;
            }
            for id in ki_protocol::ids_de_fichiers(&rec.text) {
                let url = rec.text.split_whitespace().find(|mot| mot.starts_with("http") && mot.contains(&id));
                let Some(url) = url.filter(|_| dossier.join(&id).is_dir()) else { continue };
                // Partagé deux fois : une seule ligne.
                if clips.iter().any(|c| c.url.contains(&id)) {
                    continue;
                }
                let titre = rec.text.lines().map(str::trim).find(|l| !l.is_empty() && !l.contains(url));
                clips.push(ClipSoiree {
                    message: MsgRef { user_id: rec.user_id, ts: rec.ts },
                    titre: titre.map(|t| ki_protocol::excerpt_of(t).to_string()).unwrap_or_default(),
                    url: url.to_string(),
                });
            }
        }
    }
    clips.sort_by_key(|c| c.message.ts);
    clips.truncate(SOIREE_CLIPS_MAX);
    clips
}

/// Leurs parties VALORANT, telles que le fil du groupe les montre déjà.
pub(super) fn parties_de(state: &AppState, suivi: &Suivi, debut: u64, fin: u64) -> Vec<PartieSoiree> {
    let venus: BTreeSet<UserId> = venus(suivi).iter().map(|p| p.user_id).collect();
    let les_leurs: BTreeSet<UserId> = suivi.journaux.intersection(&venus).copied().collect();
    if les_leurs.is_empty() {
        return Vec::new();
    }
    alleger(state.valorant.matchs_du_groupe(debut), &les_leurs, fin)
}

/// Les parties de `qui` commencées avant `fin`, sans ce qu'un résumé ne montre
/// pas : il voyage avec chaque page d'historique.
fn alleger(parties: Vec<PartieSoiree>, qui: &BTreeSet<UserId>, fin: u64) -> Vec<PartieSoiree> {
    let mut parties: Vec<PartieSoiree> = parties.into_iter().filter(|p| p.date <= fin).collect();
    for p in &mut parties {
        p.joueurs.retain(|j| qui.contains(&j.user_id));
        for j in &mut p.joueurs {
            j.deroule.clear();
            j.medailles.clear();
        }
    }
    parties.retain(|p| !p.joueurs.is_empty());
    parties.truncate(SOIREE_MATCHS_MAX);
    parties
}

/// `qui` ne garde plus l'historique de ses parties : les siennes quittent les
/// résumés.
pub fn oublier_les_parties_de(state: &AppState, qui: UserId) {
    let mut registre = state.soirees.registre.lock().unwrap();
    for suivi in registre.suivis.values_mut() {
        suivi.journaux.remove(&qui);
    }
    retoucher(state, &registre, |r| {
        let avant: usize = r.parties.iter().map(|p| p.joueurs.len()).sum();
        for p in &mut r.parties {
            p.joueurs.retain(|j| j.user_id != qui);
        }
        r.parties.retain(|p| !p.joueurs.is_empty());
        r.parties.iter().map(|p| p.joueurs.len()).sum::<usize>() != avant
    });
}

/// Ce message n'est plus : s'il partageait un clip, il quitte les résumés.
pub(super) fn oublier_les_clips_de(state: &AppState, registre: &Registre, message: MsgRef) {
    retoucher(state, registre, |r| {
        let avant = r.clips.len();
        r.clips.retain(|c| c.message != message);
        r.clips.len() != avant
    });
}

/// Corrige les résumés ; `changer` dit s'il y a touché.
fn retoucher(state: &AppState, registre: &Registre, changer: impl Fn(&mut ResumeSoiree) -> bool) {
    for mut s in state.history.soirees(|s| s.resume.as_ref().is_some_and(|r| changer(&mut r.clone()))) {
        if let Some(r) = &mut s.soiree.resume {
            changer(r);
        }
        registre.poser(state, s);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{cacher, en_vocal, proposer, vivre, TEXTE, VOCAL};
    use super::*;
    use crate::essai::{serveur, Membre, Serveur};
    use crate::state::now_millis;
    use ki_protocol::{ClientMsg, JoueurSoiree, SoireePrevue};

    #[test]
    fn les_parties_ne_disent_que_ce_qu_elles_doivent() {
        let joueur = |user_id| JoueurSoiree { user_id, deroule: "VVD".into(), kills: 12, ..Default::default() };
        let partie = |date: u64, qui: &[UserId]| PartieSoiree {
            id: date.to_string(),
            date,
            joueurs: qui.iter().map(|q| joueur(*q)).collect(),
            ..Default::default()
        };
        let toutes = vec![partie(900, &[1]), partie(50, &[1, 2]), partie(40, &[2]), partie(30, &[1])];
        let rendues = alleger(toutes, &BTreeSet::from([1]), 100);
        assert_eq!(rendues.iter().map(|p| p.date).collect::<Vec<_>>(), [50, 30], "ni après la fin, ni celle d'un autre");
        assert!(rendues.iter().all(|p| p.joueurs.len() == 1 && p.joueurs[0].user_id == 1));
        assert!(rendues[0].joueurs[0].deroule.is_empty() && rendues[0].joueurs[0].kills == 12);
        let trop = (0..60).map(|d| partie(d, &[1])).collect();
        assert_eq!(alleger(trop, &BTreeSet::from([1]), 100).len(), SOIREE_MATCHS_MAX);
    }

    /// Le plus gros résumé possible tient dans une ligne, avec de la marge.
    #[test]
    fn le_plus_gros_resume_tient_dans_une_ligne() {
        let grand = u64::MAX;
        let joueur = JoueurSoiree { user_id: grand, agent: "x".repeat(20), score: u32::MAX, delta_rr: Some(-30), ..Default::default() };
        let partie = PartieSoiree { id: "x".repeat(36), date: grand, carte: "x".repeat(20), mode: "x".repeat(20), duree_s: 9999, joueurs: vec![joueur; 10] };
        let message = MsgRef { user_id: grand, ts: grand };
        let resume = ResumeSoiree {
            debut: grand,
            fin: grand,
            presents: vec![PresentSoiree { user_id: grand, secondes: u32::MAX }; SOIREE_PRESENTS_MAX],
            clips: vec![ClipSoiree { message, titre: "é".repeat(121), url: "x".repeat(300) }; SOIREE_CLIPS_MAX],
            parties: vec![partie; SOIREE_MATCHS_MAX],
        };
        let soiree = SoireePrevue { oui: vec![grand; 100], resume: Some(resume), ..Default::default() };
        let octets = serde_json::to_vec(&soiree).unwrap().len();
        assert!(octets < ki_protocol::MAX_LINE / 2, "{octets}");
    }

    /// Les clips partagés pendant la soirée, sans ceux d'un salon plus
    /// étroit ; et un clip effacé quitte le résumé.
    #[tokio::test(flavor = "multi_thread")]
    async fn les_clips_de_la_soiree() {
        let s = serveur("soirees-clips");
        let mut kevin = Membre::entrer(s.addr, "kevin").await;
        let nono = Membre::entrer(s.addr, "nono").await;
        let debut = now_millis();
        let s1 = proposer(&mut kevin, debut).await;
        en_vocal(&s, kevin.id, Some(VOCAL));
        vivre(&s, debut, debut + 10 * MINUTE);
        let id = |n: u8| ki_protocol::hex_encode(&[n; 8]);
        for n in 1..=3 {
            std::fs::create_dir_all(crate::clips::dossier(&s.state).join(id(n))).unwrap();
        }
        let lien = |n: u8| format!("https://exemple.test/files/{}/clip.mp4", id(n));
        let poster = |salon, qui, texte: &str| s.state.poster_membre(salon, qui, "essai", texte);
        cacher(&s, 2, true);
        let ts = poster(TEXTE, kevin.id, &format!("le beau tir\n{}", lien(1)));
        poster(2, kevin.id, &lien(2));
        poster(3, nono.id, &lien(3));
        poster(TEXTE, kevin.id, &format!("https://exemple.test/files/{}/photo.png", id(9)));
        en_vocal(&s, kevin.id, None);
        vivre(&s, debut + 10 * MINUTE + 10_000, debut + 45 * MINUTE);
        let clips = |s: &Serveur| s.state.history.soiree(TEXTE, s1.message).unwrap().resume.unwrap().clips;
        assert_eq!(clips(&s).len(), 1, "ni le salon caché, ni un absent, ni une photo : {:?}", clips(&s));
        assert_eq!((clips(&s)[0].titre.as_str(), &clips(&s)[0].url), ("le beau tir", &lien(1)));
        kevin.dire(&ClientMsg::Join { channel: TEXTE }).await;
        kevin.dire(&ClientMsg::DeleteMessage { message: MsgRef { user_id: kevin.id, ts } }).await;
        crate::essai::jusqu_a("le clip parti", || clips(&s).is_empty()).await;
    }
}
