//! The Lataris Android app.
//!
//! The light client and the wallet service run in this process, over the app's private storage,
//! and the web wallet is shown in the webview. There is no HTTP server and no listening port: the
//! page's wallet calls go through the one `api` command into the service's own routes
//! ([`bridge`]). docs/ANDROID.md.

pub mod bridge;
pub mod node;

use bridge::{ApiReply, ApiRequest, Bridge};
use tauri::Manager;

/// What the app holds: the bridge to the wallet service, or why there is none.
struct App {
    bridge: Result<Bridge, String>,
    service: Option<std::sync::Arc<ltr_walletd::service::Service>>,
}

/// The page's wallet call (`fetch("/api/...")`, replaced by `shim.js`).
#[tauri::command]
async fn api(app: tauri::State<'_, App>, request: ApiRequest) -> Result<ApiReply, String> {
    match &app.bridge {
        Ok(b) => Ok(b.call(request).await),
        Err(why) => Err(format!("the wallet could not start: {why}")),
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
    let shim = include_str!("shim.js");
    let built = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![api])
        .setup(move |app| {
            let files = app.path().app_data_dir()?;
            let state = match node::start(&files, &node::Target::for_build()) {
                Ok(r) => App {
                    service: Some(std::sync::Arc::clone(&r.service)),
                    bridge: Ok(Bridge::new(r.router, r.authorization)),
                },
                Err(e) => {
                    log::error!("the wallet could not start: {e}");
                    App {
                        bridge: Err(e),
                        service: None,
                    }
                }
            };
            app.manage(state);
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
