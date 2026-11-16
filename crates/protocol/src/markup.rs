//! Découpage d'un message en fragments à peindre : liens, mentions, gras,
//! italique, barré, souligné, spoiler, code — et, en tête de ligne, les
//! citations, les listes et les titres.
//!
//! # Pourquoi un module à part
//!
//! C'est de la **logique pure** : une chaîne entre, une structure sort. Elle
//! se teste donc sans ouvrir de fenêtre, là où le rendu lui-même ne se juge
//! qu'à l'œil. Tout ce qui peut se tromper — une étoile isolée, un accent
//! coupé en deux, une mention qui déborde sur le mot suivant — est attrapé
//! ici plutôt qu'observé par trente personnes.
//!
//! # Ce qu'on ne fait pas
//!
//! Pas de Markdown complet. Ni tableaux, ni images, ni listes imbriquées : ce
//! sont des messages de chat, pas des documents. Les marques sont celles
//! qu'on tape sans y penser parce qu'elles viennent de Discord — `**gras**`,
//! `*italique*`, `~~barré~~`, `__souligné__`, `||spoiler||`, `` `code` `` et
//! les blocs triples, `[texte](adresse)` — plus les liens et les mentions. En
//! tête de ligne : `> ` cite, `- ` et `1. ` font une liste, `# ` un titre.
//! Et les tableaux à barres verticales, ceux qu'on colle depuis un tableur
//! (voir [`Tableau`]).
//!
//! Une marque ne s'imbrique pas dans une autre : ce qu'elle entoure est rendu
//! tel quel. Une barre oblique inverse devant une marque la rend au texte
//! (`\*pas penché\*`) ; devant autre chose, elle reste une barre oblique
//! inverse — un chemin Windows et « ¯\_(ツ)_/¯ » passent entiers.
//!
//! # Le texte reçu vient de quelqu'un d'autre
//!
//! Il a déjà traversé `safe_display` côté protocole (caractères de contrôle et
//! commandes bidirectionnelles retirés). Ce module n'ajoute pas de règle de
//! sécurité : il découpe, et ne rend jamais que des tranches du texte reçu —
//! jamais de chaîne construite, jamais de contenu réinterprété.

/// Un fragment d'une ligne, tel qu'il se peint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fragment<'a> {
    Texte(&'a str),
    Lien(&'a str),
    /// Une mention. `moi` distingue « on parle de moi » de « on parle de
    /// quelqu'un » : la première mérite d'attirer l'œil, la seconde non.
    Mention { pseudo: &'a str, moi: bool },
    Gras(&'a str),
    Italique(&'a str),
    Barre(&'a str),
    Souligne(&'a str),
    /// Caché tant que le lecteur n'a pas choisi de le voir.
    Spoiler(&'a str),
    Code(&'a str),
    /// `[texte](adresse)` : un lien montré sous un autre nom. Jamais sous
    /// celui d'une autre adresse — voir [`lien_nomme`].
    LienNomme { texte: &'a str, url: &'a str },
}

/// Un bloc de message. Les blocs de code sortent du fil de la phrase : ils
/// occupent leur propre espace, sans retour à la ligne automatique.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bloc<'a> {
    Ligne(Vec<Fragment<'a>>),
    /// `langue` : le mot collé à la clôture ouvrante (« ```rust »), quand
    /// c'est le nom d'un langage — il n'est pas du code.
    Code { langue: Option<&'a str>, code: &'a str },
    /// `> ` en tête de ligne.
    Citation(Vec<Fragment<'a>>),
    /// `- ` ou `* ` en tête de ligne.
    Puce(Vec<Fragment<'a>>),
    /// `1. ` en tête de ligne. `numero` est ce que l'auteur a écrit, sans
    /// le point : on ne renumérote pas à sa place.
    Numero { numero: &'a str, ligne: Vec<Fragment<'a>> },
    /// `# `, `## ` ou `### ` en tête de ligne : `niveau` vaut 1, 2 ou 3.
    Titre { niveau: u8, ligne: Vec<Fragment<'a>> },
    /// Des lignes à barres verticales sous une ligne de tirets.
    Tableau(Tableau<'a>),
}

impl<'a> Bloc<'a> {
    /// Les fragments d'un bloc d'une ligne ; aucun pour un bloc de code, qui
    /// est du texte cité et rien d'autre, ni pour un tableau, qui en a par
    /// case — [`Bloc::chaque_fragment`] les parcourt tous.
    pub fn fragments(&self) -> &[Fragment<'a>] {
        match self {
            Bloc::Code { .. } | Bloc::Tableau(_) => &[],
            Bloc::Ligne(f) | Bloc::Citation(f) | Bloc::Puce(f) => f,
            Bloc::Numero { ligne, .. } | Bloc::Titre { ligne, .. } => ligne,
        }
    }

    /// Tous les fragments du bloc, cases d'un tableau comprises.
    pub fn chaque_fragment(&self, mut voir: impl FnMut(&Fragment<'a>)) {
        match self {
            Bloc::Tableau(t) => {
                t.entetes.iter().chain(t.lignes.iter().flatten()).flat_map(|c| &c.fragments).for_each(voir)
            }
            autre => autre.fragments().iter().for_each(&mut voir),
        }
    }
}

/// Un tableau, écrit comme en Markdown :
///
/// ```text
/// | Joueur | Victoires |
/// |--------|----------:|
/// | drion  |        12 |
/// ```
///
/// Chaque ligne commence par une barre verticale, et la deuxième n'est faite
/// que de tirets (et de deux-points, qui alignent) : c'est elle qui fait le
/// tableau, sans elle ce sont des lignes ordinaires. Chaque ligne a autant de
/// cases que l'en-tête — celles qui manquent sont vides, celles en trop
/// tombent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tableau<'a> {
    pub entetes: Vec<Cellule<'a>>,
    pub alignements: Vec<Alignement>,
    pub lignes: Vec<Vec<Cellule<'a>>>,
}

/// Une case : ce que l'auteur a écrit, et ce qui s'en peint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cellule<'a> {
    pub brut: &'a str,
    pub fragments: Vec<Fragment<'a>>,
}

/// Ce que disent les deux-points de la ligne de tirets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alignement {
    Gauche,
    Centre,
    Droite,
}

/// Au-delà, ce n'est plus un tableau qu'on lit dans un message.
const COLONNES_MAX: usize = 16;
/// Ni au-delà de cent lignes. Chaque ligne est complétée à la largeur du
/// tableau : sans borne, un message de 4 000 caractères — seize colonnes,
/// puis deux mille lignes d'une barre — devenait trente mille cases, près
/// d'un mégaoctet de HTML chez chaque invité, et autant de cases à poser
/// dans chaque appli.
const LIGNES_MAX: usize = 100;

impl Tableau<'_> {
    /// Le nombre d'une case, si elle en est un : « 12 », « 3,5 », « 1 250 »,
    /// « 48 % », « -7 ».
    pub fn nombre(brut: &str) -> Option<f64> {
        let serre: String = brut
            .trim()
            .trim_end_matches('%')
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '\u{202f}' && *c != '\u{a0}')
            .map(|c| if c == ',' { '.' } else { c })
            .collect();
        if serre.is_empty() || !serre.chars().any(|c| c.is_ascii_digit()) {
            return None;
        }
        serre.parse::<f64>().ok().filter(|n| n.is_finite())
    }

    /// La colonne ne tient-elle que des nombres (et des cases vides) ? Elle
    /// se trie alors par valeur, et s'aligne à droite.
    pub fn est_chiffree(&self, colonne: usize) -> bool {
        let mut pleines = self.lignes.iter().filter_map(|l| l.get(colonne)).filter(|c| !c.brut.is_empty()).peekable();
        pleines.peek().is_some() && pleines.all(|c| Self::nombre(c.brut).is_some())
    }

    /// Les lignes dans l'ordre du tri par `colonne` : par valeur si elle est
    /// chiffrée, sinon par ordre alphabétique sans la casse. Les cases vides
    /// vont à la fin dans les deux sens, et les ex æquo gardent leur ordre
    /// d'origine.
    pub fn ordre(&self, colonne: usize, croissant: bool) -> Vec<usize> {
        let case = |ligne: usize| self.lignes[ligne].get(colonne).map_or("", |c| c.brut);
        let chiffree = self.est_chiffree(colonne);
        let mut ordre: Vec<usize> = (0..self.lignes.len()).collect();
        ordre.sort_by(|&a, &b| {
            let (ca, cb) = (case(a), case(b));
            match (ca.is_empty(), cb.is_empty()) {
                (true, true) => return std::cmp::Ordering::Equal,
                (true, false) => return std::cmp::Ordering::Greater,
                (false, true) => return std::cmp::Ordering::Less,
                (false, false) => {}
            }
            let sens = if chiffree {
                Self::nombre(ca).partial_cmp(&Self::nombre(cb)).unwrap_or(std::cmp::Ordering::Equal)
            } else {
                ca.to_lowercase().cmp(&cb.to_lowercase())
            };
            if croissant {
                sens
            } else {
                sens.reverse()
            }
        });
        ordre
    }

    /// Le tableau en texte à tabulations, une ligne par ligne : ce qu'un
    /// tableur prend tel quel quand on le colle.
    pub fn en_tabulations(&self) -> String {
        let ligne = |cases: &[Cellule<'_>]| {
            cases.iter().map(|c| c.brut.replace("\\|", "|").replace('\t', " ")).collect::<Vec<_>>().join("\t")
        };
        let mut texte = ligne(&self.entetes);
        for l in &self.lignes {
            texte.push('\n');
            texte.push_str(&ligne(l));
        }
        texte
    }
}

/// Du texte copié d'un tableur — des lignes, des cases séparées par des
/// tabulations — devient le tableau qu'on écrirait à la main. Rien si ce
/// n'en est pas un : moins de deux lignes ou de deux colonnes, ou des lignes
/// qui n'ont pas toutes le même nombre de cases.
pub fn tableau_depuis_tabulations(texte: &str) -> Option<String> {
    let lignes: Vec<Vec<&str>> = texte
        .trim_end_matches(['\n', '\r'])
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).split('\t').map(str::trim).collect())
        .collect();
    let colonnes = lignes.first()?.len();
    if lignes.len() < 2 || !(2..=COLONNES_MAX).contains(&colonnes) || lignes.iter().any(|l| l.len() != colonnes) {
        return None;
    }
    let ecrire = |cases: &[&str]| format!("| {} |", cases.iter().map(|c| c.replace('|', "\\|")).collect::<Vec<_>>().join(" | "));
    let mut tableau = ecrire(&lignes[0]);
    tableau.push('\n');
    tableau.push_str(&format!("|{}", "---|".repeat(colonnes)));
    for l in &lignes[1..] {
        tableau.push('\n');
        tableau.push_str(&ecrire(l));
    }
    Some(tableau)
}

/// Les cases d'une ligne de tableau, telles qu'écrites ; rien si la ligne ne
/// commence pas par une barre verticale seule.
///
/// Ce qui sépare deux cases est une barre **seule** : une barre échappée
/// (`\|`) reste dans sa case, et une double barre aussi — c'est un spoiler,
/// pas deux colonnes. Une case vide s'écrit donc avec une espace : `| |`.
fn cases_brutes(ligne: &str) -> Option<Vec<&str>> {
    let ligne = ligne.trim();
    let octets = ligne.as_bytes();
    let separe = |i: usize| {
        octets[i] == b'|'
            && (i == 0 || !matches!(octets[i - 1], b'|' | b'\\'))
            && octets.get(i + 1) != Some(&b'|')
    };
    if octets.is_empty() || !separe(0) {
        return None;
    }
    let mut cases = Vec::new();
    let mut debut = 1;
    for i in 1..octets.len() {
        if separe(i) {
            cases.push(ligne[debut..i].trim());
            debut = i + 1;
        }
    }
    // Sans barre pour la fermer, la dernière case va jusqu'au bout.
    if debut < ligne.len() || cases.is_empty() {
        cases.push(ligne[debut..].trim());
    }
    Some(cases)
}

/// L'alignement que dit une case de la ligne de tirets, si c'en est une :
/// des tirets, avec ou sans deux-points aux bouts.
fn alignement(case: &str) -> Option<Alignement> {
    let (gauche, droite) = (case.starts_with(':'), case.len() > 1 && case.ends_with(':'));
    let tirets = case.trim_matches(':');
    if tirets.is_empty() || !tirets.bytes().all(|o| o == b'-') {
        return None;
    }
    Some(match (gauche, droite) {
        (true, true) => Alignement::Centre,
        (false, true) => Alignement::Droite,
        _ => Alignement::Gauche,
    })
}

/// Le tableau qui commence à la première de ces lignes, et combien il en
/// prend.
fn tableau_a<'a>(lignes: &[&'a str], membres: &[&str], moi: Option<&str>) -> Option<(Tableau<'a>, usize)> {
    let entetes = cases_brutes(lignes.first()?)?;
    let alignements: Vec<Alignement> = cases_brutes(lignes.get(1)?)?.into_iter().map(alignement).collect::<Option<_>>()?;
    if alignements.len() != entetes.len() || entetes.len() > COLONNES_MAX {
        return None;
    }
    let case = |brut: &'a str| Cellule { brut, fragments: fragments(brut, membres, moi) };
    let mut tableau =
        Tableau { entetes: entetes.into_iter().map(case).collect(), alignements, lignes: Vec::new() };
    let mut prises = 2;
    for &ligne in &lignes[2..] {
        let Some(mut cases) = cases_brutes(ligne) else { break };
        // Trop long pour un tableau : tout reste du texte, tel qu'écrit.
        if tableau.lignes.len() >= LIGNES_MAX {
            return None;
        }
        cases.resize(tableau.entetes.len(), "");
        tableau.lignes.push(cases.into_iter().map(case).collect());
        prises += 1;
    }
    Some((tableau, prises))
}

/// Découpe un message en blocs.
///
/// `membres` sert à reconnaître les mentions : `@` suivi d'un pseudo **connu**.
/// Sans cette liste, `@` n'importe quoi passerait pour une mention, et une
/// adresse électronique écrite dans un message deviendrait un surlignage.
///
/// `moi` est le pseudo de celui qui lit, pour distinguer sa propre mention.
pub fn decouper<'a>(texte: &'a str, membres: &[&str], moi: Option<&str>) -> Vec<Bloc<'a>> {
    let mut blocs = Vec::new();
    let mut reste = texte;

    while let Some(debut) = reste.find("```") {
        // Ce qui précède la clôture ouvrante est du texte ordinaire — moins le
        // saut de ligne qui la précède, lequel appartient à la clôture et non
        // au texte. Sans ce retrait, tout bloc de code s'ouvrait sur une ligne
        // vide et s'en refermait d'une autre.
        pousser_lignes(&mut blocs, sans_fin_de_ligne(&reste[..debut]), membres, moi);
        let apres = &reste[debut + 3..];
        match apres.find("```") {
            Some(fin) => {
                blocs.push(bloc_de_code(&apres[..fin]));
                reste = sans_debut_de_ligne(&apres[fin + 3..]);
            }
            None => {
                // Clôture jamais refermée : on prend tout ce qui suit. Le
                // contraire — traiter les trois accents graves comme du texte
                // — ferait apparaître un bloc de code puis disparaître au
                // caractère suivant, pendant qu'on tape.
                blocs.push(bloc_de_code(apres));
                reste = "";
            }
        }
    }
    pousser_lignes(&mut blocs, reste, membres, moi);
    blocs
}

/// Les langages qu'on reconnaît derrière une clôture ouvrante. Une liste, et
/// non « n'importe quel mot » : « ```oui » suivi d'une ligne est un bloc qui
/// commence par « oui », pas un bloc écrit en oui.
const LANGAGES: &[&str] = &[
    "bash", "bat", "c", "c#", "c++", "cmd", "cpp", "cs", "csharp", "css", "diff", "go", "graphique", "html", "ini", "java",
    "javascript", "js", "json", "kotlin", "kt", "log", "lua", "markdown", "md", "php", "powershell", "ps1", "py",
    "python", "rb", "rs", "ruby", "rust", "sh", "sql", "swift", "text", "toml", "ts", "txt", "typescript", "xml",
    "yaml", "yml",
];

/// Le bloc de code entre deux clôtures : sa langue si la première ligne la
/// nomme, et le code sans elle.
fn bloc_de_code(entre: &str) -> Bloc<'_> {
    if let Some((tete, suite)) = entre.split_once('\n') {
        let mot = tete.strip_suffix('\r').unwrap_or(tete);
        if LANGAGES.iter().any(|l| l.eq_ignore_ascii_case(mot)) {
            return Bloc::Code { langue: Some(mot), code: suite.trim_end_matches(['\n', '\r']) };
        }
    }
    Bloc::Code { langue: None, code: nettoyer_bloc(entre) }
}

/// Retire le saut de ligne d'ouverture et l'espace de fermeture d'un bloc de
/// code, sans toucher à son indentation.
fn nettoyer_bloc(bloc: &str) -> &str {
    sans_debut_de_ligne(bloc).trim_end_matches(['\n', '\r'])
}

/// Retire **un** saut de ligne en tête. Un seul : une ligne vraiment vide,
/// voulue par l'auteur, reste une ligne vide.
fn sans_debut_de_ligne(texte: &str) -> &str {
    texte
        .strip_prefix("\r\n")
        .or_else(|| texte.strip_prefix('\n'))
        .unwrap_or(texte)
}

/// Retire **un** saut de ligne en fin, même raison.
fn sans_fin_de_ligne(texte: &str) -> &str {
    match texte.strip_suffix('\n') {
        Some(t) => t.strip_suffix('\r').unwrap_or(t),
        None => texte,
    }
}

fn pousser_lignes<'a>(
    blocs: &mut Vec<Bloc<'a>>,
    texte: &'a str,
    membres: &[&str],
    moi: Option<&str>,
) {
    if texte.is_empty() {
        return;
    }
    let lignes: Vec<&str> = texte.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut i = 0;
    while i < lignes.len() {
        if let Some((tableau, prises)) = tableau_a(&lignes[i..], membres, moi) {
            blocs.push(Bloc::Tableau(tableau));
            i += prises;
        } else {
            blocs.push(bloc_de(lignes[i], membres, moi));
            i += 1;
        }
    }
}

/// Le bloc d'une ligne : ce que dit sa tête, sinon une ligne ordinaire.
///
/// La marque est suivie d'une espace, toujours : « #général », « >:( » et
/// « -5 » restent ce qu'ils sont. Et il faut quelque chose derrière — un
/// tiret seul n'est pas une liste.
fn bloc_de<'a>(ligne: &'a str, membres: &[&str], moi: Option<&str>) -> Bloc<'a> {
    let lire = |reste: &'a str| fragments(reste, membres, moi);
    if ligne == ">" {
        return Bloc::Citation(lire(""));
    }
    if let Some(reste) = ligne.strip_prefix("> ") {
        return Bloc::Citation(lire(reste));
    }
    let plein = |reste: &&str| !reste.trim().is_empty();
    if let Some(reste) = ligne.strip_prefix("- ").or_else(|| ligne.strip_prefix("* ")).filter(plein) {
        return Bloc::Puce(lire(reste));
    }
    let dieses = ligne.bytes().take_while(|o| *o == b'#').count();
    if (1..=3).contains(&dieses) {
        if let Some(reste) = ligne[dieses..].strip_prefix(' ').filter(plein) {
            return Bloc::Titre { niveau: dieses as u8, ligne: lire(reste) };
        }
    }
    let chiffres = ligne.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=3).contains(&chiffres) {
        if let Some(reste) = ligne[chiffres..].strip_prefix(". ").filter(plein) {
            return Bloc::Numero { numero: &ligne[..chiffres], ligne: lire(reste) };
        }
    }
    Bloc::Ligne(lire(ligne))
}

/// Découpe une ligne en fragments.
///
/// L'ordre des reconnaissances n'est pas indifférent. Le code littéral passe
/// **en premier** : ce qu'il contient ne doit être réinterprété par personne,
/// et écrire `` `**` `` doit donner deux étoiles, pas du gras avorté. Les
/// liens ensuite, avant le gras : une adresse peut contenir des étoiles.
fn fragments<'a>(ligne: &'a str, membres: &[&str], moi: Option<&str>) -> Vec<Fragment<'a>> {
    let mut out = Vec::new();
    let octets = ligne.as_bytes();
    let mut debut = 0usize;
    let mut i = 0usize;

    while i < ligne.len() {
        // On ne coupe jamais au milieu d'un caractère : le texte reçu est de
        // l'UTF-8 quelconque, accents et émojis compris.
        if !ligne.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let reste = &ligne[i..];

        // 0. La barre oblique inverse rend une marque au texte. Seulement
        //    devant une marque : partout ailleurs elle reste elle-même, et
        //    « C:\Users », « \\serveur » ou « ¯\_(ツ)_/¯ » passent entiers.
        if octets[i] == b'\\' {
            if let Some(signes) = marque_echappee(&reste[1..], i == 0) {
                pousser_texte(&mut out, &ligne[debut..i]);
                debut = i + 1;
                i += 1 + signes;
                continue;
            }
        }

        // 1. Code littéral.
        if octets[i] == b'`' {
            if let Some(fin) = reste[1..].find('`') {
                let contenu = &reste[1..1 + fin];
                if !contenu.is_empty() {
                    pousser_texte(&mut out, &ligne[debut..i]);
                    out.push(Fragment::Code(contenu));
                    i += 1 + fin + 1;
                    debut = i;
                    continue;
                }
            }
        }

        // 2. Liens.
        if reste.starts_with("http://") || reste.starts_with("https://") {
            let fin = reste.find(char::is_whitespace).map_or(ligne.len(), |o| i + o);
            let lien = rogner_ponctuation(&ligne[i..fin]);
            pousser_texte(&mut out, &ligne[debut..i]);
            out.push(Fragment::Lien(lien));
            i += lien.len();
            debut = i;
            continue;
        }
        if octets[i] == b'[' {
            if let Some((texte, url, longueur)) = lien_nomme(reste) {
                pousser_texte(&mut out, &ligne[debut..i]);
                out.push(Fragment::LienNomme { texte, url });
                i += longueur;
                debut = i;
                continue;
            }
        }

        // 3. Les marques qui entourent — le double avant le simple, sans quoi
        //    `**gras**` se lirait comme un italique vide suivi de texte.
        //
        //    Un drapeau explicite, et non une comparaison de curseurs : la
        //    première version testait `debut == i`, ce qui est vrai au tout
        //    premier caractère comme après chaque balise — et bouclait donc
        //    sans jamais avancer. Les tests ont pendu au lieu d'échouer, ce
        //    qui est la façon la plus désagréable d'apprendre qu'on s'est
        //    trompé.
        let mut balise_trouvee = false;
        for (marque, fabrique) in [
            ("**", Fragment::Gras as fn(&'a str) -> Fragment<'a>),
            ("__", Fragment::Souligne as fn(&'a str) -> Fragment<'a>),
            ("~~", Fragment::Barre as fn(&'a str) -> Fragment<'a>),
            ("||", Fragment::Spoiler as fn(&'a str) -> Fragment<'a>),
            ("*", Fragment::Italique as fn(&'a str) -> Fragment<'a>),
        ] {
            if let Some(contenu) = entoure(reste, marque) {
                // Le souligné ne se prend pas au milieu d'un mot : les
                // noms à tirets bas (`ma__variable__x`) restent entiers.
                let fin = i + marque.len() * 2 + contenu.len();
                if marque == "__" && (colle_a_un_mot(ligne[..i].chars().next_back()) || colle_a_un_mot(ligne[fin..].chars().next())) {
                    continue;
                }
                pousser_texte(&mut out, &ligne[debut..i]);
                out.push(fabrique(contenu));
                i += marque.len() * 2 + contenu.len();
                debut = i;
                balise_trouvee = true;
                break;
            }
        }
        if balise_trouvee {
            continue;
        }

        // 4. Mentions.
        if octets[i] == b'@' {
            if let Some(pseudo) = mention(&reste[1..], membres) {
                pousser_texte(&mut out, &ligne[debut..i]);
                let moi = moi.is_some_and(|m| m.eq_ignore_ascii_case(pseudo));
                out.push(Fragment::Mention { pseudo, moi });
                i += 1 + pseudo.len();
                debut = i;
                continue;
            }
        }

        i += 1;
    }
    pousser_texte(&mut out, &ligne[debut..]);
    if out.is_empty() {
        out.push(Fragment::Texte(""));
    }
    out
}

fn pousser_texte<'a>(out: &mut Vec<Fragment<'a>>, texte: &'a str) {
    if !texte.is_empty() {
        out.push(Fragment::Texte(texte));
    }
}

/// Le contenu entouré par `marque`, s'il y en a un et qu'il n'est pas vide.
///
/// Refuse le contenu vide et celui qui commence par une espace : `a * b * c`
/// est de l'arithmétique, pas de l'italique, et le traiter autrement
/// transformerait la moitié des messages en charabia penché.
fn entoure<'a>(reste: &'a str, marque: &str) -> Option<&'a str> {
    let apres = reste.strip_prefix(marque)?;
    if apres.starts_with(' ') || apres.starts_with(marque) {
        return None;
    }
    let fin = apres.find(marque)?;
    let contenu = &apres[..fin];
    if contenu.is_empty() || contenu.ends_with(' ') {
        return None;
    }
    Some(contenu)
}

fn colle_a_un_mot(voisin: Option<char>) -> bool {
    voisin.is_some_and(|c| c.is_alphanumeric() || c == '_')
}

/// Ce qui suit une barre oblique inverse est-il une marque ? Rend alors le
/// nombre d'octets à laisser au texte : toute la suite du même signe, pour
/// que `\**` ne laisse pas une étoile ouvrir un italique.
///
/// `en_tete` : au début d'une ligne, les marques de bloc s'échappent aussi.
fn marque_echappee(suite: &str, en_tete: bool) -> Option<usize> {
    let de_bloc = en_tete && (suite.starts_with('>') || suite.starts_with('#') || suite.starts_with("- "));
    let en_ligne = ["*", "`", "[", "~~", "__", "|"].iter().any(|m| suite.starts_with(m));
    if !(de_bloc || en_ligne) {
        return None;
    }
    let signe = suite.as_bytes()[0];
    Some(suite.bytes().take_while(|o| *o == signe).count())
}

/// `[texte](adresse)` en tête de `reste` : le texte, l'adresse, et la
/// longueur du tout en octets.
///
/// Un lien nommé peut mentir sur sa destination. Deux garde-fous : l'adresse
/// commence par `http://` ou `https://`, et le texte ne ressemble pas
/// lui-même à une adresse — « [banque.fr](https://ailleurs.example) » reste
/// du texte, où l'adresse vraie se lit. Le client montre de toute façon
/// l'adresse au survol.
fn lien_nomme(reste: &str) -> Option<(&str, &str, usize)> {
    let apres = reste.strip_prefix('[')?;
    let fin_texte = apres.find("](")?;
    let texte = &apres[..fin_texte];
    if texte.trim().is_empty() || texte.contains('[') || ressemble_a_une_adresse(texte) {
        return None;
    }
    let suite = &apres[fin_texte + 2..];
    let schema = ["http://", "https://"].into_iter().find(|s| suite.starts_with(s))?;
    // L'adresse va jusqu'à la parenthèse qui ferme le lien ; celles qu'elle
    // ouvre elle-même se comptent — une adresse Wikipédia en contient.
    let mut ouvertes = 0usize;
    let mut fin = None;
    for (o, c) in suite.char_indices() {
        match c {
            c if c.is_whitespace() => return None,
            '(' => ouvertes += 1,
            ')' if ouvertes == 0 => {
                fin = Some(o);
                break;
            }
            ')' => ouvertes -= 1,
            _ => {}
        }
    }
    let fin = fin?;
    if fin <= schema.len() {
        return None;
    }
    Some((texte, &suite[..fin], 1 + fin_texte + 2 + fin + 1))
}

/// Le texte d'un lien nommé se donne-t-il pour une adresse ? Un schéma, un
/// « www. », ou un mot qui **commence** comme un nom de domaine : « banque.fr »,
/// mais aussi « github.com/Redik123/ki-chat », « banque.fr:443 » ou
/// « banque.fr?x » — l'hôte est ce qui précède le chemin, le port, la requête
/// ou l'ancre. Ne regarder que la fin du mot laissait passer toute adresse
/// suivie d'un chemin : le lien affichait GitHub et menait ailleurs.
fn ressemble_a_une_adresse(texte: &str) -> bool {
    // Les points qui n'en sont pas (« github․com », U+2024) se lisent comme
    // des points : c'est ce que voit le lecteur.
    let bas: String = texte
        .to_lowercase()
        .chars()
        .map(|c| if matches!(c, '\u{2024}' | '\u{3002}' | '\u{ff0e}' | '\u{ff61}') { '.' } else { c })
        .collect();
    if bas.contains("://") || bas.contains("www.") {
        return true;
    }
    bas.split_whitespace().any(|mot| {
        let mot = mot.trim_start_matches(|c: char| !c.is_alphanumeric());
        let hote = mot.split(['/', ':', '?', '#']).next().unwrap_or(mot);
        let hote = hote.trim_end_matches(|c: char| !c.is_alphanumeric());
        hote.rsplit_once('.').is_some_and(|(avant, extension)| {
            !avant.is_empty() && extension.len() >= 2 && extension.chars().all(|c| c.is_ascii_alphabetic())
        })
    })
}

/// Le pseudo mentionné à cet endroit, s'il en est un connu.
///
/// Le **plus long** d'abord : sans ça, `@marie-claire` s'arrêterait à `@marie`
/// si les deux comptes existent, et surlignerait la mauvaise personne.
fn mention<'a>(apres_arobase: &'a str, membres: &[&str]) -> Option<&'a str> {
    let mut meilleur: Option<&'a str> = None;
    for membre in membres {
        if membre.is_empty() {
            continue;
        }
        // `split_at_checked` et non `[..n]` : la longueur du pseudo, en
        // octets, peut tomber au milieu d'un caractère du message. Face à
        // « kevin » (5 octets), « @bob ça va » se coupait dans le « ç », et
        // la panique — `panic = "abort"` — fermait ki-chat chez tous ceux
        // qui recevaient le message. Trop court ou coupé : pas ce pseudo.
        let Some((debut, suite)) = apres_arobase.split_at_checked(membre.len()) else {
            continue;
        };
        if !debut.eq_ignore_ascii_case(membre) {
            continue;
        }
        // La mention doit se terminer sur une frontière : `@marie` ne
        // s'accroche pas au milieu de `@mariette`.
        let fin_nette = suite
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '-');
        if !fin_nette {
            continue;
        }
        if meilleur.is_none_or(|m| m.len() < debut.len()) {
            meilleur = Some(debut);
        }
    }
    meilleur
}

/// Retire la ponctuation qu'une phrase colle à la fin d'une adresse.
///
/// « regarde https://exemple.fr/page. » : le point appartient à la phrase, pas
/// à l'adresse. Les parenthèses se comptent, en revanche — une adresse
/// Wikipédia en contient légitimement.
fn rogner_ponctuation(lien: &str) -> &str {
    let mut fin = lien.len();
    while fin > 0 {
        let dernier = lien[..fin].chars().next_back().unwrap();
        let a_rogner = matches!(dernier, '.' | ',' | ';' | ':' | '!' | '?' | '»' | '"' | '\'')
            || (dernier == ')' && lien[..fin].matches('(').count() < lien[..fin].matches(')').count());
        if !a_rogner {
            break;
        }
        fin -= dernier.len_utf8();
    }
    &lien[..fin]
}

/// Un graphique : un bloc de code dont le langage est `graphique`, et qui
/// contient un objet JSON —
///
/// ```text
/// {"type": "barres", "titre": "Victoires", "unite": "", "x": ["drion", "Kevin"],
///  "series": [{"nom": "cette semaine", "valeurs": [12, 3]}]}
/// ```
///
/// C'est Claude qui en écrit, quand une tendance ou un écart se lit mieux
/// dessinés ; un membre peut aussi. Ce qui ne se lit pas comme un graphique
/// reste un bloc de code : rien ne se perd.
#[derive(Debug, Clone, PartialEq)]
pub struct Graphique {
    pub genre: GenreGraphique,
    pub titre: String,
    /// Ce que mesurent les valeurs : « % », « kills »… Vide si rien.
    pub unite: String,
    /// Une étiquette par position : les joueurs, les jours.
    pub x: Vec<String>,
    pub series: Vec<Serie>,
}

/// Barres pour comparer, courbe pour une évolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenreGraphique {
    Barres,
    Courbe,
}

/// Une série : son nom, et une valeur par étiquette.
#[derive(Debug, Clone, PartialEq)]
pub struct Serie {
    pub nom: String,
    pub valeurs: Vec<f64>,
}

/// Au-delà, les couleurs ne se distinguent plus : six séries au plus.
pub const SERIES_MAX: usize = 6;
/// Au-delà, les étiquettes ne se lisent plus.
pub const POINTS_MAX: usize = 60;

/// Le graphique que décrit le contenu d'un bloc `graphique`, s'il est bien
/// formé et tient dans les bornes.
pub fn graphique(code: &str) -> Option<Graphique> {
    #[derive(serde::Deserialize)]
    struct Brut {
        #[serde(rename = "type")]
        genre: String,
        #[serde(default)]
        titre: String,
        #[serde(default)]
        unite: String,
        x: Vec<String>,
        series: Vec<SerieBrute>,
    }
    #[derive(serde::Deserialize)]
    struct SerieBrute {
        #[serde(default)]
        nom: String,
        valeurs: Vec<f64>,
    }
    let borne = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    let brut: Brut = serde_json::from_str(code.trim()).ok()?;
    let genre = match brut.genre.trim().to_lowercase().as_str() {
        "barres" | "barre" | "bar" | "bars" => GenreGraphique::Barres,
        "courbe" | "courbes" | "ligne" | "line" => GenreGraphique::Courbe,
        _ => return None,
    };
    let points = brut.x.len();
    let bien_forme = (1..=POINTS_MAX).contains(&points)
        && (1..=SERIES_MAX).contains(&brut.series.len())
        && brut.series.iter().all(|s| s.valeurs.len() == points && s.valeurs.iter().all(|v| v.is_finite()));
    if !bien_forme {
        return None;
    }
    Some(Graphique {
        genre,
        titre: borne(&brut.titre, 120),
        unite: borne(&brut.unite, 20),
        x: brut.x.iter().map(|e| borne(e, 40)).collect(),
        series: brut.series.into_iter().map(|s| Serie { nom: borne(&s.nom, 40), valeurs: s.valeurs }).collect(),
    })
}

/// Un nombre comme on l'écrit : « 12 », « 1,45 », « -0,5 ».
pub fn nombre_lisible(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let texte = format!("{v:.2}");
    texte.trim_end_matches('0').trim_end_matches('.').replace('.', ",")
}

/// Les adresses d'un message, dans l'ordre : ses liens nus et ceux qu'il
/// nomme. Pas celles qui sont citées dans du code, ni cachées dans un
/// spoiler : qui montre une image sous un lien les lit ici, et une image
/// sous spoiler ne doit pas s'afficher d'elle-même.
pub fn liens(texte: &str) -> Vec<&str> {
    let mut adresses = Vec::new();
    for bloc in decouper(texte, &[], None) {
        bloc.chaque_fragment(|fragment| match fragment {
            Fragment::Lien(url) | Fragment::LienNomme { url, .. } => adresses.push(*url),
            _ => {}
        });
    }
    adresses
}

/// Ce message me mentionne-t-il ?
///
/// Sert à décider d'un son et d'un clignotement dans la barre des tâches : on
/// ne prévient que si l'on est nommé, jamais sur une mention adressée à
/// quelqu'un d'autre.
pub fn me_mentionne(texte: &str, membres: &[&str], moi: &str) -> bool {
    let mut nomme = false;
    for bloc in decouper(texte, membres, Some(moi)) {
        bloc.chaque_fragment(|f| nomme |= matches!(f, Fragment::Mention { moi: true, .. }));
    }
    nomme
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lignes<'a>(texte: &'a str, membres: &[&str]) -> Vec<Vec<Fragment<'a>>> {
        decouper(texte, membres, Some("moi"))
            .into_iter()
            .filter_map(|b| match b {
                Bloc::Ligne(f) => Some(f),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn le_texte_ordinaire_reste_entier() {
        let l = lignes("bonjour tout le monde", &[]);
        assert_eq!(l, vec![vec![Fragment::Texte("bonjour tout le monde")]]);
    }

    #[test]
    fn gras_italique_et_code() {
        let l = lignes("un **gras** et *penché* et `du code`", &[]);
        assert_eq!(
            l[0],
            vec![
                Fragment::Texte("un "),
                Fragment::Gras("gras"),
                Fragment::Texte(" et "),
                Fragment::Italique("penché"),
                Fragment::Texte(" et "),
                Fragment::Code("du code"),
            ]
        );
    }

    /// Le piège qui transformerait la moitié des messages en charabia penché.
    #[test]
    fn une_etoile_isolee_reste_une_etoile() {
        for brut in ["3 * 4 = 12", "un * seul", "**", "* ", "a ** b"] {
            let l = lignes(brut, &[]);
            let plat: String = l[0]
                .iter()
                .map(|f| match f {
                    Fragment::Texte(t) => *t,
                    _ => "<BALISE>",
                })
                .collect();
            assert_eq!(plat, brut, "« {brut} » ne doit pas être interprété");
        }
    }

    /// Ce qui est entre accents graves n'est réinterprété par personne :
    /// c'est tout l'intérêt d'écrire du code.
    #[test]
    fn le_code_litteral_protege_son_contenu() {
        let l = lignes("écris `**ceci**` pour du gras", &[]);
        assert_eq!(l[0][1], Fragment::Code("**ceci**"));
    }

    #[test]
    fn les_liens_sortent_de_la_ponctuation() {
        let l = lignes("va sur https://exemple.fr/page. Merci", &[]);
        assert_eq!(l[0][1], Fragment::Lien("https://exemple.fr/page"));
        assert_eq!(l[0][2], Fragment::Texte(". Merci"));
    }

    #[test]
    fn une_mention_ne_vaut_que_pour_un_pseudo_connu() {
        let membres = ["marie", "moi"];
        let l = lignes("salut @marie et @inconnu", &membres);
        assert_eq!(l[0][1], Fragment::Mention { pseudo: "marie", moi: false });
        assert_eq!(l[0][2], Fragment::Texte(" et @inconnu"));
    }

    /// Sans cette règle, `@marie` surlignerait la mauvaise personne dès qu'un
    /// compte `marie-claire` existe.
    #[test]
    fn la_mention_la_plus_longue_gagne() {
        let membres = ["marie", "marie-claire"];
        let l = lignes("coucou @marie-claire", &membres);
        assert_eq!(l[0][1], Fragment::Mention { pseudo: "marie-claire", moi: false });
    }

    /// Et elle ne s'accroche pas au milieu d'un mot.
    #[test]
    fn une_mention_ne_deborde_pas_sur_le_mot_suivant() {
        let l = lignes("bonjour @mariette", &["marie"]);
        assert_eq!(l[0], vec![Fragment::Texte("bonjour @mariette")]);
    }

    #[test]
    fn ma_propre_mention_se_distingue() {
        let membres = ["marie", "moi"];
        assert!(me_mentionne("hé @moi regarde", &membres, "moi"));
        assert!(me_mentionne("hé @MOI regarde", &membres, "moi"));
        assert!(!me_mentionne("hé @marie regarde", &membres, "moi"));
        // Une mention dans un bloc de code ne réveille personne : c'est du
        // texte cité, pas une interpellation.
        assert!(!me_mentionne("```\n@moi\n```", &membres, "moi"));
    }

    #[test]
    fn les_blocs_de_code_gardent_leurs_lignes() {
        let blocs = decouper("avant\n```\nligne 1\nligne 2\n```\naprès", &[], None);
        assert_eq!(blocs.len(), 3);
        assert_eq!(blocs[0], Bloc::Ligne(vec![Fragment::Texte("avant")]));
        assert_eq!(blocs[1], Bloc::Code { langue: None, code: "ligne 1\nligne 2" });
        assert_eq!(blocs[2], Bloc::Ligne(vec![Fragment::Texte("après")]));
    }

    /// Pendant qu'on tape, la clôture n'est pas encore refermée : le bloc doit
    /// exister quand même, sinon il apparaît et disparaît à chaque caractère.
    #[test]
    fn un_bloc_jamais_referme_prend_ce_qui_suit() {
        let blocs = decouper("regarde ```du code", &[], None);
        assert_eq!(blocs.last(), Some(&Bloc::Code { langue: None, code: "du code" }));
    }

    #[test]
    fn un_graphique_se_lit() {
        let g = graphique(
            r#"{"type": "barres", "titre": "Victoires", "x": ["drion", "Kevin"],
                "series": [{"nom": "semaine", "valeurs": [12, 3.5]}, {"nom": "mois", "valeurs": [40, 9]}]}"#,
        )
        .expect("un graphique bien formé");
        assert_eq!(g.genre, GenreGraphique::Barres);
        assert_eq!((g.titre.as_str(), g.unite.as_str()), ("Victoires", ""));
        assert_eq!(g.x, ["drion", "Kevin"]);
        assert_eq!(g.series[0].valeurs, [12.0, 3.5]);
        // Le bloc garde son langage : c'est lui qui dit « graphique ».
        let blocs = decouper("```graphique\n{}\n```", &[], None);
        assert_eq!(blocs, vec![Bloc::Code { langue: Some("graphique"), code: "{}" }]);
        assert_eq!(graphique(r#"{"type": "courbe", "x": ["a"], "series": [{"valeurs": [1]}]}"#).map(|g| g.genre), Some(GenreGraphique::Courbe));
    }

    /// Ce qui ne se dessine pas reste un bloc de code : un JSON abîmé, un
    /// type inconnu, des valeurs qui ne tombent pas sur les étiquettes, trop
    /// de séries ou de points.
    #[test]
    fn un_graphique_mal_forme_reste_du_code() {
        let serie = |n: usize| format!(r#"{{"nom": "s", "valeurs": [{}]}}"#, vec!["1"; n].join(","));
        let x = |n: usize| format!("[{}]", vec!["\"a\""; n].join(","));
        for code in [
            "pas du json".to_string(),
            r#"{"type": "camembert", "x": ["a"], "series": [{"valeurs": [1]}]}"#.to_string(),
            r#"{"type": "barres", "x": ["a", "b"], "series": [{"valeurs": [1]}]}"#.to_string(),
            r#"{"type": "barres", "x": [], "series": []}"#.to_string(),
            r#"{"type": "barres", "x": ["a"], "series": [{"valeurs": [null]}]}"#.to_string(),
            format!(r#"{{"type": "barres", "x": {}, "series": [{}]}}"#, x(61), serie(61)),
            format!(r#"{{"type": "barres", "x": {}, "series": [{}]}}"#, x(1), vec![serie(1); 7].join(",")),
        ] {
            assert_eq!(graphique(&code), None, "{code}");
        }
    }

    #[test]
    fn un_nombre_se_lit() {
        assert_eq!(nombre_lisible(12.0), "12");
        assert_eq!(nombre_lisible(1.45), "1,45");
        assert_eq!(nombre_lisible(-0.5), "-0,5");
        assert_eq!(nombre_lisible(2.0 / 3.0), "0,67");
        assert_eq!(nombre_lisible(1.10), "1,1");
    }

    #[test]
    fn un_bloc_de_code_dit_sa_langue() {
        fn code(texte: &str) -> (Option<&str>, &str) {
            match decouper(texte, &[], None).pop() {
                Some(Bloc::Code { langue, code }) => (langue, code),
                autre => panic!("{autre:?} n'est pas un bloc de code"),
            }
        }
        assert_eq!(code("```rust\nfn main() {}\n```"), (Some("rust"), "fn main() {}"));
        assert_eq!(code("```JSON\r\n{ \"a\": 1 }\r\n```"), (Some("JSON"), "{ \"a\": 1 }"));
        assert_eq!(code("```c++\n  int x;\n```"), (Some("c++"), "  int x;"));
        // Jamais refermé, pendant qu'on tape : la langue est déjà lue.
        assert_eq!(code("```py\nprint(1)"), (Some("py"), "print(1)"));
        // Un mot qui n'est pas un langage est la première ligne du code ; et
        // sans retour à la ligne, rien n'est une langue.
        assert_eq!(code("```oui\nnon\n```"), (None, "oui\nnon"));
        assert_eq!(code("```rust```"), (None, "rust"));
        assert_eq!(code("```\nrust\n```"), (None, "rust"));
        assert_eq!(code("```rust fn main() {}\n```"), (None, "rust fn main() {}"));
    }

    fn tableau(texte: &str) -> Tableau<'_> {
        match decouper(texte, &["moi"], Some("moi")).into_iter().find(|b| matches!(b, Bloc::Tableau(_))) {
            Some(Bloc::Tableau(t)) => t,
            _ => panic!("pas de tableau dans « {texte} »"),
        }
    }

    fn bruts<'a>(cases: &[Cellule<'a>]) -> Vec<&'a str> {
        cases.iter().map(|c| c.brut).collect()
    }

    const SCORES: &str = "| Joueur | Victoires | Note |\n|:--|--:|:-:|\n| drion | 12 | **MVP** |\n| Kevin | 3 |\n| lina | 1 250 | ok | en trop |";

    #[test]
    fn un_tableau_se_lit_ligne_par_ligne() {
        let texte = format!("avant\n{SCORES}\naprès");
        let blocs = decouper(&texte, &[], None);
        assert_eq!(blocs.len(), 3, "{blocs:?}");
        assert_eq!(blocs[0], Bloc::Ligne(vec![Fragment::Texte("avant")]));
        assert_eq!(blocs[2], Bloc::Ligne(vec![Fragment::Texte("après")]));
        let t = tableau(SCORES);
        assert_eq!(bruts(&t.entetes), ["Joueur", "Victoires", "Note"]);
        assert_eq!(t.alignements, [Alignement::Gauche, Alignement::Droite, Alignement::Centre]);
        assert_eq!(t.lignes.len(), 3);
        assert_eq!(t.lignes[0][2].fragments, vec![Fragment::Gras("MVP")]);
        // Une case qui manque est vide, une case en trop tombe.
        assert_eq!(bruts(&t.lignes[1]), ["Kevin", "3", ""]);
        assert_eq!(bruts(&t.lignes[2]), ["lina", "1 250", "ok"]);
    }

    /// Sans la ligne de tirets, ou sans barre en tête, ce sont des lignes
    /// ordinaires — spoilers et comparaisons compris.
    /// Un tableau a cent lignes au plus : au-delà, le message reste du
    /// texte — pas trente mille cases à poser chez chacun.
    #[test]
    fn un_tableau_demesure_reste_du_texte() {
        let tete = format!("{}|\n{}|\n", "|a".repeat(COLONNES_MAX), "|-".repeat(COLONNES_MAX));
        let a_la_borne = format!("{tete}{}", "|x|\n".repeat(LIGNES_MAX));
        let blocs = decouper(&a_la_borne, &[], None);
        assert!(matches!(&blocs[0], Bloc::Tableau(t) if t.lignes.len() == LIGNES_MAX), "cent lignes : un tableau");
        // Le message le plus long qu'on puisse écrire, tout en lignes d'une barre.
        let demesure = format!("{tete}{}", "|\n".repeat(1_900));
        let blocs = decouper(&demesure, &[], None);
        assert!(blocs.iter().all(|b| !matches!(b, Bloc::Tableau(_))), "ni tableau entier, ni tableau tronqué");
        assert!(crate::rendu_html::html(&demesure, &[], None).len() < 100_000, "et un rendu à la mesure du message");
    }

    #[test]
    fn ce_qui_ressemble_a_un_tableau_sans_en_etre_un() {
        for brut in [
            "| a | b |\n| c | d |",
            "a | b\n---|---",
            "| a | b |\n|---|",
            "| a | b |\n| - | x |",
            "||secret||\n||autre||",
            "| seul |",
            "|---|---|",
        ] {
            let blocs = decouper(brut, &[], None);
            assert!(blocs.iter().all(|b| !matches!(b, Bloc::Tableau(_))), "« {brut} » : {blocs:?}");
        }
    }

    /// Un spoiler s'écrit entre doubles barres : dans une case, elles ne
    /// la coupent pas, et une ligne qui commence par un spoiler n'est pas une
    /// ligne de tableau.
    #[test]
    fn un_spoiler_tient_dans_sa_case() {
        let t = tableau("| qui | quoi |\n|---|---|\n| Kevin | ||il a rage quit|| |\n| Lina | rien\n||pas une ligne||");
        assert_eq!(bruts(&t.lignes[0]), ["Kevin", "||il a rage quit||"]);
        assert_eq!(t.lignes[0][1].fragments, vec![Fragment::Spoiler("il a rage quit")]);
        // La dernière barre est facultative, et le tableau s'arrête à la
        // première ligne qui n'en est pas une.
        assert_eq!(bruts(&t.lignes[1]), ["Lina", "rien"]);
        assert_eq!(t.lignes.len(), 2);
    }

    #[test]
    fn une_barre_echappee_reste_dans_sa_case() {
        let t = tableau("| a \\| b | c |\n|---|---|\n| x | y |");
        assert_eq!(bruts(&t.entetes), ["a \\| b", "c"]);
        assert_eq!(t.entetes[0].fragments, vec![Fragment::Texte("a "), Fragment::Texte("| b")]);
        assert_eq!(t.en_tabulations(), "a | b\tc\nx\ty");
    }

    #[test]
    fn un_tableau_se_trie_par_valeur_ou_par_ordre_alphabetique() {
        let t = tableau("| nom | score |\n|---|---|\n| Zoé | 9 |\n| anna | 10,5 |\n| Bob | |\n| carl | -2 |");
        assert!(t.est_chiffree(1) && !t.est_chiffree(0));
        // 10,5 après 9 : par valeur, pas par écriture. La case vide à la fin
        // dans les deux sens.
        assert_eq!(t.ordre(1, true), [3, 0, 1, 2]);
        assert_eq!(t.ordre(1, false), [1, 0, 3, 2]);
        // Sans la casse.
        assert_eq!(t.ordre(0, true), [1, 2, 3, 0]);
        for (brut, attendu) in [("12", Some(12.0)), ("3,5", Some(3.5)), ("1 250", Some(1250.0)), ("48 %", Some(48.0)), ("-7", Some(-7.0))] {
            assert_eq!(Tableau::nombre(brut), attendu, "« {brut} »");
        }
        for brut in ["", "douze", "12 rue", "-", "1.2.3", "NaN", "inf"] {
            assert_eq!(Tableau::nombre(brut), None, "« {brut} »");
        }
    }

    #[test]
    fn un_collage_de_tableur_devient_un_tableau() {
        let colle = "Joueur\tVictoires\r\ndrion\t12\r\nKevin | Lina\t3\r\n";
        let ecrit = tableau_depuis_tabulations(colle).expect("deux colonnes, trois lignes");
        assert_eq!(ecrit, "| Joueur | Victoires |\n|---|---|\n| drion | 12 |\n| Kevin \\| Lina | 3 |");
        // Ce qu'on écrit se relit, et se recopie tel qu'il a été collé.
        let t = tableau(&ecrit);
        assert_eq!(t.en_tabulations(), "Joueur\tVictoires\ndrion\t12\nKevin | Lina\t3");
        for pas_un_tableau in ["une ligne\tseule", "pas\nde\ntabulation", "a\tb\nc", "", "a\tb\n\nc\td"] {
            assert_eq!(tableau_depuis_tabulations(pas_un_tableau), None, "« {pas_un_tableau:?} »");
        }
    }

    #[test]
    fn un_tableau_nomme_et_montre_ses_liens() {
        let texte = "| qui | où |\n|---|---|\n| @moi | https://a.fr/x.png |";
        assert!(me_mentionne(texte, &["moi"], "moi"));
        assert_eq!(liens(texte), vec!["https://a.fr/x.png"]);
    }

    #[test]
    fn les_adresses_d_un_message() {
        assert_eq!(
            liens("regarde https://a.fr/x.png. Et [celle-ci](https://b.fr/y.jpg), puis (https://c.fr/z)"),
            vec!["https://a.fr/x.png", "https://b.fr/y.jpg", "https://c.fr/z"]
        );
        assert_eq!(liens("> cité https://a.fr\n- https://b.fr\n# https://c.fr"), vec!["https://a.fr", "https://b.fr", "https://c.fr"]);
        // Ni dans du code, ni sous un spoiler.
        assert!(liens("`https://a.fr/x.png` ||https://b.fr/y.png||\n```\nhttps://c.fr/z.png\n```").is_empty());
        assert!(liens("salut").is_empty());
    }

    #[test]
    fn le_multiligne_donne_une_ligne_par_ligne() {
        let blocs = decouper("un\ndeux\r\ntrois", &[], None);
        assert_eq!(blocs.len(), 3);
        assert_eq!(blocs[1], Bloc::Ligne(vec![Fragment::Texte("deux")]));
    }

    /// Remet bout à bout ce que `decouper` a découpé, marques comprises.
    fn recomposer(blocs: &[Bloc<'_>]) -> String {
        let tete = |b: &Bloc<'_>| match b {
            Bloc::Ligne(_) | Bloc::Code { .. } | Bloc::Tableau(_) => String::new(),
            Bloc::Citation(_) => "> ".into(),
            Bloc::Puce(_) => "- ".into(),
            Bloc::Numero { numero, .. } => format!("{numero}. "),
            Bloc::Titre { niveau, .. } => format!("{} ", "#".repeat(*niveau as usize)),
        };
        blocs
            .iter()
            .map(|b| match b {
                Bloc::Code { code, .. } => (*code).to_string(),
                autre => {
                    let corps: String = autre
                        .fragments()
                        .iter()
                        .map(|f| match f {
                            Fragment::Texte(t) | Fragment::Lien(t) => (*t).to_string(),
                            Fragment::Code(t) => format!("`{t}`"),
                            Fragment::Gras(t) => format!("**{t}**"),
                            Fragment::Italique(t) => format!("*{t}*"),
                            Fragment::Barre(t) => format!("~~{t}~~"),
                            Fragment::Souligne(t) => format!("__{t}__"),
                            Fragment::Spoiler(t) => format!("||{t}||"),
                            Fragment::LienNomme { texte, url } => format!("[{texte}]({url})"),
                            Fragment::Mention { pseudo, .. } => format!("@{pseudo}"),
                        })
                        .collect();
                    tete(autre) + &corps
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn le_barre_le_souligne_et_le_spoiler() {
        let l = lignes("~~faux~~, __important__ et ||la fin||", &[]);
        assert_eq!(
            l[0],
            vec![
                Fragment::Barre("faux"),
                Fragment::Texte(", "),
                Fragment::Souligne("important"),
                Fragment::Texte(" et "),
                Fragment::Spoiler("la fin"),
            ]
        );
        // Une marque ne s'imbrique pas : ce qu'elle entoure est rendu tel quel.
        assert_eq!(lignes("||**gras** caché||", &[])[0], vec![Fragment::Spoiler("**gras** caché")]);
    }

    /// Du code, des comparaisons, des noms à tirets bas : rien de tout cela
    /// n'est de la mise en forme.
    #[test]
    fn ce_qui_ressemble_a_une_marque_sans_en_etre_une() {
        for brut in [
            "a || b || c",
            "if (x || y) { z }",
            "ma__variable__x et x__y__",
            "~ environ ~~ 3",
            "2 ~~ 3 ~~ 4",
            "un _seul_ tiret bas",
        ] {
            assert_eq!(lignes(brut, &[])[0], vec![Fragment::Texte(brut)], "« {brut} »");
        }
        // Le mot entier entre doubles tirets bas, lui, est souligné — comme
        // sur Discord, `__init__` compris.
        assert_eq!(lignes("__init__", &[])[0], vec![Fragment::Souligne("init")]);
    }

    fn textes(texte: &str) -> String {
        lignes(texte, &[])[0]
            .iter()
            .map(|f| match f {
                Fragment::Texte(t) => *t,
                autre => panic!("{autre:?} n'est pas du texte"),
            })
            .collect()
    }

    #[test]
    fn la_barre_oblique_inverse_rend_une_marque_au_texte() {
        assert_eq!(textes("\\*pas penché\\*"), "*pas penché*");
        assert_eq!(textes("\\**pas gras**"), "**pas gras**");
        assert_eq!(textes("\\~~pas barré~~ \\||visible|| \\__plat__"), "~~pas barré~~ ||visible|| __plat__");
        assert_eq!(textes("\\`pas du code`"), "`pas du code`");
        let l = lignes("\\[texte](https://exemple.fr)", &[]);
        assert_eq!(l[0][0], Fragment::Texte("[texte]("));
        assert_eq!(l[0][1], Fragment::Lien("https://exemple.fr"));
        // Une seule des deux échappée : l'autre n'a plus rien à fermer.
        assert_eq!(textes("\\*presque*"), "*presque*");
    }

    /// Devant autre chose qu'une marque, la barre oblique inverse est une
    /// barre oblique inverse.
    #[test]
    fn la_barre_oblique_inverse_reste_ailleurs() {
        for brut in ["C:\\Users\\drion\\_cache", "\\\\serveur\\partage", "¯\\_(ツ)_/¯", "une \\ seule", "fin \\"] {
            assert_eq!(lignes(brut, &[])[0], vec![Fragment::Texte(brut)], "« {brut} »");
        }
    }

    #[test]
    fn un_lien_nomme() {
        let l = lignes("lis [la doc](https://exemple.fr/doc) avant", &[]);
        assert_eq!(l[0][1], Fragment::LienNomme { texte: "la doc", url: "https://exemple.fr/doc" });
        assert_eq!(l[0][2], Fragment::Texte(" avant"));
        // Les parenthèses de l'adresse se comptent.
        let l = lignes("[Rust](https://fr.wikipedia.org/wiki/Rust_(langage)).", &[]);
        assert_eq!(
            l[0],
            vec![
                Fragment::LienNomme { texte: "Rust", url: "https://fr.wikipedia.org/wiki/Rust_(langage)" },
                Fragment::Texte("."),
            ]
        );
        // Un numéro de version n'est pas une adresse.
        assert!(matches!(lignes("[v0.2.0](https://exemple.fr/v)", &[])[0][0], Fragment::LienNomme { .. }));
    }

    /// Un lien nommé ne se fait pas passer pour une autre adresse, et ne
    /// mène que sur le web.
    #[test]
    fn un_lien_nomme_ne_ment_pas() {
        for brut in [
            "[banque.fr](https://ailleurs.example)",
            "[va sur www.banque.fr](https://ailleurs.example)",
            "[clique sur Banque.FR !](https://ailleurs.example)",
            // Une adresse avec un chemin, un port, une requête, une ancre :
            // le lien affichait GitHub et menait ailleurs.
            "[github.com/Redik123/ki-chat/releases](https://ailleurs.example)",
            "[banque.fr:443](https://ailleurs.example)",
            "[banque.fr?compte=1](https://ailleurs.example)",
            "[banque.fr#connexion](https://ailleurs.example)",
            "[(github.com/Redik123)](https://ailleurs.example)",
            // Un point qui n'en est pas un.
            "[github\u{2024}com](https://ailleurs.example)",
        ] {
            let l = lignes(brut, &[]);
            assert!(!l[0].iter().any(|f| matches!(f, Fragment::LienNomme { .. })), "« {brut} »");
            // L'adresse vraie reste un lien, à lire telle quelle.
            assert!(l[0].contains(&Fragment::Lien("https://ailleurs.example")), "« {brut} »");
        }
        // Ce qui n'a rien d'une adresse reste un lien nommé.
        for brut in ["[la doc](https://exemple.fr)", "[rendez-vous à 12:30](https://exemple.fr)", "[la v1.2 / notes](https://exemple.fr)", "[et/ou](https://exemple.fr)"] {
            let l = lignes(brut, &[]);
            assert!(l[0].iter().any(|f| matches!(f, Fragment::LienNomme { .. })), "« {brut} »");
        }
        for brut in ["[https://banque.fr](https://ailleurs.example)", "[ici](javascript:alert(1))", "[ici](file:///C:/Windows)", "[ici](https://)", "[](https://exemple.fr)", "[ici](https://exemple.fr sans fin"] {
            let l = lignes(brut, &[]);
            assert!(!l[0].iter().any(|f| matches!(f, Fragment::LienNomme { .. })), "« {brut} »");
        }
    }

    #[test]
    fn les_tetes_de_ligne() {
        let blocs = decouper("# Titre\n### Petit **titre**\n> cité\n>\n- un\n* deux\n1. premier\n12. douzième\nfin", &[], None);
        assert_eq!(
            blocs,
            vec![
                Bloc::Titre { niveau: 1, ligne: vec![Fragment::Texte("Titre")] },
                Bloc::Titre { niveau: 3, ligne: vec![Fragment::Texte("Petit "), Fragment::Gras("titre")] },
                Bloc::Citation(vec![Fragment::Texte("cité")]),
                Bloc::Citation(vec![Fragment::Texte("")]),
                Bloc::Puce(vec![Fragment::Texte("un")]),
                Bloc::Puce(vec![Fragment::Texte("deux")]),
                Bloc::Numero { numero: "1", ligne: vec![Fragment::Texte("premier")] },
                Bloc::Numero { numero: "12", ligne: vec![Fragment::Texte("douzième")] },
                Bloc::Ligne(vec![Fragment::Texte("fin")]),
            ]
        );
    }

    /// Sans espace derrière la marque, ou sans rien derrière, ce n'est pas
    /// une tête de ligne ; ni au milieu d'une ligne, ni échappée.
    #[test]
    fn ce_qui_ressemble_a_une_tete_de_ligne_sans_en_etre_une() {
        for brut in [
            "#général", ">:(", "-5 degrés", "- ", "#", "# ", "#### trop", "1.", "1.5 point", "2026. Une année", "au milieu > ici",
            "au milieu - ici", " - décalé", "*penché* en tête",
        ] {
            let blocs = decouper(brut, &[], None);
            assert!(matches!(blocs.as_slice(), [Bloc::Ligne(_)]), "« {brut} » : {blocs:?}");
        }
        for (brut, attendu) in [("\\# pas un titre", "# pas un titre"), ("\\> pas cité", "> pas cité"), ("\\- pas une puce", "- pas une puce")] {
            assert!(matches!(decouper(brut, &[], None).as_slice(), [Bloc::Ligne(_)]), "« {brut} »");
            assert_eq!(textes(brut), attendu);
        }
    }

    #[test]
    fn une_mention_reveille_ou_qu_elle_soit() {
        let membres = ["moi"];
        for brut in ["> @moi tu avais dit ça", "- @moi", "# @moi", "3. @moi", "~~rien~~ @moi"] {
            assert!(me_mentionne(brut, &membres, "moi"), "« {brut} »");
        }
        // Dans une marque, c'est du texte rendu tel quel.
        assert!(!me_mentionne("||@moi||", &membres, "moi"));
    }

    /// Le texte vient de quelqu'un d'autre : accents, émojis, et tout ce qui
    /// fait plus d'un octet. On ne doit jamais couper au milieu.
    #[test]
    fn les_caracteres_multioctets_ne_sont_jamais_coupes() {
        for brut in [
            "élève à l'école",
            "🎧 casque 🎤 micro",
            "**émoji 🚀 gras**",
            "`café` et `thé`",
            "@élodie salut",
            "~~café~~ ||🚀|| __é__ [été](https://exemple.fr/é)",
            "> élève\n- 🎧 casque\n# Été\n1. ça",
            "\\é \\🎧 ¯\\_(ツ)_/¯",
            "[é](é) [🎧 ~~ || __",
        ] {
            let blocs = decouper(brut, &["élodie"], None);
            // La reconstruction rend l'original : rien n'est perdu ni
            // dupliqué, donc aucune frontière n'a été franchie de travers.
            assert_eq!(recomposer(&blocs), brut, "« {brut} » n'est pas rendu à l'identique");
        }
    }

    /// La panique de la 0.1.51 : chaque pseudo du salon était essayé en
    /// coupant le texte à sa longueur en octets, et « kevin » coupait
    /// « @bob ça va » dans le « ç ». ki-chat se fermait chez tous ceux qui
    /// recevaient le message — `me_mentionne` tourne dès la réception.
    #[test]
    fn un_pseudo_ne_coupe_jamais_le_message_dans_un_caractere() {
        let membres = ["bob", "kevin", "Zoé"];
        assert_eq!(
            lignes("@bob ça va", &membres)[0],
            vec![Fragment::Mention { pseudo: "bob", moi: false }, Fragment::Texte(" ça va")]
        );
        assert_eq!(
            lignes("salut @Zoé", &membres)[0][1],
            Fragment::Mention { pseudo: "Zoé", moi: false }
        );
        assert!(me_mentionne("@bob ça va", &membres, "bob"));
        assert!(!me_mentionne("@bob ça va", &membres, "kevin"));
        assert!(me_mentionne("salut @Zoé", &membres, "Zoé"));
    }

    /// Des pseudos de toutes les longueurs, de 1 à 12 octets : derrière chaque
    /// arobase, l'une d'elles tombe forcément au milieu d'un caractère.
    #[test]
    fn aucune_longueur_de_pseudo_ne_coupe_un_caractere() {
        let pseudos: Vec<String> = (1..=12).map(|n| "k".repeat(n)).collect();
        let mut membres: Vec<&str> = pseudos.iter().map(String::as_str).collect();
        membres.extend(["élodie", "Zoé"]);
        for brut in [
            "@élodie, ça va ?",
            "salut @Zoé",
            "jean@société.fr",
            "@🎧🎤 micro coupé",
            "@ é @é @",
        ] {
            let blocs = decouper(brut, &membres, Some("moi"));
            assert_eq!(recomposer(&blocs), brut, "« {brut} » n'est pas rendu à l'identique");
            assert!(!me_mentionne(brut, &membres, "moi"));
        }
    }
}
