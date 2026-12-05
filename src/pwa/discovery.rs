//! Size limited downloads and web app manifest discovery.

use std::io::Read;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use scraper::{Html, Selector};
use url::Url;

use super::manifest::WebManifest;

pub const MAX_PAGE: u64 = 4 << 20;
pub const MAX_MANIFEST: u64 = 1 << 20;
pub const MAX_ICON: u64 = 10 << 20;

#[derive(Clone, Debug)]
pub struct Response {
    /// Final URL after any redirects.
    pub url: Url,
    pub status: u16,
    pub content_type: String,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body)
            .trim_start_matches('\u{feff}')
            .to_string()
    }
}

/// Accept `example.com` as well as full URLs; only web schemes are allowed.
pub fn parse_web_url(input: &str) -> Result<Url> {
    let input = input.trim();
    if input.is_empty() {
        bail!("Enter a website address.");
    }
    let full = if input.contains("://") {
        input.to_string()
    } else {
        format!("https://{input}")
    };
    let url = Url::parse(&full).with_context(|| format!("\"{input}\" is not a valid address"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        bail!("Only http and https addresses are supported.");
    }
    Ok(url)
}

fn request(url: &str, limit: u64, follow: bool) -> Result<Response> {
    let url = parse_web_url(url)?;
    let policy = if follow {
        reqwest::redirect::Policy::limited(10)
    } else {
        reqwest::redirect::Policy::none()
    };
    let client = reqwest::blocking::Client::builder()
        .redirect(policy)
        .timeout(Duration::from_secs(20))
        .user_agent(concat!("BubbleDesk/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let response = client.get(url.clone()).send().map_err(|e| {
        let mut chain = e.to_string();
        let mut source = std::error::Error::source(&e);
        while let Some(s) = source {
            chain.push_str(&format!(": {s}"));
            source = s.source();
        }
        anyhow::anyhow!("Network connection to {url} failed.\n{chain}")
    })?;
    let header = |name| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let content_type = header(reqwest::header::CONTENT_TYPE).unwrap_or_default();
    let location = header(reqwest::header::LOCATION);
    let status = response.status().as_u16();
    let final_url = response.url().clone();
    let mut body = Vec::new();
    response.take(limit + 1).read_to_end(&mut body)?;
    if body.len() as u64 > limit {
        bail!(
            "{final_url} is larger than the {} limit.",
            crate::util::human_size(limit)
        );
    }
    Ok(Response {
        url: final_url,
        status,
        content_type,
        location,
        body,
    })
}

pub fn fetch(url: &str, limit: u64) -> Result<Response> {
    request(url, limit, true)
}

pub fn fetch_no_redirect(url: &str, limit: u64) -> Result<Response> {
    request(url, limit, false)
}

/// The first `<link rel="manifest">`, resolved against the page (and `<base>`).
pub fn manifest_link(html: &str, page: &Url) -> Option<Url> {
    let document = Html::parse_document(html);
    let base = Selector::parse("base[href]").ok()?;
    let base = document
        .select(&base)
        .next()
        .and_then(|b| page.join(b.value().attr("href")?).ok())
        .unwrap_or_else(|| page.clone());
    let links = Selector::parse("link[rel][href]").ok()?;
    let found = document
        .select(&links)
        .find(|l| {
            l.value().attr("rel").is_some_and(|r| {
                r.split_whitespace()
                    .any(|w| w.eq_ignore_ascii_case("manifest"))
            })
        })
        .and_then(|l| base.join(l.value().attr("href")?.trim()).ok())?;
    matches!(found.scheme(), "http" | "https").then_some(found)
}

#[derive(Debug)]
pub struct Discovery {
    pub page: Response,
    pub manifest_url: Option<Url>,
}

pub fn discover(site: &str) -> Result<Discovery> {
    let page = fetch(site, MAX_PAGE)?;
    if page.status >= 400 {
        bail!("{} answered with HTTP {}.", page.url, page.status);
    }
    let manifest_url = manifest_link(&page.text(), &page.url);
    Ok(Discovery { page, manifest_url })
}

/// Download and parse a manifest. The returned URL is the final one, which is
/// what relative icon and start URLs resolve against.
pub fn load_manifest(url: &str) -> Result<WebManifest> {
    let response = fetch(url, MAX_MANIFEST)?;
    if response.status != 200 {
        bail!(
            "The manifest at {} answered with HTTP {}.",
            response.url,
            response.status
        );
    }
    WebManifest::parse(&response.text(), response.url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Url {
        Url::parse("https://example.com/app/index.html").unwrap()
    }

    #[test]
    fn discovers_relative_absolute_and_base_links() {
        let find = |html: &str| manifest_link(html, &page()).map(|u| u.to_string());
        assert_eq!(
            find(r#"<link rel="manifest" href="m.json">"#).unwrap(),
            "https://example.com/app/m.json"
        );
        assert_eq!(
            find(r#"<LINK REL="Manifest" HREF="/site.webmanifest">"#).unwrap(),
            "https://example.com/site.webmanifest"
        );
        assert_eq!(
            find(r#"<link rel="manifest" href="https://cdn.example.org/m.json">"#).unwrap(),
            "https://cdn.example.org/m.json"
        );
        assert_eq!(
            find(r#"<base href="/static/"><link rel="manifest" href="m.json">"#).unwrap(),
            "https://example.com/static/m.json"
        );
        assert!(find(r#"<link rel="icon" href="x.png">"#).is_none());
        assert!(find(r#"<link rel="manifest" href="javascript:alert(1)">"#).is_none());
    }

    #[test]
    fn only_web_urls_are_accepted() {
        assert_eq!(
            parse_web_url("example.com").unwrap().as_str(),
            "https://example.com/"
        );
        assert!(parse_web_url("file:///etc/passwd").is_err());
        assert!(parse_web_url("").is_err());
    }

    /// Redirected manifests and size limits against a local server.
    #[test]
    fn follows_redirects_and_limits_size() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let mut h = String::new();
                while reader.read_line(&mut h).unwrap() > 2 {
                    h.clear();
                }
                let mut s = stream;
                let reply = if first.starts_with("GET /old ") {
                    "HTTP/1.1 301 Moved\r\nLocation: /new/m.json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                } else {
                    let body = r#"{"name":"Moved","icons":[{"src":"i.png","sizes":"512x512"}]}"#;
                    format!("HTTP/1.1 200 OK\r\nContent-Type: application/manifest+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                };
                let _ = s.write_all(reply.as_bytes());
            }
        });
        let m = load_manifest(&format!("{base}/old")).unwrap();
        assert_eq!(m.url.path(), "/new/m.json");
        assert_eq!(m.icons[0].url.path(), "/new/i.png");
        assert_eq!(
            fetch_no_redirect(&format!("{base}/old"), 100)
                .unwrap()
                .status,
            301
        );
        assert!(fetch(&format!("{base}/new/m.json"), 5).is_err());
    }
}
