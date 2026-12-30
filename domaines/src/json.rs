// SPDX-License-Identifier: Apache-2.0
//! Lecture de JSON, juste ce qu'il faut pour les fichiers .jsn du micrologiciel. Refuse tout ce qui dépasse.

#[derive(Debug, Clone, PartialEq)]
pub enum Json { Objet(Vec<(String, Json)>), Liste(Vec<Json>), Texte(String), Entier(i64), Autre }

impl Json {
    pub fn champ(&self, nom: &str) -> Option<&Json> {
        match self { Json::Objet(v) => v.iter().find(|(k, _)| k == nom).map(|(_, j)| j), _ => None }
    }
    pub fn texte(&self) -> Option<&str> { if let Json::Texte(t) = self { Some(t) } else { None } }
    pub fn entier(&self) -> Option<i64> { if let Json::Entier(n) = self { Some(*n) } else { None } }
    pub fn liste(&self) -> Option<&[Json]> { if let Json::Liste(l) = self { Some(l) } else { None } }
}

struct Lecteur<'a> { o: &'a [u8], i: usize }

pub fn lire(o: &[u8]) -> Option<Json> {
    let mut l = Lecteur { o, i: 0 };
    let j = l.valeur(0)?;
    l.blancs();
    (l.i == o.len()).then_some(j)
}

impl Lecteur<'_> {
    fn blancs(&mut self) { while self.o.get(self.i).is_some_and(|c| b" \t\r\n".contains(c)) { self.i += 1; } }
    fn prend(&mut self, c: u8) -> Option<()> {
        self.blancs();
        (self.o.get(self.i) == Some(&c)).then(|| self.i += 1)
    }
    fn valeur(&mut self, profondeur: u32) -> Option<Json> {
        if profondeur > 8 { return None; }
        self.blancs();
        match *self.o.get(self.i)? {
            b'{' => {
                self.i += 1;
                let mut v = Vec::new();
                if self.prend(b'}').is_some() { return Some(Json::Objet(v)); }
                loop {
                    self.blancs();
                    let k = self.chaine()?;
                    self.prend(b':')?;
                    v.push((k, self.valeur(profondeur + 1)?));
                    if self.prend(b',').is_none() { self.prend(b'}')?; return Some(Json::Objet(v)); }
                }
            }
            b'[' => {
                self.i += 1;
                let mut v = Vec::new();
                if self.prend(b']').is_some() { return Some(Json::Liste(v)); }
                loop {
                    v.push(self.valeur(profondeur + 1)?);
                    if self.prend(b',').is_none() { self.prend(b']')?; return Some(Json::Liste(v)); }
                }
            }
            b'"' => self.chaine().map(Json::Texte),
            _ => {
                let d = self.i;
                while self.o.get(self.i).is_some_and(|c| c.is_ascii_alphanumeric() || b"+-.".contains(c)) { self.i += 1; }
                let m = std::str::from_utf8(&self.o[d..self.i]).ok()?;
                if let Ok(n) = m.parse::<i64>() { return Some(Json::Entier(n)); }
                (["true", "false", "null"].contains(&m) || m.parse::<f64>().is_ok()).then_some(Json::Autre)
            }
        }
    }
    fn chaine(&mut self) -> Option<String> {
        self.prend(b'"')?;
        let mut t = Vec::new();
        loop {
            let c = *self.o.get(self.i)?;
            self.i += 1;
            match c {
                b'"' => return String::from_utf8(t).ok(),
                b'\\' => {
                    let e = *self.o.get(self.i)?;
                    self.i += 1;
                    t.push(match e { b'"' | b'\\' | b'/' => e, b'n' => b'\n', b't' => b'\t', b'r' => b'\r', _ => return None });
                }
                0..=31 => return None,
                _ => t.push(c),
            }
        }
    }
}
