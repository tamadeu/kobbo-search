//! API HTTP e página de resultados do Kobbo Search.
//!
//! GET /                 página de busca (HTML renderizado no servidor, sem JS)
//! GET /api/search?q=    JSON: { query, total, offset, took_ms, hits[] }
//! GET /healthz          { ok, docs }
//! /admin/*              área admin (ver admin.rs)

use anyhow::Result;
use axum::extract::{FromRef, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use std::sync::Arc;
use tracing::{error, info};

use crate::admin::AdminAuth;
use crate::crawler::Crawler;
use crate::index::{SearchResults, SearchService, html_escape};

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
) -> Result<()> {
    let state = AppState {
        search,
        crawler,
        admin: Arc::new(AdminAuth::from_env()),
    };
    let app = Router::new()
        .route("/", get(page))
        .route("/api/search", get(api_search))
        .route("/healthz", get(healthz))
        .merge(crate::admin::routes())
        .with_state(state);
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

async fn api_search(
    State(svc): State<Arc<SearchService>>,
    Query(p): Query<SearchParams>,
) -> Response {
    let limit = p.limit.unwrap_or(PER_PAGE).clamp(1, MAX_LIMIT);
    let offset = (p.page() - 1) * limit;
    match run_search(svc, p.q, offset, limit).await {
        Ok(r) => ([(header::CACHE_CONTROL, "no-store")], Json(r)).into_response(),
        Err(resp) => resp,
    }
}

async fn healthz(State(svc): State<Arc<SearchService>>) -> impl IntoResponse {
    Json(serde_json::json!({ "ok": true, "docs": svc.num_docs() }))
}

async fn page(State(svc): State<Arc<SearchService>>, Query(p): Query<SearchParams>) -> Response {
    let q = p.q.trim().to_owned();
    if q.is_empty() {
        return Html(layout("", &home(svc.num_docs()))).into_response();
    }
    let page_n = p.page();
    let results = match run_search(svc, q.clone(), (page_n - 1) * PER_PAGE, PER_PAGE).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    Html(layout(&q, &results_html(&results, page_n))).into_response()
}

fn home(docs: u64) -> String {
    format!(
        r#"<main class="home">
  <h1 class="logo big">kobbo<span>search</span></h1>
  <form action="/" method="get" class="box">
    <input name="q" autofocus placeholder="Pesquisar na web" aria-label="Pesquisar">
    <button>Buscar</button>
  </form>
  <p class="muted">{} páginas no índice</p>
</main>"#,
        fmt_int(docs)
    )
}

fn results_html(r: &SearchResults, page_n: usize) -> String {
    let mut h = String::new();
    h.push_str(&format!(
        r#"<p class="muted stats">Cerca de {} resultados ({:.2} s)</p>"#,
        fmt_int(r.total as u64),
        r.took_ms as f64 / 1000.0
    ));
    if r.hits.is_empty() {
        h.push_str(&format!(
            r#"<p class="empty">Nenhum resultado para <b>{}</b>. Tente outras palavras.</p>"#,
            html_escape(&r.query)
        ));
    }
    for hit in &r.hits {
        let title = if hit.title.is_empty() {
            &hit.url
        } else {
            &hit.title
        };
        h.push_str(&format!(
            r#"<article class="hit">
  <div class="host">{host}</div>
  <a class="title" href="{url}" rel="noopener">{title}</a>
  <div class="url">{url_txt}</div>
  <p class="snippet">{snippet}</p>
</article>"#,
            host = html_escape(&hit.host),
            url = html_escape(&hit.url),
            url_txt = html_escape(&truncate(&hit.url, 90)),
            title = html_escape(title),
            snippet = hit.snippet,
        ));
    }

    let pages = r.total.div_ceil(PER_PAGE).min(MAX_PAGE);
    if pages > 1 {
        h.push_str(r#"<nav class="pager">"#);
        let qenc = url_encode(&r.query);
        if page_n > 1 {
            h.push_str(&format!(
                r#"<a href="/?q={qenc}&page={}">‹ Anterior</a>"#,
                page_n - 1
            ));
        }
        let from = page_n.saturating_sub(4).max(1);
        for i in from..=(from + 8).min(pages) {
            if i == page_n {
                h.push_str(&format!("<b>{i}</b>"));
            } else {
                h.push_str(&format!(r#"<a href="/?q={qenc}&page={i}">{i}</a>"#));
            }
        }
        if page_n < pages {
            h.push_str(&format!(
                r#"<a href="/?q={qenc}&page={}">Próxima ›</a>"#,
                page_n + 1
            ));
        }
        h.push_str("</nav>");
    }
    h
}

fn layout(q: &str, body: &str) -> String {
    let header = if q.is_empty() {
        String::new()
    } else {
        format!(
            r#"<header class="top">
  <a href="/" class="logo">kobbo<span>search</span></a>
  <form action="/" method="get" class="box small"><input name="q" value="{}" aria-label="Pesquisar"><button>Buscar</button></form>
</header>"#,
            html_escape(q)
        )
    };
    let title = if q.is_empty() {
        "Kobbo Search".to_owned()
    } else {
        format!("{} - Kobbo Search", html_escape(q))
    };
    format!(
        r#"<!DOCTYPE html>
<html lang="pt-BR"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<style>
:root{{--bg:#fff;--fg:#1d1d1f;--muted:#6b6b70;--line:#e5e5ea;--accent:#1f4fd8;--link:#1a0dab;--soft:#f4f4f6;--btn:#fff}}
@media (prefers-color-scheme:dark){{:root{{--bg:#111214;--fg:#e8e8ea;--muted:#9a9aa2;--line:#2a2b30;--accent:#7aa2ff;--link:#8ab4f8;--soft:#1b1c20;--btn:#0b1020}}}}
*{{box-sizing:border-box}}body{{margin:0;font:16px/1.5 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;background:var(--bg);color:var(--fg)}}
.logo{{font-weight:800;letter-spacing:-.03em;color:var(--fg);text-decoration:none;font-size:22px}}.logo span{{color:var(--accent);font-weight:500;margin-left:2px}}
.logo.big{{font-size:56px;margin:0 0 28px}}
.home{{min-height:80vh;display:flex;flex-direction:column;align-items:center;justify-content:center;padding:24px}}
.box{{display:flex;width:100%;max-width:640px;border:1px solid var(--line);border-radius:999px;overflow:hidden;background:var(--soft)}}
.box input{{flex:1;border:0;padding:14px 20px;font:inherit;background:transparent;color:var(--fg);outline:none;min-width:0}}
.box button{{border:0;padding:0 22px;font:inherit;font-weight:600;background:var(--accent);color:var(--btn);cursor:pointer}}
.box.small input{{padding:10px 16px}}
.top{{display:flex;gap:24px;align-items:center;padding:16px 24px;border-bottom:1px solid var(--line);flex-wrap:wrap}}
.top .box{{max-width:600px;flex:1}}
.results{{max-width:680px;padding:8px 24px 48px;margin-left:clamp(0px,8vw,160px)}}
.muted{{color:var(--muted);font-size:14px}}.stats{{margin:12px 0 20px}}
.hit{{margin:0 0 26px}}.hit .host{{font-size:13px;color:var(--muted)}}
.hit .title{{display:inline-block;font-size:20px;line-height:1.3;color:var(--link);text-decoration:none;margin:2px 0}}.hit .title:hover{{text-decoration:underline}}
.hit .url{{font-size:13px;color:var(--muted);word-break:break-all}}
.snippet{{margin:6px 0 0;font-size:15px;color:var(--fg);opacity:.9}}.snippet b{{font-weight:700}}
.pager{{display:flex;gap:14px;flex-wrap:wrap;margin-top:32px}}.pager a{{color:var(--link);text-decoration:none}}
.empty{{margin-top:32px}}
@media (max-width:640px){{.top{{gap:12px;padding:12px 16px}}.top .box{{flex-basis:100%}}.results{{margin-left:0;padding:4px 16px 40px}}.logo.big{{font-size:44px}}.hit .title{{font-size:18px}}}}
</style></head><body>
{header}
<div class="{cls}">{body}</div>
</body></html>"#,
        cls = if q.is_empty() { "" } else { "results" }
    )
}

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
            total: 0,
            offset: 0,
            took_ms: 1,
            hits: vec![],
        };
        let html = layout("<script>", &results_html(&r, 1));
        assert!(!html.contains("<script>"));
    }
}
