//! Operadores de busca:
//!
//!   vinho tinto                 todos os termos (BM25) + semântica
//!   "vinho do porto"            frase exata
//!   vinho -suave                exclui páginas com "suave"
//!   vinho OR espumante          qualquer um dos termos
//!   site:cellarvinhos.com       só esse domínio (e subdomínios); pode repetir
//!   lang:pt  /  idioma:en       idioma declarado na página (prefixo: pt pega pt-br)

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ParsedQuery {
    /// Texto para o parser do Tantivy (mantém aspas, -termo e OR)
    pub text: String,
    /// Texto natural para a busca semântica (sem operadores nem termos excluídos)
    pub semantic: String,
    pub sites: Vec<String>,
    pub langs: Vec<String>,
    pub phrases: Vec<String>,
    pub excluded: Vec<String>,
    /// Palavras positivas soltas (para correção ortográfica)
    pub words: Vec<String>,
}

impl ParsedQuery {
    /// Há algo além de termos soltos?
    #[cfg(test)]
    pub fn has_filters(&self) -> bool {
        !self.sites.is_empty()
            || !self.langs.is_empty()
            || !self.phrases.is_empty()
            || !self.excluded.is_empty()
    }
}

pub fn parse(raw: &str) -> ParsedQuery {
    let mut q = ParsedQuery::default();
    let mut text_parts: Vec<String> = vec![];
    let mut sem_parts: Vec<String> = vec![];

    for tok in tokenize(raw) {
        match tok {
            Tok::Phrase(p, negated) => {
                if negated {
                    text_parts.push(format!("-\"{p}\""));
                    q.excluded.push(p);
                } else {
                    text_parts.push(format!("\"{p}\""));
                    sem_parts.push(p.clone());
                    q.phrases.push(p);
                }
            }
            Tok::Word(w) => {
                let lower = w.to_lowercase();
                if let Some(site) = lower.strip_prefix("site:") {
                    let site = site
                        .trim_start_matches("www.")
                        .trim_end_matches('/')
                        .to_owned();
                    if !site.is_empty() {
                        q.sites.push(site);
                    }
                } else if let Some(l) = lower
                    .strip_prefix("lang:")
                    .or_else(|| lower.strip_prefix("idioma:"))
                {
                    if !l.is_empty() {
                        q.langs.push(l.to_owned());
                    }
                } else if w.len() > 1 && w.starts_with('-') {
                    let t = w[1..].to_owned();
                    text_parts.push(format!("-{}", sanitize(&t)));
                    q.excluded.push(t);
                } else if w == "OR" || w == "AND" {
                    text_parts.push(w);
                } else {
                    let s = sanitize(&w);
                    if !s.is_empty() {
                        text_parts.push(s.clone());
                        sem_parts.push(w.clone());
                        q.words.push(w);
                    }
                }
            }
        }
    }
    // "OR" solto no começo/fim confundiria o parser
    while text_parts.first().is_some_and(|t| t == "OR" || t == "AND") {
        text_parts.remove(0);
    }
    while text_parts.last().is_some_and(|t| t == "OR" || t == "AND") {
        text_parts.pop();
    }
    q.text = text_parts.join(" ");
    q.semantic = sem_parts.join(" ");
    q
}

enum Tok {
    Word(String),
    Phrase(String, bool),
}

fn tokenize(raw: &str) -> Vec<Tok> {
    let mut out = vec![];
    let mut chars = raw.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let negated = c == '-' && {
            let mut it = chars.clone();
            it.next();
            it.peek() == Some(&'"')
        };
        if c == '"' || negated {
            if negated {
                chars.next();
            }
            chars.next();
            let mut p = String::new();
            for ch in chars.by_ref() {
                if ch == '"' {
                    break;
                }
                p.push(ch);
            }
            let p = p
                .split_whitespace()
                .map(sanitize)
                .filter(|w| !w.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !p.is_empty() {
                out.push(Tok::Phrase(p, negated));
            }
            continue;
        }
        let mut w = String::new();
        while let Some(&ch) = chars.peek() {
            if ch.is_whitespace() || ch == '"' {
                break;
            }
            w.push(ch);
            chars.next();
        }
        out.push(Tok::Word(w));
    }
    out
}

/// Remove caracteres que a sintaxe do Tantivy interpretaria (:, ^, (, ), [, ] …).
fn sanitize(w: &str) -> String {
    w.chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '\'' | '.' | '_' | '@'))
        .collect::<String>()
        .trim_matches(|c| c == '-' || c == '.')
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_words() {
        let q = parse("vinho tinto");
        assert_eq!(q.text, "vinho tinto");
        assert_eq!(q.semantic, "vinho tinto");
        assert!(!q.has_filters());
    }

    #[test]
    fn operators() {
        let q = parse(r#"site:www.Cellar.com.br "vinho do porto" -suave lang:pt OR"#);
        assert_eq!(q.sites, vec!["cellar.com.br"]);
        assert_eq!(q.langs, vec!["pt"]);
        assert_eq!(q.phrases, vec!["vinho do porto"]);
        assert_eq!(q.excluded, vec!["suave"]);
        assert_eq!(q.text, r#""vinho do porto" -suave"#);
        assert_eq!(q.semantic, "vinho do porto");
        assert!(q.has_filters());
    }

    #[test]
    fn negated_phrase_and_or() {
        let q = parse(r#"vinho OR espumante -"meio seco""#);
        assert_eq!(q.text, r#"vinho OR espumante -"meio seco""#);
        assert_eq!(q.excluded, vec!["meio seco"]);
        assert_eq!(q.semantic, "vinho espumante");
    }

    #[test]
    fn strips_parser_syntax() {
        let q = parse("c++ (rust) title:x^2 [a TO b]");
        assert!(
            !q.text.contains(':') && !q.text.contains('(') && !q.text.contains('^'),
            "{}",
            q.text
        );
    }

    #[test]
    fn only_site() {
        let q = parse("site:gov.br");
        assert_eq!(q.text, "");
        assert_eq!(q.sites, vec!["gov.br"]);
    }
}
