//! Área admin: /admin
//!
//! Protegida por ADMIN_PASSWORD (sem a variável, a área fica desligada).
//! Sessão em memória num cookie HttpOnly + SameSite=Strict; reiniciar o processo desloga.
//! As ações que mexem no crawler só existem quando a busca roda dentro do `crawl`
//! (HTTP_ADDR); no comando `serve` sobram o painel do índice e a busca de depuração.

use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};

use crate::crawler::{Crawler, RecentFetch};
use crate::index::html_escape;
use crate::server::AppState;

const COOKIE: &str = "kobbo_admin";
const SESSION_TTL: Duration = Duration::from_secs(7 * 24 * 3600);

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
        .route("/admin", get(dashboard))
        .route("/admin/login", get(login_page).post(login))
        .route("/admin/logout", post(logout))
        .route("/admin/api/stats", get(api_stats))
        .route("/admin/activity", get(activity))
        .route("/admin/hosts", get(hosts))
        .route("/admin/search", get(search_debug))
        .route("/admin/searches", get(searches))
        .route("/admin/action", post(action))
}

/// Exige sessão; devolve o redirect para o login se não houver.
macro_rules! require {
    ($st:expr, $h:expr) => {
        if !$st.admin.enabled() {
            return (
                StatusCode::NOT_FOUND,
                "admin desligado: defina ADMIN_PASSWORD",
            )
                .into_response();
        }
        if !$st.admin.valid(&$h) {
            return Redirect::to("/admin/login").into_response();
        }
    };
}

#[derive(Deserialize, Default)]
struct Msg {
    #[serde(default)]
    msg: Option<String>,
    #[serde(default)]
    err: Option<String>,
}

// ---------------- login ----------------

async fn login_page(State(st): State<AppState>, Query(m): Query<Msg>) -> Response {
    if !st.admin.enabled() {
        return (
            StatusCode::NOT_FOUND,
            "admin desligado: defina ADMIN_PASSWORD",
        )
            .into_response();
    }
    let err = m
        .err
        .map(|e| format!(r#"<p class="flash err">{}</p>"#, html_escape(&e)))
        .unwrap_or_default();
    Html(page(
        "Entrar",
        false,
        &format!(
            r#"<div class="login card">
  <h1 class="logo">kobbo<span>admin</span></h1>
  {err}
  <form method="post" action="/admin/login">
    <label>Senha<input type="password" name="password" autofocus autocomplete="current-password"></label>
    <button class="btn primary">Entrar</button>
  </form>
</div>"#
        ),
    ))
    .into_response()
}

#[derive(Deserialize)]
struct LoginForm {
    password: String,
}

async fn login(
    State(st): State<AppState>,
    headers: HeaderMap,
    Form(f): Form<LoginForm>,
) -> Response {
    if !st.admin.check_password(&f.password) {
        tokio::time::sleep(Duration::from_millis(800)).await; // freia força bruta
        warn!("login admin falhou");
        return Redirect::to("/admin/login?err=Senha+incorreta").into_response();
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
        Redirect::to("/admin"),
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
        Redirect::to("/admin/login"),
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
            }
            v["mode"] = "crawl".into();
            v
        }
        None => serde_json::json!({ "mode": "serve", "index_docs": docs }),
    }
}

async fn api_stats(State(st): State<AppState>, headers: HeaderMap) -> Response {
    require!(st, headers);
    let st2 = st.clone();
    let v = tokio::task::spawn_blocking(move || stats_json(&st2))
        .await
        .unwrap_or_default();
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

async fn dashboard(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(m): Query<Msg>,
) -> Response {
    require!(st, headers);
    let st2 = st.clone();
    let s = tokio::task::spawn_blocking(move || stats_json(&st2))
        .await
        .unwrap_or_default();
    let flash = flash(&m);

    let Some(c) = &st.crawler else {
        return Html(page(
            "Painel",
            true,
            &format!(
                r#"{flash}<div class="card"><h2>Modo só busca</h2>
<p>Este processo roda <code>kobbo-search serve</code>. Os controles do crawler aparecem quando a busca roda dentro do <code>crawl</code> (variável <code>HTTP_ADDR</code>).</p>
<p>Páginas no índice: <b>{}</b></p></div>"#,
                fmt_int(s["index_docs"].as_u64().unwrap_or(0))
            ),
        ))
        .into_response();
    };

    let paused = s["paused"].as_bool().unwrap_or(false);
    let num = |k: &str| match s[k].as_u64() {
        Some(n) => fmt_int(n),
        None => "calculando…".to_owned(),
    };
    let status_badge = if paused {
        r#"<span class="badge warn" id="st-status">Pausado</span>"#
    } else {
        r#"<span class="badge ok" id="st-status">Rodando</span>"#
    };
    let toggle = if paused {
        r#"<button class="btn primary" name="op" value="resume">Retomar crawl</button>"#
    } else {
        r#"<button class="btn" name="op" value="pause">Pausar crawl</button>"#
    };
    let rank_btn = if s["clickhouse_enabled"].as_bool().unwrap_or(false) {
        r#"<button class="btn" name="op" value="rank">Recalcular HostRank</button>"#
    } else {
        r#"<button class="btn" disabled title="Requer ClickHouse">Recalcular HostRank</button>"#
    };
    let reembed_btn = if s["semantic_status"].as_str() == Some("pronta") {
        r#"<button class="btn" name="op" value="reembed" title="Coloca todas as páginas do índice na fila de embeddings">Gerar embeddings de tudo</button>"#
    } else {
        ""
    };
    let cfg = c.config_view();
    let recent_rows = recent_table(&c.recent(8, false));

    let body = format!(
        r#"{flash}
<div class="row between"><h2>Painel {status_badge}</h2><span class="muted">v{ver} · no ar há <span id="st-uptime">{uptime}</span></span></div>
<div class="grid">
  {k_pages}{k_rate}{k_indexed}{k_docs}{k_errors}{k_flight}{k_front}{k_ready}{k_warc}
</div>
<h3 class="sec">Busca semântica e sugestões</h3>
<div class="grid">
  {k_sem}{k_vec}{k_queue}{k_vocab}
</div>

<div class="card">
  <h3>Controles</h3>
  <form method="post" action="/admin/action" class="row wrap">
    {toggle}
    {rank_btn}
    <button class="btn" name="op" value="commit">Commit do índice</button>
    {reembed_btn}
  </form>
</div>

<div class="cols">
  <div class="card">
    <h3>Adicionar sementes</h3>
    <form method="post" action="/admin/action">
      <input type="hidden" name="op" value="seeds">
      <textarea name="text" rows="4" placeholder="Uma URL por linha&#10;https://site.com.br/"></textarea>
      <button class="btn primary">Adicionar</button>
    </form>
  </div>
  <div class="card">
    <h3>Remover URL do índice</h3>
    <form method="post" action="/admin/action">
      <input type="hidden" name="op" value="remove_url">
      <input name="text" placeholder="https://site.com.br/pagina">
      <button class="btn danger">Remover</button>
    </form>
    <p class="muted small">Para tirar um site inteiro, bloqueie o host em <a href="/admin/hosts">Hosts</a>.</p>
  </div>
</div>

<div class="card">
  <div class="row between"><h3>Atividade recente</h3><a href="/admin/activity">ver tudo</a></div>
  {recent_rows}
</div>

<div class="card">
  <h3>Configuração</h3>
  <dl class="kv">
    <dt>User-Agent</dt><dd>{ua}</dd>
    <dt>Concorrência</dt><dd>{conc}</dd>
    <dt>Intervalo por host</dt><dd>{delay} ms</dd>
    <dt>Profundidade máx.</dt><dd>{depth}</dd>
    <dt>Escopo</dt><dd>{scope}</dd>
    <dt>Recrawl</dt><dd>{rc} dias (entre {rmin} e {rmax})</dd>
    <dt>Sitemaps</dt><dd>{sm}</dd>
    <dt>WARC → S3</dt><dd>{s3}</dd>
    <dt>ClickHouse</dt><dd>{ch}</dd>
    <dt>Dados</dt><dd>{data}</dd>
  </dl>
</div>
<script>
const fmt = n => (n ?? 0).toLocaleString('pt-BR');
const dur = s => {{ const d=Math.floor(s/86400), h=Math.floor(s%86400/3600), m=Math.floor(s%3600/60); return (d?d+'d ':'')+(h?h+'h ':'')+m+'min'; }};
async function tick() {{
  try {{
    const r = await fetch('/admin/api/stats', {{credentials:'same-origin'}});
    if (!r.ok) return;
    const s = await r.json();
    const set = (id, v) => {{ const e = document.getElementById(id); if (e) e.textContent = v; }};
    set('st-pages', fmt(s.pages)); set('st-indexed', fmt(s.indexed)); set('st-docs', fmt(s.index_docs));
    set('st-errors', fmt(s.errors)); set('st-flight', fmt(s.in_flight) + ' / ' + s.max_concurrency);
    if (s.frontier_total != null) {{ set('st-front', fmt(s.frontier_total)); set('st-ready', fmt(s.frontier_ready)); }}
    set('st-rate', (s.pages_per_sec||0).toFixed(1)); set('st-warc', s.warc_pending_files + ' arq.');
    set('st-uptime', dur(s.uptime_secs));
    set('st-sem', s.semantic_status || '—'); set('st-vec', fmt(s.vectors)); set('st-queue', fmt(s.embed_queue));
    set('st-vocab', fmt(s.vocab_words));
  }} catch (e) {{}}
}}
setInterval(tick, 5000);
</script>"#,
        ver = html_escape(s["version"].as_str().unwrap_or("")),
        uptime = fmt_dur(s["uptime_secs"].as_u64().unwrap_or(0)),
        k_pages = kpi(
            "Páginas buscadas",
            "st-pages",
            &num("pages"),
            "desde o início do processo"
        ),
        k_rate = kpi(
            "Páginas/s",
            "st-rate",
            &format!("{:.1}", s["pages_per_sec"].as_f64().unwrap_or(0.0)),
            "média"
        ),
        k_indexed = kpi("Indexadas", "st-indexed", &num("indexed"), "nesta execução"),
        k_docs = kpi("No índice", "st-docs", &num("index_docs"), "documentos"),
        k_errors = kpi(
            "Erros",
            "st-errors",
            &num("errors"),
            "robots, rede, não-HTML"
        ),
        k_flight = kpi(
            "Em andamento",
            "st-flight",
            &format!("{} / {}", num("in_flight"), num("max_concurrency")),
            "requisições"
        ),
        k_front = kpi(
            "Fronteira",
            "st-front",
            &num("frontier_total"),
            "URLs (atualiza a cada 60s)"
        ),
        k_ready = kpi(
            "Prontas agora",
            "st-ready",
            &num("frontier_ready"),
            "o resto está agendado"
        ),
        k_sem = kpi(
            "Semântica",
            "st-sem",
            s["semantic_status"].as_str().unwrap_or("—"),
            "modelo multilingual-e5-small"
        ),
        k_vec = kpi(
            "Vetores",
            "st-vec",
            &num("vectors"),
            "páginas com embedding"
        ),
        k_queue = kpi(
            "Fila de embeddings",
            "st-queue",
            &num("embed_queue"),
            &format!("{} gerados nesta execução", num("embedded"))
        ),
        k_vocab = kpi(
            "Vocabulário",
            "st-vocab",
            &num("vocab_words"),
            "palavras para autocomplete e correção"
        ),
        k_warc = kpi(
            "WARC pendentes",
            "st-warc",
            &format!("{} arq.", num("warc_pending_files")),
            &format!(
                "{} aguardando upload",
                fmt_bytes(s["warc_pending_bytes"].as_u64().unwrap_or(0))
            )
        ),
        ua = html_escape(&cfg.user_agent),
        conc = cfg.max_concurrency,
        delay = cfg.per_host_delay_ms,
        depth = cfg.max_depth,
        scope = if cfg.allowed_host_suffixes.is_empty() {
            "qualquer host".to_owned()
        } else {
            html_escape(&cfg.allowed_host_suffixes.join(", "))
        },
        rc = cfg.recrawl_days,
        rmin = cfg.recrawl_min_days,
        rmax = cfg.recrawl_max_days,
        sm = if cfg.follow_sitemaps { "sim" } else { "não" },
        s3 = if s["s3_enabled"].as_bool().unwrap_or(false) {
            format!("ativo (bucket {})", html_escape(&cfg.s3_bucket))
        } else {
            "desligado".into()
        },
        ch = if s["clickhouse_enabled"].as_bool().unwrap_or(false) {
            format!("ativo (HostRank a cada {} h)", cfg.rank_every_secs / 3600)
        } else {
            "desligado".into()
        },
        data = html_escape(&cfg.data_dir),
    );
    Html(page("Painel", true, &body)).into_response()
}

// ---------------- ações ----------------

#[derive(Deserialize)]
struct ActionForm {
    op: String,
    #[serde(default)]
    text: String,
}

async fn action(
    State(st): State<AppState>,
    headers: HeaderMap,
    Form(f): Form<ActionForm>,
) -> Response {
    require!(st, headers);
    let Some(c) = st.crawler.clone() else {
        return Redirect::to("/admin?err=Controles+indisponíveis+no+modo+serve").into_response();
    };
    let back_to = if f.op.ends_with("block") {
        "/admin/hosts"
    } else {
        "/admin"
    };
    let res: anyhow::Result<String> = tokio::task::spawn_blocking(move || run_action(&c, &f))
        .await
        .map_err(anyhow::Error::from)
        .and_then(|r| r);
    let q = match res {
        Ok(m) => format!("msg={}", enc(&m)),
        Err(e) => format!("err={}", enc(&format!("{e:#}"))),
    };
    Redirect::to(&format!("{back_to}?{q}")).into_response()
}

fn run_action(c: &Arc<Crawler>, f: &ActionForm) -> anyhow::Result<String> {
    Ok(match f.op.as_str() {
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
            let urls: Vec<String> = f
                .text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect();
            let n = c.seed(&urls)?;
            format!("{n} de {} URLs novas na fronteira.", urls.len())
        }
        "remove_url" => {
            if c.remove_url(&f.text)? {
                "URL removida do índice.".into()
            } else {
                anyhow::bail!("URL inválida")
            }
        }
        "block" => {
            let h = host_of(&f.text);
            c.set_host_blocked(&h, true)?;
            format!("{h} bloqueado e removido do índice.")
        }
        "unblock" => {
            let h = host_of(&f.text);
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

// ---------------- atividade / hosts / busca ----------------

#[derive(Deserialize)]
struct ActivityQ {
    #[serde(default)]
    errors: Option<String>,
}

async fn activity(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ActivityQ>,
) -> Response {
    require!(st, headers);
    let Some(c) = &st.crawler else {
        return Redirect::to("/admin").into_response();
    };
    let errors_only = q.errors.is_some();
    let rows = recent_table(&c.recent(300, errors_only));
    let tabs = if errors_only {
        r#"<a href="/admin/activity">Todas</a> · <b>Só erros</b>"#
    } else {
        r#"<b>Todas</b> · <a href="/admin/activity?errors=1">Só erros</a>"#
    };
    Html(page(
        "Atividade",
        true,
        &format!(
            r#"<div class="card"><div class="row between"><h2>Atividade</h2><span>{tabs}</span></div>
<p class="muted small">Últimas 300 URLs buscadas por este processo (para o histórico completo, use a tabela crawl_log no ClickHouse).</p>{rows}</div>"#
        ),
    ))
    .into_response()
}

async fn hosts(State(st): State<AppState>, headers: HeaderMap, Query(m): Query<Msg>) -> Response {
    require!(st, headers);
    let Some(c) = &st.crawler else {
        return Redirect::to("/admin").into_response();
    };
    let list = c.blocked_hosts();
    let mut rows = String::new();
    for h in &list {
        rows.push_str(&format!(
            r#"<tr><td>{h}</td><td class="right"><form method="post" action="/admin/action"><input type="hidden" name="op" value="unblock"><input type="hidden" name="text" value="{h}"><button class="btn small">Liberar</button></form></td></tr>"#,
            h = html_escape(h)
        ));
    }
    let table = if list.is_empty() {
        r#"<p class="muted">Nenhum host bloqueado.</p>"#.to_owned()
    } else {
        format!(r#"<table><tbody>{rows}</tbody></table>"#)
    };
    Html(page(
        "Hosts",
        true,
        &format!(
            r#"{flash}<div class="card"><h2>Bloquear host</h2>
<p class="muted small">O crawler para de visitar o host (e subdomínios) e as páginas dele saem do índice na hora.</p>
<form method="post" action="/admin/action" class="row"><input type="hidden" name="op" value="block">
<input name="text" placeholder="site.com.br" required><button class="btn danger">Bloquear</button></form></div>
<div class="card"><h3>Bloqueados ({n})</h3>{table}</div>"#,
            flash = flash(&m),
            n = list.len()
        ),
    ))
    .into_response()
}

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
    let query = q.q.trim().to_owned();
    let mut out = format!(
        r#"<div class="card"><h2>Busca (depuração)</h2>
<form method="get" action="/admin/search" class="row"><input name="q" value="{}" placeholder="termos" autofocus><button class="btn primary">Buscar</button></form>"#,
        html_escape(&query)
    );
    if !query.is_empty() {
        let svc = st.search.clone();
        let qq = query.clone();
        match tokio::task::spawn_blocking(move || svc.search(&qq, 0, 30)).await {
            Ok(Ok(r)) => {
                out.push_str(&format!(
                    r#"<p class="muted small">{} resultados em {} ms · score = fusão RRF (BM25 + semântica) × HostRank × cliques</p>
<table><thead><tr><th>#</th><th>Página</th><th class="right">score</th><th class="right">bm25</th><th class="right">semântica</th><th class="right">hostrank</th><th class="right">cliques</th></tr></thead><tbody>"#,
                    fmt_int(r.total as u64),
                    r.took_ms
                ));
                for (i, h) in r.hits.iter().enumerate() {
                    out.push_str(&format!(
                        r#"<tr><td>{}</td><td><a href="{url}" rel="noopener">{title}</a><div class="muted small">{url}</div></td><td class="right">{:.2}</td><td class="right">{}</td><td class="right">{}</td><td class="right">{:.2}</td><td class="right">×{:.2}</td></tr>"#,
                        i + 1,
                        h.score,
                        h.bm25.map(|v| format!("{v:.2}")).unwrap_or_else(|| "—".into()),
                        h.semantic.map(|v| format!("{v:.3}")).unwrap_or_else(|| "—".into()),
                        h.host_rank,
                        h.click_boost,
                        url = html_escape(&h.url),
                        title = html_escape(if h.title.is_empty() { &h.url } else { &h.title }),
                    ));
                }
                out.push_str("</tbody></table>");
            }
            _ => out.push_str(r#"<p class="flash err">Erro na busca.</p>"#),
        }
    }
    out.push_str("</div>");
    Html(page("Busca", true, &out)).into_response()
}

#[derive(Deserialize)]
struct DaysQ {
    #[serde(default)]
    dias: Option<u32>,
}

async fn searches(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(dq): Query<DaysQ>,
) -> Response {
    require!(st, headers);
    if !st.ch.enabled() {
        return Html(page(
            "Buscas",
            true,
            r#"<div class="card"><h2>Buscas</h2><p>Os relatórios de buscas e cliques precisam do ClickHouse (<code>CLICKHOUSE_URL</code>).</p></div>"#,
        ))
        .into_response();
    }
    let days = dq.dias.unwrap_or(7).clamp(1, 365);
    let db = st.ch.database();
    let w = format!("ts > now() - INTERVAL {days} DAY");
    let ch = &st.ch;
    let (totals, top, zero, pos, recent) = tokio::join!(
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
            "SELECT formatDateTime(ts, '%d/%m %H:%i', 'America/Sao_Paulo'), query, results, took_ms \
             FROM {db}.search_log WHERE page = 1 ORDER BY ts DESC LIMIT 25"
        )),
    );
    let err = [&totals, &top, &zero, &pos, &recent]
        .iter()
        .find_map(|r| r.as_ref().err().map(|e| format!("{e:#}")));
    if let Some(e) = err {
        return Html(page(
            "Buscas",
            true,
            &format!(
                r#"<div class="card"><h2>Buscas</h2><p class="flash err">{}</p></div>"#,
                html_escape(&e)
            ),
        ))
        .into_response();
    }
    let (totals, top, zero, pos, recent) = (
        totals.unwrap(),
        top.unwrap(),
        zero.unwrap(),
        pos.unwrap(),
        recent.unwrap(),
    );
    let n =
        |row: &Vec<String>, i: usize| row.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let t = totals.first().cloned().unwrap_or_default();
    let (total, uniq, zeros, sem, clicks) = (n(&t, 0), n(&t, 1), n(&t, 2), n(&t, 3), n(&t, 4));
    let pct = |a: u64| {
        if total == 0 {
            "—".to_owned()
        } else {
            format!("{:.1}%", a as f64 * 100.0 / total as f64)
        }
    };

    let tabs: String = [1, 7, 30, 90]
        .iter()
        .map(|d| {
            if *d == days {
                format!("<b>{d}d</b>")
            } else {
                format!(r#"<a href="/admin/searches?dias={d}">{d}d</a>"#)
            }
        })
        .collect::<Vec<_>>()
        .join(" · ");
    let link = |q: &str| {
        format!(
            r#"<a href="/admin/search?q={}">{}</a>"#,
            enc(q),
            html_escape(q)
        )
    };
    let mut top_rows = String::new();
    for r in &top {
        let (c, clk) = (n(r, 1), n(r, 3));
        top_rows.push_str(&format!(
            r#"<tr><td>{}</td><td class="right">{}</td><td class="right">{}</td><td class="right">{}</td></tr>"#,
            link(r.first().map(String::as_str).unwrap_or("")),
            fmt_int(c),
            fmt_int(n(r, 2)),
            if c == 0 { "—".into() } else { format!("{:.0}%", clk as f64 * 100.0 / c as f64) }
        ));
    }
    let mut zero_rows = String::new();
    for r in &zero {
        zero_rows.push_str(&format!(
            r#"<tr><td>{}</td><td class="right">{}</td></tr>"#,
            link(r.first().map(String::as_str).unwrap_or("")),
            fmt_int(n(r, 1))
        ));
    }
    let max_pos = pos.iter().map(|r| n(r, 1)).max().unwrap_or(1).max(1);
    let mut pos_rows = String::new();
    for r in &pos {
        let v = n(r, 1);
        pos_rows.push_str(&format!(
            r#"<div class="bar"><span>{}º</span><i style="width:{}%"></i><em>{}</em></div>"#,
            n(r, 0),
            v * 100 / max_pos,
            fmt_int(v)
        ));
    }
    let mut recent_rows = String::new();
    for r in &recent {
        recent_rows.push_str(&format!(
            r#"<tr><td class="muted nowrap">{}</td><td>{}</td><td class="right">{}</td><td class="right muted">{} ms</td></tr>"#,
            html_escape(r.first().map(String::as_str).unwrap_or("")),
            link(r.get(1).map(String::as_str).unwrap_or("")),
            fmt_int(n(r, 2)),
            n(r, 3)
        ));
    }
    let empty = |s: &str| {
        if s.is_empty() {
            r#"<p class="muted">Nada no período.</p>"#.to_owned()
        } else {
            String::new()
        }
    };
    let body = format!(
        r#"<div class="row between"><h2>Buscas</h2><span>{tabs}</span></div>
<div class="grid">
  {k1}{k2}{k3}{k4}{k5}
</div>
<div class="cols">
  <div class="card"><h3>Mais buscadas</h3>{e1}<div class="scroll"><table><thead><tr><th>Busca</th><th class="right">vezes</th><th class="right">resultados</th><th class="right">CTR</th></tr></thead><tbody>{top_rows}</tbody></table></div></div>
  <div class="card"><h3>Sem resultado</h3><p class="muted small">Boas candidatas a sementes ou sinônimos.</p>{e2}<table><tbody>{zero_rows}</tbody></table></div>
</div>
<div class="cols">
  <div class="card"><h3>Cliques por posição</h3>{e3}<div class="bars">{pos_rows}</div></div>
  <div class="card"><h3>Últimas buscas</h3>{e4}<div class="scroll"><table><tbody>{recent_rows}</tbody></table></div></div>
</div>"#,
        k1 = kpi("Buscas", "s1", &fmt_int(total), "primeira página"),
        k2 = kpi("Buscas distintas", "s2", &fmt_int(uniq), ""),
        k3 = kpi(
            "Sem resultado",
            "s3",
            &pct(zeros),
            &format!("{} buscas", fmt_int(zeros))
        ),
        k4 = kpi(
            "Cliques",
            "s4",
            &fmt_int(clicks),
            &format!("CTR geral {}", pct(clicks.min(total)))
        ),
        k5 = kpi(
            "Com semântica",
            "s5",
            &pct(sem),
            "buscas em que a semântica participou"
        ),
        e1 = empty(&top_rows),
        e2 = empty(&zero_rows),
        e3 = empty(&pos_rows),
        e4 = empty(&recent_rows),
    );
    Html(page("Buscas", true, &body)).into_response()
}

// ---------------- HTML ----------------

fn recent_table(items: &[RecentFetch]) -> String {
    if items.is_empty() {
        return r#"<p class="muted">Nada ainda.</p>"#.into();
    }
    let mut t = String::from(
        r#"<div class="scroll"><table class="act"><thead><tr><th>Hora</th><th>Status</th><th>URL</th><th class="right">ms</th><th>Resultado</th></tr></thead><tbody>"#,
    );
    for r in items {
        let status_cls = match r.status {
            200..=299 => "ok",
            300..=399 => "",
            0 => "err",
            _ => "warn",
        };
        let result = if r.indexed {
            r#"<span class="badge ok">indexada</span>"#.to_owned()
        } else if !r.error.is_empty() {
            format!(
                r#"<span class="badge err">{}</span>"#,
                html_escape(&r.error.chars().take(60).collect::<String>())
            )
        } else {
            r#"<span class="muted">não indexada</span>"#.to_owned()
        };
        t.push_str(&format!(
            r#"<tr><td class="muted nowrap t">{time}</td><td class="s"><span class="badge {status_cls}">{status}</span></td><td class="url"><a href="{url}" rel="noopener">{url_txt}</a></td><td class="right muted ms">{ms} ms</td><td class="r">{result}</td></tr>"#,
            time = r.ts.get(11..19).unwrap_or(""),
            status = if r.status == 0 { "—".into() } else { r.status.to_string() },
            url = html_escape(&r.url),
            // sem o esquema, para caber melhor
            url_txt = html_escape(
                &r.url.trim_start_matches("https://").trim_start_matches("http://").chars().take(90).collect::<String>()
            ),
            ms = r.ms,
        ));
    }
    t.push_str("</tbody></table></div>");
    t
}

fn kpi(label: &str, id: &str, value: &str, hint: &str) -> String {
    format!(
        r#"<div class="kpi"><div class="label">{label}</div><div class="value" id="{id}">{value}</div><div class="hint">{hint}</div></div>"#,
        value = html_escape(value),
        hint = html_escape(hint)
    )
}

fn flash(m: &Msg) -> String {
    if let Some(e) = &m.err {
        format!(r#"<p class="flash err">{}</p>"#, html_escape(e))
    } else if let Some(ok) = &m.msg {
        format!(r#"<p class="flash ok">{}</p>"#, html_escape(ok))
    } else {
        String::new()
    }
}

fn page(title: &str, nav: bool, body: &str) -> String {
    let nav_html = if nav {
        r#"<header class="nav">
  <a href="/admin" class="logo">kobbo<span>admin</span></a>
  <nav><a href="/admin">Painel</a><a href="/admin/activity">Atividade</a><a href="/admin/hosts">Hosts</a><a href="/admin/searches">Buscas</a><a href="/admin/search">Depurar</a><a href="/" target="_blank">Site</a></nav>
  <form method="post" action="/admin/logout"><button class="btn small">Sair</button></form>
</header>"#
    } else {
        ""
    };
    format!(
        r#"<!DOCTYPE html><html lang="pt-BR"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex, nofollow">
<title>{title} · Kobbo Search Admin</title>
<style>
:root{{--bg:#f6f6f8;--card:#fff;--fg:#1d1d1f;--muted:#6b6b70;--line:#e5e5ea;--accent:#1f4fd8;--btn:#fff;--ok:#1a7f37;--warn:#9a6700;--err:#cf222e}}
@media (prefers-color-scheme:dark){{:root{{--bg:#0e0f11;--card:#17181b;--fg:#e8e8ea;--muted:#9a9aa2;--line:#2a2b30;--accent:#7aa2ff;--btn:#0b1020;--ok:#3fb950;--warn:#d29922;--err:#f85149}}}}
*{{box-sizing:border-box}}body{{margin:0;font:15px/1.5 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;background:var(--bg);color:var(--fg)}}
a{{color:var(--accent)}}main{{max-width:1100px;margin:0 auto;padding:16px}}
.logo{{font-weight:800;letter-spacing:-.03em;color:var(--fg);text-decoration:none;font-size:20px}}.logo span{{color:var(--accent);font-weight:500;margin-left:2px}}
.nav{{display:flex;gap:16px;align-items:center;padding:12px 16px;border-bottom:1px solid var(--line);background:var(--card);flex-wrap:wrap}}
.nav nav{{display:flex;gap:14px;flex:1;flex-wrap:wrap}}.nav nav a{{text-decoration:none;color:var(--fg)}}
.card{{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:16px;margin:0 0 16px}}
h2{{margin:0 0 12px;font-size:20px}}h3{{margin:0 0 10px;font-size:16px}}
.grid{{display:grid;grid-template-columns:repeat(auto-fill,minmax(160px,1fr));gap:12px;margin:0 0 16px}}
.kpi{{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:12px 14px}}
.kpi .label{{font-size:12px;color:var(--muted);text-transform:uppercase;letter-spacing:.04em}}.kpi .value{{font-size:24px;font-weight:700;margin:2px 0}}.kpi .hint{{font-size:12px;color:var(--muted)}}
.cols{{display:grid;grid-template-columns:repeat(auto-fit,minmax(300px,1fr));gap:16px}}
.row{{display:flex;gap:10px;align-items:center}}.row.wrap{{flex-wrap:wrap}}.between{{justify-content:space-between}}
input,textarea{{width:100%;font:inherit;color:var(--fg);background:var(--bg);border:1px solid var(--line);border-radius:8px;padding:9px 12px;margin:0 0 10px}}
.row input{{margin:0}}label{{display:block;font-size:13px;color:var(--muted)}}
.btn{{font:inherit;font-weight:600;border:1px solid var(--line);background:var(--bg);color:var(--fg);border-radius:8px;padding:8px 14px;cursor:pointer;white-space:nowrap}}
.btn.primary{{background:var(--accent);border-color:var(--accent);color:var(--btn)}}.btn.danger{{color:var(--err);border-color:var(--err)}}
.btn.small{{padding:4px 10px;font-size:13px}}.btn:disabled{{opacity:.5;cursor:not-allowed}}
.badge{{display:inline-block;font-size:12px;font-weight:600;padding:1px 8px;border-radius:999px;border:1px solid var(--line);vertical-align:middle}}
.badge.ok{{color:var(--ok);border-color:var(--ok)}}.badge.warn{{color:var(--warn);border-color:var(--warn)}}.badge.err{{color:var(--err);border-color:var(--err)}}
.flash{{padding:10px 14px;border-radius:8px;border:1px solid}}.flash.ok{{color:var(--ok)}}.flash.err{{color:var(--err)}}
.muted{{color:var(--muted)}}.small{{font-size:13px}}.right{{text-align:right}}.nowrap{{white-space:nowrap}}
.scroll{{overflow-x:auto}}table{{width:100%;border-collapse:collapse;font-size:14px}}th,td{{padding:7px 8px;border-bottom:1px solid var(--line);text-align:left;vertical-align:top}}
th{{font-size:12px;color:var(--muted);font-weight:600}}td.url{{word-break:break-all}}td.url a{{text-decoration:none}}
h3.sec{{margin:4px 0 10px;font-size:13px;color:var(--muted);text-transform:uppercase;letter-spacing:.04em}}
.kpi .value{{word-break:break-word}}
.kv{{display:grid;grid-template-columns:max-content 1fr;gap:6px 16px;margin:0}}.kv dt{{color:var(--muted)}}.kv dd{{margin:0;word-break:break-word}}
.login{{max-width:360px;margin:12vh auto}}.login .logo{{display:block;font-size:28px;margin-bottom:16px}}
code{{font-size:13px}}
.bars{{display:flex;flex-direction:column;gap:6px}}.bar{{display:grid;grid-template-columns:34px 1fr 60px;gap:8px;align-items:center;font-size:13px}}
.bar i{{display:block;height:12px;border-radius:6px;background:var(--accent);min-width:2px}}.bar em{{font-style:normal;color:var(--muted);text-align:right}}
@media (max-width:640px){{
  .act thead{{display:none}}
  .act tr{{display:grid;grid-template-columns:auto auto 1fr auto;grid-template-areas:"t s r ms" "u u u u";gap:4px 8px;align-items:center;padding:10px 0;border-bottom:1px solid var(--line)}}
  .act td{{padding:0;border:0}}.act td.t{{grid-area:t}}.act td.s{{grid-area:s}}.act td.r{{grid-area:r}}.act td.ms{{grid-area:ms}}.act td.url{{grid-area:u;font-size:13px}}
  .nav{{gap:10px}}.nav nav{{order:3;flex-basis:100%;gap:16px}}
}}
</style></head><body>{nav_html}<main>{body}</main></body></html>"#,
        title = html_escape(title)
    )
}

fn fmt_int(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

fn fmt_bytes(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

fn fmt_dur(s: u64) -> String {
    let (d, h, m) = (s / 86400, s % 86400 / 3600, s % 3600 / 60);
    let mut o = String::new();
    if d > 0 {
        o.push_str(&format!("{d}d "));
    }
    if h > 0 {
        o.push_str(&format!("{h}h "));
    }
    o.push_str(&format!("{m}min"));
    o
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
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
        assert_eq!(fmt_bytes(1536), "1.5 KB");
    }
}
