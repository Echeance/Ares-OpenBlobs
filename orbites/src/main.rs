// SPDX-License-Identifier: Apache-2.0
use ares_orbites_lib::programme::{tourner, Fin, Reglages};
use ares_orbites_lib::{commandes, loc, note, systeme};
use std::io;
use std::os::fd::AsRawFd;
use std::process::ExitCode;

const AIDE: &str = "ares_orbites : aide au GPS (orbites et heure)
  sans argument          service, lancé par init
  --ecoute [s] [masque]  s'abonne au modem et note ses messages ; n'injecte et ne télécharge rien (60 s, 3600 au plus)
  --essai fichier [n]    affiche les trames qui seraient envoyées, morceaux de n octets ; n'envoie rien
  --etat                 demande au modem l'état de l'aide
  --injecter fichier     injecte ce fichier une fois ; refuse si une autre aide au GPS tourne";

fn lire(chemin: &str) -> io::Result<Vec<u8>> {
    use io::Read;
    let mut o = Vec::new();
    std::fs::File::open(chemin)?.take(loc::ORBITES_MAX as u64 + 1).read_to_end(&mut o)?;
    Ok(o)
}

fn nombre(t: &str) -> Option<u64> { t.strip_prefix("0x").map_or_else(|| t.parse().ok(), |h| u64::from_str_radix(h, 16).ok()) }

fn main() -> ExitCode {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let r = Reglages::default();
    let mut s = io::stdout();
    let arret = match systeme::arret_demande() { Ok(a) => a, Err(e) => { eprintln!("{e}"); return ExitCode::from(1); } };
    let ecouter = |d: Option<u64>, m: Option<u64>| match (d, m) {
        (Some(d @ 1..=3600), Some(m)) => Some(commandes::ecouter(&r, m, d, arret.as_raw_fd(), &mut io::stdout())),
        _ => None,
    };
    let fait = match a[..] {
        [] => return match tourner(&r, arret.as_raw_fd()) {
            Ok(Fin::Arret) => ExitCode::SUCCESS,
            Ok(Fin::PlacePrise) => ExitCode::from(3),
            Err(e) => { note!("arrêt sur erreur : {e}"); ExitCode::from(1) }
        },
        ["--ecoute"] => ecouter(Some(60), Some(loc::MASQUE)),
        ["--ecoute", d] => ecouter(nombre(d), Some(loc::MASQUE)),
        ["--ecoute", d, m] => ecouter(nombre(d), nombre(m)),
        ["--essai", f] => Some(lire(f).and_then(|o| commandes::essai(&o, loc::MORCEAU_MAX, &mut s))),
        ["--essai", f, n] => nombre(n).filter(|n| (1..=1024).contains(n)).map(|n| lire(f).and_then(|o| commandes::essai(&o, n as usize, &mut s))),
        ["--etat"] => Some(commandes::etat(&r, &mut s)),
        ["--injecter", f] => Some(lire(f).and_then(|o| commandes::injecter(&r, &o, &mut s))),
        _ => None,
    };
    match fait {
        Some(Ok(())) => ExitCode::SUCCESS,
        Some(Err(e)) => { eprintln!("échec : {e}"); ExitCode::from(1) }
        None => { eprintln!("{AIDE}"); ExitCode::from(2) }
    }
}
