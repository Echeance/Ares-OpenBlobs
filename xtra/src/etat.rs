// SPDX-License-Identifier: Apache-2.0
//! Ce qui survit à un redémarrage : quotas, pauses, date du fichier gardé. Écriture atomique, droits 0600.

use crate::temps::{ecoule_s, Instant, Repere, JOUR_S};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub const ESSAIS_PAR_JOUR: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fiche { pub sha: String, pub recu: u64, pub intervalle_s: u64 }

/// Tous les instants sont en secondes de notre compteur (voir temps.rs).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Etat {
    pub compteur: u64,
    pub vu: Instant,
    pub essais: Vec<u64>,
    pub serie: u32,
    pub pause_fin: u64,
    pub sntp_dernier: Option<u64>,
    pub repere: Option<Repere>,
    pub orbites: Option<Fiche>,
    /// Le serveur a refusé la demande anonyme : fichier fixe jusqu'à cet instant.
    pub fixe_fin: u64,
    /// Départs de suite sans dix minutes de marche normale.
    pub fautes: u32,
}

pub fn sha256(o: &[u8]) -> String {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, o).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// `.nouveau`, fsync, rename, fsync du dossier : l'ancien ou le nouveau, jamais un mélange.
pub fn ecrire_atomique(chemin: &Path, octets: &[u8]) -> io::Result<()> {
    let provisoire = chemin.with_extension("nouveau");
    let r = (|| {
        let _ = fs::remove_file(&provisoire);
        let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&provisoire)?;
        f.write_all(octets)?;
        f.sync_all()?;
        fs::rename(&provisoire, chemin)?;
        File::open(chemin.parent().unwrap_or(Path::new("/")))?.sync_all()
    })();
    if r.is_err() { let _ = fs::remove_file(&provisoire); }
    r
}

fn lire_borne(chemin: &Path, max: u64) -> io::Result<Vec<u8>> {
    let mut o = Vec::new();
    File::open(chemin)?.take(max + 1).read_to_end(&mut o)?;
    if o.len() as u64 > max { return Err(io::ErrorKind::InvalidData.into()); }
    Ok(o)
}

impl Etat {
    /// Avance le compteur jusqu'à maintenant et le rend.
    pub fn avancer(&mut self, m: &Instant) -> u64 {
        if self.vu != Instant::default() { self.compteur += ecoule_s(&self.vu, m); }
        // Le reste sous la seconde n'est pas perdu : on ne déplace le repère que d'un nombre entier de secondes.
        let reste = if self.vu.demarrage == m.demarrage { (m.marche - self.vu.marche).max(0) % 1000 } else { 0 };
        self.vu = Instant { marche: m.marche - reste, ..m.clone() };
        self.compteur
    }

    pub fn essais_du_jour(&self) -> usize { self.essais.iter().filter(|e| self.compteur < **e + JOUR_S).count() }

    pub fn ecrire_texte(&self) -> String {
        let mut t = format!("version=1\ncompteur={}\nvu={}|{}|{}\nessais={}\nserie={}\npause_fin={}\nfixe_fin={}\nfautes={}\n",
            self.compteur, self.vu.reel, self.vu.marche, self.vu.demarrage,
            self.essais.iter().map(u64::to_string).collect::<Vec<_>>().join(","), self.serie, self.pause_fin, self.fixe_fin, self.fautes);
        if let Some(s) = self.sntp_dernier { t += &format!("sntp={s}\n"); }
        if let Some(r) = &self.repere { t += &format!("repere={}|{}|{}|{}\n", r.utc, r.a.reel, r.a.marche, r.a.demarrage); }
        if let Some(o) = &self.orbites { t += &format!("orbites={}|{}|{}\n", o.sha, o.recu, o.intervalle_s); }
        t + "fin\n"
    }

    /// `None` si le texte est incomplet ou illisible.
    pub fn lire_texte(t: &str) -> Option<Self> {
        let mut e = Self::default();
        let mut l = t.strip_suffix("fin\n")?.lines();
        if l.next() != Some("version=1") { return None; }
        let instant = |p: &[&str]| Some(Instant { reel: p[0].parse().ok()?, marche: p[1].parse().ok()?, demarrage: p[2].into() });
        for ligne in l {
            let (c, v) = ligne.split_once('=')?;
            let p: Vec<&str> = v.split('|').collect();
            match (c, p.len()) {
                ("compteur", 1) => e.compteur = v.parse().ok()?,
                ("vu", 3) => e.vu = instant(&p)?,
                ("essais", 1) => e.essais = v.split(',').filter(|x| !x.is_empty()).map(|x| x.parse().ok()).collect::<Option<_>>()?,
                ("serie", 1) => e.serie = v.parse().ok()?,
                ("pause_fin", 1) => e.pause_fin = v.parse().ok()?,
                ("fixe_fin", 1) => e.fixe_fin = v.parse().ok()?,
                ("fautes", 1) => e.fautes = v.parse().ok()?,
                ("sntp", 1) => e.sntp_dernier = Some(v.parse().ok()?),
                ("repere", 4) => e.repere = Some(Repere { utc: p[0].parse().ok()?, a: instant(&p[1..])? }),
                ("orbites", 3) => e.orbites = Some(Fiche { sha: p[0].into(), recu: p[1].parse().ok()?, intervalle_s: p[2].parse().ok()? }),
                _ => return None,
            }
        }
        Some(e)
    }
}

/// Le dossier du programme : `etat` et `orbites.bin`.
pub struct Dossier(pub PathBuf);

impl Dossier {
    fn fichier_etat(&self) -> PathBuf { self.0.join("etat") }
    fn fichier_orbites(&self) -> PathBuf { self.0.join("orbites.bin") }

    /// Fichier absent : premier lancement. Fichier abîmé : on ignore combien d'essais ont été faits, donc une heure
    /// d'attente avant le premier.
    pub fn charger(&self, m: &Instant) -> Etat {
        let lu = lire_borne(&self.fichier_etat(), 8192);
        let mut e = match lu {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Etat::default(),
            r => r.ok().and_then(|o| String::from_utf8(o).ok()).and_then(|t| Etat::lire_texte(&t)).unwrap_or_else(|| {
                crate::note!("état illisible : repart de zéro après une heure");
                Etat { pause_fin: 3600, serie: 2, ..Etat::default() }
            }),
        };
        e.avancer(m);
        e
    }

    pub fn garder(&self, e: &mut Etat) -> io::Result<()> {
        let c = e.compteur;
        e.essais.retain(|x| c < x + JOUR_S);
        ecrire_atomique(&self.fichier_etat(), e.ecrire_texte().as_bytes())
    }

    pub fn garder_orbites(&self, o: &[u8]) -> io::Result<()> { ecrire_atomique(&self.fichier_orbites(), o) }

    /// Rend le fichier gardé seulement si son empreinte est celle notée.
    pub fn orbites(&self, f: &Fiche) -> Option<Vec<u8>> {
        lire_borne(&self.fichier_orbites(), crate::loc::ORBITES_MAX as u64).ok().filter(|o| sha256(o) == f.sha)
    }

    pub fn effacer_orbites(&self) { let _ = fs::remove_file(self.fichier_orbites()); }
}

#[cfg(test)]
mod essais {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn dossier(n: &str) -> Dossier {
        let d = std::env::temp_dir().join(format!("orbites_etat_{n}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Dossier(d)
    }
    fn m(reel: i64, marche: i64, d: &str) -> Instant { Instant { reel, marche, demarrage: d.into() } }

    #[test]
    fn aller_retour() {
        let mut e = Etat { compteur: 9, vu: m(5, 6, "ab"), essais: vec![1, 8], serie: 2, pause_fin: 99, sntp_dernier: Some(3),
            repere: Some(Repere { utc: 7, a: m(1, 2, "ab") }), orbites: Some(Fiche { sha: sha256(b"x"), recu: 4, intervalle_s: 60 }), fixe_fin: 1, fautes: 3 };
        let t = e.ecrire_texte();
        assert_eq!(Etat::lire_texte(&t), Some(e.clone()));
        for n in 0..t.len() { assert_eq!(Etat::lire_texte(&t[..n]), None, "coupé à {n}"); }
        assert_eq!(Etat::lire_texte(&t.replace("serie=2", "serie=x")), None);
        assert_eq!(Etat::lire_texte(&t.replace("serie=2", "inconnu=2")), None);
        assert_eq!(Etat::lire_texte(&t.replace("version=1", "version=2")), None);
        e.repere = None;
        assert_eq!(Etat::lire_texte(&e.ecrire_texte()), Some(e));
    }

    #[test]
    fn disque() {
        let d = dossier("disque");
        let mut e = d.charger(&m(1000, 1000, "a"));
        assert_eq!((e.compteur, e.pause_fin), (0, 0));
        e.essais.push(0);
        d.garder(&mut e).unwrap();
        assert_eq!(fs::metadata(d.fichier_etat()).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(d.charger(&m(61_000, 61_000, "a")).compteur, 60);
        fs::write(d.fichier_etat(), "version=1\nserie=").unwrap();
        assert_eq!(d.charger(&m(0, 0, "a")).pause_fin, 3600, "état abîmé : prudence");
        fs::write(d.fichier_etat(), vec![b'a'; 9000]).unwrap();
        assert_eq!(d.charger(&m(0, 0, "a")).pause_fin, 3600);

        let f = Fiche { sha: sha256(b"abc"), recu: 0, intervalle_s: 1 };
        assert!(d.orbites(&f).is_none());
        d.garder_orbites(b"abc").unwrap();
        assert_eq!(d.orbites(&f).unwrap(), b"abc");
        fs::write(d.fichier_orbites(), b"abd").unwrap();
        assert!(d.orbites(&f).is_none(), "fichier modifié : refusé");
        // arrêt pendant l'écriture : le provisoire resté là ne gêne pas et n'est pas lu
        fs::write(d.0.join("orbites.nouveau"), b"moit").unwrap();
        d.garder_orbites(b"abc").unwrap();
        assert_eq!(d.orbites(&f).unwrap(), b"abc");
        assert!(!d.0.join("orbites.nouveau").exists());
        fs::remove_dir_all(&d.0).unwrap();
        assert!(d.garder(&mut e).is_err(), "dossier absent : erreur rendue");
    }

    #[test]
    fn compteur_sans_perte() {
        let mut e = Etat::default();
        for i in 0..=2500 { e.avancer(&m(0, i * 400, "a")); }
        assert_eq!(e.compteur, 1000);
        e.avancer(&m(0, 5_000, "b"));
        assert_eq!(e.compteur, 1005);
    }
}
