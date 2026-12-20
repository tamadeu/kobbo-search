//! Sinal de qualidade da página: nota de 0 a 1 calculada ao indexar, usada no ranking.
//!
//! Rebaixa conteúdo fino, página que é quase só moldura (menu/rodapé), excesso de anúncios,
//! repetição de palavra-chave e página sem título. Fica num índice lateral
//! (`$DATA_DIR/quality.tsv`, `chave\tnota*100`), sem reconstruir o índice de busca.

use scraper::{Html, Selector};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, RwLock};
use tracing::warn;

/// Redes de anúncio (src de script/iframe) e marcas de espaço de anúncio.
const AD_HOSTS: &[&str] = &[
    "googlesyndication.com",
    "doubleclick.net",
    "googletagservices.com",
    "adservice.google",
    "amazon-adsystem.com",
    "taboola.com",
    "outbrain.com",
    "criteo.",
    "adnxs.com",
    "pubmatic.com",
    "rubiconproject.com",
    "media.net",
    "mgid.com",
    "revcontent.com",
    "smartadserver.com",
    "teads.tv",
];

static SEL_AD_SRC: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("script[src], iframe[src]").unwrap());
static SEL_AD_SLOT: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("ins.adsbygoogle, [id^=div-gpt-ad], [data-ad-slot], [data-ad-unit], .trc_related_container, .OUTBRAIN").unwrap()
});

/// O que a nota olha (o parse preenche).
#[derive(Debug, Default, Clone)]
pub struct Features {
    pub has_title: bool,
    /// texto do conteúdo principal (caracteres)
    pub main_chars: usize,
    /// texto da página inteira (caracteres); 0 = desconhecido
    pub full_chars: usize,
    pub ads: usize,
    /// página inicial do site (texto curto é normal)
    pub is_home: bool,
    /// palavras do conteúdo (para repetição)
    pub words: usize,
    /// fatia da palavra mais repetida (palavras com 4+ letras)
    pub top_word_share: f32,
    /// palavras distintas / palavras (4+ letras)
    pub unique_ratio: f32,
}

/// Anúncios na página: scripts/iframes de redes de anúncio e espaços marcados.
pub fn count_ads(doc: &Html) -> usize {
    let srcs = doc
        .select(&SEL_AD_SRC)
        .filter(|e| {
            let src = e
                .value()
                .attr("src")
                .unwrap_or_default()
                .to_ascii_lowercase();
            AD_HOSTS.iter().any(|h| src.contains(h))
        })
        .count();
    srcs + doc.select(&SEL_AD_SLOT).count()
}

/// Estatísticas de palavras do texto (repetição de palavra-chave).
pub fn word_stats(text: &str) -> (usize, f32, f32) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut total_long = 0usize;
    let mut words = 0usize;
    for w in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        words += 1;
        if w.chars().count() >= 4 {
            total_long += 1;
            *counts.entry(crate::vocab::fold(w)).or_default() += 1;
        }
    }
    if total_long == 0 {
        return (words, 0.0, 1.0);
    }
    let top = counts.values().copied().max().unwrap_or(0);
    (
        words,
        top as f32 / total_long as f32,
        counts.len() as f32 / total_long as f32,
    )
}

/// Nota de 0 a 1 e os motivos de cada desconto.
pub fn score(f: &Features) -> (f32, Vec<&'static str>) {
    let mut q = 1.0f32;
    let mut why = vec![];
    let mut take = |v: f32, r: &'static str| {
        q -= v;
        why.push(r);
    };
    if !f.is_home {
        if f.words < 80 {
            take(0.35, "conteúdo muito curto");
        } else if f.words < 200 {
            take(0.12, "conteúdo curto");
        }
    }
    if f.full_chars > 0 && f.main_chars > 0 {
        let share = f.main_chars as f32 / f.full_chars as f32;
        if share < 0.15 && !f.is_home {
            take(0.15, "página quase só menu e rodapé");
        }
    }
    // grandes portais têm muitos espaços de anúncio, mas também muito texto: o que pesa é a
    // proporção (nas matérias de teste, de 1 a 4,5 por 100 palavras)
    let ads_per_100 = f.ads as f32 * 100.0 / f.words.max(1) as f32;
    if f.ads >= 12 && ads_per_100 > 6.0 {
        take(0.3, "excesso de anúncios para o conteúdo");
    }
    if f.words >= 150 && f.top_word_share > 0.15 {
        // a repetição infla o BM25: o desconto precisa compensar
        take(0.45, "repetição de palavra-chave");
    } else if f.words >= 300 && f.unique_ratio < 0.2 {
        take(0.2, "vocabulário repetitivo");
    }
    if !f.has_title {
        take(0.1, "sem título");
    }
    (q.clamp(0.0, 1.0), why)
}

/// Multiplicador no ranking: 0,6 (nota 0) a 1,1 (nota 1); sem nota, neutro.
pub fn rank_factor(q: Option<f32>) -> f32 {
    match q {
        Some(q) => 0.6 + 0.5 * q,
        None => 1.0,
    }
}

// ---------------- índice lateral ----------------

pub struct QualityIndex {
    path: PathBuf,
    map: RwLock<HashMap<u64, u8>>,
    dirty: AtomicBool,
}

fn key(url: &str) -> u64 {
    xxhash_rust::xxh3::xxh3_64(url.as_bytes())
}

impl QualityIndex {
    pub fn load(path: PathBuf) -> Self {
        let mut map = HashMap::new();
        if let Ok(f) = std::fs::File::open(&path) {
            for line in BufReader::new(f).lines().map_while(Result::ok) {
                if let Some((k, q)) = line.split_once('\t') {
                    if let (Ok(k), Ok(q)) = (k.parse(), q.parse()) {
                        map.insert(k, q);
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

    pub fn get(&self, url: &str) -> Option<f32> {
        self.map
            .read()
            .unwrap()
            .get(&key(url))
            .map(|q| *q as f32 / 100.0)
    }

    pub fn set(&self, url: &str, q: f32) {
        let v = (q.clamp(0.0, 1.0) * 100.0).round() as u8;
        if self.map.write().unwrap().insert(key(url), v) != Some(v) {
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    pub fn len(&self) -> usize {
        self.map.read().unwrap().len()
    }

    /// Quantas páginas por faixa de nota (para o admin): [<0,4; 0,4–0,7; 0,7–0,9; ≥0,9].
    pub fn histogram(&self) -> [usize; 4] {
        let mut h = [0usize; 4];
        for q in self.map.read().unwrap().values() {
            let i = match *q {
                0..40 => 0,
                40..70 => 1,
                70..90 => 2,
                _ => 3,
            };
            h[i] += 1;
        }
        h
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
            for (k, q) in snapshot {
                writeln!(f, "{k}\t{q}")?;
            }
            f.flush()?;
            std::fs::rename(&tmp, &self.path)
        })();
        if let Err(e) = res {
            self.dirty.store(true, Ordering::Relaxed);
            warn!("gravando notas de qualidade: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Features {
        Features {
            has_title: true,
            main_chars: 3000,
            full_chars: 5000,
            ads: 2,
            is_home: false,
            words: 500,
            top_word_share: 0.03,
            unique_ratio: 0.55,
        }
    }

    #[test]
    fn good_article_scores_high() {
        let (q, why) = score(&good());
        assert!((q - 1.0).abs() < 1e-6, "{why:?}");
    }

    #[test]
    fn penalties_add_up() {
        let thin = Features {
            words: 40,
            main_chars: 250,
            ..good()
        };
        assert!(score(&thin).0 < 0.7);
        let home = Features {
            is_home: true,
            ..thin.clone()
        };
        assert!(
            (score(&home).0 - 1.0).abs() < 1e-6,
            "página inicial curta é normal"
        );
        let ads = Features { ads: 40, ..good() };
        assert!(
            score(&ads)
                .1
                .contains(&"excesso de anúncios para o conteúdo")
        );
        let big_portal = Features {
            ads: 28,
            words: 981,
            ..good()
        };
        assert!(
            score(&big_portal).1.is_empty(),
            "portal grande com muito texto não perde nota"
        );
        let menu = Features {
            main_chars: 300,
            full_chars: 6000,
            ..good()
        };
        assert!(score(&menu).1.contains(&"página quase só menu e rodapé"));
        let spam = Features {
            ads: 18,
            words: 60,
            has_title: false,
            top_word_share: 0.2,
            ..good()
        };
        assert!((score(&spam).0 - 0.25).abs() < 1e-6, "{:?}", score(&spam));
    }

    #[test]
    fn detects_keyword_stuffing() {
        let stuffed =
            "comprar tênis barato comprar tênis online comprar tênis promoção ".repeat(30);
        let (w, top, _) = word_stats(&stuffed);
        assert!(w > 150 && top > 0.15, "{top}");
        let normal = "A prefeitura anunciou nesta segunda um programa de coleta seletiva que vai atender os bairros da cidade com caminhões elétricos e pontos de entrega voluntária.";
        let (_, top, uniq) = word_stats(normal);
        assert!(top < 0.08 && uniq > 0.8);
    }

    #[test]
    fn counts_ads() {
        let doc = Html::parse_document(
            r#"<script src="https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js"></script>
            <ins class="adsbygoogle"></ins><div id="div-gpt-ad-123"></div>
            <script src="/app.js"></script><iframe src="https://www.youtube.com/embed/x"></iframe>"#,
        );
        assert_eq!(count_ads(&doc), 3);
    }

    #[test]
    fn factor_and_store() {
        assert_eq!(rank_factor(None), 1.0);
        assert!((rank_factor(Some(1.0)) - 1.1).abs() < 1e-6);
        assert!((rank_factor(Some(0.0)) - 0.6).abs() < 1e-6);
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("quality.tsv");
        let s = QualityIndex::load(p.clone());
        s.set("https://a/1", 0.42);
        s.save();
        let s = QualityIndex::load(p);
        assert_eq!(s.get("https://a/1"), Some(0.42));
        assert_eq!(s.histogram(), [0, 1, 0, 0]);
    }
}
