// SPDX-License-Identifier: Apache-2.0
//! Quel domaine protégé (modem, audio, capteurs, charge) rend quel service, et la seule question de ce protocole.
//! Protocole public : kernel Linux, drivers/soc/qcom/pdr_internal.h (« service registry locator »).

use crate::json::{lire, Json};

pub const SERVICE: u32 = 64;
/// Version 1, instance 1.
pub const INSTANCE: u32 = 0x101;
const DEMANDE: u8 = 0;
const REPONSE: u8 = 2;
const LISTE_DOMAINES: u16 = 0x21;
/// Bornes du protocole.
const NOM_MAX: usize = 64;
const PAR_REPONSE: usize = 32;

const MAL_FORMEE: u16 = 1;
const INCONNUE: u16 = 71;
/// Refus relevés sur pd-mapper : nom vide, début au-delà de la liste, nom trop long.
const NOM_VIDE: u16 = 0x11;
const DEBUT_TROP_GRAND: u16 = 0x2e;
const NOM_TROP_LONG: u16 = 0x3a;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Domaine { pub service: String, pub nom: String, pub instance: u32, pub donnee: Option<u32> }

/// Un fichier .jsn : un domaine et les services qu'il rend. Rien si le fichier est abîmé.
pub fn du_fichier(o: &[u8]) -> Option<Vec<Domaine>> {
    let j = lire(o)?;
    let d = j.champ("sr_domain")?;
    let t = |j: &Json, k| j.champ(k).and_then(|v| v.texte()).filter(|t| !t.is_empty()).map(str::to_owned);
    let nom = format!("{}/{}/{}", t(d, "soc")?, t(d, "domain")?, t(d, "subdomain")?);
    let instance = u32::try_from(d.champ("qmi_instance_id")?.entier()?).ok()?;
    if nom.len() > NOM_MAX { return None; }
    j.champ("sr_service")?.liste()?.iter().map(|s| {
        let service = format!("{}/{}", t(s, "provider")?, t(s, "service")?);
        let valide = s.champ("service_data_valid").and_then(Json::entier).unwrap_or(0) != 0;
        let donnee = s.champ("service_data").and_then(Json::entier).and_then(|v| u32::try_from(v).ok()).filter(|_| valide);
        (service.len() <= NOM_MAX).then(|| Domaine { service, nom: nom.clone(), instance, donnee })
    }).collect()
}

fn tlv(o: &mut Vec<u8>, t: u8, v: &[u8]) {
    o.push(t);
    o.extend((v.len() as u16).to_le_bytes());
    o.extend(v);
}

fn message(genre: u8, numero: u16, id: u16, corps: &[u8]) -> Vec<u8> {
    let mut o = vec![genre];
    for v in [numero, id, corps.len() as u16] { o.extend(v.to_le_bytes()); }
    o.extend(corps);
    o
}

/// Question d'un client, pour les essais.
pub fn question(numero: u16, service: &str, debut: Option<u32>) -> Vec<u8> {
    let mut c = Vec::new();
    tlv(&mut c, 1, service.as_bytes());
    if let Some(d) = debut { tlv(&mut c, 0x10, &d.to_le_bytes()); }
    message(DEMANDE, numero, LISTE_DOMAINES, &c)
}

/// (service, début) d'une question bien formée, sinon le refus à rendre.
fn lire_question(c: &[u8]) -> Result<(&str, u32), u16> {
    let (service, debut) = champs(c).ok_or(MAL_FORMEE)?;
    if service.len() > NOM_MAX { return Err(NOM_TROP_LONG); }
    Ok((std::str::from_utf8(service).map_err(|_| MAL_FORMEE)?.trim_end_matches('\0'), debut))
}

fn champs(mut c: &[u8]) -> Option<(&[u8], u32)> {
    let (mut service, mut debut) = (None, 0);
    while !c.is_empty() {
        let n = u16::from_le_bytes([*c.get(1)?, *c.get(2)?]) as usize;
        let v = c.get(3..3 + n)?;
        match c[0] {
            1 => service = Some(v),
            0x10 => debut = u32::from_le_bytes(v.try_into().ok()?),
            _ => {}
        }
        c = &c[3 + n..];
    }
    Some((service?, debut))
}

/// La réponse à un message reçu, ou rien s'il ne s'agit pas d'une demande.
pub fn repondre(base: &[Domaine], o: &[u8]) -> Option<Vec<u8>> {
    if o.len() < 7 || o[0] != DEMANDE { return None; }
    let m = |i: usize| u16::from_le_bytes([o[i], o[i + 1]]);
    let (numero, id, n) = (m(1), m(3), m(5) as usize);
    let refus = |e: u16| { let mut c = Vec::new(); tlv(&mut c, 2, &[1, 0, e as u8, (e >> 8) as u8]); Some(message(REPONSE, numero, id, &c)) };
    if id != LISTE_DOMAINES { return refus(INCONNUE); }
    let (service, debut) = match o.get(7..7 + n).ok_or(MAL_FORMEE).and_then(lire_question) { Ok(q) => q, Err(e) => return refus(e) };
    let mut tous: Vec<&Domaine> = base.iter().filter(|d| d.service == service).collect();
    // Comme pd-mapper : le début se compte à partir de 1 (0 et 1 : toute la liste) ; ces deux refus gardent une liste vide.
    let erreur = if service.is_empty() { NOM_VIDE } else if !tous.is_empty() && debut as usize > tous.len() { DEBUT_TROP_GRAND } else { 0 };
    if erreur != 0 { tous.clear(); }
    let page = tous.get((debut as usize).saturating_sub(1)..).unwrap_or(&[]);
    let page = &page[..page.len().min(PAR_REPONSE)];
    let mut l = vec![page.len() as u8];
    for d in page {
        l.push(d.nom.len() as u8);
        l.extend(d.nom.as_bytes());
        l.extend(d.instance.to_le_bytes());
        l.push(d.donnee.is_some() as u8);
        l.extend(d.donnee.unwrap_or(0).to_le_bytes());
    }
    let mut c = Vec::new();
    tlv(&mut c, 2, &[(erreur != 0) as u8, 0, erreur as u8, (erreur >> 8) as u8]);
    tlv(&mut c, 0x10, &(tous.len() as u16).to_le_bytes());
    tlv(&mut c, 0x11, &1u16.to_le_bytes());
    tlv(&mut c, 0x12, &l);
    Some(message(REPONSE, numero, id, &c))
}

#[cfg(test)]
mod essais {
    use super::*;
    const AUDIO: &str = r#"{ "sr_version": {"major": 1}, "sr_domain": {"soc":"msm","domain":"adsp","subdomain":"audio_pd","qmi_instance_id":74},
        "sr_service":[{"provider":"tms","service":"servreg","service_data_valid":0,"service_data":0,"dcomment":"a.b"},
                      {"provider":"avs","service":"audio","service_data_valid":1,"service_data":9}]}"#;

    #[test]
    fn fichier() {
        let d = du_fichier(AUDIO.as_bytes()).unwrap();
        assert_eq!(d.len(), 2);
        assert_eq!(d[1], Domaine { service: "avs/audio".into(), nom: "msm/adsp/audio_pd".into(), instance: 74, donnee: Some(9) });
        assert_eq!(d[0].donnee, None);
    }
    #[test]
    fn fichiers_abimes() {
        for i in 0..AUDIO.trim_end().len() { assert_eq!(du_fichier(&AUDIO.as_bytes()[..i]), None, "coupé à {i}"); }
        for m in ["", "{}", "[]", "{\"sr_domain\":{}}", &AUDIO.replace("74", "-1"), &AUDIO.replace("74", "99999999999"),
                  &AUDIO.replace("adsp", &"x".repeat(80)), &AUDIO.replace("\"msm\"", "\"\""), &AUDIO.replace("\"msm\"", "3"),
                  &"[".repeat(50_000), &format!("{AUDIO}x")] { assert_eq!(du_fichier(m.as_bytes()), None, "{:.40}", m); }
    }
    #[test]
    fn dialogue() {
        let base = du_fichier(AUDIO.as_bytes()).unwrap();
        let r = repondre(&base, &question(0x1234, "avs/audio", Some(0))).unwrap();
        assert_eq!(r[..7], [2, 0x34, 0x12, 0x21, 0, (r.len() - 7) as u8, 0]);
        assert_eq!(r[7..14], [2, 4, 0, 0, 0, 0, 0]);
        assert_eq!(r[14..24], [0x10, 2, 0, 1, 0, 0x11, 2, 0, 1, 0]);
        let mut l = vec![0x12, 28, 0, 1, 17];
        l.extend(b"msm/adsp/audio_pd"); l.extend([74, 0, 0, 0, 1, 9, 0, 0, 0]);
        assert_eq!(r[24..], l);
        assert_eq!(repondre(&base, &question(0x1234, "avs/audio", Some(1))).unwrap(), r, "0 et 1 : même réponse");
        // Octets relevés sur pd-mapper : inconnu (même avec un début), début au-delà, nom vide.
        let vide = |e: u8| vec![2, 1, 0, 0x21, 0, 0x15, 0, 2, 4, 0, (e != 0) as u8, 0, e, 0, 0x10, 2, 0, 0, 0, 0x11, 2, 0, 1, 0, 0x12, 1, 0, 0];
        for (s, d, e) in [("rien/ici", 0, 0), ("rien/ici", 3, 0), ("avs/audio", 2, 0x2e), ("avs/audio", u32::MAX, 0x2e), ("", 0, 0x11)] {
            assert_eq!(repondre(&base, &question(1, s, Some(d))).unwrap(), vide(e), "{s} {d}");
        }
        assert_eq!(repondre(&base, &question(1, &"x".repeat(64), None)).unwrap(), vide(0));
        assert_eq!(repondre(&base, &question(1, &"x".repeat(65), None)).unwrap(), [2, 1, 0, 0x21, 0, 7, 0, 2, 4, 0, 1, 0, 0x3a, 0]);
    }
    #[test]
    fn demandes_abimees() {
        let base = du_fichier(AUDIO.as_bytes()).unwrap();
        let q = question(1, "avs/audio", Some(0));
        for i in 0..7 { assert_eq!(repondre(&base, &q[..i]), None); }
        for i in 7..q.len() { assert_eq!(repondre(&base, &q[..i]).unwrap()[10], 1, "coupée à {i} : refus"); }
        assert_eq!(repondre(&base, &question(1, &"x".repeat(65), None)).unwrap()[10], 1);
        let mut autre = q.clone(); autre[3] = 0x22;
        assert_eq!(repondre(&base, &autre).unwrap()[10..14], [1, 0, 71, 0]);
        for g in [1, 2, 4, 255] { let mut m = q.clone(); m[0] = g; assert_eq!(repondre(&base, &m), None); }
        // hasard : jamais de panique
        let mut x = 7u32;
        for _ in 0..200_000 {
            let mut m = q.clone();
            for _ in 0..3 { x = x.wrapping_mul(1_103_515_245).wrapping_add(12345); let i = (x >> 8) as usize % m.len(); m[i] = (x >> 16) as u8; }
            let _ = repondre(&base, &m);
        }
    }
    #[test]
    fn trente_deux_par_reponse() {
        let base: Vec<Domaine> = (0..40).map(|i| Domaine { service: "a/b".into(), nom: format!("m/d/{i}"), instance: i, donnee: None }).collect();
        let n = |d| { let r = repondre(&base, &question(1, "a/b", Some(d))).unwrap(); (r[17], r[27]) };
        assert_eq!((n(0), n(1), n(33), n(40)), ((40, 32), (40, 32), (40, 8), (40, 1)));
    }
}
