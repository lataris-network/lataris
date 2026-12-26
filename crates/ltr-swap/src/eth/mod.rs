//! Ethereum, USDC and USDT (wave 3, design §7, LIP draft "Ethereum revision").
//!
//! The Ethereum leg of a swap is a lock in the `SwapLock` contract (`contracts/evm/`): a
//! hashed-timelock vault with an immutable allowlist of ETH and dollar tokens and per-token caps.
//! A lock is identified by `keccak256(abi.encode(chainid, contract, token, amount, recipient,
//! refundTo, hashlock, timelock, keccak256(memo)))`; claiming it reveals `x` (SHA-256 preimage,
//! the same `H` as the Lataris leaf); after `timelock` (the chain's block timestamp) anyone can
//! send it back to `refundTo`.
//!
//! - [`keys`]: secp256k1 keys on BIP44 coin 60, account 7' (`m/44'/60'/7'/0/n`).
//! - [`tx`], [`abi`], [`contract`]: EIP-1559 transactions, the ABI of the calls, the contract.
//! - [`rpc`], [`quorum`]: JSON-RPC operators, at least two of which must agree (design §6).
//! - [`memo`], [`terms`], [`protocol`]: the 78-byte memo (version `0x02`), signed quotes and
//!   terms of Ethereum pairs, the maker's `/v1/evm/…` API.
//! - [`record`], [`store`], [`engine`]: swap records and the engine of Ethereum pairs.
//!
//! Main-network swaps run like the others (owner decision 2026-12-12); USDT exists only on the
//! main network's list.

pub mod abi;
pub mod contract;
pub mod engine;
#[cfg(test)]
mod fake;
pub mod keys;
pub mod memo;
pub mod patience;
pub mod protocol;
pub mod quorum;
pub mod record;
pub mod release;
pub mod rpc;
pub mod store;
pub mod terms;
pub mod tx;

use ltr_primitives::Network;
use sha3::{Digest as _, Keccak256};

use crate::error::{Result, SwapError};

/// A 20-byte Ethereum address.
pub type Address = [u8; 20];

/// The zero address: ETH in the contract's token fields.
pub const ZERO_ADDRESS: Address = [0; 20];

/// Seconds after which an Ethereum tip is stale (25 slots of 12 s).
pub const FRESHNESS: u64 = 300;

/// Confirmations that stand for "finalized" on the main network (two epochs). Decisions there
/// read the `finalized` block itself; this number is only the floor shown to other code.
pub const MAIN_CONFIRMATIONS: u32 = 64;

/// Circle's USDC on Sepolia (the testnet's dollar token, design §1).
pub const SEPOLIA_USDC: Address = [
    0x1c, 0x7d, 0x4b, 0x19, 0x6c, 0xb0, 0xc7, 0xb0, 0x1d, 0x74, 0x3f, 0xbc, 0x61, 0x16, 0xa9, 0x02,
    0x37, 0x9c, 0x72, 0x38,
];
/// Circle's USDC on the main network.
pub const MAINNET_USDC: Address = [
    0xa0, 0xb8, 0x69, 0x91, 0xc6, 0x21, 0x8b, 0x36, 0xc1, 0xd1, 0x9d, 0x4a, 0x2e, 0x9e, 0xb0, 0xce,
    0x36, 0x06, 0xeb, 0x48,
];
/// Tether's USDT on the main network (main only, design §1).
pub const MAINNET_USDT: Address = [
    0xda, 0xc1, 0x7f, 0x95, 0x8d, 0x2e, 0xe5, 0x23, 0xa2, 0x20, 0x62, 0x06, 0x99, 0x45, 0x97, 0xc1,
    0x3d, 0x83, 0x1e, 0xc7,
];

/// `keccak256(data)`.
pub fn keccak256(data: &[u8]) -> [u8; 32] {
    Keccak256::digest(data).into()
}

/// An Ethereum network a swap can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EvmNetwork {
    /// Ethereum's main network (chain id 1).
    Mainnet,
    /// Sepolia (chain id 11155111): the public testnet's pair.
    Sepolia,
    /// A local anvil chain (chain id 31337): regtest's pair.
    Anvil,
}

impl EvmNetwork {
    /// The EIP-155 chain id.
    pub const fn chain_id(self) -> u64 {
        match self {
            Self::Mainnet => 1,
            Self::Sepolia => 11_155_111,
            Self::Anvil => 31_337,
        }
    }

    /// From a chain id.
    pub const fn from_chain_id(id: u64) -> Option<Self> {
        match id {
            1 => Some(Self::Mainnet),
            11_155_111 => Some(Self::Sepolia),
            31_337 => Some(Self::Anvil),
            _ => None,
        }
    }

    /// Whether decisive reads use the `finalized` block (the main network, design §6).
    pub const fn uses_finalized(self) -> bool {
        matches!(self, Self::Mainnet)
    }

    /// No two blocks follow each other faster than this, in seconds: half of what a slot takes today, so that shorter
    /// ones hide no log from a search that counts blocks by time. A local chain makes them as it is told.
    pub const fn least_block_secs(self) -> Option<u64> {
        match self {
            Self::Mainnet | Self::Sepolia => Some(6),
            Self::Anvil => None,
        }
    }

    /// K: blocks a lock must be under before the other side acts (Sepolia 6, design §6; main
    /// reads `finalized`; anvil 2, so a reorg of one block is seen in the end-to-end runs).
    pub const fn confirmations(self) -> u32 {
        match self {
            Self::Mainnet => MAIN_CONFIRMATIONS,
            Self::Sepolia => 6,
            Self::Anvil => 2,
        }
    }

    /// The Lataris network this network pairs with.
    pub const fn lataris(self) -> Network {
        match self {
            Self::Mainnet => Network::Main,
            Self::Sepolia => Network::Devnet,
            Self::Anvil => Network::Regtest,
        }
    }
}

/// What a swap's Ethereum leg moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Asset {
    /// Ether (the contract's token `address(0)`).
    Eth,
    /// Circle's USDC.
    Usdc,
    /// Tether's USDT (main network only).
    Usdt,
}

impl Asset {
    /// The code in encodings and memos.
    pub const fn code(self) -> u8 {
        match self {
            Self::Eth => 0,
            Self::Usdc => 1,
            Self::Usdt => 2,
        }
    }

    /// From its code.
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Eth),
            1 => Some(Self::Usdc),
            2 => Some(Self::Usdt),
            _ => None,
        }
    }

    /// Decimals of its base unit.
    pub const fn decimals(self) -> u8 {
        match self {
            Self::Eth => 18,
            Self::Usdc | Self::Usdt => 6,
        }
    }

    /// Its symbol.
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Eth => "ETH",
            Self::Usdc => "USDC",
            Self::Usdt => "USDT",
        }
    }
}

/// The dollar tokens a network's deployments must use: Circle's Sepolia USDC on the testnet;
/// USDC and USDT on main; none fixed on a local chain (the end-to-end runs deploy a test token).
pub fn known_tokens(network: EvmNetwork) -> Vec<(Asset, Address)> {
    match network {
        EvmNetwork::Mainnet => vec![(Asset::Usdc, MAINNET_USDC), (Asset::Usdt, MAINNET_USDT)],
        EvmNetwork::Sepolia => vec![(Asset::Usdc, SEPOLIA_USDC)],
        EvmNetwork::Anvil => Vec::new(),
    }
}

/// Refuse a Lataris network that does not pair with `evm` (main with Ethereum's main network,
/// the testnet with Sepolia, regtest with anvil).
pub fn check_pair(lataris: Network, evm: EvmNetwork) -> Result<()> {
    if evm.lataris() != lataris {
        return Err(SwapError::Network(format!(
            "Lataris {lataris} does not pair with Ethereum {evm:?}"
        )));
    }
    Ok(())
}

/// A `SwapLock` deployment the wallet pins: chain, address, runtime code hash, and the tokens it
/// allows (ETH is always `address(0)`). A new deployment (new caps) is a new pin.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Deployment {
    /// The network.
    pub network: EvmNetwork,
    /// The contract's address.
    #[serde(with = "address_hex")]
    pub contract: Address,
    /// `keccak256` of its runtime code (every source must serve exactly this code).
    #[serde(with = "hex32")]
    pub code_hash: [u8; 32],
    /// Dollar tokens it allows, by asset.
    #[serde(with = "token_list")]
    pub tokens: Vec<(Asset, Address)>,
}

impl Deployment {
    /// The token address of `asset` (ETH: the zero address).
    pub fn token(&self, asset: Asset) -> Result<Address> {
        if asset == Asset::Eth {
            return Ok(ZERO_ADDRESS);
        }
        self.tokens
            .iter()
            .find(|(a, _)| *a == asset)
            .map(|(_, t)| *t)
            .ok_or_else(|| {
                SwapError::Refused(format!(
                    "{} is not traded on {:?}",
                    asset.symbol(),
                    self.network
                ))
            })
    }

    /// The asset of a token address.
    pub fn asset_of(&self, token: &Address) -> Option<Asset> {
        if *token == ZERO_ADDRESS {
            return Some(Asset::Eth);
        }
        self.tokens
            .iter()
            .find(|(_, t)| t == token)
            .map(|(a, _)| *a)
    }

    /// Refuse a token list that names USDT off the main network, a dollar token other than the
    /// network's known one, ETH as a token, or an asset twice.
    pub fn check(&self) -> Result<()> {
        let known = known_tokens(self.network);
        for (i, (asset, address)) in self.tokens.iter().enumerate() {
            if *asset == Asset::Eth || *address == ZERO_ADDRESS {
                return Err(SwapError::Config("ETH is not a token entry".into()));
            }
            if *asset == Asset::Usdt && self.network != EvmNetwork::Mainnet {
                return Err(SwapError::Config(
                    "USDT is traded on the main network only".into(),
                ));
            }
            if self
                .tokens
                .iter()
                .skip(i.saturating_add(1))
                .any(|(a, _)| a == asset)
            {
                return Err(SwapError::Config(format!(
                    "{} listed twice",
                    asset.symbol()
                )));
            }
            if self.network != EvmNetwork::Anvil && !known.contains(&(*asset, *address)) {
                return Err(SwapError::Config(format!(
                    "{} on {:?} must be {}",
                    asset.symbol(),
                    self.network,
                    known
                        .iter()
                        .find(|(a, _)| a == asset)
                        .map_or_else(|| "absent".to_string(), |(_, t)| keys::to_checksum(t))
                )));
            }
        }
        Ok(())
    }

    /// [`Self::check`], the pairing with `lataris`, and the release's pin of the network
    /// ([`release::pin`]): the pinned runtime code, and the pinned address once there is one.
    pub fn check_allowed(&self, lataris: Network) -> Result<()> {
        check_pair(lataris, self.network)?;
        self.check()?;
        if let Some(pin) = release::pin(self.network) {
            if self.code_hash != pin.code_hash {
                return Err(SwapError::Config(format!(
                    "the SwapLock deployment's code hash is not the one this release pins for {:?}",
                    self.network
                )));
            }
            if pin
                .deployed
                .is_some_and(|(contract, _)| contract != self.contract)
            {
                return Err(SwapError::Config(format!(
                    "the SwapLock deployment is not at the address this release pins for {:?}",
                    self.network
                )));
            }
        }
        Ok(())
    }
}

/// Serde for an address as `0x`-hex (EIP-55 out, any case in).
pub mod address_hex {
    use serde::{Deserialize, Deserializer, Serializer};

    /// As EIP-55 hex.
    pub fn serialize<S: Serializer>(a: &super::Address, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::keys::to_checksum(a))
    }

    /// From hex.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<super::Address, D::Error> {
        let s = String::deserialize(d)?;
        super::keys::parse_address(&s).map_err(serde::de::Error::custom)
    }
}

/// Serde for an optional address as EIP-55 hex (or null).
pub mod opt_address_hex {
    use serde::{Deserialize, Deserializer, Serializer};

    /// As EIP-55 hex, or null.
    pub fn serialize<S: Serializer>(a: &Option<super::Address>, s: S) -> Result<S::Ok, S::Error> {
        match a {
            Some(a) => s.serialize_str(&super::keys::to_checksum(a)),
            None => s.serialize_none(),
        }
    }

    /// From hex, or null.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<super::Address>, D::Error> {
        Option::<String>::deserialize(d)?
            .map(|s| super::keys::parse_address(&s).map_err(serde::de::Error::custom))
            .transpose()
    }
}

/// Serde for 32 bytes as `0x`-hex.
pub mod hex32 {
    use serde::{Deserialize, Deserializer, Serializer};

    /// As `0x`-hex.
    pub fn serialize<S: Serializer>(b: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("0x{}", hex::encode(b)))
    }

    /// From hex, with or without `0x`.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let s = String::deserialize(d)?;
        let v =
            hex::decode(s.strip_prefix("0x").unwrap_or(&s)).map_err(serde::de::Error::custom)?;
        <[u8; 32]>::try_from(v.as_slice())
            .map_err(|_| serde::de::Error::custom("32 bytes expected"))
    }
}

/// Serde for a token list as `[[asset, "0x…"], …]`.
mod token_list {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn serialize<S: Serializer>(
        v: &[(super::Asset, super::Address)],
        s: S,
    ) -> Result<S::Ok, S::Error> {
        v.iter()
            .map(|(a, t)| (*a, super::keys::to_checksum(t)))
            .collect::<Vec<_>>()
            .serialize(s)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Vec<(super::Asset, super::Address)>, D::Error> {
        Vec::<(super::Asset, String)>::deserialize(d)?
            .into_iter()
            .map(|(a, t)| {
                super::keys::parse_address(&t)
                    .map(|t| (a, t))
                    .map_err(serde::de::Error::custom)
            })
            .collect()
    }
}

/// An event log as a source returns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Log {
    /// The emitting contract.
    pub address: Address,
    /// Topics (the event's signature hash first).
    pub topics: Vec<[u8; 32]>,
    /// ABI-encoded data.
    pub data: Vec<u8>,
    /// The block's number.
    pub block_number: u64,
    /// The block's hash.
    pub block_hash: [u8; 32],
    /// The transaction's hash.
    pub tx_hash: [u8; 32],
    /// Index in the block.
    pub log_index: u64,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use ltr_primitives::Network;

    #[test]
    fn keccak_vectors() {
        assert_eq!(
            hex::encode(keccak256(b"")),
            "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470"
        );
        assert_eq!(
            hex::encode(&keccak256(b"transfer(address,uint256)")[..4]),
            "a9059cbb"
        );
    }

    #[test]
    fn network_constants() {
        assert_eq!(EvmNetwork::Mainnet.chain_id(), 1);
        assert_eq!(EvmNetwork::Sepolia.chain_id(), 11_155_111);
        assert_eq!(EvmNetwork::Anvil.chain_id(), 31_337);
        assert_eq!(
            EvmNetwork::from_chain_id(11_155_111),
            Some(EvmNetwork::Sepolia)
        );
        assert_eq!(EvmNetwork::from_chain_id(5), None);
        assert_eq!(EvmNetwork::Sepolia.confirmations(), 6);
        assert_eq!(EvmNetwork::Anvil.confirmations(), 2);
        assert!(EvmNetwork::Mainnet.uses_finalized());
        assert!(!EvmNetwork::Sepolia.uses_finalized());
        assert_eq!(Asset::Eth.decimals(), 18);
        assert_eq!(Asset::Usdc.decimals(), 6);
        assert_eq!(Asset::from_code(Asset::Usdt.code()), Some(Asset::Usdt));
        assert_eq!(Asset::from_code(9), None);
    }

    #[test]
    fn pairing_ltr_evm() {
        assert!(check_pair(Network::Regtest, EvmNetwork::Anvil).is_ok());
        assert!(check_pair(Network::Devnet, EvmNetwork::Sepolia).is_ok());
        assert!(check_pair(Network::Regtest, EvmNetwork::Sepolia).is_err());
        assert!(check_pair(Network::Devnet, EvmNetwork::Mainnet).is_err());
        assert!(check_pair(Network::Main, EvmNetwork::Anvil).is_err());
    }

    #[test]
    fn main_pairs_with_ethereum_main_and_is_allowed() {
        // Owner decision 2026-12-12: swaps are live on main, with no build-time gate.
        assert!(check_pair(Network::Main, EvmNetwork::Mainnet).is_ok());
    }

    /// Review E, L5: a Sepolia deployment must run the code the release pins (the deploy
    /// script's Sepolia build), whatever a settings file says.
    #[test]
    fn a_sepolia_deployment_must_run_the_pinned_code() {
        let mut d = deployment(EvmNetwork::Sepolia, vec![(Asset::Usdc, SEPOLIA_USDC)]);
        assert!(
            d.check_allowed(Network::Devnet).is_err(),
            "another code hash"
        );
        d.code_hash = release::pin(EvmNetwork::Sepolia).unwrap().code_hash;
        assert!(d.check_allowed(Network::Devnet).is_ok());
    }

    fn deployment(network: EvmNetwork, tokens: Vec<(Asset, Address)>) -> Deployment {
        Deployment {
            network,
            contract: [1; 20],
            code_hash: [2; 32],
            tokens,
        }
    }

    #[test]
    fn usdt_only_on_main() {
        assert!(
            deployment(EvmNetwork::Sepolia, vec![(Asset::Usdc, SEPOLIA_USDC)])
                .check()
                .is_ok()
        );
        assert!(
            deployment(
                EvmNetwork::Sepolia,
                vec![(Asset::Usdc, SEPOLIA_USDC), (Asset::Usdt, [3; 20])]
            )
            .check()
            .is_err(),
            "no USDT on the testnet"
        );
        assert!(
            deployment(EvmNetwork::Anvil, vec![(Asset::Usdt, [3; 20])])
                .check()
                .is_err(),
            "no USDT on a local chain either"
        );
        assert!(
            deployment(
                EvmNetwork::Mainnet,
                vec![(Asset::Usdc, MAINNET_USDC), (Asset::Usdt, MAINNET_USDT)]
            )
            .check()
            .is_ok()
        );
        assert!(
            deployment(EvmNetwork::Mainnet, vec![(Asset::Usdc, [9; 20])])
                .check()
                .is_err(),
            "a main deployment must name Circle's USDC"
        );
        assert!(
            deployment(EvmNetwork::Sepolia, vec![(Asset::Usdc, [9; 20])])
                .check()
                .is_err(),
            "the testnet's USDC is Circle's Sepolia token"
        );
        assert!(
            deployment(EvmNetwork::Anvil, vec![(Asset::Usdc, [9; 20])])
                .check()
                .is_ok(),
            "a local test token stands in for USDC"
        );
        assert!(
            deployment(
                EvmNetwork::Anvil,
                vec![(Asset::Usdc, [9; 20]), (Asset::Usdc, [8; 20])]
            )
            .check()
            .is_err(),
            "one address per asset"
        );
        assert!(
            deployment(EvmNetwork::Anvil, vec![(Asset::Eth, [9; 20])])
                .check()
                .is_err(),
            "ETH is not a token"
        );
        assert_eq!(
            known_tokens(EvmNetwork::Sepolia),
            vec![(Asset::Usdc, SEPOLIA_USDC)]
        );
        assert_eq!(known_tokens(EvmNetwork::Mainnet).len(), 2);
    }

    #[test]
    fn deployment_token_lookup() {
        let d = deployment(EvmNetwork::Anvil, vec![(Asset::Usdc, [9; 20])]);
        assert_eq!(d.token(Asset::Eth).unwrap(), ZERO_ADDRESS);
        assert_eq!(d.token(Asset::Usdc).unwrap(), [9; 20]);
        assert!(d.token(Asset::Usdt).is_err());
        assert!(d.check_allowed(Network::Regtest).is_ok());
        assert!(d.check_allowed(Network::Devnet).is_err());
    }
}
