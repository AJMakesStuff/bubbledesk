//! Signing keys through the JDK's `keytool`. Passwords travel only in the
//! environment of the child process (`-storepass:env`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::bubblewrap::runner::{capture, Captured, CommandSpec};
use crate::bubblewrap::validation;
use crate::credentials::KeyPasswords;

const STORE_VAR: &str = "BUBBLEDESK_STOREPASS";
const KEY_VAR: &str = "BUBBLEDESK_KEYPASS";
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CertificateInfo {
    pub alias: String,
    pub entry_type: String,
    pub owner: String,
    pub issuer: String,
    pub created: String,
    pub valid_from: String,
    pub valid_until: String,
    pub sha1: String,
    pub sha256: String,
}

/// A keystore BubbleDesk knows about. No passwords are stored here.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyRecord {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub alias: String,
    /// Cached from the last inspection.
    pub certificate: Option<CertificateInfo>,
}

#[derive(Clone, Debug)]
pub struct NewKey {
    pub path: PathBuf,
    pub alias: String,
    pub full_name: String,
    pub organizational_unit: String,
    pub organization: String,
    pub country: String,
    pub validity_days: u32,
}

/// Parse the English output of `keytool -list -v`.
pub fn parse_listing(output: &str) -> Vec<CertificateInfo> {
    let mut entries: Vec<CertificateInfo> = Vec::new();
    // Only the first certificate of a chain describes the signing key.
    let mut leaf_done = false;
    for line in output.lines().map(str::trim) {
        if let Some(alias) = line.strip_prefix("Alias name:") {
            entries.push(CertificateInfo {
                alias: alias.trim().to_string(),
                ..Default::default()
            });
            leaf_done = false;
            continue;
        }
        let Some(entry) = entries.last_mut() else {
            continue;
        };
        if leaf_done {
            continue;
        }
        let value = |prefix: &str| line.strip_prefix(prefix).map(|v| v.trim().to_string());
        if let Some(v) = value("Creation date:") {
            entry.created = v;
        } else if let Some(v) = value("Entry type:") {
            entry.entry_type = v;
        } else if let Some(v) = value("Owner:") {
            entry.owner = v;
        } else if let Some(v) = value("Issuer:") {
            entry.issuer = v;
        } else if let Some(v) = value("Valid from:") {
            if let Some((from, until)) = v.split_once(" until: ") {
                entry.valid_from = from.trim().to_string();
                entry.valid_until = until.trim().to_string();
            }
        } else if let Some(v) = value("SHA1:") {
            entry.sha1 = v;
        } else if let Some(v) = value("SHA256:") {
            entry.sha256 = v;
        } else if line.starts_with("Certificate[2]") {
            leaf_done = true;
        }
    }
    entries
}

pub struct Keytool {
    pub program: PathBuf,
}

impl Keytool {
    fn spec(&self) -> CommandSpec {
        // The JVM ignores LANG for its messages, so force English for parsing.
        // Without a UTF-8 locale it also turns non-ASCII file names into "?".
        CommandSpec::new(&self.program)
            .arg("-J-Duser.language=en")
            .env("LC_ALL", "C.UTF-8")
    }

    fn run(&self, spec: CommandSpec, what: &str) -> Result<Captured> {
        let out = capture(&spec, TIMEOUT)?;
        let text = format!("{}{}", out.stdout, out.stderr);
        if !out.success() && text.contains("password was incorrect") {
            bail!("Incorrect keystore password.");
        }
        if !out.success() && text.contains("Cannot recover key") {
            bail!("Incorrect key password.");
        }
        out.require_success(what)
    }

    pub fn generate(&self, key: &NewKey, passwords: &KeyPasswords) -> Result<()> {
        crate::util::check_shell_safe_path(&key.path)?;
        validation::validate_alias(&key.alias)?;
        validation::validate_password(&passwords.store)?;
        validation::validate_password(&passwords.key)?;
        if key.path.exists() {
            bail!(
                "{} already exists. Existing signing keys are never overwritten.",
                key.path.display()
            );
        }
        if key.full_name.trim().is_empty() {
            bail!("Enter the name to put in the certificate.");
        }
        let country = key.country.trim();
        if !country.is_empty() && country.chars().count() != 2 {
            bail!("The country code has two letters.");
        }
        if key.validity_days < 1 || key.validity_days > 100_000 {
            bail!("The validity period is out of range.");
        }
        let escape = |v: &str| {
            let mut out = String::new();
            for c in v.trim().chars() {
                if ",+\"\\<>;=".contains(c) {
                    out.push('\\');
                }
                out.push(c);
            }
            out
        };
        let dname = [
            ("CN", key.full_name.as_str()),
            ("OU", key.organizational_unit.as_str()),
            ("O", key.organization.as_str()),
            ("C", country),
        ]
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| format!("{k}={}", escape(v)))
        .collect::<Vec<_>>()
        .join(", ");
        if let Some(parent) = key.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // PKCS12 cannot give the key a password of its own.
        let store_type = if passwords.store == passwords.key {
            "pkcs12"
        } else {
            "jks"
        };
        let spec = self
            .spec()
            .args(["-genkeypair", "-keyalg", "RSA", "-keysize", "2048"])
            .args(["-storetype", store_type])
            .arg("-validity")
            .arg(key.validity_days.to_string())
            .arg("-alias")
            .arg(&key.alias)
            .arg("-dname")
            .arg(dname)
            .arg("-keystore")
            .arg(key.path.to_string_lossy().into_owned())
            .args(["-storepass:env", STORE_VAR, "-keypass:env", KEY_VAR])
            .secret(STORE_VAR, &passwords.store)
            .secret(KEY_VAR, &passwords.key);
        self.run(spec, "Creating the signing key")?;
        crate::platform::make_private(&key.path)?;
        Ok(())
    }

    /// All entries of a keystore.
    pub fn list(&self, path: &Path, store_password: &str) -> Result<Vec<CertificateInfo>> {
        if !path.is_file() {
            bail!("Missing signing key: {} does not exist.", path.display());
        }
        let spec = self
            .spec()
            .args(["-list", "-v", "-keystore"])
            .arg(path.to_string_lossy().into_owned())
            .args(["-storepass:env", STORE_VAR])
            .secret(STORE_VAR, store_password);
        let out = self.run(spec, "Reading the keystore")?;
        Ok(parse_listing(&out.stdout))
    }

    pub fn inspect(&self, path: &Path, alias: &str, store: &str) -> Result<CertificateInfo> {
        self.list(path, store)?
            .into_iter()
            .find(|c| c.alias.eq_ignore_ascii_case(alias))
            .with_context(|| format!("The keystore has no key named \"{alias}\"."))
    }

    /// Check both passwords by signing a throwaway certificate request.
    pub fn verify(
        &self,
        path: &Path,
        alias: &str,
        passwords: &KeyPasswords,
    ) -> Result<CertificateInfo> {
        let info = self.inspect(path, alias, &passwords.store)?;
        let spec = self
            .spec()
            .args(["-certreq", "-alias", alias, "-keystore"])
            .arg(path.to_string_lossy().into_owned())
            .args(["-storepass:env", STORE_VAR, "-keypass:env", KEY_VAR])
            .secret(STORE_VAR, &passwords.store)
            .secret(KEY_VAR, &passwords.key);
        self.run(spec, "Verifying the key password")?;
        Ok(info)
    }

    /// Write the public certificate in PEM form.
    pub fn export_certificate(
        &self,
        path: &Path,
        alias: &str,
        store: &str,
        target: &Path,
    ) -> Result<()> {
        if target.exists() {
            bail!("{} already exists.", target.display());
        }
        let spec = self
            .spec()
            .args(["-exportcert", "-rfc", "-alias", alias, "-keystore"])
            .arg(path.to_string_lossy().into_owned())
            .arg("-file")
            .arg(target.to_string_lossy().into_owned())
            .args(["-storepass:env", STORE_VAR])
            .secret(STORE_VAR, store);
        self.run(spec, "Exporting the certificate")?;
        Ok(())
    }
}

impl Keytool {
    /// Like [`Keytool::export_certificate`], replacing `target` only once the
    /// certificate has been written, and never replacing a keystore.
    pub fn export_certificate_replacing(
        &self,
        path: &Path,
        alias: &str,
        store: &str,
        target: &Path,
    ) -> Result<()> {
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        if real(target) == real(path) || crate::projects::is_key_file(target) {
            bail!("{} is a signing key and is not replaced.", target.display());
        }
        let tmp = target.with_file_name(format!(".{}.pem.tmp", crate::projects::new_id()));
        self.export_certificate(path, alias, store, &tmp)
            .and_then(|_| Ok(std::fs::rename(&tmp, target)?))
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })
    }
}

/// Copy a keystore without ever replacing an existing file.
pub fn backup_keystore(source: &Path, directory: &Path) -> Result<PathBuf> {
    let name = source.file_name().context("keystore has no file name")?;
    let target = crate::util::unused_path(&directory.join(name));
    std::fs::copy(source, &target)
        .with_context(|| format!("cannot copy to {}", target.display()))?;
    crate::platform::make_private(&target)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = "Keystore type: PKCS12\n\
Your keystore contains 1 entry\n\n\
Alias name: android\n\
Creation date: Dec 5, 2026\n\
Entry type: PrivateKeyEntry\n\
Certificate chain length: 2\n\
Certificate[1]:\n\
Owner: CN=Jane, C=SE\n\
Issuer: CN=Jane, C=SE\n\
Serial number: 1\n\
Valid from: Sat Dec 05 10:00:00 CET 2026 until: Wed Apr 22 11:00:00 CEST 2081\n\
Certificate fingerprints:\n\
\t SHA1: AA:BB\n\
\t SHA256: 14:6D:E9\n\
Certificate[2]:\n\
\t SHA256: FF:FF\n";

    #[test]
    fn parses_certificate_fingerprints() {
        let list = parse_listing(LISTING);
        assert_eq!(list.len(), 1);
        let c = &list[0];
        assert_eq!(c.alias, "android");
        assert_eq!(c.sha256, "14:6D:E9", "only the leaf certificate");
        assert_eq!(c.sha1, "AA:BB");
        assert_eq!(c.created, "Dec 5, 2026");
        assert!(c.valid_until.contains("2081"));
        assert!(parse_listing("keytool error").is_empty());
    }

    /// Real round trip when a JDK is installed.
    #[test]
    fn creates_and_verifies_a_real_keystore() {
        let Some(program) = crate::util_find_keytool() else {
            eprintln!("skipped: keytool is not installed");
            return;
        };
        let tool = Keytool { program };
        let tmp = tempfile::tempdir().unwrap();
        for (i, (store, key)) in [("store pass 1", "store pass 1"), ("storepw1", "keypw22")]
            .iter()
            .enumerate()
        {
            let new = NewKey {
                path: tmp.path().join(format!("nyckel ö {i}.keystore")),
                alias: "release".into(),
                full_name: "Doe, Jane".into(),
                organizational_unit: String::new(),
                organization: "Örg".into(),
                country: "SE".into(),
                validity_days: 10_000,
            };
            let pw = KeyPasswords {
                store: store.to_string(),
                key: key.to_string(),
            };
            tool.generate(&new, &pw).unwrap();
            assert!(tool.generate(&new, &pw).is_err(), "never overwrites");
            let info = tool.verify(&new.path, "release", &pw).unwrap();
            assert_eq!(info.sha256.len(), 95, "{info:?}");
            let wrong = KeyPasswords {
                store: "wrong-password".into(),
                key: pw.key.clone(),
            };
            let err = tool.verify(&new.path, "release", &wrong).unwrap_err();
            assert!(err.to_string().contains("password"), "{err}");
            let cert = tmp.path().join(format!("cert{i}.pem"));
            tool.export_certificate(&new.path, "release", &pw.store, &cert)
                .unwrap();
            assert!(std::fs::read_to_string(cert)
                .unwrap()
                .starts_with("-----BEGIN CERTIFICATE"));
            assert!(tool
                .export_certificate_replacing(&new.path, "release", &pw.store, &new.path)
                .is_err());
            assert!(new.path.is_file(), "the keystore is never replaced");
        }
    }
}
