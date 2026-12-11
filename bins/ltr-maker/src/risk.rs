//! The maker's limits (design §3.5, §5.1): griefing a maker ties up the attacker's capital for
//! D1, and these caps bound what any one client or day can reserve.

use std::collections::HashMap;
use std::net::IpAddr;

use ltr_swap::chain::ChainId;
use ltr_swap::record::{Role, State, SwapRecord};
use ltr_swap::terms::Direction;
use ltr_swap::{Result, SwapError};

use crate::config::RiskConfig;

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
