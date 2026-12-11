//! Tauri's build step. The app's commands get an ACL manifest, so each needs a permission that
//! `capabilities/main.json` grants to the app's own window only.
//!
//! It also builds the release signers into the app: the keys of `contrib/release-signers` (the
//! `ssh-keygen` allowed-signers format), which the update check (`update::check`) trusts and nothing
//! else. With no keys listed there, the build has none and the update check is off.

use std::path::Path;

/// The signer lines of `contrib/release-signers`: not blank, not a comment, joined by `|` (an
/// environment variable holds no newline, and an allowed-signers line holds no `|`).
fn release_signers(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.contains('|'))
        .collect::<Vec<_>>()
        .join("|")
}

#[allow(clippy::print_stderr, clippy::print_stdout)]
fn main() {
    let signers = Path::new("../../../contrib/release-signers");
    println!("cargo:rerun-if-changed={}", signers.display());
    let keys = std::fs::read_to_string(signers).unwrap_or_default();
    println!(
        "cargo:rustc-env=LATARIS_RELEASE_SIGNERS={}",
        release_signers(&keys)
    );
    let attrs =
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
            "status",
            "logs",
            "log_history",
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
            "set_preferences",
            "set_native_text",
            "set_mining",
            "open_link",
            "save_diagnostics",
            "check_updates_now",
            "dismiss_link_notice",
        ]));
    if let Err(e) = tauri_build::try_build(attrs) {
        eprintln!("tauri-build failed: {e:#}");
        std::process::exit(1);
    }
}
