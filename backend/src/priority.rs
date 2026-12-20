//! Prioridade de cada URL na fronteira do crawler (faixas 1 a 7; a 0 é das URLs com horário
//! já reservado na agenda do host).
//!
//! Com fila grande, a ordem de chegada gastava o tempo do crawler com paginações, tags e
//! páginas de sites estrangeiros enquanto páginas boas de sites brasileiros esperavam. A nota
//! junta o que se sabe quando o link é descoberto:
//! - profundidade (perto da semente vale mais);
//! - a página de onde veio o link (qualidade e idioma);
//! - o site de destino (HostRank, domínio .br);
//! - o formato da URL (curta e limpa vale mais; listagem, busca e filtro valem menos).

use url::Url;

/// Faixa de quem foi pedido à mão (sementes, admin): a mais alta depois da 0.
pub const TOP: u8 = 1;
const LOWEST: u8 = 7;

/// O que se sabe da página de onde o link saiu.
#[derive(Debug, Clone, Copy, Default)]
pub struct Source {
    /// nota de qualidade (0 a 1) da página de origem
    pub quality: Option<f32>,
    /// a página de origem está em português
    pub home_lang: Option<bool>,
}

/// Faixa para URLs sem contexto (conversão da fila antiga).
pub fn bucket_for_depth(depth: u8) -> u8 {
    match depth {
        0 => 1,
        1 => 2,
        2 => 3,
        3 => 4,
        _ => 5,
    }
}

fn to_bucket(score: f32) -> u8 {
    let s = score.clamp(0.0, 1.0);
    (TOP as f32 + ((1.0 - s) * (LOWEST - TOP) as f32).round()) as u8
}

/// Partes de caminho e parâmetros que costumam ser listagem, busca, filtro ou variação da
/// mesma página.
const LISTING_SEGMENTS: &[&str] = &[
    "tag",
    "tags",
    "categoria",
    "categorias",
    "category",
    "categories",
    "author",
    "autor",
    "search",
    "busca",
    "pesquisa",
    "feed",
    "rss",
    "amp",
    "print",
    "imprimir",
    "calendar",
    "calendario",
    "login",
    "cadastro",
    "wp-json",
    "wp-login.php",
    "cart",
    "carrinho",
    "checkout",
    "compare",
    "comparar",
];
const LISTING_PARAMS: &[&str] = &[
    "s",
    "q",
    "query",
    "busca",
    "search",
    "sort",
    "order",
    "orderby",
    "ordem",
    "filter",
    "filtro",
    "replytocom",
    "share",
    "print",
    "utm_source",
    "sessionid",
    "sid",
    "view",
    "limit",
    "offset",
    "price",
    "preco",
    "color",
    "cor",
    "size",
    "tamanho",
];

/// Quanto o formato da URL tira ou soma.
fn url_shape(u: &Url) -> f32 {
    let mut s = 0.0;
    let path = u.path();
    let segs: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if segs.is_empty() {
        s += 0.15; // página inicial de um site
    }
    if segs.len() > 5 {
        s -= 0.1;
    }
    if path.len() > 120 {
        s -= 0.1;
    }
    let lower = path.to_ascii_lowercase();
    if lower.split('/').any(|p| LISTING_SEGMENTS.contains(&p)) {
        s -= 0.25;
    }
    // paginação: /page/7, /pagina/7, ?page=7 (as primeiras páginas ainda trazem links novos)
    let page_num = |name: &str| -> Option<u32> {
        let i = segs.iter().position(|p| p.eq_ignore_ascii_case(name))?;
        segs.get(i + 1)?.parse().ok()
    };
    let mut page = page_num("page").or_else(|| page_num("pagina"));
    let params: Vec<(String, String)> = u
        .query_pairs()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.into_owned()))
        .collect();
    for (k, v) in &params {
        if matches!(k.as_str(), "page" | "pagina" | "p" | "pg") {
            page = page.or(v.parse().ok());
        }
    }
    if let Some(n) = page {
        s -= if n > 5 { 0.3 } else { 0.1 };
    }
    match params.len() {
        0 => {}
        1..=2 => s -= 0.08,
        _ => s -= 0.2,
    }
    if params
        .iter()
        .any(|(k, _)| LISTING_PARAMS.contains(&k.as_str()))
    {
        s -= 0.2;
    }
    s
}

/// Faixa de um link descoberto numa página.
/// `host_boost`: bônus de HostRank do site de destino (1,0 = sem bônus; `None` = site ainda
/// sem rank, provavelmente novo).
pub fn bucket(url: &Url, depth: u8, src: Source, host_boost: Option<f32>) -> u8 {
    // base baixa: só um link bom em todos os quesitos chega à faixa mais alta
    let mut s = 0.3;
    s += match depth {
        0 => 0.3,
        1 => 0.2,
        2 => 0.1,
        3 => 0.0,
        d => -0.08 * (d - 3) as f32,
    };
    if let Some(q) = src.quality {
        s += (q - 0.7) * 0.3;
    }
    match src.home_lang {
        Some(true) => s += 0.08,
        Some(false) => s -= 0.15,
        None => {}
    }
    let host = url.host_str().unwrap_or_default();
    if host.ends_with(".br") {
        s += 0.1;
    }
    s += match host_boost {
        Some(b) => ((b - 1.0) * 0.4).clamp(0.0, 0.15),
        // site que o HostRank ainda não conhece: um empurrão leve para descobrir sites novos
        None => 0.04,
    };
    s += url_shape(url);
    to_bucket(s)
}

/// Faixa de um recrawl: páginas boas e que mudam com frequência voltam antes das outras.
pub fn recrawl_bucket(quality: Option<f32>, indexed: bool, recrawl_secs: u64) -> u8 {
    if !indexed {
        return 6;
    }
    let mut s = 0.45 + (quality.unwrap_or(0.7) - 0.7) * 0.6;
    if recrawl_secs <= 6 * 3600 {
        s += 0.2;
    } else if recrawl_secs <= 2 * 86_400 {
        s += 0.1;
    }
    to_bucket(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }
    const PT: Source = Source {
        quality: Some(0.95),
        home_lang: Some(true),
    };

    #[test]
    fn good_links_beat_listings_and_foreign() {
        let artigo = bucket(
            &u("https://g1.globo.com.br/economia/noticia.ghtml"),
            1,
            PT,
            Some(1.2),
        );
        let home = bucket(&u("https://novosite.com.br/"), 1, PT, None);
        let tag = bucket(
            &u("https://g1.globo.com.br/tag/economia/"),
            1,
            PT,
            Some(1.2),
        );
        let pag = bucket(&u("https://blog.com.br/page/42/"), 2, PT, None);
        let filtro = bucket(
            &u("https://loja.com.br/tenis?cor=azul&tamanho=40&sort=preco"),
            2,
            PT,
            None,
        );
        let fora = bucket(
            &u("https://example.com/some/article"),
            2,
            Source {
                quality: Some(0.9),
                home_lang: Some(false),
            },
            None,
        );
        assert!(artigo <= 2, "artigo {artigo}");
        assert!(home <= 2, "home {home}");
        assert!(tag > artigo, "tag {tag} artigo {artigo}");
        assert!(pag >= 5, "paginação {pag}");
        assert!(filtro >= 5, "filtro {filtro}");
        assert!(fora > artigo + 1, "estrangeiro {fora}");
        for b in [artigo, home, tag, pag, filtro, fora] {
            assert!((TOP..=LOWEST).contains(&b));
        }
    }

    #[test]
    fn depth_and_quality_matter() {
        let url = u("https://site.com.br/post/um-texto");
        let raso = bucket(&url, 1, PT, None);
        let fundo = bucket(&url, 7, PT, None);
        assert!(fundo > raso);
        let ruim = bucket(
            &url,
            1,
            Source {
                quality: Some(0.1),
                home_lang: Some(true),
            },
            None,
        );
        assert!(ruim > raso);
    }

    #[test]
    fn recrawl() {
        assert!(
            recrawl_bucket(Some(1.0), true, 3600) < recrawl_bucket(Some(0.5), true, 30 * 86_400)
        );
        assert_eq!(recrawl_bucket(None, false, 3600), 6);
    }
}
