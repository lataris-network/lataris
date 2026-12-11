//! `ltr-faucet`: a faucet for the Lataris testnet (the devnet network) and regtest.
//!
//! It pays a small fixed amount to whoever asks, through an `ltr-walletd` it reaches over JSON-RPC
//! (its credentials never leave the server). There are no accounts and no email addresses. A
//! claim costs a proof-of-work stamp ([`stamp`]) whose difficulty rises while the hourly budget
//! runs hot, and the [`store`] keeps limits per address, per client network (an IPv4 address or
//! an IPv6 /64, and the IPv6 /48 around it), per hour, and per wider network (an IPv4 /24, an
//! IPv6 /40 and /32), each held to a share of the hourly budget. Claims are queued and paid in
//! batches, one transaction for many claims ([`payer`]). Everything is in a redb file, so a restart
//! neither resets the limits nor pays twice. It refuses to run on main: these coins are for testing
//! and must have no value.
//!
//! `docs/TESTNET.md` describes how to run it.
#![forbid(unsafe_code)]

pub mod api;
pub mod payer;
pub mod stamp;
pub mod store;
pub mod wallet;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ltr_primitives::Network;
use ltr_primitives::network::TESTNET_NAME;

use crate::api::{ClientIp, DEFAULT_BODY_DEADLINE, DEFAULT_MAX_OPEN_PER_VISITOR};
use crate::payer::PayerStatus;
use crate::stamp::Stamps;
use crate::store::{Limits, Store, StoreError};

/// The default port: the network's RPC port plus five (devnet 47437, regtest 47537).
pub const fn default_port(network: Network) -> u16 {
    network.default_rpc_port() + 5
}

/// The faucet's refusal to pay coins of `network`: only testnet (devnet) and regtest coins,
/// which have no value, are given away.
pub fn check_network(network: Network) -> Result<(), String> {
    match network {
        Network::Devnet | Network::Regtest => Ok(()),
        Network::Main => {
            Err("the faucet pays only testnet (devnet) or regtest coins, never main".into())
        }
    }
}

/// A network's name in what people read (messages, not the API's fields): the public test
/// network, whose identifier `devnet` the API keeps, is called testnet.
pub fn shown_name(network: Network) -> &'static str {
    match network {
        Network::Devnet => TESTNET_NAME,
        n => n.name(),
    }
}

/// How often, at most, the difficulty is read again from the last hour's claims when nothing
/// else changed it (seconds). An accepted claim updates it at once.
pub const DIFFICULTY_REFRESH_SECS: u64 = 5;

/// Unix seconds now.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The faucet's shared state, behind the API.
pub struct Faucet {
    /// Its network (never main).
    pub network: Network,
    /// Challenges and stamps.
    pub stamps: Stamps,
    /// Claims, limits, batches.
    pub store: Arc<Store>,
    /// What one claim gets and what limits it.
    pub limits: Limits,
    /// Where client addresses come from.
    pub client_ip: ClientIp,
    /// The payer's last observations.
    pub payer: Arc<Mutex<PayerStatus>>,
    /// Seconds between payout rounds.
    pub batch_secs: u64,
    /// The explorer to link transactions to (shown by the web app), if any.
    pub explorer_url: Option<String>,
    /// The web wallet to send people to with their address (shown by the web app), if any.
    pub web_wallet_url: Option<String>,
    /// The page to download the desktop wallet from (shown by the web app), if any.
    pub download_url: Option<String>,
    /// Who runs this faucet.
    pub operator: String,
    /// API requests one visitor may have open at once (0: no cap); see [`api`].
    pub max_open_per_visitor: usize,
    /// How long a claim's body may take to arrive.
    pub body_deadline: Duration,
    /// When the difficulty was last read from the store (Unix seconds).
    difficulty_read: Mutex<Option<u64>>,
}

impl Faucet {
    /// A faucet on `network`; `Err` on main.
    pub fn new(
        network: Network,
        stamps: Stamps,
        store: Arc<Store>,
        limits: Limits,
        payer: Arc<Mutex<PayerStatus>>,
    ) -> Result<Self, String> {
        check_network(network)?;
        Ok(Self {
            network,
            stamps,
            store,
            limits,
            client_ip: ClientIp::default(),
            payer,
            batch_secs: 60,
            explorer_url: None,
            web_wallet_url: None,
            download_url: None,
            operator: String::new(),
            max_open_per_visitor: DEFAULT_MAX_OPEN_PER_VISITOR,
            body_deadline: DEFAULT_BODY_DEADLINE,
            difficulty_read: Mutex::new(None),
        })
    }

    /// Set the stamp difficulty from the units claimed in the hour that ends at `now`
    /// ([`stamp::bits_for_load`]). Blocking: it reads the store.
    pub fn update_difficulty(&self, now: u64) -> Result<u8, StoreError> {
        let used = self.store.claimed_last_hour(now)?;
        let before = self.stamps.bits();
        let bits = self.stamps.set_load(used, self.limits.hourly_budget);
        *self
            .difficulty_read
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(now);
        if bits != before {
            tracing::info!(
                bits,
                before,
                claimed_last_hour = used,
                hourly_budget = self.limits.hourly_budget,
                "proof-of-work difficulty changed"
            );
        }
        Ok(bits)
    }

    /// The difficulty in force at `now`, read again from the store when the last reading is
    /// [`DIFFICULTY_REFRESH_SECS`] old (claims leave the hour as time passes). Blocking.
    pub fn current_bits(&self, now: u64) -> u8 {
        let due = self
            .difficulty_read
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none_or(|t| now.saturating_sub(t) >= DIFFICULTY_REFRESH_SECS);
        if !due {
            return self.stamps.bits();
        }
        self.update_difficulty(now).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "cannot read the last hour's claims: difficulty unchanged");
            self.stamps.bits()
        })
    }

    /// Seconds until the next payout round is due at `now` (0: due).
    pub fn next_batch_in(&self, now: u64) -> u64 {
        let last = self
            .payer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last_round;
        last.map_or(self.batch_secs, |l| {
            l.saturating_add(self.batch_secs).saturating_sub(now)
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_faucet_refuses_main() {
        assert!(check_network(Network::Main).is_err());
        assert!(check_network(Network::Devnet).is_ok());
        assert!(check_network(Network::Regtest).is_ok());
        assert_eq!(default_port(Network::Devnet), 47_437);
        assert_eq!(shown_name(Network::Devnet), "testnet");
        assert_eq!(shown_name(Network::Regtest), "regtest");
    }

    #[test]
    fn the_difficulty_follows_the_last_hours_claims() {
        const T0: u64 = 1_800_000_000;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&dir.path().join("f.redb")).unwrap());
        let limits = Limits {
            amount: 10,
            per_address: 1,
            per_ip: 1_000,
            per_ip48: 1_000,
            window: 86_400,
            hourly_budget: 100,
            share_v4_24: 100,
            share_v6_40: 100,
            share_v6_32: 100,
        };
        let stamps = Stamps::with_secret([1; 32], 10, 600).with_max_bits(16);
        let f = Faucet::new(
            Network::Regtest,
            stamps,
            Arc::clone(&store),
            limits,
            Arc::default(),
        )
        .unwrap();
        assert_eq!(f.current_bits(T0), 10);
        let claim = |i: u64, at: u64| {
            let ip = std::net::IpAddr::from([192, 0, 2, 1]);
            store
                .claim(&format!("rlt1c{i}"), ip, &limits, at)
                .unwrap()
                .unwrap();
        };
        // Each claim takes a tenth of the budget: 2 claims are under a quarter.
        for i in 0..2 {
            claim(i, T0);
        }
        assert_eq!(f.update_difficulty(T0).unwrap(), 10);
        claim(2, T0 + 1);
        assert_eq!(f.update_difficulty(T0 + 1).unwrap(), 12, "a quarter used");
        assert_eq!(f.stamps.issue_with([0; 16], T0 + 1).bits, 12);
        for i in 3..8 {
            claim(i, T0 + 2);
        }
        assert_eq!(f.update_difficulty(T0 + 2).unwrap(), 16, "the cap");
        // Read again only every few seconds unless a claim updates it.
        assert_eq!(f.current_bits(T0 + 3), 16);
        // An hour after the first claims, they no longer count: back down step by step.
        assert_eq!(f.current_bits(T0 + 3_600), 14, "6 of 10 left in the hour");
        assert_eq!(f.current_bits(T0 + 3_602), 14, "not read again yet");
        assert_eq!(f.current_bits(T0 + 3_605), 10, "all aged out");
    }
}
