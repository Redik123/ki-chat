//! Les thèmes : des palettes entières, et l'accent au choix.
//!
//! [`crate::couleur`] reste la palette d'origine, en constantes : c'est elle
//! que suivent l'appli mobile, la page des invités et ki-studio, et c'est
//! exactement [`SOMBRE`]. Une appli qui sait changer d'allure à chaud prend
//! une [`Palette`] ici et la pose (ki-ui le fait pour egui, dans
//! `ki_ui::theme`).
//!
//! Chaque palette tient les mêmes promesses, vérifiées par les tests : les
//! textes, les tons et les pseudos se lisent (4,5:1) sur tous ses fonds, et
//! les couleurs qui portent un sens gardent leur famille — ce qui parle est
//! vert, le danger est rouge, l'alerte orange, l'information bleue.

use crate::{couleur, Couleur};

/// Toutes les couleurs d'un thème. Les rôles sont ceux de
/// [`crate::couleur`], décrits là-bas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// Du texte sombre sur des fonds clairs : ce qui « éclaire » au survol
    /// doit alors assombrir.
    pub clair: bool,
    pub bg_deep: Couleur,
    pub bg_side: Couleur,
    pub bg_base: Couleur,
    pub bg_raised: Couleur,
    pub bg_hover: Couleur,
    pub bg_active: Couleur,
    pub bg_ghost: Couleur,
    pub border: Couleur,
    pub border_soft: Couleur,
    pub border_strong: Couleur,
    pub text: Couleur,
    pub text_dim: Couleur,
    pub text_faint: Couleur,
    pub accent: Couleur,
    pub speak: Couleur,
    pub danger: Couleur,
    pub warn: Couleur,
    pub info: Couleur,
    pub invite: Couleur,
    /// Les teintes des pseudos, dans l'ordre du hachage : quelqu'un garde
    /// sa teinte d'un thème à l'autre, plus sombre sur un fond clair.
    pub pseudos: [Couleur; 8],
}

impl Palette {
    /// La palette, nommée, dans l'ordre de [`couleur::NOMMEES`].
    pub const fn nommees(&self) -> [(&'static str, Couleur); 19] {
        [
            ("BG_DEEP", self.bg_deep),
            ("BG_SIDE", self.bg_side),
            ("BG_BASE", self.bg_base),
            ("BG_RAISED", self.bg_raised),
            ("BG_HOVER", self.bg_hover),
            ("BG_ACTIVE", self.bg_active),
            ("BG_GHOST", self.bg_ghost),
            ("BORDER", self.border),
            ("BORDER_SOFT", self.border_soft),
            ("BORDER_STRONG", self.border_strong),
            ("TEXT", self.text),
            ("TEXT_DIM", self.text_dim),
            ("TEXT_FAINT", self.text_faint),
            ("ACCENT", self.accent),
            ("SPEAK", self.speak),
            ("DANGER", self.danger),
            ("WARN", self.warn),
            ("INFO", self.info),
            ("INVITE", self.invite),
        ]
    }

    /// Les couleurs d'une série (bandes d'un égaliseur, courbes) : comme
    /// [`couleur::SERIES`], prises dans cette palette. La première est le
    /// vert de ce qui parle quand l'accent choisi se confondrait avec une
    /// autre de la série.
    pub fn series(&self) -> [Couleur; 8] {
        let p = &self.pseudos;
        let suite = [self.info, self.warn, p[4], p[3], p[6], p[5], p[7]];
        let premiere = if suite.iter().any(|c| c.ecart(self.accent) < 60.0) { self.speak } else { self.accent };
        [premiere, suite[0], suite[1], suite[2], suite[3], suite[4], suite[5], suite[6]]
    }

    /// Les fonds où l'on écrit.
    pub const fn fonds(&self) -> [Couleur; 4] {
        [self.bg_deep, self.bg_side, self.bg_base, self.bg_raised]
    }

    /// Le fond le plus exigeant : celui où le texte ressort le moins. Une
    /// couleur venue d'ailleurs (un rôle, un rang) qui se lit là se lit
    /// partout. En sombre, c'est le plus clair des fonds ; en clair, le
    /// plus foncé.
    pub fn fond_exigeant(&self) -> Couleur {
        self.fonds()
            .into_iter()
            .min_by(|a, b| self.text.contraste(*a).total_cmp(&self.text.contraste(*b)))
            .unwrap_or(self.bg_raised)
    }
}

/// Le thème de toujours : [`crate::couleur`], couleur pour couleur.
pub const SOMBRE: Palette = Palette {
    clair: false,
    bg_deep: couleur::BG_DEEP,
    bg_side: couleur::BG_SIDE,
    bg_base: couleur::BG_BASE,
    bg_raised: couleur::BG_RAISED,
    bg_hover: couleur::BG_HOVER,
    bg_active: couleur::BG_ACTIVE,
    bg_ghost: couleur::BG_GHOST,
    border: couleur::BORDER,
    border_soft: couleur::BORDER_SOFT,
    border_strong: couleur::BORDER_STRONG,
    text: couleur::TEXT,
    text_dim: couleur::TEXT_DIM,
    text_faint: couleur::TEXT_FAINT,
    accent: couleur::ACCENT,
    speak: couleur::SPEAK,
    danger: couleur::DANGER,
    warn: couleur::WARN,
    info: couleur::INFO,
    invite: couleur::INVITE,
    pseudos: couleur::PSEUDOS,
};

/// Le clair : un gris très pâle, des cartes blanches posées dessus. Pas
/// l'inverse du sombre — les teintes y sont refaites, assez foncées pour se
/// lire.
pub const CLAIR: Palette = Palette {
    clair: true,
    bg_deep: Couleur::rgb(0xf6, 0xf8, 0xfa),
    bg_side: Couleur::rgb(0xe8, 0xec, 0xf1),
    bg_base: Couleur::rgb(0xef, 0xf2, 0xf6),
    bg_raised: Couleur::rgb(0xff, 0xff, 0xff),
    bg_hover: Couleur::rgb(0xe0, 0xe6, 0xed),
    bg_active: Couleur::rgb(0xd2, 0xdb, 0xe5),
    bg_ghost: Couleur::rgb(0xed, 0xf1, 0xf5),
    border: Couleur::rgb(0xcb, 0xd4, 0xde),
    border_soft: Couleur::rgb(0xdb, 0xe2, 0xe9),
    border_strong: Couleur::rgb(0x98, 0xa5, 0xb4),
    text: Couleur::rgb(0x17, 0x20, 0x2b),
    text_dim: Couleur::rgb(0x46, 0x56, 0x6a),
    text_faint: Couleur::rgb(0x59, 0x67, 0x79),
    accent: Couleur::rgb(0x00, 0x68, 0x38),
    speak: Couleur::rgb(0x00, 0x68, 0x28),
    danger: Couleur::rgb(0xac, 0x1a, 0x24),
    warn: Couleur::rgb(0x94, 0x41, 0x00),
    info: Couleur::rgb(0x00, 0x56, 0xb8),
    invite: Couleur::rgb(0x71, 0x57, 0x00),
    pseudos: [
        Couleur::rgb(0x15, 0x67, 0x45),
        Couleur::rgb(0x00, 0x54, 0xbc),
        Couleur::rgb(0x90, 0x44, 0x00),
        Couleur::rgb(0xaa, 0x00, 0x55),
        Couleur::rgb(0x6a, 0x27, 0xe0),
        Couleur::rgb(0x0b, 0x64, 0x6b),
        Couleur::rgb(0x6a, 0x59, 0x00),
        Couleur::rgb(0xad, 0x19, 0x19),
    ],
};

/// Noël : le fil sur du vert sapin, les colonnes en rouge profond, l'accent
/// doré.
pub const NOEL: Palette = Palette {
    clair: false,
    bg_deep: Couleur::rgb(0x0b, 0x14, 0x11),
    bg_side: Couleur::rgb(0x24, 0x10, 0x16),
    bg_base: Couleur::rgb(0x14, 0x22, 0x1c),
    bg_raised: Couleur::rgb(0x1a, 0x2a, 0x23),
    bg_hover: Couleur::rgb(0x24, 0x38, 0x2f),
    bg_active: Couleur::rgb(0x5a, 0x1c, 0x26),
    bg_ghost: Couleur::rgb(0x17, 0x25, 0x1f),
    border: Couleur::rgb(0x2e, 0x43, 0x38),
    border_soft: Couleur::rgb(0x20, 0x31, 0x29),
    border_strong: Couleur::rgb(0x4d, 0x63, 0x57),
    text: Couleur::rgb(0xf2, 0xef, 0xe6),
    text_dim: Couleur::rgb(0xa9, 0xb5, 0xa8),
    text_faint: Couleur::rgb(0x87, 0x96, 0x8a),
    accent: Couleur::rgb(0xf0, 0xc7, 0x5e),
    speak: Couleur::rgb(0x2e, 0xe6, 0x8a),
    danger: Couleur::rgb(0xff, 0x7c, 0x7c),
    warn: Couleur::rgb(0xff, 0x9a, 0x52),
    info: Couleur::rgb(0x6d, 0xb3, 0xff),
    invite: Couleur::rgb(0xe9, 0xb1, 0x89),
    pseudos: couleur::PSEUDOS,
};

/// Nouvel an : bleu nuit et or.
pub const NOUVEL_AN: Palette = Palette {
    clair: false,
    bg_deep: Couleur::rgb(0x0a, 0x0e, 0x1c),
    bg_side: Couleur::rgb(0x0e, 0x14, 0x26),
    bg_base: Couleur::rgb(0x12, 0x19, 0x30),
    bg_raised: Couleur::rgb(0x18, 0x21, 0x3c),
    bg_hover: Couleur::rgb(0x21, 0x2c, 0x4e),
    bg_active: Couleur::rgb(0x2c, 0x3a, 0x66),
    bg_ghost: Couleur::rgb(0x16, 0x1e, 0x36),
    border: Couleur::rgb(0x29, 0x35, 0x5a),
    border_soft: Couleur::rgb(0x1d, 0x27, 0x45),
    border_strong: Couleur::rgb(0x4a, 0x58, 0x80),
    text: Couleur::rgb(0xee, 0xf1, 0xfa),
    text_dim: Couleur::rgb(0xa0, 0xab, 0xc8),
    text_faint: Couleur::rgb(0x82, 0x8e, 0xae),
    accent: Couleur::rgb(0xf2, 0xc7, 0x5c),
    speak: Couleur::rgb(0x00, 0xe6, 0x76),
    danger: Couleur::rgb(0xff, 0x6f, 0x6f),
    warn: Couleur::rgb(0xff, 0x9a, 0x52),
    info: Couleur::rgb(0x6a, 0xae, 0xff),
    invite: Couleur::rgb(0xe9, 0xb1, 0x89),
    pseudos: couleur::PSEUDOS,
};

/// Les thèmes proposés.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Theme {
    #[default]
    Sombre,
    Clair,
    Noel,
    NouvelAn,
}

impl Theme {
    pub const TOUS: [Theme; 4] = [Theme::Sombre, Theme::Clair, Theme::Noel, Theme::NouvelAn];

    pub const fn nom(self) -> &'static str {
        match self {
            Theme::Sombre => "Sombre",
            Theme::Clair => "Clair",
            Theme::Noel => "Noël",
            Theme::NouvelAn => "Nouvel an",
        }
    }

    /// La clé mémorisée.
    pub const fn cle(self) -> &'static str {
        match self {
            Theme::Sombre => "sombre",
            Theme::Clair => "clair",
            Theme::Noel => "noel",
            Theme::NouvelAn => "nouvel-an",
        }
    }

    /// Relit une clé ; inconnue (un thème d'une version plus récente), le
    /// sombre.
    pub fn depuis(cle: &str) -> Self {
        Self::TOUS.into_iter().find(|t| t.cle() == cle).unwrap_or_default()
    }

    /// L'accent se choisit ; les thèmes de fête ont le leur.
    pub const fn accent_au_choix(self) -> bool {
        matches!(self, Theme::Sombre | Theme::Clair)
    }

    /// Sa palette. L'accent ne compte que pour les thèmes où il se choisit.
    pub fn palette(self, accent: Accent) -> Palette {
        let mut palette = match self {
            Theme::Sombre => SOMBRE,
            Theme::Clair => CLAIR,
            Theme::Noel => NOEL,
            Theme::NouvelAn => NOUVEL_AN,
        };
        if self.accent_au_choix() {
            palette.accent = accent.couleur(palette.clair);
        }
        palette
    }
}

/// Les accents au choix. Ni rouge ni orange : ils diraient « danger » ou
/// « attention » sur chaque bouton.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Accent {
    /// Le vert ki-chat.
    #[default]
    Vert,
    Turquoise,
    Bleu,
    Violet,
    Rose,
}

impl Accent {
    pub const TOUS: [Accent; 5] = [Accent::Vert, Accent::Turquoise, Accent::Bleu, Accent::Violet, Accent::Rose];

    pub const fn nom(self) -> &'static str {
        match self {
            Accent::Vert => "Vert",
            Accent::Turquoise => "Turquoise",
            Accent::Bleu => "Bleu",
            Accent::Violet => "Violet",
            Accent::Rose => "Rose",
        }
    }

    pub const fn cle(self) -> &'static str {
        match self {
            Accent::Vert => "vert",
            Accent::Turquoise => "turquoise",
            Accent::Bleu => "bleu",
            Accent::Violet => "violet",
            Accent::Rose => "rose",
        }
    }

    pub fn depuis(cle: &str) -> Self {
        Self::TOUS.into_iter().find(|a| a.cle() == cle).unwrap_or_default()
    }

    /// Sa teinte sur fond sombre, ou sur fond clair.
    pub const fn couleur(self, clair: bool) -> Couleur {
        match (self, clair) {
            (Accent::Vert, false) => couleur::ACCENT,
            (Accent::Vert, true) => CLAIR.accent,
            (Accent::Turquoise, false) => Couleur::rgb(0x22, 0xd3, 0xee),
            (Accent::Turquoise, true) => Couleur::rgb(0x09, 0x63, 0x71),
            (Accent::Bleu, false) => Couleur::rgb(0x60, 0xa0, 0xff),
            (Accent::Bleu, true) => Couleur::rgb(0x17, 0x55, 0xba),
            (Accent::Violet, false) => Couleur::rgb(0xa8, 0x8c, 0xfa),
            (Accent::Violet, true) => Couleur::rgb(0x62, 0x36, 0xd5),
            (Accent::Rose, false) => Couleur::rgb(0xf4, 0x72, 0xb6),
            (Accent::Rose, true) => Couleur::rgb(0xa8, 0x10, 0x5f),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toutes() -> Vec<(String, Palette)> {
        Theme::TOUS
            .into_iter()
            .flat_map(|t| {
                let accents = if t.accent_au_choix() { &Accent::TOUS[..] } else { &Accent::TOUS[..1] };
                accents.iter().map(move |a| (format!("{} / {}", t.nom(), a.nom()), t.palette(*a)))
            })
            .collect()
    }

    /// Le sombre est la palette de toujours, et c'est lui par défaut.
    #[test]
    fn le_sombre_est_la_palette_d_origine() {
        let p = Theme::default().palette(Accent::default());
        assert_eq!(p, SOMBRE);
        assert_eq!(p.nommees(), couleur::NOMMEES);
        assert_eq!(p.pseudos, couleur::PSEUDOS);
        assert_eq!(p.series(), couleur::SERIES);
        // Le fond où `member_color` a toujours vérifié la couleur d'un rôle.
        assert_eq!(p.fond_exigeant(), couleur::BG_RAISED);
    }

    /// Dans chaque thème et avec chaque accent, tout ce qui s'écrit se lit
    /// sur tous les fonds : textes, tons, pseudos. Et un libellé posé sur
    /// l'accent (écrit en `BG_DEEP`) aussi.
    #[test]
    fn tout_ce_qui_s_ecrit_se_lit_dans_chaque_theme() {
        for (nom, p) in toutes() {
            for fond in p.fonds() {
                let ecrits = p.nommees().into_iter().skip(10).chain(p.pseudos.map(|c| ("un pseudo", c)));
                for (quoi, c) in ecrits {
                    let lu = c.contraste(fond);
                    assert!(lu >= 4.5, "{nom} : {quoi} {} sur {} : {lu:.2}", c.en_css(), fond.en_css());
                }
            }
            // Le texte courant se lit encore sur une ligne survolée ou choisie.
            for fond in [p.bg_hover, p.bg_active, p.bg_ghost] {
                assert!(p.text.contraste(fond) >= 7.0 && p.text_dim.contraste(fond) >= 4.5, "{nom} : {}", fond.en_css());
            }
        }
    }

    /// Les paires que l'on dessine vraiment, au-delà du texte sur un fond nu :
    /// un ton écrit sur sa propre teinte (boutons teintés, bandeaux,
    /// pastilles, à 44 sur 255 au survol), l'accent sous un libellé en
    /// `BG_DEEP`, survolé et enfoncé compris, une initiale dans son avatar.
    #[test]
    fn les_paires_dessinees_se_lisent() {
        let noir = Couleur::rgb(0, 0, 0);
        for (nom, p) in toutes() {
            for (quoi, c) in [("accent", p.accent), ("danger", p.danger), ("alerte", p.warn), ("info", p.info), ("parle", p.speak), ("invité", p.invite)] {
                for fond in p.fonds() {
                    let lu = c.contraste(fond.melanger(c, 44.0 / 255.0));
                    assert!(lu >= 4.45, "{nom} : {quoi} sur sa teinte, sur {} : {lu:.2}", fond.en_css());
                }
                // Des étiquettes et des compteurs s'écrivent en `BG_DEEP` sur un ton plein.
                assert!(p.bg_deep.contraste(c) >= 4.5, "{nom} : un compteur sur {quoi}");
                assert!(c.contraste(p.bg_hover) >= 4.5, "{nom} : {quoi} sur une ligne survolée");
            }
            let vers = if p.clair { noir } else { Couleur::rgb(255, 255, 255) };
            for (etat, fond) in [("survolé", p.accent.melanger(vers, 0.12)), ("enfoncé", p.accent.melanger(noir, 0.18))] {
                assert!(p.bg_deep.contraste(fond) >= 4.5, "{nom} : le bouton principal {etat}");
            }
            for c in p.pseudos {
                assert!(c.contraste(p.bg_raised.melanger(c, 0.22)) >= 4.0, "{nom} : une initiale dans son avatar");
                assert!(c.contraste(p.bg_hover) >= 4.5 && c.contraste(p.bg_active) >= 4.4, "{nom} : le pseudo {} sur une ligne survolée ou choisie", c.en_css());
            }
        }
    }

    /// Une couleur de rôle est choisie par quelqu'un, sur un autre écran :
    /// elle se lit sur tous les fonds de chaque thème, et la teinte reste.
    #[test]
    fn les_couleurs_de_role_se_lisent_dans_chaque_theme() {
        for (nom, p) in toutes() {
            for i in 0..216u32 {
                let c = Couleur::rgb((i / 36 * 51) as u8, (i / 6 % 6 * 51) as u8, (i % 6 * 51) as u8);
                let vue = c.lisible_sur(p.fond_exigeant(), 4.5);
                for fond in p.fonds() {
                    assert!(vue.contraste(fond) >= 4.5, "{nom} : le rôle {} vu {} sur {}", c.en_css(), vue.en_css(), fond.en_css());
                }
            }
        }
    }

    /// Une couleur qui a un sens garde sa famille, et deux sens ne se
    /// confondent pas.
    #[test]
    fn les_couleurs_gardent_leur_sens() {
        for (nom, p) in toutes() {
            assert!(p.speak.g > p.speak.r && p.speak.g > p.speak.b, "{nom} : ce qui parle est vert");
            assert!(p.danger.r > p.danger.g + 60 && p.danger.r > p.danger.b + 60, "{nom} : le danger est rouge");
            assert!(p.info.b > p.info.r && p.info.b > p.info.g, "{nom} : l'information est bleue");
            assert!(p.warn.r > p.warn.g && p.warn.g > p.warn.b, "{nom} : l'alerte est orange");
            let sens = [("speak", p.speak), ("danger", p.danger), ("warn", p.warn), ("info", p.info), ("invite", p.invite)];
            for (i, (a, ca)) in sens.iter().enumerate() {
                for (b, cb) in &sens[i + 1..] {
                    assert!(ca.ecart(*cb) >= 30.0, "{nom} : {a} et {b} se confondent");
                }
            }
            for (a, ca) in &sens[1..3] {
                assert!(ca.ecart(p.accent) >= 40.0, "{nom} : l'accent se confond avec {a}");
            }
            let mut series = p.series().to_vec();
            series.dedup();
            assert_eq!(series.len(), 8, "{nom} : deux couleurs de série identiques");
        }
    }

    #[test]
    fn les_cles_se_relisent() {
        for t in Theme::TOUS {
            assert_eq!(Theme::depuis(t.cle()), t);
        }
        for a in Accent::TOUS {
            assert_eq!(Accent::depuis(a.cle()), a);
        }
        assert_eq!(Theme::depuis("paques"), Theme::Sombre, "un thème qu'on ne connaît pas");
        assert_eq!(Accent::depuis(""), Accent::Vert);
    }
}
