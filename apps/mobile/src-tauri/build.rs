//! Tauri's build step. The app's commands get an ACL manifest: each needs a permission that
//! `capabilities/main.json` grants to the app's own window only (`api`, biometric unlock's four, the
//! network's three, the screen protection's one and the offline signer's three).

#[allow(clippy::print_stderr)]
fn main() {
    // The signer preview is an app of its own: without the script's switch Gradle would pack the preview's library
    // as the wallet itself (org.lataris.wallet), so that build stops here.
    println!("cargo:rerun-if-env-changed=LATARIS_SIGNER_PREVIEW");
    if std::env::var_os("CARGO_FEATURE_SIGNER_PREVIEW").is_some()
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android")
        && std::env::var("LATARIS_SIGNER_PREVIEW").as_deref() != Ok("1")
    {
        eprintln!(
            "the signer-preview feature is built for Android by build-apk.sh --signer-preview only"
        );
        std::process::exit(1);
    }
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
