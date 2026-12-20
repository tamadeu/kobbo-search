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
    /// Data de publicação (unix), dos metadados, JSON-LD, `<time>` ou da URL
    pub published: Option<i64>,
    /// Nota de qualidade (0 a 1) e os motivos dos descontos
    pub quality: f32,
    pub quality_reasons: Vec<&'static str>,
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

    out.published = crate::pubdate::extract(&doc, page_url);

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
    // conteúdo principal (sem menu, cabeçalho, rodapé, barras laterais...); se sobrar quase
    // nada (página inicial só de links, por exemplo), vale o texto completo
    let main = extract_main(root, &doc);
    let mut full = String::new();
    collect_text(root, &mut full);
    let full_chars = clean(&full).chars().count();
    let main_chars = main.chars().count();
    let text = if main_chars >= MAIN_MIN_CHARS {
        main
    } else {
        full
    };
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

    let (words, top_word_share, unique_ratio) = crate::quality::word_stats(&out.text);
    let path = page_url.path().trim_end_matches('/');
    let features = crate::quality::Features {
        has_title: out.title.is_some(),
        main_chars,
        full_chars,
        ads: crate::quality::count_ads(&doc),
        is_home: path.is_empty()
            || path.eq_ignore_ascii_case("/index.html")
            || path.eq_ignore_ascii_case("/index.php"),
        words,
        top_word_share,
        unique_ratio,
    };
    (out.quality, out.quality_reasons) = crate::quality::score(&features);
    // idioma pelo texto; a tag declarada só desempata (e mantém a região quando concorda)
    out.lang = crate::lang::detect(out.title.as_deref(), &out.text, out.lang.as_deref());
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

// ---------------- conteúdo principal ----------------

/// Abaixo disso a extração desiste e usa o texto completo da página.
const MAIN_MIN_CHARS: usize = 150;
/// Área principal declarada (`<main>`, `<article>`...) só vale com pelo menos isto de texto.
const MAIN_AREA_MIN_CHARS: usize = 300;

static SEL_MAIN_AREA: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(
        "[itemprop=articleBody], article, main, [role=main], #main-content, #conteudo, #content-core",
    )
    .unwrap()
});

/// Tags que são moldura da página, não conteúdo.
const FRAME_TAGS: &[&str] = &[
    "header", "footer", "aside", "form", "nav", "menu", "button", "select", "dialog",
];
const FRAME_ROLES: &[&str] = &[
    "navigation",
    "banner",
    "contentinfo",
    "complementary",
    "search",
    "menu",
    "menubar",
    "dialog",
    "alert",
];
/// Pedaços de classe/id que indicam moldura (adaptado do Readability).
const UNLIKELY: &[&str] = &[
    "menu",
    "nav",
    "footer",
    "rodape",
    "header",
    "cabecalho",
    "sidebar",
    "barra-lateral",
    "breadcrumb",
    "migalha",
    "cookie",
    "gdpr",
    "lgpd",
    "consent",
    "banner",
    "social",
    "share",
    "compartilh",
    "related",
    "relacionad",
    "leia-tambem",
    "veja-tambem",
    "comment",
    "comentario",
    "newsletter",
    "subscribe",
    "assine",
    "popup",
    "modal",
    "promo",
    "sponsor",
    "patrocin",
    "advert",
    "publicidade",
    "anuncio",
    "skyscraper",
    "widget",
    "pagination",
    "paginacao",
    "pager",
    "toolbar",
    "login",
    "signup",
    "skip-link",
    "sr-only",
    "screen-reader",
    "visually-hidden",
    "dropdown",
    "mega",
    "acessibilidade",
];
/// ... a menos que também indiquem conteúdo.
const LIKELY: &[&str] = &[
    "article", "artigo", "content", "conteudo", "main", "post", "entry", "texto", "story",
    "materia", "body",
];

fn is_frame(e: &scraper::node::Element) -> bool {
    let name = e.name();
    if FRAME_TAGS.contains(&name) {
        return true;
    }
    if e.attr("aria-hidden") == Some("true") || e.attr("hidden").is_some() {
        return true;
    }
    if let Some(r) = e.attr("role") {
        if FRAME_ROLES.contains(&r.trim().to_ascii_lowercase().as_str()) {
            return true;
        }
    }
    if matches!(name, "body" | "html" | "main" | "article") {
        return false;
    }
    let mut tokens: Vec<String> = vec![];
    for a in ["class", "id"] {
        if let Some(v) = e.attr(a) {
            tokens.extend(v.split_ascii_whitespace().map(|t| t.to_ascii_lowercase()));
        }
    }
    if tokens.is_empty() {
        return false;
    }
    has_word(&tokens, UNLIKELY) && !has_word(&tokens, LIKELY)
}

/// Algum token de classe/id tem a palavra: inteira (`leia-tambem`) ou como parte separada por
/// `-`/`_` que começa com ela (`site-header`, `menu_principal`, `compartilhar`). Assim
/// `canvas` não casa com `nav`, nem `subheader` com `header`.
fn has_word(tokens: &[String], words: &[&str]) -> bool {
    tokens.iter().any(|t| {
        words.iter().any(|w| {
            if w.contains('-') {
                t.contains(w)
            } else {
                t.split(['-', '_']).any(|p| p.starts_with(w))
            }
        })
    })
}

/// Moldura de verdade é pequena: um elemento com muito texto (a matéria inteira dentro de uma
/// div com nome infeliz) não é descartado.
const FRAME_MAX_CHARS: usize = 2_500;

fn frame_sized(el: ElementRef) -> bool {
    let mut n = 0usize;
    for t in el.text() {
        n += t.trim().len();
        if n > FRAME_MAX_CHARS {
            return false;
        }
    }
    true
}

#[derive(Default)]
struct Block {
    text: String,
    link_chars: usize,
    heading: bool,
    frame: bool,
}

struct Walker {
    blocks: Vec<Block>,
    cur: Block,
    in_link: usize,
    frame_depth: usize,
    total: usize,
}

impl Walker {
    fn flush(&mut self) {
        let mut b = std::mem::take(&mut self.cur);
        let t = clean(&b.text);
        if !t.is_empty() {
            self.total += t.len();
            b.text = t;
            self.blocks.push(b);
        }
    }

    fn walk(&mut self, el: ElementRef) {
        for child in el.children() {
            if self.total > MAX_TEXT_CHARS * 2 {
                return;
            }
            match child.value() {
                Node::Text(t) => {
                    if self.cur.text.is_empty() {
                        self.cur.frame = self.frame_depth > 0;
                    }
                    self.cur.text.push_str(t);
                    if self.in_link > 0 {
                        self.cur.link_chars += t.trim().chars().count();
                    }
                }
                Node::Element(e) => {
                    let name = e.name();
                    if SKIP_TAGS.contains(&name) || has_skip_class(e) {
                        continue;
                    }
                    let Some(child_el) = ElementRef::wrap(child) else {
                        continue;
                    };
                    let block = BLOCK_TAGS.contains(&name)
                        || matches!(
                            name,
                            "ul" | "ol"
                                | "table"
                                | "main"
                                | "aside"
                                | "form"
                                | "figure"
                                | "figcaption"
                                | "dl"
                        );
                    let frame =
                        is_frame(e) && (FRAME_TAGS.contains(&name) || frame_sized(child_el));
                    if block || frame {
                        self.flush();
                    }
                    if frame {
                        self.frame_depth += 1;
                    }
                    let link = name == "a";
                    if link {
                        self.in_link += 1;
                    }
                    if matches!(name, "h1" | "h2" | "h3" | "h4") {
                        self.cur.heading = true;
                    }
                    self.walk(child_el);
                    if link {
                        self.in_link -= 1;
                    }
                    if frame {
                        self.flush();
                        self.frame_depth -= 1;
                    }
                    if block {
                        self.flush();
                    } else if !INLINE_TAGS.contains(&name) {
                        self.cur.text.push(' ');
                    }
                }
                _ => {}
            }
        }
    }
}

/// Texto do conteúdo principal: blocos com frases de verdade, sem moldura nem listas de links.
fn extract_main(body: ElementRef, doc: &Html) -> String {
    // área principal declarada, se tiver texto suficiente (a maior delas)
    let area = doc
        .select(&SEL_MAIN_AREA)
        .map(|a| (a.text().map(|t| t.trim().len()).sum::<usize>(), a))
        .filter(|(n, _)| *n >= MAIN_AREA_MIN_CHARS)
        .max_by_key(|(n, _)| *n)
        .map(|(_, a)| a);
    let mut w = Walker {
        blocks: vec![],
        cur: Block::default(),
        in_link: 0,
        frame_depth: 0,
        total: 0,
    };
    w.walk(area.unwrap_or(body));
    w.flush();
    classify(&w.blocks, area.is_some())
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Class {
    Good,
    Bad,
    Short,
}

fn class_of(b: &Block) -> Class {
    if b.frame {
        return Class::Bad;
    }
    let chars = b.text.chars().count().max(1);
    let link_density = b.link_chars as f32 / chars as f32;
    if link_density > 0.5 {
        return Class::Bad;
    }
    let words = b.text.split_whitespace().count();
    let sentence = b.text.contains(['.', '!', '?', ':', ';']);
    // parágrafos longos podem ter muitos links (Wikipedia); curtos, poucos
    if (chars >= 200 && link_density < 0.5)
        || ((chars >= 120 || (words >= 12 && sentence)) && link_density < 0.3)
    {
        Class::Good
    } else {
        Class::Short
    }
}

/// Estilo jusText: blocos bons ficam; curtos ficam quando há bloco bom por perto
/// (intertítulos, legendas, frases curtas no meio do texto).
/// Com área principal declarada pelo autor, frases curtas dentro dela também ficam.
fn classify(blocks: &[Block], in_declared_area: bool) -> String {
    let cls: Vec<Class> = blocks.iter().map(class_of).collect();
    let near_good = |i: usize, dir: isize, max: usize| -> bool {
        let mut j = i as isize;
        for _ in 0..max {
            j += dir;
            if j < 0 || j as usize >= cls.len() {
                return false;
            }
            match cls[j as usize] {
                Class::Good => return true,
                Class::Bad => return false,
                Class::Short => {}
            }
        }
        false
    };
    let mut out = String::new();
    for (i, b) in blocks.iter().enumerate() {
        let keep = match cls[i] {
            Class::Good => true,
            Class::Bad => false,
            // intertítulo vale se vier texto logo depois; frase curta, se estiver entre textos
            Class::Short if in_declared_area => true,
            Class::Short if b.heading => near_good(i, 1, 2),
            Class::Short => near_good(i, -1, 2) && near_good(i, 1, 2),
        };
        if keep {
            out.push_str(&b.text);
            out.push('\n');
        }
    }
    out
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

    const PARA: &str = "A prefeitura anunciou nesta segunda-feira um novo programa de coleta seletiva \
        que vai atender todos os bairros da cidade até o fim do ano, com caminhões elétricos.";

    #[test]
    fn main_content_drops_menus_footer_and_link_lists() {
        let html = format!(
            r##"<html><body>
            <header class="site-header"><a href="/">Portal</a><div class="menu-principal"><ul>
              <li><a href="/a">Serviços</a></li><li><a href="/b">Notícias</a></li><li><a href="/c">Órgãos</a></li>
            </ul></div></header>
            <div class="cookie-banner">Usamos cookies para melhorar sua experiência. Aceitar</div>
            <div id="corpo"><h1>Coleta seletiva chega a todos os bairros</h1>
              <p>{PARA}</p><h2>Como funciona</h2><p>{PARA}</p>
              <p>Foto: divulgação.</p><p>{PARA}</p>
              <div class="share-buttons"><a href="/f">Facebook</a> <a href="/w">WhatsApp</a></div>
              <ul class="leia-tambem"><li><a href="/x">Outra notícia sobre o trânsito da cidade hoje</a></li>
                <li><a href="/y">Mais uma notícia relacionada que não é o assunto</a></li></ul>
            </div>
            <footer>Prefeitura Municipal · Rua das Flores, 100 · Todos os direitos reservados</footer>
            </body></html>"##
        );
        let p = parse_html(&Url::parse("https://cidade.pr.gov.br/n").unwrap(), &html);
        let t = &p.text;
        assert!(t.contains("coleta seletiva"), "{t}");
        assert!(
            t.contains("Como funciona"),
            "intertítulo antes de texto fica: {t}"
        );
        assert!(
            t.contains("Foto: divulgação."),
            "frase curta entre textos fica: {t}"
        );
        for junk in [
            "Serviços",
            "cookies",
            "WhatsApp",
            "trânsito",
            "direitos reservados",
        ] {
            assert!(!t.contains(junk), "{junk:?} não devia estar em: {t}");
        }
        // os links continuam indo para a fronteira
        assert!(p.links.len() >= 7);
    }

    #[test]
    fn main_area_wins_when_declared() {
        let html = format!(
            r##"<body><div class="lateral"><p>{PARA}</p></div>
            <main><p>Texto da matéria principal. {PARA}</p><p>{PARA}</p></main></body>"##
        );
        let p = parse_html(&Url::parse("https://s.com.br/").unwrap(), &html);
        assert!(
            p.text.starts_with("Texto da matéria principal."),
            "{}",
            p.text
        );
        assert_eq!(p.text.matches("A prefeitura").count(), 2, "{}", p.text);
    }

    #[test]
    fn link_only_home_falls_back_to_full_text() {
        let html = r##"<body><ul><li><a href="/a">Esportes</a></li><li><a href="/b">Política</a></li>
            <li><a href="/c">Economia</a></li></ul><p>Bem-vindo</p></body>"##;
        let p = parse_html(&Url::parse("https://s.com.br/").unwrap(), html);
        assert!(
            p.text.contains("Esportes") && p.text.contains("Bem-vindo"),
            "{}",
            p.text
        );
    }
}

/// Mede a extração com as páginas de teste do Mozilla Readability (fora do CI):
/// `RDB_DIR=/tmp/rdb cargo test --release readability_corpus -- --ignored --nocapture`
#[cfg(test)]
mod corpus {
    use super::*;
    use std::collections::HashMap;

    fn words(s: &str) -> HashMap<String, usize> {
        let mut m = HashMap::new();
        for w in crate::vocab::fold(s)
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() > 2)
        {
            *m.entry(w.to_owned()).or_default() += 1;
        }
        m
    }
    fn overlap(a: &HashMap<String, usize>, b: &HashMap<String, usize>) -> usize {
        a.iter()
            .map(|(k, v)| (*v).min(*b.get(k).unwrap_or(&0)))
            .sum()
    }

    #[test]
    #[ignore]
    fn readability_corpus() {
        let dir = std::env::var("RDB_DIR").unwrap();
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".src.html"))
            .collect();
        names.sort();
        let (mut tn, mut to) = ((0.0, 0.0), (0.0, 0.0));
        for n in &names {
            let src = std::fs::read_to_string(format!("{dir}/{n}")).unwrap();
            let exp_html =
                std::fs::read_to_string(format!("{dir}/{}", n.replace(".src.", ".exp."))).unwrap();
            let exp = words(
                &Html::parse_document(&exp_html)
                    .root_element()
                    .text()
                    .collect::<String>(),
            );
            let url = Url::parse("https://exemplo.com/a").unwrap();
            let new = words(&parse_html(&url, &src).text);
            let doc = Html::parse_document(&src);
            let body = doc
                .select(&SEL_BODY)
                .next()
                .unwrap_or_else(|| doc.root_element());
            let mut full = String::new();
            collect_text(body, &mut full);
            let old = words(&full);
            let tot = |m: &HashMap<String, usize>| m.values().sum::<usize>().max(1) as f64;
            let (rn, pn) = (
                overlap(&new, &exp) as f64 / tot(&exp),
                overlap(&new, &exp) as f64 / tot(&new),
            );
            let (ro, po) = (
                overlap(&old, &exp) as f64 / tot(&exp),
                overlap(&old, &exp) as f64 / tot(&old),
            );
            println!(
                "{:<16} novo: cobertura {:>4.0}% precisão {:>4.0}%   antigo: cobertura {:>4.0}% precisão {:>4.0}%",
                n.trim_end_matches(".src.html"),
                rn * 100.0,
                pn * 100.0,
                ro * 100.0,
                po * 100.0
            );
            tn.0 += rn;
            tn.1 += pn;
            to.0 += ro;
            to.1 += po;
        }
        let k = names.len() as f64;
        println!(
            "MÉDIA            novo: cobertura {:>4.0}% precisão {:>4.0}%   antigo: cobertura {:>4.0}% precisão {:>4.0}%",
            tn.0 / k * 100.0,
            tn.1 / k * 100.0,
            to.0 / k * 100.0,
            to.1 / k * 100.0
        );
    }
}
