//! Área admin: app React (shadcn/ui) em /admin + APIs JSON em /admin/api/*.
//!
//! O app é compilado de `admin-ui/` (Vite) e embutido no binário (rust-embed).
//! Protegido por ADMIN_PASSWORD (sem a variável, a área fica desligada).
//! Sessão em memória num cookie HttpOnly + SameSite=Strict; reiniciar o processo desloga.
//! As ações que mexem no crawler só existem quando a API roda dentro do `crawl`
//! (HTTP_ADDR); no comando `serve` sobram o índice e a busca de depuração.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};

use crate::crawler::Crawler;
use crate::server::AppState;

const COOKIE: &str = "kobbo_admin";
const SESSION_TTL: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(RustEmbed)]
#[folder = "admin-ui/dist/"]
struct Assets;

pub struct AdminAuth {
    password: Option<String>,
    sessions: Mutex<HashMap<String, Instant>>,
}

impl AdminAuth {
    pub fn from_env() -> Self {
        let password = std::env::var("ADMIN_PASSWORD")
            .ok()
            .filter(|p| !p.is_empty());
        if password.is_none() {
            warn!("ADMIN_PASSWORD não definido: área /admin desligada");
        } else if password.as_ref().is_some_and(|p| p.len() < 12) {
            warn!("ADMIN_PASSWORD tem menos de 12 caracteres; use uma senha mais forte");
        }
        Self {
            password,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    pub fn enabled(&self) -> bool {
        self.password.is_some()
    }

    fn check_password(&self, given: &str) -> bool {
        let Some(p) = &self.password else {
            return false;
        };
        // comparação em tempo constante
        let (a, b) = (p.as_bytes(), given.as_bytes());
        let mut diff = a.len() ^ b.len();
        for i in 0..a.len().max(b.len()) {
            diff |= (*a.get(i).unwrap_or(&0) ^ *b.get(i).unwrap_or(&0)) as usize;
        }
        diff == 0
    }

    fn new_session(&self) -> String {
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let mut s = self.sessions.lock().unwrap();
        s.retain(|_, at| at.elapsed() < SESSION_TTL);
        s.insert(token.clone(), Instant::now());
        token
    }

    fn valid(&self, headers: &HeaderMap) -> bool {
        if !self.enabled() {
            return false;
        }
        let Some(token) = cookie(headers, COOKIE) else {
            return false;
        };
        self.sessions
            .lock()
            .unwrap()
            .get(&token)
            .is_some_and(|at| at.elapsed() < SESSION_TTL)
    }

    fn end(&self, headers: &HeaderMap) {
        if let Some(t) = cookie(headers, COOKIE) {
            self.sessions.lock().unwrap().remove(&t);
        }
    }
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|kv| {
            let (k, v) = kv.trim().split_once('=')?;
            (k == name).then(|| v.to_owned())
        })
}

fn is_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        == Some("https")
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/api/me", get(me))
        .route("/admin/api/login", post(login))
        .route("/admin/api/logout", post(logout))
        .route("/admin/api/stats", get(stats))
        .route("/admin/api/config", get(config))
        .route("/admin/api/activity", get(activity))
        .route("/admin/api/hosts", get(hosts))
        .route("/admin/api/host", get(host_info))
        .route("/admin/api/action", post(action))
        .route("/admin/api/search", get(search_debug))
        .route("/admin/api/searches", get(searches))
        .route("/admin/api/eval", get(eval_overview))
        .route("/admin/api/eval/query", get(eval_query))
        .route("/admin/api/eval/judge", post(eval_judge))
        .route("/admin/api/eval/run", post(eval_run))
        .route("/admin/api/eval/min_sim", post(eval_min_sim))
        .route("/admin/api/eval/rerank", post(eval_rerank))
        .route("/admin/api/synonyms", get(synonyms_get).put(synonyms_put))
        .route("/admin/api/synonyms/test", get(synonyms_test))
        .route("/admin", get(spa_index))
        .route("/admin/", get(spa_index))
        .route("/admin/{*path}", get(spa_file))
}

// ---------------- respostas ----------------

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "ok": false, "error": msg.into() }))).into_response()
}

fn no_store(v: serde_json::Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

/// Exige sessão válida nas APIs (401 em JSON para o app redirecionar ao login).
macro_rules! require {
    ($st:expr, $h:expr) => {
        if !$st.admin.enabled() {
            return err(
                StatusCode::NOT_FOUND,
                "admin desligado: defina ADMIN_PASSWORD",
            );
        }
        if !$st.admin.valid(&$h) {
            return err(StatusCode::UNAUTHORIZED, "sessão expirada");
        }
    };
}

fn crawler_or_err(st: &AppState) -> Result<Arc<Crawler>, Response> {
    st.crawler.clone().ok_or_else(|| {
        err(
            StatusCode::CONFLICT,
            "Controles indisponíveis no modo serve",
        )
    })
}

// ---------------- app (SPA) ----------------

fn asset(path: &str) -> Option<Response> {
    let file = Assets::get(path)?;
    let mime = file.metadata.mimetype().to_owned();
    // arquivos com hash no nome (assets/) podem ficar em cache para sempre
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut resp = (StatusCode::OK, file.data.into_owned()).into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&mime)
            .unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    h.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow"),
    );
    Some(resp)
}

async fn spa_index(State(st): State<AppState>) -> Response {
    if !st.admin.enabled() {
        return (
            StatusCode::NOT_FOUND,
            "admin desligado: defina ADMIN_PASSWORD",
        )
            .into_response();
    }
    asset("index.html")
        .unwrap_or_else(|| (StatusCode::NOT_FOUND, "admin não compilado").into_response())
}

async fn spa_file(State(st): State<AppState>, Path(path): Path<String>) -> Response {
    if path.starts_with("api/") {
        return err(StatusCode::NOT_FOUND, "rota inexistente");
    }
    if let Some(r) = asset(&path) {
        return r;
    }
    // rotas do React Router (/admin/buscas etc.) devolvem o index.html
    spa_index(State(st)).await
}

// ---------------- sessão ----------------

async fn me(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if !st.admin.enabled() {
        return err(
            StatusCode::NOT_FOUND,
            "admin desligado: defina ADMIN_PASSWORD",
        );
    }
    no_store(json!({
        "authenticated": st.admin.valid(&headers),
        "mode": if st.crawler.is_some() { "crawl" } else { "serve" },
        "version": env!("CARGO_PKG_VERSION"),
        "semantic": st.search.semantic_ready(),
        "answer": st.answer.is_some(),
        "clickhouse": st.ch.enabled(),
    }))
}

#[derive(Deserialize)]
struct LoginBody {
    password: String,
}

async fn login(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(b): Json<LoginBody>,
) -> Response {
    if !st.admin.enabled() {
        return err(
            StatusCode::NOT_FOUND,
            "admin desligado: defina ADMIN_PASSWORD",
        );
    }
    if !st.admin.check_password(&b.password) {
        tokio::time::sleep(Duration::from_millis(800)).await; // freia força bruta
        warn!("login admin falhou");
        return err(StatusCode::UNAUTHORIZED, "Senha incorreta");
    }
    let token = st.admin.new_session();
    let secure = if is_https(&headers) { "; Secure" } else { "" };
    info!("login admin");
    (
        [(
            header::SET_COOKIE,
            format!(
                "{COOKIE}={token}; Path=/admin; HttpOnly; SameSite=Strict; Max-Age={}{secure}",
                SESSION_TTL.as_secs()
            ),
        )],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

async fn logout(State(st): State<AppState>, headers: HeaderMap) -> Response {
    st.admin.end(&headers);
    (
        [(
            header::SET_COOKIE,
            format!("{COOKIE}=; Path=/admin; HttpOnly; SameSite=Strict; Max-Age=0"),
        )],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

// ---------------- painel ----------------

fn stats_json(st: &AppState) -> serde_json::Value {
    let docs = st.search.num_docs();
    match &st.crawler {
        Some(c) => {
            let mut v = serde_json::to_value(c.stats(docs)).unwrap_or_default();
            if let Some((total, ready, age)) = c.frontier_counts() {
                v["frontier_total"] = total.into();
                v["frontier_ready"] = ready.into();
                v["frontier_age_secs"] = age.into();
                if let Some(b) = c.frontier_buckets() {
                    v["frontier_buckets"] = json!(b);
                }
            }
            v["mode"] = "crawl".into();
            v["commoncrawl"] = serde_json::to_value(c.cc.status()).unwrap_or_default();
            v["entities"] = serde_json::to_value(st.entities.status()).unwrap_or_default();
            v["alerts"] = serde_json::to_value(st.monitor.view()).unwrap_or_default();
            v
        }
        None => json!({
            "mode": "serve",
            "index_docs": docs,
            "version": env!("CARGO_PKG_VERSION"),
            "entities": st.entities.status(),
            "alerts": st.monitor.view(),
        }),
    }
}

async fn stats(State(st): State<AppState>, headers: HeaderMap) -> Response {
    require!(st, headers);
    let st2 = st.clone();
    let v = tokio::task::spawn_blocking(move || stats_json(&st2))
        .await
        .unwrap_or_default();
    no_store(v)
}

async fn config(State(st): State<AppState>, headers: HeaderMap) -> Response {
    require!(st, headers);
    match &st.crawler {
        Some(c) => no_store(serde_json::to_value(c.config_view()).unwrap_or_default()),
        None => no_store(json!(null)),
    }
}

#[derive(Deserialize)]
struct ActivityQ {
    #[serde(default)]
    errors: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn activity(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ActivityQ>,
) -> Response {
    require!(st, headers);
    let c = match crawler_or_err(&st) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let errors_only = q.errors.as_deref().is_some_and(|v| v == "1" || v == "true");
    no_store(json!(
        c.recent(q.limit.unwrap_or(300).min(300), errors_only)
    ))
}

async fn hosts(State(st): State<AppState>, headers: HeaderMap) -> Response {
    require!(st, headers);
    match crawler_or_err(&st) {
        Ok(c) => no_store(json!({
            "blocked": c.blocked_hosts(),
            "rejected": crate::crawler::RejectedCounts::now(),
            "limits": {
                "host_budget": c.config_view().host_budget,
                "query_variants": c.config_view().query_variants_max,
                "subdomains": c.config_view().max_subdomains,
            },
        })),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
struct HostQ {
    host: String,
}

/// Situação de um site diante dos limites: URLs na fila, orçamento e HostRank.
async fn host_info(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HostQ>,
) -> Response {
    require!(st, headers);
    let c = match crawler_or_err(&st) {
        Ok(c) => c.clone(),
        Err(r) => return r,
    };
    let host = q
        .host
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if host.is_empty() {
        return err(StatusCode::BAD_REQUEST, "informe um site");
    }
    let h2 = host.clone();
    match tokio::task::spawn_blocking(move || c.host_budget(&h2)).await {
        Ok(Ok((queued, budget, norm))) => no_store(json!({
            "host": host,
            "domain": crate::trap::domain_of(&host),
            "queued": queued,
            "budget": budget,
            "rank": round3(norm),
            "blocked": host_blocked(&st, &host),
        })),
        Ok(Err(e)) => err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn host_blocked(st: &AppState, host: &str) -> bool {
    st.crawler.as_ref().is_some_and(|c| {
        c.blocked_hosts()
            .iter()
            .any(|b| host == b || host.ends_with(&format!(".{b}")))
    })
}

// ---------------- ações ----------------

#[derive(Deserialize)]
struct ActionBody {
    op: String,
    #[serde(default)]
    text: String,
}

async fn action(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(b): Json<ActionBody>,
) -> Response {
    require!(st, headers);
    if b.op == "alert_test" {
        return if st.monitor.view().webhook {
            if st.monitor.send_test().await {
                no_store(json!({ "ok": true, "message": "Alerta de teste enviado." }))
            } else {
                err(
                    StatusCode::BAD_GATEWAY,
                    "O webhook não aceitou a mensagem. Confira ALERT_WEBHOOK_URL (detalhes no log).",
                )
            }
        } else {
            err(
                StatusCode::BAD_REQUEST,
                "Defina ALERT_WEBHOOK_URL para receber alertas.",
            )
        };
    }
    if b.op == "entities_import" {
        // vale também no modo serve: não depende do crawler
        let src = Some(b.text.trim().to_owned()).filter(|t| !t.is_empty());
        return if st.entities.clone().spawn_import(src) {
            no_store(
                json!({ "ok": true, "message": "Importação iniciada. Leva algumas horas; o andamento aparece no painel." }),
            )
        } else {
            err(
                StatusCode::CONFLICT,
                "Já existe uma importação em andamento.",
            )
        };
    }
    let c = match crawler_or_err(&st) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let res: anyhow::Result<String> = if b.op == "reembed" {
        c.enqueue_all_for_embedding()
            .await
            .map(|n| format!("{n} páginas na fila de embeddings."))
    } else if b.op == "backup" {
        // roda em segundo plano: pode levar minutos; o painel mostra o andamento
        let c2 = c.clone();
        tokio::spawn(async move {
            let _ = c2.backup_now().await;
        });
        Ok("Backup iniciado. O andamento aparece no painel.".into())
    } else {
        tokio::task::spawn_blocking(move || run_action(&c, &b))
            .await
            .map_err(anyhow::Error::from)
            .and_then(|r| r)
    };
    match res {
        Ok(m) => no_store(json!({ "ok": true, "message": m })),
        Err(e) => err(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

fn run_action(c: &Arc<Crawler>, b: &ActionBody) -> anyhow::Result<String> {
    Ok(match b.op.as_str() {
        "pause" => {
            c.set_paused(true)?;
            "Crawl pausado. As requisições em andamento terminam normalmente.".into()
        }
        "resume" => {
            c.set_paused(false)?;
            "Crawl retomado.".into()
        }
        "commit" => {
            c.commit_index()?;
            "Commit do índice feito.".into()
        }
        "rank" => {
            if c.trigger_rank() {
                "HostRank sendo recalculado em segundo plano.".into()
            } else {
                "HostRank já está rodando ou o ClickHouse não está configurado.".into()
            }
        }
        "seeds" => {
            let urls: Vec<String> = b
                .text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect();
            anyhow::ensure!(!urls.is_empty(), "Informe ao menos uma URL");
            let n = c.seed(&urls)?;
            format!("{n} de {} URLs novas na fronteira.", urls.len())
        }
        "commoncrawl" => {
            // texto: limite de domínios e, opcionalmente, a versão do grafo ("200000 cc-main-…")
            let mut parts = b.text.split_whitespace();
            let limit = parts
                .next()
                .and_then(|n| n.replace(['.', '_'], "").parse::<u64>().ok())
                .unwrap_or(200_000);
            let release = parts.next().map(str::to_owned);
            if c.cc.spawn(c.clone(), limit, release) {
                format!(
                    "Semente do Common Crawl iniciada: até {limit} domínios. O andamento aparece no painel."
                )
            } else {
                anyhow::bail!("Já existe uma semente do Common Crawl em andamento.")
            }
        }
        "commoncrawl_cancel" => {
            c.cc.cancel();
            "Cancelando a semente do Common Crawl (para na próxima verificação).".into()
        }
        "remove_url" => {
            anyhow::ensure!(c.remove_url(&b.text)?, "URL inválida");
            "URL removida do índice.".into()
        }
        "block" => {
            let h = host_of(&b.text);
            anyhow::ensure!(!h.is_empty(), "Informe um domínio");
            c.set_host_blocked(&h, true)?;
            format!("{h} bloqueado e removido do índice.")
        }
        "unblock" => {
            let h = host_of(&b.text);
            c.set_host_blocked(&h, false)?;
            format!("{h} liberado.")
        }
        other => anyhow::bail!("ação desconhecida: {other}"),
    })
}

/// Aceita "site.com.br" ou uma URL completa.
fn host_of(input: &str) -> String {
    let t = input.trim();
    url::Url::parse(t)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| t.trim_matches('/').to_owned())
        .to_ascii_lowercase()
}

// ---------------- busca ----------------

#[derive(Deserialize)]
struct SearchQ {
    #[serde(default)]
    q: String,
}

async fn search_debug(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<SearchQ>,
) -> Response {
    require!(st, headers);
    let svc = st.search.clone();
    let query = q.q.trim().chars().take(300).collect::<String>();
    match tokio::task::spawn_blocking(move || svc.search(&query, 0, 30)).await {
        Ok(Ok(r)) => no_store(serde_json::to_value(r).unwrap_or_default()),
        Ok(Err(e)) => err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

// ---------------- sinônimos ----------------

/// Grupos atuais e as buscas sem resultado dos últimos 30 dias (onde faltam sinônimos).
async fn synonyms_get(State(st): State<AppState>, headers: HeaderMap) -> Response {
    require!(st, headers);
    let zero: Vec<serde_json::Value> = if st.ch.enabled() {
        let db = st.ch.database();
        st.ch
            .query_tsv(format!(
                "SELECT any(query), count() c FROM {db}.search_log \
                 WHERE ts > now() - INTERVAL 30 DAY AND page = 1 AND results = 0 \
                 GROUP BY norm ORDER BY c DESC LIMIT 40"
            ))
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.len() >= 2)
            .map(|r| json!({ "query": r[0], "count": r[1].parse::<u64>().unwrap_or(0) }))
            .collect()
    } else {
        vec![]
    };
    no_store(json!({
        "groups": st.search.synonyms.groups(),
        "zero_results": zero,
        "clickhouse": st.ch.enabled(),
    }))
}

#[derive(Deserialize)]
struct SynonymsBody {
    groups: Vec<Vec<String>>,
}

async fn synonyms_put(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(b): Json<SynonymsBody>,
) -> Response {
    require!(st, headers);
    let syn = st.search.synonyms.clone();
    match tokio::task::spawn_blocking(move || syn.set(b.groups)).await {
        Ok(Ok(groups)) => {
            info!(grupos = groups.len(), "sinônimos atualizados no admin");
            no_store(json!({ "ok": true, "groups": groups, "message": "Sinônimos salvos." }))
        }
        Ok(Err(e)) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("gravando sinônimos: {e:#}"),
        ),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// A mesma busca com e sem sinônimos.
async fn synonyms_test(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<SearchQ>,
) -> Response {
    require!(st, headers);
    let query = q.q.trim().chars().take(300).collect::<String>();
    if query.is_empty() {
        return err(StatusCode::BAD_REQUEST, "busca vazia");
    }
    let svc = st.search.clone();
    let q2 = query.clone();
    let res = tokio::task::spawn_blocking(move || {
        let with = svc.search_with(&q2, 0, 5, crate::index::SearchOpts::default())?;
        let without = svc.search_with(
            &q2,
            0,
            5,
            crate::index::SearchOpts {
                no_synonyms: true,
                ..Default::default()
            },
        )?;
        let words = crate::query::parse(&q2).words;
        let used: Vec<serde_json::Value> = svc
            .synonyms
            .plan(&words)
            .into_iter()
            .filter_map(|s| match s {
                crate::synonyms::Segment::Synonym { typed, others, .. } => {
                    Some(json!({ "typed": typed, "others": others }))
                }
                _ => None,
            })
            .collect();
        anyhow::Ok((with, without, used))
    })
    .await;
    let (with, without, used) = match res {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let brief = |r: &crate::index::SearchResults| {
        json!({
            "total": r.total,
            "hits": r.hits.iter().map(|h| json!({ "title": h.title, "url": h.url, "host": h.host })).collect::<Vec<_>>(),
        })
    };
    no_store(json!({
        "query": query,
        "expanded": used,
        "with": brief(&with),
        "without": brief(&without),
    }))
}

// ---------------- avaliação ----------------

/// f32 para JSON sem a cauda binária (0.8 em vez de 0.800000011920929).
fn round3(v: f32) -> f64 {
    (v as f64 * 1000.0).round() / 1000.0
}

/// Resumo da avaliação: nota, histórico, calibração e fila de buscas para avaliar.
async fn eval_overview(State(st): State<AppState>, headers: HeaderMap) -> Response {
    require!(st, headers);
    if !st.ch.enabled() {
        return no_store(json!({ "enabled": false }));
    }
    let db = st.ch.database();
    let ch = &st.ch;
    let (judgments, runs, queue, zero) = tokio::join!(
        crate::eval::load_judgments(ch),
        ch.query_tsv(format!(
            "SELECT ts, version, trigger, queries, ndcg, coverage, min_sim FROM {db}.eval_runs \
             ORDER BY ts DESC LIMIT 30"
        )),
        // buscas reais mais feitas (30 dias) que ainda têm poucas notas
        ch.query_tsv(format!(
            "SELECT any(query), count() c FROM {db}.search_log \
             WHERE ts > now() - INTERVAL 30 DAY AND page = 1 AND results > 0 \
             AND norm NOT IN (SELECT norm FROM {db}.eval_judgments GROUP BY norm HAVING uniqExact(url) >= 5) \
             GROUP BY norm ORDER BY c DESC LIMIT 40"
        )),
        ch.query_tsv(format!(
            "SELECT count(), countIf(results = 0) FROM {db}.search_log \
             WHERE ts > now() - INTERVAL 7 DAY AND page = 1"
        )),
    );
    let judgments = match judgments {
        Ok(j) => j,
        Err(e) => return err(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    };
    let queries = judgments
        .iter()
        .map(|j| j.norm.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len();
    let runs: Vec<_> = runs
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.len() >= 7)
        .map(|r| {
            json!({
                "ts": r[0], "version": r[1], "trigger": r[2],
                "queries": r[3].parse::<u64>().unwrap_or(0),
                "ndcg": r[4].parse::<f64>().ok(),
                "coverage": r[5].parse::<f64>().ok(),
                "min_sim": r[6].parse::<f64>().ok().filter(|v| *v >= 0.0),
            })
        })
        .collect();
    let queue: Vec<_> = queue
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.len() >= 2)
        .map(|r| json!({ "query": r[0], "count": r[1].parse::<u64>().unwrap_or(0) }))
        .collect();
    let zero = zero.ok().and_then(|r| r.into_iter().next()).and_then(|r| {
        let total: f64 = r.first()?.parse().ok()?;
        let z: f64 = r.get(1)?.parse().ok()?;
        (total > 0.0).then(|| json!({ "searches": total, "rate": z / total }))
    });
    no_store(json!({
        "enabled": true,
        "min_sim": st.search.semantic_min_sim().map(round3),
        "can_set_min_sim": st.crawler.is_some() && st.search.semantic_min_sim().is_some(),
        "rerank": rerank_info(&st),
        "judgments": judgments.len(),
        "queries": queries,
        "calibration": crate::eval::calibrate(&judgments),
        "runs": runs,
        "last": crate::eval::last_run(),
        "queue": queue,
        "zero": zero,
    }))
}

/// Resultados de uma busca para dar notas: os 10 de hoje e, depois, resultados só da
/// semântica um pouco abaixo do corte (é com eles que se calibra o corte).
async fn eval_query(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<SearchQ>,
) -> Response {
    require!(st, headers);
    let query = q.q.trim().chars().take(300).collect::<String>();
    if query.is_empty() {
        return err(StatusCode::BAD_REQUEST, "busca vazia");
    }
    let norm = crate::signals::norm_query(&query);
    let svc = st.search.clone();
    let q2 = query.clone();
    let min_sim = svc.semantic_min_sim();
    let floor = min_sim.map(|m| (m - 0.12).max(0.5));
    let res = tokio::task::spawn_blocking(move || {
        let top = svc.search(&q2, 0, 10)?;
        let extra = match floor {
            Some(f) => {
                svc.search_with(
                    &q2,
                    0,
                    30,
                    crate::index::SearchOpts {
                        min_sim: Some(f),
                        ..Default::default()
                    },
                )?
                .hits
            }
            None => vec![],
        };
        anyhow::Ok((top, extra))
    })
    .await;
    let (top, extra) = match res {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    // notas já dadas para esta busca
    let grades: std::collections::HashMap<String, i8> = if st.ch.enabled() {
        crate::eval::load_judgments(&st.ch)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|j| j.norm == norm)
            .map(|j| (j.url, j.grade))
            .collect()
    } else {
        Default::default()
    };
    let shown: std::collections::HashSet<String> = top.hits.iter().map(|h| h.url.clone()).collect();
    let item = |h: &crate::index::Hit, below: bool| {
        json!({
            "url": h.url, "host": h.host, "title": h.title, "snippet": h.snippet,
            "bm25": h.bm25, "semantic": h.semantic.map(round3),
            "sem_only": h.bm25.is_none() && h.semantic.is_some(),
            "below": below,
            "grade": grades.get(&h.url),
        })
    };
    let mut hits: Vec<_> = top.hits.iter().map(|h| item(h, false)).collect();
    let below: Vec<_> = extra
        .iter()
        .filter(|h| {
            !shown.contains(&h.url)
                && h.bm25.is_none()
                && h.semantic.zip(min_sim).is_some_and(|(s, m)| s < m)
        })
        .take(6)
        .map(|h| item(h, true))
        .collect();
    hits.extend(below);
    no_store(json!({
        "query": query,
        "corrected_from": top.corrected_from,
        "min_sim": min_sim.map(round3),
        "floor": floor.map(round3),
        "hits": hits,
    }))
}

#[derive(Deserialize)]
struct JudgeBody {
    q: String,
    url: String,
    /// 0 ruim, 1 parcial, 2 boa, -1 apaga
    grade: i8,
    #[serde(default)]
    sim: Option<f32>,
    #[serde(default)]
    sem_only: bool,
}

async fn eval_judge(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(b): Json<JudgeBody>,
) -> Response {
    require!(st, headers);
    if !st.ch.enabled() {
        return err(StatusCode::BAD_REQUEST, "a avaliação precisa do ClickHouse");
    }
    if !(-1..=2).contains(&b.grade) || b.url.is_empty() || b.q.trim().is_empty() {
        return err(StatusCode::BAD_REQUEST, "nota inválida");
    }
    match crate::eval::save_judgment(&st.ch, b.q.trim(), &b.url, b.grade, b.sim, b.sem_only).await {
        Ok(()) => no_store(json!({ "ok": true })),
        Err(e) => err(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

async fn eval_run(State(st): State<AppState>, headers: HeaderMap) -> Response {
    require!(st, headers);
    if !st.ch.enabled() {
        return err(StatusCode::BAD_REQUEST, "a avaliação precisa do ClickHouse");
    }
    match crate::eval::run(&st.ch, st.search.clone(), "admin").await {
        Ok(r) => no_store(serde_json::to_value(r).unwrap_or_default()),
        Err(e) => err(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

fn rerank_info(st: &AppState) -> serde_json::Value {
    use std::sync::atomic::Ordering::Relaxed;
    let runs = crate::rerank::RUNS.load(Relaxed);
    let ms = crate::rerank::MS_TOTAL.load(Relaxed);
    let skipped = crate::rerank::SKIPPED_BUSY.load(Relaxed);
    let status = st
        .crawler
        .as_ref()
        .map(|c| c.rerank_status())
        .unwrap_or_else(|| "indisponível".into());
    let r = st.search.reranker.get();
    json!({
        "status": status,
        "loaded": r.is_some(),
        "enabled": r.is_some_and(|r| r.enabled()),
        "top": r.map(|r| r.top),
        "runs": runs,
        "avg_ms": (runs > 0).then(|| ms / runs),
        "skipped_busy": skipped,
    })
}

#[derive(Deserialize)]
struct RerankBody {
    enabled: bool,
}

/// Liga/desliga o reranker na hora e grava em settings.json.
async fn eval_rerank(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(b): Json<RerankBody>,
) -> Response {
    require!(st, headers);
    let (Some(c), Some(r)) = (st.crawler.as_ref(), st.search.reranker.get()) else {
        return err(StatusCode::CONFLICT, "o reranker não está carregado");
    };
    let dir = c.data_dir().to_path_buf();
    let on = b.enabled;
    let saved = tokio::task::spawn_blocking(move || {
        let mut s = crate::settings::load(&dir);
        s.rerank = Some(on);
        crate::settings::save(&dir, &s)
    })
    .await;
    if let Ok(Err(e)) | Err(e) = saved.map_err(anyhow::Error::from) {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("gravando settings.json: {e:#}"),
        );
    }
    r.set_enabled(on);
    c.set_rerank_status(if on { "pronto" } else { "desligado no admin" });
    info!(ligado = on, "reranker alterado no admin");
    no_store(json!({
        "ok": true,
        "message": if on { "Reranker ligado." } else { "Reranker desligado." },
        "rerank": rerank_info(&st),
    }))
}

#[derive(Deserialize)]
struct MinSimBody {
    value: f32,
}

/// Muda o corte da semântica na hora e grava em settings.json (vale após reiniciar).
async fn eval_min_sim(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(b): Json<MinSimBody>,
) -> Response {
    require!(st, headers);
    let (Some(c), Some(sem)) = (st.crawler.as_ref(), st.search.semantic.get()) else {
        return err(StatusCode::CONFLICT, "busca semântica não está carregada");
    };
    if !(0.5..=0.99).contains(&b.value) {
        return err(StatusCode::BAD_REQUEST, "use um valor entre 0,50 e 0,99");
    }
    let v = (b.value * 100.0).round() / 100.0;
    let dir = c.data_dir().to_path_buf();
    let saved = tokio::task::spawn_blocking(move || {
        let mut s = crate::settings::load(&dir);
        s.semantic_min_sim = Some(v);
        crate::settings::save(&dir, &s)
    })
    .await;
    if let Ok(Err(e)) | Err(e) = saved.map_err(anyhow::Error::from) {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("gravando settings.json: {e:#}"),
        );
    }
    sem.set_min_sim(v);
    info!(min_sim = v, "corte da busca semântica alterado no admin");
    no_store(json!({
        "ok": true,
        "message": format!("Corte da semântica agora é {}.", format!("{v:.2}").replace('.', ",")),
        "min_sim": round3(v),
    }))
}

#[derive(Deserialize)]
struct DaysQ {
    #[serde(default)]
    days: Option<u32>,
}

#[derive(Serialize, Default)]
struct DayPoint {
    day: String,
    searches: u64,
    zero: u64,
    clicks: u64,
}

async fn searches(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(dq): Query<DaysQ>,
) -> Response {
    require!(st, headers);
    if !st.ch.enabled() {
        return no_store(json!({ "enabled": false }));
    }
    let days = dq.days.unwrap_or(7).clamp(1, 365);
    let db = st.ch.database();
    let w = format!("ts > now() - INTERVAL {days} DAY");
    let ch = &st.ch;
    let (totals, top, zero, pos, recent, daily_s, daily_c) = tokio::join!(
        ch.query_tsv(format!(
            "SELECT count(), uniqExact(norm), countIf(results = 0), countIf(semantic = 1), \
             (SELECT count() FROM {db}.click_log WHERE {w}) FROM {db}.search_log WHERE {w} AND page = 1"
        )),
        ch.query_tsv(format!(
            "SELECT s.norm, s.c, s.r, ifNull(k.clicks, 0) FROM \
             (SELECT norm, count() c, round(avg(results)) r FROM {db}.search_log WHERE {w} AND page = 1 GROUP BY norm) s \
             LEFT JOIN (SELECT norm, count() clicks FROM {db}.click_log WHERE {w} GROUP BY norm) k ON s.norm = k.norm \
             ORDER BY s.c DESC LIMIT 30"
        )),
        ch.query_tsv(format!(
            "SELECT norm, count() c FROM {db}.search_log WHERE {w} AND page = 1 AND results = 0 \
             GROUP BY norm ORDER BY c DESC LIMIT 30"
        )),
        ch.query_tsv(format!(
            "SELECT position, count() FROM {db}.click_log WHERE {w} AND position BETWEEN 1 AND 10 \
             GROUP BY position ORDER BY position"
        )),
        ch.query_tsv(format!(
            "SELECT formatDateTime(ts, '%Y-%m-%dT%H:%i:%S', 'America/Sao_Paulo'), query, results, took_ms, semantic \
             FROM {db}.search_log WHERE page = 1 ORDER BY ts DESC LIMIT 25"
        )),
        ch.query_tsv(format!(
            "SELECT toString(toDate(ts, 'America/Sao_Paulo')) d, count(), countIf(results = 0) \
             FROM {db}.search_log WHERE {w} AND page = 1 GROUP BY d ORDER BY d"
        )),
        ch.query_tsv(format!(
            "SELECT toString(toDate(ts, 'America/Sao_Paulo')) d, count() FROM {db}.click_log \
             WHERE {w} GROUP BY d ORDER BY d"
        )),
    );
    let all = [&totals, &top, &zero, &pos, &recent, &daily_s, &daily_c];
    if let Some(e) = all
        .iter()
        .find_map(|r| r.as_ref().err().map(|e| format!("{e:#}")))
    {
        return err(StatusCode::BAD_GATEWAY, e);
    }
    let n =
        |row: &Vec<String>, i: usize| row.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let s = |row: &Vec<String>, i: usize| row.get(i).cloned().unwrap_or_default();
    let t = totals.unwrap().first().cloned().unwrap_or_default();

    // série diária com todos os dias do período (dias sem busca = 0)
    let mut daily: BTreeMap<String, DayPoint> = BTreeMap::new();
    let today = chrono::Utc::now()
        .with_timezone(&chrono::FixedOffset::west_opt(3 * 3600).unwrap())
        .date_naive();
    for i in (0..days.min(90)).rev() {
        let d = (today - chrono::Duration::days(i as i64)).to_string();
        daily.insert(
            d.clone(),
            DayPoint {
                day: d,
                ..Default::default()
            },
        );
    }
    for r in daily_s.unwrap() {
        let p = daily.entry(s(&r, 0)).or_insert_with(|| DayPoint {
            day: s(&r, 0),
            ..Default::default()
        });
        p.searches = n(&r, 1);
        p.zero = n(&r, 2);
    }
    for r in daily_c.unwrap() {
        let p = daily.entry(s(&r, 0)).or_insert_with(|| DayPoint {
            day: s(&r, 0),
            ..Default::default()
        });
        p.clicks = n(&r, 1);
    }

    no_store(json!({
        "enabled": true,
        "days": days,
        "totals": {
            "searches": n(&t, 0), "unique": n(&t, 1), "zero": n(&t, 2), "semantic": n(&t, 3), "clicks": n(&t, 4)
        },
        "daily": daily.into_values().collect::<Vec<_>>(),
        "top": top.unwrap().iter().map(|r| json!({
            "query": s(r, 0), "count": n(r, 1), "results": n(r, 2), "clicks": n(r, 3)
        })).collect::<Vec<_>>(),
        "zero": zero.unwrap().iter().map(|r| json!({ "query": s(r, 0), "count": n(r, 1) })).collect::<Vec<_>>(),
        "positions": pos.unwrap().iter().map(|r| json!({ "position": n(r, 0), "clicks": n(r, 1) })).collect::<Vec<_>>(),
        "recent": recent.unwrap().iter().map(|r| json!({
            "ts": s(r, 0), "query": s(r, 1), "results": n(r, 2), "took_ms": n(r, 3), "semantic": n(r, 4) == 1
        })).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_compare() {
        let a = AdminAuth {
            password: Some("segredo-forte-123".into()),
            sessions: Mutex::new(HashMap::new()),
        };
        assert!(a.check_password("segredo-forte-123"));
        assert!(!a.check_password("segredo-forte-12"));
        assert!(!a.check_password(""));
        let off = AdminAuth {
            password: None,
            sessions: Mutex::new(HashMap::new()),
        };
        assert!(!off.check_password(""));
    }

    #[test]
    fn session_cookie_roundtrip() {
        let a = AdminAuth {
            password: Some("x".repeat(12)),
            sessions: Mutex::new(HashMap::new()),
        };
        let t = a.new_session();
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            format!("outro=1; {COOKIE}={t}").parse().unwrap(),
        );
        assert!(a.valid(&h));
        a.end(&h);
        assert!(!a.valid(&h));
    }

    #[test]
    fn host_parsing() {
        assert_eq!(host_of("https://WWW.Site.com.br/x?y"), "www.site.com.br");
        assert_eq!(host_of(" site.com.br/ "), "site.com.br");
    }

    #[test]
    fn spa_is_embedded() {
        assert!(
            Assets::get("index.html").is_some(),
            "admin-ui/dist/index.html precisa existir"
        );
    }
}
