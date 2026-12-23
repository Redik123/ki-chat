//! Le fichier de poids : `KIVX`, la longueur d'un en-tête JSON, l'en-tête
//! (le nom, la forme et la place de chaque tenseur), puis les nombres, en
//! demi-précision pour les fichiers qu'on distribue.

use std::collections::HashMap;

use serde::Deserialize;

/// Au-delà, ce n'est pas un des nôtres.
const NOMBRES_MAX: usize = 64 << 20;

#[derive(Deserialize)]
struct Entete {
    #[serde(default)]
    f16: u8,
    #[serde(default)]
    voix: Vec<String>,
    tenseurs: Vec<(String, Vec<usize>, usize)>,
}

/// Les tenseurs d'un fichier, par nom.
pub struct Poids {
    tenseurs: HashMap<String, (Vec<usize>, Vec<f32>)>,
    /// Les noms des voix que le fichier contient.
    pub voix: Vec<String>,
}

/// Un nombre en demi-précision.
fn depuis_f16(b: u16) -> f32 {
    let signe = if b & 0x8000 != 0 { -1.0 } else { 1.0 };
    let (exposant, mantisse) = (((b >> 10) & 31) as i32, (b & 1023) as f32);
    match exposant {
        0 => signe * mantisse * 2f32.powi(-24),
        31 => f32::NAN,
        e => signe * (1.0 + mantisse / 1024.0) * 2f32.powi(e - 15),
    }
}

impl Poids {
    pub fn lire(octets: &[u8]) -> Result<Self, String> {
        let abime = || "le fichier des voix est abîmé".to_string();
        let (tete, reste) = octets.split_at_checked(8).ok_or_else(abime)?;
        if &tete[..4] != b"KIVX" {
            return Err("ce n'est pas un fichier de voix de ki-chat".into());
        }
        let n = u32::from_le_bytes([tete[4], tete[5], tete[6], tete[7]]) as usize;
        let (json, corps) = reste.split_at_checked(n).ok_or_else(abime)?;
        let entete: Entete = serde_json::from_slice(json).map_err(|_| abime())?;
        let mut tenseurs = HashMap::new();
        for (nom, forme, debut) in entete.tenseurs {
            let n = forme.iter().try_fold(1usize, |a, &b| a.checked_mul(b)).filter(|n| *n <= NOMBRES_MAX);
            let n = n.ok_or_else(abime)?;
            let taille = n * if entete.f16 == 1 { 2 } else { 4 };
            let fin = debut.checked_add(taille).ok_or_else(abime)?;
            let brut = corps.get(debut..fin).ok_or_else(abime)?;
            let valeurs: Vec<f32> = if entete.f16 == 1 {
                brut.as_chunks().0.iter().map(|b| depuis_f16(u16::from_le_bytes(*b))).collect()
            } else {
                brut.as_chunks().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
            };
            if valeurs.iter().any(|v| !v.is_finite()) {
                return Err(abime());
            }
            tenseurs.insert(nom, (forme, valeurs));
        }
        Ok(Self { tenseurs, voix: entete.voix })
    }

    /// Le tenseur `nom`, à la forme exigée.
    pub fn prendre(&self, nom: &str, forme: &[usize]) -> Result<&[f32], String> {
        match self.tenseurs.get(nom) {
            Some((f, v)) if f == forme => Ok(v),
            Some((f, _)) => Err(format!("« {nom} » a la forme {f:?} au lieu de {forme:?}")),
            None => Err(format!("« {nom} » manque dans le fichier des voix")),
        }
    }
}

/// Lignes et colonnes échangées.
pub fn transposer(m: &[f32], lignes: usize, colonnes: usize) -> Vec<f32> {
    let mut t = vec![0.0; m.len()];
    for l in 0..lignes {
        for c in 0..colonnes {
            t[c * lignes + l] = m[l * colonnes + c];
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_demi_precision_se_lit() {
        for (b, v) in [(0x3c00, 1.0), (0xc000, -2.0), (0x3555, 0.333_251_95), (0x0001, 5.960_464_5e-8), (0, 0.0)] {
            assert_eq!(depuis_f16(b), v);
        }
    }

    #[test]
    fn un_fichier_abime_est_refuse() {
        assert!(Poids::lire(b"KIV").is_err());
        assert!(Poids::lire(b"ZIPX\x02\0\0\0{}").is_err());
        assert!(Poids::lire(b"KIVX\xff\xff\xff\xff{}").is_err());
        let mut f = b"KIVX".to_vec();
        let json = br#"{"tenseurs":[["a",[4],0]]}"#;
        f.extend((json.len() as u32).to_le_bytes());
        f.extend(json);
        assert!(Poids::lire(&f).is_err(), "les nombres manquent");
        f.extend([0u8; 16]);
        assert_eq!(Poids::lire(&f).unwrap().prendre("a", &[4]).unwrap(), &[0.0; 4]);
    }
}
