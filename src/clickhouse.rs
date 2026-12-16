//! Envio assíncrono de logs de crawl e do grafo de links para o ClickHouse
//! (HTTP + JSONEachRow, em lotes). Opcional: sem CLICKHOUSE_URL nada é enviado.

use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;
use tracing::{error, warn};

static LAST_WARN_MS: AtomicU64 = AtomicU64::new(0);

/// "erro: causa: causa raiz" — o Display do reqwest esconde o motivo real.
pub fn error_chain(e: &(dyn std::error::Error + 'static)) -> String {
    let mut out = e.to_string();
    let mut cur = e.source();
    while let Some(c) = cur {
        let msg = c.to_string();
        if !out.contains(&msg) {
            out.push_str(": ");
            out.push_str(&msg);
        }
        cur = c.source();
    }
    out
}

use crate::config::ClickHouseConfig;

#[derive(Serialize)]
pub struct CrawlLogRow {
    pub ts: String,
    pub url: String,
    pub host: String,
    pub status: u16,
    pub depth: u8,
    pub bytes: u64,
    pub duration_ms: u32,
    pub content_type: String,
    pub lang: String,
    pub out_links: u32,
    pub indexed: u8,
    pub error: String,
}

#[derive(Serialize)]
pub struct LinkRow {
    pub ts: String,
    pub src_host: String,
    pub src_url: String,
    pub dst_host: String,
    pub dst_url: String,
}

pub enum Row {
    Crawl(CrawlLogRow),
    Link(LinkRow),
}

#[derive(Clone)]
pub struct ClickHouse {
    tx: Option<mpsc::Sender<Row>>,
}

const BATCH_ROWS: usize = 5_000;
const FLUSH_EVERY: Duration = Duration::from_secs(5);

impl ClickHouse {
    pub fn start(cfg: &ClickHouseConfig, http: reqwest::Client) -> Self {
        let Some(url) = cfg.clickhouse_url.clone().filter(|u| !u.is_empty()) else {
            return Self { tx: None };
        };
        let (tx, rx) = mpsc::channel(50_000);
        tokio::spawn(run(url, cfg.clone(), http, rx));
        Self { tx: Some(tx) }
    }

    pub fn send(&self, row: Row) {
        if let Some(tx) = &self.tx {
            // Descarta se a fila estiver cheia: log nunca pode travar o crawler.
            let _ = tx.try_send(row);
        }
    }

    pub fn enabled(&self) -> bool {
        self.tx.is_some()
    }
}

async fn run(
    url: String,
    cfg: ClickHouseConfig,
    http: reqwest::Client,
    mut rx: mpsc::Receiver<Row>,
) {
    let mut crawl = Vec::new();
    let mut links = Vec::new();
    let mut tick = tokio::time::interval(FLUSH_EVERY);
    loop {
        tokio::select! {
            row = rx.recv() => match row {
                Some(Row::Crawl(r)) => crawl.push(r),
                Some(Row::Link(r)) => links.push(r),
                None => {
                    flush(&http, &url, &cfg, "crawl_log", &mut crawl).await;
                    flush(&http, &url, &cfg, "links", &mut links).await;
                    return;
                }
            },
            _ = tick.tick() => {
                flush(&http, &url, &cfg, "crawl_log", &mut crawl).await;
                flush(&http, &url, &cfg, "links", &mut links).await;
            }
        }
        if crawl.len() >= BATCH_ROWS {
            flush(&http, &url, &cfg, "crawl_log", &mut crawl).await;
        }
        if links.len() >= BATCH_ROWS * 10 {
            flush(&http, &url, &cfg, "links", &mut links).await;
        }
    }
}

async fn flush<T: Serialize>(
    http: &reqwest::Client,
    url: &str,
    cfg: &ClickHouseConfig,
    table: &str,
    rows: &mut Vec<T>,
) {
    if rows.is_empty() {
        return;
    }
    let mut body = Vec::with_capacity(rows.len() * 200);
    for r in rows.iter() {
        if serde_json::to_writer(&mut body, r).is_ok() {
            body.push(b'\n');
        }
    }
    let query = format!(
        "INSERT INTO {}.{table} FORMAT JSONEachRow",
        cfg.clickhouse_database
    );
    let res = http
        .post(url)
        .query(&[
            ("query", query.as_str()),
            ("date_time_input_format", "best_effort"),
        ])
        .header("X-ClickHouse-User", &cfg.clickhouse_user)
        .header("X-ClickHouse-Key", &cfg.clickhouse_password)
        .body(body)
        .timeout(Duration::from_secs(30))
        .send()
        .await;
    match res {
        Ok(r) if r.status().is_success() => {}
        Ok(r) => {
            let status = r.status();
            let text = r.text().await.unwrap_or_default();
            error!(table, %status, "ClickHouse recusou o lote: {}", text.chars().take(300).collect::<String>());
        }
        Err(e) => {
            // no máximo um aviso por minuto, com a causa real (DNS, conexão recusada…)
            let now = crate::store::now_ms();
            let last = LAST_WARN_MS.load(Ordering::Relaxed);
            if now.saturating_sub(last) >= 60_000 {
                LAST_WARN_MS.store(now, Ordering::Relaxed);
                warn!(
                    table,
                    url,
                    "ClickHouse indisponível (lotes descartados): {}",
                    error_chain(&e)
                );
            }
        }
    }
    rows.clear();
}

/// Timestamp no formato aceito por DateTime64(3).
pub fn ts_now() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string()
}
