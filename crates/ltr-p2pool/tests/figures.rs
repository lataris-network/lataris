//! The figures for whoever shows a pool (§13), beside the same worked out by hand.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::missing_panics_doc
)]

mod support;

use ltr_consensus::pow::U512;
use ltr_p2pool::{ChainParams, Figures, ShareId};
use support::{H, MAIN_BITS, T0, easy, lock, main_id, mine_block};

/// A share of these takes 256 hashes on average, so that a rate is no fraction.
fn of_256_hashes(window: u32) -> ChainParams {
    let mut p = easy(window);
    (p.floor_bits, p.genesis_bits) = (0x2000_FFFF, 0x2000_FFFF);
    p
}

/// A share of `who` on `parent`, `at` seconds after the first one's time.
fn at(h: &mut H, parent: impl Into<Option<ShareId>>, who: u16, at: u64) -> ShareId {
    let parent = parent.into().unwrap_or_else(|| h.genesis());
    let t = h.template(parent, 10, lock(who), T0 + at);
    let s = h.make(&t);
    h.add(s).unwrap().id
}

#[test]
fn without_a_share_nothing_is_known() {
    let mut h = H::new(easy(5));
    let f = h.chain.figures(&lock(1), T0);
    assert_eq!(f, Figures::default());
    assert_eq!((f.expected_pay(1_000), f.part_ppm()), (0, 0));
    assert_eq!(f.seconds_a_block(), None);
}

#[test]
fn the_window_holds_the_last_shares_with_their_uncles_and_a_miner_has_a_part_of_it() {
    let mut h = H::new(easy(5));
    let g = h.genesis();
    // Two that have left the window, both of lock 1, then 2, 1, 3 with an uncle of 1 and one of 4, 1 and 5.
    let old = h.child(g, lock(1), Vec::new());
    let old = h.child(old, lock(1), Vec::new());
    let first = h.child(old, lock(2), Vec::new());
    let second = h.child(first, lock(1), Vec::new());
    let mut uncles = vec![at(&mut h, first, 1, 41), at(&mut h, first, 4, 41)];
    uncles.sort_unstable();
    let third = h.child(second, lock(3), uncles);
    // This one is a main block.
    let main = 10;
    let mut t = h.template(third, main, lock(1), T0 + 60);
    t.main.child_bits = 0x2000_FFFF;
    (h.main.headers.get_mut(&main_id(main)).unwrap()).child_bits = 0x2000_FFFF;
    let (mut s, _) = h.chain.build(&t).unwrap();
    mine_block(&mut s);
    let fourth = h.add(s).unwrap().id;
    let best = h.child(fourth, lock(5), Vec::new());
    assert_eq!(h.chain.best(), best);

    let w = h.chain.weight(&best).unwrap();
    // The penalty of an uncle is a fifth of its weight, and goes to who names it: here to lock 3.
    let penalty = w / ltr_consensus::pow::u256(5);
    let units = |n| ltr_consensus::pow::widen(n);
    let own = units(w) + units(w) + units(w - penalty);
    let all = (0..7).fold(U512::ZERO, |sum, _| sum + units(w));

    let f = h.chain.figures(&lock(1), T0 + 80);
    assert_eq!(f.height, 7);
    assert_eq!((f.shares, f.uncles, f.blocks), (5, 2, 1));
    assert_eq!((f.own_shares, f.own_uncles), (2, 1));
    assert_eq!((f.own, f.all), (own, all));
    assert_eq!(f.main_bits, 0x2000_FFFF);
    // The same credits as the split's.
    let window = h.chain.window(&best).unwrap();
    assert_eq!(window.credits()[&lock(1)], own);
    assert_eq!(window.total(), all);
    let part = |whole: u64| {
        let whole = units(ltr_consensus::pow::u256(whole));
        let part = (own * whole / all).to_string();
        part.parse::<u64>().unwrap()
    };
    assert_eq!(f.part_ppm(), part(1_000_000));
    assert_eq!(f.expected_pay(5_000_000_000), part(5_000_000_000));
    assert!(f.part_ppm() > 280_000 && f.part_ppm() < 430_000);
    // Somebody who has nothing in it.
    let f = h.chain.figures(&lock(9), T0 + 80);
    assert_eq!((f.own_shares, f.own_uncles, f.own), (0, 0, U512::ZERO));
    assert_eq!(f.expected_pay(5_000_000_000), 0);
}

#[test]
fn the_rate_is_the_one_of_the_last_hour() {
    // The window is much shorter than the hour: the rate does not go by it.
    let mut h = H::new(of_256_hashes(3));
    let mut p = at(&mut h, None, 1, 0);
    let work = 256;
    // One share says nothing, and two within a second little: they count as a minute.
    assert_eq!(h.chain.figures(&lock(1), T0 + 1).rate, 0);
    p = at(&mut h, p, 1, 1);
    assert_eq!(h.chain.figures(&lock(1), T0 + 1).rate, work / 60);
    // Twenty shares a minute apart, the last one with an uncle beside its parent.
    let mut uncle = p;
    for i in 1..20 {
        if i == 19 {
            uncle = at(&mut h, p, 2, 60 * i);
        }
        let mut t = h.template(p, 10, lock(1), T0 + 60 * i);
        t.uncles = Vec::new();
        let s = h.make(&t);
        p = h.add(s).unwrap().id;
    }
    let mut t = h.template(p, 10, lock(1), T0 + 1_200);
    t.uncles = vec![uncle];
    let s = h.make(&t);
    let best = h.add(s).unwrap().id;
    assert_eq!(h.chain.height(&best), Some(22));
    // Since the first one: 21 shares and the uncle in 20 minutes, and later in more.
    let rate = |h: &mut H, at| h.chain.figures(&lock(1), T0 + at).rate;
    assert_eq!(rate(&mut h, 1_200), 22 * work / 1_200);
    assert_eq!(rate(&mut h, 3_000), 22 * work / 3_000);
    // An hour and a minute after the first: the first two are not of the last hour, 20 and the uncle are.
    assert_eq!(rate(&mut h, 3_605), 21 * work / 3_600);
    // Nobody mines any more.
    let f = h.chain.figures(&lock(1), T0 + 10_000);
    assert_eq!((f.rate, f.seconds_a_block()), (0, None));
}

#[test]
fn a_block_takes_the_main_targets_hashes_at_the_pools_rate() {
    let mut h = H::new(of_256_hashes(100));
    let mut p = at(&mut h, None, 1, 0);
    for i in 1..=60 {
        p = at(&mut h, p, 1, 10 * i);
    }
    let f = h.chain.figures(&lock(1), T0 + 600);
    assert_eq!(f.rate, 60 * 256 / 600);
    // 0x1D00FFFF asks for 2^32 hashes and 65,537 more.
    assert_eq!(f.main_bits, MAIN_BITS);
    assert_eq!(f.seconds_a_block(), Some(4_295_032_833 / f.rate));
    // Half of them are older than an hour, and still in the window.
    let f = h.chain.figures(&lock(1), T0 + 3_900);
    assert_eq!((f.shares, f.rate), (61, 30 * 256 / 3_600));
}
