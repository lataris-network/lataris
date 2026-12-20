//! Tauri's build step. The app's commands get an ACL manifest: each needs a permission that
//! `capabilities/main.json` grants to the app's own window only (`api`, biometric unlock's four, the
//! network's three, the screen protection's one and the offline signer's three).

#[allow(clippy::print_stderr)]
fn main() {
    println!("cargo:rerun-if-env-changed=LATARIS_SMOKE_PEER");
    println!("cargo:rerun-if-env-changed=LATARIS_SMOKE_NETWORK");
    let attrs =
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
            "api",
            "biometric_status",
            "biometric_enable",
            "biometric_disable",
            "biometric_unlock",
            "network_status",
            "network_choose",
            "network_connection",
            "screen_secure",
            "signer_status",
            "signer_choose",
            "signer_export",
        ]));
    if let Err(e) = tauri_build::try_build(attrs) {
        eprintln!("tauri-build failed: {e:#}");
        std::process::exit(1);
    }
}
