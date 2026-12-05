//! Signing passwords, kept only in the system keyring (Linux Secret Service).
//! Nothing here is ever written to a project file, setting or log.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

const SERVICE: &str = "org.bubbledesk.BubbleDesk";

#[derive(Clone, Serialize, Deserialize)]
pub struct KeyPasswords {
    pub store: String,
    pub key: String,
}

impl std::fmt::Debug for KeyPasswords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyPasswords(••••••)")
    }
}

fn entry(key_id: &str) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, key_id).context("the system keyring is not available")
}

pub fn store(key_id: &str, passwords: &KeyPasswords) -> Result<()> {
    entry(key_id)?
        .set_password(&serde_json::to_string(passwords)?)
        .context("could not save the passwords in the system keyring")
}

/// `None` means the caller has to ask the user.
pub fn load(key_id: &str) -> Option<KeyPasswords> {
    let text = entry(key_id).ok()?.get_password().ok()?;
    serde_json::from_str(&text).ok()
}

pub fn delete(key_id: &str) -> Result<()> {
    match entry(key_id)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e).context("could not remove the passwords from the system keyring"),
    }
}
