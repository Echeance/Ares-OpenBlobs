// SPDX-License-Identifier: Apache-2.0
//! Horloges. L'heure d'Android peut être fausse ou sauter : les pauses et les quotas suivent un compteur à nous,
//! qui avance avec l'horloge du démarrage (sommeil compris) et survit aux redémarrages.

/// Au-delà, l'écart entre deux démarrages vient d'une horloge remise à l'heure, pas du temps passé.
const ECART_CROYABLE_S: u64 = 366 * 86400;
pub const JOUR_S: u64 = 86400;
pub const SEMAINE_MS: i64 = 7 * 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Instant {
    /// Heure d'Android, ms depuis 1970.
    pub reel: i64,
    /// ms depuis le démarrage, sommeil compris.
    pub marche: i64,
    /// Identifiant du démarrage, tiré au hasard par le kernel.
    pub demarrage: String,
}

pub trait Horloge: Send + Sync { fn lire(&self) -> Instant; }

pub struct HorlogeSysteme { demarrage: String }

impl HorlogeSysteme {
    pub fn nouvelle() -> Self {
        let d = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
        Self { demarrage: d.trim().chars().filter(char::is_ascii_alphanumeric).take(32).collect() }
    }
}

fn horloge(quelle: libc::clockid_t) -> i64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: structure locale.
    unsafe { libc::clock_gettime(quelle, &mut t) };
    t.tv_sec * 1000 + t.tv_nsec / 1_000_000
}

pub fn marche_ms() -> i64 { horloge(libc::CLOCK_BOOTTIME) }

impl Horloge for HorlogeSysteme {
    fn lire(&self) -> Instant {
        Instant { reel: horloge(libc::CLOCK_REALTIME), marche: marche_ms(), demarrage: self.demarrage.clone() }
    }
}

fn meme_demarrage(a: &Instant, b: &Instant) -> bool {
    !a.demarrage.is_empty() && a.demarrage == b.demarrage && b.marche >= a.marche
}

/// Secondes écoulées depuis `avant`, sans jamais surestimer quand l'horloge est douteuse.
pub fn ecoule_s(avant: &Instant, maintenant: &Instant) -> u64 {
    if meme_demarrage(avant, maintenant) { return (maintenant.marche - avant.marche) as u64 / 1000; }
    let minimum = maintenant.marche.max(0) as u64 / 1000;
    let mur = (maintenant.reel - avant.reel).max(0) as u64 / 1000;
    if mur > ECART_CROYABLE_S { minimum } else { mur.max(minimum) }
}

/// Dernière heure sûre (serveur SNTP), avec l'état des horloges à cet instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repere { pub utc: i64, pub a: Instant }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Estimation { pub utc: u64, pub incertitude: u32, pub source: u32, pub fraiche: bool }

/// Heure estimée depuis le repère : dérive de 100 ppm dans le même démarrage ; sinon l'horloge d'Android, seulement
/// si elle était juste au moment du repère et si l'écart reste sous 7 jours.
pub fn estimer(r: &Repere, m: &Instant) -> Option<Estimation> {
    if meme_demarrage(&r.a, m) {
        let age = m.marche - r.a.marche;
        if age > SEMAINE_MS { return None; }
        let derive = 100 + (age / 10_000) as u32;
        let fraiche = age < 3_600_000;
        return Some(Estimation { utc: (r.utc + age) as u64, incertitude: if fraiche { derive } else { derive.max(12_000) },
                                 source: if fraiche { 3 } else { 1 }, fraiche });
    }
    let passe = m.reel - r.utc;
    ((r.a.reel - r.utc).abs() < 5000 && (0..=SEMAINE_MS).contains(&passe))
        .then_some(Estimation { utc: m.reel as u64, incertitude: 12_000, source: 1, fraiche: false })
}

#[cfg(test)]
mod essais {
    use super::*;
    const H: i64 = 3_600_000;
    const T0: i64 = 1_798_600_000_000;
    fn i(reel: i64, marche: i64, d: &str) -> Instant { Instant { reel, marche, demarrage: d.into() } }

    #[test]
    fn temps_ecoule() {
        assert_eq!(ecoule_s(&i(T0, 1000, "a"), &i(0, 61_000, "a")), 60, "l'horloge murale est ignorée");
        assert_eq!(ecoule_s(&i(T0, H, "a"), &i(T0 + H, 1000, "b")), 3600);
        assert_eq!(ecoule_s(&i(T0, H, "a"), &i(0, 30_000, "b")), 30, "horloge revenue en 1970");
        assert_eq!(ecoule_s(&i(0, H, "a"), &i(T0, 30_000, "b")), 30, "horloge remise à l'heure après 1970");
        assert_eq!(ecoule_s(&i(T0, H, ""), &i(T0 + 5000, H + 9_000_000, "")), (H + 9_000_000) as u64 / 1000);
    }

    #[test]
    fn heure_estimee() {
        let r = Repere { utc: T0, a: i(T0 + 200, 10_000, "a") };
        let e = estimer(&r, &i(42, 10_000 + 600_000, "a")).unwrap();
        assert_eq!((e.utc as i64, e.incertitude, e.source, e.fraiche), (T0 + 600_000, 160, 3, true));
        let e = estimer(&r, &i(42, 10_000 + 2 * H, "a")).unwrap();
        assert_eq!((e.utc as i64, e.incertitude, e.source, e.fraiche), (T0 + 2 * H, 12_000, 1, false));
        assert!(estimer(&r, &i(T0, 10_000 + SEMAINE_MS + 1, "a")).is_none());
        assert_eq!(estimer(&r, &i(T0 + H, 5, "b")).unwrap().source, 1);
        for faux in [T0 - 1000, T0 + SEMAINE_MS + 1, 0, T0 + 5 * 365 * 24 * H] {
            assert!(estimer(&r, &i(faux, 5, "b")).is_none(), "{faux}");
        }
        let decale = Repere { utc: T0, a: i(T0 + 3 * 365 * 24 * H, 10_000, "a") };
        assert!(estimer(&decale, &i(T0 + H, 5, "b")).is_none(), "horloge fausse au moment du repère");
        assert!(estimer(&decale, &i(0, 20_000, "a")).is_some(), "même démarrage : l'horloge murale ne compte pas");
    }
}
