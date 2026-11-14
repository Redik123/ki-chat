//! Le corps d'un message en HTML, pour ce qui l'affiche dans une page :
//! l'appli mobile, et la page des invités, que le serveur sert.
//!
//! Le découpage est celui de [`crate::markup`], le même que sur PC : ce qui
//! est du gras, un spoiler ou un tableau l'est partout. Ici on ne fait
//! qu'écrire les balises de ce qu'il rend.
//!
//! # Le texte vient de quelqu'un d'autre
//!
//! Tout ce qui sort du message — texte, pseudo, adresse — est échappé, sans
//! exception : c'est [`echapper`] qui écrit, jamais `push_str` sur un bout du
//! message. Les seules balises sont celles de ce module, les seules adresses
//! celles que le découpage a reconnues, et il ne reconnaît que `http://` et
//! `https://`.
//!
//! # La forme
//!
//! Un élément par bloc, sans blanc entre eux : la page garde les espaces du
//! texte (`white-space: pre-wrap`), un retour à la ligne entre deux balises y
//! ferait une ligne vide.
//!
//! Les classes de ce module commencent par `m-` : la page a déjà ses
//! `.ligne` et ses `.puce`, qui ne sont pas celles d'un message.

use crate::markup::{self, Alignement, Bloc, Fragment};

/// Le corps d'un message en HTML. `membres` et `moi` : comme
/// [`markup::decouper`].
pub fn html(texte: &str, membres: &[&str], moi: Option<&str>) -> String {
    let blocs = markup::decouper(texte, membres, moi);
    let mut h = String::with_capacity(texte.len() + 64);
    let mut i = 0;
    while i < blocs.len() {
        match &blocs[i] {
            Bloc::Ligne(fragments) => {
                h.push_str("<div class=\"m-ligne\">");
                en_ligne(&mut h, fragments);
                // Une ligne vide tient sa hauteur.
                if matches!(fragments.as_slice(), [Fragment::Texte("")]) {
                    h.push_str("<br>");
                }
                h.push_str("</div>");
            }
            Bloc::Citation(_) => {
                // Les lignes citées qui se suivent, sous un seul filet.
                h.push_str("<blockquote>");
                while let Some(Bloc::Citation(fragments)) = blocs.get(i) {
                    h.push_str("<div class=\"m-ligne\">");
                    en_ligne(&mut h, fragments);
                    h.push_str("</div>");
                    i += 1;
                }
                h.push_str("</blockquote>");
                continue;
            }
            Bloc::Puce(fragments) => en_liste(&mut h, "•", fragments),
            Bloc::Numero { numero, ligne } => en_liste(&mut h, &format!("{numero}."), ligne),
            Bloc::Titre { niveau, ligne } => {
                h.push_str(&format!("<div class=\"m-titre t{}\">", (*niveau).clamp(1, 3)));
                en_ligne(&mut h, ligne);
                h.push_str("</div>");
            }
            // Un graphique se lit ici en tableau : ses valeurs, une ligne
            // par étiquette — le dessin est pour l'appli PC.
            Bloc::Code { langue: Some(langue), code } if langue.eq_ignore_ascii_case("graphique") && markup::graphique(code).is_some() => {
                if let Some(g) = markup::graphique(code) {
                    graphique(&mut h, &g);
                }
            }
            Bloc::Code { langue, code } => {
                h.push_str("<pre class=\"m-code\">");
                if let Some(langue) = langue {
                    h.push_str("<span class=\"m-langue\">");
                    echapper(&mut h, &langue.to_lowercase());
                    h.push_str("</span>");
                }
                h.push_str("<code>");
                echapper(&mut h, code);
                h.push_str("</code></pre>");
            }
            Bloc::Tableau(t) => tableau(&mut h, t),
        }
        i += 1;
    }
    h
}

/// Un élément de liste : sa marque, puis son texte en retrait.
fn en_liste(h: &mut String, marque: &str, fragments: &[Fragment<'_>]) {
    h.push_str("<div class=\"m-puce\"><span class=\"m-marque\">");
    echapper(h, marque);
    h.push_str("</span><span>");
    en_ligne(h, fragments);
    h.push_str("</span></div>");
}

fn tableau(h: &mut String, t: &markup::Tableau<'_>) {
    // Une colonne de nombres s'aligne à droite, comme sur PC.
    let classes: Vec<&str> = (0..t.entetes.len())
        .map(|c| match t.alignements[c] {
            _ if t.est_chiffree(c) => " class=\"m-droite\"",
            Alignement::Droite => " class=\"m-droite\"",
            Alignement::Centre => " class=\"m-centre\"",
            Alignement::Gauche => "",
        })
        .collect();
    let rangee = |h: &mut String, balise: &str, cases: &[markup::Cellule<'_>]| {
        h.push_str("<tr>");
        for (c, case) in cases.iter().enumerate() {
            h.push_str(&format!("<{balise}{}>", classes.get(c).copied().unwrap_or_default()));
            en_ligne(h, &case.fragments);
            h.push_str(&format!("</{balise}>"));
        }
        h.push_str("</tr>");
    };
    // Dans un cadre qui défile : un tableau large ne pousse pas la page.
    h.push_str("<div class=\"m-tableau\"><table><thead>");
    rangee(h, "th", &t.entetes);
    h.push_str("</thead><tbody>");
    for ligne in &t.lignes {
        rangee(h, "td", ligne);
    }
    h.push_str("</tbody></table></div>");
}

fn graphique(h: &mut String, g: &markup::Graphique) {
    h.push_str("<div class=\"m-graphique\"><div class=\"m-graphique-titre\">");
    echapper(h, if g.titre.is_empty() { "Graphique" } else { &g.titre });
    if !g.unite.is_empty() {
        h.push_str(" (");
        echapper(h, &g.unite);
        h.push(')');
    }
    h.push_str("</div><div class=\"m-tableau\"><table><thead><tr><th></th>");
    for s in &g.series {
        h.push_str("<th class=\"m-droite\">");
        echapper(h, &s.nom);
        h.push_str("</th>");
    }
    h.push_str("</tr></thead><tbody>");
    for (i, etiquette) in g.x.iter().enumerate() {
        h.push_str("<tr><td>");
        echapper(h, etiquette);
        h.push_str("</td>");
        for s in &g.series {
            h.push_str("<td class=\"m-droite\">");
            echapper(h, &markup::nombre_lisible(s.valeurs[i]));
            h.push_str("</td>");
        }
        h.push_str("</tr>");
    }
    h.push_str("</tbody></table></div></div>");
}

fn en_ligne(h: &mut String, fragments: &[Fragment<'_>]) {
    for fragment in fragments {
        match fragment {
            Fragment::Texte(t) => echapper(h, t),
            Fragment::Gras(t) => entre(h, "b", t),
            Fragment::Italique(t) => entre(h, "i", t),
            Fragment::Barre(t) => entre(h, "s", t),
            Fragment::Souligne(t) => entre(h, "u", t),
            Fragment::Code(t) => entre(h, "code", t),
            Fragment::Spoiler(t) => {
                h.push_str("<span class=\"spoiler\">");
                echapper(h, t);
                h.push_str("</span>");
            }
            Fragment::Lien(url) => lien(h, url, url),
            Fragment::LienNomme { texte, url } => lien(h, url, texte),
            Fragment::Mention { pseudo, moi } => {
                h.push_str(if *moi { "<span class=\"mention moi\">@" } else { "<span class=\"mention\">@" });
                echapper(h, pseudo);
                h.push_str("</span>");
            }
        }
    }
}

fn entre(h: &mut String, balise: &str, texte: &str) {
    h.push_str(&format!("<{balise}>"));
    echapper(h, texte);
    h.push_str(&format!("</{balise}>"));
}

/// Un lien. L'adresse vraie est aussi dans `title` : le nom d'un lien nommé
/// ne dit pas où l'on va.
fn lien(h: &mut String, url: &str, montre: &str) {
    h.push_str("<a href=\"");
    echapper(h, url);
    h.push_str("\" title=\"");
    echapper(h, url);
    h.push_str("\" target=\"_blank\" rel=\"noopener\">");
    echapper(h, montre);
    h.push_str("</a>");
}

/// Écrit `texte` sans qu'il puisse ouvrir une balise ni sortir d'un
/// attribut.
fn echapper(h: &mut String, texte: &str) {
    for c in texte.chars() {
        match c {
            '&' => h.push_str("&amp;"),
            '<' => h.push_str("&lt;"),
            '>' => h.push_str("&gt;"),
            '"' => h.push_str("&quot;"),
            '\'' => h.push_str("&#39;"),
            autre => h.push(autre),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendu(texte: &str) -> String {
        html(texte, &["moi", "marie"], Some("moi"))
    }

    #[test]
    fn un_message_ordinaire_tient_en_une_ligne() {
        assert_eq!(rendu("bonjour"), "<div class=\"m-ligne\">bonjour</div>");
        assert_eq!(rendu("un\n\ntrois"), "<div class=\"m-ligne\">un</div><div class=\"m-ligne\"><br></div><div class=\"m-ligne\">trois</div>");
    }

    #[test]
    fn les_marques_deviennent_des_balises() {
        assert_eq!(
            rendu("**gras** *penché* ~~faux~~ __net__ `code` ||secret||"),
            "<div class=\"m-ligne\"><b>gras</b> <i>penché</i> <s>faux</s> <u>net</u> <code>code</code> \
             <span class=\"spoiler\">secret</span></div>"
        );
        assert_eq!(
            rendu("@marie et @moi"),
            "<div class=\"m-ligne\"><span class=\"mention\">@marie</span> et <span class=\"mention moi\">@moi</span></div>"
        );
    }

    #[test]
    fn les_liens_disent_leur_adresse() {
        assert_eq!(
            rendu("[la doc](https://exemple.fr/a?b=1&c=2)"),
            "<div class=\"m-ligne\"><a href=\"https://exemple.fr/a?b=1&amp;c=2\" title=\"https://exemple.fr/a?b=1&amp;c=2\" \
             target=\"_blank\" rel=\"noopener\">la doc</a></div>"
        );
        assert!(rendu("va voir https://exemple.fr.").contains(">https://exemple.fr</a>."));
    }

    #[test]
    fn les_blocs() {
        assert_eq!(
            rendu("# Titre\n> un\n> deux\n- puce\n3. trois"),
            "<div class=\"m-titre t1\">Titre</div><blockquote><div class=\"m-ligne\">un</div><div class=\"m-ligne\">deux</div>\
             </blockquote><div class=\"m-puce\"><span class=\"m-marque\">•</span><span>puce</span></div>\
             <div class=\"m-puce\"><span class=\"m-marque\">3.</span><span>trois</span></div>"
        );
        assert_eq!(
            rendu("```Rust\nlet a = b < c;\n```"),
            "<pre class=\"m-code\"><span class=\"m-langue\">rust</span><code>let a = b &lt; c;</code></pre>"
        );
        assert_eq!(
            rendu("| nom | score |\n|---|---|\n| **a** | 12 |"),
            "<div class=\"m-tableau\"><table><thead><tr><th>nom</th><th class=\"m-droite\">score</th></tr></thead>\
             <tbody><tr><td><b>a</b></td><td class=\"m-droite\">12</td></tr></tbody></table></div>"
        );
    }

    /// Pour regarder le rendu dans un navigateur, avec la feuille de style
    /// de l'appli : `KI_HTML_ESSAI=<fichier> cargo test -p ki-core
    /// page_d_essai -- --ignored` écrit quelques messages rendus, séparés
    /// par une ligne `<!-- message -->`.
    #[test]
    #[ignore = "écrit un fichier, à la demande"]
    fn page_d_essai() {
        let Some(fichier) = std::env::var_os("KI_HTML_ESSAI") else { return };
        let messages = [
            "# Soirée de vendredi\n## Le programme\n### En détail\nOn joue ~~à 20 h~~ à 21 h, c'est __important__, @moi. \
             Le gagnant : ||personne ne le sait encore||. Tout est dans [la doc du tournoi](https://exemple.fr/tournoi).",
            "> tu avais dit 20 h\n> et pas 21 h\nOui, changé hier, @marie. À prévoir :\n- un casque qui marche, même si la \
             phrase est assez longue pour revenir à la ligne sous le texte et pas sous la puce\n- **de l'eau**\n1. on \
             s'échauffe\n2. on joue\n10. on recommence",
            "Avec sa langue :\n```rust\nfn main() {\n    println!(\"salut, une ligne assez longue pour dépasser la largeur d'un téléphone\");\n}\n```\net sans :\n```\ncargo run --release\n```",
            "Le classement :\n| Joueur | Victoires | K/D | Note |\n|---|---|---|---|\n| drion | 12 | 1,45 | **MVP** de la soirée |\n\
             | Kevin | 3 | 0,92 | ||il a rage quit|| |\n| Lina | 9 | 1,10 | [son clip](https://exemple.fr/clip) |\nBien joué à tous.",
            "Rien ne change ici : a || b || c, ma__variable__x, \\*pas penché\\*, #général, -5 degrés, <b>pas du HTML</b>",
        ];
        let page: Vec<String> = messages.iter().map(|m| rendu(m)).collect();
        std::fs::write(fichier, page.join("\n<!-- message -->\n")).expect("le fichier d'essai s'écrit");
    }

    #[test]
    fn un_graphique_se_lit_en_tableau() {
        let h = rendu("```graphique\n{\"type\": \"barres\", \"titre\": \"Victoires\", \"unite\": \"parties\", \"x\": [\"drion\", \"Kevin\"], \"series\": [{\"nom\": \"semaine\", \"valeurs\": [12, 3.5]}]}\n```");
        assert_eq!(
            h,
            "<div class=\"m-graphique\"><div class=\"m-graphique-titre\">Victoires (parties)</div><div class=\"m-tableau\">\
             <table><thead><tr><th></th><th class=\"m-droite\">semaine</th></tr></thead><tbody><tr><td>drion</td>\
             <td class=\"m-droite\">12</td></tr><tr><td>Kevin</td><td class=\"m-droite\">3,5</td></tr></tbody></table></div></div>"
        );
        // Mal formé : un bloc de code, comme les autres.
        assert!(rendu("```graphique\n{pas du json}\n```").starts_with("<pre class=\"m-code\">"));
    }

    /// Rien de ce qu'un message contient ne devient une balise ni ne sort
    /// d'un attribut — où qu'il soit : texte, marque, code, lien, pseudo,
    /// case de tableau, langue d'un bloc.
    #[test]
    fn rien_du_message_ne_devient_du_html() {
        let pieges = [
            "<script>alert(1)</script>",
            "**<img src=x onerror=alert(1)>**",
            "`<b>` et ||<i>|| et ~~<s>~~ et __<u>__ et *<em>*",
            "[<b>clic</b>](https://exemple.fr/\"onmouseover=\"alert(1))",
            "https://exemple.fr/\"><script>alert(1)</script>",
            "https://exemple.fr/'onclick='alert(1)",
            "# <h1>titre</h1>\n> <q>cité</q>\n- <li>puce</li>\n1. <ol>un</ol>",
            "```\n</code></pre><script>alert(1)</script>\n```",
            "```html\n<script>alert(1)</script>\n```",
            "| <th> | b |\n|---|---|\n| <td onclick=alert(1)> | </table><script> |",
            "@<script>",
            "```graphique\n{\"type\": \"barres\", \"titre\": \"<script>alert(1)</script>\", \"unite\": \"\\\"><b>\", \"x\": [\"<img onerror=x>\"], \"series\": [{\"nom\": \"</table>\", \"valeurs\": [1]}]}\n```",
            "&lt;script&gt; &amp; \"guillemets\" 'apostrophes'",
        ];
        for piege in pieges {
            let h = html(piege, &["<script>", "moi"], Some("moi"));
            // Les seules balises sont les nôtres.
            let mut reste = h.as_str();
            while let Some(debut) = reste.find('<') {
                let balise = &reste[debut..];
                let connue = [
                    "<div class=\"m-ligne\">", "<div class=\"m-titre t", "<div class=\"m-puce\">", "<div class=\"m-tableau\">", "</div>",
                    "<div class=\"m-graphique\">", "<div class=\"m-graphique-titre\">",
                    "<span class=\"m-marque\">", "<span class=\"spoiler\">", "<span class=\"mention", "<span class=\"m-langue\">", "<span>",
                    "</span>", "<blockquote>", "</blockquote>", "<pre class=\"m-code\">", "</pre>", "<code>", "</code>", "<b>", "</b>",
                    "<i>", "</i>", "<s>", "</s>", "<u>", "</u>", "<br>", "<a href=\"http", "</a>", "<table>", "</table>", "<thead>",
                    "</thead>", "<tbody>", "</tbody>", "<tr>", "</tr>", "<th>", "<th class=\"", "</th>", "<td>", "<td class=\"", "</td>",
                ]
                .iter()
                .any(|b| balise.starts_with(b));
                assert!(connue, "« {piege} » ouvre une balise inconnue : {}", &balise[..balise.len().min(40)]);
                reste = &balise[1..];
            }
            // Et aucun attribut n'est sorti de ses guillemets : dans une
            // balise, il n'y a de guillemets que par paires, autour des
            // valeurs que nous écrivons.
            for balise in h.split('<').skip(1).filter_map(|b| b.split_once('>')).map(|(dedans, _)| dedans) {
                assert_eq!(balise.matches('"').count() % 2, 0, "« {piege} » : {balise}");
                assert!(!balise.contains(" on"), "« {piege} » pose un gestionnaire : {balise}");
            }
            assert!(!h.contains("<script"), "« {piege} » : {h}");
        }
    }
}
