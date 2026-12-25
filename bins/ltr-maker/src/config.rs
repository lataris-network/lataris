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
use ltr_swap::eth::contract::u128_string;
use ltr_swap::eth::engine::gas::GasPlan;
use ltr_swap::eth::keys::parse_address;
use ltr_swap::eth::terms::{EvmDirection, EvmPair};
use ltr_swap::eth::{Asset, Deployment, EvmNetwork};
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
    /// Swaps one client (an IPv4 address or an IPv6 /64) may hold accepted and unpaid at once:
    /// no lock of the taker seen yet (default 1).
    #[serde(default = "default_reserved_per_client")]
    pub max_reserved_per_client: usize,
    /// Seconds a quote is valid (at most 60).
    pub quote_ttl: u64,
    /// The most seconds the taker has to fund (default and ceiling: the protocol's for the
    /// networks and direction, `ltr_swap::timeouts::schedule`).
    #[serde(default)]
    pub fund_by: Option<u64>,
    /// The most seconds a swap is held before the maker locks: it must leave the protocol's
    /// wait for K confirmations after `fund_by` (default: whatever that needs).
    #[serde(default)]
    pub lock_by: Option<u64>,
    /// Satoshis the Bitcoin wallet keeps for fees (refund bumps).
    pub btc_fee_reserve: u64,
}

impl RiskConfig {
    /// `fund_by` and `lock_by`, the protocol's where not set (no ceiling of the maker's own).
    pub fn deadlines(&self) -> (u64, u64) {
        (
            self.fund_by.unwrap_or(u64::MAX - 1),
            self.lock_by.unwrap_or(u64::MAX),
        )
    }
}

/// A spread tier of an Ethereum pair: up to `up_to` (C1 units, a decimal string), this spread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvmTier {
    /// Upper bound, inclusive.
    #[serde(with = "u128_string")]
    pub up_to: u128,
    /// Spread in basis points.
    pub spread_bps: u32,
}

/// One Ethereum pair the maker trades (`[evm_pair.<sell_ltr_for_eth|sell_eth_for_ltr|…>]`).
/// Amounts are decimal strings: wei do not fit TOML's 64-bit integers.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvmPairConfig {
    /// `fixed:<asset base units per LTR>` (wei, or USDC's millionths) or `file:<path>`.
    pub rate_source: String,
    /// Spread above `tiers`, basis points.
    pub spread_bps: u32,
    /// Smallest amount the taker may lock (C1 units).
    #[serde(with = "u128_string")]
    pub min: u128,
    /// Largest amount the taker may lock.
    #[serde(with = "u128_string")]
    pub max: u128,
    /// Lower spreads for smaller amounts.
    #[serde(default)]
    pub tiers: Vec<EvmTier>,
}

/// The maker's Ethereum side (`[ethereum]`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EthereumConfig {
    /// JSON-RPC URLs: the maker's own node alone, or several operators that must agree.
    pub rpc: Vec<String>,
    /// The chain id (31337 anvil, 11155111 Sepolia, 1 main).
    pub chain_id: u64,
    /// The `SwapLock` deployment.
    pub contract: String,
    /// `keccak256` of its runtime code.
    pub code_hash: String,
    /// USDC's address (Sepolia: Circle's; main: Circle's).
    #[serde(default)]
    pub usdc: Option<String>,
    /// USDT's address (main only).
    #[serde(default)]
    pub usdt: Option<String>,
    /// The deployment's block (logs are searched from it).
    #[serde(default)]
    pub from_block: u64,
    /// The fee cap the gas at the operators' addresses is planned with, gwei
    /// (`ltr_swap::eth::engine::gas`).
    #[serde(default = "default_gas_fee_cap_gwei")]
    pub gas_fee_cap_gwei: u64,
    /// The most wei one operator's address is sent for gas in 24 hours.
    #[serde(default = "default_gas_top_up_per_day", with = "u128_string")]
    pub gas_top_up_per_day: u128,
}

const fn default_gas_fee_cap_gwei() -> u64 {
    50
}

/// 0.1 ETH.
const fn default_gas_top_up_per_day() -> u128 {
    100_000_000_000_000_000
}

impl EthereumConfig {
    /// What is kept at each operator's address.
    pub fn gas_plan(&self) -> GasPlan {
        GasPlan::new(
            u128::from(self.gas_fee_cap_gwei).saturating_mul(1_000_000_000),
            self.gas_top_up_per_day,
        )
    }
}

/// Limits of the Ethereum pairs (`[evm_risk]`), in base units as decimal strings; the counts
/// and per-IP limits of `[risk]` apply to all pairs, and what the maker gives in LTR counts
/// against `risk.max_locked_ltr` and `risk.daily_cap_ltr`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvmRiskConfig {
    /// Wei promised or locked at once, at most.
    #[serde(default, with = "u128_string")]
    pub max_locked_eth: u128,
    /// USDC units promised or locked at once, at most.
    #[serde(default, with = "u128_string")]
    pub max_locked_usdc: u128,
    /// USDT units promised or locked at once, at most (main only).
    #[serde(default, with = "u128_string")]
    pub max_locked_usdt: u128,
    /// Wei given in 24 hours, at most.
    #[serde(default, with = "u128_string")]
    pub daily_cap_eth: u128,
    /// USDC units given in 24 hours, at most.
    #[serde(default, with = "u128_string")]
    pub daily_cap_usdc: u128,
    /// USDT units given in 24 hours, at most.
    #[serde(default, with = "u128_string")]
    pub daily_cap_usdt: u128,
    /// Wei the inventory address keeps for gas (claims and refunds).
    #[serde(default, with = "u128_string")]
    pub eth_gas_reserve: u128,
    /// Ethereum-pair quotes per minute from all clients together (each costs the maker's own
    /// endpoints a handful of reads: review E, L4).
    #[serde(default = "default_quotes_per_min")]
    pub quotes_per_min: u32,
    /// Ethereum-pair quotes per minute from one client (an IPv4 address or an IPv6 /64), counted
    /// before [`Self::quotes_per_min`], so one client cannot use up everyone's (review F, L5).
    #[serde(default = "default_quotes_per_client_per_min")]
    pub quotes_per_client_per_min: u32,
}

const fn default_quotes_per_min() -> u32 {
    120
}

const fn default_quotes_per_client_per_min() -> u32 {
    6
}

impl Default for EvmRiskConfig {
    fn default() -> Self {
        Self {
            max_locked_eth: 0,
            max_locked_usdc: 0,
            max_locked_usdt: 0,
            daily_cap_eth: 0,
            daily_cap_usdc: 0,
            daily_cap_usdt: 0,
            eth_gas_reserve: 0,
            quotes_per_min: default_quotes_per_min(),
            quotes_per_client_per_min: default_quotes_per_client_per_min(),
        }
    }
}

/// Every Ethereum pair, by its config key.
pub fn evm_pairs() -> Vec<EvmPair> {
    let mut v = Vec::new();
    for asset in [Asset::Eth, Asset::Usdc, Asset::Usdt] {
        for direction in [EvmDirection::SellLtr, EvmDirection::BuyLtr] {
            v.push(EvmPair { asset, direction });
        }
    }
    v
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
    /// The oldest a `file:` rate may be, in seconds (its file's modification time): older, from
    /// the future, or of a time that cannot be read, and the maker gives no quotes.
    #[serde(default = "default_rate_max_age")]
    pub rate_max_age: u64,
    /// The maker's bitcoind (its wallet funds the HTLCs; `txindex=1`, `blockfilterindex=1`).
    pub bitcoind: RpcConfig,
    /// The maker's latarisd.
    pub latarisd: RpcConfig,
    /// What it trades, by direction (`sell_ltr_for_btc`, `sell_btc_for_ltr`).
    pub pair: BTreeMap<String, PairConfig>,
    /// Limits.
    pub risk: RiskConfig,
    /// The Ethereum side, if the maker trades Ethereum pairs.
    #[serde(default)]
    pub ethereum: Option<EthereumConfig>,
    /// Ethereum pairs, by key (`sell_ltr_for_eth`, `sell_eth_for_ltr`, `…_usdc…`, `…_usdt…`).
    #[serde(default)]
    pub evm_pair: BTreeMap<String, EvmPairConfig>,
    /// Limits of the Ethereum pairs.
    #[serde(default)]
    pub evm_risk: EvmRiskConfig,
}

const fn default_reserved_per_client() -> usize {
    1
}

const fn default_step_secs() -> u64 {
    15
}

const fn default_rate_max_age() -> u64 {
    120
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

    /// The pinned `SwapLock` deployment of `[ethereum]`, checked (pairing, tokens).
    pub fn deployment(&self) -> Result<Option<Deployment>> {
        let Some(e) = &self.ethereum else {
            return Ok(None);
        };
        let cfg = |why: String| SwapError::Config(format!("ethereum: {why}"));
        let network = EvmNetwork::from_chain_id(e.chain_id)
            .ok_or_else(|| cfg(format!("unknown chain id {}", e.chain_id)))?;
        // Logs are searched from the deployment's block in bounded windows: on a public chain
        // the block must be given (review E, M2).
        if network != EvmNetwork::Anvil && e.from_block == 0 {
            return Err(cfg(
                "from_block (the deployment's block, as the deploy script prints it) is required"
                    .into(),
            ));
        }
        let addr = |s: &str| parse_address(s).map_err(|err| cfg(err.to_string()));
        let code_hash: [u8; 32] = hex::decode(e.code_hash.trim_start_matches("0x"))
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or_else(|| cfg("code_hash is 32 bytes of hex".into()))?;
        let mut tokens = Vec::new();
        if let Some(u) = &e.usdc {
            tokens.push((Asset::Usdc, addr(u)?));
        }
        if let Some(u) = &e.usdt {
            tokens.push((Asset::Usdt, addr(u)?));
        }
        let d = Deployment {
            network,
            contract: addr(&e.contract)?,
            code_hash,
            tokens,
        };
        d.check_allowed(self.networks()?.lataris)?;
        Ok(Some(d))
    }

    /// The Ethereum pair `pair`, if traded.
    pub fn evm_pair(&self, pair: EvmPair) -> Option<&EvmPairConfig> {
        self.evm_pair.get(&pair.key())
    }

    /// Refuses new Ethereum-pair swaps while two addresses of `ethereum.rpc` name one server, which
    /// would confirm what it says itself, or two servers whose gas would lie at one address. The open
    /// ones go on with what is configured.
    pub fn independent_ethereum(&self) -> Result<()> {
        self.ethereum.as_ref().map_or(Ok(()), |e| {
            ltr_swap::net::distinct_servers("Ethereum", &e.rpc)?;
            ltr_swap::eth::keys::distinct_operator_addresses(&e.rpc)
        })
    }

    /// Tells whether the Ethereum pairs are paused: no quote, no acceptance and no new lock, not even of a
    /// swap accepted before; the locked ones go on. By the kill switch, or while the operators are
    /// not independent ([`Self::independent_ethereum`]).
    pub fn evm_paused(&self) -> impl Fn() -> bool + Send + Sync + 'static {
        let kill = self.kill_switch.clone();
        let dependent = self.independent_ethereum().is_err();
        move || dependent || crate::guard::paused(&kill)
    }

    fn check(&self) -> Result<()> {
        let bad = |why: String| Err(SwapError::Config(why));
        self.networks()?;
        let deployment = self.deployment()?;
        if self.ethereum.as_ref().is_some_and(|e| e.rpc.is_empty()) {
            return bad("ethereum.rpc needs at least one URL".into());
        }
        if let Some(e) = &self.ethereum {
            let plan = e.gas_plan();
            if plan.per_swap == 0 || plan.per_day < plan.per_swap.saturating_mul(4) {
                return bad(
                    "ethereum: gas_top_up_per_day must cover the gas of four swaps at \
                     gas_fee_cap_gwei (above 0)"
                        .into(),
                );
            }
        }
        for (k, p) in &self.evm_pair {
            let Some(pair) = evm_pairs().into_iter().find(|x| x.key() == *k) else {
                return bad(format!("unknown pair {k}"));
            };
            let Some(d) = &deployment else {
                return bad(format!("pair {k} needs an [ethereum] section"));
            };
            d.token(pair.asset)
                .map_err(|e| SwapError::Config(format!("pair {k}: {e}")))?;
            if p.min == 0
                || p.min > p.max
                || p.spread_bps >= 10_000
                || p.tiers.iter().any(|t| t.spread_bps >= 10_000)
            {
                return bad(format!("pair {k}: min ≤ max and spreads below 100 %"));
            }
            crate::pricing::EvmRate::parse(&p.rate_source)?;
        }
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
        let (fund_by, lock_by) = r.deadlines();
        if fund_by == 0 || fund_by >= lock_by {
            return bad("risk: 0 < fund_by < lock_by".into());
        }
        // Terms take the lesser time to fund and then the protocol's wait for K confirmations
        // (takers refuse less, `ltr_swap::timeouts::bounded`): that must fit `lock_by`.
        let networks = self.networks()?;
        let mut schedules: Vec<(String, ltr_swap::timeouts::Schedule)> = self
            .pair
            .keys()
            .filter_map(|k| {
                [Direction::SellLtrForBtc, Direction::SellBtcForLtr]
                    .into_iter()
                    .find(|d| direction_key(*d) == k)
                    .map(|d| (k.clone(), ltr_swap::timeouts::schedule(networks, d)))
            })
            .collect();
        for k in self.evm_pair.keys() {
            if let Some(p) = evm_pairs().into_iter().find(|x| x.key() == *k) {
                schedules.push((
                    k.clone(),
                    ltr_swap::eth::terms::evm_schedule(networks.lataris, p.direction),
                ));
            }
        }
        for (k, s) in schedules {
            if let Err(e) = ltr_swap::engine::deadlines_within(0, &s, fund_by, lock_by) {
                return bad(format!("risk, pair {k}: {e}"));
            }
        }
        if r.max_concurrent == 0
            || r.max_reserved == 0
            || r.per_ip_per_min == 0
            || r.max_reserved_per_client == 0
        {
            return bad("risk: limits must be above 0".into());
        }
        if self.step_secs == 0 {
            return bad("step_secs must be above 0".into());
        }
        if self.rate_max_age == 0 {
            return bad("rate_max_age must be above 0".into());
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

/// The Ethereum part of the example (`ltr-maker example` prints it after [`EXAMPLE`]): a local
/// anvil chain; on the testnet, chain id 11155111, the published deployment and Circle's USDC.
pub const EXAMPLE_EVM: &str = r#"
[ethereum]
rpc = ["http://127.0.0.1:8545"]
chain_id = 31337
contract = "0x5FbDB2315678afecb367f032d93F642f64180aa3"
code_hash = "0x0000000000000000000000000000000000000000000000000000000000000000"
usdc = "0xe7f1725E7734CE288F8367e1Bb143E90bb3F0512"

[evm_pair.sell_ltr_for_eth]
rate_source = "fixed:1000000000000000"
spread_bps = 100
min = "100000000"
max = "10000000000"

[evm_pair.sell_eth_for_ltr]
rate_source = "fixed:1000000000000000"
spread_bps = 100
min = "1000000000000000"
max = "1000000000000000000"

[evm_pair.sell_ltr_for_usdc]
rate_source = "fixed:250000"
spread_bps = 100
min = "100000000"
max = "10000000000"

[evm_pair.sell_usdc_for_ltr]
rate_source = "fixed:250000"
spread_bps = 100
min = "1000000"
max = "1000000000"

[evm_risk]
max_locked_eth = "2000000000000000000"
max_locked_usdc = "10000000000"
daily_cap_eth = "5000000000000000000"
daily_cap_usdc = "50000000000"
eth_gas_reserve = "50000000000000000"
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
        assert_eq!(c.rate_max_age, 120, "the default");
        let c =
            Config::from_toml(&EXAMPLE.replace("demo = true", "demo = true\nrate_max_age = 30"))
                .unwrap();
        assert_eq!(c.rate_max_age, 30);
        assert!(
            Config::from_toml(&EXAMPLE.replace("demo = true", "demo = true\nrate_max_age = 0"))
                .is_err()
        );
    }

    fn with_evm() -> String {
        format!("{EXAMPLE}{EXAMPLE_EVM}")
    }

    #[test]
    fn parses_example_with_ethereum() {
        let c = Config::from_toml(&with_evm()).unwrap();
        let e = c.ethereum.as_ref().unwrap();
        assert_eq!(e.chain_id, 31_337);
        assert_eq!(e.gas_plan().per_swap, 9_000_000_000_000_000, "0.009 ETH");
        assert_eq!(e.gas_plan().per_day, 100_000_000_000_000_000, "0.1 ETH");
        let d = c.deployment().unwrap().unwrap();
        assert_eq!(d.network, EvmNetwork::Anvil);
        assert_eq!(d.tokens.len(), 1);
        let p = c
            .evm_pair(EvmPair {
                asset: Asset::Eth,
                direction: EvmDirection::SellLtr,
            })
            .unwrap();
        assert_eq!(p.max, 10_000_000_000);
        let p = c
            .evm_pair(EvmPair {
                asset: Asset::Eth,
                direction: EvmDirection::BuyLtr,
            })
            .unwrap();
        assert_eq!(p.max, 1_000_000_000_000_000_000, "wei as a decimal string");
        assert_eq!(c.evm_risk.max_locked_eth, 2_000_000_000_000_000_000);
        assert!(
            Config::from_toml(EXAMPLE)
                .unwrap()
                .deployment()
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn rejects_bad_evm_settings() {
        for (from, to) in [
            (
                "[evm_pair.sell_usdc_for_ltr]",
                "[evm_pair.sell_usdt_for_ltr]",
            ),
            (
                "[evm_pair.sell_usdc_for_ltr]",
                "[evm_pair.sell_dai_for_ltr]",
            ),
            ("chain_id = 31337", "chain_id = 5"),
            ("chain_id = 31337", "chain_id = 11155111"),
            ("chain_id = 31337", "chain_id = 31337\ngas_fee_cap_gwei = 0"),
            (
                "chain_id = 31337",
                "chain_id = 31337\ngas_top_up_per_day = \"35999999999999999\"",
            ),
            (
                "max_locked_usdc = \"10000000000\"",
                "max_locked_usdc = \"x\"",
            ),
        ] {
            let text = with_evm();
            assert!(text.contains(from), "{from}");
            assert!(
                Config::from_toml(&text.replacen(from, to, 1)).is_err(),
                "{to}"
            );
        }
        // An EVM pair without an [ethereum] section.
        let no_eth = with_evm().replace("[ethereum]", "[ethereum_off]");
        assert!(Config::from_toml(&no_eth).is_err());
    }

    /// The kit starts with two addresses of one Ethereum server, for the swaps that are open; new ones are
    /// refused, and the reason names the host without the rest, which may hold a key.
    #[test]
    fn two_addresses_of_one_ethereum_server_open_no_swap() {
        let twice = with_evm().replace(
            "rpc = [\"http://127.0.0.1:8545\"]",
            "rpc = [\"https://a.example/v2/key1\", \"https://A.example:443/v2/key2\"]",
        );
        let c = Config::from_toml(&twice).unwrap();
        let e = c.independent_ethereum().unwrap_err().to_string();
        assert!(e.contains("a.example") && !e.contains("key"), "{e}");
        assert!(c.evm_paused()());
        let mut c = Config::from_toml(&with_evm()).unwrap();
        c.independent_ethereum().unwrap();
        let dir = tempfile::tempdir().unwrap();
        c.kill_switch = dir.path().join("PAUSED");
        let paused = c.evm_paused();
        assert!(!paused());
        std::fs::write(&c.kill_switch, "").unwrap();
        assert!(paused());
    }

    /// The address of an operator's gas comes from four bytes of its host's name: two hosts that give the same
    /// one would share it. The pairs are paused then, and the reason names both.
    #[test]
    fn two_operators_with_one_gas_address_open_no_swap() {
        let shared = with_evm().replace(
            "rpc = [\"http://127.0.0.1:8545\"]",
            "rpc = [\"https://k566.rpc.example/v2/key1\", \"https://k28595.rpc.example/key2\"]",
        );
        let c = Config::from_toml(&shared).unwrap();
        let e = c.independent_ethereum().unwrap_err().to_string();
        for part in ["k566.rpc.example", "k28595.rpc.example", "gas", "address"] {
            assert!(e.contains(part), "{e}");
        }
        assert!(!e.contains("key"), "{e}");
        assert!(c.evm_paused()());
        let other = shared.replace("k28595", "k28596");
        assert!(!Config::from_toml(&other).unwrap().evm_paused()());
    }

    #[test]
    fn a_main_network_maker_is_accepted() {
        // Owner decision 2026-12-12: swaps are live on main; main pairs with Bitcoin's main network.
        let main = EXAMPLE
            .replace("network = \"regtest\"", "network = \"main\"")
            .replace("lock_by = 1800\n", "");
        let c = Config::from_toml(&main).unwrap();
        let n = c.networks().unwrap();
        assert_eq!((n.lataris, n.bitcoin), (Network::Main, BtcNetwork::Main));
        // The test networks' 30 minutes to lock are too few for main's confirmations: refused at
        // the start, never at a taker's expense; the protocol's own deadlines need no setting.
        let short = EXAMPLE.replace("network = \"regtest\"", "network = \"main\"");
        let e = Config::from_toml(&short).unwrap_err().to_string();
        assert!(e.contains("lock_by") && e.contains("15000"), "{e}");
        let unset = main.replace("fund_by = 600\n", "");
        let c = Config::from_toml(&unset).unwrap();
        assert_eq!(c.risk.fund_by, None);
        let ok = main.replace("fund_by = 600\n", "fund_by = 600\nlock_by = 21600\n");
        assert!(
            Config::from_toml(&ok).is_ok(),
            "both directions fit 6 hours"
        );
    }

    #[test]
    fn rejects_bad_limits() {
        for (from, to) in [
            ("quote_ttl = 60", "quote_ttl = 61"),
            ("fund_by = 600", "fund_by = 1800"),
            ("lock_by = 1800", "lock_by = 1799"),
            (
                "spread_bps = 100\nmin = 10000",
                "spread_bps = 10000\nmin = 10000",
            ),
            ("min = 10000\n", "min = 20000000\n"),
            ("network = \"regtest\"", "network = \"mainnet\""),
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
