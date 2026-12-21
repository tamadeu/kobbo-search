//! Laço principal: fronteira → politeness por host → robots → fetch → WARC → parse → índice.

use anyhow::Result;
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tracing::{debug, error, info, warn};

use crate::answer::AnswerService;
use crate::clickhouse::{ClickHouse, CrawlLogRow, LinkRow, Row, ts_now};
use crate::config::CrawlConfig;
use crate::embed::{self, Semantic};
use crate::index::{IndexDoc, Indexer, SearchService};
use crate::parse::parse_html;
use crate::rank::HostRanks;
use crate::robots::RobotsCache;
use crate::signals::Signals;
use crate::store::{FrontierItem, PageMeta, Store, now_ms};
use crate::urlnorm;
use crate::vectors::VectorIndex;
use crate::vocab::Vocab;
use crate::warc::{WarcResponse, WarcWriter};
use crate::{simhash, sitemap};

pub struct Crawler {
    cfg: CrawlConfig,
    store: Store,
    http: reqwest::Client,
    robots: RobotsCache,
    warc: WarcWriter,
    indexer: Indexer,
    ch: ClickHouse,
    /// host -> próximo horário livre (ms)
    host_next: Mutex<HashMap<String, u64>>,
    pages: AtomicU64,
    indexed: AtomicU64,
    errors: AtomicU64,
    stop: AtomicBool,
    /// semente pelo Common Crawl (status e cancelamento)
    pub cc: Arc<crate::commoncrawl::CommonCrawl>,
    paused: AtomicBool,
    in_flight: AtomicU64,
    started: Instant,
    started_at: String,
    recent: Mutex<VecDeque<RecentFetch>>,
    blocked: RwLock<HashSet<String>>,
    /// Contagem da fronteira calculada em segundo plano (total, prontas, quando)
    frontier_cache: RwLock<Option<(crate::store::FrontierCounts, Instant)>>,
    rank_running: AtomicBool,
    pub semantic: Arc<OnceLock<Arc<Semantic>>>,
    semantic_status: RwLock<String>,
    pub reranker: Arc<OnceLock<Arc<crate::rerank::Reranker>>>,
    rerank_status: RwLock<String>,
    pub vocab: Arc<Vocab>,
    pub dates: Arc<crate::pubdate::PubDates>,
    pub quality: Arc<crate::quality::QualityIndex>,
    pub langs: Arc<crate::lang::LangIndex>,
    pub signals: Arc<Signals>,
    embedded: AtomicU64,
    search: OnceLock<Arc<SearchService>>,
    backup_status: RwLock<BackupStatus>,
    s3: Option<crate::s3::Store>,
    /// limita o trabalho pesado de CPU (parse, indexação) ao número de núcleos
    cpu: Arc<Semaphore>,
}

/// Situação do último backup, para o painel.
#[derive(Clone, Default, Serialize)]
pub struct BackupStatus {
    pub running: bool,
    pub last_at: Option<String>,
    pub last_ok: Option<bool>,
    pub last_name: Option<String>,
    pub last_bytes: Option<u64>,
    pub last_error: Option<String>,
}

/// Recrawls respondidos com 304 (não mudou) e bytes que deixaram de ser baixados.
pub static NOT_MODIFIED: AtomicU64 = AtomicU64::new(0);
pub static BYTES_SAVED: AtomicU64 = AtomicU64::new(0);
/// Recrawls com texto igual ao anterior: não voltam para a fila de embeddings.
pub static EMBED_SKIPPED: AtomicU64 = AtomicU64::new(0);

const RECENT_MAX: usize = 300;
const META_PAUSED: &str = "paused";

/// Uma busca recente, para o painel admin.
#[derive(Clone, Serialize)]
pub struct RecentFetch {
    pub ts: String,
    pub url: String,
    pub host: String,
    pub status: u16,
    pub depth: u8,
    pub ms: u32,
    pub bytes: u64,
    pub indexed: bool,
    pub error: String,
}

#[derive(Serialize)]
pub struct CrawlerStats {
    pub version: &'static str,
    pub started_at: String,
    pub uptime_secs: u64,
    pub paused: bool,
    pub pages: u64,
    pub indexed: u64,
    pub errors: u64,
    pub in_flight: u64,
    pub max_concurrency: usize,
    pub pages_per_sec: f64,
    pub index_docs: u64,
    pub warc_pending_files: usize,
    pub warc_pending_bytes: u64,
    pub s3_enabled: bool,
    pub clickhouse_enabled: bool,
    pub blocked_hosts: usize,
    pub rank_running: bool,
    pub semantic_status: String,
    pub rerank_status: String,
    pub vectors: u64,
    pub embedded: u64,
    pub embed_queue: u64,
    pub vocab_words: usize,
    pub backup: BackupStatus,
    pub backup_enabled: bool,
    /// URLs recusadas pela fila: armadilhas, orçamento do site, variações de parâmetros,
    /// subdomínios demais
    pub rejected: RejectedCounts,
    /// recrawls respondidos com 304 desde o start, bytes economizados e embeddings evitados
    pub not_modified: u64,
    pub bytes_saved: u64,
    pub embed_skipped: u64,
}

#[derive(Serialize, Clone, Copy, Default)]
pub struct RejectedCounts {
    pub traps: u64,
    pub host_budget: u64,
    pub query_variants: u64,
    pub subdomains: u64,
}

impl RejectedCounts {
    pub fn now() -> Self {
        use crate::trap::*;
        Self {
            traps: TRAPS.load(Ordering::Relaxed),
            host_budget: OVER_HOST_BUDGET.load(Ordering::Relaxed),
            query_variants: OVER_QUERY_VARIANTS.load(Ordering::Relaxed),
            subdomains: OVER_SUBDOMAINS.load(Ordering::Relaxed),
        }
    }
}

#[derive(Serialize)]
pub struct ConfigView {
    pub user_agent: String,
    pub max_concurrency: usize,
    pub per_host_delay_ms: u64,
    pub max_depth: u8,
    pub allowed_host_suffixes: Vec<String>,
    pub recrawl_days: f64,
    pub recrawl_min_days: f64,
    pub recrawl_max_days: f64,
    pub follow_sitemaps: bool,
    pub rank_every_secs: u64,
    pub host_budget: u64,
    pub query_variants_max: u32,
    pub max_subdomains: u32,
    pub s3_bucket: String,
    pub data_dir: String,
}

struct Outcome {
    status: u16,
    bytes: u64,
    content_type: String,
    lang: String,
    out_links: u32,
    indexed: bool,
    error: String,
}

impl Outcome {
    fn error(status: u16, msg: impl Into<String>) -> Self {
        Self {
            status,
            bytes: 0,
            content_type: String::new(),
            lang: String::new(),
            out_links: 0,
            indexed: false,
            error: msg.into(),
        }
    }
}

impl Crawler {
    pub fn new(cfg: CrawlConfig) -> Result<Arc<Self>> {
        let store = Store::open(&cfg.storage.rocksdb_path())?;
        let http = reqwest::Client::builder()
            .user_agent(&cfg.user_agent)
            .timeout(Duration::from_secs(cfg.request_timeout_secs))
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::limited(5))
            .pool_max_idle_per_host(2)
            .build()?;
        let warc = WarcWriter::new(
            &cfg.storage.warc_path(),
            cfg.warc_rotate_bytes,
            &cfg.s3,
            format!("kobbo-search/{}", env!("CARGO_PKG_VERSION")),
        )?;
        let indexer = Indexer::open(&cfg.storage.index_path())?;
        let ch = ClickHouse::start(&cfg.clickhouse, http.clone());
        let robots = RobotsCache::new(cfg.robots_agent.clone());
        let semantic_on = cfg.semantic.semantic;
        let rerank_on = cfg.semantic.rerank;
        let cc = Arc::new(crate::commoncrawl::CommonCrawl::new(&cfg.storage.data_dir));
        let s3 = crate::s3::client(&cfg.s3).unwrap_or(None);
        let vocab_path = cfg.storage.vocab_path();
        let dates_path = cfg.storage.pubdates_path();
        let quality_path = cfg.storage.quality_path();
        let langs_path = cfg.storage.langs_path();
        let blocked: HashSet<String> = store.blocked_hosts()?.into_iter().collect();
        let paused = store.get_meta(META_PAUSED)?.is_some_and(|v| v == b"1");
        if paused {
            warn!("crawler iniciou PAUSADO (retome pelo admin)");
        }

        Ok(Arc::new(Self {
            cfg,
            store,
            http,
            robots,
            warc,
            indexer,
            ch,
            host_next: Mutex::new(HashMap::new()),
            pages: AtomicU64::new(0),
            indexed: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            cc,
            paused: AtomicBool::new(paused),
            in_flight: AtomicU64::new(0),
            started: Instant::now(),
            started_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            recent: Mutex::new(VecDeque::with_capacity(RECENT_MAX)),
            blocked: RwLock::new(blocked),
            frontier_cache: RwLock::new(None),
            rank_running: AtomicBool::new(false),
            semantic: Arc::new(OnceLock::new()),
            semantic_status: RwLock::new(if semantic_on {
                "aguardando".into()
            } else {
                "desligada".into()
            }),
            reranker: Arc::new(OnceLock::new()),
            rerank_status: RwLock::new(if rerank_on {
                "aguardando".into()
            } else {
                "desligado".into()
            }),
            vocab: Arc::new(Vocab::load(vocab_path)),
            dates: Arc::new(crate::pubdate::PubDates::load(dates_path)),
            quality: Arc::new(crate::quality::QualityIndex::load(quality_path)),
            langs: Arc::new(crate::lang::LangIndex::load(langs_path)),
            signals: Arc::new(Signals::default()),
            embedded: AtomicU64::new(0),
            search: OnceLock::new(),
            backup_status: RwLock::new(BackupStatus::default()),
            s3,
            cpu: Arc::new(Semaphore::new(crate::cpu_count())),
        }))
    }

    // ---------- reranker ----------

    /// Baixa/carrega o reranker em segundo plano; até lá a busca sai sem ele.
    fn spawn_reranker(self: Arc<Self>) {
        tokio::spawn(async move {
            let set_status = |s: &str| *self.rerank_status.write().unwrap() = s.to_owned();
            let sc = self.cfg.semantic.clone();
            let dir = self.cfg.storage.models_path().join(sc.rerank_dir_name());
            set_status("baixando modelo");
            if let Err(e) = crate::rerank::ensure_model(&dir, &sc.rerank_url()).await {
                warn!("modelo do reranker: {e:#}");
                set_status(&format!("erro ao baixar o modelo: {e}"));
                return;
            }
            set_status("carregando modelo");
            let on = crate::settings::load(&self.cfg.storage.data_dir)
                .rerank
                .unwrap_or(true);
            let (top, max_tokens, weight) = (sc.rerank_top, sc.rerank_max_tokens, sc.rerank_weight);
            let loaded = tokio::task::spawn_blocking(move || {
                crate::rerank::Reranker::load(&dir, max_tokens, top, weight)
            })
            .await;
            match loaded {
                Ok(Ok(r)) => {
                    r.set_enabled(on);
                    let _ = self.reranker.set(Arc::new(r));
                    set_status(if on { "pronto" } else { "desligado no admin" });
                    info!(top, ligado = on, "reranker pronto");
                }
                Ok(Err(e)) => {
                    warn!("carregando reranker: {e:#}");
                    set_status(&format!("erro: {e}"));
                }
                Err(e) => set_status(&format!("erro: {e}")),
            }
        });
    }

    /// HostRank de um site: (bônus, `None` se o rank ainda não o conhece; norma, 0 = desconhecido).
    fn host_rank(&self, host: &str) -> (Option<f32>, f32) {
        let Some(s) = self.search.get() else {
            return (None, 0.0);
        };
        let (norm, boost) = s.ranks.boost(host);
        ((norm > 0.0).then_some(boost), norm)
    }

    /// URLs deste site já na fila, orçamento dele e HostRank (norma).
    pub fn host_budget(&self, host: &str) -> anyhow::Result<(u64, u64, f32)> {
        let (_, norm) = self.host_rank(host);
        Ok((
            self.store.host_count(host)?,
            self.limits().budget_for(norm),
            norm,
        ))
    }

    /// Limites por site (armadilhas, orçamento, parâmetros, subdomínios).
    fn limits(&self) -> crate::trap::Limits {
        crate::trap::Limits {
            host_budget: self.cfg.host_budget,
            query_variants: self.cfg.query_variants_max,
            subdomains: self.cfg.max_subdomains,
        }
    }

    pub fn rerank_status(&self) -> String {
        self.rerank_status.read().unwrap().clone()
    }

    pub fn set_rerank_status(&self, s: &str) {
        *self.rerank_status.write().unwrap() = s.to_owned();
    }

    // ---------- busca semântica ----------

    /// Baixa/carrega o modelo, abre o índice vetorial e liga o worker de embeddings.
    fn spawn_semantic(self: Arc<Self>) {
        tokio::spawn(async move {
            let set_status = |s: &str| *self.semantic_status.write().unwrap() = s.to_owned();
            let sc = self.cfg.semantic.clone();
            let dir = self.cfg.storage.models_path().join(sc.model_dir_name());
            set_status("baixando modelo");
            if let Err(e) = embed::ensure_model(&dir, &sc.model_url()).await {
                warn!("modelo de embeddings: {e:#}");
                set_status(&format!("erro ao baixar o modelo: {e}"));
                return;
            }
            set_status("carregando modelo");
            // o valor salvo pelo admin (settings.json) vale mais que a variável
            let saved = crate::settings::load(&self.cfg.storage.data_dir).semantic_min_sim;
            let (vec_dir, max_tokens, min_sim) = (
                self.cfg.storage.vectors_path(),
                sc.embed_max_tokens,
                saved.unwrap_or(sc.semantic_min_sim),
            );
            let loaded = tokio::task::spawn_blocking(move || -> anyhow::Result<Semantic> {
                let embedder = embed::Embedder::load(&dir, max_tokens)?;
                let vectors = VectorIndex::open(&vec_dir, embedder.dims)?;
                Ok(Semantic::new(embedder, vectors, min_sim))
            })
            .await;
            let sem = match loaded {
                Ok(Ok(s)) => Arc::new(s),
                Ok(Err(e)) => {
                    warn!("carregando busca semântica: {e:#}");
                    set_status(&format!("erro: {e}"));
                    return;
                }
                Err(e) => {
                    set_status(&format!("erro: {e}"));
                    return;
                }
            };
            let _ = self.semantic.set(sem.clone());
            set_status("pronta");
            info!(vetores = sem.vectors.len(), "busca semântica pronta");

            // páginas coringa: agora e a cada 6 h (o índice cresce e muda)
            {
                let sem = sem.clone();
                tokio::spawn(async move {
                    loop {
                        let s = sem.clone();
                        match tokio::task::spawn_blocking(move || s.refresh_hubs()).await {
                            Ok(Ok(n)) => info!(paginas = n, "páginas coringa da semântica"),
                            Ok(Err(e)) => warn!("detectando páginas coringa: {e:#}"),
                            Err(e) => warn!("detectando páginas coringa: {e}"),
                        }
                        tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
                    }
                });
            }

            // primeira vez: gera vetores para o que já está no índice
            if sem.vectors.len() == 0 && self.store.embed_queue_len() == 0 {
                match self.enqueue_all_for_embedding().await {
                    Ok(n) if n > 0 => {
                        info!(paginas = n, "gerando embeddings das páginas já indexadas")
                    }
                    Ok(_) => {}
                    Err(e) => warn!("enfileirando embeddings: {e:#}"),
                }
            }
            self.embedding_worker(sem).await;
        });
    }

    async fn embedding_worker(self: Arc<Self>, sem: Arc<Semantic>) {
        let batch = self.cfg.semantic.embed_batch.max(1);
        while !self.stop.load(Ordering::SeqCst) {
            let items = match self.store.peek_embed(batch) {
                Ok(i) => i,
                Err(e) => {
                    warn!("fila de embeddings: {e:#}");
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    continue;
                }
            };
            if items.is_empty() {
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
            let sem2 = sem.clone();
            // cada item traz os trechos da página separados por CHUNK_SEP
            let per_page: Vec<usize> = items
                .iter()
                .map(|(_, _, t)| t.split(embed::CHUNK_SEP).count())
                .collect();
            let texts: Vec<String> = items
                .iter()
                .flat_map(|(_, _, t)| t.split(embed::CHUNK_SEP).map(str::to_owned))
                .collect();
            let res = tokio::task::spawn_blocking(move || {
                crate::lower_priority();
                sem2.embedder.embed(&texts)
            })
            .await;
            match res {
                Ok(Ok(vecs)) => {
                    let mut it = vecs.into_iter();
                    for ((_, url, _), n) in items.iter().zip(&per_page) {
                        let chunks: Vec<Vec<f32>> = it.by_ref().take(*n).collect();
                        if let Err(e) = sem.vectors.set_chunks(url, &chunks) {
                            warn!(url, "vetor: {e:#}");
                        }
                    }
                    self.embedded
                        .fetch_add(items.len() as u64, Ordering::Relaxed);
                }
                Ok(Err(e)) => warn!("embedding falhou (lote descartado): {e:#}"),
                Err(e) => warn!("embedding falhou (lote descartado): {e}"),
            }
            let keys: Vec<Vec<u8>> = items.into_iter().map(|(k, _, _)| k).collect();
            if let Err(e) = self.store.remove_embed(&keys) {
                warn!("fila de embeddings: {e:#}");
            }
        }
    }

    /// Coloca todas as páginas do índice na fila de embeddings. Retorna quantas.
    pub async fn enqueue_all_for_embedding(self: &Arc<Self>) -> anyhow::Result<usize> {
        let Some(svc) = self.search.get().cloned() else {
            anyhow::bail!("índice não aberto")
        };
        let me = self.clone();
        let chunks = self.cfg.semantic.embed_max_chunks;
        tokio::task::spawn_blocking(move || {
            let mut err = None;
            let n = svc.for_each_doc(|url, t, d, b| {
                if err.is_none() {
                    if let Err(e) = me
                        .store
                        .enqueue_embed(url, &embed::queue_text(t, d, b, chunks))
                    {
                        err = Some(e);
                    }
                }
            })?;
            match err {
                Some(e) => Err(e),
                None => Ok(n),
            }
        })
        .await?
    }

    fn save_side_indexes(&self) {
        self.vocab.save();
        self.dates.save();
        self.quality.save();
        self.langs.save();
        if let Some(s) = self.semantic.get() {
            match s.vectors.save() {
                Ok(true) => debug!(vetores = s.vectors.len(), "índice vetorial gravado"),
                Ok(false) => {}
                Err(e) => warn!("gravando índice vetorial: {e:#}"),
            }
        }
    }

    // ---------- backup ----------

    /// Faz um backup agora (um por vez).
    pub async fn backup_now(self: &Arc<Self>) -> anyhow::Result<crate::backup::BackupReport> {
        let Some(store) = self.s3.clone() else {
            anyhow::bail!("S3 não configurado (S3_ENDPOINT e chaves)")
        };
        {
            let mut st = self.backup_status.write().unwrap();
            anyhow::ensure!(!st.running, "já existe um backup em andamento");
            st.running = true;
        }
        let res = crate::backup::create(
            self.clone(),
            &self.cfg.storage,
            &store,
            self.cfg.backup.backup_keep,
        )
        .await;
        let mut st = self.backup_status.write().unwrap();
        st.running = false;
        st.last_at = Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        match &res {
            Ok(r) => {
                st.last_ok = Some(true);
                st.last_name = Some(r.name.clone());
                st.last_bytes = Some(r.bytes);
                st.last_error = None;
            }
            Err(e) => {
                st.last_ok = Some(false);
                st.last_error = Some(format!("{e:#}"));
                warn!("backup falhou: {e:#}");
            }
        }
        res
    }

    fn spawn_backups(self: &Arc<Self>) {
        let hours = self.cfg.backup.backup_every_hours;
        if hours == 0 || self.s3.is_none() {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            // primeiro backup 30 min depois de subir (dá tempo de estabilizar)
            tokio::time::sleep(Duration::from_secs(1800)).await;
            loop {
                let _ = me.backup_now().await;
                tokio::time::sleep(Duration::from_secs(hours * 3600)).await;
            }
        });
    }

    // ---------- controles usados pela área admin ----------

    pub fn data_dir(&self) -> &std::path::Path {
        &self.cfg.storage.data_dir
    }

    pub fn stats(&self, index_docs: u64) -> CrawlerStats {
        let pages = self.pages.load(Ordering::Relaxed);
        let up = self.started.elapsed();
        let (wf, wb) = self.warc.pending();
        CrawlerStats {
            version: env!("CARGO_PKG_VERSION"),
            started_at: self.started_at.clone(),
            uptime_secs: up.as_secs(),
            paused: self.paused.load(Ordering::Relaxed),
            pages,
            indexed: self.indexed.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
            in_flight: self.in_flight.load(Ordering::Relaxed),
            max_concurrency: self.cfg.max_concurrency,
            pages_per_sec: pages as f64 / up.as_secs_f64().max(1.0),
            index_docs,
            warc_pending_files: wf,
            warc_pending_bytes: wb,
            s3_enabled: self.warc.uploads_enabled(),
            clickhouse_enabled: self.ch.enabled(),
            blocked_hosts: self.blocked.read().unwrap().len(),
            rank_running: self.rank_running.load(Ordering::Relaxed),
            semantic_status: self.semantic_status.read().unwrap().clone(),
            rerank_status: self.rerank_status.read().unwrap().clone(),
            vectors: self
                .semantic
                .get()
                .map(|s| s.vectors.len() as u64)
                .unwrap_or(0),
            embedded: self.embedded.load(Ordering::Relaxed),
            embed_queue: self.store.embed_queue_len(),
            vocab_words: self.vocab.len(),
            backup: self.backup_status.read().unwrap().clone(),
            backup_enabled: self.s3.is_some(),
            rejected: RejectedCounts::now(),
            not_modified: NOT_MODIFIED.load(Ordering::Relaxed),
            bytes_saved: BYTES_SAVED.load(Ordering::Relaxed),
            embed_skipped: EMBED_SKIPPED.load(Ordering::Relaxed),
        }
    }

    pub fn config_view(&self) -> ConfigView {
        let c = &self.cfg;
        ConfigView {
            user_agent: c.user_agent.clone(),
            max_concurrency: c.max_concurrency,
            per_host_delay_ms: c.per_host_delay_ms,
            max_depth: c.max_depth,
            allowed_host_suffixes: c.allowed_host_suffixes.clone(),
            recrawl_days: c.recrawl_days,
            recrawl_min_days: c.recrawl_min_days,
            recrawl_max_days: c.recrawl_max_days,
            follow_sitemaps: c.follow_sitemaps,
            rank_every_secs: c.rank_every_secs,
            host_budget: c.host_budget,
            query_variants_max: c.query_variants_max,
            max_subdomains: c.max_subdomains,
            s3_bucket: c.s3.s3_bucket.clone(),
            data_dir: c.storage.data_dir.display().to_string(),
        }
    }

    /// Última contagem da fronteira: (total, prontas, idade em s). `None` até a
    /// primeira varredura terminar. Nunca bloqueia: a contagem roda em segundo plano.
    pub fn frontier_counts(&self) -> Option<(u64, u64, u64)> {
        self.frontier_cache
            .read()
            .unwrap()
            .map(|(c, at)| (c.total, c.ready, at.elapsed().as_secs()))
    }

    /// URLs por faixa de prioridade na última contagem.
    pub fn frontier_buckets(&self) -> Option<[u64; crate::store::BUCKETS]> {
        self.frontier_cache.read().unwrap().map(|(c, _)| c.buckets)
    }

    /// Recalcula a contagem da fronteira a cada minuto, fora das requisições HTTP.
    fn spawn_frontier_counter(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                let me2 = me.clone();
                let started = Instant::now();
                let res = tokio::task::spawn_blocking(move || me2.store.frontier_counts()).await;
                match res {
                    Ok(Ok(c)) => {
                        let total = c.total;
                        *me.frontier_cache.write().unwrap() = Some((c, Instant::now()));
                        let took = started.elapsed();
                        if took > Duration::from_secs(5) {
                            info!(
                                total,
                                segundos = took.as_secs(),
                                "contagem da fronteira demorou"
                            );
                        }
                    }
                    Ok(Err(e)) => warn!("contando a fronteira: {e:#}"),
                    Err(e) => warn!("contando a fronteira: {e}"),
                }
                // varreduras longas espaçam mais, para não competir com o crawl
                let pause = Duration::from_secs(60).max(started.elapsed() * 5);
                tokio::time::sleep(pause).await;
            }
        });
    }

    pub fn recent(&self, limit: usize, errors_only: bool) -> Vec<RecentFetch> {
        self.recent
            .lock()
            .unwrap()
            .iter()
            .rev()
            .filter(|r| !errors_only || !r.error.is_empty() || r.status >= 400)
            .take(limit)
            .cloned()
            .collect()
    }

    pub fn set_paused(&self, paused: bool) -> Result<()> {
        self.paused.store(paused, Ordering::SeqCst);
        self.store
            .put_meta(META_PAUSED, if paused { b"1" } else { b"0" })?;
        info!(paused, "estado do crawler alterado pelo admin");
        Ok(())
    }

    pub fn is_blocked(&self, host: &str) -> bool {
        let b = self.blocked.read().unwrap();
        // bloqueia também subdomínios: bloquear "site.com.br" pega "www.site.com.br"
        b.contains(host) || b.iter().any(|h| host.ends_with(&format!(".{h}")))
    }

    pub fn blocked_hosts(&self) -> Vec<String> {
        let mut v: Vec<String> = self.blocked.read().unwrap().iter().cloned().collect();
        v.sort();
        v
    }

    /// Bloqueia (ou libera) um host. Ao bloquear, remove as páginas dele do índice.
    pub fn set_host_blocked(&self, host: &str, blocked: bool) -> Result<()> {
        let host = host.trim().trim_start_matches("www.").to_ascii_lowercase();
        if host.is_empty() {
            return Ok(());
        }
        self.store.set_blocked(&host, blocked)?;
        if blocked {
            self.blocked.write().unwrap().insert(host.clone());
            self.indexer.delete_host(&host);
            self.indexer.delete_host(&format!("www.{host}"));
            self.indexer.commit()?;
        } else {
            self.blocked.write().unwrap().remove(&host);
        }
        info!(host, blocked, "host alterado pelo admin");
        Ok(())
    }

    pub fn remove_url(&self, raw: &str) -> Result<bool> {
        let Some(u) = urlnorm::parse_and_normalize(raw) else {
            return Ok(false);
        };
        self.indexer.delete(u.as_str());
        self.indexer.commit()?;
        Ok(true)
    }

    pub fn commit_index(&self) -> Result<()> {
        self.indexer.commit()
    }

    /// Dispara o HostRank em segundo plano. Retorna false se não há ClickHouse ou já roda.
    pub fn trigger_rank(self: &Arc<Self>) -> bool {
        if !self.ch.enabled() || self.rank_running.swap(true, Ordering::SeqCst) {
            return false;
        }
        let me = self.clone();
        tokio::spawn(async move {
            me.run_rank().await;
        });
        true
    }

    async fn run_rank(&self) {
        self.rank_running.store(true, Ordering::SeqCst);
        if let Err(e) = crate::rank::compute_from_clickhouse(
            &self.cfg.clickhouse,
            &self.http,
            &self.cfg.storage.hostrank_path(),
        )
        .await
        {
            warn!("HostRank falhou: {e:#}");
        }
        self.rank_running.store(false, Ordering::SeqCst);
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn user_agent(&self) -> &str {
        &self.cfg.user_agent
    }

    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Domínio vindo do Common Crawl que pode entrar: sufixo aceito, dentro do escopo, não
    /// bloqueado.
    pub fn seed_host_ok(&self, host: &str) -> bool {
        let suffix_ok = self
            .cfg
            .commoncrawl_suffixes
            .iter()
            .filter(|s| !s.is_empty())
            .any(|s| {
                let s = s.trim().trim_start_matches('.');
                host == s || host.ends_with(&format!(".{s}"))
            });
        if !suffix_ok || self.is_blocked(host) {
            return false;
        }
        url::Url::parse(&format!("https://{host}/"))
            .is_ok_and(|u| urlnorm::host_allowed(&u, &self.cfg.allowed_host_suffixes))
    }

    /// Página inicial de um domínio do Common Crawl na fila (com os limites por site).
    pub fn seed_from_commoncrawl(&self, host: &str, bucket: u8) -> Result<crate::store::Enqueued> {
        let Some(u) = urlnorm::parse_and_normalize(&format!("https://{host}/")) else {
            return Ok(crate::store::Enqueued::Rejected(crate::trap::Reject::Trap(
                "URL inválida",
            )));
        };
        self.store
            .enqueue_checked(&u, 0, bucket, &self.limits(), 0.0)
    }

    pub fn seed(&self, urls: &[String]) -> Result<usize> {
        let mut added = 0;
        for raw in urls {
            match urlnorm::parse_and_normalize(raw) {
                Some(u) if self.store.enqueue_if_new(&u, 0, crate::priority::TOP)? => added += 1,
                Some(_) => {}
                None => warn!(raw, "semente inválida"),
            }
        }
        Ok(added)
    }

    /// Reserva um horário no host. Retorna o horário reservado (pode ser agora).
    fn reserve_slot(&self, host: &str, delay_ms: u64) -> u64 {
        let now = now_ms();
        let mut map = self.host_next.lock().unwrap();
        let next = map.entry(host.to_owned()).or_insert(0);
        let slot = (*next).max(now);
        *next = slot + delay_ms;
        slot
    }

    fn push_host_back(&self, host: &str, until_ms: u64) {
        let mut map = self.host_next.lock().unwrap();
        let next = map.entry(host.to_owned()).or_insert(0);
        *next = (*next).max(until_ms);
    }

    pub async fn run(self: Arc<Self>) -> Result<()> {
        if !self.cfg.seeds.is_empty() {
            let n = self.seed(&self.cfg.seeds)?;
            info!(novas = n, "sementes carregadas");
        }
        self.warc.upload_pending();

        // commit periódico do índice
        {
            let me = self.clone();
            tokio::spawn(async move {
                let mut t = tokio::time::interval(Duration::from_secs(me.cfg.index_commit_secs));
                t.tick().await;
                loop {
                    t.tick().await;
                    let me2 = me.clone();
                    match tokio::task::spawn_blocking(move || me2.indexer.commit()).await {
                        Ok(Err(e)) => warn!("commit do índice falhou: {e:#}"),
                        Err(e) => warn!("commit do índice falhou: {e}"),
                        Ok(Ok(())) => {}
                    }
                }
            });
        }

        self.spawn_frontier_counter();
        self.spawn_backups();

        // serviço de busca (usado pela API e para popular vocabulário/vetores)
        let svc = Arc::new(
            SearchService::open(
                &self.cfg.storage.index_path(),
                HostRanks::load(self.cfg.storage.hostrank_path()),
                self.vocab.clone(),
                self.signals.clone(),
                self.semantic.clone(),
            )?
            .with_dates(self.dates.clone())
            .with_quality(self.quality.clone())
            .with_langs(self.langs.clone())
            .with_reranker(self.reranker.clone())
            .with_synonyms(Arc::new(crate::synonyms::Synonyms::load(
                self.cfg.storage.synonyms_path(),
            ))),
        );
        let _ = self.search.set(svc.clone());

        // notas vazias com índice cheio (1ª execução desta versão): nota provisória pelo texto
        // guardado (curto, repetitivo, sem título); a completa vem quando o crawler volta
        if self.quality.len() == 0 && svc.num_docs() > 0 {
            let (qi, s2) = (self.quality.clone(), svc.clone());
            tokio::task::spawn_blocking(move || {
                crate::lower_priority();
                let n = s2.for_each_doc(|url, title, _, body| {
                    let (words, top_word_share, unique_ratio) = crate::quality::word_stats(body);
                    let path = url::Url::parse(url)
                        .map(|u| u.path().trim_end_matches('/').to_owned())
                        .unwrap_or_default();
                    let f = crate::quality::Features {
                        has_title: !title.trim().is_empty(),
                        is_home: path.is_empty(),
                        words,
                        top_word_share,
                        unique_ratio,
                        ..Default::default()
                    };
                    qi.set(url, crate::quality::score(&f).0);
                });
                qi.save();
                info!(
                    paginas = n.unwrap_or(0),
                    "notas de qualidade provisórias calculadas"
                );
            });
        }

        // idiomas vazios com índice cheio (1ª execução desta versão): detecta pelo texto guardado
        // das páginas já indexadas; sem certeza, fica a tag declarada que está no índice
        if self.langs.len() == 0 && svc.num_docs() > 0 {
            let (li, s2) = (self.langs.clone(), svc.clone());
            tokio::task::spawn_blocking(move || {
                crate::lower_priority();
                let n = s2.for_each_doc(|url, title, _, body| {
                    let sample = format!("{title}. {body}");
                    if let Some(code) = crate::lang::detect_text(&sample) {
                        li.set(url, Some(code));
                    }
                });
                li.save();
                let pt = li.get_count(crate::lang::HOME_LANG);
                info!(
                    paginas = n.unwrap_or(0),
                    detectadas = li.len(),
                    em_portugues = pt,
                    "idiomas das páginas detectados pelo texto"
                );
            });
        }

        // datas vazias com índice cheio (1ª execução desta versão): as que estão na URL já valem;
        // as dos metadados chegam quando o crawler volta a cada página
        if self.dates.len() == 0 && svc.num_docs() > 0 {
            let (d, s2) = (self.dates.clone(), svc.clone());
            tokio::task::spawn_blocking(move || {
                let mut found = 0usize;
                let n = s2.for_each_doc(|url, _, _, _| {
                    if let Some(t) = url::Url::parse(url)
                        .ok()
                        .and_then(|u| crate::pubdate::from_url(&u))
                    {
                        d.set(url, Some(t));
                        found += 1;
                    }
                });
                d.save();
                info!(
                    paginas = n.unwrap_or(0),
                    com_data = found,
                    "datas de publicação tiradas das URLs"
                );
            });
        }

        // vocabulário vazio com índice cheio (1ª execução desta versão): popula a partir do índice
        if self.vocab.len() == 0 && svc.num_docs() > 0 {
            let (v, s2) = (self.vocab.clone(), svc.clone());
            tokio::task::spawn_blocking(move || {
                let n = s2
                    .for_each_doc(|_, t, d, b| v.add_document(t, d, b))
                    .unwrap_or(0);
                v.save();
                info!(
                    documentos = n,
                    palavras = v.len(),
                    "vocabulário montado a partir do índice"
                );
            });
        }

        if self.cfg.semantic.semantic {
            self.clone().spawn_semantic();
        }
        if self.cfg.semantic.rerank {
            self.clone().spawn_reranker();
        }

        // grava vocabulário e vetores de tempos em tempos
        {
            let me = self.clone();
            tokio::spawn(async move {
                let mut t = tokio::time::interval(Duration::from_secs(300));
                t.tick().await;
                loop {
                    t.tick().await;
                    let me2 = me.clone();
                    let _ = tokio::task::spawn_blocking(move || me2.save_side_indexes()).await;
                }
            });
        }

        // buscas populares e cliques (ClickHouse)
        if self.ch.enabled() {
            let me = self.clone();
            tokio::spawn(async move {
                match me.ch.ensure_schema().await {
                    Ok(()) => info!("tabelas do ClickHouse conferidas"),
                    Err(e) => warn!("schema do ClickHouse: {e:#}"),
                }
                tokio::time::sleep(Duration::from_secs(60)).await;
                loop {
                    match me.signals.refresh(&me.ch).await {
                        Ok((q, u)) => debug!(buscas = q, urls = u, "sinais de uso atualizados"),
                        Err(e) => debug!("sinais de uso: {e:#}"),
                    }
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                }
            });
        }

        // API/página de busca no mesmo processo
        if let Some(addr) = self.cfg.http_addr.clone().filter(|a| !a.is_empty()) {
            let me = self.clone();
            let ch = self.ch.clone();
            let answer = AnswerService::new(self.cfg.llm.clone());
            if let Some(a) = &answer {
                info!(modelo = a.model(), "resposta com IA ligada");
            }
            let svc2 = svc.clone();
            let ents = crate::entities::Entities::open(
                &self.cfg.storage.data_dir,
                self.cfg.entities.clone(),
            );
            ents.spawn_background();
            // cópia da base no S3; sem base local, restaura de lá
            ents.set_store(self.s3.clone());
            let data_dir = self.cfg.storage.data_dir.clone();
            // runtime próprio: o crawler, mesmo no pico, não segura as requisições da busca
            std::thread::Builder::new()
                .name("http".into())
                .spawn(move || {
                    let rt = match tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(crate::cpu_count().max(2))
                        .thread_name("http")
                        .enable_all()
                        .build()
                    {
                        Ok(rt) => rt,
                        Err(e) => {
                            error!("runtime do servidor HTTP: {e}");
                            return;
                        }
                    };
                    rt.block_on(async move {
                        crate::spawn_stall_watch("servidor HTTP");
                        if let Err(e) =
                            crate::server::serve(&addr, data_dir, svc2, Some(me), ch, answer, ents)
                                .await
                        {
                            error!("servidor HTTP parou: {e:#}");
                        }
                    });
                })?;
        }

        // HostRank periódico (precisa do grafo no ClickHouse)
        if self.ch.enabled() && self.cfg.rank_every_secs > 0 {
            let me = self.clone();
            tokio::spawn(async move {
                // primeira rodada depois de 10 min, para já existir algum grafo
                tokio::time::sleep(Duration::from_secs(600.min(me.cfg.rank_every_secs))).await;
                loop {
                    if !me.rank_running.swap(true, Ordering::SeqCst) {
                        me.run_rank().await;
                    }
                    tokio::time::sleep(Duration::from_secs(me.cfg.rank_every_secs)).await;
                }
            });
        }

        let sem = Arc::new(Semaphore::new(self.cfg.max_concurrency));
        let started = Instant::now();
        crate::spawn_stall_watch("crawler");
        // depois de reiniciar há muita página pronta de uma vez: a concorrência sobe
        // aos poucos (8 no início, máximo em 2 minutos) em vez de disparar tudo
        let ramp = |elapsed: Duration| -> usize {
            let max = self.cfg.max_concurrency;
            (8 + elapsed.as_secs() as usize * max / 120).min(max)
        };
        let mut last_report = Instant::now();
        let mut last_gc = Instant::now();

        while !self.stop.load(Ordering::SeqCst) {
            if self.cfg.max_pages > 0 && self.pages.load(Ordering::Relaxed) >= self.cfg.max_pages {
                info!("MAX_PAGES atingido");
                break;
            }
            if last_report.elapsed() >= Duration::from_secs(30) {
                let p = self.pages.load(Ordering::Relaxed);
                info!(
                    paginas = p,
                    indexadas = self.indexed.load(Ordering::Relaxed),
                    erros = self.errors.load(Ordering::Relaxed),
                    em_andamento = self.cfg.max_concurrency - sem.available_permits(),
                    por_seg = format!("{:.1}", p as f64 / started.elapsed().as_secs_f64()),
                    "progresso"
                );
                last_report = Instant::now();
            }
            if last_gc.elapsed() >= Duration::from_secs(300) {
                let cutoff = now_ms().saturating_sub(3_600_000);
                self.host_next.lock().unwrap().retain(|_, t| *t > cutoff);
                last_gc = Instant::now();
            }

            if self.paused.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }

            let in_use = self.cfg.max_concurrency - sem.available_permits();
            let allowed = ramp(started.elapsed());
            if in_use >= allowed {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
            let free = allowed - in_use;
            let items = self.store.pop_ready(free.min(512))?;
            if items.is_empty() {
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }

            for item in items {
                let Some(host) = item.url.host_str().map(str::to_owned) else {
                    continue;
                };
                if self.is_blocked(&host) {
                    continue; // sai da fronteira de vez
                }
                if !item.slotted {
                    let slot = self.reserve_slot(&host, self.cfg.per_host_delay_ms);
                    if slot > now_ms() {
                        self.store
                            .reschedule(&item.url, item.depth, slot, true, 0)?;
                        continue;
                    }
                }
                let permit = sem.clone().acquire_owned().await?;
                let me = self.clone();
                tokio::spawn(async move {
                    me.process(item, host).await;
                    drop(permit);
                });
            }
        }

        info!("parando: aguardando requisições em andamento");
        {
            let me = self.clone();
            let _ = tokio::task::spawn_blocking(move || me.save_side_indexes()).await;
        }
        // o Swarm mata o processo 10 s depois do sinal: espera no máximo 4 s pelas
        // páginas em andamento, grava o índice e deixa o envio do WARC para a próxima subida
        let wait = sem.acquire_many(self.cfg.max_concurrency as u32);
        if tokio::time::timeout(Duration::from_secs(4), wait)
            .await
            .is_err()
        {
            info!("parando sem esperar as páginas que ainda estavam baixando");
        }
        let me = self.clone();
        tokio::task::spawn_blocking(move || me.indexer.commit()).await??;
        self.warc.close_local()?;
        self.store.flush()?;
        // dá tempo do último lote do ClickHouse sair
        if self.ch.enabled() {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        info!(
            paginas = self.pages.load(Ordering::Relaxed),
            "crawler parado"
        );
        Ok(())
    }

    async fn process(self: &Arc<Self>, item: FrontierItem, host: String) {
        let started = Instant::now();
        self.in_flight.fetch_add(1, Ordering::Relaxed);
        let outcome = self.fetch_and_handle(&item, &host).await;
        self.in_flight.fetch_sub(1, Ordering::Relaxed);
        let outcome = outcome.unwrap_or_else(|e| Outcome::error(0, format!("{e:#}")));

        self.pages.fetch_add(1, Ordering::Relaxed);
        if !outcome.error.is_empty() {
            self.errors.fetch_add(1, Ordering::Relaxed);
            debug!(url = %item.url, err = outcome.error, "falha");
        }
        if outcome.indexed {
            self.indexed.fetch_add(1, Ordering::Relaxed);
        }
        {
            let mut recent = self.recent.lock().unwrap();
            if recent.len() >= RECENT_MAX {
                recent.pop_front();
            }
            recent.push_back(RecentFetch {
                ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                url: item.url.to_string(),
                host: host.clone(),
                status: outcome.status,
                depth: item.depth,
                ms: started.elapsed().as_millis() as u32,
                bytes: outcome.bytes,
                indexed: outcome.indexed,
                error: outcome.error.clone(),
            });
        }
        self.ch.send(Row::Crawl(CrawlLogRow {
            ts: ts_now(),
            url: item.url.to_string(),
            host,
            status: outcome.status,
            depth: item.depth,
            bytes: outcome.bytes,
            duration_ms: started.elapsed().as_millis() as u32,
            content_type: outcome.content_type,
            lang: outcome.lang,
            out_links: outcome.out_links,
            indexed: outcome.indexed as u8,
            error: outcome.error,
        }));
    }

    async fn fetch_and_handle(
        self: &Arc<Self>,
        item: &FrontierItem,
        host: &str,
    ) -> Result<Outcome> {
        let url = &item.url;

        let (robots, sitemaps) = self.robots.get(&self.http, &self.store, url).await;
        if self.cfg.follow_sitemaps && !sitemaps.is_empty() {
            tokio::spawn(self.clone().crawl_sitemaps(host.to_owned(), sitemaps));
        }
        if let Some(d) = robots.crawl_delay() {
            let d = d.as_millis() as u64;
            if d > self.cfg.per_host_delay_ms {
                self.push_host_back(host, now_ms() + d);
            }
        }
        if !robots.allowed(url) {
            return Ok(Outcome::error(0, "robots.txt"));
        }

        // recrawl: pergunta ao site se a página mudou desde a última visita
        let prev_ok = self
            .store
            .get_page(url)?
            .filter(|p| (200..300).contains(&p.status));
        let mut req = self.http.get(url.as_str());
        if let Some(p) = &prev_ok {
            if let Some(e) = &p.etag {
                req = req.header(reqwest::header::IF_NONE_MATCH, e.as_str());
            }
            if let Some(lm) = &p.last_modified {
                req = req.header(reqwest::header::IF_MODIFIED_SINCE, lm.as_str());
            }
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                // host lento/fora do ar: espera mais antes de tentar outra URL dele
                self.push_host_back(host, now_ms() + 30_000);
                return Ok(Outcome::error(0, e.to_string()));
            }
        };

        let status = resp.status();
        if status == reqwest::StatusCode::NOT_MODIFIED {
            if let Some(p) = prev_ok {
                return self.not_modified(item, p);
            }
        }
        if status.as_u16() == 429 || status.as_u16() == 503 {
            let retry = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(60)
                .min(3600);
            self.push_host_back(host, now_ms() + retry * 1000);
        }

        let final_url = urlnorm::normalize(resp.url().clone()).unwrap_or_else(|| url.clone());
        if final_url != *url {
            if !urlnorm::host_allowed(&final_url, &self.cfg.allowed_host_suffixes) {
                return Ok(Outcome::error(
                    status.as_u16(),
                    "redirect para host fora do escopo",
                ));
            }
            self.store.mark_seen(&final_url)?;
        }

        let headers = resp.headers().clone();
        let validator = |h: reqwest::header::HeaderName| {
            headers
                .get(h)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|v| !v.is_empty() && v.len() <= 200)
                .map(str::to_owned)
        };
        let (etag, last_modified) = if status.is_success() {
            (
                validator(reqwest::header::ETAG),
                validator(reqwest::header::LAST_MODIFIED),
            )
        } else {
            (None, None)
        };
        let content_type = headers
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !content_type.is_empty() && !content_type.contains("html") {
            return Ok(Outcome {
                content_type,
                ..Outcome::error(status.as_u16(), "não é HTML")
            });
        }
        let remote_ip = resp.remote_addr().map(|a| a.ip());

        // corpo com limite de tamanho
        let mut resp = resp;
        let mut body = Vec::new();
        let mut truncated = false;
        while let Some(chunk) = resp.chunk().await? {
            if body.len() + chunk.len() > self.cfg.max_body_bytes {
                body.extend_from_slice(&chunk[..self.cfg.max_body_bytes - body.len()]);
                truncated = true;
                break;
            }
            body.extend_from_slice(&chunk);
        }

        let (warc_file, warc_offset) = match self.warc.write_response(&WarcResponse {
            url: final_url.as_str(),
            status: status.as_u16(),
            reason: status.canonical_reason().unwrap_or(""),
            headers: &headers,
            body: &body,
            remote_ip,
        }) {
            Ok((f, o)) => (Some(f), Some(o)),
            Err(e) => {
                warn!("falha ao gravar WARC: {e:#}");
                (None, None)
            }
        };

        // trabalho pesado de CPU fora das threads assíncronas (que também atendem o resto)
        let (parsed, page_simhash, content_hash) = {
            let _cpu = self.cpu.acquire().await;
            tokio::task::block_in_place(|| {
                let html = decode_html(&body, &content_type);
                let parsed = parse_html(&final_url, &html);
                let sh = simhash::simhash(&parsed.text);
                let ch = xxhash_rust::xxh3::xxh3_64(parsed.text.as_bytes());
                (parsed, sh, ch)
            })
        };

        // links → fronteira e grafo
        let next_depth = item.depth.saturating_add(1);
        let src_host = final_url.host_str().unwrap_or_default().to_owned();
        let src = crate::priority::Source {
            quality: Some(parsed.quality),
            home_lang: parsed
                .lang
                .as_deref()
                .map(|l| crate::lang::base(l) == crate::lang::HOME_LANG),
        };
        let mut ranks: HashMap<String, (Option<f32>, f32)> = HashMap::new();
        let limits = self.limits();
        for link in &parsed.links {
            if next_depth <= self.cfg.max_depth
                && urlnorm::host_allowed(link, &self.cfg.allowed_host_suffixes)
                && !self.is_blocked(link.host_str().unwrap_or_default())
            {
                let host = link.host_str().unwrap_or_default();
                let (boost, norm) = match ranks.get(host) {
                    Some(b) => *b,
                    None => {
                        let b = self.host_rank(host);
                        ranks.insert(host.to_owned(), b);
                        b
                    }
                };
                let bucket = crate::priority::bucket(link, next_depth, src, boost);
                self.store
                    .enqueue_checked(link, next_depth, bucket, &limits, norm)?;
            }
            if self.ch.enabled() {
                self.ch.send(Row::Link(LinkRow {
                    ts: ts_now(),
                    src_host: src_host.clone(),
                    src_url: final_url.to_string(),
                    dst_host: link.host_str().unwrap_or_default().to_owned(),
                    dst_url: link.to_string(),
                }));
            }
        }

        // canonical diferente no mesmo host: indexa só a canônica
        let mut skip_reason = None;
        if let Some(canon) = &parsed.canonical {
            if *canon != final_url && canon.host_str() == final_url.host_str() {
                skip_reason = Some("canonical aponta para outra URL");
                let (boost, norm) = self.host_rank(canon.host_str().unwrap_or_default());
                let bucket = crate::priority::bucket(canon, item.depth, src, boost);
                self.store
                    .enqueue_checked(canon, item.depth, bucket, &self.limits(), norm)?;
            }
        }

        let prev = self.store.get_page(&final_url)?;
        let lang = parsed.lang.clone().unwrap_or_default();
        if !status.is_success() {
            skip_reason.get_or_insert("status não 2xx");
        } else if parsed.noindex {
            skip_reason.get_or_insert("noindex");
        } else if parsed.text.is_empty() {
            skip_reason.get_or_insert("sem texto");
        } else if parsed.soft_error {
            skip_reason.get_or_insert("página de erro com status 2xx (soft 404)");
        }

        // quase-duplicatas (mesmo conteúdo em outra URL)
        if skip_reason.is_none() {
            if let Some(h) = page_simhash {
                if self.store.find_near_duplicate(&final_url, h)?.is_some() {
                    skip_reason = Some("quase duplicada de outra página");
                } else {
                    self.store
                        .put_simhash(&final_url, h, prev.as_ref().and_then(|p| p.simhash))?;
                }
            }
        }

        let should_index = skip_reason.is_none();
        if should_index {
            let title = parsed.title.as_deref().unwrap_or_default();
            let desc = parsed.description.as_deref().unwrap_or_default();
            let _cpu = self.cpu.acquire().await;
            tokio::task::block_in_place(|| -> Result<()> {
                self.vocab.add_document(title, desc, &parsed.text);
                self.dates.set(final_url.as_str(), parsed.published);
                self.quality.set(final_url.as_str(), parsed.quality);
                self.langs.set(final_url.as_str(), parsed.lang.as_deref());
                // texto igual ao da última visita: os vetores de antes continuam valendo
                let unchanged = prev.as_ref().is_some_and(|p| {
                    (200..300).contains(&p.status) && p.content_hash == Some(content_hash)
                });
                if unchanged {
                    EMBED_SKIPPED.fetch_add(1, Ordering::Relaxed);
                }
                if self.cfg.semantic.semantic && !unchanged {
                    self.store.enqueue_embed(
                        final_url.as_str(),
                        &embed::queue_text(
                            title,
                            desc,
                            &parsed.text,
                            self.cfg.semantic.embed_max_chunks,
                        ),
                    )?;
                }
                self.indexer.upsert(&IndexDoc {
                    url: final_url.as_str(),
                    host: &src_host,
                    title,
                    description: desc,
                    body: &parsed.text,
                    lang: &lang,
                    fetched_at: chrono::Utc::now().timestamp(),
                })
            })?;
        } else if prev.is_some() {
            // estava no índice e deixou de valer
            self.indexer.delete(final_url.as_str());
        }

        // recrawl adaptativo: mudou → volta mais cedo; igual → espaça
        let recrawl_secs = self.next_recrawl_secs(prev.as_ref(), content_hash, status.as_u16());
        if let Some(secs) = recrawl_secs {
            let bucket = crate::priority::recrawl_bucket(Some(parsed.quality), should_index, secs);
            self.store.reschedule(
                &final_url,
                item.depth,
                now_ms() + secs * 1000,
                false,
                bucket,
            )?;
        }

        self.store.put_page(
            &final_url,
            &PageMeta {
                url: final_url.to_string(),
                status: status.as_u16(),
                fetched_at: chrono::Utc::now().timestamp(),
                content_type: Some(content_type.clone()).filter(|c| !c.is_empty()),
                title: parsed.title.clone(),
                bytes: body.len(),
                warc_file,
                warc_offset,
                out_links: parsed.links.len(),
                depth: item.depth,
                simhash: page_simhash,
                content_hash: Some(content_hash),
                recrawl_secs,
                etag,
                last_modified,
            },
        )?;

        let mut error = String::new();
        if truncated {
            error.push_str("corpo truncado");
        }
        if let Some(r) = skip_reason {
            debug!(url = %final_url, motivo = r, "não indexada");
        }
        Ok(Outcome {
            status: status.as_u16(),
            bytes: body.len() as u64,
            content_type,
            lang,
            out_links: parsed.links.len() as u32,
            indexed: should_index,
            error,
        })
    }

    /// Resposta 304: a página não mudou. Nada de baixar, analisar ou reindexar; só espaça o
    /// próximo recrawl como se o conteúdo fosse igual.
    fn not_modified(&self, item: &FrontierItem, prev: PageMeta) -> Result<Outcome> {
        NOT_MODIFIED.fetch_add(1, Ordering::Relaxed);
        BYTES_SAVED.fetch_add(prev.bytes as u64, Ordering::Relaxed);
        let url = &item.url;
        let recrawl_secs = prev
            .content_hash
            .and_then(|h| self.next_recrawl_secs(Some(&prev), h, 200));
        if let Some(secs) = recrawl_secs {
            let quality = self.quality.get(url.as_str());
            let bucket = crate::priority::recrawl_bucket(quality, quality.is_some(), secs);
            self.store
                .reschedule(url, item.depth, now_ms() + secs * 1000, false, bucket)?;
        }
        self.store.put_page(
            url,
            &PageMeta {
                fetched_at: chrono::Utc::now().timestamp(),
                recrawl_secs,
                ..prev
            },
        )?;
        Ok(Outcome {
            status: 304,
            bytes: 0,
            content_type: String::new(),
            lang: String::new(),
            out_links: 0,
            indexed: false,
            error: String::new(),
        })
    }

    /// Próximo intervalo de recrawl em segundos (`None` = não buscar de novo).
    fn next_recrawl_secs(
        &self,
        prev: Option<&PageMeta>,
        content_hash: u64,
        status: u16,
    ) -> Option<u64> {
        if self.cfg.recrawl_days <= 0.0 {
            return None;
        }
        let day = 86_400.0;
        let min = self.cfg.recrawl_min_days * day;
        let max = self.cfg.recrawl_max_days.max(self.cfg.recrawl_min_days) * day;
        match status {
            200..=299 => {}
            500..=599 => return Some(min as u64), // instabilidade: tenta de novo
            _ => return None,                     // 3xx final, 404, 410…: não volta
        }
        let secs = match prev.and_then(|p| Some((p.recrawl_secs?, p.content_hash?))) {
            Some((last, old_hash)) if old_hash != content_hash => last as f64 / 2.0,
            Some((last, _)) => last as f64 * 2.0,
            None => self.cfg.recrawl_days * day,
        };
        Some(secs.clamp(min, max) as u64)
    }

    /// Baixa os sitemaps do host e coloca as URLs na fronteira.
    async fn crawl_sitemaps(self: Arc<Self>, host: String, initial: Vec<String>) {
        const MAX_FILES: usize = 50;
        let mut queue: Vec<String> = initial.into_iter().take(5).collect();
        let mut fetched = 0usize;
        let mut accepted = 0usize;
        while let Some(sm) = queue.pop() {
            if fetched >= MAX_FILES
                || accepted >= self.cfg.sitemap_max_urls
                || self.stop.load(Ordering::SeqCst)
            {
                break;
            }
            fetched += 1;
            tokio::time::sleep(Duration::from_millis(self.cfg.per_host_delay_ms)).await;
            let parsed = match sitemap::fetch(&self.http, &sm).await {
                Ok(p) => p,
                Err(e) => {
                    debug!(sitemap = sm, "sitemap falhou: {e:#}");
                    continue;
                }
            };
            for loc in parsed.locs {
                if parsed.is_index {
                    if queue.len() + fetched < MAX_FILES {
                        queue.push(loc);
                    }
                    continue;
                }
                let Some(u) = urlnorm::parse_and_normalize(&loc) else {
                    continue;
                };
                // o protocolo de sitemaps só vale para URLs do próprio host
                if u.host_str() != Some(host.as_str()) {
                    continue;
                }
                let (boost, norm) = self.host_rank(host.as_str());
                let bucket =
                    crate::priority::bucket(&u, 1, crate::priority::Source::default(), boost);
                if self
                    .store
                    .enqueue_checked(&u, 1, bucket, &self.limits(), norm)
                    .is_ok_and(|e| e == crate::store::Enqueued::Added)
                {
                    accepted += 1;
                    if accepted >= self.cfg.sitemap_max_urls {
                        break;
                    }
                }
            }
        }
        if accepted > 0 {
            info!(host, arquivos = fetched, novas = accepted, "sitemaps lidos");
        }
    }
}

/// Decodifica o HTML usando o charset do cabeçalho, do <meta> ou UTF-8.
fn decode_html(body: &[u8], content_type: &str) -> String {
    let from_header = content_type
        .split(';')
        .find_map(|p| p.trim().strip_prefix("charset="))
        .map(|c| c.trim_matches('"').to_owned());
    let from_meta = || {
        let head = String::from_utf8_lossy(&body[..body.len().min(2048)]).to_ascii_lowercase();
        let i = head.find("charset=")?;
        let rest = head[i + 8..].trim_start_matches(['"', '\'']);
        let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))?;
        Some(rest[..end].to_owned())
    };
    let label = from_header.or_else(from_meta);
    let enc = label
        .and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    let (text, _, _) = enc.decode(body);
    text.into_owned()
}

#[cfg(test)]
mod tests {
    use super::decode_html;

    #[test]
    fn decodes_latin1_from_meta() {
        let mut body = b"<meta charset=\"iso-8859-1\"><p>".to_vec();
        body.extend_from_slice(&[0x61, 0xe7, 0xe3, 0x6f]); // "ação"
        assert!(decode_html(&body, "text/html").contains("ação"));
    }

    #[test]
    fn header_charset_wins() {
        let body = [0x63, 0xe9, 0x75]; // "céu" em latin1
        assert_eq!(decode_html(&body, "text/html; charset=ISO-8859-1"), "céu");
    }
}

impl crate::backup::Snapshot for Crawler {
    fn snapshot_into(&self, dir: &std::path::Path) -> anyhow::Result<()> {
        let storage = &self.cfg.storage;
        self.store.checkpoint(&dir.join("rocksdb"))?;
        self.indexer.commit()?;
        crate::backup::copy_tantivy(&storage.index_path(), &dir.join("index-v2"))?;
        if let Some(sem) = self.semantic.get() {
            sem.vectors.save_copy(&dir.join("vectors"))?;
        }
        self.vocab.save();
        if let Some(users) = crate::userdata::global() {
            users.checkpoint(&dir.join(crate::userdata::DIR))?;
        }
        for f in [
            "vocab.tsv",
            "hostrank.tsv",
            "pubdates.tsv",
            "quality.tsv",
            "langs.tsv",
            "synonyms.json",
            crate::settings::FILE,
        ] {
            let p = storage.data_dir.join(f);
            if p.exists() {
                std::fs::copy(&p, dir.join(f))?;
            }
        }
        Ok(())
    }
}
