//! Website compatibility report. Static inspection only: it cannot prove that
//! a site works as a Progressive Web App.

use scraper::{Html, Selector};
use url::Url;

use super::discovery::{self, MAX_MANIFEST, MAX_PAGE};
use super::manifest::WebManifest;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Passed,
    Warning,
    Failed,
    NotChecked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Mandatory,
    Recommended,
    Optional,
}

#[derive(Clone, Debug)]
pub struct Check {
    pub level: Level,
    pub status: Status,
    pub title: String,
    /// What was found and, when failing, what to do.
    pub detail: String,
}

impl Check {
    pub fn new(
        level: Level,
        status: Status,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            level,
            status,
            title: title.into(),
            detail: detail.into(),
        }
    }
}

fn rate(
    out: &mut Vec<Check>,
    level: Level,
    ok: bool,
    title: &str,
    good: impl Into<String>,
    advice: &str,
) {
    let status = match (ok, level) {
        (true, _) => Status::Passed,
        (false, Level::Mandatory) => Status::Failed,
        (false, _) => Status::Warning,
    };
    out.push(Check::new(
        level,
        status,
        title,
        if ok { good.into() } else { advice.to_string() },
    ));
}

/// Checks that depend only on the manifest.
pub fn manifest_checks(manifest: &WebManifest, site: &Url) -> Vec<Check> {
    use Level::*;
    let mut out = Vec::new();
    let o = &mut out;
    rate(
        o,
        Mandatory,
        !manifest.name().is_empty(),
        "Application name",
        manifest.name(),
        "Add \"name\" to the manifest.",
    );
    rate(
        o,
        Recommended,
        !manifest.str("short_name").is_empty(),
        "Short name",
        manifest.str("short_name"),
        "Add \"short_name\" (12 characters or fewer) for the launcher label.",
    );
    let start = manifest.str("start_url");
    let resolved = manifest.url.join(start).ok();
    let same_origin = resolved
        .as_ref()
        .is_some_and(|u| u.origin() == site.origin());
    rate(
        o,
        Mandatory,
        !start.is_empty() && same_origin,
        "Start URL",
        start,
        "Set \"start_url\" to a page on this site.",
    );
    let scope = manifest.str("scope");
    let scope_url = manifest
        .url
        .join(if scope.is_empty() { "." } else { scope })
        .ok();
    let inside = match (&resolved, &scope_url) {
        (Some(s), Some(sc)) => s.as_str().starts_with(sc.as_str()),
        _ => false,
    };
    rate(
        o,
        Recommended,
        !scope.is_empty() && inside,
        "Scope",
        scope,
        "Set \"scope\" so it contains the start URL; pages outside it show browser controls.",
    );
    let icon = manifest.best_icon("any", 512);
    rate(
        o,
        Mandatory,
        icon.is_some(),
        "Icon of 512×512 or larger",
        icon.map(|i| i.url.to_string()).unwrap_or_default(),
        "Bubblewrap needs an icon of at least 512×512 with purpose \"any\".",
    );
    rate(
        o,
        Recommended,
        manifest.best_icon("maskable", 512).is_some(),
        "Maskable icon",
        "A maskable icon is declared.",
        "Add a 512×512 icon with \"purpose\": \"maskable\" so Android can shape it cleanly.",
    );
    rate(
        o,
        Optional,
        manifest.best_icon("monochrome", 48).is_some(),
        "Monochrome icon",
        "A monochrome icon is declared.",
        "A monochrome icon improves notification and themed icons.",
    );
    rate(
        o,
        Recommended,
        !manifest.str("theme_color").is_empty(),
        "Theme colour",
        manifest.str("theme_color"),
        "Add \"theme_color\" to colour the status bar.",
    );
    rate(
        o,
        Recommended,
        !manifest.str("background_color").is_empty(),
        "Background colour",
        manifest.str("background_color"),
        "Add \"background_color\" for the splash screen.",
    );
    let display = manifest.str("display");
    rate(
        o,
        Recommended,
        matches!(display, "standalone" | "fullscreen" | "minimal-ui"),
        "Display mode",
        display,
        "Set \"display\" to \"standalone\" or \"fullscreen\" for an app-like window.",
    );
    out
}

fn mentions_service_worker(text: &str) -> bool {
    text.contains("serviceWorker.register") || text.contains("serviceWorker\".register")
}

/// Look for a registration in inline scripts and a few same-origin scripts.
fn find_service_worker(html: &str, page: &Url) -> bool {
    if mentions_service_worker(html) {
        return true;
    }
    let scripts: Vec<Url> = {
        let document = Html::parse_document(html);
        let selector = Selector::parse("script[src]").expect("valid selector");
        document
            .select(&selector)
            .filter_map(|s| page.join(s.value().attr("src")?).ok())
            .filter(|u| u.origin() == page.origin())
            .take(8)
            .collect()
    };
    scripts.iter().any(|u| {
        discovery::fetch(u.as_str(), MAX_PAGE).is_ok_and(|r| mentions_service_worker(&r.text()))
    })
}

/// Run every check. Failures become report entries rather than errors.
pub fn run(site: &str, manifest_override: Option<&str>) -> anyhow::Result<Vec<Check>> {
    use Level::*;
    let site = discovery::parse_web_url(site)?;
    let mut out = Vec::new();

    let page = match discovery::fetch(site.as_str(), MAX_PAGE) {
        Ok(p) => p,
        Err(e) => {
            out.push(Check::new(
                Mandatory,
                Status::Failed,
                "Website reachable",
                format!("{e:#}\nCheck the address, your connection and the TLS certificate."),
            ));
            return Ok(out);
        }
    };
    rate(
        &mut out,
        Mandatory,
        page.status < 400,
        "Website reachable",
        format!("HTTP {} from {}", page.status, page.url),
        &format!("The site answered HTTP {}.", page.status),
    );
    let https = page.url.scheme() == "https";
    rate(
        &mut out,
        Mandatory,
        https,
        "HTTPS",
        "The page is served over HTTPS.",
        "Trusted Web Activities require HTTPS.",
    );
    out.push(if https {
        Check::new(
            Mandatory,
            Status::Passed,
            "SSL certificate",
            "The certificate was accepted by this computer.",
        )
    } else {
        Check::new(
            Mandatory,
            Status::NotChecked,
            "SSL certificate",
            "Not an HTTPS page.",
        )
    });

    let manifest_url = manifest_override
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| discovery::manifest_link(&page.text(), &page.url).map(|u| u.to_string()));
    rate(
        &mut out,
        Mandatory,
        manifest_url.is_some(),
        "Web app manifest discoverable",
        manifest_url.clone().unwrap_or_default(),
        "Add <link rel=\"manifest\" href=\"/manifest.json\"> to the page, or use the manifest generator.",
    );
    match manifest_url.map(|u| discovery::load_manifest(&u)) {
        Some(Ok(manifest)) => {
            out.push(Check::new(
                Mandatory,
                Status::Passed,
                "Valid manifest JSON",
                "Parsed successfully.",
            ));
            out.extend(manifest_checks(&manifest, &page.url));
        }
        Some(Err(e)) => out.push(Check::new(
            Mandatory,
            Status::Failed,
            "Valid manifest JSON",
            format!("{e:#}"),
        )),
        None => out.push(Check::new(
            Mandatory,
            Status::NotChecked,
            "Valid manifest JSON",
            "No manifest to read.",
        )),
    }

    let mut host = page.url.host_str().unwrap_or_default().to_string();
    if let Some(port) = page.url.port() {
        host = format!("{host}:{port}");
    }
    let links = crate::android::assetlinks::hosted_url(&host);
    out.push(match discovery::fetch_no_redirect(&links, MAX_MANIFEST) {
        Ok(r) if r.status == 200 && serde_json::from_slice::<Vec<serde_json::Value>>(&r.body).is_ok() => {
            Check::new(
                Mandatory,
                Status::Passed,
                "Digital Asset Links file",
                "A file is published. Verify it against your app on the Asset Links page.",
            )
        }
        _ => Check::new(
            Mandatory,
            Status::Warning,
            "Digital Asset Links file",
            format!("Not found or invalid at {links}. Publish it after creating your signing key; without it the app shows a browser address bar."),
        ),
    });
    out.push(if find_service_worker(&page.text(), &page.url) {
        Check::new(
            Recommended,
            Status::Passed,
            "Service worker",
            "A registration call was found in the page or its scripts. Its behaviour was not tested.",
        )
    } else {
        Check::new(
            Recommended,
            Status::NotChecked,
            "Service worker",
            "No registration was found by static inspection. It may still be registered by bundled or deferred code; check the browser's developer tools.",
        )
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_manifest_content_by_severity() {
        let url = Url::parse("https://example.com/manifest.json").unwrap();
        let site = Url::parse("https://example.com/").unwrap();
        let empty = WebManifest::parse("{}", url.clone()).unwrap();
        let checks = manifest_checks(&empty, &site);
        let status = |t: &str| checks.iter().find(|c| c.title == t).unwrap().status;
        assert_eq!(status("Application name"), Status::Failed);
        assert_eq!(status("Short name"), Status::Warning);
        assert_eq!(status("Icon of 512×512 or larger"), Status::Failed);

        let full = WebManifest::parse(
            r##"{"name":"A","short_name":"A","start_url":"/","scope":"/","display":"standalone",
            "theme_color":"#000","background_color":"#fff","icons":[
            {"src":"a.png","sizes":"512x512"},
            {"src":"m.png","sizes":"512x512","purpose":"maskable"},
            {"src":"o.png","sizes":"96x96","purpose":"monochrome"}]}"##,
            url,
        )
        .unwrap();
        assert!(manifest_checks(&full, &site)
            .iter()
            .all(|c| c.status == Status::Passed));
    }
}
