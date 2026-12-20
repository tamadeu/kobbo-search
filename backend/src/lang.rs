//! Idioma da página detectado pelo próprio texto (whatlang), não só pela tag `lang`.
//!
//! Muitos sites declaram `lang="en"` por padrão do tema mesmo escrevendo em português (ou
//! não declaram nada). A tag só desempata quando o texto não dá certeza, e serve para manter a
//! região (pt-br / pt-pt) quando bate com o idioma detectado.
//!
//! No ranking, páginas em outro idioma valem um pouco menos (`FOREIGN_FACTOR`), a não ser que a
//! própria busca esteja em outro idioma ou peça um com `lang:`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, RwLock};

use tracing::warn;
use whatlang::{Detector, Lang};

/// Idiomas que o detector considera (os mais comuns na web); restringir reduz confusões
/// (português com galego, espanhol com catalão etc.).
const LANGS: [(Lang, &str); 12] = [
    (Lang::Por, "pt"),
    (Lang::Eng, "en"),
    (Lang::Spa, "es"),
    (Lang::Fra, "fr"),
    (Lang::Deu, "de"),
    (Lang::Ita, "it"),
    (Lang::Nld, "nl"),
    (Lang::Rus, "ru"),
    (Lang::Jpn, "ja"),
    (Lang::Cmn, "zh"),
    (Lang::Kor, "ko"),
    (Lang::Ara, "ar"),
];

/// Idioma principal do buscador.
pub const HOME_LANG: &str = "pt";
/// Multiplicador para página em outro idioma numa busca em português.
pub const FOREIGN_FACTOR: f32 = 0.8;
/// Trecho analisado: o começo do texto já basta e mantém o custo baixo.
const SAMPLE_CHARS: usize = 3000;
/// Abaixo disso o texto não dá certeza; fica a tag declarada.
const MIN_LETTERS: usize = 40;

static DETECTOR: LazyLock<Detector> =
    LazyLock::new(|| Detector::with_allowlist(LANGS.iter().map(|(l, _)| *l).collect()));

fn code_of(l: Lang) -> Option<&'static str> {
    LANGS.iter().find(|(x, _)| *x == l).map(|(_, c)| *c)
}

/// Idioma do texto, só quando o detector tem confiança.
pub fn detect_text(text: &str) -> Option<&'static str> {
    let sample: String = text.chars().take(SAMPLE_CHARS).collect();
    if sample.chars().filter(|c| c.is_alphabetic()).count() < MIN_LETTERS {
        return None;
    }
    let info = DETECTOR.detect(&sample)?;
    (info.is_reliable() || info.confidence() >= 0.6)
        .then(|| code_of(info.lang()))
        .flatten()
}

/// Parte principal de uma tag (`pt-BR` → `pt`).
pub fn base(tag: &str) -> &str {
    tag.split(['-', '_']).next().unwrap_or(tag)
}

/// Idioma da página: o detectado pelo texto; a tag declarada vale quando o texto não dá
/// certeza, e mantém a região quando concorda (`pt-br` continua `pt-br`).
pub fn detect(title: Option<&str>, text: &str, declared: Option<&str>) -> Option<String> {
    let sample = match title {
        Some(t) => format!("{t}. {text}"),
        None => text.to_owned(),
    };
    match (detect_text(&sample), declared) {
        (Some(code), Some(d)) if base(d) == code => Some(d.to_owned()),
        (Some(code), _) => Some(code.to_owned()),
        (None, d) => d.map(str::to_owned),
    }
}

/// Palavras curtas que entregam o idioma de uma busca (o detector estatístico erra muito em
/// textos de 3 a 6 palavras).
const PT_MARKERS: &[&str] = &[
    "de", "do", "da", "dos", "das", "para", "pra", "com", "como", "que", "no", "na", "nos", "nas",
    "em", "um", "uma", "o", "os", "as", "e", "é", "ou", "qual", "quanto", "quando", "onde", "por",
    "melhor", "melhores", "não", "sem", "seu", "sua", "mais",
];
const EN_MARKERS: &[&str] = &[
    "the", "to", "for", "of", "how", "what", "why", "where", "which", "is", "are", "on", "from",
    "with", "and", "best", "cheap", "near", "vs", "you", "your", "my",
];
const ES_MARKERS: &[&str] = &[
    "el", "los", "las", "del", "y", "precio", "cómo", "qué", "mejor",
];

/// A busca está claramente em outro idioma? Palavras-marcadoras primeiro; o detector só
/// decide quando tem certeza, em frases mais longas.
pub fn query_is_foreign(words: &[String]) -> bool {
    let lower: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    if lower.iter().any(|w| w.contains(['ã', 'õ', 'ç'])) {
        return false;
    }
    let count = |set: &[&str]| lower.iter().filter(|w| set.contains(&w.as_str())).count();
    let (pt, en, es) = (count(PT_MARKERS), count(EN_MARKERS), count(ES_MARKERS));
    if pt > 0 && pt >= en + es {
        return false;
    }
    if (en >= 1 || es >= 1) && lower.len() >= 3 {
        return true;
    }
    if lower.len() < 4 {
        return false;
    }
    DETECTOR
        .detect(&lower.join(" "))
        .filter(|i| i.is_reliable())
        .and_then(|i| code_of(i.lang()))
        .is_some_and(|c| c != HOME_LANG)
}

/// Multiplicador no ranking. `neutral` quando a busca já escolheu o idioma (filtro `lang:` ou
/// busca em outro idioma): aí ninguém perde nada.
pub fn rank_factor(page_lang: Option<&str>, neutral: bool) -> f32 {
    match page_lang {
        Some(l) if !neutral && !l.is_empty() && base(l) != HOME_LANG => FOREIGN_FACTOR,
        _ => 1.0,
    }
}

/// Idioma detectado por URL (inclui páginas indexadas antes desta versão, sem reindexar).
pub struct LangIndex {
    path: PathBuf,
    map: RwLock<HashMap<u64, u8>>,
    dirty: AtomicBool,
}

fn key(url: &str) -> u64 {
    xxhash_rust::xxh3::xxh3_64(url.as_bytes())
}

fn idx_of(code: &str) -> Option<u8> {
    let b = base(code);
    LANGS.iter().position(|(_, c)| *c == b).map(|i| i as u8)
}

impl LangIndex {
    pub fn load(path: PathBuf) -> Self {
        let mut map = HashMap::new();
        if let Ok(f) = std::fs::File::open(&path) {
            for line in BufReader::new(f).lines().map_while(Result::ok) {
                if let Some((k, c)) = line.split_once('\t') {
                    if let (Ok(k), Some(i)) = (k.parse(), idx_of(c)) {
                        map.insert(k, i);
                    }
                }
            }
        }
        Self {
            path,
            map: RwLock::new(map),
            dirty: AtomicBool::new(false),
        }
    }

    pub fn empty() -> Self {
        Self::load(PathBuf::new())
    }

    pub fn get(&self, url: &str) -> Option<&'static str> {
        let i = *self.map.read().unwrap().get(&key(url))?;
        LANGS.get(i as usize).map(|(_, c)| *c)
    }

    /// Grava o idioma (só os conhecidos; outro valor apaga a entrada).
    pub fn set(&self, url: &str, code: Option<&str>) {
        let mut m = self.map.write().unwrap();
        let changed = match code.and_then(idx_of) {
            Some(i) => m.insert(key(url), i) != Some(i),
            None => m.remove(&key(url)).is_some(),
        };
        if changed {
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    pub fn len(&self) -> usize {
        self.map.read().unwrap().len()
    }

    /// Páginas num idioma.
    pub fn get_count(&self, code: &str) -> usize {
        let Some(i) = idx_of(code) else { return 0 };
        self.map
            .read()
            .unwrap()
            .values()
            .filter(|v| **v == i)
            .count()
    }

    /// Páginas por idioma, do mais comum para o menos.
    pub fn counts(&self) -> Vec<(&'static str, usize)> {
        let mut n = [0usize; LANGS.len()];
        for i in self.map.read().unwrap().values() {
            if let Some(x) = n.get_mut(*i as usize) {
                *x += 1;
            }
        }
        let mut out: Vec<_> = LANGS
            .iter()
            .zip(n)
            .filter(|(_, n)| *n > 0)
            .map(|((_, c), n)| (*c, n))
            .collect();
        out.sort_by(|a, b| b.1.cmp(&a.1));
        out
    }

    pub fn save(&self) {
        if self.path.as_os_str().is_empty() || !self.dirty.swap(false, Ordering::Relaxed) {
            return;
        }
        let snapshot: Vec<(u64, u8)> = self
            .map
            .read()
            .unwrap()
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect();
        let tmp = self.path.with_extension("tsv.tmp");
        let res = (|| -> std::io::Result<()> {
            let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
            for (k, i) in snapshot {
                writeln!(f, "{k}\t{}", LANGS[i as usize].1)?;
            }
            f.flush()?;
            std::fs::rename(&tmp, &self.path)
        })();
        if let Err(e) = res {
            self.dirty.store(true, Ordering::Relaxed);
            warn!("gravando idiomas: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PT: &str = "O vinho tinto seco combina com carnes vermelhas grelhadas e queijos curados. \
        A temperatura ideal de serviço fica entre dezesseis e dezoito graus, e vale abrir a \
        garrafa alguns minutos antes para o vinho respirar.";
    const EN: &str = "Dry red wine pairs well with grilled red meat and aged cheeses. The ideal \
        serving temperature is between sixteen and eighteen degrees, and it is worth opening \
        the bottle a few minutes early so the wine can breathe.";
    const ES: &str = "El vino tinto seco combina con carnes rojas a la parrilla y quesos curados. \
        La temperatura ideal de servicio está entre dieciséis y dieciocho grados, y conviene \
        abrir la botella unos minutos antes para que el vino respire.";

    #[test]
    fn text_beats_wrong_tag() {
        // tema declara inglês, texto é português
        assert_eq!(detect(None, PT, Some("en-us")).as_deref(), Some("pt"));
        // tag concorda: mantém a região
        assert_eq!(detect(None, PT, Some("pt-br")).as_deref(), Some("pt-br"));
        assert_eq!(detect(None, EN, None).as_deref(), Some("en"));
        assert_eq!(detect(None, ES, Some("pt-br")).as_deref(), Some("es"));
    }

    #[test]
    fn short_text_keeps_tag() {
        assert_eq!(detect(None, "Olá", Some("pt-br")).as_deref(), Some("pt-br"));
        assert_eq!(detect(None, "ok", None), None);
    }

    #[test]
    fn query_and_factor() {
        let w = |s: &str| s.split(' ').map(str::to_owned).collect::<Vec<_>>();
        assert!(!query_is_foreign(&w("vinho tinto seco")));
        assert!(!query_is_foreign(&w("como instalar o docker no ubuntu")));
        assert!(query_is_foreign(&w(
            "how to install docker on ubuntu server"
        )));
        assert_eq!(rank_factor(Some("en"), false), FOREIGN_FACTOR);
        assert_eq!(rank_factor(Some("pt-br"), false), 1.0);
        assert_eq!(rank_factor(Some("en"), true), 1.0);
        assert_eq!(rank_factor(None, false), 1.0);
    }

    #[test]
    fn store_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("langs.tsv");
        let li = LangIndex::load(p.clone());
        li.set("https://a/", Some("pt-br"));
        li.set("https://b/", Some("en"));
        li.set("https://c/", Some("xx"));
        li.save();
        let li = LangIndex::load(p);
        assert_eq!(li.get("https://a/"), Some("pt"));
        assert_eq!(li.get("https://b/"), Some("en"));
        assert_eq!(li.get("https://c/"), None);
        assert_eq!(li.counts().len(), 2);
    }
}
