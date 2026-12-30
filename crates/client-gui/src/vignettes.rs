//! Les vignettes : une petite image de chaque stream du salon vocal, pour
//! ceux qui ne le regardent pas.
//!
//! Le streamer en donne une de temps en temps, prise dans ce qu'il encode
//! déjà ([`brancher`]) : ni capture ni conversion de plus, une trame clé
//! décodée à part et réduite, sur un fil qui ne fait que ça. Le serveur la
//! garde en mémoire et la rend à qui la demande. Celui qui affiche un stream
//! sans le regarder la redemande tant qu'il l'affiche ([`Vignettes`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use eframe::egui;
use ki_protocol::{ClientMsg, VIGNETTE_STREAM_BOITE, VIGNETTE_STREAM_PAS_S};
use ki_video::{FrameEmit, Qualites, ViewerDecoder};

/// Entre deux vignettes d'un même stream.
pub(crate) const PAS: Duration = Duration::from_secs(VIGNETTE_STREAM_PAS_S);
/// Entre deux demandes, tant qu'aucune n'est arrivée.
const PAS_SANS_IMAGE: Duration = Duration::from_secs(3);
/// Une vignette que personne n'affiche depuis ce temps ne se redemande plus.
const AFFICHEE: Duration = Duration::from_secs(2);

/// Intercale la prise de vignettes devant l'émission : quand `qualites` en
/// attend une, la trame clé qui passe part aussi vers un fil à elle, qui la
/// réduit et la donne à `envoyer`. Le fil s'arrête avec l'émission.
pub(crate) fn brancher(
    emit: FrameEmit,
    qualites: Arc<Qualites>,
    envoyer: impl Fn(ClientMsg) + Send + 'static,
) -> FrameEmit {
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
    let fil = std::thread::Builder::new().name("vignette-stream".into()).spawn(move || {
        while let Ok(h264) = rx.recv() {
            if let Some(image) = fabriquer(&h264) {
                envoyer(ClientMsg::StreamVignette { image });
            }
        }
    });
    if fil.is_err() {
        return emit;
    }
    Arc::new(move |f| {
        if f.idr && !f.basse && qualites.prendre_vignette() {
            // Le fil encore sur la précédente : celle-ci se passe.
            let _ = tx.try_send(f.data.clone());
        }
        emit(f);
    })
}

/// D'une trame clé H.264 à la vignette telle qu'elle voyage. `None` : elle ne
/// se décode pas, ou ne tient pas dans ce que le serveur accepte.
fn fabriquer(h264: &[u8]) -> Option<String> {
    let image = ViewerDecoder::new().ok()?.decode(h264)?;
    let (l, h) = (image.width as u32, image.height as u32);
    let pleine = image::RgbaImage::from_raw(l, h, bytemuck::cast_slice(&image.rgba).to_vec())?;
    let (bl, bh) = VIGNETTE_STREAM_BOITE;
    let petite = image::DynamicImage::ImageRgba8(pleine).thumbnail(bl, bh).into_rgb8();
    // Une image très chargée dépasse à la première qualité : moins fine, elle
    // tient.
    [72, 50, 30].into_iter().find_map(|qualite| {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, qualite).encode_image(&petite).ok()?;
        let texte = base64::engine::general_purpose::STANDARD.encode(&jpeg);
        ki_protocol::check_vignette_stream(&texte).ok()?;
        Some(texte)
    })
}

/// La vignette reçue, vérifiée puis décodée. Elle vient d'un autre membre :
/// ses dimensions sont bornées avant que le décodeur n'y touche.
fn lire(image: &str) -> Option<egui::ColorImage> {
    let jpeg = ki_protocol::check_vignette_stream(image).ok()?;
    let decodee = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).ok()?.into_rgba8();
    let taille = [decodee.width() as usize, decodee.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(taille, decodee.as_raw()))
}

/// Une vignette suivie : quand on l'a affichée, demandée, et ce qu'on en a.
#[derive(Default)]
struct Fiche {
    affichee: Option<Instant>,
    demandee: Option<Instant>,
    /// Une image reçue est en cours de décodage.
    en_decodage: bool,
    version: u64,
    texture: Option<egui::TextureHandle>,
}

impl Fiche {
    /// Faut-il la demander ? Oui si elle s'affiche, et si la dernière demande
    /// date.
    fn a_demander(&self, maintenant: Instant) -> bool {
        let pas = if self.version == 0 { PAS_SANS_IMAGE } else { PAS };
        self.affichee.is_some_and(|t| maintenant.duration_since(t) < AFFICHEE)
            && self.demandee.is_none_or(|t| maintenant.duration_since(t) >= pas)
    }
}

/// Une vignette décodée : le stream, sa version, l'image.
type Decodee = (u32, u64, Option<egui::ColorImage>);

/// Les vignettes des streams qu'on affiche sans les regarder.
#[derive(Default)]
pub(crate) struct Vignettes {
    fiches: RefCell<HashMap<u32, Fiche>>,
    decodees: Arc<Mutex<Vec<Decodee>>>,
    /// La dernière que j'ai demandée à mon propre encodeur.
    pub(crate) mienne: Option<Instant>,
}

impl Vignettes {
    /// La vignette d'un stream, telle qu'on l'a. L'afficher, c'est aussi
    /// demander qu'elle reste à jour.
    pub(crate) fn montrer(&self, stream_id: u32) -> Option<egui::TextureHandle> {
        let mut fiches = self.fiches.borrow_mut();
        let fiche = fiches.entry(stream_id).or_default();
        fiche.affichee = Some(Instant::now());
        fiche.texture.clone()
    }

    /// Range ce qui vient d'être décodé, oublie ce qui n'est plus dans le
    /// salon (`presents`), et rend ce qu'il faut demander au serveur.
    pub(crate) fn tick(&mut self, ctx: &egui::Context, presents: &[u32]) -> Vec<ClientMsg> {
        let fiches = self.fiches.get_mut();
        fiches.retain(|id, _| presents.contains(id));
        for (id, version, image) in std::mem::take(&mut *self.decodees.lock().unwrap()) {
            let Some(fiche) = fiches.get_mut(&id) else { continue };
            fiche.en_decodage = false;
            fiche.version = fiche.version.max(version);
            if let Some(image) = image {
                crate::images::poser_trame(ctx, &mut fiche.texture, "vignette-stream", image);
            }
        }
        let maintenant = Instant::now();
        let a_demander = fiches.iter_mut().filter(|(_, f)| f.a_demander(maintenant));
        a_demander
            .map(|(id, f)| {
                f.demandee = Some(maintenant);
                ClientMsg::VignetteDemander { stream_id: *id, depuis: f.version }
            })
            .collect()
    }

    /// Le serveur en donne une : décodée hors du fil de l'interface. Une
    /// vignette qu'on n'a pas demandée, ou qu'on a déjà, est ignorée.
    pub(crate) fn recue(&mut self, ctx: &egui::Context, stream_id: u32, version: u64, image: String) {
        let Some(fiche) = self.fiches.get_mut().get_mut(&stream_id) else { return };
        if fiche.demandee.is_none() || fiche.en_decodage || version <= fiche.version {
            return;
        }
        let (decodees, ctx) = (self.decodees.clone(), ctx.clone());
        let fil = std::thread::Builder::new().name("vignette-stream".into()).spawn(move || {
            let lue = lire(&image);
            decodees.lock().unwrap().push((stream_id, version, lue));
            ctx.request_repaint();
        });
        fiche.en_decodage = fil.is_ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Une trame clé de synthèse : un dégradé et du grain.
    fn trame_cle(l: usize, h: usize) -> Vec<u8> {
        let mut graine = 1u32;
        let mut rgb = Vec::with_capacity(l * h * 3);
        for y in 0..h {
            for x in 0..l {
                graine = graine.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let grain = (graine >> 27) as u8;
                rgb.extend_from_slice(&[(x * 200 / l) as u8 + grain, (y * 200 / h) as u8 + grain, 90 + grain]);
            }
        }
        let mut encodeur = ki_video::screen_encoder(l as u32, h as u32, 6_000_000, 30, 2).unwrap();
        let yuv = openh264::formats::YUVBuffer::from_rgb_source(openh264::formats::RgbSliceU8::new(&rgb, (l, h)));
        encodeur.encode(&yuv).unwrap().to_vec()
    }

    /// De la trame clé de l'encodeur à l'image chez l'autre : 320×180, un
    /// poids raisonnable, et les couleurs d'origine.
    #[test]
    fn une_trame_cle_devient_une_vignette() {
        let vignette = fabriquer(&trame_cle(1280, 720)).expect("une vignette");
        assert!(vignette.len() < ki_protocol::VIGNETTE_STREAM_OCTETS_MAX * 4 / 3, "{} octets", vignette.len());
        let image = lire(&vignette).expect("lisible");
        assert_eq!(image.size, [320, 180]);
        let coin = image.pixels[179 * 320 + 319];
        assert!(coin.r() > 150 && coin.g() > 150 && coin.b() < 160, "{coin:?}");
        assert!(fabriquer(&[0, 0, 1, 9]).is_none());
        assert!(lire("/9j/2Q==").is_none());
    }

    /// Seule la trame clé qu'on attend part vers la vignette ; l'émission,
    /// elle, reçoit tout.
    #[test]
    fn la_vignette_ne_retient_ni_ne_double_rien() {
        let qualites = Arc::new(Qualites::default());
        let (emises, compte) = (Arc::new(Mutex::new(0)), Arc::new(Mutex::new(Vec::new())));
        let (e, c) = (emises.clone(), compte.clone());
        let emit = brancher(
            Arc::new(move |_| *e.lock().unwrap() += 1),
            qualites.clone(),
            move |m| c.lock().unwrap().push(m),
        );
        let cle = trame_cle(320, 180);
        let trame = |idr, basse| ki_video::EncodedFrame {
            data: cle.clone(),
            idr,
            pts_us: 0,
            width: 320,
            height: 180,
            basse,
        };
        emit(trame(true, false));
        qualites.demander_vignette();
        emit(trame(false, false));
        emit(trame(true, true));
        assert!(qualites.vignette_demandee(), "ni une trame ordinaire, ni la basse");
        emit(trame(true, false));
        emit(trame(true, false));
        assert_eq!(*emises.lock().unwrap(), 5);
        let limite = Instant::now() + Duration::from_secs(10);
        while compte.lock().unwrap().is_empty() && Instant::now() < limite {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(compte.lock().unwrap().len(), 1);
    }

    #[test]
    fn une_vignette_ne_se_demande_que_si_elle_s_affiche() {
        let t0 = Instant::now();
        let mut f = Fiche::default();
        assert!(!f.a_demander(t0));
        f.affichee = Some(t0);
        assert!(f.a_demander(t0));
        f.demandee = Some(t0);
        assert!(!f.a_demander(t0 + Duration::from_secs(1)));
        f.affichee = Some(t0 + Duration::from_secs(4));
        assert!(f.a_demander(t0 + Duration::from_secs(4)), "aucune image : on insiste");
        f.version = 1;
        assert!(!f.a_demander(t0 + Duration::from_secs(4)), "une image : au rythme du streamer");
        assert!(!f.a_demander(t0 + Duration::from_secs(30)), "plus affichée");
    }
}
