// SPDX-License-Identifier: Apache-2.0
//! Messages QMI du service LOC (16) : trames, bornes vérifiées. Aucun accès au système ici.

pub const REQUETE: u8 = 0;
pub const REPONSE: u8 = 2;
pub const INDICATION: u8 = 4;

pub const ABONNEMENT: u16 = 0x21;
pub const VEUT_HEURE: u16 = 0x28;
pub const VEUT_ORBITES: u16 = 0x29;
pub const ETAT_MOTEUR: u16 = 0x2B;
pub const ORBITES_ANCIEN: u16 = 0x35;
pub const SOURCE_ORBITES: u16 = 0x36;
pub const HEURE: u16 = 0x38;
pub const ORBITES: u16 = 0xA7;
pub const ETAT_AIDE: u16 = 0xB0;
pub const VEUT_ETAT: u16 = 0xD6;

/// Heure (0x10), orbites (0x20), état de l'aide (bit 45).
pub const MASQUE: u64 = 0x2000_0000_0030;
pub const MASQUE_MOTEUR: u64 = 0x80;
pub const MORCEAU_MAX: usize = 1024;
pub const ORBITES_MAX: usize = 133_120;

/// État rendu par le modem quand le moteur calcule.
pub const OCCUPE: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trame {
    pub drapeau: u8,
    pub transaction: u16,
    pub message: u16,
    pub champs: Vec<(u8, Vec<u8>)>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Malforme;

impl Trame {
    pub fn requete(transaction: u16, message: u16, champs: Vec<(u8, Vec<u8>)>) -> Self {
        Self { drapeau: REQUETE, transaction, message, champs }
    }

    pub fn coder(&self) -> Vec<u8> {
        let taille: usize = self.champs.iter().map(|c| 3 + c.1.len()).sum();
        let mut o = Vec::with_capacity(7 + taille);
        o.push(self.drapeau);
        o.extend(self.transaction.to_le_bytes());
        o.extend(self.message.to_le_bytes());
        o.extend((taille as u16).to_le_bytes());
        for (t, v) in &self.champs {
            o.push(*t);
            o.extend((v.len() as u16).to_le_bytes());
            o.extend(v);
        }
        o
    }

    /// Refuse toute longueur qui ne tombe pas juste.
    pub fn lire(o: &[u8]) -> Result<Self, Malforme> {
        let (tete, mut reste) = o.split_at_checked(7).ok_or(Malforme)?;
        let drapeau = tete[0];
        if !matches!(drapeau, REQUETE | REPONSE | INDICATION) || reste.len() != u16_en(tete, 5) as usize {
            return Err(Malforme);
        }
        let mut champs = Vec::new();
        while !reste.is_empty() {
            let (t, r) = reste.split_at_checked(3).ok_or(Malforme)?;
            let (v, r) = r.split_at_checked(u16_en(t, 1) as usize).ok_or(Malforme)?;
            champs.push((t[0], v.to_vec()));
            reste = r;
        }
        Ok(Self { drapeau, transaction: u16_en(tete, 1), message: u16_en(tete, 3), champs })
    }

    pub fn champ(&self, t: u8) -> Option<&[u8]> { self.champs.iter().find(|c| c.0 == t).map(|c| c.1.as_slice()) }
    pub fn champ_u32(&self, t: u8) -> Option<u32> { self.champ(t)?.try_into().ok().map(u32::from_le_bytes) }
    pub fn champ_u16(&self, t: u8) -> Option<u16> { self.champ(t)?.try_into().ok().map(u16::from_le_bytes) }

    /// Champ 0x02 d'une réponse : (résultat, erreur).
    pub fn resultat(&self) -> Option<(u16, u16)> {
        let v = self.champ(2).filter(|v| v.len() == 4)?;
        Some((u16_en(v, 0), u16_en(v, 2)))
    }

    /// Limites données par 0x29 et 0x36 : (taille du fichier, taille d'un morceau).
    pub fn limites(&self) -> Option<(u32, u32)> {
        let v = self.champ(if self.message == SOURCE_ORBITES { 0x10 } else { 1 }).filter(|v| v.len() == 8)?;
        Some((u32::from_le_bytes(v[..4].try_into().ok()?), u32::from_le_bytes(v[4..].try_into().ok()?)))
    }
}

fn u16_en(o: &[u8], i: usize) -> u16 { u16::from_le_bytes([o[i], o[i + 1]]) }

pub fn abonnement(masque: u64) -> Vec<(u8, Vec<u8>)> {
    vec![(1, masque.to_le_bytes().into()), (0x10, b"HAL".to_vec()), (0x11, 1u32.to_le_bytes().into()), (0x12, vec![0])]
}

/// Un morceau du fichier, `numero` à partir de 1. L'ancien message n'a pas de champ supplémentaire non plus :
/// le champ 0x11 de 0xA7 {2, débit} est facultatif et son unité est inconnue, il n'est donc pas envoyé.
pub fn morceau(total: usize, nombre: usize, numero: usize, octets: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut v = (octets.len() as u16).to_le_bytes().to_vec();
    v.extend(octets);
    vec![(1, (total as u32).to_le_bytes().into()), (2, (nombre as u16).to_le_bytes().into()),
         (3, (numero as u16).to_le_bytes().into()), (4, v), (0x10, 0u32.to_le_bytes().into())]
}

pub fn heure(utc_ms: u64, incertitude_ms: u32, source: u32) -> Vec<(u8, Vec<u8>)> {
    vec![(1, utc_ms.to_le_bytes().into()), (2, incertitude_ms.to_le_bytes().into()), (0x10, source.to_le_bytes().into())]
}

/// Fichier d'orbites acceptable : ni vide, ni trop gros, version 3 (octet 6), celle que nous demandons.
pub fn orbites_valides(o: &[u8], max: usize) -> Result<(), &'static str> {
    match o {
        [] => Err("fichier vide"),
        o if o.len() > max.min(ORBITES_MAX) => Err("fichier trop gros"),
        o if o.len() < 64 => Err("fichier trop court"),
        o if o[6] != 3 => Err("version de fichier inconnue"),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn octets_exacts() {
        let t = Trame::requete(0x0102, ABONNEMENT, abonnement(MASQUE)).coder();
        assert_eq!(t, [0, 2, 1, 0x21, 0, 0x1c, 0, 1, 8, 0, 0x30, 0, 0, 0, 0, 0x20, 0, 0, 0x10, 3, 0, b'H', b'A', b'L',
                       0x11, 4, 0, 1, 0, 0, 0, 0x12, 1, 0, 0]);
        let h = Trame::requete(1, HEURE, heure(0x0102030405, 100, 3)).coder();
        assert_eq!(h, [0, 1, 0, 0x38, 0, 25, 0, 1, 8, 0, 5, 4, 3, 2, 1, 0, 0, 0, 2, 4, 0, 100, 0, 0, 0, 0x10, 4, 0, 3, 0, 0, 0]);
    }

    /// Tailles maximales lues dans la description : 0xA7 = 1064 avec le champ 0x11 (11 octets), 0x38 = 25, 0x21 = 29 (nom de 4).
    #[test]
    fn tailles_du_cahier() {
        let m = Trame::requete(1, ORBITES, morceau(133_120, 130, 130, &[0; 1024])).coder();
        assert_eq!(m.len() - 7 + 11, 1064);
        assert_eq!(Trame::requete(1, HEURE, heure(0, 0, 0)).coder().len() - 7, 25);
        assert_eq!(Trame::requete(1, ABONNEMENT, abonnement(0)).coder().len() - 7 + 1, 29);
    }

    #[test]
    fn aller_retour_et_refus() {
        let t = Trame { drapeau: INDICATION, transaction: 7, message: ORBITES, champs: vec![(1, vec![0; 4]), (0x10, vec![9, 0])] };
        let o = t.coder();
        assert_eq!(Trame::lire(&o).as_ref(), Ok(&t));
        for n in 0..o.len() { assert_eq!(Trame::lire(&o[..n]), Err(Malforme), "coupé à {n}"); }
        let mut trop = o.clone(); trop.push(0);
        assert_eq!(Trame::lire(&trop), Err(Malforme));
        let mut faux = o.clone(); faux[8] = 200; // longueur de champ qui déborde
        assert_eq!(Trame::lire(&faux), Err(Malforme));
        let mut drapeau = o; drapeau[0] = 9;
        assert_eq!(Trame::lire(&drapeau), Err(Malforme));
        assert_eq!(t.champ_u32(0x10), None);
        assert_eq!(t.champ_u16(0x10), Some(9));
    }

    /// 200 000 trames abîmées au hasard (suite fixe) : jamais de panne, et ce qui est lu se recode à l'identique.
    #[test]
    fn trames_au_hasard() {
        let mut g = 0x9e37_79b9_7f4a_7c15u64;
        let mut h = || { g ^= g << 13; g ^= g >> 7; g ^= g << 17; g };
        let base = Trame { drapeau: 4, transaction: 1, message: VEUT_ORBITES,
                           champs: vec![(1, vec![0; 8]), (0x10, vec![b'a'; 60]), (0x14, vec![1; 8])] }.coder();
        for _ in 0..200_000 {
            let mut o = base.clone();
            for _ in 0..h() % 4 { let i = h() as usize % o.len(); o[i] = h() as u8; }
            if h() % 3 == 0 { o.truncate(h() as usize % (o.len() + 1)); }
            if let Ok(t) = Trame::lire(&o) { assert_eq!(t.coder(), o); let _ = (t.limites(), t.resultat()); }
        }
    }

    #[test]
    fn fichiers() {
        let mut f = vec![0u8; ORBITES_MAX]; f[6] = 3;
        assert!(orbites_valides(&f, ORBITES_MAX).is_ok());
        assert!(orbites_valides(&f, 1000).is_err());
        f.push(0);
        assert!(orbites_valides(&f, usize::MAX).is_err());
        assert!(orbites_valides(&[], 10).is_err());
        assert!(orbites_valides(&f[..63], 1000).is_err());
        f.truncate(100); f[6] = 4;
        assert!(orbites_valides(&f, 1000).is_err());
    }
}
