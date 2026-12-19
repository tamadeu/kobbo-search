//! Leitura de sitemaps XML (inclusive .xml.gz e índices de sitemap).

use anyhow::{Result, bail};
use std::io::Read;

const MAX_DOWNLOAD: usize = 50 * 1024 * 1024;
const MAX_DECOMPRESSED: u64 = 200 * 1024 * 1024;

pub struct Sitemap {
    /// É um <sitemapindex> (os <loc> apontam para outros sitemaps)
    pub is_index: bool,
    pub locs: Vec<String>,
}

pub async fn fetch(http: &reqwest::Client, url: &str) -> Result<Sitemap> {
    let mut resp = http.get(url).send().await?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status());
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_DOWNLOAD {
            bail!("sitemap maior que {MAX_DOWNLOAD} bytes");
        }
    }
    if body.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(&body[..])
            .take(MAX_DECOMPRESSED)
            .read_to_end(&mut out)?;
        body = out;
    }
    Ok(parse(&String::from_utf8_lossy(&body)))
}

pub fn parse(xml: &str) -> Sitemap {
    let is_index = xml.contains("<sitemapindex");
    let mut locs = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find("<loc>") {
        rest = &rest[i + 5..];
        let Some(end) = rest.find("</loc>") else {
            break;
        };
        let raw = rest[..end].trim();
        let raw = raw
            .strip_prefix("<![CDATA[")
            .and_then(|r| r.strip_suffix("]]>"))
            .unwrap_or(raw)
            .trim();
        if !raw.is_empty() {
            locs.push(unescape(raw));
        }
        rest = &rest[end + 6..];
    }
    Sitemap { is_index, locs }
}

fn unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urlset_and_index() {
        let s = parse(
            r#"<?xml version="1.0"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
            <url><loc> https://a.com.br/?a=1&amp;b=2 </loc></url>
            <url><loc><![CDATA[https://a.com.br/x]]></loc></url></urlset>"#,
        );
        assert!(!s.is_index);
        assert_eq!(
            s.locs,
            vec!["https://a.com.br/?a=1&b=2", "https://a.com.br/x"]
        );

        let i = parse(
            "<sitemapindex><sitemap><loc>https://a.com.br/s1.xml</loc></sitemap></sitemapindex>",
        );
        assert!(i.is_index);
        assert_eq!(i.locs.len(), 1);
    }
}
