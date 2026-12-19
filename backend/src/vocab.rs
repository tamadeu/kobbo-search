//! Vocabulário das páginas indexadas: completar a última palavra e "você quis dizer".
//!
//! Cada palavra guarda em quantos documentos aparece (título, descrição e o começo do
//! texto). Fica em memória e é gravado em `$DATA_DIR/vocab.tsv` periodicamente.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use tracing::{info, warn};

const MAX_WORDS: usize = 400_000;
const BODY_WORDS: usize = 400;

pub struct Vocab {
    path: PathBuf,
    words: RwLock<BTreeMap<String, u32>>,
    dirty: AtomicBool,
}

/// Minúsculas sem acento (para comparar "acao" com "ação").
pub fn fold(s: &str) -> String {
    s.chars()
        .flat_map(|c| c.to_lowercase())
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

fn words_of(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| {
            let n = w.chars().count();
            (2..=30).contains(&n)
                && w.chars().any(|c| c.is_alphabetic())
                && !w.chars().all(|c| c.is_ascii_digit())
        })
        .map(|w| w.to_lowercase())
}

impl Vocab {
    pub fn load(path: PathBuf) -> Self {
        let mut words = BTreeMap::new();
        if let Ok(txt) = fs::read_to_string(&path) {
            for line in txt.lines() {
                if let Some((w, c)) = line.split_once('\t') {
                    if let Ok(c) = c.parse() {
                        words.insert(w.to_owned(), c);
                    }
                }
            }
            info!(palavras = words.len(), "vocabulário carregado");
        }
        Self {
            path,
            words: RwLock::new(words),
            dirty: AtomicBool::new(false),
        }
    }

    pub fn len(&self) -> usize {
        self.words.read().unwrap().len()
    }

    pub fn add_document(&self, title: &str, description: &str, body: &str) {
        let mut uniq: HashSet<String> = words_of(title).chain(words_of(description)).collect();
        uniq.extend(words_of(body).take(BODY_WORDS));
        if uniq.is_empty() {
            return;
        }
        let mut w = self.words.write().unwrap();
        for word in uniq {
            *w.entry(word).or_insert(0) += 1;
        }
        self.dirty.store(true, Ordering::Relaxed);
    }

    pub fn count(&self, word: &str) -> u32 {
        self.words
            .read()
            .unwrap()
            .get(&word.to_lowercase())
            .copied()
            .unwrap_or(0)
    }

    /// Completa a última palavra: as mais frequentes que começam com `prefix`.
    pub fn complete(&self, prefix: &str, k: usize) -> Vec<String> {
        let prefix = prefix.to_lowercase();
        if prefix.chars().count() < 2 {
            return vec![];
        }
        let w = self.words.read().unwrap();
        let mut found: Vec<(&String, u32)> = w
            .range(prefix.clone()..)
            .take_while(|(word, _)| word.starts_with(&prefix))
            .take(20_000)
            .filter(|(word, c)| **c >= 2 && word.as_str() != prefix)
            .map(|(word, c)| (word, *c))
            .collect();
        found.sort_by(|a, b| b.1.cmp(&a.1));
        found.into_iter().take(k).map(|(w, _)| w.clone()).collect()
    }

    /// Sugere a grafia mais provável para uma palavra rara ou desconhecida.
    pub fn correct(&self, word: &str) -> Option<String> {
        let lower = word.to_lowercase();
        let n = lower.chars().count();
        if !(3..=30).contains(&n) || lower.chars().any(|c| c.is_ascii_digit()) {
            return None;
        }
        let w = self.words.read().unwrap();
        let own = w.get(&lower).copied().unwrap_or(0);
        if own >= 20 {
            return None; // palavra comum: não mexe
        }
        let folded = fold(&lower);
        let max_dist = if n <= 4 { 1 } else { 2 };
        let first = folded.chars().next()?;

        let mut best: Option<(usize, u32, &String)> = None;
        // candidatas que começam com a mesma letra (com ou sem acento)
        let starts: Vec<String> = match first {
            'a' => "aáàâã".chars().map(String::from).collect(),
            'e' => "eéê".chars().map(String::from).collect(),
            'i' => "ií".chars().map(String::from).collect(),
            'o' => "oóôõ".chars().map(String::from).collect(),
            'u' => "uú".chars().map(String::from).collect(),
            'c' => "cç".chars().map(String::from).collect(),
            c => vec![c.to_string()],
        };
        for s in &starts {
            for (cand, &count) in w
                .range(s.clone()..)
                .take_while(|(c, _)| c.starts_with(s.as_str()))
            {
                if count < 3 || count < own.saturating_mul(5) || cand == &lower {
                    continue;
                }
                let cn = cand.chars().count();
                if cn.abs_diff(n) > max_dist {
                    continue;
                }
                // diferença só de acento conta como distância 0
                let d = levenshtein(&folded, &fold(cand), max_dist);
                let Some(d) = d else { continue };
                let better = match best {
                    None => true,
                    Some((bd, bc, _)) => d < bd || (d == bd && count > bc),
                };
                if better {
                    best = Some((d, count, cand));
                }
            }
        }
        best.map(|(_, _, c)| c.clone())
    }

    pub fn save(&self) {
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return;
        }
        let mut w = self.words.write().unwrap();
        if w.len() > MAX_WORDS {
            // corta as palavras que aparecem em um documento só (typos, ids, nomes únicos)
            w.retain(|_, c| *c > 1);
        }
        let snapshot: Vec<(String, u32)> = w.iter().map(|(k, v)| (k.clone(), *v)).collect();
        drop(w);
        let tmp = self.path.with_extension("tsv.tmp");
        let res = (|| -> std::io::Result<()> {
            let mut f = std::io::BufWriter::new(fs::File::create(&tmp)?);
            for (word, c) in snapshot {
                writeln!(f, "{word}\t{c}")?;
            }
            f.flush()?;
            fs::rename(&tmp, &self.path)
        })();
        if let Err(e) = res {
            warn!("gravando vocabulário: {e}");
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Distância de edição com corte: `None` se passar de `max`.
fn levenshtein(a: &str, b: &str, max: usize) -> Option<usize> {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        let mut row_min = cur[0];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            row_min = row_min.min(cur[j]);
        }
        if row_min > max {
            return None;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    (prev[b.len()] <= max).then_some(prev[b.len()])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab() -> Vocab {
        let dir = tempfile::tempdir().unwrap();
        let v = Vocab::load(dir.path().join("vocab.tsv"));
        for i in 0..30 {
            v.add_document(
                "Vinhos tintos e ação promocional",
                "Harmonização com queijos",
                "programação rust",
            );
            if i % 3 == 0 {
                v.add_document("Vinícola no Douro", "", "");
            }
        }
        v.add_document("vinhoz", "", ""); // typo raro
        v
    }

    #[test]
    fn completes_by_frequency() {
        let v = vocab();
        assert_eq!(v.complete("vin", 3), vec!["vinhos", "vinícola"]);
        assert!(
            v.complete("v", 3).is_empty(),
            "prefixo de 1 letra não completa"
        );
    }

    #[test]
    fn corrects_typos_and_accents() {
        let v = vocab();
        assert_eq!(v.correct("vinhoss").as_deref(), Some("vinhos"));
        assert_eq!(v.correct("acao").as_deref(), Some("ação"));
        assert_eq!(v.correct("harmonisação").as_deref(), Some("harmonização"));
        assert_eq!(v.correct("vinhos"), None, "palavra comum fica");
        assert_eq!(v.correct("xyzw"), None);
    }

    #[test]
    fn save_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("vocab.tsv");
        let v = Vocab::load(p.clone());
        v.add_document("Kobbo busca", "", "");
        v.save();
        assert_eq!(Vocab::load(p).count("kobbo"), 1);
    }

    #[test]
    fn levenshtein_cutoff() {
        assert_eq!(levenshtein("vinho", "vinhos", 2), Some(1));
        assert_eq!(levenshtein("abc", "xyz", 2), None);
    }
}
