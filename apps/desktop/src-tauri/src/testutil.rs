//! Helpers for the unit tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A directory under the system temporary directory, removed on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    /// A new, empty directory.
    pub fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "ltr-desktop-test-{}-{}-{tag}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    /// Its path.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Write `body` to `path` as an executable script, through a child `sh`, so that this process
/// never holds the file open for writing. Tests run in parallel threads, and a child another
/// thread forks keeps a copy of every open file until it runs its program: if that copy is a
/// script's write handle, running the script fails with "Text file busy" (ETXTBSY).
#[cfg(unix)]
pub fn write_program(path: &Path, body: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut sh = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    sh.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
    assert!(
        sh.wait().unwrap().success(),
        "cannot write {}",
        path.display()
    );
}

/// Whether a process with this PID exists (a zombie counts).
#[cfg(unix)]
#[allow(unsafe_code)]
pub fn pid_alive(pid: u32) -> bool {
    let pid = libc::pid_t::try_from(pid).unwrap();
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Reap child `pid` if it has exited; true once it has. Only the Linux-only test of
/// `PR_SET_PDEATHSIG` uses it, so it exists only there (elsewhere it is dead code under `-D warnings`).
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn reap(pid: u32) -> bool {
    let pid = libc::pid_t::try_from(pid).unwrap();
    let mut status = 0;
    // SAFETY: waitpid on our own child with WNOHANG.
    unsafe { libc::waitpid(pid, &raw mut status, libc::WNOHANG) == pid }
}
