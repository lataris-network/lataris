//! §18.10, item 12, "no consensus change": a share chain built on a regtest node whose last share is a block with
//! 65 outputs (a pot of 100 small locks) is mined to the regtest target and connected by the node's chainstate
//! (`Chainstate::process_block`, what `submitblock` runs) as the new tip; the same block passes `ltr-consensus`'s
//! block checks under main's parameters apart from proof of work and difficulty; its outputs are spendable after
//! maturity.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc,
    clippy::too_many_lines // one scenario, read top to bottom
)]

use ltr_chain::{BlockOutcome, ChainConfig, Chainstate};
use ltr_consensus::testkit::{
    Sha256dPow, TestKey, build_block, sign_p2pqh, spend, use_sha256d_pow,
};
use ltr_consensus::validation::{HeaderContext, check_block, check_block_contextual};
use ltr_consensus::{Params, params};
use ltr_p2pool::chain::Template;
use ltr_p2pool::{ChainParams, MainParent, MainView, PayoutLock, ShareChain};
use ltr_primitives::{Amount, Block, BlockHash, Network, OutPoint, TxOut};

const NOW: u64 = 4_000_000_000;
/// Each share's main parent is this many blocks after its parent's, so the window spans five main blocks per
/// share and `K_eff` stays 64 although every share is a block (regtest's target is easier than the floor).
const STEP: u32 = 5;
const SHARES: u32 = 100;

struct Node<'a>(&'a Chainstate);

impl MainView for Node<'_> {
    fn main_parent(&self, id: &BlockHash) -> Option<MainParent> {
        let cs = self.0;
        let e = cs.entry(id)?;
        let p: &Params = cs.params();
        Some(MainParent {
            height: e.height,
            mtp: cs.median_time_past(id),
            child_bits: cs.bits_after(e),
            child_seed: cs.block_hash(p.seed_height(e.height + 1))?,
            child_subsidy: p.subsidy(e.height + 1).units(),
            after_start: true,
        })
    }
}

fn mine_main(
    cs: &mut Chainstate,
    p: &Params,
    blocks: u32,
    payee: &TestKey,
    txs: Vec<ltr_primitives::Transaction>,
) {
    let mut txs = Some(txs);
    for _ in 0..blocks {
        let tip = cs.tip().header;
        let h = cs.height() + 1;
        let b = build_block(
            p,
            &tip,
            h,
            tip.time + 30,
            &payee.lock(),
            Amount::ZERO,
            txs.take().unwrap_or_default(),
        );
        assert_eq!(cs.process_block(&b, NOW).unwrap(), BlockOutcome::NewTip);
    }
}

fn lock(i: u16) -> PayoutLock {
    let mut program = [0x77u8; 32];
    program[..2].copy_from_slice(&i.to_le_bytes());
    PayoutLock::new(1, program).unwrap()
}

#[test]
fn a_65_output_pool_block_is_the_regtest_tip_passes_mains_block_checks_and_its_outputs_mature() {
    use_sha256d_pow();
    let dir = tempfile::tempdir().unwrap();
    let p = params(Network::Regtest);
    let mut cs = Chainstate::open(dir.path(), p, ChainConfig::default()).unwrap();
    let miner = TestKey::new(1);
    mine_main(&mut cs, p, STEP * SHARES, &miner, vec![]);

    // The share chain: the testnet's parameters (floor 0x1f00ffff; regtest's target is easier, so the ceiling makes
    // every share a block), over the regtest genesis.
    let mut chain = ShareChain::new(ChainParams::testnet(), &p.genesis_hash);
    let pow = Sha256dPow;
    let mut parent = *chain.chain_id();
    let build = |chain: &mut ShareChain, cs: &Chainstate, parent, main_h: u32, payout, value| {
        let main_parent = cs.block_hash(main_h).unwrap();
        let main = Node(cs).main_parent(&main_parent).unwrap();
        let t = Template {
            parent,
            main_parent,
            main,
            payout,
            uncles: vec![],
            time: cs.entry(&main_parent).unwrap().header.time + 1,
            coinbase_value: value,
            extranonce: vec![1; 8],
            txs: vec![],
        };
        let (mut share, mut block) = chain.build(&t).unwrap();
        let target = ltr_consensus::pow::target_from_compact(share.data.share_bits).unwrap();
        while !ltr_consensus::pow::hash_meets_target(&share.id(), target) {
            share.header.nonce += 1;
        }
        block.header = share.header;
        (share, block)
    };
    for i in 0..SHARES {
        let (share, _) = build(
            &mut chain,
            &cs,
            parent,
            STEP * i,
            lock(u16::try_from(i).unwrap()),
            p.subsidy(STEP * i + 1).units(),
        );
        let ok = chain.accept(share, &Node(&cs), &pow, NOW).unwrap();
        assert!(ok.is_block && ok.best);
        parent = ok.id;
    }
    assert_eq!(chain.k_eff_after(&parent), Some(64));

    // The last share: a block on the tip paying the subsidy, its finder a key the test holds.
    let finder = PayoutLock::from_output_lock(&TestKey::new(200).lock()).unwrap();
    let height = cs.height() + 1;
    let value = p.subsidy(height).units();
    let (share, block) = build(&mut chain, &cs, parent, cs.height(), finder, value);
    let accepted = chain.accept(share, &Node(&cs), &pow, NOW).unwrap();
    assert!(accepted.is_block);
    let cb = &block.txs[0];
    assert_eq!(cb.outputs.len(), 65, "K_eff + 1 outputs");
    assert_eq!(
        cb.outputs.iter().map(|o| o.value.units()).sum::<u64>(),
        value
    );
    assert_eq!(cb.lock_time, u64::from(height));
    assert_eq!(cs.process_block(&block, NOW).unwrap(), BlockOutcome::NewTip);
    assert_eq!(cs.tip().hash, block.header.hash());

    // Main's parameters: the same block passes the context-free and coinbase checks (800,000 WU, [BLK-2]–[BLK-5],
    // [TX-6], [TX-7]) once its bits are main's (proof of work and difficulty aside).
    let main = params(Network::Main);
    let mut as_main: Block = block.clone();
    as_main.header.bits = main.pow_limit_bits;
    assert!(as_main.weight() <= main.max_block_weight);
    assert!(as_main.weight() > 11_183, "the 65-output coinbase is in it");
    check_block(&as_main, main).unwrap();
    check_block_contextual(
        &as_main,
        &HeaderContext {
            height,
            expected_bits: main.pow_limit_bits,
            parent_mtp: 0,
        },
    )
    .unwrap();
    assert_eq!(main.coinbase_maturity, 1_000);

    // Maturity: the finder's output is not spendable one block early, and is spendable at maturity.
    let vout = cb
        .outputs
        .iter()
        .position(|o| o.lock == TestKey::new(200).lock())
        .unwrap();
    let spent = cb.outputs[vout].clone();
    let key = TestKey::new(200);
    let mut tx = spend(
        &[OutPoint::new(cb.txid(), u32::try_from(vout).unwrap())],
        vec![TxOut {
            value: Amount::from_units(spent.value.units() - 100_000),
            lock: miner.lock(),
        }],
    );
    sign_p2pqh(&mut tx, 0, &key, &[spent], p.genesis_hash);
    // Blocks up to height c + maturity − 2: the next block, at c + maturity − 1, is one too early ([BLK-10]).
    mine_main(&mut cs, p, p.coinbase_maturity - 2, &miner, vec![]);
    let tip = cs.tip().header;
    let early = build_block(
        p,
        &tip,
        cs.height() + 1,
        tip.time + 30,
        &miner.lock(),
        Amount::from_units(100_000),
        vec![tx.clone()],
    );
    let before = cs.height();
    assert!(!matches!(
        cs.process_block(&early, NOW),
        Ok(BlockOutcome::NewTip)
    ));
    assert_eq!(cs.height(), before);
    assert_eq!(cs.height() + 2, height + p.coinbase_maturity);
    mine_main(&mut cs, p, 1, &miner, vec![]);
    let tip = cs.tip().header;
    let mature = build_block(
        p,
        &tip,
        cs.height() + 1,
        tip.time + 31,
        &miner.lock(),
        Amount::from_units(100_000),
        vec![tx],
    );
    assert_eq!(
        cs.process_block(&mature, NOW).unwrap(),
        BlockOutcome::NewTip
    );
}
