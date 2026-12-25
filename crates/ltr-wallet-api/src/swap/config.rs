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
    /// The chain id (1 Ethereum main, 11155111 Sepolia, 31337 a local anvil). A public network is
    /// refused while this release pins no `SwapLock` code for it (`ltr_swap::eth::release`; main
    /// today).
    pub chain_id: u64,
    /// The contract's address.
    pub contract: String,
    /// `keccak256` of its runtime code.
    pub code_hash: String,
    /// USDC's address (on Sepolia, Circle's).
    #[serde(default)]
    pub usdc: Option<String>,
    /// The deployment's block: logs are searched from it, in bounded windows (required on a
    /// public chain: review E, M2).
    #[serde(default)]
    pub from_block: u64,
}

impl EthDeployment {
    /// The deployment as the engine takes it, checked (addresses, hash, the network's tokens).
    pub fn deployment(&self) -> Result<Deployment, String> {
        let network = EvmNetwork::from_chain_id(self.chain_id)
            .ok_or_else(|| format!("chain id {} is not one swaps run on", self.chain_id))?;
        if network != EvmNetwork::Anvil && self.from_block == 0 {
            return Err(
                "from_block (the deployment's block, as the deploy script prints it) is required"
                    .into(),
            );
        }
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
        let contract = addr(&self.contract)?;
        // The release's pin wins over the file (review E, L5). On a public network without one
        // (main today) the file's code hash could only be checked against the file itself, so no
        // file opens the Ethereum pairs there until a release pins the code (review F, M3).
        let pin = ltr_swap::eth::release::pin(network);
        if network != EvmNetwork::Anvil && pin.is_none() {
            return Err(format!(
                "this release pins no SwapLock code for chain id {}: a deployment file cannot open \
                 the Ethereum pairs there until a release pins it",
                self.chain_id
            ));
        }
        if let Some(pin) = pin {
            if code_hash != pin.code_hash {
                return Err(
                    "code_hash is not the SwapLock code this release pins for the network".into(),
                );
            }
            if pin.deployed.is_some_and(|(c, _)| c != contract) {
                return Err(
                    "contract is not the SwapLock address this release pins for the network".into(),
                );
            }
        }
        Ok(Deployment {
            network,
            contract,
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
    /// Whether the node the wallet follows estimates Lataris fee rates. A light client without a
    /// fee source does not (its rate is the relay floor), so a swap's lock and claims could not
    /// outbid congestion: a host that sets this false has swaps refused (`no_fee_estimates`;
    /// security review C, L9). The Android app's light client takes the wallet service's rate
    /// (ltr-light's `fees`, docs/ANDROID.md) and sets it true.
    pub lataris_fee_estimates: bool,
    /// Reach the Bitcoin and Ethereum servers and the makers through this SOCKS5 proxy (Tor's), each
    /// by name and on a circuit of its own; those on this computer directly. A proxy that does not
    /// answer is an error, never a direct connection. `None`: directly.
    pub proxy: Option<std::net::SocketAddr>,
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
            proxy: None,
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
        let good = r#"{"chain_id":11155111,"contract":"0x5FbDB2315678afecb367f032d93F642f64180aa3","code_hash":"0x8dd1579b33ef5b70c0d4f3595e13bf4ec9d0554660f95ebfca557246bf1f7693","usdc":"0x1c7D4B196Cb0C7B01d743Fbc6116a902379C7238","from_block":7}"#;
        let d = EthDeployment::from_json(good)
            .unwrap()
            .deployment()
            .unwrap();
        assert_eq!(d.network, EvmNetwork::Sepolia);
        assert_eq!(d.tokens.len(), 1);
        for bad in [
            good.replace("11155111", "5"),
            good.replace("0x8dd1", "0x8dd"),
            // Review E, L5: other code than the release pins for Sepolia.
            good.replace("0x8dd1579b", "0x1111111b"),
            good.replace(
                "5FbDB2315678afecb367f032d93F642f64180aa3",
                "5fbdb2315678afecb367f032d93F642f64180aa3",
            ),
            good.replace(r#""from_block":7"#, r#""from_block":7,"x":1"#),
            good.replace(r#","from_block":7"#, ""),
        ] {
            assert!(EthDeployment::from_json(&bad).is_err(), "{bad}");
        }
        assert_eq!(evm_network_for(Network::Devnet), EvmNetwork::Sepolia);
    }

    /// Review F, M3: on a public network whose `SwapLock` code this release does not pin (main
    /// today), the file's code hash would be checked only against itself, so a file is refused
    /// there whatever it names. A local anvil, with no pin either, still takes one.
    #[test]
    fn a_deployment_file_is_refused_on_a_public_network_without_a_pin() {
        assert_eq!(ltr_swap::eth::release::pin(EvmNetwork::Mainnet), None);
        let main = r#"{"chain_id":1,"contract":"0x5FbDB2315678afecb367f032d93F642f64180aa3","code_hash":"0x8dd1579b33ef5b70c0d4f3595e13bf4ec9d0554660f95ebfca557246bf1f7693","usdc":"0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48","from_block":21000000}"#;
        let e = EthDeployment::from_json(main).unwrap_err();
        assert!(e.contains("pins no SwapLock code"), "{e}");
        let anvil = r#"{"chain_id":31337,"contract":"0x5FbDB2315678afecb367f032d93F642f64180aa3","code_hash":"0x1111111111111111111111111111111111111111111111111111111111111111"}"#;
        assert_eq!(
            EthDeployment::from_json(anvil)
                .unwrap()
                .deployment()
                .unwrap()
                .network,
            EvmNetwork::Anvil
        );
    }
}
