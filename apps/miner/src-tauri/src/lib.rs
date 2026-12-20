//! Lataris Miner, the Android app that mines Lataris on a phone.
//!
//! The app has no wallet and no keys. It mines solo to a payout address the user pastes, with the light miner
//! (`ltr-light-miner`), in a foreground service that runs in a process of its own, `:miner` ([`native`] is what that
//! process calls; its rules for charging, heat and the battery saver are Kotlin's, `MiningRules.kt`). The window's
//! process holds only the page: it asks the miner's process for the [`controller::Snapshot`] and sends start, stop
//! and the settings over a private connection ([`link`]), so closing the window touches nothing of the miner. It
//! opens no port and the app asks for no wallet permission. docs/ANDROID.md, "Lataris Miner".

pub mod adapter;
pub mod controller;
pub mod device;
pub mod link;
pub mod native;
pub mod settings;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use controller::{Controller, Pinned};
use device::Device;
use ltr_primitives::Network;
use settings::Settings;
use tauri::Manager;

/// The script that takes WebRTC out of the page and its frames, the wallet app's own file
/// (`apps/mobile/src-tauri/src/no_webrtc.js`, which says why and what it does not cover): the miner's `WebView` is cut
/// off from the network by the same proxy address, and WebRTC's UDP does not go through it. The page has no use for
/// WebRTC, so one file serves both apps.
const NO_WEBRTC: &str = include_str!("../../../mobile/src-tauri/src/no_webrtc.js");

/// The identifier the page uses for `network`.
pub const fn network_id(network: Network) -> &'static str {
    match network {
        Network::Main => "main",
        Network::Devnet => "devnet",
        Network::Regtest => "regtest",
    }
}

/// An emulator test build's marker, logged (and so present in the library) by a smoke build only; the release check
/// looks for it.
#[cfg(feature = "smoke")]
pub const SMOKE_MARKER: &str = "LATARIS-SMOKE-OVERRIDE";

/// What a smoke build was built to mine on: `LATARIS_SMOKE_PEER=host:port,host:port` and `LATARIS_SMOKE_NETWORK`
/// (`regtest` by default). A build without the `smoke` feature has no such code, so a release cannot be pointed
/// anywhere.
#[cfg(feature = "smoke")]
pub(crate) fn pinned() -> Option<Pinned> {
    let peers = option_env!("LATARIS_SMOKE_PEER")?
        .split(',')
        .map(|p| p.trim().parse().ok())
        .collect::<Option<Vec<_>>>()?;
    let network = match option_env!("LATARIS_SMOKE_NETWORK").unwrap_or("regtest") {
        "regtest" => Network::Regtest,
        "devnet" | "testnet" => Network::Devnet,
        _ => return None,
    };
    log::warn!("{SMOKE_MARKER}: mining on {network:?} through {peers:?} only");
    Some(Pinned { network, peers })
}

/// A release build is pinned to nothing.
#[cfg(not(feature = "smoke"))]
pub(crate) const fn pinned() -> Option<Pinned> {
    None
}

/// The app's data folder (Tauri's `app_data_dir()`, Android's `Context.getDataDir()`): read, never written, by the
/// window while the miner's process cannot be reached.
struct DataDir(PathBuf);

/// A request to the miner over the private connection ([`link`]): on Android to the miner's own process, in a host
/// build to a controller in this one. An answer that is an error (the miner's process cannot be reached, or the
/// request failed there) is an `Err`.
#[cfg_attr(not(target_os = "android"), allow(clippy::unused_async))]
async fn remote(app: &tauri::AppHandle, op: &str, body: &str) -> Result<serde_json::Value, String> {
    #[cfg(target_os = "android")]
    let text = app.state::<Device>().call(op, body).await?;
    #[cfg(not(target_os = "android"))]
    let text = link::dispatch(&app.state::<Arc<Controller>>(), op, body);
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    match value.get("error").and_then(serde_json::Value::as_str) {
        Some(e) => Err(e.to_owned()),
        None => Ok(value),
    }
}

/// The saved settings, mining off or on its way: what the page shows while the miner cannot be reached.
fn offline(app: &tauri::AppHandle) -> serde_json::Value {
    let files = app.state::<DataDir>();
    serde_json::to_value(link::offline_snapshot(&files.0)).unwrap_or(serde_json::Value::Null)
}

/// An answer of the window itself: the snapshot and a problem code.
fn answer(snapshot: serde_json::Value, problem: Option<&str>) -> serde_json::Value {
    serde_json::json!({ "snapshot": snapshot, "problem": problem })
}

/// The miner's state now, from the miner's process.
async fn snapshot(app: &tauri::AppHandle) -> serde_json::Value {
    match remote(app, "status", "").await {
        Ok(s) => s,
        Err(e) => {
            log::warn!("the miner did not answer: {e}");
            offline(app)
        }
    }
}

/// The page's state (it asks every two seconds).
#[tauri::command]
async fn miner_status(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    Ok(snapshot(&app).await)
}

/// Turn mining on: the miner's process checks the address and keeps the choice, then the phone starts the foreground
/// service, which starts the miner.
#[tauri::command]
async fn miner_start(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let device = app.state::<Device>();
    let lost = match remote(&app, "want", "").await {
        Ok(wanted) if wanted.get("problem").is_some_and(|p| !p.is_null()) => return Ok(wanted),
        Ok(_) => false,
        // The request may have been carried out and only its answer lost: the service is started all the same, and
        // it mines only if mining is on (it reads the saved settings), so a start that did not happen starts nothing.
        Err(e) => {
            log::warn!("the miner's answer to Start was lost: {e}");
            true
        }
    };
    if let Err(e) = device.start_service(false).await {
        log::error!("the foreground service did not start: {e}");
        let off = remote(&app, "unwant", "").await;
        let snap = off
            .ok()
            .and_then(|a| a.get("snapshot").cloned())
            .unwrap_or_else(|| offline(&app));
        return Ok(answer(snap, Some("service")));
    }
    // The person may have just answered Android's question about notifications: the miner's process reads the facts
    // again before it answers.
    let now = remote(&app, "refresh", "")
        .await
        .unwrap_or_else(|_| offline(&app));
    let on = now.get("wanted") == Some(&serde_json::Value::Bool(true));
    Ok(answer(now, (lost && !on).then_some("service")))
}

/// Wait a little, off the async runtime's threads.
async fn pause_ms(ms: u64) {
    let _ = tauri::async_runtime::spawn_blocking(move || {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    })
    .await;
}

/// Turn mining off: the choice is kept off, the service ends and the miner stops. If the private connection fails,
/// the Stop goes to the service itself, which turns mining off in the miner's process. The page shows the Stop as done
/// only once the miner (or the settings file) says mining is off; otherwise it says it could not be confirmed.
#[tauri::command]
async fn miner_stop(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let device = app.state::<Device>();
    match remote(&app, "unwant", "").await {
        Ok(_) => {
            if let Err(e) = device.stop_service().await {
                log::warn!("the foreground service did not stop: {e}");
            }
        }
        Err(e) => {
            log::warn!(
                "the miner could not be reached to turn it off ({e}): the Stop goes to the service"
            );
            if let Err(e) = device.send_stop().await {
                log::error!("the Stop could not be sent to the service: {e}");
            }
        }
    }
    // The service stops the miner as it ends; this makes it at once (and does it in a host build, with no service).
    for attempt in 0..10 {
        let reply = remote(&app, "stop_core", "").await.ok();
        let saved = link::offline_snapshot(&app.state::<DataDir>().0);
        if link::stop_confirmed(reply.as_ref(), &saved) {
            let snap = reply
                .and_then(|a| a.get("snapshot").cloned())
                .unwrap_or_else(|| serde_json::to_value(saved).unwrap_or_default());
            return Ok(answer(snap, None));
        }
        if attempt < 9 {
            pause_ms(500).await;
        }
    }
    log::error!("the Stop could not be confirmed");
    Ok(answer(snapshot(&app).await, Some("stop_unconfirmed")))
}

/// Save the settings (the page sends them whole; whether mining is on is not among them).
#[tauri::command]
async fn miner_save_settings(
    app: tauri::AppHandle,
    settings: Settings,
) -> Result<serde_json::Value, String> {
    let body = serde_json::to_string(&settings).map_err(|e| e.to_string())?;
    remote(&app, "save", &body).await
}

/// Open a block of the miner's network in the phone's browser: only a hash (64 hex digits) is taken, and the address
/// is the app's own.
#[tauri::command]
async fn miner_open_block(app: tauri::AppHandle, hash: String) -> Result<(), String> {
    let network = match snapshot(&app)
        .await
        .get("network")
        .and_then(serde_json::Value::as_str)
    {
        Some("main") => Network::Main,
        Some("devnet") => Network::Devnet,
        _ => Network::Regtest,
    };
    let url = controller::block_url(network, &hash)
        .ok_or_else(|| "not a block of this network".to_owned())?;
    app.state::<Device>().open_url(&url).await
}

/// Open Android's own question whether the app may run in the background without battery optimisation (Settings,
/// "Allow background use"). Offered, never required: mining works either way.
#[tauri::command]
async fn miner_background(app: tauri::AppHandle) -> Result<(), String> {
    app.state::<Device>().ask_background().await
}

/// The Kotlin plugin as app state: the connection to the miner's process, the foreground service, the question about
/// background use and the browser (none if it cannot be loaded: the page then shows the saved settings; none elsewhere).
fn phone_plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("phone")
        .setup(|app, api| {
            #[cfg(target_os = "android")]
            let device = match api.register_android_plugin("org.lataris.miner", "MinerPlugin") {
                Ok(handle) => Device::plugin(handle),
                Err(e) => {
                    log::error!("the phone's plugin is not available: {e}");
                    Device::none()
                }
            };
            #[cfg(not(target_os = "android"))]
            let device = {
                let _ = api;
                Device::none()
            };
            app.manage(device);
            Ok(())
        })
        .build()
}

/// The miner's state over `files` (on Android, in the miner's own process: [`native::init`]).
pub(crate) fn controller_over(files: &Path) -> Arc<Controller> {
    let controller = Controller::new(
        files,
        device::Facts::default(),
        Box::new(adapter::start),
        pinned(),
    );
    // Until the phone has said what it is, nothing is fitted to a guess.
    controller.facts_unread();
    Arc::new(controller)
}

/// The app's entry (Android calls it through the generated activity).
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "android")]
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("lataris-miner"),
    );
    let built = tauri::Builder::default()
        .plugin(phone_plugin())
        .invoke_handler(tauri::generate_handler![
            miner_status,
            miner_start,
            miner_stop,
            miner_save_settings,
            miner_open_block,
            miner_background
        ])
        .setup(|app| {
            let files = app.path().app_data_dir()?;
            // A host build has no miner's process: its controller is here. On Android the window keeps none.
            #[cfg(not(target_os = "android"))]
            app.manage(controller_over(&files));
            app.manage(DataDir(files));
            // Mining left on: the service again, if it is not running (an earlier refusal of Android, or a Force
            // stop in the phone's settings, which ends everything until the app is opened). It comes back by itself
            // after a reboot, an update or the end of its process; a running service just goes on.
            let handle = app.handle().clone();
            // Opening the app is the person's own: it allows an unattended resume from now on (attend) and begins afresh.
            tauri::async_runtime::spawn(async move {
                if snapshot(&handle).await.get("wanted") == Some(&serde_json::Value::Bool(true)) {
                    if let Err(e) = remote(&handle, "attend", "").await {
                        log::warn!("the miner did not take the app's opening: {e}");
                    }
                    if let Err(e) = handle.state::<Device>().start_service(true).await {
                        log::warn!("the miner was left on, and the service did not start: {e}");
                    }
                }
            });
            let window = tauri::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::App("index.html".into()),
            )
            // WebRTC's UDP does not go through the WebView's proxy cut-off (MainActivity.kt): its entry points are
            // taken away before the page's scripts run, in every frame the WebView gives a document-start script to.
            .initialization_script_for_all_frames(NO_WEBRTC)
            // The page never leaves the app: a link to the explorer goes through `miner_open_block`.
            .on_navigation(|url| matches!(url.scheme(), "tauri" | "about" | "data") || url.host_str() == Some("tauri.localhost") || url.host_str() == Some("localhost"));
            // The smoke build's test driver talks to the page over the WebView's debugging port.
            #[cfg(feature = "smoke")]
            let window = window.devtools(true);
            window.build()?;
            Ok(())
        })
        .build(tauri::generate_context!());
    // Closing the window ends this process and nothing else: the miner lives in its own.
    match built {
        Ok(app) => app.run(|_, _| {}),
        Err(e) => log::error!("the app could not start: {e}"),
    }
}
