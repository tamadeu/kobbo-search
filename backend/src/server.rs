//! API HTTP do Kobbo Search. A página pública fica no frontend (pasta web/).
//!
//! GET /                 aviso de que a busca fica no frontend
//! GET /api/home         dados da tela inicial
//! GET /api/search?q=    JSON: resultados, ficha da entidade, relacionadas, modo do resumo
//! GET /api/entity/...   resumo da Wikipedia e imagem da ficha
//! GET /healthz          { ok, docs }
//! GET /api/suggest?q=   sugestões (buscas populares + completar palavra)
//! POST /api/click       registro de clique (sendBeacon)
//! GET /api/answer?q=    resposta com IA em Server-Sent Events (ver answer.rs)
//! /api/me/*             dados de quem entrou com a Conta Kobbo (ver me_api.rs)
//! /admin/*              área admin (ver admin.rs)

use anyhow::Result;
use axum::extract::{FromRef, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tracing::{error, info};

use crate::admin::AdminAuth;
use crate::answer::{AnswerService, looks_like_question};
use crate::clickhouse::{ClickHouse, ClickLogRow, Row, SearchLogRow, ts_now};
use crate::crawler::Crawler;
use crate::index::{SearchResults, SearchService};
use crate::signals::norm_query;
use axum::response::sse::{KeepAlive, Sse};
use axum::routing::post;

const PER_PAGE: usize = 10;
const MAX_LIMIT: usize = 50;
const MAX_PAGE: usize = 20;

#[derive(Deserialize)]
struct SearchParams {
    #[serde(default)]
    q: String,
    #[serde(default)]
    page: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
    /// "1" = modo Perguntar (gera o resumo com IA sempre)
    #[serde(default)]
    ia: Option<String>,
    /// entidade escolhida para a ficha (quando o nome é ambíguo), ex: Q127892
    #[serde(default)]
    e: Option<String>,
    /// período: d (24 h), s (semana), m (mês), a (ano)
    #[serde(default)]
    when: Option<String>,
}

impl SearchParams {
    fn page(&self) -> usize {
        self.page.unwrap_or(1).clamp(1, MAX_PAGE)
    }
}

#[derive(Clone)]
pub struct AppState {
    pub search: Arc<SearchService>,
    /// Presente quando a API roda dentro do `crawl` (controles do admin)
    pub crawler: Option<Arc<Crawler>>,
    pub admin: Arc<AdminAuth>,
    /// Conta Kobbo: valida tokens e faz o login do admin
    pub accounts: Arc<crate::accounts::Accounts>,
    /// Histórico de quem entrou (None se o RocksDB `users` não abriu)
    pub users: Option<Arc<crate::userdata::UserData>>,
    pub ch: ClickHouse,
    pub answer: Option<Arc<AnswerService>>,
    pub entities: Arc<crate::entities::Entities>,
    pub monitor: Arc<crate::monitor::Monitor>,
    /// fonte externa de resultados (com MOJEEK_API_KEY)
    pub mojeek: Option<Arc<crate::mojeek::Mojeek>>,
}

impl FromRef<AppState> for Arc<SearchService> {
    fn from_ref(s: &AppState) -> Self {
        s.search.clone()
    }
}

pub async fn serve(
    addr: &str,
    data_dir: std::path::PathBuf,
    search: Arc<SearchService>,
    crawler: Option<Arc<Crawler>>,
    ch: ClickHouse,
    answer: Option<Arc<AnswerService>>,
    entities: Arc<crate::entities::Entities>,
) -> Result<()> {
    let accounts = Arc::new(crate::accounts::Accounts::new(
        crate::accounts::AccountsConfig::from_env(),
    ));
    let users = match crate::userdata::UserData::open(&data_dir) {
        Ok(u) => Some(u),
        Err(e) => {
            error!("histórico das contas indisponível: {e:#}");
            None
        }
    };
    let mojeek = crate::mojeek::Mojeek::from_env(Some(data_dir.clone()));
    let state = AppState {
        search,
        crawler,
        admin: Arc::new(AdminAuth::new(accounts.clone())),
        accounts,
        users,
        ch,
        answer,
        entities,
        monitor: crate::monitor::Monitor::from_env(),
        mojeek,
    };
    state.monitor.spawn(state.clone());
    crate::eval::spawn_after_deploy(state.ch.clone(), state.search.clone());
    let app = Router::new()
        .route("/", get(root))
        .route("/api/search", get(api_search))
        .route("/api/suggest", get(api_suggest))
        .route("/api/click", post(api_click))
        .route("/api/answer", get(api_answer))
        .route("/api/entity/summary", get(api_entity_summary))
        .route("/api/entity/image/{id}", get(entity_image))
        .route("/api/home", get(api_home))
        .route("/healthz", get(healthz))
        .route("/metrics", get(metrics))
        .route("/static/{*path}", get(static_file))
        .route("/favicon.ico", get(favicon))
        .merge(crate::admin::routes())
        .merge(crate::me_api::routes())
        .with_state(state)
        .layer(axum::middleware::from_fn_with_state(
            crate::ratelimit::RateLimiter::from_env(),
            crate::ratelimit::middleware,
        ));
    let app = app.layer(axum::middleware::from_fn(log_slow_requests));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    info!(addr, "API de busca no ar");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn run_search(
    svc: Arc<SearchService>,
    q: String,
    offset: usize,
    limit: usize,
    when: Option<crate::pubdate::Recency>,
) -> Result<SearchResults, Response> {
    let opts = crate::index::SearchOpts {
        when,
        ..Default::default()
    };
    tokio::task::spawn_blocking(move || svc.search_with(&q, offset, limit, opts))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r.map_err(|e| format!("{e:#}")))
        .map_err(|e| {
            error!("busca falhou: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, "erro na busca").into_response()
        })
}

fn log_search(st: &AppState, r: &SearchResults, page: usize) {
    if r.query.is_empty() || r.query.len() > 300 {
        return;
    }
    if page == 1 {
        st.search.signals.record_local(&r.query, r.total);
    }
    st.ch.send(Row::Search(SearchLogRow {
        ts: ts_now(),
        query: r.query.clone(),
        norm: norm_query(&r.query),
        results: r.total as u64,
        took_ms: r.took_ms as u32,
        page: page as u16,
        semantic: r.semantic as u8,
        corrected: r
            .corrected_from
            .as_ref()
            .map(|_| r.query.clone())
            .or_else(|| r.did_you_mean.clone())
            .unwrap_or_default(),
    }));
}

/// Busca para o frontend: resultados mais tudo o que a página mostra em volta
/// (buscas relacionadas, ficha da entidade e se o resumo com IA deve começar sozinho).
async fn api_search(State(st): State<AppState>, Query(p): Query<SearchParams>) -> Response {
    let limit = p.limit.unwrap_or(PER_PAGE).clamp(1, MAX_LIMIT);
    let page_n = p.page();
    let offset = (page_n - 1) * limit;
    let when = p.when.as_deref().and_then(crate::pubdate::Recency::parse);
    let mut r = match run_search(st.search.clone(), p.q.clone(), offset, limit, when).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    // filtro de período: o Mojeek não sabe a data de publicação do mesmo jeito, fica de fora
    let external = match (&st.mojeek, when) {
        (Some(m), None) => mix_mojeek(m, &mut r, &p.q, page_n, offset, limit).await,
        _ => 0,
    };
    log_search(&st, &r, page_n);
    let first = page_n == 1 && !r.query.is_empty();
    let panel = if first {
        let (ents, q2, forced) = (st.entities.clone(), p.q.clone(), p.e.clone());
        tokio::task::spawn_blocking(move || panel_data(&ents, &q2, forced.as_deref()))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let related = if first {
        st.search.signals.suggest(&r.query, 4)
    } else {
        vec![]
    };
    let enabled = st.answer.is_some();
    let auto = enabled
        && first
        && !r.hits.is_empty()
        && (p.ia.as_deref() == Some("1") || looks_like_question(&r.query));
    let pages = r.total.div_ceil(limit).min(MAX_PAGE);
    let mut v = serde_json::to_value(&r).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        o.insert("page".into(), page_n.into());
        o.insert("pages".into(), pages.into());
        o.insert("related".into(), serde_json::json!(related));
        o.insert(
            "entity".into(),
            serde_json::to_value(&panel).unwrap_or_default(),
        );
        o.insert(
            "answer".into(),
            serde_json::json!({ "enabled": enabled, "auto": auto }),
        );
        if external > 0 {
            o.insert(
                "external".into(),
                serde_json::json!({ "source": "mojeek", "count": external }),
            );
        }
    }
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

/// Resultado do Mojeek no formato dos resultados do Kobbo.
pub fn mojeek_hit(m: &crate::mojeek::MHit, words: &[String]) -> crate::index::Hit {
    let host = url::Url::parse(&m.url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    crate::index::Hit {
        url: m.url.clone(),
        title: if m.title.trim().is_empty() {
            host.clone()
        } else {
            m.title.clone()
        },
        host,
        snippet: crate::mojeek::highlight(&m.desc, words),
        score: 0.0,
        bm25: None,
        semantic: None,
        published: m.published,
        quality: None,
        lang: None,
        rerank: None,
        host_rank: 0.0,
        click_boost: 1.0,
        relevance: 1.0,
        source: Some("mojeek"),
    }
}

/// Junta resultados do Mojeek conforme o modo. Devolve quantos entraram.
async fn mix_mojeek(
    m: &crate::mojeek::Mojeek,
    r: &mut SearchResults,
    raw_q: &str,
    page_n: usize,
    offset: usize,
    limit: usize,
) -> usize {
    use crate::mojeek::{Mode, dedupe_key};
    let q = raw_q.trim();
    let mode = m.mode();
    let wanted = match mode {
        Mode::Off => false,
        Mode::Only => true,
        Mode::Blend => page_n == 1,
        Mode::Fallback => page_n == 1 && r.hits.len() < m.min_results,
    };
    if !wanted || q.is_empty() || !m.has_budget() {
        return 0;
    }
    let start = if mode == Mode::Only { offset + 1 } else { 1 };
    let got = match m.search(q, start, limit).await {
        Ok(g) => g,
        Err(e) => {
            tracing::debug!("Mojeek: {e:#}");
            return 0;
        }
    };
    let words: Vec<String> = q
        .split_whitespace()
        .filter(|w| !w.contains(':'))
        .map(|w| w.trim_matches('"').to_owned())
        .collect();
    let ext: Vec<crate::index::Hit> = got.iter().map(|h| mojeek_hit(h, &words)).collect();
    let n_ext = ext.len();
    match mode {
        Mode::Only => {
            r.hits = ext;
            // sem total exato: deixa paginar enquanto a página vier cheia
            r.total = offset + n_ext + if n_ext >= limit { limit } else { 0 };
            r.did_you_mean = None;
            n_ext
        }
        Mode::Fallback | Mode::Blend => {
            let mut seen: std::collections::HashSet<String> =
                r.hits.iter().map(|h| dedupe_key(&h.url)).collect();
            let fresh: Vec<crate::index::Hit> = ext
                .into_iter()
                .filter(|h| seen.insert(dedupe_key(&h.url)))
                .collect();
            let mut added = 0;
            if mode == Mode::Fallback {
                for h in fresh {
                    if r.hits.len() >= limit {
                        break;
                    }
                    r.hits.push(h);
                    added += 1;
                }
            } else {
                // intercala: Kobbo, Mojeek, Kobbo, Mojeek…
                let ours = std::mem::take(&mut r.hits);
                let (mut a, mut b) = (ours.into_iter(), fresh.into_iter());
                loop {
                    let x = a.next();
                    let y = b.next();
                    if x.is_none() && y.is_none() {
                        break;
                    }
                    if let Some(x) = x {
                        r.hits.push(x);
                    }
                    if let Some(y) = y {
                        r.hits.push(y);
                    }
                }
                r.hits.truncate(limit.max(10));
                added = r.hits.iter().filter(|h| h.source.is_some()).count();
            }
            r.total = r.total.max(r.hits.len());
            added
        }
        Mode::Off => 0,
    }
}

/// Temas de "Explorar por tema" do app: `$DATA_DIR/themes.json` (lista de
/// `{label, query, icon, image}`). Sem o arquivo, lista vazia e o app usa os dele.
fn home_themes(st: &AppState) -> serde_json::Value {
    st.crawler
        .as_ref()
        .and_then(|c| std::fs::read_to_string(c.data_dir().join("themes.json")).ok())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .filter(|v| v.is_array())
        .unwrap_or_else(|| serde_json::json!([]))
}

/// Dados da tela inicial do frontend.
async fn api_home(State(st): State<AppState>) -> Response {
    let body = serde_json::json!({
        "docs": st.search.num_docs(),
        "top": st.search.signals.top(8),
        "answer_enabled": st.answer.is_some(),
        "themes": home_themes(&st),
    });
    ([(header::CACHE_CONTROL, "public, max-age=60")], Json(body)).into_response()
}

#[derive(Deserialize)]
struct SuggestParams {
    #[serde(default)]
    q: String,
}

/// Buscas populares que começam com o texto + a última palavra completada pelo vocabulário.
async fn api_suggest(State(st): State<AppState>, Query(p): Query<SuggestParams>) -> Response {
    let q = p.q.trim_start();
    let mut out: Vec<String> = vec![];
    if q.chars().count() >= 2 && q.len() <= 200 {
        out = st.search.signals.suggest(q, 6);
        if !q.ends_with(' ') {
            let (head, last) = match q.rfind(' ') {
                Some(i) => (&q[..=i], &q[i + 1..]),
                None => ("", q),
            };
            for w in st.search.vocab.complete(last, 8) {
                let s = format!("{head}{w}");
                if out.len() >= 8 {
                    break;
                }
                if !out.iter().any(|o| norm_query(o) == norm_query(&s)) {
                    out.push(s);
                }
            }
        }
    }
    ([(header::CACHE_CONTROL, "public, max-age=60")], Json(out)).into_response()
}

#[derive(Deserialize)]
struct ClickBody {
    #[serde(default)]
    q: String,
    url: String,
    #[serde(default)]
    pos: u16,
}

async fn api_click(State(st): State<AppState>, Json(b): Json<ClickBody>) -> StatusCode {
    let ok = b.url.len() <= 2048
        && b.q.len() <= 300
        && (b.url.starts_with("http://") || b.url.starts_with("https://"));
    if ok {
        let host = url::Url::parse(&b.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default();
        st.ch.send(Row::Click(ClickLogRow {
            ts: ts_now(),
            norm: norm_query(&b.q),
            query: b.q,
            url: b.url,
            host,
            position: b.pos,
        }));
    }
    StatusCode::NO_CONTENT
}

async fn api_answer(
    State(st): State<AppState>,
    headers: axum::http::HeaderMap,
    Query(p): Query<SuggestParams>,
) -> Response {
    let Some(ans) = st.answer.clone() else {
        return (StatusCode::NOT_FOUND, "resposta com IA desligada").into_response();
    };
    let ip = crate::ratelimit::client_ip(&headers);
    let q: String = p.q.trim().chars().take(300).collect();
    Sse::new(ans.stream(st.search.clone(), q, ip))
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[derive(Deserialize)]
struct EntityParams {
    id: String,
}

/// Parágrafo de abertura da Wikipedia para a ficha (carregado depois da página).
async fn api_entity_summary(State(st): State<AppState>, Query(p): Query<EntityParams>) -> Response {
    let ok_id = p.id.len() <= 16
        && p.id.starts_with('Q')
        && p.id.len() > 1
        && p.id[1..].bytes().all(|b| b.is_ascii_digit());
    if !ok_id {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let image = async {
        let file = st.entities.db()?.get(&p.id)?.image?;
        match st.entities.image_info(&file).await {
            Ok(i) => i,
            Err(e) => {
                tracing::debug!("imagem do Commons ({file}): {e:#}");
                None
            }
        }
    };
    let (summary, image) = tokio::join!(st.entities.summary(&p.id), image);
    let summary = summary.unwrap_or_else(|e| {
        tracing::debug!("resumo da Wikipedia ({}): {e:#}", p.id);
        None
    });
    if summary.is_none() && image.is_none() {
        return StatusCode::NO_CONTENT.into_response();
    }
    let body = serde_json::json!({
        "extract": summary.as_ref().map(|s| s.extract.as_str()),
        "url": summary.as_ref().map(|s| s.url.as_str()),
        "image": image.map(|i| serde_json::json!({
            "author": i.author, "license": i.license, "license_url": i.license_url, "page": i.page,
        })),
    });
    (
        [(header::CACHE_CONTROL, "public, max-age=86400")],
        Json(body),
    )
        .into_response()
}

/// Imagem da ficha (miniatura do Commons em cache no servidor).
async fn entity_image(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    let valid = id.len() > 1
        && id.len() <= 16
        && id.starts_with('Q')
        && id[1..].bytes().all(|b| b.is_ascii_digit());
    if !valid {
        return StatusCode::NOT_FOUND.into_response();
    }
    match st.entities.image_bytes(&id).await {
        Ok(Some((bytes, ct))) => (
            [
                (header::CONTENT_TYPE, ct),
                (header::CACHE_CONTROL, "public, max-age=604800".to_owned()),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            ],
            bytes,
        )
            .into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            tracing::debug!("imagem da entidade {id}: {e:#}");
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

/// Métricas no formato Prometheus. O Traefik só publica /api e /admin, então isto fica
/// na rede interna; com METRICS_TOKEN exige `Authorization: Bearer`.
async fn metrics(State(st): State<AppState>, headers: axum::http::HeaderMap) -> Response {
    if let Some(tok) = st.monitor.metrics_token() {
        let ok = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .is_some_and(|v| v.trim() == tok);
        if !ok {
            return StatusCode::UNAUTHORIZED.into_response();
        }
    }
    let st2 = st.clone();
    let body = tokio::task::spawn_blocking(move || st2.monitor.render(&st2))
        .await
        .unwrap_or_default();
    (
        [
            (
                header::CONTENT_TYPE,
                "text/plain; version=0.0.4; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

/// Registra requisições que demoraram mais de 2 s (só o caminho, sem a busca em si).
async fn log_slow_requests(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let start = std::time::Instant::now();
    let path = req.uri().path().to_owned();
    let res = next.run(req).await;
    let took = start.elapsed();
    crate::monitor::METRICS.record(&path, res.status().as_u16(), took);
    if took > std::time::Duration::from_secs(2) {
        tracing::warn!(caminho = %path, ms = took.as_millis() as u64, "requisição lenta");
    }
    res
}

async fn healthz(State(st): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "docs": st.search.num_docs(),
        "semantic": st.search.semantic_ready(),
        "answer": st.answer.is_some(),
    }))
}

#[derive(rust_embed::RustEmbed)]
#[folder = "static/"]
struct Static;

/// Fontes e outros arquivos da página pública, embutidos no binário.
async fn static_file(axum::extract::Path(path): axum::extract::Path<String>) -> Response {
    match Static::get(&path) {
        Some(f) => (
            [
                (header::CONTENT_TYPE, f.metadata.mimetype().to_owned()),
                (header::CACHE_CONTROL, "public, max-age=604800".to_owned()),
            ],
            f.data.into_owned(),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Sem página própria: quem chega aqui (fora do roteamento do Traefik) vai para o admin
/// ou lê o aviso.
async fn root() -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(
            r#"<!doctype html><html lang="pt-BR"><meta charset="utf-8"><meta name="robots" content="noindex"><title>Kobbo Search API</title><body style="font:16px system-ui;margin:3rem auto;max-width:36rem;padding:0 1rem"><h1>Kobbo Search API</h1><p>A página de busca é servida pelo frontend (pasta <code>web/</code>). Aqui ficam <code>/api</code> e o <a href="/admin">admin</a>.</p></body></html>"#,
        ),
    )
        .into_response()
}

/// Ícone da aba (navegadores antigos pedem /favicon.ico; mandamos o PNG de 32 px).
async fn favicon() -> Response {
    match Static::get("brand/icon-32.png") {
        Some(f) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, "public, max-age=604800"),
            ],
            f.data.into_owned(),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Dados da ficha da entidade, no JSON da busca (o frontend monta a ficha).
#[derive(Serialize)]
pub struct Panel {
    pub id: String,
    pub label: String,
    pub desc: String,
    pub kind: &'static str,
    /// a entidade tem imagem: o frontend carrega /api/entity/image/{id} (crédito em /api/entity/summary)
    pub image: bool,
    /// "contain" para bandeiras e logos (não cortar), "cover" para fotos
    pub image_fit: &'static str,
    pub wiki_url: String,
    pub wikidata_url: String,
    pub rows: Vec<PanelRow>,
    pub website: Option<PanelLink>,
    pub map_url: Option<String>,
    /// outras entidades com o mesmo nome ("Também pode ser")
    pub others: Vec<PanelRef>,
    /// entidades do mesmo grupo ("Veja também")
    pub related: Vec<PanelRef>,
}

#[derive(Serialize)]
pub struct PanelRow {
    pub label: &'static str,
    pub parts: Vec<PanelPart>,
    pub sep: &'static str,
}

#[derive(Serialize)]
pub struct PanelPart {
    pub text: String,
    /// id de outra entidade com ficha (vira link para a busca dela)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

#[derive(Serialize)]
pub struct PanelLink {
    pub url: String,
    pub host: String,
}

#[derive(Serialize)]
pub struct PanelRef {
    pub id: String,
    pub label: String,
    pub desc: String,
}

fn panel_data(ents: &crate::entities::Entities, q: &str, forced: Option<&str>) -> Option<Panel> {
    use crate::entities::Val;
    let db = ents.db()?;
    let norm = crate::entities::entity_query(q)?;
    let l = db.link(&norm, forced)?;
    let e = &l.entity;
    let rows = crate::entities::rows(&db, e, 8)
        .into_iter()
        .map(|r| PanelRow {
            label: r.label,
            sep: r.sep,
            parts: r
                .parts
                .into_iter()
                .map(|s| PanelPart {
                    text: s.text,
                    id: s.link,
                })
                .collect(),
        })
        .collect();
    let area = crate::entities::fact(e, "P2046").and_then(|v| match v.first() {
        Some(Val::Qty { n, .. }) => Some(*n),
        _ => None,
    });
    let website = e.website.as_ref().map(|site| PanelLink {
        url: site.clone(),
        host: url::Url::parse(site)
            .ok()
            .and_then(|u| {
                u.host_str()
                    .map(|h| h.trim_start_matches("www.").to_owned())
            })
            .unwrap_or_default(),
    });
    let map_url = e.coord.map(|(lat, lon)| {
        let zoom = match area {
            Some(a) if a > 50_000.0 => 6,
            Some(a) if a > 1_000.0 => 9,
            Some(_) => 12,
            None => 10,
        };
        format!("https://www.openstreetmap.org/?mlat={lat:.5}&mlon={lon:.5}#map={zoom}/{lat:.4}/{lon:.4}")
    });
    let image_fit = match &e.image {
        Some(f)
            if {
                let f = f.to_ascii_lowercase();
                f.ends_with(".svg") || f.ends_with(".png")
            } =>
        {
            "contain"
        }
        _ => "cover",
    };
    Some(Panel {
        id: e.id.clone(),
        label: e.label.clone(),
        desc: e.desc.clone(),
        kind: e.kind().as_str(),
        image: e.image.is_some(),
        image_fit,
        wiki_url: ents.wiki_url(&e.title),
        wikidata_url: format!("https://www.wikidata.org/wiki/{}", e.id),
        rows,
        website,
        map_url,
        others: l
            .others
            .iter()
            .map(|(id, label, desc)| PanelRef {
                id: id.clone(),
                label: label.clone(),
                desc: desc.clone(),
            })
            .collect(),
        related: db
            .related(e, 4)
            .into_iter()
            .map(|r| PanelRef {
                id: r.id,
                label: r.label,
                desc: r.desc,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_fonts_are_embedded() {
        assert!(Static::get("fonts/inter.woff2").is_some());
        assert!(Static::get("fonts/space-grotesk.woff2").is_some());
    }
}
