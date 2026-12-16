//! Laço principal: fronteira → politeness por host → robots → fetch → WARC → parse → índice.

use anyhow::Result;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tracing::{debug, info, warn};

use crate::clickhouse::{ClickHouse, CrawlLogRow, LinkRow, Row, ts_now};
use crate::config::CrawlConfig;
use crate::index::{IndexDoc, Indexer, SearchService};
use crate::parse::parse_html;
use crate::rank::HostRanks;
use crate::robots::RobotsCache;
use crate::store::{FrontierItem, PageMeta, Store, now_ms};
use crate::urlnorm;
use crate::warc::{WarcResponse, WarcWriter};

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
        }))
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn seed(&self, urls: &[String]) -> Result<usize> {
        let mut added = 0;
        for raw in urls {
            match urlnorm::parse_and_normalize(raw) {
                Some(u) if self.store.enqueue_if_new(&u, 0)? => added += 1,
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
                    if let Err(e) = me.indexer.commit() {
                        warn!("commit do índice falhou: {e:#}");
                    }
                }
            });
        }

        // API/página de busca no mesmo processo
        if let Some(addr) = self.cfg.http_addr.clone().filter(|a| !a.is_empty()) {
            let svc = SearchService::open(
                &self.cfg.storage.index_path(),
                HostRanks::load(self.cfg.storage.hostrank_path()),
            )?;
            tokio::spawn(async move {
                if let Err(e) = crate::server::serve(&addr, Arc::new(svc)).await {
                    warn!("servidor HTTP parou: {e:#}");
                }
            });
        }

        // HostRank periódico (precisa do grafo no ClickHouse)
        if self.ch.enabled() && self.cfg.rank_every_secs > 0 {
            let me = self.clone();
            tokio::spawn(async move {
                // primeira rodada depois de 10 min, para já existir algum grafo
                tokio::time::sleep(Duration::from_secs(600.min(me.cfg.rank_every_secs))).await;
                loop {
                    if let Err(e) = crate::rank::compute_from_clickhouse(
                        &me.cfg.clickhouse,
                        &me.http,
                        &me.cfg.storage.hostrank_path(),
                    )
                    .await
                    {
                        warn!("HostRank falhou: {e:#}");
                    }
                    tokio::time::sleep(Duration::from_secs(me.cfg.rank_every_secs)).await;
                }
            });
        }

        let sem = Arc::new(Semaphore::new(self.cfg.max_concurrency));
        let started = Instant::now();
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

            let free = sem.available_permits();
            if free == 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
            let items = self.store.pop_ready(free.min(512))?;
            if items.is_empty() {
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }

            for item in items {
                let Some(host) = item.url.host_str().map(str::to_owned) else {
                    continue;
                };
                if !item.slotted {
                    let slot = self.reserve_slot(&host, self.cfg.per_host_delay_ms);
                    if slot > now_ms() {
                        self.store.reschedule(&item.url, item.depth, slot)?;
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
        let _all = sem.acquire_many(self.cfg.max_concurrency as u32).await?;
        self.indexer.commit()?;
        self.warc.finish().await?;
        self.store.flush()?;
        // dá tempo do último lote do ClickHouse sair
        if self.ch.enabled() {
            tokio::time::sleep(Duration::from_secs(6)).await;
        }
        info!(
            paginas = self.pages.load(Ordering::Relaxed),
            "crawler parado"
        );
        Ok(())
    }

    async fn process(&self, item: FrontierItem, host: String) {
        let started = Instant::now();
        let outcome = self.fetch_and_handle(&item, &host).await;
        let outcome = outcome.unwrap_or_else(|e| Outcome::error(0, format!("{e:#}")));

        self.pages.fetch_add(1, Ordering::Relaxed);
        if !outcome.error.is_empty() {
            self.errors.fetch_add(1, Ordering::Relaxed);
            debug!(url = %item.url, err = outcome.error, "falha");
        }
        if outcome.indexed {
            self.indexed.fetch_add(1, Ordering::Relaxed);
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

    async fn fetch_and_handle(&self, item: &FrontierItem, host: &str) -> Result<Outcome> {
        let url = &item.url;

        let robots = self.robots.get(&self.http, &self.store, url).await;
        if let Some(d) = robots.crawl_delay() {
            let d = d.as_millis() as u64;
            if d > self.cfg.per_host_delay_ms {
                self.push_host_back(host, now_ms() + d);
            }
        }
        if !robots.allowed(url) {
            return Ok(Outcome::error(0, "robots.txt"));
        }

        let resp = match self.http.get(url.as_str()).send().await {
            Ok(r) => r,
            Err(e) => {
                // host lento/fora do ar: espera mais antes de tentar outra URL dele
                self.push_host_back(host, now_ms() + 30_000);
                return Ok(Outcome::error(0, e.to_string()));
            }
        };

        let status = resp.status();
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

        let html = decode_html(&body, &content_type);
        let parsed = parse_html(&final_url, &html);

        // links → fronteira e grafo
        let next_depth = item.depth.saturating_add(1);
        let src_host = final_url.host_str().unwrap_or_default().to_owned();
        for link in &parsed.links {
            if next_depth <= self.cfg.max_depth
                && urlnorm::host_allowed(link, &self.cfg.allowed_host_suffixes)
            {
                self.store.enqueue_if_new(link, next_depth)?;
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
        let mut is_duplicate = false;
        if let Some(canon) = &parsed.canonical {
            if *canon != final_url && canon.host_str() == final_url.host_str() {
                is_duplicate = true;
                self.store.enqueue_if_new(canon, item.depth)?;
            }
        }

        let lang = parsed.lang.clone().unwrap_or_default();
        let should_index =
            status.is_success() && !parsed.noindex && !is_duplicate && !parsed.text.is_empty();
        if should_index {
            self.indexer.upsert(&IndexDoc {
                url: final_url.as_str(),
                host: &src_host,
                title: parsed.title.as_deref().unwrap_or_default(),
                description: parsed.description.as_deref().unwrap_or_default(),
                body: &parsed.text,
                lang: &lang,
                fetched_at: chrono::Utc::now().timestamp(),
            })?;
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
            },
        )?;

        Ok(Outcome {
            status: status.as_u16(),
            bytes: body.len() as u64,
            content_type,
            lang,
            out_links: parsed.links.len() as u32,
            indexed: should_index,
            error: if truncated {
                "corpo truncado".into()
            } else {
                String::new()
            },
        })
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
