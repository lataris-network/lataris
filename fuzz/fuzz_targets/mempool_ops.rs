//! The mempool's package bookkeeping ([POL-5]–[POL-8], [POL-11]) driven by a program of
//! operations: arrivals spending pool and confirmed outputs, removals with descendants, eviction
//! to a size, expiry and block templates. Signatures and chain checks are skipped (other targets
//! and the tests cover them); this checks the structure. After every step every invariant holds
//! (links, maps, sizes, and the kept ancestor and descendant scores against a fresh count), and a
//! template is in a valid order, within its weight, without repeats.
#![no_main]
use std::collections::HashSet;

use ltr_fuzz::Bytes;
use ltr_mempool::{Mempool, MempoolConfig};
use ltr_primitives::{Amount, OutPoint, OutputLock, Transaction, TxIn, TxOut, Txid, Witness};
use libfuzzer_sys::fuzz_target;

const OUTPUTS: u32 = 3;

fuzz_target!(|data: &[u8]| {
    let mut b = Bytes::new(data);
    let mut pool = Mempool::new(MempoolConfig::default());
    let mut counter: u64 = 0;
    let mut now: u64 = 1_000_000;
    let mut steps = 0;
    while !b.is_empty() && steps < 500 {
        steps += 1;
        now += u64::from(b.u16());
        let txids: Vec<Txid> = pool.entries().iter().map(|e| e.txid).collect();
        match b.u8() % 6 {
            0 | 1 | 2 => {
                if pool.len() >= 300 {
                    continue;
                }
                // Up to three parents from the pool, each through an output nobody spends yet.
                let mut parents: Vec<Txid> = Vec::new();
                let mut inputs: Vec<TxIn> = Vec::new();
                for _ in 0..b.below(4) {
                    let Some(p) = txids.get(b.below(txids.len())).copied() else {
                        break;
                    };
                    let vout = u32::from(b.u8()) % OUTPUTS;
                    let op = OutPoint::new(p, vout);
                    if pool.spender(&op).is_some() || inputs.iter().any(|i| i.prevout == op) {
                        continue;
                    }
                    if !parents.contains(&p) {
                        parents.push(p);
                    }
                    inputs.push(TxIn { prevout: op, sequence: 0, witness: Witness(Vec::new()) });
                }
                if inputs.is_empty() || b.u8() % 2 == 0 {
                    counter += 1;
                    let confirmed = OutPoint::new(
                        Txid(ltr_crypto::Hash256::from_bytes([7; 32])),
                        u32::try_from(counter).unwrap_or(u32::MAX),
                    );
                    inputs.push(TxIn { prevout: confirmed, sequence: 0, witness: Witness(Vec::new()) });
                }
                if let Some(first) = inputs.first_mut() {
                    first.witness = Witness(vec![vec![0; usize::from(b.u16() % 8_000)]]);
                }
                counter += 1;
                let tx = Transaction {
                    version: 2,
                    inputs,
                    outputs: (0..OUTPUTS)
                        .map(|_| TxOut {
                            value: Amount::from_units(10_000),
                            lock: OutputLock { version: 1, program: vec![1; 32] },
                        })
                        .collect(),
                    lock_time: counter,
                };
                let fee = u64::from(b.u16()) * u64::from(b.u8() % 8 + 1);
                pool.fuzz_insert(tx, fee, &parents, now.saturating_sub(u64::from(b.u16())));
            }
            3 => {
                if let Some(t) = txids.get(b.below(txids.len())) {
                    let gone = pool.remove_with_descendants(*t);
                    assert!(gone.contains(t));
                    assert!(gone.iter().all(|g| pool.get(g).is_none()));
                }
            }
            4 => {
                let total = pool.info().vsize;
                let target = total.saturating_sub(u64::from(b.u16()) * 4);
                pool.fuzz_trim(target);
                assert!(pool.info().vsize <= target);
                if b.u8() % 4 == 0 {
                    pool.expire(now);
                }
            }
            _ => {
                let max_weight = u64::from(b.u32() % 2_000_000);
                let chosen = pool.select_for_block(max_weight);
                let weight: u64 = chosen.iter().map(|(t, _)| t.weight()).sum();
                assert!(weight <= max_weight, "template over its weight");
                let mut seen: HashSet<Txid> = HashSet::new();
                for (t, _) in &chosen {
                    for i in &t.inputs {
                        if pool.get(&i.prevout.txid).is_some() {
                            assert!(seen.contains(&i.prevout.txid), "a child before its parent");
                        }
                    }
                    assert!(seen.insert(t.txid()), "a transaction twice");
                }
            }
        }
        if let Err(e) = pool.check_invariants() {
            panic!("mempool invariant broken: {e}");
        }
    }
});
