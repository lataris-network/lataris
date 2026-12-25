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

use ltr_consensus::pow::{hash_meets_target, target_from_compact};
use ltr_consensus::validation::check_block;
use ltr_consensus::{ConsensusError, params};
use ltr_crypto::Hash256;
use ltr_p2pool::chain::Template;
use ltr_p2pool::coinbase::{block_weight, branch_len, build, fold, trim};
use ltr_p2pool::params::{MAX_SHARE_MESSAGE, MAX_TXS};
use ltr_p2pool::share::decode_message;
use ltr_p2pool::{ChainParams, Invalid, Rejection, Share, ShareId, Wait};
use ltr_primitives::{
    Amount, Block, Encode, Network, OutPoint, OutputLock, SEQUENCE_FINAL, Transaction, TxIn, TxOut,
    Txid, Witness,
};
use support::{H, MAIN_BITS, Main, NOW, T0, easy, lock, mine};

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
// Every share carries the time its chain began (§5.1)
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn the_anchor_time_is_the_first_shares_time_in_every_share_after_it() {
    let mut h = H::new(easy(4_320));
    let g = h.genesis();
    let refused_for = |h: &mut H, s: &Share, by: u64| {
        let mut s = s.clone();
        s.data.anchor_time += by;
        // Committed to and mined with it: nothing but the rule itself can refuse it.
        s.cb_witness = ltr_p2pool::share::witness_item(&g, &s.data, &[0; 8]).unwrap();
        mine(&mut s);
        h.add(s)
    };
    let first = h.make(&h.template(g, 10, lock(1), T0 + 7));
    assert_eq!(first.data.anchor_time, T0 + 7);
    let want = |by| Invalid::AnchorTime {
        expected: T0 + 7,
        found: T0 + 7 + by,
    };
    assert_eq!(refused_for(&mut h, &first, 1), Err(refused(want(1), false)));
    let mut parent = h.add(first).unwrap().id;
    for i in 2..5 {
        let s = h.make(&h.template(parent, 10, lock(1), T0 + 10 * i));
        assert_eq!(s.data.anchor_time, T0 + 7);
        assert_eq!(refused_for(&mut h, &s, 3), Err(refused(want(3), false)));
        parent = h.add(s).unwrap().id;
    }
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
    let main_h = if from <= 5 { 89 } else { 90 }; // mh 90 or 91 against the parent's 101
    let mut t = h.template(s2, main_h, lock(3), time);
    if from <= 6 {
        t.uncles = vec![s1]; // an ancestor
    }
    let (mut s, _) = h.chain.build(&t).unwrap();
    if from == 0 {
        s.header.bits = 0x1C00_FFFF;
    }
    if from <= 2 {
        s.data.anchor_time += 1;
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
            Invalid::AnchorTime {
                expected: T0 + 10,
                found: T0 + 11,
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
