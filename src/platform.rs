//! Platform specific behaviour. Another operating system is supported by
//! providing the same functions here.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Name of an executable on this platform.
pub fn exe_name(base: &str) -> String {
    base.to_string()
}

/// Open a file, directory or URL with the desktop's default handler.
pub fn open_external(target: &str) -> std::io::Result<()> {
    Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(reap)
}

/// Wait for a detached child in the background so it never becomes a zombie.
pub fn reap(mut child: std::process::Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

/// Terminate a whole process group (the child and everything it started).
pub fn kill_process_group(pid: u32, force: bool) {
    let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
    if pid > 1 {
        // SAFETY: kill(2) has no memory safety requirements.
        unsafe {
            libc::kill(-(pid as i32), signal);
        }
    }
}

pub fn user_shell() -> PathBuf {
    std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("/bin/sh"))
}

/// Free space in bytes on the filesystem that holds `path`.
pub fn free_space(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let mut probe = path;
    while !probe.exists() {
        probe = probe.parent()?;
    }
    let c = std::ffi::CString::new(probe.as_os_str().as_bytes()).ok()?;
    // SAFETY: `c` is a valid NUL terminated string and `st` is a valid out pointer.
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut st) != 0 {
            return None;
        }
        Some(st.f_bavail as u64 * st.f_frsize as u64)
    }
}

/// Restrict a file to its owner.
pub fn make_private(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}
