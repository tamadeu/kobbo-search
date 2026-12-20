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
/// Contadores dos limites por site (URLs por host, subdomínios por domínio, variações de
/// parâmetros por caminho).
const CF_BUDGET: &str = "budget";
const ALL_CFS: [&str; 9] = [
    CF_SEEN,
    CF_FRONTIER,
    CF_PAGES,
    CF_ROBOTS,
    CF_SIMHASH,
    CF_BLOCKED,
    CF_META,
    CF_EMBED,
    CF_BUDGET,
];

/// Resultado de `enqueue_checked`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enqueued {
    Added,
    Seen,
    Rejected(crate::trap::Reject),
}

fn budget_key(kind: u8, part: &[u8]) -> Vec<u8> {
    let mut k = Vec::with_capacity(2 + part.len());
    k.push(kind);
    k.push(0);
    k.extend_from_slice(part);
    k
}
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
    /// Validadores HTTP da última resposta 2xx, para o recrawl perguntar "mudou?"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct FrontierCounts {
    pub total: u64,
    pub ready: u64,
    pub buckets: [u64; BUCKETS],
}

pub struct FrontierItem {
    pub url: Url,
    pub depth: u8,
    /// Já recebeu um horário próprio na agenda do host (pode buscar direto).
    pub slotted: bool,
}

const SLOTTED: u8 = 0x80;
/// Faixas de prioridade da fronteira (0 = mais alta: horário já reservado na agenda do host).
pub const BUCKETS: usize = 8;
/// Parte de cada busca na fronteira reservada a cada faixa quando há fila: as faixas baixas
/// andam devagar, mas nunca param de vez. A sobra vai para as faixas mais altas.
const BUCKET_SHARE: [f32; BUCKETS] = [1.0, 0.35, 0.22, 0.14, 0.1, 0.07, 0.05, 0.03];
const META_FRONTIER_V2: &str = "frontier_v2";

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
        let store = Self {
            db,
            seq,
            enqueue_lock: Mutex::new(()),
        };
        store.migrate_frontier()?;
        Ok(store)
    }

    fn cf(&self, name: &str) -> &rocksdb::ColumnFamily {
        self.db.cf_handle(name).expect("column family existe")
    }

    /// Chave da fronteira: [faixa de prioridade][pronta em (ms)][sequência]. Dentro de cada
    /// faixa a ordem é por horário; `pop_ready` percorre as faixas da mais alta para a mais baixa.
    fn frontier_key(&self, bucket: u8, ready_at_ms: u64) -> [u8; 17] {
        let mut k = [0u8; 17];
        k[0] = bucket.min(BUCKETS as u8 - 1);
        k[1..9].copy_from_slice(&ready_at_ms.to_be_bytes());
        k[9..].copy_from_slice(&self.seq.fetch_add(1, Ordering::Relaxed).to_be_bytes());
        k
    }

    /// Fronteira do formato antigo (só horário, 16 bytes) → faixas de prioridade. Roda uma
    /// vez; a faixa sai da profundidade guardada.
    fn migrate_frontier(&self) -> Result<()> {
        if self.get_meta(META_FRONTIER_V2)?.is_some() {
            return Ok(());
        }
        let cf = self.cf(CF_FRONTIER);
        let mut batch = WriteBatch::default();
        let mut moved = 0u64;
        for entry in self.db.iterator_cf(cf, IteratorMode::Start) {
            let (k, v) = entry?;
            if k.len() != 16 || v.is_empty() {
                continue;
            }
            let ready_at = u64::from_be_bytes(k[..8].try_into()?);
            let depth = v[0] & !SLOTTED;
            let bucket = if v[0] & SLOTTED != 0 {
                0
            } else {
                crate::priority::bucket_for_depth(depth)
            };
            batch.delete_cf(cf, &k);
            batch.put_cf(cf, self.frontier_key(bucket, ready_at), &v);
            moved += 1;
            if batch.len() >= 20_000 {
                self.db.write(std::mem::take(&mut batch))?;
            }
        }
        if !batch.is_empty() {
            self.db.write(batch)?;
        }
        self.put_meta(META_FRONTIER_V2, b"1")?;
        if moved > 0 {
            tracing::info!(
                urls = moved,
                "fronteira convertida para faixas de prioridade"
            );
        }
        Ok(())
    }

    fn frontier_value(url: &Url, depth: u8, slotted: bool) -> Vec<u8> {
        let mut v = Vec::with_capacity(1 + url.as_str().len());
        v.push((depth & !SLOTTED) | if slotted { SLOTTED } else { 0 });
        v.extend_from_slice(url.as_str().as_bytes());
        v
    }

    /// Coloca a URL na fronteira se ela nunca foi vista. Retorna true se entrou.
    pub fn enqueue_if_new(&self, url: &Url, depth: u8, bucket: u8) -> Result<bool> {
        let key = url_key(url);
        let _guard = self.enqueue_lock.lock().unwrap();
        if self.db.get_pinned_cf(self.cf(CF_SEEN), key)?.is_some() {
            return Ok(false);
        }
        let mut batch = WriteBatch::default();
        batch.put_cf(self.cf(CF_SEEN), key, []);
        batch.put_cf(
            self.cf(CF_FRONTIER),
            self.frontier_key(bucket, now_ms()),
            Self::frontier_value(url, depth, false),
        );
        self.db.write(batch)?;
        Ok(true)
    }

    fn get_count(&self, key: &[u8]) -> Result<u64> {
        Ok(self
            .db
            .get_pinned_cf(self.cf(CF_BUDGET), key)?
            .and_then(|v| v.as_ref().try_into().ok().map(u64::from_le_bytes))
            .unwrap_or(0))
    }

    /// Quantas URLs deste host já entraram na fila (desde que os limites existem).
    pub fn host_count(&self, host: &str) -> Result<u64> {
        self.get_count(&budget_key(b'h', host.as_bytes()))
    }

    /// Como `enqueue_if_new`, mas recusa armadilhas e respeita os limites por site.
    /// `rank_norm`: HostRank normalizado do host (0 = desconhecido).
    pub fn enqueue_checked(
        &self,
        url: &Url,
        depth: u8,
        bucket: u8,
        limits: &crate::trap::Limits,
        rank_norm: f32,
    ) -> Result<Enqueued> {
        use crate::trap::Reject;
        let key = url_key(url);
        let _guard = self.enqueue_lock.lock().unwrap();
        if self.db.get_pinned_cf(self.cf(CF_SEEN), key)?.is_some() {
            return Ok(Enqueued::Seen);
        }
        let reject = |r: Reject| {
            r.count();
            Ok(Enqueued::Rejected(r))
        };
        if let Some(why) = crate::trap::trap_reason(url) {
            return reject(Reject::Trap(why));
        }
        let host = url.host_str().unwrap_or_default();
        let hkey = budget_key(b'h', host.as_bytes());
        let hcount = self.get_count(&hkey)?;
        let budget = limits.budget_for(rank_norm);
        if budget > 0 && hcount >= budget {
            return reject(Reject::HostBudget);
        }
        // host novo: conta como subdomínio do domínio dele
        let domain = crate::trap::domain_of(host);
        let dkey = (hcount == 0 && limits.subdomains > 0 && domain != host)
            .then(|| budget_key(b'd', domain.as_bytes()));
        let dcount = match &dkey {
            Some(k) => {
                let n = self.get_count(k)?;
                if n >= limits.subdomains as u64 {
                    return reject(Reject::Subdomains);
                }
                Some(n)
            }
            None => None,
        };
        // variações de parâmetros do mesmo caminho
        let pkey = (url.query().is_some() && limits.query_variants > 0).then(|| {
            let mut h = xxhash_rust::xxh3::Xxh3::new();
            h.update(host.as_bytes());
            h.update(url.path().as_bytes());
            budget_key(b'p', &h.digest().to_be_bytes())
        });
        let pcount = match &pkey {
            Some(k) => {
                let n = self.get_count(k)?;
                if n >= limits.query_variants as u64 {
                    return reject(Reject::QueryVariants);
                }
                Some(n)
            }
            None => None,
        };
        let mut batch = WriteBatch::default();
        batch.put_cf(self.cf(CF_SEEN), key, []);
        batch.put_cf(
            self.cf(CF_FRONTIER),
            self.frontier_key(bucket, now_ms()),
            Self::frontier_value(url, depth, false),
        );
        let budget_cf = self.cf(CF_BUDGET);
        batch.put_cf(budget_cf, &hkey, (hcount + 1).to_le_bytes());
        if let (Some(k), Some(n)) = (&dkey, dcount) {
            batch.put_cf(budget_cf, k, (n + 1).to_le_bytes());
        }
        if let (Some(k), Some(n)) = (&pkey, pcount) {
            batch.put_cf(budget_cf, k, (n + 1).to_le_bytes());
        }
        self.db.write(batch)?;
        Ok(Enqueued::Added)
    }

    /// Marca uma URL como vista sem colocá-la na fronteira (ex: destino de redirect).
    pub fn mark_seen(&self, url: &Url) -> Result<()> {
        self.db.put_cf(self.cf(CF_SEEN), url_key(url), [])?;
        Ok(())
    }

    /// Devolve uma URL à fronteira para `ready_at_ms`. `slotted` indica que o horário
    /// já foi reservado na agenda do host (politeness; vai para a faixa 0); recrawls usam
    /// `false` e a faixa que receberem.
    pub fn reschedule(
        &self,
        url: &Url,
        depth: u8,
        ready_at_ms: u64,
        slotted: bool,
        bucket: u8,
    ) -> Result<()> {
        let bucket = if slotted { 0 } else { bucket.max(1) };
        self.db.put_cf(
            self.cf(CF_FRONTIER),
            self.frontier_key(bucket, ready_at_ms),
            Self::frontier_value(url, depth, slotted),
        )?;
        Ok(())
    }

    /// Retira da fronteira até `limit` URLs que já podem ser buscadas, das faixas mais altas
    /// para as mais baixas. Primeiro cada faixa leva sua parte (`BUCKET_SHARE`), depois a sobra
    /// vai em ordem de prioridade.
    pub fn pop_ready(&self, limit: usize) -> Result<Vec<FrontierItem>> {
        let now = now_ms();
        let cf = self.cf(CF_FRONTIER);
        let mut out = Vec::new();
        let mut batch = WriteBatch::default();
        let mut taken = [0usize; BUCKETS];
        for pass in 0..2 {
            for b in 0..BUCKETS {
                if out.len() >= limit {
                    break;
                }
                let cap = if pass == 0 {
                    ((limit as f32 * BUCKET_SHARE[b]).ceil() as usize).max(1)
                } else {
                    limit
                };
                let mut seen = 0usize;
                let iter = self.db.iterator_cf(
                    cf,
                    IteratorMode::From(&[b as u8], rocksdb::Direction::Forward),
                );
                for entry in iter {
                    let (k, v) = entry?;
                    if k.len() != 17 || k[0] != b as u8 {
                        break;
                    }
                    let ready_at = u64::from_be_bytes(k[1..9].try_into()?);
                    if ready_at > now {
                        break;
                    }
                    seen += 1;
                    // na segunda volta, pula o que a primeira já levou desta faixa
                    if seen <= taken[b] {
                        continue;
                    }
                    if taken[b] >= cap || out.len() >= limit {
                        break;
                    }
                    batch.delete_cf(cf, &k);
                    taken[b] += 1;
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

    /// Contagem exata da fronteira: total, prontas agora e total por faixa. Varre a CF inteira.
    pub fn frontier_counts(&self) -> Result<FrontierCounts> {
        let now = now_ms();
        let mut c = FrontierCounts::default();
        for entry in self
            .db
            .iterator_cf(self.cf(CF_FRONTIER), IteratorMode::Start)
        {
            let (k, _) = entry?;
            if k.len() != 17 {
                continue;
            }
            c.total += 1;
            c.buckets[(k[0] as usize).min(BUCKETS - 1)] += 1;
            if u64::from_be_bytes(k[1..9].try_into()?) <= now {
                c.ready += 1;
            }
        }
        Ok(c)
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
        assert!(s.enqueue_if_new(&a, 0, 1).unwrap());
        assert!(!s.enqueue_if_new(&a, 0, 1).unwrap());

        let items = s.pop_ready(10).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, a);
        assert!(s.pop_ready(10).unwrap().is_empty());

        assert!(!items[0].slotted);

        s.reschedule(&a, 1, now_ms() + 60_000, true, 5).unwrap();
        assert!(s.pop_ready(10).unwrap().is_empty(), "ainda não está pronta");

        s.reschedule(&a, 3, now_ms(), true, 5).unwrap();
        let items = s.pop_ready(10).unwrap();
        assert!(items[0].slotted);
        assert_eq!(items[0].depth, 3);
    }

    #[test]
    fn priority_buckets_and_shares() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path()).unwrap();
        let u = |b: u8, i: usize| Url::parse(&format!("https://b{b}.com.br/{i}")).unwrap();
        // 50 URLs na faixa 7 entram antes de 50 na faixa 1
        for i in 0..50 {
            s.enqueue_if_new(&u(7, i), 2, 7).unwrap();
        }
        for i in 0..50 {
            s.enqueue_if_new(&u(1, i), 2, 1).unwrap();
        }
        let c = s.frontier_counts().unwrap();
        assert_eq!((c.total, c.buckets[1], c.buckets[7]), (100, 50, 50));
        let got = s.pop_ready(20).unwrap();
        assert_eq!(got.len(), 20);
        let low = got
            .iter()
            .filter(|i| i.url.host_str() == Some("b7.com.br"))
            .count();
        // a faixa baixa leva só a parte dela (3% de 20 → 1), a alta leva o resto
        assert_eq!(low, 1, "{low}");
        // nada é perdido: o resto continua lá
        assert_eq!(s.frontier_counts().unwrap().total, 80);
        let mut all = got.len();
        loop {
            let g = s.pop_ready(64).unwrap();
            if g.is_empty() {
                break;
            }
            all += g.len();
        }
        assert_eq!(all, 100);
    }

    #[test]
    fn limits_and_traps() {
        use crate::trap::{Limits, Reject};
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path()).unwrap();
        let lim = Limits {
            host_budget: 5,
            query_variants: 3,
            subdomains: 2,
        };
        let u = |x: &str| Url::parse(x).unwrap();
        // orçamento do host
        for i in 0..5 {
            assert_eq!(
                s.enqueue_checked(&u(&format!("https://a.com.br/{i}")), 1, 3, &lim, 0.0)
                    .unwrap(),
                Enqueued::Added
            );
        }
        assert_eq!(
            s.enqueue_checked(&u("https://a.com.br/x"), 1, 3, &lim, 0.0)
                .unwrap(),
            Enqueued::Rejected(Reject::HostBudget)
        );
        // com HostRank o orçamento é maior
        assert_eq!(
            s.enqueue_checked(&u("https://a.com.br/x"), 1, 3, &lim, 5.0)
                .unwrap(),
            Enqueued::Added
        );
        assert_eq!(s.host_count("a.com.br").unwrap(), 6);
        // já vista
        assert_eq!(
            s.enqueue_checked(&u("https://a.com.br/x"), 1, 3, &lim, 5.0)
                .unwrap(),
            Enqueued::Seen
        );
        // variações de parâmetros do mesmo caminho
        for i in 0..3 {
            assert_eq!(
                s.enqueue_checked(&u(&format!("https://b.com.br/l?cor={i}")), 1, 3, &lim, 0.0)
                    .unwrap(),
                Enqueued::Added
            );
        }
        assert_eq!(
            s.enqueue_checked(&u("https://b.com.br/l?cor=9"), 1, 3, &lim, 0.0)
                .unwrap(),
            Enqueued::Rejected(Reject::QueryVariants)
        );
        // subdomínios (DNS curinga)
        for sub in ["x", "y"] {
            assert_eq!(
                s.enqueue_checked(
                    &u(&format!("https://{sub}.curinga.com.br/")),
                    1,
                    3,
                    &lim,
                    0.0
                )
                .unwrap(),
                Enqueued::Added
            );
        }
        assert_eq!(
            s.enqueue_checked(&u("https://z.curinga.com.br/"), 1, 3, &lim, 0.0)
                .unwrap(),
            Enqueued::Rejected(Reject::Subdomains)
        );
        // um subdomínio que já existe continua aceitando páginas
        assert_eq!(
            s.enqueue_checked(&u("https://x.curinga.com.br/2"), 1, 3, &lim, 0.0)
                .unwrap(),
            Enqueued::Added
        );
        // armadilha
        assert!(matches!(
            s.enqueue_checked(&u("https://c.com.br/a/b/a/b"), 1, 3, &lim, 0.0)
                .unwrap(),
            Enqueued::Rejected(Reject::Trap(_))
        ));
    }

    #[test]
    fn migrates_old_frontier() {
        let dir = tempfile::tempdir().unwrap();
        {
            let s = Store::open(dir.path()).unwrap();
            // grava no formato antigo e apaga a marca da conversão
            let mut k = [0u8; 16];
            k[..8].copy_from_slice(&now_ms().to_be_bytes());
            k[8..].copy_from_slice(&7u64.to_be_bytes());
            let a = Url::parse("https://velha.com.br/").unwrap();
            s.db.put_cf(s.cf(CF_FRONTIER), k, Store::frontier_value(&a, 1, false))
                .unwrap();
            s.db.delete_cf(s.cf(CF_META), META_FRONTIER_V2).unwrap();
        }
        let s = Store::open(dir.path()).unwrap();
        let c = s.frontier_counts().unwrap();
        assert_eq!(c.total, 1);
        let got = s.pop_ready(5).unwrap();
        assert_eq!(got[0].url.as_str(), "https://velha.com.br/");
        assert_eq!(got[0].depth, 1);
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
