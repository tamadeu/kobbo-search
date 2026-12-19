//! Índice vetorial HNSW (USearch) no volume: `$DATA_DIR/vectors/`.
//!
//! - `index.usearch`: o grafo + vetores quantizados em i8 (≈ 400 B por página com 384 dims)
//! - `urls.log`:      `chave\turl` por linha (append), para voltar do vetor para a URL
//!
//! A chave é o xxh3-64 da URL normalizada. Reindexar a mesma URL substitui o vetor.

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
    urls: RwLock<HashMap<u64, String>>,
    log: Mutex<BufWriter<File>>,
    dirty: AtomicBool,
    pub dims: usize,
}

pub fn key_of(url: &str) -> u64 {
    xxhash_rust::xxh3::xxh3_64(url.as_bytes())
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
                if let Some((k, u)) = line.split_once('\t') {
                    if let Ok(k) = k.parse::<u64>() {
                        urls.insert(k, u.to_owned());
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

    /// Adiciona (ou substitui) o vetor da URL.
    pub fn add(&self, url: &str, v: &[f32]) -> Result<()> {
        anyhow::ensure!(
            v.len() == self.dims,
            "vetor com {} dims, esperado {}",
            v.len(),
            self.dims
        );
        let key = key_of(url);
        {
            let index = self.index.write().unwrap();
            if index.contains(key) {
                let _ = index.remove(key);
            }
            if index.size() + 1 >= index.capacity() {
                index
                    .reserve((index.capacity() * 2).max(10_000))
                    .map_err(|e| anyhow::anyhow!("reserve: {e}"))?;
            }
            index.add(key, v).map_err(|e| anyhow::anyhow!("add: {e}"))?;
        }
        let is_new = self
            .urls
            .write()
            .unwrap()
            .insert(key, url.to_owned())
            .as_deref()
            != Some(url);
        if is_new {
            writeln!(self.log.lock().unwrap(), "{key}\t{url}")?;
        }
        self.dirty.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Vizinhos mais próximos: (url, similaridade de cosseno).
    pub fn search(&self, v: &[f32], k: usize) -> Result<Vec<(String, f32)>> {
        let m = {
            let index = self.index.read().unwrap();
            if index.size() == 0 {
                return Ok(vec![]);
            }
            index
                .search(v, k)
                .map_err(|e| anyhow::anyhow!("search: {e}"))?
        };
        let urls = self.urls.read().unwrap();
        Ok(m.keys
            .iter()
            .zip(&m.distances)
            .filter_map(|(k, d)| urls.get(k).map(|u| (u.clone(), 1.0 - d)))
            .collect())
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
