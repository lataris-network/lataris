//! The maker's TOML configuration (design §5.1).
//!
//! ```toml
//! name = "Lataris demo maker"
//! network = "regtest"            # Lataris: devnet (Bitcoin signet) or regtest (Bitcoin regtest)
//! listen = "127.0.0.1:8090"      # Caddy terminates TLS in front of it
//! data_dir = "/var/lib/ltr-maker"
//! seed_file = "/var/lib/ltr-maker/maker.ltw"
//! passphrase_file = "/run/credentials/ltr-maker.service/passphrase"
//! kill_switch = "/var/lib/ltr-maker/PAUSED"
//! demo = true
//! behind_proxy = true            # per-client limits use the proxy's X-Forwarded-For entry
//!
//! [bitcoind]
//! url = "http://127.0.0.1:38332/wallet/maker"
//! cookie = "/var/lib/bitcoind/signet/.cookie"
//!
//! [latarisd]
//! url = "http://127.0.0.1:19332"
//! cookie = "/var/lib/lataris/devnet/.cookie"
//!
//! [pair.sell_ltr_for_btc]        # the taker sells LTR
//! rate_source = "fixed:1000"     # satoshis per 1 LTR, or "file:/path" holding that number
//! spread_bps = 100
//! min = 100000000                # of what the taker locks
//! max = 10000000000
//! tiers = [{ up_to = 1000000000, spread_bps = 50 }]
//!
//! [risk]
//! max_concurrent = 10
//! max_reserved = 5
//! max_locked_btc = 10000000
//! max_locked_ltr = 100000000000
//! daily_cap_btc = 50000000
//! daily_cap_ltr = 500000000000
//! per_ip_per_min = 10
//! quote_ttl = 60
//! fund_by = 600
//! lock_by = 1800
//! btc_fee_reserve = 100000
//! ```

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;

use ltr_primitives::Network;
use ltr_swap::net::{BtcNetwork, SwapNetworks};
use ltr_swap::terms::Direction;
use ltr_swap::{Result, SwapError};

/// A spread tier: up to `up_to` (of what the taker locks), this spread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tier {
    /// Upper bound, inclusive.
    pub up_to: u64,
    /// Spread in basis points.
    pub spread_bps: u32,
}

/// One direction the maker trades.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairConfig {
    /// `fixed:<sats per LTR>` or `file:<path>` (a file holding that number, read per quote).
    pub rate_source: String,
    /// Spread above `tiers`, basis points.
    pub spread_bps: u32,
    /// Smallest amount the taker may lock.
    pub min: u64,
    /// Largest amount the taker may lock.
    pub max: u64,
    /// Lower spreads for smaller amounts.
    #[serde(default)]
    pub tiers: Vec<Tier>,
}

/// Limits (design §5.1, `[risk]`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskConfig {
    /// Swaps not finished, at most.
    pub max_concurrent: usize,
    /// Swaps accepted and not yet locked by this maker, at most.
    pub max_reserved: usize,
    /// Satoshis promised or locked at once, at most.
    pub max_locked_btc: u64,
    /// LTR units promised or locked at once, at most.
    pub max_locked_ltr: u64,
    /// Satoshis given in 24 hours, at most.
    pub daily_cap_btc: u64,
    /// LTR units given in 24 hours, at most.
    pub daily_cap_ltr: u64,
    /// Quotes and acceptances per client IP per minute.
    pub per_ip_per_min: u32,
    /// Seconds a quote is valid (at most 60).
    pub quote_ttl: u64,
    /// Seconds the taker has to fund.
    pub fund_by: u64,
    /// Seconds the maker has to lock.
    pub lock_by: u64,
    /// Satoshis the Bitcoin wallet keeps for fees (refund bumps).
    pub btc_fee_reserve: u64,
}

/// A JSON-RPC endpoint.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RpcConfig {
    /// URL (with `/wallet/<name>` for bitcoind's wallet).
    pub url: String,
    /// The node's cookie file.
    #[serde(default)]
    pub cookie: Option<PathBuf>,
    /// Or `user:password`.
    #[serde(default)]
    pub auth: Option<String>,
}

impl RpcConfig {
    /// `user:password` from the cookie file or the `auth` field.
    pub fn credentials(&self) -> Result<String> {
        match (&self.cookie, &self.auth) {
            (Some(c), _) => std::fs::read_to_string(c)
                .map(|s| s.trim().to_string())
                .map_err(|e| SwapError::Config(format!("{}: {e}", c.display()))),
            (None, Some(a)) => Ok(a.clone()),
            (None, None) => Err(SwapError::Config(format!(
                "{}: no cookie or auth",
                self.url
            ))),
        }
    }
}

/// The whole file.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Shown in `/v1/info`.
    pub name: String,
    /// The Lataris network (`devnet` pairs with Bitcoin signet, `regtest` with regtest).
    pub network: String,
    /// Where the API listens (localhost, behind Caddy).
    pub listen: SocketAddr,
    /// Records and state.
    pub data_dir: PathBuf,
    /// The sealed seed file ([WAL-3]): a fresh seed used nowhere else.
    pub seed_file: PathBuf,
    /// The file holding the seed file's password (owner-only, outside the repository).
    pub passphrase_file: PathBuf,
    /// While this file exists: no quotes, no new locks; open swaps finish or refund.
    pub kill_switch: PathBuf,
    /// The demo maker: refuses to run anywhere but the test networks (no override).
    #[serde(default)]
    pub demo: bool,
    /// Use the entry the proxy (Caddy, on this machine) appended last to `X-Forwarded-For` for
    /// per-client limits.
    #[serde(default)]
    pub behind_proxy: bool,
    /// Seconds between engine steps.
    #[serde(default = "default_step_secs")]
    pub step_secs: u64,
    /// The maker's bitcoind (its wallet funds the HTLCs; `txindex=1`, `blockfilterindex=1`).
    pub bitcoind: RpcConfig,
    /// The maker's latarisd.
    pub latarisd: RpcConfig,
    /// What it trades, by direction (`sell_ltr_for_btc`, `sell_btc_for_ltr`).
    pub pair: BTreeMap<String, PairConfig>,
    /// Limits.
    pub risk: RiskConfig,
}

const fn default_step_secs() -> u64 {
    15
}

impl Config {
    /// Parse and check.
    pub fn from_toml(text: &str) -> Result<Self> {
        let c: Self = toml::from_str(text).map_err(|e| SwapError::Config(e.to_string()))?;
        c.check()?;
        Ok(c)
    }

    /// The networks.
    pub fn networks(&self) -> Result<SwapNetworks> {
        let lataris: Network = self
            .network
            .parse()
            .map_err(|e| SwapError::Config(format!("network: {e}")))?;
        let bitcoin = match lataris {
            Network::Main => BtcNetwork::Main,
            Network::Devnet => BtcNetwork::Signet,
            Network::Regtest => BtcNetwork::Regtest,
        };
        let n = SwapNetworks { lataris, bitcoin };
        n.check_allowed()?;
        Ok(n)
    }

    /// The pair of `direction`, if traded.
    pub fn pair(&self, direction: Direction) -> Option<&PairConfig> {
        self.pair.get(direction_key(direction))
    }

    fn check(&self) -> Result<()> {
        let bad = |why: String| Err(SwapError::Config(why));
        self.networks()?;
        for (k, p) in &self.pair {
            if k != direction_key(Direction::SellLtrForBtc)
                && k != direction_key(Direction::SellBtcForLtr)
            {
                return bad(format!("unknown pair {k}"));
            }
            if p.min == 0
                || p.min > p.max
                || p.spread_bps >= 10_000
                || p.tiers.iter().any(|t| t.spread_bps >= 10_000)
            {
                return bad(format!("pair {k}: min ≤ max and spreads below 100 %"));
            }
            crate::pricing::RateSource::parse(&p.rate_source)?;
        }
        let r = &self.risk;
        if r.quote_ttl == 0 || r.quote_ttl > ltr_swap::engine::QUOTE_TTL {
            return bad(format!(
                "risk.quote_ttl is 1 to {} seconds",
                ltr_swap::engine::QUOTE_TTL
            ));
        }
        if r.fund_by == 0 || r.fund_by >= r.lock_by {
            return bad("risk: 0 < fund_by < lock_by".into());
        }
        // Takers refuse terms with later deadlines (`ltr_swap::timeouts::bounded`).
        if r.fund_by > ltr_swap::engine::FUND_BY_SECS || r.lock_by > ltr_swap::engine::LOCK_BY_SECS
        {
            return bad(format!(
                "risk: fund_by at most {} and lock_by at most {} seconds",
                ltr_swap::engine::FUND_BY_SECS,
                ltr_swap::engine::LOCK_BY_SECS
            ));
        }
        if r.max_concurrent == 0 || r.max_reserved == 0 || r.per_ip_per_min == 0 {
            return bad("risk: limits must be above 0".into());
        }
        if self.step_secs == 0 {
            return bad("step_secs must be above 0".into());
        }
        Ok(())
    }
}

/// The config key of `direction`.
pub const fn direction_key(direction: Direction) -> &'static str {
    match direction {
        Direction::SellLtrForBtc => "sell_ltr_for_btc",
        Direction::SellBtcForLtr => "sell_btc_for_ltr",
    }
}

/// An example configuration (the module documentation's), for tests and `ltr-maker example`.
pub const EXAMPLE: &str = r#"name = "Lataris demo maker"
network = "regtest"
listen = "127.0.0.1:8090"
data_dir = "/var/lib/ltr-maker"
seed_file = "/var/lib/ltr-maker/maker.ltw"
passphrase_file = "/run/credentials/ltr-maker.service/passphrase"
kill_switch = "/var/lib/ltr-maker/PAUSED"
demo = true
behind_proxy = true

[bitcoind]
url = "http://127.0.0.1:18443/wallet/maker"
cookie = "/var/lib/bitcoind/regtest/.cookie"

[latarisd]
url = "http://127.0.0.1:19443"
cookie = "/var/lib/lataris/regtest/.cookie"

[pair.sell_ltr_for_btc]
rate_source = "fixed:1000"
spread_bps = 100
min = 100000000
max = 10000000000
tiers = [{ up_to = 1000000000, spread_bps = 50 }]

[pair.sell_btc_for_ltr]
rate_source = "fixed:1000"
spread_bps = 100
min = 10000
max = 10000000

[risk]
max_concurrent = 10
max_reserved = 5
max_locked_btc = 10000000
max_locked_ltr = 100000000000
daily_cap_btc = 50000000
daily_cap_ltr = 500000000000
per_ip_per_min = 10
quote_ttl = 60
fund_by = 600
lock_by = 1800
btc_fee_reserve = 100000
"#;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn parses_example() {
        let c = Config::from_toml(EXAMPLE).unwrap();
        assert_eq!(c.networks().unwrap().bitcoin, BtcNetwork::Regtest);
        assert_eq!(c.pair(Direction::SellLtrForBtc).unwrap().tiers.len(), 1);
        assert_eq!(c.step_secs, 15);
    }

    #[test]
    fn rejects_bad_limits() {
        for (from, to) in [
            ("quote_ttl = 60", "quote_ttl = 61"),
            ("fund_by = 600", "fund_by = 1800"),
            ("lock_by = 1800", "lock_by = 1801"),
            (
                "spread_bps = 100\nmin = 10000",
                "spread_bps = 10000\nmin = 10000",
            ),
            ("min = 10000\n", "min = 20000000\n"),
            ("network = \"regtest\"", "network = \"main\""),
            (
                "rate_source = \"fixed:1000\"\nspread_bps = 100\nmin = 10000",
                "rate_source = \"magic\"\nspread_bps = 100\nmin = 10000",
            ),
            ("[risk]", "[surprise]\nx = 1\n[risk]"),
        ] {
            assert!(EXAMPLE.contains(from), "{from}");
            assert!(
                Config::from_toml(&EXAMPLE.replace(from, to)).is_err(),
                "{to}"
            );
        }
    }
}
