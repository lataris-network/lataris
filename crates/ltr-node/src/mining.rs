//! Block templates and block assembly (used by `getblocktemplate`, regtest `generate*`, and
//! the standalone miner).

use std::sync::Arc;

use ltr_consensus::pow::{hash_meets_target, target_from_compact};
use ltr_primitives::transaction::MAX_COINBASE_DATA_LEN;
use ltr_primitives::{
    Amount, Block, BlockHash, BlockHeader, OutPoint, OutputLock, SEQUENCE_FINAL, Transaction, TxIn,
    TxOut, Witness,
};

use crate::State;

/// Weight kept free for the header and the coinbase transaction.
pub const COINBASE_WEIGHT_RESERVE: u64 = 8_000;
/// Header version produced by this software.
pub const BLOCK_VERSION: u32 = 1;

/// Everything needed to build a block on the current tip.
#[derive(Clone, Debug)]
pub struct BlockTemplate {
    /// Height of the new block.
    pub height: u32,
    /// The tip it builds on.
    pub prev_hash: BlockHash,
    /// Required `bits` ([BLK-6]).
    pub bits: u32,
    /// Suggested time: now, but after the median time past ([BLK-7]).
    pub time: u64,
    /// The earliest valid time (MTP + 1).
    pub min_time: u64,
    /// Transactions to include after the coinbase, in order, with their fees.
    pub txs: Vec<(Arc<Transaction>, Amount)>,
    /// Sum of their fees.
    pub fees: Amount,
    /// Subsidy plus fees: what the coinbase may pay ([BLK-11]).
    pub coinbase_value: Amount,
    /// The block weight limit.
    pub max_weight: u64,
    /// The RandomX key of the new block ([POW-2]): the id of its ancestor at the seed height.
    pub seed_hash: BlockHash,
    /// The key the next epoch will use, once its block exists (miners prepare its dataset early).
    pub next_seed_hash: Option<BlockHash>,
}

/// Build a template on the active tip from the mempool ([POL-8]).
pub fn template(state: &State, now: u64) -> BlockTemplate {
    let chain = &state.chain;
    let params = chain.params();
    let tip = chain.tip();
    let height = tip.height + 1;
    let mtp = chain.median_time_past(&tip.hash);
    let budget = params
        .max_block_weight
        .saturating_sub(COINBASE_WEIGHT_RESERVE);
    let txs = state.mempool.select_for_block(budget);
    let fees = Amount::checked_sum(txs.iter().map(|(_, f)| *f)).unwrap_or(Amount::ZERO);
    let reward = params.subsidy(height);
    BlockTemplate {
        height,
        prev_hash: tip.hash,
        bits: chain.next_bits(),
        time: now.max(mtp + 1),
        min_time: mtp + 1,
        coinbase_value: reward.checked_add(fees).unwrap_or(reward),
        txs,
        fees,
        max_weight: params.max_block_weight,
        seed_hash: chain.seed_for_child(tip).unwrap_or(params.genesis_hash),
        next_seed_hash: params
            .next_seed_height(tip.height)
            .and_then(|h| chain.block_hash(h)),
    }
}

/// A coinbase for `height` paying `outputs`; `extra` (at most 100 bytes) goes in its witness and
/// can carry an extra nonce. Its txid commits to the height through `lock_time` ([TX-7]).
pub fn coinbase(height: u32, outputs: Vec<TxOut>, extra: &[u8]) -> Transaction {
    let extra = extra.get(..MAX_COINBASE_DATA_LEN).unwrap_or(extra);
    Transaction {
        version: 1,
        inputs: vec![TxIn {
            prevout: OutPoint::NULL,
            sequence: SEQUENCE_FINAL,
            witness: Witness(vec![extra.to_vec()]),
        }],
        outputs,
        lock_time: u64::from(height),
    }
}

/// Assemble an unsolved block (nonce 0) from `t`, paying everything to `payee`.
pub fn assemble(t: &BlockTemplate, payee: &OutputLock, extra: &[u8]) -> Block {
    let cb = coinbase(
        t.height,
        vec![TxOut {
            value: t.coinbase_value,
            lock: payee.clone(),
        }],
        extra,
    );
    let mut txs = Vec::with_capacity(t.txs.len() + 1);
    txs.push(cb);
    txs.extend(t.txs.iter().map(|(tx, _)| (**tx).clone()));
    let mut block = Block {
        header: BlockHeader {
            version: BLOCK_VERSION,
            prev_hash: t.prev_hash,
            merkle_root: ltr_crypto::Hash256::ZERO,
            witness_root: ltr_crypto::Hash256::ZERO,
            time: t.time,
            bits: t.bits,
            nonce: 0,
        },
        txs,
    };
    update_roots(&mut block);
    block
}

/// Recompute both merkle roots after changing transactions.
pub fn update_roots(block: &mut Block) {
    if let (Some(m), Some(w)) = (block.compute_merkle_root(), block.compute_witness_root()) {
        block.header.merkle_root = m;
        block.header.witness_root = w;
    }
}

/// Try up to `max_tries` nonces from the current one, hashing with the program's proof-of-work engine under the key
/// `seed` ([POW-2], [POW-3]). True when the header meets its target; false also when no engine is installed or it
/// cannot hash.
pub fn solve(header: &mut BlockHeader, seed: &BlockHash, max_tries: u64) -> bool {
    let Ok(target) = target_from_compact(header.bits) else {
        return false;
    };
    let Some(engine) = ltr_consensus::pow::engine() else {
        return false;
    };
    for _ in 0..max_tries {
        match engine.hash(seed, &header.to_bytes()) {
            Ok(h) if hash_meets_target(&h, target) => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
        header.nonce = header.nonce.wrapping_add(1);
    }
    false
}
