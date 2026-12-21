//! Mojeek como fonte externa de resultados (https://docs.mojeek.com).
//!
//! O Mojeek tem índice próprio. Com um orçamento pequeno de requisições, o uso padrão é
//! completar a primeira página quando o índice do Kobbo traz poucos resultados (`fallback`).
//! Os outros modos servem para comparar: `blend` intercala as duas fontes e `only` mostra só
//! o Mojeek.
//!
//! Regras:
//! - **Orçamento:** limite mensal e diário em `$DATA_DIR/mojeek.json`. Passou do limite, a
//!   busca segue só com o índice do Kobbo.
//! - **Cache:** 1 hora (o permitido no plano inicial). Os resultados não entram no índice.
//! - **Falha ou demora:** acima de `TIMEOUT`, a busca sai sem o Mojeek.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

const API_URL: &str = "https://api.mojeek.com/search";
const TIMEOUT: Duration = Duration::from_millis(3500);
const CACHE_TTL: Duration = Duration::from_secs(3600);
const CACHE_MAX: usize = 500;
const STATUS_FILE: &str = "mojeek.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Off,
    /// completa a 1ª página quando o Kobbo traz poucos resultados
    Fallback,
    /// intercala Kobbo e Mojeek na 1ª página
    Blend,
    /// só Mojeek (gasta uma requisição por página)
    Only,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "desligado" => Some(Mode::Off),
            "fallback" => Some(Mode::Fallback),
            "blend" => Some(Mode::Blend),
            "only" => Some(Mode::Only),
            _ => None,
        }
    }
}

/// Um resultado do Mojeek.
#[derive(Debug, Clone, Serialize)]
pub struct MHit {
    pub url: String,
    pub title: String,
    pub desc: String,
    pub published: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Usage {
    /// mês e dia da contagem (AAAA-MM, AAAA-MM-DD)
    pub month: String,
    pub used_month: u32,
    pub day: String,
    pub used_day: u32,
    /// o próprio Mojeek disse que o limite do dia acabou
    pub day_blocked: bool,
    pub last_error: Option<String>,
    pub last_error_at: Option<String>,
    pub last_ok_at: Option<String>,
}

pub struct Mojeek {
    key: String,
    http: reqwest::Client,
    path: Option<PathBuf>,
    usage: Mutex<Usage>,
    cache: Mutex<HashMap<String, (Instant, Arc<Vec<MHit>>)>>,
    mode: RwLock<Mode>,
    pub monthly: u32,
    pub daily: u32,
    /// abaixo disto (resultados do Kobbo na 1ª página), o fallback chama o Mojeek
    pub min_results: usize,
    lang: String,
    region: String,
    api_url: String,
}

fn today() -> (String, String) {
    let now = chrono::Utc::now();
    (
        now.format("%Y-%m").to_string(),
        now.format("%Y-%m-%d").to_string(),
    )
}

#[derive(Deserialize)]
struct Envelope {
    response: Body,
}
#[derive(Deserialize)]
struct Body {
    status: String,
    #[serde(default)]
    results: Vec<RawHit>,
}
#[derive(Deserialize)]
struct RawHit {
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    desc: String,
    #[serde(default)]
    pdate: Option<i64>,
}

impl Mojeek {
    /// Sem `MOJEEK_API_KEY`, o Mojeek fica desligado.
    pub fn from_env(data_dir: Option<PathBuf>) -> Option<Arc<Self>> {
        let key = std::env::var("MOJEEK_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())?;
        let env_u = |k: &str, d: u32| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(d)
        };
        let monthly = env_u("MOJEEK_MONTHLY_LIMIT", 1000);
        // por padrão o mês dividido em 30 dias, para não gastar tudo num dia
        let daily = env_u("MOJEEK_DAILY_LIMIT", monthly.div_ceil(30).max(1));
        let path = data_dir.map(|d| d.join(STATUS_FILE));
        let saved: Option<serde_json::Value> = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok());
        let usage = saved
            .as_ref()
            .and_then(|v| serde_json::from_value::<Usage>(v["usage"].clone()).ok())
            .unwrap_or_default();
        // modo: o escolhido no admin vale mais que a variável
        let mode = saved
            .as_ref()
            .and_then(|v| v["mode"].as_str().and_then(Mode::parse))
            .or_else(|| {
                std::env::var("MOJEEK_MODE")
                    .ok()
                    .and_then(|m| Mode::parse(&m))
            })
            .unwrap_or(Mode::Fallback);
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .connect_timeout(Duration::from_secs(3))
            .build()
            .ok()?;
        info!(?mode, monthly, daily, "Mojeek configurado");
        Some(Arc::new(Self {
            key: key.trim().to_owned(),
            http,
            path,
            usage: Mutex::new(usage),
            cache: Mutex::new(HashMap::new()),
            mode: RwLock::new(mode),
            monthly,
            daily,
            min_results: std::env::var("MOJEEK_MIN_RESULTS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(5),
            lang: std::env::var("MOJEEK_LANG").unwrap_or_else(|_| "PT".into()),
            region: std::env::var("MOJEEK_REGION").unwrap_or_else(|_| "BR".into()),
            // só para testes: um servidor que imita a API
            api_url: std::env::var("MOJEEK_API_URL").unwrap_or_else(|_| API_URL.into()),
        }))
    }

    pub fn mode(&self) -> Mode {
        *self.mode.read().unwrap()
    }

    pub fn set_mode(&self, m: Mode) {
        *self.mode.write().unwrap() = m;
        self.save();
        info!(modo = ?m, "modo do Mojeek alterado no admin");
    }

    fn save(&self) {
        let Some(p) = &self.path else { return };
        let body = serde_json::json!({ "mode": self.mode(), "usage": self.usage() });
        if let Ok(b) = serde_json::to_vec_pretty(&body) {
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(tmp, p);
            }
        }
    }

    /// Contagem do mês e do dia, já zerada se o mês ou o dia virou.
    pub fn usage(&self) -> Usage {
        let mut u = self.usage.lock().unwrap();
        roll(&mut u);
        u.clone()
    }

    pub fn status(&self) -> serde_json::Value {
        let u = self.usage();
        serde_json::json!({
            "configured": true,
            "mode": self.mode(),
            "monthly_limit": self.monthly,
            "daily_limit": self.daily,
            "min_results": self.min_results,
            "used_month": u.used_month,
            "used_day": u.used_day,
            "day_blocked": u.day_blocked,
            "last_error": u.last_error,
            "last_error_at": u.last_error_at,
            "last_ok_at": u.last_ok_at,
        })
    }

    /// Ainda há orçamento? (não consome)
    pub fn has_budget(&self) -> bool {
        let u = self.usage();
        !u.day_blocked && u.used_month < self.monthly && u.used_day < self.daily
    }

    /// Resultados do Mojeek (cache de 1 hora). `start` começa em 1.
    pub async fn search(&self, q: &str, start: usize, count: usize) -> Result<Arc<Vec<MHit>>> {
        let q = q.trim();
        if q.is_empty() {
            return Ok(Arc::new(vec![]));
        }
        let key = format!("{}\u{0}{start}\u{0}{count}", q.to_lowercase());
        {
            let mut c = self.cache.lock().unwrap();
            if let Some((at, v)) = c.get(&key) {
                if at.elapsed() < CACHE_TTL {
                    return Ok(v.clone());
                }
            }
            c.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
        }
        // reserva a requisição antes de fazer (duas buscas ao mesmo tempo não estouram o limite)
        {
            let mut u = self.usage.lock().unwrap();
            roll(&mut u);
            if u.day_blocked || u.used_month >= self.monthly || u.used_day >= self.daily {
                bail!("orçamento do Mojeek esgotado");
            }
            u.used_month += 1;
            u.used_day += 1;
        }
        let res = self.fetch(q, start, count).await;
        {
            let mut u = self.usage.lock().unwrap();
            let now = chrono::Utc::now().to_rfc3339();
            match &res {
                Ok(_) => u.last_ok_at = Some(now),
                Err(e) => {
                    let msg = format!("{e:#}");
                    if msg.to_lowercase().contains("limit") {
                        u.day_blocked = true;
                    }
                    u.last_error = Some(msg);
                    u.last_error_at = Some(now);
                }
            }
        }
        self.save();
        let hits = Arc::new(res?);
        let mut c = self.cache.lock().unwrap();
        if c.len() >= CACHE_MAX {
            c.clear();
        }
        c.insert(key, (Instant::now(), hits.clone()));
        Ok(hits)
    }

    async fn fetch(&self, q: &str, start: usize, count: usize) -> Result<Vec<MHit>> {
        let t = count.clamp(1, 20).to_string();
        let s = start.max(1).to_string();
        let resp = self
            .http
            .get(&self.api_url)
            .query(&[
                ("q", q),
                ("api_key", self.key.as_str()),
                ("fmt", "json"),
                ("s", s.as_str()),
                ("t", t.as_str()),
                ("lb", self.lang.as_str()),
                ("lbb", "100"),
                ("rb", self.region.as_str()),
                ("rbb", "10"),
                ("dlen", "220"),
            ])
            .send()
            .await
            .context("Mojeek não respondeu")?;
        let http_status = resp.status();
        let text = resp.text().await.context("lendo resposta do Mojeek")?;
        let env: Envelope = serde_json::from_str(&text).with_context(|| {
            format!(
                "resposta inesperada do Mojeek (HTTP {http_status}): {}",
                text.chars().take(160).collect::<String>()
            )
        })?;
        if env.response.status != "OK" {
            // a chave nunca vai para o log: só a mensagem do Mojeek
            warn!(status = %env.response.status, "Mojeek recusou a busca");
            bail!("{}", env.response.status);
        }
        Ok(env
            .response
            .results
            .into_iter()
            .filter(|r| r.url.starts_with("http"))
            .map(|r| MHit {
                url: r.url,
                title: r.title,
                desc: r.desc,
                published: r.pdate.filter(|d| *d > 0),
            })
            .collect())
    }
}

fn roll(u: &mut Usage) {
    let (month, day) = today();
    if u.month != month {
        u.month = month;
        u.used_month = 0;
    }
    if u.day != day {
        u.day = day;
        u.used_day = 0;
        u.day_blocked = false;
    }
}

/// Chave para tirar repetidos entre as duas fontes: host sem www + caminho sem barra final.
pub fn dedupe_key(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(u) => format!(
            "{}{}",
            u.host_str().unwrap_or_default().trim_start_matches("www."),
            u.path().trim_end_matches('/')
        )
        .to_lowercase(),
        Err(_) => url.to_lowercase(),
    }
}

/// Texto do Mojeek em HTML escapado, com as palavras da busca em <b> (como os trechos do Kobbo).
pub fn highlight(text: &str, words: &[String]) -> String {
    let escaped = crate::index::html_escape(text);
    let words: Vec<String> = words
        .iter()
        .map(|w| crate::index::html_escape(&w.to_lowercase()))
        .filter(|w| w.chars().count() >= 3)
        .collect();
    if words.is_empty() {
        return escaped;
    }
    let mut out = String::with_capacity(escaped.len() + 16);
    let mut token = String::new();
    let flush = |token: &mut String, out: &mut String| {
        if token.is_empty() {
            return;
        }
        let lw = token.to_lowercase();
        if words
            .iter()
            .any(|w| lw == *w || (lw.starts_with(w.as_str()) && lw.len() <= w.len() + 2))
        {
            out.push_str("<b>");
            out.push_str(token);
            out.push_str("</b>");
        } else {
            out.push_str(token);
        }
        token.clear();
    };
    for c in escaped.chars() {
        if c.is_alphanumeric() {
            token.push(c);
        } else {
            flush(&mut token, &mut out);
            out.push(c);
        }
    }
    flush(&mut token, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_response() {
        let j = r#"{"response":{"status":"OK","head":{"query":"x","start":1,"return":2},
            "results":[{"url":"https://a.com.br/x","title":"A","desc":"um texto","pdate":1700000000,"score":1.2},
                       {"url":"ftp://nao","title":"B","desc":""}]}}"#;
        let e: Envelope = serde_json::from_str(j).unwrap();
        assert_eq!(e.response.status, "OK");
        assert_eq!(e.response.results.len(), 2);
        let err: Envelope =
            serde_json::from_str(r#"{"response":{"status":"ERROR: Daily Limit Reached"}}"#)
                .unwrap();
        assert!(err.response.results.is_empty());
    }

    #[test]
    fn dedupe_and_highlight() {
        assert_eq!(
            dedupe_key("https://www.a.com.br/x/"),
            dedupe_key("http://a.com.br/x")
        );
        assert_eq!(
            highlight("Receita de bolo <fácil>", &["bolo".into(), "de".into()]),
            "Receita de <b>bolo</b> &lt;fácil&gt;"
        );
    }

    #[test]
    fn modes() {
        assert_eq!(Mode::parse("Blend"), Some(Mode::Blend));
        assert_eq!(Mode::parse("x"), None);
    }

    #[test]
    fn usage_rolls_over() {
        let mut u = Usage {
            month: "2000-01".into(),
            used_month: 999,
            day: "2000-01-01".into(),
            used_day: 30,
            day_blocked: true,
            ..Default::default()
        };
        roll(&mut u);
        assert_eq!((u.used_month, u.used_day, u.day_blocked), (0, 0, false));
    }
}
