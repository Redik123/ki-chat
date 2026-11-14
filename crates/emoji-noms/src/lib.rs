//! Les emoji et les mots qui les font trouver : « feu », « fire »,
//! « :joy: ». La liste vient d'Unicode (le crate `emojis`, ses noms anglais
//! et ses codes courts) ; les emoji courants ont en plus leurs mots
//! français, plus bas.
//!
//! Sans interface : le sélecteur d'emoji du PC (`ki-ui`) et la saisie de
//! l'appli mobile cherchent de la même façon.

use std::collections::HashMap;
use std::sync::OnceLock;

use emojis::{Emoji, Group};

/// Un emoji, et ce qui le fait trouver : ses mots français et anglais,
/// pliés (minuscules, sans accents).
struct Entree {
    emoji: &'static Emoji,
    francais: Vec<String>,
    anglais: Vec<String>,
    /// Son rang dans la liste française (les courants d'abord), ou le
    /// dernier s'il n'y est pas.
    priorite: usize,
}

/// Tous les emoji, dans l'ordre de leurs catégories, avec leurs mots.
fn entrees() -> &'static [Entree] {
    static ENTREES: OnceLock<Vec<Entree>> = OnceLock::new();
    ENTREES.get_or_init(|| {
        let mots = mots_francais();
        Group::iter()
            .flat_map(|groupe| groupe.emojis())
            .map(|emoji| {
                let (priorite, francais) = match mots.get(sans_selecteur(emoji.as_str()).as_str()) {
                    Some(&(rang, m)) => (rang, m.split(',').map(|p| plier(p.trim())).collect()),
                    None => (usize::MAX, Vec::new()),
                };
                let mut anglais = vec![plier(emoji.name())];
                anglais.extend(emoji.shortcodes().map(|s| plier(&s.replace('_', " "))));
                Entree { emoji, francais, anglais, priorite }
            })
            .collect()
    })
}

/// Les emoji qui répondent à `requete`, en français comme en anglais, les
/// meilleurs d'abord : l'emoji et son nom (français s'il en a un).
pub fn rechercher(requete: &str, max: usize) -> Vec<(&'static str, String)> {
    rechercher_si(requete, max, |_| true)
}

/// Comme [`rechercher`], parmi les emoji que `garder` accepte — ceux que
/// la police d'un PC sait peindre, par exemple.
pub fn rechercher_si(requete: &str, max: usize, garder: impl Fn(&Emoji) -> bool) -> Vec<(&'static str, String)> {
    chercher(&plier(requete.trim()), max, garder)
        .into_iter()
        .map(|e| (e.as_str(), nom(e).to_string()))
        .collect()
}

/// Les emoji qui répondent à `requete` (déjà pliée), `max` au plus. D'abord
/// une expression entière (« feu »), puis une expression qui commence par
/// elle (« cœur rouge » pour « cœur »), puis un mot exact pris au milieu
/// (« cœur en feu », « yeux en cœur »), puis un début de mot, puis un bout
/// de mot — le français avant l'anglais à chaque fois ; à égalité, les
/// courants d'abord (l'ordre de la liste française), puis l'ordre du
/// catalogue. « feu » donne 🔥 avant 🍀 (« feuilles »).
pub fn chercher(requete: &str, max: usize, garder: impl Fn(&Emoji) -> bool) -> Vec<&'static Emoji> {
    if requete.is_empty() {
        return Vec::new();
    }
    fn mots(phrases: &[String]) -> impl Iterator<Item = &str> {
        phrases.iter().flat_map(|p| std::iter::once(p.as_str()).chain(p.split([' ', '-', '\''])))
    }
    let phrase = |phrases: &[String]| phrases.iter().any(|p| p == requete);
    let en_tete = |phrases: &[String]| phrases.iter().any(|p| p.split([' ', '-', '\'']).next() == Some(requete));
    let exact = |phrases: &[String]| mots(phrases).any(|m| m == requete);
    let debut = |phrases: &[String]| mots(phrases).any(|m| m.starts_with(requete));
    let dedans = |phrases: &[String]| phrases.iter().any(|p| p.contains(requete));
    let mut trouves: Vec<(u8, usize, usize, &'static Emoji)> = entrees()
        .iter()
        .filter(|e| garder(e.emoji))
        .enumerate()
        .filter_map(|(rang, e)| {
            let score = [
                phrase(&e.francais),
                en_tete(&e.francais),
                exact(&e.francais),
                phrase(&e.anglais),
                exact(&e.anglais),
                debut(&e.francais),
                debut(&e.anglais),
                dedans(&e.francais),
                dedans(&e.anglais),
            ]
            .iter()
            .position(|&oui| oui)?;
            Some((score as u8, e.priorite, rang, e.emoji))
        })
        .collect();
    trouves.sort_by_key(|&(score, priorite, rang, _)| (score, priorite, rang));
    trouves.into_iter().take(max).map(|(_, _, _, e)| e).collect()
}

/// Le nom d'un emoji : le premier de ses mots français s'il en a, sinon son
/// nom anglais.
pub fn nom(emoji: &'static Emoji) -> &'static str {
    nom_fr(emoji).unwrap_or_else(|| emoji.name())
}

/// Le nom français d'un emoji, s'il en a un : le premier de ses mots.
pub fn nom_fr(emoji: &Emoji) -> Option<&'static str> {
    mots_francais().get(sans_selecteur(emoji.as_str()).as_str()).and_then(|(_, m)| m.split(',').next()).map(str::trim)
}

/// Un emoji sans ses sélecteurs de présentation : la même clé, qu'on l'écrive
/// avec ou sans.
fn sans_selecteur(emoji: &str) -> String {
    emoji.chars().filter(|&c| c != '\u{FE0F}' && c != '\u{FE0E}').collect()
}

/// En minuscules, sans accents : « Cœur » et « coeur » se trouvent pareil.
pub fn plier(texte: &str) -> String {
    let mut plie = String::with_capacity(texte.len());
    for c in texte.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'â' | 'ä' | 'á' | 'ã' => plie.push('a'),
            'é' | 'è' | 'ê' | 'ë' => plie.push('e'),
            'î' | 'ï' | 'í' | 'ì' => plie.push('i'),
            'ô' | 'ö' | 'ó' | 'ò' | 'õ' => plie.push('o'),
            'ù' | 'û' | 'ü' | 'ú' => plie.push('u'),
            'ç' => plie.push('c'),
            'ñ' => plie.push('n'),
            'ÿ' => plie.push('y'),
            'œ' => plie.push_str("oe"),
            'æ' => plie.push_str("ae"),
            '’' => plie.push('\''),
            c => plie.push(c),
        }
    }
    plie
}

/// Les mots français de chaque emoji qui en a, et son rang dans la liste.
fn mots_francais() -> &'static HashMap<String, (usize, &'static str)> {
    static MOTS: OnceLock<HashMap<String, (usize, &'static str)>> = OnceLock::new();
    MOTS.get_or_init(|| MOTS_FRANCAIS.iter().enumerate().map(|(rang, &(e, m))| (sans_selecteur(e), (rang, m))).collect())
}

/// Les emoji courants et leurs mots français — le premier sert de nom.
/// Les autres se trouvent par leur nom anglais et leur code court.
const MOTS_FRANCAIS: &[(&str, &str)] = &[
    // Smileys
    ("😀", "visage souriant, sourire, content, heureux"),
    ("😃", "grand sourire, content, joie"),
    ("😄", "sourire aux yeux rieurs, rire, joie"),
    ("😁", "sourire jusqu'aux oreilles, dents"),
    ("😂", "larmes de joie, mdr, lol, rire, pleurer de rire"),
    ("🤣", "mort de rire, mdr, ptdr, lol, rire"),
    ("😆", "rire aux éclats"),
    ("😅", "rire gêné, sueur, ouf"),
    ("🙂", "léger sourire"),
    ("🙃", "à l'envers, ironie"),
    ("😉", "clin d'œil"),
    ("😊", "sourire rougissant, content"),
    ("😇", "ange, innocent, auréole"),
    ("🥰", "amoureux, cœurs, adorer"),
    ("😍", "yeux en cœur, amoureux, j'adore"),
    ("🤩", "étoiles dans les yeux, waouh, génial"),
    ("😘", "bisou, baiser"),
    ("😋", "miam, délicieux, langue"),
    ("😛", "tirer la langue, taquin"),
    ("😜", "clin d'œil et langue, taquin"),
    ("🤪", "fou, dingue, zinzin"),
    ("😝", "langue et yeux plissés, beurk"),
    ("🤑", "argent, riche, fric"),
    ("🤗", "câlin, accolade"),
    ("🤭", "oups, main sur la bouche, rire caché"),
    ("🤫", "chut, silence, secret"),
    ("🤔", "réfléchir, hmm, penser, douter"),
    ("🤐", "bouche cousue, secret"),
    ("🤨", "sourcil levé, sceptique, louche"),
    ("😐", "neutre, blasé"),
    ("😑", "inexpressif, blasé"),
    ("😶", "sans voix, muet"),
    ("😏", "sourire en coin, narquois"),
    ("😒", "pas content, bof, blasé"),
    ("🙄", "yeux au ciel, lever les yeux"),
    ("😬", "grimace, malaise, oups"),
    ("😌", "soulagé, apaisé"),
    ("😔", "pensif, triste, déçu"),
    ("😪", "fatigué, sommeil"),
    ("🤤", "bave, envie, miam"),
    ("😴", "dormir, dodo, sommeil"),
    ("😷", "masque, malade"),
    ("🤒", "fièvre, malade, thermomètre"),
    ("🤢", "nausée, écœuré, beurk"),
    ("🤮", "vomir, dégoût, beurk"),
    ("🥵", "chaud, canicule, transpirer"),
    ("🥶", "froid, gelé, glacé"),
    ("😵", "étourdi, ko, sonné"),
    ("🤯", "tête qui explose, choqué"),
    ("🤠", "cowboy"),
    ("🥳", "fête, anniversaire, teuf"),
    ("😎", "cool, lunettes de soleil, classe"),
    ("🤓", "intello, geek, lunettes"),
    ("😕", "confus, perplexe"),
    ("😟", "inquiet, soucieux"),
    ("🙁", "pas content, triste"),
    ("☹️", "triste, mécontent"),
    ("😮", "bouche ouverte, surpris, oh"),
    ("😯", "étonné, surpris"),
    ("😲", "stupéfait, choqué"),
    ("😳", "gêné, rougir, choqué"),
    ("🥺", "yeux suppliants, s'il te plaît, mignon"),
    ("😦", "consterné"),
    ("😧", "angoissé"),
    ("😨", "peur, effrayé"),
    ("😰", "anxieux, sueur froide"),
    ("😥", "déçu mais soulagé"),
    ("😢", "pleurer, larme, triste"),
    ("😭", "pleurer fort, sanglots, triste"),
    ("😱", "cri, horreur, peur"),
    ("😖", "frustré, confus"),
    ("😣", "persévérer, effort"),
    ("😞", "déçu, déprimé"),
    ("😓", "sueur, dur"),
    ("😩", "épuisé, las"),
    ("😫", "crevé, fatigué"),
    ("🥱", "bâiller, ennui, fatigue"),
    ("😤", "souffler, rage, fier"),
    ("😡", "colère, rouge, énervé, fâché"),
    ("😠", "fâché, colère"),
    ("🤬", "jurer, insultes, rage"),
    ("😈", "diable souriant, malicieux"),
    ("👿", "diable en colère, démon"),
    ("💀", "crâne, mort, dead"),
    ("☠️", "tête de mort, poison, pirate"),
    ("💩", "caca, crotte"),
    ("🤡", "clown"),
    ("👻", "fantôme"),
    ("👽", "extraterrestre, alien"),
    ("🤖", "robot, bot"),
    ("🫡", "salut militaire, respect"),
    ("🫠", "fondre, gêne"),
    ("🥲", "sourire ému, larme de joie"),
    // Cœurs et symboles d'émotion
    ("❤️", "cœur rouge, amour, love"),
    ("🧡", "cœur orange"),
    ("💛", "cœur jaune"),
    ("💚", "cœur vert"),
    ("💙", "cœur bleu"),
    ("💜", "cœur violet"),
    ("🖤", "cœur noir"),
    ("🤍", "cœur blanc"),
    ("🤎", "cœur marron"),
    ("💔", "cœur brisé, rupture"),
    ("❤️‍🔥", "cœur en feu, passion"),
    ("💕", "deux cœurs, amour"),
    ("💖", "cœur étincelant"),
    ("💯", "cent, parfait, 100"),
    ("💢", "colère, énervement"),
    ("💥", "explosion, boum"),
    ("💫", "étourdi, étoile filante"),
    ("💦", "gouttes, sueur, eau"),
    ("💨", "vite, souffle, fuir"),
    ("💬", "bulle, message, parler"),
    ("💤", "dodo, sommeil, zzz"),
    // Mains et corps
    ("👋", "salut, coucou, bonjour, au revoir, main"),
    ("🤚", "dos de la main"),
    ("✋", "main levée, stop, high five, tope là"),
    ("🖐️", "main ouverte, cinq"),
    ("👌", "ok, parfait"),
    ("🤌", "doigts pincés, mais quoi"),
    ("✌️", "victoire, paix"),
    ("🤞", "doigts croisés, chance"),
    ("🤟", "je t'aime"),
    ("🤘", "rock, métal, cornes"),
    ("🤙", "appelle-moi, shaka"),
    ("👈", "à gauche, montrer"),
    ("👉", "à droite, montrer"),
    ("👆", "en haut"),
    ("👇", "en bas"),
    ("☝️", "index levé, attention"),
    ("👍", "pouce levé, ok, oui, d'accord, bien, j'aime"),
    ("👎", "pouce baissé, non, nul, j'aime pas"),
    ("✊", "poing levé"),
    ("👊", "poing, check"),
    ("🤛", "check à gauche, poing"),
    ("🤜", "check à droite, poing"),
    ("👏", "applaudir, bravo, clap"),
    ("🙌", "mains levées, hourra, youpi"),
    ("👐", "mains ouvertes"),
    ("🤝", "poignée de main, accord, deal"),
    ("🙏", "mains jointes, merci, prière, s'il te plaît, svp"),
    ("💪", "biceps, muscle, force, costaud"),
    ("🧠", "cerveau, intelligent"),
    ("👀", "yeux, regarder, mater"),
    ("👁️", "œil"),
    ("👅", "langue"),
    ("👄", "bouche, bisou"),
    ("🤷", "je sais pas, bof, haussement d'épaules"),
    ("🤦", "facepalm, désespoir, consterné"),
    ("🙋", "lever la main, moi"),
    ("🙅", "non, interdit, refus"),
    ("🙆", "ok, d'accord"),
    // Animaux et nature
    ("🐶", "chien"),
    ("🐱", "chat"),
    ("🐭", "souris"),
    ("🐰", "lapin"),
    ("🦊", "renard"),
    ("🐻", "ours"),
    ("🐼", "panda"),
    ("🐨", "koala"),
    ("🐯", "tigre"),
    ("🦁", "lion"),
    ("🐮", "vache"),
    ("🐷", "cochon"),
    ("🐸", "grenouille, crapaud"),
    ("🐵", "singe"),
    ("🙈", "singe qui ne voit rien, honte"),
    ("🙉", "singe qui n'entend rien"),
    ("🙊", "singe qui ne dit rien, oups"),
    ("🐔", "poule"),
    ("🐧", "pingouin, manchot"),
    ("🐦", "oiseau"),
    ("🦅", "aigle"),
    ("🦉", "hibou, chouette"),
    ("🐍", "serpent"),
    ("🐢", "tortue"),
    ("🦄", "licorne"),
    ("🐝", "abeille"),
    ("🦋", "papillon"),
    ("🐟", "poisson"),
    ("🐬", "dauphin"),
    ("🦈", "requin"),
    ("🐙", "pieuvre"),
    ("🌹", "rose, fleur"),
    ("🌸", "fleur de cerisier"),
    ("🌻", "tournesol"),
    ("🌳", "arbre"),
    ("🍀", "trèfle à quatre feuilles, chance"),
    ("🔥", "feu, flamme, chaud, incendie"),
    ("🌈", "arc-en-ciel"),
    ("☀️", "soleil"),
    ("🌙", "lune, croissant de lune"),
    ("⭐", "étoile"),
    ("🌟", "étoile brillante"),
    ("✨", "étincelles, brillant, magie"),
    ("⚡", "éclair, électrique, rapide"),
    ("❄️", "flocon, neige, froid"),
    ("🌊", "vague, mer"),
    ("💧", "goutte, eau"),
    // Nourriture
    ("🍕", "pizza"),
    ("🍔", "burger, hamburger"),
    ("🍟", "frites"),
    ("🌭", "hot-dog"),
    ("🌮", "tacos"),
    ("🍣", "sushi"),
    ("🍜", "ramen, nouilles"),
    ("🍩", "donut, beignet"),
    ("🍪", "cookie, biscuit"),
    ("🎂", "gâteau d'anniversaire"),
    ("🍰", "part de gâteau"),
    ("🍫", "chocolat"),
    ("🍿", "pop-corn"),
    ("🍎", "pomme"),
    ("🍌", "banane"),
    ("🍓", "fraise"),
    ("🍉", "pastèque"),
    ("🥐", "croissant"),
    ("🥖", "baguette, pain"),
    ("🧀", "fromage"),
    ("🍺", "bière"),
    ("🍻", "santé, trinquer, bières"),
    ("🍷", "vin"),
    ("🥂", "champagne, santé"),
    ("☕", "café"),
    ("🥤", "soda, boisson"),
    // Activités
    ("⚽", "ballon de foot, football"),
    ("🏀", "basket"),
    ("🏈", "football américain"),
    ("🎾", "tennis"),
    ("🏐", "volley"),
    ("🏓", "ping-pong"),
    ("🎮", "manette, jeu vidéo, jouer, gaming"),
    ("🕹️", "joystick, arcade"),
    ("🎯", "cible, dans le mille"),
    ("🎲", "dé, hasard"),
    ("♟️", "échecs, pion"),
    ("🏆", "trophée, victoire, gagné, champion"),
    ("🥇", "médaille d'or, premier"),
    ("🥈", "médaille d'argent, deuxième"),
    ("🥉", "médaille de bronze, troisième"),
    ("🏅", "médaille"),
    ("🎉", "cotillons, fête, bravo, confettis, youpi"),
    ("🎊", "confettis, fête"),
    ("🎁", "cadeau"),
    ("🎈", "ballon, fête"),
    ("🎵", "note de musique, musique"),
    ("🎶", "notes de musique, musique"),
    ("🎧", "casque audio, musique"),
    ("🎤", "micro, chanter, karaoké"),
    ("🎬", "clap de cinéma, film"),
    ("📸", "photo, flash"),
    ("🎨", "palette, peinture, art"),
    // Voyages
    ("🚗", "voiture"),
    ("🏎️", "voiture de course, rapide"),
    ("🚀", "fusée, décollage"),
    ("✈️", "avion"),
    ("🚂", "train"),
    ("🚲", "vélo"),
    ("🏠", "maison"),
    ("🏰", "château"),
    ("🌍", "terre, monde, planète"),
    ("⏰", "réveil, alarme, heure"),
    ("⌛", "sablier, attendre"),
    // Objets
    ("💻", "ordinateur portable, pc"),
    ("🖥️", "écran, ordinateur, pc"),
    ("⌨️", "clavier"),
    ("🖱️", "souris d'ordinateur"),
    ("📱", "téléphone, portable, smartphone"),
    ("📞", "combiné, appel, téléphone"),
    ("💡", "ampoule, idée"),
    ("💰", "sac d'argent, argent"),
    ("💸", "argent qui s'envole, dépense"),
    ("💎", "diamant, gemme"),
    ("🔑", "clé"),
    ("🔒", "cadenas fermé, verrouillé"),
    ("🔓", "cadenas ouvert, déverrouillé"),
    ("🔨", "marteau"),
    ("🛠️", "outils, réparer"),
    ("⚙️", "engrenage, réglages"),
    ("💣", "bombe"),
    ("🔫", "pistolet à eau"),
    ("🗡️", "dague, épée"),
    ("🛡️", "bouclier"),
    ("📦", "colis, paquet"),
    ("📝", "mémo, note, écrire"),
    ("📌", "punaise, épingle"),
    ("📎", "trombone"),
    ("✏️", "crayon"),
    ("📅", "calendrier, date"),
    ("📈", "graphique en hausse, hausse"),
    ("📉", "graphique en baisse, baisse"),
    ("🔔", "cloche, notification"),
    ("🔕", "cloche barrée, silence"),
    ("📢", "haut-parleur, annonce"),
    ("🔊", "volume fort, son"),
    ("🔇", "son coupé, muet"),
    ("💊", "pilule, médicament"),
    ("🗑️", "corbeille, poubelle"),
    // Symboles
    ("✅", "coche, validé, ok, fait"),
    ("☑️", "case cochée"),
    ("✔️", "coche"),
    ("❌", "croix, non, faux, erreur"),
    ("❓", "point d'interrogation, question, quoi"),
    ("❗", "point d'exclamation, attention"),
    ("‼️", "double exclamation"),
    ("⁉️", "exclamation et question"),
    ("⚠️", "attention, danger, avertissement"),
    ("🚫", "interdit, non"),
    ("⛔", "sens interdit, stop"),
    ("🔴", "rond rouge"),
    ("🟢", "rond vert"),
    ("🔵", "rond bleu"),
    ("⬆️", "flèche vers le haut"),
    ("⬇️", "flèche vers le bas"),
    ("➡️", "flèche vers la droite"),
    ("⬅️", "flèche vers la gauche"),
    ("🔄", "flèches en boucle, recharger"),
    ("➕", "plus"),
    ("➖", "moins"),
    ("♾️", "infini"),
    ("🆗", "ok"),
    ("🆕", "nouveau"),
    ("🆒", "cool"),
    ("🆘", "sos, aide"),
    ("🔞", "interdit aux moins de 18 ans"),
    // Drapeaux
    ("🏁", "drapeau à damier, arrivée, course"),
    ("🚩", "drapeau rouge, alerte"),
    ("🏳️", "drapeau blanc, abandon"),
    ("🏴‍☠️", "drapeau pirate"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plier_ote_majuscules_et_accents() {
        assert_eq!(plier("Cœur Éclaté à Noël"), "coeur eclate a noel");
    }

    /// En français comme en anglais, et le français d'abord.
    #[test]
    fn chercher_en_francais_et_en_anglais() {
        let premier = |q: &str| rechercher(q, 1).first().map(|(e, _)| e.to_string());
        assert_eq!(premier("feu").as_deref(), Some("🔥"));
        assert_eq!(premier("fire").as_deref(), Some("🔥"));
        assert_eq!(premier("coeur").as_deref(), Some("❤\u{fe0f}"));
        assert_eq!(premier("Cœur").as_deref(), Some("❤\u{fe0f}"));
        assert_eq!(premier("mdr").as_deref(), Some("😂"));
        assert_eq!(premier("joy").as_deref(), Some("😂"));
        assert_eq!(premier("pouce").as_deref(), Some("👍"));
        assert!(rechercher("zzzqqq", 8).is_empty());
        // Le nom rendu est le français quand il y en a un.
        assert_eq!(rechercher("fire", 1)[0].1, "feu");
    }

    /// Ce que `garder` écarte ne sort pas, et le reste garde son ordre.
    #[test]
    fn garder_ecarte_sans_deranger() {
        let tous: Vec<&str> = rechercher("coeur", 6).into_iter().map(|(e, _)| e).collect();
        let sans_le_premier: Vec<&str> =
            rechercher_si("coeur", 5, |e| e.as_str() != tous[0]).into_iter().map(|(e, _)| e).collect();
        assert_eq!(sans_le_premier, tous[1..]);
    }

    #[test]
    fn les_mots_francais_designent_de_vrais_emoji() {
        for (e, _) in MOTS_FRANCAIS {
            assert!(emojis::get(e).is_some(), "« {e} » n'est pas un emoji connu");
        }
    }

    #[test]
    fn tous_les_emoji_y_sont() {
        assert!(entrees().len() > 1000, "{} emoji", entrees().len());
    }
}
