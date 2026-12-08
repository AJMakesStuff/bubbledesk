//! Detecting and configuring the development environment.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{Map, Value};

use crate::android::sdk;
use crate::bubblewrap::cli::{Bubblewrap, PACKAGE};
use crate::bubblewrap::runner::{capture, CommandSpec};
use crate::storage::{AppDirs, Settings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Ok,
    Warning,
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Id {
    Node,
    Npm,
    Bubblewrap,
    Jdk,
    AndroidSdk,
    CommandLineTools,
    PlatformTools,
    Adb,
    BuildTools,
}

#[derive(Clone, Debug)]
pub struct Dependency {
    pub id: Id,
    pub name: &'static str,
    pub health: Health,
    pub version: String,
    pub location: Option<PathBuf>,
    pub detail: String,
}

/// The tools found on this system.
#[derive(Clone, Debug, Default)]
pub struct Toolchain {
    pub node: Option<PathBuf>,
    pub npm: Option<PathBuf>,
    pub bubblewrap: Option<Bubblewrap>,
    pub jdk: Option<PathBuf>,
    pub android_sdk: Option<PathBuf>,
    pub adb: Option<PathBuf>,
    pub keytool: Option<PathBuf>,
    pub report: Vec<Dependency>,
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

pub fn find_in(name: &str, dirs: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    let name = crate::platform::exe_name(name);
    dirs.into_iter()
        .map(|d| d.join(&name))
        .find(|p| is_executable(p))
}

pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    find_in(name, std::env::split_paths(&path))
}

/// `~/.bubblewrap/config.json`, shared with the command line tool.
pub fn bubblewrap_config_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_default()
        .join(".bubblewrap/config.json")
}

pub fn read_bubblewrap_config(path: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let json: Value = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let get = |k: &str| {
        json[k]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    };
    (get("jdkPath"), get("androidSdkPath"))
}

/// Set JDK and SDK paths in Bubblewrap's configuration, keeping a backup.
/// Used when the configuration is incomplete, because `bubblewrap
/// updateConfig` would then start its interactive setup instead.
pub fn write_bubblewrap_config(
    path: &Path,
    jdk: Option<&Path>,
    android_sdk: Option<&Path>,
) -> Result<()> {
    let mut map: Map<String, Value> = match std::fs::read_to_string(path) {
        Ok(text) => {
            std::fs::write(path.with_extension("json.bak"), &text)?;
            serde_json::from_str(&text).unwrap_or_default()
        }
        Err(_) => Map::new(),
    };
    for (key, value) in [("jdkPath", jdk), ("androidSdkPath", android_sdk)] {
        if let Some(v) = value {
            map.insert(key.into(), v.to_string_lossy().into_owned().into());
        } else {
            map.entry(key).or_insert_with(|| "".into());
        }
    }
    crate::util::atomic_write(path, serde_json::to_string(&map)?.as_bytes())
}

/// `JAVA_VERSION` from a JDK's `release` file.
pub fn jdk_version(jdk: &Path) -> Option<String> {
    let text = std::fs::read_to_string(jdk.join("release")).ok()?;
    text.lines()
        .find_map(|l| l.strip_prefix("JAVA_VERSION="))
        .map(|v| v.trim_matches('"').to_string())
}

/// `env` with the folder of Node.js first on `PATH`: `npm` is a script that
/// looks Node up there, which a desktop session may not provide.
pub fn node_env(env: &BTreeMap<String, String>, node: Option<&Path>) -> BTreeMap<String, String> {
    let mut env = env.clone();
    if let Some(dir) = node.and_then(Path::parent) {
        let base = env
            .get("PATH")
            .cloned()
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default();
        env.insert("PATH".into(), format!("{}:{base}", dir.display()));
    }
    env
}

fn tool_version(program: &Path, env: &BTreeMap<String, String>) -> Option<String> {
    let mut spec = CommandSpec::new(program).arg("--version");
    spec.env = env.clone();
    let out = capture(&spec, Duration::from_secs(15)).ok()?;
    out.success().then(|| {
        out.stdout
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .trim_start_matches('v')
            .to_string()
    })
}

fn dep(
    id: Id,
    name: &'static str,
    health: Health,
    version: impl Into<String>,
    location: Option<PathBuf>,
    detail: impl Into<String>,
) -> Dependency {
    Dependency {
        id,
        name,
        health,
        version: version.into(),
        location,
        detail: detail.into(),
    }
}

/// Inspect the system. A configured path that is invalid is reported rather
/// than silently replaced by another installation.
pub fn detect(settings: &Settings, dirs: &AppDirs, config_path: &Path) -> Toolchain {
    use Health::*;
    let mut t = Toolchain::default();
    let mut report = Vec::new();
    let home = dirs::home_dir().unwrap_or_default();
    let pick = |configured: &Option<PathBuf>, name: &str, extra: &[PathBuf]| match configured {
        Some(p) => (Some(p.clone()).filter(|p| is_executable(p)), true),
        None => (
            find_on_path(name).or_else(|| find_in(name, extra.to_vec())),
            false,
        ),
    };

    for (id, name, command, configured) in [
        (Id::Node, "Node.js", "node", &settings.node_path),
        (Id::Npm, "npm", "npm", &settings.npm_path),
    ] {
        let (found, custom) = pick(configured, command, &[home.join(".local/bin")]);
        let version = found
            .as_deref()
            .and_then(|p| tool_version(p, &node_env(&settings.custom_env, t.node.as_deref())));
        let entry = match &version {
            Some(v) => {
                let major: u32 = v
                    .split('.')
                    .next()
                    .and_then(|m| m.parse().ok())
                    .unwrap_or(0);
                if id == Id::Node && major < 14 {
                    dep(
                        id,
                        name,
                        Warning,
                        v,
                        found.clone(),
                        "Bubblewrap needs Node.js 14.15 or newer.",
                    )
                } else {
                    dep(id, name, Ok, v, found.clone(), "")
                }
            }
            None if custom => dep(
                id,
                name,
                Missing,
                "",
                configured.clone(),
                "The configured path is not a working executable.",
            ),
            None => dep(
                id,
                name,
                Missing,
                "",
                None,
                "Install Node.js and npm with your distribution's package manager.",
            ),
        };
        report.push(entry);
        if version.is_some() {
            match id {
                Id::Node => t.node = found,
                _ => t.npm = found,
            }
        }
    }

    let local_bins = [
        dirs.npm_prefix().join("bin"),
        home.join(".npm-global/bin"),
        home.join(".local/bin"),
    ];
    let (bw_path, custom) = pick(&settings.bubblewrap_path, "bubblewrap", &local_bins);
    t.bubblewrap =
        bw_path.and_then(|p| Bubblewrap::locate(&p, t.node.as_deref(), &settings.custom_env).ok());
    report.push(match &t.bubblewrap {
        Some(bw) => {
            let complete = bw.capabilities.has_command("init")
                && bw.capabilities.has_command("build")
                && bw.capabilities.has_command("update");
            dep(
                Id::Bubblewrap,
                "Bubblewrap CLI",
                if complete { Ok } else { Warning },
                bw.version.clone().unwrap_or_else(|| "unknown".into()),
                Some(bw.executable.clone()),
                if complete {
                    ""
                } else {
                    "The installed version could not be fully recognised."
                },
            )
        }
        None => dep(
            Id::Bubblewrap,
            "Bubblewrap CLI",
            Missing,
            "",
            settings.bubblewrap_path.clone(),
            if custom {
                "The configured path is not a Bubblewrap executable."
            } else {
                "Install it with the button below (npm install -g @bubblewrap/cli)."
            },
        ),
    });

    let (config_jdk, config_sdk) = read_bubblewrap_config(config_path);
    let env_path = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let jdk = settings
        .jdk_path
        .clone()
        .or(config_jdk.clone())
        .or_else(|| env_path("JAVA_HOME"));
    let jdk_ver = jdk.as_deref().and_then(jdk_version);
    report.push(match (&jdk, &jdk_ver) {
        (Some(p), Some(v)) if v.starts_with("17.0") => {
            if config_jdk.as_ref() == Some(p) {
                dep(Id::Jdk, "Java Development Kit 17", Ok, v, jdk.clone(), "")
            } else {
                dep(
                    Id::Jdk,
                    "Java Development Kit 17",
                    Warning,
                    v,
                    jdk.clone(),
                    "Not yet saved in Bubblewrap's configuration. Choose it with “Select JDK”.",
                )
            }
        }
        (Some(_), Some(v)) => dep(
            Id::Jdk,
            "Java Development Kit 17",
            Warning,
            v,
            jdk.clone(),
            "Incorrect Java version: Bubblewrap requires JDK 17.",
        ),
        _ => dep(
            Id::Jdk,
            "Java Development Kit 17",
            Missing,
            "",
            jdk.clone(),
            "Run Bubblewrap's setup to download JDK 17, or select an existing one.",
        ),
    });
    t.jdk = jdk.filter(|_| jdk_ver.is_some());

    let sdk_dir = settings
        .android_sdk_path
        .clone()
        .or(config_sdk.clone())
        .or_else(|| env_path("ANDROID_HOME"))
        .or_else(|| Some(home.join("Android/Sdk")).filter(|p| p.is_dir()));
    let valid = sdk_dir.as_deref().is_some_and(sdk::accepted_by_bubblewrap);
    report.push(match &sdk_dir {
        Some(p) if valid && config_sdk.as_ref() == Some(p) => {
            dep(Id::AndroidSdk, "Android SDK", Ok, "", sdk_dir.clone(), "")
        }
        Some(_) if valid => dep(
            Id::AndroidSdk,
            "Android SDK",
            Warning,
            "",
            sdk_dir.clone(),
            "Not yet saved in Bubblewrap's configuration. Choose it with “Select SDK”.",
        ),
        Some(p) if p.is_dir() => dep(
            Id::AndroidSdk,
            "Android SDK",
            Warning,
            "",
            sdk_dir.clone(),
            "Invalid Android SDK path for Bubblewrap: it needs a “tools” or “bin” folder (the command line tools package).",
        ),
        _ => dep(
            Id::AndroidSdk,
            "Android SDK",
            Missing,
            "",
            sdk_dir.clone(),
            "Run Bubblewrap's setup to download it, or select an existing one.",
        ),
    });
    t.android_sdk = sdk_dir.filter(|p| p.is_dir());

    let manager = t.android_sdk.as_deref().and_then(sdk::sdkmanager);
    let tools_rev = manager
        .as_deref()
        .and_then(|m| m.parent()?.parent())
        .and_then(sdk::revision)
        .unwrap_or_default();
    report.push(dep(
        Id::CommandLineTools,
        "Android command line tools",
        if manager.is_some() { Ok } else { Missing },
        tools_rev,
        manager,
        if t.android_sdk.is_some() {
            ""
        } else {
            "Part of the Android SDK."
        },
    ));

    let platform = t
        .android_sdk
        .as_ref()
        .map(|s| s.join("platform-tools"))
        .filter(|p| p.is_dir());
    report.push(dep(
        Id::PlatformTools,
        "Android platform tools",
        if platform.is_some() { Ok } else { Missing },
        platform
            .as_deref()
            .and_then(sdk::revision)
            .unwrap_or_default(),
        platform,
        "Needed for installing on devices. Install with sdkmanager \"platform-tools\".",
    ));

    let adb = match &settings.adb_path {
        Some(p) => Some(p.clone()).filter(|p| is_executable(p)),
        None => t
            .android_sdk
            .as_deref()
            .and_then(sdk::adb)
            .or_else(|| find_on_path("adb")),
    };
    let adb_version = adb
        .as_deref()
        .and_then(|p| capture(&CommandSpec::new(p).arg("version"), Duration::from_secs(15)).ok())
        .and_then(|o| {
            o.stdout
                .lines()
                .next()
                .and_then(|l| l.rsplit(' ').next())
                .map(str::to_string)
        })
        .unwrap_or_default();
    report.push(dep(
        Id::Adb,
        "ADB",
        if adb.is_some() { Ok } else { Missing },
        adb_version,
        adb.clone(),
        if adb.is_some() {
            ""
        } else {
            "Only needed for the Connected Devices page."
        },
    ));
    t.adb = adb;

    let wanted = t
        .bubblewrap
        .as_ref()
        .and_then(|b| b.capabilities.build_tools_version.clone());
    let installed = t
        .android_sdk
        .as_deref()
        .map(sdk::build_tools)
        .unwrap_or_default();
    let has_wanted = wanted.as_ref().is_some_and(|w| installed.contains(w));
    report.push(dep(
        Id::BuildTools,
        "Android build tools",
        if has_wanted {
            Ok
        } else if installed.is_empty() {
            Missing
        } else {
            Warning
        },
        installed.join(", "),
        t.android_sdk.as_ref().map(|s| s.join("build-tools")),
        match &wanted {
            Some(w) if !has_wanted => {
                format!("Bubblewrap needs {w} and will offer to install it during the first build.")
            }
            _ => String::new(),
        },
    ));

    t.keytool = t
        .jdk
        .as_ref()
        .map(|j| j.join("bin/keytool"))
        .filter(|p| is_executable(p))
        .or_else(|| find_on_path("keytool"));
    t.report = report;
    t
}

impl Toolchain {
    pub fn health(&self, id: Id) -> Health {
        self.report
            .iter()
            .find(|d| d.id == id)
            .map_or(Health::Missing, |d| d.health)
    }

    /// Everything needed to generate and build a project is present.
    pub fn ready_to_build(&self) -> bool {
        [Id::Node, Id::Bubblewrap, Id::Jdk, Id::AndroidSdk]
            .iter()
            .all(|id| self.health(*id) == Health::Ok)
    }
}

#[derive(Debug)]
pub struct InstallPlan {
    pub command: CommandSpec,
    /// Set when a user-local prefix is used because the global one is read-only.
    pub local_prefix: Option<PathBuf>,
}

fn writable(dir: &Path) -> bool {
    let mut probe = dir;
    while !probe.exists() {
        let Some(parent) = probe.parent() else {
            return false;
        };
        probe = parent;
    }
    use std::os::unix::ffi::OsStrExt;
    let Result::Ok(c) = std::ffi::CString::new(probe.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c` is a valid NUL terminated string.
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

/// Plan `npm install -g @bubblewrap/cli`, never with elevated privileges.
pub fn plan_install(npm: &Path, global_prefix: &Path, local_prefix: &Path) -> InstallPlan {
    plan_install_with(npm, global_prefix, local_prefix, writable)
}

fn plan_install_with(
    npm: &Path,
    global_prefix: &Path,
    local_prefix: &Path,
    writable: impl Fn(&Path) -> bool,
) -> InstallPlan {
    let command = CommandSpec::new(npm).args(["install", "-g"]);
    let modules = global_prefix.join("lib/node_modules");
    if writable(&modules) && writable(&global_prefix.join("bin")) {
        InstallPlan {
            command: command.arg(format!("{PACKAGE}@latest")),
            local_prefix: None,
        }
    } else {
        InstallPlan {
            command: command
                .arg("--prefix")
                .arg(local_prefix.to_string_lossy().into_owned())
                .arg(format!("{PACKAGE}@latest")),
            local_prefix: Some(local_prefix.to_path_buf()),
        }
    }
}

pub fn npm_global_prefix(npm: &Path, env: &BTreeMap<String, String>) -> Result<PathBuf> {
    let mut spec = CommandSpec::new(npm).args(["prefix", "-g"]);
    spec.env = env.clone();
    let out = capture(&spec, Duration::from_secs(30))?.require_success("npm prefix")?;
    Ok(PathBuf::from(out.stdout.trim()))
}

/// The newest published Bubblewrap version (queries the npm registry).
pub fn latest_version(npm: &Path, env: &BTreeMap<String, String>) -> Result<String> {
    let mut spec = CommandSpec::new(npm).args(["view", PACKAGE, "version"]);
    spec.env = env.clone();
    let out =
        capture(&spec, Duration::from_secs(45))?.require_success("Checking the npm registry")?;
    out.stdout
        .lines()
        .last()
        .map(|l| l.trim().to_string())
        .context("npm returned no version")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(path: &Path, body: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn detects_configured_tools_with_mocks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("tööls dir");
        let jdk = root.join("jdk");
        let sdk_dir = root.join("sdk");
        std::fs::create_dir_all(jdk.join("bin")).unwrap();
        std::fs::create_dir_all(sdk_dir.join("tools/bin")).unwrap();
        std::fs::create_dir_all(sdk_dir.join("build-tools/36.1.0")).unwrap();
        std::fs::write(jdk.join("release"), "JAVA_VERSION=\"17.0.11\"\n").unwrap();
        script(&root.join("node"), "echo v22.1.0");
        let config = root.join("config.json");
        write_bubblewrap_config(&config, Some(&jdk), Some(&sdk_dir)).unwrap();
        let settings = Settings {
            node_path: Some(root.join("node")),
            npm_path: Some(root.join("missing-npm")),
            bubblewrap_path: Some(crate::bubblewrap::cli::tests::fake_package(&root)),
            ..Default::default()
        };
        // The fake script needs the executable bit to count.
        let bw = settings.bubblewrap_path.clone().unwrap();
        std::fs::set_permissions(&bw, std::fs::Permissions::from_mode(0o755)).unwrap();
        let t = detect(&settings, &AppDirs::under(&root), &config);
        assert_eq!(t.health(Id::Node), Health::Ok);
        assert_eq!(t.health(Id::Npm), Health::Missing);
        assert_eq!(t.health(Id::Bubblewrap), Health::Ok);
        assert_eq!(t.health(Id::Jdk), Health::Ok);
        assert_eq!(t.health(Id::AndroidSdk), Health::Ok);
        assert!(t.ready_to_build());

        std::fs::write(jdk.join("release"), "JAVA_VERSION=\"25\"\n").unwrap();
        let t = detect(&settings, &AppDirs::under(&root), &config);
        assert_eq!(t.health(Id::Jdk), Health::Warning);
        assert!(!t.ready_to_build());
    }

    #[test]
    fn config_writing_keeps_other_settings_and_a_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.json");
        std::fs::write(&config, r#"{"jdkPath":"/a","other":1}"#).unwrap();
        write_bubblewrap_config(&config, None, Some(Path::new("/sdk"))).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(
            (v["jdkPath"].as_str(), v["other"].as_i64()),
            (Some("/a"), Some(1))
        );
        assert_eq!(v["androidSdkPath"], "/sdk");
        assert!(tmp.path().join("config.json.bak").exists());
    }

    // Permissions are faked: CI runs as root, which may write almost anywhere.
    #[test]
    fn installs_locally_when_the_global_prefix_is_read_only() {
        let (npm, global, local) = (
            Path::new("npm"),
            Path::new("/usr"),
            Path::new("/home/u/npm"),
        );
        let ok = plan_install_with(npm, global, local, |_| true);
        assert!(ok.local_prefix.is_none());
        assert!(!ok.command.args.contains(&"--prefix".to_string()));
        // Either global folder being read only is enough.
        for read_only in ["/usr/lib/node_modules", "/usr/bin"] {
            let plan = plan_install_with(npm, global, local, |d| d != Path::new(read_only));
            assert_eq!(plan.local_prefix.as_deref(), Some(local));
            assert!(!plan.command.preview().contains("sudo"));
            assert!(plan.command.args.contains(&"--prefix".to_string()));
        }
    }

    #[test]
    fn a_folder_still_to_be_created_is_as_writable_as_its_parent() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(writable(&tmp.path().join("not/yet/there")));
    }
}
