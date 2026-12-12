//! Headers ahead of blocks ([P2P-4], [P2P-5]).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use ltr_chain::{BlockOutcome, ChainConfig, ChainError, Chainstate, HeadersOutcome};
use ltr_consensus::testkit::{TestKey, build_block};
use ltr_consensus::{Params, params};
use ltr_primitives::{Amount, Block, BlockHash, BlockHeader, Network};

const NOW: u64 = 4_000_000_000;

fn p() -> &'static Params {
    params(Network::Regtest)
}

fn open(dir: &std::path::Path) -> Chainstate {
    Chainstate::open(dir, p(), ChainConfig::default()).unwrap()
}

/// `len` blocks on `parent` (at `height`), the first one claiming `bad_fee` units it has not
/// earned (valid header, fails when connected).
fn chain_on(parent: &Block, height: u32, len: u32, salt: u8, bad_fee: u64) -> Vec<Block> {
    let miner = TestKey::new(salt);
    let mut out: Vec<Block> = Vec::new();
    let mut prev = parent.clone();
    for i in 0..len {
        let fee = if i == 0 { bad_fee } else { 0 };
        let b = build_block(
            p(),
            &prev.header,
            height + 1 + i,
            prev.header.time + 1,
            &miner.lock(),
            Amount::from_units(fee),
            vec![],
        );
        prev = b.clone();
        out.push(b);
    }
    out
}

fn headers(blocks: &[Block]) -> Vec<BlockHeader> {
    blocks.iter().map(|b| b.header).collect()
}

fn hashes(blocks: &[Block]) -> Vec<BlockHash> {
    blocks.iter().map(Block::hash).collect()
}

#[test]
fn a_batch_of_headers_is_stored_even_when_it_ends_in_a_failure() {
    // covers: [P2P-4]
    // The headers of a batch are written in one transaction; the ones before a failure stay.
    let dir = tempfile::tempdir().unwrap();
    let blocks = chain_on(&p().genesis, 0, 12, 1, 0);
    let mut batch = headers(&blocks);
    // The 9th header is not on the 8th: the batch stops there.
    batch[8] = blocks[3].header;
    {
        let mut cs = open(dir.path());
        assert!(matches!(
            cs.process_headers(&batch, NOW),
            Err(ChainError::NotAChain(_))
        ));
        assert_eq!(cs.best_header().height, 8);
    }
    let cs = open(dir.path());
    assert_eq!(
        cs.best_header().height,
        8,
        "the eight before it are on disk"
    );
    assert_eq!(cs.best_header().hash, blocks[7].hash());
}

#[test]
fn headers_first_then_blocks_in_any_order() {
    // covers: [P2P-4] [P2P-5]
    let dir = tempfile::tempdir().unwrap();
    let mut cs = open(dir.path());
    let blocks = chain_on(&p().genesis, 0, 30, 1, 0);

    let out = cs.process_headers(&headers(&blocks), NOW).unwrap();
    assert_eq!(
        out,
        HeadersOutcome {
            new: 30,
            last: Some(blocks[29].hash())
        }
    );
    assert_eq!(cs.best_header().height, 30);
    assert_eq!(cs.height(), 0, "headers alone do not move the tip");
    assert_eq!(
        cs.process_headers(&headers(&blocks), NOW).unwrap().new,
        0,
        "known headers are skipped"
    );

    // Locator: ten single steps, then doubling, ending with genesis.
    let loc = cs.locator(&blocks[29].hash());
    assert_eq!(
        &loc[..10],
        &hashes(&blocks[20..30])
            .into_iter()
            .rev()
            .collect::<Vec<_>>()[..]
    );
    assert_eq!(loc[10], blocks[18].hash(), "height 19 after a step of 2");
    assert_eq!(loc.last(), Some(&p().genesis_hash));
    assert!(loc.len() <= ltr_chain::MAX_LOCATOR);

    assert_eq!(
        cs.missing_blocks(&blocks[29].hash(), 16),
        hashes(&blocks[..16])
    );

    // A block ahead of its parent's data is stored, not connected; it is no longer missing.
    assert_eq!(
        cs.process_block(&blocks[4], NOW).unwrap(),
        BlockOutcome::Stored
    );
    let missing = cs.missing_blocks(&blocks[29].hash(), 100);
    assert_eq!(missing.len(), 29);
    assert!(!missing.contains(&blocks[4].hash()));
    for (i, b) in blocks.iter().enumerate() {
        if i != 4 {
            cs.process_block(b, NOW).unwrap();
        }
    }
    assert_eq!(cs.height(), 30);
    assert_eq!(cs.best_header().hash, cs.tip().hash);
    assert_eq!(
        cs.missing_blocks(&blocks[29].hash(), 100),
        Vec::<BlockHash>::new()
    );

    // Serving headers: after the fork point, up to `stop` or the limit.
    let fork = cs.find_fork(&[BlockHash::ZERO, blocks[9].hash(), p().genesis_hash]);
    assert_eq!(fork, 10);
    assert_eq!(cs.active_headers(fork, None, 5), headers(&blocks[10..15]));
    assert_eq!(
        cs.active_headers(fork, Some(&blocks[11].hash()), 2000),
        headers(&blocks[10..12])
    );
    assert_eq!(
        cs.find_fork(&[BlockHash::ZERO]),
        0,
        "unknown locators start after genesis"
    );
    assert!(cs.is_ancestor(&blocks[3].hash(), &blocks[29].hash()));
    assert!(!cs.is_ancestor(&blocks[29].hash(), &blocks[3].hash()));
}

#[test]
fn bad_headers() {
    // covers: [P2P-4]
    let dir = tempfile::tempdir().unwrap();
    let mut cs = open(dir.path());
    let blocks = chain_on(&p().genesis, 0, 3, 2, 0);

    // Not a chain (the headers before the break stay stored).
    let gap = [blocks[0].header, blocks[2].header];
    assert!(matches!(
        cs.process_headers(&gap, NOW),
        Err(ChainError::NotAChain(_))
    ));
    // Unknown parent.
    assert!(matches!(
        cs.process_headers(&[blocks[2].header], NOW),
        Err(ChainError::Orphan { .. })
    ));

    // Wrong difficulty: permanently invalid, remembered, and so are its children.
    let mut wrong = blocks[0].header;
    wrong.bits = 0x2000_ffff;
    while ltr_consensus::validation::check_pow(&wrong, &p().genesis_hash, p()).is_err() {
        wrong.nonce += 1;
    }
    assert!(matches!(
        cs.process_headers(&[wrong], NOW),
        Err(ChainError::Invalid(_))
    ));
    assert!(matches!(
        cs.process_headers(&[wrong], NOW),
        Err(ChainError::KnownInvalid(_))
    ));
    let mut child = blocks[1].header;
    child.prev_hash = wrong.hash();
    while ltr_consensus::validation::check_pow(&child, &p().genesis_hash, p()).is_err() {
        child.nonce += 1;
    }
    assert!(matches!(
        cs.process_headers(&[child], NOW),
        Err(ChainError::InvalidAncestor(_))
    ));
    // The same child sent after its known-invalid parent, in one batch, is stored as well: how
    // the sender batched the headers does not change what this node learns.
    let mut grandchild = blocks[2].header;
    grandchild.prev_hash = child.hash();
    while ltr_consensus::validation::check_pow(&grandchild, &p().genesis_hash, p()).is_err() {
        grandchild.nonce += 1;
    }
    assert!(matches!(
        cs.process_headers(&[wrong, child, grandchild], NOW),
        Err(ChainError::InvalidAncestor(h)) if h == grandchild.hash()
    ));
    assert!(
        cs.entry(&grandchild.hash())
            .is_some_and(ltr_chain::BlockEntry::is_failed)
    );
    assert!(matches!(
        cs.process_headers(&[wrong, child], NOW),
        Err(ChainError::KnownInvalid(h)) if h == wrong.hash()
    ));

    // No proof of work: rejected and not even stored.
    let mut weak = blocks[0].header;
    while ltr_consensus::validation::check_pow(&weak, &p().genesis_hash, p()).is_ok() {
        weak.nonce += 1;
    }
    assert!(matches!(
        cs.process_headers(&[weak], NOW),
        Err(ChainError::Invalid(_))
    ));
    assert!(cs.entry(&weak.hash()).is_none());

    // Too far in the future: temporary, not remembered.
    assert!(matches!(
        cs.process_headers(&[blocks[1].header], 0),
        Err(ChainError::Invalid(_))
    ));
    assert_eq!(cs.process_headers(&headers(&blocks), NOW).unwrap().new, 2);
    assert_eq!(cs.best_header().hash, blocks[2].hash());
}

#[test]
fn block_failing_to_connect_lowers_the_best_header() {
    // covers: [P2P-5]
    let dir = tempfile::tempdir().unwrap();
    let mut cs = open(dir.path());
    let good = chain_on(&p().genesis, 0, 2, 3, 0);
    for b in &good {
        cs.process_block(b, NOW).unwrap();
    }
    // Three more whose first claims an unearned fee: the headers are fine, the block is not.
    let bad = chain_on(&good[1], 2, 3, 3, 1);
    cs.process_headers(&headers(&bad), NOW).unwrap();
    assert_eq!(cs.best_header().hash, bad[2].hash());
    assert!(matches!(
        cs.process_block(&bad[0], NOW),
        Err(ChainError::Invalid(_))
    ));
    assert_eq!(
        cs.best_header().hash,
        good[1].hash(),
        "back to the valid tip"
    );
    assert_eq!(
        cs.missing_blocks(&bad[2].hash(), 10),
        Vec::<BlockHash>::new(),
        "nothing to download on an invalid chain"
    );
    assert!(matches!(
        cs.process_block(&bad[1], NOW),
        Err(ChainError::KnownInvalid(_))
    ));
}

#[test]
fn headers_survive_a_restart() {
    // covers: [P2P-4]
    let dir = tempfile::tempdir().unwrap();
    let blocks = chain_on(&p().genesis, 0, 12, 4, 0);
    {
        let mut cs = open(dir.path());
        cs.process_headers(&headers(&blocks), NOW).unwrap();
        for b in &blocks[..5] {
            cs.process_block(b, NOW).unwrap();
        }
        cs.flush().unwrap();
    }
    let mut cs = open(dir.path());
    assert_eq!(cs.height(), 5);
    assert_eq!(cs.best_header().hash, blocks[11].hash());
    assert_eq!(
        cs.missing_blocks(&blocks[11].hash(), 100),
        hashes(&blocks[5..])
    );
    for b in &blocks[5..] {
        cs.process_block(b, NOW).unwrap();
    }
    assert_eq!(cs.height(), 12);
}
