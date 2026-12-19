//! PageRank por host (HostRank).
//!
//! O grafo vem da tabela `links` do ClickHouse, agregado por host: cada host que
//! aponta para outro conta um "voto" (links internos não contam). O resultado vai
//! para `$DATA_DIR/hostrank.tsv`, que a busca recarrega sozinha quando muda.

use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};
use tracing::{info, warn};

use crate::config::ClickHouseConfig;

const DAMPING: f64 = 0.85;
const MAX_ITERS: usize = 50;
const TOLERANCE: f64 = 1e-9;
/// Peso do HostRank no score final: score = bm25 * (1 + W * ln(1 + rank * N))
const BOOST_WEIGHT: f32 = 0.3;

/// PageRank clássico com redistribuição da massa dos nós sem saída.
/// `edges` são pares (origem, destino) já sem duplicatas.
pub fn pagerank(n: usize, edges: &[(u32, u32)]) -> Vec<f64> {
    if n == 0 {
        return vec![];
    }
    let mut out_deg = vec![0u32; n];
    for &(s, _) in edges {
        out_deg[s as usize] += 1;
    }
    let base = (1.0 - DAMPING) / n as f64;
    let mut rank = vec![1.0 / n as f64; n];
    let mut next = vec![0.0; n];
    for _ in 0..MAX_ITERS {
        let dangling: f64 = (0..n).filter(|&i| out_deg[i] == 0).map(|i| rank[i]).sum();
        let fill = base + DAMPING * dangling / n as f64;
        next.iter_mut().for_each(|x| *x = fill);
        for &(s, d) in edges {
            next[d as usize] += DAMPING * rank[s as usize] / out_deg[s as usize] as f64;
        }
        let delta: f64 = rank.iter().zip(&next).map(|(a, b)| (a - b).abs()).sum();
        std::mem::swap(&mut rank, &mut next);
        if delta < TOLERANCE {
            break;
        }
    }
    rank
}

/// Busca o grafo de hosts no ClickHouse, calcula e grava o TSV. Retorna nº de hosts.
pub async fn compute_from_clickhouse(
    cfg: &ClickHouseConfig,
    http: &reqwest::Client,
    out: &Path,
) -> Result<usize> {
    let url = cfg
        .clickhouse_url
        .as_deref()
        .filter(|u| !u.is_empty())
        .context("CLICKHOUSE_URL não configurado")?;
    let query = format!(
        "SELECT src_host, dst_host FROM {}.links \
         WHERE src_host != dst_host AND src_host != '' AND dst_host != '' \
         GROUP BY src_host, dst_host FORMAT TabSeparated",
        cfg.clickhouse_database
    );
    let started = Instant::now();
    let resp = http
        .post(url)
        .header("X-ClickHouse-User", &cfg.clickhouse_user)
        .header("X-ClickHouse-Key", &cfg.clickhouse_password)
        .body(query)
        .timeout(Duration::from_secs(600))
        .send()
        .await?;
    if !resp.status().is_success() {
        bail!(
            "ClickHouse: {} {}",
            resp.status(),
            resp.text().await.unwrap_or_default()
        );
    }
    let body = resp.text().await?;

    let mut ids: HashMap<&str, u32> = HashMap::new();
    let mut hosts: Vec<&str> = Vec::new();
    let mut edges = Vec::new();
    for line in body.lines() {
        let Some((s, d)) = line.split_once('\t') else {
            continue;
        };
        let mut id_of = |h| {
            *ids.entry(h).or_insert_with(|| {
                hosts.push(h);
                (hosts.len() - 1) as u32
            })
        };
        let s = id_of(s);
        let d = id_of(d);
        edges.push((s, d));
    }
    let ranks = pagerank(hosts.len(), &edges);

    let mut sorted: Vec<(&str, f64)> = hosts.iter().copied().zip(ranks).collect();
    sorted.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut tsv = String::with_capacity(sorted.len() * 32);
    for (h, r) in &sorted {
        tsv.push_str(&format!("{h}\t{r:.12e}\n"));
    }
    let tmp = out.with_extension("tsv.tmp");
    std::fs::write(&tmp, tsv)?;
    std::fs::rename(&tmp, out)?;
    info!(
        hosts = sorted.len(),
        arestas = edges.len(),
        segundos = started.elapsed().as_secs(),
        top = sorted.first().map(|(h, _)| *h).unwrap_or(""),
        "HostRank atualizado"
    );
    Ok(sorted.len())
}

struct RankTable {
    ranks: HashMap<String, f32>,
    n: f32,
}

/// Tabela de HostRank em memória, recarregada quando o arquivo muda.
pub struct HostRanks {
    path: PathBuf,
    table: RwLock<Arc<RankTable>>,
    state: Mutex<(Instant, Option<SystemTime>)>,
}

impl HostRanks {
    pub fn load(path: PathBuf) -> Arc<Self> {
        let me = Arc::new(Self {
            path,
            table: RwLock::new(Arc::new(RankTable {
                ranks: HashMap::new(),
                n: 0.0,
            })),
            state: Mutex::new((Instant::now() - Duration::from_secs(3600), None)),
        });
        me.maybe_reload();
        me
    }

    fn maybe_reload(&self) {
        let mut st = self.state.lock().unwrap();
        if st.0.elapsed() < Duration::from_secs(60) {
            return;
        }
        st.0 = Instant::now();
        let Ok(mtime) = std::fs::metadata(&self.path).and_then(|m| m.modified()) else {
            return;
        };
        if st.1 == Some(mtime) {
            return;
        }
        match std::fs::read_to_string(&self.path) {
            Ok(txt) => {
                let ranks: HashMap<String, f32> = txt
                    .lines()
                    .filter_map(|l| {
                        let (h, r) = l.split_once('\t')?;
                        Some((h.to_owned(), r.parse::<f32>().ok()?))
                    })
                    .collect();
                let n = ranks.len() as f32;
                info!(hosts = ranks.len(), "HostRank carregado");
                *self.table.write().unwrap() = Arc::new(RankTable { ranks, n });
                st.1 = Some(mtime);
            }
            Err(e) => warn!("lendo {}: {e}", self.path.display()),
        }
    }

    /// Valor normalizado (média ≈ 1) e multiplicador do score para o host.
    pub fn boost(&self, host: &str) -> (f32, f32) {
        self.maybe_reload();
        let t = self.table.read().unwrap().clone();
        let norm = t.ranks.get(host).map(|r| r * t.n).unwrap_or(0.0);
        (norm, 1.0 + BOOST_WEIGHT * (1.0 + norm).ln())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_gets_highest_rank() {
        // 1, 2 e 3 apontam para 0; 0 aponta para 1
        let r = pagerank(4, &[(1, 0), (2, 0), (3, 0), (0, 1)]);
        let sum: f64 = r.iter().sum();
        assert!((sum - 1.0).abs() < 1e-6, "soma {sum}");
        assert!(r[0] > r[1] && r[1] > r[2]);
        assert!((r[2] - r[3]).abs() < 1e-12);
    }

    #[test]
    fn reload_from_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("hostrank.tsv");
        std::fs::write(&p, "a.com.br\t0.6\nb.com.br\t0.4\n").unwrap();
        let hr = HostRanks::load(p);
        let (na, ba) = hr.boost("a.com.br");
        let (_, bz) = hr.boost("desconhecido.com");
        assert!((na - 1.2).abs() < 1e-5);
        assert!(ba > 1.0 && bz == 1.0);
    }
}
