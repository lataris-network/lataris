//! The Lataris Android app.
//!
//! The light client and the wallet service run in this process, over the app's private storage,
//! and the web wallet is shown in the webview. There is no HTTP server and no listening port: the
//! page's wallet calls go through the one `api` command into the service's own routes
//! ([`bridge`]). The four `biometric_*` commands are biometric unlock's ([`biometric_unlock`]):
//! the page asks, the app prompts and unlocks, and the password the prompt opens never reaches
//! the page. docs/ANDROID.md.

pub mod biometric;
pub mod biometric_unlock;
pub mod bridge;
pub mod node;
pub mod phone;
pub mod pow;

use std::sync::Arc;

use biometric_unlock::{Answer, BiometricUnlock, PromptTexts};
use bridge::{ApiReply, ApiRequest, Bridge};
use phone::PhoneDevice;
use tauri::Manager;

/// What the app holds: the bridge to the wallet service, or why there is none.
struct App {
    bridge: Result<Bridge, String>,
    service: Option<Arc<ltr_walletd::service::Service>>,
    /// Biometric unlock of the wallet (none when the wallet could not start).
    biometric: Option<Arc<BiometricUnlock>>,
}

impl App {
    /// Biometric unlock and the bridge, or why there are none.
    fn biometric(&self) -> Result<(&BiometricUnlock, &Bridge), String> {
        match (&self.biometric, &self.bridge) {
            (Some(b), Ok(br)) => Ok((b, br)),
            (_, Err(why)) => Err(format!("the wallet could not start: {why}")),
            (None, Ok(_)) => Err("the wallet could not start".into()),
        }
    }
}

/// Whether screenshots of the app may be taken: only in the emulator smoke build, by its Cargo feature
/// (security review C, L5). `MainActivity` sets `FLAG_SECURE` unless this says yes.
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
async fn api(app: tauri::State<'_, App>, request: ApiRequest) -> Result<ApiReply, String> {
    match &app.bridge {
        Ok(b) => Ok(b.call(request).await),
        Err(why) => Err(format!("the wallet could not start: {why}")),
    }
}

/// Biometric unlock's state (`window.__LATARIS_BIOMETRIC__.status()`, `shim.js`).
#[tauri::command]
async fn biometric_status(
    app: tauri::State<'_, App>,
    phone: tauri::State<'_, PhoneDevice>,
) -> Result<Answer, String> {
    let (bio, _) = app.biometric()?;
    Ok(bio.status(&*phone).await)
}

/// Turn biometric unlock on with the wallet password (the wallet unlocked by the page first).
#[tauri::command]
async fn biometric_enable(
    app: tauri::State<'_, App>,
    phone: tauri::State<'_, PhoneDevice>,
    password: String,
    texts: PromptTexts,
) -> Result<Answer, String> {
    let password = zeroize::Zeroizing::new(password);
    let (bio, bridge) = app.biometric()?;
    Ok(bio.enable(&*phone, bridge, &password, &texts).await)
}

/// Turn biometric unlock off (also dismisses why it turned itself off).
#[tauri::command]
async fn biometric_disable(
    app: tauri::State<'_, App>,
    phone: tauri::State<'_, PhoneDevice>,
) -> Result<Answer, String> {
    let (bio, _) = app.biometric()?;
    Ok(bio.disable(&*phone).await)
}

/// Unlock the wallet for `secs` after a biometric prompt.
#[tauri::command]
async fn biometric_unlock(
    app: tauri::State<'_, App>,
    phone: tauri::State<'_, PhoneDevice>,
    secs: u64,
    texts: PromptTexts,
) -> Result<Answer, String> {
    let (bio, bridge) = app.biometric()?;
    Ok(bio.unlock(&*phone, bridge, secs, &texts).await)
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
        .invoke_handler(tauri::generate_handler![
            api,
            biometric_status,
            biometric_enable,
            biometric_disable,
            biometric_unlock
        ])
        .setup(move |app| {
            let files = app.path().app_data_dir()?;
            let target = node::Target::for_build();
            let state = match node::start(&files, &target) {
                Ok(r) => {
                    let bridge = Bridge::new(r.router, r.authorization);
                    let bio = Arc::new(BiometricUnlock::new(
                        &biometric::file_for(&files, target.network),
                        node::wallet_file(&files, target.network),
                    ));
                    let watcher = Arc::clone(&bio);
                    bridge.watch(move |e| watcher.watched(e));
                    App {
                        service: Some(Arc::clone(&r.service)),
                        bridge: Ok(bridge),
                        biometric: Some(bio),
                    }
                }
                Err(e) => {
                    log::error!("the wallet could not start: {e}");
                    App {
                        bridge: Err(e),
                        service: None,
                        biometric: None,
                    }
                }
            };
            app.manage(state);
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
            .initialization_script(shim);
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
                && let Some(s) = handle.try_state::<App>().and_then(|a| a.service.clone())
            {
                s.stop();
            }
        }),
        Err(e) => log::error!("the app could not start: {e}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_smoke_build_allows_screenshots() {
        #[cfg(not(feature = "smoke"))]
        assert!(!super::allows_screenshots());
        #[cfg(feature = "smoke")]
        assert!(super::allows_screenshots());
    }
}
