//! Avaliação da qualidade da busca.
//!
//! No admin, o operador dá notas aos resultados de buscas reais (0 ruim, 1 parcial, 2 boa).
//! Com elas:
//! - **NDCG@10**: o quanto a ordem atual põe os bons resultados no topo (1 = ideal),
//!   recalculado a cada deploy e quando pedido, com histórico em `eval_runs`.
//! - **Calibração do `SEMANTIC_MIN_SIM`**: entre os resultados que vieram só da semântica,
//!   a proporção de bons acima de cada corte. O corte recomendado é o menor que mantém essa
//!   proporção na meta.

use serde::Serialize;
use std::collections::HashMap;
use std::sync::Mutex;
use tracing::{info, warn};

use crate::clickhouse::ClickHouse;
use crate::index::SearchService;

/// Proporção mínima de resultados bons entre os semânticos que passam do corte.
pub const TARGET_PRECISION: f64 = 0.7;
/// Notas em resultados só-semânticos necessárias para recomendar um corte.
pub const MIN_SEM_LABELS: usize = 20;
const K: usize = 10;

pub fn version() -> String {
    match option_env!("GIT_SHA") {
        Some(sha) if !sha.is_empty() => format!(
            "{} ({})",
            env!("CARGO_PKG_VERSION"),
            &sha[..sha.len().min(7)]
        ),
        _ => env!("CARGO_PKG_VERSION").to_owned(),
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Judgment {
    pub norm: String,
    pub query: String,
    pub url: String,
    pub grade: i8,
    pub sim: f32,
    pub sem_only: bool,
}

/// Notas vigentes (a última de cada par busca+URL, sem as apagadas).
pub async fn load_judgments(ch: &ClickHouse) -> anyhow::Result<Vec<Judgment>> {
    let db = ch.database();
    let rows = ch
        .query_tsv(format!(
            "SELECT norm, argMax(query, ts), url, argMax(grade, ts) g, argMax(sim, ts), argMax(sem_only, ts) \
             FROM {db}.eval_judgments GROUP BY norm, url HAVING g >= 0"
        ))
        .await?;
    Ok(rows
        .into_iter()
        .filter(|r| r.len() >= 6)
        .map(|r| Judgment {
            norm: r[0].clone(),
            query: r[1].clone(),
            url: r[2].clone(),
            grade: r[3].parse().unwrap_or(0),
            sim: r[4].parse().unwrap_or(-1.0),
            sem_only: r[5] == "1",
        })
        .collect())
}

/// Grava uma nota (grade -1 apaga).
pub async fn save_judgment(
    ch: &ClickHouse,
    query: &str,
    url: &str,
    grade: i8,
    sim: Option<f32>,
    sem_only: bool,
) -> anyhow::Result<()> {
    let db = ch.database();
    let row = serde_json::json!({
        "ts": crate::clickhouse::ts_now(),
        "query": query,
        "norm": crate::signals::norm_query(query),
        "url": url,
        "grade": grade,
        "sim": sim.unwrap_or(-1.0),
        "sem_only": sem_only as u8,
    });
    ch.exec(format!(
        "INSERT INTO {db}.eval_judgments FORMAT JSONEachRow\n{row}"
    ))
    .await
}

/// NDCG@k de uma lista de URLs, com as notas conhecidas da busca.
/// `None` quando nenhuma nota da busca é positiva (não há o que ordenar).
pub fn ndcg(urls: &[String], grades: &HashMap<String, i8>) -> Option<f64> {
    let gain = |g: i8| (2f64.powi(g.max(0) as i32)) - 1.0;
    let disc = |i: usize| 1.0 / ((i + 2) as f64).log2();
    let dcg: f64 = urls
        .iter()
        .take(K)
        .enumerate()
        .map(|(i, u)| grades.get(u).map(|g| gain(*g)).unwrap_or(0.0) * disc(i))
        .sum();
    let mut ideal: Vec<i8> = grades.values().copied().collect();
    ideal.sort_unstable_by(|a, b| b.cmp(a));
    let idcg: f64 = ideal
        .iter()
        .take(K)
        .enumerate()
        .map(|(i, g)| gain(*g) * disc(i))
        .sum();
    (idcg > 0.0).then(|| dcg / idcg)
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct CalPoint {
    pub threshold: f32,
    /// resultados só-semânticos com nota acima do corte
    pub kept: usize,
    pub good: usize,
    pub precision: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Calibration {
    pub labeled: usize,
    pub points: Vec<CalPoint>,
    pub recommended: Option<f32>,
    pub target: f64,
    pub min_labels: usize,
}

/// Precisão dos resultados só-semânticos por corte (0,70 a 0,95).
pub fn calibrate(judgments: &[Judgment]) -> Calibration {
    let sem: Vec<&Judgment> = judgments
        .iter()
        .filter(|j| j.sem_only && j.sim >= 0.0)
        .collect();
    let points: Vec<CalPoint> = (70..=95)
        .map(|c| {
            let t = c as f32 / 100.0;
            let kept: Vec<_> = sem.iter().filter(|j| j.sim >= t - 1e-6).collect();
            let good = kept.iter().filter(|j| j.grade >= 1).count();
            CalPoint {
                threshold: t,
                kept: kept.len(),
                good,
                precision: (!kept.is_empty()).then(|| good as f64 / kept.len() as f64),
            }
        })
        .collect();
    let recommended = (sem.len() >= MIN_SEM_LABELS)
        .then(|| {
            points
                .iter()
                .find(|p| p.kept >= 5 && p.precision.is_some_and(|x| x >= TARGET_PRECISION))
                .map(|p| p.threshold)
        })
        .flatten();
    Calibration {
        labeled: sem.len(),
        points,
        recommended,
        target: TARGET_PRECISION,
        min_labels: MIN_SEM_LABELS,
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct QueryScore {
    pub query: String,
    pub ndcg: f64,
    /// quantos dos 10 primeiros resultados atuais têm nota
    pub judged_top: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct RunResult {
    pub ts: String,
    pub version: String,
    pub trigger: String,
    pub queries: usize,
    pub ndcg: Option<f64>,
    /// proporção dos 10 primeiros resultados que têm nota (baixa = nota pouco confiável)
    pub coverage: Option<f64>,
    pub min_sim: Option<f32>,
    /// a mesma nota sem o reranker (só quando ele está ligado): mostra se ele ajuda
    pub ndcg_without_rerank: Option<f64>,
    /// as piores primeiro
    pub per_query: Vec<QueryScore>,
}

static LAST_RUN: Mutex<Option<RunResult>> = Mutex::new(None);

pub fn last_run() -> Option<RunResult> {
    LAST_RUN.lock().unwrap().clone()
}

/// Calcula a nota com o ranking atual e grava em `eval_runs`.
pub async fn run(
    ch: &ClickHouse,
    search: std::sync::Arc<SearchService>,
    trigger: &str,
) -> anyhow::Result<RunResult> {
    let judgments = load_judgments(ch).await?;
    let mut by_q: HashMap<String, (String, HashMap<String, i8>)> = HashMap::new();
    for j in judgments {
        let e = by_q
            .entry(j.norm.clone())
            .or_insert_with(|| (j.query.clone(), HashMap::new()));
        e.1.insert(j.url, j.grade);
    }
    let min_sim = search.semantic_min_sim();
    let rerank_on = search.reranker.get().is_some_and(|r| r.enabled());
    let (scores, without) = tokio::task::spawn_blocking(move || {
        let mut out = vec![];
        let mut without = vec![];
        for (_, (query, grades)) in by_q {
            let Ok(r) = search.search(&query, 0, K) else {
                continue;
            };
            if rerank_on {
                let opts = crate::index::SearchOpts {
                    no_rerank: true,
                    ..Default::default()
                };
                if let Ok(r0) = search.search_with(&query, 0, K, opts) {
                    let u0: Vec<String> = r0.hits.into_iter().map(|h| h.url).collect();
                    if let Some(n) = ndcg(&u0, &grades) {
                        without.push(n);
                    }
                }
            }
            let urls: Vec<String> = r.hits.into_iter().map(|h| h.url).collect();
            let judged_top = urls.iter().filter(|u| grades.contains_key(*u)).count();
            if let Some(n) = ndcg(&urls, &grades) {
                out.push((
                    QueryScore {
                        query,
                        ndcg: n,
                        judged_top,
                    },
                    urls.len(),
                ));
            }
        }
        (out, without)
    })
    .await?;
    let ndcg_without_rerank =
        (!without.is_empty()).then(|| without.iter().sum::<f64>() / without.len() as f64);
    let n = scores.len();
    let ndcg_avg = (n > 0).then(|| scores.iter().map(|(s, _)| s.ndcg).sum::<f64>() / n as f64);
    let shown: usize = scores.iter().map(|(_, len)| *len).sum();
    let judged: usize = scores.iter().map(|(s, _)| s.judged_top).sum();
    let coverage = (shown > 0).then(|| judged as f64 / shown as f64);
    let mut per_query: Vec<QueryScore> = scores.into_iter().map(|(s, _)| s).collect();
    per_query.sort_by(|a, b| a.ndcg.total_cmp(&b.ndcg));
    let res = RunResult {
        ts: crate::clickhouse::ts_now(),
        version: version(),
        trigger: trigger.to_owned(),
        queries: n,
        ndcg: ndcg_avg,
        coverage,
        min_sim,
        ndcg_without_rerank,
        per_query,
    };
    if let Some(nd) = res.ndcg {
        let db = ch.database();
        let row = serde_json::json!({
            "ts": res.ts,
            "version": res.version,
            "trigger": res.trigger,
            "queries": res.queries,
            "ndcg": nd,
            "coverage": res.coverage.unwrap_or(0.0),
            "min_sim": res.min_sim.unwrap_or(-1.0),
        });
        if let Err(e) = ch
            .exec(format!(
                "INSERT INTO {db}.eval_runs FORMAT JSONEachRow\n{row}"
            ))
            .await
        {
            warn!("gravando a nota da avaliação: {e:#}");
        }
        info!(
            ndcg = format!("{nd:.3}"),
            sem_reranker = res.ndcg_without_rerank.map(|v| format!("{v:.3}")),
            buscas = n,
            gatilho = trigger,
            "avaliação da busca"
        );
    }
    *LAST_RUN.lock().unwrap() = Some(res.clone());
    Ok(res)
}

/// Depois do deploy, quando o índice já abriu, calcula a nota uma vez.
pub fn spawn_after_deploy(ch: ClickHouse, search: std::sync::Arc<SearchService>) {
    if !ch.enabled() {
        return;
    }
    tokio::spawn(async move {
        // a semântica carrega depois do índice; espera um pouco para a nota refletir tudo
        tokio::time::sleep(std::time::Duration::from_secs(180)).await;
        if let Err(e) = run(&ch, search, "deploy").await {
            warn!("avaliação após o deploy: {e:#}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(pairs: &[(&str, i8)]) -> HashMap<String, i8> {
        pairs.iter().map(|(u, g)| (u.to_string(), *g)).collect()
    }
    fn urls(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn ndcg_perfect_and_reversed() {
        let grades = g(&[("a", 2), ("b", 1), ("c", 0)]);
        assert!((ndcg(&urls(&["a", "b", "c"]), &grades).unwrap() - 1.0).abs() < 1e-9);
        let rev = ndcg(&urls(&["c", "b", "a"]), &grades).unwrap();
        assert!(rev < 0.7, "{rev}");
        // resultado bom que nem aparece pesa contra
        let missing = ndcg(&urls(&["x", "y"]), &grades).unwrap();
        assert_eq!(missing, 0.0);
        assert_eq!(ndcg(&urls(&["a"]), &g(&[("a", 0)])), None);
    }

    fn j(sim: f32, grade: i8) -> Judgment {
        Judgment {
            norm: "q".into(),
            query: "q".into(),
            url: format!("u{sim}{grade}"),
            grade,
            sim,
            sem_only: true,
        }
    }

    #[test]
    fn calibration_finds_lowest_good_threshold() {
        let mut js = vec![];
        // abaixo de 0,80 quase tudo ruim; de 0,80 para cima quase tudo bom
        for i in 0..12 {
            js.push(j(0.72 + i as f32 * 0.005, 0));
        }
        for i in 0..12 {
            js.push(j(0.80 + i as f32 * 0.01, if i == 0 { 0 } else { 2 }));
        }
        let c = calibrate(&js);
        assert_eq!(c.labeled, 24);
        let r = c.recommended.unwrap();
        // o menor corte que atinge a meta: 0,77 mantém 11 bons de 14 (79%); 0,76 fica em 69%
        assert!((r - 0.77).abs() < 1e-6, "{r}");
        let at = |t: f32| {
            c.points
                .iter()
                .find(|p| (p.threshold - t).abs() < 1e-6)
                .unwrap()
        };
        assert!(at(0.77).precision.unwrap() >= TARGET_PRECISION);
        assert!(at(0.76).precision.unwrap() < TARGET_PRECISION);
        let p80 = c
            .points
            .iter()
            .find(|p| (p.threshold - 0.80).abs() < 1e-6)
            .unwrap();
        assert_eq!(p80.kept, 12);
        assert_eq!(p80.good, 11);
    }

    #[test]
    fn calibration_needs_enough_labels() {
        let js: Vec<_> = (0..10).map(|i| j(0.85 + i as f32 * 0.001, 2)).collect();
        assert_eq!(calibrate(&js).recommended, None);
        // notas de resultados que também vieram das palavras não contam
        let mut other = j(0.9, 2);
        other.sem_only = false;
        assert_eq!(calibrate(&[other]).labeled, 0);
    }
}
