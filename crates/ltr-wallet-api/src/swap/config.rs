//! How a wallet service reaches the other chain and the makers (docs/SWAPS.md, "Chain access").

use std::time::Duration;

use ltr_primitives::Network;
use ltr_swap::net::{BtcNetwork, SwapNetworks};

/// Where Bitcoin is read (design §6): the user's own `bitcoind`, or at least two independent
/// Esplora servers checked against each other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BitcoinSources {
    /// None given: swaps are not available.
    None,
    /// Esplora servers (at least two, of independent operators).
    Esplora(Vec<String>),
    /// The user's own `bitcoind` (`txindex=1`, `blockfilterindex=1`), with `user:password`.
    Bitcoind {
        /// Its RPC URL.
        url: String,
        /// `user:password`.
        auth: String,
    },
}

/// The swap settings of a wallet service.
#[derive(Clone, Debug)]
pub struct SwapConfig {
    /// Bitcoin.
    pub bitcoin: BitcoinSources,
    /// Makers given to the service (beside the built-in list and those the user adds).
    pub makers: Vec<String>,
    /// How often open swaps are stepped.
    pub step_every: Duration,
    /// Whether the node the wallet follows estimates Lataris fee rates. A light client does not:
    /// its rate is the relay floor, so a swap's lock and claims could not outbid congestion, and
    /// swaps are refused (`no_fee_estimates`) until a host has a fee source (security review C,
    /// L9; docs/ANDROID.md).
    pub lataris_fee_estimates: bool,
}

/// The default interval between steps of open swaps.
pub const DEFAULT_STEP: Duration = Duration::from_secs(20);

impl SwapConfig {
    /// No Bitcoin source and no extra maker: swaps are unavailable until Bitcoin sources are
    /// given.
    pub const fn none() -> Self {
        Self {
            bitcoin: BitcoinSources::None,
            makers: Vec::new(),
            step_every: DEFAULT_STEP,
            lataris_fee_estimates: true,
        }
    }
}

/// The Bitcoin network a Lataris network swaps with: the public testnet with signet, regtest
/// with regtest, main with main.
pub const fn networks_for(network: Network) -> SwapNetworks {
    SwapNetworks {
        lataris: network,
        bitcoin: match network {
            Network::Main => BtcNetwork::Main,
            Network::Devnet => BtcNetwork::Signet,
            Network::Regtest => BtcNetwork::Regtest,
        },
    }
}
