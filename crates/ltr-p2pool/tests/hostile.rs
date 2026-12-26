//! Hostile input and determinism: decoding and validation never panic on damaged or adversarial shares, a damaged
//! copy never gets a valid share refused, the memory of invalid ids is bounded, and every value a node derives from
//! a share chain is the same whatever order the shares arrived in.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc,
    clippy::many_single_char_names
)]

mod support;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use ltr_consensus::pow::{PowError, PowHasher, hash_meets_target, target_from_compact};
use ltr_consensus::testkit::Sha256dPow;
use ltr_crypto::{Hash256, sha256};
use ltr_p2pool::chain::{MAX_INVALID, Template};
use ltr_p2pool::share::decode_message;
use ltr_p2pool::{ChainParams, Invalid, Rejection, Share, ShareChain, ShareId, Wait};
use ltr_primitives::{BlockHash, Encode, HEADER_SIZE};
use proptest::prelude::*;
use support::{H, Main, NOW, T0, lock, main_id, mine};

/// Numbers from SHA-256 of a counter: the same on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let h = sha256(&self.0.to_le_bytes());
        self.0 += 1;
        u64::from_le_bytes(h.as_bytes()[..8].try_into().unwrap())
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }

    fn pick(&mut self, n: usize) -> usize {
        usize::try_from(self.below(n as u64)).unwrap()
    }
}

/// Weights of about 256 (so the uncle penalty `floor(w / 5)` is not 0 and does not divide evenly), a window of 7
/// shares and `K` = 4, so that windows slide, the pot and the lottery run, and `K_eff` takes all three values;
/// main bits a quarter of the share target, so about one share in four is a block.
fn params() -> ChainParams {
    let mut p = ChainParams::testnet();
    p.floor_bits = 0x2000_FFFF;
    p.genesis_bits = 0x2000_FFFF;
    p.window = 7;
    p.k = 4;
    p
}

const CHILD_BITS: u32 = 0x1F3F_FFFF;

/// What a block of these tests pays at least: little, so that some pots are below the floor.
const LEAST: u64 = 100;

fn harness() -> H {
    let mut main = Main::up_to(5_000, CHILD_BITS);
    for parent in main.headers.values_mut() {
        parent.child_subsidy = LEAST;
    }
    H::with_main(params(), main)
}

/// A tree of `n` shares grown with forks, uncles (some left out), main parents that move back and forth within
/// rule 3 of §5.7, times that jump about, and values from 100 units to 10 LTR. Returns the shares in the order they
/// were made.
fn random_tree(n: usize, seed: u64) -> (H, Vec<Share>) {
    let mut h = harness();
    let mut rng = Rng(seed);
    let g = h.genesis();
    let mut made: Vec<Share> = Vec::new();
    let mut mh_of: HashMap<ShareId, u32> = HashMap::new();
    for step in 0..n {
        let parent = if made.is_empty() {
            g
        } else if rng.below(4) == 0 {
            made[made.len() - 1 - rng.pick(made.len().min(4))].id()
        } else {
            h.chain.best()
        };
        let ph = h.chain.height(&parent).unwrap();
        let pmh = mh_of.get(&parent).copied().unwrap_or(500);
        let lo = pmh.saturating_sub(10).max(1);
        let mh = lo + u32::try_from(rng.below(u64::from(pmh + 12 - lo + 1))).unwrap();
        let median = h.chain.median_time_after(&parent).unwrap_or(0);
        let time = (T0 + 10 * ph + rng.below(30)).max(median + 1);
        let mut uncles = h.chain.eligible_uncles(&parent);
        if rng.below(3) == 0 {
            uncles.truncate(rng.pick(uncles.len()));
        }
        let value = match rng.below(4) {
            0 => LEAST + rng.below(200_000),
            1 => LEAST + rng.below(1_000),
            _ => LEAST + rng.below(1_000_000_000),
        };
        let t = Template {
            parent,
            main_parent: main_id(mh - 1),
            main: h.main.headers[&main_id(mh - 1)],
            payout: lock(u16::try_from(rng.below(12)).unwrap()),
            uncles,
            time,
            coinbase_value: value,
            extranonce: (step as u64).to_le_bytes().to_vec(),
            txs: Vec::new(),
        };
        let (mut s, _) = h.chain.build(&t).unwrap();
        mine(&mut s);
        h.add(s.clone())
            .expect("a share of the random tree is accepted");
        mh_of.insert(s.id(), mh);
        made.push(s);
    }
    (h, made)
}

/// Everything a node derives from a stored share.
#[derive(Debug, PartialEq, Eq)]
struct Derived {
    height: u64,
    work: String,
    window: String,
    k_eff: u16,
    median: Option<u64>,
    payouts: Vec<(ltr_p2pool::PayoutLock, u64)>,
    child_bits: u32,
}

fn derived(c: &mut ShareChain, id: &ShareId) -> Derived {
    Derived {
        height: c.height(id).unwrap(),
        work: c.cumulative_work(id).unwrap().to_string(),
        window: format!("{:?}", c.window(id).unwrap()),
        k_eff: c.k_eff_after(id).unwrap(),
        median: c.median_time_after(id),
        payouts: c
            .payouts(
                id,
                lock(500),
                ltr_consensus::pow::U256::from(300u16),
                987_654_321,
            )
            .unwrap(),
        child_bits: c.share_bits_after(id, CHILD_BITS).unwrap(),
    }
}

/// Offer every share until none is left, taking them in `order`; a share whose parent or uncle is missing is
/// offered again on the next round.
fn sync(shares: &[Share], order: &[usize]) -> H {
    let mut h = harness();
    let mut left: Vec<usize> = order.to_vec();
    while !left.is_empty() {
        let before = left.len();
        left.retain(|&i| match h.add(shares[i].clone()) {
            Ok(_) => false,
            Err(Rejection::Wait(_)) => true,
            Err(e) => panic!("share {i}: {e:?}"),
        });
        assert!(left.len() < before, "no progress");
    }
    h
}

#[test]
fn every_derived_value_is_the_same_whatever_the_arrival_order() {
    let (mut a, shares) = random_tree(300, 1);
    let ids: Vec<ShareId> = shares.iter().map(Share::id).collect();
    let mut rng = Rng(99);
    // Reversed, shuffled, and the made order again with every window computed from nothing (newest first).
    let mut shuffled: Vec<usize> = (0..shares.len()).collect();
    for i in (1..shuffled.len()).rev() {
        shuffled.swap(i, rng.pick(i + 1));
    }
    let orders = [
        (0..shares.len()).rev().collect::<Vec<_>>(),
        shuffled,
        (0..shares.len()).collect(),
    ];
    let want: Vec<Derived> = ids.iter().map(|id| derived(&mut a.chain, id)).collect();
    let mut k_seen = std::collections::BTreeSet::new();
    for w in &want {
        k_seen.insert(w.k_eff);
    }
    assert_eq!(
        k_seen.into_iter().collect::<Vec<_>>(),
        vec![1, 2, 4],
        "the tree reaches every step of K_eff"
    );
    for (n, order) in orders.iter().enumerate() {
        let mut b = sync(&shares, order);
        let got: Vec<Derived> = if n == 2 {
            ids.iter()
                .rev()
                .map(|id| derived(&mut b.chain, id))
                .rev()
                .collect()
        } else {
            ids.iter().map(|id| derived(&mut b.chain, id)).collect()
        };
        for (i, (g, w)) in got.iter().zip(&want).enumerate() {
            assert_eq!(g, w, "order {n}, share {i}");
        }
        // The best share may differ only between shares of equal work (ties go to the first received).
        assert_eq!(
            b.chain.cumulative_work(&b.chain.best()),
            a.chain.cumulative_work(&a.chain.best()),
            "order {n}"
        );
    }
}

#[test]
fn refused_shares_among_the_valid_ones_change_nothing_in_any_order() {
    let (mut a, shares) = random_tree(80, 11);
    let want: Vec<Derived> = shares
        .iter()
        .map(|s| derived(&mut a.chain, &s.id()))
        .collect();
    // Three more messages for every share: its header with other `bits`, its header without its proof of work, and
    // a share built on that one.
    let mut messages: Vec<(Share, bool)> = Vec::new();
    for s in &shares {
        let mut bits = s.clone();
        bits.header.bits -= 1;
        let mut work = s.clone();
        let target = target_from_compact(s.data.share_bits).unwrap();
        while hash_meets_target(&work.id(), target) {
            work.header.nonce += 1;
        }
        let mut child = s.clone();
        child.data.parent = work.id();
        child.data.height += 1;
        messages.extend([
            (s.clone(), true),
            (bits, false),
            (work, false),
            (child, false),
        ]);
    }
    for seed in 0..4 {
        let mut rng = Rng(5_000 + 1_000 * seed);
        for i in (1..messages.len()).rev() {
            messages.swap(i, rng.pick(i + 1));
        }
        let mut b = harness();
        // Rounds until no message is accepted any more; every message is offered in every round.
        let mut stored = 0;
        loop {
            for (s, valid) in &messages {
                match b.add(s.clone()) {
                    Ok(_) => assert!(valid, "a refused share got in"),
                    Err(Rejection::Invalid { reason, .. }) => {
                        assert!(!valid, "a valid share was refused: {reason:?}");
                    }
                    Err(Rejection::KnownInvalid) => assert!(!valid, "a valid id was marked"),
                    Err(Rejection::Duplicate | Rejection::Wait(_)) => {}
                    Err(Rejection::TooOld) => panic!("nothing was dropped from this store"),
                }
            }
            if b.chain.len() == stored {
                break;
            }
            stored = b.chain.len();
        }
        assert_eq!(stored, shares.len(), "order {seed}");
        for (s, w) in shares.iter().zip(&want) {
            assert_eq!(&derived(&mut b.chain, &s.id()), w, "order {seed}");
        }
        assert_eq!(
            b.chain.cumulative_work(&b.chain.best()),
            a.chain.cumulative_work(&a.chain.best()),
            "order {seed}"
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Decoding never panics, and what decodes is canonical
// ---------------------------------------------------------------------------------------------------------------

fn sample_encoding() -> Vec<u8> {
    let (h, shares) = random_tree(12, 5);
    drop(h);
    let s = shares.iter().find(|s| !s.data.uncles.is_empty()).unwrap();
    s.encode()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn decoding_random_bytes_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..1_400)) {
        if let Ok(s) = decode_message(&bytes) {
            prop_assert_eq!(s.encode(), bytes);
        }
    }

    #[test]
    fn decoding_a_damaged_share_never_panics_and_what_decodes_is_canonical(
        edits in prop::collection::vec((any::<u16>(), any::<u8>(), 0u8..4), 1..6),
    ) {
        let mut b = sample_encoding();
        for (at, byte, kind) in edits {
            let i = usize::from(at) % (b.len() + 1);
            match kind {
                0 if i < b.len() => b[i] = byte,
                1 => b.insert(i, byte),
                2 if i < b.len() => { b.remove(i); }
                _ => b.truncate(i),
            }
        }
        if let Ok(s) = decode_message(&b) {
            prop_assert_eq!(s.encode(), b);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Validation never panics, and a damaged copy never gets the valid share refused
// ---------------------------------------------------------------------------------------------------------------

fn h256(rng: &mut Rng) -> Hash256 {
    sha256(&rng.next().to_le_bytes())
}

/// A copy of `s` with one to three fields changed to values chosen to reach every check.
fn damage(s: &Share, ids: &[ShareId], cid: ShareId, rng: &mut Rng) -> Share {
    let mut d = s.clone();
    for _ in 0..=rng.below(3) {
        let any_id = |rng: &mut Rng| match rng.below(4) {
            0 => cid,
            1 => h256(rng),
            _ => ids[rng.pick(ids.len())],
        };
        let wide = |rng: &mut Rng| match rng.below(5) {
            0 => 0,
            1 => u64::MAX,
            2 => rng.below(4),
            _ => rng.next(),
        };
        match rng.below(17) {
            0 => d.header.version = u32::try_from(rng.below(1 << 32)).unwrap(),
            1 => {
                d.header.prev_hash = if rng.below(2) == 0 {
                    BlockHash(h256(rng))
                } else {
                    main_id(u32::try_from(rng.below(2_100)).unwrap())
                }
            }
            2 => d.header.merkle_root = h256(rng),
            3 => d.header.witness_root = h256(rng),
            4 => {
                d.header.time = if rng.below(2) == 0 {
                    wide(rng)
                } else {
                    T0 - rng.below(900) // after the main parent's median, before the share chain's
                }
            }
            5 => d.header.bits = u32::try_from(rng.below(1 << 32)).unwrap(),
            6 => d.header.nonce = rng.next(),
            7 => d.data.parent = any_id(rng),
            8 => d.data.height = wide(rng),
            9 => {
                let mut u: Vec<ShareId> = (0..rng.below(5)).map(|_| any_id(rng)).collect();
                u.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
                u.dedup();
                d.data.uncles = u;
            }
            10 => d.data.payout = lock(u16::try_from(rng.below(20)).unwrap()),
            11 => d.data.coinbase_value = wide(rng).max(1),
            12 => d.data.share_bits = u32::try_from(rng.below(1 << 32)).unwrap(),
            13 => {
                let len = 37 + rng.pick(64);
                d.cb_witness = (0..len)
                    .map(|_| u8::try_from(rng.below(256)).unwrap())
                    .collect();
                if rng.below(2) == 0 {
                    d.cb_witness[..37].copy_from_slice(&s.cb_witness[..37]);
                }
            }
            14 => {
                let len = rng.pick(13);
                d.txid_branch = (0..len).map(|_| h256(rng)).collect();
                d.wtxid_branch = (0..len).map(|_| h256(rng)).collect();
            }
            15 => d.data.latest_time = wide(rng),
            _ => {
                let bytes = wide(rng).to_le_bytes();
                d.data.behind = i32::from_le_bytes(*bytes.first_chunk().unwrap());
            }
        }
    }
    d
}

#[test]
fn damaged_copies_never_panic_and_never_get_the_valid_share_refused() {
    let (_, shares) = random_tree(40, 3);
    let ids: Vec<ShareId> = shares.iter().map(Share::id).collect();
    let mut rng = Rng(1_000);
    let mut outcomes: HashMap<String, usize> = HashMap::new();
    // A node that has the first 30 shares receives damaged copies of the next ones, each before the real one.
    let mut node = harness();
    let cid = node.genesis();
    for s in &shares[..30] {
        node.add(s.clone()).unwrap();
    }
    for s in &shares[30..] {
        for _ in 0..60 {
            let bad = damage(s, &ids, cid, &mut rng);
            if bad == *s {
                continue; // not damaged
            }
            let r = node.add(bad.clone());
            let key = match &r {
                Ok(_) => "accepted".to_owned(),
                Err(Rejection::Invalid { reason, .. }) => format!("{reason:?}")
                    .split([' ', '{', '('])
                    .next()
                    .unwrap()
                    .to_owned(),
                Err(Rejection::Wait(w)) => format!("{w:?}")
                    .split([' ', '{', '('])
                    .next()
                    .unwrap()
                    .to_owned(),
                Err(e) => format!("{e:?}"),
            };
            *outcomes.entry(key).or_default() += 1;
            // (A copy with another id can be a valid share of its own: another nonce that also meets the target.)
            assert!(
                r.is_err() || bad.id() != s.id(),
                "a damaged copy was accepted under the valid share's id"
            );
        }
        // Not a duplicate: no copy took its place.
        if let Err(e) = node.add(s.clone()) {
            panic!("the valid share was refused after damaged copies: {e:?}");
        }
    }
    // The damage reached the checks of every step.
    for reason in [
        "MainParent",
        "Parent",
        "Uncle",
        "Height",
        "MainBits",
        "Value",
        "TimeBeforeMainMtp",
        "ShareBits",
        "TimeTooOld",
        "MainParentTooOld",
        "UncleHeight",
        "Clock",
        "WitnessItem",
        "MerkleRoot",
        "WitnessRoot",
        "Behind",
        "LatestTime",
        "Pow",
    ] {
        assert!(
            outcomes.contains_key(reason),
            "no damaged copy reached {reason}: {outcomes:?}"
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The memory of invalid ids is bounded, and headers that cost nothing push out no failed proof of work
// ---------------------------------------------------------------------------------------------------------------

/// `SHA256d`, counting the hashes asked for.
#[derive(Default)]
struct CountingPow(AtomicUsize);

impl PowHasher for CountingPow {
    fn name(&self) -> &'static str {
        "counting SHA256d"
    }

    fn hash(&self, seed: &BlockHash, header: &[u8; HEADER_SIZE]) -> Result<Hash256, PowError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Sha256dPow.hash(seed, header)
    }
}

/// A first share for a target of 65,537 hashes, not mined.
fn unmined() -> (H, Share) {
    let mut h = H::new(ChainParams::testnet());
    let g = h.genesis();
    let t = h.template(g, 10, lock(1), T0);
    let (s, _) = h.chain.build(&t).unwrap();
    (h, s)
}

/// `n` copies of `s` whose proof of work fails, each under an id of its own.
fn without_work(s: &Share, n: usize) -> Vec<Share> {
    let target = target_from_compact(s.data.share_bits).unwrap();
    (0u64..)
        .map(|nonce| {
            let mut c = s.clone();
            c.header.nonce = nonce;
            c
        })
        .filter(|c| !hash_meets_target(&c.id(), target))
        .take(n)
        .collect()
}

#[test]
fn headers_that_cost_nothing_fill_no_memory_and_push_out_no_failed_proof_of_work() {
    let (mut h, s) = unmined();
    let pow = CountingPow::default();
    let failed = without_work(&s, 3);
    for c in &failed {
        assert_eq!(
            h.chain.accept(c.clone(), &h.main, &pow, NOW),
            Err(Rejection::Invalid {
                reason: Invalid::Pow,
                remembered: true
            })
        );
    }
    let hashes = pow.0.load(Ordering::Relaxed);
    // Wrong `bits`, and a time that is not after the main parent's median time past: a new id for every nonce.
    for nonce in 0..3 * MAX_INVALID as u64 {
        let mut c = s.clone();
        c.header.nonce = nonce;
        if nonce % 2 == 0 {
            c.header.bits = 0x1C00_FFFF;
        } else {
            c.header.time = T0 - 1_000;
        }
        let id = c.id();
        assert!(matches!(
            h.chain.accept(c, &h.main, &pow, NOW),
            Err(Rejection::Invalid {
                reason: Invalid::MainBits { .. } | Invalid::TimeBeforeMainMtp { .. },
                remembered: true
            })
        ));
        assert!(h.chain.is_known_invalid(&id));
        assert!(h.chain.known_invalid_len() <= 2 * MAX_INVALID);
    }
    // The failed proofs of work are still known, so offering them again costs no hash.
    for c in failed {
        assert_eq!(
            h.chain.accept(c, &h.main, &pow, NOW),
            Err(Rejection::KnownInvalid)
        );
    }
    assert_eq!(pow.0.load(Ordering::Relaxed), hashes, "no hash more");
}

#[test]
fn an_id_the_memory_forgot_is_refused_again_and_its_child_never_gets_in() {
    let (mut h, s) = unmined();
    let failed = without_work(&s, MAX_INVALID + 1);
    for c in &failed {
        assert!(h.add(c.clone()).is_err());
    }
    assert_eq!(h.chain.known_invalid_len(), MAX_INVALID);
    let (first, last) = (&failed[0], &failed[MAX_INVALID]);
    assert!(
        !h.chain.is_known_invalid(&first.id()),
        "the oldest is forgotten"
    );
    assert!(h.chain.is_known_invalid(&last.id()));
    // A child of a forgotten one waits for its parent, a child of a remembered one is invalid; neither is stored.
    let child_of = |p: &Share| {
        let mut c = s.clone();
        c.data.parent = p.id();
        c.data.height = 2;
        c
    };
    assert_eq!(
        h.add(child_of(first)),
        Err(Rejection::Wait(Wait::Parent(first.id())))
    );
    assert_eq!(
        h.add(child_of(last)),
        Err(Rejection::Invalid {
            reason: Invalid::InvalidAncestor,
            remembered: false
        })
    );
    // Offered again, the forgotten one is hashed again and refused again.
    assert_eq!(
        h.add(first.clone()),
        Err(Rejection::Invalid {
            reason: Invalid::Pow,
            remembered: true
        })
    );
    assert!(h.chain.is_empty());
    // The same header with its proof of work done is a share like any other.
    let mut good = s;
    mine(&mut good);
    assert!(h.add(good).is_ok());
}
