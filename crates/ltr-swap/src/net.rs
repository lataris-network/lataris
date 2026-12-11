//! Which networks a swap may run on, and the legal gate for the main networks (design §1).

use ltr_primitives::Network;

use crate::error::{Result, SwapError};

/// The legal-opinion reference this build records, if any (`LTR_SWAP_LEGAL_OPINION_REF` at
/// build time). Without one, every main-network swap is refused (design §1, "Legal gate").
pub const LEGAL_OPINION_REF: Option<&str> = option_env!("LTR_SWAP_LEGAL_OPINION_REF");

/// A Bitcoin network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BtcNetwork {
    /// Bitcoin's main network.
    Main,
    /// testnet3 or testnet4.
    Testnet,
    /// The default signet.
    Signet,
    /// A local regtest chain.
    Regtest,
}

impl BtcNetwork {
    /// The bech32 human-readable part of its segwit addresses.
    pub const fn hrp(self) -> &'static str {
        match self {
            Self::Main => "bc",
            Self::Testnet | Self::Signet => "tb",
            Self::Regtest => "bcrt",
        }
    }

    /// The BIP44/84 coin type: 0 on main, 1 elsewhere.
    pub const fn coin_type(self) -> u32 {
        match self {
            Self::Main => 0,
            Self::Testnet | Self::Signet | Self::Regtest => 1,
        }
    }

    /// The compact form of the network's proof-of-work limit: a header whose `bits` ask for less
    /// work than this proves nothing.
    pub const fn pow_limit_bits(self) -> u32 {
        match self {
            Self::Main | Self::Testnet => 0x1d00_ffff,
            Self::Signet => 0x1e03_77ae,
            Self::Regtest => 0x207f_ffff,
        }
    }

    /// From `getblockchaininfo`'s `chain` field.
    pub fn from_core_chain(chain: &str) -> Option<Self> {
        match chain {
            "main" => Some(Self::Main),
            "test" | "testnet4" => Some(Self::Testnet),
            "signet" => Some(Self::Signet),
            "regtest" => Some(Self::Regtest),
            _ => None,
        }
    }
}

/// The pair of networks a swap runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SwapNetworks {
    /// The Lataris network.
    #[serde(with = "serde_network")]
    pub lataris: Network,
    /// The Bitcoin network.
    pub bitcoin: BtcNetwork,
}

impl SwapNetworks {
    /// Refuse a pairing that mixes test and main networks, and any main-network swap unless this
    /// build records a legal-opinion reference.
    pub fn check_allowed(&self) -> Result<()> {
        self.check_allowed_with(LEGAL_OPINION_REF)
    }

    /// [`Self::check_allowed`] with an explicit legal-opinion reference (for tests).
    pub fn check_allowed_with(&self, legal_opinion_ref: Option<&str>) -> Result<()> {
        let paired = matches!(
            (self.lataris, self.bitcoin),
            (Network::Main, BtcNetwork::Main)
                | (Network::Devnet, BtcNetwork::Signet | BtcNetwork::Testnet)
                | (Network::Regtest, BtcNetwork::Regtest)
        );
        if !paired {
            return Err(SwapError::Network(format!(
                "Lataris {} does not pair with Bitcoin {:?}",
                self.lataris, self.bitcoin
            )));
        }
        if self.is_main() && legal_opinion_ref.is_none_or(str::is_empty) {
            return Err(SwapError::Network(
                "main-network swaps are refused until a legal opinion is recorded".into(),
            ));
        }
        Ok(())
    }

    /// The Lataris coin type ([WAL-2]): 0 on main, 1 elsewhere.
    pub const fn lataris_coin(&self) -> u32 {
        ltr_wallet::derive::coin_type(self.lataris)
    }

    /// True if either chain is a main network.
    pub const fn is_main(&self) -> bool {
        matches!(self.lataris, Network::Main) || matches!(self.bitcoin, BtcNetwork::Main)
    }
}

/// Serde for a Lataris [`Network`] as its name (`main`, `devnet`, `regtest`).
pub mod serde_network {
    use ltr_primitives::Network;
    use serde::{Deserialize, Deserializer, Serializer};

    /// Serialize as the network's name.
    pub fn serialize<S: Serializer>(n: &Network, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(n)
    }

    /// Parse a network's name.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Network, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const REGTEST: SwapNetworks = SwapNetworks {
        lataris: Network::Regtest,
        bitcoin: BtcNetwork::Regtest,
    };

    #[test]
    fn main_is_refused_without_legal_ref() {
        let main = SwapNetworks {
            lataris: Network::Main,
            bitcoin: BtcNetwork::Main,
        };
        assert!(main.check_allowed_with(None).is_err());
        assert!(main.check_allowed_with(Some("")).is_err());
        assert!(main.check_allowed_with(Some("opinion-2027-01")).is_ok());
        assert!(REGTEST.check_allowed_with(None).is_ok());
    }

    #[test]
    fn mixed_pairs_are_refused() {
        let mixed = SwapNetworks {
            lataris: Network::Devnet,
            bitcoin: BtcNetwork::Main,
        };
        assert!(mixed.check_allowed_with(Some("x")).is_err());
        let mixed = SwapNetworks {
            lataris: Network::Regtest,
            bitcoin: BtcNetwork::Signet,
        };
        assert!(mixed.check_allowed_with(None).is_err());
        let ok = SwapNetworks {
            lataris: Network::Devnet,
            bitcoin: BtcNetwork::Signet,
        };
        assert!(ok.check_allowed_with(None).is_ok());
    }

    #[test]
    fn network_constants() {
        assert_eq!(BtcNetwork::Main.hrp(), "bc");
        assert_eq!(BtcNetwork::Signet.hrp(), "tb");
        assert_eq!(BtcNetwork::Regtest.hrp(), "bcrt");
        assert_eq!(BtcNetwork::Main.coin_type(), 0);
        assert_eq!(BtcNetwork::Regtest.coin_type(), 1);
        assert_eq!(BtcNetwork::Main.pow_limit_bits(), 0x1d00_ffff);
        assert_eq!(BtcNetwork::Regtest.pow_limit_bits(), 0x207f_ffff);
        assert_eq!(
            BtcNetwork::from_core_chain("signet"),
            Some(BtcNetwork::Signet)
        );
        assert_eq!(
            BtcNetwork::from_core_chain("testnet4"),
            Some(BtcNetwork::Testnet)
        );
        assert_eq!(BtcNetwork::from_core_chain("nope"), None);
    }
}
