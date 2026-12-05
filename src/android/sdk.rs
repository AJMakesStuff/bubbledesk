//! Layout of an Android SDK directory.

use std::path::{Path, PathBuf};

/// Bubblewrap accepts an SDK that has a `tools` or `bin` folder.
pub fn accepted_by_bubblewrap(sdk: &Path) -> bool {
    sdk.join("tools").is_dir() || sdk.join("bin").is_dir()
}

pub fn sdkmanager(sdk: &Path) -> Option<PathBuf> {
    [
        "tools/bin/sdkmanager",
        "bin/sdkmanager",
        "cmdline-tools/latest/bin/sdkmanager",
    ]
    .iter()
    .map(|p| sdk.join(p))
    .find(|p| p.is_file())
}

pub fn adb(sdk: &Path) -> Option<PathBuf> {
    Some(
        sdk.join("platform-tools")
            .join(crate::platform::exe_name("adb")),
    )
    .filter(|p| p.is_file())
}

/// Installed build tools versions, newest last.
pub fn build_tools(sdk: &Path) -> Vec<String> {
    let mut list: Vec<String> = std::fs::read_dir(sdk.join("build-tools"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    list.sort_by_key(|v| {
        v.split(['.', '-'])
            .map(|p| p.parse::<u32>().unwrap_or(0))
            .collect::<Vec<_>>()
    });
    list
}

/// `Pkg.Revision` from a component's `source.properties`.
pub fn revision(component: &Path) -> Option<String> {
    let text = std::fs::read_to_string(component.join("source.properties")).ok()?;
    text.lines()
        .find_map(|l| l.strip_prefix("Pkg.Revision="))
        .map(|v| v.trim().to_string())
}
