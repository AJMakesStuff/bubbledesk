//! XDG compliant storage of settings and application data.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::util::atomic_write;

#[derive(Clone, Debug)]
pub struct AppDirs {
    pub config: PathBuf,
    pub data: PathBuf,
    pub state: PathBuf,
    pub cache: PathBuf,
}

impl AppDirs {
    /// `~/.config`, `~/.local/share`, ... honouring the `XDG_*_HOME` variables.
    pub fn system() -> Result<Self> {
        let home = dirs::home_dir().context("cannot find the home directory")?;
        Ok(Self {
            config: dirs::config_dir()
                .unwrap_or_else(|| home.join(".config"))
                .join("bubbledesk"),
            data: dirs::data_dir()
                .unwrap_or_else(|| home.join(".local/share"))
                .join("bubbledesk"),
            state: dirs::state_dir()
                .unwrap_or_else(|| home.join(".local/state"))
                .join("bubbledesk"),
            cache: dirs::cache_dir()
                .unwrap_or_else(|| home.join(".cache"))
                .join("bubbledesk"),
        })
    }

    pub fn under(root: &Path) -> Self {
        Self {
            config: root.join("config"),
            data: root.join("data"),
            state: root.join("state"),
            cache: root.join("cache"),
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config.join("settings.json")
    }
    pub fn projects_file(&self) -> PathBuf {
        self.data.join("projects.json")
    }
    pub fn keys_file(&self) -> PathBuf {
        self.data.join("signing-keys.json")
    }
    pub fn history_file(&self) -> PathBuf {
        self.state.join("builds.json")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.state.join("logs")
    }
    pub fn backups_dir(&self) -> PathBuf {
        self.data.join("backups")
    }
    pub fn npm_prefix(&self) -> PathBuf {
        self.data.join("npm")
    }
}

/// Load JSON, returning the default when the file does not exist. A corrupt
/// file is set aside rather than silently overwritten.
pub fn load_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    // Bytes, so that a file that is not UTF-8 counts as corrupt, not as absent.
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("bubbledesk: cannot read {}: {err}", path.display());
            }
            return T::default();
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(err) => {
            let aside = crate::util::unused_path(&path.with_extension("json.corrupt"));
            eprintln!(
                "bubbledesk: {} is invalid ({err}); moved to {}",
                path.display(),
                aside.display()
            );
            let _ = std::fs::rename(path, aside);
            T::default()
        }
    }
}

pub fn save_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    atomic_write(path, serde_json::to_string_pretty(value)?.as_bytes())
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub appearance: Appearance,
    pub default_project_dir: PathBuf,
    pub default_output_dir: Option<PathBuf>,
    pub package_prefix: String,
    pub default_signing_key: Option<String>,
    pub bubblewrap_path: Option<PathBuf>,
    pub node_path: Option<PathBuf>,
    pub npm_path: Option<PathBuf>,
    pub android_sdk_path: Option<PathBuf>,
    pub jdk_path: Option<PathBuf>,
    pub adb_path: Option<PathBuf>,
    pub code_editor: String,
    pub android_studio: String,
    /// Number of build logs kept; 0 keeps them all.
    pub log_retention: usize,
    pub auto_check_dependencies: bool,
    pub build_notifications: bool,
    pub remember_window_size: bool,
    pub window_width: i32,
    pub window_height: i32,
    pub window_maximized: bool,
    pub sidebar_collapsed: bool,
    pub advanced_mode: bool,
    pub custom_env: BTreeMap<String, String>,
    pub setup_complete: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        Self {
            appearance: Appearance::System,
            default_project_dir: home.join("BubbleDesk"),
            default_output_dir: None,
            package_prefix: String::new(),
            default_signing_key: None,
            bubblewrap_path: None,
            node_path: None,
            npm_path: None,
            android_sdk_path: None,
            jdk_path: None,
            adb_path: None,
            code_editor: String::new(),
            android_studio: String::new(),
            log_retention: 100,
            auto_check_dependencies: true,
            build_notifications: true,
            remember_window_size: true,
            window_width: 1100,
            window_height: 760,
            window_maximized: false,
            sidebar_collapsed: false,
            advanced_mode: false,
            custom_env: BTreeMap::new(),
            setup_complete: false,
        }
    }
}

impl Settings {
    pub fn load(dirs: &AppDirs) -> Self {
        load_json(&dirs.settings_file())
    }
    pub fn save(&self, dirs: &AppDirs) -> Result<()> {
        save_json(&dirs.settings_file(), self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_corrupt_files_are_preserved() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = AppDirs::under(tmp.path());
        let mut s = Settings::load(&dirs);
        s.package_prefix = "org.example".into();
        s.save(&dirs).unwrap();
        assert_eq!(Settings::load(&dirs).package_prefix, "org.example");

        std::fs::write(dirs.settings_file(), "{ broken").unwrap();
        assert_eq!(Settings::load(&dirs).package_prefix, "");
        assert!(dirs.config.join("settings.json.corrupt").exists());

        std::fs::write(dirs.settings_file(), [0xff, 0xfe]).unwrap();
        Settings::load(&dirs);
        assert!(!dirs.settings_file().exists(), "set aside, not overwritten");
    }
}
