// SPDX-License-Identifier: Apache-2.0
//! Le vrai programme entre un faux modem, un faux HAL, un faux serveur HTTPS et un faux serveur d'heure.
use ares_orbites_lib::commandes;
use ares_orbites_lib::etat::sha256;
use ares_orbites_lib::loc::{self, Trame};
use ares_orbites_lib::modem::{Delais, Erreur, Modem};
use ares_orbites_lib::programme::{etat_garde, tourner, Fin, Reglages};
use ares_orbites_lib::qrtr::{Adresse, Lien, PORT_ANNUAIRE};
use ares_orbites_lib::systeme::Cloche;
use ares_orbites_lib::temps::{Horloge, HorlogeSysteme, Instant};
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

// ---------------------------------------------------------------- faux modem

struct LienEssai(UnixDatagram, PathBuf);
static NUMERO: AtomicU32 = AtomicU32::new(0);

impl LienEssai {
    fn ouvrir(d: &Path) -> io::Result<Box<dyn Lien>> {
        let c = d.join(format!("client{}", NUMERO.fetch_add(1, SeqCst)));
        let p = UnixDatagram::bind(&c)?;
        p.connect(d.join("modem"))?;
        p.set_nonblocking(true)?;
        Ok(Box::new(Self(p, c)))
    }
}
impl Drop for LienEssai { fn drop(&mut self) { let _ = std::fs::remove_file(&self.1); } }
impl Lien for LienEssai {
    fn fd(&self) -> RawFd { self.0.as_raw_fd() }
    fn noeud_local(&self) -> u32 { 1 }
    fn envoyer(&self, a: Adresse, o: &[u8]) -> io::Result<()> {
        self.0.send(&[&a.noeud.to_le_bytes()[..], &a.port.to_le_bytes(), o].concat()).map(|_| ())
    }
    fn recevoir(&self, o: &mut [u8]) -> io::Result<(Adresse, usize)> {
        let mut t = [0u8; 9000];
        let n = self.0.recv(&mut t)?;
        o[..n - 8].copy_from_slice(&t[8..n]);
        Ok((Adresse { noeud: u32::from_le_bytes(t[..4].try_into().unwrap()), port: u32::from_le_bytes(t[4..8].try_into().unwrap()) }, n - 8))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Defaut { Aucun, SansReponse, SansConfirmation, Refus(u16), Etat(u32), MauvaisNumero, Malforme, OccupeUneFois, OccupeToujours, Disparait, Demenage }

struct Etat {
    port: u32, client: Option<PathBuf>, defaut: (u16, Defaut), sans_a7: bool, abonnements: Vec<(u32, u64)>,
    messages: Vec<u16>, morceaux: Vec<u8>, attendu: u16, fichiers: Vec<Vec<u8>>, heures: Vec<(u64, u32, u32)>, vus: u32,
}
#[derive(Clone)]
struct FauxModem { prise: Arc<UnixDatagram>, e: Arc<Mutex<Etat>>, fin: Arc<AtomicBool> }

impl FauxModem {
    fn nouveau(d: &Path) -> Self {
        let prise = Arc::new(UnixDatagram::bind(d.join("modem")).unwrap());
        prise.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        let m = Self { prise, fin: Arc::default(), e: Arc::new(Mutex::new(Etat { port: 116, client: None, defaut: (0, Defaut::Aucun), sans_a7: false,
            abonnements: vec![], messages: vec![], morceaux: vec![], attendu: 1, fichiers: vec![], heures: vec![], vus: 0 })) };
        let n = m.clone();
        thread::spawn(move || {
            let mut o = [0u8; 9000];
            while !n.fin.load(SeqCst) {
                let Ok((t, a)) = n.prise.recv_from(&mut o) else { continue };
                let mut e = n.e.lock().unwrap();
                e.client = a.as_pathname().map(Path::to_path_buf);
                e.vus += 1;
                n.traiter(&mut e, u32::from_le_bytes(o[4..8].try_into().unwrap()), &o[8..t]);
            }
        });
        m
    }
    fn e(&self) -> std::sync::MutexGuard<'_, Etat> { self.e.lock().unwrap() }
    fn brut(&self, e: &Etat, noeud: u32, port: u32, o: &[u8]) {
        if let Some(c) = &e.client { let _ = self.prise.send_to(&[&noeud.to_le_bytes()[..], &port.to_le_bytes(), o].concat(), c); }
    }
    fn annonce(&self, e: &Etat, v: [u32; 5]) { self.brut(e, 1, PORT_ANNUAIRE, &v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>()); }
    fn trame(&self, e: &Etat, drapeau: u8, transaction: u16, message: u16, champs: Vec<(u8, Vec<u8>)>) {
        self.brut(e, 0, e.port, &Trame { drapeau, transaction, message, champs }.coder());
    }
    fn evenement(&self, message: u16, champs: Vec<(u8, Vec<u8>)>) { self.trame(&self.e(), 4, 0, message, champs); }
    fn veut_orbites(&self) { self.evenement(loc::VEUT_ORBITES, vec![(1, [133_120u32.to_le_bytes(), 1024u32.to_le_bytes()].concat())]); }
    fn demenager(&self, e: &mut Etat, port: u32) {
        self.annonce(e, [5, 16, 2, 0, e.port]);
        e.port = port; e.morceaux.clear(); e.attendu = 1;
        if port != 0 { self.annonce(e, [4, 16, 2, 0, port]); }
    }
    fn traiter(&self, e: &mut Etat, port: u32, o: &[u8]) {
        if port == PORT_ANNUAIRE {
            assert_eq!(o[..8], [10, 0, 0, 0, 16, 0, 0, 0]);
            self.annonce(e, [4, 16, 2, 3, 77]); // le même service ailleurs que sur le modem : à ignorer
            if e.port != 0 { self.annonce(e, [4, 16, 2, 0, e.port]); }
            return self.annonce(e, [4, 0, 0, 0, 0]);
        }
        if port != e.port { return; }
        let t = Trame::lire(o).expect("notre programme n'envoie que des trames justes");
        e.messages.push(t.message);
        let oui = vec![(2, vec![0; 4])];
        let etat = |n: u32| (1u8, n.to_le_bytes().to_vec());
        let u32_de = |c| t.champ_u32(c).unwrap();
        match t.message {
            loc::ABONNEMENT => {
                let m = u64::from_le_bytes(t.champ(1).unwrap().try_into().unwrap());
                e.abonnements.push((port, m));
                self.trame(e, 2, t.transaction, t.message, oui);
                if m & loc::MASQUE_MOTEUR != 0 {
                    self.trame(e, 4, 0, loc::ETAT_MOTEUR, vec![etat(1)]);
                    if e.defaut.1 == Defaut::OccupeUneFois { e.defaut.1 = Defaut::Aucun; self.trame(e, 4, 0, loc::ETAT_MOTEUR, vec![etat(2)]); }
                }
            }
            loc::HEURE => {
                e.heures.push((u64::from_le_bytes(t.champ(1).unwrap().try_into().unwrap()), u32_de(2), u32_de(0x10)));
                self.trame(e, 2, t.transaction, t.message, oui);
                self.trame(e, 4, 0, t.message, vec![etat(0)]);
            }
            loc::ORBITES if e.sans_a7 => self.trame(e, 2, t.transaction, t.message, vec![(2, vec![1, 0, 71, 0])]),
            loc::ORBITES | loc::ORBITES_ANCIEN => {
                let n = t.champ_u16(3).unwrap();
                let d = if e.defaut.0 == n { e.defaut.1 } else { Defaut::Aucun };
                let mut numero = n;
                let mut code = 0;
                match d {
                    Defaut::SansReponse => return,
                    Defaut::Malforme => return self.brut(e, 0, e.port, &[2, 1, 0, 0xA7, 0, 200, 0, 1, 2]),
                    Defaut::Refus(x) => return self.trame(e, 2, t.transaction, t.message, vec![(2, vec![1, 0, x as u8, 0])]),
                    Defaut::Disparait => return self.demenager(e, 0),
                    Defaut::Demenage => { e.defaut.1 = Defaut::Aucun; return self.demenager(e, 200) }
                    Defaut::MauvaisNumero => numero += 1,
                    Defaut::Etat(x) => code = x,
                    Defaut::OccupeUneFois | Defaut::OccupeToujours => code = loc::OCCUPE,
                    _ => {}
                }
                self.trame(e, 2, t.transaction, t.message, oui);
                if d == Defaut::SansConfirmation { return; }
                if code == 0 && numero == n {
                    if n == 1 { e.morceaux.clear(); e.attendu = 1; }
                    let v = t.champ(4).unwrap();
                    assert_eq!((n, v.len() - 2), (e.attendu, u16::from_le_bytes([v[0], v[1]]) as usize), "ordre des morceaux");
                    e.morceaux.extend(&v[2..]);
                    e.attendu += 1;
                    if n == t.champ_u16(2).unwrap() {
                        assert_eq!(e.morceaux.len(), u32_de(1) as usize);
                        let f = std::mem::take(&mut e.morceaux);
                        e.fichiers.push(f);
                    }
                }
                self.trame(e, 4, 0, t.message, vec![etat(code), (0x10, numero.to_le_bytes().to_vec())]);
            }
            _ => { self.trame(e, 2, t.transaction, t.message, oui); self.trame(e, 4, 0, t.message, vec![etat(0)]); }
        }
    }
}

// ---------------------------------------------------------------- faux serveurs

type Regle = Box<dyn Fn(usize, &str) -> Option<Vec<u8>> + Send>;
#[derive(Clone)]
struct Serveur { port: u16, demandes: Arc<Mutex<Vec<String>>>, connexions: Arc<AtomicU32> }

fn certs() -> PathBuf { std::env::var("ORBITES_CERTS").expect("lancer par outils_pc/construire.sh essais").into() }

/// `regle(numéro, chemin)` : octets de la réponse, coupée net ensuite ; `None` : silence.
fn serveur(certificat: &str, regle: Regle) -> Serveur {
    let c = certs();
    let chaine = CertificateDer::pem_file_iter(c.join(format!("{certificat}.pem"))).unwrap().flatten().collect();
    let cle = PrivateKeyDer::from_pem_file(c.join(format!("{certificat}.key"))).unwrap();
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions().unwrap().with_no_client_auth().with_single_cert(chaine, cle).unwrap();
    let tls = Arc::new(tls);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let s = Serveur { port: l.local_addr().unwrap().port(), demandes: Arc::default(), connexions: Arc::default() };
    let t = s.clone();
    thread::spawn(move || for p in l.incoming().flatten() {
        t.connexions.fetch_add(1, SeqCst);
        let _ = servir(p, tls.clone(), &t, &regle);
    });
    s
}
fn servir(p: TcpStream, tls: Arc<rustls::ServerConfig>, s: &Serveur, regle: &Regle) -> io::Result<()> {
    p.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut f = rustls::StreamOwned::new(rustls::ServerConnection::new(tls).unwrap(), p);
    let mut o = Vec::new();
    let mut t = [0u8; 1024];
    while !o.ends_with(b"\r\n\r\n") { let n = f.read(&mut t)?; if n == 0 { return Ok(()); } o.extend(&t[..n]); }
    let texte = String::from_utf8(o).unwrap();
    let chemin = texte.split(' ').nth(1).unwrap().to_string();
    let n = { let mut d = s.demandes.lock().unwrap(); d.push(texte); d.len() };
    match regle(n, &chemin) { Some(r) => { f.write_all(&r)?; f.flush() } None => { thread::sleep(Duration::from_secs(2)); Ok(()) } }
}
fn ok(corps: &[u8]) -> Vec<u8> { annonce(corps.len(), corps) }
fn annonce(n: usize, corps: &[u8]) -> Vec<u8> {
    [format!("HTTP/1.1 200 OK\r\nContent-Length: {n}\r\nx-amz-meta-xtra-di: 2700|1455\r\n\r\n").as_bytes(), corps].concat()
}
fn code(c: u16, entetes: &str) -> Vec<u8> { format!("HTTP/1.1 {c} X\r\nContent-Length: 0\r\n{entetes}\r\n").into_bytes() }
fn fichier(n: usize) -> Vec<u8> { let mut f: Vec<u8> = (0..n).map(|i| (i * 7 + i / 251) as u8).collect(); if n > 6 { f[6] = 3; } f }

/// Serveur d'heure : rend l'heure donnée, ou une réponse abîmée.
fn heure(utc_ms: i64, abime: bool) -> (u16, Arc<AtomicU32>) {
    let p = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = p.local_addr().unwrap().port();
    let vus = Arc::new(AtomicU32::new(0));
    let v = vus.clone();
    thread::spawn(move || loop {
        let mut q = [0u8; 100];
        let Ok((n, a)) = p.recv_from(&mut q) else { return };
        assert_eq!((n, q[0]), (48, 0x23));
        assert_eq!(q[1..40], [0; 39], "la question ne dit rien de l'appareil");
        v.fetch_add(1, SeqCst);
        let mut r = [0u8; 48];
        (r[0], r[1]) = (0x24, 2);
        r[24..32].copy_from_slice(&q[40..48]);
        let s = ((utc_ms / 1000 + 2_208_988_800) as u32).to_be_bytes();
        r[32..36].copy_from_slice(&s); r[40..44].copy_from_slice(&s);
        if abime { r[30] ^= 0xff; }
        p.send_to(&r, a).unwrap();
    });
    (port, vus)
}

// ---------------------------------------------------------------- banc d'essai

struct HorlogeEssai { marche: Arc<AtomicI64>, reel: Option<i64>, vraie: HorlogeSysteme }
impl Horloge for HorlogeEssai {
    fn lire(&self) -> Instant {
        let mut i = self.vraie.lire();
        i.marche += self.marche.load(SeqCst);
        i.reel = self.reel.unwrap_or(i.reel);
        i
    }
}

fn local(_: &str, port: u16) -> io::Result<Vec<SocketAddr>> { Ok(vec![([127, 0, 0, 1], port).into()]) }

struct Banc {
    d: PathBuf, modem: FauxModem, hal: UnixDatagram, chaleur: Arc<Mutex<String>>, avance: Arc<AtomicI64>, reel: Option<i64>,
    http: u16, sntp: u16, tid: Arc<AtomicU32>, marche: Option<(JoinHandle<io::Result<Fin>>, Arc<Cloche>)>,
}

impl Banc {
    fn nouveau(nom: &str, http: u16, sntp: u16) -> Self {
        let d = std::env::temp_dir().join(format!("orbites_{nom}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("data")).unwrap();
        let hal = UnixDatagram::bind(d.join("hal")).unwrap();
        hal.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        Self { modem: FauxModem::nouveau(&d), hal, chaleur: Arc::default(), avance: Arc::default(), reel: None, http, sntp, tid: Arc::default(), marche: None, d }
    }
    fn reglages(&self) -> Reglages { Self::faire(self.d.clone(), self.http, self.sntp, self.chaleur.clone(), self.avance.clone(), self.reel) }
    fn faire(d: PathBuf, port: u16, sntp: u16, chaleur: Arc<Mutex<String>>, marche: Arc<AtomicI64>, reel: Option<i64>) -> Reglages {
        let base = ares_orbites_lib::http::Reglages::default();
        Reglages {
            dossier: d.join("data"), prise: d.join("xtra"), hal: d.join("hal"),
            http: ares_orbites_lib::http::Reglages { port, racines: certs().join("racines"), silence: Duration::from_millis(500), total: Duration::from_secs(3), resoudre: local, ..base },
            sntp: ("time.xtracloud.net".into(), sntp), sntp_delai: Duration::from_millis(400),
            ouvrir: Box::new(move || LienEssai::ouvrir(&d)),
            horloge: Arc::new(HorlogeEssai { marche, reel, vraie: HorlogeSysteme::nouvelle() }),
            chaleur: Box::new(move || chaleur.lock().unwrap().clone()),
            delais: || Delais { reponse_ms: 200, moteur_ms: 400 },
        }
    }
    fn lancer(&mut self) {
        let arret = Arc::new(Cloche::nouvelle().unwrap());
        let (a, d, h, s, c, m, r) = (arret.clone(), self.d.clone(), self.http, self.sntp, self.chaleur.clone(), self.avance.clone(), self.reel);
        let tid = self.tid.clone();
        self.marche = Some((thread::spawn(move || {
            let lien = std::fs::read_link("/proc/thread-self").unwrap();
            tid.store(lien.file_name().unwrap().to_str().unwrap().parse().unwrap(), SeqCst);
            tourner(&Self::faire(d, h, s, c, m, r), a.fd())
        }), arret));
    }
    /// Lance, puis joue le HAL : attend la demande d'états et annonce un réseau.
    fn demarrer(&mut self) {
        self.lancer();
        let mut o = [0u8; 200];
        let n = self.hal.recv(&mut o).unwrap();
        assert!(o[..n].starts_with(b"requestStatus 0 "));
        self.dire(&format!("respondStatus\n0\n2\n{}ZONE\nPAYS\n1", "0:10\n".repeat(10)));
        let m = self.modem.clone();
        attendre("abonnement", || m.e().messages.contains(&loc::ETAT_AIDE));
    }
    fn dire(&self, t: &str) { self.hal.send_to(t.as_bytes(), self.d.join("xtra")).unwrap(); }
    fn arreter(&mut self) -> Fin {
        let (t, a) = self.marche.take().unwrap();
        a.sonner();
        t.join().expect("le programme ne doit jamais tomber").unwrap()
    }
    fn orbites(&self) -> PathBuf { self.d.join("data/orbites.bin") }
}
impl Drop for Banc {
    fn drop(&mut self) {
        if let Some((t, a)) = self.marche.take() { a.sonner(); let _ = t.join(); }
        self.modem.fin.store(true, SeqCst);
        let _ = std::fs::remove_dir_all(&self.d);
    }
}

fn attendre(quoi: &str, f: impl Fn() -> bool) {
    for _ in 0..400 { if f() { return; } thread::sleep(Duration::from_millis(10)); }
    panic!("jamais arrivé : {quoi}");
}
fn calme() { thread::sleep(Duration::from_millis(300)); }

// ---------------------------------------------------------------- essais

#[test]
fn chemin_normal_et_vie_privee() {
    let f = fichier(35_474);
    let g = f.clone();
    let s = serveur("bon", Box::new(move |_, _| Some(ok(&g))));
    let mut b = Banc::nouveau("normal", s.port, 0);
    b.demarrer();
    let v = b.modem.e().vus;
    calme();
    assert_eq!((b.modem.e().vus, s.connexions.load(SeqCst)), (v, 0), "au repos : rien vers le modem ni le réseau");
    assert_eq!(b.modem.e().abonnements, [(116, loc::MASQUE)]);
    b.modem.veut_orbites();
    attendre("injection", || b.modem.e().fichiers.len() == 1);
    assert_eq!(b.modem.e().fichiers[0], f);
    assert_eq!(std::fs::read(b.orbites()).unwrap(), f);
    let d = s.demandes.lock().unwrap().clone();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0], format!("GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: A/-/QTI/-/-/-/QCX3/-/-/-/-/qti/-/-/-/5.5/-/NA/-/-\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        ares_orbites_lib::http::CHEMIN_ANONYME, d[0].split("Host: ").nth(1).unwrap().split('\r').next().unwrap()));
    let t = std::fs::read_to_string(b.d.join("data/etat")).unwrap();
    assert!(!t.contains("ZONE") && !t.contains("PAYS"), "zone et pays jetés");
    // question du HAL
    b.dire("getXtraStatus\n7\n");
    let mut o = [0u8; 200];
    let n = b.hal.recv(&mut o).unwrap();
    let t = std::str::from_utf8(&o[..n]).unwrap();
    assert!(["xtraStatusUpdate 7 1 1 3 44 ares", "xtraStatusUpdate 7 1 1 3 45 ares"].contains(&t), "{t}");
    // nouvelle demande dans les dix minutes : ni réseau ni injection
    b.modem.veut_orbites(); b.dire("sessionstart"); calme();
    assert_eq!((b.modem.e().fichiers.len(), s.connexions.load(SeqCst)), (1, 1));
    assert_eq!(b.arreter(), Fin::Arret);
    assert_eq!(etat_garde(&b.reglages()).fautes, 0);
    // redémarrage du programme : copie locale, sans réseau
    b.demarrer();
    b.dire("sessionstart");
    attendre("réinjection", || b.modem.e().fichiers.len() == 2);
    assert_eq!(s.connexions.load(SeqCst), 1);
}

/// Chaque cas : le serveur répond mal, rien n'est injecté ni gardé, un seul essai, puis une pause notée sur le disque.
#[test]
fn mauvaises_reponses() {
    let max = fichier(133_121);
    let cas: Vec<(&str, &str, Regle, u64, u32)> = vec![
        ("vide", "bon", Box::new(|_, _| Some(ok(b""))), 240, 1),
        ("tronque", "bon", Box::new(|_, _| Some(annonce(30_000, &fichier(20_000)))), 240, 1),
        ("trop_gros", "bon", Box::new(move |_, _| Some(ok(&max))), 240, 1),
        ("annonce_fausse", "bon", Box::new(|_, _| Some(annonce(100, &fichier(5000)))), 240, 1),
        ("sans_longueur", "bon", Box::new(|_, _| Some([&b"HTTP/1.1 200 OK\r\n\r\n"[..], &fichier(5000)].concat())), 240, 1),
        ("version_inconnue", "bon", Box::new(|_, _| Some(ok(&[9; 5000]))), 240, 1),
        ("silence", "bon", Box::new(|_, _| None), 240, 1),
        ("coupe_en_tete", "bon", Box::new(|_, _| Some(b"HTTP/1.1 200 O".to_vec())), 240, 1),
        ("entetes_sans_fin", "bon", Box::new(|_, _| Some([&b"HTTP/1.1 200 OK\r\n"[..], &vec![b'a'; 40_000]].concat())), 240, 1),
        ("e500", "bon", Box::new(|_, _| Some(code(500, ""))), 240, 1),
        ("e429", "bon", Box::new(|_, _| Some(code(429, "Retry-After: 10\r\n"))), 3600, 1),
        ("e503", "bon", Box::new(|_, _| Some(code(503, "Retry-After: 7200\r\n"))), 7200, 1),
        ("e503_nu", "bon", Box::new(|_, _| Some(code(503, ""))), 3600, 1),
        ("e404", "bon", Box::new(|_, _| Some(code(404, ""))), 86_400, 2),
        ("vers_http", "bon", Box::new(|_, _| Some(code(302, "Location: http://path1.xtracloud.net/a\r\n"))), 240, 1),
        ("vers_ailleurs", "bon", Box::new(|_, _| Some(code(302, "Location: https://exemple.net/a\r\n"))), 240, 1),
        ("vers_faux_domaine", "bon", Box::new(|_, _| Some(code(302, "Location: https://faux-xtracloud.net/a\r\n"))), 240, 1),
        ("tourne_en_rond", "bon", Box::new(|_, _| Some(code(302, "Location: /encore\r\n"))), 240, 4),
        ("certificat_inconnu", "inconnu", Box::new(|_, _| unreachable!()), 240, 1),
        ("mauvais_nom", "mauvais_nom", Box::new(|_, _| unreachable!()), 240, 1),
        ("expire", "expire", Box::new(|_, _| unreachable!()), 240, 1),
        ("horloge_en_retard", "futur", Box::new(|_, _| unreachable!()), 240, 1),
    ];
    for (nom, cert, regle, pause, connexions) in cas {
        let s = serveur(cert, regle);
        let mut b = Banc::nouveau(nom, s.port, 0);
        b.demarrer();
        b.modem.veut_orbites();
        let r = b.reglages();
        attendre(nom, || { let e = etat_garde(&r); e.serie == 1 && s.connexions.load(SeqCst) >= connexions });
        // le résultat est là quand la pause définitive est écrite ; le retour du réseau ne l'annule pas
        thread::sleep(Duration::from_millis(if nom == "silence" { 900 } else { 200 }));
        b.dire(&format!("connection\n0\n{}0", "0:10\n".repeat(10)));
        b.dire(&format!("connection\n2\n{}0", "0:10\n".repeat(10)));
        b.modem.veut_orbites();
        calme();
        assert_eq!(s.connexions.load(SeqCst), connexions, "{nom} : un seul essai");
        assert!(b.modem.e().fichiers.is_empty() && b.modem.e().morceaux.is_empty(), "{nom} : rien d'injecté");
        assert!(!b.orbites().exists(), "{nom} : rien de gardé");
        b.arreter();
        let e = etat_garde(&r);
        assert_eq!(e.essais.len(), 1, "{nom}");
        let reste = e.pause_fin - e.essais[0];
        assert!((pause..=pause * 3 / 2 + 5).contains(&reste), "{nom} : pause {reste}");
        // après un redémarrage du programme, la pause tient toujours
        b.demarrer(); b.modem.veut_orbites(); calme();
        assert_eq!(s.connexions.load(SeqCst), connexions, "{nom} : pause oubliée");
    }
}

#[test]
fn redirection_et_repli_fixe() {
    let f = fichier(133_120);
    let g = f.clone();
    let s = serveur("bon", Box::new(move |_, c| Some(match c {
        c if c.starts_with("/v1/") => code(403, ""),
        "/xtra3Mgrbej.bin" => code(302, "Location: https://path3.xtracloud.net/bon.bin\r\n"),
        "/bon.bin" => ok(&g),
        _ => code(404, ""),
    })));
    let mut b = Banc::nouveau("repli", s.port, 0);
    b.demarrer();
    b.modem.veut_orbites();
    attendre("injection de 133120 octets", || b.modem.e().fichiers.len() == 1);
    assert_eq!(b.modem.e().fichiers[0], f, "taille maximale acceptée");
    assert_eq!(s.connexions.load(SeqCst), 3);
    assert_eq!(b.modem.e().messages.iter().filter(|m| **m == loc::ORBITES).count(), 130);
    b.arreter();
    let e = etat_garde(&b.reglages());
    assert_eq!(e.essais.len(), 1, "le repli fait partie du même essai");
    assert!(e.fixe_fin > e.compteur);
}

#[test]
fn defauts_du_modem_pendant_l_injection() {
    use Defaut::*;
    // (défaut au morceau 5, injection finie seule sans nouvelle demande, port d'abonnement attendu ensuite)
    for (d, reussit) in [(SansReponse, false), (SansConfirmation, false), (Refus(3), false), (Etat(2), false), (MauvaisNumero, false),
                         (Malforme, false), (Disparait, false), (OccupeToujours, false), (OccupeUneFois, true), (Demenage, false)] {
        let f = fichier(9_000);
        let g = f.clone();
        let s = serveur("bon", Box::new(move |_, _| Some(ok(&g))));
        let mut b = Banc::nouveau(&format!("modem_{d:?}").replace(['(', ')'], "_"), s.port, 0);
        b.modem.e().defaut = (5, d);
        b.demarrer();
        b.modem.veut_orbites();
        attendre("morceau 5", || b.modem.e().messages.iter().filter(|m| **m == loc::ORBITES).count() >= 5);
        if reussit { attendre("fin après l'attente du moteur", || b.modem.e().fichiers.len() == 1); }
        thread::sleep(Duration::from_millis(1100));
        let n = b.modem.e().messages.iter().filter(|m| **m == loc::ORBITES).count();
        assert_eq!(n, if reussit { 10 } else { 5 }, "{d:?} : arrêt net, aucun morceau après le défaut");
        assert_eq!(b.modem.e().fichiers.len(), reussit as usize, "{d:?}");
        if matches!(d, OccupeToujours | OccupeUneFois) {
            assert_eq!(b.modem.e().abonnements.last().unwrap().1, loc::MASQUE, "abonnement ordinaire rétabli");
        }
        // le modem va mieux ; s'il a changé de port ou disparu, il revient : tout est refait, sans réseau
        {
            let mut e = b.modem.e();
            e.defaut.1 = Aucun;
            if d == Disparait { let p = 300; b.modem.demenager(&mut e, p); }
        }
        let port = b.modem.e().port;
        attendre("abonnement à jour", || b.modem.e().abonnements.last().unwrap().0 == port);
        if !matches!(d, Disparait | Demenage) { b.avance.fetch_add(400_000, SeqCst); }
        thread::sleep(Duration::from_millis(50));
        b.modem.veut_orbites();
        attendre("seconde injection", || b.modem.e().fichiers.len() == 1);
        assert_eq!(b.modem.e().fichiers[0], f);
        assert_eq!(s.connexions.load(SeqCst), 1, "{d:?} : jamais retéléchargé");
    }
}

#[test]
fn modem_redemarre_et_ancienne_voie() {
    let f = fichier(3_000);
    let g = f.clone();
    let s = serveur("bon", Box::new(move |_, _| Some(ok(&g))));
    let mut b = Banc::nouveau("redemarre", s.port, 0);
    b.modem.e().sans_a7 = true;
    b.demarrer();
    b.modem.veut_orbites();
    attendre("ancienne voie 0x35", || b.modem.e().fichiers.len() == 1);
    assert!(b.modem.e().messages.contains(&loc::ORBITES_ANCIEN));
    for port in [201, 202] {
        { let mut e = b.modem.e(); b.modem.demenager(&mut e, 0); }
        calme();
        { let mut e = b.modem.e(); b.modem.demenager(&mut e, port); }
        attendre("nouvel abonnement", || b.modem.e().abonnements.last().unwrap().0 == port);
        thread::sleep(Duration::from_millis(50));
        b.dire("sessionstart");
        attendre("réinjection", || b.modem.e().fichiers.len() == port as usize - 199);
    }
    assert_eq!(s.connexions.load(SeqCst), 1);
}

#[test]
fn messages_mal_formes_et_intrus() {
    let s = serveur("bon", Box::new(|_, _| Some(ok(&fichier(2_000)))));
    let mut b = Banc::nouveau("intrus", s.port, 0);
    b.demarrer();
    let demande = Trame { drapeau: 4, transaction: 0, message: loc::VEUT_ORBITES, champs: vec![] }.coder();
    {
        let e = b.modem.e();
        for n in 0..demande.len() { b.modem.brut(&e, 0, e.port, &demande[..n]); }
        b.modem.brut(&e, 0, e.port, &[4, 0, 0, 0x29, 0, 3, 0, 1, 0xff, 0xff]);
        b.modem.brut(&e, 1, 555, &demande); // un autre programme du téléphone
        b.modem.brut(&e, 5, PORT_ANNUAIRE, &[4u32, 16, 2, 0, 555].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>()); // faux annuaire
    }
    calme();
    assert_eq!(s.connexions.load(SeqCst), 0, "aucune de ces trames ne déclenche quoi que ce soit");
    b.modem.evenement(loc::VEUT_ORBITES, vec![(1, vec![0; 3])]); // champ de mauvaise taille : la demande reste valable
    attendre("la vraie demande marche encore", || b.modem.e().fichiers.len() == 1);
}

#[test]
fn heure_avec_horloge_fausse_de_plusieurs_annees() {
    const VRAIE: i64 = 1_798_600_000_000;
    let (port, vus) = heure(VRAIE, false);
    let mut b = Banc::nouveau("heure", 1, port);
    b.reel = Some(1_550_000_000_000); // Android se croit en 2019
    b.demarrer();
    b.modem.evenement(loc::VEUT_HEURE, vec![]);
    attendre("heure injectée", || b.modem.e().heures.len() == 1);
    let h = b.modem.e().heures[0];
    assert!((h.0 as i64 - VRAIE).abs() < 2000 && h.1 >= 100 && h.2 == 3, "{h:?}");
    b.modem.evenement(loc::VEUT_HEURE, vec![]);
    attendre("estimation", || b.modem.e().heures.len() == 2);
    assert_eq!(vus.load(SeqCst), 1, "estimation fraîche : pas de réseau");
    // trois heures plus tard : estimation prudente aussitôt, puis vraie heure
    b.avance.fetch_add(3 * 3_600_000, SeqCst);
    b.modem.evenement(loc::VEUT_HEURE, vec![]);
    attendre("estimation puis heure", || b.modem.e().heures.len() == 4);
    let e = b.modem.e().heures[2];
    assert!((e.0 as i64 - VRAIE - 3 * 3_600_000).abs() < 2000 && (e.1, e.2) == (12_000, 1), "{e:?}");
    assert_eq!(vus.load(SeqCst), 2);
}

#[test]
fn heure_falsifiee() {
    let (port, vus) = heure(1_798_600_000_000, true);
    let mut b = Banc::nouveau("heure_fausse", 1, port);
    b.demarrer();
    for _ in 0..5 { b.modem.evenement(loc::VEUT_HEURE, vec![]); }
    thread::sleep(Duration::from_millis(800));
    assert_eq!((b.modem.e().heures.len(), vus.load(SeqCst)), (0, 1), "rien d'injecté, une seule question");
}

#[test]
fn chaleur_localisation_et_reseau_coupes() {
    let s = serveur("bon", Box::new(|_, _| Some(ok(&fichier(2_000)))));
    let mut b = Banc::nouveau("chaud", s.port, 1);
    *b.chaleur.lock().unwrap() = "2".into();
    b.demarrer();
    let n = b.modem.e().messages.len();
    let rien = |b: &Banc, quoi: &str| { calme(); assert_eq!((b.modem.e().messages.len(), s.connexions.load(SeqCst)), (n, 0), "{quoi}"); };
    b.modem.veut_orbites(); b.modem.evenement(loc::VEUT_HEURE, vec![]);
    rien(&b, "trop chaud");
    b.dire("gpslock 1"); *b.chaleur.lock().unwrap() = "0".into(); b.modem.veut_orbites();
    rien(&b, "localisation coupée");
    b.dire("gpslock 0\0"); b.dire("xtraConfig\n0\n"); b.modem.veut_orbites();
    rien(&b, "aide coupée");
    b.dire(&format!("connection\n0\n{}0", "0:10\n".repeat(10))); b.dire("xtraConfig\n1\n"); b.modem.veut_orbites();
    rien(&b, "pas de réseau");
    b.dire(&format!("connection\n1\n{}0", "0:10\n".repeat(10)));
    attendre("tout est permis", || b.modem.e().fichiers.len() == 1);
    b.dire("updateXtraDataDeletion\n");
    attendre("effacement", || !b.orbites().exists());
}

#[test]
fn jamais_avec_l_original() {
    let mut b = Banc::nouveau("original", 1, 1);
    let original = UnixDatagram::bind(b.d.join("xtra")).unwrap();
    b.lancer();
    calme();
    assert_eq!(b.modem.e().vus, 0, "aucun message au modem");
    assert!(!b.d.join("data/etat").exists(), "rien d'écrit non plus");
    assert_eq!(b.arreter(), Fin::Arret);
    b.lancer();
    assert!(commandes::injecter(&b.reglages(), &fichier(100), &mut Vec::new()).is_err());
    assert_eq!(b.modem.e().vus, 0);
    drop(original);
    // l'original parti, la place est prise au bout de 5 s, sans relance
    let mut o = [0u8; 200];
    b.hal.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
    b.hal.recv(&mut o).unwrap();
    let m = b.modem.clone();
    attendre("abonnement", || !m.e().abonnements.is_empty());
    // l'original revient pendant que nous tournons
    std::fs::remove_file(b.d.join("xtra")).unwrap();
    let _original = UnixDatagram::bind(b.d.join("xtra")).unwrap();
    b.modem.veut_orbites();
    let (t, _) = b.marche.take().unwrap();
    assert_eq!(t.join().unwrap().unwrap(), Fin::PlacePrise);
    assert!(b.modem.e().fichiers.is_empty());
}

#[test]
fn relances_espacees() {
    let mut b = Banc::nouveau("relances", 1, 1);
    let r = b.reglages();
    std::fs::write(b.d.join("data/etat"), { let mut e = etat_garde(&r); e.fautes = 2; e.ecrire_texte() }).unwrap();
    b.lancer();
    calme();
    assert_eq!(b.modem.e().vus, 0, "troisième départ de suite : attend 30 s avant de toucher à quoi que ce soit");
    assert_eq!(b.arreter(), Fin::Arret);
    assert_eq!(etat_garde(&r).fautes, 3);
}

/// Quatre secondes au repos : le fil du programme n'est pas réveillé une seule fois.
#[test]
fn repos_sans_reveil() {
    let mut b = Banc::nouveau("repos", 1, 1);
    b.demarrer();
    calme();
    let tid = b.tid.load(SeqCst);
    let reveils = || std::fs::read_to_string(format!("/proc/self/task/{tid}/status")).unwrap().lines()
        .find_map(|l| l.strip_prefix("voluntary_ctxt_switches:").map(|v| v.trim().parse::<u64>().unwrap())).unwrap();
    let avant = reveils();
    thread::sleep(Duration::from_secs(4));
    assert_eq!(reveils(), avant);
}

/// Dossier interdit en écriture : sans compteur sur le disque, aucun téléchargement.
#[test]
fn sans_disque_pas_de_reseau() {
    use std::os::unix::fs::PermissionsExt;
    let s = serveur("bon", Box::new(|_, _| Some(ok(&fichier(2_000)))));
    let mut b = Banc::nouveau("disque", s.port, 0);
    b.demarrer();
    std::fs::set_permissions(b.d.join("data"), std::fs::Permissions::from_mode(0o500)).unwrap();
    for _ in 0..3 { b.modem.veut_orbites(); }
    calme();
    std::fs::set_permissions(b.d.join("data"), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(s.connexions.load(SeqCst), 0);
}

#[test]
fn ecoute_n_envoie_que_l_abonnement() {
    let b = Banc::nouveau("ecoute", 1, 1);
    let m = b.modem.clone();
    let t = thread::spawn(move || {
        attendre("abonnement", || !m.e().abonnements.is_empty());
        m.veut_orbites();
        m.evenement(loc::VEUT_HEURE, vec![]);
        m.evenement(loc::VEUT_ETAT, vec![(0x10, vec![1; 8]), (0x14, 208u16.to_le_bytes().into()), (0x15, 208u16.to_le_bytes().into())]);
        m.evenement(0x24, vec![(0x10, vec![0x55; 8])]); // position : le modem n'a pas à l'envoyer, et on ne la montre pas
        thread::sleep(Duration::from_millis(200));
        let mut e = m.e(); m.demenager(&mut e, 400);
    });
    let mut o = Vec::new();
    let jamais = Cloche::nouvelle().unwrap();
    commandes::ecouter(&b.reglages(), 0x1200_0000_0030, 1, jamais.fd(), &mut o).unwrap();
    t.join().unwrap();
    let o = String::from_utf8(o).unwrap();
    println!("{o}");
    let e = b.modem.e();
    assert!(e.messages.iter().all(|m| *m == loc::ABONNEMENT), "seulement des abonnements : {:?}", e.messages);
    assert_eq!(e.abonnements, [(116, 0x1200_0000_0030), (400, 0x1200_0000_0030)]);
    assert!(o.contains("0x29 veut des orbites drapeau=4 0x01[8]=0008020000040000"));
    assert!(o.contains("0x14[2]") && !o.contains("d000") && !o.contains("5555"), "pays et position masqués");
    // et le verrou est dans le type, pas seulement dans l'usage
    let mut m = Modem::nouveau(LienEssai::ouvrir(&b.d).unwrap(), true).unwrap();
    for message in [loc::ORBITES, loc::ORBITES_ANCIEN, loc::HEURE, loc::ETAT_AIDE, 0xA8] { assert_eq!(m.demander(message, vec![]), Err(Erreur::Interdit)); }
    assert_eq!(m.injecter(&fichier(100), 1024), Err(Erreur::Interdit));
}

#[test]
fn essai_et_injection_a_la_main() {
    let f = fichier(35_474);
    let mut o = Vec::new();
    commandes::essai(&f, 1024, &mut o).unwrap();
    let o = String::from_utf8(o).unwrap();
    let trames: Vec<Trame> = o.lines().map(|l| Trame::lire(&(0..l.len()).step_by(2).map(|i| u8::from_str_radix(&l[i..i + 2], 16).unwrap()).collect::<Vec<_>>()).unwrap()).collect();
    assert_eq!(trames.len(), 1 + 35);
    let recolle: Vec<u8> = trames[1..].iter().flat_map(|t| t.champ(4).unwrap()[2..].to_vec()).collect();
    assert_eq!(sha256(&recolle), sha256(&f));
    for mauvais in [vec![], fichier(133_121), vec![9; 100]] { assert!(commandes::essai(&mauvais, 1024, &mut Vec::new()).is_err()); }

    let b = Banc::nouveau("main", 1, 1);
    let mut o = Vec::new();
    commandes::injecter(&b.reglages(), &f, &mut o).unwrap();
    assert_eq!(b.modem.e().fichiers, [f.clone()]);
    println!("{}", String::from_utf8(o).unwrap());
    *b.chaleur.lock().unwrap() = "3".into();
    assert!(commandes::injecter(&b.reglages(), &f, &mut Vec::new()).is_err(), "trop chaud");
    *b.chaleur.lock().unwrap() = "".into();
    b.modem.e().defaut = (3, Defaut::Etat(1));
    assert!(commandes::injecter(&b.reglages(), &f, &mut Vec::new()).is_err());
}

/// Le vrai serveur, une fois, à la demande : ORBITES_REEL=dossier des racines d'Android.
#[test]
#[ignore]
fn vrai_serveur() {
    let racines = PathBuf::from(std::env::var("ORBITES_REEL").unwrap());
    let r = ares_orbites_lib::http::Reglages { racines, ..Default::default() };
    let c = ares_orbites_lib::http::Client::nouveau(r).unwrap();
    for fixe in [false, true] {
        let f = c.orbites(fixe, loc::ORBITES_MAX).unwrap();
        println!("fixe={fixe} anonyme={} {} octets, intervalle {:?}", f.anonyme, f.octets.len(), f.intervalle_s);
        assert_eq!(f.anonyme, !fixe);
    }
    let a = ares_orbites_lib::http::resoudre("time.xtracloud.net", 123).unwrap();
    let m = ares_orbites_lib::sntp::demander(&a, Duration::from_secs(5)).unwrap();
    let ici = HorlogeSysteme::nouvelle().lire();
    println!("heure : écart avec ce PC {} ms, incertitude {} ms", m.utc + ici.marche - m.marche - ici.reel, m.incertitude);
}
