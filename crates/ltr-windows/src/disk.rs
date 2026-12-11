//! Free space on a disk: what `statvfs` answers on unix.

use std::io;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

use crate::sys::{check, wide_path};

/// The bytes free for the user this process runs as (its disk quota counted) on the disk that
/// holds the directory `path`, which follows a junction or a symbolic link to where it leads. An
/// error when the directory does not exist or is not reachable.
pub fn free_bytes(path: &Path) -> io::Result<u64> {
    let mut name = wide_path(path)?;
    // A UNC name needs the trailing backslash the call asks for; a local directory takes it too.
    let backslash = u16::from(b'\\');
    if name.len() >= 2 && name.get(name.len() - 2) != Some(&backslash) {
        name.insert(name.len() - 1, backslash);
    }
    let mut available = 0u64;
    // SAFETY: `name` is NUL-terminated and `available` is a writable u64 for the call's one output
    // that is asked for; the other two outputs are optional and left null.
    check(unsafe {
        GetDiskFreeSpaceExW(
            name.as_ptr(),
            &raw mut available,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    })?;
    Ok(available)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_directory_has_free_space_and_a_missing_one_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_bytes(dir.path()).unwrap() > 0);
        // With a trailing backslash too.
        let with_slash = format!("{}\\", dir.path().display());
        assert!(free_bytes(Path::new(&with_slash)).unwrap() > 0);
        assert!(free_bytes(&dir.path().join("missing")).is_err());
    }
}
