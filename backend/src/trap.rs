//! Armadilhas de URL e limite por site.
//!
//! Alguns sites geram URLs sem fim: calendários que avançam mês a mês para sempre, caminhos
//! que se repetem (`/a/b/a/b/a/b`), filtros que se combinam (`?cor=…&tamanho=…&ordem=…`) e
//! DNS curinga que responde a qualquer subdomínio. Sem limite, um único site desses ocupa a
//! fila inteira. Aqui ficam:
//! - `trap_reason`: regras sobre a própria URL (sem estado);
//! - `Limits`: limites com contagem (URLs por site, variações de parâmetros do mesmo caminho,
//!   subdomínios por domínio), aplicados pela fronteira (`Store::enqueue_checked`).

use std::sync::atomic::{AtomicU64, Ordering};
use url::Url;

pub static TRAPS: AtomicU64 = AtomicU64::new(0);
pub static OVER_HOST_BUDGET: AtomicU64 = AtomicU64::new(0);
pub static OVER_QUERY_VARIANTS: AtomicU64 = AtomicU64::new(0);
pub static OVER_SUBDOMAINS: AtomicU64 = AtomicU64::new(0);

/// Limites com contagem. 0 desliga cada um.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// URLs que um site sem HostRank pode pôr na fila; sites com rank ganham mais
    pub host_budget: u64,
    /// variações de parâmetros (`?…`) do mesmo caminho num site
    pub query_variants: u32,
    /// subdomínios diferentes de um mesmo domínio
    pub subdomains: u32,
}

impl Limits {
    /// Orçamento de um site: cresce com o HostRank (norma 0 = desconhecido; ~1 = média).
    pub fn budget_for(&self, rank_norm: f32) -> u64 {
        if self.host_budget == 0 {
            return 0;
        }
        let k = 1.0 + 2.0 * (1.0 + rank_norm.max(0.0)).ln();
        (self.host_budget as f64 * k as f64) as u64
    }
}

/// Por que uma URL foi recusada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    Trap(&'static str),
    HostBudget,
    QueryVariants,
    Subdomains,
}

impl Reject {
    pub fn count(self) {
        let c = match self {
            Reject::Trap(_) => &TRAPS,
            Reject::HostBudget => &OVER_HOST_BUDGET,
            Reject::QueryVariants => &OVER_QUERY_VARIANTS,
            Reject::Subdomains => &OVER_SUBDOMAINS,
        };
        c.fetch_add(1, Ordering::Relaxed);
    }
}

const MAX_SEGMENTS: usize = 12;
const MAX_PARAMS: usize = 6;
const MAX_PARAM_VALUE: usize = 200;
/// Parâmetros de data comuns em calendários.
const DATE_PARAMS: &[&str] = &[
    "date",
    "data",
    "day",
    "dia",
    "month",
    "mes",
    "mês",
    "year",
    "ano",
    "ical",
    "tribe-bar-date",
    "eventdate",
    "start",
    "end",
    "from",
    "to",
    "de",
    "ate",
    "até",
];

fn current_year() -> i32 {
    use chrono::Datelike;
    chrono::Utc::now().year()
}

/// Anos (1900–2199) num valor de data: `2031`, `2031-05`, `203105` ou `20310501`.
fn years(s: &str) -> impl Iterator<Item = i32> + '_ {
    s.split(|c: char| !c.is_ascii_digit())
        .filter(|t| {
            let num = |a: usize, b: usize| t[a..b].parse::<u32>().unwrap_or(0);
            match t.len() {
                4 => true,
                6 => (1..=12).contains(&num(4, 6)),
                8 => (1..=12).contains(&num(4, 6)) && (1..=31).contains(&num(6, 8)),
                _ => false,
            }
        })
        .filter_map(|t| t[..4].parse::<i32>().ok())
        .filter(|y| (1900..2200).contains(y))
}

/// Segmento de caminho que é data no futuro: `/2031/05`, `/2031-05`, `/2031-05-01`.
fn future_date_segment(segs: &[&str], max_year: i32) -> bool {
    let is_digits = |s: &str, n: std::ops::RangeInclusive<usize>| {
        n.contains(&s.len()) && s.chars().all(|c| c.is_ascii_digit())
    };
    segs.iter().enumerate().any(|(i, s)| {
        let year = |t: &str| {
            t.parse::<i32>()
                .ok()
                .filter(|y| (1900..2200).contains(y) && *y > max_year)
        };
        if is_digits(s, 4..=4) {
            // ano sozinho só conta seguido de mês (senão pode ser código de produto)
            return year(s).is_some() && segs.get(i + 1).is_some_and(|m| is_digits(m, 1..=2));
        }
        let parts: Vec<&str> = s.split('-').collect();
        (parts.len() == 2 || parts.len() == 3)
            && is_digits(parts[0], 4..=4)
            && parts[1..].iter().all(|p| is_digits(p, 1..=2))
            && year(parts[0]).is_some()
    })
}

/// Regra da própria URL que a torna armadilha, se houver.
pub fn trap_reason(u: &Url) -> Option<&'static str> {
    let segs: Vec<&str> = u.path().split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() > MAX_SEGMENTS {
        return Some("caminho fundo demais");
    }
    // o mesmo trecho de caminho repetido em sequência: /a/a/a, /a/b/a/b, /a/b/c/a/b/c
    for k in 1..=3 {
        if segs.len() >= 2 * k {
            for i in 0..=segs.len() - 2 * k {
                let repeated = segs[i..i + k] == segs[i + k..i + 2 * k];
                // /2024/01/01 e /page/1/1 não contam: só repetição com letras
                let has_alpha = segs[i..i + k]
                    .iter()
                    .any(|s| s.chars().any(|c| c.is_alphabetic()));
                if repeated && has_alpha && (k > 1 || segs.len() > 2) {
                    return Some("caminho que se repete");
                }
            }
        }
    }
    // o mesmo segmento muitas vezes, mesmo sem ser seguido
    for s in &segs {
        if s.chars().any(|c| c.is_alphabetic()) && segs.iter().filter(|x| *x == s).count() >= 3 {
            return Some("caminho que se repete");
        }
    }
    let max_year = current_year() + 1;
    // calendário que avança para o futuro: /eventos/2031/05/ ou ?month=2031-05
    if future_date_segment(&segs, max_year) {
        return Some("data no futuro (calendário)");
    }
    let params: Vec<(String, String)> = u
        .query_pairs()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.into_owned()))
        .collect();
    if params.len() > MAX_PARAMS {
        return Some("parâmetros demais");
    }
    for (k, v) in &params {
        if v.len() > MAX_PARAM_VALUE {
            return Some("parâmetro longo demais");
        }
        if DATE_PARAMS.contains(&k.as_str()) && years(v).any(|y| y > max_year) {
            return Some("data no futuro (calendário)");
        }
    }
    None
}

/// Domínio registrável aproximado: `g1.globo.com` → `globo.com`;
/// `www.gov.sp.gov.br` → `sp.gov.br`; `loja.exemplo.com.br` → `exemplo.com.br`.
pub fn domain_of(host: &str) -> &str {
    const SECOND_LEVEL: &[&str] = &[
        "com", "net", "org", "gov", "edu", "art", "blog", "eco", "app", "dev", "tv", "jus", "leg",
        "mil", "inf", "ind", "adv", "med", "eng", "nom", "co", "ac",
    ];
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() <= 2 || host.parse::<std::net::IpAddr>().is_ok() {
        return host;
    }
    let n = labels.len();
    // TLD de país com segundo nível (com.br, gov.br, co.uk…) → três rótulos
    let keep = if labels[n - 1].len() == 2 && SECOND_LEVEL.contains(&labels[n - 2]) {
        3
    } else {
        2
    };
    if n <= keep {
        return host;
    }
    let skip: usize = labels[..n - keep].iter().map(|l| l.len() + 1).sum();
    &host[skip..]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: &str) -> Option<&'static str> {
        trap_reason(&Url::parse(s).unwrap())
    }

    #[test]
    fn normal_urls_pass() {
        for ok in [
            "https://g1.globo.com/economia/noticia/2024/05/13/texto.ghtml",
            "https://www.gov.br/receitafederal/pt-br/assuntos",
            "https://blog.com.br/2019/01/01/",
            "https://loja.com.br/tenis?cor=azul",
            "https://site.com.br/page/2/",
            "https://site.com.br/a/b/c/d/e/f",
            "https://site.com.br/produto/123/123",
            "https://site.com.br/eventos/?mes=2026-01",
            "https://loja.com.br/produto/210055",
            "https://loja.com.br/p/2300/azul",
        ] {
            assert_eq!(r(ok), None, "{ok}");
        }
    }

    #[test]
    fn traps_are_caught() {
        let y = current_year() + 5;
        assert_eq!(
            r("https://s.com.br/a/b/a/b/x"),
            Some("caminho que se repete")
        );
        assert_eq!(
            r("https://s.com.br/cat/cat/cat"),
            Some("caminho que se repete")
        );
        assert_eq!(
            r("https://s.com.br/x/en/y/en/z/en"),
            Some("caminho que se repete")
        );
        assert_eq!(
            r(&format!("https://s.com.br/eventos/{y}/05/")),
            Some("data no futuro (calendário)")
        );
        assert_eq!(
            r(&format!("https://s.com.br/agenda?month={y}-05")),
            Some("data no futuro (calendário)")
        );
        assert_eq!(
            r(&format!("https://s.com.br/agenda?tribe-bar-date={y}0501")),
            Some("data no futuro (calendário)")
        );
        assert_eq!(
            r("https://s.com.br/l?a=1&b=2&c=3&d=4&e=5&f=6&g=7"),
            Some("parâmetros demais")
        );
        let deep = "/x".repeat(13);
        assert_eq!(
            r(&format!("https://s.com.br{deep}")),
            Some("caminho fundo demais")
        );
    }

    #[test]
    fn domains() {
        assert_eq!(domain_of("g1.globo.com"), "globo.com");
        assert_eq!(domain_of("loja.exemplo.com.br"), "exemplo.com.br");
        assert_eq!(domain_of("exemplo.com.br"), "exemplo.com.br");
        assert_eq!(domain_of("www.receita.fazenda.gov.br"), "fazenda.gov.br");
        assert_eq!(domain_of("a.b.example.co.uk"), "example.co.uk");
        assert_eq!(domain_of("localhost"), "localhost");
        assert_eq!(domain_of("127.0.0.1"), "127.0.0.1");
    }

    #[test]
    fn budget_grows_with_rank() {
        let l = Limits {
            host_budget: 20_000,
            query_variants: 100,
            subdomains: 300,
        };
        assert_eq!(l.budget_for(0.0), 20_000);
        assert!(l.budget_for(10.0) > 100_000);
        let off = Limits {
            host_budget: 0,
            query_variants: 0,
            subdomains: 0,
        };
        assert_eq!(off.budget_for(50.0), 0);
    }
}
