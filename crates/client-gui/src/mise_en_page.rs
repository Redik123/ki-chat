//! La place qu'a l'appli : une rupture de largeur, lue une fois par image,
//! et ce qu'elle fait des deux colonnes de l'écran principal — les salons à
//! gauche, les membres à droite. Chacune est à sa place, rangée d'un clic,
//! ou, quand la fenêtre est trop étroite pour la garder, ouverte en tiroir
//! par-dessus la conversation.
//!
//! La porte de l'étape 2 du plan : ki-chat tient en demi-écran sur un
//! portable 1080p réglé à 150 %, soit environ 640 points de large.

use eframe::egui;
use ki_ui::jetons::{espace, marge, ombre};

use crate::icons::Icon;
use crate::{theme, ui, KiApp, VoiceSnapshot};

/// La largeur de la fenêtre, en quatre paliers. Calculée une fois par image
/// ([`Rupture::de`]) : les pages qui s'adaptent la lisent au lieu d'inventer
/// chacune leur seuil.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Rupture {
    /// Moins de 640 points : un demi-écran de portable. La conversation
    /// prend toute la largeur ; salons et membres viennent en tiroir.
    Compacte,
    /// De 640 à 900 : les salons gardent leur colonne, les membres viennent
    /// en tiroir — à deux colonnes, il ne restait que 200 points au fil.
    Etroite,
    /// De 900 à 1400 : tout à sa place.
    Normale,
    /// Au-delà : un grand écran.
    Large,
}

impl Rupture {
    /// Sous ce seuil : [`Rupture::Compacte`].
    pub(crate) const ETROITE: f32 = 640.0;
    /// Sous ce seuil : [`Rupture::Etroite`].
    pub(crate) const NORMALE: f32 = 900.0;
    /// À partir de ce seuil : [`Rupture::Large`].
    pub(crate) const LARGE: f32 = 1400.0;

    /// Le palier d'une largeur, en points d'interface.
    pub(crate) fn de(largeur: f32) -> Self {
        if largeur < Self::ETROITE {
            Rupture::Compacte
        } else if largeur < Self::NORMALE {
            Rupture::Etroite
        } else if largeur < Self::LARGE {
            Rupture::Normale
        } else {
            Rupture::Large
        }
    }
}

/// L'une des deux colonnes de l'écran principal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Colonne {
    Salons,
    Membres,
}

impl Colonne {
    /// Le palier à partir duquel la colonne garde sa place à côté de la
    /// conversation ; en dessous, elle ne vient qu'en tiroir.
    fn a_sa_place_des(self) -> Rupture {
        match self {
            Colonne::Salons => Rupture::Etroite,
            Colonne::Membres => Rupture::Normale,
        }
    }
}

/// Comment une colonne se montre dans cette image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tenue {
    /// À sa place, à côté de la conversation.
    EnPlace,
    /// Rangée : on ne la voit pas, un bouton de l'en-tête la rappelle.
    Rangee,
    /// Par-dessus la conversation, le temps d'un choix.
    Tiroir,
}

/// Ce qu'on a choisi des colonnes. Rangées ou non : retenu d'un lancement à
/// l'autre (`salons_ranges`, `membres_ranges` dans les réglages). Le tiroir
/// ouvert, lui, ne vaut que pour le moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Colonnes {
    pub(crate) salons_ranges: bool,
    pub(crate) membres_ranges: bool,
    pub(crate) tiroir: Option<Colonne>,
}

impl Colonnes {
    fn rangee(&self, colonne: Colonne) -> bool {
        match colonne {
            Colonne::Salons => self.salons_ranges,
            Colonne::Membres => self.membres_ranges,
        }
    }

    /// Comment `colonne` se montre au palier `rupture`.
    pub(crate) fn tenue(&self, colonne: Colonne, rupture: Rupture) -> Tenue {
        if rupture >= colonne.a_sa_place_des() {
            if self.rangee(colonne) {
                Tenue::Rangee
            } else {
                Tenue::EnPlace
            }
        } else if self.tiroir == Some(colonne) {
            Tenue::Tiroir
        } else {
            Tenue::Rangee
        }
    }

    /// Le clic sur le bouton de la colonne : là où elle a sa place, on la
    /// range ou on la remet — et c'est retenu ; là où elle ne l'a pas, on
    /// ouvre ou ferme son tiroir. Un seul tiroir à la fois.
    pub(crate) fn basculer(&mut self, colonne: Colonne, rupture: Rupture) {
        if rupture >= colonne.a_sa_place_des() {
            match colonne {
                Colonne::Salons => self.salons_ranges = !self.salons_ranges,
                Colonne::Membres => self.membres_ranges = !self.membres_ranges,
            }
            self.tiroir = None;
        } else if self.tiroir == Some(colonne) {
            self.tiroir = None;
        } else {
            self.tiroir = Some(colonne);
        }
    }

    /// À appeler à chaque image : un tiroir n'a plus lieu d'être quand la
    /// fenêtre s'est élargie au point que sa colonne a retrouvé sa place.
    pub(crate) fn suivre(&mut self, rupture: Rupture) {
        if self.tiroir.is_some_and(|c| rupture >= c.a_sa_place_des()) {
            self.tiroir = None;
        }
    }

    /// Le tiroir ouvert, s'il y en a un : Échap, un clic à côté ou un choix
    /// fait dedans le referment.
    pub(crate) fn fermer_le_tiroir(&mut self) -> bool {
        self.tiroir.take().is_some()
    }
}

/// La largeur d'un tiroir : celle de sa colonne à sa place, sans jamais
/// couvrir toute la conversation — on doit voir qu'elle est dessous, et
/// pouvoir cliquer à côté pour refermer.
fn largeur_du_tiroir(colonne: Colonne, place: f32) -> f32 {
    let voulue = match colonne {
        Colonne::Salons => crate::SIDEBAR_WIDTH,
        Colonne::Membres => crate::ROSTER_WIDTH + espace::XXL,
    };
    voulue.min(place * 0.85)
}

impl KiApp {
    /// Le bouton d'une colonne, dans l'en-tête de la conversation : il la
    /// range ou la remet, ou ouvre son tiroir quand elle n'a pas la place.
    pub(crate) fn bouton_de_colonne(&mut self, ui: &mut egui::Ui, colonne: Colonne) {
        let tenue = self.reglages.colonnes.tenue(colonne, self.rupture);
        let (icone, bulle) = match (colonne, tenue) {
            (Colonne::Salons, Tenue::EnPlace) => (Icon::Menu, "Ranger les salons"),
            (Colonne::Salons, _) => (Icon::Menu, "Salons"),
            (Colonne::Membres, Tenue::EnPlace) => (Icon::Membres, "Ranger la liste des membres"),
            (Colonne::Membres, _) => (Icon::Membres, "Membres"),
        };
        // Allumé quand on la voit : le bouton dit aussi où elle en est.
        let vue = tenue != Tenue::Rangee;
        let bouton = ui::Bouton::icone_seule(icone).cote(24.0).couleur_si(vue.then_some(theme::TEXT())).bulle(bulle).show(ui);
        // La liste des membres rangée cache les pastilles des messages
        // privés : un point sur son bouton dit qu'il y en a.
        if colonne == Colonne::Membres && tenue != Tenue::EnPlace && self.prives.a_lire() > 0 {
            ui.painter().circle_filled(bouton.rect.right_top() + egui::vec2(-3.0, 3.0), 4.0, theme::ACCENT());
        }
        if bouton.clicked() {
            self.reglages.colonnes.basculer(colonne, self.rupture);
        }
    }

    /// Le tiroir ouvert, posé sur la conversation sous un voile : un clic
    /// sur le voile le referme. À appeler après la page, pour qu'il passe
    /// devant elle.
    pub(crate) fn tiroir(&mut self, ctx: &egui::Context, voice: &VoiceSnapshot) {
        let Some(colonne) = self.reglages.colonnes.tiroir else { return };
        let zone = self.zone_des_colonnes;
        if !zone.is_positive() {
            return;
        }
        let largeur = largeur_du_tiroir(colonne, zone.width());
        let rect = match colonne {
            Colonne::Salons => egui::Rect::from_min_size(zone.min, egui::vec2(largeur, zone.height())),
            Colonne::Membres => egui::Rect::from_min_size(
                egui::pos2(zone.max.x - largeur, zone.min.y),
                egui::vec2(largeur, zone.height()),
            ),
        };
        // Le voile et le tiroir dans une seule couche : en deux, egui retenait
        // leur ordre d'un lancement à l'autre, et un clic sur le voile le
        // faisait passer devant le tiroir, qu'il assombrissait.
        let voile = egui::Area::new(egui::Id::unique("tiroir"))
            .order(egui::Order::Middle)
            .fixed_pos(zone.min)
            .show(ctx, |ui| {
                // Toute la zone se clique : ce qui tombe hors du tiroir le
                // referme. Les widgets du tiroir, posés après, passent devant.
                let voile = ui.allocate_rect(zone, egui::Sense::click());
                ui.painter().rect_filled(zone, 0.0, ombre::VOILE());
                ui.painter().add(ombre::TIROIR().as_shape(rect, 0.0));
                ui.painter().rect_filled(rect, 0.0, theme::BG_SIDE());
                // Les panneaux de la colonne prennent la place qu'on leur
                // donne : exactement celle du tiroir.
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    ui.set_min_size(rect.size());
                    match colonne {
                        Colonne::Salons => self.colonne_des_salons(ui, voice),
                        Colonne::Membres => {
                            egui::Frame::NONE
                                .inner_margin(marge::symetrique(espace::M, espace::L))
                                .show(ui, |ui| {
                                    ui.set_min_size(ui.available_size());
                                    self.colonne_des_membres(ui, voice);
                                });
                        }
                    }
                });
                voile
            })
            .inner;
        // Un clic dans le vide du tiroir arrive aussi au voile, qui est
        // dessous : seul compte celui qui tombe à côté.
        let a_cote = voile.interact_pointer_pos().is_some_and(|p| !rect.contains(p));
        if voile.clicked() && a_cote {
            self.reglages.colonnes.fermer_le_tiroir();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn les_paliers_tombent_aux_bons_seuils() {
        assert_eq!(Rupture::de(480.0), Rupture::Compacte);
        assert_eq!(Rupture::de(639.9), Rupture::Compacte);
        assert_eq!(Rupture::de(640.0), Rupture::Etroite);
        assert_eq!(Rupture::de(899.0), Rupture::Etroite);
        assert_eq!(Rupture::de(900.0), Rupture::Normale);
        assert_eq!(Rupture::de(1399.0), Rupture::Normale);
        assert_eq!(Rupture::de(1400.0), Rupture::Large);
        assert!(Rupture::Compacte < Rupture::Etroite && Rupture::Normale < Rupture::Large);
    }

    /// Ce qu'on voit d'origine : tout à sa place sur un écran ordinaire ; en
    /// demi-écran, la conversation seule, et rien n'est retenu de ce qu'elle
    /// a dû cacher.
    #[test]
    fn d_origine_les_colonnes_sont_la_ou_elles_tiennent() {
        let c = Colonnes::default();
        for rupture in [Rupture::Normale, Rupture::Large] {
            assert_eq!(c.tenue(Colonne::Salons, rupture), Tenue::EnPlace);
            assert_eq!(c.tenue(Colonne::Membres, rupture), Tenue::EnPlace);
        }
        assert_eq!(c.tenue(Colonne::Salons, Rupture::Etroite), Tenue::EnPlace);
        assert_eq!(c.tenue(Colonne::Membres, Rupture::Etroite), Tenue::Rangee);
        assert_eq!(c.tenue(Colonne::Salons, Rupture::Compacte), Tenue::Rangee);
        assert_eq!(c.tenue(Colonne::Membres, Rupture::Compacte), Tenue::Rangee);
    }

    /// Là où la colonne a sa place, le bouton la range et la remet, et c'est
    /// retenu ; là où elle ne l'a pas, il ouvre son tiroir sans rien retenir.
    #[test]
    fn le_bouton_range_ou_ouvre_le_tiroir_selon_la_place() {
        let mut c = Colonnes::default();
        c.basculer(Colonne::Membres, Rupture::Normale);
        assert!(c.membres_ranges && c.tiroir.is_none());
        assert_eq!(c.tenue(Colonne::Membres, Rupture::Large), Tenue::Rangee);
        c.basculer(Colonne::Membres, Rupture::Large);
        assert_eq!(c.tenue(Colonne::Membres, Rupture::Large), Tenue::EnPlace);

        c.basculer(Colonne::Membres, Rupture::Etroite);
        assert_eq!(c.tenue(Colonne::Membres, Rupture::Etroite), Tenue::Tiroir);
        assert!(!c.membres_ranges, "un tiroir ne se retient pas");
        // Un seul tiroir : ouvrir celui des salons ferme celui des membres.
        c.basculer(Colonne::Salons, Rupture::Compacte);
        assert_eq!(c.tiroir, Some(Colonne::Salons));
        assert_eq!(c.tenue(Colonne::Membres, Rupture::Compacte), Tenue::Rangee);
        c.basculer(Colonne::Salons, Rupture::Compacte);
        assert_eq!(c.tiroir, None);
    }

    /// Le tiroir disparaît quand la fenêtre s'élargit assez ; une colonne
    /// rangée exprès le reste quand elle s'élargit encore.
    #[test]
    fn le_tiroir_s_efface_quand_la_place_revient() {
        let mut c = Colonnes { salons_ranges: true, ..Colonnes::default() };
        c.basculer(Colonne::Salons, Rupture::Compacte);
        assert_eq!(c.tenue(Colonne::Salons, Rupture::Compacte), Tenue::Tiroir);
        c.suivre(Rupture::Etroite);
        assert_eq!(c.tiroir, None);
        assert_eq!(c.tenue(Colonne::Salons, Rupture::Etroite), Tenue::Rangee, "rangée exprès, elle le reste");

        c.basculer(Colonne::Membres, Rupture::Etroite);
        c.suivre(Rupture::Etroite);
        assert_eq!(c.tiroir, Some(Colonne::Membres), "toujours trop étroit pour les membres");
        assert!(c.fermer_le_tiroir());
        assert!(!c.fermer_le_tiroir(), "rien à fermer");
    }
}
