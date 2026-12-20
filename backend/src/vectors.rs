//! Índice vetorial HNSW (USearch) no volume: `$DATA_DIR/vectors/`.
//!
//! - `index.usearch`: o grafo + vetores quantizados em i8 (≈ 400 B por página com 384 dims)
//! - `urls.log`:      `chave\turl[\ttrecho]` por linha (append), para voltar do vetor para a URL
//!
//! Cada página tem até `MAX_CHUNKS` vetores, um por trecho. A chave do trecho 0 é o xxh3-64 da
//! URL normalizada (a mesma de antes dos trechos); a do trecho n é o xxh3-64 de `url#n`.
//! Reindexar a mesma URL substitui todos os vetores dela.

use anyhow::{Context, Result};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};
use tracing::info;
use usearch::{Index, IndexOptions, MetricKind, ScalarKind};

pub struct VectorIndex {
    dir: PathBuf,
    index: RwLock<Index>,
    /// chave -> (url, número do trecho)
    urls: RwLock<HashMap<u64, (String, u8)>>,
    log: Mutex<BufWriter<File>>,
    dirty: AtomicBool,
    pub dims: usize,
}

/// Trechos por página guardados no máximo (o limite de geração é configurável abaixo disso).
pub const MAX_CHUNKS: usize = 8;

pub fn key_of(url: &str) -> u64 {
    xxhash_rust::xxh3::xxh3_64(url.as_bytes())
}

pub fn chunk_key(url: &str, chunk: usize) -> u64 {
    if chunk == 0 {
        key_of(url)
    } else {
        xxhash_rust::xxh3::xxh3_64(format!("{url}#{chunk}").as_bytes())
    }
}

fn options(dims: usize) -> IndexOptions {
    IndexOptions {
        dimensions: dims,
        metric: MetricKind::Cos,
        quantization: ScalarKind::I8,
        connectivity: 16,
        expansion_add: 128,
        expansion_search: 96,
        multi: false,
    }
}

impl VectorIndex {
    pub fn open(dir: &Path, dims: usize) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let index =
            Index::new(&options(dims)).map_err(|e| anyhow::anyhow!("criando índice: {e}"))?;
        let file = dir.join("index.usearch");
        if file.exists() {
            index
                .load(file.to_str().context("caminho inválido")?)
                .map_err(|e| anyhow::anyhow!("carregando {}: {e}", file.display()))?;
        }
        let want = (index.size() * 2).max(10_000);
        index
            .reserve(want)
            .map_err(|e| anyhow::anyhow!("reserve: {e}"))?;

        let mut urls = HashMap::new();
        let log_path = dir.join("urls.log");
        if log_path.exists() {
            for line in BufReader::new(File::open(&log_path)?).lines() {
                let line = line?;
                let mut parts = line.splitn(3, '\t');
                if let (Some(k), Some(u)) = (parts.next(), parts.next()) {
                    if let Ok(k) = k.parse::<u64>() {
                        let chunk = parts.next().and_then(|c| c.parse().ok()).unwrap_or(0);
                        urls.insert(k, (u.to_owned(), chunk));
                    }
                }
            }
        }
        let log = BufWriter::new(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)?,
        );
        info!(vetores = index.size(), dims, "índice vetorial aberto");
        Ok(Self {
            dir: dir.to_path_buf(),
            index: RwLock::new(index),
            urls: RwLock::new(urls),
            log: Mutex::new(log),
            dirty: AtomicBool::new(false),
            dims,
        })
    }

    pub fn len(&self) -> usize {
        self.index.read().unwrap().size()
    }

    /// Adiciona (ou substitui) o vetor da URL (um trecho só).
    #[cfg(test)]
    pub fn add(&self, url: &str, v: &[f32]) -> Result<()> {
        self.set_chunks(url, &[v.to_vec()])
    }

    /// Substitui todos os vetores da URL pelos dos trechos dados.
    pub fn set_chunks(&self, url: &str, vecs: &[Vec<f32>]) -> Result<()> {
        for v in vecs {
            anyhow::ensure!(
                v.len() == self.dims,
                "vetor com {} dims, esperado {}",
                v.len(),
                self.dims
            );
        }
        let vecs = &vecs[..vecs.len().min(MAX_CHUNKS)];
        {
            let index = self.index.write().unwrap();
            for n in 0..MAX_CHUNKS {
                let key = chunk_key(url, n);
                if index.contains(key) {
                    let _ = index.remove(key);
                }
            }
            if index.size() + vecs.len() >= index.capacity() {
                index
                    .reserve((index.capacity() * 2).max(10_000))
                    .map_err(|e| anyhow::anyhow!("reserve: {e}"))?;
            }
            for (n, v) in vecs.iter().enumerate() {
                index
                    .add(chunk_key(url, n), v)
                    .map_err(|e| anyhow::anyhow!("add: {e}"))?;
            }
        }
        let mut urls = self.urls.write().unwrap();
        let mut log = self.log.lock().unwrap();
        for n in 0..vecs.len() {
            let key = chunk_key(url, n);
            let val = (url.to_owned(), n as u8);
            if urls.get(&key) != Some(&val) {
                if n == 0 {
                    writeln!(log, "{key}\t{url}")?;
                } else {
                    writeln!(log, "{key}\t{url}\t{n}")?;
                }
                urls.insert(key, val);
            }
        }
        self.dirty.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Páginas mais próximas: (url, similaridade de cosseno), uma vez por página.
    pub fn search(&self, v: &[f32], k: usize) -> Result<Vec<(String, f32)>> {
        Ok(self
            .search_chunks(v, k)?
            .into_iter()
            .map(|(u, s, _)| (u, s))
            .collect())
    }

    /// Como `search`, com o trecho que mais se aproximou de cada página.
    pub fn search_chunks(&self, v: &[f32], k: usize) -> Result<Vec<(String, f32, usize)>> {
        let m = {
            let index = self.index.read().unwrap();
            if index.size() == 0 {
                return Ok(vec![]);
            }
            // várias respostas podem ser trechos da mesma página: pede mais e junta
            index
                .search(v, k * 3)
                .map_err(|e| anyhow::anyhow!("search: {e}"))?
        };
        let urls = self.urls.read().unwrap();
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::with_capacity(k);
        // a USearch devolve em ordem de distância: o primeiro de cada página é o melhor trecho
        for (key, d) in m.keys.iter().zip(&m.distances) {
            if let Some((u, chunk)) = urls.get(key) {
                if seen.insert(u.as_str()) {
                    out.push((u.clone(), 1.0 - d, *chunk as usize));
                    if out.len() >= k {
                        break;
                    }
                }
            }
        }
        Ok(out)
    }

    /// Cópia consistente (índice + urls.log) em `dir`, para backup.
    pub fn save_copy(&self, dir: &Path) -> Result<()> {
        fs::create_dir_all(dir)?;
        self.log.lock().unwrap().flush()?;
        let index = self.index.read().unwrap(); // segura escritas durante a cópia
        index
            .save(
                dir.join("index.usearch")
                    .to_str()
                    .context("caminho inválido")?,
            )
            .map_err(|e| anyhow::anyhow!("salvando cópia do índice vetorial: {e}"))?;
        fs::copy(self.dir.join("urls.log"), dir.join("urls.log"))?;
        Ok(())
    }

    /// Grava o índice no disco (atômico: arquivo temporário + rename).
    pub fn save(&self) -> Result<bool> {
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return Ok(false);
        }
        self.log.lock().unwrap().flush()?;
        let tmp = self.dir.join("index.usearch.tmp");
        {
            // leitura bloqueia escritas, mas buscas continuam
            let index = self.index.read().unwrap();
            index
                .save(tmp.to_str().context("caminho inválido")?)
                .map_err(|e| anyhow::anyhow!("salvando índice vetorial: {e}"))?;
        }
        fs::rename(&tmp, self.dir.join("index.usearch"))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn chunks_replace_and_dedupe_by_page() {
        let d = tempfile::tempdir().unwrap();
        let vi = VectorIndex::open(d.path(), 3).unwrap();
        let a = unit(&[1.0, 0.0, 0.0]);
        let b = unit(&[0.0, 1.0, 0.0]);
        let c = unit(&[0.0, 0.0, 1.0]);
        vi.set_chunks("https://x/p", &[a.clone(), b.clone(), c.clone()])
            .unwrap();
        vi.set_chunks("https://x/q", &[unit(&[0.7, 0.7, 0.0])])
            .unwrap();
        // busca perto do 3º trecho de p: p uma vez só, com o trecho 2
        let r = vi.search_chunks(&c, 5).unwrap();
        assert_eq!(r[0].0, "https://x/p");
        assert_eq!(r[0].2, 2);
        assert_eq!(r.iter().filter(|x| x.0 == "https://x/p").count(), 1);
        // reindexar com menos trechos remove os antigos
        vi.set_chunks("https://x/p", &[a.clone()]).unwrap();
        assert_eq!(vi.len(), 2);
        // e o log reabre com os números dos trechos
        vi.set_chunks("https://x/r", &[a.clone(), c.clone()])
            .unwrap();
        vi.save().unwrap();
        drop(vi);
        let vi = VectorIndex::open(d.path(), 3).unwrap();
        let r = vi.search_chunks(&c, 1).unwrap();
        assert_eq!((r[0].0.as_str(), r[0].2), ("https://x/r", 1));
    }

    use super::*;

    fn unit(v: &[f32]) -> Vec<f32> {
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter().map(|x| x / n).collect()
    }

    #[test]
    fn add_search_replace_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        {
            let vi = VectorIndex::open(dir.path(), 4).unwrap();
            vi.add("https://a.com/vinho", &unit(&[1.0, 0.1, 0.0, 0.0]))
                .unwrap();
            vi.add("https://a.com/rust", &unit(&[0.0, 0.0, 1.0, 0.2]))
                .unwrap();
            let r = vi.search(&unit(&[0.9, 0.2, 0.0, 0.0]), 2).unwrap();
            assert_eq!(r[0].0, "https://a.com/vinho");
            assert!(r[0].1 > 0.9);
            // substitui o vetor da mesma URL
            vi.add("https://a.com/vinho", &unit(&[0.0, 0.0, 0.1, 1.0]))
                .unwrap();
            assert_eq!(vi.len(), 2);
            assert!(vi.save().unwrap());
        }
        let vi = VectorIndex::open(dir.path(), 4).unwrap();
        assert_eq!(vi.len(), 2);
        let r = vi.search(&unit(&[0.0, 0.0, 0.1, 1.0]), 1).unwrap();
        assert_eq!(r[0].0, "https://a.com/vinho");
    }
}
