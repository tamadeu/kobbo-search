//! Métricas (Prometheus em /metrics) e alertas embutidos.
//!
//! Os alertas rodam aqui mesmo, sem Prometheus/Alertmanager: a cada minuto o monitor
//! confere o serviço e avisa por webhook quando algo começa ou para de dar problema.
//!
//! Variáveis:
//! - `ALERT_WEBHOOK_URL`: Discord, Slack, Telegram (`https://api.telegram.org/bot<token>/sendMessage?chat_id=<id>`),
//!   ntfy (`https://ntfy.sh/<tópico>`) ou qualquer URL que aceite JSON `{ "text": ... }`
//! - `ALERT_STALL_MINUTES` (15): crawler sem buscar páginas por esse tempo, com fila
//! - `ALERT_DISK_PERCENT` (80): uso do disco do DATA_DIR
//! - `ALERT_SEARCH_P95_MS` (2000): p95 da busca nos últimos 5 min (mín. 20 buscas)
//! - `ALERT_REPEAT_HOURS` (6): repete o aviso enquanto o problema continuar (0 = não repete)
//! - `METRICS_TOKEN`: se definido, /metrics exige `Authorization: Bearer <token>`

use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};

use crate::server::AppState;

// ---------------- métricas de requisições (globais) ----------------

/// Limites superiores dos baldes de latência da busca, em ms.
pub const LATENCY_BOUNDS_MS: [u64; 9] = [25, 50, 100, 250, 500, 1000, 2000, 5000, 10000];

pub struct Metrics {
    /// cada posição conta só a sua faixa de tempo; a última é acima de 10 s
    search_hist: [AtomicU64; 10],
    search_sum_ms: AtomicU64,
    /// requisições à /api por classe de status (2xx, 3xx, 4xx, 5xx)
    api_status: [AtomicU64; 4],
    rate_limited: AtomicU64,
}

#[allow(clippy::declare_interior_mutable_const)]
const ZERO: AtomicU64 = AtomicU64::new(0);

pub static METRICS: Metrics = Metrics {
    search_hist: [ZERO; 10],
    search_sum_ms: ZERO,
    api_status: [ZERO; 4],
    rate_limited: ZERO,
};

impl Metrics {
    /// Uma requisição terminou (chamado pelo middleware do servidor).
    pub fn record(&self, path: &str, status: u16, took: Duration) {
        if !path.starts_with("/api/") {
            return;
        }
        if let Some(i) = (status / 100).checked_sub(2).filter(|i| *i < 4) {
            self.api_status[i as usize].fetch_add(1, Ordering::Relaxed);
        }
        if status == 429 {
            self.rate_limited.fetch_add(1, Ordering::Relaxed);
        }
        if path == "/api/search" && status < 400 {
            let ms = took.as_millis() as u64;
            let i = LATENCY_BOUNDS_MS
                .iter()
                .position(|b| ms <= *b)
                .unwrap_or(LATENCY_BOUNDS_MS.len());
            self.search_hist[i].fetch_add(1, Ordering::Relaxed);
            self.search_sum_ms.fetch_add(ms, Ordering::Relaxed);
        }
    }

    fn hist(&self) -> [u64; 10] {
        std::array::from_fn(|i| self.search_hist[i].load(Ordering::Relaxed))
    }
}

/// Percentil aproximado (limite superior do balde) a partir de contagens por faixa.
pub fn percentile_ms(counts: &[u64; 10], p: f64) -> Option<u64> {
    let total: u64 = counts.iter().sum();
    if total == 0 {
        return None;
    }
    let want = (total as f64 * p).ceil() as u64;
    let mut acc = 0;
    for (i, c) in counts.iter().enumerate() {
        acc += c;
        if acc >= want {
            return Some(LATENCY_BOUNDS_MS.get(i).copied().unwrap_or(u64::MAX));
        }
    }
    None
}

// ---------------- disco ----------------

/// (bytes usados, bytes totais) do sistema de arquivos onde fica o caminho.
pub fn disk_usage(path: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let frsize = s.f_frsize as u64;
    let total = s.f_blocks as u64 * frsize;
    // "disponível" é o que um processo comum pode usar (desconta a reserva do root)
    let avail = s.f_bavail as u64 * frsize;
    let free = s.f_bfree as u64 * frsize;
    let used = total.saturating_sub(free);
    let usable = used + avail;
    (usable > 0).then_some((used, usable))
}

// ---------------- alertas ----------------

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    CrawlerStalled,
    DiskHigh,
    ClickhouseDown,
    BackupFailed,
    SearchSlow,
}

impl AlertKind {
    fn title(self) -> &'static str {
        match self {
            AlertKind::CrawlerStalled => "Crawler parado",
            AlertKind::DiskHigh => "Disco quase cheio",
            AlertKind::ClickhouseDown => "ClickHouse fora do ar",
            AlertKind::BackupFailed => "Backup falhou",
            AlertKind::SearchSlow => "Busca lenta",
        }
    }
}

#[derive(Clone, Serialize)]
pub struct ActiveAlert {
    pub kind: AlertKind,
    pub title: &'static str,
    pub detail: String,
    /// início em RFC 3339 (UTC); o painel mostra na hora local
    pub since: String,
    #[serde(skip)]
    started: Option<Instant>,
    #[serde(skip)]
    last_sent: Option<Instant>,
}

struct Thresholds {
    stall: Duration,
    disk_percent: f64,
    search_p95_ms: u64,
    repeat: Option<Duration>,
}

fn env_num<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

#[derive(Default)]
struct State {
    active: BTreeMap<AlertKind, ActiveAlert>,
    /// quantas checagens seguidas cada condição vem falhando (evita alarme por um soluço)
    strikes: BTreeMap<AlertKind, u32>,
    /// último aumento do contador de páginas
    last_pages: Option<(u64, Instant)>,
    /// contagens da latência a cada checagem (janela de 5 min)
    hist_window: VecDeque<[u64; 10]>,
    clickhouse_up: Option<bool>,
    disk: Option<(u64, u64)>,
}

pub struct Monitor {
    webhook: Option<String>,
    metrics_token: Option<String>,
    data_dir: PathBuf,
    th: Thresholds,
    state: Mutex<State>,
    http: reqwest::Client,
    started: Instant,
}

/// Situação para o painel admin.
#[derive(Serialize)]
pub struct AlertsView {
    pub webhook: bool,
    pub active: Vec<ActiveAlert>,
}

impl Monitor {
    pub fn from_env() -> Arc<Self> {
        let nonempty = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let repeat_h: u64 = env_num("ALERT_REPEAT_HOURS", 6);
        Arc::new(Monitor {
            webhook: nonempty("ALERT_WEBHOOK_URL"),
            metrics_token: nonempty("METRICS_TOKEN"),
            data_dir: nonempty("DATA_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| "/data".into()),
            th: Thresholds {
                stall: Duration::from_secs(env_num::<u64>("ALERT_STALL_MINUTES", 15) * 60),
                disk_percent: env_num("ALERT_DISK_PERCENT", 80.0),
                search_p95_ms: env_num("ALERT_SEARCH_P95_MS", 2000),
                repeat: (repeat_h > 0).then(|| Duration::from_secs(repeat_h * 3600)),
            },
            state: Mutex::new(State::default()),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap_or_default(),
            started: Instant::now(),
        })
    }

    pub fn metrics_token(&self) -> Option<&str> {
        self.metrics_token.as_deref()
    }

    pub fn view(&self) -> AlertsView {
        AlertsView {
            webhook: self.webhook.is_some(),
            active: self
                .state
                .lock()
                .unwrap()
                .active
                .values()
                .cloned()
                .collect(),
        }
    }

    /// Checagem a cada minuto, até o processo terminar.
    pub fn spawn(self: &Arc<Self>, st: AppState) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                me.check(&st).await;
            }
        });
    }

    async fn check(&self, st: &AppState) {
        let now = Instant::now();
        let mut found: Vec<(AlertKind, String)> = vec![];

        // disco
        let dir = self.data_dir.clone();
        let disk = tokio::task::spawn_blocking(move || disk_usage(&dir))
            .await
            .ok()
            .flatten();
        if let Some((used, total)) = disk {
            let pct = used as f64 * 100.0 / total as f64;
            if pct >= self.th.disk_percent {
                found.push((
                    AlertKind::DiskHigh,
                    format!(
                        "{pct:.0}% usado em {} ({} de {})",
                        self.data_dir.display(),
                        human_bytes(used),
                        human_bytes(total)
                    ),
                ));
            }
        }

        // ClickHouse
        let ch_up = if st.ch.enabled() {
            let ok = tokio::time::timeout(Duration::from_secs(10), st.ch.query_tsv("SELECT 1"))
                .await
                .map(|r| r.is_ok())
                .unwrap_or(false);
            if !ok {
                found.push((
                    AlertKind::ClickhouseDown,
                    "sem resposta ao SELECT 1; logs de busca e HostRank parados".into(),
                ));
            }
            Some(ok)
        } else {
            None
        };

        // crawler e backup
        if let Some(c) = &st.crawler {
            let s = c.stats(0);
            let ready = c.frontier_counts().map(|(_, r, _)| r);
            let mut state = self.state.lock().unwrap();
            let moved = match state.last_pages {
                Some((p, _)) => s.pages > p,
                None => true,
            };
            if moved {
                state.last_pages = Some((s.pages, now));
            }
            let idle = state
                .last_pages
                .map(|(_, at)| now.duration_since(at))
                .unwrap_or_default();
            drop(state);
            let has_work = ready.is_none_or(|r| r > 0);
            if !s.paused
                && has_work
                && idle >= self.th.stall
                && now.duration_since(self.started) >= self.th.stall
            {
                found.push((
                    AlertKind::CrawlerStalled,
                    format!(
                        "nenhuma página buscada há {} min ({} em andamento, {} prontas na fila)",
                        idle.as_secs() / 60,
                        s.in_flight,
                        ready.map(|r| r.to_string()).unwrap_or_else(|| "?".into())
                    ),
                ));
            }
            if s.backup_enabled && s.backup.last_ok == Some(false) {
                found.push((
                    AlertKind::BackupFailed,
                    s.backup
                        .last_error
                        .clone()
                        .unwrap_or_else(|| "erro desconhecido".into()),
                ));
            }
        }

        // latência da busca (5 min)
        let hist = METRICS.hist();
        let p95 = {
            let mut state = self.state.lock().unwrap();
            state.hist_window.push_back(hist);
            while state.hist_window.len() > 6 {
                state.hist_window.pop_front();
            }
            let first = state.hist_window.front().copied().unwrap_or(hist);
            let delta: [u64; 10] = std::array::from_fn(|i| hist[i].saturating_sub(first[i]));
            let n: u64 = delta.iter().sum();
            (n >= 20).then(|| percentile_ms(&delta, 0.95)).flatten()
        };
        if let Some(p) = p95.filter(|p| *p > self.th.search_p95_ms) {
            found.push((
                AlertKind::SearchSlow,
                format!(
                    "p95 de {} nos últimos 5 min (limite {} ms)",
                    if p == u64::MAX {
                        "mais de 10 s".into()
                    } else {
                        format!("até {p} ms")
                    },
                    self.th.search_p95_ms
                ),
            ));
        }

        let msgs = {
            let mut state = self.state.lock().unwrap();
            state.clickhouse_up = ch_up;
            state.disk = disk;
            self.apply(&mut state, found, now)
        };
        for m in msgs {
            self.send(&m).await;
        }
    }

    /// Atualiza os alertas ativos e devolve as mensagens a enviar.
    fn apply(
        &self,
        state: &mut State,
        found: Vec<(AlertKind, String)>,
        now: Instant,
    ) -> Vec<String> {
        let mut out = vec![];
        let kinds: Vec<AlertKind> = found.iter().map(|(k, _)| *k).collect();
        // resolvidos
        let gone: Vec<AlertKind> = state
            .active
            .keys()
            .filter(|k| !kinds.contains(k))
            .copied()
            .collect();
        for k in gone {
            state.active.remove(&k);
            out.push(format!("✅ Resolvido: {}", k.title()));
        }
        state.strikes.retain(|k, _| kinds.contains(k));
        for (k, detail) in found {
            let strikes = state.strikes.entry(k).or_insert(0);
            *strikes += 1;
            // o crawler parado já espera a janela própria; os outros pedem 2 checagens
            let need = if k == AlertKind::CrawlerStalled { 1 } else { 2 };
            if *strikes < need {
                continue;
            }
            match state.active.get_mut(&k) {
                Some(a) => {
                    a.detail = detail;
                    let due = self
                        .th
                        .repeat
                        .is_some_and(|r| a.last_sent.is_none_or(|t| now.duration_since(t) >= r));
                    if due {
                        a.last_sent = Some(now);
                        let h = a.started.map(|t| now.duration_since(t).as_secs() / 3600);
                        out.push(format!(
                            "🔴 Continua há {} h: {}\n{}",
                            h.unwrap_or(0),
                            a.title,
                            a.detail
                        ));
                    }
                }
                None => {
                    out.push(format!("🔴 {}\n{}", k.title(), detail));
                    state.active.insert(
                        k,
                        ActiveAlert {
                            kind: k,
                            title: k.title(),
                            detail,
                            since: chrono::Utc::now()
                                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                            started: Some(now),
                            last_sent: Some(now),
                        },
                    );
                }
            }
        }
        out
    }

    /// Manda uma mensagem ao webhook configurado (e sempre no log).
    pub async fn send(&self, text: &str) -> bool {
        let text = format!("Kobbo Search · {text}");
        warn!(alerta = %text.replace('\n', " — "), "alerta");
        let Some(url) = &self.webhook else {
            return false;
        };
        let req = match webhook_body(url, &text) {
            WebhookBody::Json(v) => self.http.post(url).json(&v),
            WebhookBody::Text(t) => self.http.post(url).body(t),
        };
        match req.send().await {
            Ok(r) if r.status().is_success() => true,
            Ok(r) => {
                warn!(
                    status = r.status().as_u16(),
                    "webhook de alerta recusou a mensagem"
                );
                false
            }
            Err(e) => {
                warn!("webhook de alerta inacessível: {e}");
                false
            }
        }
    }

    pub async fn send_test(&self) -> bool {
        info!("alerta de teste");
        self.send("🔔 Teste de alerta: se você está lendo isto, os avisos chegam aqui.")
            .await
    }

    /// Texto no formato Prometheus.
    pub fn render(&self, st: &AppState) -> String {
        let mut o = String::with_capacity(4096);
        let mut g = |name: &str, help: &str, kind: &str, v: f64| {
            let _ = writeln!(o, "# HELP {name} {help}\n# TYPE {name} {kind}\n{name} {v}");
        };
        g("kobbo_up", "1 enquanto o processo responde", "gauge", 1.0);
        g(
            "kobbo_uptime_seconds",
            "Tempo desde o início do processo",
            "gauge",
            self.started.elapsed().as_secs() as f64,
        );
        g(
            "kobbo_index_documents",
            "Documentos no índice de busca",
            "gauge",
            st.search.num_docs() as f64,
        );
        let state = self.state.lock().unwrap();
        if let Some((used, total)) = state.disk {
            g(
                "kobbo_disk_used_bytes",
                "Bytes usados no disco do DATA_DIR",
                "gauge",
                used as f64,
            );
            g(
                "kobbo_disk_total_bytes",
                "Tamanho utilizável do disco do DATA_DIR",
                "gauge",
                total as f64,
            );
        }
        if let Some(up) = state.clickhouse_up {
            g(
                "kobbo_clickhouse_up",
                "ClickHouse respondeu à última checagem",
                "gauge",
                up as u8 as f64,
            );
        }
        g(
            "kobbo_alerts_active",
            "Alertas ativos agora",
            "gauge",
            state.active.len() as f64,
        );
        drop(state);
        if let Some(c) = &st.crawler {
            let s = c.stats(0);
            g(
                "kobbo_crawler_pages_total",
                "Páginas buscadas desde o início",
                "counter",
                s.pages as f64,
            );
            g(
                "kobbo_crawler_indexed_total",
                "Páginas indexadas desde o início",
                "counter",
                s.indexed as f64,
            );
            g(
                "kobbo_crawler_errors_total",
                "Erros de busca desde o início",
                "counter",
                s.errors as f64,
            );
            g(
                "kobbo_crawler_in_flight",
                "Requisições do crawler em andamento",
                "gauge",
                s.in_flight as f64,
            );
            g(
                "kobbo_crawler_paused",
                "1 quando o crawler está pausado",
                "gauge",
                s.paused as u8 as f64,
            );
            g(
                "kobbo_warc_pending_bytes",
                "WARC esperando envio ao S3",
                "gauge",
                s.warc_pending_bytes as f64,
            );
            g(
                "kobbo_vectors",
                "Vetores no índice semântico",
                "gauge",
                s.vectors as f64,
            );
            let h = st.search.quality.histogram();
            g(
                "kobbo_quality_low_pages",
                "Páginas com nota de qualidade abaixo de 0,4",
                "gauge",
                h[0] as f64,
            );
            g(
                "kobbo_quality_scored_pages",
                "Páginas com nota de qualidade",
                "gauge",
                h.iter().sum::<usize>() as f64,
            );
            {
                use std::sync::atomic::Ordering::Relaxed;
                g(
                    "kobbo_rerank_runs_total",
                    "Reranqueamentos feitos",
                    "counter",
                    crate::rerank::RUNS.load(Relaxed) as f64,
                );
                g(
                    "kobbo_rerank_skipped_busy_total",
                    "Buscas que saíram sem reranker porque ele estava ocupado",
                    "counter",
                    crate::rerank::SKIPPED_BUSY.load(Relaxed) as f64,
                );
                g(
                    "kobbo_rerank_ms_total",
                    "Tempo total gasto pelo reranker (ms)",
                    "counter",
                    crate::rerank::MS_TOTAL.load(Relaxed) as f64,
                );
            }
            {
                use std::sync::atomic::Ordering::Relaxed;
                g(
                    "kobbo_not_modified_total",
                    "Recrawls respondidos com 304 (não mudou)",
                    "counter",
                    crate::crawler::NOT_MODIFIED.load(Relaxed) as f64,
                );
                g(
                    "kobbo_bytes_saved_total",
                    "Bytes que deixaram de ser baixados por causa do 304",
                    "counter",
                    crate::crawler::BYTES_SAVED.load(Relaxed) as f64,
                );
                g(
                    "kobbo_embed_skipped_unchanged_total",
                    "Recrawls com texto igual que não voltaram para os embeddings",
                    "counter",
                    crate::crawler::EMBED_SKIPPED.load(Relaxed) as f64,
                );
            }
            {
                let r = crate::crawler::RejectedCounts::now();
                for (name, help, v) in [
                    (
                        "kobbo_rejected_trap_total",
                        "URLs recusadas como armadilha",
                        r.traps,
                    ),
                    (
                        "kobbo_rejected_host_budget_total",
                        "URLs recusadas pelo orçamento do site",
                        r.host_budget,
                    ),
                    (
                        "kobbo_rejected_query_variants_total",
                        "URLs recusadas por variações de parâmetros demais",
                        r.query_variants,
                    ),
                    (
                        "kobbo_rejected_subdomains_total",
                        "URLs recusadas por subdomínios demais no domínio",
                        r.subdomains,
                    ),
                ] {
                    g(name, help, "counter", v as f64);
                }
            }
            let langs = st.search.langs.counts();
            let pt = langs
                .iter()
                .find(|(c, _)| *c == crate::lang::HOME_LANG)
                .map_or(0, |x| x.1);
            g(
                "kobbo_pages_lang_home",
                "Páginas em português (idioma detectado pelo texto)",
                "gauge",
                pt as f64,
            );
            g(
                "kobbo_pages_lang_other",
                "Páginas em outros idiomas (idioma detectado pelo texto)",
                "gauge",
                (langs.iter().map(|x| x.1).sum::<usize>() - pt) as f64,
            );
            if let Some(sem) = st.search.semantic.get() {
                g(
                    "kobbo_semantic_hubs",
                    "Páginas coringa fora dos resultados só da semântica",
                    "gauge",
                    sem.hub_count() as f64,
                );
            }
            g(
                "kobbo_embed_queue",
                "Páginas esperando embedding",
                "gauge",
                s.embed_queue as f64,
            );
            if let Some((total, ready, _)) = c.frontier_counts() {
                g(
                    "kobbo_frontier_urls",
                    "URLs na fronteira",
                    "gauge",
                    total as f64,
                );
                g(
                    "kobbo_frontier_ready",
                    "URLs prontas para buscar",
                    "gauge",
                    ready as f64,
                );
            }
            if s.backup_enabled {
                g(
                    "kobbo_backup_last_ok",
                    "1 se o último backup deu certo, 0 se falhou, -1 sem backup ainda",
                    "gauge",
                    match s.backup.last_ok {
                        Some(true) => 1.0,
                        Some(false) => 0.0,
                        None => -1.0,
                    },
                );
            }
        }
        // requisições
        let _ = writeln!(
            o,
            "# HELP kobbo_api_requests_total Requisições à /api por classe de status\n# TYPE kobbo_api_requests_total counter"
        );
        for (i, cls) in ["2xx", "3xx", "4xx", "5xx"].iter().enumerate() {
            let _ = writeln!(
                o,
                "kobbo_api_requests_total{{status=\"{cls}\"}} {}",
                METRICS.api_status[i].load(Ordering::Relaxed)
            );
        }
        let _ = writeln!(
            o,
            "# HELP kobbo_rate_limited_total Requisições recusadas pelo limite de uso\n# TYPE kobbo_rate_limited_total counter\nkobbo_rate_limited_total {}",
            METRICS.rate_limited.load(Ordering::Relaxed)
        );
        // histograma da busca
        let h = METRICS.hist();
        let _ = writeln!(
            o,
            "# HELP kobbo_search_duration_seconds Tempo de resposta de /api/search\n# TYPE kobbo_search_duration_seconds histogram"
        );
        let mut acc = 0;
        for (i, b) in LATENCY_BOUNDS_MS.iter().enumerate() {
            acc += h[i];
            let _ = writeln!(
                o,
                "kobbo_search_duration_seconds_bucket{{le=\"{}\"}} {acc}",
                *b as f64 / 1000.0
            );
        }
        acc += h[9];
        let _ = writeln!(
            o,
            "kobbo_search_duration_seconds_bucket{{le=\"+Inf\"}} {acc}"
        );
        let _ = writeln!(
            o,
            "kobbo_search_duration_seconds_sum {}",
            METRICS.search_sum_ms.load(Ordering::Relaxed) as f64 / 1000.0
        );
        let _ = writeln!(o, "kobbo_search_duration_seconds_count {acc}");
        o
    }
}

enum WebhookBody {
    Json(serde_json::Value),
    Text(String),
}

/// Formato da mensagem conforme o serviço do webhook.
fn webhook_body(url: &str, text: &str) -> WebhookBody {
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    if host.ends_with("discord.com") || host.ends_with("discordapp.com") {
        WebhookBody::Json(serde_json::json!({ "content": text }))
    } else if host.starts_with("ntfy.") || host.contains(".ntfy.") {
        WebhookBody::Text(text.to_owned())
    } else {
        // Slack, Telegram (chat_id na URL) e webhooks genéricos
        WebhookBody::Json(serde_json::json!({ "text": text }))
    }
}

fn human_bytes(b: u64) -> String {
    let gb = b as f64 / 1e9;
    if gb >= 1.0 {
        format!("{gb:.0} GB")
    } else {
        format!("{:.0} MB", b as f64 / 1e6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> Monitor {
        Monitor {
            webhook: None,
            metrics_token: None,
            data_dir: "/tmp".into(),
            th: Thresholds {
                stall: Duration::from_secs(900),
                disk_percent: 80.0,
                search_p95_ms: 2000,
                repeat: Some(Duration::from_secs(6 * 3600)),
            },
            state: Mutex::new(State::default()),
            http: reqwest::Client::new(),
            started: Instant::now(),
        }
    }

    #[test]
    fn alert_needs_two_checks_then_repeats_and_resolves() {
        let m = monitor();
        let mut s = State::default();
        let t0 = Instant::now();
        let disk = || vec![(AlertKind::DiskHigh, "85%".to_string())];
        assert!(
            m.apply(&mut s, disk(), t0).is_empty(),
            "um soluço não alerta"
        );
        let msgs = m.apply(&mut s, disk(), t0 + Duration::from_secs(60));
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].contains("Disco quase cheio"));
        assert!(
            m.apply(&mut s, disk(), t0 + Duration::from_secs(120))
                .is_empty()
        );
        let later = m.apply(&mut s, disk(), t0 + Duration::from_secs(6 * 3600 + 61));
        assert!(later[0].starts_with("🔴 Continua"));
        let ok = m.apply(&mut s, vec![], t0 + Duration::from_secs(6 * 3600 + 120));
        assert_eq!(ok, vec!["✅ Resolvido: Disco quase cheio".to_string()]);
        assert!(s.active.is_empty() && s.strikes.is_empty());
    }

    #[test]
    fn stall_alerts_at_once() {
        let m = monitor();
        let mut s = State::default();
        let msgs = m.apply(
            &mut s,
            vec![(AlertKind::CrawlerStalled, "x".into())],
            Instant::now(),
        );
        assert_eq!(msgs.len(), 1);
    }

    #[test]
    fn percentile_from_buckets() {
        let mut c = [0u64; 10];
        c[2] = 90; // até 100 ms
        c[6] = 10; // até 2 s
        assert_eq!(percentile_ms(&c, 0.5), Some(100));
        assert_eq!(percentile_ms(&c, 0.95), Some(2000));
        assert_eq!(percentile_ms(&[0; 10], 0.95), None);
        c[9] = 100;
        assert_eq!(percentile_ms(&c, 0.95), Some(u64::MAX));
    }

    #[test]
    fn webhook_formats() {
        let j = |u: &str| match webhook_body(u, "oi") {
            WebhookBody::Json(v) => v.to_string(),
            WebhookBody::Text(t) => format!("text:{t}"),
        };
        assert_eq!(
            j("https://discord.com/api/webhooks/1/x"),
            r#"{"content":"oi"}"#
        );
        assert_eq!(j("https://hooks.slack.com/services/x"), r#"{"text":"oi"}"#);
        assert_eq!(
            j("https://api.telegram.org/bot1:x/sendMessage?chat_id=2"),
            r#"{"text":"oi"}"#
        );
        assert_eq!(j("https://ntfy.sh/kobbo"), "text:oi");
    }

    #[test]
    fn disk_usage_reads_tmp() {
        let (used, total) = disk_usage(std::path::Path::new("/tmp")).unwrap();
        assert!(total > 0 && used <= total);
    }

    #[test]
    fn records_search_latency_and_status() {
        let before = METRICS.hist().iter().sum::<u64>();
        METRICS.record("/api/search", 200, Duration::from_millis(30));
        METRICS.record("/api/search", 429, Duration::from_millis(1));
        METRICS.record("/admin/api/stats", 200, Duration::from_millis(1));
        assert_eq!(METRICS.hist().iter().sum::<u64>(), before + 1);
        assert!(METRICS.rate_limited.load(Ordering::Relaxed) >= 1);
    }
}
