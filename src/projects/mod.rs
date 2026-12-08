//! The list of projects BubbleDesk manages, and file operations on them.

pub mod versions;

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::bubblewrap::project::{TwaProject, APP_DIR};
use crate::storage::{load_json, save_json};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DalStatus {
    pub checked: Option<DateTime<Local>>,
    pub verified: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VersionRecord {
    pub name: String,
    pub code: u64,
    pub date: DateTime<Local>,
    #[serde(default)]
    pub notes: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub id: String,
    pub dir: PathBuf,
    /// Name shown in BubbleDesk; the app name is used when unset.
    pub label: Option<String>,
    pub favorite: bool,
    pub archived: bool,
    pub added: Option<DateTime<Local>>,
    pub signing_key: Option<String>,
    pub release_notes: String,
    pub versions: Vec<VersionRecord>,
    pub asset_links: DalStatus,
}

impl Entry {
    pub fn title(&self) -> String {
        if let Some(label) = self.label.as_ref().filter(|l| !l.is_empty()) {
            return label.clone();
        }
        TwaProject::load(&self.dir)
            .ok()
            .map(|p| p.str("name").to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| {
                self.dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Project".into())
            })
    }

    /// Remember a version, updating the notes if it is already listed.
    pub fn record_version(&mut self, name: &str, code: u64, notes: &str) {
        match self
            .versions
            .iter_mut()
            .find(|v| v.name == name && v.code == code)
        {
            Some(v) => v.notes = notes.to_string(),
            None => self.versions.push(VersionRecord {
                name: name.into(),
                code,
                date: Local::now(),
                notes: notes.into(),
            }),
        }
    }
}

/// A collision free identifier that needs no extra dependency.
pub fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!(
        "{:x}-{:x}-{:x}",
        Local::now().timestamp_micros(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Sort {
    #[default]
    Name,
    Recent,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Registry {
    pub projects: Vec<Entry>,
}

impl Registry {
    pub fn load(path: &Path) -> Self {
        load_json(path)
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        save_json(path, self)
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.projects.iter().find(|p| p.id == id)
    }
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Entry> {
        self.projects.iter_mut().find(|p| p.id == id)
    }

    /// Add an existing project folder; adding it twice returns the same entry.
    pub fn add(&mut self, dir: &Path) -> Result<String> {
        let project = TwaProject::load(dir)
            .with_context(|| format!("{} is not a Bubblewrap project", dir.display()))?;
        let dir = std::fs::canonicalize(dir)?;
        if let Some(existing) = self.projects.iter().find(|p| p.dir == dir) {
            return Ok(existing.id.clone());
        }
        let mut entry = Entry {
            id: new_id(),
            dir,
            added: Some(Local::now()),
            ..Default::default()
        };
        entry.record_version(project.version_name(), project.version_code(), "");
        self.projects.push(entry);
        Ok(self.projects.last().expect("just pushed").id.clone())
    }

    /// Forget a project. Files are left untouched.
    pub fn remove(&mut self, id: &str) {
        self.projects.retain(|p| p.id != id);
    }

    pub fn search(&self, query: &str, sort: Sort, archived: bool) -> Vec<&Entry> {
        let query = query.trim().to_lowercase();
        let mut list: Vec<(&Entry, String)> = self
            .projects
            .iter()
            .filter(|p| p.archived == archived)
            .map(|p| (p, p.title()))
            .filter(|(p, title)| {
                if query.is_empty() {
                    return true;
                }
                let package = TwaProject::load(&p.dir)
                    .map(|t| format!("{} {}", t.str("packageId"), t.str("host")))
                    .unwrap_or_default();
                format!("{title} {package} {}", p.dir.display())
                    .to_lowercase()
                    .contains(&query)
            })
            .collect();
        list.sort_by(|(a, at), (b, bt)| {
            b.favorite.cmp(&a.favorite).then_with(|| match sort {
                Sort::Name => at.to_lowercase().cmp(&bt.to_lowercase()),
                Sort::Recent => b.added.cmp(&a.added),
            })
        });
        list.into_iter().map(|(p, _)| p).collect()
    }
}

/// Folders containing `twa-manifest.json`, up to `depth` levels below `root`.
pub fn scan(root: &Path, depth: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    walk(root, depth, &mut found);
    found.sort();
    found
}

fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    if TwaProject::is_project(dir) {
        found.push(dir.to_path_buf());
        return;
    }
    if depth == 0 || found.len() > 500 {
        return;
    }
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // `file_type` does not follow symlinks, so loops are impossible.
        if entry.file_type().is_ok_and(|t| t.is_dir())
            && !name.starts_with('.')
            && name != "node_modules"
        {
            walk(&entry.path(), depth - 1, found);
        }
    }
}

/// Whether a file name is that of a keystore.
pub fn is_key_file(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_lowercase();
    [".keystore", ".jks", ".p12", ".pfx"]
        .iter()
        .any(|e| lower.ends_with(e))
}

/// Source files of a project: no build products and never any signing key.
fn project_files(root: &Path) -> Result<Vec<PathBuf>> {
    fn visit(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = entry.file_type()?;
            let relative = path.strip_prefix(root)?.to_path_buf();
            if kind.is_dir() {
                // Only the build folders: a Java package may be named "build".
                let skip = name == ".gradle"
                    || ["build", "app/build", "releases"]
                        .iter()
                        .any(|d| relative == Path::new(d))
                    || relative == Path::new(APP_DIR).join("backups");
                if !skip {
                    visit(root, &path, out)?;
                }
            } else if kind.is_file() {
                let lower = name.to_lowercase();
                let excluded = is_key_file(&path)
                    || [".apk", ".aab", ".idsig"]
                        .iter()
                        .any(|e| lower.ends_with(e))
                    || lower == "local.properties";
                if !excluded {
                    out.push(relative);
                }
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(root, root, &mut out)?;
    out.sort();
    Ok(out)
}

/// Copy a project into a new, empty folder.
pub fn duplicate(source: &Path, target: &Path) -> Result<()> {
    crate::util::check_shell_safe_path(target)?;
    if target.exists() && std::fs::read_dir(target)?.next().is_some() {
        bail!("{} is not empty.", target.display());
    }
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if real(target).starts_with(real(source)) {
        bail!("Choose a folder outside the original project.");
    }
    let original = TwaProject::load(source)?;
    for relative in project_files(source)? {
        let to = target.join(&relative);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(source.join(&relative), to)?;
    }
    // Keys are not copied: keep pointing at the original keystore.
    if let Some(key) = original.key_path() {
        let mut copy = TwaProject::load(target)?;
        copy.set_signing_key(&key, original.key_alias());
        copy.save()?;
    }
    Ok(())
}

/// Write a zip archive of the project sources (without keys or build output).
pub fn export_zip(source: &Path, target: &Path) -> Result<()> {
    if target.exists() {
        bail!("{} already exists.", target.display());
    }
    write_zip(source, target, &[target])
}

/// Like [`export_zip`], replacing `target` only once the new archive is complete.
pub fn export_zip_replacing(source: &Path, target: &Path) -> Result<()> {
    if is_key_file(target) {
        bail!("{} is a signing key and is not replaced.", target.display());
    }
    let tmp = target.with_file_name(format!(".bubbledesk-export-{}.tmp", new_id()));
    write_zip(source, &tmp, &[&tmp, target])
        .and_then(|_| Ok(std::fs::rename(&tmp, target)?))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

fn write_zip(source: &Path, output: &Path, skip: &[&Path]) -> Result<()> {
    let files = project_files(source)?;
    let mut zip = zip::ZipWriter::new(std::fs::File::create(output)?);
    for relative in files {
        if skip.contains(&source.join(&relative).as_path()) {
            continue;
        }
        let executable = relative.file_name().is_some_and(|n| n == "gradlew");
        let options = zip::write::SimpleFileOptions::default().unix_permissions(if executable {
            0o755
        } else {
            0o644
        });
        zip.start_file(relative.to_string_lossy(), options)?;
        zip.write_all(&std::fs::read(source.join(&relative))?)?;
    }
    zip.finish()?;
    Ok(())
}

/// Permanently delete a project folder. Callers must confirm explicitly.
/// Returns an error, deleting nothing, if a keystore lives inside.
pub fn delete_files(dir: &Path) -> Result<()> {
    if !TwaProject::is_project(dir) {
        bail!("{} is not a Bubblewrap project.", dir.display());
    }
    fn has_key(dir: &Path) -> bool {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                let name = e.file_name().to_string_lossy().to_lowercase();
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    has_key(&e.path())
                } else {
                    is_key_file(Path::new(&name))
                }
            })
    }
    // The configured key counts whatever it is called.
    let configured_inside = TwaProject::load(dir)
        .ok()
        .and_then(|p| p.key_path())
        .and_then(|k| std::fs::canonicalize(k).ok())
        .zip(std::fs::canonicalize(dir).ok())
        .is_some_and(|(key, dir)| key.starts_with(dir));
    if configured_inside || has_key(dir) {
        bail!("This folder contains a signing key. Move the key somewhere safe first; BubbleDesk never deletes signing keys.");
    }
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir.join("app/build")).unwrap();
        std::fs::write(
            dir.join("twa-manifest.json"),
            format!(r#"{{"name":"{name}","packageId":"com.e.{name}","signingKey":{{"path":"./android.keystore","alias":"a"}}}}"#),
        )
        .unwrap();
        std::fs::write(dir.join("android.keystore"), "KEY").unwrap();
        std::fs::write(dir.join("app/build.gradle"), "g").unwrap();
        std::fs::write(dir.join("app/build/big"), "b").unwrap();
    }

    #[test]
    fn imports_searches_and_sorts() {
        let tmp = tempfile::tempdir().unwrap();
        make(&tmp.path().join("ä one/beta"), "beta");
        make(&tmp.path().join("alpha"), "alpha");
        let found = scan(tmp.path(), 3);
        assert_eq!(found.len(), 2);
        let mut reg = Registry::default();
        for dir in &found {
            reg.add(dir).unwrap();
        }
        let again = reg.add(&found[0]).unwrap();
        assert_eq!(reg.projects.len(), 2, "no duplicates: {again}");
        assert_eq!(reg.search("", Sort::Name, false)[0].title(), "alpha");
        assert_eq!(reg.search("com.e.beta", Sort::Name, false).len(), 1);
        let beta = reg.search("beta", Sort::Name, false)[0].id.clone();
        reg.get_mut(&beta).unwrap().favorite = true;
        assert_eq!(reg.search("", Sort::Name, false)[0].title(), "beta");
        reg.remove(&beta);
        assert!(found.iter().all(|d| d.exists()), "files are kept");
        assert!(reg.add(tmp.path()).is_err());
    }

    #[test]
    fn duplicate_and_export_never_copy_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src ü");
        make(&src, "x");
        let dst = tmp.path().join("copy");
        duplicate(&src, &dst).unwrap();
        assert!(dst.join("app/build.gradle").exists());
        assert!(!dst.join("android.keystore").exists());
        assert!(!dst.join("app/build/big").exists());
        assert_eq!(
            TwaProject::load(&dst).unwrap().key_path().unwrap(),
            src.join("android.keystore")
        );
        assert!(duplicate(&src, &dst).is_err());

        let zip = tmp.path().join("out.zip");
        export_zip(&src, &zip).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().to_string())
            .collect();
        assert!(names.contains(&"twa-manifest.json".to_string()));
        assert!(!names.iter().any(|n| n.contains("keystore")), "{names:?}");

        std::fs::create_dir_all(src.join("app/src/main/java/com/build")).unwrap();
        std::fs::write(src.join("app/src/main/java/com/build/A.java"), "a").unwrap();
        std::fs::write(&zip, "previous").unwrap();
        export_zip_replacing(&src, &zip).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap();
        assert!(archive
            .by_name("app/src/main/java/com/build/A.java")
            .is_ok());
        assert!(export_zip_replacing(&src, &src.join("android.keystore")).is_err());

        assert!(delete_files(&src).is_err(), "contains a key");
        delete_files(&dst).unwrap();
        assert!(!dst.exists());
    }
}
