//! Swaps in the app (docs/SWAPS.md; docs/ANDROID.md, "Swaps"): the wallet service's swap runtime,
//! as on the desktop, with the light client's fee rate from the wallet service.
//!
//! - **Bitcoin**: on main, two Bitcoin main-network Esplora servers of independent operators; on the
//!   testnet, two signet ones; none on regtest (its Bitcoin is the developer's own).
//! - **Ethereum** (the ETH and USDC pairs): on main, three Ethereum main-network JSON-RPC operators; on the
//!   testnet, three Sepolia ones; and the `SwapLock` deployment the release pins
//!   (`ltr_swap::eth::release`). None is pinned on main yet, so the Ethereum pairs show as not open there
//!   until a release pins one. The user's Ethereum address is asked on the swap screen when a swap
//!   starts (`startswap`'s `eth_address`).
//! - **Lataris fees** (security review C, L9): the light client sees no mempool, so it asks the
//!   wallet service of its network for its fee rate ([`fee_oracle`]; ltr-light's `fees`: bounded by
//!   the relay floor and the wallet's cap, a fallback of ten times the floor while it does not
//!   answer). With that rate a swap's lock, claims and refunds can outbid congestion, so the runtime is
//!   built with `lataris_fee_estimates` on.
//!
//! These are the desktop app's values per network (`apps/desktop/src-tauri/src/config.rs`); a test checks
//! each list against its source, so the two apps cannot drift apart. The app has no Settings screen for
//! them: a change comes with a release.

use std::sync::Arc;

use ltr_light::fees::{FeeOracle, FeePolicy, Fetch};
use ltr_primitives::Network;
use ltr_swap::http::{Http, Request, Response, UreqHttp};
use ltr_wallet_api::swap::config::DEFAULT_STEP;
use ltr_wallet_api::swap::{BitcoinSources, EthereumSources, SwapConfig};

/// The Bitcoin signet servers the testnet's swaps read: two Esplora APIs of independent
/// operators (mempool.space and Blockstream), the desktop app's defaults.
pub const TESTNET_SWAP_ESPLORA: [&str; 2] = [
    "https://mempool.space/signet/api",
    "https://blockstream.info/signet/api",
];

/// The Bitcoin main-network servers main's swaps read: three independent operators' Esplora APIs,
/// the desktop app's defaults (checked there with real read-only requests; three, so the fee
/// median is a real middle: review F, L3).
pub const MAIN_SWAP_ESPLORA: [&str; 3] = [
    "https://mempool.space/api",
    "https://blockstream.info/api",
    "https://mempool.emzy.de/api",
];

/// The Sepolia JSON-RPC servers the testnet's Ethereum pairs read: three public endpoints of
/// independent operators (Allnodes' `PublicNode`, Tenderly and Automata's 1RPC), the desktop app's
/// defaults; three, so the medians of fees and estimates are a real middle (review E, M1).
pub const TESTNET_SWAP_ETH_RPC: [&str; 3] = [
    "https://ethereum-sepolia-rpc.publicnode.com",
    "https://sepolia.gateway.tenderly.co",
    "https://1rpc.io/sepolia",
];

/// The Ethereum main-network JSON-RPC servers main's Ethereum pairs read: three public endpoints of
/// independent operators (Allnodes' `PublicNode`, Tenderly and dRPC), the desktop app's defaults.
pub const MAIN_SWAP_ETH_RPC: [&str; 3] = [
    "https://ethereum-rpc.publicnode.com",
    "https://mainnet.gateway.tenderly.co",
    "https://eth.drpc.org",
];

/// Main's wallet service (`ltr-explorer --wallet-api` of the main deployment, on the browser wallet's own
/// origin, wallet.lataris.com; docs/EXPLORER.md, "The wallet service"): the light client reads its
/// `GET /fees`.
pub const MAIN_WALLET_SERVICE: &str = "https://wallet.lataris.com/api/wallet/v1";

/// The testnet's wallet service (testnet-wallet.lataris.com, `WALLET_HOST` of `contrib/deploy`).
pub const TESTNET_WALLET_SERVICE: &str = "https://testnet-wallet.lataris.com/api/wallet/v1";

/// The list for `network` of `main` and `testnet`; none on regtest.
fn per_network(network: Network, main: &[&str], testnet: &[&str]) -> Vec<String> {
    let list = match network {
        Network::Main => main,
        Network::Devnet => testnet,
        Network::Regtest => &[],
    };
    list.iter().map(|u| (*u).to_owned()).collect()
}

/// The Bitcoin Esplora servers swaps read on `network`.
pub fn esplora(network: Network) -> Vec<String> {
    per_network(network, &MAIN_SWAP_ESPLORA, &TESTNET_SWAP_ESPLORA)
}

/// The Ethereum JSON-RPC servers the Ethereum pairs read on `network`.
pub fn eth_rpc(network: Network) -> Vec<String> {
    per_network(network, &MAIN_SWAP_ETH_RPC, &TESTNET_SWAP_ETH_RPC)
}

/// The wallet services the light client asks for its fee rate on `network`: its own; none on regtest
/// (the rate is then the fallback).
pub fn wallet_services(network: Network) -> Vec<String> {
    per_network(network, &[MAIN_WALLET_SERVICE], &[TESTNET_WALLET_SERVICE])
}

/// The swap settings of the app's wallet service on `network`.
pub fn config(network: Network) -> SwapConfig {
    let esplora = esplora(network);
    SwapConfig {
        bitcoin: if esplora.is_empty() {
            BitcoinSources::None
        } else {
            BitcoinSources::Esplora(esplora)
        },
        ethereum: EthereumSources {
            rpc: eth_rpc(network),
            // None: the swap runtime uses the release's own pin (`ltr_swap::eth::release`), as the
            // desktop app does; the Ethereum pairs stay unavailable on a network until the release
            // pins an address for it.
            deployment: None,
        },
        makers: Vec::new(),
        step_every: DEFAULT_STEP,
        lataris_fee_estimates: true,
        proxy: None,
    }
}

/// The light client's fee rate source on `network`: the wallet service, over HTTPS.
pub fn fee_oracle(network: Network) -> FeeOracle {
    FeeOracle::new(
        wallet_services(network),
        https_fetch(),
        FeePolicy::default(),
    )
}

/// A GET of an `https://` URL through `ltr-swap`'s client (rustls, the Mozilla roots, no
/// redirect followed); anything else is refused before a connection is made.
fn https_fetch() -> Fetch {
    let http = UreqHttp::new(false);
    Arc::new(move |url: &str| {
        http.send(&Request::get(url))
            .and_then(Response::ok)
            .map_err(|e| e.to_string())
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use ltr_wallet_api::swap::BitcoinSources;

    /// The desktop app's swap settings, as its source writes them.
    const DESKTOP_CONFIG: &str = include_str!("../../../desktop/src-tauri/src/config.rs");
    /// The deploy kit's names (`contrib/deploy/README.md`): the hosts the wallet services answer on.
    const DEPLOY_KIT: &str = include_str!("../../../../contrib/deploy/README.md");

    fn owned(urls: &[&str]) -> Vec<String> {
        urls.iter().map(|u| (*u).to_owned()).collect()
    }

    /// The URLs of the desktop's `pub const <name>: [&str; N] = [ … ];`.
    fn desktop_list(name: &str) -> Vec<String> {
        let at = DESKTOP_CONFIG
            .find(&format!("pub const {name}:"))
            .unwrap_or_else(|| panic!("the desktop app has no {name}"));
        let rest = &DESKTOP_CONFIG[at..];
        let body = &rest[rest.find('=').unwrap() + 1..];
        let body = &body[..body.find("];").unwrap()];
        body.split('"')
            .enumerate()
            .filter(|(i, _)| i % 2 == 1)
            .map(|(_, u)| u.to_owned())
            .collect()
    }

    #[test]
    fn main_reads_bitcoin_from_three_mainnet_servers_of_different_operators() {
        assert_eq!(
            config(Network::Main).bitcoin,
            BitcoinSources::Esplora(owned(&MAIN_SWAP_ESPLORA))
        );
        let hosts: Vec<&str> = MAIN_SWAP_ESPLORA
            .iter()
            .map(|u| u.split('/').nth(2).unwrap())
            .collect();
        assert_eq!(
            hosts,
            ["mempool.space", "blockstream.info", "mempool.emzy.de"]
        );
        // Not signet's: a swap on main never reads a test chain.
        assert!(MAIN_SWAP_ESPLORA.iter().all(|u| !u.contains("signet")));
    }

    #[test]
    fn the_testnet_reads_bitcoin_from_two_signet_servers_of_different_operators() {
        assert_eq!(
            config(Network::Devnet).bitcoin,
            BitcoinSources::Esplora(owned(&TESTNET_SWAP_ESPLORA))
        );
        assert!(TESTNET_SWAP_ESPLORA.iter().all(|u| u.contains("signet")));
    }

    #[test]
    fn main_reads_ethereum_from_three_mainnet_operators_and_pins_no_deployment_yet() {
        let c = config(Network::Main);
        assert_eq!(c.ethereum.rpc, owned(&MAIN_SWAP_ETH_RPC));
        assert_eq!(c.ethereum.rpc.len(), 3);
        // The release's own pin decides; none is pinned on main, so the Ethereum pairs are not open there.
        assert_eq!(c.ethereum.deployment, None);
        assert!(
            ltr_swap::eth::release::pinned_deployment(ltr_swap::eth::EvmNetwork::Mainnet).is_none()
        );
    }

    #[test]
    fn the_testnet_reads_ethereum_from_three_sepolia_operators() {
        let c = config(Network::Devnet);
        assert_eq!(c.ethereum.rpc, owned(&TESTNET_SWAP_ETH_RPC));
        assert_eq!(c.ethereum.deployment, None);
    }

    #[test]
    fn regtest_has_no_swap_source() {
        let c = config(Network::Regtest);
        assert_eq!(c.bitcoin, BitcoinSources::None);
        assert_eq!(c.ethereum.rpc, Vec::<String>::new());
        assert_eq!(c.ethereum.deployment, None);
    }

    #[test]
    fn swaps_run_with_the_light_client_s_fee_rate() {
        // Review C, L9 is met by the wallet service's fee rate (ltr-light's fees, docs/ANDROID.md).
        for network in [Network::Main, Network::Devnet, Network::Regtest] {
            assert!(config(network).lataris_fee_estimates, "{network:?}");
        }
    }

    #[test]
    fn the_sources_are_the_desktop_app_s_on_every_network() {
        for (name, ours) in [
            ("TESTNET_SWAP_ESPLORA", TESTNET_SWAP_ESPLORA.as_slice()),
            ("MAIN_SWAP_ESPLORA", MAIN_SWAP_ESPLORA.as_slice()),
            ("TESTNET_SWAP_ETH_RPC", TESTNET_SWAP_ETH_RPC.as_slice()),
            ("MAIN_SWAP_ETH_RPC", MAIN_SWAP_ETH_RPC.as_slice()),
        ] {
            assert_eq!(desktop_list(name), owned(ours), "{name}");
        }
        // And the lists the app hands the runtime are those, per network.
        assert_eq!(esplora(Network::Main), desktop_list("MAIN_SWAP_ESPLORA"));
        assert_eq!(
            esplora(Network::Devnet),
            desktop_list("TESTNET_SWAP_ESPLORA")
        );
        assert_eq!(eth_rpc(Network::Main), desktop_list("MAIN_SWAP_ETH_RPC"));
        assert_eq!(
            eth_rpc(Network::Devnet),
            desktop_list("TESTNET_SWAP_ETH_RPC")
        );
    }

    #[test]
    fn the_fee_rate_comes_from_the_wallet_service_of_the_network_over_https() {
        assert_eq!(
            wallet_services(Network::Main),
            vec!["https://wallet.lataris.com/api/wallet/v1".to_owned()]
        );
        assert_eq!(
            wallet_services(Network::Devnet),
            vec!["https://testnet-wallet.lataris.com/api/wallet/v1".to_owned()]
        );
        for url in [MAIN_WALLET_SERVICE, TESTNET_WALLET_SERVICE] {
            assert!(url.starts_with("https://"));
            assert!(url.ends_with("/api/wallet/v1"));
        }
        // Regtest has none: its rate is the fallback.
        assert_eq!(wallet_services(Network::Regtest), Vec::<String>::new());
    }

    #[test]
    fn the_wallet_service_hosts_are_the_deploy_kit_s() {
        // The DNS table: wallet.<DOMAIN> is main's browser wallet, testnet-wallet.<DOMAIN> the testnet's.
        assert!(
            DEPLOY_KIT.contains("| `wallet.lataris.com` | A, AAAA | `<explorer>` | main "),
            "main's wallet host"
        );
        assert!(
            DEPLOY_KIT
                .contains("| `testnet-wallet.lataris.com` | A, AAAA | `<explorer>` | testnet "),
            "the testnet's wallet host"
        );
        assert!(MAIN_WALLET_SERVICE.starts_with("https://wallet.lataris.com/"));
        assert!(TESTNET_WALLET_SERVICE.starts_with("https://testnet-wallet.lataris.com/"));
    }

    #[test]
    fn the_fee_fetch_refuses_plain_http() {
        let e = https_fetch()("http://wallet.example/api/wallet/v1/fees").unwrap_err();
        assert!(e.contains("not https"), "{e}");
    }
}
