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
use serde::Deserialize;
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
) -> Result<()> {
    let state = AppState {
        search,
        crawler,
        admin: Arc::new(AdminAuth::from_env()),
        ch,
        answer,
    };
    let app = Router::new()
        .route("/", get(page))
        .route("/api/search", get(api_search))
        .route("/api/suggest", get(api_suggest))
        .route("/api/click", post(api_click))
        .route("/api/answer", get(api_answer))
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

async fn api_search(State(st): State<AppState>, Query(p): Query<SearchParams>) -> Response {
    let limit = p.limit.unwrap_or(PER_PAGE).clamp(1, MAX_LIMIT);
    let offset = (p.page() - 1) * limit;
    match run_search(st.search.clone(), p.q.clone(), offset, limit).await {
        Ok(r) => {
            log_search(&st, &r, p.page());
            ([(header::CACHE_CONTROL, "no-store")], Json(r)).into_response()
        }
        Err(resp) => resp,
    }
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

async fn healthz(State(st): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "docs": st.search.num_docs(),
        "semantic": st.search.semantic_ready(),
        "answer": st.answer.is_some(),
    }))
}

async fn page(State(st): State<AppState>, Query(p): Query<SearchParams>) -> Response {
    let q = p.q.trim().to_owned();
    if q.is_empty() {
        return Html(layout("", &home(st.search.num_docs()))).into_response();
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
    let answer = (st.answer.is_some() && page_n == 1 && !results.hits.is_empty())
        .then(|| looks_like_question(&results.query));
    Html(layout(&q, &results_html(&results, page_n, answer))).into_response()
}

fn home(docs: u64) -> String {
    format!(
        r#"<main class="home">
  <h1 class="logo big">kobbo<span>search</span></h1>
  <form action="/" method="get" class="box">
    <input name="q" autofocus placeholder="Pesquisar na web" aria-label="Pesquisar" autocomplete="off">
    <button>Buscar</button>
  </form>
  <p class="muted">{} páginas no índice</p>
</main>"#,
        fmt_int(docs)
    )
}

/// `answer`: None = sem IA; Some(true) = gera sozinha; Some(false) = botão.
fn results_html(r: &SearchResults, page_n: usize, answer: Option<bool>) -> String {
    let mut h = String::new();
    if let Some(orig) = &r.corrected_from {
        h.push_str(&format!(
            r#"<p class="fix">Mostrando resultados para <a href="/?q={}"><b><i>{}</i></b></a>. Nada encontrado para <i>{}</i>.</p>"#,
            url_encode(&r.query),
            html_escape(&r.query),
            html_escape(orig)
        ));
    } else if let Some(dym) = &r.did_you_mean {
        h.push_str(&format!(
            r#"<p class="fix">Você quis dizer: <a href="/?q={}"><b><i>{}</i></b></a>?</p>"#,
            url_encode(dym),
            html_escape(dym)
        ));
    }
    if let Some(auto) = answer {
        h.push_str(&format!(
            r#"<section id="answer" class="answer" data-auto="{}">
  <div class="ans-head">✦ Resposta com IA</div>
  <div class="ans-body">{}</div>
  {}
  <div class="ans-src"></div>
  <p class="ans-note">Gerada por IA a partir das páginas encontradas. Confira nas fontes.</p>
</section>"#,
            u8::from(auto),
            if auto { "Gerando…" } else { "" },
            if auto {
                ""
            } else {
                r#"<button class="ans-btn" type="button">Gerar resposta</button>"#
            }
        ));
    }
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
    for (i, hit) in r.hits.iter().enumerate() {
        let title = if hit.title.is_empty() {
            &hit.url
        } else {
            &hit.title
        };
        h.push_str(&format!(
            r#"<article class="hit">
  <div class="host">{host}</div>
  <a class="title" href="{url}" rel="noopener" data-pos="{pos}">{title}</a>
  <div class="url">{url_txt}</div>
  <p class="snippet">{snippet}</p>
</article>"#,
            host = html_escape(&hit.host),
            url = html_escape(&hit.url),
            url_txt = html_escape(&truncate(&hit.url, 90)),
            title = html_escape(title),
            snippet = hit.snippet,
            pos = r.offset + i + 1,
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
  <form action="/" method="get" class="box small"><input name="q" value="{}" aria-label="Pesquisar" autocomplete="off"><button>Buscar</button></form>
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
.box{{position:relative;overflow:visible}}.box input{{border-radius:999px 0 0 999px}}.box button{{border-radius:0 999px 999px 0}}
.sug{{display:none;position:absolute;left:0;right:0;top:calc(100% + 6px);margin:0;padding:6px 0;list-style:none;background:var(--bg);border:1px solid var(--line);border-radius:14px;box-shadow:0 8px 24px rgba(0,0,0,.18);z-index:10;text-align:left}}
.sug li{{padding:8px 18px;cursor:pointer}}.sug li.on,.sug li:hover{{background:var(--soft)}}
.fix{{margin:4px 0 18px;font-size:15px}}.fix a{{color:var(--link)}}
.answer{{border:1px solid var(--line);background:var(--soft);border-radius:14px;padding:14px 16px;margin:0 0 26px}}
.ans-head{{font-weight:700;font-size:14px;color:var(--accent);margin-bottom:6px}}
.ans-body{{font-size:15px;line-height:1.6}}.answer.loading .ans-body::after{{content:"▍";animation:blink 1s steps(1) infinite;color:var(--accent)}}
@keyframes blink{{50%{{opacity:0}}}}
.cite{{display:inline-block;min-width:18px;padding:0 5px;margin:0 1px;border-radius:9px;background:var(--accent);color:var(--btn);font-size:11px;font-weight:700;text-align:center;text-decoration:none;vertical-align:2px}}
.ans-src{{display:flex;flex-direction:column;gap:2px;margin-top:10px;font-size:13px}}.ans-src a{{color:var(--link);text-decoration:none}}
.ans-btn{{font:inherit;font-weight:600;border:1px solid var(--accent);color:var(--accent);background:transparent;border-radius:999px;padding:6px 14px;cursor:pointer}}
.ans-note{{margin:10px 0 0;font-size:12px;color:var(--muted)}}
@media (max-width:640px){{.top{{gap:12px;padding:12px 16px}}.top .box{{flex-basis:100%}}.results{{margin-left:0;padding:4px 16px 40px}}.logo.big{{font-size:44px}}.hit .title{{font-size:18px}}}}
</style></head><body data-q="{dq}">
{header}
<div class="{cls}">{body}</div>
<script>{script}</script>
</body></html>"#,
        cls = if q.is_empty() { "" } else { "results" },
        dq = html_escape(q),
        script = PAGE_JS
    )
}

/// Autocomplete, registro de cliques e resposta com IA (sem dependências).
const PAGE_JS: &str = r#"
(function () {
  const esc = s => s.replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
  document.querySelectorAll('form.box').forEach(f => {
    const inp = f.querySelector('input[name=q]');
    const box = document.createElement('ul'); box.className = 'sug'; f.appendChild(box);
    let t, sel = -1, items = [];
    const render = () => {
      box.innerHTML = '';
      items.forEach((s, i) => {
        const li = document.createElement('li'); li.textContent = s; if (i === sel) li.className = 'on';
        li.addEventListener('mousedown', e => { e.preventDefault(); inp.value = s; f.submit(); });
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
  });

  const q = document.body.dataset.q || '';
  document.querySelectorAll('.hit a.title').forEach(a => a.addEventListener('mousedown', () => {
    const d = JSON.stringify({ q: q, url: a.href, pos: +a.dataset.pos || 0 });
    try { navigator.sendBeacon('/api/click', new Blob([d], { type: 'application/json' })); } catch (e) {}
  }));

  const ans = document.getElementById('answer');
  if (!ans) return;
  const body = ans.querySelector('.ans-body'), src = ans.querySelector('.ans-src');
  const start = () => {
    const btn = ans.querySelector('.ans-btn'); if (btn) btn.remove();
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
      sources.forEach(s => { const a = document.createElement('a'); a.href = s.url; a.rel = 'noopener'; a.textContent = s.n + '. ' + (s.title || s.url); src.appendChild(a); });
    });
    es.addEventListener('delta', e => { text += e.data; draw(); });
    es.addEventListener('done', () => { es.close(); ans.classList.remove('loading'); });
    es.addEventListener('error', e => {
      es.close(); ans.classList.remove('loading');
      if (e.data) body.textContent = e.data; else if (!text) body.textContent = 'Não foi possível gerar a resposta.';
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
        let html = layout("<script>", &results_html(&r, 1, Some(false)));
        // só o nosso próprio <script> pode existir
        assert_eq!(html.matches("<script>").count(), 1);
        assert!(!html.contains("<img onerror"));
        assert!(html.contains("&lt;script&gt;") && html.contains("ans-btn"));
    }
}
