//! Lataris desktop app: runs `latarisd` and `ltr-walletd` as child processes and shows the web
//! wallet that `ltr-walletd` serves on 127.0.0.1, signed in with walletd's own one-time sign-in
//! token. See `docs/DESKTOP.md`.
//!
//! Two windows:
//! - `main`: the app's own screen (first run, status, logs, errors), from the bundled frontend.
//!   It alone may call the app's commands (`capabilities/main.json`).
//! - `wallet`: the wallet page from `http://127.0.0.1:<wallet port>/`. It may navigate only within
//!   that origin, opens no other windows, downloads nothing, keeps no data on disk (incognito),
//!   and has no IPC access at all.
//!
//! Three modes (`config::Mode`): the app's own node and wallet service; the wallet service alone
//! against a node the operator names; or an offline signer that runs nothing and connects nowhere
//! (`cold`).

pub mod args;
pub mod cold;
pub mod config;
pub mod ports;
pub mod process;
pub mod rpc;
pub mod supervisor;
#[cfg(test)]
mod testutil;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::webview::NewWindowResponse;
use tauri::{
    AppHandle, Manager, RunEvent, State, Url, Webview, WebviewUrl, WebviewWindowBuilder,
    WindowEvent,
};

use serde_json::{Value, json};

use crate::config::{Mode, Network, RemoteNode, SearchPath, Settings, UiState};
use crate::process::LogLine;
use crate::supervisor::{Env, Status, Supervisor, Ui};

/// The app's own window.
pub const MAIN: &str = "main";
/// The wallet window.
pub const WALLET: &str = "wallet";
/// How long quitting may take before the app gives up waiting (the children are killed by then).
const QUIT_LIMIT: Duration = Duration::from_secs(150);
/// The largest watch-key bundle read (a bundle of 100,000 keys per chain stays well below).
const MAX_BUNDLE: usize = 64 << 20;

struct AppState {
    sup: Supervisor,
    /// A release build: see [`search_path`].
    packaged: bool,
    settings_path: PathBuf,
    ui_state_path: PathBuf,
    ui_state: Mutex<UiState>,
    home: PathBuf,
    quitting: AtomicBool,
    done: AtomicBool,
}

/// What the first-run screen proposes.
#[derive(Serialize)]
struct Defaults {
    datadir: String,
    prune_mib: u64,
    min_prune_mib_devnet: u64,
    min_prune_mib_regtest: u64,
    settings_file: String,
}

#[derive(Serialize)]
struct StatusView {
    #[serde(flatten)]
    status: Status,
    defaults: Defaults,
    /// Whether a password for the remote node is saved. The password itself never reaches the
    /// screen: `status.settings` comes without it.
    remote_password_saved: bool,
    /// When the backup reminder was last put off (Unix seconds).
    backup_reminder_dismissed_at: Option<u64>,
}

/// The first-run choice.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    network: Network,
    datadir: String,
    prune_mib: u64,
    /// Peers for `--addnode` (`ip` or `ip:port`).
    #[serde(default)]
    peers: Vec<String>,
    #[serde(default)]
    mode: Mode,
    #[serde(default)]
    watch_only: bool,
    /// The node, in the remote mode.
    #[serde(default)]
    remote: Option<RemoteChoice>,
}

/// A remote node as the screen sends it: an empty password keeps the saved one (for the same
/// host, port and user only: `config::merge_remote`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoteChoice {
    host: String,
    rpc_port: u16,
    #[serde(default)]
    cookie_file: Option<String>,
    #[serde(default)]
    rpc_user: Option<String>,
    #[serde(default)]
    rpc_password: Option<String>,
}

fn non_empty(v: Option<String>) -> Option<String> {
    v.filter(|x| !x.is_empty())
}

/// The settings to save from the screen's `choice`, given what was saved before.
fn settings_from_choice(
    choice: Choice,
    saved: Option<Settings>,
    home: &Path,
    packaged: bool,
) -> Settings {
    let saved_remote = saved.as_ref().and_then(|s| s.remote.clone());
    // A development build keeps the program and web directories an operator wrote into the file;
    // a packaged app drops them, so saving here clears a refused bin_dir or web_dir.
    let (bin_dir, web_dir) = config::dev_dirs_to_keep(saved, packaged);
    let remote = match (choice.mode, choice.remote) {
        (Mode::Remote, Some(r)) => Some(config::merge_remote(
            RemoteNode {
                host: r.host.trim().to_owned(),
                rpc_port: r.rpc_port,
                cookie_file: non_empty(r.cookie_file.map(|c| c.trim().to_owned()))
                    .map(|c| config::expand_home(&c, home)),
                rpc_user: non_empty(r.rpc_user.map(|u| u.trim().to_owned())),
                rpc_password: non_empty(r.rpc_password),
            },
            saved_remote.as_ref(),
        )),
        // Credentials are not kept for a mode that does not use them.
        _ => None,
    };
    Settings {
        network: choice.network,
        datadir: config::expand_home(&choice.datadir, home),
        prune_mib: choice.prune_mib,
        peers: choice
            .peers
            .iter()
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
            .collect(),
        bin_dir,
        web_dir,
        mode: choice.mode,
        remote,
        watch_only: choice.watch_only,
    }
}

/// The current time in Unix seconds.
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Commands answer only the app's own window (the capability already says so; this is a second
/// lock on the same door).
fn only_main(webview: &Webview) -> Result<(), String> {
    if webview.label() == MAIN {
        Ok(())
    } else {
        Err("not allowed from this window".to_owned())
    }
}

#[tauri::command]
fn status(webview: Webview, state: State<'_, AppState>) -> Result<StatusView, String> {
    only_main(&webview)?;
    let d = Settings::defaults(&state.home);
    let mut status = state.sup.status();
    let remote_password_saved = status
        .settings
        .as_ref()
        .and_then(|s| s.remote.as_ref())
        .is_some_and(|r| r.rpc_password.is_some());
    status.settings = status.settings.map(|s| s.without_secrets());
    let backup_reminder_dismissed_at = state
        .ui_state
        .lock()
        .map_or(None, |u| u.backup_reminder_dismissed_at);
    Ok(StatusView {
        status,
        remote_password_saved,
        backup_reminder_dismissed_at,
        defaults: Defaults {
            datadir: d.datadir.display().to_string(),
            prune_mib: config::MIN_PRUNE_MIB,
            min_prune_mib_devnet: Network::Devnet.min_prune_mib(),
            min_prune_mib_regtest: Network::Regtest.min_prune_mib(),
            settings_file: state.settings_path.display().to_string(),
        },
    })
}

#[tauri::command]
fn logs(webview: Webview, state: State<'_, AppState>, after: u64) -> Result<Vec<LogLine>, String> {
    only_main(&webview)?;
    Ok(state.sup.logs().after(after, 1_000))
}

#[tauri::command]
fn configure(webview: Webview, state: State<'_, AppState>, choice: Choice) -> Result<(), String> {
    only_main(&webview)?;
    let settings = settings_from_choice(
        choice,
        config::load(&state.settings_path).ok().flatten(),
        &state.home,
        state.packaged,
    );
    settings.validate()?;
    config::save(&state.settings_path, &settings)
        .map_err(|e| format!("cannot save {}: {e}", state.settings_path.display()))?;
    state.sup.start(settings);
    Ok(())
}

#[tauri::command]
fn restart(webview: Webview, state: State<'_, AppState>) -> Result<(), String> {
    only_main(&webview)?;
    state.sup.restart();
    Ok(())
}

/// Open the wallet window, or bring it forward; with `sign_in`, sign the open window in again.
#[tauri::command]
fn open_wallet(
    webview: Webview,
    state: State<'_, AppState>,
    sign_in: Option<bool>,
) -> Result<(), String> {
    only_main(&webview)?;
    state.sup.open_wallet(sign_in.unwrap_or(false));
    Ok(())
}

/// A watch-key bundle file's text, as JSON.
fn parse_bundle(bundle: &str) -> Result<Value, String> {
    if bundle.len() > MAX_BUNDLE {
        return Err("this file is too large to be a watch-key bundle".to_owned());
    }
    match serde_json::from_str::<Value>(bundle) {
        Ok(v) if v.is_object() => Ok(v),
        _ => Err(
            "this is not a watch-key bundle (the JSON file `ltr-wallet-cli export-watch` writes)"
                .to_owned(),
        ),
    }
}

/// Only in a watch-only setup, so a watch-only wallet is never made where the spending one lives.
fn watch_only_running(state: &AppState) -> Result<(), String> {
    if state
        .sup
        .status()
        .settings
        .is_some_and(|s| s.watch_only && s.mode != Mode::Cold)
    {
        Ok(())
    } else {
        Err("choose a watch-only wallet in Settings first".to_owned())
    }
}

/// Create the watch-only wallet from a watch-key bundle (`createwatchonly`).
#[tauri::command(async)]
fn create_watch_only(
    webview: Webview,
    state: State<'_, AppState>,
    bundle: String,
    birth_height: Option<u32>,
) -> Result<Value, String> {
    only_main(&webview)?;
    watch_only_running(&state)?;
    let keys = parse_bundle(&bundle)?;
    state
        .sup
        .wallet_call("createwatchonly", json!([keys, birth_height.unwrap_or(0)]))
}

/// Add the keys of a newer bundle to the watch-only wallet (`importwatchkeys`).
#[tauri::command(async)]
fn import_watch_keys(
    webview: Webview,
    state: State<'_, AppState>,
    bundle: String,
) -> Result<Value, String> {
    only_main(&webview)?;
    watch_only_running(&state)?;
    let keys = parse_bundle(&bundle)?;
    state.sup.wallet_call("importwatchkeys", json!([keys]))
}

/// The offline signer's program and settings, while the app is one.
fn cold_ready(state: &AppState) -> Result<(PathBuf, Settings), String> {
    let s = state.sup.status();
    match (s.phase, s.cli, s.settings) {
        (supervisor::Phase::Offline, Some(cli), Some(settings)) if settings.mode == Mode::Cold => {
            Ok((cli, settings))
        }
        _ => Err("the app is not running as an offline signer".to_owned()),
    }
}

/// Read an PSLT (base64, or animated-QR frames) and review it with the wallet's own keys.
#[tauri::command(async)]
fn cold_import(
    webview: Webview,
    state: State<'_, AppState>,
    text: String,
) -> Result<cold::Imported, String> {
    only_main(&webview)?;
    let (cli, s) = cold_ready(&state)?;
    cold::import(&cli, &s, &text)
}

/// Sign an PSLT with the wallet's keys.
#[tauri::command(async)]
fn cold_sign(
    webview: Webview,
    state: State<'_, AppState>,
    pslt: String,
    password: String,
) -> Result<cold::Signed, String> {
    only_main(&webview)?;
    let (cli, s) = cold_ready(&state)?;
    cold::sign(&cli, &s, &pslt, &password)
}

/// The frames of an animated QR code for an PSLT.
#[tauri::command(async)]
fn cold_frames(
    webview: Webview,
    state: State<'_, AppState>,
    pslt: String,
) -> Result<Vec<String>, String> {
    only_main(&webview)?;
    let (cli, s) = cold_ready(&state)?;
    cold::frames(&cli, &s, &pslt)
}

/// Save a signed PSLT in the data directory; returns the file's path.
#[tauri::command(async)]
fn cold_save(webview: Webview, state: State<'_, AppState>, pslt: String) -> Result<String, String> {
    only_main(&webview)?;
    let (_, s) = cold_ready(&state)?;
    cold::save(&s, &pslt, now_secs()).map(|p| p.display().to_string())
}

/// Put the backup reminder off (the screen shows it again after a week).
#[tauri::command]
fn dismiss_backup_reminder(webview: Webview, state: State<'_, AppState>) -> Result<(), String> {
    only_main(&webview)?;
    let mut ui = state
        .ui_state
        .lock()
        .map_err(|_| "the app’s state is not available".to_owned())?;
    ui.backup_reminder_dismissed_at = Some(now_secs());
    config::save_ui_state(&state.ui_state_path, &ui)
        .map_err(|e| format!("cannot save {}: {e}", state.ui_state_path.display()))
}

#[tauri::command]
fn quit(webview: Webview, app: AppHandle) -> Result<(), String> {
    only_main(&webview)?;
    begin_quit(&app);
    Ok(())
}

/// Stop the children in order on a thread of its own, then exit.
fn begin_quit(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.quitting.swap(true, Ordering::SeqCst) {
        return;
    }
    let handle = app.clone();
    let spawned = thread::Builder::new().name("quit".into()).spawn(move || {
        let app = handle;
        let state = app.state::<AppState>();
        if !state.sup.quit(QUIT_LIMIT) {
            state
                .sup
                .logs()
                .push(process::Source::App, "quitting took too long");
        }
        state.done.store(true, Ordering::SeqCst);
        app.exit(0);
    });
    if spawned.is_err() {
        state.done.store(true, Ordering::SeqCst);
        app.exit(0);
    }
}

/// Whether `url` is the app's own frontend (`tauri://localhost`, or the dev server in `tauri dev`).
fn is_app_url(url: &Url, dev: Option<&Url>) -> bool {
    match (url.scheme(), url.host_str()) {
        ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost")) => true,
        _ => dev.is_some_and(|d| url.origin() == d.origin()),
    }
}

/// Whether `url` is the wallet service's own origin.
fn is_wallet_url(url: &Url, port: u16) -> bool {
    url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port() == Some(port)
        && url.username().is_empty()
        && url.password().is_none()
}

struct TauriUi {
    app: AppHandle,
}

impl Ui for TauriUi {
    fn wallet_open(&self) -> bool {
        self.app.get_webview_window(WALLET).is_some()
    }

    fn show_wallet(&self, url: &str, port: u16) {
        let Ok(parsed) = Url::parse(url) else { return };
        if !is_wallet_url(&parsed, port) {
            return;
        }
        let built = WebviewWindowBuilder::new(&self.app, WALLET, WebviewUrl::External(parsed))
            .title("Lataris Wallet")
            .inner_size(1_120.0, 820.0)
            .min_inner_size(400.0, 500.0)
            // Nothing of the wallet page (its session cookie included) is kept on disk.
            .incognito(true)
            .on_navigation(move |u| is_wallet_url(u, port))
            .on_new_window(|_, _| NewWindowResponse::Deny)
            .on_download(|_, _| false)
            .build();
        if let Err(e) = built {
            let state = self.app.state::<AppState>();
            state.sup.logs().push(
                process::Source::App,
                &format!("cannot open the wallet window: {e}"),
            );
        }
    }

    fn navigate_wallet(&self, url: &str, port: u16) {
        let Ok(parsed) = Url::parse(url) else { return };
        if !is_wallet_url(&parsed, port) {
            return;
        }
        if let Some(w) = self.app.get_webview_window(WALLET)
            && let Err(e) = w.navigate(parsed)
        {
            let state = self.app.state::<AppState>();
            state.sup.logs().push(
                process::Source::App,
                &format!("cannot sign the wallet window in again: {e}"),
            );
        }
    }

    fn focus_wallet(&self) {
        if let Some(w) = self.app.get_webview_window(WALLET) {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
        }
    }

    fn close_wallet(&self) {
        if let Some(w) = self.app.get_webview_window(WALLET) {
            let _ = w.destroy();
        }
    }
}

/// Development builds look for the programs and the web wallet in the repository they were built
/// in; release builds do not.
fn dev_repo() -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .canonicalize()
            .ok()
    } else {
        None
    }
}

/// Where this build looks for `latarisd`, `ltr-walletd` and the web wallet. A release build is a
/// packaged app: only its own bundle, with no settings, environment or repository override
/// ([`SearchPath::packaged`]). A debug build keeps the development search.
fn search_path(product: &str, tauri_resource_dir: Option<PathBuf>, packaged: bool) -> SearchPath {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    if packaged {
        // Without its own path the app cannot know its bundle, so it searches nowhere and says
        // so when it starts.
        match exe_dir {
            Some(exe_dir) => {
                let resources = config::bundle_resource_dir(&exe_dir, product);
                SearchPath::packaged(exe_dir, resources)
            }
            None => SearchPath {
                packaged: true,
                ..SearchPath::default()
            },
        }
    } else {
        SearchPath {
            packaged: false,
            env_bin_dir: std::env::var_os("LTR_DESKTOP_BIN_DIR").map(PathBuf::from),
            env_web_dir: std::env::var_os("LTR_DESKTOP_WEB_DIR").map(PathBuf::from),
            exe_dir,
            resource_dir: tauri_resource_dir,
            repo: dev_repo(),
        }
    }
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    let home = app.path().home_dir()?;
    let config_dir = app.path().app_config_dir()?;
    let settings_path = config_dir.join(config::SETTINGS_FILE);
    let ui_state_path = config_dir.join(config::UI_STATE_FILE);
    let ui_state = config::load_ui_state(&ui_state_path);
    let (settings, problem) = match config::load(&settings_path) {
        Ok(s) => (s, None),
        Err(e) => (None, Some(format!("{e}. Choose the settings again."))),
    };
    let packaged = !cfg!(debug_assertions);
    let search = search_path(
        &app.package_info().name,
        app.path().resource_dir().ok(),
        packaged,
    );
    let dev_url = if tauri::is_dev() {
        app.config().build.dev_url.clone()
    } else {
        None
    };
    WebviewWindowBuilder::new(app, MAIN, WebviewUrl::App("index.html".into()))
        .title("Lataris")
        .inner_size(1_000.0, 760.0)
        .min_inner_size(560.0, 480.0)
        .on_navigation(move |u| is_app_url(u, dev_url.as_ref()))
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_download(|_, _| false)
        .build()?;
    let defaults = Settings::defaults(&home);
    let sup = Supervisor::launch(
        Env::new(search),
        Box::new(TauriUi { app: handle }),
        settings,
        problem,
        &defaults,
    );
    app.manage(AppState {
        sup,
        packaged,
        settings_path,
        ui_state_path,
        ui_state: Mutex::new(ui_state),
        home,
        quitting: AtomicBool::new(false),
        done: AtomicBool::new(false),
    });
    Ok(())
}

/// Run the app.
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // A second start brings this one forward instead.
            if let Some(w) = app.get_webview_window(MAIN) {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        .invoke_handler(tauri::generate_handler![
            status,
            logs,
            configure,
            restart,
            open_wallet,
            create_watch_only,
            import_watch_keys,
            cold_import,
            cold_sign,
            cold_frames,
            cold_save,
            dismiss_backup_reminder,
            quit
        ])
        .on_window_event(|window, event| {
            if window.label() == MAIN
                && let WindowEvent::CloseRequested { api, .. } = event
            {
                let app = window.app_handle();
                if !app.state::<AppState>().done.load(Ordering::SeqCst) {
                    // Closing the app's window quits the app: stop the children first.
                    api.prevent_close();
                    begin_quit(app);
                }
            }
        })
        .setup(setup);
    let app = match builder.build(tauri::generate_context!()) {
        Ok(a) => a,
        Err(e) => {
            #[allow(clippy::print_stderr)]
            {
                eprintln!("lataris-desktop: cannot start: {e}");
            }
            std::process::exit(1);
        }
    };
    app.run(|app, event| match event {
        RunEvent::ExitRequested { api, .. } => {
            if let Some(state) = app.try_state::<AppState>()
                && !state.done.load(Ordering::SeqCst)
            {
                api.prevent_exit();
                begin_quit(app);
            }
        }
        RunEvent::Exit => {
            // Last resort: never leave the children running.
            if let Some(state) = app.try_state::<AppState>()
                && !state.done.swap(true, Ordering::SeqCst)
            {
                state.sup.quit(QUIT_LIMIT);
            }
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn a_packaged_build_reads_no_environment_or_repository() {
        let exe_dir = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let s = search_path("Lataris", Some(PathBuf::from("/elsewhere")), true);
        assert!(s.packaged);
        assert_eq!(s.exe_dir.as_deref(), Some(exe_dir.as_path()));
        assert_eq!(s.env_bin_dir, None);
        assert_eq!(s.env_web_dir, None);
        assert_eq!(s.repo, None);
        // Tauri's own resource directory (which may follow $APPDIR) is not used.
        assert_eq!(
            s.resource_dir,
            Some(config::bundle_resource_dir(&exe_dir, "Lataris"))
        );
        let dev = search_path("Lataris", Some(PathBuf::from("/elsewhere")), false);
        assert!(!dev.packaged);
        assert_eq!(dev.resource_dir, Some(PathBuf::from("/elsewhere")));
        assert!(
            dev.repo.is_some(),
            "tests are debug builds: the repository is searched"
        );
    }

    #[test]
    fn the_wallet_window_stays_on_its_origin() {
        assert!(is_wallet_url(
            &u("http://127.0.0.1:47534/#token=ab"),
            47_534
        ));
        assert!(is_wallet_url(&u("http://127.0.0.1:47534/send?x=1"), 47_534));
        for bad in [
            "http://127.0.0.1:47532/",
            "http://localhost:47534/",
            "https://127.0.0.1:47534/",
            "http://user:pw@127.0.0.1:47534/",
            "http://127.0.0.1.evil.example:47534/",
            "https://example.com/",
            "file:///etc/passwd",
            "tauri://localhost/",
        ] {
            assert!(!is_wallet_url(&u(bad), 47_534), "{bad}");
        }
    }

    #[test]
    fn the_app_window_stays_on_the_app() {
        assert!(is_app_url(&u("tauri://localhost/index.html"), None));
        assert!(is_app_url(&u("http://tauri.localhost/"), None));
        assert!(!is_app_url(&u("http://127.0.0.1:47534/"), None));
        assert!(!is_app_url(&u("https://example.com/"), None));
        let dev = u("http://127.0.0.1:1420/");
        assert!(is_app_url(
            &u("http://127.0.0.1:1420/src/main.tsx"),
            Some(&dev)
        ));
        assert!(!is_app_url(&u("http://127.0.0.1:47534/"), Some(&dev)));
    }

    fn choice(mode: Mode, remote: Option<RemoteChoice>) -> Choice {
        Choice {
            network: Network::Devnet,
            datadir: "~/ltr".into(),
            prune_mib: 0,
            peers: vec![" 127.0.0.1:47433 ".into(), String::new()],
            mode,
            watch_only: false,
            remote,
        }
    }

    fn remote_choice(password: &str) -> RemoteChoice {
        RemoteChoice {
            host: " 10.0.0.2 ".into(),
            rpc_port: 47_432,
            cookie_file: Some(String::new()),
            rpc_user: Some("alice".into()),
            rpc_password: Some(password.into()),
        }
    }

    #[test]
    fn the_screens_choice_becomes_settings_and_keeps_a_password_only_for_its_node() {
        let home = Path::new("/home/u");
        let s = settings_from_choice(choice(Mode::Local, None), None, home, true);
        assert_eq!(s.datadir, Path::new("/home/u/ltr"));
        assert_eq!(s.peers, ["127.0.0.1:47433"]);
        assert!(s.validate().is_ok());

        let saved = settings_from_choice(
            choice(Mode::Remote, Some(remote_choice("pw"))),
            None,
            home,
            true,
        );
        let r = saved.remote.clone().unwrap();
        assert_eq!(
            (r.host.as_str(), r.rpc_password.as_deref(), r.cookie_file),
            ("10.0.0.2", Some("pw"), None)
        );
        assert!(saved.validate().is_ok());
        // Saved again from the screen, which never saw the password: it is kept.
        let again = settings_from_choice(
            choice(Mode::Remote, Some(remote_choice(""))),
            Some(saved.clone()),
            home,
            true,
        );
        assert_eq!(again.remote, saved.remote);
        // Another node: the old password does not follow.
        let mut other = remote_choice("");
        other.host = "10.0.0.9".into();
        let moved = settings_from_choice(
            choice(Mode::Remote, Some(other)),
            Some(saved.clone()),
            home,
            true,
        );
        assert_eq!(moved.remote.unwrap().rpc_password, None);
        // Back to the app's own node: the credentials are dropped.
        let local = settings_from_choice(
            choice(Mode::Local, Some(remote_choice("pw"))),
            Some(saved),
            home,
            true,
        );
        assert_eq!(local.remote, None);
        // A cookie file typed with ~ is expanded.
        let mut c = remote_choice("");
        c.rpc_user = None;
        c.cookie_file = Some("~/node.cookie".into());
        let s = settings_from_choice(choice(Mode::Remote, Some(c)), None, home, true);
        assert_eq!(
            s.remote.unwrap().cookie_file.as_deref(),
            Some(Path::new("/home/u/node.cookie"))
        );
    }

    #[test]
    fn a_bundle_must_be_a_json_object() {
        assert!(parse_bundle(r#"{"format":"x","keys":[]}"#).is_ok());
        for bad in ["", "[1,2]", "not json", "\"text\""] {
            assert!(parse_bundle(bad).is_err(), "{bad:?}");
        }
    }
}
