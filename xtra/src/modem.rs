// SPDX-License-Identifier: Apache-2.0
//! Une session avec le service LOC du modem : recherche, abonnement, demandes confirmées, injection.

use crate::loc::{self, Trame};
use crate::qrtr::{self, Adresse, Annonce, Lien, PORT_ANNUAIRE};
use crate::systeme::attendre;
use crate::temps::marche_ms;
use std::collections::VecDeque;
use std::io;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Erreur {
    /// Pas de réponse ou pas de confirmation.
    Delai(&'static str),
    /// Le modem refuse la demande : (résultat, erreur QMI).
    Refus(u16, u16),
    /// Confirmation avec un état d'échec.
    Etat(u32),
    /// La confirmation porte sur un autre morceau.
    MauvaisNumero,
    /// Service disparu ou déplacé.
    Perdu,
    /// Demande interdite dans le mode écoute.
    Interdit,
    Envoi(i32),
}

pub struct Delais { pub reponse_ms: u64, pub moteur_ms: u64 }
impl Default for Delais { fn default() -> Self { Self { reponse_ms: 1000, moteur_ms: 30_000 } } }

pub struct Modem {
    lien: Box<dyn Lien>,
    service: Option<Adresse>,
    /// Change à chaque arrivée ou départ du service : une demande commencée avant est perdue.
    epoque: u32,
    transaction: u16,
    attente: VecDeque<Trame>,
    pub delais: Delais,
    pub malformes: u32,
    ecoute: bool,
}

impl Modem {
    /// `ecoute` : seul l'abonnement pourra être envoyé.
    pub fn nouveau(lien: Box<dyn Lien>, ecoute: bool) -> io::Result<Self> {
        qrtr::chercher(&*lien)?;
        Ok(Self { lien, service: None, epoque: 0, transaction: 0, attente: VecDeque::new(), delais: Delais::default(), malformes: 0, ecoute })
    }

    pub fn fd(&self) -> i32 { self.lien.fd() }
    pub fn service(&self) -> Option<Adresse> { self.service }
    pub fn epoque(&self) -> u32 { self.epoque }

    /// Lit tout ce qui est arrivé. Erreur : la prise est à rouvrir (ENETRESET au redémarrage du modem).
    pub fn lire(&mut self) -> io::Result<()> {
        let mut o = [0u8; 8192];
        for _ in 0..256 {
            let (de, n) = match self.lien.recevoir(&mut o) {
                Ok(r) => r,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if de.port == PORT_ANNUAIRE {
                if de.noeud == self.lien.noeud_local() { self.annonce(qrtr::lire_annonce(&o[..n])); }
            } else if Some(de) == self.service {
                match Trame::lire(&o[..n]) {
                    // Borne : un modem bavard ne remplit pas la mémoire.
                    Ok(t) => { if self.attente.len() >= 256 { self.attente.pop_front(); } self.attente.push_back(t); }
                    Err(_) => self.malformes += 1,
                }
            }
            // Tout autre expéditeur est ignoré : n'importe quel programme peut nous écrire par QRTR.
        }
        Ok(())
    }

    fn annonce(&mut self, a: Annonce) {
        let nouveau = match a {
            Annonce::Arrive(x) => Some(x),
            Annonce::Parti(x) if Some(x) == self.service => None,
            Annonce::NoeudParti(n) if self.service.is_some_and(|s| s.noeud == n) => None,
            _ => return,
        };
        if nouveau != self.service {
            self.service = nouveau;
            self.epoque += 1;
            self.attente.clear();
        }
    }

    /// Prochaine indication que personne n'attendait.
    pub fn evenement(&mut self) -> Option<Trame> {
        while let Some(t) = self.attente.pop_front() { if t.drapeau == loc::INDICATION { return Some(t); } }
        None
    }

    pub fn a_traiter(&self) -> bool { !self.attente.is_empty() }

    fn attendre_trame(&mut self, epoque: u32, delai_ms: u64, quoi: &'static str, voulue: impl Fn(&Trame) -> bool) -> Result<Trame, Erreur> {
        let fin = marche_ms() + delai_ms as i64;
        loop {
            self.lire().map_err(|_| Erreur::Perdu)?;
            if self.epoque != epoque { return Err(Erreur::Perdu); }
            if let Some(i) = self.attente.iter().position(&voulue) { return Ok(self.attente.remove(i).expect("position valide")); }
            let reste = fin - marche_ms();
            if reste <= 0 { return Err(Erreur::Delai(quoi)); }
            attendre(&[self.fd()], Some(reste as u64)).map_err(|_| Erreur::Perdu)?;
        }
    }

    /// Envoie une demande et attend la réponse, puis l'indication de même numéro (sauf pour l'abonnement).
    pub fn demander(&mut self, message: u16, champs: Vec<(u8, Vec<u8>)>) -> Result<Trame, Erreur> {
        if self.ecoute && message != loc::ABONNEMENT { return Err(Erreur::Interdit); }
        let _ = self.lire();
        let a = self.service.ok_or(Erreur::Perdu)?;
        let epoque = self.epoque;
        // Une confirmation en retard d'une demande abandonnée ne doit pas servir à celle-ci.
        self.attente.retain(|t| t.drapeau == loc::INDICATION && t.message != message);
        self.transaction = self.transaction.checked_add(1).unwrap_or(1);
        let n = self.transaction;
        self.lien.envoyer(a, &Trame::requete(n, message, champs).coder()).map_err(|e| Erreur::Envoi(e.raw_os_error().unwrap_or(0)))?;
        let r = self.attendre_trame(epoque, self.delais.reponse_ms, "réponse",
                                    |t| t.drapeau == loc::REPONSE && t.transaction == n && t.message == message)?;
        match r.resultat() { Some((0, _)) => {} Some((r, e)) => return Err(Erreur::Refus(r, e)), None => return Err(Erreur::Delai("réponse lisible")) }
        if message == loc::ABONNEMENT { return Ok(r); }
        let i = self.attendre_trame(epoque, self.delais.reponse_ms, "confirmation", |t| t.drapeau == loc::INDICATION && t.message == message)?;
        match i.champ_u32(1) { Some(0) => Ok(i), Some(e) => Err(Erreur::Etat(e)), None => Err(Erreur::Delai("confirmation lisible")) }
    }

    pub fn abonner(&mut self, masque: u64) -> Result<(), Erreur> { self.demander(loc::ABONNEMENT, loc::abonnement(masque)).map(|_| ()) }

    /// Injecte tout le fichier, un morceau à la fois. Au premier défaut, tout s'arrête : jamais de fichier à trous.
    pub fn injecter(&mut self, fichier: &[u8], taille: usize) -> Result<(), Erreur> {
        match self.injecter_par(loc::ORBITES, fichier, taille) {
            // Message inconnu de ce modem (71 ou 94) : l'ancienne voie, avec les mêmes champs.
            Err(Erreur::Refus(_, 71 | 94)) => self.injecter_par(loc::ORBITES_ANCIEN, fichier, taille),
            r => r,
        }
    }

    fn injecter_par(&mut self, message: u16, fichier: &[u8], taille: usize) -> Result<(), Erreur> {
        let taille = taille.clamp(1, loc::MORCEAU_MAX);
        let nombre = fichier.len().div_ceil(taille);
        for (i, octets) in fichier.chunks(taille).enumerate() {
            let envoi = |m: &mut Self| m.demander(message, loc::morceau(fichier.len(), nombre, i + 1, octets));
            let r = match envoi(self) {
                Err(Erreur::Etat(loc::OCCUPE)) => { self.attendre_moteur()?; envoi(self)? }
                r => r?,
            };
            if r.champ_u16(0x10) != Some((i + 1) as u16) { return Err(Erreur::MauvaisNumero); }
        }
        Ok(())
    }

    /// Moteur en plein calcul : s'abonne à son état, attend l'arrêt (2), 30 s au plus.
    fn attendre_moteur(&mut self) -> Result<(), Erreur> {
        self.abonner(loc::MASQUE | loc::MASQUE_MOTEUR)?;
        let e = self.epoque;
        let r = self.attendre_trame(e, self.delais.moteur_ms, "arrêt du moteur",
                                    |t| t.drapeau == loc::INDICATION && t.message == loc::ETAT_MOTEUR && t.champ_u32(1) == Some(2));
        if self.epoque == e { self.abonner(loc::MASQUE)?; }
        r.map(|_| ())
    }
}
