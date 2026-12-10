//! The address manager ([P2P-9]) driven by a program of operations: learn addresses from
//! sources, connection attempts and successes, selection, sampling, save and reload. After every
//! step its tables are consistent; selection only returns known addresses; a save reloads to the
//! same addresses and saves again identically.
#![no_main]
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use ltr_fuzz::Bytes;
use ltr_p2p::TimedAddr;
use ltr_p2p::addrman::AddrMan;
use ltr_p2p::util::Rng;
use libfuzzer_sys::fuzz_target;

fn ip(b: &mut Bytes<'_>) -> IpAddr {
    // A small space, so addresses repeat and groups collide.
    if b.u8() % 4 == 0 {
        IpAddr::V6(Ipv6Addr::new(0x2001, 0x0db8 + u16::from(b.u8() % 2), 0, 0, 0, 0, 0, u16::from(b.u8())))
    } else {
        IpAddr::V4(Ipv4Addr::new(1 + b.u8() % 8, b.u8() % 4, b.u8() % 4, b.u8()))
    }
}

fuzz_target!(|data: &[u8]| {
    let mut b = Bytes::new(data);
    let mut am = AddrMan::new([b.u8(); 32]);
    let mut rng = Rng::from_seed(b.u64());
    let mut now: u64 = 1_700_000_000;
    let mut known: Vec<SocketAddr> = Vec::new();
    let mut steps = 0;
    while !b.is_empty() && steps < 2_000 {
        steps += 1;
        now += u64::from(b.u16());
        match b.u8() % 8 {
            0 | 1 | 2 => {
                let addr = SocketAddr::new(ip(&mut b), 9_000 + u16::from(b.u8() % 3));
                let source = ip(&mut b);
                let a = TimedAddr {
                    time: now.saturating_sub(u64::from(b.u32())).saturating_add(u64::from(b.u8())),
                    services: u64::from(b.u8()),
                    addr,
                };
                am.add(&a, &source, now);
                known.push(addr);
            }
            3 => {
                if let Some(a) = known.get(b.below(known.len())) {
                    am.attempt(a, now);
                }
            }
            4 => {
                if let Some(a) = known.get(b.below(known.len())) {
                    am.good(a, now);
                }
            }
            5 => {
                let skip_port = 9_000 + u16::from(b.u8() % 3);
                if let Some(a) = am.select(&mut rng, now, |a| a.port() == skip_port) {
                    assert!(am.contains(&a) && a.port() != skip_port, "selected an unknown or skipped address");
                }
                if let Some(a) = am.select_new(&mut rng, now, |_| false) {
                    assert!(am.contains(&a));
                }
            }
            6 => {
                let max = 1 + b.below(50);
                let s = am.sample(&mut rng, now, max);
                assert!(s.len() <= max);
                assert!(s.iter().all(|t| am.contains(&t.addr)));
            }
            _ => {
                let saved = am.serialize();
                let back = AddrMan::deserialize(&saved, now).expect("a saved addrman reloads");
                assert_eq!(back.len(), am.len(), "reload keeps every address");
                assert_eq!(back.tried_count(), am.tried_count());
                assert_eq!(back.serialize(), saved, "a reload saves identically");
                back.check_invariants().expect("reloaded tables");
                am = back;
            }
        }
        am.check_invariants().expect("addrman tables");
        assert!(am.tried_count() <= am.len());
    }
});
