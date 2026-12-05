//! Core logic of BubbleDesk. Nothing in this library depends on GTK, so it can
//! be unit tested and reused by other front ends.

pub mod android;
pub mod bubblewrap;
pub mod builds;
pub mod credentials;
pub mod dependencies;
pub mod platform;
pub mod projects;
pub mod pwa;
pub mod storage;
pub mod util;

#[cfg(test)]
fn util_find_keytool() -> Option<std::path::PathBuf> {
    dependencies::find_on_path("keytool")
}
