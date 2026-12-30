// SPDX-License-Identifier: Apache-2.0
//! Décisions seules, sans horloge ni réseau : quoi faire maintenant, sinon quand revoir la question.
//! Au repos, `prochaine` ne rend ni action ni échéance : aucun réveil.

use crate::etat::{Etat, Fiche, ESSAIS_PAR_JOUR};
use crate::http::Echec;
use crate::temps::JOUR_S;

pub const PAUSES_S: [u64; 4] = [300, 900, 3600, 4 * 3600];
pub const INTERVALLE_DEFAUT_S: u64 = 23 * 3600;
const REPOS_SNTP_S: u64 = 600;
const REPOS_INJECTION_S: u64 = 600;
const REPOS_CHALEUR_S: u64 = 600;
const ATTENTE_RESEAU_S: u64 = 120;
const BESOIN_ORBITES_S: u64 = 6 * 3600;
const BESOIN_HEURE_S: u64 = 600;
const ORBITES_PERIMEES_S: u64 = 7 * JOUR_S;
const REPOS_FIXE_S: u64 = 30 * JOUR_S;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action { InjecterOrbites, Telecharger { fixe: bool }, InjecterEstimation, DemanderHeure }

#[derive(Default)]
pub struct Regie {
    pub etat: Etat,
    /// Instant de la demande, pour l'oublier quand elle est trop vieille.
    besoin_orbites: Option<u64>,
    besoin_heure: Option<u64>,
    estimation_donnee: bool,
    reseau: Option<bool>,
    inconnu_depuis: Option<u64>,
    gps_coupe: bool,
    eteinte: bool,
    modem: bool,
    pub en_vol: bool,
    /// Dernier fichier accepté par cette session du modem.
    injecte: Option<(String, u64)>,
    serie_injection: u32,
    injection_pas_avant: u64,
}

/// Pause numéro `serie` (à partir de 1), avec un hasard de plus ou moins 20 %.
pub fn pause(serie: u32, hasard: u8) -> u64 {
    let p = PAUSES_S[(serie.max(1) as usize - 1).min(PAUSES_S.len() - 1)];
    p * 4 / 5 + p * 2 / 5 * hasard as u64 / 255
}

impl Regie {
    pub fn nouvelle(etat: Etat) -> Self { Self { etat, ..Self::default() } }

    pub fn modem_present(&mut self, oui: bool) {
        self.modem = oui;
        // Un modem redémarré a tout oublié. Ses demandes d'avant n'ont plus de sens ; une session GPS commencée
        // pendant que nous le cherchons, si.
        self.injecte = None;
        self.serie_injection = 0;
        self.injection_pas_avant = 0;
        if !oui { self.besoin_orbites = None; self.besoin_heure = None; }
    }
    pub fn veut_orbites(&mut self) { self.besoin_orbites = Some(self.etat.compteur); }
    pub fn veut_heure(&mut self) { self.besoin_heure = Some(self.etat.compteur); self.estimation_donnee = false; }
    /// Début d'une session GPS : les orbites servent maintenant, si ce modem ne les a pas déjà.
    pub fn session(&mut self) { if self.injecte.is_none() || !self.fraiches() { self.veut_orbites(); } }
    pub fn reseau(&mut self, oui: bool) { self.reseau = Some(oui); }
    pub fn gps_coupe(&mut self, oui: bool) { self.gps_coupe = oui; }
    pub fn active(&mut self, oui: bool) { self.eteinte = !oui; }
    pub fn est_active(&self) -> bool { !self.eteinte }
    pub fn a_un_besoin(&self) -> bool { self.besoin_orbites.is_some() || self.besoin_heure.is_some() }

    fn age(&self) -> Option<u64> { self.etat.orbites.as_ref().map(|o| self.etat.compteur.saturating_sub(o.recu)) }
    fn fraiches(&self) -> bool { self.etat.orbites.as_ref().is_some_and(|o| self.age() < Some(o.intervalle_s)) }

    /// (état, heures restantes) au format du HAL : 1 absent, 2 périmé, 3 valable.
    pub fn statut(&self) -> (u32, u64) {
        match (&self.etat.orbites, self.fraiches()) {
            (None, _) => (1, 0),
            (Some(_), false) => (2, 0),
            (Some(o), true) => (3, (o.intervalle_s - self.age().unwrap_or(0)) / 3600),
        }
    }

    /// `estimation` : une heure estimée est disponible ; `Some(true)` si elle suffit sans réseau.
    pub fn prochaine(&mut self, chaud: bool, estimation: Option<bool>) -> (Option<Action>, Option<u64>) {
        let t = self.etat.compteur;
        if self.besoin_orbites.is_some_and(|d| t > d + BESOIN_ORBITES_S) { self.besoin_orbites = None; }
        if self.besoin_heure.is_some_and(|d| t > d + BESOIN_HEURE_S) { self.besoin_heure = None; }
        if !self.modem || self.eteinte || !self.a_un_besoin() { return (None, None); }
        if chaud { return (None, Some(t + REPOS_CHALEUR_S)); }

        // Réseau encore inconnu du HAL : deux minutes d'attente, puis on tente quand même.
        let (reseau, revoir) = match self.reseau {
            Some(r) => (r, None),
            None => { let d = *self.inconnu_depuis.get_or_insert(t); (t >= d + ATTENTE_RESEAU_S, Some(d + ATTENTE_RESEAU_S)) }
        };
        let reseau = reseau && !self.gps_coupe;
        let mut echeance = None;
        let mut noter = |x: u64| if x > t { echeance = Some(echeance.map_or(x, |e: u64| e.min(x))) };
        if let Some(r) = revoir { if !self.gps_coupe { noter(r); } }

        if self.besoin_heure.is_some() {
            if let (Some(suffit), false) = (estimation, self.estimation_donnee) {
                self.estimation_donnee = true;
                if suffit { self.besoin_heure = None; }
                return (Some(Action::InjecterEstimation), None);
            }
            if self.etat.sntp_dernier.is_some_and(|d| t < d + REPOS_SNTP_S) { self.besoin_heure = None; }
            else if reseau && !self.en_vol { return (Some(Action::DemanderHeure), None); }
        }

        if self.besoin_orbites.is_some() {
            let deja = self.etat.orbites.as_ref().zip(self.injecte.as_ref()).is_some_and(|(o, i)| o.sha == i.0 && t < i.1 + REPOS_INJECTION_S);
            let fraiches = self.fraiches();
            let mut pas_avant = self.etat.pause_fin;
            if self.etat.essais_du_jour() >= ESSAIS_PAR_JOUR {
                let n = self.etat.essais.len();
                pas_avant = pas_avant.max(self.etat.essais[n - ESSAIS_PAR_JOUR] + JOUR_S);
            }
            let telechargeable = !fraiches && reseau && t >= pas_avant;
            if fraiches && deja { self.besoin_orbites = None; }
            else if telechargeable {
                if !self.en_vol { return (Some(Action::Telecharger { fixe: t < self.etat.fixe_fin }), None); }
            } else {
                // Fichier gardé : frais, ou passé de date mais encore utile quand on ne peut pas le remplacer tout de suite.
                if !deja && self.age().is_some_and(|a| a < ORBITES_PERIMEES_S) && !self.en_vol {
                    if t >= self.injection_pas_avant { return (Some(Action::InjecterOrbites), None); }
                    noter(self.injection_pas_avant);
                }
                if !fraiches && reseau { noter(pas_avant); }
            }
        }
        (None, echeance)
    }

    /// À écrire sur le disque AVANT de partir : un arrêt brutal ne doit pas offrir un essai de plus.
    pub fn depart_orbites(&mut self, hasard: u8) {
        let t = self.etat.compteur;
        self.etat.essais.push(t);
        self.etat.serie = self.etat.serie.saturating_add(1);
        self.etat.pause_fin = t + pause(self.etat.serie, hasard);
        self.en_vol = true;
    }
    pub fn depart_heure(&mut self) {
        self.etat.sntp_dernier = Some(self.etat.compteur);
        self.besoin_heure = None;
        self.en_vol = true;
    }

    pub fn orbites_recues(&mut self, sha: String, intervalle_s: Option<u64>, anonyme: bool, fixe_demande: bool) {
        let t = self.etat.compteur;
        self.etat.orbites = Some(Fiche { sha, recu: t, intervalle_s: intervalle_s.unwrap_or(INTERVALLE_DEFAUT_S) });
        self.etat.serie = 0;
        self.etat.pause_fin = 0;
        if !anonyme && !fixe_demande { self.etat.fixe_fin = t + REPOS_FIXE_S; }
    }

    pub fn orbites_echouees(&mut self, e: &Echec, hasard: u8) {
        let t = self.etat.compteur;
        let plus = |p: u64| p + p / 5 * hasard as u64 / 255;
        self.etat.pause_fin = match e {
            Echec::Passager(_) => t + pause(self.etat.serie, hasard),
            Echec::Attendre(s) => t + plus(s.unwrap_or(3600).clamp(3600, JOUR_S)),
            Echec::Refus(_) => t + plus(JOUR_S),
        };
    }

    pub fn orbites_injectees(&mut self, ok: bool, hasard: u8) {
        let t = self.etat.compteur;
        if ok {
            self.injecte = self.etat.orbites.as_ref().map(|o| (o.sha.clone(), t));
            self.serie_injection = 0;
            if self.fraiches() { self.besoin_orbites = None; }
        } else {
            self.serie_injection += 1;
            self.injection_pas_avant = t + pause(self.serie_injection, hasard);
        }
    }

    pub fn oublier_orbites(&mut self) { self.etat.orbites = None; self.injecte = None; }
}

#[cfg(test)]
mod essais {
    use super::*;

    fn prete() -> Regie {
        let mut r = Regie::nouvelle(Etat { compteur: 1_000_000, ..Etat::default() });
        r.modem_present(true);
        r.reseau(true);
        r
    }
    fn p(r: &mut Regie) -> (Option<Action>, Option<u64>) { r.prochaine(false, None) }
    const T: Option<Action> = Some(Action::Telecharger { fixe: false });

    #[test]
    fn repos_sans_reveil() {
        let mut r = prete();
        for _ in 0..1000 { r.etat.compteur += 3600; assert_eq!(p(&mut r), (None, None)); }
        r.veut_orbites();
        r.modem = false;
        assert_eq!(p(&mut r), (None, None), "sans modem, rien");
        let mut r = prete();
        r.veut_orbites(); r.reseau(false);
        assert_eq!(p(&mut r), (None, None), "sans réseau : aucun réveil, on attend le HAL");
        r.gps_coupe(true); r.reseau(true);
        assert_eq!(p(&mut r), (None, None), "localisation coupée");
        r.gps_coupe(false); r.active(false);
        assert_eq!(p(&mut r), (None, None), "aide éteinte");
        r.active(true);
        assert_eq!(p(&mut r).0, T);
    }

    #[test]
    fn chaleur() {
        let mut r = prete();
        r.veut_orbites(); r.veut_heure();
        let t = r.etat.compteur;
        assert_eq!(r.prochaine(true, Some(true)), (None, Some(t + 600)));
        assert!(r.prochaine(false, Some(true)).0.is_some());
    }

    #[test]
    fn suite_normale() {
        let mut r = prete();
        r.session();
        assert_eq!(p(&mut r).0, T);
        r.depart_orbites(128);
        assert_eq!(p(&mut r).0, None, "une seule tâche à la fois");
        r.en_vol = false;
        r.orbites_recues("a".into(), Some(100_000), true, false);
        assert_eq!(p(&mut r).0, Some(Action::InjecterOrbites));
        r.orbites_injectees(true, 0);
        assert_eq!(p(&mut r), (None, None));
        r.session();
        assert_eq!(p(&mut r), (None, None), "déjà injecté, encore frais");
        r.modem_present(false); r.modem_present(true); r.session();
        assert_eq!(p(&mut r).0, Some(Action::InjecterOrbites), "modem redémarré : copie locale, sans réseau");
        r.orbites_injectees(true, 0);
        r.etat.compteur += 100_001;
        r.session();
        assert_eq!(p(&mut r).0, T, "trop vieux");
        r.reseau(false);
        assert_eq!(p(&mut r).0, Some(Action::InjecterOrbites), "sans réseau : l'ancien, faute de mieux");
        r.etat.compteur += 8 * JOUR_S; r.session();
        assert_eq!(p(&mut r).0, None, "plus de 7 jours : inutile");
    }

    #[test]
    fn pauses_et_serveur() {
        let mut r = prete();
        r.veut_orbites();
        let mut t = r.etat.compteur;
        for attendue in [300, 900, 3600, 14_400] {
            assert_eq!(p(&mut r).0, T);
            r.depart_orbites(0); r.en_vol = false;
            r.orbites_echouees(&Echec::Passager("x".into()), 0);
            r.reseau(false); r.reseau(true); // le retour du réseau n'annule pas la pause
            t += attendue * 4 / 5;
            assert_eq!(p(&mut r), (None, Some(t)));
            r.etat.compteur = t; r.veut_orbites();
        }
        for (e, s) in [(Echec::Attendre(Some(5)), 3600), (Echec::Attendre(None), 3600), (Echec::Attendre(Some(7200)), 7200),
                       (Echec::Attendre(Some(u64::MAX)), JOUR_S), (Echec::Refus(404), JOUR_S)] {
            r.orbites_echouees(&e, 0);
            assert_eq!(r.etat.pause_fin, r.etat.compteur + s, "{e:?}");
        }
        assert!((1..=9).flat_map(|n| [(n, 0), (n, 255)]).all(|(n, h)| {
            let b = PAUSES_S[(n as usize - 1).min(3)]; (b * 4 / 5..=b * 6 / 5).contains(&pause(n, h)) }));
    }

    #[test]
    fn heure() {
        let mut r = prete();
        r.veut_heure();
        assert_eq!(r.prochaine(false, Some(false)).0, Some(Action::InjecterEstimation));
        assert_eq!(r.prochaine(false, Some(false)).0, Some(Action::DemanderHeure));
        r.depart_heure(); r.en_vol = false;
        r.veut_heure();
        assert_eq!(p(&mut r), (None, None), "moins de dix minutes après la dernière question");
        r.etat.compteur += 601; r.veut_heure();
        assert_eq!(r.prochaine(false, Some(true)).0, Some(Action::InjecterEstimation));
        assert_eq!(r.prochaine(false, Some(true)), (None, None), "estimation fraîche : pas de réseau");
    }

    #[test]
    fn reseau_inconnu() {
        let mut r = prete();
        r.reseau = None; r.veut_orbites();
        let t = r.etat.compteur;
        assert_eq!(p(&mut r), (None, Some(t + 120)));
        r.etat.compteur += 120;
        assert_eq!(p(&mut r).0, T);
    }

    #[test]
    fn injection_refusee() {
        let mut r = prete();
        r.veut_orbites();
        r.orbites_recues("a".into(), None, true, false);
        assert_eq!(p(&mut r).0, Some(Action::InjecterOrbites));
        r.orbites_injectees(false, 0);
        let t = r.etat.compteur;
        assert_eq!(p(&mut r), (None, Some(t + 240)));
        r.etat.compteur += 240;
        assert_eq!(p(&mut r).0, Some(Action::InjecterOrbites));
    }

    #[test]
    fn repli_sur_le_fichier_fixe() {
        let mut r = prete();
        r.veut_orbites();
        r.orbites_recues("a".into(), Some(21_600), false, false);
        r.etat.compteur += 21_601; r.veut_orbites();
        assert_eq!(p(&mut r).0, Some(Action::Telecharger { fixe: true }));
        r.etat.compteur += 31 * JOUR_S; r.veut_orbites();
        assert_eq!(p(&mut r).0, T, "la demande anonyme est retentée après 30 jours");
    }

    /// 30 jours, une demande toutes les 5 minutes, serveur toujours en panne puis toujours bon.
    #[test]
    fn trente_jours() {
        for panne in [true, false] {
            let mut r = prete();
            let (mut essais, mut reveils, mut injections) = (vec![], 0, 0);
            let mut echeance = None;
            for pas in 0..30 * 1440u64 {
                r.etat.compteur += 60;
                let t = r.etat.compteur;
                if pas % 5 == 0 { r.veut_orbites(); } else if echeance.is_none_or(|e| t < e) { continue; } else { reveils += 1; }
                let (a, e) = p(&mut r);
                echeance = e;
                match a {
                    Some(Action::Telecharger { .. }) => {
                        r.depart_orbites((pas % 256) as u8); r.en_vol = false; essais.push(t);
                        if panne { r.orbites_echouees(&Echec::Passager(String::new()), (pas % 256) as u8); }
                        else { r.orbites_recues(format!("{t}"), Some(162_000), true, false); }
                        echeance = Some(t);
                    }
                    Some(Action::InjecterOrbites) => { injections += 1; r.orbites_injectees(true, 0); }
                    _ => {}
                }
            }
            for f in essais.windows(7) { assert!(f[6] - f[0] >= JOUR_S, "plus de six essais en un jour"); }
            println!("panne={panne} essais={} réveils={reveils} injections={injections}", essais.len());
            assert!(if panne { essais.len() <= 180 } else { essais.len() <= 17 });
        }
    }
}
