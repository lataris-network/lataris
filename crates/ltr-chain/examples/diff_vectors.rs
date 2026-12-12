//! Differential testing of block validation: a seeded random walk on regtest whose every
//! step is checked by two independent implementations.
//!
//! ```text
//! cargo run -p ltr-chain --example diff_vectors -- SEED STEPS > walk.json
//! python3 -I scripts/vectors/rules_check.py walk.json
//! ```
//!
//! Each step is a valid block on the tip, the same block with one random mutation (a wrong amount,
//! a double spend, a bad root, a flipped byte, …), or one block of a side branch that may overtake
//! the active chain. The verdict recorded for each step is the Rust chainstate's, whatever it is;
//! `rules_check.py`, written from SPEC alone, must reach the same verdict and the same tip for every
//! step. `scripts/check.sh` runs a few fixed seeds; `scripts/diff.sh` runs many.
//!
//! The output is a deterministic function of the seed: blocks are mined from nonce 0 and every
//! signature is deterministic ML-DSA.
//!
//! Proof of work: the walk runs on the tests' stand-in engine (`SHA256d(header)`, the key ignored), so it
//! is quick to mine and the Python check can compute it; the file says so (`"pow": "sha256d-stand-in"`).
//! RandomX-LTR itself ([POW-3], [POW-4]) is checked by `testdata/consensus/rules.json` against go-randomx.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::missing_panics_doc,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::cast_possible_truncation
)]

use std::collections::BTreeMap;

use ltr_chain::{BlockOutcome, ChainConfig, ChainError, Chainstate};
use ltr_consensus::pow::PowHasher;
use ltr_consensus::testkit::{TestKey, build_block, finalize, mine};
use ltr_consensus::{Params, params};
use ltr_crypto::{Hash256, TX_SIGNING_CONTEXT};
use ltr_primitives::{
    Amount, Block, BlockHash, Encode, Network, OutPoint, OutputLock, SEQUENCE_FINAL, SighashCache,
    Transaction, TxIn, TxOut, Txid, Witness,
};
use serde_json::{Value, json};

/// The node's clock for most steps: far after every block time.
const NOW: u64 = 4_000_000_000;
/// Regtest's block interval.
const SPACING: u64 = 600;
/// Regtest's coinbase maturity.
const MATURITY: u32 = 100;
/// Test keys 1..=KEYS receive payments.
const KEYS: u8 = 4;

/// splitmix64: small, seedable and the same everywhere.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..n` (`n > 0`).
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn pick<T: Clone>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize].clone()
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

/// How an output can be spent by the walk.
#[derive(Clone, Debug)]
enum Owner {
    /// P2PQH of test key `n`.
    Key(u8),
    /// A reserved lock version: anyone can spend it with an empty witness ([LOCK-5]).
    Anyone,
    /// A policy-tree root (version 5, [PT-TREE]) the walk holds no leaf of: nobody it knows can
    /// spend it, and a spend with an empty witness is refused ([PT-LEAF]).
    Tree,
}

#[derive(Clone, Debug)]
struct Coin {
    op: OutPoint,
    out: TxOut,
    owner: Owner,
    height: u32,
    coinbase: bool,
}

/// A payment and the coins it spends, kept so a mutation can re-sign it.
#[derive(Clone)]
struct Payment {
    tx: Transaction,
    coins: Vec<Coin>,
}

/// Whether `c` may be spent in a block at `height` ([BLK-10]).
fn mature(c: &Coin, height: u32) -> bool {
    !c.coinbase || c.height + MATURITY <= height
}

fn key(i: u8) -> TestKey {
    TestKey::new(i)
}

struct Walk {
    _dir: tempfile::TempDir,
    cs: Chainstate,
    p: &'static Params,
    rng: Rng,
    steps: Vec<Value>,
    /// Coins of the active chain the walk can spend.
    coins: Vec<Coin>,
    /// Coins that were spent on the active chain (for stale-spend mutations).
    spent: Vec<Coin>,
    /// Policy-tree outputs of the active chain (version 5, 32-byte program): never spent by a valid
    /// step, and the target of a mutation that tries.
    trees: Vec<Coin>,
    /// The tip `coins` was computed for.
    coins_at: BlockHash,
    outcomes: BTreeMap<String, u32>,
}

impl Walk {
    fn new(seed: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let p = params(Network::Regtest);
        let cs = Chainstate::open(dir.path(), p, ChainConfig::default()).unwrap();
        Self {
            _dir: dir,
            cs,
            p,
            rng: Rng(seed),
            steps: Vec::new(),
            coins: Vec::new(),
            spent: Vec::new(),
            trees: Vec::new(),
            coins_at: p.genesis_hash,
            outcomes: BTreeMap::new(),
        }
    }

    fn block(&self, hash: &BlockHash) -> Block {
        self.cs.read_block(hash).unwrap().unwrap()
    }

    fn height_of(&self, hash: &BlockHash) -> u32 {
        self.cs.entry(hash).unwrap().height
    }

    // ---- coins -----------------------------------------------------------------------------

    /// Recompute `coins` and `spent` from the active chain (after a reorganisation).
    fn rescan(&mut self) {
        self.coins.clear();
        self.spent.clear();
        self.trees.clear();
        for h in 1..=self.cs.height() {
            let hash = self.cs.block_hash(h).unwrap();
            let b = self.block(&hash);
            self.track(&b, h);
        }
        self.coins_at = self.cs.tip().hash;
    }

    fn track(&mut self, block: &Block, height: u32) {
        for tx in &block.txs {
            let mut kept = Vec::new();
            for c in self.coins.drain(..) {
                if tx.inputs.iter().any(|i| i.prevout == c.op) {
                    self.spent.push(c);
                } else {
                    kept.push(c);
                }
            }
            self.coins = kept;
            let txid = tx.txid();
            for (vout, out) in tx.outputs.iter().enumerate() {
                let owner = if out.lock.version == ltr_primitives::lock::VERSION_POLICY_TREE
                    && out.lock.program.len() == 32
                {
                    Some(Owner::Tree)
                } else if out.lock.version >= 3 {
                    Some(Owner::Anyone)
                } else {
                    (1..=KEYS)
                        .find(|&k| key(k).lock() == out.lock)
                        .map(Owner::Key)
                };
                if let Some(Owner::Tree) = owner {
                    self.trees.push(Coin {
                        op: OutPoint::new(txid, vout as u32),
                        out: out.clone(),
                        owner: Owner::Tree,
                        height,
                        coinbase: tx.is_coinbase(),
                    });
                } else if let Some(owner) = owner {
                    self.coins.push(Coin {
                        op: OutPoint::new(txid, vout as u32),
                        out: out.clone(),
                        owner,
                        height,
                        coinbase: tx.is_coinbase(),
                    });
                }
            }
        }
    }

    /// Keep `coins` in step with the active chain.
    fn sync_coins(&mut self) {
        let tip = self.cs.tip().clone();
        if tip.hash == self.coins_at {
            return;
        }
        if tip.header.prev_hash == self.coins_at {
            let b = self.block(&tip.hash);
            self.track(&b, tip.height);
            self.coins_at = tip.hash;
        } else {
            self.rescan();
        }
    }

    // ---- transactions ----------------------------------------------------------------------

    fn sign(&self, tx: &mut Transaction, coins: &[Coin]) {
        let spent: Vec<TxOut> = coins.iter().map(|c| c.out.clone()).collect();
        let cache = SighashCache::new(tx, &spent, self.p.genesis_hash).unwrap();
        let mut witnesses = Vec::new();
        for (i, c) in coins.iter().enumerate() {
            witnesses.push(match c.owner {
                Owner::Key(k) => {
                    let msg = cache.sighash(i).unwrap();
                    let k = key(k);
                    let sig =
                        k.sk.sign_deterministic(msg.as_bytes(), TX_SIGNING_CONTEXT)
                            .unwrap();
                    Witness(vec![k.pk.as_bytes().to_vec(), sig.as_bytes().to_vec()])
                }
                Owner::Anyone | Owner::Tree => Witness::default(),
            });
        }
        for (input, w) in tx.inputs.iter_mut().zip(witnesses) {
            input.witness = w;
        }
    }

    /// An output the walk may receive: mostly test keys, sometimes a reserved lock version.
    fn random_lock(&mut self) -> OutputLock {
        match self.rng.below(10) {
            // Versions 6..=255 stay reserved: regtest gives 3, 4 and 5 meanings from genesis
            // ([LOCK-6], [LOCK-7], [PT-TREE]).
            0 => OutputLock {
                version: 6 + self.rng.below(250) as u8,
                program: vec![self.rng.below(256) as u8; self.rng.below(40) as usize],
            },
            // A policy-tree root nobody the walk knows can spend: a 32-byte program of version 5.
            1 => OutputLock {
                version: ltr_primitives::lock::VERSION_POLICY_TREE,
                program: (0..32).map(|_| self.rng.below(256) as u8).collect(),
            },
            _ => key(1 + self.rng.below(u64::from(KEYS)) as u8).lock(),
        }
    }

    /// Up to three payments from distinct mature coins; returns them and their total fee.
    fn payments(&mut self, height: u32) -> (Vec<Payment>, u64) {
        let mut pool: Vec<Coin> = self
            .coins
            .iter()
            .filter(|c| mature(c, height))
            .cloned()
            .collect();
        let mut out = Vec::new();
        let mut fees = 0;
        for _ in 0..self.rng.below(4) {
            let n = (1 + self.rng.below(3) as usize).min(pool.len());
            if n == 0 {
                break;
            }
            let mut coins = Vec::new();
            for _ in 0..n {
                let i = self.rng.below(pool.len() as u64) as usize;
                coins.push(pool.swap_remove(i));
            }
            let total: u64 = coins.iter().map(|c| c.out.value.units()).sum();
            let fee = self.rng.below(5_000).min(total);
            let outputs = 1 + self.rng.below(3);
            let mut left = total - fee;
            let mut outs = Vec::new();
            for o in 0..outputs {
                let v = if o + 1 == outputs {
                    left
                } else {
                    self.rng.below(left + 1)
                };
                left -= v;
                outs.push(TxOut {
                    value: Amount::from_units(v),
                    lock: self.random_lock(),
                });
            }
            let mut tx = Transaction {
                version: 2,
                inputs: coins
                    .iter()
                    .map(|c| TxIn {
                        prevout: c.op,
                        sequence: SEQUENCE_FINAL,
                        witness: Witness::default(),
                    })
                    .collect(),
                outputs: outs,
                lock_time: 0,
            };
            self.sign(&mut tx, &coins);
            fees += fee;
            out.push(Payment { tx, coins });
        }
        (out, fees)
    }

    /// A valid block on `parent` with `payments`, coinbase to a random test key.
    fn build_on(&mut self, parent: &BlockHash, payments: &[Payment], fees: u64) -> Block {
        let header = self.block(parent).header;
        let height = self.height_of(parent) + 1;
        let payee = key(1 + self.rng.below(u64::from(KEYS)) as u8).lock();
        let mut b = build_block(
            self.p,
            &header,
            height,
            header.time + SPACING,
            &payee,
            Amount::from_units(fees),
            payments.iter().map(|p| p.tx.clone()).collect(),
        );
        // Coinbases of different branches must differ.
        b.txs[0].inputs[0].witness = Witness(vec![self.rng.next().to_le_bytes().to_vec()]);
        finalize(&mut b);
        b.header.nonce = 0;
        mine(&mut b);
        b
    }

    // ---- steps -----------------------------------------------------------------------------

    /// Run `bytes` through the chainstate and record the step with Rust's verdict.
    /// Returns whether the block was accepted (as the tip or on a side branch).
    fn submit(&mut self, bytes: &[u8], now: u64, comment: &str) -> bool {
        let expect = match ltr_primitives::decode::<Block>(bytes) {
            Err(_) => ("decode", None),
            Ok(block) => match self.cs.process_block(&block, now) {
                Ok(BlockOutcome::NewTip) => ("tip", None),
                Ok(BlockOutcome::Stored) => ("stored", None),
                Ok(BlockOutcome::AlreadyHave) => return true, // nothing new to compare
                // The block made a branch the best chain, and an ancestor failed to connect:
                // the block is refused for the rule that ancestor broke.
                Err(ChainError::InvalidAncestor(_)) => {
                    let (_, e) = self.cs.connect_failures().first().unwrap_or_else(|| {
                        panic!("{comment}: invalid ancestor, but nothing failed to connect")
                    });
                    ("invalid", Some(e.rule()))
                }
                Err(e) => {
                    let rule = e
                        .consensus()
                        .unwrap_or_else(|| panic!("{comment}: not a consensus error: {e}"))
                        .rule();
                    ("invalid", Some(rule))
                }
            },
        };
        let label = match expect.1 {
            Some(rule) => format!("invalid {rule}"),
            None => expect.0.to_string(),
        };
        *self.outcomes.entry(label).or_default() += 1;
        let mut v = json!({
            "comment": comment,
            "covers": [],
            "now": now,
            "expect": expect.0,
            "block": hex::encode(bytes),
            "tip": self.cs.tip().hash.to_string(),
        });
        if let Some(rule) = expect.1 {
            v["error"] = json!(rule);
        }
        self.steps.push(v);
        self.sync_coins();
        matches!(expect.0, "tip" | "stored")
    }

    fn step(&mut self) {
        let n = self.steps.len();
        match self.rng.below(100) {
            0..45 => {
                let tip = self.cs.tip().hash;
                let height = self.cs.height() + 1;
                let (pays, fees) = self.payments(height);
                let b = self.build_on(&tip, &pays, fees);
                self.submit(
                    &b.encode(),
                    NOW,
                    &format!("step {n}: {} payments", pays.len()),
                );
            }
            45..90 => self.mutated(n),
            _ => self.branch(n),
        }
    }

    /// A side branch from up to 4 blocks back, one block per step, until it is one block longer.
    fn branch(&mut self, n: usize) {
        let height = self.cs.height();
        if height < 2 {
            return;
        }
        let depth = 1 + self.rng.below(u64::from(height.min(4))) as u32;
        let mut parent = self.cs.block_hash(height - depth).unwrap();
        let fork_height = height - depth;
        // Coins that existed at the fork point stay spendable on the branch.
        let old: Vec<Coin> = self
            .coins
            .iter()
            .chain(self.spent.iter())
            .filter(|c| c.height <= fork_height)
            .cloned()
            .collect();
        for i in 0..=depth {
            let h = fork_height + i + 1;
            let mut pays = Vec::new();
            let mut fees = 0;
            if self.rng.chance(40) {
                let usable: Vec<&Coin> = old.iter().filter(|c| mature(c, h)).collect();
                if !usable.is_empty() {
                    let c = (*self.rng.pick(&usable)).clone();
                    let fee = self.rng.below(2_000).min(c.out.value.units());
                    let mut tx = Transaction {
                        version: 2,
                        inputs: vec![TxIn {
                            prevout: c.op,
                            sequence: SEQUENCE_FINAL,
                            witness: Witness::default(),
                        }],
                        outputs: vec![key(1).out(c.out.value.units() - fee)],
                        lock_time: 0,
                    };
                    self.sign(&mut tx, std::slice::from_ref(&c));
                    fees = fee;
                    pays.push(Payment { tx, coins: vec![c] });
                }
            }
            let mut b = self.build_on(&parent, &pays, fees);
            let mut what = format!(
                "branch from {fork_height}, block {} of {}",
                i + 1,
                depth + 1
            );
            if self.rng.chance(10) {
                b.txs[0].outputs[0].value =
                    Amount::from_units(b.txs[0].outputs[0].value.units() + 1);
                finalize(&mut b);
                b.header.nonce = 0;
                mine(&mut b);
                what.push_str(", coinbase claims 1 unit too much");
            }
            parent = b.header.hash();
            if !self.submit(&b.encode(), NOW, &format!("step {n}: {what}")) {
                return; // refused: the branch ends here (its children would have an invalid ancestor)
            }
        }
    }

    /// The block on the tip with one random mutation.
    fn mutated(&mut self, n: usize) {
        let tip = self.cs.tip().hash;
        let height = self.cs.height() + 1;
        let (mut pays, fees) = self.payments(height);
        let mut b = self.build_on(&tip, &pays, fees);
        let mut now = NOW;
        let kind = self.rng.below(27);
        let what: String;
        // Edits that change transactions recompute the roots and mine again unless they say not to.
        let mut refinalize = true;
        match kind {
            0 => {
                b.txs[0].outputs[0].value =
                    Amount::from_units(b.txs[0].outputs[0].value.units() + 1);
                what = "coinbase claims 1 unit too much".into();
            }
            1 => {
                b.txs[0].lock_time += 1 + self.rng.below(3);
                what = "coinbase commits to the wrong height".into();
            }
            2 => {
                b.txs[0].outputs[0].value = Amount::from_units(self.rng.below(1_000));
                what = "coinbase claims less than allowed".into();
            }
            3 => {
                b.txs[0].inputs[0].witness = Witness(vec![vec![7; self.rng.below(120) as usize]]);
                what = "coinbase witness of random length".into();
            }
            4 => {
                let tx = b.txs[0].clone();
                b.txs.push(tx);
                what = "a second coinbase".into();
            }
            5 => {
                b.header.time = self.cs.median_time_past(&tip);
                refinalize = false;
                what = "time equal to the median time past".into();
            }
            6 => {
                now = b.header.time - 7_200 - self.rng.below(2);
                refinalize = false;
                what = "time at the future limit of the clock".into();
            }
            7 => {
                // Not mined again: a harder target could take forever, and bits that are not
                // the expected ones are refused whatever the hash.
                b.header.bits =
                    self.rng
                        .pick(&[0x207F_FFFE, 0x2100_FFFF, 0x1D00_FFFF, 0x2080_0000]);
                let what = format!("bits {:#x}", b.header.bits);
                self.submit(&b.encode(), now, &format!("step {n}: {what}"));
                return;
            }
            8 => {
                b.header.version = self.rng.pick(&[0, 2, u32::MAX]);
                refinalize = false;
                what = format!("header version {}", b.header.version);
            }
            9 => {
                b.txs[0].inputs[0].witness = Witness(vec![b"other".to_vec()]);
                b.header.witness_root = Hash256::ZERO;
                b.header.merkle_root = b.compute_merkle_root().unwrap();
                b.header.nonce = 0;
                mine(&mut b);
                self.submit(
                    &b.encode(),
                    now,
                    &format!("step {n}: witness root of zeros"),
                );
                return;
            }
            10 => {
                b.header.merkle_root = Hash256::from_bytes([self.rng.below(256) as u8; 32]);
                b.header.nonce = 0;
                mine(&mut b);
                self.submit(&b.encode(), now, &format!("step {n}: wrong merkle root"));
                return;
            }
            25 => {
                // Raw byte damage after the header: a flip, a cut or a trailing byte.
                let mut bytes = b.encode();
                let how = self.rng.below(3);
                let i = 120 + self.rng.below((bytes.len() - 120) as u64) as usize;
                match how {
                    0 => bytes[i] ^= 1 << self.rng.below(8),
                    1 => bytes.truncate(i),
                    _ => bytes.push(0),
                }
                // A flip that still decodes is mined again, so it reaches the deeper rules.
                if let Ok(mut d) = ltr_primitives::decode::<Block>(&bytes) {
                    d.header.nonce = 0;
                    mine(&mut d);
                    bytes = d.encode();
                }
                let what = ["one bit flipped", "cut short", "a trailing byte"][how as usize];
                self.submit(&bytes, now, &format!("step {n}: {what} at byte {i}"));
                return;
            }
            _ if pays.is_empty() => {
                what = "no payments to mutate; a coinbase-only block".into();
            }
            11 => {
                let p = &mut pays[0];
                p.tx.outputs[0].value =
                    Amount::from_units(p.tx.outputs[0].value.units() + 1 + fees);
                let (tx, coins) = (p.tx.clone(), p.coins.clone());
                let mut tx = tx;
                self.sign(&mut tx, &coins);
                b.txs[1] = tx;
                what = "a payment spends more than its inputs".into();
            }
            12 => {
                let mut tx = pays[0].tx.clone();
                tx.outputs = vec![key(2).out(1)];
                self.sign(&mut tx, &pays[0].coins.clone());
                b.txs.push(tx);
                what = "two transactions spend the same coin".into();
            }
            13 => {
                b.txs[1].inputs[0].prevout = OutPoint::new(
                    Txid(Hash256::from_bytes([self.rng.below(256) as u8; 32])),
                    0,
                );
                what = "a payment spends a coin that does not exist".into();
            }
            14 => {
                let young: Vec<Coin> = self
                    .coins
                    .iter()
                    .filter(|c| !mature(c, height))
                    .cloned()
                    .collect();
                if young.is_empty() {
                    what = "no immature coin; valid block".into();
                } else {
                    let c = self.rng.pick(&young);
                    let mut tx = pays[0].tx.clone();
                    tx.inputs[0].prevout = c.op;
                    let mut coins = pays[0].coins.clone();
                    coins[0] = c;
                    self.sign(&mut tx, &coins);
                    b.txs[1] = tx;
                    what = "a payment spends an immature coinbase".into();
                }
            }
            15 => {
                if self.spent.is_empty() {
                    what = "no spent coin; valid block".into();
                } else {
                    let c = self.rng.pick(&self.spent.clone());
                    b.txs[1].inputs[0].prevout = c.op;
                    what = "a payment spends a coin already spent".into();
                }
            }
            16 => {
                b.txs[1].inputs[0].witness = Witness::default();
                what = "a payment with an empty witness".into();
            }
            17 => {
                let w = &mut b.txs[1].inputs[0].witness.0;
                if w.len() == 2 {
                    w[0] = key(5).pk.as_bytes().to_vec();
                    what = "a payment signed under another key".into();
                } else {
                    w.push(vec![1]);
                    what = "an anyone-can-spend input with a witness item".into();
                }
            }
            18 => {
                let w = &mut b.txs[1].inputs[0].witness.0;
                if let Some(sig) = w.get_mut(1) {
                    let i = self.rng.below(sig.len() as u64) as usize;
                    sig[i] ^= 1 << self.rng.below(8);
                    what = "a payment's signature with one bit flipped".into();
                } else {
                    what = "anyone-can-spend input unchanged; valid block".into();
                }
            }
            19 => {
                let tx = b.txs[1].clone();
                b.txs.push(tx);
                what = "a payment included twice".into();
            }
            20 => {
                if b.txs.len() >= 3 {
                    b.txs.swap(1, 2);
                    what = "payments in another order".into();
                } else {
                    what = "one payment; valid block".into();
                }
            }
            21 => {
                let mut tx = pays[0].tx.clone();
                tx.lock_time = u64::from(height) + self.rng.below(3);
                tx.inputs[0].sequence = self.rng.pick(&[0, SEQUENCE_FINAL - 1, SEQUENCE_FINAL]);
                self.sign(&mut tx, &pays[0].coins.clone());
                b.txs[1] = tx;
                what = "a payment locked until about this height".into();
            }
            22 => {
                let mut tx = pays[0].tx.clone();
                tx.outputs[0].lock = OutputLock {
                    version: self.rng.pick(&[0, 1, 2]),
                    program: vec![1; self.rng.pick(&[0, 31, 32, 33, 81])],
                };
                self.sign(&mut tx, &pays[0].coins.clone());
                b.txs[1] = tx;
                what = format!(
                    "an output with lock version {} and a {}-byte program",
                    b.txs[1].outputs[0].lock.version,
                    b.txs[1].outputs[0].lock.program.len()
                );
            }
            23 => {
                let mut tx = pays[0].tx.clone();
                tx.version = self.rng.pick(&[0, 1, 3, u32::MAX]);
                self.sign(&mut tx, &pays[0].coins.clone());
                b.txs[1] = tx;
                what = format!("a payment of transaction version {}", b.txs[1].version);
            }
            24 => {
                let mut tx = pays[0].tx.clone();
                tx.outputs.clear();
                self.sign(&mut tx, &pays[0].coins.clone());
                b.txs[1] = tx;
                what = "a payment with no outputs".into();
            }
            26 => {
                // [PT-LEAF]: a policy-tree output is spent only with a leaf; the walk has none,
                // and an empty witness is no leaf.
                if self.trees.is_empty() {
                    what = "no policy-tree output; valid block".into();
                } else {
                    let c = self.rng.pick(&self.trees.clone());
                    let fee = self.rng.below(2_000).min(c.out.value.units());
                    let mut tx = Transaction {
                        version: 2,
                        inputs: vec![TxIn {
                            prevout: c.op,
                            sequence: SEQUENCE_FINAL,
                            witness: Witness::default(),
                        }],
                        outputs: vec![key(1).out(c.out.value.units() - fee)],
                        lock_time: 0,
                    };
                    self.sign(&mut tx, std::slice::from_ref(&c));
                    // The only payment of the block: the coinbase claims exactly its fee, so the one
                    // thing wrong with the block is the witness.
                    let claimed = b.txs[0].outputs[0].value.units() - fees + fee;
                    b.txs[0].outputs[0].value = Amount::from_units(claimed);
                    b.txs.truncate(1);
                    b.txs.push(tx);
                    what = "a payment spends a policy-tree output with an empty witness".into();
                }
            }
            _ => unreachable!("kind < 27"),
        }
        if refinalize {
            finalize(&mut b);
        }
        b.header.nonce = 0;
        mine(&mut b);
        self.submit(&b.encode(), now, &format!("step {n}: {what}"));
    }
}

fn main() {
    // The file says its proof of work is the stand-in: make sure it is.
    assert_eq!(
        ltr_consensus::testkit::use_sha256d_pow(),
        ltr_consensus::testkit::Sha256dPow.name()
    );
    let args: Vec<String> = std::env::args().collect();
    let seed: u64 = args
        .get(1)
        .map_or(1, |s| s.parse().expect("SEED is a number"));
    let steps: usize = args
        .get(2)
        .map_or(400, |s| s.parse().expect("STEPS is a number"));
    let mut w = Walk::new(seed);
    while w.steps.len() < steps {
        w.step();
    }
    eprintln!(
        "diff_vectors seed {seed}: {} steps, height {}; outcomes {:?}",
        w.steps.len(),
        w.cs.height(),
        w.outcomes
    );
    let doc = json!({
        "_comment": format!("A random walk from scripts diff_vectors, seed {seed}: the verdicts are the Rust chainstate's."),
        "network": "regtest",
        "pow": "sha256d-stand-in",
        "genesis": w.p.genesis_hash.to_string(),
        "scenarios": [{ "name": format!("walk {seed}"), "steps": w.steps }],
        "addresses": [],
    });
    println!("{}", serde_json::to_string(&doc).unwrap());
}
