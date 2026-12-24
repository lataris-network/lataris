//! Where a wallet's encrypted secrets ([WAL-3]) live: `wallet.ltw` in its directory (native), or
//! in memory for a browser vault ([WAL-14]), whose host stores every new copy.

#[cfg(feature = "native")]
use std::fs;
#[cfg(feature = "native")]
use std::io::Write;
#[cfg(all(feature = "native", unix))]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(feature = "native")]
use std::path::{Path, PathBuf};

use crate::error::Result;

/// The secrets file's name in a wallet directory.
#[cfg(feature = "native")]
pub(crate) const SECRETS_FILE: &str = "wallet.ltw";

/// The file locked while a wallet is made in a directory, and while its stale temporary files are
/// removed ([`CreationLock`]).
#[cfg(feature = "native")]
const CREATION_LOCK: &str = ".create.lock";

/// Held while a wallet is made in a directory (by any thread or process): only then may a
/// creation's leftovers be taken for stale and removed (finding W-2).
#[cfg(feature = "native")]
pub(crate) struct CreationLock(#[allow(dead_code)] fs::File);

#[cfg(feature = "native")]
fn creation_lock_file(dir: &Path) -> std::io::Result<fs::File> {
    let path = dir.join(CREATION_LOCK);
    #[cfg(unix)]
    {
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)
    }
    #[cfg(windows)]
    {
        ltr_windows::private::create_file(&path, ltr_windows::private::Create::Truncate)
    }
}

/// Wait for, then hold, `dir`'s creation lock.
#[cfg(feature = "native")]
pub(crate) fn lock_creation(dir: &Path) -> Result<CreationLock> {
    let f = creation_lock_file(dir)?;
    f.lock()?;
    Ok(CreationLock(f))
}

/// Remove what an interrupted creation in `dir` left: its temporary wallet files
/// (`wallet.<16 hex digits>.tmp`, regular files only, never a link or what it points to), which
/// hold the recovery words under the password of that time. Only while no creation runs: when the
/// creation lock is busy, nothing is removed (`held`: the caller holds it already).
#[cfg(feature = "native")]
pub(crate) fn remove_stale_temporaries(dir: &Path, held: Option<&CreationLock>) {
    let _lock = match held {
        Some(_) => None,
        None => match creation_lock_file(dir).map(|f| (f.try_lock().is_ok(), f)) {
            Ok((true, f)) => Some(CreationLock(f)),
            _ => return,
        },
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        let stale = name
            .strip_prefix("wallet.")
            .and_then(|r| r.strip_suffix(".tmp"))
            .is_some_and(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()));
        // The entry's own type: a symbolic link is never followed, nor removed.
        if stale && e.file_type().is_ok_and(|t| t.is_file()) {
            match fs::remove_file(e.path()) {
                Ok(()) => {
                    tracing::warn!(
                        file = name,
                        "removed a temporary wallet file an interrupted creation left"
                    );
                }
                Err(err) => {
                    tracing::warn!(
                        file = name,
                        error = %err,
                        "could not remove a temporary wallet file an interrupted creation left"
                    );
                }
            }
        }
    }
}

/// Where the wallet file is.
pub(crate) enum Home {
    /// A wallet directory: `wallet.ltw` and `wallet.redb` in it.
    #[cfg(feature = "native")]
    Dir(PathBuf),
    /// A browser vault: the wallet file's bytes, and whether the host has the latest copy.
    Vault {
        /// The `.ltw` bytes (empty only in a placeholder).
        ltw: Vec<u8>,
        /// A new copy the host has not taken yet.
        changed: bool,
    },
}

/// A placeholder, while a wallet is rebuilt in place.
impl Default for Home {
    fn default() -> Self {
        Self::Vault {
            ltw: Vec::new(),
            changed: false,
        }
    }
}

impl Home {
    /// A vault's home, holding `ltw`, which the host already has.
    pub(crate) const fn vault(ltw: Vec<u8>) -> Self {
        Self::Vault {
            ltw,
            changed: false,
        }
    }

    /// The wallet directory, for a native wallet.
    #[cfg(feature = "native")]
    pub(crate) fn dir(&self) -> Option<&Path> {
        match self {
            Self::Dir(d) => Some(d),
            Self::Vault { .. } => None,
        }
    }

    /// True when there is a wallet file.
    pub(crate) fn has_secrets(&self) -> bool {
        match self {
            #[cfg(feature = "native")]
            Self::Dir(d) => d.join(SECRETS_FILE).exists(),
            Self::Vault { ltw, .. } => !ltw.is_empty(),
        }
    }

    /// The wallet file's bytes.
    // Only a wallet directory can fail (without `native`, every arm succeeds).
    #[cfg_attr(not(feature = "native"), allow(clippy::unnecessary_wraps))]
    pub(crate) fn read_secrets(&self) -> Result<Vec<u8>> {
        match self {
            #[cfg(feature = "native")]
            Self::Dir(d) => Ok(fs::read(d.join(SECRETS_FILE))?),
            Self::Vault { ltw, .. } => Ok(ltw.clone()),
        }
    }

    /// Replace the wallet file: atomically and owner-only on disk; for a vault, the next copy
    /// the host takes.
    // Only a wallet directory can fail (without `native`, every arm succeeds).
    #[cfg_attr(not(feature = "native"), allow(clippy::unnecessary_wraps))]
    pub(crate) fn write_secrets(&mut self, bytes: Vec<u8>) -> Result<()> {
        match self {
            #[cfg(feature = "native")]
            Self::Dir(d) => write_private(&d.join(SECRETS_FILE), &bytes),
            Self::Vault { ltw, changed } => {
                *ltw = bytes;
                *changed = true;
                Ok(())
            }
        }
    }

    /// A vault's new wallet file, once.
    pub(crate) fn take_changed(&mut self) -> Option<Vec<u8>> {
        match self {
            #[cfg(feature = "native")]
            Self::Dir(_) => None,
            Self::Vault { ltw, changed } => std::mem::take(changed).then(|| ltw.clone()),
        }
    }
}

/// Create the file `path` holding `bytes`, readable only by this user, never replacing a file
/// that is already there (finding W-2: two wallets made at once in one directory): the whole file
/// is written and made durable under a name of its own, then linked to `path`, which fails if
/// `path` exists ([`WalletError::AlreadyExists`]). Where hard links are not available (FAT, some
/// Android storage), the name is claimed by creating `path` empty and exclusively, and the
/// finished file renamed over that claim: `path` is then empty or complete, never another's.
#[cfg(feature = "native")]
pub(crate) fn create_private(path: &Path, bytes: &[u8]) -> Result<()> {
    create_private_by(path, bytes, |from, to| fs::hard_link(from, to))
}

/// [`create_private`] with `link` for the hard link (a test stands in a filesystem without them).
#[cfg(feature = "native")]
fn create_private_by(
    path: &Path,
    bytes: &[u8],
    link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<()> {
    let exists = || crate::error::WalletError::AlreadyExists(path.display().to_string());
    let tmp = path.with_extension(format!("{}.tmp", hex::encode(crate::file::random::<8>()?)));
    let written = new_private_file(&tmp).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    });
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    let placed = match link(&tmp, path) {
        Ok(()) => fs::remove_file(&tmp),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
        // No hard links here: claim the name, then rename the finished file over the claim.
        Err(_) => new_private_file(path).and_then(|claim| {
            drop(claim);
            fs::rename(&tmp, path)
        }),
    };
    if let Err(e) = placed {
        let _ = fs::remove_file(&tmp);
        return Err(if e.kind() == std::io::ErrorKind::AlreadyExists {
            exists()
        } else {
            e.into()
        });
    }
    if let Some(dir) = path.parent() {
        sync_dir(dir)?;
    }
    Ok(())
}

/// A new file at `path`, readable only by this user (mode 0600; on Windows an owner-only ACL), or
/// an error if anything is at that name, a symbolic link included.
#[cfg(feature = "native")]
fn new_private_file(path: &Path) -> std::io::Result<fs::File> {
    // O_CREAT | O_EXCL: fails on any existing name, a symbolic link included.
    #[cfg(unix)]
    {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
    }
    #[cfg(windows)]
    {
        ltr_windows::private::create_file(path, ltr_windows::private::Create::New)
    }
}

/// Write `bytes` to `path` readable only by this user (mode 0600; on Windows an owner-only ACL),
/// atomically. The temporary file is always a new one, made by this call (review finding L7): a
/// file or link left at its name is removed first (the link itself, never what it points to), and
/// the create fails rather than open anything that appears there meanwhile, so it never takes an
/// existing file's mode or follows a symbolic link.
#[cfg(feature = "native")]
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    match fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    {
        let mut f = new_private_file(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        sync_dir(dir)?;
    }
    Ok(())
}

/// Make the entries of `dir` (a rename in it) durable. Windows cannot open a directory as a file, so
/// `File::open(dir)` there is "Access is denied" (nor does it need to: NTFS journals the rename).
#[cfg(feature = "native")]
#[cfg_attr(not(unix), allow(clippy::unnecessary_wraps))]
pub(crate) fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(all(test, feature = "native"))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// The names in `dir`.
    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn a_new_secrets_file_never_replaces_one_with_or_without_hard_links() {
        // covers: finding W-2 (the secrets file was renamed over whatever was there)
        let no_links = |_: &Path, _: &Path| -> std::io::Result<()> {
            Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
        };
        for links in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join(SECRETS_FILE);
            let create = |bytes: &[u8]| {
                if links {
                    create_private(&path, bytes)
                } else {
                    create_private_by(&path, bytes, no_links)
                }
            };
            create(b"first").unwrap();
            assert!(matches!(
                create(b"second"),
                Err(crate::error::WalletError::AlreadyExists(_))
            ));
            assert_eq!(fs::read(&path).unwrap(), b"first", "links: {links}");
            assert_eq!(
                names(tmp.path()),
                vec![SECRETS_FILE.to_owned()],
                "no temporary left"
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "links: {links}");
            }
        }
    }
}
