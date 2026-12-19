//! Cache de robots.txt (memória + RocksDB), seguindo a RFC 9309:
//! - 2xx: aplica as regras
//! - 4xx: tudo liberado
//! - 5xx / erro de rede: nada liberado por enquanto (tenta de novo depois)

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use texting_robots::Robot;
use tracing::debug;
use url::Url;

use crate::store::{RobotsRecord, Store, now_ms};

const TTL_OK_MS: u64 = 24 * 3600 * 1000;
const TTL_ERROR_MS: u64 = 3600 * 1000;
const MAX_ROBOTS_BYTES: usize = 512 * 1024;

pub enum Rules {
    AllowAll,
    DenyAll,
    Parsed(Robot),
}

pub struct HostRobots {
    rules: Rules,
    expires_at_ms: u64,
}

impl HostRobots {
    pub fn allowed(&self, url: &Url) -> bool {
        match &self.rules {
            Rules::AllowAll => true,
            Rules::DenyAll => false,
            Rules::Parsed(r) => r.allowed(url.as_str()),
        }
    }

    pub fn crawl_delay(&self) -> Option<Duration> {
        match &self.rules {
            // limita a 60s para um robots.txt exagerado não travar o host
            Rules::Parsed(r) => r.delay.map(|d| Duration::from_secs_f32(d.clamp(0.0, 60.0))),
            _ => None,
        }
    }
}

pub struct RobotsCache {
    agent: String,
    mem: Mutex<HashMap<String, Arc<HostRobots>>>,
}

impl RobotsCache {
    pub fn new(agent: String) -> Self {
        Self {
            agent,
            mem: Mutex::new(HashMap::new()),
        }
    }

    fn build(&self, rec: &RobotsRecord) -> HostRobots {
        let (rules, ttl) = match rec.status {
            200..=299 => match Robot::new(&self.agent, &rec.body) {
                Ok(r) => (Rules::Parsed(r), TTL_OK_MS),
                Err(_) => (Rules::AllowAll, TTL_OK_MS),
            },
            400..=499 => (Rules::AllowAll, TTL_OK_MS),
            _ => (Rules::DenyAll, TTL_ERROR_MS),
        };
        HostRobots {
            rules,
            expires_at_ms: rec.fetched_at_ms + ttl,
        }
    }

    /// Regras do host. Na segunda posição vêm os sitemaps declarados, só quando o
    /// robots.txt acabou de ser baixado (para não reprocessar a cada página).
    pub async fn get(
        &self,
        client: &reqwest::Client,
        store: &Store,
        url: &Url,
    ) -> (Arc<HostRobots>, Vec<String>) {
        let origin = url.origin().ascii_serialization();
        let now = now_ms();

        if let Some(h) = self.mem.lock().unwrap().get(&origin) {
            if h.expires_at_ms > now {
                return (h.clone(), vec![]);
            }
        }

        if let Ok(Some(rec)) = store.get_robots(&origin) {
            let h = self.build(&rec);
            if h.expires_at_ms > now {
                let h = Arc::new(h);
                self.mem.lock().unwrap().insert(origin, h.clone());
                return (h, vec![]);
            }
        }

        let rec = fetch_robots(client, &origin).await;
        debug!(origin, status = rec.status, "robots.txt");
        let _ = store.put_robots(&origin, &rec);
        let h = Arc::new(self.build(&rec));
        let sitemaps = match &h.rules {
            Rules::Parsed(r) => r.sitemaps.clone(),
            _ => vec![],
        };
        self.mem.lock().unwrap().insert(origin, h.clone());
        (h, sitemaps)
    }
}

async fn fetch_robots(client: &reqwest::Client, origin: &str) -> RobotsRecord {
    let fetched_at_ms = now_ms();
    let resp = match client.get(format!("{origin}/robots.txt")).send().await {
        Ok(r) => r,
        Err(_) => {
            return RobotsRecord {
                fetched_at_ms,
                status: 599,
                body: vec![],
            };
        }
    };
    let status = resp.status().as_u16();
    let mut body = resp.bytes().await.map(|b| b.to_vec()).unwrap_or_default();
    body.truncate(MAX_ROBOTS_BYTES);
    RobotsRecord {
        fetched_at_ms,
        status,
        body,
    }
}
