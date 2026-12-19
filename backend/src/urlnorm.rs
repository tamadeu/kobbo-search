//! Normalização de URLs: a mesma página deve virar sempre a mesma chave.

use url::Url;

const SKIP_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "svg", "ico", "bmp", "tif", "tiff", "avif", "pdf", "zip",
    "gz", "tgz", "rar", "7z", "tar", "exe", "msi", "dmg", "apk", "iso", "bin", "mp3", "mp4", "m4a",
    "avi", "mov", "mkv", "webm", "wav", "ogg", "flac", "css", "js", "json", "xml", "woff", "woff2",
    "ttf", "otf", "eot", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "csv",
];

const TRACKING_PARAMS: &[&str] = &[
    "fbclid", "gclid", "dclid", "msclkid", "mc_cid", "mc_eid", "yclid", "_ga", "igshid", "ref_src",
];

/// Normaliza uma URL. Retorna `None` se ela não deve ser rastreada.
pub fn normalize(mut url: Url) -> Option<Url> {
    if url.scheme() != "http" && url.scheme() != "https" {
        return None;
    }
    url.host_str()?;
    url.set_fragment(None);
    if url.username() != "" || url.password().is_some() {
        let _ = url.set_username("");
        let _ = url.set_password(None);
    }
    // Porta padrão é removida automaticamente pela crate `url`.

    if let Some(ext) = url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .and_then(|last| last.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()))
    {
        if SKIP_EXTENSIONS.contains(&ext.as_str()) {
            return None;
        }
    }

    if url.query().is_some() {
        let mut kept: Vec<(String, String)> = url
            .query_pairs()
            .filter(|(k, _)| {
                let k = k.to_ascii_lowercase();
                !k.starts_with("utm_") && !TRACKING_PARAMS.contains(&k.as_str())
            })
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        kept.sort();
        if kept.is_empty() {
            url.set_query(None);
        } else {
            url.query_pairs_mut().clear().extend_pairs(kept);
        }
    }

    if url.as_str().len() > 2048 {
        return None;
    }
    Some(url)
}

pub fn parse_and_normalize(raw: &str) -> Option<Url> {
    Url::parse(raw.trim()).ok().and_then(normalize)
}

/// Resolve um href relativo à página base e normaliza.
pub fn resolve(base: &Url, href: &str) -> Option<Url> {
    let href = href.trim();
    if href.is_empty()
        || href.starts_with('#')
        || href.starts_with("javascript:")
        || href.starts_with("mailto:")
        || href.starts_with("tel:")
        || href.starts_with("data:")
    {
        return None;
    }
    base.join(href).ok().and_then(normalize)
}

/// Chave estável de 16 bytes para uma URL normalizada.
pub fn url_key(url: &Url) -> [u8; 16] {
    xxhash_rust::xxh3::xxh3_128(url.as_str().as_bytes()).to_be_bytes()
}

pub fn host_allowed(url: &Url, suffixes: &[String]) -> bool {
    if suffixes.is_empty() {
        return true;
    }
    let host = url.host_str().unwrap_or_default();
    suffixes
        .iter()
        .filter(|s| !s.is_empty())
        .any(|s| host.ends_with(s.as_str()) || host == s.trim_start_matches('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_fragment_and_tracking() {
        let u =
            parse_and_normalize("https://Example.com.br:443/a?utm_source=x&b=2&a=1#top").unwrap();
        assert_eq!(u.as_str(), "https://example.com.br/a?a=1&b=2");
    }

    #[test]
    fn skips_binaries_and_schemes() {
        assert!(parse_and_normalize("https://x.com/foto.JPG").is_none());
        assert!(parse_and_normalize("ftp://x.com/").is_none());
    }

    #[test]
    fn resolves_relative() {
        let base = Url::parse("https://x.com.br/blog/post").unwrap();
        assert_eq!(
            resolve(&base, "../sobre").unwrap().as_str(),
            "https://x.com.br/sobre"
        );
        assert!(resolve(&base, "mailto:a@b.c").is_none());
    }

    #[test]
    fn host_filter() {
        let u = Url::parse("https://loja.com.br/").unwrap();
        assert!(host_allowed(&u, &[".br".into()]));
        assert!(!host_allowed(&u, &[".pt".into()]));
        assert!(host_allowed(&u, &[]));
    }
}
