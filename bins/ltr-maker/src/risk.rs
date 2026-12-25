//! The maker's limits (design §3.5, §5.1): griefing a maker ties up the attacker's capital for
//! D1, and these caps bound what any one client or day can reserve.

use std::collections::HashMap;
use std::net::IpAddr;

use ltr_swap::chain::ChainId;
use ltr_swap::eth::Asset;
use ltr_swap::eth::record::EvmSwapRecord;
use ltr_swap::eth::terms::{EvmDirection, EvmPair};
use ltr_swap::record::{Role, State, SwapRecord};
use ltr_swap::terms::Direction;
use ltr_swap::{Result, SwapError};

use crate::config::{EvmRiskConfig, RiskConfig};

/// Seconds in the daily window.
const DAY: u64 = 86_400;

/// What a [`RateLimiter`] window counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Counted {
    /// Every request of the API.
    Requests,
    /// Ethereum-pair quotes, each client's and all together (review E, L4; review F, L5).
    EvmQuotes,
}

/// Request counts per client and per IPv6 site in the current minute. A client is an IPv4 address or
/// an IPv6 /64 (one subscriber's network); a site, the /48 around it, has [`SITE_FACTOR`] times one
/// client's limit for all its /64s together.
#[derive(Debug, Default)]
pub struct RateLimiter {
    minute: u64,
    counts: HashMap<(Counted, Network), u32>,
}

/// A client's address or network ([`client_key`]) with 64, or a site's ([`site_key`]) with 48.
type Network = (IpAddr, u8);

/// How many times one client's limit a whole IPv6 /48 gets.
pub const SITE_FACTOR: u32 = 4;

/// Clients and sites counted in one minute at most: a new one past it is refused until the next.
const MAX_COUNTED: usize = 200_000;

/// The client `ip` counts as: the address itself (IPv4, also when IPv4-mapped), else its /64.
pub fn client_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
    }
}

/// The IPv6 /48 `ip` is in; `None` for an IPv4 address (also when IPv4-mapped).
pub fn site_key(ip: IpAddr) -> Option<IpAddr> {
    match ip.to_canonical() {
        IpAddr::V4(_) => None,
        IpAddr::V6(v6) => {
            let s = v6.segments();
            Some(IpAddr::V6(std::net::Ipv6Addr::new(
                s[0], s[1], s[2], 0, 0, 0, 0, 0,
            )))
        }
    }
}

impl RateLimiter {
    /// Count a request from `ip` at `now`; refused beyond `per_min` in the current minute.
    pub fn allow(&mut self, ip: IpAddr, now: u64, per_min: u32) -> bool {
        self.allow_counted(Counted::Requests, ip, now, per_min)
    }

    /// Count one of `what` from `ip` at `now`; refused beyond `per_min` in the current minute.
    pub fn allow_counted(&mut self, what: Counted, ip: IpAddr, now: u64, per_min: u32) -> bool {
        let minute = now / 60;
        if self.minute != minute {
            self.minute = minute;
            self.counts.clear();
        }
        let client = client_key(ip);
        let mut nets: Vec<(Network, u32)> = vec![((client, 64), per_min)];
        if let Some(site) = site_key(ip) {
            nets.push(((site, 48), per_min.saturating_mul(SITE_FACTOR)));
        }
        // Counted only when both let it through: what one client is refused costs its site nothing.
        let full = |net: Network, limit: u32| match self.counts.get(&(what, net)) {
            Some(n) => *n >= limit,
            None => limit == 0 || self.counts.len() >= MAX_COUNTED,
        };
        if nets.iter().any(|(net, limit)| full(*net, *limit)) {
            return false;
        }
        for (net, _) in nets {
            let n = self.counts.entry((what, net)).or_insert(0);
            *n = n.saturating_add(1);
        }
        true
    }
}

/// What the maker gives in a swap, and on which chain.
fn given(rec: &SwapRecord) -> Option<(ChainId, u64, u64)> {
    let t = rec.terms().ok()?;
    let created = rec.log.first().map_or(0, |l| l.time);
    Some((t.direction.c2(), t.amount_c2, created))
}

/// Refuse a new swap in which the maker gives `amount_c2` on `direction`'s C2 if it would pass a
/// limit, given the maker's `records` at `now`.
pub fn check_new_swap(
    risk: &RiskConfig,
    records: &[SwapRecord],
    direction: Direction,
    amount_c2: u64,
    now: u64,
) -> Result<()> {
    let mine: Vec<&SwapRecord> = records.iter().filter(|r| r.role == Role::Maker).collect();
    let open = mine
        .iter()
        .filter(|r| !r.counted_state().is_final())
        .count();
    if open >= risk.max_concurrent {
        return Err(SwapError::Refused("busy: too many swaps open".into()));
    }
    let reserved = mine
        .iter()
        .filter(|r| r.state == State::Accepted && r.own_lock.is_none())
        .count();
    if reserved >= risk.max_reserved {
        return Err(SwapError::Refused("busy: too many swaps reserved".into()));
    }
    let chain = direction.c2();
    let (max_locked, cap) = match chain {
        ChainId::Bitcoin => (risk.max_locked_btc, risk.daily_cap_btc),
        ChainId::Lataris => (risk.max_locked_ltr, risk.daily_cap_ltr),
        // Ethereum pairs are checked by `check_new_evm_swap`.
        ChainId::Ethereum => (0, 0),
    };
    let mut locked = amount_c2;
    let mut today = amount_c2;
    for r in &mine {
        let Some((c, amount, created)) = given(r) else {
            continue;
        };
        if c != chain {
            continue;
        }
        if locked_state(r.counted_state()) {
            locked = locked.saturating_add(amount);
        }
        if now.saturating_sub(created) < DAY && r.counted_state() != State::Abandoned {
            today = today.saturating_add(amount);
        }
    }
    if locked > max_locked {
        return Err(SwapError::Refused(format!(
            "the maker's {chain:?} limit is reached"
        )));
    }
    if today > cap {
        return Err(SwapError::Refused(format!(
            "the maker's daily {chain:?} cap is reached"
        )));
    }
    Ok(())
}

/// The limits a new Bitcoin-pair swap shares with the Ethereum pairs' book: the counts of
/// `[risk]` over both books, and, when the maker gives LTR, the LTR it gives in Ethereum pairs
/// against `max_locked_ltr` and `daily_cap_ltr` (as [`check_new_evm_swap`] counts the Bitcoin
/// pairs' LTR). [`check_new_swap`] checks the Bitcoin book itself.
pub fn check_shared_with_evm(
    risk: &RiskConfig,
    btc_records: &[SwapRecord],
    evm_records: &[EvmSwapRecord],
    direction: Direction,
    amount_c2: u64,
    now: u64,
) -> Result<()> {
    let btc: Vec<&SwapRecord> = btc_records
        .iter()
        .filter(|r| r.role == Role::Maker)
        .collect();
    let evm: Vec<&EvmSwapRecord> = evm_records
        .iter()
        .filter(|r| r.role == Role::Maker)
        .collect();
    let open = btc.iter().filter(|r| !r.counted_state().is_final()).count()
        + evm.iter().filter(|r| !r.counted_state().is_final()).count();
    if open >= risk.max_concurrent {
        return Err(SwapError::Refused("busy: too many swaps open".into()));
    }
    let reserved = btc
        .iter()
        .filter(|r| r.state == State::Accepted && r.own_lock.is_none())
        .count()
        + evm.iter().filter(|r| evm_reserved(r)).count();
    if reserved >= risk.max_reserved {
        return Err(SwapError::Refused("busy: too many swaps reserved".into()));
    }
    if direction.c2() != ChainId::Lataris {
        return Ok(());
    }
    let mut locked = u128::from(amount_c2);
    let mut today = u128::from(amount_c2);
    let mut add = |amount: u128, state: State, created: u64| {
        if locked_state(state) {
            locked = locked.saturating_add(amount);
        }
        if now.saturating_sub(created) < DAY && state != State::Abandoned {
            today = today.saturating_add(amount);
        }
    };
    for r in &btc {
        if let Some((ChainId::Lataris, amount, created)) = given(r) {
            add(u128::from(amount), r.counted_state(), created);
        }
    }
    for r in &evm {
        if let Some((p, amount, created)) = evm_given(r)
            && p.direction == EvmDirection::BuyLtr
        {
            add(amount, r.counted_state(), created);
        }
    }
    if locked > u128::from(risk.max_locked_ltr) {
        return Err(SwapError::Refused(
            "the maker's LTR limit is reached".into(),
        ));
    }
    if today > u128::from(risk.daily_cap_ltr) {
        return Err(SwapError::Refused(
            "the maker's daily LTR cap is reached".into(),
        ));
    }
    Ok(())
}

/// What accepted Ethereum-pair swaps still have to lock of `asset` from the inventory address:
/// the maker's swaps selling `asset` that are accepted and have sent no lock yet.
pub fn evm_promised(records: &[EvmSwapRecord], asset: Asset) -> u128 {
    records
        .iter()
        .filter(|r| r.role == Role::Maker && evm_reserved(r))
        .filter_map(evm_given)
        .filter(|(p, _, _)| p.direction == EvmDirection::SellLtr && p.asset == asset)
        .fold(0u128, |sum, (_, amount, _)| sum.saturating_add(amount))
}

/// Refuse a new Ethereum-pair swap the inventory address cannot honour: what it would lock
/// (`amount_c2`, selling ETH or a token) on top of what accepted swaps still have to lock
/// (`promised`), and `reserve` wei kept for gas. `have_eth` and `have_token` are the address's
/// balances (review E, L4: quotes cannot promise the same coins twice).
pub fn check_evm_inventory(
    have_eth: u128,
    have_token: u128,
    reserve: u128,
    pair: EvmPair,
    amount_c2: u128,
    promised: u128,
) -> Result<()> {
    let gives = pair.direction == EvmDirection::SellLtr;
    let committed = if gives {
        amount_c2.saturating_add(promised)
    } else {
        0
    };
    let need_eth = if pair.asset == Asset::Eth {
        committed.saturating_add(reserve)
    } else {
        reserve
    };
    if have_eth < need_eth {
        return Err(SwapError::Refused(
            "the maker's ETH inventory is too low".into(),
        ));
    }
    if gives && pair.asset != Asset::Eth && have_token < committed {
        return Err(SwapError::Refused(format!(
            "the maker's {} inventory is too low",
            pair.asset.symbol()
        )));
    }
    Ok(())
}

/// Refuse an acceptance from `client` while it holds `risk.max_reserved_per_client` swaps or more
/// that are accepted and unpaid (no lock of the taker seen, in either book): an unpaid order reserves
/// inventory until `fund_by`. The clients of one IPv6 /48 together may hold half of
/// `risk.max_reserved` that way (at least one client's share). `clients` names each swap's client.
pub fn check_client<S: std::hash::BuildHasher>(
    risk: &RiskConfig,
    btc_records: &[SwapRecord],
    evm_records: &[EvmSwapRecord],
    clients: &HashMap<[u8; 16], String, S>,
    client: &str,
) -> Result<()> {
    let unpaid_btc = btc_records.iter().filter(|r| {
        r.role == Role::Maker
            && r.state == State::Accepted
            && r.own_lock.is_none()
            && r.other_outpoint.is_none()
    });
    let unpaid_evm = evm_records.iter().filter(|r| {
        r.role == Role::Maker && evm_reserved(r) && r.ltr_outpoint.is_none() && r.eth_lock.is_none()
    });
    let holders: Vec<&String> = unpaid_btc
        .map(|r| &r.id)
        .chain(unpaid_evm.map(|r| &r.id))
        .filter_map(|id| clients.get(id))
        .collect();
    let site_of = |c: &str| c.parse().ok().and_then(site_key);
    let mine = holders.iter().filter(|c| **c == client).count();
    let near = site_of(client).map_or(0, |site| {
        holders.iter().filter(|c| site_of(c) == Some(site)).count()
    });
    let per_site = (risk.max_reserved / 2).max(risk.max_reserved_per_client);
    if mine >= risk.max_reserved_per_client || near >= per_site {
        return Err(SwapError::Refused(
            "busy: this network address has an order not yet paid; pay or cancel it first".into(),
        ));
    }
    Ok(())
}

/// Whether the maker counts this Ethereum-pair record as reserved: accepted, nothing locked.
fn evm_reserved(r: &EvmSwapRecord) -> bool {
    r.state == State::Accepted && r.ltr_lock.is_none() && r.eth_txs.is_empty()
}

/// What the maker gives in an Ethereum-pair swap: the pair, the amount, when it was made.
fn evm_given(r: &EvmSwapRecord) -> Option<(EvmPair, u128, u64)> {
    let t = r.terms().ok()?;
    let created = r.log.first().map_or(0, |l| l.time);
    Some((t.pair, t.amount_c2, created))
}

fn locked_state(s: State) -> bool {
    matches!(
        s,
        State::Accepted | State::Locked | State::RefundPending | State::Refunding
    )
}

/// Refuse a new Ethereum-pair swap in which the maker gives `amount_c2` on `pair`'s C2 if it
/// would pass a limit: the counts of `[risk]` over all pairs; LTR given against
/// `max_locked_ltr` and `daily_cap_ltr` (Bitcoin pairs' LTR included); ETH and tokens against
/// `[evm_risk]`.
#[allow(clippy::too_many_arguments)]
pub fn check_new_evm_swap(
    risk: &RiskConfig,
    evm_risk: &EvmRiskConfig,
    btc_records: &[SwapRecord],
    evm_records: &[EvmSwapRecord],
    pair: EvmPair,
    amount_c2: u128,
    now: u64,
) -> Result<()> {
    let btc: Vec<&SwapRecord> = btc_records
        .iter()
        .filter(|r| r.role == Role::Maker)
        .collect();
    let evm: Vec<&EvmSwapRecord> = evm_records
        .iter()
        .filter(|r| r.role == Role::Maker)
        .collect();
    let open = btc.iter().filter(|r| !r.counted_state().is_final()).count()
        + evm.iter().filter(|r| !r.counted_state().is_final()).count();
    if open >= risk.max_concurrent {
        return Err(SwapError::Refused("busy: too many swaps open".into()));
    }
    let reserved = btc
        .iter()
        .filter(|r| r.state == State::Accepted && r.own_lock.is_none())
        .count()
        + evm.iter().filter(|r| evm_reserved(r)).count();
    if reserved >= risk.max_reserved {
        return Err(SwapError::Refused("busy: too many swaps reserved".into()));
    }
    let mut locked = amount_c2;
    let mut today = amount_c2;
    let mut add = |amount: u128, state: State, created: u64| {
        if locked_state(state) {
            locked = locked.saturating_add(amount);
        }
        if now.saturating_sub(created) < DAY && state != State::Abandoned {
            today = today.saturating_add(amount);
        }
    };
    let (max_locked, cap, what) = match pair.direction {
        EvmDirection::BuyLtr => {
            for r in &btc {
                if let Some((ChainId::Lataris, amount, created)) = given(r) {
                    add(u128::from(amount), r.counted_state(), created);
                }
            }
            for r in &evm {
                if let Some((p, amount, created)) = evm_given(r)
                    && p.direction == EvmDirection::BuyLtr
                {
                    add(amount, r.counted_state(), created);
                }
            }
            (
                u128::from(risk.max_locked_ltr),
                u128::from(risk.daily_cap_ltr),
                "LTR",
            )
        }
        EvmDirection::SellLtr => {
            for r in &evm {
                if let Some((p, amount, created)) = evm_given(r)
                    && p == pair
                {
                    add(amount, r.counted_state(), created);
                }
            }
            match pair.asset {
                Asset::Eth => (evm_risk.max_locked_eth, evm_risk.daily_cap_eth, "ETH"),
                Asset::Usdc => (evm_risk.max_locked_usdc, evm_risk.daily_cap_usdc, "USDC"),
                Asset::Usdt => (evm_risk.max_locked_usdt, evm_risk.daily_cap_usdt, "USDT"),
            }
        }
    };
    if locked > max_locked {
        return Err(SwapError::Refused(format!(
            "the maker's {what} limit is reached"
        )));
    }
    if today > cap {
        return Err(SwapError::Refused(format!(
            "the maker's daily {what} cap is reached"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use std::net::Ipv4Addr;

    use ltr_swap::eth::engine::gas::{GasLine, GasPlan};

    fn risk() -> RiskConfig {
        RiskConfig {
            max_concurrent: 3,
            max_reserved: 2,
            max_locked_btc: 1_000,
            max_locked_ltr: 1_000,
            daily_cap_btc: 1_500,
            daily_cap_ltr: 1_500,
            per_ip_per_min: 2,
            quote_ttl: 60,
            fund_by: Some(600),
            lock_by: Some(1_800),
            max_reserved_per_client: 1,
            btc_fee_reserve: 0,
        }
    }

    #[test]
    fn per_ip_rates() {
        let mut l = RateLimiter::default();
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        assert!(l.allow(ip, 60, 2));
        assert!(l.allow(ip, 61, 2));
        assert!(!l.allow(ip, 62, 2));
        assert!(
            l.allow(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), 62, 2),
            "another client"
        );
        assert!(l.allow(ip, 120, 2), "a new minute");
    }

    fn evm_risk() -> EvmRiskConfig {
        EvmRiskConfig {
            max_locked_eth: 1_000,
            max_locked_usdc: 500,
            max_locked_usdt: 0,
            daily_cap_eth: 1_500,
            daily_cap_usdc: 700,
            daily_cap_usdt: 0,
            eth_gas_reserve: 0,
            quotes_per_min: 120,
            quotes_per_client_per_min: 6,
        }
    }

    #[test]
    fn evm_caps() {
        let sell = |asset| EvmPair {
            asset,
            direction: EvmDirection::SellLtr,
        };
        let buy = EvmPair {
            asset: Asset::Eth,
            direction: EvmDirection::BuyLtr,
        };
        let r = risk();
        let e = evm_risk();
        assert!(check_new_evm_swap(&r, &e, &[], &[], sell(Asset::Eth), 1_000, 0).is_ok());
        assert!(
            check_new_evm_swap(&r, &e, &[], &[], sell(Asset::Eth), 1_001, 0).is_err(),
            "above max_locked_eth"
        );
        assert!(
            check_new_evm_swap(&r, &e, &[], &[], sell(Asset::Usdc), 501, 0).is_err(),
            "above max_locked_usdc"
        );
        assert!(
            check_new_evm_swap(&r, &e, &[], &[], sell(Asset::Usdt), 1, 0).is_err(),
            "no USDT allowance"
        );
        assert!(
            check_new_evm_swap(&r, &e, &[], &[], buy, 1_001, 0).is_err(),
            "the maker gives LTR: max_locked_ltr"
        );
        assert!(check_new_evm_swap(&r, &e, &[], &[], buy, 1_000, 0).is_ok());
    }

    #[test]
    fn one_ipv6_network_is_one_client() {
        let mut l = RateLimiter::default();
        let a: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        let other: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert!(l.allow(a, 60, 2));
        assert!(l.allow(b, 61, 2));
        assert!(!l.allow(a, 62, 2), "two addresses of one /64 share a limit");
        assert!(l.allow(other, 62, 2), "another /64");
        let mapped: IpAddr = "::ffff:10.0.0.1".parse().unwrap();
        assert!(l.allow(mapped, 62, 2));
        assert!(l.allow(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), 62, 2));
        assert!(
            !l.allow(mapped, 62, 2),
            "an IPv4-mapped address is its IPv4 address"
        );
    }

    #[test]
    fn one_ipv6_site_is_counted_as_a_whole_too() {
        // The /64s of one /48 together get four times one client's requests.
        let mut l = RateLimiter::default();
        let of = |site: u16, net: u16| -> IpAddr {
            format!("2001:db8:{site:x}:{net:x}::1").parse().unwrap()
        };
        for net in 0..8 {
            assert!(l.allow(of(1, net), 60, 2), "{net}");
        }
        assert!(!l.allow(of(1, 9), 61, 2), "a ninth /64 of the /48");
        assert!(l.allow(of(2, 9), 61, 2), "another /48");
        assert!(l.allow(of(1, 9), 120, 2), "a new minute");
        // A request its own /64 is refused counts for nobody else of the /48.
        for _ in 0..20 {
            l.allow(of(1, 9), 121, 2);
        }
        for net in 0..6 {
            assert!(l.allow(of(1, net), 122, 2), "{net}");
        }
    }

    #[test]
    fn one_ipv6_site_never_reserves_the_whole_book() {
        let evm = |id: u8| -> EvmSwapRecord {
            serde_json::from_str(&format!(
                r#"{{"id":[{id},1,1,1,1,1,1,1,1,1,1,1,1,1,1,1],"role":"maker","n":0,"terms":{{"bytes":"01","signature":"02"}},"maker_pk":"03","state":"accepted","ltr_lock":null,"ltr_outpoint":null,"ltr_claim":null,"ltr_refund":null,"eth_memo":"","eth_lock":null,"eth_txs":[],"preimage":null,"payout_ltr":"x","payout_eth":"0x0000000000000000000000000000000000000001","memo_nonce":[0,0,0,0],"maker_url":null,"sibling":null,"restored":false,"attention":[],"log":[]}}"#
            ))
            .unwrap()
        };
        let mut r = risk();
        r.max_reserved = 5;
        let of = |site: u16, net: u16| -> String {
            let ip = format!("2001:db8:{site:x}:{net:x}::1");
            client_key(ip.parse().unwrap()).to_string()
        };
        // Two unpaid orders from two /64s of one /48: half of five.
        let book = [evm(1), evm(2)];
        let clients: HashMap<[u8; 16], String> =
            [(book[0].id, of(1, 1)), (book[1].id, of(1, 2))].into();
        assert!(check_client(&r, &[], &book[..1], &clients, &of(1, 3)).is_ok());
        assert!(check_client(&r, &[], &book, &clients, &of(1, 3)).is_err());
        assert!(check_client(&r, &[], &book, &clients, &of(2, 3)).is_ok());
        assert!(check_client(&r, &[], &book, &clients, "192.0.2.7").is_ok());
    }

    #[test]
    fn a_bitcoin_pair_counts_the_ethereum_book() {
        let evm = |id: u8, state: &str| -> EvmSwapRecord {
            serde_json::from_str(&format!(
                r#"{{"id":[{id},1,1,1,1,1,1,1,1,1,1,1,1,1,1,1],"role":"maker","n":0,"terms":{{"bytes":"01","signature":"02"}},"maker_pk":"03","state":"{state}","ltr_lock":null,"ltr_outpoint":null,"ltr_claim":null,"ltr_refund":null,"eth_memo":"","eth_lock":null,"eth_txs":[],"preimage":null,"payout_ltr":"x","payout_eth":"0x0000000000000000000000000000000000000001","memo_nonce":[0,0,0,0],"maker_url":null,"sibling":null,"restored":false,"attention":[],"log":[]}}"#
            ))
            .unwrap()
        };
        let r = risk();
        assert!(check_shared_with_evm(&r, &[], &[], Direction::SellLtrForBtc, 1, 0).is_ok());
        // Two Ethereum swaps reserved (accepted, nothing locked): max_reserved is 2.
        let two = [evm(1, "accepted"), evm(2, "accepted")];
        assert!(
            check_shared_with_evm(&r, &[], &two, Direction::SellLtrForBtc, 1, 0).is_err(),
            "reservations span both books"
        );
        // Three open (max_concurrent 3).
        let three = [evm(1, "locked"), evm(2, "locked"), evm(3, "claiming")];
        let e = check_shared_with_evm(&r, &[], &three, Direction::SellLtrForBtc, 1, 0);
        assert!(e.unwrap_err().to_string().contains("too many"));
        // Finished ones do not count.
        let done = [evm(1, "done"), evm(2, "refunded"), evm(3, "abandoned")];
        assert!(check_shared_with_evm(&r, &[], &done, Direction::SellBtcForLtr, 1_000, 0).is_ok());
        assert!(
            check_shared_with_evm(&r, &[], &done, Direction::SellBtcForLtr, 1_001, 0).is_err(),
            "the maker gives LTR: max_locked_ltr"
        );
    }

    /// A swap that is only watched takes no place: payments to its lock's address cost a taker next to
    /// nothing. It counts like a locked one while coins of the maker may be at risk in it.
    #[test]
    fn watched_swaps_count_only_with_coins_at_risk() {
        let watched = |id: u8, state: &str, at_risk: bool| -> EvmSwapRecord {
            serde_json::from_str(&format!(
                r#"{{"id":[{id},1,1,1,1,1,1,1,1,1,1,1,1,1,1,1],"role":"maker","n":0,"terms":{{"bytes":"01","signature":"02"}},"maker_pk":"03","state":"{state}","ltr_lock":null,"ltr_outpoint":null,"ltr_claim":null,"ltr_refund":null,"eth_memo":"","eth_lock":null,"eth_txs":[],"preimage":null,"payout_ltr":"x","payout_eth":"0x0000000000000000000000000000000000000001","memo_nonce":[0,0,0,0],"maker_url":null,"sibling":null,"restored":false,"attention":[],"log":[],"watch":{{"next":0,"at_risk":{at_risk},"busy":false,"found":[],"refunding":null}}}}"#
            ))
            .unwrap()
        };
        let (r, e) = (risk(), evm_risk());
        let pair = EvmPair {
            asset: Asset::Eth,
            direction: EvmDirection::BuyLtr,
        };
        let new = |book: &[EvmSwapRecord]| {
            let evm = check_new_evm_swap(&r, &e, &[], book, pair, 1_000, 0).is_ok();
            let btc = check_shared_with_evm(&r, &[], book, Direction::SellBtcForLtr, 1_000, 0);
            assert_eq!(evm, btc.is_ok());
            evm
        };
        let many: Vec<_> = (0..200).map(|i| watched(i, "watching", false)).collect();
        assert!(new(&many), "200 swaps with nothing at risk stop no quote");
        let plan = GasPlan::new(1_000_000_000, 0);
        let line = GasLine {
            operator: "a".into(),
            address: [0; 20],
            least: plan.per_swap,
        };
        assert!(plan.enough(&[line], &many), "nor do they need gas");
        let three: Vec<_> = (0..3).map(|i| watched(i, "watching", true)).collect();
        assert!(!new(&three), "coins at risk: three are open");
        let three: Vec<_> = (0..3).map(|i| watched(i, "claiming", false)).collect();
        assert!(!new(&three), "claims are work to finish");
    }

    /// Review E, L4: what accepted swaps still have to lock counts against the inventory, so
    /// quotes cannot promise the same ETH twice.
    #[test]
    fn inventory_counts_what_open_swaps_will_lock() {
        let sell_eth = EvmPair {
            asset: Asset::Eth,
            direction: EvmDirection::SellLtr,
        };
        let eth = 1_000_000_000_000_000_000u128;
        // 1 ETH at the address, 0.1 ETH kept for gas, nothing promised: 0.6 ETH fits.
        assert!(check_evm_inventory(eth, 0, eth / 10, sell_eth, 6 * eth / 10, 0).is_ok());
        // 0.6 ETH already promised to an accepted swap: another 0.6 ETH does not.
        assert!(
            check_evm_inventory(eth, 0, eth / 10, sell_eth, 6 * eth / 10, 6 * eth / 10).is_err()
        );
        // The maker buying ETH needs only the gas reserve.
        let buy = EvmPair {
            asset: Asset::Eth,
            direction: EvmDirection::BuyLtr,
        };
        assert!(check_evm_inventory(eth / 10, 0, eth / 10, buy, 5 * eth, 0).is_ok());
        // A token: its balance against the promised token units.
        let sell_usdc = EvmPair {
            asset: Asset::Usdc,
            direction: EvmDirection::SellLtr,
        };
        assert!(check_evm_inventory(eth, 1_000, eth / 10, sell_usdc, 600, 0).is_ok());
        assert!(check_evm_inventory(eth, 1_000, eth / 10, sell_usdc, 600, 600).is_err());
    }

    #[test]
    fn caps_on_an_empty_book() {
        assert!(check_new_swap(&risk(), &[], Direction::SellLtrForBtc, 1_000, 0).is_ok());
        assert!(
            check_new_swap(&risk(), &[], Direction::SellLtrForBtc, 1_001, 0).is_err(),
            "above max_locked"
        );
        let mut r = risk();
        r.daily_cap_ltr = 10;
        assert!(
            check_new_swap(&r, &[], Direction::SellBtcForLtr, 11, 0).is_err(),
            "above the daily cap"
        );
    }

    #[test]
    fn unpaid_orders_from_one_client_never_block_another() {
        let evm = |id: u8, state: &str| -> EvmSwapRecord {
            serde_json::from_str(&format!(
                r#"{{"id":[{id},1,1,1,1,1,1,1,1,1,1,1,1,1,1,1],"role":"maker","n":0,"terms":{{"bytes":"01","signature":"02"}},"maker_pk":"03","state":"{state}","ltr_lock":null,"ltr_outpoint":null,"ltr_claim":null,"ltr_refund":null,"eth_memo":"","eth_lock":null,"eth_txs":[],"preimage":null,"payout_ltr":"x","payout_eth":"0x0000000000000000000000000000000000000001","memo_nonce":[0,0,0,0],"maker_url":null,"sibling":null,"restored":false,"attention":[],"log":[]}}"#
            ))
            .unwrap()
        };
        let mut r = risk();
        r.max_reserved = 10;
        let a = client_key("192.0.2.7".parse().unwrap()).to_string();
        let b = client_key("198.51.100.9".parse().unwrap()).to_string();
        // Five unpaid orders, all from client a (as many as a's acceptances got through before
        // the cap): a may not add one; b may.
        let book: Vec<EvmSwapRecord> = (1..=5).map(|i| evm(i, "accepted")).collect();
        let clients: HashMap<[u8; 16], String> = book.iter().map(|x| (x.id, a.clone())).collect();
        let e = check_client(&r, &[], &book, &clients, &a).unwrap_err();
        assert!(e.to_string().contains("not yet paid"), "{e}");
        assert!(
            check_client(&r, &[], &book, &clients, &b).is_ok(),
            "another client"
        );
        // Paid (the taker's lock seen), finished or nobody's: not counted.
        let done: Vec<EvmSwapRecord> = vec![evm(1, "abandoned"), evm(2, "locked")];
        let clients: HashMap<[u8; 16], String> = done.iter().map(|x| (x.id, a.clone())).collect();
        assert!(check_client(&r, &[], &done, &clients, &a).is_ok());
        assert!(check_client(&r, &[], &book, &HashMap::new(), &a).is_ok());
        r.max_reserved_per_client = 6;
        let clients: HashMap<[u8; 16], String> = book.iter().map(|x| (x.id, a.clone())).collect();
        assert!(
            check_client(&r, &[], &book, &clients, &a).is_ok(),
            "a cap of 6"
        );
    }
}
