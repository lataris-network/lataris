//! ASERT under simulated mining on the devnet ([DIFF-1]): the real `next_bits`, a miner whose
//! hash rate we set, and time in 0.1 s ticks. Each tick finds a block with probability
//! `hashes_per_tick × (target + 1) / 2^256`, exactly what a real miner experiences, so block
//! times come out exponential. Integer arithmetic only, fixed seeds: the runs are reproducible.
//!
//! One run's 50-block window still has about ±4 s of exponential noise, so each scenario is run
//! with [`RUNS`] seeds and the windows are averaged: the assertions are about ASERT, not luck.
//!
//! `cargo test -p ltr-consensus --test asert_sim -- --nocapture` prints the tables.
#![allow(
    clippy::print_stderr,
    reason = "the simulation prints its tables for the record"
)]
#![allow(clippy::expect_used, clippy::indexing_slicing)]

use ltr_consensus::asert::{Anchor, next_bits};
use ltr_consensus::pow::{U256, block_work, target_from_compact};
use ltr_consensus::{Params, params};
use ltr_primitives::Network;

const TICKS_PER_SEC: u64 = 10;
const WINDOW: usize = 25;
const RUNS: u64 = 20;

/// xoshiro256** (as in ltr-p2p), seeded through splitmix64.
struct Rng([u64; 4]);

impl Rng {
    fn new(seed: u64) -> Self {
        let mut z = seed;
        let mut s = [0u64; 4];
        for w in &mut s {
            z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut x = z;
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            *w = x ^ (x >> 31);
        }
        Self(s)
    }

    fn next(&mut self) -> u64 {
        let s = &mut self.0;
        let out = s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = s[1] << 17;
        s[2] ^= s[0];
        s[3] ^= s[1];
        s[1] ^= s[2];
        s[0] ^= s[3];
        s[2] ^= t;
        s[3] = s[3].rotate_left(45);
        out
    }
}

/// A simulated chain: block times (seconds) and bits, block 1 onwards.
struct Chain {
    p: &'static Params,
    /// `(time, bits)` per block; index 0 is genesis.
    blocks: Vec<(u64, u32)>,
    /// Simulated clock in ticks.
    now: u64,
    rng: Rng,
}

impl Chain {
    fn new(seed: u64) -> Self {
        let p = params(Network::Devnet);
        // Start the clock a year after genesis: [DIFF-1] must not care.
        let start = p.genesis.header.time + 365 * 86_400;
        Self {
            p,
            blocks: vec![(p.genesis.header.time, p.genesis.header.bits)],
            now: start * TICKS_PER_SEC,
            rng: Rng::new(seed),
        }
    }

    /// Mine one block at `hashrate` hashes per second.
    fn mine(&mut self, hashrate: u64) {
        let height = self.blocks.len();
        let (parent_time, _) = self.blocks[height - 1];
        let parent_height = u32::try_from(height - 1).expect("height");
        let anchor_height = self.p.asert_anchor_height(parent_height.max(1)) as usize;
        let anchor = self.blocks.get(anchor_height).map_or(
            Anchor {
                time: 0,
                bits: self.p.genesis.header.bits,
            },
            |b| Anchor {
                time: b.0,
                bits: if anchor_height == 1 {
                    self.p.genesis.header.bits
                } else {
                    b.1
                },
            },
        );
        let bits = next_bits(self.p, parent_height, parent_time, anchor);
        let target = target_from_compact(bits).expect("valid bits");
        // P(block in one tick) × 2^64.
        let per_tick = U256::from(hashrate / TICKS_PER_SEC);
        let threshold = (per_tick * (target + U256::from(1u8))) >> 192;
        let threshold = u64::try_from(threshold).unwrap_or(u64::MAX);
        loop {
            self.now += 1;
            if self.rng.next() < threshold {
                break;
            }
        }
        // Header times are whole seconds and must exceed the parent's (MTP is looser).
        let time = (self.now / TICKS_PER_SEC).max(parent_time + 1);
        self.blocks.push((time, bits));
    }

    /// Seconds between block `h - 1` and block `h`.
    fn interval(&self, h: usize) -> u64 {
        self.blocks[h].0 - self.blocks[h - 1].0
    }
}

/// The hash rate at which the genesis difficulty gives 30-second blocks.
fn equilibrium(p: &Params) -> u64 {
    let work = block_work(target_from_compact(p.genesis.header.bits).expect("bits"));
    u64::try_from(work / U256::from(p.target_spacing)).expect("fits")
}

/// The averaged result of [`RUNS`] chains mined under `schedule`: (blocks, hash rate in tenths
/// of the equilibrium rate), in order, after block 1.
struct Average {
    /// Mean interval of each block, summed over the runs.
    intervals: Vec<u64>,
    /// Difficulty relative to genesis, ×1000, summed over the runs.
    difficulties: Vec<u64>,
    /// Seconds from block 1 to the last block, summed over the runs.
    elapsed: u64,
}

impl Average {
    fn run(seed: u64, schedule: &[(usize, u64)]) -> Self {
        let p = params(Network::Devnet);
        let total: usize = schedule.iter().map(|(n, _)| n).sum::<usize>() + 2;
        let genesis_work = block_work(target_from_compact(p.genesis.header.bits).expect("g"));
        let mut avg = Self {
            intervals: vec![0; total],
            difficulties: vec![0; total],
            elapsed: 0,
        };
        for r in 0..RUNS {
            let mut c = Chain::new(seed * 1000 + r);
            c.mine(equilibrium(p)); // block 1; its interval is not counted
            for &(blocks, tenths) in schedule {
                for _ in 0..blocks {
                    c.mine(equilibrium(p) / 10 * tenths);
                }
            }
            for h in 2..total {
                avg.intervals[h] += c.interval(h);
                let work = block_work(target_from_compact(c.blocks[h].1).expect("bits"));
                avg.difficulties[h] +=
                    u64::try_from(work * U256::from(1000u16) / genesis_work).expect("ratio");
            }
            avg.elapsed += c.blocks[total - 1].0 - c.blocks[1].0;
        }
        avg
    }

    /// Mean block time of blocks `from..to` over all runs.
    fn mean(&self, from: usize, to: usize) -> u64 {
        self.intervals[from..to].iter().sum::<u64>() / (RUNS * u64::try_from(to - from).expect("n"))
    }

    /// Mean difficulty of block `h` relative to genesis, ×1000.
    fn difficulty(&self, h: usize) -> u64 {
        self.difficulties[h] / RUNS
    }

    fn table(&self, title: &str) {
        eprintln!("\n{title} (mean of {RUNS} runs)");
        eprintln!("  blocks      block time   difficulty at end (×genesis)");
        for start in (2..self.intervals.len()).step_by(WINDOW) {
            let end = (start + WINDOW).min(self.intervals.len());
            let d = self.difficulty(end - 1);
            eprintln!(
                "  {start:>4}–{:<4}  {:>4} s       {}.{:03}",
                end - 1,
                self.mean(start, end),
                d / 1000,
                d % 1000
            );
        }
    }
}

#[test]
fn converges_from_a_miner_twice_as_fast_as_genesis_difficulty() {
    // covers: [DIFF-1]
    // Block 1 at the equilibrium rate, then 2× for 200 blocks.
    let a = Average::run(1, &[(200, 20)]);
    a.table("2× the genesis hash rate, blocks 2–201");
    let first = a.mean(2, 27);
    let last = a.mean(152, 202);
    assert!(first < 20, "starts fast: {first} s");
    assert!((23..=34).contains(&last), "ends near 30 s: {last} s");
    // ASERT can rise at most 2× per 60 blocks ahead of schedule: by block 201 most of the way.
    let d = a.difficulty(201);
    assert!((1600..=2300).contains(&d), "difficulty ×{d}/1000");
}

#[test]
fn converges_from_a_miner_at_half_the_genesis_hash_rate() {
    // covers: [DIFF-1]
    let a = Average::run(2, &[(200, 5)]);
    a.table("½ the genesis hash rate, blocks 2–201");
    let first = a.mean(2, 27);
    let last = a.mean(152, 202);
    assert!(first > 40, "starts slow: {first} s");
    assert!((26..=34).contains(&last), "ends near 30 s: {last} s");
    let d = a.difficulty(201);
    assert!((400..=620).contains(&d), "difficulty ×{d}/1000");
}

#[test]
fn holds_30_seconds_and_recovers_from_hash_rate_steps() {
    // covers: [DIFF-1]
    let a = Average::run(3, &[(200, 10), (200, 20), (200, 10)]);
    a.table("Steady; 2× hash rate from block 202; back to 1× from block 402");
    let steady = a.mean(2, 202);
    assert!((28..=32).contains(&steady), "steady state: {steady} s");
    assert!(a.mean(202, 227) < 20, "the step speeds blocks up");
    // A rise is absorbed only as fast as the chain gets ahead of schedule (2× per 60 blocks):
    // most of the way after 200 blocks.
    assert!(
        (23..=34).contains(&a.mean(352, 402)),
        "and is mostly absorbed"
    );
    assert!(
        a.difficulty(401) > 1700,
        "difficulty ×{}/1000",
        a.difficulty(401)
    );
    assert!(a.mean(402, 427) > 40, "the drop slows them down");
    assert!((26..=34).contains(&a.mean(552, 602)), "and is absorbed");
    // ASERT corrects time as well as rate: the chain ends close to its schedule.
    let elapsed = a.elapsed / RUNS;
    let schedule = 600 * params(Network::Devnet).target_spacing;
    assert!(
        elapsed.abs_diff(schedule) < 1800,
        "{elapsed} s vs {schedule} s"
    );
}
