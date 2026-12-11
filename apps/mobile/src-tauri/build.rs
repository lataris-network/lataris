//! Tauri's build step. The app's commands get an ACL manifest: each needs a permission that
//! `capabilities/main.json` grants to the app's own window only.

#[allow(clippy::print_stderr)]
fn main() {
    println!("cargo:rerun-if-env-changed=LATARIS_SMOKE_PEER");
    println!("cargo:rerun-if-env-changed=LATARIS_SMOKE_NETWORK");
    let attrs = tauri_build::Attributes::new()
        .app_manifest(tauri_build::AppManifest::new().commands(&["api"]));
    if let Err(e) = tauri_build::try_build(attrs) {
        eprintln!("tauri-build failed: {e:#}");
        std::process::exit(1);
    }
}
