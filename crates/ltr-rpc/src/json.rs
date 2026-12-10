//! JSON views of chain objects. Amounts appear twice: `value` as an exact decimal string
//! ("50.00000000", never a float) and `units` as an integer.

use ltr_chain::{BlockEntry, Chainstate};
use ltr_consensus::pow::target_from_compact;
use ltr_mempool::{Mempool, MempoolEntry};
use ltr_node::mining::BlockTemplate;
use ltr_primitives::encode::Encode;
use ltr_primitives::{Address, Amount, Block, LockKind, Network, OutputLock, Transaction};
use serde_json::{Value, json};

/// Set `key` on a JSON object (no-op on anything else, so it can never panic).
pub fn set(obj: &mut Value, key: impl Into<String>, value: Value) {
    if let Some(map) = obj.as_object_mut() {
        map.insert(key.into(), value);
    }
}

/// `bits` as 8 hex digits.
pub fn bits_hex(bits: u32) -> String {
    format!("{bits:08x}")
}

/// The 256-bit target of `bits`, as 64 hex digits (empty if `bits` is invalid).
pub fn target_hex(bits: u32) -> String {
    target_from_compact(bits).map_or_else(|_| String::new(), |t| hex::encode(t.to_be_bytes::<32>()))
}

/// An output lock.
pub fn lock_json(lock: &OutputLock, network: Network) -> Value {
    let kind = match lock.kind() {
        LockKind::DataCarrier(_) => "data",
        LockKind::P2pqh(_) => "p2pqh",
        LockKind::P2pqms(_) => "p2pqms",
        // [LOCK-6], [LOCK-7]: versions 0x03 and 0x04 have these meanings only on a network that
        // activates them (regtest today); elsewhere they stay reserved ([LOCK-5]).
        LockKind::Reserved
            if lock.version == ltr_primitives::lock::VERSION_P2SLH
                && ltr_consensus::params(network).slh_dsa_activation.is_some() =>
        {
            "p2slh"
        }
        LockKind::Reserved
            if lock.version == ltr_primitives::lock::VERSION_P2HYB
                && ltr_consensus::params(network).slh_dsa_activation.is_some() =>
        {
            "p2hyb"
        }
        LockKind::Reserved => "reserved",
        LockKind::Malformed => "malformed",
    };
    let mut v = json!({
        "version": lock.version,
        "type": kind,
        "program": hex::encode(&lock.program),
    });
    if let Some(addr) = Address::from_lock(lock, network) {
        set(&mut v, "address", json!(addr.to_string()));
    }
    v
}

/// An amount as `{value, units}` members merged into `obj`.
pub fn put_amount(obj: &mut Value, key: &str, a: Amount) {
    set(obj, key, json!(a.to_string()));
    set(obj, format!("{key}_units"), json!(a.units()));
}

/// A transaction.
pub fn tx_json(tx: &Transaction, network: Network) -> Value {
    let vin: Vec<Value> = tx
        .inputs
        .iter()
        .map(|i| {
            let witness: Vec<String> = i.witness.items().iter().map(hex::encode).collect();
            if tx.is_coinbase() {
                json!({ "coinbase": witness.first().cloned().unwrap_or_default(), "sequence": i.sequence })
            } else {
                json!({
                    "txid": i.prevout.txid.to_string(),
                    "vout": i.prevout.vout,
                    "sequence": i.sequence,
                    "witness": witness,
                })
            }
        })
        .collect();
    let vout: Vec<Value> = tx
        .outputs
        .iter()
        .enumerate()
        .map(|(n, o)| {
            let mut v = json!({ "n": n, "lock": lock_json(&o.lock, network) });
            put_amount(&mut v, "value", o.value);
            v
        })
        .collect();
    json!({
        "txid": tx.txid().to_string(),
        "wtxid": tx.wtxid().to_string(),
        "version": tx.version,
        "size": tx.total_size(),
        "vsize": tx.vsize(),
        "weight": tx.weight(),
        "locktime": tx.lock_time,
        "vin": vin,
        "vout": vout,
        "hex": hex::encode(tx.encode()),
    })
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
        block.txs.iter().map(|t| tx_json(t, network)).collect()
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_3_and_4_are_named_only_where_they_are_active() {
        // covers: [LOCK-6], [LOCK-7]
        let lock = |version| OutputLock {
            version,
            program: vec![7; 32],
        };
        let kind = |l: &OutputLock, n| lock_json(l, n)["type"].clone();
        assert_eq!(kind(&lock(3), Network::Regtest), "p2slh");
        assert_eq!(kind(&lock(4), Network::Regtest), "p2hyb");
        for n in [Network::Main, Network::Devnet] {
            assert_eq!(kind(&lock(3), n), "reserved");
            assert_eq!(kind(&lock(4), n), "reserved");
        }
        assert_eq!(kind(&lock(5), Network::Regtest), "reserved");
    }
}
