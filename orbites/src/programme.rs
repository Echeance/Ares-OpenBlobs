// SPDX-License-Identifier: Apache-2.0
//! La boucle : modem, HAL, minuterie sans réveil de l'appareil, et au plus un fil réseau à la fois.

use crate::etat::{sha256, Dossier, Etat};
use crate::hal::{Hal, Message};
use crate::http::{self, Client, Echec, Fichier};
use crate::loc;
use crate::modem::{Delais, Erreur, Modem};
use crate::note;
use crate::qrtr::{Lien, LienQrtr};
use crate::regie::{Action, Regie};
use crate::sntp::{self, Mesure};
use crate::systeme::{attendre, hasard, propriete, trop_chaud, vider, Cloche, Minuterie};
use crate::temps::{estimer, Horloge, HorlogeSysteme, Instant, Repere};
use std::io;
use std::os::fd::RawFd;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::Duration;

/// Attentes avant de relancer ce qui a échoué au départ (faute du programme, prise du modem, abonnement).
const REPRISES_S: [u64; 4] = [5, 30, 300, 3600];
fn reprise(n: u32) -> u64 { if n == 0 { 0 } else { REPRISES_S[(n as usize - 1).min(3)] } }

pub struct Reglages {
    pub dossier: PathBuf,
    pub prise: PathBuf,
    pub hal: PathBuf,
    pub http: http::Reglages,
    pub sntp: (String, u16),
    pub sntp_delai: Duration,
    pub ouvrir: Box<dyn Fn() -> io::Result<Box<dyn Lien>>>,
    pub horloge: Arc<dyn Horloge>,
    pub chaleur: Box<dyn Fn() -> String>,
    pub delais: fn() -> Delais,
}

impl Default for Reglages {
    fn default() -> Self {
        Self {
            dossier: "/data/vendor/ares_orbites".into(),
            prise: "/dev/socket/location/xtra/socket_xtra".into(),
            hal: "/dev/socket/location/socket_hal".into(),
            http: http::Reglages::default(),
            sntp: ("time.xtracloud.net".into(), 123),
            sntp_delai: Duration::from_secs(5),
            ouvrir: Box::new(|| Ok(Box::new(LienQrtr::ouvrir()?))),
            horloge: Arc::new(HorlogeSysteme::nouvelle()),
            // Copie de sys.qvymir.chaleur faite par init (init.ares.orbites.rc) : l'originale est fermée à vendor.
            chaleur: Box::new(|| propriete(c"sys.qvymir.orbites_chaud")),
            delais: Delais::default,
        }
    }
}

enum Resultat { Orbites(Result<Fichier, Echec>, bool), Heure(io::Result<Mesure>) }

#[derive(Debug, PartialEq, Eq)]
pub enum Fin { Arret, PlacePrise }

/// Une chose à refaire plus tard, de plus en plus tard.
#[derive(Default)]
struct Reprise { echecs: u32, pas_avant: u64 }
impl Reprise {
    fn permise(&self, t: u64) -> bool { t >= self.pas_avant }
    fn echec(&mut self, t: u64) { self.echecs += 1; self.pas_avant = t + reprise(self.echecs); }
}

struct Programme<'a> {
    r: &'a Reglages,
    dossier: Dossier,
    regie: Regie,
    modem: Option<Modem>,
    abonne: Option<u32>,
    lien: Reprise,
    abonnement: Reprise,
    hal: Hal,
    etats_demandes: Option<u64>,
    abonnement_hal: Option<u32>,
    max_fichier: usize,
    max_morceau: usize,
    memoire: Option<Vec<u8>>,
    tx: mpsc::Sender<Resultat>,
    cloche: Arc<Cloche>,
}

pub fn tourner(r: &Reglages, arret: RawFd) -> io::Result<Fin> {
    let dossier = Dossier(r.dossier.clone());
    let minuterie = Minuterie::nouvelle()?;
    let dormir = |s: u64| -> io::Result<bool> {
        minuterie.regler(Some(s * 1000));
        while !attendre(&[arret, minuterie.fd()], None)?.iter().any(|x| *x) {}
        vider(minuterie.fd());
        Ok(attendre(&[arret], Some(0))?[0])
    };

    // La place d'abord : tant que l'original la tient, nous ne touchons à rien, pas même à notre état.
    let mut essais = 0;
    let hal = loop {
        match Hal::ouvrir(&r.prise, &r.hal) {
            Ok(h) => break h,
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => note!("une autre aide au GPS tourne : attente"),
            Err(e) => note!("prise du HAL impossible : {e}"),
        }
        essais += 1;
        if dormir(reprise(essais))? { return Ok(Fin::Arret); }
    };

    // init relance ce programme s'il tombe : chaque départ rapproché attend plus longtemps que le précédent.
    let depart = r.horloge.lire();
    let mut etat = dossier.charger(&depart);
    let pause = reprise(etat.fautes);
    etat.fautes = etat.fautes.saturating_add(1);
    let _ = dossier.garder(&mut etat);
    if pause > 0 {
        note!("relancé trop tôt : attente de {pause} s");
        if dormir(pause)? { return Ok(Fin::Arret); }
    }

    let (tx, rx) = mpsc::channel();
    let cloche = Arc::new(Cloche::nouvelle()?);
    let mut p = Programme {
        r, dossier, regie: Regie::nouvelle(etat), modem: None, abonne: None, lien: Reprise::default(), abonnement: Reprise::default(), hal,
        etats_demandes: None, abonnement_hal: None, max_fichier: loc::ORBITES_MAX, max_morceau: loc::MORCEAU_MAX, memoire: None, tx, cloche: cloche.clone(),
    };
    p.demander_etats();
    note!("en service");
    loop {
        let m = p.avancer();
        if p.regie.etat.fautes > 0 && m.marche - depart.marche > 600_000 { p.regie.etat.fautes = 0; p.garder(); }
        if !p.hal.place_tenue() { note!("un autre programme a pris la place : arrêt"); return Ok(Fin::PlacePrise); }
        for x in p.hal.recevoir() { p.du_hal(x); }
        p.du_modem();
        while let Ok(x) = rx.try_recv() { p.regie.en_vol = false; p.du_reseau(x); }
        let echeance = p.agir();
        // Pendant une injection, le service a pu changer ou un évènement arriver : déjà lus, ils ne réveilleraient plus poll.
        if p.modem.as_ref().is_some_and(|m| m.a_traiter() || p.abonne.is_some_and(|e| e != m.epoque())) { continue; }

        let t = p.regie.etat.compteur;
        let mut e = echeance;
        let a_abonner = p.abonne.is_none() && p.modem.as_ref().is_some_and(|m| m.service().is_some());
        let reprises = [p.modem.is_none().then_some(p.lien.pas_avant), a_abonner.then_some(p.abonnement.pas_avant)];
        e = e.into_iter().chain(reprises.into_iter().flatten()).min();
        minuterie.regler(e.map(|e| e.saturating_sub(t).max(1) * 1000));
        let fd_modem = p.modem.as_ref().map_or(-1, Modem::fd); // poll ignore un descripteur négatif
        let pret = attendre(&[arret, fd_modem, p.hal.fd(), minuterie.fd(), cloche.fd()], None)?;
        if pret[3] { vider(minuterie.fd()); }
        if pret[4] { vider(cloche.fd()); }
        if pret[0] {
            p.avancer();
            p.regie.etat.fautes = 0;
            p.garder();
            note!("arrêt demandé");
            return Ok(Fin::Arret);
        }
    }
}

impl Programme<'_> {
    fn avancer(&mut self) -> Instant {
        let m = self.r.horloge.lire();
        self.regie.etat.avancer(&m);
        m
    }
    fn garder(&mut self) -> bool {
        self.dossier.garder(&mut self.regie.etat).inspect_err(|e| note!("état non enregistré : {e}")).is_ok()
    }
    fn chaud(&self) -> bool { trop_chaud(&(self.r.chaleur)()) }

    /// Une fois par minute au plus : le HAL a pu redémarrer sans nous le dire.
    fn demander_etats(&mut self) {
        let t = self.regie.etat.compteur;
        if self.etats_demandes.is_none_or(|d| t >= d + 60) && self.hal.demander_etats() { self.etats_demandes = Some(t); }
    }

    fn du_hal(&mut self, m: Message) {
        match m {
            Message::Reseau(x) => self.regie.reseau(x),
            Message::GpsCoupe(x) => self.regie.gps_coupe(x),
            Message::Active(x) => { note!("aide {} par le HAL", if x { "permise" } else { "coupée" }); self.regie.active(x); }
            Message::Session => self.regie.session(),
            Message::DemandeStatut(n) => self.statut(n, 1),
            Message::Abonnement(n, oui) => { self.abonnement_hal = oui.then_some(n); if oui { self.statut(n, 2); } }
            Message::EffacerOrbites => {
                note!("orbites effacées à la demande du HAL");
                self.memoire = None;
                self.dossier.effacer_orbites();
                self.regie.oublier_orbites();
                self.garder();
            }
            Message::HalRelance => { self.etats_demandes = None; self.demander_etats(); }
        }
    }

    fn statut(&self, session: u32, motif: u32) {
        let (e, h) = self.regie.statut();
        self.hal.statut(session, motif, self.regie.est_active(), e, h);
    }

    fn du_modem(&mut self) {
        let t = self.regie.etat.compteur;
        if self.modem.is_none() && self.lien.permise(t) {
            match (self.r.ouvrir)().and_then(|l| Modem::nouveau(l, false)) {
                Ok(mut m) => { m.delais = (self.r.delais)(); self.modem = Some(m); }
                Err(e) => { note!("modem injoignable : {e}"); self.lien.echec(t); }
            }
        }
        let Some(m) = &mut self.modem else { return };
        if let Err(e) = m.lire() {
            note!("prise du modem perdue : {e}");
            self.modem = None;
            self.lien.echec(t);
            self.perdu();
            return;
        }
        let (epoque, present) = (m.epoque(), m.service().is_some());
        if self.abonne.is_some_and(|e| e != epoque) { self.perdu(); self.abonnement = Reprise::default(); }
        if present && self.abonne.is_none() && self.abonnement.permise(t) { self.abonner(); }
        while let Some(x) = self.modem.as_mut().and_then(Modem::evenement) {
            match x.message {
                loc::VEUT_HEURE => { note!("le modem demande l'heure"); self.regie.veut_heure(); self.demander_etats(); }
                loc::VEUT_ORBITES => {
                    note!("le modem demande des orbites");
                    if let Some((f, m)) = x.limites() {
                        if f >= 1024 { self.max_fichier = (f as usize).min(loc::ORBITES_MAX); }
                        if m > 0 { self.max_morceau = (m as usize).min(loc::MORCEAU_MAX); }
                    }
                    self.regie.veut_orbites();
                    self.demander_etats();
                }
                _ => {}
            }
        }
    }

    fn perdu(&mut self) {
        if self.abonne.take().is_some() { note!("service du modem parti"); }
        self.regie.modem_present(false);
    }

    fn abonner(&mut self) {
        let Some(m) = &mut self.modem else { return };
        match m.abonner(loc::MASQUE) {
            Ok(()) => {
                self.abonne = Some(m.epoque());
                self.abonnement = Reprise::default();
                self.lien = Reprise::default();
                self.regie.modem_present(true);
                note!("abonné au modem");
                // Comme l'original : le modem sait ainsi que l'aide est là. Un refus est sans effet sur la suite.
                let _ = m.demander(loc::ETAT_AIDE, vec![(1, 3u32.to_le_bytes().into())]);
            }
            Err(e) => { note!("abonnement refusé : {e:?}"); self.abonnement.echec(self.regie.etat.compteur); }
        }
    }

    fn agir(&mut self) -> Option<u64> {
        // Borne de sûreté : chaque action fait avancer l'état, dix suffisent largement.
        for _ in 0..10 {
            if !self.regie.a_un_besoin() { return None; }
            let m = self.avancer();
            let e = self.regie.etat.repere.as_ref().and_then(|r| estimer(r, &m));
            let chaud = self.chaud();
            let h = hasard::<1>()[0];
            match self.regie.prochaine(chaud, e.map(|e| e.fraiche)) {
                (None, echeance) => return echeance,
                (Some(Action::InjecterEstimation), _) => if let Some(e) = e { self.injecter_heure(e.utc, e.incertitude, e.source); },
                (Some(Action::InjecterOrbites), _) => self.injecter_orbites(h),
                (Some(Action::DemanderHeure), _) => {
                    self.regie.depart_heure();
                    self.garder();
                    let ((hote, port), delai, resoudre) = (self.r.sntp.clone(), self.r.sntp_delai, self.r.http.resoudre);
                    self.au_reseau(move || Resultat::Heure(resoudre(&hote, port).and_then(|a| sntp::demander(&a, delai))));
                }
                (Some(Action::Telecharger { fixe }), _) => {
                    self.regie.depart_orbites(h);
                    if !self.garder() {
                        // Sans trace sur le disque, le nombre d'essais par jour ne serait plus garanti.
                        self.regie.en_vol = false;
                        self.regie.orbites_echouees(&Echec::Refus(0), h);
                        continue;
                    }
                    let (reglages, max) = (self.r.http.clone(), self.max_fichier);
                    self.au_reseau(move || Resultat::Orbites(Client::nouveau(reglages).and_then(|c| c.orbites(fixe, max)), fixe));
                }
            }
        }
        Some(self.regie.etat.compteur + 60)
    }

    fn au_reseau(&mut self, travail: impl FnOnce() -> Resultat + Send + 'static) {
        let (tx, cloche) = (self.tx.clone(), self.cloche.clone());
        let r = std::thread::Builder::new().name("reseau".into()).spawn(move || {
            let r = travail();
            let _ = tx.send(r);
            cloche.sonner();
        });
        if let Err(e) = r { note!("fil réseau impossible : {e}"); self.regie.en_vol = false; }
    }

    fn du_reseau(&mut self, r: Resultat) {
        let m = self.avancer();
        match r {
            Resultat::Heure(Ok(x)) => {
                let utc = x.utc + (m.marche - x.marche);
                note!("heure reçue, à {} ms près", x.incertitude);
                self.regie.etat.repere = Some(Repere { utc, a: m });
                self.garder();
                if !self.chaud() { self.injecter_heure(utc as u64, x.incertitude, 3); }
            }
            Resultat::Heure(Err(e)) => note!("heure non obtenue : {e}"),
            Resultat::Orbites(Ok(f), fixe) => {
                note!("orbites reçues : {} octets, demande {}", f.octets.len(), if f.anonyme { "anonyme" } else { "fixe" });
                self.regie.orbites_recues(sha256(&f.octets), f.intervalle_s, f.anonyme, fixe);
                if let Err(e) = self.dossier.garder_orbites(&f.octets) { note!("orbites non enregistrées : {e}"); }
                self.memoire = Some(f.octets);
                self.garder();
            }
            Resultat::Orbites(Err(e), _) => {
                self.regie.orbites_echouees(&e, hasard::<1>()[0]);
                note!("orbites non obtenues : {e:?} ; pause de {} s", self.regie.etat.pause_fin - self.regie.etat.compteur);
                self.garder();
            }
        }
    }

    fn injecter_heure(&mut self, utc: u64, incertitude: u32, source: u32) {
        let Some(m) = &mut self.modem else { return };
        match m.demander(loc::HEURE, loc::heure(utc, incertitude, source)) {
            Ok(_) => note!("heure injectée (source {source})"),
            Err(e) => note!("heure refusée : {e:?}"),
        }
    }

    fn injecter_orbites(&mut self, hasard: u8) {
        let Some(fiche) = self.regie.etat.orbites.clone() else { return };
        let octets = self.memoire.take().filter(|o| sha256(o) == fiche.sha).or_else(|| self.dossier.orbites(&fiche));
        let (Some(octets), Some(m)) = (octets, &mut self.modem) else {
            note!("fichier gardé illisible ou modifié : jeté");
            self.dossier.effacer_orbites();
            self.regie.oublier_orbites();
            self.garder();
            return;
        };
        let r = if octets.len() > self.max_fichier { Err(Erreur::Interdit) } else { m.injecter(&octets, self.max_morceau) };
        self.avancer();
        self.regie.orbites_injectees(r.is_ok(), hasard);
        match r {
            Ok(()) => {
                note!("orbites injectées");
                if let Some(n) = self.abonnement_hal { self.statut(n, 4); }
            }
            Err(e) => { note!("injection abandonnée : {e:?}"); self.memoire = Some(octets); }
        }
    }
}

/// État de départ lisible par les essais.
pub fn etat_garde(r: &Reglages) -> Etat { Dossier(r.dossier.clone()).charger(&r.horloge.lire()) }
