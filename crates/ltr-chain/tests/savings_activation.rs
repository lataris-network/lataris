//! Savings outputs (P2SLH and hybrid, versions 0x03 and 0x04) activating at a later height, end to end:
//! each block is judged by the rules of its own height ([LOCK-5] below it, [LOCK-6] and [LOCK-7] from
//! it on), also after a reorganisation across the height, a restart next to it, and whatever the
//! signature cache holds from the other side. As `activation.rs` does for the policy tree.
//!
//! The network is private to the test (`testkit::private_network`): the testnet's genesis, and so its
//! sighashes, with a height this release does not have.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use ltr_chain::{
    BlockOutcome, ChainConfig, ChainError, Chainstate, ReindexError, ReindexProgress, reindex,
};
use ltr_consensus::testkit::{
    TestKey, TestSlhKey, build_block, private_network, sign_p2hyb, sign_p2pqh, sign_p2slh, spend,
};
use ltr_consensus::{Params, WitnessRules};
use ltr_primitives::lock::VERSION_P2SLH;
use ltr_primitives::{Amount, Block, COIN, Network, OutPoint, OutputLock, Transaction, TxOut};

const NOW: u64 = 4_000_000_000;
/// The activation height of these tests.
const A: u32 = 110;
/// What each savings output holds.
const VALUE: u64 = COIN / 2;
/// The fee of each spend.
const FEE: u64 = 1_000;

/// The outputs of the funding transaction, confirmed long before the height.
const P2SLH: u32 = 0;
const P2SLH_2: u32 = 1;
const HYBRID: u32 = 2;
const HYBRID_2: u32 = 3;
/// A version 0x03 output whose program is not 32 bytes: no key can ever match it.
const SHORT: u32 = 4;

struct H {
    dir: tempfile::TempDir,
    cs: Chainstate,
    p: &'static Params,
}

/// Who can spend the savings outputs.
struct Keys {
    ml: TestKey,
    slh: TestSlhKey,
}

fn open(dir: &std::path::Path, p: &'static Params) -> Chainstate {
    Chainstate::open(dir, p, ChainConfig::default()).expect("open")
}

fn block_on(p: &Params, parent: &Block, height: u32, payee: u8, txs: Vec<Transaction>) -> Block {
    let fees = Amount::from_units(FEE * u64::try_from(txs.len()).unwrap());
    let payee = TestKey::new(payee).lock();
    let time = parent.header.time + 1;
    build_block(p, &parent.header, height, time, &payee, fees, txs)
}

impl H {
    /// Connect a block with `txs` on `parent` as the new tip.
    fn connect(&mut self, parent: &Block, height: u32, txs: Vec<Transaction>) -> Block {
        let b = block_on(self.p, parent, height, 1, txs);
        assert_eq!(
            self.cs.process_block(&b, NOW).expect("accept"),
            BlockOutcome::NewTip,
            "at {height}"
        );
        b
    }

    /// A block with `tx` on `parent` is refused by `rule`, and the tip stays.
    fn refuse(&mut self, parent: &Block, height: u32, tx: Transaction, rule: &str) {
        let b = block_on(self.p, parent, height, 1, vec![tx]);
        match self.cs.process_block(&b, NOW) {
            Err(ChainError::Invalid(e)) => {
                assert!(e.to_string().contains(rule), "at {height}: {e}");
            }
            other => panic!("at {height}, wanted a {rule} failure: {other:?}"),
        }
        assert_eq!(self.cs.tip().hash, parent.hash());
    }

    /// Close the chainstate and open it again, with `p`.
    fn reopen(self, p: &'static Params) -> Self {
        let Self { dir, cs, .. } = self;
        drop(cs);
        let cs = open(dir.path(), p);
        Self { dir, cs, p }
    }
}

/// The chain up to `A − 2` with the outputs above confirmed at height 102, and that tip.
fn setup() -> (H, Keys, Transaction, Block) {
    let p = private_network(Network::Devnet, Some(A));
    let dir = tempfile::tempdir().expect("tmp");
    let cs = open(dir.path(), p);
    let mut h = H { dir, cs, p };
    let a = TestKey::new(1);
    let keys = Keys {
        ml: TestKey::new(2),
        slh: TestSlhKey::new(3),
    };
    let mut tip = p.genesis.clone();
    let mut first = None;
    for height in 1..=101 {
        tip = h.connect(&tip, height, vec![]);
        first.get_or_insert_with(|| tip.txs[0].clone());
    }
    let cb = first.unwrap();
    let hybrid = keys.slh.hybrid_lock(&keys.ml);
    let short = OutputLock {
        version: VERSION_P2SLH,
        program: vec![7; 31],
    };
    let out = |lock: OutputLock| TxOut {
        value: Amount::from_units(VALUE),
        lock,
    };
    let rest = cb.outputs[0].value.units() - 5 * VALUE - FEE;
    let mut fund = spend(
        &[OutPoint::new(cb.txid(), 0)],
        vec![
            out(keys.slh.lock()),
            out(keys.slh.lock()),
            out(hybrid.clone()),
            out(hybrid),
            out(short),
            a.out(rest),
        ],
    );
    sign_p2pqh(&mut fund, 0, &a, &cb.outputs, p.genesis_hash);
    tip = h.connect(&tip, 102, vec![fund.clone()]);
    for height in 103..A - 1 {
        tip = h.connect(&tip, height, vec![]);
    }
    assert_eq!(h.cs.height(), A - 2);
    (h, keys, fund, tip)
}

/// A spend of output `vout` of `fund` with an empty witness: anyone may spend a savings output so
/// below the height ([LOCK-5]).
fn take(fund: &Transaction, vout: u32) -> Transaction {
    let outputs = vec![TestKey::new(9).out(VALUE - FEE)];
    spend(&[OutPoint::new(fund.txid(), vout)], outputs)
}

/// The same spend, signed with the output's keys.
fn signed(p: &Params, keys: &Keys, fund: &Transaction, vout: u32) -> Transaction {
    let mut tx = take(fund, vout);
    let spent = &[fund.outputs[vout as usize].clone()];
    if spent[0].lock.version == VERSION_P2SLH {
        sign_p2slh(&mut tx, 0, &keys.slh, spent, p.genesis_hash);
    } else {
        sign_p2hyb(&mut tx, 0, &keys.ml, &keys.slh, spent, p.genesis_hash);
    }
    tx
}

#[test]
fn below_the_height_anyone_spends_a_savings_output_and_from_it_only_its_keys_do() {
    // covers: [LOCK-5] [LOCK-6] [LOCK-7]
    let (mut h, keys, fund, tip) = setup();
    // At A − 1: no signature, or a good one, for either kind; a program of the wrong length too.
    let below = h.connect(
        &tip,
        A - 1,
        vec![
            take(&fund, P2SLH),
            signed(h.p, &keys, &fund, HYBRID),
            take(&fund, SHORT),
        ],
    );
    // At A: the same kind of spend is refused, each by its own rule; signed, it is valid.
    h.refuse(&below, A, take(&fund, P2SLH_2), "LOCK-6");
    h.refuse(&below, A, take(&fund, HYBRID_2), "LOCK-7");
    let at = h.connect(&below, A, vec![signed(h.p, &keys, &fund, P2SLH_2)]);
    // At A + 1, as at A.
    h.refuse(&at, A + 1, take(&fund, HYBRID_2), "LOCK-7");
    h.connect(&at, A + 1, vec![signed(h.p, &keys, &fund, HYBRID_2)]);
}

#[test]
fn an_output_with_no_32_byte_program_is_frozen_from_the_height() {
    // covers: [LOCK-6]
    let (mut h, keys, fund, tip) = setup();
    let below = h.connect(&tip, A - 1, vec![]);
    h.refuse(&below, A, take(&fund, SHORT), "LOCK-6");
    h.refuse(&below, A, signed(h.p, &keys, &fund, SHORT), "LOCK-6");
}

#[test]
fn a_reorganisation_across_the_height_judges_each_spend_by_its_new_height() {
    // covers: [LOCK-6] [LOCK-7] [CHAIN-1]
    let (mut h, keys, fund, tip) = setup();
    let taken = vec![take(&fund, P2SLH), take(&fund, HYBRID)];
    let x = h.connect(&tip, A - 1, taken);
    // A heavier branch from A − 2 that carries one of those spends a block later, at A.
    let y1 = block_on(h.p, &tip, A - 1, 5, vec![]);
    let y2 = block_on(h.p, &y1, A, 5, vec![take(&fund, HYBRID)]);
    assert_eq!(
        h.cs.process_block(&y1, NOW).expect("stored"),
        BlockOutcome::Stored
    );
    assert!(h.cs.process_block(&y2, NOW).is_err(), "invalid at A");
    assert_eq!(h.cs.tip().hash, x.hash(), "the chain stays");
    // The branch with signed spends at A takes over, undoing the ones without at A − 1.
    let spends = vec![
        signed(h.p, &keys, &fund, P2SLH),
        signed(h.p, &keys, &fund, HYBRID),
    ];
    let z2 = block_on(h.p, &y1, A, 5, spends);
    assert_eq!(
        h.cs.process_block(&z2, NOW).expect("reorganise"),
        BlockOutcome::NewTip
    );
    for (vout, spent) in [(P2SLH, true), (HYBRID, true), (HYBRID_2, false)] {
        let coin = h.cs.coin(&OutPoint::new(fund.txid(), vout)).expect("read");
        assert_eq!(coin.is_none(), spent, "output {vout}");
    }
    // Back below the height: the same output is anyone's again in a block at A − 1.
    h.cs.invalidate_block(y1.hash()).expect("invalidate");
    assert_eq!(h.cs.tip().hash, x.hash());
    h.cs.invalidate_block(x.hash()).expect("invalidate");
    assert_eq!(h.cs.tip().hash, tip.hash());
    let again = block_on(h.p, &tip, A - 1, 6, vec![take(&fund, HYBRID_2)]);
    assert_eq!(
        h.cs.process_block(&again, NOW).expect("accept"),
        BlockOutcome::NewTip
    );
}

#[test]
fn the_signature_cache_never_answers_for_the_other_side_of_the_height() {
    // covers: [POL-10] [LOCK-6] [LOCK-7]
    let (mut h, keys, fund, tip) = setup();
    let below = h.connect(&tip, A - 1, vec![]);
    let (before, from) = (h.p.witness_rules(A - 1), h.p.witness_rules(A));
    assert_ne!(before, from);
    let genesis = h.p.genesis_hash;
    let remember = |h: &H, tx: &Transaction, rules: WitnessRules| {
        let vout = tx.inputs[0].prevout.vout as usize;
        let spent = &fund.outputs[vout..=vout];
        h.cs.sig_cache().verify_and_store(tx, spent, genesis, rules)
    };
    // Valid under the rules below the height, and remembered so: a block at A judges it again.
    for (vout, rule) in [(P2SLH, "LOCK-6"), (HYBRID, "LOCK-7")] {
        remember(&h, &take(&fund, vout), before).expect("anyone may");
        assert!(remember(&h, &take(&fund, vout), from).is_err());
        h.refuse(&below, A, take(&fund, vout), rule);
    }
    let hits = h.cs.sig_cache().hits();
    // Remembered under the rules from the height on: used for a block at A.
    let tx = signed(h.p, &keys, &fund, HYBRID);
    remember(&h, &tx, from).expect("signed");
    h.connect(&below, A, vec![tx]);
    assert_eq!(h.cs.sig_cache().hits(), hits + 1);
}

#[test]
fn a_node_restarted_next_to_the_height_applies_the_same_rules() {
    // covers: [LOCK-6] [LOCK-7] [CHAIN-1]
    let (mut h, keys, fund, tip) = setup();
    let below = h.connect(&tip, A - 1, vec![take(&fund, P2SLH)]);
    // Stopped with its tip at A − 1, the last block before the height.
    let p = h.p;
    let mut h = h.reopen(p);
    assert_eq!((h.cs.height(), h.cs.tip().hash), (A - 1, below.hash()));
    h.refuse(&below, A, take(&fund, HYBRID), "LOCK-7");
    let at = h.connect(&below, A, vec![signed(p, &keys, &fund, HYBRID)]);
    // And with its tip at A: the block below, undone, is judged by its own height again.
    let mut h = h.reopen(p);
    assert_eq!(h.cs.tip().hash, at.hash());
    h.refuse(&at, A + 1, take(&fund, P2SLH_2), "LOCK-6");
    h.cs.invalidate_block(below.hash()).expect("invalidate");
    assert_eq!(h.cs.height(), A - 2);
    let again = block_on(p, &tip, A - 1, 6, vec![take(&fund, P2SLH_2)]);
    assert_eq!(
        h.cs.process_block(&again, NOW).expect("accept"),
        BlockOutcome::NewTip
    );
}

#[test]
fn a_node_upgraded_after_the_height_judges_the_blocks_from_it_on_again() {
    // covers: [CHAIN-8] [CHAIN-7] [LOCK-6] [LOCK-7]
    // An old node (no height) takes a block at A whose savings spend is signed, one at A + 1 that takes
    // a savings output without a signature, and one on top. Then it restarts with a release that has
    // the height.
    let (h, keys, fund, tip) = setup();
    let (new, old) = (h.p, private_network(Network::Devnet, None));
    let mut h = h.reopen(old);
    let below = h.connect(&tip, A - 1, vec![take(&fund, P2SLH)]);
    let at = h.connect(&below, A, vec![signed(new, &keys, &fund, P2SLH_2)]);
    let theft = h.connect(&at, A + 1, vec![take(&fund, HYBRID)]);
    h.connect(&theft, A + 2, vec![]);
    // A reindex judges every block and ends at A, with less work than the old database had validated:
    // refused, before a start with the new release has judged the blocks, and told to make one.
    let H { dir, cs, .. } = h;
    drop(cs);
    let mut quiet = |_: &ReindexProgress| Ok(());
    let r = reindex(dir.path(), new, ChainConfig::default(), NOW, &mut quiet);
    assert!(matches!(&r, Err(ReindexError::LessWork { .. })), "{r:?}");
    let told = r.expect_err("refused").to_string();
    assert!(
        told.contains("start once without --reindex first"),
        "{told}"
    );
    // The start leaves the theft by itself. The block below the height, valid without a signature, and
    // the signed spend at it stay.
    let cs = open(dir.path(), new);
    assert_eq!(cs.tip().hash, at.hash());
    for (vout, spent) in [(P2SLH, true), (P2SLH_2, true), (HYBRID, false)] {
        let coin = cs.coin(&OutPoint::new(fund.txid(), vout)).expect("read");
        assert_eq!(coin.is_none(), spent, "output {vout}");
    }
    drop(cs);
    let r = reindex(dir.path(), new, ChainConfig::default(), NOW, &mut quiet);
    assert_eq!(r.expect("nothing better is lost").tip, at.hash());
    // It goes on as a node upgraded in time: not with that block again, and by the rules.
    let cs = open(dir.path(), new);
    let mut h = H { dir, cs, p: new };
    assert_eq!(h.cs.tip().hash, at.hash());
    assert!(h.cs.process_block(&theft, NOW).is_err());
    h.refuse(&at, A + 1, take(&fund, HYBRID_2), "LOCK-7");
    h.connect(&at, A + 1, vec![signed(new, &keys, &fund, HYBRID)]);
}
