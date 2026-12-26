//! Which networks a swap may run on (design §1): each Lataris network pairs with its own Bitcoin network.

use ltr_primitives::Network;

use crate::error::{Result, SwapError};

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

    /// The compact form of the least work a header must carry to count toward a lock's
    /// confirmations read from other people's servers ([`crate::btc::proof::header_work_ok`]).
    ///
    /// Main: `0x1734_2190`, a target 16 times easier than that of block 840,000 (2024-04-20, bits
    /// `0x1703_4219`, difficulty about 86.39 × 10^12), so difficulty about 5.4 × 10^12. A fake
    /// block then costs about 2^32 × 5.4 × 10^12 ≈ 2.3 × 10^22 hashes, a sixteenth of a real block
    /// of that time, where the network's limit asked for 2^32. The factor of 16 leaves room for
    /// years of falling difficulty (the largest fall at one retarget so far was about 28%, in July
    /// 2021); were difficulty ever to fall below it, locks would not be seen confirmed (the swap
    /// refunds), never wrongly seen.
    ///
    /// Testnet and signet: their own limit. Testnet allows blocks at difficulty 1 (after 20
    /// minutes without a block) and signet's blocks carry almost no work (their signature, which
    /// is what secures signet, is not checked here): a floor above the limit would refuse real
    /// blocks there. On those networks the header chain proves only that the servers took the
    /// trouble to link K headers at minimum work. Regtest: its limit.
    pub const fn work_floor_bits(self) -> u32 {
        match self {
            Self::Main => 0x1734_2190,
            Self::Testnet | Self::Signet | Self::Regtest => self.pow_limit_bits(),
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
    /// Refuse a pairing that mixes test and main networks. Main pairs with Bitcoin's main network
    /// and is allowed like the others (owner decision 2026-12-12, docs/SWAPS.md).
    pub fn check_allowed(&self) -> Result<()> {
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
        Ok(())
    }

    /// A time before anybody can have paid a swap's deposit address, by Bitcoin's median time past: a day
    /// before the first block of this Lataris network (on a local chain, always).
    pub const fn bitcoin_since(&self) -> u64 {
        match self.bitcoin {
            BtcNetwork::Regtest => 0,
            _ => ltr_consensus::params::genesis_time(self.lataris).saturating_sub(86_400),
        }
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

/// Refuses a list of servers in which two addresses name one server, which would then confirm what it
/// says itself: the same host after normalising (letter case, a final dot, user name, port and path set
/// aside; on this computer the port counts, since several servers may run there). Two names of one
/// operator cannot be told apart by this. The reason names the host alone: the rest of an address may hold
/// a key.
pub fn distinct_servers(kind: &str, urls: &[String]) -> Result<()> {
    let mut seen: Vec<String> = Vec::new();
    for url in urls {
        let host = server_of(url);
        if seen.contains(&host) {
            return Err(SwapError::Config(format!(
                "two of the addresses are the same {kind} server ({host}): swaps need servers of \
                 independent operators, so that one can be checked against the other"
            )));
        }
        seen.push(host);
    }
    Ok(())
}

/// The server `url` names, normalised for [`distinct_servers`]: its host, without what may hold a key.
pub(crate) fn server_of(url: &str) -> String {
    let lower = url.trim().to_ascii_lowercase();
    let (scheme, rest) = lower.split_once("://").unwrap_or(("https", &lower));
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let place = authority.rsplit('@').next().unwrap_or(authority);
    // `[v6]:port`, `name:port`, or no port.
    let (host, port) = match place.rsplit_once(':') {
        Some((h, p)) if !p.contains(']') => (h, p),
        _ => (place, ""),
    };
    let host = host.trim_end_matches('.');
    let local = host == "localhost" || host == "[::1]" || host.starts_with("127.");
    if !local {
        return host.to_owned();
    }
    let port = match (port, scheme) {
        ("", "http") => "80",
        ("", _) => "443",
        (p, _) => p,
    };
    format!("this computer:{port}")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn two_addresses_of_one_server_are_refused() {
        let check = |a: &str, b: &str| {
            distinct_servers(
                "Esplora",
                &[a.to_owned(), "https://c.example".into(), b.to_owned()],
            )
        };
        for (a, b) in [
            ("https://a.example/api", "https://a.example/api"),
            ("https://a.example/api", "https://A.Example./signet/api"),
            (
                "https://a.example/v2/key1",
                "https://user:pw@a.example:443/v2/key2",
            ),
            ("https://a.example:8443", "http://a.example"),
            (
                "https://[2001:db8::1]:3000/api",
                "https://[2001:DB8::1]/api",
            ),
            ("http://127.0.0.1:3000", "http://localhost:3000/api"),
            ("http://127.0.0.1", "http://[::1]:80"),
        ] {
            let e = check(a, b).unwrap_err().to_string();
            assert!(e.contains("same Esplora server"), "{e}");
            // Its host alone: the rest of an address may hold a key.
            assert!(e.contains(&server_of(a)), "{e}");
            for secret in ["key1", "key2", "pw", "/api"] {
                assert!(!e.contains(secret), "{e}");
            }
        }
        for (a, b) in [
            ("https://a.example/api", "https://b.example/api"),
            ("https://a.example", "https://x.a.example"),
            ("http://127.0.0.1:3000", "http://127.0.0.1:3001"),
            ("https://[2001:db8::1]", "https://[2001:db8::2]"),
        ] {
            assert!(check(a, b).is_ok(), "{a} {b}");
        }
    }

    const REGTEST: SwapNetworks = SwapNetworks {
        lataris: Network::Regtest,
        bitcoin: BtcNetwork::Regtest,
    };

    #[test]
    fn main_pairs_with_bitcoin_main_and_is_allowed() {
        // Owner decision 2026-12-12: swaps are live on main, with no build-time gate.
        let main = SwapNetworks {
            lataris: Network::Main,
            bitcoin: BtcNetwork::Main,
        };
        assert!(main.check_allowed().is_ok());
    }

    #[test]
    fn regtest_pairs_with_bitcoin_regtest() {
        assert!(REGTEST.check_allowed().is_ok());
    }

    #[test]
    fn mixed_pairs_are_refused() {
        let mixed = SwapNetworks {
            lataris: Network::Devnet,
            bitcoin: BtcNetwork::Main,
        };
        assert!(mixed.check_allowed().is_err());
        let mixed = SwapNetworks {
            lataris: Network::Regtest,
            bitcoin: BtcNetwork::Signet,
        };
        assert!(mixed.check_allowed().is_err());
        let ok = SwapNetworks {
            lataris: Network::Devnet,
            bitcoin: BtcNetwork::Signet,
        };
        assert!(ok.check_allowed().is_ok());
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
