//! Data de publicação das páginas: extração do HTML/URL e índice lateral em memória.
//!
//! O índice (`$DATA_DIR/pubdates.tsv`, `chave\tunix`) fica fora do Tantivy para não exigir
//! reconstruir o índice de busca: ~12 bytes por página com data. A busca consulta só os
//! candidatos de cada consulta.

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use scraper::{Html, Selector};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, RwLock};
use tracing::warn;
use url::Url;

/// Metadados que trazem a data de publicação, do mais confiável para o menos.
const META_KEYS: &[&str] = &[
    "article:published_time",
    "datepublished",
    "og:published_time",
    "published_time",
    "article.published",
    "parsely-pub-date",
    "sailthru.date",
    "publish-date",
    "publishdate",
    "pubdate",
    "dc.date.issued",
    "dcterms.issued",
    "dc.date",
    "date",
];

static SEL_META_ANY: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("meta[content]").unwrap());
static SEL_JSONLD: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse(r#"script[type="application/ld+json"]"#).unwrap());
static SEL_TIME: LazyLock<Selector> = LazyLock::new(|| Selector::parse("time[datetime]").unwrap());
static RE_JSONLD: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#""datePublished"\s*:\s*"([^"]{8,40})""#).unwrap());
static RE_URL: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"(?:^|[/_-])((?:19|20)\d{2})[/_-]?(0[1-9]|1[0-2])[/_-]?(0[1-9]|[12]\d|3[01])(?:[/_.-]|$)",
    )
    .unwrap()
});

/// Data de publicação (unix, segundos), se a página informar uma plausível.
pub fn extract(doc: &Html, url: &Url) -> Option<i64> {
    // 1. metadados
    let mut best: Option<(usize, i64)> = None;
    for m in doc.select(&SEL_META_ANY) {
        let e = m.value();
        let key = e
            .attr("property")
            .or_else(|| e.attr("name"))
            .or_else(|| e.attr("itemprop"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        if let Some(rank) = META_KEYS.iter().position(|k| *k == key) {
            if best.is_none_or(|(r, _)| rank < r) {
                if let Some(t) = parse_date(e.attr("content").unwrap_or_default()) {
                    best = Some((rank, t));
                }
            }
        }
    }
    if let Some((_, t)) = best {
        return Some(t);
    }
    // 2. JSON-LD
    for s in doc.select(&SEL_JSONLD) {
        let txt: String = s.text().collect();
        if let Some(t) = RE_JSONLD.captures(&txt).and_then(|c| parse_date(&c[1])) {
            return Some(t);
        }
    }
    // 3. <time datetime> marcado como publicação
    for t in doc.select(&SEL_TIME) {
        let e = t.value();
        let marked = e
            .attr("itemprop")
            .is_some_and(|v| v.eq_ignore_ascii_case("datePublished"))
            || e.attr("pubdate").is_some()
            || e.attr("class").is_some_and(|c| {
                let c = c.to_ascii_lowercase();
                c.contains("publi") || c.contains("posted") || c.contains("entry-date")
            });
        if marked {
            if let Some(ts) = parse_date(e.attr("datetime").unwrap_or_default()) {
                return Some(ts);
            }
        }
    }
    // 4. data no caminho da URL
    from_url(url)
}

/// `/2026/03/15/...`, `/20260315-...`, `-2026-03-15.html`.
pub fn from_url(url: &Url) -> Option<i64> {
    let c = RE_URL.captures(url.path())?;
    let d = NaiveDate::from_ymd_opt(c[1].parse().ok()?, c[2].parse().ok()?, c[3].parse().ok()?)?;
    plausible(Utc.from_utc_datetime(&d.and_hms_opt(12, 0, 0)?).timestamp())
}

/// RFC 3339, ISO sem fuso, `AAAA-MM-DD`, `AAAA-MM-DD HH:MM[:SS]` e `DD/MM/AAAA`.
pub fn parse_date(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 8 {
        return None;
    }
    if let Ok(d) = DateTime::parse_from_rfc3339(s) {
        return plausible(d.timestamp());
    }
    // "+0000" sem dois-pontos
    if let Ok(d) = DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%z") {
        return plausible(d.timestamp());
    }
    for f in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(d) = NaiveDateTime::parse_from_str(s, f) {
            return plausible(Utc.from_utc_datetime(&d).timestamp());
        }
    }
    let day = s.get(..10).unwrap_or(s);
    for f in ["%Y-%m-%d", "%d/%m/%Y", "%Y/%m/%d"] {
        if let Ok(d) = NaiveDate::parse_from_str(day, f) {
            return plausible(Utc.from_utc_datetime(&d.and_hms_opt(12, 0, 0)?).timestamp());
        }
    }
    None
}

/// Descarta datas impossíveis (antes da web brasileira ou no futuro).
fn plausible(t: i64) -> Option<i64> {
    let min = 788_918_400; // 1995-01-01
    let max = Utc::now().timestamp() + 2 * 86_400;
    (min..=max).contains(&t).then_some(t)
}

// ---------------- índice lateral ----------------

pub struct PubDates {
    path: PathBuf,
    map: RwLock<HashMap<u64, i64>>,
    dirty: AtomicBool,
}

fn key(url: &str) -> u64 {
    xxhash_rust::xxh3::xxh3_64(url.as_bytes())
}

impl PubDates {
    pub fn load(path: PathBuf) -> Self {
        let mut map = HashMap::new();
        if let Ok(f) = std::fs::File::open(&path) {
            for line in BufReader::new(f).lines().map_while(Result::ok) {
                if let Some((k, t)) = line.split_once('\t') {
                    if let (Ok(k), Ok(t)) = (k.parse(), t.parse()) {
                        map.insert(k, t);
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
        Self {
            path: PathBuf::new(),
            map: RwLock::new(HashMap::new()),
            dirty: AtomicBool::new(false),
        }
    }

    pub fn get(&self, url: &str) -> Option<i64> {
        self.map.read().unwrap().get(&key(url)).copied()
    }

    pub fn set(&self, url: &str, t: Option<i64>) {
        let k = key(url);
        let mut m = self.map.write().unwrap();
        let changed = match t {
            Some(t) => m.insert(k, t) != Some(t),
            None => m.remove(&k).is_some(),
        };
        if changed {
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    pub fn len(&self) -> usize {
        self.map.read().unwrap().len()
    }

    pub fn save(&self) {
        if self.path.as_os_str().is_empty() || !self.dirty.swap(false, Ordering::Relaxed) {
            return;
        }
        let snapshot: Vec<(u64, i64)> = self
            .map
            .read()
            .unwrap()
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect();
        let tmp = self.path.with_extension("tsv.tmp");
        let res = (|| -> std::io::Result<()> {
            let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
            for (k, t) in snapshot {
                writeln!(f, "{k}\t{t}")?;
            }
            f.flush()?;
            std::fs::rename(&tmp, &self.path)
        })();
        if let Err(e) = res {
            self.dirty.store(true, Ordering::Relaxed);
            warn!("gravando datas de publicação: {e}");
        }
    }
}

// ---------------- busca ----------------

/// Filtro de data dos resultados.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Recency {
    Day,
    Week,
    Month,
    Year,
}

impl Recency {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "d" | "dia" | "24h" => Some(Self::Day),
            "s" | "w" | "semana" => Some(Self::Week),
            "m" | "mes" | "mês" => Some(Self::Month),
            "a" | "y" | "ano" => Some(Self::Year),
            _ => None,
        }
    }

    pub fn secs(self) -> i64 {
        match self {
            Self::Day => 86_400,
            Self::Week => 7 * 86_400,
            Self::Month => 31 * 86_400,
            Self::Year => 366 * 86_400,
        }
    }
}

/// Palavras que indicam que a pessoa quer o que é recente.
const NEWS_WORDS: &[&str] = &[
    "noticia",
    "noticias",
    "hoje",
    "ontem",
    "agora",
    "ultimas",
    "ultima",
    "ultimo",
    "ultimos",
    "aovivo",
    "vivo",
    "atualizado",
    "atualizacao",
    "recente",
    "recentes",
    "semana",
];

/// Marcadores de intenção que não precisam estar no texto ("notícias chuva curitiba" deve
/// achar a matéria sobre a chuva, que não diz "notícias").
const NEWS_MARKERS: &[&str] = &[
    "noticia", "noticias", "hoje", "ontem", "ultimas", "ultima", "ultimo", "ultimos",
];

/// Tira os marcadores de notícia da busca; `None` se não houver ou se só sobrariam eles.
pub fn strip_news_markers(raw: &str) -> Option<String> {
    if raw.contains('"') {
        return None;
    }
    let kept: Vec<&str> = raw
        .split_whitespace()
        .filter(|w| !NEWS_MARKERS.contains(&crate::vocab::fold(w).as_str()))
        .collect();
    let n = raw.split_whitespace().count();
    (kept.len() < n && !kept.is_empty()).then(|| kept.join(" "))
}

/// A busca pede notícia/atualidade? (palavra de notícia ou o ano corrente)
pub fn news_intent(words: &[String]) -> bool {
    let year = Utc::now().format("%Y").to_string();
    words.iter().any(|w| {
        let f = crate::vocab::fold(w);
        NEWS_WORDS.contains(&f.as_str()) || f == year
    })
}

/// Reforço de frescor para buscas de notícia: até 1,6× no dia, metade em ~4 dias.
pub fn freshness_boost(published: Option<i64>, now: i64) -> f32 {
    match published {
        Some(t) => {
            let days = ((now - t).max(0) as f32) / 86_400.0;
            1.0 + 0.6 * (-days / 5.0).exp()
        }
        None => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(s: &str) -> i64 {
        DateTime::parse_from_rfc3339(s).unwrap().timestamp()
    }

    #[test]
    fn parses_common_formats() {
        assert_eq!(
            parse_date("2025-03-15T10:20:30-03:00"),
            Some(ts("2025-03-15T13:20:30Z"))
        );
        assert_eq!(
            parse_date("2025-03-15T10:20:30+0000"),
            Some(ts("2025-03-15T10:20:30Z"))
        );
        assert_eq!(
            parse_date("2025-03-15T10:20:30"),
            Some(ts("2025-03-15T10:20:30Z"))
        );
        assert_eq!(
            parse_date("2025-03-15 10:20"),
            Some(ts("2025-03-15T10:20:00Z"))
        );
        assert_eq!(parse_date("2025-03-15"), Some(ts("2025-03-15T12:00:00Z")));
        assert_eq!(parse_date("15/03/2025"), Some(ts("2025-03-15T12:00:00Z")));
        assert_eq!(parse_date("1980-01-01"), None, "antes de 1995");
        assert_eq!(parse_date("2999-01-01"), None, "futuro");
        assert_eq!(parse_date("ontem"), None);
    }

    #[test]
    fn extracts_in_order_of_trust() {
        let u = Url::parse("https://g1.globo.com/pr/noticia/2025/01/02/x.ghtml").unwrap();
        let meta = Html::parse_document(
            r#"<meta name="date" content="2025-02-01"><meta property="article:published_time" content="2025-03-15T10:00:00Z">"#,
        );
        assert_eq!(
            extract(&meta, &u),
            Some(ts("2025-03-15T10:00:00Z")),
            "meta de artigo ganha de 'date'"
        );
        let ld = Html::parse_document(
            r#"<script type="application/ld+json">{"@type":"NewsArticle","datePublished": "2025-04-01T08:00:00-03:00"}</script>"#,
        );
        assert_eq!(extract(&ld, &u), Some(ts("2025-04-01T11:00:00Z")));
        let time = Html::parse_document(
            r#"<time datetime="2025-05-05" itemprop="datePublished">5 mai</time>"#,
        );
        assert_eq!(extract(&time, &u), Some(ts("2025-05-05T12:00:00Z")));
        let none = Html::parse_document("<p>sem data</p>");
        assert_eq!(
            extract(&none, &u),
            Some(ts("2025-01-02T12:00:00Z")),
            "cai na data da URL"
        );
        let plain = Url::parse("https://site.com.br/sobre").unwrap();
        assert_eq!(extract(&none, &plain), None);
    }

    #[test]
    fn dates_in_urls() {
        let d = |p: &str| from_url(&Url::parse(&format!("https://s.com.br{p}")).unwrap());
        assert!(d("/2025/03/15/noticia.html").is_some());
        assert!(d("/noticias/20250315-chuva-em-curitiba").is_some());
        assert!(d("/blog/post-2025-03-15.html").is_some());
        assert_eq!(d("/produto/12345678"), None);
        assert_eq!(d("/2025/13/40/x"), None);
    }

    #[test]
    fn store_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("pubdates.tsv");
        let s = PubDates::load(p.clone());
        s.set("https://a/1", Some(100));
        s.set("https://a/2", Some(200));
        s.set("https://a/2", None);
        s.save();
        let s = PubDates::load(p);
        assert_eq!(s.get("https://a/1"), Some(100));
        assert_eq!(s.get("https://a/2"), None);
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn intent_and_boost() {
        assert!(news_intent(&["notícias".into(), "curitiba".into()]));
        assert!(news_intent(&[Utc::now().format("%Y").to_string()]));
        assert!(!news_intent(&["receita".into(), "bolo".into()]));
        let now = 1_000_000_000;
        assert!(freshness_boost(Some(now), now) > 1.55);
        assert!(freshness_boost(Some(now - 30 * 86_400), now) < 1.01);
        assert_eq!(freshness_boost(None, now), 1.0);
        assert_eq!(Recency::parse("s"), Some(Recency::Week));
        assert_eq!(
            strip_news_markers("notícias chuva curitiba").as_deref(),
            Some("chuva curitiba")
        );
        assert_eq!(strip_news_markers("notícias"), None);
        assert_eq!(strip_news_markers("receita de bolo"), None);
        assert_eq!(strip_news_markers("\"notícias de hoje\""), None);
    }
}
