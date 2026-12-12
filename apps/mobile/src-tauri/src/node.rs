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

/// How long the service waits between asking the node, when nothing wakes it earlier.
const POLL: std::time::Duration = std::time::Duration::from_secs(5);
/// The user name of the in-process JSON-RPC API.
const API_USER: &str = "app";

/// Where the app connects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The network. The public test network is `Devnet` (shown as Testnet).
    pub network: Network,
    /// With these only (no seeds, no learned addresses); empty: the network's seeds.
    pub peers: Vec<SocketAddr>,
}

impl Target {
    /// What a release build connects to: the public test network through its seeds.
    pub fn release() -> Self {
        Self {
            network: Network::Devnet,
            peers: Vec::new(),
        }
    }

    /// What this build connects to. A build with the `smoke` feature may name one regtest peer
    /// when it is built (`LATARIS_SMOKE_PEER=10.0.2.2:18444,10.0.2.2:18445`); without the feature there is no
    /// such code, so a release build cannot be pointed anywhere.
    pub fn for_build() -> Self {
        #[cfg(feature = "smoke")]
        if let Some(t) = Self::smoke(
            option_env!("LATARIS_SMOKE_PEER"),
            option_env!("LATARIS_SMOKE_NETWORK"),
        ) {
            return t;
        }
        Self::release()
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
    /// The router of the service's routes.
    pub router: axum::Router,
    /// The `Authorization` value of the service's cookie-style JSON-RPC API (this process only).
    pub authorization: String,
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
    let node = LightNode::new(Arc::clone(&light));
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
    service.attach_swaps(swap_config());
    let weak = Arc::downgrade(&service);
    node.follow_wallet(move || weak.upgrade()?.wallet());
    spawn_threads(&service).map_err(|e| format!("threads: {e}"))?;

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
        router,
        authorization: Auth::header_for(API_USER, &password),
    })
}

/// The wallet's directory for `network`.
fn wallet_dir(files: &Path, network: Network) -> std::path::PathBuf {
    files.join("wallet").join(network.name())
}

/// The wallet's secrets file for `network` (biometric unlock is bound to it).
pub fn wallet_file(files: &Path, network: Network) -> std::path::PathBuf {
    wallet_dir(files, network).join("wallet.ltw")
}

/// Where the wallet service keeps its count of wrong passwords for `network`: beside the wallet's
/// directory, in the app's private storage.
fn attempts_file(files: &Path, network: Network) -> std::path::PathBuf {
    files
        .join("wallet")
        .join(format!("{}.attempts", network.name()))
}

/// Swaps (docs/SWAPS.md): the desktop wallet service's runtime, here too, refused for now. The light
/// client's fee rate is the relay floor (it sees no mempool to estimate from), so a swap's lock and
/// claims could not outbid congestion: swaps say `no_fee_estimates`, whatever Bitcoin sources a
/// release names, until the app has a fee source (security review C, L9; docs/ANDROID.md). The app
/// names no Bitcoin source either, so the Swap tab stays hidden.
fn swap_config() -> SwapConfig {
    SwapConfig {
        lataris_fee_estimates: false,
        ..SwapConfig::none()
    }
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
mod tests {
    use super::*;

    #[test]
    fn a_release_build_connects_to_the_testnet_seeds() {
        let t = Target::for_build();
        #[cfg(not(feature = "smoke"))]
        assert_eq!(t, Target::release());
        #[cfg(feature = "smoke")]
        let _ = t;
        assert_eq!(Target::release().network, Network::Devnet);
        assert_eq!(Target::release().peers.len(), 0);
    }

    #[test]
    fn swaps_run_here_with_no_bitcoin_source_yet() {
        assert_eq!(
            swap_config().bitcoin,
            ltr_wallet_api::swap::BitcoinSources::None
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
    fn swaps_are_refused_until_the_app_has_a_fee_source() {
        // Review C, L9: the light client's fee rate is the relay floor (docs/ANDROID.md).
        assert!(!swap_config().lataris_fee_estimates);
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
