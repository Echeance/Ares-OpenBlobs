// SPDX-License-Identifier: Apache-2.0
//! Modes d'essai, à lancer à la main (root ou gps).

use crate::hal::Hal;
use crate::loc::{self, Trame};
use crate::modem::{Erreur, Modem};
use crate::programme::Reglages;
use crate::systeme::{attendre, trop_chaud};
use crate::temps::marche_ms;
use std::io::{self, Write};
use std::os::fd::RawFd;

fn hexa(o: &[u8]) -> String { o.iter().map(|b| format!("{b:02x}")).collect() }

/// Décrit une trame. Le contenu n'est montré que pour les champs connus et sans donnée personnelle ; les pays
/// des cartes SIM (0xD6, 0x14 et 0x15) et tout champ inconnu ne donnent que leur longueur.
pub fn decrire(t: &Trame) -> String {
    let nom = match t.message {
        loc::ABONNEMENT => "abonnement", loc::VEUT_HEURE => "veut l'heure", loc::VEUT_ORBITES => "veut des orbites",
        loc::ETAT_MOTEUR => "état du moteur", loc::ETAT_AIDE => "état de l'aide", loc::VEUT_ETAT => "veut l'état de l'aide",
        loc::ORBITES => "orbites", loc::HEURE => "heure", _ => "autre",
    };
    let mut s = format!("0x{:02X} {nom} drapeau={}", t.message, t.drapeau);
    for (c, v) in &t.champs {
        let montrable = matches!((t.message, *c), (loc::VEUT_HEURE | loc::VEUT_ORBITES, _) | (loc::ETAT_MOTEUR, 1)
            | (loc::VEUT_ETAT, 0x10..=0x13 | 0x18) | (loc::ETAT_AIDE | loc::ABONNEMENT | loc::ORBITES | loc::HEURE, 1 | 2));
        s += &format!(" 0x{c:02X}[{}]", v.len());
        if montrable && v.len() <= 200 { s += "="; s += &hexa(v); }
    }
    s
}

/// S'abonne et note. Le type Modem, ouvert en mode écoute, refuse toute autre demande que l'abonnement.
pub fn ecouter(r: &Reglages, masque: u64, secondes: u64, arret: RawFd, sortie: &mut dyn Write) -> io::Result<()> {
    let mut m = Modem::nouveau((r.ouvrir)()?, true)?;
    let fin = marche_ms() + secondes as i64 * 1000;
    let mut epoque = None;
    writeln!(sortie, "écoute {secondes} s, masque {masque:#x}, rien ne sera injecté")?;
    loop {
        m.lire()?;
        if epoque != Some(m.epoque()) {
            epoque = Some(m.epoque());
            match m.service() {
                None => writeln!(sortie, "{} service absent", marche_ms())?,
                Some(a) => {
                    let r = m.abonner(masque);
                    writeln!(sortie, "{} service nœud {} port {}, abonnement {r:?}", marche_ms(), a.noeud, a.port)?;
                }
            }
        }
        while let Some(t) = m.evenement() { writeln!(sortie, "{} {}", marche_ms(), decrire(&t))?; }
        sortie.flush()?;
        let reste = fin - marche_ms();
        if reste <= 0 { break; }
        if attendre(&[arret, m.fd()], Some(reste as u64))?[0] { break; }
    }
    writeln!(sortie, "fin, {} message(s) mal formé(s)", m.malformes)
}

/// Les trames que le programme enverrait pour ce fichier, une par ligne, en hexadécimal. Rien n'est envoyé.
pub fn essai(fichier: &[u8], taille: usize, sortie: &mut dyn Write) -> io::Result<()> {
    loc::orbites_valides(fichier, loc::ORBITES_MAX).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let taille = taille.clamp(1, loc::MORCEAU_MAX);
    let nombre = fichier.len().div_ceil(taille);
    writeln!(sortie, "{}", hexa(&Trame::requete(1, loc::ABONNEMENT, loc::abonnement(loc::MASQUE)).coder()))?;
    for (i, o) in fichier.chunks(taille).enumerate() {
        writeln!(sortie, "{}", hexa(&Trame::requete(i as u16 + 2, loc::ORBITES, loc::morceau(fichier.len(), nombre, i + 1, o)).coder()))?;
    }
    Ok(())
}

fn joindre(r: &Reglages) -> io::Result<Modem> {
    let mut m = Modem::nouveau((r.ouvrir)()?, false)?;
    m.delais = (r.delais)();
    let fin = marche_ms() + 3000;
    while m.service().is_none() {
        let reste = fin - marche_ms();
        if reste <= 0 { return Err(io::Error::new(io::ErrorKind::NotFound, "service du modem absent")); }
        attendre(&[m.fd()], Some(reste as u64))?;
        m.lire()?;
    }
    m.abonner(loc::MASQUE).map_err(en_io)?;
    Ok(m)
}

fn en_io(e: Erreur) -> io::Error { io::Error::other(format!("{e:?}")) }

/// Demande au modem l'état de l'aide (0xB0) : une lecture, rien n'est injecté.
pub fn etat(r: &Reglages, sortie: &mut dyn Write) -> io::Result<()> {
    let mut m = joindre(r)?;
    etat_de(&mut m, sortie)
}

fn etat_de(m: &mut Modem, sortie: &mut dyn Write) -> io::Result<()> {
    match m.demander(loc::ETAT_AIDE, vec![(1, 3u32.to_le_bytes().into())]) {
        Ok(t) => {
            write!(sortie, "état de l'aide :")?;
            for (c, v) in &t.champs { write!(sortie, " 0x{c:02X}[{}]{}{}", v.len(), if v.len() <= 32 { "=" } else { "" }, if v.len() <= 32 { hexa(v) } else { String::new() })?; }
            writeln!(sortie)
        }
        Err(e) => writeln!(sortie, "état de l'aide : {e:?}"),
    }
}

/// Injecte un fichier, une fois. Refuse si une autre aide au GPS est en marche ou si le téléphone est chaud.
pub fn injecter(r: &Reglages, fichier: &[u8], sortie: &mut dyn Write) -> io::Result<()> {
    loc::orbites_valides(fichier, loc::ORBITES_MAX).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if trop_chaud(&(r.chaleur)()) { return Err(io::Error::other("téléphone trop chaud")); }
    let _place = Hal::ouvrir(&r.prise, &r.hal)?;
    let mut m = joindre(r)?;
    etat_de(&mut m, sortie)?;
    let depart = marche_ms();
    let i = m.injecter(fichier, loc::MORCEAU_MAX);
    writeln!(sortie, "injection de {} octets : {i:?} en {} ms", fichier.len(), marche_ms() - depart)?;
    etat_de(&mut m, sortie)?;
    i.map_err(en_io)
}
