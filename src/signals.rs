//! Sinais de uso vindos do ClickHouse (`search_log` e `click_log`):
//! - buscas populares → autocomplete de frases inteiras
//! - cliques por URL e por (busca, URL) → reforço no ranking
//!
//! Recalculado periodicamente; sem ClickHouse fica vazio e não interfere em nada.

use std::collections::HashMap;
use std::sync::{Mutex, RwLock};

use crate::clickhouse::ClickHouse;

/// Normalização das buscas para agrupar: minúsculas e espaços simples.
pub fn norm_query(q: &str) -> String {
    q.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[derive(Default)]
struct Tables {
    /// (normalizada, exibida, contagem) ordenado pela normalizada
    popular: Vec<(String, String, u32)>,
    url_clicks: HashMap<String, u32>,
    query_url_clicks: HashMap<(String, String), u32>,
}

#[derive(Default)]
pub struct Signals {
    t: RwLock<Tables>,
    /// buscas deste processo com resultado (para o autocomplete funcionar antes do 1º refresh)
    local: Mutex<HashMap<String, (String, u32)>>,
}

impl Signals {
    pub fn record_local(&self, query: &str, results: usize) {
        if results == 0 || query.chars().count() < 3 || query.len() > 120 {
            return;
        }
        let n = norm_query(query);
        let mut l = self.local.lock().unwrap();
        if l.len() > 50_000 {
            l.retain(|_, (_, c)| *c > 1);
        }
        let e = l.entry(n).or_insert_with(|| (query.trim().to_owned(), 0));
        e.1 += 1;
    }

    /// Buscas populares que começam com o prefixo (mínimo de 2 ocorrências).
    pub fn suggest(&self, prefix: &str, k: usize) -> Vec<String> {
        let p = norm_query(prefix);
        if p.chars().count() < 2 {
            return vec![];
        }
        let mut found: HashMap<String, (String, u32)> = HashMap::new();
        {
            let t = self.t.read().unwrap();
            let start = t
                .popular
                .partition_point(|(n, _, _)| n.as_str() < p.as_str());
            for (n, shown, c) in t.popular[start..]
                .iter()
                .take_while(|(n, _, _)| n.starts_with(&p))
                .take(5000)
            {
                found.insert(n.clone(), (shown.clone(), *c));
            }
        }
        for (n, (shown, c)) in self.local.lock().unwrap().iter() {
            if n.starts_with(&p) {
                found
                    .entry(n.clone())
                    .and_modify(|e| e.1 += c)
                    .or_insert((shown.clone(), *c));
            }
        }
        let mut v: Vec<(String, u32)> = found
            .into_iter()
            .filter(|(n, (_, c))| *c >= 2 && *n != p)
            .map(|(_, (s, c))| (s, c))
            .collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v.into_iter().take(k).map(|(s, _)| s).collect()
    }

    /// Buscas mais feitas (mínimo de 3 ocorrências), para a página inicial.
    pub fn top(&self, k: usize) -> Vec<String> {
        let mut found: HashMap<String, (String, u32)> = HashMap::new();
        for (n, shown, c) in self.t.read().unwrap().popular.iter() {
            found.insert(n.clone(), (shown.clone(), *c));
        }
        for (n, (shown, c)) in self.local.lock().unwrap().iter() {
            found
                .entry(n.clone())
                .and_modify(|e| e.1 += c)
                .or_insert((shown.clone(), *c));
        }
        let mut v: Vec<(String, u32)> = found.into_values().filter(|(_, c)| *c >= 3).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v.into_iter().take(k).map(|(s, _)| s).collect()
    }

    /// Multiplicador do score por cliques (1.0 = sem sinal).
    pub fn click_boost(&self, norm_q: &str, url: &str) -> f32 {
        let t = self.t.read().unwrap();
        let u = t.url_clicks.get(url).copied().unwrap_or(0) as f32;
        let qu = t
            .query_url_clicks
            .get(&(norm_q.to_owned(), url.to_owned()))
            .copied()
            .unwrap_or(0) as f32;
        (1.0 + 0.08 * u.ln_1p() + 0.35 * qu.ln_1p()).min(3.0)
    }

    /// Recarrega do ClickHouse. Retorna (buscas populares, URLs com clique).
    pub async fn refresh(&self, ch: &ClickHouse) -> anyhow::Result<(usize, usize)> {
        let db = ch.database();
        let popular_rows = ch
            .query_tsv(&format!(
                "SELECT norm, any(query), count() AS c FROM {db}.search_log \
                 WHERE ts > now() - INTERVAL 60 DAY AND results > 0 AND norm != '' \
                 GROUP BY norm HAVING c >= 2 ORDER BY c DESC LIMIT 50000"
            ))
            .await?;
        let url_rows = ch
            .query_tsv(&format!(
                "SELECT url, count() AS c FROM {db}.click_log WHERE ts > now() - INTERVAL 60 DAY \
                 GROUP BY url ORDER BY c DESC LIMIT 300000"
            ))
            .await?;
        let qurl_rows = ch
            .query_tsv(&format!(
                "SELECT norm, url, count() AS c FROM {db}.click_log WHERE ts > now() - INTERVAL 60 DAY \
                 GROUP BY norm, url HAVING c >= 2 ORDER BY c DESC LIMIT 300000"
            ))
            .await?;

        let mut popular: Vec<(String, String, u32)> = popular_rows
            .into_iter()
            .filter_map(|r| {
                Some((
                    r.first()?.clone(),
                    r.get(1)?.clone(),
                    r.get(2)?.parse().ok()?,
                ))
            })
            .collect();
        popular.sort_by(|a, b| a.0.cmp(&b.0));
        let url_clicks: HashMap<String, u32> = url_rows
            .into_iter()
            .filter_map(|r| Some((r.first()?.clone(), r.get(1)?.parse().ok()?)))
            .collect();
        let query_url_clicks: HashMap<(String, String), u32> = qurl_rows
            .into_iter()
            .filter_map(|r| {
                Some((
                    (r.first()?.clone(), r.get(1)?.clone()),
                    r.get(2)?.parse().ok()?,
                ))
            })
            .collect();
        let out = (popular.len(), url_clicks.len());
        *self.t.write().unwrap() = Tables {
            popular,
            url_clicks,
            query_url_clicks,
        };
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_suggestions_and_neutral_boost() {
        let s = Signals::default();
        for _ in 0..3 {
            s.record_local("Vinho Tinto Seco", 10);
        }
        s.record_local("vinho branco", 5); // só 1 vez: não sugere
        s.record_local("vinho rosé", 0); // sem resultado: ignora
        assert_eq!(s.suggest("vinho", 5), vec!["Vinho Tinto Seco"]);
        assert!((s.click_boost("vinho", "https://x") - 1.0).abs() < 1e-6);
    }
}
