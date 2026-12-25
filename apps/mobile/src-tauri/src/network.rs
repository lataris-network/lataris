//! Which network the app is on (docs/ANDROID.md, "Networks").
//!
//! A new install is on **main**, where coins have value. **Testnet** (the public test network, whose
//! identifier is `devnet`) is chosen in Settings; the choice is kept in `network.json` in the app's
//! private storage and read at every start. An install that predates the choice has only testnet data
//! (`wallet/devnet`, `light/devnet`) and no file, so it stays on testnet: nobody's wallet moves
//! because the app was updated. Each network keeps its own wallet, light client files, wrong-password
//! count and biometric file under its own name (`src/node.rs`, `src/biometric.rs`), so switching never
//! mixes them.

use std::path::{Path, PathBuf};

use ltr_primitives::Network;
use serde::{Deserialize, Serialize};

/// The file that keeps the choice, in the app's private storage.
pub const FILE: &str = "network.json";

/// The networks Settings offers, a new install's first: main, then testnet.
#[cfg(not(feature = "signer-preview"))]
pub const CHOICES: &[Network] = &[Network::Main, Network::Devnet];

/// The signer preview's: testnet only, never main ([`refused`]).
#[cfg(feature = "signer-preview")]
pub const CHOICES: &[Network] = &[Network::Devnet];

/// A new install's network.
#[cfg(not(feature = "signer-preview"))]
pub const DEFAULT: Network = Network::Main;

/// The signer preview's.
#[cfg(feature = "signer-preview")]
pub const DEFAULT: Network = Network::Devnet;

/// Why this build starts no wallet on `network`, if it starts none: the signer preview never runs on main, where
/// coins have value.
pub fn refused(network: Network) -> Option<&'static str> {
    (cfg!(feature = "signer-preview") && network == Network::Main)
        .then_some("the signer preview runs on the testnet only")
}

/// The identifier the page and the file use for `network`: `main` or `devnet` (shown as Testnet).
pub const fn id(network: Network) -> &'static str {
    match network {
        Network::Main => "main",
        Network::Devnet => "devnet",
        Network::Regtest => "regtest",
    }
}

/// The network of `id` among [`CHOICES`] (`testnet` is read as `devnet`, the name people see for it).
pub fn parse(id: &str) -> Option<Network> {
    let network = match id {
        "main" => Network::Main,
        "devnet" | "testnet" => Network::Devnet,
        _ => return None,
    };
    CHOICES.contains(&network).then_some(network)
}

#[derive(Serialize, Deserialize)]
struct Saved {
    network: String,
}

fn file(files: &Path) -> PathBuf {
    files.join(FILE)
}

/// Whether `files` holds the data of an install that predates the choice: a testnet wallet or light
/// client folder.
fn has_testnet_data(files: &Path) -> bool {
    let name = id(Network::Devnet);
    files.join("wallet").join(name).exists() || files.join("light").join(name).exists()
}

/// The network to run: the saved choice; else testnet for an install that has testnet data; else
/// [`DEFAULT`]. A file that cannot be read or names no network offered is ignored, never a reason to
/// move a wallet to another network on its own: with testnet data present it stays on testnet.
pub fn load(files: &Path) -> Network {
    let saved = std::fs::read(file(files))
        .ok()
        .and_then(|b| serde_json::from_slice::<Saved>(&b).ok())
        .and_then(|s| parse(&s.network));
    saved.unwrap_or_else(|| {
        if has_testnet_data(files) {
            Network::Devnet
        } else {
            DEFAULT
        }
    })
}

/// Keep `network` as the choice (written aside and renamed, so a crash leaves the old one whole).
pub fn save(files: &Path, network: Network) -> std::io::Result<()> {
    if !CHOICES.contains(&network) {
        return Err(std::io::Error::other("not a network the app offers"));
    }
    std::fs::create_dir_all(files)?;
    let body = serde_json::to_vec(&Saved {
        network: id(network).to_owned(),
    })
    .map_err(std::io::Error::other)?;
    let tmp = files.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, file(files))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[cfg(not(feature = "signer-preview"))]
    #[test]
    fn a_new_install_is_on_main() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()), Network::Main);
        assert_eq!(DEFAULT, Network::Main);
        assert_eq!(CHOICES[0], DEFAULT, "main is offered first");
    }

    #[cfg(not(feature = "signer-preview"))]
    #[test]
    fn an_install_with_testnet_data_and_no_choice_stays_on_testnet() {
        // What the app wrote before the choice existed: a wallet and a light client folder.
        for folder in [["wallet", "devnet"], ["light", "devnet"]] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join(folder[0]).join(folder[1])).unwrap();
            assert_eq!(load(dir.path()), Network::Devnet, "{folder:?}");
        }
        // Main's own data is no reason to be on testnet.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("wallet").join("main")).unwrap();
        assert_eq!(load(dir.path()), Network::Main);
    }

    #[cfg(not(feature = "signer-preview"))]
    #[test]
    fn the_saved_choice_wins_over_what_is_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("wallet").join("devnet")).unwrap();
        save(dir.path(), Network::Main).unwrap();
        assert_eq!(load(dir.path()), Network::Main);
        save(dir.path(), Network::Devnet).unwrap();
        assert_eq!(load(dir.path()), Network::Devnet);
        assert!(!dir.path().join("network.json.tmp").exists());
    }

    #[test]
    fn the_choice_is_written_with_the_identifier_testnet_is_known_by() {
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), Network::Devnet).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(FILE)).unwrap(),
            r#"{"network":"devnet"}"#
        );
        // The name people see is read too.
        std::fs::write(dir.path().join(FILE), r#"{"network":"testnet"}"#).unwrap();
        assert_eq!(load(dir.path()), Network::Devnet);
    }

    #[cfg(not(feature = "signer-preview"))]
    #[test]
    fn an_unreadable_choice_moves_no_wallet() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), "not json").unwrap();
        assert_eq!(
            load(dir.path()),
            Network::Main,
            "nothing on disk: the default"
        );
        std::fs::create_dir_all(dir.path().join("wallet").join("devnet")).unwrap();
        assert_eq!(load(dir.path()), Network::Devnet, "testnet data: testnet");
        // Regtest is never a choice, even in a hand-written file.
        std::fs::write(dir.path().join(FILE), r#"{"network":"regtest"}"#).unwrap();
        assert_eq!(load(dir.path()), Network::Devnet);
        assert!(save(dir.path(), Network::Regtest).is_err());
    }

    #[cfg(feature = "signer-preview")]
    #[test]
    fn the_signer_preview_knows_the_testnet_only() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(CHOICES, [Network::Devnet]);
        assert_eq!(load(dir.path()), Network::Devnet, "a new install");
        assert_eq!(parse("main"), None);
        assert_eq!(parse("testnet"), Some(Network::Devnet));
        assert!(save(dir.path(), Network::Main).is_err());
        // A hand-written choice and a main wallet folder change nothing.
        std::fs::write(dir.path().join(FILE), r#"{"network":"main"}"#).unwrap();
        std::fs::create_dir_all(dir.path().join("wallet").join("main")).unwrap();
        assert_eq!(load(dir.path()), Network::Devnet);
        assert!(refused(Network::Main).is_some());
        assert!(refused(Network::Devnet).is_none());
    }

    #[cfg(not(feature = "signer-preview"))]
    #[test]
    fn names_the_page_uses() {
        assert_eq!(parse("main"), Some(Network::Main));
        assert_eq!(parse("devnet"), Some(Network::Devnet));
        assert_eq!(parse("testnet"), Some(Network::Devnet));
        assert_eq!(parse("regtest"), None);
        assert_eq!(parse(""), None);
        assert_eq!(id(Network::Devnet), "devnet");
    }
}
