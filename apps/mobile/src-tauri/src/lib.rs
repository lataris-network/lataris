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
//! authenticated seed backs the chain ([`connection`]). docs/ANDROID.md.

pub mod biometric;
pub mod biometric_unlock;
pub mod bridge;
pub mod connection;
pub mod network;
pub mod node;
pub mod phone;
pub mod pow;
pub mod screen;
pub mod swaps;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use biometric_unlock::{Answer, BiometricUnlock, PromptTexts};
use bridge::{ApiReply, ApiRequest, Bridge};
use ltr_light::Light;
use ltr_primitives::Network;
use phone::PhoneDevice;
use screen::Screen;
use serde::Serialize;
use tauri::Manager;

/// One start of the wallet service on one network: the bridge to it, or why there is none.
struct Live {
    /// The target the service was started on.
    target: node::Target,
    bridge: Result<Bridge, String>,
    service: Option<Arc<ltr_walletd::service::Service>>,
    /// The light client the service runs on.
    light: Option<Arc<Light>>,
    /// Biometric unlock of the wallet (none when the wallet could not start).
    biometric: Option<Arc<BiometricUnlock>>,
}

impl Live {
    /// Start on `target` with `start` (what [`node::start`] does; tests give another), keeping
    /// biometric unlock's file of the target's network.
    fn start(files: &Path, target: &node::Target, start: &Starter) -> Self {
        match start(files, target) {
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
                    bridge: Ok(bridge),
                    service: Some(r.service),
                    light: Some(r.light),
                    biometric: Some(bio),
                }
            }
            Err(e) => {
                log::error!("the wallet could not start: {e}");
                Self {
                    target: target.clone(),
                    bridge: Err(e),
                    service: None,
                    light: None,
                    biometric: None,
                }
            }
        }
    }

    /// A start that is not running: `why` is what the page is told.
    fn none(target: node::Target, why: &str) -> Self {
        Self {
            target,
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

/// Whether the swap in `row` (a `listswaps` entry) is not finished: any state but done, refunded and
/// abandoned, or none given.
fn swap_is_open(row: &serde_json::Value) -> bool {
    !matches!(
        row.get("state").and_then(serde_json::Value::as_str),
        Some("done" | "refunded" | "abandoned")
    )
}

/// How the service is started: [`node::start`], or another in tests.
type Starter = Box<dyn Fn(&Path, &node::Target) -> Result<node::Running, String> + Send + Sync>;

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
    /// Start on `target` over `files` with `start`.
    fn new(files: PathBuf, target: &node::Target, start: Starter) -> Self {
        let live = Live::start(&files, target, &start);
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
        let gone = from.service.as_ref().map(Arc::downgrade);
        from.stop();
        self.set_live(Live::none(from_target.clone(), "switching networks"));
        drop(from);
        if let Some(g) = &gone
            && !node::wait_gone(g, node::GONE_WITHIN)
        {
            log::warn!("the wallet service did not stop in time");
        }
        // The old network's proof-of-work key is no longer pinned: give its cache back before the new one
        // builds its own.
        pow::release_all();
        let live = Live::start(&self.files, &node::Target::on(to), &self.start);
        if let Err(e) = &live.bridge {
            let error = format!("the wallet could not start on {}: {e}", network::id(to));
            // Back to the network it left.
            if let Err(e) = network::save(&self.files, from_target.network) {
                log::error!("the choice could not be put back: {e}");
            }
            self.set_live(Live::start(&self.files, &from_target, &self.start));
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
    let live = app.live();
    match &live.bridge {
        Ok(b) => Ok(b.call(request).await),
        Err(why) => Err(format!("the wallet could not start: {why}")),
    }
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

/// The app's entry (Android calls it through the generated activity).
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "android")]
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("lataris"),
    );
    let shim = include_str!("shim.js");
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
            screen_secure
        ])
        .setup(move |app| {
            let files = app.path().app_data_dir()?;
            let target = node::Target::for_build(&files);
            let state = App::new(files, &target, Box::new(node::start));
            app.manage(Arc::new(state));
            // The RandomX caches are given back when the app stays in the background (src/pow.rs).
            if let Err(e) =
                pow::install().and_then(|e| pow::Keeper::start(e).map_err(|e| e.to_string()))
            {
                log::warn!("the RandomX memory keeper did not start: {e}");
            }
            let window = tauri::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::App("index.html".into()),
            )
            .initialization_script(shim)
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
        Box::new(move |files, target| {
            if Some(target.network) == refuse {
                return Err("no room".into());
            }
            let pinned = Target {
                network: target.network,
                peers: vec!["127.0.0.1:9".parse().unwrap()],
            };
            start_with(files, &pinned, bridge::tests::quick())
        })
    }

    #[test]
    fn only_the_smoke_build_allows_screenshots() {
        #[cfg(not(feature = "smoke"))]
        assert!(!allows_screenshots());
        #[cfg(feature = "smoke")]
        assert!(allows_screenshots());
    }

    #[test]
    fn a_new_install_is_on_main_and_offers_main_and_testnet() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(
            dir.path().into(),
            &Target::on(network::load(dir.path())),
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
        let app = App::new(dir.path().into(), &Target::on(Network::Main), starter(None));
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
        let app = App::new(dir.path().into(), &Target::on(Network::Main), starter(None));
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
    fn regtest_is_never_a_choice() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(dir.path().into(), &Target::on(Network::Main), starter(None));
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
        let app = App::new(dir.path().into(), &pinned, starter(None));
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
        for finished in ["done", "refunded", "abandoned"] {
            assert!(!swap_is_open(&row(Some(finished))), "{finished}");
        }
        // A row that says nothing is not known to be finished.
        assert!(swap_is_open(&row(None)));
        // A wallet-less service has no swap to keep.
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(dir.path().into(), &Target::on(Network::Main), starter(None));
        assert_eq!(app.live().open_swaps(), Ok(false));
        app.stop();
    }
}
