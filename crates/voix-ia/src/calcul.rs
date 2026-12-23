//! Les calculs de base, écrits pour que le compilateur les vectorise : des
//! boucles simples sur des tableaux contigus, compilées une seconde fois
//! pour AVX2 + FMA et choisies à l'exécution.

use std::sync::OnceLock;

/// AVX2 et FMA présents ?
#[inline]
fn avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        static LA: OnceLock<bool> = OnceLock::new();
        *LA.get_or_init(|| is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma"))
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        static LA: OnceLock<bool> = OnceLock::new();
        *LA.get_or_init(|| false)
    }
}

/// Déclare une fonction et sa version AVX2 : même corps, deux jeux
/// d'instructions.
macro_rules! rapide {
    ($(#[$doc:meta])* pub fn $nom:ident($($a:ident: $t:ty),*) $corps:block) => {
        $(#[$doc])*
        #[inline]
        #[allow(clippy::needless_range_loop)]
        pub fn $nom($($a: $t),*) {
            #[inline(always)]
            #[allow(clippy::needless_range_loop)]
            fn corps($($a: $t),*) $corps
            #[cfg(target_arch = "x86_64")]
            #[target_feature(enable = "avx2,fma")]
            fn large($($a: $t),*) {
                corps($($a),*)
            }
            #[cfg(target_arch = "x86_64")]
            if avx2() {
                // SAFETY : les deux jeux d'instructions viennent d'être vérifiés.
                return unsafe { large($($a),*) };
            }
            corps($($a),*)
        }
    };
}

/// La somme par paquets : additionner un à un interdit au compilateur de
/// vectoriser, l'ordre des arrondis comptant.
#[inline(always)]
fn paquets(x: &[f32], depart: f32, f: impl Fn(f32, f32) -> f32, fin: impl Fn(f32, f32) -> f32) -> f32 {
    let mut s = [depart; 16];
    let (c, reste) = x.as_chunks::<16>();
    let reste = reste.iter().fold(depart, |a, v| f(a, *v));
    for x in c {
        for i in 0..16 {
            s[i] = f(s[i], x[i]);
        }
    }
    s.iter().fold(reste, |a, v| fin(a, *v))
}

/// L'exponentielle, à 2·10⁻⁷ près : l'exposant par les bits, le reste par un
/// polynôme. Sans appel de fonction, donc vectorisable.
#[inline(always)]
pub fn exp(x: f32) -> f32 {
    let x = x.clamp(-87.0, 88.0) * std::f32::consts::LOG2_E;
    let n = (x + 0.5).floor();
    let f = x - n;
    let p = 1.0
        + f * (std::f32::consts::LN_2
            + f * (0.240_226_5 + f * (0.055_504_11 + f * (0.009_618_129 + f * (0.001_333_355_8 + f * 0.000_154_035_3)))));
    f32::from_bits(((n as i32 + 127) << 23) as u32) * p
}

rapide! {
    /// `y += Σ colonne_j · x_j` : `m` est rangée colonne par colonne.
    pub fn matrice(m: &[f32], x: &[f32], y: &mut [f32]) {
        let n = y.len();
        let mut colonnes = m.chunks_exact(4 * n);
        let (quatre, seuls) = x.as_chunks::<4>();
        for (c, v) in (&mut colonnes).zip(quatre) {
            let (a, c) = c.split_at(n);
            let (b, c) = c.split_at(n);
            let (c, d) = c.split_at(n);
            let (b, c, d, y) = (&b[..n], &c[..n], &d[..n], &mut y[..n]);
            for i in 0..n {
                y[i] += a[i] * v[0] + b[i] * v[1] + c[i] * v[2] + d[i] * v[3];
            }
        }
        for (c, v) in colonnes.remainder().chunks_exact(n).zip(seuls) {
            for i in 0..n {
                y[i] += c[i] * v;
            }
        }
    }
}

/// Les lignes d'une bande de `matrice_serree`.
pub const BANDE: usize = 32;

rapide! {
    /// `y += Σ colonne_j · x_j` avec des poids sur huit bits, rangés par
    /// bandes de 32 lignes, chaque bande colonne par colonne : tout se lit
    /// d'un trait. Un modèle entier passe à chaque trame, c'est la mémoire
    /// qui limite. Les échelles sont déjà multipliées dans `x`.
    pub fn matrice_serree(m: &[[i8; BANDE]], x: &[f32], y: &mut [f32]) {
        for (bande, y) in m.chunks_exact(x.len()).zip(y.chunks_mut(BANDE)) {
            let mut s = [0f32; BANDE];
            for (c, v) in bande.iter().zip(x) {
                for i in 0..BANDE {
                    s[i] += c[i] as f32 * v;
                }
            }
            for (y, s) in y.iter_mut().zip(&s) {
                *y += s;
            }
        }
    }
}

rapide! {
    /// `y += a · b`, terme à terme.
    pub fn produit(a: &[f32], b: &[f32], y: &mut [f32]) {
        let n = y.len();
        let (a, b) = (&a[..n], &b[..n]);
        for i in 0..n {
            y[i] += a[i] * b[i];
        }
    }
}

rapide! {
    /// GELU, dans son approximation par la tangente hyperbolique.
    pub fn gelu(x: &mut [f32]) {
        for v in x.iter_mut() {
            let z = 0.797_884_6 * (*v + 0.044_715 * *v * *v * *v);
            // x · ½(1 + tanh z) = x / (1 + e^(−2z))
            *v /= 1.0 + exp(-2.0 * z);
        }
    }
}

rapide! {
    /// SiLU : x / (1 + e^(−x)).
    pub fn silu(x: &mut [f32]) {
        for v in x.iter_mut() {
            *v /= 1.0 + exp(-*v);
        }
    }
}

rapide! {
    /// Softmax, en place.
    pub fn softmax(x: &mut [f32]) {
        let grand = |a: f32, v: f32| if v > a { v } else { a };
        let haut = paquets(x, f32::MIN, grand, grand);
        for v in x.iter_mut() {
            *v = exp(*v - haut);
        }
        let inverse = 1.0 / paquets(x, 0.0, |a, v| a + v, |a, v| a + v);
        for v in x.iter_mut() {
            *v *= inverse;
        }
    }
}

rapide! {
    /// Normalise un vecteur : moyenne nulle, variance un.
    pub fn normaliser(x: &mut [f32]) {
        let n = x.len() as f32;
        let moyenne = paquets(x, 0.0, |a, v| a + v, |a, v| a + v) / n;
        for v in x.iter_mut() {
            *v -= moyenne;
        }
        let variance = paquets(x, 0.0, |a, v| a + v * v, |a, v| a + v);
        let g = 1.0 / (variance / n + 1e-5).sqrt();
        for v in x.iter_mut() {
            *v *= g;
        }
    }
}

/// Le produit scalaire de deux tranches de même longueur.
#[inline]
pub fn scalaire(a: &[f32], b: &[f32]) -> f32 {
    #[inline(always)]
    fn corps(a: &[f32], b: &[f32]) -> f32 {
        let mut s = [0f32; 16];
        let ((ca, ra), (cb, rb)) = (a.as_chunks::<16>(), b.as_chunks::<16>());
        let reste: f32 = ra.iter().zip(rb).map(|(x, y)| x * y).sum();
        for (x, y) in ca.iter().zip(cb) {
            for i in 0..16 {
                s[i] += x[i] * y[i];
            }
        }
        s.iter().sum::<f32>() + reste
    }
    #[cfg(target_arch = "x86_64")]
    {
        #[target_feature(enable = "avx2,fma")]
        fn large(a: &[f32], b: &[f32]) -> f32 {
            corps(a, b)
        }
        if avx2() {
            // SAFETY : les deux jeux d'instructions viennent d'être vérifiés.
            return unsafe { large(a, b) };
        }
    }
    corps(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l_exponentielle_est_juste() {
        for i in -800..800 {
            let x = i as f32 * 0.1;
            assert!((exp(x) / x.exp() - 1.0).abs() < 1e-5, "{x}");
        }
    }

    #[test]
    fn la_matrice_multiplie() {
        // 3 lignes, 5 colonnes, rangée par colonnes.
        let m: Vec<f32> = (0..15).map(|v| v as f32).collect();
        let x = [1.0, 2.0, 3.0, 4.0, 5.0];
        let mut y = [1.0f32; 3];
        matrice(&m, &x, &mut y);
        for (l, v) in y.iter().enumerate() {
            let attendu: f32 = 1.0 + (0..5).map(|c| (c * 3 + l) as f32 * x[c]).sum::<f32>();
            assert_eq!(*v, attendu);
        }
        assert_eq!(scalaire(&m, &m), m.iter().map(|v| v * v).sum::<f32>());

        // La même, serrée : 40 lignes, donc une bande pleine et une entamée.
        let mut bandes = vec![[0i8; BANDE]; 2 * 5];
        for l in 0..40 {
            for c in 0..5 {
                bandes[l / BANDE * 5 + c][l % BANDE] = (l as i8) - 2 * c as i8;
            }
        }
        let mut y = [1.0f32; 40];
        matrice_serree(&bandes, &x, &mut y);
        for (l, v) in y.iter().enumerate() {
            assert_eq!(*v, 1.0 + (0..5).map(|c| (l as f32 - 2.0 * c as f32) * x[c]).sum::<f32>());
        }
    }
}
