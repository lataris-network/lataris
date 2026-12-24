//! Files the wallet page saves (a key file, a shared wallet's setup file, a payment, the history as CSV,
//! the labels, a vault's recovery sheet): the page's `<a download>` link on data it made itself.
//!
//! The wallet window may download only that, and only to where the person chooses:
//! - the download must be a `blob:` URL of the wallet window's own origin
//!   (`blob:http://127.0.0.1:<wallet port>/<id>`), asked for by the wallet window: never `http(s):`,
//!   `file:` or `data:`, never another window, never a navigation to a file elsewhere;
//! - the page's file name must be a plain name with one of [`EXTENSIONS`] (see [`safe_name`]);
//! - one save at a time: while one is downloading or its dialog is open, the page's next save is refused;
//! - the data goes first to a private staging file of the app's own ([`Saves::request`]); once complete and
//!   at most [`MAX_BYTES`], the system's own "Save as" dialog asks where it goes, starting in Downloads (or
//!   Documents) with the page's name; the chosen name always ends in the file's own extension, and the
//!   staged file is moved there. Closing the dialog removes the staged file and saves nothing;
//! - nothing stays in the staging directory: it is emptied before each save, when the wallet window goes
//!   away during a download ([`Saves::window_closed`]), when the app exits ([`Saves::close`]) and when it
//!   starts, the webview's own partial files (`….part.wkdownload`, `Unconfirmed ….crdownload`) included.
//!
//! The webview asks for a download's destination synchronously on the main thread, and a modal dialog
//! there would block the loop the dialog itself needs, on every platform: so the person is asked once the
//! data is complete, not before. The dialog sits behind [`Chooser`], so everything else is tested here.
//!
//! The page is told what became of its file ([`page_event`]), so that it takes a setup file as saved only
//! once it is.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::Url;

/// What the wallet page saves: key files, setup files and recovery sheets (`.json`), the labels
/// (`.jsonl`), the history (`.csv`) and a partly signed payment (`.pslt`). Nothing else is taken.
pub const EXTENSIONS: [&str; 4] = ["json", "jsonl", "csv", "pslt"];
/// The largest file taken: a shared wallet's setup file is at most this large (three cosigners' 2,000
/// keys per chain are about 47 MB), and the service takes setups of up to 64 MiB from a page.
pub const MAX_BYTES: u64 = 64 << 20;
/// The longest file name taken from the page (the longest it gives, a vault's sheet, has 91).
pub const MAX_NAME_CHARS: usize = 128;
/// A download that has not ended after this long no longer holds back the next save.
pub const STALE_AFTER: Duration = Duration::from_mins(10);
/// The staging files' extension.
const STAGED_EXT: &str = "part";
/// Names Windows keeps for devices, whatever the extension.
const DEVICE_NAMES: [&str; 26] = [
    "CON", "PRN", "AUX", "NUL", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    "CONIN$", "CONOUT$",
];

/// Why a save was refused (a line of the app's log).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Another window than the wallet's asked.
    OtherWindow,
    /// Not data the wallet page made itself.
    NotOwnData,
    /// The page's file name, and why.
    Name(&'static str),
    /// Another save is under way.
    Busy,
    /// The app is closing.
    Closing,
    /// The staging file could not be prepared or read.
    Staging(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OtherWindow => f.write_str("only the wallet window saves files"),
            Self::NotOwnData => f.write_str("only data the wallet page made itself is saved"),
            Self::Name(why) => write!(f, "the file name {why}"),
            Self::Busy => f.write_str("another file is being saved"),
            Self::Closing => f.write_str("the app is closing"),
            Self::Staging(e) => write!(f, "cannot prepare the file: {e}"),
        }
    }
}

/// Whether `url` is data the wallet page made: a `blob:` URL of `http://127.0.0.1:<port>`, with no
/// user, query or fragment, whose id is the browser's own (hex digits and dashes).
pub fn is_own_blob(url: &Url, port: u16) -> bool {
    if url.scheme() != "blob" || url.query().is_some() || url.fragment().is_some() {
        return false;
    }
    let Ok(inner) = Url::parse(url.path()) else {
        return false;
    };
    let id = inner.path().strip_prefix('/').unwrap_or_default();
    crate::is_wallet_url(&inner, port)
        && inner.query().is_none()
        && inner.fragment().is_none()
        && (1..=64).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// The page's file name as it is saved, and its extension (one of [`EXTENSIONS`]), or why it is
/// refused. Taken: 1 to [`MAX_NAME_CHARS`] characters of ASCII letters, digits, `-`, `_`, spaces and
/// parentheses, then one dot and the extension (any case; written in lower case). Never a path
/// separator, a drive or stream colon, a control or text-direction character, a leading dot or space, a
/// second extension, or a Windows device name (`CON`, `NUL`, `COM1`…).
pub fn safe_name(name: &str) -> Result<(String, &'static str), Refusal> {
    let chars = name.chars().count();
    if chars == 0 {
        return Err(Refusal::Name("is empty"));
    }
    if chars > MAX_NAME_CHARS {
        return Err(Refusal::Name("is too long"));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' ' | '(' | ')' | '.'))
    {
        return Err(Refusal::Name(
            "has a character other than letters, digits, - _ ( ) and spaces",
        ));
    }
    let Some((stem, ext)) = name.split_once('.') else {
        return Err(Refusal::Name("has no extension"));
    };
    if ext.contains('.') {
        return Err(Refusal::Name("has more than one extension"));
    }
    if stem.is_empty() || stem.starts_with(' ') || stem.ends_with(' ') {
        return Err(Refusal::Name("starts or ends without a letter or digit"));
    }
    let Some(ext) = EXTENSIONS.into_iter().find(|e| e.eq_ignore_ascii_case(ext)) else {
        return Err(Refusal::Name("has an extension the wallet does not save"));
    };
    if DEVICE_NAMES.iter().any(|d| d.eq_ignore_ascii_case(stem)) {
        return Err(Refusal::Name("is a name Windows keeps for a device"));
    }
    Ok((format!("{stem}.{ext}"), ext))
}

/// Where the file goes for the person's choice `chosen`: the same path when its name ends in `.ext`
/// (any case), otherwise that name with `.ext` added (`false`: a path the dialog did not show, which
/// must not replace a file). `None` when the choice names no file.
pub fn destination(chosen: &Path, ext: &str) -> Option<(PathBuf, bool)> {
    let name = chosen.file_name()?;
    let kept = chosen
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext));
    if kept {
        return Some((chosen.to_path_buf(), true));
    }
    let mut with_ext = name.to_os_string();
    with_ext.push(".");
    with_ext.push(ext);
    Some((chosen.with_file_name(with_ext), false))
}

/// Move the staged file to `dest`. `replace`: the person confirmed it in the dialog; otherwise an
/// existing file is left as it is and the save fails. A save that fails leaves an existing file whole and
/// no partial one. The saved file is its owner's alone to read (mode 0600 on Linux and macOS), also in
/// place of one that others could read: the files name the wallet's addresses.
fn place(staged: &Path, dest: &Path, replace: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(staged, fs::Permissions::from_mode(0o600))?;
    }
    if replace && fs::rename(staged, dest).is_ok() {
        return Ok(());
    }
    if !replace {
        return copy_new(staged, dest);
    }
    // Another file system: copied beside the destination first, then put in its place at once.
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    let random = random_hex().map_err(|e| io::Error::other(e.to_string()))?;
    let beside = dest.with_file_name(format!("{name}.{random}.{STAGED_EXT}"));
    copy_new(staged, &beside)?;
    fs::rename(&beside, dest).inspect_err(|_| {
        let _ = fs::remove_file(&beside);
    })
}

/// Copy `from` to the new file `to`, which must not exist; a copy that fails is removed.
fn copy_new(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = fs::File::open(from)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut target = options.open(to)?;
    let copied = io::copy(&mut source, &mut target).and_then(|_| target.sync_all());
    drop(target);
    copied.inspect_err(|_| {
        let _ = fs::remove_file(to);
    })
}

/// The system's "Save as" dialog: asks where `name` goes (its extension `ext`) and hands `done` the
/// person's choice, or `None` when they closed it. It must not block: `done` may run on any thread; when it
/// is dropped unanswered, the save ends as if the dialog had been closed.
pub trait Chooser {
    /// Show the dialog.
    fn choose(&self, name: &str, ext: &'static str, done: Box<dyn FnOnce(Option<PathBuf>) + Send>);
}

/// What the person's answer led to.
#[derive(Debug, PartialEq, Eq)]
pub enum Saved {
    /// Saved there.
    At(PathBuf),
    /// They closed the dialog: nothing saved.
    Cancelled,
    /// The file could not be taken or written there.
    Failed(String),
}

impl Saved {
    /// What the page is told of it.
    pub fn outcome(&self) -> Outcome {
        match self {
            Self::At(_) => Outcome::Saved,
            Self::Cancelled => Outcome::Cancelled,
            Self::Failed(_) => Outcome::Failed,
        }
    }
}

/// What the page is told of a file it saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// It is where the person chose.
    Saved,
    /// The person closed the dialog.
    Cancelled,
    /// It was refused, or could not be written.
    Failed,
}

/// The script that tells the wallet page what became of the data it made as `url` (its `blob:` URL):
/// the event `lataris-save` (`SAVE_EVENT` in `apps/wallet-web/src/shared.ts`). It says nothing of where
/// the file is.
pub fn page_event(url: &Url, outcome: Outcome) -> String {
    let detail = serde_json::json!({ "url": url.as_str(), "outcome": outcome });
    format!(r#"window.dispatchEvent(new CustomEvent("lataris-save", {{ detail: {detail} }}));"#)
}

/// Told what a save led to. The next save may start once the [`Turn`] is dropped, so whoever shows the
/// person a message about it keeps the turn until they close it: never two dialogs at once.
pub type Report = Box<dyn FnOnce(Saved, Turn) + Send>;

/// The one save under way, from the end of its download: dropping it removes its staged file and lets
/// the next save start.
#[derive(Debug)]
pub struct Turn {
    saves: Arc<Saves>,
    staged: PathBuf,
}

impl Drop for Turn {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.staged);
        let mut stage = lock(&self.saves.stage);
        if matches!(*stage, Stage::Asking) {
            *stage = Stage::Idle;
        }
    }
}

#[derive(Debug)]
struct Pending {
    url: String,
    staged: PathBuf,
    name: String,
    ext: &'static str,
    since: Instant,
    /// Downloads of the same URL refused meanwhile: the webview reports each as failed, and those reports
    /// must not end this one.
    refused_twins: u32,
}

#[derive(Debug)]
enum Stage {
    Idle,
    Downloading(Pending),
    /// The dialog is open (a [`Turn`] is held).
    Asking,
    /// The app is closing: nothing more is taken.
    Closed,
}

/// The wallet window's saves: at most one at a time.
#[derive(Debug)]
pub struct Saves {
    dir: PathBuf,
    stage: Mutex<Stage>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn random_hex() -> Result<String, Refusal> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| Refusal::Staging(format!("no randomness: {e}")))?;
    let mut s = String::with_capacity(32);
    for x in b {
        let _ = write!(s, "{x:02x}");
    }
    Ok(s)
}

impl Saves {
    /// Saves staged in `dir` (the app's own and nothing else's, made private when first used). Files left
    /// there by an earlier run are removed.
    pub fn new(dir: PathBuf) -> Self {
        let saves = Self {
            dir,
            stage: Mutex::new(Stage::Idle),
        };
        saves.empty();
        saves
    }

    /// Whether the staging directory is a directory itself, not a link to another place.
    fn is_real_dir(&self) -> bool {
        fs::symlink_metadata(&self.dir).is_ok_and(|m| m.is_dir())
    }

    /// Remove every file directly in the staging directory: staged files, and the partial files the
    /// webview writes under names of its own. Never through a link, never a directory.
    fn empty(&self) {
        if !self.is_real_dir() {
            return;
        }
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| !t.is_dir()) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// The wallet window is gone: a download it had under way will never end, so its file is removed. An
    /// open dialog stays: its file is complete, and the person may still answer.
    pub fn window_closed(&self) {
        let mut stage = lock(&self.stage);
        if matches!(*stage, Stage::Downloading(_)) {
            *stage = Stage::Idle;
            self.empty();
        }
    }

    /// Whether the data of `url` is being downloaded: its outcome is still to come.
    pub fn downloading(&self, url: &Url) -> bool {
        matches!(&*lock(&self.stage), Stage::Downloading(p) if p.url == url.as_str())
    }

    /// The app exits: nothing more is taken, and nothing is left in the staging directory.
    pub fn close(&self) {
        let mut stage = lock(&self.stage);
        *stage = Stage::Closed;
        self.empty();
    }

    fn make_dir(&self) -> Result<(), Refusal> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(&self.dir)
            .map_err(|e| Refusal::Staging(format!("{}: {e}", self.dir.display())))?;
        if !self.is_real_dir() {
            return Err(Refusal::Staging(format!(
                "{} is a link to another place",
                self.dir.display()
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))
                .map_err(|e| Refusal::Staging(format!("{}: {e}", self.dir.display())))?;
        }
        Ok(())
    }

    /// A download the webview of window `label` asks for, from `url`, under the name it suggests
    /// (`suggested`'s file name): the staging file it is written to, or why it is refused (the
    /// webview then cancels it). `now` is the current time.
    pub fn request(
        &self,
        label: &str,
        url: &Url,
        port: u16,
        suggested: &Path,
        now: Instant,
    ) -> Result<PathBuf, Refusal> {
        let mut stage = lock(&self.stage);
        let decided = self.decide(&mut stage, label, url, port, suggested, now);
        if decided.is_err()
            && let Stage::Downloading(p) = &mut *stage
            && p.url == url.as_str()
        {
            p.refused_twins = p.refused_twins.saturating_add(1);
        }
        decided
    }

    fn decide(
        &self,
        stage: &mut Stage,
        label: &str,
        url: &Url,
        port: u16,
        suggested: &Path,
        now: Instant,
    ) -> Result<PathBuf, Refusal> {
        if label != crate::WALLET {
            return Err(Refusal::OtherWindow);
        }
        if !is_own_blob(url, port) {
            return Err(Refusal::NotOwnData);
        }
        let name = suggested
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(Refusal::Name("is missing"))?;
        let (name, ext) = safe_name(name)?;
        match stage {
            Stage::Idle => {}
            Stage::Downloading(p) if now.saturating_duration_since(p.since) >= STALE_AFTER => {}
            Stage::Downloading(_) | Stage::Asking => return Err(Refusal::Busy),
            Stage::Closed => return Err(Refusal::Closing),
        }
        // A download given up on is over, whatever follows.
        *stage = Stage::Idle;
        self.make_dir()?;
        self.empty();
        let staged = self.dir.join(format!("{}.{STAGED_EXT}", random_hex()?));
        *stage = Stage::Downloading(Pending {
            url: url.as_str().to_owned(),
            staged: staged.clone(),
            name,
            ext,
            since: now,
            refused_twins: 0,
        });
        Ok(staged)
    }

    /// The webview says the download from `url` ended (`success`). When it is the save under way and
    /// complete, `chooser` asks the person where it goes, and `report` is told the outcome once they
    /// answer (or at once, when the file cannot be taken). `false`: not the save under way, or it failed
    /// (its staged file is removed); `report` is then dropped.
    pub fn finished(
        self: &Arc<Self>,
        url: &Url,
        success: bool,
        chooser: &dyn Chooser,
        report: Report,
    ) -> bool {
        let (turn, name, ext) = {
            let mut stage = lock(&self.stage);
            let Stage::Downloading(p) = &mut *stage else {
                return false;
            };
            if p.url != url.as_str() {
                return false;
            }
            if !success && p.refused_twins > 0 {
                p.refused_twins -= 1;
                return false;
            }
            let Stage::Downloading(p) = std::mem::replace(&mut *stage, Stage::Idle) else {
                return false;
            };
            if !success {
                self.empty();
                return false;
            }
            *stage = Stage::Asking;
            let turn = Turn {
                saves: Arc::clone(self),
                staged: p.staged,
            };
            (turn, p.name, p.ext)
        };
        let taken = match fs::symlink_metadata(&turn.staged) {
            Ok(m) if !m.is_file() => Err("the download is not a file".to_owned()),
            Ok(m) if m.len() > MAX_BYTES => Err(format!(
                "the file has {} bytes, more than {MAX_BYTES}",
                m.len()
            )),
            Ok(_) => Ok(()),
            Err(e) => Err(format!("cannot read the download: {e}")),
        };
        if let Err(why) = taken {
            report(Saved::Failed(why), turn);
            return true;
        }
        chooser.choose(
            &name,
            ext,
            Box::new(move |chosen| {
                let outcome = answered(&turn.staged, ext, chosen);
                report(outcome, turn);
            }),
        );
        true
    }
}

/// The person's answer: the staged file goes there, or nowhere.
fn answered(staged: &Path, ext: &str, chosen: Option<PathBuf>) -> Saved {
    match chosen.as_deref().map(|c| destination(c, ext)) {
        None => Saved::Cancelled,
        Some(None) => Saved::Failed("the chosen place names no file".into()),
        Some(Some((dest, replace))) => match place(staged, &dest, replace) {
            Ok(()) => Saved::At(dest),
            Err(e) => Saved::Failed(format!("cannot write the file there: {e}")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::sync::mpsc;

    const PORT: u16 = 18_443;
    const ID: &str = "2f1c8a4e-5b6d-4e7f-8a9b-0c1d2e3f4a5b";

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn blob() -> Url {
        u(&format!("blob:http://127.0.0.1:{PORT}/{ID}"))
    }

    /// What the dialog was asked: the name, the extension, and where its answer goes.
    type Asked = (
        String,
        &'static str,
        Box<dyn FnOnce(Option<PathBuf>) + Send>,
    );

    /// A dialog that answers when the test says so.
    #[derive(Default)]
    struct Held {
        asked: Mutex<Vec<Asked>>,
    }

    impl Chooser for Held {
        fn choose(
            &self,
            name: &str,
            ext: &'static str,
            done: Box<dyn FnOnce(Option<PathBuf>) + Send>,
        ) {
            lock(&self.asked).push((name.to_owned(), ext, done));
        }
    }

    impl Held {
        fn answer(&self, chosen: Option<PathBuf>) {
            let (_, _, done) = lock(&self.asked).remove(0);
            done(chosen);
        }
    }

    fn reporter() -> (Report, mpsc::Receiver<Saved>) {
        let (tx, rx) = mpsc::channel();
        (
            Box::new(move |s, turn| {
                drop(turn);
                let _ = tx.send(s);
            }),
            rx,
        )
    }

    struct Setup {
        _tmp: TempDir,
        saves: Arc<Saves>,
        out: PathBuf,
    }

    fn setup() -> Setup {
        let tmp = TempDir::new("saves");
        let out = tmp.path().join("out");
        fs::create_dir_all(&out).unwrap();
        let saves = Arc::new(Saves::new(tmp.path().join("staging")));
        Setup {
            _tmp: tmp,
            saves,
            out,
        }
    }

    /// The wallet window's download of `name`, written by "the webview" with `body`.
    fn download(s: &Setup, name: &str, body: &[u8]) -> PathBuf {
        let staged = s
            .saves
            .request(
                crate::WALLET,
                &blob(),
                PORT,
                &s.out.join(name),
                Instant::now(),
            )
            .unwrap();
        fs::write(&staged, body).unwrap();
        staged
    }

    #[test]
    fn only_a_blob_of_the_wallet_origin_is_the_page_s_own_data() {
        assert!(is_own_blob(&blob(), PORT));
        assert!(is_own_blob(
            &u(&format!("blob:http://127.0.0.1:{PORT}/0123abcdef")),
            PORT
        ));
        for refused in [
            format!("http://127.0.0.1:{PORT}/{ID}"),
            format!("http://127.0.0.1:{PORT}/api/export.json"),
            format!("https://127.0.0.1:{PORT}/{ID}"),
            format!("file:///home/u/{ID}"),
            "data:application/json,%7B%7D".to_owned(),
            format!("blob:http://127.0.0.1:{}/{ID}", PORT + 1),
            format!("blob:http://localhost:{PORT}/{ID}"),
            format!("blob:https://127.0.0.1:{PORT}/{ID}"),
            format!("blob:https://evil.example/{ID}"),
            format!("blob:http://u:p@127.0.0.1:{PORT}/{ID}"),
            format!("blob:null/{ID}"),
            format!("blob:http://127.0.0.1:{PORT}/{ID}?x=1"),
            format!("blob:http://127.0.0.1:{PORT}/{ID}#x"),
            format!("blob:http://127.0.0.1:{PORT}/a/{ID}"),
            format!("blob:http://127.0.0.1:{PORT}/"),
            format!("blob:http://127.0.0.1:{PORT}/{ID}.exe"),
            format!("blob:file:///{ID}"),
            format!("blob:blob:http://127.0.0.1:{PORT}/{ID}"),
        ] {
            assert!(!is_own_blob(&u(&refused), PORT), "{refused}");
        }
    }

    #[test]
    fn only_the_wallet_window_may_save() {
        let s = setup();
        assert_eq!(
            s.saves.request(
                crate::MAIN,
                &blob(),
                PORT,
                Path::new("/d/a.json"),
                Instant::now()
            ),
            Err(Refusal::OtherWindow)
        );
        assert_eq!(
            s.saves.request(
                crate::WALLET,
                &u(&format!("http://127.0.0.1:{PORT}/a.json")),
                PORT,
                Path::new("/d/a.json"),
                Instant::now()
            ),
            Err(Refusal::NotOwnData)
        );
    }

    #[test]
    fn the_names_the_wallet_gives_are_taken() {
        for (name, ext) in [
            ("lataris-keys-0123456789abcdef.json", "json"),
            ("lataris-shared-wallet-89ab01cd23ef4567.json", "json"),
            ("lataris-payment-0123456789ab.pslt", "pslt"),
            ("lataris-main-transactions-2026-12-21.csv", "csv"),
            ("lataris-labels-2026-12-21.jsonl", "jsonl"),
            (
                "lataris-vault-regtest-0000000000000000000000000000000000000000000000000000000000000000.json",
                "json",
            ),
            ("lataris-keys-0123 (1).json", "json"),
        ] {
            assert_eq!(safe_name(name), Ok((name.to_owned(), ext)), "{name}");
        }
        assert_eq!(safe_name("Keys.JSON"), Ok(("Keys.json".to_owned(), "json")));
    }

    #[test]
    fn hostile_names_are_refused() {
        let long = format!("{}.json", "a".repeat(5_000));
        let at_limit = format!("{}.json", "a".repeat(MAX_NAME_CHARS - 5));
        let over_limit = format!("{}.json", "a".repeat(MAX_NAME_CHARS - 4));
        assert!(safe_name(&at_limit).is_ok());
        for name in [
            "../../.bashrc",
            ".bashrc",
            "a/b.json",
            "..\\..\\a.json",
            "C:a.json",
            "a.json:evil",
            "setup.json.exe",
            "setup.exe.json",
            "x.desktop",
            "x.exe",
            "x.bat",
            "x.sh",
            "x.lnk",
            "x.txt",
            "x",
            "x.",
            ".json",
            " x.json",
            "x .json",
            "",
            long.as_str(),
            over_limit.as_str(),
            "a\u{0}.json",
            "a\n.json",
            "a\r.json",
            "a\t.json",
            "a\u{7f}.json",
            "a\u{1b}[31m.json",
            "CON.json",
            "con.json",
            "Nul.csv",
            "LPT1.pslt",
            "COM9.jsonl",
            "AUX.json",
            "evil\u{202E}nosj.exe",
            "evil\u{202E}exe.json",
            "a\u{2066}b.json",
            "a\u{200F}.json",
            "a\u{200B}.json",
            "a\u{FEFF}.json",
            "ke\u{0443}s.json",
            "a*.json",
            "a?.json",
            "a\".json",
            "a<b>.json",
            "a|b.json",
        ] {
            assert!(safe_name(name).is_err(), "{name:?} was taken");
        }
    }

    #[test]
    fn the_saved_name_always_ends_in_the_file_s_own_extension() {
        let d = Path::new("/home/u/Downloads");
        assert_eq!(
            destination(&d.join("keys.json"), "json"),
            Some((d.join("keys.json"), true))
        );
        assert_eq!(
            destination(&d.join("keys.JSON"), "json"),
            Some((d.join("keys.JSON"), true))
        );
        assert_eq!(
            destination(&d.join("keys"), "json"),
            Some((d.join("keys.json"), false))
        );
        assert_eq!(
            destination(&d.join("keys.exe"), "json"),
            Some((d.join("keys.exe.json"), false))
        );
        assert_eq!(
            destination(&d.join("history.json"), "csv"),
            Some((d.join("history.json.csv"), false))
        );
        assert_eq!(destination(Path::new("/"), "json"), None);
    }

    #[test]
    fn a_save_goes_where_the_person_chooses_and_nowhere_else() {
        let s = setup();
        let staged = download(&s, "lataris-keys-01.json", b"{\"keys\":[]}");
        assert!(staged.starts_with(s.saves.dir.as_path()));
        let held = Held::default();
        let (report, rx) = reporter();
        assert!(s.saves.finished(&blob(), true, &held, report));
        {
            let asked = lock(&held.asked);
            assert_eq!(asked.len(), 1);
            assert_eq!(asked[0].0, "lataris-keys-01.json");
            assert_eq!(asked[0].1, "json");
        }
        // Nothing is in the person's folders before they answer.
        assert_eq!(fs::read_dir(&s.out).unwrap().count(), 0);
        let chosen = s.out.join("mine.json");
        held.answer(Some(chosen.clone()));
        assert_eq!(rx.recv().unwrap(), Saved::At(chosen.clone()));
        assert_eq!(fs::read(&chosen).unwrap(), b"{\"keys\":[]}");
        assert!(!staged.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_saved_file_is_its_owner_s_alone_to_read() {
        use std::os::unix::fs::PermissionsExt as _;
        let s = setup();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let staged = s.out.join("staged");
        let readable = |p: &Path| {
            fs::write(p, b"{}").unwrap();
            fs::set_permissions(p, fs::Permissions::from_mode(0o644)).unwrap();
        };
        // A new file, one in place of a file others could read, and the copy to another file system.
        let dest = s.out.join("lataris-keys-0123.json");
        for replace in [false, true] {
            readable(&staged);
            if replace {
                readable(&dest);
            }
            place(&staged, &dest, replace).unwrap();
            assert_eq!(mode(&dest), 0o600, "replace: {replace}");
        }
        readable(&staged);
        let copied = s.out.join("copied.json");
        copy_new(&staged, &copied).unwrap();
        assert_eq!(mode(&copied), 0o600);
    }

    #[test]
    #[cfg(unix)]
    fn the_staging_directory_is_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let s = setup();
        download(&s, "a.json", b"{}");
        let mode = fs::metadata(&s.saves.dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn closing_the_dialog_saves_nothing_and_is_no_error() {
        let s = setup();
        let staged = download(&s, "a.csv", b"x");
        let held = Held::default();
        let (report, rx) = reporter();
        assert!(s.saves.finished(&blob(), true, &held, report));
        held.answer(None);
        assert_eq!(rx.recv().unwrap(), Saved::Cancelled);
        assert!(!staged.exists());
        assert_eq!(fs::read_dir(&s.out).unwrap().count(), 0);
        // The next save may start.
        download(&s, "b.csv", b"y");
    }

    #[test]
    fn a_name_without_the_extension_gets_it_and_never_replaces_a_file() {
        let s = setup();
        let held = Held::default();
        download(&s, "a.pslt", b"new");
        let (report, rx) = reporter();
        assert!(s.saves.finished(&blob(), true, &held, report));
        held.answer(Some(s.out.join("payment")));
        assert_eq!(rx.recv().unwrap(), Saved::At(s.out.join("payment.pslt")));
        assert_eq!(fs::read(s.out.join("payment.pslt")).unwrap(), b"new");

        // "payment" again: payment.pslt exists, and the dialog never asked about that name.
        download(&s, "a.pslt", b"newer");
        let (report, rx) = reporter();
        assert!(s.saves.finished(&blob(), true, &held, report));
        held.answer(Some(s.out.join("payment")));
        assert!(matches!(rx.recv().unwrap(), Saved::Failed(_)));
        assert_eq!(fs::read(s.out.join("payment.pslt")).unwrap(), b"new");
        assert_eq!(fs::read_dir(&s.saves.dir).unwrap().count(), 0);
    }

    #[test]
    fn a_file_the_person_chose_to_replace_is_replaced() {
        let s = setup();
        let chosen = s.out.join("labels.jsonl");
        fs::write(&chosen, b"old").unwrap();
        let held = Held::default();
        download(&s, "lataris-labels-2026-12-21.jsonl", b"new");
        let (report, rx) = reporter();
        assert!(s.saves.finished(&blob(), true, &held, report));
        held.answer(Some(chosen.clone()));
        assert_eq!(rx.recv().unwrap(), Saved::At(chosen.clone()));
        assert_eq!(fs::read(&chosen).unwrap(), b"new");
    }

    #[test]
    fn one_save_at_a_time_so_dialogs_never_stack() {
        let s = setup();
        let held = Held::default();
        download(&s, "a.json", b"1");
        // While the first downloads, and then while its dialog is open, every other save is refused.
        let other = u(&format!("blob:http://127.0.0.1:{PORT}/ffff"));
        let now = Instant::now();
        assert_eq!(
            s.saves
                .request(crate::WALLET, &other, PORT, Path::new("/d/b.json"), now),
            Err(Refusal::Busy)
        );
        let (report, rx) = reporter();
        assert!(s.saves.finished(&blob(), true, &held, report));
        for _ in 0..5 {
            assert_eq!(
                s.saves
                    .request(crate::WALLET, &other, PORT, Path::new("/d/b.json"), now),
                Err(Refusal::Busy)
            );
        }
        assert_eq!(lock(&held.asked).len(), 1);
        held.answer(None);
        assert_eq!(rx.recv().unwrap(), Saved::Cancelled);
        assert!(
            s.saves
                .request(crate::WALLET, &other, PORT, Path::new("/d/b.json"), now)
                .is_ok()
        );
    }

    #[test]
    fn the_page_is_told_what_became_of_its_file_and_not_where_it_is() {
        for (saved, word) in [
            (Saved::At("/home/u/Downloads/setup.json".into()), "saved"),
            (Saved::Cancelled, "cancelled"),
            (Saved::Failed("no space left on /home/u".into()), "failed"),
        ] {
            assert_eq!(
                page_event(&blob(), saved.outcome()),
                format!(
                    "window.dispatchEvent(new CustomEvent(\"lataris-save\", {{ detail: \
                     {{\"outcome\":\"{word}\",\"url\":\"blob:http://127.0.0.1:{PORT}/{ID}\"}} }}));"
                )
            );
        }
        // Whatever the page names its data, it stays a text of the script.
        let odd = page_event(&u("blob:x\"});alert(1)//"), Outcome::Saved);
        assert!(!odd.contains("x\"}"), "{odd}");
    }

    #[test]
    fn a_file_on_its_way_has_no_outcome_yet() {
        let s = setup();
        assert!(!s.saves.downloading(&blob()));
        download(&s, "a.json", b"1");
        assert!(s.saves.downloading(&blob()));
        let other = u(&format!("blob:http://127.0.0.1:{PORT}/ffff"));
        assert!(!s.saves.downloading(&other));
        // Its dialog is open: the answer, or a failure, is the outcome.
        let held = Held::default();
        let (report, _rx) = reporter();
        assert!(s.saves.finished(&blob(), true, &held, report));
        assert!(!s.saves.downloading(&blob()));
    }

    #[test]
    fn a_refused_second_download_of_the_same_data_does_not_end_the_first() {
        let s = setup();
        let staged = download(&s, "a.json", b"1");
        // The page clicks again: refused, and the webview reports that one as failed.
        assert_eq!(
            s.saves.request(
                crate::WALLET,
                &blob(),
                PORT,
                Path::new("/d/a.json"),
                Instant::now()
            ),
            Err(Refusal::Busy)
        );
        let held = Held::default();
        let (report, _rx) = reporter();
        assert!(!s.saves.finished(&blob(), false, &held, report));
        assert!(staged.exists());
        let (report, _rx) = reporter();
        assert!(s.saves.finished(&blob(), true, &held, report));
    }

    #[test]
    fn a_failed_download_leaves_nothing_and_another_url_is_not_this_save() {
        let s = setup();
        let staged = download(&s, "a.json", b"1");
        let held = Held::default();
        let (report, _rx) = reporter();
        let other = u(&format!("blob:http://127.0.0.1:{PORT}/ffff"));
        assert!(!s.saves.finished(&other, true, &held, report));
        assert!(staged.exists());
        let (report, _rx) = reporter();
        assert!(!s.saves.finished(&blob(), false, &held, report));
        assert!(!staged.exists());
        assert!(lock(&held.asked).is_empty());
        download(&s, "a.json", b"2");
    }

    #[test]
    fn a_file_over_the_cap_is_removed_without_a_dialog() {
        let s = setup();
        let staged = download(&s, "setup.json", b"");
        fs::OpenOptions::new()
            .write(true)
            .open(&staged)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        let held = Held::default();
        let (report, rx) = reporter();
        assert!(s.saves.finished(&blob(), true, &held, report));
        assert!(matches!(rx.recv().unwrap(), Saved::Failed(_)));
        assert!(!staged.exists());
        assert!(lock(&held.asked).is_empty());

        // Exactly the cap is taken.
        let staged = download(&s, "setup.json", b"");
        fs::OpenOptions::new()
            .write(true)
            .open(&staged)
            .unwrap()
            .set_len(MAX_BYTES)
            .unwrap();
        let (report, _rx) = reporter();
        assert!(s.saves.finished(&blob(), true, &held, report));
        held.answer(None);
        assert!(!staged.exists());
    }

    #[test]
    fn a_download_that_never_ends_stops_holding_back_saves() {
        let s = setup();
        let t0 = Instant::now();
        let first = s
            .saves
            .request(crate::WALLET, &blob(), PORT, Path::new("/d/a.json"), t0)
            .unwrap();
        fs::write(&first, b"1").unwrap();
        let other = u(&format!("blob:http://127.0.0.1:{PORT}/ffff"));
        let early = t0 + Duration::from_mins(9);
        assert_eq!(
            s.saves
                .request(crate::WALLET, &other, PORT, Path::new("/d/b.json"), early),
            Err(Refusal::Busy)
        );
        let late = t0 + STALE_AFTER;
        assert!(
            s.saves
                .request(crate::WALLET, &other, PORT, Path::new("/d/b.json"), late)
                .is_ok()
        );
        assert!(!first.exists());
    }

    fn staged_count(s: &Setup) -> usize {
        fs::read_dir(&s.saves.dir).unwrap().count()
    }

    #[test]
    fn files_of_an_earlier_run_are_removed_partial_ones_too() {
        let tmp = TempDir::new("saves-leftovers");
        let dir = tmp.path().join("staging");
        fs::create_dir_all(dir.join("folder")).unwrap();
        for name in [
            "0123.part",
            "0123.part.wkdownload",
            "Unconfirmed 12.crdownload",
        ] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        let _saves = Saves::new(dir.clone());
        let left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["folder"]);
    }

    #[test]
    #[cfg(unix)]
    fn a_staging_directory_that_is_a_link_is_neither_emptied_nor_used() {
        let tmp = TempDir::new("saves-link");
        let documents = tmp.path().join("documents");
        fs::create_dir_all(&documents).unwrap();
        fs::write(documents.join("mine.txt"), b"x").unwrap();
        let link = tmp.path().join("staging");
        std::os::unix::fs::symlink(&documents, &link).unwrap();
        let saves = Saves::new(link);
        assert!(matches!(
            saves.request(
                crate::WALLET,
                &blob(),
                PORT,
                Path::new("/d/a.json"),
                Instant::now()
            ),
            Err(Refusal::Staging(_))
        ));
        saves.close();
        assert!(documents.join("mine.txt").exists());
    }

    #[test]
    fn closing_the_app_leaves_no_file_behind_and_takes_no_more() {
        // During a download, with the webview's partial file beside the staged one.
        let s = setup();
        let staged = download(&s, "a.json", b"1");
        fs::write(staged.with_extension("part.wkdownload"), b"1").unwrap();
        s.saves.close();
        assert_eq!(staged_count(&s), 0);
        assert_eq!(
            s.saves.request(
                crate::WALLET,
                &blob(),
                PORT,
                Path::new("/d/b.json"),
                Instant::now()
            ),
            Err(Refusal::Closing)
        );

        // While the dialog is open; an answer that still comes writes nothing and opens nothing again.
        let s = setup();
        download(&s, "a.json", b"1");
        let held = Held::default();
        let (report, rx) = reporter();
        assert!(s.saves.finished(&blob(), true, &held, report));
        s.saves.close();
        assert_eq!(staged_count(&s), 0);
        held.answer(Some(s.out.join("a.json")));
        assert!(matches!(rx.recv().unwrap(), Saved::Failed(_)));
        assert_eq!(fs::read_dir(&s.out).unwrap().count(), 0);
        assert!(matches!(*lock(&s.saves.stage), Stage::Closed));
    }

    #[test]
    fn a_window_closed_during_a_download_leaves_no_file_but_an_open_dialog_can_be_answered() {
        let s = setup();
        download(&s, "a.json", b"1");
        s.saves.window_closed();
        assert_eq!(staged_count(&s), 0);

        download(&s, "b.json", b"2");
        let held = Held::default();
        let (report, rx) = reporter();
        assert!(s.saves.finished(&blob(), true, &held, report));
        s.saves.window_closed();
        let chosen = s.out.join("b.json");
        held.answer(Some(chosen.clone()));
        assert_eq!(rx.recv().unwrap(), Saved::At(chosen.clone()));
        assert_eq!(fs::read(&chosen).unwrap(), b"2");
        assert_eq!(staged_count(&s), 0);
    }

    #[test]
    fn a_dialog_that_never_answers_ends_the_save() {
        let s = setup();
        download(&s, "a.json", b"1");
        let held = Held::default();
        let (report, rx) = reporter();
        assert!(s.saves.finished(&blob(), true, &held, report));
        lock(&held.asked).clear();
        assert!(rx.recv().is_err());
        assert_eq!(staged_count(&s), 0);
        download(&s, "b.json", b"2");
    }

    #[test]
    fn the_next_save_waits_until_the_message_about_a_failed_one_is_closed() {
        let s = setup();
        download(&s, "a.json", b"1");
        let held = Held::default();
        let (tx, rx) = mpsc::channel();
        let report: Report = Box::new(move |saved, turn| {
            let _ = tx.send((saved, turn));
        });
        assert!(s.saves.finished(&blob(), true, &held, report));
        held.answer(Some(s.out.join("no such folder").join("a.json")));
        let (saved, turn) = rx.recv().unwrap();
        assert!(matches!(saved, Saved::Failed(_)));
        let next = || {
            s.saves.request(
                crate::WALLET,
                &blob(),
                PORT,
                Path::new("/d/b.json"),
                Instant::now(),
            )
        };
        assert_eq!(next(), Err(Refusal::Busy));
        drop(turn);
        assert_eq!(staged_count(&s), 0);
        assert!(next().is_ok());
    }

    #[test]
    fn a_copy_to_another_file_system_replaces_whole_or_not_at_all() {
        let s = setup();
        let staged = s.out.join("staged");
        fs::write(&staged, b"new").unwrap();
        // A destination that cannot be replaced (a folder of that name) leaves no partial file beside it.
        let folder = s.out.join("a.json");
        fs::create_dir_all(folder.join("inside")).unwrap();
        assert!(place(&staged, &folder, true).is_err());
        assert_eq!(fs::read_dir(&s.out).unwrap().count(), 2);
        // A copy never writes over a file that is there.
        let old = s.out.join("old.json");
        fs::write(&old, b"old").unwrap();
        assert!(copy_new(&staged, &old).is_err());
        assert_eq!(fs::read(&old).unwrap(), b"old");
    }

    #[test]
    fn refusals_read_as_sentences() {
        assert_eq!(Refusal::Busy.to_string(), "another file is being saved");
        assert!(
            Refusal::Name("has no extension")
                .to_string()
                .starts_with("the file name ")
        );
    }
}
