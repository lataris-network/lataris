//! Tauri's build step. The app's commands get an ACL manifest, so each needs a permission that
//! `capabilities/main.json` grants to the app's own window only.

#[allow(clippy::print_stderr)]
fn main() {
    let attrs =
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
            "status",
            "logs",
            "configure",
            "restart",
            "open_wallet",
            "create_watch_only",
            "import_watch_keys",
            "cold_import",
            "cold_sign",
            "cold_frames",
            "cold_save",
            "dismiss_backup_reminder",
            "quit",
        ]));
    if let Err(e) = tauri_build::try_build(attrs) {
        eprintln!("tauri-build failed: {e:#}");
        std::process::exit(1);
    }
}
