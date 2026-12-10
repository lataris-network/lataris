//! The chainstate ([CHAIN-1]–[CHAIN-4], [BLK-*]) driven by a program of operations on regtest
//! with a coinbase maturity of 1, so short chains can spend: mine a block (with payments spending
//! that branch's coins) on any known block, which makes forks and reorgs; invalidate and
//! reconsider blocks; restart. A model keeps each block's UTXO set (its branch's coins); after
//! every step the node's UTXO set equals the model's for its tip, and a restart changes nothing.
#![no_main]
use std::collections::BTreeSet;
use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use ltr_chain::{ChainConfig, Chainstate};
use ltr_consensus::testkit::{TestKey, build_block, sign_p2pqh, spend};
use ltr_consensus::{Params, params};
use ltr_fuzz::Bytes;
use ltr_primitives::{Amount, Block, BlockHash, Network, OutPoint, TxOut};

fn regtest_quick() -> &'static Params {
    static P: OnceLock<&'static Params> = OnceLock::new();
    P.get_or_init(|| {
        let mut p = params(Network::Regtest).clone();
        p.coinbase_maturity = 1;
        Box::leak(Box::new(p))
    })
}

fn key() -> &'static TestKey {
    static K: OnceLock<TestKey> = OnceLock::new();
    K.get_or_init(|| TestKey::new(5))
}

const NOW: u64 = 4_000_000_000;

/// A block the program made, with its branch's coins after it.
struct Known {
    block: Block,
    height: u32,
    utxos: Vec<(OutPoint, TxOut)>,
}

fn snapshot(cs: &mut Chainstate) -> BTreeSet<OutPoint> {
    cs.utxo_snapshot()
        .expect("snapshot")
        .into_iter()
        .map(|(op, _)| op)
        .collect()
}

fuzz_target!(|data: &[u8]| {
    let p = regtest_quick();
    let k = key();
    let dir = tempfile::tempdir().expect("tmp");
    let config = ChainConfig::default();
    let mut cs = Chainstate::open(dir.path(), p, config.clone()).expect("open");
    let mut known = vec![Known {
        block: p.genesis.clone(),
        height: 0,
        utxos: Vec::new(),
    }];
    let mut b = Bytes::new(data);
    let mut steps = 0;
    while !b.is_empty() && steps < 40 {
        steps += 1;
        match b.u8() % 8 {
            0..=4 => {
                // Mine on a known block (usually a recent one), spending some of its coins.
                let back = b.below(4).min(known.len() - 1);
                let i = if b.u8() % 4 == 0 {
                    b.below(known.len())
                } else {
                    known.len() - 1 - back
                };
                let Some(parent) = known.get(i) else { continue };
                let height = parent.height + 1;
                let mut coins = parent.utxos.clone();
                let mut txs = Vec::new();
                for _ in 0..b.below(3) {
                    if coins.is_empty() {
                        break;
                    }
                    let (op, out) = coins.remove(b.below(coins.len()));
                    let half = out.value.units() / 2;
                    let mut tx = spend(&[op], vec![k.out(half), k.out(out.value.units() - half)]);
                    sign_p2pqh(&mut tx, 0, k, &[out], p.genesis_hash);
                    for vout in 0..2u32 {
                        coins.push((
                            OutPoint::new(tx.txid(), vout),
                            tx.outputs[vout as usize].clone(),
                        ));
                    }
                    txs.push(tx);
                }
                let time = parent.block.header.time + 1 + u64::from(b.u8());
                let block = build_block(
                    p,
                    &parent.block.header,
                    height,
                    time,
                    &k.lock(),
                    Amount::ZERO,
                    txs,
                );
                let cb = &block.txs[0];
                coins.push((OutPoint::new(cb.txid(), 0), cb.outputs[0].clone()));
                if cs.process_block(&block, NOW).is_ok() {
                    known.push(Known {
                        block,
                        height,
                        utxos: coins,
                    });
                }
            }
            5 => {
                if known.len() > 1 {
                    let h = known[1 + b.below(known.len() - 1)].block.header.hash();
                    let _ = cs.invalidate_block(h);
                }
            }
            6 => {
                if known.len() > 1 {
                    let h = known[1 + b.below(known.len() - 1)].block.header.hash();
                    let _ = cs.reconsider_block(h);
                }
            }
            _ => {
                let before = (cs.tip().hash, snapshot(&mut cs));
                cs.flush().expect("flush");
                drop(cs);
                cs = Chainstate::open(dir.path(), p, config.clone()).expect("reopen");
                assert_eq!(
                    (cs.tip().hash, snapshot(&mut cs)),
                    before,
                    "a restart changed the chain"
                );
            }
        }
        // The node's coins are exactly its tip's branch's coins.
        let tip: BlockHash = cs.tip().hash;
        let model = known
            .iter()
            .find(|kb| kb.block.header.hash() == tip)
            .expect("the tip is a block the program made");
        let expected: BTreeSet<OutPoint> = model.utxos.iter().map(|(op, _)| *op).collect();
        assert_eq!(
            snapshot(&mut cs),
            expected,
            "UTXO set differs from the tip's branch"
        );
        assert_eq!(cs.height(), model.height);
    }
});
