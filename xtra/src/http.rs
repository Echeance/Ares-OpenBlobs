// SPDX-License-Identifier: Apache-2.0
//! Un téléchargement HTTPS, borné en taille et en temps. rustls vérifie la chaîne, les dates et le nom d'hôte.
//! La demande est la même pour tout le monde : ni modèle, ni pays, ni version, ni identifiant.

use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Demande « sans information » prévue par Qualcomm, acceptée par le serveur le 30/12/2026.
pub const CHEMIN_ANONYME: &str = "/v1/?uc=0x3F&mcc=%2D&di=2700&mb=1&fc=%2D&fv=3%2E3&pua=A%2F%2D%2FQTI%2F%2D%2F%2D%2Funk%2FQCX3";
pub const CHEMIN_FIXE: &str = "/xtra3Mgrbej.bin";
const AGENT: &str = "A/-/QTI/-/-/-/QCX3/-/-/-/-/qti/-/-/-/5.5/-/NA/-/-";
const ENTETES_MAX: usize = 16_384;

#[derive(Clone)]
pub struct Reglages {
    pub hotes: Vec<String>,
    pub domaine: String,
    pub port: u16,
    pub racines: PathBuf,
    pub connexion: Duration,
    pub silence: Duration,
    pub total: Duration,
    /// Les essais PC dirigent les noms vers leur faux serveur.
    pub resoudre: fn(&str, u16) -> io::Result<Vec<SocketAddr>>,
}

pub fn resoudre(hote: &str, port: u16) -> io::Result<Vec<SocketAddr>> { Ok((hote, port).to_socket_addrs()?.collect()) }

impl Default for Reglages {
    fn default() -> Self {
        Self {
            hotes: (1..=3).map(|n| format!("path{n}.xtracloud.net")).collect(),
            domaine: ".xtracloud.net".into(),
            port: 443,
            racines: "/system/etc/security/cacerts".into(),
            connexion: Duration::from_secs(10),
            silence: Duration::from_secs(30),
            total: Duration::from_secs(60),
            resoudre,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Fichier { pub octets: Vec<u8>, pub intervalle_s: Option<u64>, pub anonyme: bool }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Echec {
    /// Réseau, TLS, délai, contenu : pause croissante.
    Passager(String),
    /// 429 ou 503 : attente demandée par le serveur, s'il en donne une.
    Attendre(Option<u64>),
    /// 4xx : inutile d'insister avant un jour.
    Refus(u16),
}

fn passager(quoi: &str, e: impl std::fmt::Display) -> Echec { Echec::Passager(format!("{quoi} : {e}")) }

pub fn racines(dossier: &Path) -> io::Result<RootCertStore> {
    let mut r = RootCertStore::empty();
    for f in std::fs::read_dir(dossier)?.flatten() {
        if let Ok(c) = std::fs::read(f.path()) {
            r.add_parsable_certificates(CertificateDer::pem_slice_iter(&c).flatten());
        }
    }
    if r.is_empty() { return Err(io::Error::new(io::ErrorKind::NotFound, "aucun certificat racine")); }
    Ok(r)
}

/// Prise dont chaque lecture et écriture respecte le silence permis et le temps total.
struct Bornee { prise: TcpStream, fin: Instant, silence: Duration }

impl Bornee {
    fn delai(&self) -> io::Result<Option<Duration>> {
        let reste = self.fin.saturating_duration_since(Instant::now());
        if reste.is_zero() { return Err(io::ErrorKind::TimedOut.into()); }
        Ok(Some(reste.min(self.silence)))
    }
}
impl Read for Bornee {
    fn read(&mut self, o: &mut [u8]) -> io::Result<usize> { self.prise.set_read_timeout(self.delai()?)?; self.prise.read(o) }
}
impl Write for Bornee {
    fn write(&mut self, o: &[u8]) -> io::Result<usize> { self.prise.set_write_timeout(self.delai()?)?; self.prise.write(o) }
    fn flush(&mut self) -> io::Result<()> { self.prise.flush() }
}

struct Reponse { code: u16, entetes: Vec<(String, String)>, debut: Vec<u8> }

impl Reponse {
    /// Rend `None` tant que les en-têtes ne sont pas complets.
    fn lire(o: &[u8]) -> Result<Option<Self>, &'static str> {
        let Some(n) = o.windows(4).position(|w| w == b"\r\n\r\n") else {
            return if o.len() > ENTETES_MAX { Err("en-têtes trop longs") } else { Ok(None) };
        };
        let t = std::str::from_utf8(&o[..n]).map_err(|_| "en-têtes illisibles")?;
        let mut l = t.split("\r\n");
        let premiere = l.next().unwrap_or_default();
        let code = premiere.strip_prefix("HTTP/1.1 ").or(premiere.strip_prefix("HTTP/1.0 "))
            .and_then(|r| r.get(..3)).and_then(|c| c.parse().ok()).ok_or("réponse HTTP illisible")?;
        let entetes = l.map(|x| x.split_once(':').map(|(a, b)| (a.to_ascii_lowercase(), b.trim().to_string())))
            .collect::<Option<_>>().ok_or("en-tête illisible")?;
        Ok(Some(Self { code, entetes, debut: o[n + 4..].to_vec() }))
    }
    fn entete(&self, nom: &str) -> Option<&str> { self.entetes.iter().find(|e| e.0 == nom).map(|e| e.1.as_str()) }
}

/// `2700|1455|...` : le premier nombre est l'intervalle conseillé, en minutes. Borné entre 6 et 120 h.
pub fn intervalle(v: &str) -> Option<u64> {
    let m: u64 = v.split('|').next()?.trim().parse().ok()?;
    Some(m.saturating_mul(60).clamp(6 * 3600, 120 * 3600))
}

pub struct Client { pub reglages: Reglages, tls: Arc<ClientConfig> }

impl Client {
    pub fn nouveau(reglages: Reglages) -> Result<Self, Echec> {
        let r = racines(&reglages.racines).map_err(|e| passager("certificats racines", e))?;
        let mut tls = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions().map_err(|e| passager("TLS", e))?
            .with_root_certificates(r).with_no_client_auth();
        // Aucune reprise de session : le serveur ne peut pas relier deux demandes par ce moyen.
        tls.resumption = rustls::client::Resumption::disabled();
        Ok(Self { reglages, tls: Arc::new(tls) })
    }

    fn connecter(&self, hote: &str, fin: Instant) -> Result<StreamOwned<ClientConnection, Bornee>, Echec> {
        let r = &self.reglages;
        let nom = ServerName::try_from(hote.to_string()).map_err(|e| passager("nom", e))?;
        let adresses = (r.resoudre)(hote, r.port).map_err(|e| passager("résolution", e))?;
        let mut derniere = passager("connexion", "aucune adresse");
        for a in adresses.iter().take(4) {
            let reste = fin.saturating_duration_since(Instant::now()).min(r.connexion);
            if reste.is_zero() { return Err(passager("connexion", "temps écoulé")); }
            match TcpStream::connect_timeout(a, reste) {
                Ok(prise) => {
                    let c = ClientConnection::new(self.tls.clone(), nom).map_err(|e| passager("TLS", e))?;
                    return Ok(StreamOwned::new(c, Bornee { prise, fin, silence: r.silence }));
                }
                Err(e) => derniere = passager("connexion", e),
            }
        }
        Err(derniere)
    }

    /// Une demande, redirections comprises (3 au plus, HTTPS et même domaine seulement).
    fn obtenir(&self, hote: &str, chemin: &str, max: usize, fin: Instant) -> Result<(Vec<u8>, Option<u64>), Echec> {
        let (mut hote, mut chemin) = (hote.to_string(), chemin.to_string());
        for _ in 0..=3 {
            let mut s = self.connecter(&hote, fin)?;
            write!(s, "GET {chemin} HTTP/1.1\r\nHost: {hote}\r\nUser-Agent: {AGENT}\r\nAccept: */*\r\nConnection: close\r\n\r\n")
                .and_then(|_| s.flush()).map_err(|e| passager("envoi", e))?;
            let mut o = Vec::new();
            let mut t = [0u8; 4096];
            let r = loop {
                if let Some(r) = Reponse::lire(&o).map_err(|e| passager("réponse", e))? { break r; }
                match s.read(&mut t) { Ok(0) => return Err(passager("réponse", "coupée")), Ok(n) => o.extend(&t[..n]), Err(e) => return Err(passager("lecture", e)) }
            };
            match r.code {
                200 => return corps(&mut s, r, max),
                301 | 302 | 303 | 307 | 308 => {
                    let l = r.entete("location").unwrap_or_default();
                    if l.starts_with('/') && !l.starts_with("//") { chemin = l.into(); }
                    else {
                        let (h, c) = l.strip_prefix("https://").map(|x| x.find('/').map_or((x, "/"), |i| x.split_at(i))).unwrap_or(("", ""));
                        if !h.ends_with(&self.reglages.domaine) || !h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
                            return Err(passager("redirection", "refusée"));
                        }
                        (hote, chemin) = (h.into(), c.into());
                    }
                    if !chemin.bytes().all(|b| b.is_ascii_graphic()) { return Err(passager("redirection", "refusée")); }
                }
                429 | 503 => return Err(Echec::Attendre(r.entete("retry-after").and_then(|v| v.parse().ok()))),
                c @ 400..=499 => return Err(Echec::Refus(c)),
                c => return Err(passager("code HTTP", c)),
            }
        }
        Err(passager("redirection", "trop nombreuses"))
    }

    /// Un essai : demande anonyme, et si le serveur la refuse, le fichier fixe, identique pour tous.
    pub fn orbites(&self, sans_anonyme: bool, max: usize) -> Result<Fichier, Echec> {
        let fin = Instant::now() + self.reglages.total;
        let n = crate::systeme::hasard::<1>()[0] as usize % self.reglages.hotes.len().max(1);
        let hote = self.reglages.hotes.get(n).ok_or_else(|| passager("réglages", "aucun serveur"))?;
        let verifie = |(octets, intervalle_s): (Vec<u8>, _), anonyme| {
            crate::loc::orbites_valides(&octets, max).map_err(|e| passager("contenu", e))?;
            Ok(Fichier { octets, intervalle_s, anonyme })
        };
        if !sans_anonyme {
            match self.obtenir(hote, CHEMIN_ANONYME, max, fin) { Err(Echec::Refus(_)) => {} r => return verifie(r?, true) }
        }
        verifie(self.obtenir(hote, CHEMIN_FIXE, max, fin)?, false)
    }
}

fn corps(s: &mut impl Read, r: Reponse, max: usize) -> Result<(Vec<u8>, Option<u64>), Echec> {
    // Sans longueur annoncée, une coupure ne se verrait pas : refusé (le vrai serveur l'annonce toujours).
    if r.entete("transfer-encoding").is_some() { return Err(passager("réponse", "longueur inconnue")); }
    let n: usize = r.entete("content-length").and_then(|v| v.parse().ok()).ok_or_else(|| passager("réponse", "longueur inconnue"))?;
    if n > max { return Err(passager("contenu", "trop gros")); }
    let mut o = r.debut.clone();
    if o.len() > n { return Err(passager("contenu", "plus long qu'annoncé")); }
    let deja = o.len();
    o.resize(n, 0);
    s.read_exact(&mut o[deja..]).map_err(|e| passager("lecture", e))?;
    Ok((o, r.entete("x-amz-meta-xtra-di").and_then(intervalle)))
}

#[cfg(test)]
mod essais {
    use super::*;
    #[test]
    fn intervalles() {
        assert_eq!(intervalle("2700|1455|65535|720|43200"), Some(162_000));
        assert_eq!(intervalle("1"), Some(6 * 3600));
        assert_eq!(intervalle("99999999999999999"), Some(120 * 3600));
        for v in ["", "|3", "x", "-5"] { assert_eq!(intervalle(v), None); }
    }
    #[test]
    fn entetes() {
        assert!(Reponse::lire(b"HTTP/1.1 200 OK\r\nA: b").unwrap().is_none());
        let r = Reponse::lire(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nab").unwrap().unwrap();
        assert_eq!((r.code, r.entete("content-length"), &r.debut[..]), (200, Some("3"), &b"ab"[..]));
        for o in [&b"HTTP/2 200\r\n\r\n"[..], b"HTTP/1.1 abc\r\n\r\n", b"HTTP/1.1 200\r\nsans deux points\r\n\r\n", b"HTTP/1.1 200\r\n\xff: a\r\n\r\n", b"\r\n\r\n"] {
            assert!(Reponse::lire(o).is_err());
        }
        assert!(Reponse::lire(&vec![b'a'; ENTETES_MAX + 1]).is_err());
    }
}
