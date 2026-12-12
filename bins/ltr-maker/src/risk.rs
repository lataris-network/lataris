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

/// Per-client request counts, one-minute windows. A client is an IPv4 address or an IPv6 /64
/// (one subscriber's network: its addresses are free to the attacker).
#[derive(Debug, Default)]
pub struct RateLimiter {
    windows: HashMap<IpAddr, (u64, u32)>,
}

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

impl RateLimiter {
    /// Count a request from `ip` at `now`; refused beyond `per_min` in the current minute.
    pub fn allow(&mut self, ip: IpAddr, now: u64, per_min: u32) -> bool {
        let ip = client_key(ip);
        let minute = now / 60;
        // Forget old windows so the map stays small.
        if self.windows.len() > 10_000 {
            self.windows.retain(|_, (m, _)| *m == minute);
        }
        let entry = self.windows.entry(ip).or_insert((minute, 0));
        if entry.0 != minute {
            *entry = (minute, 0);
        }
        if entry.1 >= per_min {
            return false;
        }
        entry.1 = entry.1.saturating_add(1);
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
    let open = mine.iter().filter(|r| !r.state.is_final()).count();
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
        if matches!(
            r.state,
            State::Accepted | State::Locked | State::RefundPending | State::Refunding
        ) {
            locked = locked.saturating_add(amount);
        }
        if now.saturating_sub(created) < DAY && r.state != State::Abandoned {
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
    let open = btc.iter().filter(|r| !r.state.is_final()).count()
        + evm.iter().filter(|r| !r.state.is_final()).count();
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
            add(u128::from(amount), r.state, created);
        }
    }
    for r in &evm {
        if let Some((p, amount, created)) = evm_given(r)
            && p.direction == EvmDirection::BuyLtr
        {
            add(amount, r.state, created);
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
    let open = btc.iter().filter(|r| !r.state.is_final()).count()
        + evm.iter().filter(|r| !r.state.is_final()).count();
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
                    add(u128::from(amount), r.state, created);
                }
            }
            for r in &evm {
                if let Some((p, amount, created)) = evm_given(r)
                    && p.direction == EvmDirection::BuyLtr
                {
                    add(amount, r.state, created);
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
                    add(amount, r.state, created);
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
            fund_by: 600,
            lock_by: 1_800,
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
}
