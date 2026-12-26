//! La carte son coupée le reste, par tous les chemins qui l'ouvrent.
//!
//! Dans son propre binaire de test : l'interrupteur vaut pour tout le
//! processus, et ne se relève pas.
#![cfg(debug_assertions)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use ki_voice::materiel::{Materiel, Ordre};
use ki_voice::{medias, VoiceConfig, VoiceEngine};

#[test]
fn rien_ne_s_ouvre_ni_micro_ni_casque() {
    ki_voice::coupe::couper();
    assert!(ki_voice::coupe::est_coupee());

    // Le moteur, avec tout ce qui ouvre un flux : micro, casque, câble
    // virtuel pour les jeux. En natif puis par cpal.
    for natif in [true, false] {
        let mut cfg = VoiceConfig::new(1, [7; 32]);
        cfg.native_audio = natif;
        cfg.micro_jeux = Some("un câble".into());
        let parti = Arc::new(AtomicBool::new(false));
        let (_tx, rx) = mpsc::channel();
        let temoin = parti.clone();
        let emettre = Arc::new(move |_: &[u8]| {
            temoin.store(true, Ordering::SeqCst);
            true
        });
        let moteur = VoiceEngine::start(cfg, emettre, rx).expect("le moteur démarre sans carte son");
        moteur.set_transmit(true);
        std::thread::sleep(Duration::from_millis(400));
        let etat = moteur.stats();
        assert_eq!(etat.mic_peak, 0.0, "un micro a livré du son");
        assert_eq!(etat.packets_sent, 0);
        assert!(!parti.load(Ordering::SeqCst), "de la voix est partie");
    }
    // Aucune ouverture n'a même été tentée : chacune laisse une ligne au
    // journal audio, réussie ou refusée, et il n'en a pas.
    let journal = ki_voice::journal_snapshot();
    assert!(journal.iter().any(|(_, l)| l.contains("sans carte son")), "{journal:?}");
    for mot in ["micro ouvert", "sortie ouverte", "indisponible", "introuvable"] {
        assert!(!journal.iter().any(|(_, l)| l.contains(mot)), "« {mot} » dans {journal:?}");
    }

    // La sortie de la visionneuse, qui se passe du moteur : refusée par les
    // deux voies, la file ne se vide pas.
    for natif in [true, false] {
        let file = medias::File::new();
        file.set_pause(false);
        file.set_consommateur(medias::Consommateur::Seule);
        file.pousser(&[0.25; 4800]);
        let sortie = medias::SortieSeule::demarrer(file.clone(), None, natif, false);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(file.consommes(), 0, "du son est parti vers la carte (natif : {natif})");
        drop(sortie);
    }
    // Le son du système, pour les clips et les streams.
    assert!(ki_voice::jeu::SonSysteme::start(Arc::new(|_: &[f32]| {})).is_err(), "la boucle du système s'est ouverte");

    // Les volumes de la carte : pas même lus. Ce que la page montre est une
    // carte d'essai, réglée dans le vide.
    let materiel = Materiel::global();
    materiel.ordonner(Ordre::Suivre { entree: None, sortie: None });
    materiel.ordonner(Ordre::VolumeSortie(0.12));
    materiel.tenir_eveille();
    std::thread::sleep(Duration::from_millis(400));
    let etat = materiel.etat();
    for nom in [&etat.sortie_nom, &etat.entree_nom] {
        assert!(nom.as_deref().is_some_and(|n| n.ends_with("d'essai)")), "une vraie carte son a été lue : {nom:?}");
    }
    assert_eq!(etat.sortie.map(|v| v.scalaire), Some(0.12));

    // La G8, pareil : la vraie, branchée ou non, n'est pas ouverte.
    let g8 = ki_voice::g8::G8::globale();
    g8.tenir_eveillee();
    g8.ordonner(ki_voice::g8::Ordre::Scout(true));
    assert!(g8.est_d_essai(), "la vraie G8 a été ouverte");
    assert_eq!(g8.etat().scout, Some(true));
}
