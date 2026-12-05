//! Locating the installed Bubblewrap CLI, discovering what that version
//! supports (by reading its own sources) and building its command lines.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use regex::Regex;

use super::runner::CommandSpec;

pub const PACKAGE: &str = "@bubblewrap/cli";

/// What the installed version of Bubblewrap understands.
#[derive(Clone, Debug, Default)]
pub struct Capabilities {
    pub commands: BTreeSet<String>,
    /// Properties of `twa-manifest.json` the installed core reads.
    pub manifest_keys: BTreeSet<String>,
    pub features: BTreeSet<String>,
    pub display_modes: Vec<String>,
    pub orientations: Vec<String>,
    pub build_tools_version: Option<String>,
}

impl Capabilities {
    pub fn has_command(&self, name: &str) -> bool {
        self.commands.contains(name)
    }
    pub fn supports(&self, key: &str) -> bool {
        self.manifest_keys.contains(key)
    }
    pub fn supports_feature(&self, name: &str) -> bool {
        self.features.contains(name)
    }

    /// Read the capabilities from the package directory of the CLI.
    pub fn detect(package_dir: &Path) -> Self {
        let read = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default();
        let core = [
            package_dir.join("node_modules/@bubblewrap/core"),
            package_dir.join("../core"),
        ]
        .into_iter()
        .find(|p| p.join("dist/lib/TwaManifest.js").is_file())
        .map(|p| p.join("dist/lib"));
        let mut caps = Self {
            commands: all_captures(
                &read(package_dir.join("dist/lib/Cli.js")),
                r"case '([A-Za-z]+)':",
            )
            .into_iter()
            .collect(),
            ..Self::default()
        };
        let Some(core) = core else {
            return caps;
        };
        let manifest = read(core.join("TwaManifest.js"));
        caps.manifest_keys = all_captures(&manifest, r"\bdata\.([A-Za-z]+)")
            .into_iter()
            .collect();
        caps.display_modes = string_array(&manifest, "DISPLAY_MODE_VALUES");
        caps.orientations = string_array(&manifest, "ORIENTATION_VALUES");
        caps.features = all_captures(
            &read(core.join("features/FeatureManager.js")),
            r"twaManifest\.features\.([A-Za-z]+)",
        )
        .into_iter()
        .collect();
        caps.build_tools_version = all_captures(
            &read(core.join("androidSdk/AndroidSdkTools.js")),
            r"BUILD_TOOLS_VERSION = '([0-9.]+)'",
        )
        .pop();
        caps
    }
}

fn all_captures(text: &str, pattern: &str) -> Vec<String> {
    let re = Regex::new(pattern).expect("valid pattern");
    re.captures_iter(text).map(|c| c[1].to_string()).collect()
}

fn string_array(source: &str, name: &str) -> Vec<String> {
    let re = Regex::new(&format!(r"const {name} = \[([^\]]*)\]")).expect("valid pattern");
    re.captures(source)
        .map(|c| all_captures(&c[1], r"'([^']+)'"))
        .unwrap_or_default()
}

#[derive(Clone, Debug)]
pub struct Bubblewrap {
    /// The executable the user (or PATH) pointed at.
    pub executable: PathBuf,
    /// Node used to run it, when `executable` resolves to a JavaScript file.
    pub node: Option<PathBuf>,
    pub script: Option<PathBuf>,
    pub version: Option<String>,
    pub capabilities: Capabilities,
    /// Environment applied to every invocation.
    pub env: BTreeMap<String, String>,
}

impl Bubblewrap {
    pub fn locate(
        executable: &Path,
        node: Option<&Path>,
        env: &BTreeMap<String, String>,
    ) -> Result<Self> {
        let real = std::fs::canonicalize(executable)
            .with_context(|| format!("Bubblewrap not found at {}", executable.display()))?;
        let is_js = real.extension().is_some_and(|e| e == "js");
        let package_dir = real.ancestors().find(|dir| {
            std::fs::read_to_string(dir.join("package.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .is_some_and(|v| v["name"] == PACKAGE)
        });
        let version = package_dir.and_then(|dir| {
            let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
            let json: serde_json::Value = serde_json::from_str(&text).ok()?;
            json["version"].as_str().map(str::to_string)
        });
        let mut env = env.clone();
        if let Some(dir) = node.and_then(Path::parent) {
            let base = env
                .get("PATH")
                .cloned()
                .or_else(|| std::env::var("PATH").ok())
                .unwrap_or_default();
            env.insert("PATH".into(), format!("{}:{base}", dir.display()));
        }
        Ok(Self {
            executable: executable.to_path_buf(),
            node: node.filter(|_| is_js).map(Path::to_path_buf),
            script: is_js.then_some(real.clone()),
            version,
            capabilities: package_dir.map(Capabilities::detect).unwrap_or_default(),
            env,
        })
    }

    fn base(&self) -> CommandSpec {
        let mut spec = match (&self.node, &self.script) {
            (Some(node), Some(script)) => {
                CommandSpec::new(node).arg(script.to_string_lossy().into_owned())
            }
            _ => CommandSpec::new(&self.executable),
        };
        spec.env = self.env.clone();
        spec
    }

    /// A command, refused if the installed version does not list it.
    pub fn command(&self, name: &str) -> Result<CommandSpec> {
        let known = &self.capabilities.commands;
        if !known.is_empty() && !known.contains(name) {
            bail!(
                "Bubblewrap {} has no \"{name}\" command.",
                self.version.as_deref().unwrap_or("(unknown version)")
            );
        }
        Ok(self.base().arg(name))
    }

    pub fn init(&self, manifest_url: &str, directory: &Path) -> Result<CommandSpec> {
        let url = url::Url::parse(manifest_url).context("invalid manifest URL")?;
        if !matches!(url.scheme(), "http" | "https") {
            bail!("The manifest URL must use http or https.");
        }
        Ok(self
            .command("init")?
            .arg(format!("--manifest={url}"))
            .arg(format!("--directory={}", directory.display()))
            .cwd(directory))
    }

    /// Always keeps the version: BubbleDesk manages versions itself, which also
    /// stops Bubblewrap rewriting (and trimming) `twa-manifest.json`.
    pub fn update(&self, directory: &Path) -> Result<CommandSpec> {
        Ok(self
            .command("update")?
            .arg("--skipVersionUpgrade")
            .arg(format!(
                "--manifest={}",
                directory.join("twa-manifest.json").display()
            ))
            .arg(format!("--directory={}", directory.display()))
            .cwd(directory))
    }

    pub fn build(&self, directory: &Path, options: &BuildOptions) -> Result<CommandSpec> {
        let mut spec = self.command("build")?;
        if options.skip_signing {
            spec = spec.arg("--skipSigning");
        }
        if options.skip_pwa_validation {
            spec = spec.arg("--skipPwaValidation");
        }
        Ok(spec.args(options.extra_args.clone()).cwd(directory))
    }

    pub fn doctor(&self) -> Result<CommandSpec> {
        self.command("doctor")
    }

    pub fn validate(&self, url: &str) -> Result<CommandSpec> {
        Ok(self.command("validate")?.arg(format!("--url={url}")))
    }

    pub fn update_config(&self, jdk: Option<&Path>, sdk: Option<&Path>) -> Result<CommandSpec> {
        let mut spec = self.command("updateConfig")?;
        if let Some(p) = jdk {
            spec = spec.arg(format!("--jdkPath={}", p.display()));
        }
        if let Some(p) = sdk {
            spec = spec.arg(format!("--androidSdkPath={}", p.display()));
        }
        Ok(spec)
    }

    /// `bubblewrap fingerprint <add|remove|list|generateAssetLinks>`.
    pub fn fingerprint(
        &self,
        directory: &Path,
        subcommand: &str,
        value: Option<&str>,
        name: Option<&str>,
    ) -> Result<CommandSpec> {
        let mut spec = self.command("fingerprint")?.arg(subcommand);
        if let Some(v) = value {
            spec = spec.arg(v);
        }
        if let Some(n) = name.filter(|n| !n.is_empty()) {
            spec = spec.arg(format!("--name={n}"));
        }
        Ok(spec
            .arg(format!(
                "--manifest={}",
                directory.join("twa-manifest.json").display()
            ))
            .cwd(directory))
    }

    pub fn install(&self, apk: &Path) -> Result<CommandSpec> {
        Ok(self
            .command("install")?
            .arg(format!("--apkFile={}", apk.display())))
    }
}

#[derive(Clone, Debug, Default)]
pub struct BuildOptions {
    pub skip_signing: bool,
    pub skip_pwa_validation: bool,
    pub extra_args: Vec<String>,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A minimal fake installation laid out like the real npm package.
    pub(crate) fn fake_package(root: &Path) -> PathBuf {
        let pkg = root.join("lib/node_modules/@bubblewrap/cli");
        let core = pkg.join("node_modules/@bubblewrap/core/dist/lib");
        for d in [pkg.join("bin"), pkg.join("dist/lib"), core.join("features")] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(
            pkg.join("package.json"),
            r#"{"name":"@bubblewrap/cli","version":"9.9.9"}"#,
        )
        .unwrap();
        std::fs::write(pkg.join("bin/bubblewrap.js"), "").unwrap();
        std::fs::write(
            pkg.join("dist/lib/Cli.js"),
            "switch (command) { case 'init': case 'build': case 'update': }",
        )
        .unwrap();
        std::fs::write(
            core.join("TwaManifest.js"),
            "const DISPLAY_MODE_VALUES = ['standalone', 'fullscreen'];\n\
             const ORIENTATION_VALUES = ['default',\n 'portrait'];\n\
             this.packageId = data.packageId; this.host = data.host;",
        )
        .unwrap();
        std::fs::write(
            core.join("features/FeatureManager.js"),
            "twaManifest.features.locationDelegation",
        )
        .unwrap();
        pkg.join("bin/bubblewrap.js")
    }

    #[test]
    fn detects_version_and_capabilities_from_the_installation() {
        let tmp = tempfile::tempdir().unwrap();
        let script = fake_package(tmp.path());
        let bw = Bubblewrap::locate(&script, Some(Path::new("/usr/bin/node")), &BTreeMap::new())
            .unwrap();
        assert_eq!(bw.version.as_deref(), Some("9.9.9"));
        assert!(bw.capabilities.has_command("build"));
        assert!(bw.capabilities.supports("host"));
        assert!(!bw.capabilities.supports("shareTarget"));
        assert!(bw.capabilities.supports_feature("locationDelegation"));
        assert_eq!(bw.capabilities.display_modes, ["standalone", "fullscreen"]);
        assert_eq!(bw.capabilities.orientations, ["default", "portrait"]);
        assert!(bw.doctor().is_err(), "unlisted commands are refused");
    }

    #[test]
    fn generates_structured_commands() {
        let tmp = tempfile::tempdir().unwrap();
        let script = fake_package(tmp.path());
        let bw = Bubblewrap::locate(&script, Some(Path::new("/usr/bin/node")), &BTreeMap::new())
            .unwrap();
        let dir = Path::new("/tmp/My Ünicode App");
        let init = bw.init("https://example.com/m.json", dir).unwrap();
        assert_eq!(init.program, Path::new("/usr/bin/node"));
        assert_eq!(
            &init.args[1..],
            [
                "init",
                "--manifest=https://example.com/m.json",
                "--directory=/tmp/My Ünicode App"
            ]
        );
        assert!(bw.init("file:///etc/passwd", dir).is_err());
        let build = bw
            .build(
                dir,
                &BuildOptions {
                    skip_signing: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(&build.args[1..], ["build", "--skipSigning"]);
        assert_eq!(build.cwd.as_deref(), Some(dir));
        assert!(bw
            .update(dir)
            .unwrap()
            .args
            .contains(&"--skipVersionUpgrade".to_string()));
    }
}
