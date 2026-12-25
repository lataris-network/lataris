//! The app's mode (docs/ANDROID.md, "Offline signer"): **online**, the wallet with its light client, or
//! **offline signer**, where the keys stay on a phone that never goes online and sign payments a watch-only
//! wallet on a computer builds (docs/SIGNER.md, "A phone as offline signer").
//!
//! The mode is chosen on the welcome page, before a wallet is created or restored, and kept in `mode.json` in
//! the app's private storage; every start reads it. In the offline signer mode the light client, the
//! proof-of-work engine and every network use never start ([`crate::node::start_offline`]). The mode changes only
//! by an explicit, confirmed request ([`crate::App::choose_mode`]), never on its own: a file that is there but
//! cannot be read keeps the app offline.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

/// The file that keeps the mode, in the app's private storage.
pub const FILE: &str = "mode.json";

/// Whether this run offers the offline signer. The library does (its tests use it). The app's own start (`run`)
/// keeps it only in the emulator smoke build and the signer preview ([`offered_by_build`]): no camera has read the signer's long loop of dense codes yet
/// (`docs/KNOWN_ISSUES.md`), so a released build is an ordinary wallet whatever the mode file says, its
/// page is given no signer bridge, and a change to the signer is refused.
static OFFERED: AtomicBool = AtomicBool::new(true);

/// Whether the app's own start offers the offline signer: in the emulator smoke build and in the signer preview
/// only (Cargo features; neither is ever a release).
pub const fn offered_by_build() -> bool {
    cfg!(any(feature = "smoke", feature = "signer-preview"))
}

/// Logged (and so present in the library) by a signer preview only; the release check looks for it.
#[cfg(feature = "signer-preview")]
pub const PREVIEW_MARKER: &str = "LATARIS-SIGNER-PREVIEW";

/// Say whether this run offers the offline signer (once, before the mode is loaded).
pub fn set_offered(on: bool) {
    OFFERED.store(on, Ordering::SeqCst);
}

/// Whether this run offers the offline signer.
pub fn offered() -> bool {
    OFFERED.load(Ordering::SeqCst)
}

/// How the app runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// The wallet with its light client, on the network (a new install's mode).
    Online,
    /// The offline signer: no light client, no network.
    Signer,
}

impl Mode {
    /// The identifier the page and the file use: `online` or `signer`.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Signer => "signer",
        }
    }

    /// The mode of `id`.
    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "online" => Some(Self::Online),
            "signer" => Some(Self::Signer),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    mode: String,
}

fn file(files: &Path) -> PathBuf {
    files.join(FILE)
}

/// The mode to run: the saved one; online when there is no file (a new install, or one from before the mode
/// existed). A file that is there but cannot be read, or names no mode, is read as the offline signer: a damaged
/// file never takes a signer online.
pub fn load(files: &Path) -> Mode {
    load_where(files, offered())
}

/// [`load`], with whether the offline signer is offered: where it is not, the app is online whatever the file says
/// (it has no way to leave a signer mode it does not show).
pub fn load_where(files: &Path, signer_offered: bool) -> Mode {
    if !signer_offered {
        return Mode::Online;
    }
    match std::fs::read(file(files)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Mode::Online,
        Err(_) => Mode::Signer,
        Ok(bytes) => serde_json::from_slice::<Saved>(&bytes)
            .ok()
            .and_then(|s| Mode::parse(&s.mode))
            .unwrap_or(Mode::Signer),
    }
}

/// Keep `mode`: written aside and flushed to storage, then renamed, then the folder flushed, so neither a crash nor a
/// power loss leaves anything but the old file or the new one whole (an empty file would read as signer, which is
/// safe, but is not the choice that was made). A platform that refuses to flush a folder keeps the rename unflushed.
pub fn save(files: &Path, mode: Mode) -> std::io::Result<()> {
    use std::io::Write as _;
    std::fs::create_dir_all(files)?;
    let body = serde_json::to_vec(&Saved {
        mode: mode.id().to_owned(),
    })
    .map_err(std::io::Error::other)?;
    let tmp = files.join(format!("{FILE}.tmp"));
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(&body)?;
    f.sync_all()?;
    synced(&tmp);
    drop(f);
    std::fs::rename(&tmp, file(files))?;
    // The rename is an entry of the folder: flushed with it (best effort).
    match std::fs::File::open(files).and_then(|d| d.sync_all()) {
        Ok(()) => synced(files),
        Err(e) => log::debug!("the folder of {FILE} could not be flushed: {e}"),
    }
    Ok(())
}

// What was flushed to storage, in order: tests read it, since a flush cannot be seen otherwise.
#[cfg(test)]
thread_local! {
    static SYNCED: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Note that `path` was flushed to storage (tests only).
#[cfg_attr(not(test), allow(unused_variables))]
fn synced(path: &Path) {
    #[cfg(test)]
    SYNCED.with(|s| s.borrow_mut().push(path.to_owned()));
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_a_smoke_build_and_the_preview_offer_the_signer() {
        assert_eq!(
            offered_by_build(),
            cfg!(any(feature = "smoke", feature = "signer-preview"))
        );
    }

    /// After a power loss a file renamed before its bytes reached storage can be empty, and an empty `mode.json`
    /// reads as signer: the bytes are flushed before the rename, and the folder after it.
    #[test]
    fn the_mode_is_flushed_before_the_rename_and_the_folder_after_it() {
        let dir = tempfile::tempdir().unwrap();
        SYNCED.with(|s| s.borrow_mut().clear());
        save(dir.path(), Mode::Signer).unwrap();
        let flushed = SYNCED.with(|s| s.borrow().clone());
        assert_eq!(
            flushed,
            [dir.path().join("mode.json.tmp"), dir.path().to_owned()]
        );
        assert_eq!(load(dir.path()), Mode::Signer);
    }

    #[test]
    fn a_new_install_is_online_and_the_choice_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()), Mode::Online);
        save(dir.path(), Mode::Signer).unwrap();
        assert_eq!(load(dir.path()), Mode::Signer);
        assert_eq!(
            std::fs::read_to_string(dir.path().join(FILE)).unwrap(),
            r#"{"mode":"signer"}"#
        );
        save(dir.path(), Mode::Online).unwrap();
        assert_eq!(load(dir.path()), Mode::Online);
        assert!(!dir.path().join("mode.json.tmp").exists());
    }

    #[test]
    fn where_the_signer_is_not_offered_the_app_is_online_whatever_the_file_says() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_where(dir.path(), false), Mode::Online);
        save(dir.path(), Mode::Signer).unwrap();
        assert_eq!(load_where(dir.path(), true), Mode::Signer);
        assert_eq!(load_where(dir.path(), false), Mode::Online);
        std::fs::write(file(dir.path()), b"{").unwrap();
        assert_eq!(load_where(dir.path(), true), Mode::Signer);
        assert_eq!(load_where(dir.path(), false), Mode::Online);
    }

    #[test]
    fn a_damaged_file_keeps_the_app_offline() {
        let dir = tempfile::tempdir().unwrap();
        for body in ["not json", r#"{"mode":"online-ish"}"#, "", r#"{"other":1}"#] {
            std::fs::write(dir.path().join(FILE), body).unwrap();
            assert_eq!(load(dir.path()), Mode::Signer, "{body:?}");
        }
        // A file that cannot be read (here a folder in its place) as well.
        std::fs::remove_file(dir.path().join(FILE)).unwrap();
        std::fs::create_dir(dir.path().join(FILE)).unwrap();
        assert_eq!(load(dir.path()), Mode::Signer);
    }

    #[test]
    fn names_the_page_uses() {
        assert_eq!(Mode::parse("online"), Some(Mode::Online));
        assert_eq!(Mode::parse("signer"), Some(Mode::Signer));
        assert_eq!(Mode::parse("offline"), None);
        assert_eq!(Mode::Signer.id(), "signer");
    }
}
