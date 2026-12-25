//! JSON views of transactions, locks and amounts. Amounts appear twice: `value` as an exact
//! decimal string ("50.00000000", never a float) and `units` as an integer.

use ltr_consensus::WitnessRules;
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

/// An output lock, named by the witness `rules` of the next block: the first one that could spend it.
pub fn lock_json(lock: &OutputLock, network: Network, rules: WitnessRules) -> Value {
    let kind = match lock.kind() {
        LockKind::DataCarrier(_) => "data",
        LockKind::P2pqh(_) => "p2pqh",
        LockKind::P2pqms(_) => "p2pqms",
        // [LOCK-6], [LOCK-7]: versions 0x03 and 0x04 have these meanings only from the network's
        // activation height; below it, and where none is set, they are reserved ([LOCK-5]), which is
        // anyone-can-spend and must never read as a savings lock.
        LockKind::Reserved
            if rules.slh_dsa && lock.version == ltr_primitives::lock::VERSION_P2SLH =>
        {
            "p2slh"
        }
        LockKind::Reserved
            if rules.slh_dsa && lock.version == ltr_primitives::lock::VERSION_P2HYB =>
        {
            "p2hyb"
        }
        // [PT-TREE]: version 0x05 is a policy tree from its own activation height (genesis, on every
        // network); below it, it is reserved ([LOCK-5]).
        LockKind::Reserved
            if rules.policy_tree && lock.version == ltr_primitives::lock::VERSION_POLICY_TREE =>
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

/// A transaction, its locks named by the witness `rules` of the next block ([`lock_json`]).
pub fn tx_json(tx: &Transaction, network: Network, rules: WitnessRules) -> Value {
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
            let mut v = json!({ "n": n, "lock": lock_json(&o.lock, network, rules) });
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
    use ltr_consensus::testkit::private_network;

    /// The name of `lock` on `network`, for this release's next block after genesis.
    fn kind(lock: &OutputLock, network: Network) -> Value {
        let rules = ltr_consensus::params(network).witness_rules(1);
        lock_json(lock, network, rules)["type"].clone()
    }

    #[test]
    fn versions_3_and_4_are_named_only_where_they_are_active() {
        // covers: [LOCK-6], [LOCK-7]
        let lock = |version| OutputLock {
            version,
            program: vec![7; 32],
        };
        assert_eq!(kind(&lock(3), Network::Regtest), "p2slh");
        assert_eq!(kind(&lock(4), Network::Regtest), "p2hyb");
        for n in [Network::Main, Network::Devnet] {
            assert_eq!(kind(&lock(3), n), "reserved");
            assert_eq!(kind(&lock(4), n), "reserved");
        }
        // Where a later height activates them: anyone-can-spend, so reserved, up to the block before.
        let later = private_network(Network::Devnet, Some(500));
        for (height, names) in [(499, ["reserved"; 2]), (500, ["p2slh", "p2hyb"])] {
            let rules = later.witness_rules(height);
            for (version, name) in [3, 4].into_iter().zip(names) {
                let v = lock_json(&lock(version), Network::Devnet, rules);
                assert_eq!(v["type"], name, "version {version} for block {height}");
            }
        }
    }

    #[test]
    fn version_5_is_a_policy_tree_only_where_it_is_active() {
        // covers: [PT-TREE]
        let lock = |version| OutputLock {
            version,
            program: vec![7; 32],
        };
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
        let v = lock_json(&lock(5), Network::Regtest, WitnessRules::BASE);
        assert_eq!((&v["version"], &v["type"]), (&json!(5), &json!("reserved")));
    }
}
