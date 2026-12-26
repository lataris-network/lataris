//! The Lataris Android app.
//!
//! The light client and the wallet service run in this process, over the app's private storage,
//! and the web wallet is shown in the webview. There is no HTTP server and no listening port: the
//! page's wallet calls go through the one `api` command into the service's own routes
//! ([`bridge`]). The four `biometric_*` commands are biometric unlock's ([`biometric_unlock`]):
//! the page asks, the app prompts and unlocks, and the password the prompt opens never reaches
//! the page. Swaps run in the service as on the desktop, with the light client's fee rate from
//! the wallet service ([`swaps`]). The app is on main for a new install; Settings switches it to
//! testnet and back ([`network`]), which stops the service and the light client and starts them on
//! the other network; it also shows, read-only, the light client's peers, its scan mode and whether an
//! authenticated seed backs the chain ([`connection`]). In the offline signer mode ([`mode`], chosen on the
//! welcome page) the service runs over no node and the light client, the proof-of-work engine and every network
//! use never start; the phone shows its public keys and signs PSLTs, all by QR code ([`signer`]). docs/ANDROID.md.

pub mod biometric;
pub mod biometric_unlock;
pub mod bridge;
pub mod connection;
pub mod mode;
pub mod network;
// The smoke build is pinned to the test's regtest nodes: it is not also the preview.
#[cfg(all(feature = "smoke", feature = "signer-preview"))]
compile_error!("build with the smoke feature or the signer-preview feature, not both");
pub mod node;
pub mod phone;
pub mod pow;
pub mod screen;
pub mod signer;
pub mod swaps;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use biometric_unlock::{Answer, BiometricUnlock, PromptTexts};
use bridge::{ApiReply, ApiRequest, Bridge};
use ltr_light::Light;
use ltr_primitives::Network;
use mode::Mode;
use phone::PhoneDevice;
use screen::Screen;
use serde::Serialize;
use tauri::Manager;

/// The script that takes WebRTC out of the page and its frames (`src/no_webrtc.js`, which says why and what it does
/// not cover). Lataris Miner includes the same file.
const NO_WEBRTC: &str = include_str!("no_webrtc.js");

/// One start of the wallet service on one network: the bridge to it, or why there is none.
struct Live {
    /// The target the service was started on.
    target: node::Target,
    /// The mode it was started in.
    mode: Mode,
    bridge: Result<Bridge, String>,
    service: Option<Arc<ltr_walletd::service::Service>>,
    /// The light client the service runs on.
    light: Option<Arc<Light>>,
    /// Biometric unlock of the wallet (none when the wallet could not start).
    biometric: Option<Arc<BiometricUnlock>>,
}

impl Live {
    /// Start on `target` in `mode` with `start` ([`starter`]; tests give another), keeping biometric unlock's
    /// file of the target's network.
    fn start(files: &Path, target: &node::Target, mode: Mode, start: &Starter) -> Self {
        match start(files, target, mode) {
            Ok(r) => {
                let bridge = Bridge::new(r.router, r.authorization);
                let bio = Arc::new(BiometricUnlock::new(
                    &biometric::file_for(files, target.network),
                    node::wallet_file(files, target.network),
                ));
                let watcher = Arc::clone(&bio);
                bridge.watch(move |e| watcher.watched(e));
                Self {
                    target: target.clone(),
                    mode,
                    bridge: Ok(bridge),
                    service: Some(r.service),
                    light: r.light,
                    biometric: Some(bio),
                }
            }
            Err(e) => {
                log::error!("the wallet could not start: {e}");
                Self {
                    target: target.clone(),
                    mode,
                    bridge: Err(e),
                    service: None,
                    light: None,
                    biometric: None,
                }
            }
        }
    }

    /// A start that is not running: `why` is what the page is told.
    fn none(target: node::Target, mode: Mode, why: &str) -> Self {
        Self {
            target,
            mode,
            bridge: Err(why.to_owned()),
            service: None,
            light: None,
            biometric: None,
        }
    }

    /// Stop the service's threads and the light client; this start is done.
    fn stop(&self) {
        if let Some(s) = &self.service {
            s.stop();
        }
        if let Some(l) = &self.light {
            l.shutdown();
        }
    }

    /// Biometric unlock and the bridge, or why there are none.
    fn biometric(&self) -> Result<(&BiometricUnlock, &Bridge), String> {
        match (&self.biometric, &self.bridge) {
            (Some(b), Ok(br)) => Ok((b, br)),
            (_, Err(why)) => Err(format!("the wallet could not start: {why}")),
            (None, Ok(_)) => Err("the wallet could not start".into()),
        }
    }

    /// Whether a swap of this wallet is not finished: the light client must go on watching the
    /// network it runs on until it is (a refund waits for its time lock). `Err`: the swaps could not
    /// be listed, which is not "none".
    fn open_swaps(&self) -> Result<bool, String> {
        let Some(service) = &self.service else {
            return Ok(false);
        };
        if service.wallet().is_none() || service.swaps().is_none() {
            return Ok(false);
        }
        let list = ltr_walletd::methods::call(service, "listswaps", &serde_json::json!([]))
            .map_err(|e| e.to_string())?;
        Ok(list
            .as_array()
            .is_some_and(|rows| rows.iter().any(swap_is_open)))
    }
}

/// Whether the swap in `row` (a `listswaps` entry) is not finished: any state but done, refunded, lost and
/// abandoned, or none given.
fn swap_is_open(row: &serde_json::Value) -> bool {
    !matches!(
        row.get("state").and_then(serde_json::Value::as_str),
        Some("done" | "refunded" | "lost" | "abandoned")
    )
}

/// How the service is started on a target in a mode: [`starter`], or another in tests.
pub type Starter =
    Box<dyn Fn(&Path, &node::Target, Mode) -> Result<node::Running, String> + Send + Sync>;

/// The app's own starts: [`node::start`] online, with the proof-of-work engine's memory keeper; and
/// [`node::start_offline`] as the offline signer (the target's network only: it has no peers to reach), which
/// installs no engine.
pub fn starter() -> Starter {
    Box::new(|files, target, mode| match mode {
        Mode::Online => {
            start_pow();
            node::start(files, target)
        }
        Mode::Signer => node::start_offline(files, target.network),
    })
}

/// The proof-of-work engine and its memory keeper, once per process, for the online mode only
/// ([`pow`]): the offline signer checks no header.
fn start_pow() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        if let Err(e) =
            pow::install().and_then(|e| pow::Keeper::start(e).map_err(|e| e.to_string()))
        {
            log::warn!("the RandomX memory keeper did not start: {e}");
        }
    });
}

/// What the app holds: the service running now, and the means to start it on another network.
pub struct App {
    files: PathBuf,
    live: RwLock<Arc<Live>>,
    start: Starter,
    /// One switch at a time.
    switching: Mutex<()>,
}

/// The network the app is on and the ones Settings offers (none when it is pinned to named peers).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NetworkState {
    /// `main` or `devnet` (shown as Testnet).
    pub network: &'static str,
    /// The identifiers Settings offers, main first; empty when the app cannot switch.
    pub choices: Vec<&'static str>,
    /// Why the wallet is not running, if it is not.
    pub error: Option<String>,
}

/// How a request to switch ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchOutcome {
    /// The app runs on the network now.
    Done,
    /// It already was on it.
    Unchanged,
    /// Not a network this app can be switched to (or it cannot switch at all).
    Unavailable,
    /// A swap is not finished: it needs this network's light client until it is.
    SwapsOpen,
    /// The service could not be started on the network (the one it left runs again) or the swaps could not be read.
    Failed,
}

/// The app's mode and the offline signer's bounds, for the page (`window.__LATARIS_SIGNER__.status()`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ModeState {
    /// `online` or `signer`.
    pub mode: &'static str,
    /// The keys of each chain an offline signer recognises, from index 0 ([`node::SIGNER_KEYS`]).
    pub signer_keys: u32,
    /// The most keys of each chain one export carries ([`signer::MAX_PHONE_EXPORT`]).
    pub max_export: u32,
    /// The frame sizes the export offers, in bytes.
    pub frame_sizes: Vec<usize>,
    /// Why the wallet is not running, if it is not.
    pub error: Option<String>,
}

/// How a request to change the mode ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeOutcome {
    /// The app runs in the mode now.
    Done,
    /// It already did.
    Unchanged,
    /// Not confirmed: a change of mode is made only when the request says the person confirmed it.
    NotConfirmed,
    /// With a wallet on the phone the mode changes, either way, only with a password that opens every wallet on it,
    /// checked here by the wallet service (with its wait after wrong passwords): none was given, a wallet did not
    /// accept it, or a wallet on the phone could not be opened to check it.
    PasswordRefused,
    /// A swap is not finished: it needs the light client until it is.
    SwapsOpen,
    /// The mode could not be kept, or the service could not be started in it (the mode it left runs again).
    Failed,
}

/// A mode change's answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ModeAnswer {
    /// How it ended.
    pub outcome: ModeOutcome,
    /// The state now.
    pub state: ModeState,
    /// What failed, in English words for the page to show with its own.
    pub error: Option<String>,
}

/// A switch's answer: how it ended, the state now, and what failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SwitchAnswer {
    /// How it ended.
    pub outcome: SwitchOutcome,
    /// The state now.
    pub state: NetworkState,
    /// What failed, in English words for the page to show with its own.
    pub error: Option<String>,
}

impl App {
    /// Start on `target` in `mode` over `files` with `start` ([`starter`]).
    pub fn new(files: PathBuf, target: &node::Target, mode: Mode, start: Starter) -> Self {
        let live = Live::start(&files, target, mode, &start);
        Self {
            files,
            live: RwLock::new(Arc::new(live)),
            start,
            switching: Mutex::new(()),
        }
    }

    fn live(&self) -> Arc<Live> {
        self.live
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_live(&self, live: Live) {
        *self.live.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(live);
    }

    /// The network now and the choices.
    pub fn state(&self) -> NetworkState {
        let live = self.live();
        NetworkState {
            network: network::id(live.target.network),
            choices: if live.target.selectable() {
                network::CHOICES.iter().map(|n| network::id(*n)).collect()
            } else {
                Vec::new()
            },
            error: live.bridge.as_ref().err().cloned(),
        }
    }

    /// The mode now and the offline signer's bounds.
    pub fn mode_state(&self) -> ModeState {
        let live = self.live();
        ModeState {
            mode: live.mode.id(),
            signer_keys: node::SIGNER_KEYS,
            max_export: signer::MAX_PHONE_EXPORT,
            frame_sizes: signer::FRAME_SIZES.to_vec(),
            error: live.bridge.as_ref().err().cloned(),
        }
    }

    /// The page's wallet call, through the bridge of the service running now ([`bridge`]).
    pub async fn api(&self, request: ApiRequest) -> Result<ApiReply, String> {
        // Calls of walletd's browser allowlist that no screen of the app makes ([`bridge::NOT_IN_THE_APP`]).
        if let Some(refused) = ApiReply::not_in_the_app(&request) {
            return Ok(refused);
        }
        let live = self.live();
        match &live.bridge {
            Ok(b) => Ok(b.call(request).await),
            Err(why) => Err(format!("the wallet could not start: {why}")),
        }
    }

    /// The mode now.
    pub fn mode(&self) -> Mode {
        self.live().mode
    }

    /// The wallet service running now, if one is.
    pub fn service(&self) -> Option<Arc<ltr_walletd::service::Service>> {
        self.live().service.clone()
    }

    /// The light client running now, if one is (none in the offline signer mode).
    pub fn light(&self) -> Option<Arc<Light>> {
        self.live().light.clone()
    }

    /// The offline signer's export ([`signer::export`]): only in that mode.
    pub fn export(&self, r: signer::ExportRequest) -> Result<serde_json::Value, serde_json::Value> {
        let live = self.live();
        match (&live.mode, &live.service) {
            (Mode::Signer, Some(s)) => signer::export(s, r),
            (Mode::Online, _) => Err(serde_json::json!({
                "code": -8, "message": "only an offline signer exports its keys this way", "data": null
            })),
            (Mode::Signer, None) => Err(serde_json::json!({
                "code": -4, "message": "the wallet is not running", "data": null
            })),
        }
    }

    /// Whether `password` opens every wallet on this phone that holds keys (docs/ANDROID.md, "Offline signer"),
    /// decided by the files on disk, not by what the running service holds: `mode.json` is one file for every
    /// network, so a mode left on one network is the mode of the others too. The networks are the ones Settings
    /// offers and the one running. A network whose wallet's secrets file is there is checked by the running service
    /// when it is that network's and holds the wallet; otherwise by a service of its own, started aside as an
    /// offline signer (no network) and stopped again; one that cannot be started refuses. Each check is the wallet
    /// service's unlock, with that network's own wait after wrong passwords. No wallet anywhere needs no password.
    fn check_wallets(&self, from: &Live, password: Option<&str>) -> Result<(), String> {
        let running = from.target.network;
        let mut networks = vec![running];
        networks.extend(network::CHOICES.iter().filter(|n| **n != running));
        for net in networks {
            let on_disk = node::wallet_file(&self.files, net).is_file();
            let checked = match &from.service {
                Some(service) if net == running => {
                    if service.wallet().is_some() {
                        signer::check_password(service, password)
                    } else if on_disk {
                        Err("its wallet is on this phone but not open".to_owned())
                    } else {
                        Ok(())
                    }
                }
                _ if !on_disk => Ok(()),
                _ if net == running => self.check_aside(net, password),
                _ => self.check_aside(net, password).map_err(|why| {
                    format!(
                        "{why}; or go back to {} and change the mode there",
                        net.name()
                    )
                }),
            };
            checked.map_err(|why| format!("the wallet on {}: {why}", net.name()))?;
        }
        Ok(())
    }

    /// [`check_wallets`](Self::check_wallets) for `network`'s wallet, by a service started aside as an offline
    /// signer, stopped again before this returns.
    fn check_aside(&self, network: Network, password: Option<&str>) -> Result<(), String> {
        let aside = (self.start)(&self.files, &node::Target::on(network), Mode::Signer)
            .map_err(|e| format!("it could not be opened to check the password ({e})"))?;
        let checked = if aside.service.wallet().is_some() {
            signer::check_password(&aside.service, password)
        } else {
            Err("its wallet is on this phone but not open".to_owned())
        };
        aside.stop();
        let gone = node::going(&aside.service);
        drop(aside);
        if !node::wait_gone(&gone, node::GONE_WITHIN) {
            log::warn!("the wallet service opened to check a password did not stop in time");
        }
        checked
    }

    /// Change the mode to `to`, only when `confirmed` (the page asked the person and they agreed): keep it, stop
    /// the service (and the light client), start it again in `to` on the same network and wallet folder. Never
    /// on its own: nothing else changes the mode. An offline signer goes online only with `password`, which must
    /// open every wallet on the phone, on whichever network ([`check_wallets`](Self::check_wallets)): a script in
    /// the page cannot take the keys online with a confirmation alone, nor by switching to a network without a
    /// wallet (or making one there) first. The same password is asked to enter the mode, so no one enters a mode
    /// they cannot leave; with no wallet on the phone neither way asks for one. Refused while a swap is not finished. If `to` cannot be started,
    /// the mode it left is kept and started again.
    pub fn choose_mode(&self, to: Mode, confirmed: bool, password: Option<&str>) -> ModeAnswer {
        let _one_at_a_time = self
            .switching
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let from = self.live();
        let answer = |outcome, error: Option<String>| ModeAnswer {
            outcome,
            state: self.mode_state(),
            error,
        };
        if from.mode == to {
            return answer(ModeOutcome::Unchanged, None);
        }
        if to == Mode::Signer && !mode::offered() {
            return answer(
                ModeOutcome::NotConfirmed,
                Some("this build does not offer the offline signer".into()),
            );
        }
        if !confirmed {
            return answer(ModeOutcome::NotConfirmed, None);
        }
        // Both ways: online to signer too, so a person proves they know the password the signer needs to leave
        // (biometric unlock does not open it there) before entering a mode that shows no balance.
        if let Err(why) = self.check_wallets(&from, password) {
            return answer(ModeOutcome::PasswordRefused, Some(why));
        }
        match from.open_swaps() {
            Ok(false) => {}
            Ok(true) => return answer(ModeOutcome::SwapsOpen, None),
            Err(e) => return answer(ModeOutcome::Failed, Some(format!("the swaps: {e}"))),
        }
        if let Err(e) = mode::save(&self.files, to) {
            return answer(
                ModeOutcome::Failed,
                Some(format!("the mode could not be kept: {e}")),
            );
        }
        log::info!("the app's mode: {} to {}", from.mode.id(), to.id());
        let target = from.target.clone();
        let left = from.mode;
        let gone = from.service.as_ref().map(node::going);
        from.stop();
        self.set_live(Live::none(target.clone(), left, "changing mode"));
        drop(from);
        if let Some(g) = &gone
            && !node::wait_gone(g, node::GONE_WITHIN)
        {
            log::warn!("the wallet service did not stop in time");
        }
        let live = Live::start(&self.files, &target, to, &self.start);
        if let Err(e) = &live.bridge {
            let error = format!("the wallet could not start in this mode: {e}");
            if let Err(e) = mode::save(&self.files, left) {
                log::error!("the mode could not be put back: {e}");
            }
            self.set_live(Live::start(&self.files, &target, left, &self.start));
            return answer(ModeOutcome::Failed, Some(error));
        }
        self.set_live(live);
        answer(ModeOutcome::Done, None)
    }

    /// The light client's connection now: its peers, its scan mode, whether an authenticated seed backs the
    /// chain ([`connection`]).
    pub fn connection(&self) -> connection::Connection {
        let live = self.live();
        let pinned = connection::servers(&ltr_light::pins::pinned_seeds(live.target.network));
        match (&live.light, &live.bridge) {
            (Some(light), _) => {
                let wallet = live.service.as_ref().and_then(|s| s.wallet());
                let tip =
                    wallet.and_then(|w| w.lock().unwrap_or_else(PoisonError::into_inner).tip());
                connection::read(light, tip)
            }
            (None, Err(why)) => connection::none(why, pinned),
            (None, Ok(_)) if live.mode == Mode::Signer => connection::none(
                "this app is an offline signer: it does not connect to the network",
                0,
            ),
            (None, Ok(_)) => connection::none("the wallet is not running", pinned),
        }
    }

    /// Stop the service (the app is closing).
    pub fn stop(&self) {
        self.live().stop();
    }

    /// Switch to `to`: keep the choice, stop the service and its light client, start them on `to`.
    /// Refused while a swap is not finished. If `to` cannot be started, the network it left is
    /// started again and the choice put back.
    pub fn choose(&self, to: Network) -> SwitchAnswer {
        let _one_at_a_time = self
            .switching
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let from = self.live();
        let answer = |outcome, error: Option<String>| SwitchAnswer {
            outcome,
            state: self.state(),
            error,
        };
        if !network::CHOICES.contains(&to) || !from.target.selectable() {
            return answer(SwitchOutcome::Unavailable, None);
        }
        if from.target.network == to {
            return answer(SwitchOutcome::Unchanged, None);
        }
        match from.open_swaps() {
            Ok(false) => {}
            Ok(true) => return answer(SwitchOutcome::SwapsOpen, None),
            Err(e) => return answer(SwitchOutcome::Failed, Some(format!("the swaps: {e}"))),
        }
        if let Err(e) = network::save(&self.files, to) {
            return answer(
                SwitchOutcome::Failed,
                Some(format!("the choice could not be kept: {e}")),
            );
        }
        log::info!(
            "switching from {} to {}",
            network::id(from.target.network),
            network::id(to)
        );
        // The service and its light client stop, and the old start is let go of: the wallet folder stays
        // locked until the service is dropped, so the next start (on `to`, or back on this network if `to`
        // fails) waits for that.
        let from_target = from.target.clone();
        let mode = from.mode;
        let gone = from.service.as_ref().map(node::going);
        from.stop();
        self.set_live(Live::none(from_target.clone(), mode, "switching networks"));
        drop(from);
        if let Some(g) = &gone
            && !node::wait_gone(g, node::GONE_WITHIN)
        {
            log::warn!("the wallet service did not stop in time");
        }
        // The old network's proof-of-work key is no longer pinned: give its cache back before the new one
        // builds its own.
        pow::release_all();
        let live = Live::start(&self.files, &node::Target::on(to), mode, &self.start);
        if let Err(e) = &live.bridge {
            let error = format!("the wallet could not start on {}: {e}", network::id(to));
            // Back to the network it left.
            if let Err(e) = network::save(&self.files, from_target.network) {
                log::error!("the choice could not be put back: {e}");
            }
            self.set_live(Live::start(&self.files, &from_target, mode, &self.start));
            return answer(SwitchOutcome::Failed, Some(error));
        }
        self.set_live(live);
        answer(SwitchOutcome::Done, None)
    }
}

/// Whether the window never carries `FLAG_SECURE`: only in the emulator smoke build, by its Cargo feature
/// (security review C, L5). Elsewhere `MainActivity` sets it at start and `ScreenPlugin` keeps it while a
/// secret is on screen ([`screen`]).
pub const fn allows_screenshots() -> bool {
    cfg!(feature = "smoke")
}

/// [`allows_screenshots`] for `MainActivity` (`NativeBuild.allowsScreenshots`, a JNI static method:
/// `JNIEnv*` and `jclass` in, `jboolean` out).
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_lataris_wallet_NativeBuild_allowsScreenshots(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> u8 {
    u8::from(allows_screenshots())
}

/// `MainActivity.onResume` (`visible` 1) and `onPause` (0), for the RandomX caches ([`pow::on_screen`]):
/// `NativeBuild.onScreen`, a JNI static method (`JNIEnv*`, `jclass`, `jboolean` in).
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_lataris_wallet_NativeBuild_onScreen(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    visible: u8,
) {
    pow::on_screen(visible != 0);
}

/// The page's wallet call (`fetch("/api/...")`, replaced by `shim.js`).
#[tauri::command]
async fn api(app: tauri::State<'_, Arc<App>>, request: ApiRequest) -> Result<ApiReply, String> {
    app.api(request).await
}

/// The network the app is on and the ones Settings offers (`window.__LATARIS_NETWORK__.status()`).
#[tauri::command]
fn network_status(app: tauri::State<'_, Arc<App>>) -> NetworkState {
    app.state()
}

/// The light client's peers, scan mode and verification state (`window.__LATARIS_NETWORK__.connection()`), for
/// Settings' read-only "Connection" section.
#[tauri::command]
fn network_connection(app: tauri::State<'_, Arc<App>>) -> connection::Connection {
    app.connection()
}

/// Switch to `network` (`main` or `devnet`; `window.__LATARIS_NETWORK__.choose`). It stops the wallet
/// service and the light client and starts them on the other network, so it takes a moment; the page
/// reloads after `done`.
#[tauri::command]
async fn network_choose(
    app: tauri::State<'_, Arc<App>>,
    network: String,
) -> Result<SwitchAnswer, String> {
    let app = Arc::clone(&app);
    let to = network::parse(&network).ok_or_else(|| "not a network".to_owned())?;
    tauri::async_runtime::spawn_blocking(move || app.choose(to))
        .await
        .map_err(|e| e.to_string())
}

/// The app's mode (`window.__LATARIS_SIGNER__.status()`, `shim.js`).
#[tauri::command]
fn signer_status(app: tauri::State<'_, Arc<App>>) -> ModeState {
    app.mode_state()
}

/// Change the mode to `mode` (`online` or `signer`; `window.__LATARIS_SIGNER__.choose`), only with `confirmed`:
/// the page asks first and says what the change means; with a wallet on the phone either way also needs the
/// `password` that opens every wallet on it. It restarts the wallet service; the page reloads after `done`.
#[tauri::command]
async fn signer_choose(
    app: tauri::State<'_, Arc<App>>,
    mode: String,
    confirmed: bool,
    password: Option<String>,
) -> Result<ModeAnswer, String> {
    let app = Arc::clone(&app);
    let to = Mode::parse(&mode).ok_or_else(|| "not a mode".to_owned())?;
    let password = password.map(zeroize::Zeroizing::new);
    tauri::async_runtime::spawn_blocking(move || {
        app.choose_mode(to, confirmed, password.as_deref().map(String::as_str))
    })
    .await
    .map_err(|e| e.to_string())
}

/// The offline signer's public keys as the frames of a watch-only export (`window.__LATARIS_SIGNER__.export`).
#[tauri::command]
async fn signer_export(
    app: tauri::State<'_, Arc<App>>,
    request: signer::ExportRequest,
) -> Result<serde_json::Value, serde_json::Value> {
    let app = Arc::clone(&app);
    tauri::async_runtime::spawn_blocking(move || app.export(request))
        .await
        .map_err(|e| serde_json::json!({ "code": -1, "message": e.to_string(), "data": null }))?
}

/// Biometric unlock's state (`window.__LATARIS_BIOMETRIC__.status()`, `shim.js`).
#[tauri::command]
async fn biometric_status(
    app: tauri::State<'_, Arc<App>>,
    phone: tauri::State<'_, PhoneDevice>,
) -> Result<Answer, String> {
    let live = app.live();
    let (bio, _) = live.biometric()?;
    Ok(bio.status(&*phone).await)
}

/// Turn biometric unlock on with the wallet password (the wallet unlocked by the page first).
#[tauri::command]
async fn biometric_enable(
    app: tauri::State<'_, Arc<App>>,
    phone: tauri::State<'_, PhoneDevice>,
    password: String,
    texts: PromptTexts,
) -> Result<Answer, String> {
    let password = zeroize::Zeroizing::new(password);
    let live = app.live();
    let (bio, bridge) = live.biometric()?;
    Ok(bio.enable(&*phone, bridge, &password, &texts).await)
}

/// Turn biometric unlock off (also dismisses why it turned itself off).
#[tauri::command]
async fn biometric_disable(
    app: tauri::State<'_, Arc<App>>,
    phone: tauri::State<'_, PhoneDevice>,
) -> Result<Answer, String> {
    let live = app.live();
    let (bio, _) = live.biometric()?;
    Ok(bio.disable(&*phone).await)
}

/// Unlock the wallet for `secs` after a biometric prompt.
#[tauri::command]
async fn biometric_unlock(
    app: tauri::State<'_, Arc<App>>,
    phone: tauri::State<'_, PhoneDevice>,
    secs: u64,
    texts: PromptTexts,
) -> Result<Answer, String> {
    let live = app.live();
    let (bio, bridge) = live.biometric()?;
    Ok(bio.unlock(&*phone, bridge, secs, &texts).await)
}

/// Keep (`secure` true) or lift the screen protection (`window.__LATARIS_SCREEN__.secure`, `shim.js`): a
/// boolean only. The page lifts it only when no secret is on screen ([`screen`]).
#[tauri::command]
async fn screen_secure(screen: tauri::State<'_, Screen>, secure: bool) -> Result<(), String> {
    screen.set(secure).await
}

/// The screen protection as app state: the Kotlin plugin `ScreenPlugin` on Android (none if it cannot
/// be loaded, so the flag the activity set at start stays on), none elsewhere.
fn screen_plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("screen")
        .setup(|app, api| {
            #[cfg(target_os = "android")]
            let screen = match api.register_android_plugin("org.lataris.wallet", "ScreenPlugin") {
                Ok(handle) => Screen::plugin(handle),
                Err(e) => {
                    log::error!("the screen protection cannot be changed, so it stays on: {e}");
                    Screen::none()
                }
            };
            #[cfg(not(target_os = "android"))]
            let screen = {
                let _ = api;
                Screen::none()
            };
            app.manage(screen);
            Ok(())
        })
        .build()
}

/// The phone's biometric side as app state: the Kotlin plugin on Android (no sensor if it cannot be
/// loaded, so biometric unlock is not offered), none elsewhere.
fn biometric_plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("biometric")
        .setup(|app, api| {
            #[cfg(target_os = "android")]
            let device = match api.register_android_plugin("org.lataris.wallet", "BiometricPlugin")
            {
                Ok(handle) => PhoneDevice::plugin(handle),
                Err(e) => {
                    log::error!("biometric unlock is not available: {e}");
                    PhoneDevice::none()
                }
            };
            #[cfg(not(target_os = "android"))]
            let device = {
                let _ = api;
                PhoneDevice::none()
            };
            app.manage(device);
            Ok(())
        })
        .build()
}

/// Whether the app's one window may load `url`: only the app's own pages (and the blank page).
///
/// On Android the app's pages are served from `http://tauri.localhost/` (`tauri://localhost/` on a computer). Without
/// this guard a link, or a script in the page, could replace the wallet with any page: the app has one window and
/// its `WebView` has no network (docs/ANDROID.md, "What the app connects to"), so the person would be left with an
/// error page until Back, and a page served by another app on the phone (`http://localhost:<port>`, which any app
/// can serve) could pose as the wallet. Nothing is opened for the phone's browser either: a link the page shows is
/// shown as text to copy instead (`apps/wallet-web/src/pages/GetTestCoins.tsx`). The app's host is matched whole,
/// so `tauri.localhost.example`, a user name before the host, a port and the other `*.localhost` names the app
/// serves (`ipc.localhost`) are all refused. Lataris Miner's window has a guard of its own (`apps/miner/src-tauri`).
pub fn page_may_load(url: &tauri::Url) -> bool {
    match url.scheme() {
        "tauri" => {
            url.host_str() == Some("localhost") && url.port().is_none() && url.username().is_empty()
        }
        "http" | "https" => {
            url.host_str() == Some("tauri.localhost")
                && url.port().is_none()
                && url.username().is_empty()
        }
        "about" => url.as_str() == "about:blank",
        _ => false,
    }
}

/// The app's entry (Android calls it through the generated activity).
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "android")]
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("lataris"),
    );
    // The offline signer is offered in the emulator smoke build and the signer preview only
    // (`mode::set_offered`): elsewhere the page is told so before the shim runs, and the shim then defines no signer
    // bridge.
    mode::set_offered(mode::offered_by_build());
    #[cfg(feature = "signer-preview")]
    log::warn!("{}: testnet only", mode::PREVIEW_MARKER);
    let shim = if mode::offered() {
        include_str!("shim.js").to_string()
    } else {
        format!(
            "window.__LATARIS_SIGNER_OFF__ = true;\n{}",
            include_str!("shim.js")
        )
    };
    let built = tauri::Builder::default()
        .plugin(biometric_plugin())
        .plugin(screen_plugin())
        .invoke_handler(tauri::generate_handler![
            api,
            biometric_status,
            biometric_enable,
            biometric_disable,
            biometric_unlock,
            network_status,
            network_connection,
            network_choose,
            screen_secure,
            signer_status,
            signer_choose,
            signer_export
        ])
        .setup(move |app| {
            let files = app.path().app_data_dir()?;
            let target = node::Target::for_build(&files);
            // The RandomX caches are given back when the app stays in the background (src/pow.rs): the online
            // start installs the engine and its keeper, the offline signer neither.
            let mode = mode::load(&files);
            let state = App::new(files, &target, mode, starter());
            app.manage(Arc::new(state));
            let window = tauri::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::App("index.html".into()),
            )
            // WebRTC's UDP does not go through the WebView's proxy cut-off (MainActivity.kt), so its entry points are
            // taken away before the page's scripts run, and in sub-frames too where the platform allows it (this
            // says "all frames"; the shim below says "main frame". wry's Android code ignores that difference and
            // hands both to the WebView for every frame: see the notes in no_webrtc.js).
            .initialization_script_for_all_frames(NO_WEBRTC)
            .initialization_script(shim.as_str())
            // The page never leaves the app: see `page_may_load`.
            .on_navigation(page_may_load)
            // Every page load (a reload, a page that crashed and came back) starts protected, before the page
            // can say anything.
            .on_page_load(|window, payload| {
                if matches!(payload.event(), tauri::webview::PageLoadEvent::Started) {
                    let app = window.app_handle().clone();
                    tauri::async_runtime::spawn(async move {
                        if let Err(e) = app.state::<Screen>().set(true).await {
                            log::warn!("{e}");
                        }
                    });
                }
            });
            // The smoke build's test driver talks to the page over the WebView's debugging port.
            #[cfg(feature = "smoke")]
            let window = window.devtools(true);
            window.build()?;
            Ok(())
        })
        .build(tauri::generate_context!());
    match built {
        Ok(app) => app.run(|handle, event| {
            if matches!(event, tauri::RunEvent::Exit)
                && let Some(a) = handle.try_state::<Arc<App>>()
            {
                a.stop();
            }
        }),
        Err(e) => log::error!("the app could not start: {e}"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::node::{Target, start_with};

    /// A starter that connects to nowhere (a port where nothing listens), with a quick key derivation, and
    /// fails on `refuse`'s network when one is given.
    fn starter(refuse: Option<Network>) -> Starter {
        Box::new(move |files, target, mode| {
            if Some(target.network) == refuse {
                return Err("no room".into());
            }
            if mode == Mode::Signer {
                return node::start_offline_with(files, target.network, bridge::tests::quick());
            }
            let pinned = Target {
                network: target.network,
                peers: vec!["127.0.0.1:9".parse().unwrap()],
            };
            start_with(files, &pinned, bridge::tests::quick())
        })
    }

    fn url(text: &str) -> tauri::Url {
        text.parse().unwrap()
    }

    #[test]
    fn the_window_loads_the_apps_own_pages() {
        for own in [
            "http://tauri.localhost/",
            "http://tauri.localhost/index.html",
            "http://tauri.localhost/#token=0000",
            "https://tauri.localhost/swap?x=1",
            "tauri://localhost/",
            "about:blank",
        ] {
            assert!(page_may_load(&url(own)), "{own}");
        }
    }

    #[test]
    fn the_window_never_leaves_the_app() {
        for other in [
            // What the page links to (the faucet, the download page) and any other site.
            "https://faucet.lataris.com/?address=tlt1pqurswpc8",
            "https://lataris.com/download",
            "http://example.org/",
            // Pages served on the phone itself: another app's server, the app's own other names.
            "http://localhost:8080/",
            "http://127.0.0.1:47534/",
            "http://[::1]/",
            "http://ipc.localhost/api",
            "http://asset.localhost/x",
            // A name that only starts like the app's, a user name before the host, a port.
            "http://tauri.localhost.example.org/",
            "http://tauri.localhost@example.org/",
            "https://tauri.localhost:8443/",
            "http://tauri.localhost:80@example.org/",
            "tauri://localhost:8080/",
            "tauri://example.org/",
            // Other kinds of address.
            "data:text/html,<p>wallet</p>",
            "file:///data/data/org.lataris.wallet/files/network.json",
            "content://com.android.providers.media/external/images",
            "intent://scan/#Intent;scheme=zxing;end",
            "javascript:alert(1)",
            "lataris:tlt1pqurswpc8?amount=1",
            "about:srcdoc",
            "blob:http://tauri.localhost/0e1d",
            "ftp://tauri.localhost/",
        ] {
            assert!(!page_may_load(&url(other)), "{other}");
        }
    }

    #[test]
    fn only_the_smoke_build_allows_screenshots() {
        #[cfg(not(feature = "smoke"))]
        assert!(!allows_screenshots());
        #[cfg(feature = "smoke")]
        assert!(allows_screenshots());
    }

    #[cfg(not(feature = "signer-preview"))]
    #[test]
    fn a_new_install_is_on_main_and_offers_main_and_testnet() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(
            dir.path().into(),
            &Target::on(network::load(dir.path())),
            Mode::Online,
            starter(None),
        );
        let s = app.state();
        assert_eq!(s.network, "main");
        assert_eq!(s.choices, ["main", "devnet"]);
        assert_eq!(s.error, None);
        app.stop();
    }

    #[test]
    fn switching_restarts_the_service_on_the_other_network_and_keeps_the_choice() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Main),
            Mode::Online,
            starter(None),
        );
        let before = app.live();
        assert_eq!(before.target.network, Network::Main);
        let old_light = before.light.clone().unwrap();

        let a = app.choose(Network::Devnet);
        assert_eq!(a.outcome, SwitchOutcome::Done, "{a:?}");
        assert_eq!(a.state.network, "devnet");
        let now = app.live();
        assert!(!Arc::ptr_eq(&before, &now), "a new service");
        assert_eq!(
            now.service.as_ref().unwrap().node().network().unwrap(),
            Network::Devnet
        );
        // The old light client is stopped, not left running beside the new one.
        assert!(old_light.hash_at(0).is_err());
        // (This test holds the old start; a wallet folder is free again once nothing does.)
        drop(before);
        // The choice is what the next start reads.
        assert_eq!(network::load(dir.path()), Network::Devnet);

        // The same again changes nothing; back to main restarts again.
        let now_ptr = Arc::as_ptr(&now);
        drop(now);
        assert_eq!(
            app.choose(Network::Devnet).outcome,
            SwitchOutcome::Unchanged
        );
        assert!(std::ptr::eq(now_ptr, Arc::as_ptr(&app.live())));
        let b = app.choose(Network::Main);
        assert_eq!(b.outcome, SwitchOutcome::Done, "{b:?}");
        assert_eq!(network::load(dir.path()), Network::Main);
        assert_eq!(app.state().network, "main");
        // Each network has its own folders under the app's files.
        for name in ["main", "devnet"] {
            assert!(dir.path().join("wallet").join(name).is_dir(), "{name}");
            assert!(dir.path().join("light").join(name).is_dir(), "{name}");
        }
        app.stop();
    }

    #[test]
    fn the_page_is_told_the_connection_and_that_no_seed_backs_it_yet() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Main),
            Mode::Online,
            starter(None),
        );
        let c = app.connection();
        // Pinned to a port where nothing listens: no peer, so nothing is authenticated.
        assert_eq!(c.peers, Vec::new());
        assert_eq!(c.state, connection::State::Unverified);
        assert_eq!(c.verified_height, None);
        assert_eq!(c.error, None);
        assert_eq!(
            c.pinned_seeds, 1,
            "the build pins one seed server on main (by name and by address)"
        );
        assert!(
            c.wallet_on_chain,
            "no wallet yet: nothing on another branch"
        );
        let json = serde_json::to_value(&c).unwrap();
        for key in [
            "peers",
            "scan",
            "state",
            "verified_height",
            "tip",
            "pinned_seeds",
            "wallet_on_chain",
            "error",
        ] {
            assert!(json.get(key).is_some(), "{key}");
        }
        app.stop();
        // A start that is not running says why.
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Main),
            Mode::Online,
            starter(Some(Network::Main)),
        );
        let c = app.connection();
        assert_eq!(
            c.state,
            connection::State::NotRunning,
            "not running is not unverified"
        );
        assert_eq!(c.pinned_seeds, 1, "nor a build without seeds");
        assert!(c.error.unwrap().contains("no room"));
    }

    #[test]
    fn an_offline_signer_runs_no_light_client_and_changes_mode_only_when_confirmed() {
        let dir = tempfile::tempdir().unwrap();
        mode::save(dir.path(), Mode::Signer).unwrap();
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Main),
            mode::load(dir.path()),
            starter(None),
        );
        assert_eq!(app.mode(), Mode::Signer);
        assert!(app.light().is_none(), "no light client");
        assert!(app.live().bridge.is_ok(), "the wallet service runs");
        let s = app.mode_state();
        assert_eq!(s.mode, "signer");
        assert_eq!(s.signer_keys, node::SIGNER_KEYS);
        assert_eq!(s.max_export, signer::MAX_PHONE_EXPORT);
        assert_eq!(s.frame_sizes, [500, 1_000]);
        let c = app.connection();
        assert_eq!(c.state, connection::State::NotRunning);
        assert!(c.error.unwrap().contains("offline signer"));
        // Its service knows no fee rate and no height, and sends nothing.
        let service = app.service().unwrap();
        assert_eq!(service.node().url(), "offline");
        assert_eq!(service.node().known_height(), None);
        drop(service);

        // Not confirmed: nothing changes, nothing restarts.
        let before = Arc::as_ptr(&app.live());
        let a = app.choose_mode(Mode::Online, false, None);
        assert_eq!(a.outcome, ModeOutcome::NotConfirmed, "{a:?}");
        assert_eq!(a.state.mode, "signer");
        assert!(std::ptr::eq(before, Arc::as_ptr(&app.live())));
        assert_eq!(mode::load(dir.path()), Mode::Signer);
        assert_eq!(
            app.choose_mode(Mode::Signer, true, None).outcome,
            ModeOutcome::Unchanged
        );
        // The network switch keeps it offline.
        assert_eq!(app.choose(Network::Devnet).outcome, SwitchOutcome::Done);
        assert_eq!(app.mode(), Mode::Signer);
        assert!(app.light().is_none());
        assert_eq!(
            app.service().unwrap().node().network().unwrap(),
            Network::Devnet
        );

        // Confirmed: online, with its light client, and kept for the next start.
        let a = app.choose_mode(Mode::Online, true, None);
        assert_eq!(a.outcome, ModeOutcome::Done, "{a:?}");
        assert_eq!(a.state.mode, "online");
        assert!(app.light().is_some());
        assert_eq!(mode::load(dir.path()), Mode::Online);
        let a = app.choose_mode(Mode::Signer, true, None);
        assert_eq!(a.outcome, ModeOutcome::Done, "{a:?}");
        assert!(app.light().is_none());
        assert_eq!(mode::load(dir.path()), Mode::Signer);
        app.stop();
    }

    #[test]
    fn an_offline_signer_with_a_wallet_goes_online_only_with_its_password() {
        let dir = tempfile::tempdir().unwrap();
        mode::save(dir.path(), Mode::Signer).unwrap();
        // Regtest: the test's quick key derivation is refused on main and testnet at an unlock.
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Regtest),
            Mode::Signer,
            starter(None),
        );
        let made = ltr_walletd::methods::call(
            &app.service().unwrap(),
            "createwallet",
            &serde_json::json!([bridge::tests::PASSWORD]),
        );
        assert!(made.is_ok(), "{made:?}");
        let before = Arc::as_ptr(&app.live());
        // A confirmation alone (all a script in the page can give) changes nothing.
        for password in [None, Some(""), Some("not the password")] {
            let a = app.choose_mode(Mode::Online, true, password);
            assert_eq!(
                a.outcome,
                ModeOutcome::PasswordRefused,
                "{password:?}: {a:?}"
            );
            assert_eq!(a.state.mode, "signer");
            assert!(a.error.is_some());
        }
        assert!(
            std::ptr::eq(before, Arc::as_ptr(&app.live())),
            "nothing restarted"
        );
        let wallet = app.service().unwrap().wallet().unwrap();
        assert!(wallet.lock().unwrap().is_locked(), "no key left in memory");
        drop(wallet);
        assert_eq!(mode::load(dir.path()), Mode::Signer);
        // Not confirmed is refused before the password is tried.
        let a = app.choose_mode(Mode::Online, false, Some(bridge::tests::PASSWORD));
        assert_eq!(a.outcome, ModeOutcome::NotConfirmed);
        let a = app.choose_mode(Mode::Online, true, Some(bridge::tests::PASSWORD));
        assert_eq!(a.outcome, ModeOutcome::Done, "{a:?}");
        assert_eq!(mode::load(dir.path()), Mode::Online);
        // (Online to signer needs it too: `an_online_wallet_becomes_an_offline_signer_only_with_its_password`.)
        app.stop();
    }

    /// A wallet made through `app`'s running service (a quick key derivation: on main and testnet an unlock
    /// refuses it, so no password opens it there).
    fn make_wallet(app: &App) {
        let made = ltr_walletd::methods::call(
            &app.service().unwrap(),
            "createwallet",
            &serde_json::json!([bridge::tests::PASSWORD]),
        );
        assert!(made.is_ok(), "{made:?}");
    }

    /// Review finding (low): a person enters the offline signer mode only by proving they know the password that
    /// mode needs to leave it (biometric unlock is not accepted there).
    #[test]
    fn an_online_wallet_becomes_an_offline_signer_only_with_its_password() {
        let dir = tempfile::tempdir().unwrap();
        // Both modes over no node, so no swaps to list (regtest has no Bitcoin sources): what is tested is the
        // change of mode, and on regtest the test's quick key derivation unlocks.
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Regtest),
            Mode::Online,
            Box::new(|files: &Path, target: &Target, _| {
                node::start_offline_with(files, target.network, bridge::tests::quick())
            }),
        );
        make_wallet(&app);
        let before = Arc::as_ptr(&app.live());
        for password in [None, Some(""), Some("not the password")] {
            let a = app.choose_mode(Mode::Signer, true, password);
            assert_eq!(
                a.outcome,
                ModeOutcome::PasswordRefused,
                "{password:?}: {a:?}"
            );
            assert_eq!(a.state.mode, "online");
        }
        assert!(
            std::ptr::eq(before, Arc::as_ptr(&app.live())),
            "nothing restarted"
        );
        assert_eq!(mode::load(dir.path()), Mode::Online, "no file written");
        let wallet = app.service().unwrap().wallet().unwrap();
        assert!(wallet.lock().unwrap().is_locked(), "no key left in memory");
        drop(wallet);
        let a = app.choose_mode(Mode::Signer, true, Some(bridge::tests::PASSWORD));
        assert_eq!(a.outcome, ModeOutcome::Done, "{a:?}");
        assert_eq!(mode::load(dir.path()), Mode::Signer);
        assert_eq!(app.mode(), Mode::Signer);
        app.stop();
    }

    /// Review finding (low): a wallet that holds no key (a watch-only wallet, as a script in the page of a signer
    /// without a wallet could make) has nothing to protect: it needs no password, and the app is not stuck offline.
    #[test]
    fn a_wallet_without_keys_needs_no_password_to_go_online() {
        let dir = tempfile::tempdir().unwrap();
        let keys = App::new(
            dir.path().join("keys"),
            &Target::on(Network::Regtest),
            Mode::Signer,
            starter(None),
        );
        make_wallet(&keys);
        let frames = keys
            .export(signer::ExportRequest {
                start: 0,
                count: 10,
                frame_bytes: 1_000,
            })
            .unwrap()["frames"]
            .clone();
        keys.stop();
        let app = App::new(
            dir.path().join("watch"),
            &Target::on(Network::Regtest),
            Mode::Signer,
            starter(None),
        );
        let made = ltr_walletd::methods::call(
            &app.service().unwrap(),
            "createwatchonly",
            &serde_json::json!({ "keys": frames }),
        );
        assert!(made.is_ok(), "{made:?}");
        let a = app.choose_mode(Mode::Online, true, None);
        assert_eq!(a.outcome, ModeOutcome::Done, "{a:?}");
        assert_eq!(app.mode(), Mode::Online);
        assert_eq!(mode::load(&dir.path().join("watch")), Mode::Online);
        app.stop();
    }

    /// The app's page reaches no call that makes a watch-only wallet; the service, with no wallet, is untouched.
    #[test]
    fn the_app_s_page_cannot_make_a_watch_only_wallet() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Regtest),
            Mode::Signer,
            starter(None),
        );
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for method in ["createwatchonly", "decodewatchframes"] {
            let r = rt
                .block_on(app.api(bridge::tests::rpc_with(
                    method,
                    serde_json::json!({ "keys": [], "frames": [] }),
                )))
                .unwrap();
            let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
            assert_eq!(v["error"]["data"]["reason"], "not_available_here", "{v}");
        }
        assert!(app.service().unwrap().wallet().is_none());
        app.stop();
    }

    /// Stop `app` and wait until its service is gone, so its wallet folder is free for the next start.
    fn stop_and_wait(app: App) {
        let gone = node::going(&app.service().unwrap());
        app.stop();
        drop(app);
        assert!(node::wait_gone(&gone, node::GONE_WITHIN));
    }

    /// Review finding (medium): `mode.json` is one file for every network, so a signer that left its mode on a
    /// network without a wallet would take the wallet of another network online at the next switch.
    #[test]
    fn a_network_switch_does_not_take_an_offline_signer_online_without_its_password() {
        let dir = tempfile::tempdir().unwrap();
        mode::save(dir.path(), Mode::Signer).unwrap();
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Main),
            Mode::Signer,
            starter(None),
        );
        make_wallet(&app);
        // To testnet, where there is no wallet: the signer runs there, still offline.
        assert_eq!(app.choose(Network::Devnet).outcome, SwitchOutcome::Done);
        assert_eq!(app.mode(), Mode::Signer);
        assert!(app.service().unwrap().wallet().is_none());
        // Online from there: refused, with or without a password, since main's wallet is on this phone.
        for password in [None, Some(""), Some("not the password")] {
            let a = app.choose_mode(Mode::Online, true, password);
            assert_eq!(
                a.outcome,
                ModeOutcome::PasswordRefused,
                "{password:?}: {a:?}"
            );
            assert_eq!(a.state.mode, "signer");
            assert!(a.error.unwrap().contains("main"), "the network is named");
            assert_eq!(mode::load(dir.path()), Mode::Signer);
        }
        // Back to main: still the offline signer, no light client.
        let back = app.choose(Network::Main);
        assert_eq!(back.outcome, SwitchOutcome::Done, "{back:?}");
        assert_eq!(app.mode(), Mode::Signer);
        assert!(app.light().is_none(), "no light client");
        assert!(app.service().unwrap().wallet().is_some());
        assert_eq!(mode::load(dir.path()), Mode::Signer);
        app.stop();
    }

    /// A signer whose service did not start has no wallet loaded to check the password against: the wallet's file
    /// on disk decides.
    #[test]
    fn a_signer_whose_service_did_not_start_stays_offline() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Main),
            Mode::Signer,
            starter(None),
        );
        make_wallet(&app);
        stop_and_wait(app);
        mode::save(dir.path(), Mode::Signer).unwrap();
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Main),
            Mode::Signer,
            Box::new(|files: &Path, target: &Target, mode| match mode {
                Mode::Signer => Err("no room".into()),
                Mode::Online => start_with(
                    files,
                    &Target {
                        network: target.network,
                        peers: vec!["127.0.0.1:9".parse().unwrap()],
                    },
                    bridge::tests::quick(),
                ),
            }),
        );
        assert!(app.service().is_none());
        let a = app.choose_mode(Mode::Online, true, None);
        assert_eq!(a.outcome, ModeOutcome::PasswordRefused, "{a:?}");
        assert_eq!(app.mode(), Mode::Signer);
        assert!(app.light().is_none());
        assert_eq!(mode::load(dir.path()), Mode::Signer);
        app.stop();
    }

    /// The password checked is that of every wallet on the phone: a wallet made on another network with a password
    /// that is known (as a script in the page could make one) does not take main's wallet online.
    #[test]
    fn leaving_the_signer_needs_the_password_of_every_wallet_on_the_phone() {
        let dir = tempfile::tempdir().unwrap();
        let main = App::new(
            dir.path().into(),
            &Target::on(Network::Main),
            Mode::Signer,
            starter(None),
        );
        make_wallet(&main);
        stop_and_wait(main);
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Regtest),
            Mode::Signer,
            starter(None),
        );
        make_wallet(&app);
        let a = app.choose_mode(Mode::Online, true, Some(bridge::tests::PASSWORD));
        assert_eq!(a.outcome, ModeOutcome::PasswordRefused, "{a:?}");
        assert!(a.error.unwrap().contains("main"));
        assert_eq!(app.mode(), Mode::Signer);
        assert!(app.light().is_none());
        app.stop();
    }

    #[test]
    fn a_mode_that_cannot_start_leaves_the_one_running() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Main),
            Mode::Signer,
            Box::new(|files: &Path, target: &Target, mode| match mode {
                Mode::Signer => {
                    node::start_offline_with(files, target.network, bridge::tests::quick())
                }
                Mode::Online => Err("no room".into()),
            }),
        );
        let a = app.choose_mode(Mode::Online, true, None);
        assert_eq!(a.outcome, ModeOutcome::Failed, "{a:?}");
        assert!(a.error.unwrap().contains("no room"));
        assert_eq!(app.mode(), Mode::Signer);
        assert_eq!(a.state.error, None, "the signer runs again");
        assert_eq!(mode::load(dir.path()), Mode::Signer);
        app.stop();
    }

    #[test]
    fn only_an_offline_signer_exports_and_only_within_its_keys() {
        let dir = tempfile::tempdir().unwrap();
        let req = |start, count, frame_bytes| signer::ExportRequest {
            start,
            count,
            frame_bytes,
        };
        let online = App::new(
            dir.path().join("a"),
            &Target::on(Network::Main),
            Mode::Online,
            starter(None),
        );
        assert!(online.export(req(0, 10, 1_000)).is_err());
        online.stop();
        let app = App::new(
            dir.path().join("b"),
            &Target::on(Network::Main),
            Mode::Signer,
            starter(None),
        );
        let made = ltr_walletd::methods::call(
            &app.service().unwrap(),
            "createwallet",
            &serde_json::json!([bridge::tests::PASSWORD]),
        );
        assert!(made.is_ok(), "{made:?}");
        let x = app.export(req(0, 10, 1_000)).unwrap();
        assert_eq!(x["keys"], 20);
        assert!(x["frames"][0].as_str().unwrap().starts_with("LTRW/"));
        for (bad, why) in [
            (req(0, 0, 1_000), "none"),
            (req(0, 151, 1_000), "more than one export carries"),
            (req(900, 101, 1_000), "past the keys the signer recognises"),
            (req(u32::MAX, 1, 1_000), "past the end"),
            (req(0, 10, 777), "a frame size not offered"),
            (req(0, 10, 2_000), "codes too dense for a camera"),
        ] {
            assert!(app.export(bad).is_err(), "{why}");
        }
        // Past its key pool (20 here), with the wallet locked: refused, the seed is needed.
        let e = app.export(req(20, 10, 1_000)).unwrap_err();
        assert_eq!(e["code"], -13, "{e}");
        app.stop();
    }

    #[test]
    fn regtest_is_never_a_choice() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Main),
            Mode::Online,
            starter(None),
        );
        let a = app.choose(Network::Regtest);
        assert_eq!(a.outcome, SwitchOutcome::Unavailable);
        assert_eq!(a.state.network, "main");
        assert_eq!(network::load(dir.path()), Network::Main);
        app.stop();
    }

    #[test]
    fn an_app_pinned_to_named_peers_cannot_switch() {
        let dir = tempfile::tempdir().unwrap();
        let pinned = Target {
            network: Network::Regtest,
            peers: vec!["127.0.0.1:9".parse().unwrap()],
        };
        let app = App::new(dir.path().into(), &pinned, Mode::Online, starter(None));
        assert_eq!(app.state().choices, Vec::<&str>::new());
        assert_eq!(
            app.choose(Network::Main).outcome,
            SwitchOutcome::Unavailable
        );
        assert_eq!(app.state().network, "regtest");
        app.stop();
    }

    #[test]
    fn when_the_other_network_cannot_start_the_one_left_runs_again() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Main),
            Mode::Online,
            starter(Some(Network::Devnet)),
        );
        let a = app.choose(Network::Devnet);
        assert_eq!(a.outcome, SwitchOutcome::Failed, "{a:?}");
        assert!(a.error.as_deref().unwrap().contains("no room"), "{a:?}");
        assert_eq!(a.state.network, "main");
        assert_eq!(a.state.error, None, "main runs again");
        assert_eq!(
            network::load(dir.path()),
            Network::Main,
            "the choice is put back"
        );
        assert!(app.live().bridge.is_ok());
        app.stop();
    }

    #[test]
    fn a_swap_that_is_not_finished_keeps_the_app_on_its_network() {
        let row = |state: Option<&str>| match state {
            Some(s) => serde_json::json!({ "id": "00", "state": s }),
            None => serde_json::json!({ "id": "00" }),
        };
        for open in [
            "accepted",
            "locked",
            "claiming",
            "refund_pending",
            "refunding",
        ] {
            assert!(swap_is_open(&row(Some(open))), "{open}");
        }
        for finished in ["done", "refunded", "lost", "abandoned"] {
            assert!(!swap_is_open(&row(Some(finished))), "{finished}");
        }
        // A row that says nothing is not known to be finished.
        assert!(swap_is_open(&row(None)));
        // A wallet-less service has no swap to keep.
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(
            dir.path().into(),
            &Target::on(Network::Main),
            Mode::Online,
            starter(None),
        );
        assert_eq!(app.live().open_swaps(), Ok(false));
        app.stop();
    }
}
