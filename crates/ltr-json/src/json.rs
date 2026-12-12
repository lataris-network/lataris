//! JSON views of transactions, locks and amounts. Amounts appear twice: `value` as an exact
//! decimal string ("50.00000000", never a float) and `units` as an integer.

use ltr_consensus::pow::target_from_compact;
use ltr_primitives::encode::Encode;
use ltr_primitives::{Address, Amount, LockKind, Network, OutputLock, Transaction};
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
        // [PT-TREE]: version 0x05 is a policy tree on a network that activates it (every network,
        // from genesis); elsewhere it stays reserved ([LOCK-5]).
        LockKind::Reserved
            if lock.version == ltr_primitives::lock::VERSION_POLICY_TREE
                && ltr_consensus::params(network)
                    .policy_tree_activation
                    .is_some() =>
        {
            "p2pt"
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
    }

    #[test]
    fn version_5_is_a_policy_tree_only_where_it_is_active() {
        // covers: [PT-TREE]
        let lock = |version| OutputLock {
            version,
            program: vec![7; 32],
        };
        let kind = |l: &OutputLock, n| lock_json(l, n)["type"].clone();
        let active = |n| ltr_consensus::params(n).policy_tree_activation.is_some();
        // Every network activates it at genesis (SPEC §6.1).
        for n in [Network::Main, Network::Devnet, Network::Regtest] {
            assert!(active(n), "{n:?}");
        }
        for n in [Network::Main, Network::Devnet, Network::Regtest] {
            let want = if active(n) { "p2pt" } else { "reserved" };
            assert_eq!(kind(&lock(5), n), want, "{n:?}");
        }
        assert_eq!(kind(&lock(6), Network::Regtest), "reserved");
        // The program is shown whatever the kind is called.
        assert_eq!(lock_json(&lock(5), Network::Regtest)["version"], 5);
    }
}
