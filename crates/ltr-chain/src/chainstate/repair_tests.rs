//! The chain work and the failure marks kept in the block index ([CHAIN-1]): right however blocks
//! arrive and whatever the operator does, and computed again at start.

use std::path::Path;

use ltr_consensus::testkit::{TestKey, build_block, finalize, mine};
use ltr_primitives::Network;

use super::*;

const NOW: u64 = 4_000_000_000;

fn p() -> &'static Params {
    ltr_consensus::params(Network::Regtest)
}

fn open(dir: &Path) -> Chainstate {
    Chainstate::open(dir, p(), ChainConfig::default()).expect("open")
}

/// `n` blocks on `parent` at `height`.
fn branch(parent: &Block, height: u32, n: u32, key: u8) -> Vec<Block> {
    let lock = TestKey::new(key).lock();
    let mut out: Vec<Block> = Vec::new();
    for h in height + 1..=height + n {
        let prev = out.last().unwrap_or(parent).header;
        out.push(build_block(
            p(),
            &prev,
            h,
            prev.time + 1,
            &lock,
            Amount::ZERO,
            vec![],
        ));
    }
    out
}

/// Every entry's work is the sum of its chain's blocks, in memory and on disk, and no entry
/// without a failure mark follows one with it.
fn index_is_right(cs: &Chainstate, what: &str) {
    let disk: HashMap<Vec<u8>, Vec<u8>> = cs.db.load_index().expect("index").into_iter().collect();
    for e in cs.index.values() {
        let own = block_work(target_from_compact(e.header.bits).expect("bits"));
        let (before, parent_failed) = if e.height == 0 {
            (U256::ZERO, false)
        } else {
            let parent = &cs.index[&e.header.prev_hash];
            (parent.chainwork, parent.is_failed())
        };
        let at = format!("{what}: block {} at height {}", e.hash, e.height);
        assert_eq!(e.chainwork, before + own, "{at}: work");
        assert_eq!(e.status & FAILED_CHILD != 0, parent_failed, "{at}: mark");
        assert_eq!(
            disk.get(e.hash.as_bytes().as_slice()),
            Some(&e.encode()),
            "{at}: stored"
        );
    }
}

/// Store `e` as it is.
fn put(cs: &Chainstate, e: &BlockEntry) {
    cs.db
        .put_index(&[(e.hash.as_bytes(), &e.encode())])
        .expect("put");
}

#[test]
fn headers_that_arrive_on_an_invalidated_chain_count_their_own_work() {
    // covers: [CHAIN-1]
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = open(dir.path());
    let a = branch(&p().genesis, 0, 6, 1);
    let b = branch(&a[0], 1, 4, 2);
    for x in a[..3].iter().chain(&b) {
        cs.process_block(x, NOW).expect("accept");
    }
    assert_eq!(cs.tip().hash, b[3].hash(), "height 5");
    cs.invalidate_block(a[1].hash()).expect("invalidate");
    // Blocks 4 and 5 arrive while the chain is marked invalid: one as a header, one as a block.
    assert!(cs.process_headers(&[a[3].header], NOW).is_err());
    assert!(cs.process_block(&a[4], NOW).is_err());
    index_is_right(&cs, "invalidated");
    cs.reconsider_block(a[1].hash()).expect("reconsider");
    index_is_right(&cs, "reconsidered");
    // The whole chain has more work than the other branch, and wins.
    for x in &a[3..] {
        cs.process_block(x, NOW).expect("accept");
    }
    assert_eq!(cs.tip().hash, a[5].hash());
    index_is_right(&cs, "synced");
    drop(cs);
    let cs = open(dir.path());
    assert_eq!(cs.tip().hash, a[5].hash());
    index_is_right(&cs, "reopened");
}

/// `block` with the time of its grandparent's grandparent: at most the median before it.
fn too_old(mut block: Block, time: u64) -> Block {
    block.header.time = time;
    finalize(&mut block);
    mine(&mut block);
    block
}

#[test]
fn a_header_that_breaks_a_rule_is_invalid_itself_whatever_its_parent_is() {
    // covers: [BLK-7] [P2P-4]
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = open(dir.path());
    let a = branch(&p().genesis, 0, 4, 1);
    for x in &a[..3] {
        cs.process_block(x, NOW).expect("accept");
    }
    let bad = too_old(a[3].clone(), p().genesis.header.time);
    let after = branch(&bad, 4, 1, 1);
    cs.invalidate_block(a[2].hash()).expect("invalidate");
    match cs.process_headers(&[bad.header], NOW) {
        Err(ChainError::Invalid(ConsensusError::TimeTooOld { .. })) => {}
        other => panic!("expected the header's own failure, got {other:?}"),
    }
    assert!(!cs.invalidated_by_operator(&bad.hash()));
    assert!(cs.process_headers(&[after[0].header], NOW).is_err());
    // The parent is valid again; the header, and what is built on it, is not.
    cs.reconsider_block(a[2].hash()).expect("reconsider");
    assert_eq!(cs.tip().hash, a[2].hash());
    assert!(cs.entry(&bad.hash()).expect("stored").is_failed());
    assert!(cs.entry(&after[0].hash()).expect("stored").is_failed());
    assert_eq!(cs.best_header().hash, a[2].hash());
    index_is_right(&cs, "reconsidered");
    // Nor when the operator reconsiders that header itself.
    cs.reconsider_block(bad.hash()).expect("reconsider");
    assert!(cs.entry(&bad.hash()).expect("stored").is_failed());
    index_is_right(&cs, "the header reconsidered");
}

#[test]
fn an_index_with_too_little_work_is_put_right_at_start() {
    // covers: [CHAIN-1]
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = open(dir.path());
    let a = branch(&p().genesis, 0, 6, 1);
    let b = branch(&a[0], 1, 4, 2);
    // B first: it wins at equal work.
    for x in a[..1].iter().chain(&b).chain(&a[1..]) {
        cs.process_block(x, NOW).expect("accept");
    }
    assert_eq!(cs.tip().hash, a[5].hash());
    cs.invalidate_block(a[4].hash()).expect("invalidate");
    assert_eq!(cs.tip().hash, b[3].hash());
    // Entries whose work is not their parent's plus their own.
    let base = cs.entry(&a[3].hash()).expect("stored").chainwork;
    let own = block_work(target_from_compact(a[4].header.bits).expect("bits"));
    let mut old = Vec::new();
    for (i, work) in [(4, base), (5, base + own)] {
        let mut e = cs.entry(&a[i].hash()).expect("stored").clone();
        e.chainwork = work;
        e.status &= !(FAILED | FAILED_CHILD | MANUAL);
        put(&cs, &e);
        old.push(e);
    }
    drop(cs);
    let cs = open(dir.path());
    assert_eq!(cs.tip().hash, a[5].hash(), "the chain with the most work");
    index_is_right(&cs, "opened");
    drop(cs);
    let cs = open(dir.path());
    index_is_right(&cs, "opened again");
}

#[test]
fn marks_that_disagree_with_the_parents_are_put_right_at_start() {
    // covers: [CHAIN-1] [BLK-7]
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = open(dir.path());
    let a = branch(&p().genesis, 0, 3, 1);
    let b = branch(&a[2], 3, 2, 2);
    let c = branch(&a[2], 3, 3, 3);
    for x in &a {
        cs.process_block(x, NOW).expect("accept");
    }
    let headers: Vec<_> = b.iter().chain(&c).map(|x| x.header).collect();
    cs.process_headers(&headers[..2], NOW).expect("headers");
    cs.process_headers(&headers[2..], NOW).expect("headers");
    let entry = |cs: &Chainstate, x: &Block| cs.entry(&x.hash()).expect("stored").clone();
    // A crash between the marks of a block and of its child, each way.
    let mut e = entry(&cs, &b[0]);
    e.status |= FAILED;
    put(&cs, &e);
    let mut e = entry(&cs, &c[1]);
    e.status |= FAILED_CHILD;
    put(&cs, &e);
    // A header that breaks a rule, stored without a mark.
    let bad = too_old(branch(&a[2], 3, 1, 4).remove(0), p().genesis.header.time);
    let mut e = entry(&cs, &c[0]);
    e.hash = bad.hash();
    e.header = bad.header;
    e.seq = cs.next_seq;
    put(&cs, &e);
    drop(cs);
    let mut cs = open(dir.path());
    index_is_right(&cs, "opened");
    assert!(cs.entry(&b[1].hash()).expect("stored").is_failed());
    assert!(!cs.entry(&c[2].hash()).expect("stored").is_failed());
    assert!(cs.entry(&bad.hash()).expect("stored").is_failed());
    assert_eq!(cs.best_header().hash, c[2].hash());
    for x in &c {
        cs.process_block(x, NOW).expect("accept");
    }
    assert_eq!(cs.tip().hash, c[2].hash());
}

#[test]
fn a_stored_tip_that_is_marked_invalid_is_left_at_start() {
    // covers: [CHAIN-1]
    let dir = tempfile::tempdir().expect("tmp");
    let mut cs = open(dir.path());
    let a = branch(&p().genesis, 0, 5, 1);
    let b = branch(&a[1], 2, 1, 2);
    for x in a.iter().chain(&b) {
        cs.process_block(x, NOW).expect("accept");
    }
    let want = {
        let other = tempfile::tempdir().expect("tmp");
        let mut cs = open(other.path());
        for x in a[..2].iter().chain(&b) {
            cs.process_block(x, NOW).expect("accept");
        }
        cs.utxo_set_info().expect("info")
    };
    // Block 3 and those after it marked, and nothing else written before the node stopped.
    for (i, mark) in [(2, FAILED | MANUAL), (3, FAILED_CHILD), (4, FAILED_CHILD)] {
        let mut e = cs.entry(&a[i].hash()).expect("stored").clone();
        e.status |= mark;
        put(&cs, &e);
    }
    drop(cs);
    let mut cs = open(dir.path());
    assert_eq!(cs.tip().hash, b[0].hash());
    assert_eq!(cs.utxo_set_info().expect("info"), want);
    // And back again.
    cs.reconsider_block(a[2].hash()).expect("reconsider");
    assert_eq!(cs.tip().hash, a[4].hash());
    index_is_right(&cs, "reconsidered");
}
