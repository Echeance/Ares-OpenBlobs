// SPDX-License-Identifier: Apache-2.0
//! Une question SNTP, une réponse. Notre horodatage est un nombre au hasard : il ne dit rien de l'appareil et
//! prouve que la réponse est bien celle de notre question.

use crate::systeme::hasard;
use crate::temps::marche_ms;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mesure { pub utc: i64, pub marche: i64, pub incertitude: u32 }

/// 1er décembre 2026 et 1er janvier 2070 : hors de là, la réponse est absurde.
const DEBUT_MS: i64 = 1_796_083_200_000;
const FIN_MS: i64 = 3_155_760_000_000;

fn horodatage(o: &[u8]) -> Option<i64> {
    let s = u32::from_be_bytes(o[..4].try_into().ok()?) as i64;
    let f = u32::from_be_bytes(o[4..8].try_into().ok()?) as i64;
    // Le compteur NTP repart de zéro en 2036 : bit de poids fort à 0 = ère suivante.
    let s = if s < 0x8000_0000 { s + 0x1_0000_0000 } else { s };
    Some((s - 2_208_988_800) * 1000 + ((f * 1000) >> 32))
}

/// Vérifie une réponse reçue `aller_retour` ms après la question.
pub fn verifier(o: &[u8], question: &[u8; 8], aller_retour: i64) -> Result<(i64, u32), &'static str> {
    if o.len() < 48 { return Err("réponse trop courte"); }
    let (li, version, mode) = (o[0] >> 6, (o[0] >> 3) & 7, o[0] & 7);
    if mode != 4 || !(3..=4).contains(&version) { return Err("pas une réponse de serveur"); }
    if li == 3 || !(1..=15).contains(&o[1]) { return Err("serveur non synchronisé"); }
    if &o[24..32] != question { return Err("réponse à une autre question"); }
    if o[40..48] == [0; 8] { return Err("heure absente"); }
    if !(0..=3000).contains(&aller_retour) { return Err("réponse trop lente"); }
    let (recu, envoye) = (horodatage(&o[32..40]).ok_or("heure absente")?, horodatage(&o[40..48]).ok_or("heure absente")?);
    if !(DEBUT_MS..FIN_MS).contains(&envoye) || !(0..=3000).contains(&(envoye - recu)) { return Err("heure absurde"); }
    let trajet = (aller_retour - (envoye - recu)).max(0);
    Ok((envoye + trajet / 2, (trajet / 2) as u32 + 20))
}

pub fn demander(adresses: &[SocketAddr], delai: Duration) -> io::Result<Mesure> {
    let mut derniere = io::Error::from(io::ErrorKind::NotFound);
    let prise = adresses.iter().find_map(|a| {
        let local: SocketAddr = if a.is_ipv4() { ([0, 0, 0, 0], 0).into() } else { ([0u16; 8], 0).into() };
        UdpSocket::bind(local).and_then(|p| p.connect(a).map(|_| p)).map_err(|e| derniere = e).ok()
    });
    let Some(prise) = prise else { return Err(derniere) };
    let question: [u8; 8] = hasard();
    let mut o = [0u8; 48];
    o[0] = 0x23; // version 4, client
    o[40..48].copy_from_slice(&question);
    let depart = marche_ms();
    prise.send(&o)?;
    let mut r = [0u8; 512];
    // Une réponse fausse ne fait pas perdre la vraie : on écoute jusqu'au délai.
    let mut motif = "pas de réponse";
    loop {
        let reste = delai.as_millis() as i64 - (marche_ms() - depart);
        if reste <= 0 { return Err(io::Error::new(io::ErrorKind::TimedOut, motif)); }
        prise.set_read_timeout(Some(Duration::from_millis(reste as u64)))?;
        let n = match prise.recv(&mut r) {
            Ok(n) => n,
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => continue,
            Err(e) => return Err(e),
        };
        let arrivee = marche_ms();
        match verifier(&r[..n], &question, arrivee - depart) {
            Ok((utc, incertitude)) => return Ok(Mesure { utc, marche: arrivee, incertitude: incertitude.max(100) }),
            Err(m) => motif = m,
        }
    }
}

#[cfg(test)]
mod essais {
    use super::*;
    const Q: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
    fn ntp(ms: i64) -> [u8; 8] {
        let s = (ms / 1000 + 2_208_988_800) as u64 as u32;
        let f = (((ms % 1000) as u64) << 32).div_ceil(1000) as u32;
        let mut o = [0; 8]; o[..4].copy_from_slice(&s.to_be_bytes()); o[4..].copy_from_slice(&f.to_be_bytes()); o
    }
    pub fn reponse(ms: i64) -> [u8; 48] {
        let mut o = [0u8; 48];
        o[0] = 0x24; o[1] = 2;
        o[24..32].copy_from_slice(&Q); o[32..40].copy_from_slice(&ntp(ms)); o[40..48].copy_from_slice(&ntp(ms));
        o
    }
    #[test]
    fn bonnes_reponses() {
        let t = 1_798_600_000_123;
        assert_eq!(verifier(&reponse(t), &Q, 80), Ok((t + 40, 60)));
        let apres_2036 = 2_100_000_000_000;
        assert_eq!(verifier(&reponse(apres_2036), &Q, 0), Ok((apres_2036, 20)));
    }
    #[test]
    fn refus() {
        let t = 1_798_600_000_000;
        let cas = |f: &dyn Fn(&mut [u8; 48])| { let mut o = reponse(t); f(&mut o); verifier(&o, &Q, 80) };
        assert!(cas(&|_| ()).is_ok());
        assert!(cas(&|o| o[0] = 0x23).is_err(), "mode client");
        assert!(cas(&|o| o[0] = 0x25).is_err(), "diffusion");
        assert!(cas(&|o| o[0] = 0xe4).is_err(), "non synchronisé");
        assert!(cas(&|o| o[1] = 0).is_err(), "strate 0 (kiss of death)");
        assert!(cas(&|o| o[1] = 16).is_err());
        assert!(cas(&|o| o[25] ^= 1).is_err(), "autre question");
        assert!(cas(&|o| o[40..].fill(0)).is_err());
        assert!(cas(&|o| o[32..].copy_from_slice(&[ntp(0), ntp(0)].concat())).is_err(), "1970");
        assert!(cas(&|o| o[40..].copy_from_slice(&ntp(t + 9000))).is_err());
        assert!(verifier(&reponse(t)[..47], &Q, 80).is_err());
        assert!(verifier(&reponse(t), &Q, 3001).is_err());
        assert!(verifier(&reponse(t), &Q, -1).is_err());
    }
}
