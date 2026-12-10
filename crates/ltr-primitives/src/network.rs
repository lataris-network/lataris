//! Network identifiers (SPEC §6.1). Full consensus parameters live in `ltr-consensus`.

use std::fmt;
use std::str::FromStr;

/// The networks a node can run on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Network {
    /// Mainnet parameters, simulated locally (10-minute blocks).
    Main,
    /// Local development network with real difficulty and 30-second blocks.
    Devnet,
    /// Regression-test network: blocks are mined on demand.
    Regtest,
}

impl Network {
    /// Every network.
    pub const ALL: [Self; 3] = [Self::Main, Self::Devnet, Self::Regtest];

    /// Bech32m human-readable part ([ADDR-1]).
    pub const fn hrp(self) -> &'static str {
        match self {
            Self::Main => "lt",
            Self::Devnet => "tlt",
            Self::Regtest => "rlt",
        }
    }

    /// P2P message magic (§6.1).
    pub const fn magic(self) -> [u8; 4] {
        match self {
            Self::Main => [0xA7, 0x4D, 0x41, 0x49],
            Self::Devnet => [0xA7, 0x44, 0x45, 0x56],
            Self::Regtest => [0xA7, 0x52, 0x45, 0x47],
        }
    }

    /// Default P2P port.
    pub const fn default_p2p_port(self) -> u16 {
        match self {
            Self::Main => 47333,
            Self::Devnet => 47433,
            Self::Regtest => 47533,
        }
    }

    /// Default RPC port.
    pub const fn default_rpc_port(self) -> u16 {
        match self {
            Self::Main => 47332,
            Self::Devnet => 47432,
            Self::Regtest => 47532,
        }
    }

    /// Lowercase name, used in config files and data directories.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Devnet => "devnet",
            Self::Regtest => "regtest",
        }
    }

    /// The name people see in messages and user interfaces: `testnet` for [`Network::Devnet`]
    /// ([`TESTNET_NAME`]), the identifier for the others. Never used in files, data directories
    /// or RPC fields, which keep [`Network::name`].
    pub const fn user_name(self) -> &'static str {
        match self {
            Self::Devnet => TESTNET_NAME,
            Self::Main | Self::Regtest => self.name(),
        }
    }

    /// The network whose address HRP is `hrp`.
    pub fn from_hrp(hrp: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|n| n.hrp() == hrp)
    }
}

impl fmt::Display for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The name every user interface shows for the public test network, whose identifier is
/// `devnet`. Command lines and config files accept it wherever they accept `devnet`; data
/// directories, magic, ports, the HRP, wallet files and RPC answers keep the identifier.
pub const TESTNET_NAME: &str = "testnet";

/// Unknown network name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown network {0:?} (expected main, testnet or regtest)")]
pub struct ParseNetworkError(pub String);

impl FromStr for Network {
    type Err = ParseNetworkError;

    /// A network's identifier (`main`, `devnet`, `regtest`), or `testnet` for `devnet`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == TESTNET_NAME {
            return Ok(Self::Devnet);
        }
        Self::ALL
            .into_iter()
            .find(|n| n.name() == s)
            .ok_or_else(|| ParseNetworkError(s.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn testnet_is_the_user_facing_name_of_devnet() {
        assert_eq!("testnet".parse::<Network>(), Ok(Network::Devnet));
        assert_eq!("devnet".parse::<Network>(), Ok(Network::Devnet));
        assert_eq!("main".parse::<Network>(), Ok(Network::Main));
        assert_eq!("regtest".parse::<Network>(), Ok(Network::Regtest));
        // The identifier never changes: data directories, RPC answers and files keep `devnet`.
        assert_eq!(Network::Devnet.name(), "devnet");
        assert_eq!(Network::Devnet.to_string(), "devnet");
        assert_eq!(Network::Devnet.user_name(), "testnet");
        assert_eq!(Network::Main.user_name(), "main");
        assert_eq!(Network::Regtest.user_name(), "regtest");
        let err = "Testnet".parse::<Network>().unwrap_err().to_string();
        assert!(err.contains("main, testnet or regtest"), "{err}");
    }
}
