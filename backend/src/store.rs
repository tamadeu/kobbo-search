//! Estado do crawler no RocksDB (embutido no processo).
//!
//! Column families:
//! - `seen`     : url_key(16B) -> ()                 — URLs já descobertas
//! - `frontier` : ready_at_ms(8B BE) + seq(8B BE) -> flags|depth(1B) + url
//!                fila persistente ordenada por "quando pode ser buscada".
//!                O bit 0x80 marca itens que já têm um horário reservado no host.
//! - `pages`    : url_key(16B) -> PageMeta (JSON)    — metadados da última busca
//! - `robots`   : host -> fetched_at(8B) + status(2B) + corpo do robots.txt
//! - `simhash`  : banda(1B) + valor da banda(2B BE) + url_key(16B) -> simhash(8B)
//! - `blocked`  : host -> ()                         — hosts bloqueados pelo admin
//! - `meta`     : chave -> valor                     — estado do crawler (ex: pausado)
//! - `embed_queue`: url_key(16B) -> url \0 texto      — páginas aguardando embedding

use anyhow::{Context, Result};
use rocksdb::{ColumnFamilyDescriptor, DB, IteratorMode, Options, WriteBatch};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use url::Url;

use crate::simhash;
use crate::urlnorm::url_key;

const CF_SEEN: &str = "seen";
const CF_FRONTIER: &str = "frontier";
const CF_PAGES: &str = "pages";
const CF_ROBOTS: &str = "robots";
const CF_SIMHASH: &str = "simhash";
const CF_BLOCKED: &str = "blocked";
const CF_META: &str = "meta";
const CF_EMBED: &str = "embed_queue";
const ALL_CFS: [&str; 8] = [
    CF_SEEN,
    CF_FRONTIER,
    CF_PAGES,
    CF_ROBOTS,
    CF_SIMHASH,
    CF_BLOCKED,
    CF_META,
    CF_EMBED,
];
/// Limite de candidatas lidas por banda (bandas muito populares são cortadas).
const SIMHASH_SCAN_LIMIT: usize = 256;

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
    #[serde(default)]
    pub depth: u8,
    #[serde(default)]
    pub simhash: Option<u64>,
    /// Hash do texto extraído, para saber se a página mudou no recrawl
    #[serde(default)]
    pub content_hash: Option<u64>,
    /// Intervalo de recrawl atual (s)
    #[serde(default)]
    pub recrawl_secs: Option<u64>,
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

const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(90);

fn is_lock_error(e: &rocksdb::Error) -> bool {
    let m = e.to_string().to_ascii_lowercase();
    m.contains("lock")
        && (m.contains("temporarily unavailable") || m.contains("hold") || m.contains("lock file"))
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

        let descriptors = || {
            ALL_CFS.map(|name| {
                let mut o = Options::default();
                o.set_compression_type(rocksdb::DBCompressionType::Lz4);
                ColumnFamilyDescriptor::new(name, o)
            })
        };

        // Outro processo com o mesmo volume (ex: deploy "start-first" com o container
        // antigo ainda no ar) segura o arquivo LOCK. Espera um pouco antes de desistir.
        let started = std::time::Instant::now();
        let db = loop {
            match DB::open_cf_descriptors(&opts, path, descriptors()) {
                Ok(db) => break db,
                Err(e) if is_lock_error(&e) && started.elapsed() < LOCK_WAIT => {
                    tracing::warn!(
                        "RocksDB em uso por outro processo; aguardando liberar ({}s)",
                        started.elapsed().as_secs()
                    );
                    std::thread::sleep(std::time::Duration::from_secs(5));
                }
                Err(e) if is_lock_error(&e) => anyhow::bail!(
                    "RocksDB em {} está travado por outro processo há {}s ({e}). Provável causa: \
                     dois containers usando o mesmo volume. No Dokploy, configure o update do \
                     serviço como stop-first (Advanced > Swarm Settings > Update Config) e \
                     mantenha 1 réplica.",
                    path.display(),
                    LOCK_WAIT.as_secs()
                ),
                Err(e) => {
                    return Err(anyhow::Error::from(e))
                        .with_context(|| format!("abrindo RocksDB em {}", path.display()));
                }
            }
        };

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

    /// Devolve uma URL à fronteira para `ready_at_ms`. `slotted` indica que o horário
    /// já foi reservado na agenda do host (politeness); recrawls usam `false`.
    pub fn reschedule(&self, url: &Url, depth: u8, ready_at_ms: u64, slotted: bool) -> Result<()> {
        self.db.put_cf(
            self.cf(CF_FRONTIER),
            self.frontier_key(ready_at_ms),
            Self::frontier_value(url, depth, slotted),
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

    pub fn get_page(&self, url: &Url) -> Result<Option<PageMeta>> {
        Ok(self
            .db
            .get_pinned_cf(self.cf(CF_PAGES), url_key(url))?
            .and_then(|v| serde_json::from_slice(&v).ok()))
    }

    fn simhash_key(band_idx: usize, h: u64, key: &[u8; 16]) -> [u8; 19] {
        let mut k = [0u8; 19];
        k[0] = band_idx as u8;
        k[1..3].copy_from_slice(&simhash::band(h, band_idx).to_be_bytes());
        k[3..].copy_from_slice(key);
        k
    }

    /// Procura outra URL com simhash a no máximo `MAX_DISTANCE` bits deste.
    pub fn find_near_duplicate(&self, url: &Url, h: u64) -> Result<Option<[u8; 16]>> {
        let own = url_key(url);
        let cf = self.cf(CF_SIMHASH);
        for b in 0..simhash::BANDS {
            let prefix = &Self::simhash_key(b, h, &[0; 16])[..3];
            let iter = self
                .db
                .iterator_cf(cf, IteratorMode::From(prefix, rocksdb::Direction::Forward));
            for entry in iter.take(SIMHASH_SCAN_LIMIT) {
                let (k, v) = entry?;
                if !k.starts_with(prefix) {
                    break;
                }
                let other: [u8; 16] = k[3..19].try_into()?;
                let other_h = u64::from_be_bytes(v[..8].try_into()?);
                if other != own && simhash::distance(h, other_h) <= simhash::MAX_DISTANCE {
                    return Ok(Some(other));
                }
            }
        }
        Ok(None)
    }

    /// Registra o simhash da URL (e remove o anterior, se mudou).
    pub fn put_simhash(&self, url: &Url, h: u64, previous: Option<u64>) -> Result<()> {
        let key = url_key(url);
        let cf = self.cf(CF_SIMHASH);
        let mut batch = WriteBatch::default();
        if let Some(old) = previous.filter(|o| *o != h) {
            for b in 0..simhash::BANDS {
                batch.delete_cf(cf, Self::simhash_key(b, old, &key));
            }
        }
        for b in 0..simhash::BANDS {
            batch.put_cf(cf, Self::simhash_key(b, h, &key), h.to_be_bytes());
        }
        self.db.write(batch)?;
        Ok(())
    }

    pub fn blocked_hosts(&self) -> Result<Vec<String>> {
        self.db
            .iterator_cf(self.cf(CF_BLOCKED), IteratorMode::Start)
            .map(|e| Ok(String::from_utf8_lossy(&e?.0).into_owned()))
            .collect()
    }

    pub fn set_blocked(&self, host: &str, blocked: bool) -> Result<()> {
        if blocked {
            self.db.put_cf(self.cf(CF_BLOCKED), host.as_bytes(), [])?;
        } else {
            self.db.delete_cf(self.cf(CF_BLOCKED), host.as_bytes())?;
        }
        Ok(())
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.db.get_cf(self.cf(CF_META), key.as_bytes())?)
    }

    pub fn put_meta(&self, key: &str, value: &[u8]) -> Result<()> {
        self.db.put_cf(self.cf(CF_META), key.as_bytes(), value)?;
        Ok(())
    }

    /// Coloca (ou atualiza) a página na fila de embeddings.
    pub fn enqueue_embed(&self, url: &str, text: &str) -> Result<()> {
        let mut v = Vec::with_capacity(url.len() + 1 + text.len());
        v.extend_from_slice(url.as_bytes());
        v.push(0);
        v.extend_from_slice(text.as_bytes());
        let key = xxhash_rust::xxh3::xxh3_128(url.as_bytes()).to_be_bytes();
        self.db.put_cf(self.cf(CF_EMBED), key, v)?;
        Ok(())
    }

    /// Lê até `n` itens da fila (sem remover): (chave, url, texto).
    pub fn peek_embed(&self, n: usize) -> Result<Vec<(Vec<u8>, String, String)>> {
        let mut out = Vec::new();
        for entry in self
            .db
            .iterator_cf(self.cf(CF_EMBED), IteratorMode::Start)
            .take(n)
        {
            let (k, v) = entry?;
            let Some(i) = v.iter().position(|b| *b == 0) else {
                continue;
            };
            out.push((
                k.to_vec(),
                String::from_utf8_lossy(&v[..i]).into_owned(),
                String::from_utf8_lossy(&v[i + 1..]).into_owned(),
            ));
        }
        Ok(out)
    }

    pub fn remove_embed(&self, keys: &[Vec<u8>]) -> Result<()> {
        let mut batch = WriteBatch::default();
        for k in keys {
            batch.delete_cf(self.cf(CF_EMBED), k);
        }
        self.db.write(batch)?;
        Ok(())
    }

    /// Tamanho aproximado da fila de embeddings.
    pub fn embed_queue_len(&self) -> u64 {
        self.db
            .property_int_value_cf(self.cf(CF_EMBED), "rocksdb.estimate-num-keys")
            .ok()
            .flatten()
            .unwrap_or(0)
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
        ALL_CFS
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

    /// Contagem exata da fronteira: (total, prontas agora). Varre a CF inteira.
    pub fn frontier_counts(&self) -> Result<(u64, u64)> {
        let now = now_ms();
        let (mut total, mut ready) = (0u64, 0u64);
        for entry in self
            .db
            .iterator_cf(self.cf(CF_FRONTIER), IteratorMode::Start)
        {
            let (k, _) = entry?;
            total += 1;
            if u64::from_be_bytes(k[..8].try_into()?) <= now {
                ready += 1;
            }
        }
        Ok((total, ready))
    }

    /// Checkpoint consistente do banco em `dir` (hardlinks na mesma partição).
    pub fn checkpoint(&self, dir: &Path) -> Result<()> {
        self.flush()?;
        rocksdb::checkpoint::Checkpoint::new(&self.db)?.create_checkpoint(dir)?;
        Ok(())
    }

    pub fn flush(&self) -> Result<()> {
        for name in ALL_CFS {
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

        s.reschedule(&a, 1, now_ms() + 60_000, true).unwrap();
        assert!(s.pop_ready(10).unwrap().is_empty(), "ainda não está pronta");

        s.reschedule(&a, 3, now_ms(), true).unwrap();
        let items = s.pop_ready(10).unwrap();
        assert!(items[0].slotted);
        assert_eq!(items[0].depth, 3);
    }

    #[test]
    fn simhash_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path()).unwrap();
        let a = Url::parse("https://a.com.br/1").unwrap();
        let b = Url::parse("https://a.com.br/2").unwrap();
        let h = 0xDEAD_BEEF_CAFE_F00D_u64;
        s.put_simhash(&a, h, None).unwrap();
        assert!(
            s.find_near_duplicate(&a, h).unwrap().is_none(),
            "não é duplicata de si mesma"
        );
        assert_eq!(
            s.find_near_duplicate(&b, h ^ 0b101).unwrap(),
            Some(url_key(&a))
        );
        assert!(s.find_near_duplicate(&b, !h).unwrap().is_none());
        // trocar o hash remove o antigo
        s.put_simhash(&a, !h, Some(h)).unwrap();
        assert!(s.find_near_duplicate(&b, h).unwrap().is_none());
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    #[test]
    fn second_open_reports_lock() {
        let dir = tempfile::tempdir().unwrap();
        let _first = Store::open(dir.path()).unwrap();
        // abre direto (sem a espera) para ver a mensagem que o RocksDB dá
        let opts = {
            let mut o = Options::default();
            o.create_if_missing(true);
            o
        };
        let err = DB::open(&opts, dir.path())
            .err()
            .expect("deveria falhar com LOCK");
        assert!(is_lock_error(&err), "mensagem: {err}");
    }
}
