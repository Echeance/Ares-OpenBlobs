// SPDX-License-Identifier: Apache-2.0
//! QRTR : la prise du kernel vers le modem, et l'annuaire des services (en-tête public linux/qrtr.h).

use crate::systeme::verifie;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

pub const PORT_ANNUAIRE: u32 = 0xffff_fffe;
const NOUVEAU_SERVICE: u32 = 4;
const SERVICE_PARTI: u32 = 5;
const CLIENT_PARTI: u32 = 6;
const NOEUD_PARTI: u32 = 3;
const CHERCHER: u32 = 10;

pub const SERVICE_LOC: u32 = 16;
/// Version 2, instance 0, sur le nœud 0 (le modem).
pub const VERSION_LOC: u32 = 2;
pub const NOEUD_MODEM: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Adresse { pub noeud: u32, pub port: u32 }

/// Une prise non bloquante. Les essais PC en fournissent une fausse.
pub trait Lien {
    fn fd(&self) -> RawFd;
    fn noeud_local(&self) -> u32;
    fn envoyer(&self, a: Adresse, o: &[u8]) -> io::Result<()>;
    fn recevoir(&self, o: &mut [u8]) -> io::Result<(Adresse, usize)>;
}

#[repr(C)]
struct SockaddrQrtr { famille: u16, noeud: u32, port: u32 }
const TAILLE_ADRESSE: libc::socklen_t = std::mem::size_of::<SockaddrQrtr>() as _;
const AF_QIPCRTR: libc::c_int = 42;

pub struct LienQrtr { prise: OwnedFd, noeud: u32 }

impl LienQrtr {
    pub fn ouvrir() -> io::Result<Self> {
        // SAFETY: descripteur neuf ; adresse locale de la bonne taille.
        unsafe {
            let f = verifie(libc::socket(AF_QIPCRTR, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK, 0))?;
            let prise = OwnedFd::from_raw_fd(f);
            let mut a = SockaddrQrtr { famille: 0, noeud: 0, port: 0 };
            let mut n = TAILLE_ADRESSE;
            verifie(libc::getsockname(f, (&raw mut a).cast(), &mut n))?;
            Ok(Self { prise, noeud: a.noeud })
        }
    }
}

impl Lien for LienQrtr {
    fn fd(&self) -> RawFd { self.prise.as_raw_fd() }
    fn noeud_local(&self) -> u32 { self.noeud }
    fn envoyer(&self, a: Adresse, o: &[u8]) -> io::Result<()> {
        let s = SockaddrQrtr { famille: AF_QIPCRTR as u16, noeud: a.noeud, port: a.port };
        // SAFETY: buffer et adresse valides le temps de l'appel.
        let n = unsafe { libc::sendto(self.fd(), o.as_ptr().cast(), o.len(), 0, (&raw const s).cast(), TAILLE_ADRESSE) };
        if n < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
    fn recevoir(&self, o: &mut [u8]) -> io::Result<(Adresse, usize)> {
        let mut s = SockaddrQrtr { famille: 0, noeud: 0, port: 0 };
        let mut t = TAILLE_ADRESSE;
        // SAFETY: buffer de o.len() octets, adresse locale.
        let n = unsafe { libc::recvfrom(self.fd(), o.as_mut_ptr().cast(), o.len(), 0, (&raw mut s).cast(), &mut t) };
        if n < 0 { Err(io::Error::last_os_error()) } else { Ok((Adresse { noeud: s.noeud, port: s.port }, n as usize)) }
    }
}

/// Demande à l'annuaire de signaler le service LOC, maintenant et à chaque changement.
pub fn chercher(l: &dyn Lien) -> io::Result<()> {
    let mut o = Vec::with_capacity(20);
    for v in [CHERCHER, SERVICE_LOC, 0, 0, 0] { o.extend(v.to_le_bytes()); }
    l.envoyer(Adresse { noeud: l.noeud_local(), port: PORT_ANNUAIRE }, &o)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Annonce { Arrive(Adresse), Parti(Adresse), NoeudParti(u32), Rien }

pub fn lire_annonce(o: &[u8]) -> Annonce {
    let v: Vec<u32> = o.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    match v[..] {
        [NOUVEAU_SERVICE, SERVICE_LOC, VERSION_LOC, noeud @ NOEUD_MODEM, port, ..] if port != 0 => Annonce::Arrive(Adresse { noeud, port }),
        [SERVICE_PARTI, SERVICE_LOC, _, noeud, port, ..] => Annonce::Parti(Adresse { noeud, port }),
        [CLIENT_PARTI, noeud, port, ..] => Annonce::Parti(Adresse { noeud, port }),
        [NOEUD_PARTI, noeud, ..] => Annonce::NoeudParti(noeud),
        _ => Annonce::Rien,
    }
}

#[cfg(test)]
mod essais {
    use super::*;
    fn p(v: &[u32]) -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() }
    #[test]
    fn annuaire() {
        let a = Adresse { noeud: 0, port: 116 };
        assert_eq!(std::mem::size_of::<SockaddrQrtr>(), 12);
        assert_eq!(lire_annonce(&p(&[4, 16, 2, 0, 116])), Annonce::Arrive(a));
        assert_eq!(lire_annonce(&p(&[5, 16, 2, 0, 116])), Annonce::Parti(a));
        assert_eq!(lire_annonce(&p(&[6, 0, 116])), Annonce::Parti(a));
        // fin de liste, autre service, autre version, autre nœud, message coupé
        for v in [&[4, 0, 0, 0, 0][..], &[4, 17, 2, 0, 9], &[4, 16, 1, 0, 9], &[4, 16, 2, 5, 9], &[4, 16], &[]] {
            assert_eq!(lire_annonce(&p(v)), Annonce::Rien, "{v:?}");
        }
        assert_eq!(lire_annonce(&[4, 0, 0]), Annonce::Rien);
    }
}
