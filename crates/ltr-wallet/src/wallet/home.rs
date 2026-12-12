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
pub(super) const SECRETS_FILE: &str = "wallet.ltw";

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
        // O_CREAT | O_EXCL: fails on any existing name, a symbolic link included.
        #[cfg(unix)]
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        #[cfg(windows)]
        let mut f = ltr_windows::private::create_file(&tmp, ltr_windows::private::Create::New)?;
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
