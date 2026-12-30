// SPDX-License-Identifier: Apache-2.0
//! ares_pd_mapper : remplace pd-mapper. Répond au modem, au DSP audio et au kernel : « où tourne ce service ? »
//!   ares_pd_mapper                          service (init)
//!   ares_pd_mapper montrer DOSSIER          ce que disent les fichiers
//!   ares_pd_mapper interroger NOEUD PORT [SERVICE [DÉBUT]]   pose la question à un service en marche, réponse en hexadécimal
//!   ares_pd_mapper essai DOSSIER            service sous un autre numéro, à côté de l'original ; affiche son adresse
mod domaines;
mod json;

use domaines::{du_fichier, question, repondre, Domaine, INSTANCE, SERVICE};
use std::io;

const DOSSIER: &str = "/vendor/firmware_mnt/image";
const ANNUAIRE: u32 = 0xffff_fffe;
const NOUVEAU_SERVICE: u32 = 4;
const AF_QIPCRTR: libc::c_int = 42;

#[repr(C)]
#[derive(Clone, Copy)]
struct Adresse { famille: u16, noeud: u32, port: u32 }

struct Prise(libc::c_int);

fn verifie(n: isize) -> io::Result<usize> { if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) } }

impl Prise {
    fn ouvrir() -> io::Result<Self> {
        // SAFETY: appel sans pointeur.
        Ok(Self(verifie(unsafe { libc::socket(AF_QIPCRTR, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) } as isize)? as _))
    }
    fn locale(&self) -> io::Result<Adresse> {
        let (mut a, mut n) = (Adresse { famille: 0, noeud: 0, port: 0 }, size_of::<Adresse>() as libc::socklen_t);
        // SAFETY: adresse locale de la bonne taille.
        verifie(unsafe { libc::getsockname(self.0, (&raw mut a).cast(), &mut n) } as isize)?;
        Ok(a)
    }
    fn envoyer(&self, a: &Adresse, o: &[u8]) -> io::Result<()> {
        // SAFETY: buffer et adresse valides le temps de l'appel.
        verifie(unsafe { libc::sendto(self.0, o.as_ptr().cast(), o.len(), 0, (&raw const *a).cast(), size_of::<Adresse>() as _) }).map(|_| ())
    }
    fn recevoir(&self, o: &mut [u8]) -> io::Result<(Adresse, usize)> {
        let (mut a, mut t) = (Adresse { famille: 0, noeud: 0, port: 0 }, size_of::<Adresse>() as libc::socklen_t);
        // SAFETY: buffer de o.len() octets, adresse locale.
        let n = verifie(unsafe { libc::recvfrom(self.0, o.as_mut_ptr().cast(), o.len(), 0, (&raw mut a).cast(), &mut t) })?;
        Ok((a, n))
    }
}

fn charger(dossier: &str) -> io::Result<Vec<Domaine>> {
    let noms: Vec<_> = std::fs::read_dir(dossier)?.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "jsn")).collect();
    let mut base = Vec::new();
    for p in noms {
        match std::fs::read(&p).ok().filter(|o| o.len() < 65536).and_then(|o| du_fichier(&o)) {
            Some(d) => base.extend(d),
            None => eprintln!("{} ignoré : illisible", p.display()),
        }
    }
    // Même ordre que pd-mapper : le dernier lu en premier.
    base.reverse();
    Ok(base)
}

fn servir(dossier: &str, service: u32) -> io::Result<()> {
    let base = charger(dossier)?;
    // Sans aucun fichier, mieux vaut sortir : init relance, de moins en moins souvent.
    if base.is_empty() { return Err(io::Error::other("aucun fichier .jsn lisible")); }
    let p = Prise::ouvrir()?;
    let ici = p.locale()?;
    let annonce: Vec<u8> = [NOUVEAU_SERVICE, service, INSTANCE, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
    p.envoyer(&Adresse { famille: AF_QIPCRTR as u16, noeud: ici.noeud, port: ANNUAIRE }, &annonce)?;
    if service != SERVICE { let a = p.locale()?; println!("{} {}", a.noeud, a.port); }
    let mut o = [0u8; 4096];
    loop {
        match p.recevoir(&mut o) {
            Ok((a, _)) if a.port == ANNUAIRE => {}
            // Un client parti entre-temps n'est pas une panne.
            Ok((a, n)) => if let Some(r) = repondre(&base, &o[..n]) { let _ = p.envoyer(&a, &r); },
            Err(e) if [io::ErrorKind::Interrupted, io::ErrorKind::ConnectionReset].contains(&e.kind()) => {}
            Err(e) => return Err(e),
        }
    }
}

fn interroger(a: &[&str]) -> io::Result<()> {
    let n = |i: usize| a.get(i).and_then(|v| v.parse::<u32>().ok());
    let (Some(noeud), Some(port)) = (n(0), n(1)) else { return Err(io::Error::other("adresse : NOEUD PORT")) };
    let p = Prise::ouvrir()?;
    let t = libc::timeval { tv_sec: 2, tv_usec: 0 };
    // SAFETY: structure locale de la bonne taille.
    verifie(unsafe { libc::setsockopt(p.0, libc::SOL_SOCKET, libc::SO_RCVTIMEO, (&raw const t).cast(), size_of_val(&t) as _) } as isize)?;
    p.envoyer(&Adresse { famille: AF_QIPCRTR as u16, noeud, port }, &question(1, a.get(2).unwrap_or(&""), n(3)))?;
    let mut o = [0u8; 4096];
    let (_, k) = p.recevoir(&mut o)?;
    println!("{}", o[..k].iter().map(|b| format!("{b:02x}")).collect::<String>());
    Ok(())
}

fn main() -> std::process::ExitCode {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let r = match a[..] {
        [] => servir(DOSSIER, SERVICE),
        ["essai", d] => servir(d, 0xA6E5),
        ["montrer", d] => charger(d).map(|b| b.iter().for_each(|d| println!("{} {} {} {:?}", d.service, d.nom, d.instance, d.donnee))),
        ["interroger", ..] => interroger(&a[1..]),
        _ => Err(io::Error::other("montrer DOSSIER | interroger NOEUD PORT [SERVICE [DÉBUT]] | essai DOSSIER")),
    };
    match r {
        Ok(()) => 0.into(),
        Err(e) => { eprintln!("ares_pd_mapper : {e}"); 1.into() }
    }
}
