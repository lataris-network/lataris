//! Private files: the wallet directory is mode 0700 and the files in it that reveal the wallet
//! (`wallet.ltw`, `wallet.redb` and its copies) are mode 0600, readable by this user only. New
//! ones are made that way; existing ones with wider modes (a copy restored from a backup, a
//! directory made by hand or by an older release) are tightened when the wallet is opened.
//!
//! On Windows the same files and the directory get an owner-only ACL instead of a mode
//! ([`ltr_windows::private`]): protected, with one entry giving this user full access. The
//! secrets file gets it where it is written; `wallet.redb` when it is made, and the directory and
//! every wallet file whose ACL is not owner-only when the wallet is opened (review finding L9).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The mode of the wallet directory.
pub const DIR_MODE: u32 = 0o700;
/// The mode of a wallet file.
pub const FILE_MODE: u32 = 0o600;

/// Create `dir` (and its parents) if needed, and make `dir` itself mode [`DIR_MODE`]. Returns
/// true if an existing directory's wider mode was tightened. Parents keep the mode the
/// system gives them.
pub fn create_private_dir(dir: &Path) -> io::Result<bool> {
    if !dir.is_dir() {
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent)?;
        }
        #[cfg(unix)]
        let builder = {
            let mut builder = fs::DirBuilder::new();
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, DIR_MODE);
            builder
        };
        #[cfg(not(unix))]
        let builder = fs::DirBuilder::new();
        match builder.create(dir) {
            Ok(()) => {}
            // Made meanwhile by another process: tightened below like any existing one.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    tighten(dir, DIR_MODE)
}

/// Remove from `path`'s mode every permission `mode` does not have (unix); on Windows give it the
/// owner-only ACL unless it has it. Returns true if anything changed. A missing file is not an
/// error (false).
pub fn tighten(path: &Path, mode: u32) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let current = meta.permissions().mode() & 0o7777;
        let wanted = current & mode;
        if wanted == current {
            return Ok(false);
        }
        fs::set_permissions(path, fs::Permissions::from_mode(wanted))?;
        Ok(true)
    }
    #[cfg(windows)]
    {
        let _ = mode;
        match fs::metadata(path) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        }
        if ltr_windows::private::is_owner_only(path)? {
            return Ok(false);
        }
        ltr_windows::private::restrict(path)?;
        Ok(true)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, mode);
        Ok(false)
    }
}

/// Create an empty file at `path` with mode [`FILE_MODE`] if there is none, so that a library
/// creating its contents next (the database) never leaves it readable by others, even for a
/// moment. An existing file is tightened instead.
pub fn create_private_file(path: &Path) -> io::Result<()> {
    // Windows: a new file gets the owner-only ACL as it is made (L9).
    #[cfg(windows)]
    match ltr_windows::private::create_file(path, ltr_windows::private::Create::New) {
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(FILE_MODE)
            .open(path)?;
    }
    tighten(path, FILE_MODE).map(|_| ())
}

/// Tighten the wallet directory `dir` to [`DIR_MODE`] and each of `files` in it to
/// [`FILE_MODE`]. Returns the paths whose modes were wider (empty when everything was private).
pub fn tighten_wallet_dir(dir: &Path, files: &[&str]) -> io::Result<Vec<PathBuf>> {
    let mut changed = Vec::new();
    if tighten(dir, DIR_MODE)? {
        changed.push(dir.to_owned());
    }
    for name in files {
        let path = dir.join(name);
        if tighten(&path, FILE_MODE)? {
            changed.push(path);
        }
    }
    Ok(changed)
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn wider_modes_are_tightened_and_private_ones_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("a/b/wallet");
        assert!(
            !create_private_dir(&dir).unwrap(),
            "new: nothing to tighten"
        );
        assert_eq!(mode(&dir), 0o700);
        let file = dir.join("wallet.redb");
        create_private_file(&file).unwrap();
        assert_eq!(mode(&file), 0o600);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let changed = tighten_wallet_dir(&dir, &["wallet.redb", "wallet.ltw"]).unwrap();
        assert_eq!(changed, vec![dir.clone(), file.clone()]);
        assert_eq!((mode(&dir), mode(&file)), (0o700, 0o600));
        assert_eq!(
            tighten_wallet_dir(&dir, &["wallet.redb"]).unwrap(),
            Vec::<PathBuf>::new()
        );
        // Narrower than asked stays as it is: only permissions are taken away.
        fs::set_permissions(&file, fs::Permissions::from_mode(0o400)).unwrap();
        assert!(!tighten(&file, FILE_MODE).unwrap());
        assert_eq!(mode(&file), 0o400);
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_database_and_the_directory_get_the_owner_only_acl() {
        // Review finding L9: wallet.redb is owner-only from the start, and a wallet file or
        // directory without the owner-only ACL gets it when the wallet is opened.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("wallet");
        create_private_dir(&dir).unwrap();
        assert!(ltr_windows::private::is_owner_only(&dir).unwrap());
        let db = dir.join("wallet.redb");
        create_private_file(&db).unwrap();
        assert!(ltr_windows::private::is_owner_only(&db).unwrap());
        let plain = tmp.path().join("plain");
        fs::write(&plain, b"x").unwrap();
        assert!(tighten(&plain, FILE_MODE).unwrap(), "changed");
        assert!(ltr_windows::private::is_owner_only(&plain).unwrap());
        assert!(!tighten(&plain, FILE_MODE).unwrap(), "already owner-only");
    }
}
