//! Local build history, logs and release files.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::storage::{load_json, save_json};
use crate::util::{safe_file_name, sha256_file, unused_path};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Artifact {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
}

impl Artifact {
    pub fn read(path: &Path) -> Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            size: std::fs::metadata(path)?.len(),
            sha256: sha256_file(path)?,
        })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    pub id: String,
    pub project_id: String,
    pub project_name: String,
    pub version_name: String,
    pub version_code: u64,
    pub date: DateTime<Local>,
    pub duration_secs: u64,
    pub success: bool,
    pub error: String,
    pub apk: Option<Artifact>,
    pub aab: Option<Artifact>,
    pub log: Option<PathBuf>,
    pub release_notes: String,
    /// Copy of `twa-manifest.json` used for this build.
    pub config: Option<PathBuf>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    /// Newest first.
    pub records: Vec<Record>,
}

impl History {
    pub fn load(path: &Path) -> Self {
        load_json(path)
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        save_json(path, self)
    }

    pub fn add(&mut self, record: Record) {
        self.records.insert(0, record);
    }

    pub fn successes(&self) -> usize {
        self.records.iter().filter(|r| r.success).count()
    }
    pub fn failures(&self) -> usize {
        self.records.len() - self.successes()
    }
    pub fn last_for(&self, project_id: &str) -> Option<&Record> {
        self.records.iter().find(|r| r.project_id == project_id)
    }
    pub fn highest_built_code(&self, project_id: &str) -> Option<u64> {
        self.records
            .iter()
            .filter(|r| r.success && r.project_id == project_id)
            .map(|r| r.version_code)
            .max()
    }

    /// `success`: `None` lists everything.
    pub fn filter(&self, query: &str, success: Option<bool>) -> Vec<&Record> {
        let query = query.trim().to_lowercase();
        self.records
            .iter()
            .filter(|r| success.is_none_or(|s| r.success == s))
            .filter(|r| {
                query.is_empty()
                    || format!(
                        "{} {} {} {}",
                        r.project_name,
                        r.version_name,
                        r.version_code,
                        r.date.format("%Y-%m-%d")
                    )
                    .to_lowercase()
                    .contains(&query)
            })
            .collect()
    }

    /// Remove a record and its stored log and configuration. Release files stay.
    pub fn remove(&mut self, id: &str) {
        if let Some(i) = self.records.iter().position(|r| r.id == id) {
            let r = self.records.remove(i);
            for file in [r.log, r.config].into_iter().flatten() {
                let _ = std::fs::remove_file(file);
            }
        }
    }

    /// Delete logs beyond the newest `keep` (0 keeps all).
    pub fn apply_retention(&mut self, keep: usize) {
        if keep == 0 {
            return;
        }
        for r in self.records.iter_mut().skip(keep) {
            if let Some(log) = r.log.take() {
                let _ = std::fs::remove_file(log);
            }
        }
    }
}

/// Copy a package to `directory` under a descriptive, never overwriting name.
pub fn export_release(
    source: &Path,
    directory: &Path,
    app: &str,
    version_name: &str,
    version_code: u64,
) -> Result<PathBuf> {
    std::fs::create_dir_all(directory)
        .with_context(|| format!("cannot create {}", directory.display()))?;
    let ext = source.extension().and_then(|e| e.to_str()).unwrap_or("bin");
    let name = format!(
        "{}-{}-{version_code}.{ext}",
        safe_file_name(app),
        safe_file_name(version_name)
    );
    let target = unused_path(&directory.join(name));
    std::fs::copy(source, &target)
        .with_context(|| format!("cannot copy to {}", target.display()))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, project: &str, success: bool, code: u64) -> Record {
        Record {
            id: id.into(),
            project_id: project.into(),
            project_name: format!("App {project}"),
            version_name: "1.0".into(),
            version_code: code,
            success,
            date: Local::now(),
            ..Default::default()
        }
    }

    #[test]
    fn filters_counts_and_prunes() {
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("old.log");
        std::fs::write(&log, "x").unwrap();
        let mut h = History::default();
        h.add(Record {
            log: Some(log.clone()),
            ..record("1", "a", true, 3)
        });
        h.add(record("2", "a", false, 9));
        h.add(record("3", "b", true, 1));
        assert_eq!((h.successes(), h.failures()), (2, 1));
        assert_eq!(h.highest_built_code("a"), Some(3), "failures ignored");
        assert_eq!(h.filter("app b", None).len(), 1);
        assert_eq!(h.filter("", Some(false))[0].id, "2");
        h.apply_retention(2);
        assert!(!log.exists());
        h.remove("2");
        assert_eq!(h.records.len(), 2);
    }

    #[test]
    fn exports_never_overwrite_and_report_checksums() {
        let tmp = tempfile::tempdir().unwrap();
        let apk = tmp.path().join("app-release-signed.apk");
        std::fs::write(&apk, "abc").unwrap();
        let out = tmp.path().join("ütgåva dir");
        let a = export_release(&apk, &out, "My/App", "1.0", 2).unwrap();
        let b = export_release(&apk, &out, "My/App", "1.0", 2).unwrap();
        assert_ne!(a, b);
        assert_eq!(a.file_name().unwrap(), "My-App-1.0-2.apk");
        assert_eq!(
            Artifact::read(&a).unwrap().sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
