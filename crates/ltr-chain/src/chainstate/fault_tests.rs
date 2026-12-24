//! What is in memory and on disk after a storage call fails, at every such call of an operation.
//!
//! [CHAIN-7]: the stored UTXO set and the stored best block always describe the same chain, and so
//! do the ones in memory, whichever call failed and whatever the node does next: try again, write
//! its state and stop, or stop at once.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use ltr_consensus::params::AssumeUtxo;
use ltr_consensus::testkit::{TestKey, build_block, finalize, mine, sign_p2pqh, spend};
use ltr_primitives::{Network, Transaction};

use super::fault::{self, MODES, Mode};
use super::*;

const NOW: u64 = 4_000_000_000;

/// Regtest whose coinbases can be spent by the next block.
fn p() -> &'static Params {
    static P: std::sync::OnceLock<Params> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        let mut p = ltr_consensus::params(Network::Regtest).clone();
        p.coinbase_maturity = 1;
        p
    })
}

/// A block on `parent` that spends the parent's coinbase (none on genesis) into two outputs, one
/// of them spent again in the block. `extra` is claimed on top of what the coinbase may pay.
fn child(parent: &Block, height: u32, miner: &TestKey, extra: u64) -> Block {
    let mut txs: Vec<Transaction> = Vec::new();
    if height > 1 {
        let coinbase = &parent.txs[0];
        let owner = [1, 2, 3]
            .map(TestKey::new)
            .into_iter()
            .find(|k| k.lock() == coinbase.outputs[0].lock)
            .expect("a test key");
        let value = coinbase.outputs[0].value.units();
        let mut a = spend(
            &[OutPoint::new(coinbase.txid(), 0)],
            vec![miner.out(value / 2), miner.out(value / 4)],
        );
        sign_p2pqh(
            &mut a,
            0,
            &owner,
            &[coinbase.outputs[0].clone()],
            p().genesis_hash,
        );
        let mut b = spend(&[OutPoint::new(a.txid(), 1)], vec![miner.out(value / 8)]);
        sign_p2pqh(&mut b, 0, miner, &[a.outputs[1].clone()], p().genesis_hash);
        txs = vec![a, b];
    }
    let time = parent.header.time + 1;
    let mut block = build_block(
        p(),
        &parent.header,
        height,
        time,
        &miner.lock(),
        Amount::ZERO,
        txs,
    );
    if extra > 0 {
        let out = &mut block.txs[0].outputs[0];
        out.value = Amount::from_units(out.value.units() + 1_000 * ltr_primitives::COIN + extra);
        finalize(&mut block);
        mine(&mut block);
    }
    block
}

/// `n` blocks on `parent` at `height`; the `bad`-th (from 1) pays its miner too much.
fn branch(parent: &Block, height: u32, n: u32, key: u8, bad: u32) -> Vec<Block> {
    let miner = TestKey::new(key);
    let mut out: Vec<Block> = Vec::new();
    for i in 1..=n {
        let next = child(
            out.last().unwrap_or(parent),
            height + i,
            &miner,
            u64::from(i == bad),
        );
        out.push(next);
    }
    out
}

type Set = BTreeMap<Vec<u8>, Vec<u8>>;

fn encoded(op: &OutPoint, coin: &Coin) -> (Vec<u8>, Vec<u8>) {
    (op.encode(), coin.encode())
}

/// The UTXO set after `chain` (genesis left out), computed from the blocks alone.
fn model(chain: &[&Block]) -> Set {
    let mut set = Set::new();
    for (i, b) in chain.iter().enumerate() {
        for tx in &b.txs {
            if !tx.is_coinbase() {
                for input in &tx.inputs {
                    set.remove(&input.prevout.encode()).expect("spent a coin");
                }
            }
            for (vout, out) in tx.outputs.iter().enumerate() {
                let (k, v) = encoded(
                    &OutPoint::new(tx.txid(), u32::try_from(vout).expect("vout")),
                    &Coin {
                        output: out.clone(),
                        height: u32::try_from(i + 1).expect("height"),
                        is_coinbase: tx.is_coinbase(),
                    },
                );
                set.insert(k, v);
            }
        }
    }
    set
}

/// Every block a scenario uses, and what it does with a UTXO snapshot.
struct World {
    blocks: HashMap<BlockHash, Block>,
    /// It loads one, or validates one ([CHAIN-6]).
    snapshot: bool,
    /// The snapshot's coins are not those of its base.
    wrong: bool,
}

impl World {
    fn new(branches: &[&[Block]]) -> Self {
        Self {
            blocks: branches
                .iter()
                .flat_map(|b| b.iter())
                .map(|b| (b.hash(), b.clone()))
                .collect(),
            snapshot: false,
            wrong: false,
        }
    }

    /// The UTXO set of the chain that ends at `tip`.
    fn set_at(&self, tip: &BlockHash) -> Set {
        let mut chain = Vec::new();
        let mut at = *tip;
        while at != p().genesis_hash {
            let b = &self.blocks[&at];
            chain.push(b);
            at = b.header.prev_hash;
        }
        chain.reverse();
        model(&chain)
    }

    /// The stored coins of each UTXO set are those of the block the set's marker names, and with
    /// the changes in memory those of the tip in memory.
    fn check(&self, cs: &Chainstate, what: &str) {
        let sets = match &cs.background {
            None => vec![(Coins::Validated, META_BEST_BLOCK, cs.tip().hash, &cs.dirty)],
            Some(bg) => vec![
                (
                    Coins::Snapshot,
                    META_SNAPSHOT_BEST_BLOCK,
                    cs.tip().hash,
                    &cs.dirty,
                ),
                (Coins::Validated, META_BEST_BLOCK, bg.tip, bg.unwritten()),
            ],
        };
        for (set, marker, tip, dirty) in sets {
            if set == Coins::Snapshot && self.wrong {
                continue;
            }
            let stored_best = cs.db.meta(marker).expect("meta").expect("marker");
            let stored_best =
                BlockHash(ltr_crypto::Hash256::from_slice(&stored_best).expect("a hash"));
            let mut coins: Set = cs
                .db
                .all_coins_in(set)
                .expect("coins")
                .into_iter()
                .collect();
            assert!(
                coins == self.set_at(&stored_best),
                "{what}: the stored {set:?} set is not that of its best block {stored_best}"
            );
            for (op, coin) in dirty {
                match coin {
                    Some(c) => {
                        let (k, v) = encoded(op, c);
                        coins.insert(k, v);
                    }
                    None => {
                        coins.remove(&op.encode());
                    }
                }
            }
            assert!(
                coins == self.set_at(&tip),
                "{what}: the {set:?} set in memory is not that of the tip {tip}"
            );
        }
        for (h, hash) in cs.active.iter().enumerate() {
            assert_eq!(
                cs.index[hash].height as usize, h,
                "{what}: the active chain"
            );
        }
    }
}

/// The block index in memory is the one on disk.
fn index_is_stored(cs: &Chainstate, what: &str) {
    let disk: HashMap<Vec<u8>, Vec<u8>> = cs.db.load_index().expect("index").into_iter().collect();
    assert_eq!(disk.len(), cs.index.len(), "{what}: index entries");
    for e in cs.index.values() {
        assert_eq!(
            disk.get(e.hash.as_bytes().as_slice()),
            Some(&e.encode()),
            "{what}: the stored entry of block {} at height {}",
            e.hash,
            e.height
        );
    }
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("mkdir");
    for item in fs::read_dir(from).expect("read_dir") {
        let item = item.expect("entry");
        let dest = to.join(item.file_name());
        if item.file_type().expect("type").is_dir() {
            copy_dir(&item.path(), &dest);
        } else {
            fs::copy(item.path(), dest).expect("copy");
        }
    }
}

type Operation<'a> = &'a dyn Fn(&mut Chainstate) -> Result<()>;

/// What the node does after the failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    /// The same operation again.
    Retry,
    /// Writes its state and stops.
    FlushAndStop,
    /// Stops at once.
    Stop,
}

/// Run `op` on a copy of `base` with each of its storage calls failing in turn, in every way it
/// can; each time the state must be consistent at once and after everything the node can do next,
/// and end where `op` ends without a failure.
fn every_failure(name: &str, base: &Path, config: &ChainConfig, world: &World, op: Operation<'_>) {
    let open = |dir: &Path| Chainstate::open(dir, p(), config.clone());
    let run = |dir: &Path| {
        let mut cs = open(dir).expect("open");
        op(&mut cs).expect("no failure");
        cs.flush().expect("flush");
        world.check(&cs, name);
        index_is_stored(&cs, name);
        cs.tip().hash
    };
    let clean = tempfile::tempdir().expect("tmp");
    copy_dir(base, clean.path());
    let end = run(clean.path());

    let mut failures = 0;
    for mode in MODES {
        for n in 1.. {
            let mut fired = false;
            // Loading, validating or rejecting a snapshot changes which UTXO set is in use. If
            // that was committed and reported as failed, what is in memory is the set before it:
            // nothing more is written (redb takes no write after a failed one, a test of
            // `ltr-storage`), and the next start uses the new one.
            let switched = world.snapshot && mode == Mode::AfterCommit;
            let next: &[Then] = if switched {
                &[Then::Stop]
            } else {
                &[Then::Retry, Then::FlushAndStop, Then::Stop]
            };
            for &then in next {
                let what = format!("{name}, {mode:?} at call {n}, then {then:?}");
                let dir = tempfile::tempdir().expect("tmp");
                copy_dir(base, dir.path());
                let mut cs = open(dir.path()).expect("open");
                fault::arm(mode, n);
                let result = op(&mut cs);
                fired = !fault::disarm();
                if !fired {
                    break;
                }
                failures += 1;
                // Once a snapshot is rejected, that is what the caller hears.
                assert!(result.is_err() || world.wrong, "{what}: it is reported");
                if !switched {
                    world.check(&cs, &what);
                }
                if mode != Mode::AfterCommit {
                    index_is_stored(&cs, &what);
                }
                match then {
                    Then::Retry => {
                        op(&mut cs).unwrap_or_else(|e| panic!("{what}: {e}"));
                        assert_eq!(cs.tip().hash, end, "{what}: the tip after a retry");
                        cs.flush().expect("flush");
                        world.check(&cs, &what);
                        index_is_stored(&cs, &what);
                    }
                    Then::FlushAndStop => {
                        cs.flush().expect("flush");
                        world.check(&cs, &what);
                    }
                    Then::Stop => {}
                }
                drop(cs);
                let mut cs = open(dir.path()).unwrap_or_else(|e| panic!("{what}: reopen: {e}"));
                world.check(&cs, &format!("{what}, reopened"));
                op(&mut cs).unwrap_or_else(|e| panic!("{what}, reopened: {e}"));
                cs.flush().expect("flush");
                world.check(&cs, &format!("{what}, reopened and done"));
                assert_eq!(cs.tip().hash, end, "{what}: the tip in the end");
            }
            if !fired {
                break;
            }
        }
    }
    assert!(failures > 0, "{name}: no call failed");
}

fn config(flush_every_blocks: u32) -> ChainConfig {
    ChainConfig {
        flush_every_blocks,
        ..ChainConfig::default()
    }
}

/// A data directory whose chain has taken `blocks` in order.
fn prepared(config: &ChainConfig, blocks: &[Block]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = Chainstate::open(dir.path(), p(), config.clone()).expect("open");
    for b in blocks {
        cs.process_block(b, NOW).expect("accept");
    }
    cs.flush().expect("flush");
    dir
}

#[test]
fn a_failure_while_the_chain_grows_keeps_the_set_whole() {
    // covers: [CHAIN-7]
    let a = branch(&p().genesis, 0, 6, 1, 0);
    let world = World::new(&[&a]);
    // Flushed after each block, and only at the end.
    for every in [1, 1_000] {
        let config = config(every);
        let base = prepared(&config, &a[..3]);
        every_failure("growing", base.path(), &config, &world, &|cs| {
            for b in &a[3..] {
                cs.process_block(b, NOW)?;
            }
            cs.flush()
        });
    }
}

#[test]
fn a_failure_in_the_middle_of_a_reorganisation_keeps_the_set_whole() {
    // covers: [CHAIN-7] [CHAIN-1]
    let a = branch(&p().genesis, 0, 5, 1, 0);
    let b = branch(&a[1], 2, 4, 2, 0);
    let world = World::new(&[&a, &b]);
    for every in [1, 1_000] {
        let config = config(every);
        let mut blocks = a.clone();
        blocks.extend_from_slice(&b[..3]);
        let base = prepared(&config, &blocks);
        // Three blocks leave the chain and four join it.
        every_failure("reorganising", base.path(), &config, &world, &|cs| {
            cs.process_block(&b[3], NOW).map(|_| ())
        });
    }
}

#[test]
fn a_failure_while_a_chain_proves_invalid_keeps_the_set_whole() {
    // covers: [CHAIN-7] [CHAIN-1]
    let a = branch(&p().genesis, 0, 4, 1, 0);
    // The third block of the heavier branch is invalid, with two blocks after it.
    let b = branch(&a[1], 2, 5, 2, 3);
    let world = World::new(&[&a, &b]);
    let config = config(1);
    let mut blocks = a.clone();
    blocks.extend_from_slice(&b[..2]);
    let base = prepared(&config, &blocks);
    every_failure("refusing", base.path(), &config, &world, &|cs| {
        // The branch's last blocks first, so that its third connects with descendants waiting.
        cs.process_headers(&[b[2].header, b[3].header, b[4].header], NOW)
            .or_else(known_bad)?;
        for i in [3, 4, 2] {
            cs.process_block(&b[i], NOW)
                .map(|_| ())
                .or_else(|e| known_bad(e).map(|_| ()))?;
        }
        assert_eq!(cs.tip().hash, a[3].hash());
        assert!(cs.index[&b[2].hash()].is_failed());
        assert!(cs.index[&b[4].hash()].is_failed());
        Ok(())
    });
}

/// The verdict on an invalid chain is not a failure of the operation.
fn known_bad(e: ChainError) -> Result<HeadersOutcome> {
    match e {
        ChainError::Invalid(_) | ChainError::KnownInvalid(_) | ChainError::InvalidAncestor(_) => {
            Ok(HeadersOutcome::default())
        }
        e => Err(e),
    }
}

#[test]
fn a_failure_while_the_operator_changes_the_chain_keeps_the_set_whole() {
    // covers: [CHAIN-7]
    let a = branch(&p().genesis, 0, 6, 1, 0);
    let b = branch(&a[1], 2, 2, 2, 0);
    let world = World::new(&[&a, &b]);
    for every in [1, 1_000] {
        let config = config(every);
        let mut blocks = a.clone();
        blocks.extend_from_slice(&b);
        let base = prepared(&config, &blocks);
        let bad = a[2].hash();
        every_failure("invalidating", base.path(), &config, &world, &|cs| {
            cs.invalidate_block(bad)?;
            cs.flush()
        });
        let invalidated = tempfile::tempdir().expect("tmp");
        copy_dir(base.path(), invalidated.path());
        let mut cs = Chainstate::open(invalidated.path(), p(), config.clone()).expect("open");
        cs.invalidate_block(bad).expect("invalidate");
        assert_eq!(cs.tip().hash, b[1].hash());
        cs.flush().expect("flush");
        drop(cs);
        every_failure(
            "reconsidering",
            invalidated.path(),
            &config,
            &world,
            &|cs| {
                cs.reconsider_block(bad)?;
                cs.flush()
            },
        );
    }
}

#[test]
fn a_failure_while_pruning_keeps_the_set_whole() {
    // covers: [CHAIN-7] [CHAIN-5]
    let a = branch(&p().genesis, 0, 14, 1, 0);
    let world = World::new(&[&a]);
    let config = ChainConfig {
        max_file_size: 20_000,
        prune_target: 100_000,
        prune_keep: 3,
        ..config(1)
    };
    let base = prepared(
        &ChainConfig {
            prune_target: 0,
            ..config.clone()
        },
        &a[..12],
    );
    every_failure("pruning", base.path(), &config, &world, &|cs| {
        for b in &a[12..] {
            cs.process_block(b, NOW)?;
            let _ = cs.take_events();
        }
        cs.flush()?;
        assert!(cs.has_pruned());
        Ok(())
    });
}

/// A snapshot of the chain at height 4 of `a`, and its entry in the trusted table.
fn snapshot(dir: &Path, a: &[Block]) -> (PathBuf, AssumeUtxo) {
    let config = config(1);
    let source = prepared(&config, &a[..4]);
    let mut cs = Chainstate::open(source.path(), p(), config).expect("open");
    let file = dir.join("utxo.dat");
    let info = cs.dump_utxo_set(&file).expect("dump");
    let entry = AssumeUtxo {
        height: info.height,
        block_hash: info.base,
        utxo_hash: info.utxo_hash,
        coin_count: info.coin_count,
    };
    (file, entry)
}

fn plain(e: crate::snapshot::SnapshotError) -> ChainError {
    match e {
        crate::snapshot::SnapshotError::Chain(e) => e,
        e => panic!("{e}"),
    }
}

/// Load the snapshot unless it was, take the chain's blocks, and validate up to the base.
fn snapshot_sync(cs: &mut Chainstate, file: &Path, a: &[Block]) -> Result<()> {
    if cs.snapshot_base().is_none() && cs.height() == 0 {
        cs.load_snapshot(file).map_err(plain)?;
    }
    for b in a.iter().rev() {
        cs.process_block(b, NOW)?;
    }
    while !matches!(cs.background_step(2)?, BackgroundOutcome::Idle) {}
    cs.flush()
}

#[test]
fn a_failure_while_a_snapshot_is_loaded_and_validated_keeps_the_set_whole() {
    // covers: [CHAIN-7] [CHAIN-6]
    let a = branch(&p().genesis, 0, 6, 1, 0);
    let mut world = World::new(&[&a]);
    world.snapshot = true;
    let files = tempfile::tempdir().expect("tmp");
    let (file, entry) = snapshot(files.path(), &a);
    for every in [1, 1_000] {
        let config = ChainConfig {
            assume_utxo: Some(vec![entry]),
            ..config(every)
        };
        let base = prepared(&config, &[]);
        let mut cs = Chainstate::open(base.path(), p(), config.clone()).expect("open");
        let headers: Vec<_> = a.iter().map(|b| b.header).collect();
        cs.process_headers(&headers, NOW).expect("headers");
        drop(cs);
        every_failure("a snapshot", base.path(), &config, &world, &|cs| {
            snapshot_sync(cs, &file, &a)
        });
    }
}

#[test]
fn a_failure_while_a_snapshot_is_rejected_keeps_the_set_whole() {
    // covers: [CHAIN-7] [CHAIN-6]
    let a = branch(&p().genesis, 0, 6, 1, 0);
    let mut world = World::new(&[&a]);
    world.snapshot = true;
    world.wrong = true;
    let files = tempfile::tempdir().expect("tmp");
    let (file, mut entry) = snapshot(files.path(), &a);
    // The table trusts another set: one coin that no block here spends is worth one unit more.
    // Every record is an outpoint (36 bytes) and a coin with a 32-byte lock (47 bytes).
    let mut bytes = fs::read(&file).expect("read");
    let trailer = bytes.len() - 32;
    let coin = bytes[crate::snapshot::HEADER_LEN..trailer]
        .chunks(36 + 47)
        .position(|r| r[36 + 4] == 0)
        .expect("a coin of no coinbase");
    bytes[crate::snapshot::HEADER_LEN + coin * (36 + 47) + 36 + 5] ^= 1;
    entry.utxo_hash = ltr_crypto::sha256(&bytes[crate::snapshot::HEADER_LEN..trailer]);
    bytes[trailer..].copy_from_slice(entry.utxo_hash.as_bytes());
    fs::write(&file, bytes).expect("write");
    for every in [1, 1_000] {
        let config = ChainConfig {
            assume_utxo: Some(vec![entry]),
            ..config(every)
        };
        let base = prepared(&config, &[]);
        let mut cs = Chainstate::open(base.path(), p(), config.clone()).expect("open");
        let headers: Vec<_> = a.iter().map(|b| b.header).collect();
        cs.process_headers(&headers, NOW).expect("headers");
        cs.load_snapshot(&file).expect("matches the table");
        for b in a.iter().rev() {
            cs.process_block(b, NOW).expect("accept");
        }
        cs.flush().expect("flush");
        drop(cs);
        every_failure("a rejection", base.path(), &config, &world, &|cs| {
            while !matches!(cs.background_step(2)?, BackgroundOutcome::Idle) {}
            cs.activate_best_chain()?;
            assert!(matches!(
                cs.load_snapshot(&file),
                Err(crate::snapshot::SnapshotError::Rejected(_))
            ));
            cs.flush()
        });
    }
}

#[test]
fn a_set_without_the_changes_of_a_recent_block_is_found_at_start() {
    // covers: [CHAIN-7]
    let a = branch(&p().genesis, 0, 14, 1, 0);
    let world = World::new(&[&a]);
    let config = config(1);
    // Blocks connected after the one whose changes were lost.
    for later in [0, 1, STARTUP_CHECK_BLOCKS - 1, STARTUP_CHECK_BLOCKS] {
        let lost = a.len() - 1 - later;
        let dir = prepared(&config, &a[..lost]);
        let mut cs = Chainstate::open(dir.path(), p(), config.clone()).expect("open");
        cs.config.flush_every_blocks = u32::MAX;
        cs.process_block(&a[lost], NOW).expect("accept");
        // The outputs the block after it needs are there; the rest is dropped, and the best-block
        // marker written.
        let kept = a[lost].txs[0].txid();
        cs.dirty.retain(|op, _| op.txid == kept);
        cs.flush().expect("flush");
        for b in &a[lost + 1..] {
            cs.process_block(b, NOW).expect("accept");
        }
        cs.flush().expect("flush");
        drop(cs);
        let opened = Chainstate::open(dir.path(), p(), config.clone());
        if later < STARTUP_CHECK_BLOCKS {
            let e = opened.err().expect("found").to_string();
            assert!(e.contains("the UTXO set does not match"), "{e}");
            assert!(e.contains(REINDEX_NEEDED), "{e}");
        } else {
            // Too far down for the start; the whole set's hash tells it from another node's.
            let mut cs = opened.expect("not looked for");
            let clean = prepared(&config, &a);
            let mut other = Chainstate::open(clean.path(), p(), config.clone()).expect("open");
            let (this, other) = (cs.utxo_set_info(), other.utxo_set_info());
            let (this, other) = (this.expect("info"), other.expect("info"));
            assert_eq!(this.best_block, other.best_block);
            assert_ne!(this.hash, other.hash);
        }
        // A reindex builds the right set from the block files.
        reindex(dir.path(), p(), config.clone(), NOW, &mut |_| Ok(())).expect("reindex");
        let cs = Chainstate::open(dir.path(), p(), config.clone()).expect("open");
        assert_eq!(cs.tip().hash, a[a.len() - 1].hash());
        world.check(&cs, "after a reindex");
    }
}

/// Reopen a copy of `dir` after `change` was made to its database.
fn reopened(dir: &Path, config: &ChainConfig, change: impl FnOnce(&ChainDb)) -> Result<Chainstate> {
    let copy = tempfile::tempdir().expect("tmp");
    copy_dir(dir, copy.path());
    let db = ChainDb::open(&copy.path().join("chain.redb")).expect("open");
    change(&db);
    drop(db);
    Chainstate::open(copy.path(), p(), config.clone())
}

fn refused(result: Result<Chainstate>, what: &str) {
    let e = result
        .err()
        .unwrap_or_else(|| panic!("{what}: not found"))
        .to_string();
    assert!(e.contains("the UTXO set does not match"), "{what}: {e}");
    assert!(e.contains(REINDEX_NEEDED), "{what}: {e}");
}

/// What the start-up check must see in the set `set`, whose best block is `chain`'s last.
fn differences_are_found(dir: &Path, config: &ChainConfig, set: Coins, chain: &[Block]) {
    let n = chain.len();
    let best = chain[n - 1].hash();
    let with = |op: OutPoint, coin: Option<Coin>| {
        let change = (outpoint_key(&op), coin.map(|c| c.encode()));
        move |db: &ChainDb| {
            db.write_coins_in(set, &[change], best.as_bytes())
                .expect("write");
        }
    };
    reopened(dir, config, |_| ()).expect("unchanged");
    for back in 0..STARTUP_CHECK_BLOCKS.min(n - 1) {
        let height = u32::try_from(n - back).expect("height");
        let block = &chain[n - 1 - back];
        let what = |s: &str| format!("{set:?}, height {height}: {s}");
        let a = &block.txs[1];
        // An output nobody spent is not there, or not as it was created.
        let op = OutPoint::new(a.txid(), 0);
        refused(reopened(dir, config, with(op, None)), &what("missing"));
        for (value, at, is_coinbase) in [
            (1, height, false),
            (0, height + 1, false),
            (0, height, true),
        ] {
            let mut output = a.outputs[0].clone();
            output.value = Amount::from_units(output.value.units() + value);
            let coin = Coin {
                output,
                height: at,
                is_coinbase,
            };
            refused(
                reopened(dir, config, with(op, Some(coin))),
                &what("changed"),
            );
        }
        // One that the block itself spent again is.
        let op = OutPoint::new(a.txid(), 1);
        let coin = Coin {
            output: a.outputs[1].clone(),
            height,
            is_coinbase: false,
        };
        refused(
            reopened(dir, config, with(op, Some(coin))),
            &what("spent in its block"),
        );
        // One of the block before that the block spent is.
        let before = &chain[n - 2 - back].txs[0];
        let coin = Coin {
            output: before.outputs[0].clone(),
            height: height - 1,
            is_coinbase: true,
        };
        refused(
            reopened(dir, config, with(a.inputs[0].prevout, Some(coin))),
            &what("spent from the block before"),
        );
    }
}

#[test]
fn every_kind_of_difference_in_the_newest_blocks_is_found_at_start() {
    // covers: [CHAIN-7]
    let a = branch(&p().genesis, 0, 9, 1, 0);
    let config = config(1);
    let dir = prepared(&config, &a);
    differences_are_found(dir.path(), &config, Coins::Validated, &a);
    // A set that is one block ahead of its best block.
    let below = a[7].hash();
    refused(
        reopened(dir.path(), &config, |db| {
            db.write_coins_in(Coins::Validated, &[], below.as_bytes())
                .expect("write");
        }),
        "ahead",
    );
}

#[test]
fn both_sets_are_checked_at_start_while_a_snapshot_is_validated() {
    // covers: [CHAIN-7] [CHAIN-6]
    let a = branch(&p().genesis, 0, 7, 1, 0);
    let files = tempfile::tempdir().expect("tmp");
    let (file, entry) = snapshot(files.path(), &a);
    let config = ChainConfig {
        assume_utxo: Some(vec![entry]),
        ..config(1)
    };
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = Chainstate::open(dir.path(), p(), config.clone()).expect("open");
    let headers: Vec<_> = a.iter().map(|b| b.header).collect();
    cs.process_headers(&headers, NOW).expect("headers");
    cs.load_snapshot(&file).expect("load");
    for b in &a[4..] {
        cs.process_block(b, NOW).expect("accept");
    }
    for b in &a[..3] {
        cs.process_block(b, NOW).expect("accept");
    }
    while matches!(
        cs.background_step(1).expect("step"),
        BackgroundOutcome::Progress(_)
    ) {}
    cs.flush().expect("flush");
    assert_eq!(cs.snapshot().expect("loaded").validated_height, 3);
    drop(cs);
    let coin = |b: &Block, height| {
        let tx = &b.txs[1];
        (
            OutPoint::new(tx.txid(), 0),
            Coin {
                output: tx.outputs[0].clone(),
                height,
                is_coinbase: false,
            },
        )
    };
    reopened(dir.path(), &config, |_| ()).expect("unchanged");
    for (set, at, best) in [
        (Coins::Snapshot, 7_u32, 7),
        (Coins::Snapshot, 5, 7),
        (Coins::Validated, 3, 3),
        (Coins::Validated, 2, 3),
    ] {
        let (op, _) = coin(&a[at as usize - 1], at);
        let best = a[best - 1].hash();
        refused(
            reopened(dir.path(), &config, |db| {
                db.write_coins_in(set, &[(outpoint_key(&op), None)], best.as_bytes())
                    .expect("write");
            }),
            &format!("{set:?} at {at}"),
        );
    }
}

#[test]
fn an_invalidated_block_is_marked_on_disk_exactly_when_the_stored_chain_is_without_it() {
    // covers: [CHAIN-7]
    let a = branch(&p().genesis, 0, 6, 1, 0);
    let config = config(1);
    let base = prepared(&config, &a);
    let mut seen = [false; 2];
    for mode in MODES {
        for n in 1.. {
            let dir = tempfile::tempdir().expect("tmp");
            copy_dir(base.path(), dir.path());
            let mut cs = Chainstate::open(dir.path(), p(), config.clone()).expect("open");
            fault::arm(mode, n);
            let result = cs.invalidate_block(a[3].hash());
            if fault::disarm() {
                result.expect("no failure");
                break;
            }
            drop(cs);
            let db = ChainDb::open(&dir.path().join("chain.redb")).expect("open");
            let best = db.meta(META_BEST_BLOCK).expect("meta").expect("marker");
            let marked = db
                .load_index()
                .expect("index")
                .iter()
                .filter(|(_, v)| decode::<BlockEntry>(v).expect("entry").is_failed())
                .count();
            let left = best == a[2].hash().as_bytes();
            assert!(left || best == a[5].hash().as_bytes());
            assert_eq!(marked, if left { 3 } else { 0 }, "{mode:?} at call {n}");
            seen[usize::from(left)] = true;
        }
    }
    assert_eq!(seen, [true, true]);
}

#[test]
fn a_first_start_that_stopped_between_its_two_writes_begins_again() {
    // covers: [CHAIN-7]
    for mode in [Mode::DiskFull, Mode::AfterCommit] {
        for n in 1.. {
            let dir = tempfile::tempdir().expect("tmp");
            fault::arm(mode, n);
            let first = Chainstate::open(dir.path(), p(), config(1));
            if fault::disarm() {
                first.expect("no failure");
                break;
            }
            assert!(first.is_err(), "{mode:?} at call {n}");
            let cs = Chainstate::open(dir.path(), p(), config(1))
                .unwrap_or_else(|e| panic!("{mode:?} at call {n}: {e}"));
            assert_eq!(cs.height(), 0);
        }
    }
}
