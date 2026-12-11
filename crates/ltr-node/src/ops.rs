//! Facts an operator watches ([OPS-1]): disk usage and whether the node is still in its initial
//! block download; and the clock shift regtest tests use for clock skew ([OPS-4]).

use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};

use ltr_consensus::pow::U256;

/// The tip may be this much older than the node's clock before the node counts itself as being
/// in its initial block download ([OPS-1]): 24 hours.
pub const MAX_TIP_AGE: u64 = 24 * 60 * 60;

// Seconds added to the system clock by `now()` ([OPS-4]). One per process: `latarisd` runs one
// node, and only on regtest may it be anything but 0 (`NodeConfig::check`).
static CLOCK_OFFSET: AtomicI64 = AtomicI64::new(0);

/// Shift this process's clock (`crate::now`) by `secs` ([OPS-4], `--mocktime-offset`). Every
/// consumer of the node's clock sees it: block-time checks, templates, `version` messages, the
/// mempool's timestamps. Meant for regtest clock-skew tests only.
pub fn set_clock_offset(secs: i64) {
    CLOCK_OFFSET.store(secs, Ordering::Relaxed);
}

/// The shift set by [`set_clock_offset`]; 0 unless one was set.
pub fn clock_offset() -> i64 {
    CLOCK_OFFSET.load(Ordering::Relaxed)
}

/// `t` moved by `offset` seconds, clamped to the `u64` range.
pub(crate) const fn shifted(t: u64, offset: i64) -> u64 {
    if offset >= 0 {
        t.saturating_add(offset.unsigned_abs())
    } else {
        t.saturating_sub(offset.unsigned_abs())
    }
}

/// Whether a node whose tip has time `tip_time` and chain work `tip_work` is still in its initial
/// block download at `now` ([OPS-1]): its tip is older than [`MAX_TIP_AGE`], or has less work than
/// the network's minimum chain work.
pub fn in_initial_download(tip_time: u64, tip_work: U256, min_work: U256, now: u64) -> bool {
    tip_work < min_work || now.saturating_sub(tip_time) > MAX_TIP_AGE
}

/// Disk space of a data directory ([OPS-1]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskUsage {
    /// Bytes an unprivileged process may still write (`statvfs` `f_bavail × f_frsize`) on the
    /// fullest of the filesystems the directory's files are on: the directory's own, and that of
    /// every symbolic link inside it (such as `blocks/` moved to another disk); `None` where it
    /// cannot be asked.
    pub free_bytes: Option<u64>,
    /// Bytes of the files under the directory, those behind symbolic links included (each
    /// directory counted once).
    pub data_bytes: u64,
}

/// [`DiskUsage`] of `dir`.
pub fn disk_usage(dir: &Path) -> DiskUsage {
    usage_with(dir, free_bytes)
}

/// [`DiskUsage`] of `dir`, asking `free` for the free space of a path's filesystem.
fn usage_with(dir: &Path, free: impl Fn(&Path) -> Option<u64>) -> DiskUsage {
    let mut lowest = free(dir);
    let mut keep_lowest = |f: Option<u64>| {
        lowest = match (lowest, f) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    };
    let mut total = 0_u64;
    // Directories already walked, by their canonical path: a link back up the tree, or two links
    // to one directory, neither loops nor counts twice.
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        if !std::fs::canonicalize(&d).is_ok_and(|c| seen.insert(c)) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            let Ok(link) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let meta = if link.file_type().is_symlink() {
                // What the link points at may be on another filesystem: it is written to as well.
                keep_lowest(free(&path));
                match std::fs::metadata(&path) {
                    Ok(m) => m,
                    Err(_) => continue,
                }
            } else {
                link
            };
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    DiskUsage {
        free_bytes: lowest,
        data_bytes: total,
    }
}

#[cfg(unix)]
fn free_bytes(path: &Path) -> Option<u64> {
    // `statvfs` follows a symbolic link to the filesystem it leads to.
    let s = rustix::fs::statvfs(path).ok()?;
    s.f_bavail.checked_mul(s.f_frsize)
}

/// The bytes free to this user on the disk that holds `path`; a junction or a symbolic link
/// leads to the disk it points at.
#[cfg(windows)]
fn free_bytes(path: &Path) -> Option<u64> {
    ltr_windows::disk::free_bytes(path).ok()
}

#[cfg(not(any(unix, windows)))]
fn free_bytes(_path: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_shift_moves_both_ways_and_clamps() {
        // covers: [OPS-4]
        assert_eq!(shifted(1_000, 0), 1_000);
        assert_eq!(shifted(1_000, 3_600), 4_600);
        assert_eq!(shifted(1_000, -600), 400);
        assert_eq!(shifted(1_000, -5_000), 0);
        assert_eq!(shifted(u64::MAX - 1, 10), u64::MAX);
        assert_eq!(shifted(5, i64::MIN), 0);
    }

    #[test]
    fn initial_download_is_an_old_tip_or_too_little_work() {
        // covers: [OPS-1]
        let now = 1_000_000;
        let (low, high) = (U256::from(5_u8), U256::from(9_u8));
        assert!(!in_initial_download(now - 60, high, low, now));
        assert!(!in_initial_download(now - MAX_TIP_AGE, high, low, now));
        assert!(in_initial_download(now - MAX_TIP_AGE - 1, high, low, now));
        assert!(in_initial_download(now, low, high, now), "too little work");
        // A tip from the future (a skewed clock) is not old.
        assert!(!in_initial_download(now + 600, high, low, now));
    }

    #[test]
    fn disk_usage_counts_the_files_and_asks_the_filesystem() {
        // covers: [OPS-1]
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), [0_u8; 1_000]).unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub").join("b"), [0_u8; 234]).unwrap();
        let u = disk_usage(dir.path());
        assert_eq!(u.data_bytes, 1_234);
        if cfg!(any(unix, windows)) {
            assert!(u.free_bytes.is_some_and(|f| f > 0), "{u:?}");
        }
        assert_eq!(
            disk_usage(&dir.path().join("missing")).data_bytes,
            0,
            "a missing directory holds nothing"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_moved_to_another_disk_by_a_link_is_counted_and_watched() {
        // covers: [OPS-1]
        let data = tempfile::tempdir().unwrap();
        let usb = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("chainstate"), [0_u8; 100]).unwrap();
        std::fs::write(usb.path().join("blk00000.dat"), [0_u8; 5_000]).unwrap();
        std::os::unix::fs::symlink(usb.path(), data.path().join("blocks")).unwrap();
        // A link back up the tree neither loops nor counts twice.
        std::os::unix::fs::symlink(data.path(), data.path().join("loop")).unwrap();
        // The "disk" behind `blocks` is nearly full; the data directory's own is not.
        let free = |p: &Path| {
            Some(if p.ends_with("blocks") {
                300 << 20
            } else {
                50 << 30
            })
        };
        let u = usage_with(data.path(), free);
        assert_eq!(u.data_bytes, 5_100, "{u:?}");
        assert_eq!(
            u.free_bytes,
            Some(300 << 20),
            "the fullest filesystem counts"
        );
        // Without links, only the directory's own filesystem.
        std::fs::remove_file(data.path().join("blocks")).unwrap();
        std::fs::remove_file(data.path().join("loop")).unwrap();
        let u = usage_with(data.path(), free);
        assert_eq!((u.data_bytes, u.free_bytes), (100, Some(50 << 30)));
        // The real statvfs follows the link.
        std::os::unix::fs::symlink(usb.path(), data.path().join("blocks")).unwrap();
        assert_eq!(disk_usage(data.path()).data_bytes, 5_100);
    }
}
