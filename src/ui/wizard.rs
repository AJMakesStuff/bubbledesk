//! The six step "Create Application" wizard.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use adw::prelude::*;
use gtk::cairo;
use serde_json::{json, Map, Value};

use bubbledesk::bubblewrap::cli::Capabilities;
use bubbledesk::bubblewrap::validation as v;
use bubbledesk::bubblewrap::workflow::{self, IconSource, NewProject};
use bubbledesk::credentials::{self, KeyPasswords};
use bubbledesk::pwa::manifest::{check_icon_file, WebManifest};
use bubbledesk::pwa::{diagnostics, discovery};

use super::{job, signing, website, widgets, App, Page};

const STEPS: [&str; 6] = [
    "Website",
    "Information",
    "Appearance",
    "Features",
    "Signing",
    "Review",
];

pub const FEATURES: [(&str, &str, &str); 4] = [
    (
        "locationDelegation",
        "Location delegation",
        "Let the site use the device location through the app's own Android permission",
    ),
    (
        "playBilling",
        "Google Play Billing",
        "Sell digital goods through the Digital Goods API (requires notification delegation)",
    ),
    ("arCore", "ARCore", "Declare augmented reality support"),
    (
        "firstRunFlag",
        "First run flag",
        "Add a query parameter telling the site this is the first launch",
    ),
];

/// Structured settings edited as JSON: `(key, title, help)`.
pub const JSON_OPTIONS: [(&str, &str, &str); 4] = [
    ("shortcuts", "Application shortcuts", "Up to four entries shown when long pressing the icon. Each needs name, shortName, url and chosenIconUrl."),
    ("shareTarget", "Web Share Target", "Lets other apps share content into yours: action, method, enctype and params."),
    ("protocolHandlers", "Protocol handlers", "A list of {\"protocol\": \"web+example\", \"url\": \"https://…?q=%s\"}."),
    ("fileHandlers", "File handlers", "Open files with the app: a list of {\"action\": URL, \"accept\": {mime: [extensions]}}."),
];

fn template(key: &str) -> &'static str {
    match key {
        "shortcuts" => "[\n  {\n    \"name\": \"Open inbox\",\n    \"shortName\": \"Inbox\",\n    \"url\": \"https://example.com/inbox\",\n    \"chosenIconUrl\": \"https://example.com/icon-96.png\"\n  }\n]",
        "shareTarget" => "{\n  \"action\": \"https://example.com/share\",\n  \"method\": \"GET\",\n  \"params\": { \"title\": \"title\", \"text\": \"text\", \"url\": \"url\" }\n}",
        "protocolHandlers" => "[\n  { \"protocol\": \"web+example\", \"url\": \"https://example.com/open?q=%s\" }\n]",
        _ => "[\n  { \"action\": \"https://example.com/open\", \"accept\": { \"text/plain\": [\".txt\"] } }\n]",
    }
}

/// Validate the shape Bubblewrap expects.
fn check_option(key: &str, value: &Value) -> Result<(), String> {
    match key {
        "shareTarget" => {
            if value["action"].as_str().is_none() || !value["params"].is_object() {
                return Err("A share target needs \"action\" and \"params\".".into());
            }
        }
        _ => {
            let Some(list) = value.as_array() else {
                return Err("Enter a JSON list.".into());
            };
            if key == "shortcuts" {
                if list.len() > 4 {
                    return Err("Android shows at most four shortcuts.".into());
                }
                if list.iter().any(|s| {
                    s["name"].as_str().is_none()
                        || s["url"].as_str().is_none()
                        || (s["chosenIconUrl"].as_str().is_none()
                            && s["chosenMonochromeIconUrl"].as_str().is_none())
                }) {
                    return Err("Every shortcut needs name, url and chosenIconUrl.".into());
                }
            }
        }
    }
    Ok(())
}

/// Edit one structured option. An empty text removes it.
pub fn edit_json(
    app: &Rc<App>,
    title: &str,
    key: &'static str,
    current: &str,
    apply: impl Fn(Option<Value>) + 'static,
) {
    let view = widgets::text_view(current, true);
    let scroll = widgets::scroller(&view, 260);
    let (v1, v2) = (view.clone(), view.clone());
    widgets::form(
        app,
        title,
        "Apply",
        |column| {
            column.append(&scroll);
            let flow = widgets::actions(column);
            flow.append(&widgets::button("Insert Example", "", move || {
                v1.buffer().set_text(template(key));
            }));
        },
        move || {
            let text = widgets::view_text(&v2);
            if text.trim().is_empty() {
                apply(None);
                return Ok(());
            }
            let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            check_option(key, &value)?;
            apply(Some(value));
            Ok(())
        },
    );
}

pub fn display_options(caps: Option<&Capabilities>) -> Vec<(String, String)> {
    let found = caps.map(|c| c.display_modes.clone()).unwrap_or_default();
    let values = if found.is_empty() {
        vec!["standalone".into(), "fullscreen".into()]
    } else {
        found
    };
    values
        .into_iter()
        .map(|v| {
            let label = match v.as_str() {
                "standalone" => "Standalone (status and navigation bars)",
                "fullscreen" => "Fullscreen (immersive)",
                "fullscreen-sticky" => "Fullscreen sticky",
                "minimal-ui" => "Minimal UI",
                "browser" => "Browser",
                other => other,
            }
            .to_string();
            (v, label)
        })
        .collect()
}

pub fn orientation_options(caps: Option<&Capabilities>) -> Vec<(String, String)> {
    let found = caps.map(|c| c.orientations.clone()).unwrap_or_default();
    let values = if found.is_empty() {
        vec!["default".into(), "portrait".into(), "landscape".into()]
    } else {
        found
    };
    values.into_iter().map(|v| (v.clone(), v)).collect()
}

pub fn launch_options() -> Vec<(String, String)> {
    [
        ("", "Default"),
        ("navigate-existing", "Navigate the existing window"),
        ("focus-existing", "Focus the existing window"),
        ("navigate-new", "Open a new window"),
        ("auto", "Auto"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect()
}

#[derive(Clone, Copy, PartialEq, Default)]
enum KeyMode {
    #[default]
    New,
    Existing,
}

#[derive(Clone, Default)]
struct Draft {
    site: String,
    manifest_url: String,
    /// `manifest_url` when it was found from the website, not typed.
    discovered_url: String,
    project_name: String,
    parent_dir: String,
    manifest: Option<WebManifest>,
    /// Manifest report shown on the first step.
    report: Vec<diagnostics::Check>,

    name: String,
    short_name: String,
    package_id: String,
    version_name: String,
    version_code: u64,
    host: String,
    start_url: String,
    display: String,
    orientation: String,

    /// Icon field → URL or local path.
    icons: BTreeMap<&'static str, String>,
    colors: BTreeMap<&'static str, String>,
    fade: u64,

    notifications: bool,
    site_settings: bool,
    features: BTreeSet<&'static str>,
    fallback: String,
    launch: String,
    origins: String,
    json_options: BTreeMap<&'static str, Value>,

    key_mode: KeyMode,
    key_path: Option<PathBuf>,
    key_alias: String,
    new_key: Option<(bubbledesk::android::signing::NewKey, KeyPasswords, bool)>,
}

impl Draft {
    fn project_dir(&self) -> PathBuf {
        PathBuf::from(self.parent_dir.trim())
            .join(bubbledesk::util::safe_file_name(&self.project_name))
    }

    /// Fill fields from a freshly downloaded manifest.
    fn adopt(&mut self, m: WebManifest, prefix: &str) {
        self.manifest_url = m.url.to_string();
        self.host = m.host();
        self.name = m.name().chars().take(50).collect();
        self.short_name = m.short_name();
        self.package_id = v::suggest_package_id(&self.host, prefix);
        self.start_url = m.start_path();
        let pick = |value: &str, fallback: &str| {
            v::normalize_color(value).unwrap_or_else(|_| fallback.to_string())
        };
        self.colors
            .insert("themeColor", pick(m.str("theme_color"), "#FFFFFF"));
        self.colors.insert(
            "backgroundColor",
            pick(m.str("background_color"), "#FFFFFF"),
        );
        self.display = match m.str("display") {
            d @ ("standalone" | "fullscreen" | "minimal-ui" | "browser") => d.to_string(),
            _ => "standalone".into(),
        };
        self.orientation = match m.str("orientation") {
            "" => "default".into(),
            o => o.to_string(),
        };
        self.icons.clear();
        for (field, purpose, size) in [
            ("iconUrl", "any", 512),
            ("maskableIconUrl", "maskable", 512),
            ("monochromeIconUrl", "monochrome", 48),
        ] {
            if let Some(icon) = m.best_icon(purpose, size) {
                self.icons.insert(field, icon.url.to_string());
            }
        }
        self.json_options.clear();
        if self.project_name.is_empty() {
            self.project_name = self.name.clone();
        }
        self.manifest = Some(m);
    }

    /// `twa-manifest.json` values chosen in the wizard, limited to what the
    /// installed Bubblewrap understands.
    fn overrides(&self, caps: &Capabilities) -> Map<String, Value> {
        let mut map = Map::new();
        let mut put = |key: &str, value: Value| {
            if caps.manifest_keys.is_empty() || caps.supports(key) {
                map.insert(key.to_string(), value);
            }
        };
        put("name", json!(self.name));
        put("launcherName", json!(self.short_name));
        put("packageId", json!(self.package_id));
        put("host", json!(self.host));
        put("startUrl", json!(self.start_url));
        put("display", json!(self.display));
        put("orientation", json!(self.orientation));
        for (key, value) in &self.colors {
            put(key, json!(value));
        }
        put("splashScreenFadeOutDuration", json!(self.fade));
        put("enableNotifications", json!(self.notifications));
        put("enableSiteSettingsShortcut", json!(self.site_settings));
        put("fallbackType", json!(self.fallback));
        put("launchHandlerClientMode", json!(self.launch));
        let origins: Vec<&str> = self
            .origins
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        put("additionalTrustedOrigins", json!(origins));
        for (key, value) in &self.json_options {
            put(key, value.clone());
        }
        // Removed optional icons must not come back from the manifest.
        for field in ["maskableIconUrl", "monochromeIconUrl"] {
            if self.icons.get(field).is_none_or(|s| s.is_empty()) {
                put(field, Value::Null);
            }
        }
        let features: Map<String, Value> = self
            .features
            .iter()
            .filter(|f| caps.supports_feature(f))
            .map(|f| (f.to_string(), json!({ "enabled": true })))
            .collect();
        put("features", Value::Object(features));
        map.insert("appVersion".into(), json!(self.version_name));
        map.insert("appVersionCode".into(), json!(self.version_code));
        map
    }

    fn icon_sources(&self) -> BTreeMap<String, IconSource> {
        self.icons
            .iter()
            .filter(|(_, s)| !s.is_empty())
            .map(|(field, source)| {
                let src = if source.starts_with("http://") || source.starts_with("https://") {
                    IconSource::Url(source.clone())
                } else {
                    IconSource::File(PathBuf::from(source))
                };
                (field.to_string(), src)
            })
            .collect()
    }

    /// Problems that block leaving `step`.
    fn validate(&self, step: usize) -> Result<(), String> {
        let err = |e: anyhow::Error| e.to_string();
        match step {
            0 => {
                if self.manifest.is_none() {
                    return Err("Load the web app manifest first.".into());
                }
                if self.project_name.trim().is_empty() {
                    return Err("Enter a project name.".into());
                }
                let dir = self.project_dir();
                bubbledesk::util::check_shell_safe_path(&dir).map_err(err)?;
                if dir.join("twa-manifest.json").exists() {
                    return Err(format!("{} already contains a project.", dir.display()));
                }
            }
            1 => {
                if self.name.trim().is_empty() || self.name.chars().count() > 50 {
                    return Err("The application name needs 1–50 characters.".into());
                }
                if self.short_name.trim().is_empty() || self.short_name.chars().count() > 12 {
                    return Err("The short name needs 1–12 characters.".into());
                }
                v::validate_package_id(&self.package_id).map_err(err)?;
                v::validate_version_name(&self.version_name).map_err(err)?;
                v::validate_version_code(self.version_code).map_err(err)?;
                v::validate_host(&self.host).map_err(err)?;
                if !self.start_url.starts_with('/') {
                    return Err("The start URL is a path beginning with \"/\".".into());
                }
            }
            2 => {
                let icon = self.icons.get("iconUrl").map(String::as_str).unwrap_or("");
                if icon.is_empty() {
                    return Err("Choose an application icon (at least 512×512).".into());
                }
                for source in self.icons.values().filter(|s| !s.is_empty()) {
                    if source.starts_with("http://") || source.starts_with("https://") {
                        discovery::parse_web_url(source).map_err(err)?;
                    } else {
                        check_icon_file(std::path::Path::new(source)).map_err(err)?;
                    }
                }
                for value in self.colors.values() {
                    v::normalize_color(value).map_err(err)?;
                }
            }
            3 => {
                if self.features.contains("playBilling") && !self.notifications {
                    return Err("Play Billing requires notification delegation.".into());
                }
            }
            4 if self.key_mode == KeyMode::Existing
                && !self.key_path.as_ref().is_some_and(|p| p.is_file()) =>
            {
                return Err("Choose an existing signing key.".into());
            }
            _ => {}
        }
        Ok(())
    }
}

pub struct Wizard {
    app: Weak<App>,
    root: gtk::Box,
    draft: RefCell<Draft>,
    step: std::cell::Cell<usize>,
    new_key_rows: RefCell<Option<signing::NewKeyRows>>,
}

impl Wizard {
    pub fn new(app: &Rc<App>) -> Rc<Self> {
        let settings = app.settings.borrow().clone();
        let default_key = settings
            .default_signing_key
            .as_ref()
            .and_then(|id| app.keys.borrow().iter().find(|k| &k.id == id).cloned());
        let draft = Draft {
            parent_dir: settings.default_project_dir.display().to_string(),
            version_name: "1.0.0".into(),
            version_code: 1,
            display: "standalone".into(),
            orientation: "default".into(),
            colors: BTreeMap::from([
                ("themeColor", "#FFFFFF".to_string()),
                ("themeColorDark", "#000000".to_string()),
                ("navigationColor", "#000000".to_string()),
                ("backgroundColor", "#FFFFFF".to_string()),
            ]),
            fade: 300,
            notifications: true,
            site_settings: true,
            fallback: "customtabs".into(),
            key_mode: if default_key.is_some() {
                KeyMode::Existing
            } else {
                KeyMode::New
            },
            key_path: default_key.as_ref().map(|k| k.path.clone()),
            key_alias: default_key.map(|k| k.alias).unwrap_or_default(),
            ..Default::default()
        };
        let wizard = Rc::new(Wizard {
            app: Rc::downgrade(app),
            root: gtk::Box::new(gtk::Orientation::Vertical, 0),
            draft: RefCell::new(draft),
            step: Default::default(),
            new_key_rows: RefCell::default(),
        });
        wizard.render();
        wizard
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    /// Show what the installed Bubblewrap supports once it has been found.
    pub fn tools_found(self: &Rc<Self>) {
        if matches!(self.step.get(), 1 | 3) {
            self.render();
        }
    }

    fn go(self: &Rc<Self>, step: usize) {
        self.step.set(step);
        self.render();
    }

    /// Move forward after validating the current step.
    fn next(self: &Rc<Self>) {
        let step = self.step.get();
        let Some(app) = self.app.upgrade() else {
            return;
        };
        if step == 4 && self.draft.borrow().key_mode == KeyMode::New {
            let rows = self.new_key_rows.borrow().clone();
            match rows.map(|r| r.read()) {
                Some(Ok(key)) => {
                    if key.0.path.exists() {
                        widgets::error(&app, "That keystore already exists", "Choose another file name, or select “Use an existing key”. Keys are never overwritten.");
                        return;
                    }
                    let mut d = self.draft.borrow_mut();
                    d.key_path = Some(key.0.path.clone());
                    d.key_alias = key.0.alias.clone();
                    d.new_key = Some(key);
                }
                Some(Err(e)) => {
                    widgets::error(&app, "Check the signing key", &e);
                    return;
                }
                None => return,
            }
        }
        let result = self.draft.borrow().validate(step);
        match result {
            Ok(()) => self.go(step + 1),
            Err(e) => widgets::error(&app, "Please fix this step", &e),
        }
    }

    fn render(self: &Rc<Self>) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        while let Some(child) = self.root.first_child() {
            self.root.remove(&child);
        }
        let step = self.step.get();

        let header = gtk::Box::new(gtk::Orientation::Vertical, 6);
        header.set_margin_top(10);
        header.set_margin_start(16);
        header.set_margin_end(16);
        header.append(
            &gtk::Label::builder()
                .label(format!(
                    "Step {} of {}: {}",
                    step + 1,
                    STEPS.len(),
                    STEPS[step]
                ))
                .css_classes(["title-4"])
                .xalign(0.0)
                .build(),
        );
        let bar = gtk::ProgressBar::new();
        bar.set_fraction((step + 1) as f64 / STEPS.len() as f64);
        header.append(&bar);
        self.root.append(&header);

        let (scroll, column) = widgets::page();
        match step {
            0 => self.website_step(&app, &column),
            1 => self.information_step(&app, &column),
            2 => self.appearance_step(&app, &column),
            3 => self.features_step(&app, &column),
            4 => self.signing_step(&app, &column),
            _ => self.review_step(&column),
        }
        self.root.append(&scroll);

        self.root
            .append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let nav = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        nav.set_margin_top(10);
        nav.set_margin_bottom(10);
        nav.set_margin_start(16);
        nav.set_margin_end(16);
        let w = self.clone();
        let reset = widgets::button("Start Over", "", move || {
            let Some(app) = w.app.upgrade() else { return };
            let a = app.clone();
            widgets::confirm(
                &app,
                "Discard these answers?",
                "Nothing on disk is changed.",
                "Start Over",
                true,
                move || {
                    a.discard_wizard();
                    a.show(Page::Create);
                },
            );
        });
        nav.append(&reset);
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        nav.append(&spacer);
        if step > 0 {
            let w = self.clone();
            nav.append(&widgets::button("Back", "", move || w.go(w.step.get() - 1)));
        }
        let w = self.clone();
        let forward = widgets::button(
            if step == STEPS.len() - 1 {
                "Generate Project"
            } else {
                "Next"
            },
            "",
            move || {
                if w.step.get() == STEPS.len() - 1 {
                    w.generate();
                } else {
                    w.next();
                }
            },
        );
        forward.add_css_class("suggested-action");
        nav.append(&forward);
        self.root.append(&nav);
    }

    fn field(
        self: &Rc<Self>,
        group: &adw::PreferencesGroup,
        title: &str,
        current: &str,
        set: impl Fn(&mut Draft, String) + 'static,
    ) -> adw::EntryRow {
        let w = Rc::downgrade(self);
        widgets::entry(group, title, current, move |value| {
            if let Some(w) = w.upgrade() {
                set(&mut w.draft.borrow_mut(), value);
            }
        })
    }

    // ----- step 1 ------------------------------------------------------------

    fn website_step(self: &Rc<Self>, app: &Rc<App>, column: &gtk::Box) {
        let d = self.draft.borrow().clone();
        let g = widgets::group(column, "Your website", "BubbleDesk looks for the web app manifest linked from the page. You can also enter its URL yourself.");
        let site = self.field(&g, "Website URL", &d.site, |d, v| d.site = v);
        let manifest_row = self.field(
            &g,
            "Web app manifest URL (optional)",
            &d.manifest_url,
            |d, v| {
                if d.manifest.as_ref().is_some_and(|m| m.url.as_str() != v) {
                    d.manifest = None;
                }
                d.manifest_url = v;
            },
        );
        // A manifest found for the previous website does not apply to a new one.
        let w = Rc::downgrade(self);
        site.connect_changed(move |_| {
            let stale = w.upgrade().is_some_and(|w| {
                let d = w.draft.borrow();
                !d.discovered_url.is_empty() && d.manifest_url == d.discovered_url
            });
            if stale {
                manifest_row.set_text("");
            }
        });
        let w = self.clone();
        site.connect_entry_activated(move |_| w.load_manifest());
        let flow = widgets::actions(column);
        let w = self.clone();
        let load = widgets::button("Find Manifest", "", move || w.load_manifest());
        load.add_css_class("suggested-action");
        flow.append(&load);

        if let Some(m) = &d.manifest {
            let g = widgets::group(column, "Discovered application", m.url.as_str());
            let row = widgets::property(&g, "Name", m.name());
            row.add_prefix(&widgets::app_icon(
                &m.best_icon("any", 0)
                    .map(|i| i.url.to_string())
                    .unwrap_or_default(),
                48,
            ));
            widgets::property(&g, "Short name", &m.short_name());
            widgets::property(&g, "Start URL", &m.start_path());
            widgets::property(&g, "Display", m.str("display"));
            widgets::property(&g, "Theme colour", m.str("theme_color"));
            widgets::property(&g, "Background colour", m.str("background_color"));
            widgets::property(&g, "Icons", &m.icons.len().to_string());
            website::check_list(column, "Manifest", &d.report);
            widgets::group(column, "", "A valid manifest does not by itself mean the site meets PWA or Trusted Web Activity requirements. Use the Website Check page and test your app.");
        }

        let g = widgets::group(column, "Project", "");
        self.field(&g, "Project name", &d.project_name, |d, v| {
            d.project_name = v
        });
        let row = self.field(&g, "Create it inside", &d.parent_dir, |d, v| {
            d.parent_dir = v
        });
        widgets::browse_suffix(app, &row, true, "Choose folder");
    }

    fn load_manifest(self: &Rc<Self>) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let d = self.draft.borrow().clone();
        if d.site.trim().is_empty() && d.manifest_url.trim().is_empty() {
            app.toast("Enter the website URL first");
            return;
        }
        app.toast("Looking for the web app manifest…");
        let found_automatically =
            d.manifest_url.trim().is_empty() || d.manifest_url == d.discovered_url;
        let w = self.clone();
        widgets::background(
            move || -> anyhow::Result<(WebManifest, url::Url)> {
                let manifest_url = match d.manifest_url.trim() {
                    "" => {
                        let found = discovery::discover(&d.site)?;
                        found
                            .manifest_url
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "No <link rel=\"manifest\"> was found on {}.",
                                    found.page.url
                                )
                            })?
                            .to_string()
                    }
                    given => given.to_string(),
                };
                let manifest = discovery::load_manifest(&manifest_url)?;
                let site = discovery::parse_web_url(if d.site.trim().is_empty() {
                    manifest.url.as_str()
                } else {
                    &d.site
                })?;
                Ok((manifest, site))
            },
            move |result| {
                let Some(app) = w.app.upgrade() else { return };
                match result {
                    Ok((manifest, site)) => {
                        let prefix = app.settings.borrow().package_prefix.clone();
                        let mut d = w.draft.borrow_mut();
                        d.report = diagnostics::manifest_checks(&manifest, &site);
                        if d.site.trim().is_empty() {
                            d.site = format!("https://{}", manifest.host());
                        }
                        d.adopt(manifest, &prefix);
                        d.discovered_url = if found_automatically {
                            d.manifest_url.clone()
                        } else {
                            String::new()
                        };
                        drop(d);
                        w.render();
                    }
                    Err(e) => no_manifest(&app, &format!("{e:#}")),
                }
            },
        );
    }

    // ----- step 2 ------------------------------------------------------------

    fn information_step(self: &Rc<Self>, app: &Rc<App>, column: &gtk::Box) {
        let d = self.draft.borrow().clone();
        let g = widgets::group(column, "Application", "");
        self.field(&g, "Application name", &d.name, |d, v| d.name = v);
        self.field(
            &g,
            "Short name (up to 12 characters)",
            &d.short_name,
            |d, v| d.short_name = v,
        );
        let package = self.field(&g, "Android package ID", &d.package_id, |d, v| {
            d.package_id = v
        });
        let mark = |row: &adw::EntryRow| match v::validate_package_id(&row.text()) {
            Ok(()) => {
                row.remove_css_class("error");
                row.set_tooltip_text(Some(
                    "Valid package ID. It cannot be changed after publishing.",
                ));
            }
            Err(e) => {
                row.add_css_class("error");
                row.set_tooltip_text(Some(&e.to_string()));
            }
        };
        mark(&package);
        package.connect_changed(mark);
        self.field(&g, "Version name", &d.version_name, |d, v| {
            d.version_name = v
        });
        let code = adw::SpinRow::with_range(1.0, v::MAX_VERSION_CODE as f64, 1.0);
        code.set_title("Version code");
        code.set_subtitle("A whole number that increases with every release");
        code.set_value(d.version_code as f64);
        let w = Rc::downgrade(self);
        code.connect_value_notify(move |s| {
            if let Some(w) = w.upgrade() {
                w.draft.borrow_mut().version_code = s.value() as u64;
            }
        });
        g.add(&code);

        let g = widgets::group(
            column,
            "Website and navigation",
            "Pages outside this host open with browser controls.",
        );
        self.field(&g, "Website host", &d.host, |d, v| d.host = v);
        self.field(&g, "Start URL path", &d.start_url, |d, v| d.start_url = v);
        let caps = app
            .tools
            .borrow()
            .bubblewrap
            .as_ref()
            .map(|b| b.capabilities.clone());
        let w = self.clone();
        widgets::combo(
            &g,
            "Display mode",
            "How much system and browser UI is shown",
            &display_options(caps.as_ref()),
            &d.display,
            move |v| {
                w.draft.borrow_mut().display = v;
            },
        );
        let w = self.clone();
        widgets::combo(
            &g,
            "Screen orientation",
            "Lock the orientation, or leave it to the device",
            &orientation_options(caps.as_ref()),
            &d.orientation,
            move |v| {
                w.draft.borrow_mut().orientation = v;
            },
        );
    }

    // ----- step 3 ------------------------------------------------------------

    fn appearance_step(self: &Rc<Self>, app: &Rc<App>, column: &gtk::Box) {
        let d = self.draft.borrow().clone();
        let preview = Preview::new(&d);
        let g = widgets::group(column, "Icons", "An image URL or a local PNG/JPEG file. Values come from your manifest when it provides them.");
        for (title, field) in [
            ("Application icon (required, 512×512+)", "iconUrl"),
            ("Maskable icon", "maskableIconUrl"),
            ("Monochrome icon", "monochromeIconUrl"),
        ] {
            let current = d.icons.get(field).cloned().unwrap_or_default();
            let row = self.field(&g, title, &current, move |d, v| {
                d.icons.insert(field, v.trim().to_string());
            });
            let (a, r) = (app.clone(), row.clone());
            row.add_suffix(&widgets::icon_button(
                "folder-open-symbolic",
                "Choose a local image",
                move || {
                    let (a2, r) = (a.clone(), r.clone());
                    widgets::pick_file(
                        &a,
                        "Choose an icon",
                        &["image/png", "image/jpeg"],
                        move |path| match check_icon_file(&path) {
                            Ok(_) => r.set_text(&path.to_string_lossy()),
                            Err(e) => {
                                widgets::error(&a2, "Cannot use this icon", &format!("{e:#}"))
                            }
                        },
                    );
                },
            ));
            if let Some(manifest) = &d.manifest {
                if !manifest.icons.is_empty() {
                    let (a, r, icons) = (app.clone(), row.clone(), manifest.icons.clone());
                    row.add_suffix(&widgets::icon_button(
                        "web-browser-symbolic",
                        "Choose from the website manifest",
                        move || {
                            choose_manifest_icon(&a, &icons, &r);
                        },
                    ));
                }
            }
            if field == "iconUrl" {
                let p = preview.clone();
                row.connect_apply(move |r| p.load_icon(&r.text()));
                row.set_show_apply_button(true);
                let p = preview.clone();
                row.connect_changed(move |r| {
                    let text = r.text();
                    // Complete values (picked files or URLs) update at once.
                    if std::path::Path::new(text.as_str()).is_file()
                        || [".png", ".jpg", ".jpeg", ".webp"]
                            .iter()
                            .any(|e| text.ends_with(e))
                    {
                        p.load_icon(&text);
                    }
                });
            }
        }

        let g = widgets::group(column, "Colours", "");
        for (title, key) in [
            ("Theme / status bar colour", "themeColor"),
            ("Dark theme colour", "themeColorDark"),
            ("Navigation bar colour", "navigationColor"),
            ("Splash screen background", "backgroundColor"),
        ] {
            let current = d.colors.get(key).cloned().unwrap_or_default();
            let (w, p) = (self.clone(), preview.clone());
            widgets::color(&g, title, &current, move |value| {
                let normal = v::normalize_color(&value).unwrap_or(value);
                w.draft.borrow_mut().colors.insert(key, normal);
                p.update(&w.draft.borrow());
            });
        }
        let fade = adw::SpinRow::with_range(0.0, 5000.0, 50.0);
        fade.set_title("Splash screen fade (milliseconds)");
        fade.set_value(d.fade as f64);
        let w = Rc::downgrade(self);
        fade.connect_value_notify(move |s| {
            if let Some(w) = w.upgrade() {
                w.draft.borrow_mut().fade = s.value() as u64;
            }
        });
        g.add(&fade);

        widgets::group(
            column,
            "Preview",
            "Illustrative only — not an exact Android render.",
        );
        column.append(&preview.area);
    }

    // ----- step 4 ------------------------------------------------------------

    fn features_step(self: &Rc<Self>, app: &Rc<App>, column: &gtk::Box) {
        let d = self.draft.borrow().clone();
        let caps = app
            .tools
            .borrow()
            .bubblewrap
            .as_ref()
            .map(|b| b.capabilities.clone());
        let Some(caps) = caps else {
            widgets::group(
                column,
                "Bubblewrap is not installed",
                "Install it on the Dependencies page to see the options your version supports.",
            );
            return;
        };
        let g = widgets::group(
            column,
            "Android features",
            "Only options understood by your installed Bubblewrap are shown.",
        );
        let toggle = |key: &str, title: &str, help: &str, on: bool, set: fn(&mut Draft, bool)| {
            if caps.supports(key) {
                let w = self.clone();
                widgets::switch(&g, title, help, on, move |v| {
                    set(&mut w.draft.borrow_mut(), v)
                });
            }
        };
        toggle(
            "enableNotifications",
            "Notification delegation",
            "Show the site's web push notifications as Android notifications",
            d.notifications,
            |d, v| d.notifications = v,
        );
        toggle(
            "enableSiteSettingsShortcut",
            "Site settings shortcut",
            "Long pressing the icon offers the site's settings",
            d.site_settings,
            |d, v| d.site_settings = v,
        );
        for (name, title, help) in FEATURES {
            if !caps.supports_feature(name) {
                continue;
            }
            let w = self.clone();
            widgets::switch(&g, title, help, d.features.contains(name), move |on| {
                let mut d = w.draft.borrow_mut();
                if on {
                    d.features.insert(name);
                } else {
                    d.features.remove(name);
                }
            });
        }

        let g = widgets::group(column, "Behaviour", "");
        if caps.supports("fallbackType") {
            let w = self.clone();
            widgets::combo(
                &g,
                "Fallback display",
                "Used when a Trusted Web Activity is not available",
                &[
                    ("customtabs".into(), "Custom Tabs".into()),
                    ("webview".into(), "WebView".into()),
                ],
                &d.fallback,
                move |v| w.draft.borrow_mut().fallback = v,
            );
        }
        if caps.supports("launchHandlerClientMode") {
            let w = self.clone();
            widgets::combo(
                &g,
                "Launch handler",
                "Which window handles a new launch",
                &launch_options(),
                &d.launch,
                move |v| {
                    w.draft.borrow_mut().launch = v;
                },
            );
        }
        if caps.supports("additionalTrustedOrigins") {
            self.field(
                &g,
                "Additional trusted hosts (comma separated)",
                &d.origins,
                |d, v| d.origins = v,
            );
        }

        let g = widgets::group(column, "Integrations", "If left unset, Bubblewrap takes shortcuts, share target and handlers from your web manifest.");
        for (key, title, help) in JSON_OPTIONS {
            if !caps.supports(key) {
                continue;
            }
            let current = d.json_options.get(key);
            let row = widgets::row(
                title,
                &format!(
                    "{help}\n{}",
                    if current.is_some() {
                        "Configured here"
                    } else {
                        "From the web manifest"
                    }
                ),
            );
            let text = current
                .map(|v| serde_json::to_string_pretty(v).unwrap_or_default())
                .unwrap_or_default();
            let (w, a) = (self.clone(), app.clone());
            row.add_suffix(&widgets::button("Edit…", "", move || {
                let w2 = w.clone();
                edit_json(&a, title, key, &text, move |value| {
                    {
                        let mut d = w2.draft.borrow_mut();
                        match value {
                            Some(v) => d.json_options.insert(key, v),
                            None => d.json_options.remove(key),
                        };
                    }
                    w2.render();
                });
            }));
            g.add(&row);
        }
    }

    // ----- step 5 ------------------------------------------------------------

    fn signing_step(self: &Rc<Self>, app: &Rc<App>, column: &gtk::Box) {
        let d = self.draft.borrow().clone();
        self.new_key_rows.borrow_mut().take();
        // The new key form repeats the warning itself.
        let warning = if d.key_mode == KeyMode::New {
            ""
        } else {
            signing::KEY_WARNING
        };
        let g = widgets::group(column, "Signing", warning);
        let w = self.clone();
        widgets::combo(
            &g,
            "Signing key",
            "",
            &[
                ("new".into(), "Generate a new key".into()),
                ("existing".into(), "Use an existing or saved key".into()),
            ],
            if d.key_mode == KeyMode::New {
                "new"
            } else {
                "existing"
            },
            move |v| {
                {
                    let mut d = w.draft.borrow_mut();
                    d.key_mode = if v == "new" {
                        KeyMode::New
                    } else {
                        KeyMode::Existing
                    };
                    d.key_path = None;
                    d.key_alias.clear();
                    d.new_key = None;
                }
                // Rebuild after the combo row has finished its own update.
                let w = w.clone();
                gtk::glib::idle_add_local_once(move || w.render());
            },
        );
        if d.key_mode == KeyMode::New {
            let directory = d
                .new_key
                .as_ref()
                .and_then(|k| k.0.path.parent().map(|p| p.to_path_buf()))
                .unwrap_or_else(|| d.project_dir());
            let rows = signing::NewKeyRows::new(app, column, &directory, "android.keystore");
            // Restore earlier answers when navigating back.
            if let Some((key, pw, remember)) = &d.new_key {
                if let Some(name) = key.path.file_name() {
                    rows.file.set_text(&name.to_string_lossy());
                }
                rows.alias.set_text(&key.alias);
                rows.store.set_text(&pw.store);
                rows.store_again.set_text(&pw.store);
                rows.key.set_text(&pw.key);
                rows.full_name.set_text(&key.full_name);
                rows.unit.set_text(&key.organizational_unit);
                rows.organization.set_text(&key.organization);
                rows.country.set_text(&key.country);
                rows.years.set_value(f64::from(key.validity_days / 365));
                rows.remember.set_active(*remember);
            }
            *self.new_key_rows.borrow_mut() = Some(rows);
        } else {
            let g = widgets::group(
                column,
                "Selected key",
                "Passwords are asked for when you build, unless saved in the keyring.",
            );
            widgets::property(
                &g,
                "Keystore",
                &d.key_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
            );
            widgets::property(&g, "Alias", &d.key_alias);
            let flow = widgets::actions(column);
            let (w, a) = (self.clone(), app.clone());
            flow.append(&widgets::button(
                "Choose Key…",
                "Saved keys or import a keystore",
                move || {
                    let w2 = w.clone();
                    signing::choose_key(&a, move |record| {
                        {
                            let mut d = w2.draft.borrow_mut();
                            d.key_path = Some(record.path.clone());
                            d.key_alias = record.alias.clone();
                        }
                        w2.render();
                    });
                },
            ));
        }
    }

    // ----- step 6 ------------------------------------------------------------

    fn review_step(self: &Rc<Self>, column: &gtk::Box) {
        let d = self.draft.borrow().clone();
        let section = |title: &str, step: usize, rows: Vec<(&str, String)>| {
            let g = widgets::group(column, title, "");
            let w = self.clone();
            g.set_header_suffix(Some(&widgets::button("Edit", "", move || w.go(step))));
            for (label, value) in rows {
                widgets::property(&g, label, &value);
            }
        };
        section(
            "Website",
            0,
            vec![
                ("Website URL", d.site.clone()),
                ("Manifest URL", d.manifest_url.clone()),
                ("Project location", d.project_dir().display().to_string()),
            ],
        );
        section(
            "Application",
            1,
            vec![
                ("Name", d.name.clone()),
                ("Short name", d.short_name.clone()),
                ("Package ID", d.package_id.clone()),
                (
                    "Version",
                    format!("{} (code {})", d.version_name, d.version_code),
                ),
                ("Host and start URL", format!("{}{}", d.host, d.start_url)),
                (
                    "Display and orientation",
                    format!("{}, {}", d.display, d.orientation),
                ),
            ],
        );
        let icon = |f: &str| d.icons.get(f).cloned().unwrap_or_default();
        section(
            "Appearance",
            2,
            vec![
                ("Application icon", icon("iconUrl")),
                ("Maskable icon", icon("maskableIconUrl")),
                ("Monochrome icon", icon("monochromeIconUrl")),
                (
                    "Colours",
                    d.colors
                        .iter()
                        .map(|(k, v)| format!("{k} {v}"))
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
            ],
        );
        section(
            "Features",
            3,
            vec![
                (
                    "Notifications",
                    if d.notifications { "Delegated" } else { "Off" }.into(),
                ),
                (
                    "Extra features",
                    d.features.iter().copied().collect::<Vec<_>>().join(", "),
                ),
                ("Fallback", d.fallback.clone()),
            ],
        );
        section(
            "Signing",
            4,
            vec![
                (
                    "Key",
                    if d.key_mode == KeyMode::New {
                        "A new key will be generated"
                    } else {
                        "Existing key"
                    }
                    .into(),
                ),
                (
                    "Keystore",
                    d.key_path
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                ),
                ("Alias", d.key_alias.clone()),
            ],
        );
    }

    fn generate(self: &Rc<Self>) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        for step in 0..5 {
            let result = self.draft.borrow().validate(step);
            if let Err(e) = result {
                widgets::error(&app, "Please fix an earlier step", &e);
                self.go(step);
                return;
            }
        }
        let wizard = self.clone();
        app.with_tools(move |app| wizard.start_generation(app));
    }

    fn start_generation(self: &Rc<Self>, app: &Rc<App>) {
        let Some(bw) = app.bubblewrap() else { return };
        let d = self.draft.borrow().clone();
        let Some(key_path) = d.key_path.clone() else {
            widgets::error(app, "No signing key", "Complete the signing step.");
            return;
        };
        let new_key = if d.key_mode == KeyMode::New {
            d.new_key.clone()
        } else {
            None
        };
        let tool = match &new_key {
            Some(_) => match signing::keytool(app) {
                Some(t) => Some(t),
                None => return,
            },
            None => None,
        };
        let request = NewProject {
            directory: d.project_dir(),
            manifest_url: d.manifest_url.clone(),
            overrides: d.overrides(&bw.capabilities),
            icons: d.icon_sources(),
            key_path: key_path.clone(),
            key_alias: d.key_alias.clone(),
        };
        let directory = request.directory.clone();
        let alias = d.key_alias.clone();
        let key_to_create = new_key.clone();
        let wizard = self.clone();
        // Set once the new keystore exists and its passwords are known to work.
        let key_ready = Arc::new(AtomicBool::new(false));
        let ready = key_ready.clone();
        job::run(
            app,
            "Generating the Android project",
            false,
            move |ctx| {
                let mut certificate = None;
                if let (Some((key, pw, _)), Some(tool)) = (&key_to_create, tool) {
                    // A previous attempt may have created it already.
                    if !key.path.exists() {
                        ctx.step("Creating the signing key");
                        tool.generate(key, pw)?;
                    }
                    certificate = Some(tool.verify(&key.path, &key.alias, pw)?);
                    ready.store(true, Ordering::SeqCst);
                }
                workflow::generate_project(&bw, &request, ctx)?;
                Ok(certificate)
            },
            move |app, result, report| {
                // Register a created key even when generation failed later.
                if let Some((key, pw, remember)) = &new_key {
                    if key_ready.load(Ordering::SeqCst) {
                        // It exists now, so a retry uses it as an existing key.
                        {
                            let mut d = wizard.draft.borrow_mut();
                            d.key_mode = KeyMode::Existing;
                            d.new_key = None;
                        }
                        let id = signing::ensure_record(app, &key.path, &key.alias);
                        if *remember {
                            if let Err(e) = credentials::store(&id, pw) {
                                app.toast(&format!("{e:#}"));
                            }
                        }
                    }
                }
                match result {
                    Ok(certificate) => {
                        if let Some(info) = certificate {
                            signing::cache_certificate(app, &key_path, &alias, &info);
                        }
                        let added = app.registry.borrow_mut().add(&directory);
                        match added {
                            Ok(id) => {
                                let key_id =
                                    signing::record_for(app, &key_path, &alias).map(|r| r.id);
                                if let Some(e) = app.registry.borrow_mut().get_mut(&id) {
                                    e.signing_key = key_id;
                                }
                                app.save_registry();
                                app.discard_wizard();
                                app.show(Page::Project(id, "build"));
                                app.toast("Project generated. You can build it now.");
                            }
                            Err(e) => {
                                widgets::error(app, "Could not add the project", &format!("{e:#}"))
                            }
                        }
                    }
                    Err(e) if !report.cancelled => {
                        let hint = if directory.join("twa-manifest.json").exists() {
                            format!("\n\nPartial files are in {}. Import that folder to repair it, or choose another project name.", directory.display())
                        } else {
                            String::new()
                        };
                        widgets::error(app, "Project generation failed", &format!("{e:#}{hint}"));
                        wizard.render();
                    }
                    Err(_) => {}
                }
            },
        );
    }
}

fn no_manifest(app: &Rc<App>, detail: &str) {
    let dialog = adw::AlertDialog::new(
        Some("No usable web app manifest"),
        Some(&format!(
            "{detail}\n\nBubblewrap needs a manifest served by your website. You can enter its URL manually, or create one with the generator, upload it to your site and link it from your pages."
        )),
    );
    dialog.add_response("close", "Close");
    dialog.add_response("generator", "Open Manifest Generator");
    let a = app.clone();
    dialog.connect_response(None, move |_, r| {
        if r == "generator" {
            a.show(Page::Generator);
        }
    });
    dialog.present(Some(&app.window));
}

fn choose_manifest_icon(
    app: &Rc<App>,
    icons: &[bubbledesk::pwa::manifest::Icon],
    row: &adw::EntryRow,
) {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
    column.set_margin_top(12);
    column.set_margin_bottom(18);
    column.set_margin_start(16);
    column.set_margin_end(16);
    let g = widgets::group(&column, "", "");
    let dialog = adw::Dialog::builder()
        .title("Icons in the manifest")
        .content_width(560)
        .content_height(460)
        .build();
    for icon in icons {
        let url = icon.url.to_string();
        let r = widgets::row(
            &format!("{0}×{0} · {1}", icon.size, icon.purposes.join(" ")),
            &url,
        );
        r.set_subtitle_selectable(false);
        r.add_prefix(&widgets::app_icon(&url, 40));
        r.set_activatable(true);
        let (d, target) = (dialog.clone(), row.clone());
        r.connect_activated(move |_| {
            target.set_text(&url);
            d.close();
        });
        g.add(&r);
    }
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&gtk::ScrolledWindow::builder().child(&column).build()));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(&app.window));
}

// ----- phone preview -----------------------------------------------------------

#[derive(Default)]
struct PreviewState {
    name: String,
    short_name: String,
    theme: String,
    navigation: String,
    background: String,
    icon: Option<cairo::ImageSurface>,
    wanted: String,
}

#[derive(Clone)]
struct Preview {
    area: gtk::DrawingArea,
    state: Rc<RefCell<PreviewState>>,
}

fn rgb(hex: &str) -> (f64, f64, f64) {
    let c = v::normalize_color(hex).unwrap_or_else(|_| "#888888".into());
    let part = |i: usize| f64::from(u8::from_str_radix(&c[i..i + 2], 16).unwrap_or(0)) / 255.0;
    (part(1), part(3), part(5))
}

/// Black or white, whichever reads better on `background`.
fn ink(background: (f64, f64, f64)) -> (f64, f64, f64) {
    let (r, g, b) = background;
    if 0.299 * r + 0.587 * g + 0.114 * b > 0.55 {
        (0.0, 0.0, 0.0)
    } else {
        (1.0, 1.0, 1.0)
    }
}

/// Decode untrusted image bytes into a small premultiplied cairo surface.
fn surface(bytes: &[u8]) -> Option<(Vec<u8>, i32)> {
    const EDGE: u32 = 96;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    reader.limits(limits);
    let small = reader
        .decode()
        .ok()?
        .resize_exact(EDGE, EDGE, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let mut data = Vec::with_capacity((EDGE * EDGE * 4) as usize);
    for p in small.pixels() {
        let [r, g, b, a] = p.0;
        let mul = |c: u8| (u16::from(c) * u16::from(a) / 255) as u8;
        let argb = u32::from_be_bytes([a, mul(r), mul(g), mul(b)]);
        data.extend_from_slice(&argb.to_ne_bytes());
    }
    Some((data, EDGE as i32))
}

impl Preview {
    fn new(draft: &Draft) -> Self {
        let area = gtk::DrawingArea::builder()
            .content_width(440)
            .content_height(400)
            .halign(gtk::Align::Center)
            .build();
        area.update_property(&[gtk::accessible::Property::Label(
            "Illustrative preview of the launcher and splash screen",
        )]);
        let state: Rc<RefCell<PreviewState>> = Rc::default();
        let drawn = state.clone();
        area.set_draw_func(move |_, cr, _, _| {
            // A drawing error only affects this decoration.
            let _ = draw(cr, &drawn.borrow());
        });
        let preview = Self { area, state };
        preview.update(draft);
        preview.load_icon(draft.icons.get("iconUrl").map(String::as_str).unwrap_or(""));
        preview
    }

    fn update(&self, d: &Draft) {
        let color = |k: &str| d.colors.get(k).cloned().unwrap_or_default();
        {
            let mut s = self.state.borrow_mut();
            s.name = d.name.clone();
            s.short_name = d.short_name.clone();
            s.theme = color("themeColor");
            s.navigation = color("navigationColor");
            s.background = color("backgroundColor");
        }
        self.area.queue_draw();
    }

    fn load_icon(&self, source: &str) {
        let source = source.trim().to_string();
        if self.state.borrow().wanted == source {
            return;
        }
        self.state.borrow_mut().wanted = source.clone();
        let (state, area, wanted) = (self.state.clone(), self.area.clone(), source.clone());
        widgets::background(
            move || {
                let bytes = if source.starts_with("http://") || source.starts_with("https://") {
                    discovery::fetch(&source, discovery::MAX_ICON).ok()?.body
                } else {
                    check_icon_file(std::path::Path::new(&source)).ok()?;
                    std::fs::read(&source).ok()?
                };
                surface(&bytes)
            },
            move |decoded| {
                // Ignore results for a value that has since changed.
                if state.borrow().wanted != wanted {
                    return;
                }
                state.borrow_mut().icon = decoded.and_then(|(data, edge)| {
                    cairo::ImageSurface::create_for_data(
                        data,
                        cairo::Format::ARgb32,
                        edge,
                        edge,
                        edge * 4,
                    )
                    .ok()
                });
                area.queue_draw();
            },
        );
    }
}

fn rounded(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    use std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

fn centered(cr: &cairo::Context, text: &str, x: f64, y: f64) -> Result<(), cairo::Error> {
    let short: String = text.chars().take(22).collect();
    let e = cr.text_extents(&short)?;
    cr.move_to(x - e.width() / 2.0 - e.x_bearing(), y);
    cr.show_text(&short)
}

fn draw_icon(
    cr: &cairo::Context,
    s: &PreviewState,
    x: f64,
    y: f64,
    size: f64,
) -> Result<(), cairo::Error> {
    cr.save()?;
    rounded(cr, x, y, size, size, size * 0.24);
    cr.clip();
    match &s.icon {
        Some(icon) => {
            let scale = size / f64::from(icon.width());
            cr.translate(x, y);
            cr.scale(scale, scale);
            cr.set_source_surface(icon, 0.0, 0.0)?;
            cr.paint()?;
        }
        None => {
            cr.set_source_rgb(0.6, 0.6, 0.62);
            cr.paint()?;
        }
    }
    cr.restore()
}

fn draw(cr: &cairo::Context, s: &PreviewState) -> Result<(), cairo::Error> {
    const W: f64 = 200.0;
    const H: f64 = 370.0;
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
    for (index, launcher) in [true, false].into_iter().enumerate() {
        let x = 10.0 + index as f64 * (W + 20.0);
        let y = 4.0;
        rounded(cr, x, y, W, H, 22.0);
        cr.set_source_rgb(0.12, 0.12, 0.13);
        cr.fill()?;
        let (sx, sy, sw, sh) = (x + 8.0, y + 8.0, W - 16.0, H - 16.0);
        cr.save()?;
        rounded(cr, sx, sy, sw, sh, 16.0);
        cr.clip();
        let background = if launcher {
            (0.22, 0.32, 0.45)
        } else {
            rgb(&s.background)
        };
        cr.set_source_rgb(background.0, background.1, background.2);
        cr.paint()?;
        let status = if launcher { background } else { rgb(&s.theme) };
        cr.set_source_rgb(status.0, status.1, status.2);
        cr.rectangle(sx, sy, sw, 24.0);
        cr.fill()?;
        let text = ink(status);
        cr.set_source_rgb(text.0, text.1, text.2);
        cr.set_font_size(11.0);
        cr.move_to(sx + 12.0, sy + 16.0);
        cr.show_text("12:00")?;
        let navigation = rgb(&s.navigation);
        cr.set_source_rgb(navigation.0, navigation.1, navigation.2);
        cr.rectangle(sx, sy + sh - 30.0, sw, 30.0);
        cr.fill()?;
        let handle = ink(navigation);
        cr.set_source_rgb(handle.0, handle.1, handle.2);
        rounded(cr, sx + sw / 2.0 - 30.0, sy + sh - 17.0, 60.0, 4.0, 2.0);
        cr.fill()?;
        if launcher {
            draw_icon(cr, s, sx + 24.0, sy + 48.0, 52.0)?;
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.set_font_size(11.0);
            centered(cr, &s.short_name, sx + 50.0, sy + 116.0)?;
        } else {
            draw_icon(cr, s, sx + sw / 2.0 - 40.0, sy + sh / 2.0 - 60.0, 80.0)?;
            let text = ink(background);
            cr.set_source_rgb(text.0, text.1, text.2);
            cr.set_font_size(13.0);
            centered(cr, &s.name, sx + sw / 2.0, sy + sh / 2.0 + 44.0)?;
        }
        cr.restore()?;
        cr.set_source_rgb(0.5, 0.5, 0.52);
        cr.set_font_size(11.0);
        centered(
            cr,
            if launcher {
                "Launcher"
            } else {
                "Splash screen"
            },
            x + W / 2.0,
            y + H + 18.0,
        )?;
    }
    Ok(())
}
