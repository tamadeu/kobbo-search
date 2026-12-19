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

#[derive(Serialize)]
pub struct SearchLogRow {
    pub ts: String,
    pub query: String,
    pub norm: String,
    pub results: u64,
    pub took_ms: u32,
    pub page: u16,
    pub semantic: u8,
    pub corrected: String,
}

#[derive(Serialize)]
pub struct ClickLogRow {
    pub ts: String,
    pub query: String,
    pub norm: String,
    pub url: String,
    pub host: String,
    pub position: u16,
}

pub enum Row {
    Crawl(CrawlLogRow),
    Link(LinkRow),
    Search(SearchLogRow),
    Click(ClickLogRow),
}

#[derive(Clone)]
pub struct ClickHouse {
    tx: Option<mpsc::Sender<Row>>,
    reader: Option<(reqwest::Client, ClickHouseConfig, String)>,
}

const BATCH_ROWS: usize = 5_000;
const FLUSH_EVERY: Duration = Duration::from_secs(5);

impl ClickHouse {
    pub fn start(cfg: &ClickHouseConfig, http: reqwest::Client) -> Self {
        let Some(url) = cfg.clickhouse_url.clone().filter(|u| !u.is_empty()) else {
            return Self {
                tx: None,
                reader: None,
            };
        };
        let (tx, rx) = mpsc::channel(50_000);
        tokio::spawn(run(url.clone(), cfg.clone(), http.clone(), rx));
        Self {
            tx: Some(tx),
            reader: Some((http, cfg.clone(), url)),
        }
    }

    pub fn disabled() -> Self {
        Self {
            tx: None,
            reader: None,
        }
    }

    pub fn database(&self) -> String {
        self.reader
            .as_ref()
            .map(|r| r.1.clickhouse_database.clone())
            .unwrap_or_default()
    }

    /// Cria banco e tabelas se não existirem (sql/clickhouse.sql embutido no binário).
    pub async fn ensure_schema(&self) -> anyhow::Result<()> {
        let Some((http, cfg, url)) = &self.reader else {
            return Ok(());
        };
        for stmt in schema_statements(&cfg.clickhouse_database) {
            let resp = http
                .post(url)
                .header("X-ClickHouse-User", &cfg.clickhouse_user)
                .header("X-ClickHouse-Key", &cfg.clickhouse_password)
                .body(stmt)
                .timeout(Duration::from_secs(30))
                .send()
                .await
                .map_err(|e| anyhow::anyhow!("ClickHouse: {}", error_chain(&e)))?;
            if !resp.status().is_success() {
                let t = resp.text().await.unwrap_or_default();
                anyhow::bail!(
                    "criando schema: {}",
                    t.chars().take(300).collect::<String>()
                );
            }
        }
        Ok(())
    }

    /// Executa um SELECT e devolve as linhas (formato TabSeparated).
    pub async fn query_tsv(&self, sql: impl Into<String>) -> anyhow::Result<Vec<Vec<String>>> {
        let sql: String = sql.into();
        let Some((http, cfg, url)) = &self.reader else {
            anyhow::bail!("ClickHouse não configurado")
        };
        let resp = http
            .post(url)
            .header("X-ClickHouse-User", &cfg.clickhouse_user)
            .header("X-ClickHouse-Key", &cfg.clickhouse_password)
            .body(format!("{sql} FORMAT TabSeparated"))
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("ClickHouse: {}", error_chain(&e)))?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            anyhow::bail!(
                "ClickHouse {status}: {}",
                text.chars().take(300).collect::<String>()
            );
        }
        Ok(text
            .lines()
            .map(|l| l.split('\t').map(unescape_tsv).collect())
            .collect())
    }

    /// Executa um comando sem resposta tabular (INSERT ... FORMAT JSONEachRow, etc.).
    pub async fn exec(&self, sql: impl Into<String>) -> anyhow::Result<()> {
        let Some((http, cfg, url)) = &self.reader else {
            anyhow::bail!("ClickHouse não configurado")
        };
        let resp = http
            .post(url)
            .header("X-ClickHouse-User", &cfg.clickhouse_user)
            .header("X-ClickHouse-Key", &cfg.clickhouse_password)
            .body(sql.into())
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("ClickHouse: {}", error_chain(&e)))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!(
                "ClickHouse {status}: {}",
                text.chars().take(300).collect::<String>()
            );
        }
        Ok(())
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
    let mut searches = Vec::new();
    let mut clicks = Vec::new();
    let mut tick = tokio::time::interval(FLUSH_EVERY);
    loop {
        tokio::select! {
            row = rx.recv() => match row {
                Some(Row::Crawl(r)) => crawl.push(r),
                Some(Row::Link(r)) => links.push(r),
                Some(Row::Search(r)) => searches.push(r),
                Some(Row::Click(r)) => clicks.push(r),
                None => {
                    flush(&http, &url, &cfg, "crawl_log", &mut crawl).await;
                    flush(&http, &url, &cfg, "links", &mut links).await;
                    flush(&http, &url, &cfg, "search_log", &mut searches).await;
                    flush(&http, &url, &cfg, "click_log", &mut clicks).await;
                    return;
                }
            },
            _ = tick.tick() => {
                flush(&http, &url, &cfg, "crawl_log", &mut crawl).await;
                flush(&http, &url, &cfg, "links", &mut links).await;
                flush(&http, &url, &cfg, "search_log", &mut searches).await;
                flush(&http, &url, &cfg, "click_log", &mut clicks).await;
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

/// Comandos do sql/clickhouse.sql (sem comentários), com o banco configurado.
pub fn schema_statements(db: &str) -> Vec<String> {
    include_str!("../sql/clickhouse.sql")
        .replace("kobbo_search", db)
        .split(';')
        .map(|stmt| {
            stmt.lines()
                .filter(|l| !l.trim_start().starts_with("--"))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|s| !s.trim().is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn schema_has_all_tables() {
        let s = super::schema_statements("meu_db");
        assert_eq!(s.len(), 7, "{s:#?}");
        assert!(s[0].contains("CREATE DATABASE IF NOT EXISTS meu_db"));
        for t in [
            "crawl_log",
            "links",
            "search_log",
            "click_log",
            "eval_judgments",
            "eval_runs",
        ] {
            assert!(s.iter().any(|x| x.contains(&format!("meu_db.{t}"))), "{t}");
        }
        assert!(!s.iter().any(|x| x.contains("kobbo_search")));
    }

    #[test]
    fn tsv_unescape() {
        assert_eq!(super::unescape_tsv("a\\tb\\\\c"), "a\tb\\c");
    }
}

fn unescape_tsv(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('0') => out.push('\0'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Timestamp no formato aceito por DateTime64(3).
pub fn ts_now() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string()
}
