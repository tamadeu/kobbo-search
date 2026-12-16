//! Estado do crawler no RocksDB (embutido no processo).
//!
//! Column families:
//! - `seen`     : url_key(16B) -> ()                 — URLs já descobertas
//! - `frontier` : ready_at_ms(8B BE) + seq(8B BE) -> flags|depth(1B) + url
//!                fila persistente ordenada por "quando pode ser buscada".
//!                O bit 0x80 marca itens que já têm um horário reservado no host.
//! - `pages`    : url_key(16B) -> PageMeta (JSON)    — metadados da última busca
//! - `robots`   : host -> fetched_at(8B) + status(2B) + corpo do robots.txt

use anyhow::{Context, Result};
use rocksdb::{ColumnFamilyDescriptor, DB, IteratorMode, Options, WriteBatch};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use url::Url;

use crate::urlnorm::url_key;

const CF_SEEN: &str = "seen";
const CF_FRONTIER: &str = "frontier";
const CF_PAGES: &str = "pages";
const CF_ROBOTS: &str = "robots";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageMeta {
    pub url: String,
    pub status: u16,
    pub fetched_at: i64,
    pub content_type: Option<String>,
    pub title: Option<String>,
    pub bytes: usize,
    pub warc_file: Option<String>,
    pub warc_offset: Option<u64>,
    pub out_links: usize,
}

pub struct FrontierItem {
    pub url: Url,
    pub depth: u8,
    /// Já recebeu um horário próprio na agenda do host (pode buscar direto).
    pub slotted: bool,
}

const SLOTTED: u8 = 0x80;

pub struct RobotsRecord {
    pub fetched_at_ms: u64,
    pub status: u16,
    pub body: Vec<u8>,
}

pub struct Store {
    db: DB,
    seq: AtomicU64,
    enqueue_lock: Mutex<()>,
}

pub fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        std::fs::create_dir_all(path)?;
        let mut opts = Options::default();
        opts.create_if_missing(true);
        opts.create_missing_column_families(true);
        opts.set_compression_type(rocksdb::DBCompressionType::Lz4);
        opts.increase_parallelism(
            std::thread::available_parallelism()
                .map(|n| n.get() as i32)
                .unwrap_or(2),
        );

        let cfs = [CF_SEEN, CF_FRONTIER, CF_PAGES, CF_ROBOTS].map(|name| {
            let mut o = Options::default();
            o.set_compression_type(rocksdb::DBCompressionType::Lz4);
            ColumnFamilyDescriptor::new(name, o)
        });
        let db = DB::open_cf_descriptors(&opts, path, cfs)
            .with_context(|| format!("abrindo RocksDB em {}", path.display()))?;

        // seq começa no relógio em ns para não colidir com chaves de execuções anteriores
        let seq = AtomicU64::new(chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64);
        Ok(Self {
            db,
            seq,
            enqueue_lock: Mutex::new(()),
        })
    }

    fn cf(&self, name: &str) -> &rocksdb::ColumnFamily {
        self.db.cf_handle(name).expect("column family existe")
    }

    fn frontier_key(&self, ready_at_ms: u64) -> [u8; 16] {
        let mut k = [0u8; 16];
        k[..8].copy_from_slice(&ready_at_ms.to_be_bytes());
        k[8..].copy_from_slice(&self.seq.fetch_add(1, Ordering::Relaxed).to_be_bytes());
        k
    }

    fn frontier_value(url: &Url, depth: u8, slotted: bool) -> Vec<u8> {
        let mut v = Vec::with_capacity(1 + url.as_str().len());
        v.push((depth & !SLOTTED) | if slotted { SLOTTED } else { 0 });
        v.extend_from_slice(url.as_str().as_bytes());
        v
    }

    /// Coloca a URL na fronteira se ela nunca foi vista. Retorna true se entrou.
    pub fn enqueue_if_new(&self, url: &Url, depth: u8) -> Result<bool> {
        let key = url_key(url);
        let _guard = self.enqueue_lock.lock().unwrap();
        if self.db.get_pinned_cf(self.cf(CF_SEEN), key)?.is_some() {
            return Ok(false);
        }
        let mut batch = WriteBatch::default();
        batch.put_cf(self.cf(CF_SEEN), key, []);
        batch.put_cf(
            self.cf(CF_FRONTIER),
            self.frontier_key(now_ms()),
            Self::frontier_value(url, depth, false),
        );
        self.db.write(batch)?;
        Ok(true)
    }

    /// Marca uma URL como vista sem colocá-la na fronteira (ex: destino de redirect).
    pub fn mark_seen(&self, url: &Url) -> Result<()> {
        self.db.put_cf(self.cf(CF_SEEN), url_key(url), [])?;
        Ok(())
    }

    /// Devolve uma URL à fronteira com horário reservado em `ready_at_ms`.
    pub fn reschedule(&self, url: &Url, depth: u8, ready_at_ms: u64) -> Result<()> {
        self.db.put_cf(
            self.cf(CF_FRONTIER),
            self.frontier_key(ready_at_ms),
            Self::frontier_value(url, depth, true),
        )?;
        Ok(())
    }

    /// Retira da fronteira até `limit` URLs que já podem ser buscadas.
    pub fn pop_ready(&self, limit: usize) -> Result<Vec<FrontierItem>> {
        let now = now_ms();
        let cf = self.cf(CF_FRONTIER);
        let mut out = Vec::new();
        let mut batch = WriteBatch::default();
        for entry in self.db.iterator_cf(cf, IteratorMode::Start) {
            let (k, v) = entry?;
            let ready_at = u64::from_be_bytes(k[..8].try_into()?);
            if ready_at > now || out.len() >= limit {
                break;
            }
            batch.delete_cf(cf, &k);
            if v.is_empty() {
                continue;
            }
            if let Some(url) = std::str::from_utf8(&v[1..])
                .ok()
                .and_then(|s| Url::parse(s).ok())
            {
                out.push(FrontierItem {
                    url,
                    depth: v[0] & !SLOTTED,
                    slotted: v[0] & SLOTTED != 0,
                });
            }
        }
        if !batch.is_empty() {
            self.db.write(batch)?;
        }
        Ok(out)
    }

    pub fn put_page(&self, url: &Url, meta: &PageMeta) -> Result<()> {
        self.db
            .put_cf(self.cf(CF_PAGES), url_key(url), serde_json::to_vec(meta)?)?;
        Ok(())
    }

    pub fn get_robots(&self, host: &str) -> Result<Option<RobotsRecord>> {
        Ok(self
            .db
            .get_cf(self.cf(CF_ROBOTS), host.as_bytes())?
            .and_then(|v| {
                (v.len() >= 10).then(|| RobotsRecord {
                    fetched_at_ms: u64::from_be_bytes(v[..8].try_into().unwrap()),
                    status: u16::from_be_bytes(v[8..10].try_into().unwrap()),
                    body: v[10..].to_vec(),
                })
            }))
    }

    pub fn put_robots(&self, host: &str, rec: &RobotsRecord) -> Result<()> {
        let mut v = Vec::with_capacity(10 + rec.body.len());
        v.extend_from_slice(&rec.fetched_at_ms.to_be_bytes());
        v.extend_from_slice(&rec.status.to_be_bytes());
        v.extend_from_slice(&rec.body);
        self.db.put_cf(self.cf(CF_ROBOTS), host.as_bytes(), v)?;
        Ok(())
    }

    /// Contagem aproximada de chaves por column family.
    pub fn stats(&self) -> Result<Vec<(&'static str, u64)>> {
        [CF_SEEN, CF_FRONTIER, CF_PAGES, CF_ROBOTS]
            .into_iter()
            .map(|name| {
                let n = self
                    .db
                    .property_int_value_cf(self.cf(name), "rocksdb.estimate-num-keys")?
                    .unwrap_or(0);
                Ok((name, n))
            })
            .collect()
    }

    pub fn flush(&self) -> Result<()> {
        for name in [CF_SEEN, CF_FRONTIER, CF_PAGES, CF_ROBOTS] {
            self.db.flush_cf(self.cf(name))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontier_roundtrip_and_dedupe() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path()).unwrap();
        let a = Url::parse("https://a.com.br/").unwrap();
        assert!(s.enqueue_if_new(&a, 0).unwrap());
        assert!(!s.enqueue_if_new(&a, 0).unwrap());

        let items = s.pop_ready(10).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, a);
        assert!(s.pop_ready(10).unwrap().is_empty());

        assert!(!items[0].slotted);

        s.reschedule(&a, 1, now_ms() + 60_000).unwrap();
        assert!(s.pop_ready(10).unwrap().is_empty(), "ainda não está pronta");

        s.reschedule(&a, 3, now_ms()).unwrap();
        let items = s.pop_ready(10).unwrap();
        assert!(items[0].slotted);
        assert_eq!(items[0].depth, 3);
    }
}
