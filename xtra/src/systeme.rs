// SPDX-License-Identifier: Apache-2.0
//! Les seuls appels système « à la main » du programme, avec les modules qrtr et journal.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

pub fn verifie(r: libc::c_int) -> io::Result<libc::c_int> {
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(r) }
}

pub fn hasard<const N: usize>() -> [u8; N] {
    let mut o = [0u8; N];
    // SAFETY: buffer local de N octets. En cas d'échec (impossible après le démarrage) il reste à zéro.
    unsafe { libc::getrandom(o.as_mut_ptr().cast(), N, 0) };
    o
}

/// Attend une lecture sur les descripteurs. Rend un drapeau par descripteur. `None` : sans limite.
pub fn attendre(fds: &[RawFd], delai_ms: Option<u64>) -> io::Result<Vec<bool>> {
    let mut p: Vec<libc::pollfd> = fds.iter().map(|f| libc::pollfd { fd: *f, events: libc::POLLIN, revents: 0 }).collect();
    let d = delai_ms.map_or(-1, |d| d.min(i32::MAX as u64) as i32);
    // SAFETY: tableau valide de p.len() entrées.
    match verifie(unsafe { libc::poll(p.as_mut_ptr(), p.len() as _, d) }) {
        Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(vec![false; fds.len()]),
        r => r?,
    };
    Ok(p.iter().map(|x| x.revents != 0).collect())
}

/// Minuterie qui compte aussi le sommeil de l'appareil, mais ne le réveille pas (pas d'horloge ALARM).
pub struct Minuterie(OwnedFd);

impl Minuterie {
    pub fn nouvelle() -> io::Result<Self> {
        // SAFETY: descripteur neuf, dont nous devenons seul propriétaire.
        unsafe {
            let f = verifie(libc::timerfd_create(libc::CLOCK_BOOTTIME, libc::TFD_CLOEXEC | libc::TFD_NONBLOCK))?;
            Ok(Self(OwnedFd::from_raw_fd(f)))
        }
    }
    pub fn regler(&self, dans_ms: Option<u64>) {
        // SAFETY: structure C sans pointeur, valide à zéro (zéro = désarmée).
        let mut t: libc::itimerspec = unsafe { std::mem::zeroed() };
        if let Some(ms) = dans_ms {
            let ms = ms.max(1);
            t.it_value.tv_sec = (ms / 1000) as _;
            t.it_value.tv_nsec = ((ms % 1000) * 1_000_000) as _;
        }
        // SAFETY: descripteur ouvert, structure valide.
        unsafe { libc::timerfd_settime(self.0.as_raw_fd(), 0, &t, std::ptr::null_mut()) };
    }
    pub fn fd(&self) -> RawFd { self.0.as_raw_fd() }
}

/// Lit et jette ce qu'un descripteur de signalisation (minuterie, évènement) contient.
pub fn vider(fd: RawFd) {
    let mut o = [0u8; 128];
    // SAFETY: buffer local.
    unsafe { libc::read(fd, o.as_mut_ptr().cast(), o.len()) };
}

/// Évènement entre threads : le thread réseau réveille la boucle.
pub struct Cloche(OwnedFd);

impl Cloche {
    pub fn nouvelle() -> io::Result<Self> {
        // SAFETY: descripteur neuf.
        unsafe { Ok(Self(OwnedFd::from_raw_fd(verifie(libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK))?))) }
    }
    pub fn sonner(&self) {
        let un = 1u64;
        // SAFETY: huit octets valides.
        unsafe { libc::write(self.0.as_raw_fd(), (&raw const un).cast(), 8) };
    }
    pub fn fd(&self) -> RawFd { self.0.as_raw_fd() }
}

/// SIGTERM (arrêt demandé par init) devient un descripteur lisible.
pub fn arret_demande() -> io::Result<OwnedFd> {
    // SAFETY: ensemble de signaux local ; appelé avant la création de tout autre thread.
    unsafe {
        let mut s: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut s);
        libc::sigaddset(&mut s, libc::SIGTERM);
        verifie(libc::sigprocmask(libc::SIG_BLOCK, &s, std::ptr::null_mut()))?;
        Ok(OwnedFd::from_raw_fd(verifie(libc::signalfd(-1, &s, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK))?))
    }
}

#[cfg(target_os = "android")]
pub fn propriete(nom: &std::ffi::CStr) -> String {
    let mut o = [0u8; 92];
    // SAFETY: PROP_VALUE_MAX vaut 92.
    let n = unsafe { libc::__system_property_get(nom.as_ptr(), o.as_mut_ptr().cast()) };
    String::from_utf8_lossy(&o[..(n.max(0) as usize).min(91)]).into_owned()
}

#[cfg(not(target_os = "android"))]
pub fn propriete(_: &std::ffi::CStr) -> String { String::new() }

/// Chaleur : 2 ou plus interdit tout travail. Une valeur illisible interdit aussi ; une propriété absente autorise.
pub fn trop_chaud(valeur: &str) -> bool {
    !valeur.is_empty() && valeur.trim().parse::<u32>().map_or(true, |v| v >= 2)
}

#[cfg(test)]
mod essais {
    use super::*;
    #[test]
    fn chaleur() {
        for v in ["", "0", "1"] { assert!(!trop_chaud(v), "{v}"); }
        for v in ["2", "3", "9", "x", "-1", "2 3"] { assert!(trop_chaud(v), "{v}"); }
    }
    #[test]
    fn minuterie_et_cloche() {
        let m = Minuterie::nouvelle().unwrap();
        m.regler(Some(20));
        assert_eq!(attendre(&[m.fd()], Some(2000)).unwrap(), [true]);
        vider(m.fd());
        m.regler(None);
        assert_eq!(attendre(&[m.fd()], Some(50)).unwrap(), [false]);
        let c = Cloche::nouvelle().unwrap();
        c.sonner();
        assert_eq!(attendre(&[m.fd(), c.fd()], Some(50)).unwrap(), [false, true]);
    }
}
