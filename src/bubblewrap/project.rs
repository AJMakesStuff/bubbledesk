//! The `twa-manifest.json` of a Bubblewrap project. The file is edited as a
//! JSON tree so properties unknown to BubbleDesk are always preserved.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{Map, Value};
use sha1::{Digest, Sha1};

use crate::util::{atomic_write, hex};

pub const MANIFEST_FILE: &str = "twa-manifest.json";
pub const CHECKSUM_FILE: &str = "manifest-checksum.txt";
/// BubbleDesk's own folder inside a project (backups and local icons).
pub const APP_DIR: &str = ".bubbledesk";
const KEPT_BACKUPS: usize = 30;

pub const ICON_FIELDS: [&str; 3] = ["iconUrl", "maskableIconUrl", "monochromeIconUrl"];

#[derive(Clone, Debug)]
pub struct TwaProject {
    pub dir: PathBuf,
    pub json: Map<String, Value>,
}

/// Apply what changed between `base` and `edited` on top of `disk`, so saving
/// an editor does not undo changes made to the file in the meantime.
pub fn merge_edits(
    base: &Map<String, Value>,
    edited: &Map<String, Value>,
    disk: &Map<String, Value>,
) -> Map<String, Value> {
    let mut out = disk.clone();
    for (key, value) in edited {
        if base.get(key) != Some(value) {
            out.insert(key.clone(), value.clone());
        }
    }
    for key in base.keys().filter(|k| !edited.contains_key(*k)) {
        out.shift_remove(key);
    }
    out
}

pub fn parse_manifest(text: &str) -> Result<Map<String, Value>> {
    match serde_json::from_str(text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => bail!("{MANIFEST_FILE} must contain a JSON object."),
        Err(e) => bail!("{MANIFEST_FILE} is not valid JSON: {e}"),
    }
}

impl TwaProject {
    pub fn manifest_path(dir: &Path) -> PathBuf {
        dir.join(MANIFEST_FILE)
    }

    pub fn is_project(dir: &Path) -> bool {
        Self::manifest_path(dir).is_file()
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let path = Self::manifest_path(dir);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            json: parse_manifest(&text)?,
        })
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(&self.json).expect("JSON maps always serialise")
    }

    /// Save, first keeping a copy of what was on disk.
    pub fn save(&self) -> Result<()> {
        let text = self.to_text();
        let path = Self::manifest_path(&self.dir);
        if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
            return Ok(());
        }
        self.backup()?;
        atomic_write(&path, text.as_bytes())
    }

    pub fn str(&self, key: &str) -> &str {
        self.json.get(key).and_then(Value::as_str).unwrap_or("")
    }
    pub fn bool(&self, key: &str, default: bool) -> bool {
        self.json
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(default)
    }
    pub fn number(&self, key: &str) -> Option<u64> {
        self.json.get(key).and_then(Value::as_u64)
    }

    /// Set a string; an empty value removes an optional property.
    pub fn set_str(&mut self, key: &str, value: &str) {
        if value.is_empty() {
            self.json.remove(key);
        } else {
            self.json.insert(key.into(), value.into());
        }
    }
    pub fn set(&mut self, key: &str, value: impl Into<Value>) {
        self.json.insert(key.into(), value.into());
    }

    pub fn version_name(&self) -> &str {
        let v = self.str("appVersion");
        if v.is_empty() {
            self.str("appVersionName")
        } else {
            v
        }
    }
    pub fn version_code(&self) -> u64 {
        self.number("appVersionCode").unwrap_or(1)
    }
    pub fn set_version(&mut self, name: &str, code: u64) {
        self.set("appVersion", name);
        self.set("appVersionCode", code);
        if self.json.contains_key("appVersionName") {
            self.set("appVersionName", name);
        }
    }

    pub fn key_path(&self) -> Option<PathBuf> {
        let raw = self.json.get("signingKey")?.get("path")?.as_str()?;
        let path = Path::new(raw);
        Some(if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.dir.join(path.strip_prefix("./").unwrap_or(path))
        })
    }
    pub fn key_alias(&self) -> &str {
        self.json
            .get("signingKey")
            .and_then(|k| k.get("alias"))
            .and_then(Value::as_str)
            .unwrap_or("")
    }
    pub fn set_signing_key(&mut self, path: &Path, alias: &str) {
        let entry = self
            .json
            .entry("signingKey")
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        if let Some(map) = entry.as_object_mut() {
            map.insert("path".into(), path.to_string_lossy().into_owned().into());
            map.insert("alias".into(), alias.into());
        }
    }

    pub fn feature_enabled(&self, name: &str) -> bool {
        self.json
            .get("features")
            .and_then(|f| f.get(name))
            .and_then(|f| f.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
    pub fn set_feature(&mut self, name: &str, enabled: bool) {
        let features = self
            .json
            .entry("features")
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(features) = features.as_object_mut() else {
            return;
        };
        if let Some(existing) = features.get_mut(name).and_then(Value::as_object_mut) {
            existing.insert("enabled".into(), enabled.into());
        } else if enabled {
            features.insert(name.into(), serde_json::json!({ "enabled": true }));
        }
    }

    /// Certificate fingerprints recorded for Digital Asset Links.
    pub fn fingerprints(&self) -> Vec<(String, String)> {
        self.json
            .get("fingerprints")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|f| {
                        Some((
                            f.get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            f.get("value")?.as_str()?.to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn website_url(&self) -> String {
        let host = self.str("host");
        if host.is_empty() {
            return String::new();
        }
        let start = self.str("startUrl");
        format!(
            "https://{host}{}{start}",
            if start.starts_with('/') { "" } else { "/" }
        )
    }

    /// Rules Bubblewrap itself would reject.
    pub fn problems(&self) -> Vec<String> {
        use super::validation as v;
        let mut out = Vec::new();
        if let Err(e) = v::validate_package_id(self.str("packageId")) {
            out.push(e.to_string());
        }
        if let Err(e) = v::validate_host(self.str("host")) {
            out.push(e.to_string());
        }
        if self.str("name").is_empty() || self.str("name").chars().count() > 50 {
            out.push("The application name needs 1–50 characters.".into());
        }
        if self.str("launcherName").chars().count() > 12 {
            out.push("The short name can be at most 12 characters.".into());
        }
        if self.str("startUrl").is_empty() {
            out.push("The start URL is empty (use \"/\").".into());
        }
        if self.str("iconUrl").is_empty() {
            out.push("An application icon is required.".into());
        }
        if let Err(e) = v::validate_version_name(self.version_name()) {
            out.push(e.to_string());
        }
        if let Err(e) = v::validate_version_code(self.version_code()) {
            out.push(e.to_string());
        }
        if self.feature_enabled("playBilling") && !self.bool("enableNotifications", false) {
            out.push("Play Billing requires notification delegation.".into());
        }
        out
    }

    // ----- backups ---------------------------------------------------------

    fn backup_dir(&self) -> PathBuf {
        self.dir.join(APP_DIR).join("backups")
    }

    /// Copy the on-disk manifest aside. Returns `None` if there is none yet.
    pub fn backup(&self) -> Result<Option<PathBuf>> {
        let source = Self::manifest_path(&self.dir);
        if !source.is_file() {
            return Ok(None);
        }
        let dir = self.backup_dir();
        std::fs::create_dir_all(&dir)?;
        // Several steps of one operation ask for a backup of the same content.
        if let Some(newest) = self.backups().into_iter().next() {
            if std::fs::read(&newest).ok() == std::fs::read(&source).ok() {
                return Ok(Some(newest));
            }
        }
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%.3f");
        let target = crate::util::unused_path(&dir.join(format!("twa-manifest-{stamp}.json")));
        std::fs::copy(&source, &target)?;
        let all = self.backups();
        for old in all.iter().skip(KEPT_BACKUPS) {
            let _ = std::fs::remove_file(old);
        }
        Ok(Some(target))
    }

    /// Newest first.
    pub fn backups(&self) -> Vec<PathBuf> {
        let mut list: Vec<PathBuf> = std::fs::read_dir(self.backup_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        list.sort();
        list.reverse();
        list
    }

    pub fn restore(&mut self, backup: &Path) -> Result<()> {
        let text = std::fs::read_to_string(backup)?;
        self.json = parse_manifest(&text)?;
        self.save()
    }

    // ----- generated project state -----------------------------------------

    /// True when `twa-manifest.json` changed since the Android project was
    /// generated, using the same SHA-1 checksum file Bubblewrap writes.
    pub fn needs_update(&self) -> bool {
        let Ok(bytes) = std::fs::read(Self::manifest_path(&self.dir)) else {
            return false;
        };
        match std::fs::read_to_string(self.dir.join(CHECKSUM_FILE)) {
            Ok(sum) => sum.trim() != hex(&Sha1::digest(&bytes)),
            Err(_) => true,
        }
    }

    /// The local image behind an icon field: its URL then points at the
    /// loopback interface and names a file below `.bubbledesk/icons`.
    pub fn local_icon(&self, field: &str) -> Option<(String, PathBuf)> {
        let url = url::Url::parse(self.str(field)).ok()?;
        if url.host_str() != Some("127.0.0.1") {
            return None;
        }
        let name = url.path().strip_prefix('/')?;
        let ours = name
            .strip_prefix(field)
            .is_some_and(|rest| rest.starts_with(['.', '-']));
        (ours && !name.contains('/')).then(|| (name.to_string(), self.icons_dir().join(name)))
    }
    pub fn icons_dir(&self) -> PathBuf {
        self.dir.join(APP_DIR).join("icons")
    }

    /// Bubblewrap rewrites the manifest for some commands and drops properties
    /// it does not know. Put those back.
    pub fn restore_unknown(&mut self, before: &Map<String, Value>, known: &BTreeSet<String>) {
        for (key, value) in before {
            match self.json.get_mut(key) {
                None if !known.contains(key) => {
                    self.json.insert(key.clone(), value.clone());
                }
                Some(Value::Object(now)) => {
                    if let Value::Object(was) = value {
                        for (k, v) in was {
                            now.entry(k.clone()).or_insert_with(|| v.clone());
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"{
      "packageId": "com.example.app", "host": "example.com", "name": "Ünï App",
      "launcherName": "App", "startUrl": "/", "iconUrl": "https://example.com/i.png",
      "appVersion": "1.2.0", "appVersionCode": 5,
      "signingKey": {"path": "./android.keystore", "alias": "android", "extra": 1},
      "features": {"custom": {"x": 1}},
      "somethingFromTheFuture": {"nested": [1, 2, 3]}
    }"##;

    fn project() -> (tempfile::TempDir, TwaProject) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("prøject with space");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(MANIFEST_FILE), SAMPLE).unwrap();
        let p = TwaProject::load(&dir).unwrap();
        (tmp, p)
    }

    #[test]
    fn parses_configuration() {
        let (_t, p) = project();
        assert_eq!(
            (p.str("name"), p.version_name(), p.version_code()),
            ("Ünï App", "1.2.0", 5)
        );
        assert_eq!(p.key_alias(), "android");
        assert!(p.key_path().unwrap().ends_with("android.keystore"));
        assert_eq!(p.website_url(), "https://example.com/");
        assert!(p.problems().is_empty(), "{:?}", p.problems());
        assert!(parse_manifest("[1]").is_err());
        assert!(parse_manifest("{").is_err());
    }

    #[test]
    fn editing_preserves_unknown_properties_and_backs_up() {
        let (_t, mut p) = project();
        p.set_str("name", "Renamed");
        p.set_signing_key(Path::new("/k/release.keystore"), "release");
        p.set_feature("locationDelegation", true);
        p.save().unwrap();
        let again = TwaProject::load(&p.dir).unwrap();
        assert_eq!(again.json["somethingFromTheFuture"]["nested"][2], 3);
        assert_eq!(again.json["signingKey"]["extra"], 1);
        assert_eq!(again.json["features"]["custom"]["x"], 1);
        assert!(again.feature_enabled("locationDelegation"));
        // Property order is kept.
        assert_eq!(again.json.keys().next().unwrap(), "packageId");

        let backups = again.backups();
        assert_eq!(backups.len(), 1);
        let mut again = again;
        again.restore(&backups[0]).unwrap();
        assert_eq!(again.str("name"), "Ünï App");
    }

    #[test]
    fn restores_properties_a_rewrite_dropped() {
        let (_t, p) = project();
        let mut rewritten = p.clone();
        rewritten.json.remove("somethingFromTheFuture");
        rewritten.json.remove("iconUrl");
        rewritten.json["signingKey"] = serde_json::json!({"path": "a", "alias": "b"});
        let known = BTreeSet::from(["iconUrl".to_string(), "signingKey".to_string()]);
        rewritten.restore_unknown(&p.json, &known);
        assert!(rewritten.json.contains_key("somethingFromTheFuture"));
        assert!(!rewritten.json.contains_key("iconUrl"));
        assert_eq!(rewritten.json["signingKey"]["extra"], 1);
    }

    #[test]
    fn saving_edits_keeps_changes_made_on_disk() {
        let map = |v: Value| v.as_object().unwrap().clone();
        let base = map(serde_json::json!({"name": "a", "gone": 1, "fingerprints": []}));
        let edited = map(serde_json::json!({"name": "b", "fingerprints": []}));
        let disk = map(serde_json::json!({"name": "a", "gone": 1, "fingerprints": [1]}));
        let merged = merge_edits(&base, &edited, &disk);
        assert_eq!(
            Value::Object(merged),
            serde_json::json!({"name": "b", "fingerprints": [1]})
        );
    }

    #[test]
    fn local_icons_are_recognised_by_their_url() {
        let (_t, mut p) = project();
        p.set_str("iconUrl", "http://127.0.0.1:4000/iconUrl-ab12.png");
        assert_eq!(p.local_icon("iconUrl").unwrap().0, "iconUrl-ab12.png");
        for url in [
            "https://example.com/iconUrl.png",
            "http://127.0.0.1:3000/static/logo.png",
        ] {
            p.set_str("iconUrl", url);
            assert!(p.local_icon("iconUrl").is_none(), "{url}");
        }
    }

    #[test]
    fn checksum_tracks_changes() {
        let (_t, p) = project();
        assert!(p.needs_update());
        let bytes = std::fs::read(p.dir.join(MANIFEST_FILE)).unwrap();
        std::fs::write(p.dir.join(CHECKSUM_FILE), hex(&Sha1::digest(bytes))).unwrap();
        assert!(!p.needs_update());
    }
}
