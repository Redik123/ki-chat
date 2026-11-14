//! Les pages d'un PDF en images, par le moteur PDF de Windows
//! (`Windows.Data.Pdf`) : présent sur tout Windows 10 et 11, il n'ajoute
//! rien au poids de ki-chat.
//!
//! Un document vit sur son propre fil — les objets WinRT ne passent pas
//! d'un fil à l'autre —, qui rend les pages qu'on lui demande, une à une,
//! en PNG que le reste de ki-chat décode comme une image partagée.

use std::sync::mpsc;

use windows::core::Interface;
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Graphics::Imaging::BitmapEncoder;
use windows::Storage::Streams::{DataReader, DataWriter, IRandomAccessStream, InMemoryRandomAccessStream};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

/// Une demande au fil du document : la page `page` (à partir de 0), large de
/// `largeur` pixels.
pub(crate) struct Demande {
    pub(crate) page: u32,
    pub(crate) largeur: u32,
}

/// Ce que le fil rend : le nombre de pages à l'ouverture, puis chaque page
/// demandée.
pub(crate) enum Reponse {
    Ouvert { pages: u32 },
    Page { page: u32, largeur: u32, png: Vec<u8> },
    Erreur(String),
}

/// Ouvre le document `octets` sur un fil à lui. Les demandes arrivent par
/// le premier canal, les réponses repartent par le second ; `reveil` est
/// appelé après chaque réponse. Le fil s'arrête quand on lâche l'émetteur
/// des demandes.
pub(crate) fn ouvrir(octets: Vec<u8>, reveil: impl Fn() + Send + 'static) -> (mpsc::Sender<Demande>, mpsc::Receiver<Reponse>) {
    let (tx_demande, rx_demande) = mpsc::channel::<Demande>();
    let (tx_reponse, rx_reponse) = mpsc::channel::<Reponse>();
    std::thread::Builder::new()
        .name("ki-pdf".into())
        .spawn(move || {
            // SAFETY : le fil initialise COM pour lui seul, et le libère en
            // partant ; rien d'autre n'y vit.
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            let dire = |r: Reponse| {
                let _ = tx_reponse.send(r);
                reveil();
            };
            match charger(&octets) {
                Ok(doc) => {
                    drop(octets);
                    dire(Reponse::Ouvert { pages: doc.PageCount().unwrap_or(0) });
                    while let Ok(d) = rx_demande.recv() {
                        match rendre(&doc, d.page, d.largeur) {
                            Ok(png) => dire(Reponse::Page { page: d.page, largeur: d.largeur, png }),
                            Err(e) => dire(Reponse::Erreur(format!("page {} illisible : {e}", d.page + 1))),
                        }
                    }
                }
                Err(e) => dire(Reponse::Erreur(format!("Windows n'arrive pas à lire ce PDF : {e}"))),
            }
            if com {
                // SAFETY : appariée à l'initialisation réussie plus haut.
                unsafe { CoUninitialize() };
            }
        })
        .expect("le fil du PDF démarre");
    (tx_demande, rx_reponse)
}

fn charger(octets: &[u8]) -> windows::core::Result<PdfDocument> {
    let flux = InMemoryRandomAccessStream::new()?;
    let ecrivain = DataWriter::CreateDataWriter(&flux)?;
    ecrivain.WriteBytes(octets)?;
    ecrivain.StoreAsync()?.join()?;
    ecrivain.FlushAsync()?.join()?;
    ecrivain.DetachStream()?;
    flux.Seek(0)?;
    PdfDocument::LoadFromStreamAsync(&flux.cast::<IRandomAccessStream>()?)?.join()
}

fn rendre(doc: &PdfDocument, page: u32, largeur: u32) -> windows::core::Result<Vec<u8>> {
    let page = doc.GetPage(page)?;
    let options = PdfPageRenderOptions::new()?;
    options.SetDestinationWidth(largeur)?;
    options.SetBitmapEncoderId(BitmapEncoder::PngEncoderId()?)?;
    let flux = InMemoryRandomAccessStream::new()?;
    page.RenderWithOptionsToStreamAsync(&flux, &options)?.join()?;
    let taille = flux.Size()? as u32;
    let lecteur = DataReader::CreateDataReader(&flux.GetInputStreamAt(0)?)?;
    lecteur.LoadAsync(taille)?.join()?;
    let mut png = vec![0u8; taille as usize];
    lecteur.ReadBytes(&mut png)?;
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un PDF d'une page, écrit à la main : le plus petit qui se lise.
    fn pdf_d_une_page() -> Vec<u8> {
        let objets = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] >>",
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut positions = Vec::new();
        for (i, o) in objets.iter().enumerate() {
            positions.push(pdf.len());
            pdf.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objets.len() + 1).as_bytes());
        for p in positions {
            pdf.extend(format!("{p:010} 00000 n \n").as_bytes());
        }
        pdf.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objets.len() + 1).as_bytes());
        pdf
    }

    /// Windows ouvre le document, compte ses pages et rend la première en
    /// PNG à la largeur demandée — ce que la visionneuse décodera.
    #[test]
    fn une_page_se_rend_en_png() {
        let (demandes, reponses) = ouvrir(pdf_d_une_page(), || {});
        let attendre = || reponses.recv_timeout(std::time::Duration::from_secs(20)).expect("le fil répond");
        match attendre() {
            Reponse::Ouvert { pages } => assert_eq!(pages, 1),
            Reponse::Erreur(e) => panic!("{e}"),
            Reponse::Page { .. } => panic!("une page avant l'ouverture"),
        }
        demandes.send(Demande { page: 0, largeur: 400 }).unwrap();
        match attendre() {
            Reponse::Page { page, largeur, png } => {
                assert_eq!((page, largeur), (0, 400));
                let image = crate::images::decode(&png).expect("un PNG lisible");
                assert_eq!(image.size, [400, 200], "la page garde ses proportions");
            }
            Reponse::Erreur(e) => panic!("{e}"),
            Reponse::Ouvert { .. } => panic!("ouvert deux fois"),
        }
        // Une page qui n'existe pas se dit, sans faire tomber le fil.
        demandes.send(Demande { page: 7, largeur: 400 }).unwrap();
        assert!(matches!(attendre(), Reponse::Erreur(_)));
        // Ce qui n'est pas un PDF se dit aussi.
        let (_d, r) = ouvrir(b"pas un pdf".to_vec(), || {});
        assert!(matches!(r.recv_timeout(std::time::Duration::from_secs(20)).unwrap(), Reponse::Erreur(_)));
    }
}
