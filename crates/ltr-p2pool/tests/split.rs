//! The split, the lottery and `K_eff` with exact values (§18.10, items 7, 8 and 9), encodings' limits (item 1) and
//! template trimming (item 11).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc
)]

use ltr_consensus::pow::{U256, U512, widen};
use ltr_crypto::Hash256;
use ltr_p2pool::coinbase::trim;
use ltr_p2pool::params::{MAX_SHARE_MESSAGE, MAX_TXS};
use ltr_p2pool::share::decode_message;
use ltr_p2pool::split::{
    SplitInput, Window, draw, k_eff, order_key, pot_order, share_credits, split, split_with_points,
};
use ltr_p2pool::{Form, PayoutLock, Share, ShareData};
use ltr_primitives::{BlockHash, BlockHeader, DecodeError, Encode};
use proptest::prelude::*;

fn lock(i: u16) -> PayoutLock {
    let mut program = [0u8; 32];
    program[..2].copy_from_slice(&i.to_be_bytes());
    PayoutLock::new([1u8, 2, 5][usize::from(i % 3)], program).unwrap()
}

const CID: Hash256 = Hash256::from_bytes([0xC1; 32]);
const PARENT: Hash256 = Hash256::from_bytes([0x9A; 32]);

/// A window of `n` main-line shares with weights from `ws` and up to 4 uncles each, over `locks` payout locks.
/// A main-line share: its lock, its weight and its uncles' locks and weights.
type ShareSpec = (u16, U256, Vec<(u16, U256)>);

fn window_from(shares: &[ShareSpec]) -> Window {
    let mut w = Window::new();
    for (l, weight, uncles) in shares {
        let uncles: Vec<_> = uncles.iter().map(|(ul, uw)| (lock(*ul), *uw)).collect();
        w.add(&share_credits(lock(*l), *weight, &uncles, 5));
    }
    w
}

fn weight_strategy() -> impl Strategy<Value = U256> {
    (1u32..=200, any::<u64>()).prop_map(|(bits, x)| {
        // A weight of `bits` bits at most: up to 2^200.
        let top = U256::from(1u8) << usize::try_from(bits).unwrap();
        (U256::from(x) * (top >> 64usize).max(U256::from(1u8)) + U256::from(x)) % top
            + U256::from(1u8)
    })
}

fn shares_strategy() -> impl Strategy<Value = Vec<ShareSpec>> {
    prop::collection::vec(
        (
            0u16..120,
            weight_strategy(),
            prop::collection::vec((0u16..120, weight_strategy()), 0..=4),
        ),
        1..60,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Item 7: on generated windows (weights up to 2^200, uncles, V from 1 to 2^63, the finder in the direct set,
    /// in the pot or absent) the outputs sum to V, there are at most K_eff + 1, none is 0, they are ordered, the
    /// finder gets at least floor(V × w_s / W) and every direct lock exactly floor(V × w / W).
    #[test]
    fn split_invariants(
        shares in shares_strategy(),
        w_s in weight_strategy(),
        v in 1u64..=(1u64 << 63),
        keff in prop::sample::select(vec![16u16, 32, 64]),
        finder_pick in 0u16..200,
        parent in any::<[u8; 32]>(),
    ) {
        let window = window_from(&shares);
        let parent = Hash256::from_bytes(parent);
        let finder = lock(finder_pick); // 0–119 may be in the window, 120–199 never
        let input = SplitInput {
            chain_id: &CID, parent: &parent, window: Some(&window), finder, finder_weight: w_s, value: v,
            k_eff: keff, pot_floor: 50_000,
        };
        let outs = split(&input).unwrap();
        prop_assert_eq!(outs.iter().map(|o| u128::from(o.1)).sum::<u128>(), u128::from(v));
        prop_assert!(outs.len() <= usize::from(keff) + 1);
        prop_assert!(outs.iter().all(|o| o.1 > 0));
        for pair in outs.windows(2) {
            prop_assert!(pair[0].1 > pair[1].1 || (pair[0].1 == pair[1].1 && pair[0].0 < pair[1].0));
        }
        let w_par = window.total();
        let w_all = w_par + widen(w_s);
        let vv = U512::from(v);
        let amount = |l: &PayoutLock| outs.iter().find(|o| o.0 == *l).map_or(0, |o| o.1);
        let finder_floor = u64::try_from(vv * widen(w_s) / w_all).unwrap();
        prop_assert!(amount(&finder) >= finder_floor);
        for (l, w) in window.credits() {
            if *w * U512::from(keff) >= w_par {
                let exact = u64::try_from(vv * *w / w_all).unwrap();
                if *l == finder {
                    prop_assert!(amount(l) >= exact + finder_floor);
                } else {
                    prop_assert_eq!(amount(l), exact);
                }
            }
        }
    }
}

#[test]
fn exactly_k_eff_plus_one_outputs_for_a_pot_of_many_equal_locks() {
    let shares: Vec<_> = (0..400)
        .map(|i| (i, U256::from(65_537u32), vec![]))
        .collect();
    let window = window_from(&shares);
    // 256 is the largest `K` the parameters allow.
    for keff in [256u16, 64, 32, 16] {
        let outs = split(&SplitInput {
            chain_id: &CID,
            parent: &PARENT,
            window: Some(&window),
            finder: lock(1_000),
            finder_weight: U256::from(65_537u32),
            value: 500_000_000,
            k_eff: keff,
            pot_floor: 50_000,
        })
        .unwrap();
        assert_eq!(outs.len(), usize::from(keff) + 1, "K_eff {keff}");
    }
}

#[test]
fn a_pot_under_50000_units_goes_to_the_finder_and_the_genesis_child_has_one_output() {
    // One lock with 99 % of the window (direct), one with 1 % (pot): the pot is about 1 % of V.
    let window = window_from(&[
        (1, U256::from(99_000u32), vec![]),
        (2, U256::from(1_000u32), vec![]),
    ]);
    let finder = lock(3);
    let make = |v| {
        split(&SplitInput {
            chain_id: &CID,
            parent: &PARENT,
            window: Some(&window),
            finder,
            finder_weight: U256::from(1u8),
            value: v,
            k_eff: 64,
            pot_floor: 50_000,
        })
        .unwrap()
    };
    // V = 4,000,000: the pot is 40,000 (under the floor) plus remainders: all to the finder.
    let outs = make(4_000_000);
    assert_eq!(outs.len(), 2);
    assert!(outs.iter().all(|o| o.0 != lock(2)));
    let direct = 4_000_000u64 * 99_000 / 100_001;
    assert_eq!(outs, vec![(lock(1), direct), (finder, 4_000_000 - direct)]);
    // V = 6,000,000: the pot is about 60,000, drawn: lock 2 is paid.
    assert!(make(6_000_000).iter().any(|o| o.0 == lock(2)));
    let genesis_child = split(&SplitInput {
        chain_id: &CID,
        parent: &CID,
        window: None,
        finder,
        finder_weight: U256::from(65_537u32),
        value: 500_000_000,
        k_eff: 64,
        pot_floor: 50_000,
    })
    .unwrap();
    assert_eq!(genesis_child, vec![(finder, 500_000_000)]);
}

#[test]
fn the_lottery_pays_each_lock_its_exact_share_over_every_offset() {
    // Small fixed windows: for every u in [0, W_p), each lock's mean amount is P_pot × w / W_p within one unit; the
    // points sum to P_pot and each pays at least floor(P_pot / k).
    let cases: [(&[u64], u64, u64); 5] = [
        (&[1, 2, 3], 2, 50_000),
        (&[5, 7, 11, 13], 3, 1_234_567),
        (&[1, 1, 1, 1, 1, 1, 1], 4, 99_999),
        (&[40, 3, 17, 9, 1], 5, 500_000_000),
        (&[60], 1, 77_777),
    ];
    for (weights, k, p_pot) in cases {
        let pot: Vec<(PayoutLock, U512)> = weights
            .iter()
            .enumerate()
            .map(|(i, w)| (lock(u16::try_from(i).unwrap()), U512::from(*w)))
            .collect();
        let w_p: u64 = weights.iter().sum();
        let mut totals = vec![0u128; weights.len()];
        for u in 0..w_p {
            let points = draw(&pot, k, p_pot, U512::from(u));
            assert_eq!(points.len(), usize::try_from(k).unwrap());
            assert_eq!(points.iter().map(|p| p.1).sum::<u64>(), p_pot);
            assert!(points.iter().all(|p| p.1 >= p_pot / k));
            for (l, a) in points {
                let i = pot.iter().position(|x| x.0 == l).unwrap();
                totals[i] += u128::from(a);
            }
        }
        for (i, w) in weights.iter().enumerate() {
            // |total / W_p − P_pot × w / W_p| ≤ 1, in integers: |total − P_pot × w| ≤ W_p.
            let exact = u128::from(p_pot) * u128::from(*w);
            assert!(
                totals[i].abs_diff(exact) <= u128::from(w_p),
                "weights {weights:?}, lock {i}: {} against {exact}",
                totals[i]
            );
        }
    }
}

#[test]
fn the_pot_is_in_seed_order() {
    // 200 locks of weight 1: each holds less than 1/64 of the window, so all are in the pot.
    let pot: Vec<(PayoutLock, U512)> = (0..200).map(|i| (lock(i), U512::from(1u8))).collect();
    let seed = Hash256::from_bytes([0x5E; 32]);
    let ordered = pot_order(&seed, &pot);
    let keys: Vec<Hash256> = ordered.iter().map(|(l, _)| order_key(&seed, l)).collect();
    assert!(keys.windows(2).all(|k| k[0].as_bytes() < k[1].as_bytes()));
    assert_ne!(ordered, pot, "not the lock order");
    // The order is new for every parent: the seed of another parent orders the pot otherwise.
    assert_ne!(pot_order(&Hash256::from_bytes([0x5F; 32]), &pot), ordered);
    // The split draws in that order: the points it reports fall where `draw` puts them.
    let window: Window = pot.iter().copied().collect();
    let (_, points) = split_with_points(&SplitInput {
        chain_id: &CID,
        parent: &PARENT,
        window: Some(&window),
        finder: lock(999),
        finder_weight: U256::from(1u8),
        value: 500_000_000,
        k_eff: 64,
        pot_floor: 50_000,
    })
    .unwrap();
    assert_eq!(points.len(), 64);
    let ordered_window = pot_order(&ltr_p2pool::split::lottery_seed(&CID, &PARENT), &pot);
    let u = widen(U256::from_be_bytes(
        *ltr_p2pool::split::lottery_seed(&CID, &PARENT).as_bytes(),
    )) % U512::from(200u16);
    let drawn: Vec<PayoutLock> = draw(&ordered_window, 64, 1, u)
        .into_iter()
        .map(|p| p.0)
        .collect();
    assert_eq!(points, drawn);
}

#[test]
fn k_eff_on_either_side_of_each_threshold() {
    // M = mh(P) − mh(O) + 1 = 100.
    let (p, o) = (1_099, 1_000);
    assert_eq!(k_eff(64, 25, p, o), 64); // 4B = M
    assert_eq!(k_eff(64, 26, p, o), 32); // 4B = M + 4 > M
    assert_eq!(k_eff(64, 50, p, o), 32); // 2B = M
    assert_eq!(k_eff(64, 51, p, o), 16); // 2B > M
    // 4B = M + 1 and 2B = M + 1 need an odd M: M = 7.
    assert_eq!(k_eff(64, 1, 1_006, 1_000), 64);
    assert_eq!(k_eff(64, 2, 1_006, 1_000), 32); // 4B = 8 = M + 1
    assert_eq!(k_eff(64, 3, 1_006, 1_000), 32);
    assert_eq!(k_eff(64, 4, 1_006, 1_000), 16); // 2B = 8 = M + 1
    // M is never below 1: an oldest share on a later main parent than the parent's.
    assert_eq!(k_eff(64, 0, 990, 1_000), 64);
    assert_eq!(k_eff(64, 1, 990, 1_000), 16); // M = 1, 2B = 2 > 1
    assert_eq!(k_eff(64, 1, 1_000, 1_000), 16);
}

fn largest_share(form: Form) -> Share {
    Share {
        header: BlockHeader {
            version: 1,
            prev_hash: BlockHash::ZERO,
            merkle_root: Hash256::ZERO,
            witness_root: Hash256::ZERO,
            time: 0,
            bits: 0,
            nonce: 0,
        },
        data: ShareData {
            parent: Hash256::ZERO,
            height: u64::MAX,
            uncles: (1u8..=4).map(|i| Hash256::from_bytes([i; 32])).collect(),
            payout: lock(1),
            coinbase_value: u64::MAX,
            share_bits: 0,
        },
        cb_witness: vec![0; 100],
        txid_branch: vec![Hash256::ZERO; 12],
        wtxid_branch: vec![Hash256::ZERO; 12],
        form,
    }
}

#[test]
fn share_sizes_and_the_message_bound() {
    let pruned = largest_share(Form::Pruned).encode();
    assert_eq!(pruned.len(), 1_208);
    let full = largest_share(Form::Full(vec![Hash256::ZERO; MAX_TXS - 1])).encode();
    assert_eq!(full.len(), 132_251);
    assert_eq!(decode_message(&pruned).unwrap().encode(), pruned);
    assert_eq!(decode_message(&full).unwrap().encode(), full);
    assert_eq!(largest_share(Form::Pruned).data.encoded_len(), 216);
    // 4,096 wtxids is one too many.
    assert!(
        decode_message(&largest_share(Form::Full(vec![Hash256::ZERO; MAX_TXS])).encode()).is_err()
    );
    // Over 143,360 bytes: refused before decoding, whatever the bytes.
    let over = vec![0u8; MAX_SHARE_MESSAGE + 1];
    assert_eq!(
        decode_message(&over),
        Err(DecodeError::OverCap {
            what: "share message",
            len: 143_361,
            cap: 143_360
        })
    );
    // At the bound the bytes are decoded (and these are not a share).
    assert!(!matches!(
        decode_message(&over[..MAX_SHARE_MESSAGE]),
        Err(DecodeError::OverCap {
            what: "share message",
            ..
        })
    ));
}

#[test]
fn trimming_keeps_the_longest_prefix_that_fits_and_never_a_child_without_its_parent() {
    // A template of parent–child pairs (a child always right after its parent), weights varying.
    let weights: Vec<u64> = (0..400u64).map(|i| 1_000 + (i * 7_919) % 9_000).collect();
    let parent_of = |i: usize| (i % 2 == 1).then(|| i - 1);
    for (cb, max) in [
        (11_183u64, 800_000u64),
        (431, 800_000),
        (11_183, 200_000),
        (431, 3_000_000),
    ] {
        let kept = trim(&weights, cb, max);
        let weight = |n: usize| {
            ltr_p2pool::coinbase::block_weight(n + 1, cb + weights[..n].iter().sum::<u64>())
                .unwrap()
        };
        assert!(weight(kept) <= max);
        if kept < weights.len() {
            assert!(weight(kept + 1) > max, "the prefix is the longest");
        }
        for i in 0..kept {
            if let Some(p) = parent_of(i) {
                assert!(p < kept);
            }
        }
    }
    // The 4,096-transaction cap, the coinbase included.
    assert_eq!(trim(&vec![1; 5_000], 431, 16_000_000), MAX_TXS - 1);
}

#[test]
fn a_weight_beyond_64_bits_fits_no_block() {
    for w in [u64::MAX, u64::MAX - 431, u64::MAX - 431 - 484] {
        assert_eq!(trim(&[w], 431, 800_000), 0, "{w}");
        assert_eq!(trim(&[1_000, w, 1_000], 431, 800_000), 1, "{w}");
        assert_eq!(trim(&[w], 431, u64::MAX - 1), 0, "{w}");
    }
    assert_eq!(trim(&[1_000], u64::MAX, u64::MAX), 0, "the coinbase alone");
    // Exactly at the limit, also when the limit is the largest there is: 484 WU are the header and the count.
    assert_eq!(trim(&[u64::MAX - 431 - 484], 431, u64::MAX), 1);
    assert_eq!(trim(&[u64::MAX - 431 - 483], 431, u64::MAX), 0);
}

/// `n` in the first "`what` 2^n" of the design's §6.2.
fn bound_in_the_document(what: &str) -> usize {
    let doc = include_str!("../../../docs/design/p2pool.md");
    let (_, section) = doc.split_once("### 6.2 The split").unwrap();
    let (_, rest) = section.split_once(what).unwrap();
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().unwrap()
}

#[test]
fn the_largest_sums_and_products_stay_below_the_documents_bounds_and_are_exact() {
    // The most a window can hold: 4,320 shares with 4 uncles each, every one at the hardest target there is, 1,
    // whose weight is 2^255. Here all of it is one lock's, and `V` is the largest a share can carry.
    let heaviest = ltr_p2pool::target::weight(0x0101_0000).unwrap();
    assert_eq!(heaviest, U256::from(1u8) << 255usize);
    let mut window = Window::new();
    let uncles = vec![(lock(1), heaviest); 4];
    for _ in 0..4_320 {
        window.add(&share_credits(lock(1), heaviest, &uncles, 5));
    }
    let shares = 4_320u64 * 5;
    assert_eq!(window.total(), widen(heaviest) * U512::from(shares));
    let all = window.total() + widen(heaviest);
    let v = u64::MAX;
    let product = U512::from(v).checked_mul(all).unwrap();
    assert!(all.bit_len() <= bound_in_the_document("sums below 2^"));
    assert!(
        product.bit_len() <= bound_in_the_document("products stay below 2^"),
        "a product takes {} bits",
        product.bit_len()
    );
    // Exact: the weights cancel to 21,600 and 1 parts of 21,601.
    let finder = lock(2);
    let outs = split(&SplitInput {
        chain_id: &CID,
        parent: &PARENT,
        window: Some(&window),
        finder,
        finder_weight: heaviest,
        value: v,
        k_eff: 64,
        pot_floor: 50_000,
    })
    .unwrap();
    let direct =
        u64::try_from(u128::from(v) * u128::from(shares) / u128::from(shares + 1)).unwrap();
    assert_eq!(outs, vec![(lock(1), direct), (finder, v - direct)]);
}
