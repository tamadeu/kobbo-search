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
        .map(|t| clean(&t.text().collect::<String>()))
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
            "description" => out.description = Some(clean(content)).filter(|d| !d.is_empty()),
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
    out.text = clean(&text);
    if out.text.len() > MAX_TEXT_CHARS {
        let mut cut = MAX_TEXT_CHARS;
        while !out.text.is_char_boundary(cut) {
            cut -= 1;
        }
        out.text.truncate(cut);
    }
    out
}

fn collect_text(el: ElementRef, out: &mut String) {
    for child in el.children() {
        match child.value() {
            Node::Text(t) => out.push_str(t),
            Node::Element(e) => {
                let name = e.name();
                if SKIP_TAGS.contains(&name) {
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
    fn meta_robots() {
        let html = r#"<meta name="robots" content="noindex, nofollow"><a href="/x">x</a>"#;
        let p = parse_html(&Url::parse("https://s.com/").unwrap(), html);
        assert!(p.noindex && p.nofollow && p.links.is_empty());
    }
}
