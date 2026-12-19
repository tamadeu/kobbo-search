//! API HTTP e página de resultados do Kobbo Search.
//!
//! GET /                 página de busca (HTML renderizado no servidor, sem JS)
//! GET /api/search?q=    JSON: { query, total, offset, took_ms, hits[] }
//! GET /healthz          { ok, docs }
//! GET /api/suggest?q=   sugestões (buscas populares + completar palavra)
//! POST /api/click       registro de clique (sendBeacon)
//! GET /api/answer?q=    resposta com IA em Server-Sent Events (ver answer.rs)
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
use crate::index::{SearchResults, SearchService, html_escape};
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
    pub ch: ClickHouse,
    pub answer: Option<Arc<AnswerService>>,
    pub entities: Arc<crate::entities::Entities>,
}

impl FromRef<AppState> for Arc<SearchService> {
    fn from_ref(s: &AppState) -> Self {
        s.search.clone()
    }
}

pub async fn serve(
    addr: &str,
    search: Arc<SearchService>,
    crawler: Option<Arc<Crawler>>,
    ch: ClickHouse,
    answer: Option<Arc<AnswerService>>,
    entities: Arc<crate::entities::Entities>,
) -> Result<()> {
    let state = AppState {
        search,
        crawler,
        admin: Arc::new(AdminAuth::from_env()),
        ch,
        answer,
        entities,
    };
    let app = Router::new()
        .route("/", get(page))
        .route("/api/search", get(api_search))
        .route("/api/suggest", get(api_suggest))
        .route("/api/click", post(api_click))
        .route("/api/answer", get(api_answer))
        .route("/api/entity/summary", get(api_entity_summary))
        .route("/img/e/{id}", get(entity_image))
        .route("/api/entity/image/{id}", get(entity_image))
        .route("/api/home", get(api_home))
        .route("/healthz", get(healthz))
        .route("/static/{*path}", get(static_file))
        .route("/favicon.ico", get(favicon))
        .merge(crate::admin::routes())
        .with_state(state);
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
) -> Result<SearchResults, Response> {
    tokio::task::spawn_blocking(move || svc.search(&q, offset, limit))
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
    let r = match run_search(st.search.clone(), p.q.clone(), offset, limit).await {
        Ok(r) => r,
        Err(resp) => return resp,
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
    }
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

/// Dados da tela inicial do frontend.
async fn api_home(State(st): State<AppState>) -> Response {
    let body = serde_json::json!({
        "docs": st.search.num_docs(),
        "top": st.search.signals.top(8),
        "answer_enabled": st.answer.is_some(),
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
    let ip = crate::answer::client_ip(&headers);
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

/// Registra requisições que demoraram mais de 2 s (só o caminho, sem a busca em si).
async fn log_slow_requests(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let start = std::time::Instant::now();
    let path = req.uri().path().to_owned();
    let res = next.run(req).await;
    let took = start.elapsed();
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

/// Símbolo (dois anéis) e nome em curvas, herdando a cor do texto; o anel azul usa --accent.
const LOGO_MARK: &str = include_str!("../static/brand/mark-inline.svg");
const LOGO_WORD: &str = include_str!("../static/brand/word-inline.svg");

fn logo_html(extra: &str) -> String {
    format!(
        r#"<a href="/" class="logo {extra}" aria-label="Kobbo Search, início">{LOGO_MARK}{LOGO_WORD}<span class="logo-sub" aria-hidden="true">search</span></a>"#
    )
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

/// O que a página precisa saber além dos resultados.
struct Ctx {
    /// resposta com IA disponível (mostra o modo "Perguntar")
    ask_enabled: bool,
    /// o usuário escolheu "Perguntar"
    ask: bool,
}

async fn page(State(st): State<AppState>, Query(p): Query<SearchParams>) -> Response {
    let q = p.q.trim().to_owned();
    let ctx = Ctx {
        ask_enabled: st.answer.is_some(),
        ask: st.answer.is_some() && p.ia.as_deref() == Some("1"),
    };
    if q.is_empty() {
        let top = st.search.signals.top(8);
        return Html(layout("", &home(st.search.num_docs(), &top), &ctx)).into_response();
    }
    let page_n = p.page();
    let results = match run_search(
        st.search.clone(),
        q.clone(),
        (page_n - 1) * PER_PAGE,
        PER_PAGE,
    )
    .await
    {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    log_search(&st, &results, page_n);
    let answer = (ctx.ask_enabled && page_n == 1 && !results.hits.is_empty())
        .then(|| ctx.ask || looks_like_question(&results.query));
    let panel = if page_n == 1 {
        let (ents, q2, forced) = (st.entities.clone(), q.clone(), p.e.clone());
        tokio::task::spawn_blocking(move || panel_html(&ents, &q2, forced.as_deref()))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let related = if page_n == 1 {
        st.search.signals.suggest(&results.query, 4)
    } else {
        vec![]
    };
    Html(layout(
        &q,
        &results_html(&results, page_n, answer, &related, panel.as_deref()),
        &ctx,
    ))
    .into_response()
}

const ICON_HISTORY: &str = r#"<svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5"/><path d="M12 7v5l3 2"/></svg>"#;
const ICON_SPARK: &str = r#"<svg aria-hidden="true" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l2.2 5.8L20 11l-5.8 2.2L12 19l-2.2-5.8L4 11l5.8-2.2z"/></svg>"#;

fn home(docs: u64, top: &[String]) -> String {
    let chips = |items: &[(String, String)]| -> String {
        items
            .iter()
            .map(|(q, label)| {
                format!(
                    r#"<a class="chip" href="/?q={}">{}</a>"#,
                    url_encode(q),
                    html_escape(label)
                )
            })
            .collect()
    };
    let explore = if top.is_empty() {
        let tips: Vec<(String, String)> = [
            ("\"pão de fermentação natural\"", "\"frase exata\""),
            ("imposto de renda site:gov.br", "site:gov.br"),
            ("receita bolo -chocolate", "-excluir palavra"),
            ("vinho OR espumante", "isto OR aquilo"),
        ]
        .iter()
        .map(|(q, l)| (q.to_string(), l.to_string()))
        .collect();
        format!(
            r#"<section class="sec explore"><h2 class="label">Dicas de busca</h2><div class="chips">{}</div></section>"#,
            chips(&tips)
        )
    } else {
        let items: Vec<(String, String)> = top.iter().map(|q| (q.clone(), q.clone())).collect();
        format!(
            r#"<section class="sec explore"><h2 class="label">Em alta</h2><div class="chips">{}</div></section>"#,
            chips(&items)
        )
    };
    format!(
        r##"<header class="topbar">
  {logo}
  <a class="icon-btn" href="#recentes" aria-label="Buscas recentes">{ICON_HISTORY}</a>
</header>
<section class="hello">
  <p class="greet" id="greet">Olá</p>
  <h1>O que você quer encontrar hoje?</h1>
</section>
<!--dock-->
<section class="sec" id="recentes" hidden>
  <div class="sec-head"><h2 class="label">Continuar<span class="only-d"> de onde parou</span></h2><button type="button" class="link-btn" id="clear-recent">Limpar</button></div>
  <div class="recent" id="recent-list"></div>
  <p class="hint">Suas buscas ficam só neste aparelho.</p>
</section>
{explore}
<p class="hint foot">{} páginas no índice</p>"##,
        fmt_int(docs),
        logo = logo_html("")
    )
}

/// Inicial e cor estáveis por host, no lugar do favicon (que exigiria buscar no site).
fn host_badge(host: &str) -> String {
    const TINTS: [(&str, &str); 6] = [
        ("#E4E9FF", "#2A3FB0"),
        ("#E1F1EA", "#1D6B4F"),
        ("#FBE7DF", "#9A3B17"),
        ("#EFE6FA", "#5F3696"),
        ("#FFF1D6", "#7A5300"),
        ("#E3EEF5", "#245570"),
    ];
    let name = host.trim_start_matches("www.");
    let letter = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "·".into());
    let h = name
        .bytes()
        .fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    let (bg, fg) = TINTS[(h % TINTS.len() as u32) as usize];
    format!(
        r#"<span class="fav" aria-hidden="true" style="background:{bg};color:{fg}">{}</span>"#,
        html_escape(&letter)
    )
}

/// Caminho da URL sem esquema e host, para exibir ao lado do site.
fn url_path(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(u) => {
            let p = u.path().trim_end_matches('/');
            let p = p.trim_start_matches('/').replace('/', " › ");
            truncate(&p, 48)
        }
        Err(_) => String::new(),
    }
}

/// `answer`: None = sem IA; Some(true) = gera sozinha; Some(false) = botão.
fn results_html(
    r: &SearchResults,
    page_n: usize,
    answer: Option<bool>,
    related: &[String],
    panel: Option<&str>,
) -> String {
    let mut h = String::from(r#"<div class="cols"><div class="col-main">"#);
    if let Some(orig) = &r.corrected_from {
        h.push_str(&format!(
            r#"<p class="fix">Mostrando resultados para <a href="/?q={}">{}</a>. Nada encontrado para <i>{}</i>.</p>"#,
            url_encode(&r.query),
            html_escape(&r.query),
            html_escape(orig)
        ));
    } else if let Some(dym) = &r.did_you_mean {
        h.push_str(&format!(
            r#"<p class="fix">Você quis dizer <a href="/?q={}">{}</a>?</p>"#,
            url_encode(dym),
            html_escape(dym)
        ));
    }
    let related_html = if related.is_empty() {
        String::new()
    } else {
        let items: String = related
            .iter()
            .map(|q| {
                format!(
                    r#"<a class="deeper" href="/?q={}">{}<span aria-hidden="true">→</span></a>"#,
                    url_encode(q),
                    html_escape(q)
                )
            })
            .collect();
        format!(r#"<div class="label sm">Aprofundar</div><div class="deepers">{items}</div>"#)
    };
    if let Some(auto) = answer {
        h.push_str(&format!(
            r#"<section id="answer" class="card answer" data-auto="{}" aria-live="polite">
  <div class="ans-head">{ICON_SPARK}Resumo</div>
  <p class="ans-title only-d">{qtitle}</p>
  <div class="ans-body">{}</div>
  {}
  <div class="ans-src"></div>
  <p class="ans-note"{}>Gerado por IA a partir das páginas abaixo. Confira nas fontes.</p>
  {follow}
  {}
</section>"#,
            u8::from(auto),
            if auto { "Lendo as páginas…" } else { "" },
            if auto {
                ""
            } else {
                r#"<button class="ans-btn" type="button">Resumir com IA</button>"#
            },
            if auto { "" } else { " hidden" },
            if related_html.is_empty() {
                String::new()
            } else {
                format!(r#"<div class="only-m"><div class="divider"></div>{related_html}</div>"#)
            },
            qtitle = html_escape(&r.query),
            follow = FOLLOW_FORM,
        ));
    }
    let stats = if r.total == 0 {
        String::new()
    } else {
        format!(
            r#"<span class="hint">Cerca de {} · {} s</span>"#,
            fmt_int(r.total as u64),
            format!("{:.2}", r.took_ms as f64 / 1000.0).replace('.', ",")
        )
    };
    h.push_str(&format!(
        r#"<div class="sec-head web"><h2 class="label">Na web</h2>{stats}</div>"#
    ));
    if r.hits.is_empty() {
        h.push_str(&format!(
            r#"<p class="card empty">Nenhum resultado para <b>{}</b>. Tente outras palavras ou menos termos.</p>"#,
            html_escape(&r.query)
        ));
    }
    for (i, hit) in r.hits.iter().enumerate() {
        let title = if hit.title.is_empty() {
            &hit.url
        } else {
            &hit.title
        };
        let path = url_path(&hit.url);
        h.push_str(&format!(
            r#"<article class="card hit">
  <a class="hit-link" href="{url}" rel="noopener" data-pos="{pos}">
    <span class="src">{badge}<span class="src-txt"><span class="host">{host}</span>{path}</span></span>
    <span class="title">{title}</span>
  </a>
  <p class="snippet">{snippet}</p>
</article>"#,
            url = html_escape(&hit.url),
            badge = host_badge(&hit.host),
            host = html_escape(hit.host.trim_start_matches("www.")),
            path = if path.is_empty() {
                String::new()
            } else {
                format!(r#"<span class="path"> › {}</span>"#, html_escape(&path))
            },
            title = html_escape(title),
            snippet = hit.snippet,
            pos = r.offset + i + 1,
        ));
    }
    if answer.is_none() && !related_html.is_empty() {
        h.push_str(&format!(
            r#"<section class="card related only-m">{related_html}</section>"#
        ));
    }

    let pages = r.total.div_ceil(PER_PAGE).min(MAX_PAGE);
    if pages > 1 {
        let qenc = url_encode(&r.query);
        h.push_str(r#"<nav class="pager" aria-label="Páginas">"#);
        if page_n > 1 {
            h.push_str(&format!(
                r#"<a class="chip" href="/?q={qenc}&page={}">‹ Anterior</a>"#,
                page_n - 1
            ));
        }
        h.push_str(&format!(
            r#"<span class="hint">Página {page_n} de {pages}</span>"#
        ));
        if page_n < pages {
            h.push_str(&format!(
                r#"<a class="chip strong" href="/?q={qenc}&page={}">Próxima ›</a>"#,
                page_n + 1
            ));
        }
        h.push_str("</nav>");
    }
    h.push_str("</div>");
    if panel.is_some() || !related_html.is_empty() {
        h.push_str(r#"<aside class="col-side">"#);
        if let Some(p) = panel {
            h.push_str(p);
        }
        if !related_html.is_empty() {
            h.push_str(&format!(
                r#"<section class="card related only-d">{}</section>"#,
                related_html.replace(
                    r#"<div class="label sm">Aprofundar</div>"#,
                    r#"<h2 class="side-h">Aprofundar</h2>"#
                )
            ));
        }
        h.push_str("</aside>");
    }
    h.push_str("</div>");
    h
}

/// Dados da ficha da entidade, usados no HTML do backend e no JSON da API (frontend).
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

/// Ficha da entidade em HTML (página servida pelo próprio backend).
fn panel_html(ents: &crate::entities::Entities, q: &str, forced: Option<&str>) -> Option<String> {
    let p = panel_data(ents, q, forced)?;
    let qenc = url_encode(q);
    let refs = |items: &[PanelRef],
                q_of: &dyn Fn(&PanelRef) -> String,
                class: &str,
                title_class: &str|
     -> String {
        items
            .iter()
            .map(|r| {
                format!(
                    r#"<a class="{class}" href="/?q={}&e={}"><span{}>{}</span>{}</a>"#,
                    q_of(r),
                    html_escape(&r.id),
                    if title_class.is_empty() {
                        String::new()
                    } else {
                        format!(r#" class="{title_class}""#)
                    },
                    html_escape(&r.label),
                    if r.desc.is_empty() {
                        String::new()
                    } else {
                        format!(r#"<small>{}</small>"#, html_escape(&r.desc))
                    }
                )
            })
            .collect()
    };
    let rows: String = p
        .rows
        .iter()
        .map(|row| {
            let parts: Vec<String> = row
                .parts
                .iter()
                .map(|s| match &s.id {
                    Some(id) => format!(
                        r#"<a href="/?q={}&e={}">{}</a>"#,
                        url_encode(&s.text),
                        html_escape(id),
                        html_escape(&s.text)
                    ),
                    None => html_escape(&s.text),
                })
                .collect();
            format!(
                r#"<div class="kp-row"><dt>{}</dt><dd>{}</dd></div>"#,
                row.label,
                parts.join(row.sep)
            )
        })
        .collect();
    let mut links = String::new();
    if let Some(w) = &p.website {
        links.push_str(&format!(
            r#"<a class="chip" href="{}" rel="noopener">Site oficial<span class="kp-host">{}</span></a>"#,
            html_escape(&w.url),
            html_escape(&w.host)
        ));
    }
    if let Some(m) = &p.map_url {
        links.push_str(&format!(
            r#"<a class="chip" href="{}" rel="noopener">Ver no mapa</a>"#,
            html_escape(m)
        ));
    }
    let others = refs(&p.others, &|_| qenc.clone(), "kp-other", "");
    let related = refs(&p.related, &|r| url_encode(&r.label), "kp-rel", "kp-rel-t");
    let figure = if p.image {
        format!(
            r#"<figure class="kp-fig{fit}" hidden><img src="/api/entity/image/{id}" alt="{label}" decoding="async"><figcaption class="kp-credit"></figcaption></figure>"#,
            fit = if p.image_fit == "contain" {
                " contain"
            } else {
                ""
            },
            id = html_escape(&p.id),
            label = html_escape(&p.label),
        )
    } else {
        String::new()
    };
    Some(format!(
        r#"<section class="card kp" aria-label="Sobre {label}">
  {figure}
  <h2 class="kp-title">{label}</h2>
  {desc}
  <div class="kp-abs" data-id="{id}" hidden><p class="kp-text"></p><a class="kp-wiki" href="{wiki}" rel="noopener">Wikipedia</a></div>
  {facts}
  {links}
  {others}
  {related}
  <p class="kp-src">Dados: <a href="{wikidata}" rel="noopener">Wikidata</a> · texto: Wikipedia (CC BY-SA)</p>
</section>"#,
        label = html_escape(&p.label),
        desc = if p.desc.is_empty() {
            String::new()
        } else {
            format!(r#"<p class="kp-desc">{}</p>"#, html_escape(&p.desc))
        },
        id = html_escape(&p.id),
        wiki = html_escape(&p.wiki_url),
        wikidata = html_escape(&p.wikidata_url),
        facts = if rows.is_empty() {
            String::new()
        } else {
            format!(r#"<dl class="kp-facts">{rows}</dl>"#)
        },
        links = if links.is_empty() {
            String::new()
        } else {
            format!(r#"<div class="kp-links">{links}</div>"#)
        },
        related = if related.is_empty() {
            String::new()
        } else {
            format!(
                r#"<div class="kp-related"><h3 class="kp-sub">Veja também</h3><div class="kp-rel-grid">{related}</div></div>"#
            )
        },
        others = if others.is_empty() {
            String::new()
        } else {
            format!(r#"<div class="kp-others"><p class="hint">Também pode ser</p>{others}</div>"#)
        },
    ))
}

/// Pergunta seguinte no card do resumo (desktop): nova busca já no modo Perguntar.
const FOLLOW_FORM: &str = r#"<form class="follow only-d" action="/" method="get">
    <label for="fq" class="sr">Fazer outra pergunta</label>
    <input id="fq" name="q" placeholder="Faça outra pergunta…" autocomplete="off">
    <input type="hidden" name="ia" value="1">
    <button class="go sq" aria-label="Perguntar"><svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 19V5M5 12l7-7 7 7"/></svg></button>
  </form>"#;

fn dock(q: &str, ctx: &Ctx) -> String {
    let modes = if ctx.ask_enabled {
        format!(
            r#"<div class="modes" role="radiogroup" aria-label="Modo">
    <label><input type="radio" name="ia" value="0"{}><span>Buscar</span></label>
    <label><input type="radio" name="ia" value="1"{}><span>Perguntar</span></label>
  </div>"#,
            if ctx.ask { "" } else { " checked" },
            if ctx.ask { " checked" } else { "" },
        )
    } else {
        String::new()
    };
    format!(
        r#"<div class="dock">
<form action="/" method="get" class="search" role="search">
  <div class="field">
    <svg class="lead" aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="M20 20l-4-4"/></svg>
    <label for="q" class="sr">Pesquisar</label>
    <input id="q" name="q" value="{v}" placeholder="{ph}" autocomplete="off" enterkeyhint="search" autocapitalize="off" spellcheck="false">
    <span class="tool-hint">Use "aspas", site:dominio.com.br ou -palavra</span>
    <kbd class="kbd" id="kbd">Ctrl K</kbd>
    <button type="button" class="ghost" id="clear" aria-label="Limpar"{clear_hidden}><svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6 6l12 12M18 6L6 18"/></svg></button>
    <button type="button" class="ghost" id="mic" aria-label="Falar" hidden><svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0 0 14 0M12 18v3"/></svg></button>
    <button class="go" aria-label="Buscar"><svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="6.5"/><path d="M20 20l-4.2-4.2"/></svg></button>
  </div>
  {modes}
</form>
</div>"#,
        v = html_escape(q),
        ph = if ctx.ask_enabled {
            "Pesquise ou pergunte…"
        } else {
            "Pesquisar na web"
        },
        clear_hidden = if q.is_empty() { " hidden" } else { "" },
    )
}

/// Barra lateral do desktop: nova busca, modos e buscas recentes (do aparelho).
fn sidebar(q: &str, ctx: &Ctx) -> String {
    let buscar = if q.is_empty() {
        "/".to_owned()
    } else {
        format!("/?q={}", url_encode(q))
    };
    let perguntar = if q.is_empty() {
        "/?ia=1".to_owned()
    } else {
        format!("/?q={}&ia=1", url_encode(q))
    };
    let item = |href: &str, label: &str, on: bool| {
        format!(
            r#"<a href="{}" class="side-item{}"{}>{label}</a>"#,
            html_escape(href),
            if on { " on" } else { "" },
            if on { r#" aria-current="page""# } else { "" }
        )
    };
    let modes = if ctx.ask_enabled {
        format!(
            r#"<nav class="side-modes" aria-label="Modo">{}{}</nav>"#,
            item(&buscar, "Buscar", !ctx.ask),
            item(&perguntar, "Perguntar", ctx.ask)
        )
    } else {
        String::new()
    };
    format!(
        r#"<aside class="side" aria-label="Navegação">
  {logo}
  <a href="/{new_q}" class="side-new"><svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>Nova busca</a>
  {modes}
  <div class="side-recent">
    <h2 class="label side-label">Recentes</h2>
    <div id="side-recent-list"></div>
    <p class="hint side-empty" id="side-empty">Suas buscas aparecem aqui e ficam só neste aparelho.</p>
  </div>
</aside>"#,
        new_q = if ctx.ask { "?ia=1" } else { "" },
        logo = logo_html("side-logo"),
    )
}

fn layout(q: &str, body: &str, ctx: &Ctx) -> String {
    let dock = dock(q, ctx);
    let (page_cls, main) = if q.is_empty() {
        ("home", body.replacen("<!--dock-->", &dock, 1))
    } else {
        (
            "serp",
            format!(
                r#"<header class="rhead">
  <a href="/" class="icon-btn plain" aria-label="Início"><svg aria-hidden="true" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M15 18l-6-6 6-6"/></svg></a>
  <h1>{logo}<span class="rq">{}</span></h1>
  <button type="button" class="icon-btn" id="share" aria-label="Compartilhar busca" hidden><svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 15V3M7 8l5-5 5 5"/><path d="M5 13v6a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-6"/></svg></button>
</header>
{dock}
{body}"#,
                html_escape(q),
                logo = logo_html("sm"),
            ),
        )
    };
    let title = if q.is_empty() {
        "Kobbo Search".to_owned()
    } else {
        format!("{} - Kobbo Search", html_escape(q))
    };
    format!(
        r##"<!DOCTYPE html>
<html lang="pt-BR"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<meta name="theme-color" content="#F3F4F7" media="(prefers-color-scheme: light)">
<meta name="theme-color" content="#0E1014" media="(prefers-color-scheme: dark)">
<title>{title}</title>
<link rel="preload" href="/static/fonts/inter.woff2" as="font" type="font/woff2" crossorigin>
<link rel="icon" href="/static/brand/favicon.svg" type="image/svg+xml">
<link rel="icon" href="/favicon.ico" sizes="32x32">
<link rel="apple-touch-icon" href="/static/brand/icon-180.png">
<style>{css}</style></head>
<body class="{page_cls}" data-q="{dq}">
<div class="app">
{side}
<main class="wrap">
{main}
</main>
</div>
<script>{script}</script>
</body></html>"##,
        css = PAGE_CSS,
        side = sidebar(q, ctx),
        dq = html_escape(q),
        script = PAGE_JS
    )
}

/// Estilo da página pública (conceito "busca no alcance do polegar").
const PAGE_CSS: &str = r#"
@font-face{font-family:Inter;src:url(/static/fonts/inter.woff2) format("woff2");font-weight:100 900;font-display:swap}
@font-face{font-family:"Space Grotesk";src:url(/static/fonts/space-grotesk.woff2) format("woff2");font-weight:300 700;font-display:swap}
.cols{display:flex;flex-direction:column}.col-side{order:-1}
.kp{padding:18px;margin:0 0 16px;display:flex;flex-direction:column;gap:12px}
.kp-fig{margin:-18px -18px 0;position:relative;background:var(--chip);border-radius:20px 20px 0 0;overflow:hidden}
.kp-fig[hidden]{display:none}
.kp-fig img{display:block;width:100%;height:200px;object-fit:cover}
.kp-fig.contain img{object-fit:contain;padding:16px;box-sizing:border-box}
.kp-credit{padding:6px 12px;font-size:11px;color:var(--muted);background:var(--card);border-bottom:1px solid var(--line);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.kp-credit a{text-decoration:underline}
.kp-title{margin:0;font-family:"Space Grotesk",Inter,sans-serif;font-weight:600;font-size:22px;line-height:1.2}
.kp-desc{margin:-6px 0 0;font-size:14px;color:var(--muted)}
.kp-abs[hidden]{display:none}.kp-text{margin:0;font-size:14px;line-height:1.55}
.kp-wiki{display:inline-block;margin-top:4px;font-size:12px;color:var(--muted);text-decoration:underline}
.kp-facts{margin:0;display:flex;flex-direction:column;border-top:1px solid var(--line)}
.kp-row{display:grid;grid-template-columns:minmax(0,40%) minmax(0,1fr);gap:12px;padding:9px 0;border-bottom:1px solid var(--line);font-size:14px}
.kp-row dt{color:var(--muted)}.kp-row dd{margin:0;overflow-wrap:anywhere}.kp-row a{color:var(--accent)}
.kp-links{display:flex;flex-wrap:wrap;gap:8px}.kp-host{margin-left:6px;color:var(--muted);font-size:12px}
.kp-others{display:flex;flex-direction:column;gap:6px}.kp-others .hint{margin:0}
.kp-other{display:flex;flex-direction:column;padding:9px 12px;border-radius:12px;border:1px solid var(--line);font-size:14px}
.kp-other small{color:var(--muted);font-size:12px}
.kp-related{display:flex;flex-direction:column;gap:8px}
.kp-sub{margin:4px 0 0;font-size:14px;font-weight:600}
.kp-rel-grid{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:8px}
.kp-rel{display:flex;flex-direction:column;gap:2px;min-width:0;padding:10px 12px;border-radius:12px;background:var(--chip)}
.kp-rel:hover{background:var(--sel)}
.kp-rel-t{font-size:14px;font-weight:500;overflow-wrap:anywhere}
.kp-rel small{font-size:12px;color:var(--muted);display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden}
.kp-src{margin:0;font-size:11px;color:var(--muted)}.kp-src a{text-decoration:underline}
:root{--side:#EEF0F4;--sel:#E2E6F0;--fg2:#3A4256;--line2:#DADDE4;--bg:#F3F4F7;--card:#fff;--fg:#12151C;--muted:#5B6170;--line:#E2E5EB;--chip:#EEF0F4;--accent:#3B5BFD;--on-accent:#fff;--visited:#5B3FB0;--shadow:0 6px 24px rgba(18,21,28,.08);color-scheme:light dark}
@media (prefers-color-scheme:dark){:root{--side:#12151B;--sel:#232836;--fg2:#C3C8D2;--line2:#2E333D;--bg:#0E1014;--card:#171A21;--fg:#ECEEF2;--muted:#9AA1AF;--line:#262A33;--chip:#1F232C;--accent:#7B93FF;--on-accent:#0E1014;--visited:#B9A2F2;--shadow:0 6px 24px rgba(0,0,0,.4)}}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--fg);font:15px/1.5 Inter,system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;-webkit-font-smoothing:antialiased}
a{color:inherit;text-decoration:none}
button{font:inherit;color:inherit}
.side,.only-d,.lead,.tool-hint,.kbd{display:none}
.sr{position:absolute;width:1px;height:1px;overflow:hidden;clip:rect(0 0 0 0);white-space:nowrap}
.wrap{max-width:680px;margin:0 auto;padding:0 16px 172px}
.logo{display:inline-flex;align-items:center;gap:8px;color:var(--fg);line-height:1}
.kmark{width:30px;height:30px;flex:none}.ka{stroke:var(--accent)}
.kword{height:18px;width:auto;flex:none}
.logo-sub{font-family:"Space Grotesk",Inter,sans-serif;font-weight:500;font-size:18px;letter-spacing:-.02em;color:var(--muted);margin-left:1px}
.icon-btn{width:44px;height:44px;flex:none;border-radius:22px;border:1px solid var(--line);background:var(--card);display:inline-flex;align-items:center;justify-content:center;padding:0;cursor:pointer}
.icon-btn.plain{border:0;background:transparent}
.icon-btn[hidden]{display:none}
.topbar{display:flex;justify-content:space-between;align-items:center;padding:calc(16px + env(safe-area-inset-top)) 8px 0}
.hello{padding:28px 8px 4px}
.greet{margin:0 0 8px;font-size:14px;color:var(--muted)}
.hello h1{margin:0;font-family:"Space Grotesk",Inter,sans-serif;font-weight:600;font-size:34px;line-height:1.1;letter-spacing:-.02em;max-width:14ch}
.sec{padding:28px 0 0}
.sec-head{display:flex;justify-content:space-between;align-items:baseline;gap:12px;padding:0 8px 12px}
.label{margin:0;font-size:13px;font-weight:600;letter-spacing:.06em;text-transform:uppercase;color:var(--muted)}
.sec>.label{padding:0 8px 12px}
.label.sm{letter-spacing:0;text-transform:none;font-size:13px}
.hint{font-size:13px;color:var(--muted)}
.sec .hint{padding:10px 8px 0;margin:0}.foot{text-align:center;padding-top:36px}
.link-btn{border:0;background:none;padding:8px;margin:-8px;font-size:13px;font-weight:500;color:var(--muted);cursor:pointer}
.recent{display:flex;gap:12px;overflow-x:auto;scroll-snap-type:x mandatory;padding:0 8px 4px;margin:0 -8px;scrollbar-width:none}
.recent::-webkit-scrollbar{display:none}
.rcard{flex:0 0 236px;scroll-snap-align:start;background:var(--card);border-radius:20px;padding:16px;display:flex;flex-direction:column;gap:10px;min-height:112px}
.rmeta{display:flex;align-items:center;gap:8px;font-size:12px;color:var(--muted)}
.dot{width:8px;height:8px;border-radius:4px;background:var(--accent);flex:none}.rcard+.rcard .dot{background:var(--line)}
.rq-t{font-family:"Space Grotesk",Inter,sans-serif;font-weight:600;font-size:18px;line-height:1.25;overflow-wrap:anywhere}
.chips{display:flex;flex-wrap:wrap;gap:8px;padding:0 8px}
.chip{display:inline-flex;align-items:center;min-height:40px;font-size:14px;padding:8px 14px;border-radius:999px;background:var(--card);border:1px solid var(--line)}
.chip.strong{background:var(--fg);color:var(--bg);border-color:var(--fg);font-weight:500}
.dock{position:fixed;left:0;right:0;bottom:0;z-index:20;background:var(--bg);border-top:1px solid var(--line);padding:14px 16px calc(14px + env(safe-area-inset-bottom))}
.search{max-width:648px;margin:0 auto;position:relative}
.field{display:flex;align-items:center;gap:4px;background:var(--card);border-radius:28px;padding:6px 6px 6px 20px;box-shadow:var(--shadow);border:1px solid transparent}
.field:focus-within{border-color:var(--accent)}
.field input{flex:1;min-width:0;border:0;outline:0;background:transparent;color:var(--fg);font:16px Inter,system-ui,sans-serif;height:44px}
.field input::-webkit-search-cancel-button{display:none}
.ghost{width:44px;height:44px;flex:none;border:0;background:transparent;border-radius:22px;display:inline-flex;align-items:center;justify-content:center;color:var(--muted);cursor:pointer;padding:0}
.ghost[hidden]{display:none}
.ghost.on{color:var(--accent)}
.go{width:44px;height:44px;flex:none;border:0;border-radius:22px;background:var(--accent);color:var(--on-accent);display:inline-flex;align-items:center;justify-content:center;cursor:pointer;padding:0}
.modes{display:flex;justify-content:center;gap:28px;padding-top:12px;font-size:13px;font-weight:500;color:var(--muted)}
.modes label{position:relative;cursor:pointer}
.modes input{position:absolute;opacity:0;width:1px;height:1px}
.modes span{display:inline-block;padding:4px 8px;border-bottom:2px solid transparent}
.modes input:checked+span{color:var(--fg);font-weight:600;border-color:var(--accent)}
.modes input:focus-visible+span{outline:2px solid var(--accent);outline-offset:2px;border-radius:4px}
.sug{display:none;position:absolute;left:0;right:0;bottom:calc(100% + 10px);margin:0;padding:6px 0;list-style:none;background:var(--card);border:1px solid var(--line);border-radius:18px;box-shadow:var(--shadow);z-index:30;max-height:50vh;overflow:auto}
.sug li{padding:11px 20px;cursor:pointer}.sug li.on,.sug li:hover{background:var(--chip)}
.rhead{display:flex;align-items:center;gap:8px;padding:calc(12px + env(safe-area-inset-top)) 0 12px}
.rhead h1{flex:1;min-width:0;margin:0;font-family:"Space Grotesk",Inter,sans-serif;font-weight:600;font-size:20px;line-height:1.2;overflow-wrap:anywhere}
.rhead .logo.sm{display:none}
.card{background:var(--card);border-radius:20px}
.fix{margin:0 4px 14px;font-size:15px}.fix a{color:var(--accent);font-weight:600}
.answer{padding:18px;margin:0 0 20px;display:flex;flex-direction:column;gap:12px}
.ans-head{display:flex;align-items:center;gap:8px;font-size:12px;font-weight:600;letter-spacing:.06em;text-transform:uppercase;color:var(--accent)}
.ans-body{font-size:15px;line-height:1.55}.ans-body:empty{display:none}
.answer.loading .ans-body::after{content:"▍";animation:blink 1s steps(1) infinite;color:var(--accent)}
@keyframes blink{50%{opacity:0}}
@media (prefers-reduced-motion:reduce){.answer.loading .ans-body::after{animation:none}}
.cite{display:inline-block;min-width:18px;padding:0 5px;margin:0 1px;border-radius:9px;background:var(--chip);color:var(--fg);font-size:11px;font-weight:700;text-align:center;vertical-align:2px}
.ans-src{display:flex;flex-wrap:wrap;gap:6px;font-size:12px}.ans-src:empty{display:none}
.ans-src a{padding:6px 10px;border-radius:8px;background:var(--chip);max-width:100%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.ans-btn{align-self:flex-start;min-height:40px;font-weight:600;border:1px solid var(--accent);color:var(--accent);background:transparent;border-radius:999px;padding:8px 16px;cursor:pointer}
.ans-note{margin:0;font-size:12px;color:var(--muted)}.ans-note[hidden]{display:none}
.divider{height:1px;background:var(--line)}
.deepers{display:flex;flex-direction:column;gap:8px}
.deeper{display:flex;justify-content:space-between;align-items:center;gap:12px;min-height:44px;padding:10px 12px;border-radius:12px;border:1px solid var(--line);font-size:14px}
.deeper span{color:var(--muted)}
.related{padding:18px;margin-top:8px;display:flex;flex-direction:column;gap:12px}
.sec-head.web{padding:4px 4px 10px}
.hit{padding:14px 16px;margin:0 0 10px}
.hit-link{display:flex;flex-direction:column;gap:6px}
.src{display:flex;align-items:center;gap:8px;min-width:0;font-size:12px;color:var(--muted)}
.src-txt{min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.host{color:var(--fg);font-weight:500}
.fav{width:20px;height:20px;flex:none;border-radius:6px;display:inline-flex;align-items:center;justify-content:center;font-size:11px;font-weight:700}
.title{font-family:"Space Grotesk",Inter,sans-serif;font-weight:600;font-size:17px;line-height:1.3;overflow-wrap:anywhere}
.hit-link:visited .title{color:var(--visited)}
.hit-link:hover .title{text-decoration:underline}
.snippet{margin:6px 0 0;font-size:14px;line-height:1.45;color:var(--muted);overflow-wrap:anywhere}.snippet b{color:var(--fg);font-weight:600}
.empty{padding:18px;margin:0}
.pager{display:flex;align-items:center;justify-content:center;gap:16px;padding:16px 0 8px}
a:focus-visible,button:focus-visible{outline:2px solid var(--accent);outline-offset:2px}
@media (min-width:760px){
  .wrap{padding:0 24px 64px}
  .dock{position:sticky;top:0;bottom:auto;border:0;padding:12px 0;margin:0 -8px}
  .home .dock{position:static;padding:28px 0 0}
  .sug{top:calc(100% + 10px);bottom:auto}
  .home .hello{padding-top:12vh}
  .hello h1{font-size:44px}
  .rhead .logo.sm{display:inline-flex;margin-right:14px}
  .rhead .rq{display:none}
  .rhead{padding-top:20px}
}

@media (min-width:1024px){
  .only-m{display:none}
  span.only-d{display:inline}.ans-title.only-d{display:block}.follow.only-d{display:flex}
  .app{display:grid;grid-template-columns:280px minmax(0,1fr);min-height:100vh}
  .side{display:flex;flex-direction:column;gap:20px;position:sticky;top:0;height:100vh;overflow-y:auto;padding:24px 16px;background:var(--side);border-right:1px solid var(--line)}
  .side-logo{padding:6px 8px}
  .side-new{display:flex;align-items:center;gap:10px;padding:12px 14px;border-radius:14px;background:var(--card);font-size:14px;font-weight:600;box-shadow:0 1px 2px rgba(18,21,28,.06)}
  .side-modes{display:flex;flex-direction:column;gap:2px;font-size:14px}
  .side-item{padding:10px 14px;border-radius:10px;color:var(--fg2)}.side-item:hover{background:var(--sel)}
  .side-item.on{background:var(--sel);color:var(--fg);font-weight:600}
  .side-recent{display:flex;flex-direction:column;gap:2px}
  .side-label{font-size:12px;padding:0 14px 6px}
  #side-recent-list{display:flex;flex-direction:column;gap:2px}
  #side-recent-list a{display:flex;align-items:center;gap:8px;padding:10px 14px;border-radius:10px;font-size:14px;color:var(--fg2);min-width:0}
  #side-recent-list a span{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  #side-recent-list a:hover{background:var(--sel)}
  #side-recent-list a.on{background:var(--card);color:var(--fg)}
  #side-recent-list a.on::before{content:"";width:6px;height:6px;border-radius:3px;background:var(--accent);flex:none}
  .side-empty{padding:0 14px;margin:0}.side-empty[hidden]{display:none}
  .wrap{max-width:none;margin:0;padding:28px 40px 48px;min-width:0}
  .topbar{display:none}
  .modes{display:none}
  .serp .rhead{position:absolute;width:1px;height:1px;overflow:hidden;clip:rect(0 0 0 0);padding:0}
  .home .wrap{display:flex;flex-direction:column;align-items:center;padding-top:96px}
  .home .wrap>*{width:100%;max-width:760px}
  .home .hello{padding:0 0 28px}
  .hello h1{font-size:48px;line-height:1.08;letter-spacing:-.025em;max-width:none}
  .greet{font-size:15px}
  .home .dock{position:static;padding:0;margin:0;border:0;background:none}
  .home .search{max-width:none}
  .home .field{flex-wrap:wrap;gap:6px;border-radius:26px;padding:18px 18px 12px 24px;box-shadow:0 10px 36px rgba(18,21,28,.08)}
  .home .field input{flex:1 1 100%;font-size:18px}
  .home .tool-hint{display:block;flex:1;min-width:0;font-size:13px;color:var(--muted)}
  .home .ghost,.home .go{border-radius:14px}
  .home #mic{background:var(--chip);color:var(--fg)}
  .home .explore{padding-top:28px}
  .explore .label{position:absolute;width:1px;height:1px;overflow:hidden;clip:rect(0 0 0 0)}
  .chips{padding:0}
  .home .sec-head{padding:0 0 12px}
  .sec .hint{padding-left:0}
  .recent{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));overflow:visible;margin:0;padding:0}
  .rcard{min-height:0;border-radius:18px}.rcard:nth-child(n+7){display:none}
  .rq-t{font-size:17px}
  .serp .dock{position:sticky;top:0;margin:0 0 20px;padding:0;border:0;background:var(--bg);box-shadow:0 -28px 0 var(--bg)}
  .serp .search{max-width:880px;margin:0}
  .serp .field{gap:10px;border-radius:22px;padding:6px 6px 6px 22px}
  .serp .lead{display:block;flex:none;color:var(--muted)}
  .serp .kbd{display:inline-block}
  .kbd{flex:none;font:12px Inter,system-ui,sans-serif;color:var(--muted);border:1px solid var(--line2);border-radius:6px;padding:3px 7px}
  .go{border-radius:16px}.go.sq{border-radius:12px}
  .cols{flex-direction:row;gap:20px;align-items:flex-start}
  .col-side{order:0;display:flex;flex-direction:column;gap:16px}
  .col-side .related.only-d{display:flex}
  .kp{margin:0;padding:22px;border-radius:22px}
  .kp-fig{margin:-22px -22px 0;border-radius:22px 22px 0 0}
  .kp-fig img{height:220px}
  .kp-title{font-size:26px}
  .col-main{flex:1 1 auto;min-width:0;max-width:760px}
  .col-side{flex:0 0 320px;position:sticky;top:96px}
  .col-side .related{margin:0;padding:20px}
  .side-h{margin:0;font-size:14px;font-weight:600}
  .answer{padding:24px;gap:14px;border-radius:22px}
  .ans-title{margin:0;font-family:"Space Grotesk",Inter,sans-serif;font-weight:600;font-size:28px;line-height:1.2;letter-spacing:-.01em;overflow-wrap:anywhere}
  .ans-body{font-size:16px;line-height:1.6}
  .follow{align-items:center;gap:8px;border:1px solid var(--line2);border-radius:16px;padding:4px 4px 4px 16px}
  .follow:focus-within{border-color:var(--accent)}
  .follow input{flex:1;min-width:0;border:0;outline:0;background:transparent;color:var(--fg);font:15px Inter,system-ui,sans-serif;height:44px}
  .hit{padding:18px 20px;border-radius:18px}
  .title{font-size:18px}.snippet{font-size:14px;line-height:1.5}
  .pager{justify-content:flex-start}
}
"#;

/// Autocomplete, voz, buscas recentes (no aparelho), cliques e resposta com IA.
const PAGE_JS: &str = r#"
(function () {
  const esc = s => String(s).replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
  const store = {
    get(k, d) { try { const v = localStorage.getItem(k); return v ? JSON.parse(v) : d; } catch (e) { return d; } },
    set(k, v) { try { localStorage.setItem(k, JSON.stringify(v)); } catch (e) {} }
  };
  const q = document.body.dataset.q || '';
  const f = document.querySelector('form.search');
  const inp = f.querySelector('input[name=q]');

  // modo Buscar não precisa ir na URL
  f.addEventListener('submit', e => {
    if (!inp.value.trim()) { e.preventDefault(); inp.focus(); return; }
    const r = f.querySelector('input[name=ia]:checked');
    if (r && r.value === '0') f.querySelectorAll('input[name=ia]').forEach(x => x.disabled = true);
  });
  f.querySelectorAll('input[name=ia]').forEach(r => r.addEventListener('change', () => {
    inp.placeholder = r.value === '1' ? 'Faça uma pergunta…' : 'Pesquise ou pergunte…';
    if (q && inp.value.trim()) f.requestSubmit ? f.requestSubmit() : f.submit();
  }));

  const clear = document.getElementById('clear');
  const syncClear = () => { clear.hidden = !inp.value; };
  inp.addEventListener('input', syncClear);
  clear.addEventListener('click', () => { inp.value = ''; syncClear(); inp.focus(); });

  // voz (quando o navegador oferece)
  const SR = window.SpeechRecognition || window.webkitSpeechRecognition;
  const mic = document.getElementById('mic');
  if (SR) {
    mic.hidden = false;
    let rec = null;
    mic.addEventListener('click', () => {
      if (rec) { rec.stop(); return; }
      rec = new SR(); rec.lang = 'pt-BR'; rec.interimResults = true;
      mic.classList.add('on'); mic.setAttribute('aria-label', 'Parar de ouvir');
      rec.onresult = e => { inp.value = Array.from(e.results).map(r => r[0].transcript).join(''); syncClear();
        if (e.results[e.results.length - 1].isFinal) f.requestSubmit ? f.requestSubmit() : f.submit(); };
      rec.onend = () => { rec = null; mic.classList.remove('on'); mic.setAttribute('aria-label', 'Falar'); };
      try { rec.start(); } catch (e) { rec = null; mic.classList.remove('on'); }
    });
  }

  // sugestões
  const box = document.createElement('ul'); box.className = 'sug'; box.setAttribute('role', 'listbox'); f.appendChild(box);
  let t, sel = -1, items = [];
  const render = () => {
    box.innerHTML = '';
    items.forEach((s, i) => {
      const li = document.createElement('li'); li.textContent = s; li.setAttribute('role', 'option'); if (i === sel) li.className = 'on';
      li.addEventListener('mousedown', e => { e.preventDefault(); inp.value = s; f.requestSubmit ? f.requestSubmit() : f.submit(); });
      box.appendChild(li);
    });
    box.style.display = items.length ? 'block' : 'none';
  };
  inp.addEventListener('input', () => {
    clearTimeout(t);
    const v = inp.value;
    if (v.trim().length < 2) { items = []; render(); return; }
    t = setTimeout(async () => {
      try { const r = await fetch('/api/suggest?q=' + encodeURIComponent(v)); if (inp.value === v) { items = await r.json(); sel = -1; render(); } } catch (e) {}
    }, 120);
  });
  inp.addEventListener('keydown', e => {
    if (!items.length) return;
    if (e.key === 'ArrowDown') { sel = (sel + 1) % items.length; render(); e.preventDefault(); }
    else if (e.key === 'ArrowUp') { sel = (sel - 1 + items.length) % items.length; render(); e.preventDefault(); }
    else if (e.key === 'Enter' && sel >= 0) { inp.value = items[sel]; }
    else if (e.key === 'Escape') { items = []; render(); }
  });
  inp.addEventListener('blur', () => setTimeout(() => { items = []; render(); }, 150));

  // buscas recentes: só neste aparelho
  const KEY = 'kobbo.recent';
  const norm = s => s.trim().toLowerCase().replace(/\s+/g, ' ');
  if (q && document.querySelector('.hit')) {
    const list = store.get(KEY, []).filter(x => norm(x.q) !== norm(q));
    list.unshift({ q: q, t: Date.now() });
    store.set(KEY, list.slice(0, 12));
  }
  const greet = document.getElementById('greet');
  if (greet) {
    const h = new Date().getHours();
    greet.textContent = h < 5 ? 'Boa noite' : h < 12 ? 'Bom dia' : h < 18 ? 'Boa tarde' : 'Boa noite';
  }
  const sec = document.getElementById('recentes');
  if (sec) {
    const ago = ms => { const m = Math.round((Date.now() - ms) / 60000);
      if (m < 1) return 'agora'; if (m < 60) return 'há ' + m + ' min'; const h = Math.round(m / 60);
      if (h < 24) return 'há ' + h + ' h'; const d = Math.round(h / 24); return d === 1 ? 'ontem' : 'há ' + d + ' dias'; };
    const draw = () => {
      const list = store.get(KEY, []);
      sec.hidden = !list.length;
      document.getElementById('recent-list').innerHTML = list.map(x =>
        '<a class="rcard" href="/?q=' + encodeURIComponent(x.q) + '"><span class="rmeta"><span class="dot"></span>' + esc(ago(x.t)) +
        '</span><span class="rq-t">' + esc(x.q) + '</span></a>').join('');
    };
    draw();
    document.getElementById('clear-recent').addEventListener('click', () => { store.set(KEY, []); draw(); });
  }

  // barra lateral (desktop): recentes do aparelho
  const side = document.getElementById('side-recent-list');
  if (side) {
    const list = store.get(KEY, []);
    side.innerHTML = list.map(x =>
      '<a href="/?q=' + encodeURIComponent(x.q) + '"' + (norm(x.q) === norm(q) ? ' class="on" aria-current="page"' : '') +
      '><span>' + esc(x.q) + '</span></a>').join('');
    document.getElementById('side-empty').hidden = list.length > 0;
  }

  // atalho: Ctrl/⌘ K ou / foca a busca
  const mac = /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);
  const kbd = document.getElementById('kbd'); if (kbd && mac) kbd.textContent = '⌘K';
  document.addEventListener('keydown', e => {
    const typing = /^(INPUT|TEXTAREA|SELECT)$/.test((e.target.tagName || '')) || e.target.isContentEditable;
    if (((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') || (e.key === '/' && !typing)) {
      e.preventDefault(); inp.focus(); inp.select();
    }
  });

  // ficha: parágrafo da Wikipedia e crédito da imagem (a imagem só aparece com o crédito)
  const kp = document.querySelector('.kp-abs[data-id]');
  if (kp) {
    const fig = document.querySelector('.kp-fig');
    let loaded = false, credited = false;
    const reveal = () => { if (fig && loaded && credited) fig.hidden = false; };
    if (fig) {
      const img = fig.querySelector('img');
      img.addEventListener('load', () => { loaded = true; reveal(); });
      img.addEventListener('error', () => fig.remove());
      if (img.complete && img.naturalWidth) loaded = true;
    }
    fetch('/api/entity/summary?id=' + encodeURIComponent(kp.dataset.id))
      .then(r => r.status === 200 ? r.json() : null)
      .then(s => {
        if (!s) { if (fig) fig.remove(); return; }
        if (s.extract) { kp.querySelector('.kp-text').textContent = s.extract; kp.querySelector('.kp-wiki').href = s.url; kp.hidden = false; }
        if (fig && s.image) {
          const c = fig.querySelector('figcaption'), i = s.image;
          const a = document.createElement('a'); a.href = i.page; a.rel = 'noopener'; a.textContent = 'Foto: ' + i.author;
          c.appendChild(a); c.appendChild(document.createTextNode(' · '));
          if (i.license_url) { const l = document.createElement('a'); l.href = i.license_url; l.rel = 'noopener license'; l.textContent = i.license; c.appendChild(l); }
          else c.appendChild(document.createTextNode(i.license));
          credited = true; reveal();
        } else if (fig) fig.remove();
      })
      .catch(() => { if (fig) fig.remove(); });
  }

  // compartilhar
  const share = document.getElementById('share');
  if (share && navigator.share) {
    share.hidden = false;
    share.addEventListener('click', () => navigator.share({ title: q + ' - Kobbo Search', url: location.href }).catch(() => {}));
  }

  // cliques
  document.querySelectorAll('a.hit-link').forEach(a => a.addEventListener('mousedown', () => {
    const d = JSON.stringify({ q: q, url: a.href, pos: +a.dataset.pos || 0 });
    try { navigator.sendBeacon('/api/click', new Blob([d], { type: 'application/json' })); } catch (e) {}
  }));

  // resposta com IA
  const ans = document.getElementById('answer');
  if (!ans) return;
  const body = ans.querySelector('.ans-body'), src = ans.querySelector('.ans-src');
  const host = u => { try { return new URL(u).hostname.replace(/^www\./, ''); } catch (e) { return u; } };
  const start = () => {
    const btn = ans.querySelector('.ans-btn'); if (btn) btn.remove();
    ans.querySelector('.ans-note').hidden = false;
    ans.classList.add('loading'); body.textContent = '';
    let text = '', sources = [];
    const draw = () => {
      body.innerHTML = esc(text)
        .replace(/\[(\d+)\]/g, (m, n) => { const s = sources[n - 1]; return s ? '<a class="cite" rel="noopener" href="' + esc(s.url) + '">' + n + '</a>' : m; })
        .replace(/\n/g, '<br>');
    };
    const es = new EventSource('/api/answer?q=' + encodeURIComponent(q));
    es.addEventListener('sources', e => {
      sources = JSON.parse(e.data); src.innerHTML = '';
      sources.forEach(s => { const a = document.createElement('a'); a.href = s.url; a.rel = 'noopener'; a.title = s.title || s.url; a.textContent = s.n + ' · ' + host(s.url); src.appendChild(a); });
    });
    es.addEventListener('delta', e => { text += e.data; draw(); });
    es.addEventListener('done', () => { es.close(); ans.classList.remove('loading'); });
    es.addEventListener('error', e => {
      es.close(); ans.classList.remove('loading');
      if (e.data) body.textContent = e.data; else if (!text) body.textContent = 'Não foi possível gerar o resumo agora.';
    });
  };
  if (ans.dataset.auto === '1') start(); else ans.querySelector('.ans-btn').addEventListener('click', start);
})();
"#;

fn fmt_int(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    out
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

fn url_encode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_ints_ptbr() {
        assert_eq!(fmt_int(0), "0");
        assert_eq!(fmt_int(1234567), "1.234.567");
    }

    #[test]
    fn escapes_query_in_page() {
        let r = SearchResults {
            query: "<script>".into(),
            did_you_mean: Some("<img onerror=x>".into()),
            ..Default::default()
        };
        let ctx = Ctx {
            ask_enabled: true,
            ask: false,
        };
        let html = layout(
            "<script>",
            &results_html(&r, 1, Some(false), &["<b>x</b>".into()], None),
            &ctx,
        );
        // só o nosso próprio <script> pode existir
        assert_eq!(html.matches("<script>").count(), 1);
        assert!(!html.contains("<img onerror"));
        assert!(html.contains("&lt;script&gt;") && html.contains("ans-btn"));
        assert!(!html.contains("<b>x</b>") && html.contains("Aprofundar"));
    }

    #[test]
    fn home_puts_dock_once_and_badges_are_stable() {
        let ctx = Ctx {
            ask_enabled: false,
            ask: false,
        };
        let html = layout("", &home(1234, &[]), &ctx);
        assert_eq!(html.matches("class=\"dock\"").count(), 1);
        assert!(!html.contains("<!--dock-->") && html.contains("Dicas de busca"));
        assert!(!html.contains("name=\"ia\""));
        assert_eq!(host_badge("www.uol.com.br"), host_badge("uol.com.br"));
        assert!(host_badge("uol.com.br").contains(">U<"));
        assert_eq!(url_path("https://a.com/x/y/"), "x › y");
    }

    #[test]
    fn static_fonts_are_embedded() {
        assert!(Static::get("fonts/inter.woff2").is_some());
        assert!(Static::get("fonts/space-grotesk.woff2").is_some());
    }
}
