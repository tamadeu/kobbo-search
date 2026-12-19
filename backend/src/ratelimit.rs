//! Limite de uso da API pública por IP (balde de fichas por minuto).
//!
//! Cada grupo de rotas tem o seu balde: busca, sugestões e o resto (ficha, imagem,
//! cliques, tela inicial). Quem passa do limite recebe 429 com `Retry-After`.
//! O resumo com IA tem ainda o limite por hora do `AnswerService`.
//!
//! Variáveis (0 desliga o grupo):
//! - `RATE_SEARCH_PER_MIN` (padrão 30)
//! - `RATE_SUGGEST_PER_MIN` (padrão 120)
//! - `RATE_OTHER_PER_MIN` (padrão 300)
//! - `RATE_IP_HEADER`: cabeçalho com o IP do visitante, ex: `cf-connecting-ip` atrás do
//!   Cloudflare. Sem ele (ou quando não vem), usa o último endereço do `X-Forwarded-For`,
//!   que é o que o Traefik viu; os anteriores podem ter sido inventados pelo cliente.

use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Search,
    Suggest,
    Other,
}

impl Group {
    /// Grupo de uma rota, ou `None` para o que não tem limite (admin, healthz, estáticos).
    pub fn of(path: &str) -> Option<Group> {
        match path {
            "/api/search" | "/api/answer" => Some(Group::Search),
            "/api/suggest" => Some(Group::Suggest),
            p if p.starts_with("/api/") => Some(Group::Other),
            _ => None,
        }
    }
}

struct Bucket {
    tokens: f64,
    last: Instant,
}

struct Limit {
    per_min: u32,
    map: Mutex<HashMap<String, Bucket>>,
}

impl Limit {
    fn new(per_min: u32) -> Self {
        Limit {
            per_min,
            map: Mutex::new(HashMap::new()),
        }
    }

    /// Gasta uma ficha; `Err(segundos)` quando o balde está vazio.
    fn take(&self, key: &str, now: Instant) -> Result<(), u64> {
        if self.per_min == 0 {
            return Ok(());
        }
        let cap = self.per_min as f64;
        let rate = cap / 60.0;
        let mut m = self.map.lock().unwrap();
        let b = m.entry(key.to_owned()).or_insert(Bucket {
            tokens: cap,
            last: now,
        });
        let dt = now.saturating_duration_since(b.last).as_secs_f64();
        b.tokens = (b.tokens + dt * rate).min(cap);
        b.last = now;
        if b.tokens >= 1.0 {
            b.tokens -= 1.0;
            Ok(())
        } else {
            Err(((1.0 - b.tokens) / rate).ceil().max(1.0) as u64)
        }
    }

    /// Tira os baldes que já encheram de novo (ninguém usando).
    fn sweep(&self, now: Instant) {
        if self.per_min == 0 {
            return;
        }
        let full_after = Duration::from_secs(61);
        self.map
            .lock()
            .unwrap()
            .retain(|_, b| now.saturating_duration_since(b.last) < full_after);
    }
}

pub struct RateLimiter {
    search: Limit,
    suggest: Limit,
    other: Limit,
    ip_header: Option<String>,
}

fn env_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

impl RateLimiter {
    pub fn new(search: u32, suggest: u32, other: u32, ip_header: Option<String>) -> Self {
        RateLimiter {
            search: Limit::new(search),
            suggest: Limit::new(suggest),
            other: Limit::new(other),
            ip_header: ip_header
                .map(|h| h.trim().to_ascii_lowercase())
                .filter(|h| !h.is_empty()),
        }
    }

    pub fn from_env() -> Arc<Self> {
        let rl = Arc::new(Self::new(
            env_u32("RATE_SEARCH_PER_MIN", 30),
            env_u32("RATE_SUGGEST_PER_MIN", 120),
            env_u32("RATE_OTHER_PER_MIN", 300),
            std::env::var("RATE_IP_HEADER").ok(),
        ));
        let weak = Arc::downgrade(&rl);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(120));
            loop {
                tick.tick().await;
                let Some(rl) = weak.upgrade() else { break };
                let now = Instant::now();
                for l in [&rl.search, &rl.suggest, &rl.other] {
                    l.sweep(now);
                }
            }
        });
        rl
    }

    fn limit(&self, g: Group) -> &Limit {
        match g {
            Group::Search => &self.search,
            Group::Suggest => &self.suggest,
            Group::Other => &self.other,
        }
    }

    /// IP do visitante, agrupando IPv6 por /64 (um cliente costuma ter a faixa toda).
    pub fn client_key(&self, headers: &HeaderMap) -> String {
        key_for(&client_ip_with(headers, self.ip_header.as_deref()))
    }

    pub fn check(&self, g: Group, key: &str) -> Result<(), u64> {
        self.limit(g).take(key, Instant::now())
    }
}

/// IP do visitante para limites e logs (ver o topo do módulo).
pub fn client_ip(headers: &HeaderMap) -> String {
    let h = std::env::var("RATE_IP_HEADER").ok();
    client_ip_with(
        headers,
        h.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    )
}

fn client_ip_with(headers: &HeaderMap, ip_header: Option<&str>) -> String {
    let get = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    ip_header
        .and_then(get)
        .map(|v| v.split(',').next().unwrap_or(v))
        .or_else(|| get("x-forwarded-for").and_then(|v| v.rsplit(',').next()))
        .or_else(|| get("x-real-ip"))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "local".into())
}

fn key_for(ip: &str) -> String {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) => {
            let s = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
        Ok(IpAddr::V4(v4)) => v4.to_string(),
        Err(_) => ip.chars().take(64).collect(),
    }
}

/// Middleware: aplica o limite do grupo da rota.
pub async fn middleware(State(rl): State<Arc<RateLimiter>>, req: Request, next: Next) -> Response {
    let Some(g) = Group::of(req.uri().path()) else {
        return next.run(req).await;
    };
    let key = rl.client_key(req.headers());
    match rl.check(g, &key) {
        Ok(()) => next.run(req).await,
        Err(wait) => (
            StatusCode::TOO_MANY_REQUESTS,
            [
                (header::RETRY_AFTER, wait.to_string()),
                (header::CACHE_CONTROL, "no-store".to_owned()),
            ],
            axum::Json(serde_json::json!({
                "error": "muitas requisições, tente de novo em instantes",
                "retry_after": wait
            })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn hdrs(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn groups_by_route() {
        assert_eq!(Group::of("/api/search"), Some(Group::Search));
        assert_eq!(Group::of("/api/answer"), Some(Group::Search));
        assert_eq!(Group::of("/api/suggest"), Some(Group::Suggest));
        assert_eq!(Group::of("/api/entity/image/Q1"), Some(Group::Other));
        assert_eq!(Group::of("/admin/api/stats"), None);
        assert_eq!(Group::of("/healthz"), None);
        assert_eq!(Group::of("/"), None);
    }

    #[test]
    fn bucket_empties_and_refills() {
        let l = Limit::new(3);
        let t0 = Instant::now();
        for _ in 0..3 {
            assert!(l.take("a", t0).is_ok());
        }
        let wait = l.take("a", t0).unwrap_err();
        assert_eq!(wait, 20); // 3 por minuto: uma ficha a cada 20 s
        assert!(l.take("b", t0).is_ok(), "cada IP tem o seu balde");
        assert!(l.take("a", t0 + Duration::from_secs(20)).is_ok());
        l.sweep(t0 + Duration::from_secs(200));
        assert!(l.map.lock().unwrap().is_empty());
    }

    #[test]
    fn zero_disables() {
        let l = Limit::new(0);
        let t0 = Instant::now();
        for _ in 0..1000 {
            assert!(l.take("a", t0).is_ok());
        }
    }

    #[test]
    fn client_ip_uses_last_forwarded_hop() {
        // o cliente mandou um XFF falso; o Traefik acrescentou o IP real no fim
        let h = hdrs(&[("x-forwarded-for", "1.2.3.4, 200.10.20.30")]);
        assert_eq!(client_ip_with(&h, None), "200.10.20.30");
        let h = hdrs(&[
            ("x-forwarded-for", "172.18.0.5"),
            ("cf-connecting-ip", "200.1.1.1"),
        ]);
        assert_eq!(client_ip_with(&h, Some("cf-connecting-ip")), "200.1.1.1");
        // cabeçalho configurado ausente (chamada interna do frontend): cai no XFF
        let h = hdrs(&[("x-forwarded-for", "200.2.2.2")]);
        assert_eq!(client_ip_with(&h, Some("cf-connecting-ip")), "200.2.2.2");
        assert_eq!(client_ip_with(&HeaderMap::new(), None), "local");
    }

    #[test]
    fn ipv6_grouped_by_64() {
        assert_eq!(
            key_for("2804:14c:5b:8000:aaaa:bbbb:cccc:dddd"),
            key_for("2804:14c:5b:8000:1:2:3:4")
        );
        assert_eq!(key_for("200.10.20.30"), "200.10.20.30");
    }
}
