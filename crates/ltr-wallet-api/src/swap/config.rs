//! How a wallet service reaches the other chain and the makers (docs/SWAPS.md, "Chain access").

use std::time::Duration;

use ltr_primitives::Network;
use ltr_swap::eth::{Address, Asset, Deployment, EvmNetwork};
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

/// A `SwapLock` deployment as a wallet pins it (the values `script/DeploySwapLock.s.sol` prints;
/// the maker kit's `[ethereum]` section has the same fields).
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EthDeployment {
    /// The chain id (11155111 Sepolia, 31337 a local anvil; main is refused).
    pub chain_id: u64,
    /// The contract's address.
    pub contract: String,
    /// `keccak256` of its runtime code.
    pub code_hash: String,
    /// USDC's address (on Sepolia, Circle's).
    #[serde(default)]
    pub usdc: Option<String>,
    /// The deployment's block (logs are searched from it).
    #[serde(default)]
    pub from_block: u64,
}

impl EthDeployment {
    /// The deployment as the engine takes it, checked (addresses, hash, the network's tokens).
    pub fn deployment(&self) -> Result<Deployment, String> {
        let network = EvmNetwork::from_chain_id(self.chain_id)
            .ok_or_else(|| format!("chain id {} is not one swaps run on", self.chain_id))?;
        let addr = |s: &str| -> Result<Address, String> {
            ltr_swap::eth::keys::parse_address(s).map_err(|e| format!("{s}: {e}"))
        };
        let code_hash: [u8; 32] = hex::decode(self.code_hash.trim_start_matches("0x"))
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or_else(|| "code_hash is 32 bytes of hex".to_owned())?;
        let mut tokens = Vec::new();
        if let Some(u) = &self.usdc {
            tokens.push((Asset::Usdc, addr(u)?));
        }
        Ok(Deployment {
            network,
            contract: addr(&self.contract)?,
            code_hash,
            tokens,
        })
    }

    /// From the JSON the deployment script's values are written in.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let d: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        d.deployment()?;
        Ok(d)
    }
}

/// Where Ethereum is read (design §6): at least two independent JSON-RPC operators, and the
/// pinned `SwapLock` deployment. Without both the Ethereum pairs are unavailable.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EthereumSources {
    /// JSON-RPC URLs (at least two, of independent operators).
    pub rpc: Vec<String>,
    /// The deployment; none until one is published for this network.
    pub deployment: Option<EthDeployment>,
}

/// The swap settings of a wallet service.
#[derive(Clone, Debug)]
pub struct SwapConfig {
    /// Bitcoin.
    pub bitcoin: BitcoinSources,
    /// Ethereum (the Ethereum pairs: ETH and USDC).
    pub ethereum: EthereumSources,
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
            ethereum: EthereumSources {
                rpc: Vec::new(),
                deployment: None,
            },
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

/// The Ethereum network a Lataris network swaps with: the public testnet with Sepolia, regtest
/// with a local anvil, main with main.
pub const fn evm_network_for(network: Network) -> EvmNetwork {
    match network {
        Network::Main => EvmNetwork::Mainnet,
        Network::Devnet => EvmNetwork::Sepolia,
        Network::Regtest => EvmNetwork::Anvil,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_deployment_file_is_checked() {
        let good = r#"{"chain_id":11155111,"contract":"0x5FbDB2315678afecb367f032d93F642f64180aa3","code_hash":"0x1111111111111111111111111111111111111111111111111111111111111111","usdc":"0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238","from_block":7}"#;
        let d = EthDeployment::from_json(good)
            .unwrap()
            .deployment()
            .unwrap();
        assert_eq!(d.network, EvmNetwork::Sepolia);
        assert_eq!(d.tokens.len(), 1);
        for bad in [
            good.replace("11155111", "5"),
            good.replace("0x1111", "0x11"),
            good.replace(
                "5FbDB2315678afecb367f032d93F642f64180aa3",
                "5fbdb2315678afecb367f032d93F642f64180aa3",
            ),
            good.replace(r#""from_block":7"#, r#""from_block":7,"x":1"#),
        ] {
            assert!(EthDeployment::from_json(&bad).is_err(), "{bad}");
        }
        assert_eq!(evm_network_for(Network::Devnet), EvmNetwork::Sepolia);
    }
}
