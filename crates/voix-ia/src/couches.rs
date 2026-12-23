//! Les couches du modèle, au fil de l'eau : une trame entre, une trame sort,
//! et chaque couche garde de quoi se souvenir de ce qui précède.

use crate::calcul::{gelu, matrice, matrice_serree, normaliser, produit, scalaire, softmax, BANDE};
use crate::poids::{transposer, Poids};

/// Une matrice sur huit bits, une échelle par colonne.
struct Matrice {
    entiers: Vec<[i8; BANDE]>,
    echelles: Vec<f32>,
}

/// La plus large entrée d'une matrice du modèle.
const ENTREE_MAX: usize = 9 * 256;

impl Matrice {
    /// Depuis une matrice rangée par colonnes.
    fn serrer(m: &[f32], lignes: usize) -> Self {
        let echelles: Vec<f32> =
            m.chunks_exact(lignes).map(|c| c.iter().fold(1e-12f32, |a, v| a.max(v.abs())) / 127.0).collect();
        let mut entiers = vec![[0i8; BANDE]; lignes.div_ceil(BANDE) * echelles.len()];
        for (j, (c, e)) in m.chunks_exact(lignes).zip(&echelles).enumerate() {
            for (l, v) in c.iter().enumerate() {
                entiers[l / BANDE * echelles.len() + j][l % BANDE] = (v / e).round() as i8;
            }
        }
        Self { entiers, echelles }
    }

    /// `y = m · x + biais`.
    fn appliquer(&self, x: &[f32], biais: Option<&[f32]>, y: &mut [f32]) {
        let mut a = [0f32; ENTREE_MAX];
        let a = &mut a[..x.len()];
        for ((a, x), e) in a.iter_mut().zip(x).zip(&self.echelles) {
            *a = x * e;
        }
        match biais {
            Some(b) => y.copy_from_slice(b),
            None => y.fill(0.0),
        }
        matrice_serree(&self.entiers, a, y);
    }
}

/// Une multiplication de matrice, avec ou sans biais.
pub struct Lineaire {
    m: Matrice,
    biais: Option<Vec<f32>>,
    pub sortie: usize,
}

impl Lineaire {
    pub fn lire(p: &Poids, nom: &str, entree: usize, sortie: usize, biais: bool) -> Result<Self, String> {
        let m = p.prendre(&format!("{nom}.weight"), &[sortie, entree])?;
        Self::creer(p, nom, m, entree, sortie, biais)
    }

    /// Une convolution d'un point de large : la même chose, à la forme près.
    pub fn lire_conv(p: &Poids, nom: &str, entree: usize, sortie: usize, biais: bool) -> Result<Self, String> {
        let m = p.prendre(&format!("{nom}.weight"), &[sortie, entree, 1])?;
        Self::creer(p, nom, m, entree, sortie, biais)
    }

    fn creer(p: &Poids, nom: &str, m: &[f32], entree: usize, sortie: usize, biais: bool) -> Result<Self, String> {
        let biais = if biais { Some(p.prendre(&format!("{nom}.bias"), &[sortie])?.to_vec()) } else { None };
        Ok(Self { m: Matrice::serrer(&transposer(m, sortie, entree), sortie), biais, sortie })
    }

    pub fn appliquer(&self, x: &[f32], y: &mut [f32]) {
        self.m.appliquer(x, self.biais.as_deref(), y);
    }
}

/// Les dernières trames vues, contiguës et dans l'ordre.
struct Memoire {
    tampon: Vec<f32>,
    canaux: usize,
    longueur: usize,
    fin: usize,
}

impl Memoire {
    fn new(canaux: usize, longueur: usize) -> Self {
        Self { tampon: vec![0.0; canaux * longueur * 8], canaux, longueur, fin: longueur }
    }

    /// Ajoute une trame et rend les `longueur` dernières, la plus ancienne
    /// d'abord.
    fn pousser(&mut self, x: &[f32]) -> &[f32] {
        let (c, l) = (self.canaux, self.longueur);
        if self.fin == l * 8 {
            self.tampon.copy_within((self.fin - l) * c.., 0);
            self.fin = l;
        }
        self.tampon[self.fin * c..(self.fin + 1) * c].copy_from_slice(x);
        self.fin += 1;
        &self.tampon[(self.fin - l) * c..self.fin * c]
    }
}

/// Une convolution causale sur tous les canaux.
pub struct Conv {
    /// Une matrice par retard, la plus ancienne d'abord, à la suite.
    m: Matrice,
    biais: Vec<f32>,
}

impl Conv {
    fn lire(p: &Poids, nom: &str, entree: usize, sortie: usize, large: usize) -> Result<Self, String> {
        let w = p.prendre(&format!("{nom}.weight"), &[sortie, entree, large])?;
        let mut m = vec![0.0; w.len()];
        for s in 0..sortie {
            for e in 0..entree {
                for k in 0..large {
                    m[(k * entree + e) * sortie + s] = w[(s * entree + e) * large + k];
                }
            }
        }
        Ok(Self { m: Matrice::serrer(&m, sortie), biais: p.prendre(&format!("{nom}.bias"), &[sortie])?.to_vec() })
    }
}

/// Une normalisation avec son échelle et son décalage.
struct Norme {
    echelle: Vec<f32>,
    biais: Vec<f32>,
}

impl Norme {
    fn lire(p: &Poids, nom: &str, n: usize) -> Result<Self, String> {
        Ok(Self {
            echelle: p.prendre(&format!("{nom}.weight"), &[n])?.to_vec(),
            biais: p.prendre(&format!("{nom}.bias"), &[n])?.to_vec(),
        })
    }

    fn appliquer(&self, x: &mut [f32]) {
        normaliser(x);
        for ((x, e), b) in x.iter_mut().zip(&self.echelle).zip(&self.biais) {
            *x = *x * e + b;
        }
    }
}

/// Quatre têtes d'attention, partout dans le modèle.
const TETES: usize = 4;
/// Une attention sur soi regarde une trame sur quatre : 40 ms de pas.
const PHASES: usize = 4;
/// Ce qu'elle garde de passé : 4 secondes, la durée des extraits sur lesquels
/// le modèle a appris.
const PASSE: usize = 100;

enum Attention {
    Aucune,
    /// Sur soi : requêtes, clés et valeurs dans une même matrice.
    Soi { qkv: Lineaire, sortie: Lineaire },
    /// Sur la voix visée.
    Voix { q: Lineaire, kv: Lineaire, sortie: Lineaire },
}

struct Bloc {
    attention: Attention,
    /// La convolution par canal : un poids par retard et par canal.
    profondeur: Vec<f32>,
    profondeur_biais: Vec<f32>,
    large: Lineaire,
    etroite: Lineaire,
}

/// Quelle attention porte une pile.
#[derive(Clone, Copy, PartialEq)]
pub enum Genre {
    Sans,
    Soi,
    /// Sur la voix visée, faite de vecteurs de cette largeur.
    Voix(usize),
    /// Sans attention ni normalisation : les poids sont déjà réglés.
    Nue,
}

/// Une pile de blocs ConvNeXt, l'ossature des trois réseaux.
pub struct Pile {
    entree: Conv,
    normes: Option<(Norme, Norme)>,
    blocs: Vec<Bloc>,
    genre: Genre,
    pub canaux: usize,
    entrees: usize,
    large_entree: usize,
    noyau: usize,
}

/// Ce qu'une pile retient d'une voix en cours.
pub struct EtatPile {
    entree: Memoire,
    blocs: Vec<EtatBloc>,
    phase: usize,
    x: Vec<f32>,
    large: Vec<f32>,
    qkv: Vec<f32>,
    v: Vec<f32>,
    poids: Vec<f32>,
}

struct EtatBloc {
    profondeur: Memoire,
    /// Par phase : clés (rangées par dimension, pour un calcul contigu) et
    /// valeurs, en anneau.
    cles: Vec<f32>,
    valeurs: Vec<f32>,
}

/// La voix visée, vue par chaque bloc : clés et valeurs déjà projetées.
pub struct Cles {
    blocs: Vec<(Vec<f32>, Vec<f32>)>,
    longueur: usize,
}

impl Pile {
    #[allow(clippy::too_many_arguments)]
    pub fn lire(
        p: &Poids,
        nom: &str,
        entrees: usize,
        canaux: usize,
        facteur: usize,
        nombre: usize,
        large_entree: usize,
        noyau: usize,
        genre: Genre,
    ) -> Result<Self, String> {
        let mut blocs = Vec::new();
        for i in 0..nombre {
            let b = format!("{nom}.convnext.{i}");
            let attention = match genre {
                Genre::Sans | Genre::Nue => Attention::Aucune,
                Genre::Soi => {
                    let m = p.prendre(&format!("{b}.mha.in_proj_weight"), &[3 * canaux, canaux])?;
                    let biais = p.prendre(&format!("{b}.mha.in_proj_bias"), &[3 * canaux])?.to_vec();
                    Attention::Soi {
                        qkv: Lineaire {
                            m: Matrice::serrer(&transposer(m, 3 * canaux, canaux), 3 * canaux),
                            biais: Some(biais),
                            sortie: 3 * canaux,
                        },
                        sortie: Lineaire::lire(p, &format!("{b}.mha.out_proj"), canaux, canaux, true)?,
                    }
                }
                Genre::Voix(n) => Attention::Voix {
                    q: Lineaire::lire(p, &format!("{b}.mha.q_projection"), canaux, n, true)?,
                    kv: Lineaire::lire(p, &format!("{b}.mha.kv_projection"), n, 2 * n, true)?,
                    sortie: Lineaire::lire(p, &format!("{b}.mha.out_projection"), n, canaux, true)?,
                },
            };
            let w = p.prendre(&format!("{b}.dwconv.weight"), &[canaux, 1, noyau])?;
            blocs.push(Bloc {
                attention,
                profondeur: transposer(w, canaux, noyau),
                profondeur_biais: p.prendre(&format!("{b}.dwconv.bias"), &[canaux])?.to_vec(),
                large: Lineaire::lire(p, &format!("{b}.pwconv1"), canaux, canaux * facteur, true)?,
                etroite: Lineaire::lire(p, &format!("{b}.pwconv2"), canaux * facteur, canaux, true)?,
            });
        }
        let normes = match genre {
            Genre::Nue => None,
            _ => Some((
                Norme::lire(p, &format!("{nom}.norm"), canaux)?,
                Norme::lire(p, &format!("{nom}.final_layer_norm"), canaux)?,
            )),
        };
        Ok(Self {
            entree: Conv::lire(p, &format!("{nom}.embed"), entrees, canaux, large_entree)?,
            normes,
            blocs,
            genre,
            canaux,
            entrees,
            large_entree,
            noyau,
        })
    }

    pub fn etat(&self) -> EtatPile {
        let soi = self.genre == Genre::Soi;
        EtatPile {
            entree: Memoire::new(self.entrees, self.large_entree),
            blocs: (0..self.blocs.len())
                .map(|_| EtatBloc {
                    profondeur: Memoire::new(self.canaux, self.noyau),
                    cles: vec![0.0; if soi { PHASES * PASSE * self.canaux } else { 0 }],
                    valeurs: vec![0.0; if soi { PHASES * PASSE * self.canaux } else { 0 }],
                })
                .collect(),
            phase: 0,
            x: vec![0.0; self.canaux],
            large: vec![0.0; self.blocs[0].large.sortie],
            qkv: vec![0.0; 3 * self.canaux],
            v: vec![0.0; self.canaux],
            poids: Vec::new(),
        }
    }

    /// Projette une voix (`longueur` vecteurs) pour chaque bloc.
    pub fn projeter(&self, voix: &[f32]) -> Cles {
        let Genre::Voix(n) = self.genre else { return Cles { blocs: Vec::new(), longueur: 0 } };
        let longueur = voix.len() / n;
        let blocs = self
            .blocs
            .iter()
            .map(|b| {
                let Attention::Voix { kv, .. } = &b.attention else { return (Vec::new(), Vec::new()) };
                let (mut cles, mut valeurs) = (vec![0.0; voix.len()], vec![0.0; voix.len()]);
                let mut ligne = vec![0.0; 2 * n];
                for (i, v) in voix.chunks_exact(n).enumerate() {
                    kv.appliquer(v, &mut ligne);
                    for d in 0..n {
                        cles[d * longueur + i] = ligne[d];
                        valeurs[d * longueur + i] = ligne[n + d];
                    }
                }
                (cles, valeurs)
            })
            .collect();
        Cles { blocs, longueur }
    }

    /// Une trame. `voix` : les clés de la voix visée, pour une pile qui la
    /// regarde.
    pub fn trame(&self, e: &mut EtatPile, entree: &[f32], voix: Option<&Cles>, sortie: &mut [f32]) {
        let c = self.canaux;
        let EtatPile { x, large, qkv, v, poids, .. } = e;
        self.entree.m.appliquer(e.entree.pousser(entree), Some(&self.entree.biais), x);
        if let Some((n, _)) = &self.normes {
            n.appliquer(x);
        }
        // Les trames déjà vues par cette phase, celle-ci comprise.
        let (phase, rang) = (e.phase % PHASES, e.phase / PHASES);
        let (place, vues) = (rang % PASSE, (rang + 1).min(PASSE));
        for (i, (b, etat)) in self.blocs.iter().zip(&mut e.blocs).enumerate() {
            match &b.attention {
                Attention::Aucune => {}
                Attention::Soi { qkv: projection, sortie: rendre } => {
                    v.copy_from_slice(x);
                    normaliser(v);
                    projection.appliquer(v, qkv);
                    let (q, kv) = qkv.split_at(c);
                    let (k, val) = kv.split_at(c);
                    let debut = phase * PASSE * c;
                    for d in 0..c {
                        etat.cles[debut + d * PASSE + place] = k[d];
                        etat.valeurs[debut + d * PASSE + place] = val[d];
                    }
                    attention(
                        q,
                        &etat.cles[debut..debut + PASSE * c],
                        &etat.valeurs[debut..debut + PASSE * c],
                        (PASSE, vues),
                        poids,
                        v,
                    );
                    rendre.appliquer(v, &mut large[..c]);
                    x.iter_mut().zip(large.iter()).for_each(|(x, y)| *x += y);
                }
                Attention::Voix { q: projection, sortie: rendre, .. } => {
                    let Some(voix) = voix else { continue };
                    let n = projection.sortie;
                    v.copy_from_slice(x);
                    normaliser(v);
                    projection.appliquer(v, &mut qkv[..n]);
                    let (cles, valeurs) = &voix.blocs[i];
                    attention(&qkv[..n], cles, valeurs, (voix.longueur, voix.longueur), poids, &mut v[..n]);
                    rendre.appliquer(&v[..n], &mut large[..c]);
                    x.iter_mut().zip(large.iter()).for_each(|(x, y)| *x += y);
                }
            }
            v.copy_from_slice(&b.profondeur_biais);
            let passe = etat.profondeur.pousser(x);
            for (w, p) in b.profondeur.chunks_exact(c).zip(passe.chunks_exact(c)) {
                produit(w, p, v);
            }
            if self.normes.is_some() {
                normaliser(v);
            }
            b.large.appliquer(v, large);
            gelu(large);
            b.etroite.appliquer(large, v);
            x.iter_mut().zip(v.iter()).for_each(|(x, y)| *x += y);
        }
        e.phase += 1;
        if let Some((_, n)) = &self.normes {
            n.appliquer(x);
        }
        sortie.copy_from_slice(x);
    }
}


/// L'attention d'une requête sur `vues` clés, rangées par dimension avec un
/// pas de `pas`.
fn attention(q: &[f32], cles: &[f32], valeurs: &[f32], (pas, vues): (usize, usize), poids: &mut Vec<f32>, y: &mut [f32]) {
    let n = q.len() / TETES;
    let echelle = 1.0 / (n as f32).sqrt();
    let mut requete = [0f32; 128];
    for t in 0..TETES {
        poids.clear();
        poids.resize(pas, 0.0);
        let r = &mut requete[..n];
        r.iter_mut().zip(&q[t * n..]).for_each(|(r, q)| *r = q * echelle);
        matrice(&cles[t * n * pas..][..n * pas], r, poids);
        poids.truncate(vues);
        softmax(poids);
        for d in 0..n {
            y[t * n + d] = scalaire(poids, &valeurs[(t * n + d) * pas..][..vues]);
        }
    }
}
