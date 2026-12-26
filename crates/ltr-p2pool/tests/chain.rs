//! The share chain's rules with exact values (§18.10, items 4, 5, 6, 8 and 10): uncles and the fork choice, time,
//! the main parent, what moves no lottery point, and the coinbase rebuilt from a share.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc,
    clippy::many_single_char_names
)]

mod support;

use ltr_consensus::pow::{U256, widen};
use ltr_consensus::testkit::SeedSensitivePow;
use ltr_crypto::Hash256;
use ltr_p2pool::chain::{Arrival, arrival_policy};
use ltr_p2pool::split::{SplitInput, Window, split_with_points};
use ltr_p2pool::{Invalid, Rejection, Wait};
use ltr_primitives::{OutPoint, SEQUENCE_FINAL, Transaction, TxIn, TxOut, Witness};
use support::{H, MAIN_BITS, Main, NOW, SUBSIDY, T0, easy, lock, main_id, mine, mine_with};

fn invalid(r: Result<ltr_p2pool::Accepted, Rejection>) -> Invalid {
    match r {
        Err(Rejection::Invalid { reason, .. }) => reason,
        other => panic!("expected invalid, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Item 4: uncles and the fork choice
// ---------------------------------------------------------------------------------------------------------------

/// g ← s1 ← s2 ← s3 (main line, locks 1–3), u2 a sibling of s2 (lock 20), v3 a sibling of s3 (lock 30), w3 a
/// child of u2 (lock 40), x1 a sibling of s1 (lock 50).
struct Tree {
    h: H,
    s: Vec<ltr_p2pool::ShareId>,
    u2: ltr_p2pool::ShareId,
    v3: ltr_p2pool::ShareId,
    w3: ltr_p2pool::ShareId,
    x1: ltr_p2pool::ShareId,
}

fn tree(window: u32) -> Tree {
    let mut h = H::new(easy(window));
    let g = h.genesis();
    let s = h.line(g, 3, 1);
    let u2 = h.child(s[0], lock(20), vec![]);
    let v3 = h.child(s[1], lock(30), vec![]);
    let w3 = h.child(u2, lock(40), vec![]);
    let x1 = h.child(g, lock(50), vec![]);
    Tree {
        h,
        s,
        u2,
        v3,
        w3,
        x1,
    }
}

fn sorted(mut v: Vec<ltr_p2pool::ShareId>) -> Vec<ltr_p2pool::ShareId> {
    v.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    v
}

#[test]
fn no_share_stands_on_a_main_block_from_before_the_start() {
    let mut h = H::new(easy(4_320));
    for i in 0..10 {
        h.main.headers.get_mut(&main_id(i)).unwrap().after_start = false;
    }
    let g = h.genesis();
    // The first share, and a later one that goes back by a block, which the rule on the depth would let pass.
    let first = h.child(g, lock(1), vec![]);
    for parent in [g, first] {
        let mut t = h.template(parent, 9, lock(2), T0 + 100);
        assert_eq!(h.chain.build(&t).err(), Some(Invalid::BeforeStart));
        // One made by somebody else.
        t.main.after_start = true;
        let s = h.make(&t);
        let id = s.id();
        assert_eq!(invalid(h.add(s)), Invalid::BeforeStart);
        assert!(h.chain.is_known_invalid(&id));
    }
}

/// What a block leaves of the subsidy is nobody's for good, so the pool counts no share whose block would.
#[test]
fn no_share_claims_less_than_the_subsidy_at_its_height() {
    let mut h = H::new(easy(4_320));
    // The subsidy halves with the block after main block 10, and the one after main block 11 has none.
    for (height, subsidy) in [(10, SUBSIDY / 2), (11, 0)] {
        h.main
            .headers
            .get_mut(&main_id(height))
            .unwrap()
            .child_subsidy = subsidy;
    }
    let g = h.genesis();
    // The first share, and later ones.
    let first = h.child(g, lock(1), vec![]);
    for (parent, main_h, least) in [
        (g, 9, SUBSIDY),
        (first, 9, SUBSIDY),
        (first, 10, SUBSIDY / 2),
        (first, 11, 1),
    ] {
        let mut t = h.template(parent, main_h, lock(2), T0 + 100);
        t.coinbase_value = least - 1;
        if least > 1 {
            let why = Invalid::Value {
                least,
                found: least - 1,
            };
            assert_eq!(h.chain.build(&t).err(), Some(why.clone()));
            // One made by somebody else. Its data are no more bound to its id than any others, so that is not remembered.
            t.main.child_subsidy = 0;
            let s = h.make(&t);
            let id = s.id();
            assert_eq!(invalid(h.add(s)), why);
            assert!(!h.chain.is_known_invalid(&id));
        }
        for value in [least, least + 7] {
            t.coinbase_value = value;
            let s = h.make(&t);
            assert!(h.add(s).is_ok(), "{value} at {main_h}");
        }
    }
}

#[test]
fn the_best_chain_needs_the_main_parents_of_its_shares_and_of_the_uncles_it_names() {
    let mut h = H::new(easy(4_320));
    let mut add = |parent, main_h, payout, uncles| {
        let height = h.chain.height(&parent).unwrap() + 1;
        let mut t = h.template(parent, main_h, lock(payout), T0 + 10 * height);
        t.uncles = uncles;
        let s = h.make(&t);
        h.add(s).expect("accepted").id
    };
    let g = *H::new(easy(4_320)).chain.chain_id();
    let s1 = add(g, 10, 1, vec![]);
    add(g, 11, 2, vec![]);
    let s2 = add(s1, 12, 3, vec![]);
    let named = add(s1, 13, 4, vec![]);
    add(named, 14, 5, vec![]);
    let s3 = add(s2, 15, 6, vec![named]);
    add(s2, 16, 7, vec![]);
    assert_eq!(h.chain.best(), s3);
    let mut needed: Vec<_> = h.chain.main_parents().collect();
    needed.sort_unstable_by_key(|(id, _)| (10..=16).find(|i| main_id(*i) == *id));
    let best = [true, false, true, true, false, true, false];
    let wanted = (10..=16).map(main_id).zip(best);
    assert_eq!(needed, wanted.collect::<Vec<_>>());
}

#[test]
fn an_uncle_three_heights_below_is_accepted_and_each_rule_refuses_alone() {
    let mut t = tree(4_320);
    let s3 = t.s[2];
    let (x1, w3, s2, u2, v3) = (t.x1, t.w3, t.s[1], t.u2, t.v3);
    // Accepted: u2 (height 2) and v3 (height 3) named by a share at height 4.
    let s4 = t.h.child(s3, lock(4), sorted(vec![t.u2, t.v3]));
    assert_eq!(t.h.chain.height(&s4), Some(4));

    let try_uncles =
        |t: &mut Tree, parent: ltr_p2pool::ShareId, uncles: Vec<ltr_p2pool::ShareId>| {
            let hh = t.h.chain.height(&parent).unwrap() + 1;
            let mut tpl = t.h.template(parent, 10, lock(99), T0 + 10 * hh + 1);
            tpl.uncles = sorted(uncles);
            let s = t.h.make(&tpl);
            t.h.add(s)
        };
    // Rule 1: an uncle the verifier lacks makes the share wait; a known-invalid one makes it invalid.
    let unknown = Hash256::from_bytes([7; 32]);
    assert_eq!(
        try_uncles(&mut t, s3, vec![unknown]),
        Err(Rejection::Wait(Wait::Uncle(unknown)))
    );
    // Rule 2: x1 is at height 1, below h − 3 = 2 for a share at height 5 (its parent is the chain id, the ancestor
    // at height 0, it is no ancestor and nobody named it: only the height fails).
    assert_eq!(
        invalid(try_uncles(&mut t, s4, vec![x1])),
        Invalid::UncleHeight
    );
    // Rule 3: w3's parent u2 is not s4's ancestor at height 2.
    assert_eq!(
        invalid(try_uncles(&mut t, s3, vec![w3])),
        Invalid::UncleNotChildOfAncestor
    );
    // Rule 4: s2 is an ancestor.
    assert_eq!(
        invalid(try_uncles(&mut t, s3, vec![s2])),
        Invalid::UncleIsAncestor
    );
    // Rule 5: s4 (height 4) named u2 and v3: its child (h − 1 = 4) cannot, nor its grandchild (h − 2 = 4) v3.
    assert_eq!(
        invalid(try_uncles(&mut t, s4, vec![u2])),
        Invalid::UncleAlreadyNamed
    );
    let s5 = t.h.child(s4, lock(5), vec![]);
    assert_eq!(
        invalid(try_uncles(&mut t, s5, vec![v3])),
        Invalid::UncleAlreadyNamed
    );
    // A height above h − 1 is refused too (the share's own height or more).
    let s6 = t.h.child(s5, lock(6), vec![]);
    let at_6 = t.h.child(s5, lock(60), vec![]);
    assert_eq!(
        invalid(try_uncles(&mut t, s5, vec![at_6])),
        Invalid::UncleHeight
    );
    assert!(t.h.chain.contains(&s6));
}

#[test]
fn uncle_credits_at_the_naming_share_and_cumulative_work_with_full_uncle_work() {
    // A window of 3 shares: s4 names u2 (height 2, below every window that holds s4).
    let mut t = tree(3);
    let s3 = t.s[2];
    let s4 = t.h.child(s3, lock(4), vec![t.u2]);
    let c = &mut t.h.chain;
    let w = |c: &ltr_p2pool::ShareChain, id| c.weight(&id).unwrap();
    let (w2, w3, w4, wu) = (w(c, t.s[1]), w(c, s3), w(c, s4), w(c, t.u2));
    // Cumulative work: the parent's, the share's own and the uncle's in full.
    assert_eq!(
        c.cumulative_work(&s4).unwrap(),
        c.cumulative_work(&s3).unwrap() + widen(w4) + widen(wu)
    );
    let five = U256::from(5u8);
    let want: Window = [
        (lock(2), widen(w2)),
        (lock(3), widen(w3)),
        (lock(4), widen(w4 + wu / five)),
        (lock(20), widen(wu - wu / five)),
    ]
    .into_iter()
    .collect();
    assert_eq!(c.window(&s4).unwrap(), want);
    // Two shares later s4 leaves the window, and its uncle's credits with it.
    let s5 = t.h.child(s4, lock(5), vec![]);
    let s6 = t.h.child(s5, lock(6), vec![]);
    let s7 = t.h.child(s6, lock(7), vec![]);
    let win = t.h.chain.window(&s7).unwrap();
    assert!(!win.credits().contains_key(&lock(20)));
    assert!(!win.credits().contains_key(&lock(4)));
    assert_eq!(win.credits().len(), 3);
    // The window of s6 still holds s4 and the uncle's credit.
    let win6 = t.h.chain.window(&s6).unwrap();
    assert_eq!(win6.credits()[&lock(20)], widen(wu - wu / five));
}

#[test]
fn ties_go_to_the_share_received_first() {
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    let s1 = h.child(g, lock(1), vec![]);
    let a = h.make(&h.template(s1, 10, lock(2), T0 + 20));
    let b = h.make(&h.template(s1, 10, lock(3), T0 + 21));
    assert_eq!(a.data.share_bits, b.data.share_bits, "equal work");
    let (ia, ib) = (a.id(), b.id());
    assert!(h.add(a.clone()).unwrap().best);
    assert!(!h.add(b.clone()).unwrap().best);
    assert_eq!(h.chain.best(), ia);
    assert_eq!(h.chain.received_before(&ia, &ib), Some(true));
    // The other way round, the other one stays best.
    let mut h2 = H::new(easy(4_320));
    let s1b = h.chain.share(&s1).unwrap().clone();
    h2.add(s1b).unwrap();
    h2.add(b).unwrap();
    h2.add(a).unwrap();
    assert_eq!(h2.chain.best(), ib);
    // More work wins: a child of either.
    let c = h.child(ib, lock(4), vec![]);
    assert_eq!(h.chain.best(), c);
}

#[test]
fn a_share_naming_an_uncle_outweighs_its_sibling() {
    let mut t = tree(4_320);
    let s3 = t.s[2];
    let plain = t.h.child(s3, lock(4), vec![]);
    let with = t.h.child(s3, lock(5), vec![t.u2]);
    assert_eq!(
        t.h.chain.best(),
        with,
        "the uncle's work counts in the fork choice"
    );
    assert!(t.h.chain.cumulative_work(&with) > t.h.chain.cumulative_work(&plain));
}

// ---------------------------------------------------------------------------------------------------------------
// Item 5: time
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn the_median_of_up_to_eleven_times_and_none_for_the_first_share() {
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    assert_eq!(h.chain.median_time_after(&g), None);
    // The first share: any time after the main parent's median time past.
    let mut tpl = h.template(g, 10, lock(1), T0 - 999);
    let s = h.make(&tpl);
    let mut p = h.add(s).unwrap().id;
    // Times that jump about: 2 shares, then the median is the later (element 1 of 2).
    let offsets = [
        500u64, 300, 900, 100, 700, 800, 200, 600, 400, 1_000, 950, 975,
    ];
    let mut times = vec![T0 - 999];
    for (i, off) in offsets.iter().enumerate() {
        let median = h.chain.median_time_after(&p).unwrap();
        let mut sorted_times = times.iter().rev().take(11).copied().collect::<Vec<_>>();
        sorted_times.sort_unstable();
        assert_eq!(
            median,
            sorted_times[sorted_times.len() / 2],
            "share {}",
            i + 2
        );
        let time = (T0 + off).max(median + 1);
        tpl = h.template(p, 10, lock(2 + u16::try_from(i).unwrap()), median);
        let s = h.make(&tpl);
        assert_eq!(
            invalid(h.add(s)),
            Invalid::TimeTooOld {
                time: median,
                median
            }
        );
        tpl.time = time;
        let s = h.make(&tpl);
        p = h.add(s).unwrap().id;
        times.push(time);
    }
}

#[test]
fn a_time_beyond_the_clock_plus_60_s_waits_and_is_accepted_later() {
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    let s1 = h.child(g, lock(1), vec![]);
    let at = |h: &H, time| h.template(s1, 10, lock(2), time);
    let ok = h.make(&at(&h, NOW + 60));
    let late = h.make(&at(&h, NOW + 61));
    assert_eq!(
        h.chain.accept(late.clone(), &h.main, &h.pow, NOW),
        Err(Rejection::Wait(Wait::Clock {
            time: NOW + 61,
            limit: NOW + 60
        }))
    );
    assert!(!h.chain.is_known_invalid(&late.id()));
    assert!(h.chain.accept(late, &h.main, &h.pow, NOW + 1).is_ok());
    assert!(h.chain.accept(ok, &h.main, &h.pow, NOW).is_ok());
}

// ---------------------------------------------------------------------------------------------------------------
// Item 6: the main parent
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn main_parent_rules_each_refuse_alone() {
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    let s1 = h.child(g, lock(1), vec![]);
    // Rule 1: a main parent the verifier lacks makes the share wait.
    let mut tpl = h.template(s1, 10, lock(2), T0 + 20);
    let s = h.make(&tpl);
    h.main.headers.remove(&main_id(10));
    assert_eq!(
        h.add(s.clone()),
        Err(Rejection::Wait(Wait::MainParent(main_id(10))))
    );
    h.main = Main::up_to(1_000, MAIN_BITS);
    // Rule 2: bits other than the main parent's child's; remembered, since it depends on the header alone.
    let mut wrong = s.clone();
    wrong.header.bits = 0x1C00_FFFF;
    mine(&mut wrong);
    let id = wrong.id();
    assert_eq!(
        h.add(wrong),
        Err(Rejection::Invalid {
            reason: Invalid::MainBits {
                expected: MAIN_BITS,
                found: 0x1C00_FFFF
            },
            remembered: true
        })
    );
    assert!(h.chain.is_known_invalid(&id));
    // Rule 3: mh(S) ≥ mh(P) − 10. s2 at main height 100 (mh 101); a child on main height 90 (mh 91) is valid, on
    // 89 (mh 90) it is not.
    tpl = h.template(s1, 100, lock(2), T0 + 20);
    let s2 = h.make(&tpl);
    let s2 = h.add(s2).unwrap().id;
    let too_old = Invalid::MainParentTooOld {
        mh: 90,
        parent_mh: 101,
    };
    let below = h.template(s2, 89, lock(3), T0 + 30);
    // Nobody mines for a share that every node would refuse.
    assert_eq!(h.chain.build(&below).unwrap_err(), too_old);
    let mut low = h.make(&h.template(s2, 90, lock(3), T0 + 30));
    low.header.prev_hash = main_id(89);
    mine(&mut low);
    assert_eq!(invalid(h.add(low)), too_old);
    let ok = h.make(&h.template(s2, 90, lock(3), T0 + 30));
    assert!(h.add(ok).is_ok());
}

#[test]
fn the_proof_of_work_is_checked_under_the_main_parents_child_key() {
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    let key_a = ltr_primitives::BlockHash(Hash256::from_bytes([0xA; 32]));
    let key_b = ltr_primitives::BlockHash(Hash256::from_bytes([0xB; 32]));
    let set_key = |h: &mut H, key| {
        for mp in h.main.headers.values_mut() {
            mp.child_seed = key;
        }
    };
    set_key(&mut h, key_a);
    let pow = SeedSensitivePow::default();
    let (mut s, _) = h.chain.build(&h.template(g, 10, lock(1), T0)).unwrap();
    // A nonce that meets the share target under key A and not under key B.
    let target = ltr_consensus::pow::target_from_compact(s.data.share_bits).unwrap();
    loop {
        mine_with(&mut s, &pow, &key_a);
        let under_b = SeedSensitivePow::compute(&key_b, &s.header.to_bytes());
        if !ltr_consensus::pow::hash_meets_target(&under_b, target) {
            break;
        }
        s.header.nonce += 1;
    }
    set_key(&mut h, key_b);
    assert_eq!(
        h.chain.accept(s.clone(), &h.main, &pow, NOW),
        Err(Rejection::Invalid {
            reason: Invalid::Pow,
            remembered: true
        })
    );
    let mut h2 = H::new(easy(4_320));
    set_key(&mut h2, key_a);
    assert!(h2.chain.accept(s, &h2.main, &pow, NOW).is_ok());
}

#[test]
fn the_arrival_policy_never_marks_a_share_invalid() {
    assert_eq!(arrival_policy(90, 100, 10), Arrival::RelayAndMine);
    assert_eq!(arrival_policy(89, 100, 10), Arrival::Keep);
    assert_eq!(arrival_policy(100, 0, 10), Arrival::RelayAndMine);
    // A share on a main parent 500 blocks below the best main header is valid all the same.
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    let s = h.make(&h.template(g, 500, lock(1), T0));
    assert_eq!(arrival_policy(500, 1_000, 10), Arrival::Keep);
    assert!(h.add(s).is_ok());
}

#[test]
fn a_chain_two_windows_old_is_accepted_in_a_sync() {
    // The proposed window of 4,320 shares, at an easy target: 2 × 4,320 + 1 shares, the main parent moving on every
    // 6 shares, synced by a node whose clock is two days past the last share and whose best main header is far
    // ahead (the arrival policy would keep, not relay, every one of them).
    let n: u64 = 2 * 4_320 + 1;
    let mut miner = H::with_main(easy(4_320), Main::up_to(2_000, MAIN_BITS));
    let mut shares = Vec::new();
    let mut p = miner.genesis();
    for i in 0..n {
        let main_h = u32::try_from(1 + i / 6).unwrap();
        let tpl = miner.template(p, main_h, lock(u16::try_from(i % 7).unwrap()), T0 + 10 * i);
        let s = miner.make(&tpl);
        p = miner.add(s.clone()).unwrap().id;
        shares.push(s);
    }
    let mut node = H::with_main(easy(4_320), Main::up_to(2_000, MAIN_BITS));
    let late = T0 + 10 * n + 2 * 86_400;
    for s in shares {
        node.chain
            .accept(s, &node.main, &node.pow, late)
            .expect("accepted in a sync");
    }
    assert_eq!(node.chain.best(), p);
    assert_eq!(node.chain.height(&p), Some(n));
    assert_eq!(node.chain.window(&p), miner.chain.window(&p));
}

// ---------------------------------------------------------------------------------------------------------------
// Item 8: what moves no lottery point
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn nothing_the_miner_chooses_about_its_own_share_moves_a_point() {
    // A parent window of 100 locks of one share each: all in the pot.
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    let line = h.line(g, 100, 100);
    let parent = *line.last().unwrap();
    let window = h.chain.window(&parent).unwrap();
    let cid = *h.chain.chain_id();
    let k_eff = h.chain.k_eff_after(&parent).unwrap();
    let points = |finder, w_s: u64, value| {
        split_with_points(&SplitInput {
            chain_id: &cid,
            parent: &parent,
            window: Some(&window),
            finder,
            finder_weight: U256::from(w_s),
            value,
            k_eff,
            pot_floor: 50_000,
        })
        .unwrap()
        .1
    };
    let base = points(lock(1), 2, 500_000_000);
    assert_eq!(base.len(), 64);
    for (finder, w_s, value) in [
        (lock(2), 2, 500_000_000),
        (lock(150), 2, 500_000_000), // a lock of the pot as the finder
        (lock(1), 2, 1_000_000),
        (lock(1), 2, u64::MAX >> 1),
    ] {
        assert_eq!(points(finder, w_s, value), base);
    }
    // Uncles, the main parent, the time and the extranonce do not enter the split at all: the coinbase outputs of
    // shares that differ only in them are the same.
    let side = h.child(line[97], lock(7), vec![]);
    let mut tpl = h.template(parent, 10, lock(1), T0 + 5_000);
    let (a, block_a) = h.chain.build(&tpl).unwrap();
    tpl.uncles = vec![side];
    tpl.main_parent = main_id(11);
    tpl.main = h.main.headers[&main_id(11)];
    tpl.time += 7;
    tpl.extranonce = vec![9; 63];
    let (b, block_b) = h.chain.build(&tpl).unwrap();
    assert_ne!(a.data, b.data);
    assert_eq!(block_a.txs[0].outputs, block_b.txs[0].outputs);
    assert_eq!(block_a.txs[0].outputs.len(), 65);
}

// ---------------------------------------------------------------------------------------------------------------
// Item 10: the coinbase rebuilt from a share is the one hashed
// ---------------------------------------------------------------------------------------------------------------

fn dummy_txs(n: usize) -> Vec<Transaction> {
    (0..n)
        .map(|i| Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint::new(
                    ltr_primitives::Txid(Hash256::from_bytes([1; 32])),
                    u32::try_from(i).unwrap(),
                ),
                sequence: SEQUENCE_FINAL,
                witness: Witness(vec![vec![u8::try_from(i % 251).unwrap(); 3]]),
            }],
            outputs: vec![TxOut {
                value: ltr_primitives::Amount::from_units(1),
                lock: lock(1).to_output_lock(),
            }],
            lock_time: 0,
        })
        .collect()
}

#[test]
fn the_rebuilt_coinbase_folds_to_both_roots_for_blocks_of_1_2_3_5_and_4096_transactions() {
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    let s1 = h.child(g, lock(1), vec![]);
    for (i, n) in [1usize, 2, 3, 5, 4_096].into_iter().enumerate() {
        let mut tpl = h.template(s1, 10, lock(2), T0 + 20 + u64::try_from(i).unwrap());
        tpl.txs = dummy_txs(n - 1);
        let (mut s, block) = h.chain.build(&tpl).unwrap();
        mine(&mut s);
        assert_eq!(s.txid_branch.len(), ltr_p2pool::coinbase::branch_len(n));
        assert_eq!(block.txs.len(), n);
        let cb = &block.txs[0];
        assert_eq!(cb.lock_time, 11, "lock_time = mh(S), main parent 10");
        assert_eq!(
            ltr_p2pool::coinbase::fold(&cb.txid().0, &s.txid_branch),
            block.compute_merkle_root().unwrap()
        );
        assert_eq!(
            ltr_p2pool::coinbase::fold(&cb.wtxid().0, &s.wtxid_branch),
            block.compute_witness_root().unwrap()
        );
        assert!(h.add(s.clone()).is_ok(), "n = {n}");
        assert_eq!(h.add(s), Err(Rejection::Duplicate));
    }
}

#[test]
fn a_coinbase_weighs_431_wu_with_one_output_and_11183_with_65() {
    let item = vec![0u8; 45];
    let one = ltr_p2pool::coinbase::build(&[(lock(1), 1)], &item, 5_000);
    assert_eq!(one.weight(), 431);
    let many: Vec<_> = (0..65).map(|i| (lock(i), 1)).collect();
    assert_eq!(
        ltr_p2pool::coinbase::build(&many, &item, 5_000).weight(),
        11_183
    );
}

#[test]
fn mutated_branches_or_share_data_are_refused_without_marking_the_id() {
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    let s1 = h.child(g, lock(1), vec![]);
    let mut tpl = h.template(s1, 10, lock(2), T0 + 20);
    tpl.txs = dummy_txs(4);
    let good = h.make(&tpl);
    let id = good.id();
    let mut bad_branch = good.clone();
    bad_branch.txid_branch[0] = Hash256::from_bytes([3; 32]);
    assert_eq!(invalid(h.add(bad_branch)), Invalid::MerkleRoot);
    let mut bad_data = good.clone();
    bad_data.data.payout = lock(3);
    assert_eq!(invalid(h.add(bad_data)), Invalid::WitnessItem);
    let mut bad_value = good.clone();
    bad_value.data.coinbase_value += 1;
    assert_eq!(invalid(h.add(bad_value)), Invalid::WitnessItem);
    let mut bad_schedule = good.clone();
    bad_schedule.data.behind += 1;
    assert!(matches!(
        invalid(h.add(bad_schedule)),
        Invalid::Behind { .. }
    ));
    let mut bad_height = good.clone();
    bad_height.data.height = 3;
    assert_eq!(invalid(h.add(bad_height)), Invalid::Height);
    assert!(!h.chain.is_known_invalid(&id));
    assert!(h.add(good).is_ok());
}

#[test]
fn the_first_share_takes_genesis_bits_and_the_ceiling_makes_every_block_a_share() {
    // Main bits easier than the floor (the testnet's pow_limit, 0x1f3fffff): every share is as hard as a block.
    let mut params = ltr_p2pool::ChainParams::testnet();
    params.window = 4_320;
    let mut h = H::with_main(params, Main::up_to(20, 0x1F3F_FFFF));
    let g = h.genesis();
    let (s, _) = h.chain.build(&h.template(g, 10, lock(1), T0)).unwrap();
    assert_eq!(s.data.share_bits, 0x1F3F_FFFF);
    // With main bits harder than the floor the first share takes genesis_bits.
    let mut h = H::new(ltr_p2pool::ChainParams::testnet());
    let g = h.genesis();
    let (s, _) = h.chain.build(&h.template(g, 10, lock(1), T0)).unwrap();
    assert_eq!(s.data.share_bits, 0x1F00_FFFF);
    let w = ltr_p2pool::target::weight(s.data.share_bits).unwrap();
    assert_eq!(w, U256::from(65_537u32));
}
