// SPDX-License-Identifier: Apache-2.0
//! Dialogue avec le HAL GNSS ouvert (XtraSystemStatusObserver.cpp, LocIpc.cpp) : textes sur des prises UNIX.
//! La zone d'antenne et l'opérateur, que le HAL envoie aussi, sont jetés sans être lus ni notés.

use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};

const ENTETE: usize = 42;
const MARQUE: &[u8] = b"$MSG_CONCAT_HDR$";
const MESSAGE_MAX: usize = 65_536;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// Vrai : au moins un réseau. Faux : aucun. Un état inconnu n'est pas envoyé.
    Reseau(bool),
    /// Vrai : localisation coupée par l'utilisateur.
    GpsCoupe(bool),
    Active(bool),
    Session,
    DemandeStatut(u32),
    Abonnement(u32, bool),
    EffacerOrbites,
    HalRelance,
}

pub fn lire(texte: &str) -> Vec<Message> {
    let mut l = texte.lines();
    let tete = l.next().unwrap_or_default();
    let (mot, reste) = tete.split_once(' ').unwrap_or((tete, ""));
    let mut suite = || l.next().unwrap_or_default().trim();
    let reseau = |v: &str| v.parse::<u64>().ok().map(|m| Message::Reseau(m != 0));
    let coupe = |v: &str| v.parse::<i32>().ok().map(|v| Message::GpsCoupe(v != 0));
    match mot {
        "respondStatus" => { let (g, r) = (coupe(suite()), reseau(suite())); g.into_iter().chain(r).collect() }
        "connection" => reseau(suite()).into_iter().collect(),
        "gpslock" => coupe(reste.trim()).into_iter().collect(),
        "sessionstart" => vec![Message::Session],
        "xtraConfig" => match suite() { "0" => vec![Message::Active(false)], "1" => vec![Message::Active(true)], _ => vec![] },
        "getXtraStatus" => suite().parse().map(Message::DemandeStatut).into_iter().collect(),
        "registerXtraStatusUpdate" => match (suite().parse(), suite()) { (Ok(n), v) => vec![Message::Abonnement(n, v == "1")], _ => vec![] },
        "updateXtraDataDeletion" => vec![Message::EffacerOrbites],
        "halinit" => vec![Message::HalRelance],
        _ => vec![],
    }
}

/// Recolle les longs messages, que le HAL découpe. Un seul à la fois ; toute incohérence le jette.
#[derive(Default)]
pub struct Recolleur { cle: Vec<u8>, total: usize, recu: Vec<u8> }

impl Recolleur {
    pub fn ajouter(&mut self, o: &[u8]) -> Option<Vec<u8>> {
        if o.len() <= ENTETE || !o.starts_with(MARQUE) || o[32] != b'$' || o[41] != b'$' { return Some(o.to_vec()); }
        let (cle, corps) = o.split_at(ENTETE);
        if cle != self.cle {
            let total = std::str::from_utf8(&cle[33..41]).ok().and_then(|t| usize::from_str_radix(t, 16).ok())?;
            if total > MESSAGE_MAX { return None; }
            *self = Self { cle: cle.to_vec(), total, recu: Vec::new() };
        }
        self.recu.extend_from_slice(corps);
        if self.recu.len() < self.total { return None; }
        let fini = std::mem::take(self);
        (fini.recu.len() == fini.total).then_some(fini.recu)
    }
}

pub struct Hal { prise: UnixDatagram, chemin: PathBuf, inode: u64, hal: PathBuf, recolleur: Recolleur }

impl Hal {
    /// Prend la place de l'aide au GPS auprès du HAL. Refuse (AddrInUse) si un autre programme la tient :
    /// l'original et le nôtre ne doivent jamais travailler ensemble.
    pub fn ouvrir(chemin: &Path, hal: &Path) -> io::Result<Self> {
        let essai = UnixDatagram::unbound()?;
        match essai.connect(chemin) {
            Ok(()) => return Err(io::ErrorKind::AddrInUse.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => std::fs::remove_file(chemin)?,
            Err(e) => return Err(e),
        }
        let prise = UnixDatagram::bind(chemin)?;
        // Le HAL a le même utilisateur ; personne d'autre n'a à nous écrire.
        std::fs::set_permissions(chemin, std::fs::Permissions::from_mode(0o620))?;
        prise.set_nonblocking(true)?;
        Ok(Self { prise, chemin: chemin.into(), inode: std::fs::symlink_metadata(chemin)?.ino(), hal: hal.into(), recolleur: Recolleur::default() })
    }

    pub fn fd(&self) -> RawFd { self.prise.as_raw_fd() }

    /// Faux si un autre programme a remplacé notre prise.
    pub fn place_tenue(&self) -> bool { std::fs::symlink_metadata(&self.chemin).is_ok_and(|m| m.ino() == self.inode) }

    pub fn recevoir(&mut self) -> Vec<Message> {
        let mut buffer = vec![0u8; MESSAGE_MAX + ENTETE];
        let mut v = Vec::new();
        for _ in 0..64 {
            let Ok(n) = self.prise.recv(&mut buffer) else { break };
            if let Some(m) = self.recolleur.ajouter(&buffer[..n]) {
                v.extend(lire(String::from_utf8_lossy(&m).trim_end_matches('\0')));
            }
        }
        v
    }

    fn envoyer(&self, t: &str) -> bool { self.prise.send_to(t.as_bytes(), &self.hal).is_ok() }

    /// Avant cette demande, le HAL garde ses états pour lui. À refaire s'il a redémarré.
    pub fn demander_etats(&self) -> bool { self.envoyer(&format!("requestStatus 0 {}", self.chemin.display())) }

    /// `motif` : 1 question, 2 abonnement, 4 changement. `etat` : 0 inconnu, 1 absent, 2 périmé, 3 valable.
    pub fn statut(&self, session: u32, motif: u32, active: bool, etat: u32, heures: u64) -> bool {
        self.envoyer(&format!("xtraStatusUpdate {session} {motif} {} {etat} {heures} ares", active as u32))
    }
}

impl Drop for Hal {
    fn drop(&mut self) { if self.place_tenue() { let _ = std::fs::remove_file(&self.chemin); } }
}

#[cfg(test)]
mod essais {
    use super::*;
    use Message::*;

    #[test]
    fn textes_du_hal() {
        let poignees = "0:10\n".repeat(10);
        assert_eq!(lire(&format!("respondStatus\n0\n2\n{poignees}ZONE\nPAYS\n1")), [GpsCoupe(false), Reseau(true)]);
        assert_eq!(lire(&format!("respondStatus\n\n\n{poignees}\n\n0")), [], "états encore inconnus du HAL");
        assert_eq!(lire(&format!("connection\n0\n{poignees}0")), [Reseau(false)]);
        assert_eq!(lire("gpslock 1"), [GpsCoupe(true)]);
        assert_eq!(lire("sessionstart"), [Session]);
        assert_eq!(lire("xtraConfig\n0\n"), [Active(false)]);
        assert_eq!(lire("getXtraStatus\n12\n"), [DemandeStatut(12)]);
        assert_eq!(lire("registerXtraStatusUpdate\n0\n1\n"), [Abonnement(0, true)]);
        assert_eq!(lire("updateXtraDataDeletion\n"), [EffacerOrbites]);
        for t in ["", "\n", "gpslock", "gpslock x", "connection\nabc", "tac 1234", "mncmcc 208|01", "xtraConfig\n7", "getXtraStatus\n-1", "bidon"] {
            assert_eq!(lire(t), [], "{t}");
        }
    }

    fn part(total: usize, corps: &[u8]) -> Vec<u8> {
        let mut o = format!("$MSG_CONCAT_HDR${:016X}${total:08X}$", 0x1234).into_bytes();
        assert_eq!(o.len(), ENTETE);
        o.extend(corps);
        o
    }

    #[test]
    fn longs_messages() {
        let mut r = Recolleur::default();
        assert_eq!(r.ajouter(b"ping"), Some(b"ping".to_vec()));
        assert_eq!(r.ajouter(&part(6, b"abc")), None);
        assert_eq!(r.ajouter(&part(6, b"def")), Some(b"abcdef".to_vec()));
        assert_eq!(r.ajouter(&part(6, b"abcd")), None);
        assert_eq!(r.ajouter(&part(6, b"efgh")), None, "trop long : jeté");
        assert_eq!(r.ajouter(&part(0xffff_ffff, b"a")), None, "taille folle : aucune réservation");
        assert_eq!(r.ajouter(&part(3, b"abc")), Some(b"abc".to_vec()));
    }

    #[test]
    fn jamais_deux_a_la_fois() {
        let d = std::env::temp_dir().join(format!("orbites_hal_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (c, h) = (d.join("xtra"), d.join("hal"));
        let premier = Hal::ouvrir(&c, &h).unwrap();
        assert_eq!(Hal::ouvrir(&c, &h).err().unwrap().kind(), io::ErrorKind::AddrInUse);
        assert!(!premier.demander_etats(), "HAL absent : faux, sans panne");
        // l'original efface la prise et prend la place
        std::fs::remove_file(&c).unwrap();
        let _autre = UnixDatagram::bind(&c).unwrap();
        assert!(!premier.place_tenue());
        drop(premier);
        assert!(c.exists(), "la prise de l'autre n'est pas effacée");
        drop(_autre);
        assert!(Hal::ouvrir(&c, &h).is_ok(), "prise abandonnée : reprise");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
