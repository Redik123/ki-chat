//! Un cliquet sur ce que le client compose encore à la main au lieu de
//! passer par ki-ui : couleurs en dur, curseurs, listes et cases brutes
//! d'egui. Le nombre ne peut que baisser. Sans garde-fou, ils revenaient au
//! fil des ajouts (plan, section 3, « Adoption et qualité »).
//!
//! Le test échoue dans deux cas : un ajout (passe par ki-ui : `ui::curseur`,
//! `ui::segmente`, `ui::interrupteur`, `ui::Bouton`, les couleurs de
//! `theme`), ou un retrait sans baisser le plafond (baisse-le, que le
//! cliquet tienne le nouveau niveau).

use std::path::Path;

/// Ce qu'on compte, et combien il en reste au 16/11/2026.
const PLAFONDS: [(&str, usize); 8] = [
    ("Color32::from_rgb(", 36),
    ("Color32::from_rgba", 4),
    ("Slider::new(", 21),
    ("egui::Window::new(", 0),
    ("ComboBox::", 31),
    ("selectable_label(", 22),
    ("ui.checkbox(", 30),
    ("ui.button(", 13),
];

/// Les dessins : une image faite de formes a ses propres couleurs, les mêmes
/// dans tous les thèmes. Leurs couleurs, et elles seules, ne comptent pas.
const DESSINS: [&str; 1] = ["voeux_carte.rs"];

/// Les occurrences de `motif` dans les sources du client, commentaires
/// exclus.
fn compter(dossier: &Path, motif: &str) -> usize {
    let mut n = 0;
    for entree in std::fs::read_dir(dossier).unwrap().flatten() {
        let chemin = entree.path();
        if chemin.is_dir() {
            n += compter(&chemin, motif);
        } else if motif.starts_with("Color32") && DESSINS.iter().any(|d| chemin.ends_with(d)) {
            continue;
        } else if chemin.extension().is_some_and(|e| e == "rs") {
            let texte = std::fs::read_to_string(&chemin).unwrap();
            n += texte
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .map(|l| l.matches(motif).count())
                .sum::<usize>();
        }
    }
    n
}

#[test]
fn le_client_ne_compose_pas_plus_a_la_main_qu_avant() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut ecarts = Vec::new();
    for (motif, plafond) in PLAFONDS {
        let n = compter(&src, motif);
        if n > plafond {
            ecarts.push(format!("« {motif} » : {n} au lieu de {plafond} au plus — passe par ki-ui"));
        } else if n < plafond {
            ecarts.push(format!("« {motif} » : {n}, plafond à {plafond} — baisse le plafond à {n}"));
        }
    }
    assert!(ecarts.is_empty(), "\n{}", ecarts.join("\n"));
}
