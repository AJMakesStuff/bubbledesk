//! Small shared helpers: files, hashing, redaction and terminal text cleanup.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

/// Write a file through a temporary sibling so a crash never leaves it truncated.
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    // Replace what a symlink points at, not the link itself.
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let path = resolved.as_path();
    let parent = path.parent().context("path has no parent directory")?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("cannot create {}", parent.display()))?;
    let name = path.file_name().context("path has no file name")?;
    let tmp = parent.join(format!(
        ".{}.{}-{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let write = || -> Result<()> {
        std::fs::write(&tmp, data).with_context(|| format!("cannot write {}", path.display()))?;
        if let Ok(old) = std::fs::metadata(path) {
            std::fs::set_permissions(&tmp, old.permissions())?;
        }
        std::fs::rename(&tmp, path).with_context(|| format!("cannot replace {}", path.display()))
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file =
        std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hex(&hasher.finalize()))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// A destination that does not exist yet: `app.apk`, `app (2).apk`, ...
pub fn unused_path(wanted: &Path) -> PathBuf {
    // A dangling symlink is taken too: copying would write through it.
    let taken = |p: &Path| p.symlink_metadata().is_ok();
    if !taken(wanted) {
        return wanted.to_path_buf();
    }
    let stem = wanted
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = wanted
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    (2..)
        .map(|n| wanted.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !taken(p))
        .expect("an unused file name always exists")
}

/// Turn arbitrary text into a safe single path component.
pub fn safe_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|$`".contains(c) {
                '-'
            } else {
                c
            }
        })
        .collect();
    // File names are limited in bytes, and callers combine several of these.
    let mut short = String::new();
    for c in cleaned.trim().trim_matches('.').trim().chars().take(80) {
        if short.len() + c.len_utf8() > 100 {
            break;
        }
        short.push(c);
    }
    let short = short.trim_end();
    if short.is_empty() {
        "app".to_string()
    } else {
        short.to_string()
    }
}

/// Project and keystore paths end up inside shell strings inside Bubblewrap, so
/// characters that a double quoted shell string would interpret are refused.
pub fn check_shell_safe_path(path: &Path) -> Result<()> {
    let Some(text) = path.to_str() else {
        bail!("The path is not valid UTF-8.");
    };
    if !path.is_absolute() {
        bail!("Use an absolute path.");
    }
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        bail!("The path must not contain \"..\".");
    }
    if let Some(bad) = text
        .chars()
        .find(|c| c.is_control() || "\"$`\\".contains(*c))
    {
        bail!("The path contains {bad:?}, which Bubblewrap cannot handle safely.");
    }
    Ok(())
}

/// Join an untrusted relative name below `base`, refusing traversal.
pub fn safe_join(base: &Path, relative: &str) -> Result<PathBuf> {
    let rel = Path::new(relative);
    if rel
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        bail!("unsafe path: {relative}");
    }
    Ok(base.join(rel))
}

/// Removes secrets from text before it is displayed or stored.
#[derive(Clone, Default)]
pub struct Redactor {
    secrets: Vec<String>,
}

impl Redactor {
    pub fn new<I: IntoIterator<Item = String>>(secrets: I) -> Self {
        let mut r = Self::default();
        for s in secrets {
            r.add(s);
        }
        r
    }

    pub fn add(&mut self, secret: String) {
        if !secret.is_empty() && !self.secrets.contains(&secret) {
            self.secrets.push(secret);
            // Longest first so a secret containing another is fully removed.
            self.secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        }
    }

    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_string();
        for secret in &self.secrets {
            out = out.replace(secret, "••••••");
        }
        redact_patterns(&out)
    }
}

/// Catch password arguments even when the value is not known in advance.
fn redact_patterns(text: &str) -> String {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r#"(?x)
            (?P<key>
                (?:-storepass|-keypass|-srcstorepass|-deststorepass)(?:\s+|=)
              | (?:--ks-pass|--key-pass)(?:\s+|=)pass:
              | \bpass:
              | BUBBLEWRAP_(?:KEYSTORE|KEY)_PASSWORD=
            )
            (?P<value>"(?:[^"\\]|\\.)*"|'[^']*'|[^\s"']+)"#,
        )
        .expect("valid redaction pattern")
    });
    re.replace_all(text, "${key}••••••").into_owned()
}

/// Strip ANSI escape sequences and other control characters from one line.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                // CSI: parameters end with a byte in the @..~ range.
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC: ends with BEL or ESC \.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => out.push('\t'),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Splits a byte stream into clean lines. A bare carriage return restarts the
/// current line, which collapses progress bars into their final state.
#[derive(Default)]
pub struct LineAssembler {
    pending: Vec<u8>,
    saw_cr: bool,
}

impl LineAssembler {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        for &b in bytes {
            match b {
                b'\n' => {
                    lines.push(self.take());
                    self.saw_cr = false;
                }
                b'\r' => self.saw_cr = true,
                _ => {
                    if self.saw_cr {
                        self.pending.clear();
                        self.saw_cr = false;
                    }
                    self.pending.push(b);
                }
            }
        }
        lines
    }

    pub fn finish(&mut self) -> Option<String> {
        let line = self.take();
        (!line.is_empty()).then_some(line)
    }

    fn take(&mut self) -> String {
        let raw = std::mem::take(&mut self.pending);
        strip_ansi(&String::from_utf8_lossy(&raw))
    }
}

/// Parse a command line fragment typed by the user into arguments, honouring
/// quotes. No shell is involved, so nothing is expanded.
pub fn split_args(input: &str) -> Result<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote = None;
    for c in input.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            None => {
                current.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        bail!("Unterminated quote in arguments.");
    }
    if started {
        args.push(current);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_known_secrets_and_password_arguments() {
        let r = Redactor::new(["hunter22".to_string()]);
        assert!(!r.redact("password is hunter22!").contains("hunter22"));
        for line in [
            "keytool -storepass \"s3cret value\" -keypass abc123",
            "apksigner sign --ks-pass pass:\"abc123\" --key-pass pass:abc123",
            "BUBBLEWRAP_KEY_PASSWORD=abc123 bubblewrap build",
        ] {
            let out = Redactor::default().redact(line);
            assert!(!out.contains("abc123"), "{out}");
            assert!(!out.contains("s3cret"), "{out}");
        }
        assert_eq!(Redactor::default().redact("nothing here"), "nothing here");
    }

    #[test]
    fn line_assembler_strips_ansi_and_collapses_progress() {
        let mut a = LineAssembler::default();
        let lines = a.push(b"\x1b[32mok\x1b[0m\r\n 10%\r 100%\npartial");
        assert_eq!(lines, vec!["ok", " 100%"]);
        assert_eq!(a.finish().as_deref(), Some("partial"));
    }

    #[test]
    fn paths_with_spaces_and_unicode_are_accepted() {
        check_shell_safe_path(Path::new("/home/ü ser/Mes Projets/ünïcode 日本")).unwrap();
        assert!(check_shell_safe_path(Path::new("/tmp/$(rm -rf)")).is_err());
        assert!(check_shell_safe_path(Path::new("/tmp/a/../b")).is_err());
        assert!(check_shell_safe_path(Path::new("relative")).is_err());
        assert!(safe_join(Path::new("/tmp"), "../etc/passwd").is_err());
        assert!(safe_join(Path::new("/tmp"), "/etc/passwd").is_err());
        assert_eq!(safe_file_name("../a/b"), "-a-b");
    }

    #[test]
    fn long_names_stay_within_file_system_limits() {
        let long = safe_file_name(&"日".repeat(200));
        assert!(long.len() <= 100 && !long.is_empty(), "{}", long.len());
        assert_eq!(safe_file_name(&"a".repeat(200)).len(), 80);
    }

    #[test]
    fn atomic_write_keeps_links_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.json");
        let link = dir.path().join("link.json");
        std::fs::write(&real, "old").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        atomic_write(&link, b"new").unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        assert_eq!(real.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn unused_path_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("app.apk");
        std::fs::write(&p, b"x").unwrap();
        assert_eq!(unused_path(&p), dir.path().join("app (2).apk"));
    }

    #[test]
    fn splits_arguments_without_a_shell() {
        assert_eq!(
            split_args("--a=\"x y\" $HOME ''").unwrap(),
            vec!["--a=x y", "$HOME", ""]
        );
        assert!(split_args("\"open").is_err());
    }
}
