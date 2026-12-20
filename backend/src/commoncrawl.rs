//! Semente pelo Common Crawl: a lista de domínios do grafo de links mais recente, já ordenada
//! por centralidade harmônica (os mais linkados primeiro), filtrada para `.br`. A página
//! inicial de cada domínio entra na fila, com prioridade pela posição no ranking.
//!
//! O arquivo de ranks tem vários GiB, mas é lido em fluxo e a leitura para quando o limite de
//! domínios é atingido: nada fica salvo em disco além da fila.
//!
//! Formato (TSV, uma linha por domínio, cabeçalho com `#`):
//! `harmonicc_pos  harmonicc_val  pr_pos  pr_val  host_rev  [n_hosts]`
//! com o nome invertido: `br.com.globo` = `globo.com.br`.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

pub const GRAPH_INFO_URL: &str = "https://index.commoncrawl.org/graphinfo.json";
pub const DATA_BASE_URL: &str = "https://data.commoncrawl.org/projects/hyperlinkgraph";
const STATUS_FILE: &str = "commoncrawl.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CcStatus {
    pub running: bool,
    /// versão do grafo (ex.: cc-main-2026-sep-oct-nov)
    pub release: String,
    pub limit: u64,
    /// linhas lidas do arquivo de ranks
    pub scanned: u64,
    /// domínios que passaram no filtro (.br, não bloqueados)
    pub matched: u64,
    /// entraram na fila
    pub added: u64,
    /// já conhecidos pelo crawler
    pub known: u64,
    /// recusados pelos limites (armadilha, orçamento)
    pub rejected: u64,
    pub started_at: String,
    pub finished_at: String,
    pub error: Option<String>,
}

pub struct CommonCrawl {
    path: PathBuf,
    status: RwLock<CcStatus>,
    cancel: AtomicBool,
}

/// Domínio a partir do nome invertido do grafo (`br.com.globo` → `globo.com.br`).
pub fn unreverse(rev: &str) -> String {
    rev.rsplit('.').collect::<Vec<_>>().join(".")
}

/// Domínio de uma linha do arquivo de ranks, com a posição no ranking.
pub fn parse_line(line: &str) -> Option<(u64, String)> {
    if line.starts_with('#') {
        return None;
    }
    let mut cols = line.split('\t');
    let pos = cols.next()?.trim().parse().ok()?;
    let rev = cols.nth(3)?.trim();
    let host = unreverse(rev);
    let valid = !host.is_empty()
        && host.len() <= 253
        && host.contains('.')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    valid.then_some((pos, host.to_ascii_lowercase()))
}

/// Faixa da fila pela posição entre os domínios aceitos: os mais linkados vão antes.
pub fn bucket_for(matched_pos: u64) -> u8 {
    match matched_pos {
        0..10_000 => 2,
        10_000..60_000 => 3,
        _ => 4,
    }
}

impl CommonCrawl {
    pub fn new(data_dir: &std::path::Path) -> Self {
        let path = data_dir.join(STATUS_FILE);
        let mut status: CcStatus = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if status.running {
            // interrompida por um restart
            status.running = false;
            status
                .error
                .get_or_insert_with(|| "interrompida por um restart".into());
        }
        Self {
            path,
            status: RwLock::new(status),
            cancel: AtomicBool::new(false),
        }
    }

    pub fn status(&self) -> CcStatus {
        self.status.read().unwrap().clone()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    fn update(&self, f: impl FnOnce(&mut CcStatus)) {
        let mut s = self.status.write().unwrap();
        f(&mut s);
        if let Ok(b) = serde_json::to_vec_pretty(&*s) {
            let _ = std::fs::write(&self.path, b);
        }
    }

    /// Começa a importação em segundo plano. `false` se já há uma rodando.
    pub fn spawn(
        self: &Arc<Self>,
        crawler: Arc<crate::crawler::Crawler>,
        limit: u64,
        release: Option<String>,
    ) -> bool {
        {
            let mut s = self.status.write().unwrap();
            if s.running {
                return false;
            }
            *s = CcStatus {
                running: true,
                limit,
                started_at: chrono::Utc::now().to_rfc3339(),
                ..Default::default()
            };
        }
        self.cancel.store(false, Ordering::SeqCst);
        let me = self.clone();
        tokio::task::spawn_blocking(move || {
            crate::lower_priority();
            let res = me.run(&crawler, limit, release);
            me.update(|s| {
                s.running = false;
                s.finished_at = chrono::Utc::now().to_rfc3339();
                if let Err(e) = &res {
                    s.error = Some(format!("{e:#}"));
                }
            });
            match res {
                Ok(()) => {
                    let s = me.status();
                    info!(
                        versao = s.release,
                        lidas = s.scanned,
                        novas = s.added,
                        conhecidas = s.known,
                        "semente do Common Crawl concluída"
                    );
                }
                Err(e) => warn!("semente do Common Crawl: {e:#}"),
            }
        });
        true
    }

    fn run(
        &self,
        crawler: &crate::crawler::Crawler,
        limit: u64,
        release: Option<String>,
    ) -> Result<()> {
        let http = reqwest::blocking::Client::builder()
            .user_agent(crawler.user_agent())
            .connect_timeout(Duration::from_secs(30))
            .timeout(None)
            .build()?;
        let release = match release.filter(|r| !r.trim().is_empty()) {
            Some(r) => r.trim().to_owned(),
            None => latest_release(&http)?,
        };
        // uma URL completa também vale (espelho do arquivo ou versão específica)
        let url = if release.starts_with("http://") || release.starts_with("https://") {
            release.clone()
        } else {
            format!("{DATA_BASE_URL}/{release}/domain/{release}-domain-ranks.txt.gz")
        };
        self.update(|s| s.release = release.rsplit('/').next().unwrap_or(&release).to_owned());
        info!(%url, limite = limit, "semente do Common Crawl: lendo ranking de domínios");
        let resp = http
            .get(&url)
            .send()
            .and_then(|r| r.error_for_status())
            .with_context(|| format!("baixando {url}"))?;
        let reader = BufReader::with_capacity(1 << 20, flate2::read::MultiGzDecoder::new(resp));
        let (mut scanned, mut matched, mut added, mut known, mut rejected) =
            (0u64, 0u64, 0u64, 0u64, 0u64);
        let flush = |sc, m, a, k, r| {
            self.update(|s| {
                s.scanned = sc;
                s.matched = m;
                s.added = a;
                s.known = k;
                s.rejected = r;
            })
        };
        for line in reader.lines() {
            let line = line.context("lendo o arquivo de ranks")?;
            scanned += 1;
            if scanned % 200_000 == 0 {
                flush(scanned, matched, added, known, rejected);
                if self.cancel.load(Ordering::SeqCst) || crawler.stopping() {
                    self.update(|s| s.error = Some("cancelada".into()));
                    break;
                }
            }
            let Some((_pos, host)) = parse_line(&line) else {
                continue;
            };
            if !crawler.seed_host_ok(&host) {
                continue;
            }
            let bucket = bucket_for(matched);
            matched += 1;
            match crawler.seed_from_commoncrawl(&host, bucket)? {
                crate::store::Enqueued::Added => added += 1,
                crate::store::Enqueued::Seen => known += 1,
                crate::store::Enqueued::Rejected(_) => rejected += 1,
            }
            if limit > 0 && matched >= limit {
                break;
            }
        }
        flush(scanned, matched, added, known, rejected);
        Ok(())
    }
}

/// Versão mais recente do grafo de links.
pub fn latest_release(http: &reqwest::blocking::Client) -> Result<String> {
    #[derive(Deserialize)]
    struct Info {
        id: String,
    }
    let list: Vec<Info> = http
        .get(GRAPH_INFO_URL)
        .timeout(Duration::from_secs(30))
        .send()
        .and_then(|r| r.error_for_status())
        .context("lendo a lista de versões do grafo do Common Crawl")?
        .json()?;
    list.into_iter()
        .next()
        .map(|i| i.id)
        .context("lista de versões do grafo vazia")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rank_lines() {
        assert_eq!(
            parse_line("#harmonicc_pos\t#harmonicc_val\t#pr_pos\t#pr_val\t#host_rev\t#n_hosts"),
            None
        );
        assert_eq!(
            parse_line("1234\t1.5E7\t99\t0.001\tbr.com.globo\t812"),
            Some((1234, "globo.com.br".into()))
        );
        assert_eq!(
            parse_line("7\t2.0\t8\t0.1\tbr.gov.sp"),
            Some((7, "sp.gov.br".into()))
        );
        assert_eq!(parse_line("7\t2.0\t8\t0.1\tlocalhost"), None);
        assert_eq!(parse_line("x\t2.0\t8\t0.1\tbr.com.a"), None);
        assert_eq!(parse_line("7\t2.0\t8\t0.1\tbr.com.a b"), None);
    }

    #[test]
    fn buckets() {
        assert_eq!(bucket_for(0), 2);
        assert_eq!(bucket_for(30_000), 3);
        assert_eq!(bucket_for(500_000), 4);
    }
}
