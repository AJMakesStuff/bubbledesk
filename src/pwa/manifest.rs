//! Reading, validating and generating web app manifests.

use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use url::Url;

#[derive(Clone, Debug)]
pub struct Icon {
    pub url: Url,
    /// Largest declared edge in pixels.
    pub size: u32,
    pub purposes: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct WebManifest {
    pub url: Url,
    pub raw: Map<String, Value>,
    pub icons: Vec<Icon>,
}

fn largest_size(sizes: &str) -> u32 {
    sizes
        .split_whitespace()
        .filter_map(|s| s.split(['x', 'X']).next()?.parse().ok())
        .max()
        .unwrap_or(0)
}

impl WebManifest {
    pub fn parse(text: &str, url: Url) -> Result<Self> {
        let value: Value = serde_json::from_str(text.trim())
            .with_context(|| format!("The manifest at {url} is not valid JSON"))?;
        let Value::Object(raw) = value else {
            bail!("The manifest must be a JSON object.");
        };
        let icons = raw
            .get("icons")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|i| {
                let src = url.join(i.get("src")?.as_str()?).ok()?;
                if !matches!(src.scheme(), "http" | "https") {
                    return None;
                }
                Some(Icon {
                    url: src,
                    size: largest_size(i.get("sizes").and_then(Value::as_str).unwrap_or("")),
                    purposes: i
                        .get("purpose")
                        .and_then(Value::as_str)
                        .unwrap_or("any")
                        .split_whitespace()
                        .map(str::to_string)
                        .collect(),
                })
            })
            .take(64)
            .collect();
        Ok(Self { url, raw, icons })
    }

    pub fn str(&self, key: &str) -> &str {
        self.raw.get(key).and_then(Value::as_str).unwrap_or("")
    }

    pub fn best_icon(&self, purpose: &str, minimum: u32) -> Option<&Icon> {
        self.icons
            .iter()
            .filter(|i| i.purposes.iter().any(|p| p == purpose) && i.size >= minimum)
            .max_by_key(|i| i.size)
    }

    pub fn name(&self) -> &str {
        let name = self.str("name");
        if name.is_empty() {
            self.str("short_name")
        } else {
            name
        }
    }

    pub fn short_name(&self) -> String {
        let short = self.str("short_name");
        let source = if short.is_empty() { self.name() } else { short };
        source
            .chars()
            .take(12)
            .collect::<String>()
            .trim()
            .to_string()
    }

    /// Path and query of the start page, as Bubblewrap stores it.
    pub fn start_path(&self) -> String {
        let start = self.str("start_url");
        let joined = self.url.join(if start.is_empty() { "/" } else { start });
        match joined {
            Ok(u) => match u.query() {
                Some(q) => format!("{}?{q}", u.path()),
                None => u.path().to_string(),
            },
            Err(_) => "/".into(),
        }
    }

    /// Host of the start page including a non default port, as Bubblewrap
    /// derives it. The manifest itself may be served from elsewhere.
    pub fn host(&self) -> String {
        let start = self.str("start_url");
        let url = self
            .url
            .join(if start.is_empty() { "/" } else { start })
            .ok()
            .filter(|u| u.host_str().is_some())
            .unwrap_or_else(|| self.url.clone());
        let host = url.host_str().unwrap_or_default();
        match url.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_string(),
        }
    }
}

/// Local images handed to Bubblewrap: PNG or JPEG of a sensible size.
pub fn check_icon_file(path: &Path) -> Result<(u32, u32)> {
    let meta =
        std::fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    if !meta.is_file() || meta.len() > super::discovery::MAX_ICON {
        bail!("Choose an image file smaller than 10 MiB.");
    }
    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    if !matches!(
        reader.format(),
        Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)
    ) {
        bail!("Icons must be PNG or JPEG images.");
    }
    let (w, h) = reader
        .into_dimensions()
        .context("the image is damaged or unreadable")?;
    if w != h {
        bail!("Icons must be square; this one is {w}×{h}.");
    }
    if !(48..=8192).contains(&w) {
        bail!("Icons must be 48 to 8192 pixels wide (512 or more is best); this one is {w}×{h}.");
    }
    Ok((w, h))
}

// ----- generator -----------------------------------------------------------

pub const DISPLAY_VALUES: [&str; 4] = ["standalone", "fullscreen", "minimal-ui", "browser"];
pub const ORIENTATION_VALUES: [&str; 5] = ["any", "natural", "portrait", "landscape", ""];

#[derive(Clone, Debug, Default)]
pub struct DraftIcon {
    pub src: String,
    pub size: u32,
    pub purpose: String,
}

#[derive(Clone, Debug, Default)]
pub struct ManifestDraft {
    pub name: String,
    pub short_name: String,
    pub description: String,
    pub start_url: String,
    pub scope: String,
    pub display: String,
    pub orientation: String,
    pub theme_color: String,
    pub background_color: String,
    pub lang: String,
    pub categories: Vec<String>,
    pub icons: Vec<DraftIcon>,
    /// (name, URL)
    pub shortcuts: Vec<(String, String)>,
}

impl ManifestDraft {
    pub fn to_json(&self) -> String {
        let mut m = Map::new();
        let mut put = |key: &str, value: &str| {
            if !value.trim().is_empty() {
                m.insert(key.into(), value.trim().into());
            }
        };
        put("name", &self.name);
        put("short_name", &self.short_name);
        put("description", &self.description);
        put("lang", &self.lang);
        put("start_url", &self.start_url);
        put("scope", &self.scope);
        put("display", &self.display);
        put("orientation", &self.orientation);
        put("theme_color", &self.theme_color);
        put("background_color", &self.background_color);
        if !self.categories.is_empty() {
            m.insert("categories".into(), json!(self.categories));
        }
        let icons: Vec<Value> = self
            .icons
            .iter()
            .filter(|i| !i.src.trim().is_empty())
            .map(|i| {
                let kind = match i.src.rsplit('.').next() {
                    Some("svg") => "image/svg+xml",
                    Some("jpg" | "jpeg") => "image/jpeg",
                    Some("webp") => "image/webp",
                    _ => "image/png",
                };
                json!({
                    "src": i.src.trim(),
                    "sizes": format!("{0}x{0}", i.size),
                    "type": kind,
                    "purpose": if i.purpose.is_empty() { "any" } else { &i.purpose },
                })
            })
            .collect();
        if !icons.is_empty() {
            m.insert("icons".into(), icons.into());
        }
        let shortcuts: Vec<Value> = self
            .shortcuts
            .iter()
            .filter(|(n, u)| !n.trim().is_empty() && !u.trim().is_empty())
            .map(|(n, u)| json!({"name": n.trim(), "url": u.trim()}))
            .collect();
        if !shortcuts.is_empty() {
            m.insert("shortcuts".into(), shortcuts.into());
        }
        serde_json::to_string_pretty(&Value::Object(m)).expect("serialisable")
    }

    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.name.trim().is_empty() {
            out.push("A name is required.".into());
        }
        if self.short_name.chars().count() > 12 {
            out.push("Keep the short name within 12 characters.".into());
        }
        if self.start_url.trim().is_empty() {
            out.push("A start URL is required (for example \"/\").".into());
        }
        let scope = self.scope.trim();
        if !scope.is_empty() && !self.start_url.trim().starts_with(scope) {
            out.push("The start URL is outside the scope.".into());
        }
        if !self.display.is_empty() && !DISPLAY_VALUES.contains(&self.display.as_str()) {
            out.push("Unknown display mode.".into());
        }
        for (label, color) in [
            ("Theme", &self.theme_color),
            ("Background", &self.background_color),
        ] {
            if !color.is_empty() && crate::bubblewrap::validation::normalize_color(color).is_err() {
                out.push(format!("{label} colour must look like #336699."));
            }
        }
        let any = |size: u32| {
            self.icons.iter().any(|i| {
                !i.src.trim().is_empty() && i.size >= size && i.purpose.as_str() != "maskable"
            })
        };
        if !any(512) {
            out.push("Add an icon of at least 512×512 (purpose \"any\").".into());
        }
        out
    }
}

pub fn registration_snippet(file_name: &str) -> String {
    let safe: String = file_name
        .chars()
        .filter(|c| !"\"<>&".contains(*c))
        .collect();
    format!("<link rel=\"manifest\" href=\"/{safe}\">")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(json: &str) -> WebManifest {
        WebManifest::parse(
            json,
            Url::parse("https://example.com/pwa/manifest.json").unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn reads_icons_names_and_start_url() {
        let m = manifest(
            r#"{"name":"A very long application name","start_url":"./start?x=1",
            "icons":[{"src":"a.png","sizes":"192x192"},
                     {"src":"/b.png","sizes":"48x48 512x512","purpose":"any maskable"},
                     {"src":"data:image/png;base64,AA","sizes":"1024x1024"}]}"#,
        );
        assert_eq!(m.icons.len(), 2, "data URLs are ignored");
        assert_eq!(m.best_icon("any", 512).unwrap().url.path(), "/b.png");
        assert!(m.best_icon("monochrome", 48).is_none());
        assert_eq!(m.short_name(), "A very long");
        assert_eq!(m.start_path(), "/pwa/start?x=1");
        assert_eq!(m.host(), "example.com");
        let elsewhere = manifest(r#"{"start_url":"https://app.example.org:8443/"}"#);
        assert_eq!(elsewhere.host(), "app.example.org:8443");
        assert!(WebManifest::parse("nonsense", m.url.clone()).is_err());
        assert!(WebManifest::parse("[]", m.url.clone()).is_err());
    }

    #[test]
    fn generator_produces_valid_manifests() {
        let mut draft = ManifestDraft {
            name: "App".into(),
            start_url: "/".into(),
            scope: "/".into(),
            display: "standalone".into(),
            theme_color: "#112233".into(),
            ..Default::default()
        };
        assert!(!draft.problems().is_empty(), "icon missing");
        draft.icons.push(DraftIcon {
            src: "/icon.png".into(),
            size: 512,
            purpose: "any".into(),
        });
        assert!(draft.problems().is_empty(), "{:?}", draft.problems());
        let parsed = manifest(&draft.to_json());
        assert_eq!(parsed.name(), "App");
        assert!(parsed.best_icon("any", 512).is_some());
        assert_eq!(
            registration_snippet("manifest.json"),
            "<link rel=\"manifest\" href=\"/manifest.json\">"
        );
    }

    #[test]
    fn validates_local_icons() {
        let tmp = tempfile::tempdir().unwrap();
        let ok = tmp.path().join("ik ön.png");
        image::RgbaImage::new(512, 512).save(&ok).unwrap();
        assert_eq!(check_icon_file(&ok).unwrap(), (512, 512));
        let wide = tmp.path().join("wide.png");
        image::RgbaImage::new(512, 256).save(&wide).unwrap();
        assert!(check_icon_file(&wide).is_err());
        let fake = tmp.path().join("fake.png");
        std::fs::write(&fake, "not an image").unwrap();
        assert!(check_icon_file(&fake).is_err());
    }
}
