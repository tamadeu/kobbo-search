//! Extração de título, texto e links de um HTML.

use scraper::{ElementRef, Html, Node, Selector};
use std::sync::LazyLock;
use url::Url;

use crate::urlnorm;

static SEL_TITLE: LazyLock<Selector> = LazyLock::new(|| Selector::parse("title").unwrap());
static SEL_META: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("meta[name][content]").unwrap());
static SEL_A: LazyLock<Selector> = LazyLock::new(|| Selector::parse("a[href]").unwrap());
static SEL_BASE: LazyLock<Selector> = LazyLock::new(|| Selector::parse("base[href]").unwrap());
static SEL_CANONICAL: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("link[rel=canonical][href]").unwrap());
static SEL_HTML: LazyLock<Selector> = LazyLock::new(|| Selector::parse("html").unwrap());
static SEL_BODY: LazyLock<Selector> = LazyLock::new(|| Selector::parse("body").unwrap());

const SKIP_TAGS: &[&str] = &[
    "script", "style", "noscript", "template", "svg", "iframe", "head",
    // menu de navegação: repete em todas as páginas e só polui o texto e os snippets
    "nav",
];
/// Classes de elementos que só existem para leitores de tela ("Pular para o conteúdo").
const SKIP_CLASSES: &[&str] = &[
    "skip-link",
    "skip-to-content",
    "screen-reader-text",
    "sr-only",
    "visually-hidden",
];
/// Texto até este tamanho pode ser página de erro servida com status 200 (soft 404).
const SOFT_ERROR_MAX_CHARS: usize = 1_500;
const SOFT_ERROR_PHRASES: &[&str] = &[
    "pagina nao encontrada",
    "page not found",
    "404 not found",
    "erro 404",
    "error 404",
    "encontramos um erro",
    "erro ao processar",
    "ocorreu um erro",
    "an error occurred",
    "internal server error",
    "acesso negado",
    "access denied",
    "403 forbidden",
];
const BLOCK_TAGS: &[&str] = &[
    "p",
    "div",
    "br",
    "li",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "tr",
    "section",
    "article",
    "header",
    "footer",
    "nav",
    "blockquote",
    "pre",
    "td",
    "th",
    "dd",
    "dt",
];
const INLINE_TAGS: &[&str] = &[
    "b", "i", "em", "strong", "u", "span", "small", "mark", "sub", "sup", "abbr", "code",
];
const MAX_TEXT_CHARS: usize = 200_000;
const MAX_LINKS: usize = 1_000;

#[derive(Debug, Default)]
pub struct ParsedPage {
    pub title: Option<String>,
    pub description: Option<String>,
    pub lang: Option<String>,
    pub text: String,
    pub links: Vec<Url>,
    pub canonical: Option<Url>,
    pub noindex: bool,
    pub nofollow: bool,
    /// Página de erro servida com status 2xx (não deve ser indexada)
    pub soft_error: bool,
}

fn clean(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn parse_html(page_url: &Url, html: &str) -> ParsedPage {
    let doc = Html::parse_document(html);
    let mut out = ParsedPage::default();

    out.title = doc
        .select(&SEL_TITLE)
        .next()
        .map(|t| clean(&strip_bot_signature(&t.text().collect::<String>())))
        .filter(|t| !t.is_empty());

    out.lang = doc
        .select(&SEL_HTML)
        .next()
        .and_then(|h| h.value().attr("lang"))
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| !l.is_empty());

    for meta in doc.select(&SEL_META) {
        let name = meta
            .value()
            .attr("name")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let content = meta.value().attr("content").unwrap_or_default();
        match name.as_str() {
            "description" => {
                out.description =
                    Some(clean(&strip_bot_signature(content))).filter(|d| !d.is_empty())
            }
            "robots" | "kobbobot" => {
                let c = content.to_ascii_lowercase();
                out.noindex |= c.contains("noindex") || c.contains("none");
                out.nofollow |= c.contains("nofollow") || c.contains("none");
            }
            _ => {}
        }
    }

    let base = doc
        .select(&SEL_BASE)
        .next()
        .and_then(|b| b.value().attr("href"))
        .and_then(|h| page_url.join(h).ok())
        .unwrap_or_else(|| page_url.clone());

    out.canonical = doc
        .select(&SEL_CANONICAL)
        .next()
        .and_then(|l| l.value().attr("href"))
        .and_then(|h| urlnorm::resolve(&base, h));

    if !out.nofollow {
        let mut seen = std::collections::HashSet::new();
        for a in doc.select(&SEL_A) {
            if a.value()
                .attr("rel")
                .is_some_and(|r| r.to_ascii_lowercase().contains("nofollow"))
            {
                continue;
            }
            if let Some(u) = a
                .value()
                .attr("href")
                .and_then(|h| urlnorm::resolve(&base, h))
            {
                if seen.insert(u.as_str().to_owned()) {
                    out.links.push(u);
                    if out.links.len() >= MAX_LINKS {
                        break;
                    }
                }
            }
        }
    }

    let root = doc
        .select(&SEL_BODY)
        .next()
        .unwrap_or_else(|| doc.root_element());
    let mut text = String::new();
    collect_text(root, &mut text);
    // páginas de erro e de diagnóstico costumam mostrar o user agent de quem acessou;
    // sem isso o nome do próprio robô vira conteúdo indexado
    out.text = clean(&strip_bot_signature(&text));
    if out.text.len() > MAX_TEXT_CHARS {
        let mut cut = MAX_TEXT_CHARS;
        while !out.text.is_char_boundary(cut) {
            cut -= 1;
        }
        out.text.truncate(cut);
    }
    out.soft_error = looks_like_error_page(out.title.as_deref(), &out.text);
    out
}

/// Tira do texto a assinatura do crawler ("KobboBot/0.1 (+https://...)"), com a
/// versão e o comentário entre parênteses, se houver.
pub fn strip_bot_signature(s: &str) -> std::borrow::Cow<'_, str> {
    const NAME: &[u8] = b"kobbobot";
    let lower = s.to_ascii_lowercase(); // mesmos índices de bytes que `s`
    let lb = lower.as_bytes();
    let Some(mut pos) = memchr::memmem::find(lb, NAME) else {
        return std::borrow::Cow::Borrowed(s);
    };
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    loop {
        let mut end = pos + NAME.len();
        // versão: "/0.1"
        if lb.get(end) == Some(&b'/') {
            while end < lb.len() && !lb[end].is_ascii_whitespace() && lb[end] != b'(' {
                end += 1;
            }
        }
        // comentário: " (+https://kobbo.com.br/bot)"
        let mut j = end;
        while j < lb.len() && lb[j] == b' ' {
            j += 1;
        }
        if lb.get(j) == Some(&b'(') {
            if let Some(close) = lb[j..].iter().take(300).position(|&c| c == b')') {
                end = j + close + 1;
            }
        }
        out.push_str(&s[last..pos]);
        out.push(' ');
        last = end;
        match memchr::memmem::find(&lb[end..], NAME) {
            Some(p) => pos = end + p,
            None => break,
        }
    }
    out.push_str(&s[last..]);
    std::borrow::Cow::Owned(out)
}

fn looks_like_error_page(title: Option<&str>, text: &str) -> bool {
    if text.chars().count() > SOFT_ERROR_MAX_CHARS {
        return false;
    }
    let folded = crate::vocab::fold(&format!("{} {}", title.unwrap_or_default(), text));
    SOFT_ERROR_PHRASES.iter().any(|p| folded.contains(p))
}

fn has_skip_class(e: &scraper::node::Element) -> bool {
    e.attr("class").is_some_and(|c| {
        c.split_ascii_whitespace()
            .any(|cl| SKIP_CLASSES.contains(&cl.to_ascii_lowercase().as_str()))
    })
}

fn collect_text(el: ElementRef, out: &mut String) {
    for child in el.children() {
        match child.value() {
            Node::Text(t) => out.push_str(t),
            Node::Element(e) => {
                let name = e.name();
                if SKIP_TAGS.contains(&name) || has_skip_class(e) {
                    continue;
                }
                if let Some(child_el) = ElementRef::wrap(child) {
                    collect_text(child_el, out);
                }
                if BLOCK_TAGS.contains(&name) {
                    out.push('\n');
                } else if !INLINE_TAGS.contains(&name) {
                    // links, botões etc. colados no HTML não devem grudar as palavras
                    out.push(' ');
                }
            }
            _ => {}
        }
        if out.len() > MAX_TEXT_CHARS * 2 {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_basics() {
        let html = r#"<html lang="pt-BR"><head><title> Olá  Mundo </title>
            <meta name="description" content="Uma página">
            <script>var x = "não indexar";</script></head>
            <body><h1>Título</h1><p>Texto <b>aqui</b>.</p>
            <a href="/sobre">Sobre</a><a href="/sobre#x">dup</a>
            <a href="https://outro.com.br/" rel="nofollow">nf</a>
            <a href="mailto:a@b.c">mail</a></body></html>"#;
        let p = parse_html(&Url::parse("https://site.com.br/").unwrap(), html);
        assert_eq!(p.title.as_deref(), Some("Olá Mundo"));
        assert_eq!(p.description.as_deref(), Some("Uma página"));
        assert_eq!(p.lang.as_deref(), Some("pt-br"));
        assert!(p.text.contains("Texto aqui"));
        assert!(p.text.contains("Sobre dup"), "texto: {}", p.text);
        assert!(!p.text.contains("não indexar"));
        assert_eq!(p.links.len(), 1);
        assert_eq!(p.links[0].as_str(), "https://site.com.br/sobre");
    }

    #[test]
    fn strips_bot_signature_and_flags_error_pages() {
        let html = r##"<html><body><a class="skip-link" href="#c">Pular para o conteúdo</a>
            <nav><a href="/a">Início</a><a href="/b">Planos</a></nav>
            <p>Ooops! Encontramos um erro ao processar sua requisição.</p>
            <p>HTTP user agent: KobboBot/0.1 (+https://kobbo.com.br/bot) Tipo: Mensagem</p>
            </body></html>"##;
        let p = parse_html(&Url::parse("https://s.gov.br/").unwrap(), html);
        assert!(
            !p.text.to_lowercase().contains("kobbo"),
            "texto: {}",
            p.text
        );
        assert!(
            !p.text.contains("Pular") && !p.text.contains("Planos"),
            "texto: {}",
            p.text
        );
        assert!(p.text.contains("Tipo: Mensagem"));
        assert!(p.soft_error);
        // links do menu continuam indo para a fronteira
        assert_eq!(p.links.len(), 2);

        assert_eq!(
            strip_bot_signature("Cliente: KobboBot/0.1 (+https://search/kobbo.com.br/bot) \"Este"),
            "Cliente:   \"Este"
        );
        assert_eq!(strip_bot_signature("sem robô"), "sem robô");
        // a palavra "kobbo" sozinha não é a assinatura
        assert_eq!(strip_bot_signature("Kobbo Search"), "Kobbo Search");

        let ok = parse_html(
            &Url::parse("https://kobbo.com.br/").unwrap(),
            "<title>Kobbo</title><p>A plataforma para montar uma empresa com agentes</p>",
        );
        assert!(!ok.soft_error);
    }

    #[test]
    fn meta_robots() {
        let html = r#"<meta name="robots" content="noindex, nofollow"><a href="/x">x</a>"#;
        let p = parse_html(&Url::parse("https://s.com/").unwrap(), html);
        assert!(p.noindex && p.nofollow && p.links.is_empty());
    }
}
