//! The rules Stage 1 made exact (§18.11), each against the code, and the largest blocks a share can describe.
//!
//! Rule 4's copies of a valid share are in `chain.rs`
//! (`mutated_branches_or_share_data_are_refused_without_marking_the_id`) and `hostile.rs`, rule 6 is in `chain.rs`
//! (`the_arrival_policy_never_marks_a_share_invalid`).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc
)]

mod support;

use ltr_consensus::pow::{U256, hash_meets_target, target_from_compact};
use ltr_consensus::validation::check_block;
use ltr_consensus::{ConsensusError, params};
use ltr_crypto::Hash256;
use ltr_p2pool::chain::Template;
use ltr_p2pool::coinbase::{block_weight, branch_len, build, fold, trim};
use ltr_p2pool::params::{MAX_SHARE_MESSAGE, MAX_TXS};
use ltr_p2pool::share::decode_message;
use ltr_p2pool::target::{self, Schedule};
use ltr_p2pool::{ChainParams, Invalid, Rejection, Share, ShareId, Wait};
use ltr_primitives::{
    Amount, Block, Encode, Network, OutPoint, OutputLock, SEQUENCE_FINAL, Transaction, TxIn, TxOut,
    Txid, Witness,
};
use support::{H, MAIN_BITS, Main, NOW, T0, easy, lock, main_id, mine};

/// The hardest main target there is: no schedule asks for more.
const HARD: u32 = 0x0300_0001;

fn refused(reason: Invalid, remembered: bool) -> Rejection {
    Rejection::Invalid { reason, remembered }
}

// ---------------------------------------------------------------------------------------------------------------
// Rule 1: the ceiling applies at every height
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn rule_1_the_first_share_too_carries_the_main_bits_when_they_are_easier() {
    // Main's target (the testnet's pow_limit) is easier than genesis_bits: shares at height 1 and 2 are blocks.
    let easier = 0x1F3F_FFFF;
    let mut h = H::with_main(ChainParams::testnet(), Main::up_to(20, easier));
    let mut parent = h.genesis();
    for height in 1..=2u64 {
        let good = h.make(&h.template(parent, 10, lock(1), T0 + 10 * height));
        assert_eq!(good.data.share_bits, easier);
        let mut without_ceiling = good.clone();
        without_ceiling.data.share_bits = h.chain.params().genesis_bits;
        if height == 1 {
            assert_eq!(
                h.add(without_ceiling),
                Err(refused(
                    Invalid::ShareBits {
                        expected: easier,
                        found: 0x1F00_FFFF
                    },
                    false
                ))
            );
        }
        let accepted = h.add(good).unwrap();
        assert!(accepted.is_block, "every share is a block here");
        parent = accepted.id;
    }
    // Main's target harder than genesis_bits: the first share carries genesis_bits, not the header's.
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    let mut s = h.make(&h.template(g, 10, lock(1), T0));
    assert_eq!(s.data.share_bits, 0x207F_FFFF);
    s.data.share_bits = MAIN_BITS;
    assert_eq!(
        h.add(s),
        Err(refused(
            Invalid::ShareBits {
                expected: 0x207F_FFFF,
                found: MAIN_BITS
            },
            false
        ))
    );
}

// ---------------------------------------------------------------------------------------------------------------
// Rule 2: a share ends with its branches; how long they are for the block's transactions, nothing in it says
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn rule_2_a_share_ends_with_its_branches_and_does_not_say_how_many_transactions_there_are() {
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    let (mut long, block) = h
        .chain
        .build(&h.template(g, 10, lock(1), T0))
        .expect("build");
    let bytes = long.encode();
    assert!(decode_message(&bytes).is_ok());
    assert!(
        decode_message(&[bytes.as_slice(), &[0]].concat()).is_err(),
        "not a byte more"
    );

    // A header over branches of 12 hashes, for a block of one transaction, whose branch has none.
    let cb = &block.txs[0];
    long.txid_branch = vec![Hash256::from_bytes([1; 32]); 12];
    long.wtxid_branch = vec![Hash256::from_bytes([2; 32]); 12];
    long.header.merkle_root = fold(&cb.txid().0, &long.txid_branch);
    long.header.witness_root = fold(&cb.wtxid().0, &long.wtxid_branch);
    mine(&mut long);
    assert!(h.add(long).is_ok());
}

// ---------------------------------------------------------------------------------------------------------------
// Every share carries how far it is behind the schedule, and the latest time (§5.3)
// ---------------------------------------------------------------------------------------------------------------

/// `s` with another schedule, committed to and mined with it: nothing but the rule itself can refuse it.
fn with_schedule(chain: &ShareId, s: &Share, behind: i32, latest_time: u64) -> Share {
    let mut s = s.clone();
    s.data.behind = behind;
    s.data.latest_time = latest_time;
    s.cb_witness = ltr_p2pool::share::witness_item(chain, &s.data, &[0; 8]).unwrap();
    mine(&mut s);
    s
}

#[test]
fn a_share_carries_how_far_it_is_behind_and_the_latest_time_and_the_rest_of_a_gap_is_skipped() {
    // Seven half-lives from the floor, so nothing here is as far behind as the schedule can be.
    let mut params = easy(4_320);
    params.genesis_bits = 0x2000_FFFF;
    let mut h = H::new(params);
    let g = h.genesis();
    // The longest gap that counts.
    let gap = 1_800;
    let mut parent = g;
    // Each share's own time, and what it carries of those before it: how far they are behind, and the latest, from T0 on.
    let rows = [
        (7, 10, 7),
        (20, 0, 7),
        (30, 13 - 10, 20),
        // Exactly the longest gap counts whole; what is beyond it is skipped by the child of the share that has it.
        (30 + gap, 23 - 20, 30),
        (31 + 2 * gap, 1_800 + 23 - 30, 30 + gap),
        (40, 3_600 + 23 - 40, 31 + 2 * gap),
        // An older time turns nothing back, and no second is skipped twice.
        (31 + 2 * gap, 3_600 + 23 - 50, 31 + 2 * gap),
        (50, 3_600 + 23 - 60, 31 + 2 * gap),
        (100_000, 3_600 + 23 - 70, 31 + 2 * gap),
        (60, 5_400 + 23 - 80, 100_000),
        (100_010, 5_400 + 23 - 90, 100_000),
    ];
    for (time, behind, latest) in rows {
        let s = h.make(&h.template(parent, 10, lock(1), T0 + time));
        let latest = T0 + latest;
        assert_eq!((s.data.behind, s.data.latest_time), (behind, latest));
        assert_eq!(
            h.add(with_schedule(&g, &s, behind - 1, latest)),
            Err(refused(
                Invalid::Behind {
                    expected: behind,
                    found: behind - 1
                },
                false
            ))
        );
        assert_eq!(
            h.add(with_schedule(&g, &s, behind, latest - 1)),
            Err(refused(
                Invalid::LatestTime {
                    expected: latest,
                    found: latest - 1
                },
                false
            ))
        );
        parent = h.add(s).unwrap().id;
    }
}

// ---------------------------------------------------------------------------------------------------------------
// A gap in the shares moves the schedule (§5.3)
// ---------------------------------------------------------------------------------------------------------------

/// Parameters whose first share takes 4,096 hashes, with room for lighter ones.
fn far_from_the_floor() -> ChainParams {
    let mut params = easy(4_320);
    params.genesis_bits = 0x1F0F_FFFF;
    params
}

/// The work of a target, in thousandths of the first share's.
fn thousandths(bits: u32) -> u64 {
    let of = |bits| target::weight(bits).unwrap().to::<u64>();
    of(bits) * 1_000 / of(far_from_the_floor().genesis_bits)
}

#[test]
fn after_a_pause_the_targets_are_at_most_twice_as_light_and_an_old_time_changes_nothing() {
    const PAUSE: u64 = 12 * 3_600;
    let mut h = H::new(far_from_the_floor());
    let mut parent = h.genesis();
    let mut next = |time: u64| {
        let (mut s, _) = h
            .chain
            .build(&h.template(parent, 10, lock(1), time))
            .unwrap();
        let work = thousandths(s.data.share_bits);
        assert!((400..1_100).contains(&work), "{work} at {time}");
        mine(&mut s);
        parent = h.add(s).unwrap().id;
        work
    };
    for i in 0..30 {
        assert!((990..=1_010).contains(&next(T0 + 10 * i)));
    }
    assert!((990..=1_010).contains(&next(T0 + 300 + PAUSE)));
    // The first whose parent came after the pause.
    assert!((495..=510).contains(&next(T0 + 260)));
    // Its time is from before the pause, which the median allows for some shares yet.
    assert!((495..=515).contains(&next(T0 + 320 + PAUSE)));
    assert!((495..=520).contains(&next(T0 + 330 + PAUSE)));
}

// ---------------------------------------------------------------------------------------------------------------
// The schedule is never further behind than the floor needs (§5.3)
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn a_share_is_no_further_behind_than_the_floor_needs() {
    // The first share at the floor; and one half-life of 1,800 s from it, which is as far behind as that chain can be.
    for (genesis_bits, most) in [(0x207F_FFFE, 0), (0x203F_FFFF, 1_800)] {
        let mut params = easy(4_320);
        (params.genesis_bits, params.floor_bits) = (genesis_bits, 0x207F_FFFE);
        assert_eq!(target::limits(&params), -86_400..=most);
        let mut h = H::new(params);
        let (g, mut parent) = (h.genesis(), h.genesis());
        for i in 0..8 {
            // Shares 700 s apart, 690 s too late each time. The first one is 10 s behind, whatever the limit is.
            let s = h.make(&h.template(parent, 10, lock(1), T0 + 700 * i));
            let before = i32::try_from(i.saturating_sub(1)).unwrap();
            let behind = if i == 0 { 10 } else { (690 * before).min(most) };
            let latest = T0 + 700 * i.saturating_sub(1);
            assert_eq!((s.data.behind, s.data.latest_time), (behind, latest));
            assert_eq!(
                h.add(with_schedule(&g, &s, behind + 1, latest)),
                Err(refused(
                    Invalid::Behind {
                        expected: behind,
                        found: behind + 1
                    },
                    false
                ))
            );
            parent = h.add(s).unwrap().id;
        }
    }
}

#[test]
fn the_limit_is_the_first_second_at_which_the_floor_is_reached() {
    for r0 in [
        6_554,
        10_000,
        131_074,
        1_000_000,
        123_456_789,
        10_000_000_000,
    ] {
        let params = ChainParams::main(r0);
        let bits = |behind| target::asert_bits(&params, Some(behind)).unwrap();
        let most = *target::limits(&params).end();
        assert_eq!(bits(most), params.floor_bits, "{r0}");
        assert_ne!(bits(most - 1), params.floor_bits, "{r0}");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The schedule is never further ahead than the limit (§5.3)
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn a_share_is_no_further_ahead_than_the_limit() {
    let mut params = easy(4_320);
    params.ahead_limit = 60;
    let mut h = H::new(params);
    let (g, mut parent) = (h.genesis(), h.genesis());
    for i in 0..12u64 {
        // A second apart, so nine too soon each time. One of them says an older time, which turns nothing back.
        let time = if i == 9 { 6 } else { i };
        let s = h.make(&h.template(parent, 10, lock(1), T0 + time));
        let latest = T0 + [i.saturating_sub(1), 8][usize::from(i == 10)];
        let behind = match i32::try_from(i).unwrap() {
            0 => 10,
            n => (-9 * (n - 1)).max(-60),
        };
        assert_eq!((s.data.behind, s.data.latest_time), (behind, latest), "{i}");
        assert_eq!(
            h.add(with_schedule(&g, &s, behind - 1, latest)),
            Err(refused(
                Invalid::Behind {
                    expected: behind,
                    found: behind - 1
                },
                false
            ))
        );
        parent = h.add(s).unwrap().id;
    }
}

#[test]
fn a_pool_that_was_far_too_strong_for_a_day_has_easier_targets_as_soon_as_time_passes() {
    // Every share says the same second, and main's target is harder than all of theirs: a day's schedule is made up after
    // 8,641 of them, and no more than that is ever ahead.
    let params = ChainParams::testnet();
    let bits = |schedule: Schedule| target::asert_bits(&params, Some(schedule.behind)).unwrap();
    let mut schedule = Schedule::first(&params, T0);
    for height in 1..=10_000 {
        schedule = schedule.after(&params, height, T0, HARD).unwrap();
        let due = 10 * (i32::try_from(height).unwrap() - 1);
        assert_eq!(
            (schedule.behind, schedule.latest_time),
            (-due.min(86_400), T0)
        );
    }
    // 48 half-lives ahead of the floor. One less, if the next share comes half an hour later.
    assert_eq!(bits(schedule), 0x1900_FFFF);
    let later = schedule.after(&params, 10_001, T0 + 1_800, HARD).unwrap();
    let easier = target_from_compact(bits(later)).unwrap();
    let before = target_from_compact(0x1900_FFFF).unwrap();
    assert!(easier > before * U256::from(199u8) / U256::from(100u8));
}

// ---------------------------------------------------------------------------------------------------------------
// A share at the ceiling does not move the schedule on (§5.3)
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn a_share_at_the_ceiling_does_not_move_the_schedule_on() {
    let mut params = easy(4_320);
    params.genesis_bits = 0x2000_FFFF;
    // Up to main height 12 main's target is easier than all that the schedule asks for; after it, harder.
    let easier = 0x203F_FFFF;
    let mut main = Main::up_to(12, easier);
    main.headers.extend(
        Main::up_to(100, MAIN_BITS)
            .headers
            .into_iter()
            .filter(|(_, m)| m.height > 12),
    );
    let mut h = H::with_main(params, main);
    let mut parent = h.genesis();
    // Each share's main parent; and how far it is behind: a second more for the time that passes, and ten less for a parent
    // that counts, which one at the ceiling does not.
    for (i, (main_h, behind)) in [
        (10, 10),
        (11, 10),
        (12, 11),
        (13, 12),
        (14, 3),
        (12, -6),
        (15, -5),
    ]
    .into_iter()
    .enumerate()
    {
        let time = T0 + i as u64;
        let s = h.make(&h.template(parent, main_h, lock(1), time));
        assert_eq!(s.data.behind, behind, "share {i}");
        assert_eq!(s.data.share_bits == easier, main_h <= 12, "share {i}");
        parent = h.add(s).unwrap().id;
    }
}

#[test]
fn a_target_that_is_the_same_as_mains_counts() {
    let params = ChainParams::main(1_000_000);
    let (first, own) = (Schedule::first(&params, T0), params.genesis_bits);
    let behind = |header_bits| {
        let child = first.after(&params, 1, T0, header_bits).unwrap();
        child.behind
    };
    // One step of the compact form to either side of what the schedule asks for.
    assert_eq!([own - 1, own, own + 1].map(behind), [0, 0, 10]);
}

/// A main block may say a time two hours ahead, and its child's target is then far easier: 16 times on the test network.
#[test]
fn easy_main_parents_do_not_push_the_schedule_of_the_others() {
    let (main_bits, side_bits) = (0x1D00_FFFF, 0x1D0F_FFF0);
    let of = |bits| target::weight(bits).unwrap().to::<u64>();
    // A pool whose shares take more than a block on such a parent does, and one whose shares take less.
    for genesis_bits in [0x1D06_7FFF, 0x1D67_FFFF] {
        let mut params = ChainParams::testnet();
        params.genesis_bits = genesis_bits;
        let (mut schedule, mut height) = (Schedule::first(&params, T0), 1);
        // Every second for half a day a share on such a parent, and every ten seconds one on the main chain.
        for s in 1..=43_200u64 {
            let own = (s % 10 == 0).then_some(main_bits);
            for header_bits in [Some(side_bits), own].into_iter().flatten() {
                schedule = schedule
                    .after(&params, height, T0 + s, header_bits)
                    .unwrap();
                height += 1;
            }
        }
        let after = of(target::asert_bits(&params, Some(schedule.behind)).unwrap());
        // The others' shares take as much as before, or as much as a block on such a parent, and no more.
        let most = of(genesis_bits).max(of(side_bits));
        assert!(after <= most * 102 / 100, "{after} hashes against {most}");
    }
}

/// Every limit of the schedule against every other, and at the edges between them; and nothing overflows at the largest
/// numbers there are.
#[test]
fn no_two_limits_of_the_schedule_contradict_each_other() {
    const DAY: u64 = 86_400;
    let mut met = [0u32; 3];
    let widest = {
        let mut p = ChainParams::main(1_000_000);
        // The most that the four bytes of a share can say.
        (p.ahead_limit, p.half_life, p.gap_limit, p.spacing) =
            (i32::MAX.unsigned_abs(), 8_388_607, u32::MAX, u32::MAX);
        p
    };
    for params in [
        ChainParams::testnet(),
        ChainParams::main(1_000_000),
        {
            let mut p = easy(36);
            (p.ahead_limit, p.gap_limit, p.genesis_bits) = (1, 1, 0x2000_FFFF);
            p
        },
        widest,
    ] {
        assert_eq!(params.validate(), Ok(()));
        let limits = target::limits(&params);
        let (least, most) = (*limits.start(), *limits.end());
        assert!(least < 0 && most >= 0, "{limits:?}");
        assert_eq!(i64::from(least), -i64::from(params.ahead_limit));
        let (gap, spacing) = (u64::from(params.gap_limit), i64::from(params.spacing));
        // Every parent that there can be, at the limits and between them, the first share with its `T` among them, with every
        // step of the clock and with a main target on either side of what its schedule asks for.
        let first = Schedule::first(&params, 0).behind;
        for (height, behind) in [
            (1, first),
            (2, least),
            (2, least.midpoint(0)),
            (u64::MAX, 0),
            (u64::MAX, most / 2),
            (u64::MAX, most),
        ] {
            let own = target::asert_bits(&params, (height > 1).then_some(behind)).unwrap();
            for latest in [0, T0, u64::MAX - DAY, u64::MAX] {
                for step in [0, 1, 9, 10, 11, gap, gap + 1, gap + 11, 40 * DAY] {
                    for header_bits in [0x2100_FFFF, own, HARD] {
                        let of = Schedule {
                            behind,
                            latest_time: latest,
                        };
                        let time = latest.saturating_add(step);
                        let child = of.after(&params, height, time, header_bits).unwrap();
                        assert_eq!(child.latest_time, time);
                        // Whoever sees the child alone finds it possible too.
                        assert!(limits.contains(&child.behind), "{child:?}");
                        // What the clock and the share alone make of it.
                        let passed = i64::try_from((time - latest).min(gap)).unwrap();
                        let counts = header_bits != 0x2100_FFFF;
                        let free = i64::from(behind) + passed - if counts { spacing } else { 0 };
                        if i64::from(child.behind) == free {
                            met[0] += 1;
                        } else if free > 0 {
                            met[1] += 1;
                            assert_eq!(child.behind, most);
                        } else {
                            met[2] += 1;
                            assert_eq!(child.behind, least);
                        }
                    }
                }
            }
        }
    }
    assert!(met.iter().all(|n| *n > 0), "{met:?}");
}

/// A share says in four bytes how far it is behind.
#[test]
fn limits_that_a_share_could_not_say_are_no_parameters() {
    let refused = |change: fn(&mut ChainParams)| {
        let mut p = ChainParams::testnet();
        change(&mut p);
        p.validate().is_err()
    };
    assert!(!refused(|p| p.ahead_limit = (1 << 31) - 1));
    assert!(refused(|p| p.ahead_limit = 1 << 31));
    assert!(!refused(|p| p.half_life = (1 << 23) - 1));
    assert!(refused(|p| p.half_life = 1 << 23));
}

/// The shares of the first day with `after` hashes a second, by the pool's own targets and at their mean times, once the
/// pool has had `before` for `days`; and the shortest time in seconds in which a window of them came.
fn stronger(params: &ChainParams, before: u64, days: u64, after: u64) -> (usize, u64) {
    const DAY: u64 = 86_400_000;
    let (mut schedule, mut height, mut ms) = (Schedule::first(params, T0), 1, 0);
    let mut times = Vec::new();
    while ms < (days + 1) * DAY {
        schedule = schedule
            .after(params, height, T0 + ms / 1_000, HARD)
            .unwrap();
        let bits = target::asert_bits(params, Some(schedule.behind)).unwrap();
        let rate = if ms < days * DAY { before } else { after };
        ms += target::weight(bits).unwrap().to::<u64>() * 1_000 / rate;
        height += 1;
        if ms >= days * DAY {
            times.push(ms / 1_000);
        }
    }
    let window = params.window as usize;
    let shortest = times.iter().zip(&times[window..]).map(|(a, b)| b - a).min();
    (times.len(), shortest.unwrap())
}

#[test]
fn a_pool_that_was_too_weak_for_the_floor_owes_no_shares_when_it_is_stronger() {
    // 2,000 hashes a second make a share at the floor in 33 s. A day has 8,640 shares of 10 s, a window 720 minutes.
    for (days, after) in [(3, 100_000), (3, 1_000_000)] {
        let (shares, window) = stronger(&ChainParams::testnet(), 2_000, days, after);
        assert!(shares < 10_100, "{shares} shares after {days} days");
        assert!(window > 480 * 60, "a window in {window} s");
    }
    // The same where the chain began far from the floor.
    let (shares, window) = stronger(&ChainParams::main(1_000_000), 2_000, 3, 1_000_000);
    assert!(shares < 10_100, "{shares} shares");
    assert!(window > 480 * 60, "a window in {window} s");
}

// ---------------------------------------------------------------------------------------------------------------
// Rules 3 and 4: the order of the checks, and which failures are remembered
// ---------------------------------------------------------------------------------------------------------------

/// A share on `s2` (whose main parent is at height 100) with every defect from number `from` on, in the order the
/// checks of §7.1 meet them. Number 7 is the clock, which is the caller's.
fn defects_from(h: &mut H, s1: ShareId, s2: ShareId, from: usize) -> Share {
    let mtp = T0 - 1_000;
    let time = match from {
        0..=1 => mtp,     // not after the main parent's median time past
        2..=4 => mtp + 1, // after it, and before the share chain's median
        _ => T0 + 30,
    };
    let mut t = h.template(s2, 90, lock(3), time);
    if from <= 6 {
        t.uncles = vec![s1]; // an ancestor
    }
    let (mut s, _) = h.chain.build(&t).unwrap();
    if from <= 5 {
        s.header.prev_hash = main_id(89); // mh 90 against the parent's 101, and not 91
    }
    if from == 0 {
        s.header.bits = 0x1C00_FFFF;
    }
    if from <= 2 {
        s.data.behind += 1;
    }
    if from <= 3 {
        s.data.share_bits = MAIN_BITS;
    }
    if from <= 8 {
        s.cb_witness[36] ^= 1;
    }
    if from <= 9 {
        s.header.merkle_root = Hash256::ZERO;
    }
    if from <= 10 {
        s.header.witness_root = Hash256::ZERO;
    }
    let target = target_from_compact(h.chain.params().genesis_bits).unwrap();
    while hash_meets_target(&s.id(), target) == (from <= 11) {
        s.header.nonce += 1;
    }
    s
}

#[test]
fn rules_3_and_4_the_order_of_the_checks_and_which_failures_are_remembered() {
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    let s1 = h.child(g, lock(1), vec![]);
    let s2 = h.make(&h.template(s1, 100, lock(2), T0 + 20));
    let s2 = h.add(s2).unwrap().id;
    let mtp = T0 - 1_000;
    // The first defect met decides, and it is remembered only if it is the header's own (0 and 1) or comes once the
    // coinbase has matched the header (11).
    let want = [
        refused(
            Invalid::MainBits {
                expected: MAIN_BITS,
                found: 0x1C00_FFFF,
            },
            true,
        ),
        refused(Invalid::TimeBeforeMainMtp { time: mtp, mtp }, true),
        refused(
            Invalid::Behind {
                expected: 0,
                found: 1,
            },
            false,
        ),
        refused(
            Invalid::ShareBits {
                expected: 0x207F_FFFF,
                found: MAIN_BITS,
            },
            false,
        ),
        refused(
            Invalid::TimeTooOld {
                time: mtp + 1,
                median: T0 + 20,
            },
            false,
        ),
        refused(
            Invalid::MainParentTooOld {
                mh: 90,
                parent_mh: 101,
            },
            false,
        ),
        refused(Invalid::UncleIsAncestor, false),
        Rejection::Wait(Wait::Clock {
            time: T0 + 30,
            limit: 60,
        }),
        refused(Invalid::WitnessItem, false),
        refused(Invalid::MerkleRoot, false),
        refused(Invalid::WitnessRoot, false),
        refused(Invalid::Pow, true),
    ];
    for (from, want) in want.into_iter().enumerate() {
        let s = defects_from(&mut h, s1, s2, from);
        let id = s.id();
        // Up to the clock's own turn the clock stands at 0: a share both invalid and too new is invalid.
        let now = if from <= 7 { 0 } else { NOW };
        let got = h.chain.accept(s, &h.main, &h.pow, now).unwrap_err();
        assert_eq!(got, want, "defects from {from} on");
        let remembered = matches!(
            got,
            Rejection::Invalid {
                remembered: true,
                ..
            }
        );
        assert_eq!(h.chain.is_known_invalid(&id), remembered, "defect {from}");
    }
    let good = defects_from(&mut h, s1, s2, 12);
    assert!(h.add(good).is_ok());
}

// ---------------------------------------------------------------------------------------------------------------
// Rule 5: M is signed before max(1, …)
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn rule_5_a_window_whose_oldest_share_has_the_latest_main_parent_counts_one_main_block() {
    // Each share's main parent is 10 below its parent's, the most rule 3 of §5.7 allows. With main bits as easy as
    // the shares every share is a block; with hard ones none is.
    for (main_bits, k_eff) in [(0x207F_FFFF, 16), (MAIN_BITS, 64)] {
        let mut h = H::with_main(easy(4_320), Main::up_to(1_000, main_bits));
        let mut p = h.genesis();
        for i in 0..20u32 {
            let t = h.template(p, 500 - 10 * i, lock(1), T0 + 10 * u64::from(i));
            let s = h.make(&t);
            p = h.add(s).unwrap().id;
            assert_eq!(h.chain.k_eff_after(&p), Some(k_eff), "share {i}");
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The largest blocks
// ---------------------------------------------------------------------------------------------------------------

/// Transaction `i` of a template: one input, one output with a program of `program` bytes, and a witness item of
/// `witness` bytes, or none for 0.
fn tx(i: usize, program: usize, witness: usize) -> Transaction {
    Transaction {
        version: 2,
        inputs: vec![TxIn {
            prevout: OutPoint::new(
                Txid(Hash256::from_bytes([1; 32])),
                u32::try_from(i).unwrap(),
            ),
            sequence: SEQUENCE_FINAL,
            witness: Witness(if witness == 0 {
                vec![]
            } else {
                vec![vec![7; witness]]
            }),
        }],
        outputs: vec![TxOut {
            value: Amount::from_units(1),
            lock: OutputLock {
                version: 0x10,
                program: vec![0; program],
            },
        }],
        lock_time: 0,
    }
}

/// A chain whose tip's window is 100 locks of one share each, so a block has 65 outputs, and the template of a
/// share on it with the longest extranonce.
fn widest() -> (H, Template) {
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    let tip = *h.line(g, 100, 100).last().unwrap();
    let mut t = h.template(tip, 10, lock(1), T0 + 5_000);
    t.extranonce = vec![0xEE; 63];
    (h, t)
}

/// The share and its block over `txs` cut to `max` as §6.3 says, mined; and how many of them it kept.
fn fill(h: &mut H, t: &Template, txs: &[Transaction], max: u64) -> (Share, Block, usize) {
    let (_, empty) = h.chain.build(t).unwrap();
    let cb = empty.txs[0].weight();
    let weights: Vec<u64> = txs.iter().map(Transaction::weight).collect();
    let kept = trim(&weights, cb, max);
    let mut t = t.clone();
    t.txs = txs[..kept].to_vec();
    let (mut s, mut b) = h.chain.build(&t).unwrap();
    mine(&mut s);
    b.header = s.header;
    assert_eq!(
        b.txs[0].weight(),
        cb,
        "the coinbase does not depend on the transactions"
    );
    assert_eq!(
        Some(b.weight()),
        block_weight(kept + 1, cb + weights[..kept].iter().sum::<u64>()),
        "trimming counts what [BLK-4] counts"
    );
    (s, b, kept)
}

#[test]
fn the_widest_coinbase_has_65_outputs_2886_bytes_and_11238_wu() {
    let (mut h, t) = widest();
    let (s, b) = h.chain.build(&t).unwrap();
    let cb = &b.txs[0];
    assert_eq!(cb.outputs.len(), 65);
    assert_eq!(s.cb_witness.len(), 100);
    assert_eq!(cb.encode().len(), 54 + 65 * 42 + 2 + 100);
    assert_eq!(cb.weight(), 4 * (54 + 65 * 42) + 2 + 100);
    assert_eq!((cb.encode().len(), cb.weight()), (2_886, 11_238));
    // No payout list is wider: K_eff is 64 at most, and a wider one is not what the chain computes.
    assert_eq!(h.chain.params().k, 64);
    let wider: Vec<_> = (0..66).map(|i| (lock(i), 1)).collect();
    assert_eq!(build(&wider, &s.cb_witness, 11).weight(), 11_238 + 168);
}

#[test]
fn a_block_filled_to_the_last_weight_unit_passes_mains_checks_and_one_unit_more_is_trimmed() {
    let main = params(Network::Main);
    let (mut h, t) = widest();
    // 100 transactions of about 7,900 WU; the last one's witness makes the sum 800,000 WU exactly.
    let mut txs: Vec<_> = (0..100).map(|i| tx(i, 32, 7_400)).collect();
    let header = block_weight(101, 0).unwrap();
    let sum: u64 = txs.iter().map(Transaction::weight).sum();
    let room = main.max_block_weight - header - 11_238 - sum;
    let last = 7_400 + usize::try_from(room).unwrap();
    txs[99] = tx(99, 32, last);
    let (s, full, kept) = fill(&mut h, &t, &txs, main.max_block_weight);
    assert_eq!((kept, full.weight()), (100, 800_000));
    assert_eq!(full.txs[0].outputs.len(), 65);
    check_block(&full, main).unwrap();
    assert!(h.add(s).is_ok());
    // One weight unit more: the last transaction is left out, and the block with it would be refused.
    txs[99] = tx(99, 32, last + 1);
    let (_, cut, kept) = fill(&mut h, &t, &txs, main.max_block_weight);
    assert_eq!(kept, 99);
    check_block(&cut, main).unwrap();
    let mut over = t.clone();
    over.txs = txs;
    let (_, over) = h.chain.build(&over).unwrap();
    assert_eq!(
        check_block(&over, main),
        Err(ConsensusError::BlockTooHeavy(800_001))
    );
}

#[test]
fn the_most_transactions_are_3068_on_main_by_weight_and_4096_where_blocks_are_heavier() {
    // The smallest transaction there is weighs 257 WU, so on main the weight ends a block before 4,096 do.
    let (mut h, t) = widest();
    let txs: Vec<_> = (0..4_200).map(|i| tx(i, 0, 0)).collect();
    assert_eq!(txs[0].weight(), 257);
    for (network, n) in [(Network::Main, 3_068), (Network::Regtest, MAX_TXS)] {
        let limits = params(network);
        let (share, block, kept) = fill(&mut h, &t, &txs, limits.max_block_weight);
        assert_eq!(kept + 1, n, "{network}");
        assert_eq!(block.txs.len(), n);
        assert_eq!(block.txs[0].outputs.len(), 65);
        check_block(&block, limits).unwrap();
        assert_eq!((share.txid_branch.len(), branch_len(n)), (12, 12));
        // The share is as long as §5.1 says without uncles, decodes, and is accepted.
        let bytes = share.encode();
        assert_eq!(bytes.len(), MAX_SHARE_MESSAGE - 4 * 32);
        assert_eq!(decode_message(&bytes).unwrap(), share);
        assert!(h.add(share).is_ok(), "{network}");
    }
}

/// Every number in the chain id is the one that the rule uses: with others the same shares give something else.
#[test]
fn the_rules_take_their_numbers_from_the_parameters() {
    // A gap of 1,000 s, of which 600 count.
    let mut params = far_from_the_floor();
    params.gap_limit = 600;
    let schedule = Schedule::first(&params, T0)
        .after(&params, 1, T0 + 1_000, HARD)
        .unwrap();
    assert_eq!(schedule.behind, 600);
    // Three main blocks among 41, and the median of the last three times.
    let mut found = Vec::new();
    for (steps, median_shares) in [([4, 2], 11), ([20, 2], 3), ([20, 14], 1)] {
        let mut params = easy(4_320);
        (params.k_steps, params.median_shares) = (steps, median_shares);
        assert_eq!(params.validate(), Ok(()));
        let mut h = H::with_main(params, Main::up_to(1_000, 0x207F_FFFF));
        let mut parent = h.genesis();
        for i in 0..3u16 {
            let t = h.template(
                parent,
                10 + 20 * u32::from(i),
                lock(i),
                T0 + 10 * u64::from(i),
            );
            let s = h.make(&t);
            parent = h.add(s).expect("accepted").id;
        }
        let median = h.chain.median_time_after(&parent).unwrap() - T0;
        found.push((h.chain.k_eff_after(&parent).unwrap(), median));
    }
    assert_eq!(found, [(64, 10), (32, 10), (16, 20)]);
}
