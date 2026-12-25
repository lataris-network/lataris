//! The wallet service in the app: the light client as its node, the service on top of it, and the
//! threads that keep both going. Everything is kept in the app's private storage.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use ltr_light::{Light, LightConfig, LightNode};
use ltr_primitives::Network;
use ltr_rpc::Auth;
use ltr_wallet::WalletOptions;
use ltr_wallet_api::swap::SwapConfig;
use ltr_walletd::service::{Service, ServiceConfig};
use ltr_walletd::web::WebConfig;

use crate::swaps;

/// How long the service waits between asking the node, when nothing wakes it earlier.
const POLL: std::time::Duration = std::time::Duration::from_secs(5);
/// The user name of the in-process JSON-RPC API.
const API_USER: &str = "app";

/// Where the app connects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The network: main, or the public test network, `Devnet` (shown as Testnet).
    pub network: Network,
    /// With these only (no seeds, no learned addresses); empty: the network's seeds.
    pub peers: Vec<SocketAddr>,
}

impl Target {
    /// `network` through its DNS seeds.
    pub fn on(network: Network) -> Self {
        Self {
            network,
            peers: Vec::new(),
        }
    }

    /// What this build connects to: the network the app is on ([`crate::network::load`]: main for a
    /// new install, testnet for one that has testnet data and no choice, else the user's choice) through
    /// its seeds. A build with the `smoke` feature may name regtest peers when it is built
    /// (`LATARIS_SMOKE_PEER=10.0.2.2:18444,10.0.2.2:18445`); without the feature there is no such code,
    /// so a release build cannot be pointed anywhere.
    pub fn for_build(files: &Path) -> Self {
        #[cfg(feature = "smoke")]
        if let Some(t) = Self::smoke(
            option_env!("LATARIS_SMOKE_PEER"),
            option_env!("LATARIS_SMOKE_NETWORK"),
        ) {
            return t;
        }
        Self::on(crate::network::load(files))
    }

    /// Whether Settings may switch this target to another network: not one pinned to named peers
    /// (the smoke build's).
    pub fn selectable(&self) -> bool {
        self.peers.is_empty() && crate::network::CHOICES.contains(&self.network)
    }

    /// The smoke build's target from its peer addresses (`host:port,host:port`: the light client
    /// cross-checks filters across at least two peers, so the test runs two regtest nodes) and
    /// its network name.
    #[cfg(feature = "smoke")]
    fn smoke(peers: Option<&str>, network: Option<&str>) -> Option<Self> {
        let peers = peers?
            .split(',')
            .map(|p| p.trim().parse::<SocketAddr>().ok())
            .collect::<Option<Vec<_>>>()?;
        let network = match network.unwrap_or("regtest") {
            "regtest" => Network::Regtest,
            "devnet" | "testnet" => Network::Devnet,
            _ => return None,
        };
        tracing::warn!("{SMOKE_MARKER}: connecting to {peers:?} on {network:?} only");
        Some(Self { network, peers })
    }
}

/// Logged (and so present in the library) by a smoke build only; the release check looks for it.
#[cfg(feature = "smoke")]
pub const SMOKE_MARKER: &str = "LATARIS-SMOKE-OVERRIDE";

/// The running parts.
pub struct Running {
    /// The wallet service.
    pub service: Arc<Service>,
    /// The light client the service runs on: stopped with the service when the network is switched. None in the
    /// offline signer mode ([`start_offline`]).
    pub light: Option<Arc<Light>>,
    /// The router of the service's routes.
    pub router: axum::Router,
    /// The `Authorization` value of the service's cookie-style JSON-RPC API (this process only).
    pub authorization: String,
}

impl Running {
    /// Stop the service's threads and the light client (a switch to another network, or the app's exit):
    /// the light client's connections close and its thread ends before this returns.
    pub fn stop(&self) {
        self.service.stop();
        if let Some(l) = &self.light {
            l.shutdown();
        }
    }
}

/// How long a switch of network waits for the service it stopped to go ([`wait_gone`]).
pub const GONE_WITHIN: std::time::Duration = std::time::Duration::from_secs(30);

/// A wallet service that is being stopped: the service, and the wallet folder it locks ([`going`]).
pub struct Going {
    service: std::sync::Weak<Service>,
    dir: std::path::PathBuf,
}

/// Note `service` before it is stopped and let go of, for [`wait_gone`].
pub fn going(service: &Arc<Service>) -> Going {
    Going {
        service: Arc::downgrade(service),
        dir: service.dir().to_path_buf(),
    }
}

/// Wait until the stopped service is dropped and its wallet folder is free, at most `limit`, and say whether it
/// is. The folder is locked until then (one service per wallet folder), and the service's threads let go of it
/// only when they have seen the stop: a start on the same network must wait for that. The last holder drops the
/// service on its own thread, and the folder's lock is the last thing that drop lets go of, after the count of
/// holders is already zero: so the count alone is not enough, and the lock itself is tried too.
pub fn wait_gone(going: &Going, limit: std::time::Duration) -> bool {
    let end = std::time::Instant::now() + limit;
    while going.service.strong_count() > 0 || !folder_free(&going.dir) {
        if std::time::Instant::now() >= end {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    true
}

/// Whether no service holds the lock of the wallet folder `dir` (`ltr-walletd`'s `.lock` file in it): taken for
/// a moment and let go of again. A folder without the file, or one that cannot be tried, counts as free: the
/// start that follows says what is wrong with it.
fn folder_free(dir: &Path) -> bool {
    match std::fs::File::options().write(true).open(dir.join(".lock")) {
        Ok(lock) => !matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
        Err(_) => true,
    }
}

/// Start the light client and the wallet service with their files under `files`.
pub fn start(files: &Path, target: &Target) -> Result<Running, String> {
    start_with(files, target, WalletOptions::default())
}

/// [`start`] with wallet `options` (tests: a quick key derivation on regtest).
pub fn start_with(
    files: &Path,
    target: &Target,
    options: WalletOptions,
) -> Result<Running, String> {
    start_with_swaps(files, target, options, swaps::config(target.network))
}

/// [`start_with`] with the swaps' settings `swap_config` instead of the network's
/// ([`swaps::config`]): the swap end-to-end test gives regtest's Bitcoin servers and maker.
pub fn start_with_swaps(
    files: &Path,
    target: &Target,
    options: WalletOptions,
    swap_config: SwapConfig,
) -> Result<Running, String> {
    if let Some(why) = crate::network::refused(target.network) {
        return Err(why.to_owned());
    }
    // The light client checks RandomX-LTR on its window and samples (docs/LIGHT.md): without an engine it accepts
    // no header at all.
    crate::pow::install().map_err(|e| format!("proof of work: {e}"))?;
    let mut light = LightConfig::new(
        target.network,
        files.join("light").join(target.network.name()),
    );
    // A phone has less memory to spare than the library's defaults (32 MiB of filters, 64 MiB of blocks).
    light.filter_cache_bytes = 16 << 20;
    light.block_cache_bytes = 16 << 20;
    if !target.peers.is_empty() {
        light.connect.clone_from(&target.peers);
        light.dns_seeds.clear();
        light.fixed_seeds.clear();
    }
    let light = Arc::new(Light::start(light).map_err(|e| format!("the light client: {e}"))?);
    // Its fee rate is the wallet service's (src/swaps.rs), not the relay floor.
    let node = LightNode::with_fees(Arc::clone(&light), swaps::fee_oracle(target.network));
    let config = ServiceConfig {
        network: target.network,
        dir: wallet_dir(files, target.network),
        options,
        poll: POLL,
    };
    let service = Arc::new(Service::open(config, node.clone())?);
    // Wrong passwords stay counted across a force-stop: the count is kept in the app's private storage
    // (security review C, L6).
    service
        .passwords()
        .keep_in(&attempts_file(files, target.network))
        .map_err(|e| format!("the count of wrong passwords: {e}"))?;
    // Swaps (docs/SWAPS.md), as the desktop's wallet service runs them: the same runtime, sources
    // and lock rules, stepped on the `wallet-swaps` thread.
    service.attach_swaps(swap_config);
    let weak = Arc::downgrade(&service);
    node.follow_wallet(move || weak.upgrade()?.wallet());
    spawn_threads(&service).map_err(|e| format!("threads: {e}"))?;

    routed(service, Some(light))
}

/// The router of `service`'s routes, with a random password of its own for the in-process JSON-RPC API.
fn routed(service: Arc<Service>, light: Option<Arc<Light>>) -> Result<Running, String> {
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).map_err(|e| format!("no randomness: {e}"))?;
    let password = hex::encode(secret);
    let auth = Arc::new(Auth::user_password(API_USER, &password));
    let router = ltr_walletd::router(
        Arc::clone(&service),
        auth,
        WebConfig {
            dir: None,
            extra_hosts: Vec::new(),
            port: 0,
        },
    );
    Ok(Running {
        service,
        light,
        router,
        authorization: Auth::header_for(API_USER, &password),
    })
}

/// The keys an offline signer derives and recognises on each chain, from index 0: its key pool (the wallet's
/// lookahead in this mode). It exports no key past them ([`crate::signer`]), so every change output a watch-only
/// wallet made from its exports builds pays a key it recognises (docs/SIGNER.md, section 5).
pub const SIGNER_KEYS: u32 = 1_000;

/// The offline signer (docs/ANDROID.md, "Offline signer"): the wallet service over no node
/// ([`ltr_walletd::offline::OfflineNode`]), in the same wallet folder as the online mode on `network`. No light
/// client, no proof-of-work engine, no swaps, and of the service's threads only the unlock timer: nothing here opens
/// a socket or asks the network anything. Its wallets keep [`SIGNER_KEYS`] keys on each chain.
pub fn start_offline(files: &Path, network: Network) -> Result<Running, String> {
    start_offline_with(
        files,
        network,
        WalletOptions {
            lookahead: SIGNER_KEYS,
            ..WalletOptions::default()
        },
    )
}

/// [`start_offline`] with wallet `options` (tests: a quick key derivation, a smaller key pool).
pub fn start_offline_with(
    files: &Path,
    network: Network,
    options: WalletOptions,
) -> Result<Running, String> {
    if let Some(why) = crate::network::refused(network) {
        return Err(why.to_owned());
    }
    let config = ServiceConfig {
        network,
        dir: wallet_dir(files, network),
        options,
        poll: POLL,
    };
    let service = Arc::new(Service::open(
        config,
        ltr_walletd::offline::OfflineNode::new(network),
    )?);
    service
        .passwords()
        .keep_in(&attempts_file(files, network))
        .map_err(|e| format!("the count of wrong passwords: {e}"))?;
    // Only the unlock timer: the keys leave memory at the unlock's deadline. No sync, no events, no swaps.
    let s = Arc::clone(&service);
    std::thread::Builder::new()
        .name("wallet-unlock-timer".into())
        .spawn(move || s.run_unlock_timer())
        .map_err(|e| format!("threads: {e}"))?;
    routed(service, None)
}

/// The wallet's directory for `network`.
fn wallet_dir(files: &Path, network: Network) -> std::path::PathBuf {
    files.join("wallet").join(network.name())
}

/// The name of a wallet's secrets file in its folder: there only for a wallet that holds keys (an HD wallet, or a
/// multisig cosigner's), not for a watch-only one.
pub const SECRETS_FILE: &str = "wallet.ltw";

/// The wallet's secrets file for `network` (biometric unlock is bound to it).
pub fn wallet_file(files: &Path, network: Network) -> std::path::PathBuf {
    wallet_dir(files, network).join(SECRETS_FILE)
}

/// Where the wallet service keeps its count of wrong passwords for `network`: beside the wallet's
/// directory, in the app's private storage.
fn attempts_file(files: &Path, network: Network) -> std::path::PathBuf {
    files
        .join("wallet")
        .join(format!("{}.attempts", network.name()))
}

/// The service's sync thread, the node's event follower, the unlock timer and the swaps' steps.
fn spawn_threads(service: &Arc<Service>) -> std::io::Result<()> {
    let s = Arc::clone(service);
    std::thread::Builder::new()
        .name("wallet-sync".into())
        .spawn(move || s.run_sync_loop())?;
    let s = Arc::clone(service);
    std::thread::Builder::new()
        .name("wallet-events".into())
        .spawn(move || s.run_event_loop())?;
    let s = Arc::clone(service);
    std::thread::Builder::new()
        .name("wallet-unlock-timer".into())
        .spawn(move || s.run_unlock_timer())?;
    let s = Arc::clone(service);
    std::thread::Builder::new()
        .name("wallet-swaps".into())
        .spawn(move || s.run_swap_loop())?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[cfg(feature = "signer-preview")]
    #[test]
    fn the_signer_preview_starts_nothing_on_main() {
        let dir = tempfile::tempdir().unwrap();
        for started in [
            start(dir.path(), &Target::on(Network::Main)),
            start_offline(dir.path(), Network::Main),
        ] {
            assert!(started.is_err_and(|e| e.contains("testnet only")));
        }
        assert!(!dir.path().join("wallet").exists(), "nothing was made");
        assert_eq!(Target::for_build(dir.path()), Target::on(Network::Devnet));
    }

    #[cfg(not(feature = "signer-preview"))]
    #[test]
    fn a_new_install_connects_to_main_through_its_seeds() {
        let dir = tempfile::tempdir().unwrap();
        let t = Target::for_build(dir.path());
        #[cfg(not(feature = "smoke"))]
        {
            assert_eq!(t, Target::on(Network::Main));
            assert!(t.selectable());
        }
        #[cfg(feature = "smoke")]
        let _ = t;
        assert_eq!(Target::on(Network::Main).peers, Vec::new());
    }

    #[test]
    fn an_install_that_chose_or_kept_the_testnet_connects_to_it() {
        let dir = tempfile::tempdir().unwrap();
        crate::network::save(dir.path(), Network::Devnet).unwrap();
        #[cfg(not(feature = "smoke"))]
        assert_eq!(Target::for_build(dir.path()), Target::on(Network::Devnet));
        // No choice, but a testnet wallet from before the choice existed.
        let old = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(old.path().join("wallet").join("devnet")).unwrap();
        #[cfg(not(feature = "smoke"))]
        assert_eq!(Target::for_build(old.path()), Target::on(Network::Devnet));
    }

    #[test]
    fn only_a_target_on_a_chosen_network_with_its_seeds_is_switchable() {
        assert!(Target::on(Network::Main).selectable());
        assert!(Target::on(Network::Devnet).selectable());
        assert!(!Target::on(Network::Regtest).selectable());
        let pinned = Target {
            network: Network::Devnet,
            peers: vec!["127.0.0.1:9".parse().unwrap()],
        };
        assert!(!pinned.selectable());
    }

    #[test]
    fn each_network_keeps_its_own_files() {
        let files = Path::new("/data/data/org.lataris.wallet/files");
        assert_ne!(
            wallet_file(files, Network::Main),
            wallet_file(files, Network::Devnet)
        );
        assert_eq!(
            wallet_file(files, Network::Main),
            files.join("wallet").join("main").join("wallet.ltw")
        );
        assert_ne!(
            attempts_file(files, Network::Main),
            attempts_file(files, Network::Devnet)
        );
        assert_ne!(
            crate::biometric::file_for(files, Network::Main),
            crate::biometric::file_for(files, Network::Devnet)
        );
    }

    #[test]
    fn the_password_count_is_kept_in_private_storage() {
        let files = Path::new("/data/data/org.lataris.wallet/files");
        assert_eq!(
            attempts_file(files, Network::Devnet),
            files.join("wallet").join("devnet.attempts")
        );
    }

    #[test]
    fn biometric_unlock_is_bound_to_the_wallet_s_secrets_file() {
        let files = Path::new("/data/data/org.lataris.wallet/files");
        assert_eq!(
            wallet_file(files, Network::Devnet),
            files.join("wallet").join("devnet").join("wallet.ltw")
        );
    }

    #[test]
    fn the_app_runs_swaps_with_the_desktop_app_s_sources() {
        // The testnet, pointed at a port where nothing listens: no seed is asked.
        let dir = tempfile::tempdir().unwrap();
        let target = Target {
            network: Network::Devnet,
            peers: vec!["127.0.0.1:9".parse().unwrap()],
        };
        let r = start_with(dir.path(), &target, crate::bridge::tests::quick()).unwrap();
        assert!(r.service.swaps().is_some());
        let info =
            ltr_walletd::methods::call(&r.service, "getswapinfo", &serde_json::json!([])).unwrap();
        // Past the fee check and the Bitcoin sources: only a wallet is missing.
        assert_eq!(info["reason"], "no_wallet", "{info}");
        assert_eq!(info["bitcoin_network"], "signet", "{info}");
        assert_eq!(info["ethereum_network"], "sepolia", "{info}");
        r.stop();
    }

    #[test]
    fn on_main_swaps_read_bitcoin_and_ethereum_mainnet() {
        let dir = tempfile::tempdir().unwrap();
        let target = Target {
            network: Network::Main,
            peers: vec!["127.0.0.1:9".parse().unwrap()],
        };
        let r = start_with(dir.path(), &target, crate::bridge::tests::quick()).unwrap();
        let info =
            ltr_walletd::methods::call(&r.service, "getswapinfo", &serde_json::json!([])).unwrap();
        assert_eq!(info["network"], "main", "{info}");
        assert_eq!(info["reason"], "no_wallet", "{info}");
        assert_eq!(info["bitcoin_network"], "main", "{info}");
        assert_eq!(info["ethereum_network"], "mainnet", "{info}");
        r.stop();
    }

    #[test]
    fn switching_networks_leaves_each_wallet_where_it_was() {
        // One folder, main and then the testnet: each keeps its own light client and wallet folders.
        let dir = tempfile::tempdir().unwrap();
        let peers = vec!["127.0.0.1:9".parse().unwrap()];
        for network in [Network::Main, Network::Devnet, Network::Main] {
            let target = Target {
                network,
                peers: peers.clone(),
            };
            let r = start_with(dir.path(), &target, crate::bridge::tests::quick()).unwrap();
            assert_eq!(r.service.node().network().unwrap(), network);
            r.stop();
            let gone = going(&r.service);
            drop(r);
            assert!(wait_gone(&gone, GONE_WITHIN), "{network:?}'s service goes");
        }
        for name in ["main", "devnet"] {
            assert!(dir.path().join("light").join(name).is_dir(), "{name}");
            assert!(dir.path().join("wallet").join(name).is_dir(), "{name}");
        }
    }

    #[test]
    fn a_folder_is_free_only_when_nothing_holds_its_lock() {
        let dir = tempfile::tempdir().unwrap();
        assert!(folder_free(dir.path()), "no lock file yet");
        let held = std::fs::File::create(dir.path().join(".lock")).unwrap();
        held.try_lock().unwrap();
        assert!(!folder_free(dir.path()), "held by a service");
        drop(held);
        assert!(folder_free(dir.path()));
        assert!(folder_free(dir.path()), "the probe keeps nothing");
    }

    #[test]
    fn without_a_wallet_service_the_fee_rate_is_ten_times_the_floor() {
        // Regtest names no wallet service (docs/LIGHT.md, "Fee rates").
        let dir = tempfile::tempdir().unwrap();
        let target = Target {
            network: Network::Regtest,
            peers: Vec::new(),
        };
        let r = start_with(dir.path(), &target, crate::bridge::tests::quick()).unwrap();
        assert_eq!(r.service.node().fee_rate(6), Some(10));
        let info =
            ltr_walletd::methods::call(&r.service, "getswapinfo", &serde_json::json!([])).unwrap();
        assert_eq!(info["reason"], "no_bitcoin_sources", "{info}");
        r.stop();
    }

    #[cfg(feature = "smoke")]
    #[test]
    fn the_smoke_target_names_its_regtest_peers() {
        let t = Target::smoke(Some("10.0.2.2:18444, 10.0.2.2:18445"), None).unwrap();
        assert_eq!(t.network, Network::Regtest);
        assert_eq!(
            t.peers,
            vec![
                "10.0.2.2:18444".parse().unwrap(),
                "10.0.2.2:18445".parse().unwrap()
            ]
        );
        assert_eq!(Target::smoke(Some("10.0.2.2:1,nonsense"), None), None);
        assert_eq!(Target::smoke(None, None), None);
        assert_eq!(Target::smoke(Some("10.0.2.2:1"), Some("main")), None);
    }
}
