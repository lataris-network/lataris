//! JSON views of chain objects. Amounts appear twice: `value` as an exact decimal string
//! ("50.00000000", never a float) and `units` as an integer. The views that need no node live in
//! `ltr-json` and are re-exported here.

use ltr_chain::{BlockEntry, Chainstate};
use ltr_consensus::WitnessRules;
use ltr_mempool::{Mempool, MempoolEntry};
use ltr_node::mining::BlockTemplate;
use ltr_primitives::encode::Encode;
use ltr_primitives::{Block, Network};
use serde_json::{Value, json};

pub use ltr_json::json::{bits_hex, lock_json, put_amount, set, target_hex, tx_json};

/// The witness rules of the block after `chain`'s tip, by which locks are named ([`lock_json`]).
pub fn next_rules(chain: &Chainstate) -> WitnessRules {
    chain
        .params()
        .witness_rules(chain.height().saturating_add(1))
}

/// A block header with chain context.
pub fn header_json(e: &BlockEntry, chain: &Chainstate) -> Value {
    let active = chain.is_active(&e.hash);
    let confirmations = if active {
        i64::from(chain.height()) - i64::from(e.height) + 1
    } else {
        -1
    };
    let mut v = json!({
        "hash": e.hash.to_string(),
        "confirmations": confirmations,
        "height": e.height,
        "version": e.header.version,
        "merkleroot": e.header.merkle_root.to_string(),
        "witnessroot": e.header.witness_root.to_string(),
        "time": e.header.time,
        "mediantime": chain.median_time_past(&e.hash),
        "nonce": e.header.nonce,
        "bits": bits_hex(e.header.bits),
        "target": target_hex(e.header.bits),
        "chainwork": hex::encode(e.chainwork.to_be_bytes::<32>()),
        "ntx": e.tx_count,
        "status": if e.is_failed() { "invalid" } else if active { "active" } else { "valid-fork" },
    });
    if e.height > 0 {
        set(
            &mut v,
            "previousblockhash",
            json!(e.header.prev_hash.to_string()),
        );
    }
    if active && let Some(next) = chain.block_hash(e.height + 1) {
        set(&mut v, "nextblockhash", json!(next.to_string()));
    }
    v
}

/// A block: verbosity 1 lists txids, 2 includes full transactions.
pub fn block_json(block: &Block, e: &BlockEntry, chain: &Chainstate, verbosity: u64) -> Value {
    let mut v = header_json(e, chain);
    set(&mut v, "size", json!(block.encode().len()));
    set(&mut v, "weight", json!(block.weight()));
    let network = chain.params().network;
    let txs: Value = if verbosity >= 2 {
        let rules = next_rules(chain);
        block
            .txs
            .iter()
            .map(|t| tx_json(t, network, rules))
            .collect()
    } else {
        block
            .txs
            .iter()
            .map(|t| json!(t.txid().to_string()))
            .collect()
    };
    set(&mut v, "tx", txs);
    v
}

/// A mempool entry.
pub fn mempool_entry_json(e: &MempoolEntry, pool: &Mempool) -> Value {
    let mut v = json!({
        "vsize": e.vsize,
        "weight": e.weight,
        "time": e.time,
        "height": e.height,
        "feerate": e.fee_rate(),
        "wtxid": e.wtxid.to_string(),
        "depends": e.parents().iter().map(ToString::to_string).collect::<Vec<_>>(),
        "spentby": e.children().iter().map(ToString::to_string).collect::<Vec<_>>(),
        "descendantcount": pool.descendants_of(e.txid).len() + 1,
    });
    put_amount(&mut v, "fee", e.fee);
    v
}

/// A block template for miners.
/// `longpollid` identifies the node state the template was built from.
pub fn template_json(t: &BlockTemplate, network: Network, longpollid: &str) -> Value {
    let txs: Vec<Value> = t
        .txs
        .iter()
        .map(|(tx, fee)| {
            json!({
                "data": hex::encode(tx.encode()),
                "txid": tx.txid().to_string(),
                "wtxid": tx.wtxid().to_string(),
                "fee": fee.units(),
                "weight": tx.weight(),
            })
        })
        .collect();
    json!({
        "network": network.name(),
        "version": ltr_node::mining::BLOCK_VERSION,
        "previousblockhash": t.prev_hash.to_string(),
        "height": t.height,
        "bits": bits_hex(t.bits),
        "target": target_hex(t.bits),
        "curtime": t.time,
        "mintime": t.min_time,
        "coinbasevalue": t.coinbase_value.units(),
        "fees": t.fees.units(),
        "weightlimit": t.max_weight,
        "transactions": txs,
        "longpollid": longpollid,
        "seed_hash": t.seed_hash.to_string(),
        "next_seed_hash": t.next_seed_hash.map(|h| h.to_string()),
    })
}
