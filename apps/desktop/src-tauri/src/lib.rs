// A test says a collection is empty the plainest way.
#![cfg_attr(test, allow(clippy::assert_is_empty))]
//! Lataris desktop app: runs `latarisd` and `ltr-walletd` as child processes and shows the web
//! wallet that `ltr-walletd` serves on 127.0.0.1, signed in with walletd's own one-time sign-in
//! token. See `docs/DESKTOP.md`.
//!
//! Two windows:
//! - `main`: the app's own screen (first run, status, logs, errors), from the bundled frontend.
//!   It alone may call the app's commands (`capabilities/main.json`).
//! - `wallet`: the wallet page from `http://127.0.0.1:<wallet port>/`. It may navigate only within
//!   that origin, opens no other windows, keeps no data on disk (incognito), and has no IPC access
//!   at all. Its only downloads are files the page made itself, each saved where the person chooses
//!   in the system's "Save as" dialog (`saves`).
//!
//! Three modes (`config::Mode`): the app's own node and wallet service; the wallet service alone
//! against a node the operator names; or an offline signer that runs nothing and connects nowhere
//! (`cold`).

pub mod applog;
pub mod args;
pub mod cold;
pub mod config;
pub mod deeplink;
pub mod diagnostics;
pub mod links;
pub mod miner;
pub mod minerinstall;
pub mod minerstats;
pub mod native;
pub mod open;
pub mod payments;
pub mod peers;
pub mod ports;
pub mod prefs;
pub mod process;
pub mod rpc;
pub mod saves;
pub mod startup;
pub mod supervisor;
#[cfg(test)]
mod testutil;
pub mod tor;
pub mod tray;
pub mod update;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::webview::{DownloadEvent, NewWindowResponse};
use tauri::{
    AppHandle, Manager, RunEvent, State, Url, Webview, WebviewUrl, WebviewWindowBuilder,
    WindowEvent,
};

use serde_json::{Value, json};

use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_deep_link::DeepLinkExt as _;
use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_notification::NotificationExt as _;

use crate::config::{Mode, Network, RemoteNode, SearchPath, Settings, TorSettings, UiState};
use crate::native::NativeText;
use crate::prefs::Preferences;
use crate::process::LogLine;
use crate::saves::{Saved, Saves};
use crate::supervisor::{Env, Status, Supervisor, Ui};
use crate::update::Schedule;

/// The app's own window.
pub const MAIN: &str = "main";
/// The wallet window.
pub const WALLET: &str = "wallet";
/// How long quitting may take before the app gives up waiting (the children are killed by then).
const QUIT_LIMIT: Duration = Duration::from_secs(150);
/// The largest watch-key bundle read (a bundle of 100,000 keys per chain stays well below).
const MAX_BUNDLE: usize = 64 << 20;

/// What the app knows about the update check.
#[derive(Debug, Default)]
struct UpdateInfo {
    schedule: Schedule,
    /// A newer version, or a corrected build of this one, when the last check found one.
    available: Option<update::Notice>,
    /// Why the last check gave no answer.
    error: Option<String>,
    /// A check is running.
    checking: bool,
}

struct AppState {
    sup: Supervisor,
    /// A release build: see [`search_path`].
    packaged: bool,
    settings_path: PathBuf,
    ui_state_path: PathBuf,
    ui_state: Mutex<UiState>,
    prefs_path: PathBuf,
    /// Held while the preferences are read, changed and saved: one change at a time.
    prefs_change: Mutex<()>,
    prefs: Mutex<Preferences>,
    /// The words of the tray menu and the notifications (the screen sends its translations).
    native: Mutex<NativeText>,
    /// Whether the tray icon exists (closing the window may hide it only then).
    tray: AtomicBool,
    update: Mutex<UpdateInfo>,
    /// The next release keys the update check has learned ([`update::SIGNERS_FILE`]).
    update_store: PathBuf,
    /// Where the log files are.
    log_dir: PathBuf,
    /// When this run began (Unix milliseconds): the log on disk before it is history.
    started_ms: u64,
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
    /// The Bitcoin servers swaps start with on the testnet (none on regtest).
    swap_esplora_devnet: Vec<String>,
    /// The Ethereum servers the Ethereum pairs start with on the testnet (none on regtest).
    swap_eth_rpc_devnet: Vec<String>,
    /// The Bitcoin main-network servers swaps start with on main.
    swap_esplora_main: Vec<String>,
    /// The Ethereum main-network servers the Ethereum pairs start with on main.
    swap_eth_rpc_main: Vec<String>,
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
    /// The app's own switches.
    preferences: Preferences,
    /// The app, the system and where its files are.
    app: AppInfo,
    /// The update notice.
    update: UpdateView,
}

/// What the About box says.
#[derive(Serialize)]
struct AppInfo {
    version: &'static str,
    os: String,
    /// Where the log files are.
    log_dir: String,
    /// Whether a tray icon exists.
    tray: bool,
}

/// The update notice, as the screen shows it.
#[derive(Clone, Serialize)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the screen's view, each flag a separate fact it shows"
)]
struct UpdateView {
    /// Whether this build has release keys. Without them the check cannot run.
    keys_built_in: bool,
    /// Whether the daily check runs.
    enabled: bool,
    /// A newer version, or this version when a corrected build of it was found.
    available: Option<update::Version>,
    /// `available` is a corrected build of this version (the same number, a later signed date).
    corrected: bool,
    /// The fixed page to download it from.
    download_url: &'static str,
    /// When the last check was answered (Unix seconds).
    checked_at: Option<u64>,
    /// Why the last check gave no answer.
    error: Option<String>,
    /// A check is running now.
    checking: bool,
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
    /// Accept incoming connections from other nodes.
    #[serde(default)]
    accept_incoming: bool,
    /// The Bitcoin servers for swaps (`https://…`, two to eight). Absent or null: the network's
    /// defaults ("Restore defaults" sends null); a list, also an empty one (swaps off), is the
    /// user's own choice and wins.
    #[serde(default)]
    swap_esplora: Option<Vec<String>>,
    /// The Ethereum servers for swaps, as `swap_esplora` (null: the network's defaults).
    #[serde(default)]
    swap_eth_rpc: Option<Vec<String>>,
    /// Use Tor, at this address (`127.0.0.1:9050`). Absent or null: no Tor.
    #[serde(default)]
    tor: Option<SocketAddr>,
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
    // The swaps' servers come from the screen: none given means the network's defaults. Each
    // entry is trimmed, and blank ones dropped, as the peers are.
    let servers = |list: Option<&Vec<String>>| {
        list.map(|list| {
            list.iter()
                .map(|u| u.trim().to_owned())
                .filter(|u| !u.is_empty())
                .collect::<Vec<_>>()
        })
    };
    let swap_esplora = servers(choice.swap_esplora.as_ref());
    let swap_eth_rpc = servers(choice.swap_eth_rpc.as_ref());
    // The deployment file is set in the file only: the screen keeps what was saved.
    let swap_eth_deployment = saved.as_ref().and_then(|s| s.swap_eth_deployment.clone());
    // The screen turns Tor on and off and gives its address; the rest of the entry is set in the
    // file only, and kept while Tor is on.
    let tor = choice.tor.map(|socks| {
        let saved = saved.as_ref().and_then(|s| s.tor.as_ref());
        TorSettings {
            socks,
            only: saved.is_some_and(|t| t.only),
            control: saved.and_then(|t| t.control),
        }
    });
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
        accept_incoming: choice.accept_incoming && choice.mode == Mode::Local,
        swap_esplora,
        swap_eth_rpc,
        swap_eth_deployment,
        tor,
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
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
    let preferences = lock(&state.prefs).clone();
    let update = update_view(&state, &preferences);
    Ok(StatusView {
        status,
        remote_password_saved,
        backup_reminder_dismissed_at,
        preferences,
        update,
        app: AppInfo {
            version: env!("CARGO_PKG_VERSION"),
            os: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
            log_dir: state.log_dir.display().to_string(),
            tray: state.tray.load(Ordering::SeqCst),
        },
        defaults: Defaults {
            datadir: d.datadir.display().to_string(),
            prune_mib: config::MIN_PRUNE_MIB,
            min_prune_mib_devnet: Network::Devnet.min_prune_mib(),
            min_prune_mib_regtest: Network::Regtest.min_prune_mib(),
            settings_file: state.settings_path.display().to_string(),
            swap_esplora_devnet: config::default_swap_esplora(Network::Devnet),
            swap_eth_rpc_devnet: config::default_swap_eth_rpc(Network::Devnet),
            swap_esplora_main: config::default_swap_esplora(Network::Main),
            swap_eth_rpc_main: config::default_swap_eth_rpc(Network::Main),
        },
    })
}

#[tauri::command]
fn logs(webview: Webview, state: State<'_, AppState>, after: u64) -> Result<Vec<LogLine>, String> {
    only_main(&webview)?;
    Ok(state.sup.logs().after(after, 1_000))
}

#[tauri::command]
fn configure(
    webview: Webview,
    app: AppHandle,
    state: State<'_, AppState>,
    choice: Choice,
) -> Result<(), String> {
    only_main(&webview)?;
    let saved = config::load(&state.settings_path);
    let damaged = saved.is_err();
    let mut settings =
        settings_from_choice(choice, saved.ok().flatten(), &state.home, state.packaged);
    if damaged && let Some(tor) = &mut settings.tor {
        config::keep_readable_tor(&state.settings_path, tor);
    }
    settings.validate()?;
    config::save(&state.settings_path, &settings)
        .map_err(|e| format!("cannot save {}: {e}", state.settings_path.display()))?;
    // Mining was started on one network: choosing another ends it.
    let mining = lock(&state.prefs).mining_on;
    if mining.is_some_and(|n| n != settings.network || settings.mode != Mode::Local) {
        remember_mining(&app, &state, None)?;
    }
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

/// A watch-key bundle file's text, as JSON; or the frames of a Lataris phone's watch-only export (lines starting
/// with `LTRW/`, docs/SIGNER.md, "A phone as offline signer"), as a list the wallet service reads the same way.
fn parse_bundle(bundle: &str) -> Result<Value, String> {
    if bundle.len() > MAX_BUNDLE {
        return Err("this file is too large to be a watch-key bundle".to_owned());
    }
    let lines: Vec<&str> = bundle.split_whitespace().collect();
    if !lines.is_empty() && lines.iter().all(|l| l.starts_with("LTRW/")) {
        return Ok(Value::from(lines));
    }
    match serde_json::from_str::<Value>(bundle) {
        Ok(v) if v.is_object() => Ok(v),
        _ => Err(
            "this is not a watch-key bundle (the JSON file `ltr-wallet-cli export-watch` writes) \
             nor the frames of a phone's watch-only export (lines starting with LTRW/)"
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

/// The log of earlier runs, read from the files on disk (at most `max` lines, oldest first).
#[tauri::command(async)]
fn log_history(
    webview: Webview,
    state: State<'_, AppState>,
    max: usize,
) -> Result<Vec<LogLine>, String> {
    only_main(&webview)?;
    Ok(applog::read_tail(
        &state.log_dir,
        state.started_ms,
        max.min(5_000),
    ))
}

fn update_view(state: &AppState, prefs: &Preferences) -> UpdateView {
    let u = lock(&state.update);
    UpdateView {
        keys_built_in: update::keys_built_in(),
        enabled: prefs.update_check_on(update::keys_built_in()),
        available: u.available.map(update::Notice::version),
        corrected: matches!(u.available, Some(update::Notice::Corrected(..))),
        download_url: update::DOWNLOAD_URL,
        checked_at: u.schedule.checked_at,
        error: u.error.clone(),
        checking: u.checking,
    }
}

/// Change the app's switches, the ones the screen names. Start at login is changed in the system first:
/// if the system refuses, nothing is saved and the screen says why.
#[tauri::command(async)]
fn set_preferences(
    webview: Webview,
    app: AppHandle,
    state: State<'_, AppState>,
    change: prefs::Change,
) -> Result<Preferences, String> {
    only_main(&webview)?;
    let _one = lock(&state.prefs_change);
    let before = lock(&state.prefs).clone();
    let preferences = before.changed(change);
    preferences.validate()?;
    if preferences.start_at_login != before.start_at_login {
        set_autostart(&app, preferences.start_at_login)?;
    }
    prefs::save(&state.prefs_path, &preferences)
        .map_err(|e| format!("cannot save {}: {e}", state.prefs_path.display()))?;
    *lock(&state.prefs) = preferences.clone();
    Ok(preferences)
}

/// Have the system start the app at login, or not.
fn set_autostart(app: &AppHandle, wanted: bool) -> Result<(), String> {
    let manager = app.autolaunch();
    let now = manager.is_enabled().unwrap_or(false);
    match tray::autostart_change(wanted, now) {
        tray::Autostart::Enable => manager
            .enable()
            .map_err(|e| format!("cannot turn on start at login: {e}")),
        tray::Autostart::Disable => manager
            .disable()
            .map_err(|e| format!("cannot turn off start at login: {e}")),
        tray::Autostart::Keep => Ok(()),
    }
}

/// Remember that mining is on on `network`, or off (`None`), with what goes with it. It holds for this
/// run even when the file cannot be written (a full disk): a Stop must not come undone with the next
/// change that can be saved. `Err`: what could not be done, for the screen.
fn remember_mining(
    app: &AppHandle,
    state: &AppState,
    network: Option<Network>,
) -> Result<(), String> {
    let _one = lock(&state.prefs_change);
    let before = lock(&state.prefs).clone();
    let mut p = before.clone();
    match network {
        Some(n) => p.mining_started(n),
        None => p.mining_stopped(),
    }
    if p == before {
        return Ok(());
    }
    let mut refused = Ok(());
    if p.start_at_login != before.start_at_login {
        refused = set_autostart(app, p.start_at_login);
        if refused.is_err() {
            p.start_at_login = before.start_at_login;
            p.login_for_mining = before.login_for_mining;
        }
    }
    *lock(&state.prefs) = p.clone();
    prefs::save(&state.prefs_path, &p).map_err(|e| {
        format!(
            "{} could not be written ({e}): after a restart mining is as it was before",
            state.prefs_path.display()
        )
    })?;
    refused
}

/// The texts of the tray menu and the notifications, in the screen's language.
#[tauri::command]
fn set_native_text(
    webview: Webview,
    app: AppHandle,
    state: State<'_, AppState>,
    text: NativeText,
) -> Result<(), String> {
    only_main(&webview)?;
    text.validate()?;
    tray::retext(&app, &text);
    *lock(&state.native) = text;
    Ok(())
}

/// Start or stop mining with the CPU (its share of the cores is a preference), and remember it: mining
/// that was started goes on after a restart until it is stopped here (`Preferences::keep_mining`).
#[tauri::command(async)]
fn set_mining(
    webview: Webview,
    app: AppHandle,
    state: State<'_, AppState>,
    on: bool,
) -> Result<(), String> {
    only_main(&webview)?;
    let percent = lock(&state.prefs).mine_percent;
    let wanted = state.sup.set_mining(on, percent)?;
    remember_mining(&app, &state, wanted)
}

/// Windows: let the person choose the `ltr-miner.exe` they downloaded (a file dialog), and take it if
/// it is the miner this release expects. `None`: they closed the dialog. The answer is what the
/// mining card shows next.
#[tauri::command(async)]
fn choose_miner(
    webview: Webview,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<minerinstall::MinerFile>, String> {
    only_main(&webview)?;
    let Some(chosen) = app
        .dialog()
        .file()
        .set_title("ltr-miner.exe")
        .add_filter("ltr-miner.exe", &["exe"])
        .blocking_pick_file()
    else {
        return Ok(None);
    };
    let path = chosen.into_path().map_err(|e| e.to_string())?;
    state.sup.accept_miner(path).map(Some)
}

/// The setup screen's "Change…": the folder the person picks in the system's folder dialog, as
/// text for the data directory field (which is checked as typed text is), or `None` when they
/// closed the dialog without picking one.
#[tauri::command(async)]
fn choose_data_folder(webview: Webview, app: AppHandle) -> Result<Option<String>, String> {
    only_main(&webview)?;
    let Some(chosen) = app.dialog().file().blocking_pick_folder() else {
        return Ok(None);
    };
    let path = chosen.into_path().map_err(|e| e.to_string())?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// [`choose_miner`] with the file named: what the dialog's answer goes through, and what the
/// Windows smoke test calls. Whatever file is named, only the one with the expected SHA-256 is taken.
#[tauri::command(async)]
fn accept_miner(
    webview: Webview,
    state: State<'_, AppState>,
    path: String,
) -> Result<minerinstall::MinerFile, String> {
    only_main(&webview)?;
    state.sup.accept_miner(PathBuf::from(path))
}

/// Forget the notice about a `lataris:` link that was not opened.
#[tauri::command]
fn dismiss_link_notice(webview: Webview, state: State<'_, AppState>) -> Result<(), String> {
    only_main(&webview)?;
    state.sup.set_link_problem(None);
    Ok(())
}

/// A link the screen may ask the app to open (see [`links`]): the screen names it, the app makes
/// the address.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum LinkRequest {
    Faq,
    Discussions,
    Download,
    ReportBug,
    Faucet,
    ExplorerAddress,
    ExplorerTx { txid: String },
    ExplorerBlock { hash: String },
    MinerDownload,
}

/// A receive address of the running wallet.
fn receive_address(state: &AppState) -> Result<String, String> {
    state
        .sup
        .wallet_call("getreceiveaddress", json!([]))?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "the wallet gave no address".to_owned())
}

/// Open one of the app's fixed links in the browser.
#[tauri::command(async)]
fn open_link(
    webview: Webview,
    state: State<'_, AppState>,
    link: LinkRequest,
) -> Result<(), String> {
    only_main(&webview)?;
    let network = state.sup.status().settings.map(|s| s.network);
    let link = match link {
        LinkRequest::Faq => links::Link::Faq,
        LinkRequest::Discussions => links::Link::Discussions,
        LinkRequest::Download => links::Link::Download,
        LinkRequest::ReportBug => links::Link::ReportBug,
        LinkRequest::Faucet => links::Link::Faucet {
            address: receive_address(&state)?,
        },
        LinkRequest::ExplorerAddress => links::Link::ExplorerAddress {
            address: receive_address(&state)?,
        },
        LinkRequest::ExplorerTx { txid } => links::Link::ExplorerTx { txid },
        LinkRequest::ExplorerBlock { hash } => links::Link::ExplorerBlock { hash },
        LinkRequest::MinerDownload => links::Link::MinerDownload,
    };
    let url = links::url(&link, &links::Facts::here(network), network)?;
    open::url(&url)
}

/// The diagnostics text for the app as it is now.
fn diagnostics_text(state: &AppState) -> String {
    let status = state.sup.status();
    let prefs = lock(&state.prefs).clone();
    let phase = serde_json::to_value(status.phase)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    let log_tail = state
        .sup
        .logs()
        .after(0, diagnostics::LOG_LINES)
        .iter()
        .map(|l| applog::format_line(l).trim_end().to_owned())
        .collect();
    diagnostics::build(&diagnostics::Report {
        app_version: env!("CARGO_PKG_VERSION"),
        os: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        node_version: status.versions.node.clone(),
        wallet_version: status.versions.wallet.clone(),
        settings: status.settings.as_ref(),
        prefs: &prefs,
        update_keys: update::keys_built_in(),
        phase,
        chain: status.chain.as_ref(),
        log_tail,
        home: &state.home,
        now: now_secs(),
    })
}

/// Save the diagnostics where the person chooses. `None`: they closed the dialog.
#[tauri::command(async)]
fn save_diagnostics(
    webview: Webview,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    only_main(&webview)?;
    let text = diagnostics_text(&state);
    let words = lock(&state.native).clone();
    let Some(chosen) = app
        .dialog()
        .file()
        .set_title(&words.dialog_save_diagnostics)
        .set_file_name("lataris-diagnostics.txt")
        .add_filter(&words.dialog_text_files, &["txt"])
        .blocking_save_file()
    else {
        return Ok(None);
    };
    let path = chosen.into_path().map_err(|e| e.to_string())?;
    diagnostics::save(&path, &text).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(Some(path.display().to_string()))
}

/// The way the update check goes out, from what [`config::load`] read: through Tor when the settings
/// say so (`Some`), directly when they do not. Before the first settings are saved, and when they
/// cannot be read, nobody has said whether to use Tor: then the check does not go out at all.
fn update_route(
    settings: Result<Option<Settings>, String>,
) -> Result<Option<SocketAddr>, update::UpdateError> {
    match settings {
        Ok(Some(s)) => Ok(s.tor.map(|t| t.socks)),
        Ok(None) => Err(update::UpdateError::NotAsked(
            "save the settings first, which say whether to use Tor".to_owned(),
        )),
        Err(e) => Err(update::UpdateError::NotAsked(format!(
            "the settings, which say whether to use Tor, cannot be read: {e}"
        ))),
    }
}

/// Ask for the update now, and keep the answer.
fn run_update_check(app: &AppHandle) -> UpdateView {
    let state = app.state::<AppState>();
    {
        let mut u = lock(&state.update);
        if u.checking {
            drop(u);
            return update_view(&state, &lock(&state.prefs).clone());
        }
        u.checking = true;
    }
    let now = now_secs();
    let logs = state.sup.logs();
    // Read again before each request: Tor may be turned on while a check runs.
    let route = || update_route(config::load(&state.settings_path));
    let result = update::check(now, &state.update_store, &route, &mut |line| {
        logs.push(process::Source::App, line);
    });
    {
        let mut u = lock(&state.update);
        u.checking = false;
        u.schedule.attempted_at = Some(now);
        match result {
            Ok(found) => {
                u.schedule.checked_at = Some(now);
                u.available = found;
                u.error = None;
            }
            Err(e) => {
                // The reason is in the app's own words (`update::UpdateError`): nothing the server
                // sent is in it.
                logs.push(process::Source::App, &format!("update check: {e}"));
                u.error = Some(e.to_string());
            }
        }
        let mut ui = lock(&state.ui_state);
        ui.update_checked_at = u.schedule.checked_at;
        ui.update_attempted_at = u.schedule.attempted_at;
        ui.update_available = u.available.map(|n| n.version().to_string());
        ui.update_corrected_date = match u.available {
            Some(update::Notice::Corrected(_, date)) => Some(date),
            _ => None,
        };
        let _ = config::save_ui_state(&state.ui_state_path, &ui);
    }
    update_view(&state, &lock(&state.prefs).clone())
}

/// Ask whether a newer version exists, now (the About box's button).
#[tauri::command(async)]
fn check_updates_now(webview: Webview, app: AppHandle) -> Result<UpdateView, String> {
    only_main(&webview)?;
    if !update::keys_built_in() {
        return Err("this build has no release keys, so it cannot check".to_owned());
    }
    Ok(run_update_check(&app))
}

/// Once a day, when the person has not turned it off.
fn spawn_update_scheduler(app: AppHandle) {
    let _ = thread::Builder::new()
        .name("updates".into())
        .spawn(move || {
            loop {
                thread::sleep(Duration::from_secs(60));
                let Some(state) = app.try_state::<AppState>() else {
                    continue;
                };
                if state.done.load(Ordering::SeqCst) {
                    return;
                }
                let on = lock(&state.prefs).update_check_on(update::keys_built_in());
                let due = lock(&state.update).schedule.due(now_secs());
                // Not before the first set-up is saved: it says whether to use Tor.
                let set_up = state.settings_path.exists();
                if on && due && set_up {
                    run_update_check(&app);
                }
            }
        });
}

/// A `lataris:` link from the system: check it, then open the wallet at its page (or say why not).
fn handle_link(app: &AppHandle, raw: &str) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let network = state
        .sup
        .status()
        .settings
        .map_or(Network::Devnet, |s| s.network);
    match deeplink::parse(raw, network) {
        Ok(link) => {
            state.sup.set_link_problem(None);
            state.sup.open_link(link.path);
        }
        Err(problem) => {
            state.sup.logs().push(
                process::Source::App,
                &format!("a payment link was refused: {problem:?}"),
            );
            state.sup.set_link_problem(Some(problem));
            // The notice is on the app's own screen: bring it forward.
            tray::show_main(app);
        }
    }
}

/// Whether the tray icon can be seen now.
fn set_tray_seen(app: &AppHandle, seen: bool) {
    if let Some(state) = app.try_state::<AppState>() {
        state.tray.store(seen, Ordering::SeqCst);
    }
}

/// The tray's "Open the wallet".
fn open_wallet_from_tray(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.sup.open_wallet(false);
    }
}

#[tauri::command]
fn quit(webview: Webview, app: AppHandle) -> Result<(), String> {
    only_main(&webview)?;
    begin_quit(&app);
    Ok(())
}

/// How long the process may outlive its own exit request before it is ended directly. The children
/// are stopped by then, or (the job object, the parent-death signal) end with the process.
const EXIT_GRACE: Duration = Duration::from_secs(5);

/// Stop the children in order on a thread of its own, then exit. The windows go at once, so the
/// person sees the app close while the children stop; if the exit request does not end the process
/// (the event loop cannot be reached, as when another program closed its helper windows), the
/// process ends itself [`EXIT_GRACE`] later.
fn begin_quit(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.quitting.swap(true, Ordering::SeqCst) {
        return;
    }
    state
        .sup
        .logs()
        .push(process::Source::App, "quitting: stopping the programs");
    for window in app.webview_windows().values() {
        let _ = window.hide();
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
        state
            .sup
            .logs()
            .push(process::Source::App, "the programs are stopped: exiting");
        app.exit(0);
        thread::sleep(EXIT_GRACE);
        // Only reached when the exit request did nothing.
        app.cleanup_before_exit();
        std::process::exit(0);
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
    /// The wallet window's file saves (one at a time, across the window's reopenings).
    saves: Arc<Saves>,
}

/// Push `line` to the app's log, once the app's state exists.
fn log_line(app: &AppHandle, line: &str) {
    if let Some(state) = app.try_state::<AppState>() {
        state.sup.logs().push(process::Source::App, line);
    }
}

/// The wallet window's downloads ([`saves`]): a file the page made itself is staged, then saved where
/// the person chooses; anything else is refused (`false` cancels a requested download).
fn wallet_download(
    saves: &Arc<Saves>,
    webview: &Webview,
    event: DownloadEvent<'_>,
    port: u16,
) -> bool {
    let app = webview.app_handle();
    match event {
        DownloadEvent::Requested { url, destination } => {
            match saves.request(webview.label(), &url, port, destination, Instant::now()) {
                Ok(staged) => {
                    *destination = staged;
                    true
                }
                Err(why) => {
                    log_line(
                        app,
                        &format!("a file of the wallet page was not saved: {why}"),
                    );
                    tell_page(app, saves, &url, saves::Outcome::Failed);
                    false
                }
            }
        }
        DownloadEvent::Finished { url, success, .. } => {
            let chooser = SaveDialog { app: app.clone() };
            let reporter = app.clone();
            let (told, data) = (Arc::clone(saves), url.clone());
            let report: saves::Report = Box::new(move |saved, turn| {
                tell_page(&reporter, &told, &data, saved.outcome());
                match saved {
                    Saved::At(_) => log_line(&reporter, "a file of the wallet page was saved"),
                    Saved::Cancelled => {}
                    Saved::Failed(why) => {
                        log_line(
                            &reporter,
                            &format!("a file of the wallet page was not saved: {why}"),
                        );
                        say_not_saved(&reporter, turn);
                    }
                }
            });
            if !saves.finished(&url, success, &chooser, report) {
                tell_page(app, saves, &url, saves::Outcome::Failed);
            }
            true
        }
        _ => false,
    }
}

/// Tell the wallet page what became of the file it made as `url`, unless that file is still on its way (a
/// second request for the same data was refused meanwhile). A page that is gone is not told.
fn tell_page(app: &AppHandle, saves: &Saves, url: &Url, outcome: saves::Outcome) {
    if saves.downloading(url) {
        return;
    }
    if let Some(w) = app.get_webview_window(WALLET)
        && let Err(e) = w.eval(saves::page_event(url, outcome))
    {
        log_line(
            app,
            &format!("cannot tell the wallet page about its file: {e}"),
        );
    }
}

/// Tell the person that the file was not saved: they may be counting on it as a backup. `turn` ends when
/// they close the message, so no other dialog opens meanwhile.
fn say_not_saved(app: &AppHandle, turn: saves::Turn) {
    let text = app
        .try_state::<AppState>()
        .map_or_else(NativeText::default, |s| lock(&s.native).clone());
    let mut dialog = app
        .dialog()
        .message(text.file_not_saved)
        .title(text.notify_title)
        .kind(MessageDialogKind::Error);
    if let Some(w) = app.get_webview_window(WALLET) {
        dialog = dialog.parent(&w);
    }
    dialog.show(move |_| drop(turn));
}

/// The system's "Save as" dialog for a file of the wallet page, over the wallet window, starting in
/// Downloads (or Documents).
struct SaveDialog {
    app: AppHandle,
}

impl saves::Chooser for SaveDialog {
    fn choose(&self, name: &str, ext: &'static str, done: Box<dyn FnOnce(Option<PathBuf>) + Send>) {
        let start = self
            .app
            .path()
            .download_dir()
            .or_else(|_| self.app.path().document_dir())
            .ok();
        let mut dialog = self
            .app
            .dialog()
            .file()
            .set_file_name(name)
            .add_filter(ext.to_ascii_uppercase(), &[ext]);
        if let Some(dir) = start {
            dialog = dialog.set_directory(dir);
        }
        if let Some(w) = self.app.get_webview_window(WALLET) {
            dialog = dialog.set_parent(&w);
        }
        dialog.save_file(move |chosen| done(chosen.and_then(|p| p.into_path().ok())));
    }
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
        let title = self.app.try_state::<AppState>().map_or_else(
            || NativeText::default().wallet_window,
            |s| lock(&s.native).wallet_window.clone(),
        );
        let saves = Arc::clone(&self.saves);
        let built = WebviewWindowBuilder::new(&self.app, WALLET, WebviewUrl::External(parsed))
            .title(title)
            .inner_size(1_120.0, 820.0)
            .min_inner_size(400.0, 500.0)
            // Nothing of the wallet page (its session cookie included) is kept on disk.
            .incognito(true)
            .on_navigation(move |u| is_wallet_url(u, port))
            .on_new_window(|_, _| NewWindowResponse::Deny)
            // Only a file the page made itself, saved where the person chooses (`saves`).
            .on_download(move |webview, event| wallet_download(&saves, &webview, event, port))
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

    fn wallet_page(&self) -> Option<String> {
        let url = self.app.get_webview_window(WALLET)?.url().ok()?;
        Some(url.path().to_owned())
    }

    fn ask_to_replace_send(&self, path: String) {
        let Some(state) = self.app.try_state::<AppState>() else {
            return;
        };
        let text = lock(&state.native).clone();
        let app = self.app.clone();
        let mut dialog = self
            .app
            .dialog()
            .message(text.link_replace_send)
            .title(text.notify_title)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                text.link_open,
                text.link_keep,
            ));
        if let Some(w) = self.app.get_webview_window(WALLET) {
            dialog = dialog.parent(&w);
        }
        dialog.show(move |open| {
            if let Some(state) = app.try_state::<AppState>() {
                if open {
                    state.sup.open_link_confirmed(path);
                } else {
                    state.sup.logs().push(
                        process::Source::App,
                        "the payment link was not opened: the payment being written was kept",
                    );
                }
            }
        });
    }

    fn payment(&self, event: &payments::Event) {
        let Some(state) = self.app.try_state::<AppState>() else {
            return;
        };
        if !lock(&state.prefs).payment_notifications {
            return;
        }
        let (title, body) = lock(&state.native).notification(event);
        let shown = self
            .app
            .notification()
            .builder()
            .title(title)
            .body(body)
            .show();
        if let Err(e) = shown {
            state.sup.logs().push(
                process::Source::App,
                &format!("cannot show a notification: {e}"),
            );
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

/// The saved preferences, put right for a new run ([`Preferences::at_launch`]). A login entry that is
/// there is written again: the app may have been moved since.
fn preferences_at_launch(app: &AppHandle, path: &Path) -> Preferences {
    let saved = prefs::load(path);
    let at_login = app
        .autolaunch()
        .is_enabled()
        .unwrap_or(saved.start_at_login);
    let now = saved.at_launch(at_login);
    if now != saved {
        // Best effort: the next start does the same again.
        let _ = prefs::save(path, &now);
    }
    if now.start_at_login {
        let _ = app.autolaunch().enable();
    }
    now
}

#[allow(
    clippy::too_many_lines,
    reason = "one start-up sequence, read top to bottom"
)]
fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    let home = app.path().home_dir()?;
    let config_dir = app.path().app_config_dir()?;
    let settings_path = config_dir.join(config::SETTINGS_FILE);
    let ui_state_path = config_dir.join(config::UI_STATE_FILE);
    let prefs_path = config_dir.join(prefs::PREFS_FILE);
    let update_store = config_dir.join(update::SIGNERS_FILE);
    let ui_state = config::load_ui_state(&ui_state_path);
    // The wallet page's files wait here (private, emptied at each start and at exit) until the person
    // chooses where they go.
    let saves = Arc::new(Saves::new(
        app.path()
            .app_cache_dir()
            .unwrap_or_else(|_| config_dir.clone())
            .join("wallet-saves"),
    ));
    app.manage(Arc::clone(&saves));
    let prefs = preferences_at_launch(&handle, &prefs_path);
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
    // The tray icon first: whether it exists decides whether the window may start hidden. Without one
    // (no tray library on this system, or no tray) the app runs on: its window's close button quits it.
    let native = NativeText::for_system();
    let no_tray = tray::create(&handle, &native).err();
    let args: Vec<String> = std::env::args().collect();
    // Made is not yet seen: on Linux a desktop may have nothing that shows tray icons.
    let tray_made = no_tray.is_none();
    let tray_exists = tray_made && tray::shown_by_now(tray::starts_hidden(&args, true));
    let hidden = tray::starts_hidden(&args, tray_exists);
    WebviewWindowBuilder::new(app, MAIN, WebviewUrl::App("index.html".into()))
        .title("Lataris")
        .inner_size(1_000.0, 760.0)
        .min_inner_size(560.0, 480.0)
        .visible(!hidden)
        .on_navigation(move |u| is_app_url(u, dev_url.as_ref()))
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_download(|_, _| false)
        .build()?;
    let defaults = Settings::defaults(&home);
    let log_dir = config::default_datadir(&home).join("logs");
    let mut env = Env::new(search);
    env.log_dir = Some(log_dir.clone());
    env.in_tray = hidden;
    env.resume_mining = prefs.resume_mining().map(|n| (n, prefs.mine_percent));
    let sup = Supervisor::launch(
        env,
        Box::new(TauriUi {
            app: handle.clone(),
            saves,
        }),
        settings,
        problem,
        &defaults,
    );
    if let Some(why) = &no_tray {
        sup.logs()
            .push(process::Source::App, &tray::missing_note(why));
    }
    let schedule = Schedule {
        checked_at: ui_state.update_checked_at,
        attempted_at: ui_state.update_attempted_at,
    };
    // A version found earlier counts only while it is still newer than this one, or, for a corrected
    // build, while its date is still later than this build's.
    let available = ui_state
        .update_available
        .as_deref()
        .and_then(|v| v.parse::<update::Version>().ok())
        .and_then(|v| {
            let date = ui_state.update_corrected_date.unwrap_or(0);
            update::notice(update::current(), update::build_epoch(), v, date)
        });
    app.manage(AppState {
        sup,
        packaged,
        settings_path,
        ui_state_path,
        ui_state: Mutex::new(ui_state),
        prefs_path,
        prefs_change: Mutex::new(()),
        prefs: Mutex::new(prefs),
        native: Mutex::new(native),
        tray: AtomicBool::new(tray_exists),
        update: Mutex::new(UpdateInfo {
            schedule,
            available,
            ..UpdateInfo::default()
        }),
        update_store,
        log_dir,
        started_ms: now_secs().saturating_mul(1_000),
        home,
        quitting: AtomicBool::new(false),
        done: AtomicBool::new(false),
    });
    // The link the app was started with, and the links the system hands it later (macOS).
    if let Some(link) = deeplink::from_args(&args) {
        handle_link(&handle, link);
    }
    let for_links = handle.clone();
    app.deep_link().on_open_url(move |event| {
        for url in event.urls() {
            handle_link(&for_links, url.as_str());
        }
    });
    if tray_made {
        tray::watch(&handle);
    }
    spawn_update_scheduler(handle);
    startup::started();
    Ok(())
}

/// Run the app.
pub fn run() {
    startup::install_hook();
    startup::watch();
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // A second start hands its payment link, if it has one, to this app, and brings it
            // forward either way.
            match deeplink::from_args(&args) {
                Some(link) => handle_link(app, link),
                None => tray::show_main(app),
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![tray::BACKGROUND_ARG]),
        ))
        .invoke_handler(tauri::generate_handler![
            status,
            logs,
            log_history,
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
            set_preferences,
            set_native_text,
            set_mining,
            choose_miner,
            choose_data_folder,
            accept_miner,
            open_link,
            save_diagnostics,
            check_updates_now,
            dismiss_link_notice,
            quit
        ])
        .on_window_event(|window, event| {
            if window.label() == WALLET
                && matches!(event, WindowEvent::Destroyed)
                && let Some(saves) = window.try_state::<Arc<Saves>>()
            {
                saves.window_closed();
            }
            if window.label() == MAIN
                && let WindowEvent::CloseRequested { api, .. } = event
            {
                let app = window.app_handle();
                // Not there before the set-up is done: the window just closes.
                let Some(state) = app.try_state::<AppState>() else {
                    return;
                };
                if !state.done.load(Ordering::SeqCst) {
                    let keep = lock(&state.prefs).keep_running;
                    api.prevent_close();
                    match tray::close_action(keep, state.tray.load(Ordering::SeqCst)) {
                        // The programs keep running; the tray icon brings the window back.
                        tray::CloseAction::Hide => {
                            let _ = window.hide();
                        }
                        // Closing the app's window quits the app: stop the children first.
                        tray::CloseAction::Quit => begin_quit(app),
                    }
                }
            }
        })
        .setup(setup);
    let app = match builder.build(tauri::generate_context!()) {
        Ok(a) => a,
        Err(e) => startup::failed(&e.to_string()),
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
            // No file of the wallet page (a key file, a payment) is left waiting in the app's folder.
            if let Some(saves) = app.try_state::<Arc<Saves>>() {
                saves.close();
            }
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

    #[test]
    fn the_screens_swap_servers_are_the_users_choice_and_none_means_the_defaults() {
        let home = Path::new("/home/ada");
        // No choice: the settings leave the servers unset, so the network's defaults apply.
        let unset = settings_from_choice(choice(Mode::Local, None), None, home, true);
        assert_eq!(unset.swap_esplora, None);
        assert_eq!(
            unset.swap_servers(),
            config::default_swap_esplora(Network::Devnet)
        );
        // A list from the screen is saved as it is (trimmed), and wins over the defaults.
        let mut c = choice(Mode::Local, None);
        c.swap_esplora = Some(vec![
            " https://a.example ".into(),
            String::new(),
            "https://b.example".into(),
        ]);
        let own = settings_from_choice(c, Some(unset.clone()), home, true);
        assert_eq!(
            own.swap_servers(),
            ["https://a.example", "https://b.example"]
        );
        // An empty list is a choice too (swaps off).
        let mut c = choice(Mode::Local, None);
        c.swap_esplora = Some(Vec::new());
        assert!(
            settings_from_choice(c, None, home, true)
                .swap_servers()
                .is_empty()
        );
        // "Restore defaults" sends none again: the saved list goes.
        let restored = settings_from_choice(choice(Mode::Local, None), Some(own), home, true);
        assert_eq!(restored.swap_esplora, None);
        // Regtest's default is no server.
        let mut other = choice(Mode::Local, None);
        other.network = Network::Regtest;
        assert!(
            settings_from_choice(other, None, home, true)
                .swap_servers()
                .is_empty()
        );
    }

    #[test]
    fn the_choice_reads_swap_servers_from_json() {
        let c: Choice = serde_json::from_str(
            r#"{"network":"devnet","datadir":"/d","prune_mib":0,"swap_esplora":null}"#,
        )
        .unwrap();
        assert_eq!(c.swap_esplora, None);
        let c: Choice = serde_json::from_str(
            r#"{"network":"devnet","datadir":"/d","prune_mib":0,"swap_esplora":["https://a.example"]}"#,
        )
        .unwrap();
        assert_eq!(c.swap_esplora, Some(vec!["https://a.example".to_owned()]));
    }

    fn choice(mode: Mode, remote: Option<RemoteChoice>) -> Choice {
        Choice {
            network: Network::Devnet,
            datadir: "~/ltr".into(),
            prune_mib: 0,
            peers: vec![" 127.0.0.1:47433 ".into(), String::new()],
            mode,
            watch_only: false,
            accept_incoming: false,
            swap_esplora: None,
            swap_eth_rpc: None,
            tor: None,
            remote,
        }
    }

    #[test]
    fn the_screen_turns_tor_on_and_off_and_keeps_what_the_file_says_besides() {
        let home = Path::new("/home/u");
        let tor: SocketAddr = "127.0.0.1:9150".parse().unwrap();
        let off = settings_from_choice(choice(Mode::Local, None), None, home, true);
        assert_eq!(off.tor, None);
        let mut c = choice(Mode::Local, None);
        c.tor = Some(tor);
        let on = settings_from_choice(c, Some(off), home, true);
        let plain = TorSettings {
            socks: tor,
            only: false,
            control: None,
        };
        assert_eq!(on.tor, Some(plain.clone()));
        // An onion service's control port, written into the file, stays while Tor is on.
        let mut by_hand = on;
        by_hand.tor = Some(TorSettings {
            control: Some("127.0.0.1:9151".parse().unwrap()),
            ..plain.clone()
        });
        let mut c = choice(Mode::Local, None);
        c.tor = Some(tor);
        let again = settings_from_choice(c, Some(by_hand.clone()), home, true);
        assert_eq!(again.tor, by_hand.tor);
        let off = settings_from_choice(choice(Mode::Local, None), Some(by_hand), home, true);
        assert_eq!(off.tor, None);
        // What the screen sends, and what it may not.
        let json = |tor: &str| {
            serde_json::from_str::<Choice>(&format!(
                r#"{{"network":"devnet","datadir":"/d","prune_mib":0,"tor":{tor}}}"#
            ))
        };
        assert_eq!(json(r#""127.0.0.1:9150""#).unwrap().tor, Some(tor));
        assert_eq!(json("null").unwrap().tor, None);
        assert!(json(r#""localhost:9150""#).is_err(), "a name");
    }

    #[test]
    fn the_update_check_goes_the_way_the_settings_say() {
        let mut s = Settings::defaults(Path::new("/home/u"));
        // Before the first settings are saved nobody has said whether to use Tor: no request.
        assert!(matches!(
            update_route(Ok(None)),
            Err(update::UpdateError::NotAsked(_))
        ));
        assert_eq!(update_route(Ok(Some(s.clone()))), Ok(None));
        let socks = config::default_tor_socks();
        s.tor = Some(TorSettings {
            socks,
            only: false,
            control: None,
        });
        assert_eq!(update_route(Ok(Some(s))), Ok(Some(socks)));
        // Settings that cannot be read may say Tor: no request goes out.
        assert!(update_route(Err("broken".into())).is_err());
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
        // An absolute path on every platform: the settings refuse a relative data directory, and
        // "/home/u" has no drive letter on Windows.
        let home = Path::new(if cfg!(windows) {
            r"C:\home\u"
        } else {
            "/home/u"
        });
        let s = settings_from_choice(choice(Mode::Local, None), None, home, true);
        assert_eq!(s.datadir, home.join("ltr"));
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
            Some(home.join("node.cookie").as_path())
        );
    }

    #[test]
    fn a_bundle_must_be_a_json_object() {
        assert!(parse_bundle(r#"{"format":"x","keys":[]}"#).is_ok());
        for bad in ["", "[1,2]", "not json", "\"text\""] {
            assert!(parse_bundle(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_phone_s_export_is_its_frames_one_per_line() {
        let frames =
            parse_bundle("  LTRW/1/2/78C05E60/JRQX\r\nLTRW/2/2/78C05E60/KBJU\n\n").unwrap();
        assert_eq!(
            frames,
            json!(["LTRW/1/2/78C05E60/JRQX", "LTRW/2/2/78C05E60/KBJU"])
        );
        // Exactly as the phone shows them (QR alphanumeric, upper case), as the wallet service reads them: a
        // lower-case prefix it would refuse is refused here, before the card says the file is fine.
        assert!(parse_bundle("LTRW/1/2/78C05E60/JRQX\nltrw/2/2/78C05E60/KBJU").is_err());
        // A payment's frames, or frames mixed with anything else, are neither a bundle nor an export.
        for bad in [
            "LTRP/1/1/78C05E60/JRQX",
            "LTRW/1/2/78C05E60/JRQX\nLTRP/2/2/78C05E60/KBJU",
            "LTRW/1/1/78C05E60/JRQX {}",
        ] {
            assert!(parse_bundle(bad).is_err(), "{bad:?}");
        }
    }
}
