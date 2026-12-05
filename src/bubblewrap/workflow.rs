//! Multi step operations: generate, update and build an Android project.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{bail, Context, Result};
use serde_json::{Map, Value};

use super::cli::{Bubblewrap, BuildOptions};
use super::iconserver::IconServer;
use super::project::{ProjectMeta, TwaProject, ICON_FIELDS};
use super::prompts::{Answer, PromptKind, PromptResponder};
use super::runner::{run_pty, CommandSpec, RunContext};
use super::validation;
use crate::credentials::KeyPasswords;

/// Free space below which a build is refused.
const MIN_BUILD_SPACE: u64 = 1 << 30;

/// Minimum Android API level for new projects. Bubblewrap 1.28.0 defaults to 21,
/// but the `androidbrowserhelper` library its projects use requires 24, so the
/// build fails with the default.
pub const MIN_SDK_VERSION: u64 = 24;

#[derive(Clone, Debug)]
pub enum IconSource {
    Url(String),
    File(PathBuf),
}

/// Everything needed to create a project.
#[derive(Clone, Debug)]
pub struct NewProject {
    pub directory: PathBuf,
    pub manifest_url: String,
    /// `twa-manifest.json` properties that override Bubblewrap's defaults.
    pub overrides: Map<String, Value>,
    /// Icon field → source. Fields left out keep the manifest's icon.
    pub icons: BTreeMap<String, IconSource>,
    pub key_path: PathBuf,
    pub key_alias: String,
}

fn run_checked(
    spec: &CommandSpec,
    ctx: &RunContext,
    policy: impl FnMut(PromptKind) -> Answer,
    what: &str,
) -> Result<()> {
    ctx.line(format!("$ {}", spec.preview()));
    let outcome = run_pty(spec, ctx, &mut PromptResponder::new(policy))?;
    if !outcome.success() {
        bail!("{what} failed with exit code {}.", outcome.code);
    }
    Ok(())
}

/// Copy local icons into the project and return the server that publishes them.
fn serve_local_icons(project: &TwaProject) -> Result<(Option<IconServer>, ProjectMeta)> {
    let meta = project.meta();
    if meta.local_icons.is_empty() {
        return Ok((None, meta));
    }
    let mut files = BTreeMap::new();
    for name in meta.local_icons.values() {
        let path = crate::util::safe_join(&project.icons_dir(), name)?;
        if !path.is_file() {
            bail!("The local icon {} is missing.", path.display());
        }
        files.insert(name.clone(), path);
    }
    Ok((Some(IconServer::start(files)?), meta))
}

/// Copy a user selected image into the project and remember it for `field`.
pub fn adopt_local_icon(project: &TwaProject, field: &str, source: &Path) -> Result<String> {
    crate::pwa::manifest::check_icon_file(source)?;
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
        .to_lowercase();
    let name = format!("{field}.{ext}");
    std::fs::create_dir_all(project.icons_dir())?;
    let target = project.icons_dir().join(&name);
    if source != target {
        std::fs::copy(source, &target)
            .with_context(|| format!("cannot copy {}", source.display()))?;
    }
    let mut meta = project.meta();
    meta.local_icons.insert(field.to_string(), name.clone());
    project.save_meta(&meta)?;
    Ok(name)
}

/// Point local icon fields at the running server.
fn point_icons_at(project: &mut TwaProject, server: &IconServer, meta: &ProjectMeta) {
    for field in ICON_FIELDS {
        if let Some(name) = meta.local_icons.get(field) {
            project.set_str(field, &server.url(name));
        }
    }
}

/// `bubblewrap update --skipVersionUpgrade`.
pub fn update_project(bw: &Bubblewrap, dir: &Path, ctx: &RunContext) -> Result<()> {
    let mut project = TwaProject::load(dir)?;
    ctx.step("Backing up configuration");
    project.backup()?;
    let (server, meta) = serve_local_icons(&project)?;
    if let Some(server) = &server {
        point_icons_at(&mut project, server, &meta);
        project.save()?;
    }
    ctx.step("Regenerating the Android project");
    run_checked(
        &bw.update(dir)?,
        ctx,
        |_| Answer::AskUser,
        "bubblewrap update",
    )
}

pub fn generate_project(bw: &Bubblewrap, new: &NewProject, ctx: &RunContext) -> Result<()> {
    let dir = &new.directory;
    crate::util::check_shell_safe_path(dir)?;
    crate::util::check_shell_safe_path(&new.key_path)?;
    validation::validate_alias(&new.key_alias)?;
    if TwaProject::is_project(dir) {
        bail!(
            "{} already contains a Bubblewrap project. Import it or choose another folder.",
            dir.display()
        );
    }
    if !new.key_path.is_file() {
        bail!(
            "The signing keystore {} does not exist.",
            new.key_path.display()
        );
    }
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;

    let staging = TwaProject {
        dir: dir.clone(),
        json: Map::new(),
    };
    let mut local = BTreeMap::new();
    for (field, source) in &new.icons {
        if let IconSource::File(path) = source {
            let name = adopt_local_icon(&staging, field, path)?;
            local.insert(field.clone(), name);
        }
    }
    let (server, meta) = serve_local_icons(&staging)?;
    let icon_url = |field: &str| -> Option<String> {
        match new.icons.get(field) {
            Some(IconSource::Url(u)) => Some(u.clone()),
            Some(IconSource::File(_)) => Some(server.as_ref()?.url(local.get(field)?)),
            None => None,
        }
    };

    let text = |key: &str| {
        new.overrides
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let code = new
        .overrides
        .get("appVersionCode")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let has = |feature: &str| {
        new.overrides
            .get("features")
            .and_then(|f| f.get(feature))
            .and_then(|f| f.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let key_path = new.key_path.to_string_lossy().into_owned();
    // Empty text accepts Bubblewrap's default; the exact values are applied to
    // the manifest afterwards.
    let policy = |kind: PromptKind| match kind {
        PromptKind::Host => Answer::Text(text("host")),
        PromptKind::StartUrl => Answer::Text(text("startUrl")),
        PromptKind::Name => Answer::Text(text("name")),
        PromptKind::LauncherName => Answer::Text(text("launcherName")),
        PromptKind::PackageId => Answer::Text(text("packageId")),
        PromptKind::VersionCode => Answer::Text(code.to_string()),
        PromptKind::DisplayMode | PromptKind::Orientation => Answer::Text(String::new()),
        PromptKind::ThemeColor => Answer::Text(text("themeColor")),
        PromptKind::BackgroundColor => Answer::Text(text("backgroundColor")),
        PromptKind::IconUrl => Answer::Text(icon_url("iconUrl").unwrap_or_default()),
        PromptKind::MaskableIconUrl => {
            Answer::Text(icon_url("maskableIconUrl").unwrap_or_default())
        }
        PromptKind::MonochromeIconUrl => {
            Answer::Text(icon_url("monochromeIconUrl").unwrap_or_default())
        }
        PromptKind::Shortcuts => Answer::Yes,
        PromptKind::PlayBilling if has("playBilling") => Answer::Yes,
        PromptKind::LocationDelegation if has("locationDelegation") => Answer::Yes,
        PromptKind::PlayBilling | PromptKind::LocationDelegation => Answer::No,
        PromptKind::KeyPath => Answer::Text(key_path.clone()),
        PromptKind::KeyAlias => Answer::Text(new.key_alias.clone()),
        // BubbleDesk creates keys itself so passwords never pass through here.
        PromptKind::CreateKey => Answer::No,
        PromptKind::CreateDirectory => Answer::Yes,
        _ => Answer::AskUser,
    };
    ctx.step("Initialising the project with Bubblewrap");
    run_checked(
        &bw.init(&new.manifest_url, dir)?,
        ctx,
        policy,
        "bubblewrap init",
    )?;

    ctx.step("Applying your configuration");
    let mut project =
        TwaProject::load(dir).context("Bubblewrap finished but did not write twa-manifest.json")?;
    apply_overrides(&mut project, &new.overrides);
    if !new.overrides.contains_key("minSdkVersion") {
        let current = project.number("minSdkVersion").unwrap_or(0);
        project.set("minSdkVersion", current.max(MIN_SDK_VERSION));
    }
    for field in ICON_FIELDS {
        if let Some(url) = icon_url(field) {
            project.set_str(field, &url);
        }
    }
    project.set_signing_key(&new.key_path, &new.key_alias);
    let problems = project.problems();
    if !problems.is_empty() {
        bail!(
            "The configuration is incomplete:\n• {}",
            problems.join("\n• ")
        );
    }
    project.save()?;
    project.save_meta(&meta)?;
    drop(server);
    update_project(bw, dir, ctx)
}

/// Merge wizard values into the manifest. Objects are merged key by key.
pub fn apply_overrides(project: &mut TwaProject, overrides: &Map<String, Value>) {
    for (key, value) in overrides {
        match (project.json.get_mut(key), value) {
            (Some(Value::Object(old)), Value::Object(new)) => {
                for (k, v) in new {
                    old.insert(k.clone(), v.clone());
                }
            }
            _ if value.is_null() => {
                project.json.remove(key);
            }
            _ => {
                project.json.insert(key.clone(), value.clone());
            }
        }
    }
    if let Some(name) = overrides.get("appVersion").and_then(Value::as_str) {
        let code = project.version_code();
        project.set_version(name, code);
    }
}

#[derive(Clone, Debug, Default)]
pub struct BuildOutputs {
    pub apk: Option<PathBuf>,
    pub aab: Option<PathBuf>,
}

/// The files `bubblewrap build` produces.
pub fn expected_outputs(dir: &Path, skip_signing: bool) -> (PathBuf, PathBuf) {
    if skip_signing {
        (
            dir.join("app-release-unsigned-aligned.apk"),
            dir.join("app/build/outputs/bundle/release/app-release.aab"),
        )
    } else {
        (
            dir.join("app-release-signed.apk"),
            dir.join("app-release-bundle.aab"),
        )
    }
}

/// A build only succeeded if both packages exist and were written by this run.
pub fn verify_outputs(dir: &Path, skip_signing: bool, started: SystemTime) -> Result<BuildOutputs> {
    let (apk, aab) = expected_outputs(dir, skip_signing);
    // Tolerate coarse file system timestamps.
    let threshold = started - Duration::from_secs(2);
    let mut missing = Vec::new();
    // Gradle leaves an unchanged unsigned bundle in place, so its age says
    // nothing; every other output is rewritten on each build.
    for (path, must_be_new) in [(&apk, true), (&aab, !skip_signing)] {
        let ok = std::fs::metadata(path).is_ok_and(|m| {
            m.len() > 0 && (!must_be_new || m.modified().is_ok_and(|t| t >= threshold))
        });
        if !ok {
            missing.push(path.display().to_string());
        }
    }
    if !missing.is_empty() {
        bail!(
            "Bubblewrap exited successfully but these expected files are missing or stale:\n{}",
            missing.join("\n")
        );
    }
    Ok(BuildOutputs {
        apk: Some(apk),
        aab: Some(aab),
    })
}

pub fn build_project(
    bw: &Bubblewrap,
    dir: &Path,
    passwords: Option<&KeyPasswords>,
    options: &BuildOptions,
    ctx: &RunContext,
) -> Result<BuildOutputs> {
    crate::util::check_shell_safe_path(dir)?;
    let project = TwaProject::load(dir)?;
    let problems = project.problems();
    if !problems.is_empty() {
        bail!("Fix the configuration first:\n• {}", problems.join("\n• "));
    }
    if !options.skip_signing {
        let key = project
            .key_path()
            .context("No signing key is configured.")?;
        if !key.is_file() {
            bail!("The signing keystore {} does not exist.", key.display());
        }
        crate::util::check_shell_safe_path(&key)?;
        if passwords.is_none() {
            bail!("Signing passwords are required to build a signed application.");
        }
    }
    if crate::platform::free_space(dir).is_some_and(|free| free < MIN_BUILD_SPACE) {
        bail!("There is insufficient disk space: at least 1 GiB free is needed to build.");
    }
    // Otherwise `build` would offer to update and also bump the version.
    if project.needs_update() || !dir.join("gradlew").is_file() {
        update_project(bw, dir, ctx)?;
    }
    ctx.check_cancelled()?;

    let mut spec = bw.build(dir, options)?;
    if let Some(p) = passwords.filter(|_| !options.skip_signing) {
        spec = spec
            .secret("BUBBLEWRAP_KEYSTORE_PASSWORD", p.store.clone())
            .secret("BUBBLEWRAP_KEY_PASSWORD", p.key.clone());
    }
    ctx.step("Building");
    let started = SystemTime::now();
    run_checked(&spec, ctx, |_| Answer::AskUser, "bubblewrap build")?;
    ctx.step("Checking the generated files");
    verify_outputs(dir, options.skip_signing, started)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bubblewrap::project::MANIFEST_FILE;
    use std::sync::{Arc, Mutex};

    /// A shell script standing in for the Bubblewrap CLI.
    fn fake_cli(root: &Path, script: &str) -> Bubblewrap {
        use std::os::unix::fs::PermissionsExt;
        let exe = root.join("bubblewrap");
        std::fs::write(&exe, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        Bubblewrap::locate(&exe, None, &BTreeMap::new()).unwrap()
    }

    fn project_in(root: &Path) -> PathBuf {
        let dir = root.join("my äpp");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(MANIFEST_FILE),
            r#"{"packageId":"com.example.a","host":"example.com","name":"A",
                "launcherName":"A","startUrl":"/","iconUrl":"https://example.com/i.png",
                "appVersion":"1","appVersionCode":1,
                "signingKey":{"path":"./k.keystore","alias":"android"}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("k.keystore"), "x").unwrap();
        dir
    }

    fn ctx() -> (RunContext, Arc<Mutex<Vec<String>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let sink = log.clone();
        let ctx = RunContext::new(move |e| {
            if let crate::bubblewrap::runner::Event::Line(l) = e {
                sink.lock().unwrap().push(l);
            }
        });
        (ctx, log)
    }

    fn passwords() -> KeyPasswords {
        KeyPasswords {
            store: "storepw123".into(),
            key: "keypw456".into(),
        }
    }

    #[test]
    fn successful_build_requires_the_output_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = project_in(tmp.path());
        let bw = fake_cli(
            tmp.path(),
            r#"if [ "$1" = build ]; then echo "pw $BUBBLEWRAP_KEYSTORE_PASSWORD"
               echo a > app-release-signed.apk; echo b > app-release-bundle.aab; fi"#,
        );
        let (ctx, log) = ctx();
        let out = build_project(
            &bw,
            &dir,
            Some(&passwords()),
            &BuildOptions::default(),
            &ctx,
        )
        .unwrap();
        assert!(out.apk.unwrap().is_file());
        let log = log.lock().unwrap().join("\n");
        assert!(!log.contains("storepw123"), "{log}");
    }

    #[test]
    fn zero_exit_without_outputs_is_a_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = project_in(tmp.path());
        let bw = fake_cli(tmp.path(), "exit 0");
        let (ctx, _) = ctx();
        let err = build_project(
            &bw,
            &dir,
            Some(&passwords()),
            &BuildOptions::default(),
            &ctx,
        )
        .unwrap_err();
        assert!(err.to_string().contains("missing or stale"), "{err}");
    }

    #[test]
    fn stale_outputs_and_failing_exit_codes_are_failures() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = project_in(tmp.path());
        std::fs::write(dir.join("app-release-signed.apk"), "old").unwrap();
        std::fs::write(dir.join("app-release-bundle.aab"), "old").unwrap();
        let later = SystemTime::now() + Duration::from_secs(60);
        assert!(verify_outputs(&dir, false, later).is_err());

        let bw = fake_cli(tmp.path(), r#"[ "$1" = build ] && exit 1; exit 0"#);
        let (ctx, _) = ctx();
        let err = build_project(
            &bw,
            &dir,
            Some(&passwords()),
            &BuildOptions::default(),
            &ctx,
        )
        .unwrap_err();
        assert!(err.to_string().contains("exit code 1"), "{err}");
    }

    #[test]
    fn init_prompts_are_answered_and_overrides_applied() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("new app");
        let key = tmp.path().join("k.keystore");
        std::fs::write(&key, "x").unwrap();
        // Mimics inquirer: print a question, wait for a line.
        let bw = fake_cli(
            tmp.path(),
            r#"if [ "$1" = init ]; then
                 printf '? Domain: '; read host
                 printf '? Application ID: '; read pkg
                 printf '{"packageId":"%s","host":"%s","name":"x","launcherName":"x","startUrl":"/","iconUrl":"https://e.com/i.png","appVersion":"1","appVersionCode":1,"fromCli":true}' "$pkg" "$host" > twa-manifest.json
               fi"#,
        );
        let overrides = serde_json::json!({
            "host": "example.com", "packageId": "com.example.fresh", "name": "New App",
            "appVersion": "2.0.0", "appVersionCode": 7
        });
        let new = NewProject {
            directory: dir.clone(),
            manifest_url: "https://example.com/manifest.json".into(),
            overrides: overrides.as_object().unwrap().clone(),
            icons: BTreeMap::new(),
            key_path: key.clone(),
            key_alias: "android".into(),
        };
        let (ctx, _) = ctx();
        generate_project(&bw, &new, &ctx).unwrap();
        let p = TwaProject::load(&dir).unwrap();
        assert_eq!(p.str("packageId"), "com.example.fresh");
        assert_eq!(p.str("host"), "example.com");
        assert_eq!((p.version_name(), p.version_code()), ("2.0.0", 7));
        assert_eq!(p.json["fromCli"], true);
        assert_eq!(p.number("minSdkVersion"), Some(MIN_SDK_VERSION));
        assert_eq!(p.key_path().unwrap(), key);
        assert!(generate_project(&bw, &new, &ctx).is_err(), "no overwrite");
    }
}
