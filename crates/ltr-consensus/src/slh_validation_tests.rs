//! Valid and invalid cases for P2SLH and hybrid outputs ([LOCK-6], [LOCK-7], [SIG-5], ADR 0016),
//! on regtest (active from genesis) and on main and devnet (not active: [LOCK-5] unchanged).

use ltr_primitives::{Amount, Network, OutPoint, OutputLock, TxOut, Txid, Witness};

use crate::error::ConsensusError as E;
use crate::params::{WitnessRules, params};
use crate::sigcache::SigCache;
use crate::testkit::{TestKey, TestSlhKey, sign_p2hyb, sign_p2pqh, sign_p2slh, spend};
use crate::validation::*;

fn op(i: u8) -> OutPoint {
    OutPoint::new(Txid(ltr_crypto::sha256(&[i])), 0)
}

fn out(lock: OutputLock, units: u64) -> TxOut {
    TxOut {
        value: Amount::from_units(units),
        lock,
    }
}

fn regtest() -> ltr_primitives::BlockHash {
    params(Network::Regtest).genesis_hash
}

#[test]
fn lock6_p2slh_spend_on_regtest() {
    // covers: [LOCK-6] [SIG-5] [BLK-12]
    let g = regtest();
    let k = TestSlhKey::new(1);
    let pay = TestKey::new(1);
    let spent = vec![out(k.lock(), 100)];
    let mut tx = spend(&[op(1)], vec![pay.out(90)]);
    sign_p2slh(&mut tx, 0, &k, &spent, g);
    assert_eq!(verify_tx_witnesses(&tx, &spent, g), Ok(()));

    let bad = |reason| Err(E::BadP2slhWitness { input: 0, reason });
    // Another network's genesis: the sighash differs ([SIG-1]); there it is anyone-can-spend.
    assert_eq!(
        verify_tx_witnesses_with(&tx, &spent, params(Network::Devnet).genesis_hash, {
            WitnessRules {
                slh_dsa: true,
                ..WitnessRules::BASE
            }
        }),
        Err(E::BadSlhSignature { input: 0 })
    );
    // An output changed after signing.
    let mut changed = tx.clone();
    changed.outputs[0] = pay.out(89);
    assert_eq!(
        verify_tx_witnesses(&changed, &spent, g),
        Err(E::BadSlhSignature { input: 0 })
    );
    // A different spent amount.
    assert_eq!(
        verify_tx_witnesses(&tx, &[out(k.lock(), 101)], g),
        Err(E::BadSlhSignature { input: 0 })
    );
    // The wrong key for the output.
    let mut wrong = spend(&[op(1)], vec![pay.out(90)]);
    sign_p2slh(&mut wrong, 0, &TestSlhKey::new(2), &spent, g);
    assert_eq!(
        verify_tx_witnesses(&wrong, &spent, g),
        bad("public key does not match the output")
    );
    // Sizes are exact.
    let mut long_sig = tx.clone();
    long_sig.inputs[0].witness.0[1].push(0);
    assert_eq!(
        verify_tx_witnesses(&long_sig, &spent, g),
        bad("signature must be 7,856 bytes")
    );
    let mut short_pk = tx.clone();
    short_pk.inputs[0].witness.0[0].pop();
    assert_eq!(
        verify_tx_witnesses(&short_pk, &spent, g),
        bad("public key must be 32 bytes")
    );
    // Item count.
    for items in [
        vec![],
        vec![vec![0; 32]],
        [
            tx.inputs[0].witness.0.clone(),
            tx.inputs[0].witness.0.clone(),
        ]
        .concat(),
    ] {
        let mut t = tx.clone();
        t.inputs[0].witness = Witness(items);
        assert_eq!(
            verify_tx_witnesses(&t, &spent, g),
            bad("witness must be [public key, signature]")
        );
    }
    // An ML-DSA witness does not spend a P2SLH output.
    let mut ml = spend(&[op(1)], vec![pay.out(90)]);
    sign_p2pqh(&mut ml, 0, &pay, &spent, g);
    assert!(matches!(
        verify_tx_witnesses(&ml, &spent, g),
        Err(E::BadP2slhWitness { .. })
    ));
    // A program that is not 32 bytes (creatable at any height: [LOCK-4] does not cover 0x03)
    // matches no key.
    let odd = vec![out(
        OutputLock {
            version: 0x03,
            program: k.lock().program[..31].to_vec(),
        },
        100,
    )];
    let mut t = spend(&[op(1)], vec![pay.out(90)]);
    sign_p2slh(&mut t, 0, &k, &odd, g);
    assert_eq!(
        verify_tx_witnesses(&t, &odd, g),
        bad("public key does not match the output")
    );
}

#[test]
fn lock7_hybrid_spend_on_regtest() {
    // covers: [LOCK-7] [SIG-2] [SIG-5] [BLK-12]
    let g = regtest();
    let ml = TestKey::new(3);
    let slh = TestSlhKey::new(3);
    let spent = vec![out(slh.hybrid_lock(&ml), 100)];
    let mut tx = spend(&[op(1)], vec![ml.out(90)]);
    sign_p2hyb(&mut tx, 0, &ml, &slh, &spent, g);
    assert_eq!(verify_tx_witnesses(&tx, &spent, g), Ok(()));

    let bad = |reason| Err(E::BadHybridWitness { input: 0, reason });
    // Each signature on its own is not enough: a bad ML-DSA or a bad SLH-DSA signature fails.
    let mut bad_ml = tx.clone();
    bad_ml.inputs[0].witness.0[2][100] ^= 1;
    assert_eq!(
        verify_tx_witnesses(&bad_ml, &spent, g),
        Err(E::BadSignature { input: 0 })
    );
    let mut bad_slh = tx.clone();
    bad_slh.inputs[0].witness.0[3][5_000] ^= 1;
    assert_eq!(
        verify_tx_witnesses(&bad_slh, &spent, g),
        Err(E::BadSlhSignature { input: 0 })
    );
    // Both signatures must be over this input's sighash: signatures for another transaction fail.
    let mut other = spend(&[op(1)], vec![ml.out(80)]);
    sign_p2hyb(&mut other, 0, &ml, &slh, &spent, g);
    let mut mixed = tx.clone();
    mixed.inputs[0].witness.0[3] = other.inputs[0].witness.0[3].clone();
    assert_eq!(
        verify_tx_witnesses(&mixed, &spent, g),
        Err(E::BadSlhSignature { input: 0 })
    );
    // The keys are bound by the program, in order.
    let mut swapped = spend(&[op(1)], vec![ml.out(90)]);
    sign_p2hyb(&mut swapped, 0, &TestKey::new(4), &slh, &spent, g);
    assert_eq!(
        verify_tx_witnesses(&swapped, &spent, g),
        bad("public keys do not match the output")
    );
    let mut reordered = tx.clone();
    reordered.inputs[0].witness.0.swap(2, 3);
    assert_eq!(
        verify_tx_witnesses(&reordered, &spent, g),
        bad("ML-DSA signature must be 3,309 bytes")
    );
    // Exact sizes and item count.
    let cases: [(usize, &str); 4] = [
        (0, "ML-DSA public key must be 1,952 bytes"),
        (1, "SLH-DSA public key must be 32 bytes"),
        (2, "ML-DSA signature must be 3,309 bytes"),
        (3, "SLH-DSA signature must be 7,856 bytes"),
    ];
    for (item, reason) in cases {
        let mut t = tx.clone();
        t.inputs[0].witness.0[item].push(0);
        assert_eq!(verify_tx_witnesses(&t, &spent, g), bad(reason), "{item}");
    }
    let mut three = tx.clone();
    three.inputs[0].witness.0.pop();
    assert_eq!(
        verify_tx_witnesses(&three, &spent, g),
        bad("witness must be [ML-DSA key, SLH-DSA key, ML-DSA signature, SLH-DSA signature]")
    );
    // A P2SLH witness of the same SLH key does not spend the hybrid output.
    let mut slh_only = spend(&[op(1)], vec![ml.out(90)]);
    sign_p2slh(&mut slh_only, 0, &slh, &spent, g);
    assert!(matches!(
        verify_tx_witnesses(&slh_only, &spent, g),
        Err(E::BadHybridWitness { .. })
    ));
}

#[test]
fn lock5_versions_3_and_4_stay_anyone_can_spend_on_main_and_devnet() {
    // covers: [LOCK-5] [LOCK-6] [LOCK-7]
    let k = TestSlhKey::new(5);
    let ml = TestKey::new(5);
    for n in [Network::Main, Network::Devnet] {
        let g = params(n).genesis_hash;
        for lock in [k.lock(), k.hybrid_lock(&ml)] {
            let spent = vec![out(lock, 100)];
            // No witness at all, and an arbitrary one: both valid, as today.
            let mut tx = spend(&[op(1)], vec![ml.out(90)]);
            assert_eq!(verify_tx_witnesses(&tx, &spent, g), Ok(()), "{n}");
            tx.inputs[0].witness = Witness(vec![b"anything".to_vec()]);
            assert_eq!(verify_tx_witnesses(&tx, &spent, g), Ok(()), "{n}");
        }
    }
    // The same spends on regtest are checked.
    let g = regtest();
    let tx = spend(&[op(1)], vec![ml.out(90)]);
    assert!(matches!(
        verify_tx_witnesses(&tx, &[out(k.lock(), 100)], g),
        Err(E::BadP2slhWitness { .. })
    ));
    assert!(matches!(
        verify_tx_witnesses(&tx, &[out(k.hybrid_lock(&ml), 100)], g),
        Err(E::BadHybridWitness { .. })
    ));
    // Versions 6 and above stay anyone-can-spend on regtest too (version 5 is a policy tree
    // there, [PT-TREE]: `ptree_validation_tests`).
    let v6 = vec![out(
        OutputLock {
            version: 6,
            program: vec![0; 32],
        },
        100,
    )];
    assert_eq!(verify_tx_witnesses(&tx, &v6, g), Ok(()));
    // Explicit rules: BASE treats 0x03 as reserved even with regtest's genesis.
    assert_eq!(
        verify_tx_witnesses_with(&tx, &[out(k.lock(), 100)], g, WitnessRules::BASE),
        Ok(())
    );
}

#[test]
fn lock4_does_not_cover_versions_3_and_4_creation_is_valid_where_active() {
    // covers: [LOCK-4] [LOCK-6] [LOCK-7]
    // [LOCK-4] applies to versions 0x01 and 0x02 only. Creating a version 0x03 or 0x04 output
    // with a program of any length up to 80 bytes is valid by consensus on every network and at
    // every height, before and after activation; only spending it is checked where active.
    let ml = TestKey::new(6);
    let k = TestSlhKey::new(6);
    for n in [Network::Regtest, Network::Main, Network::Devnet] {
        let p = params(n);
        for version in [0x03, 0x04] {
            for len in [0usize, 1, 31, 33, 64, 80] {
                let lock = OutputLock {
                    version,
                    program: vec![0xAB; len],
                };
                let tx = spend(&[op(1)], vec![out(lock, 1_000)]);
                assert_eq!(
                    check_transaction(&tx, p.max_block_weight),
                    Ok(()),
                    "{n} v{version} {len} B"
                );
            }
        }
    }
    // The same lengths for 0x01 and 0x02 are invalid ([LOCK-4]).
    for version in [0x01, 0x02] {
        for len in [0usize, 31, 33, 80] {
            let lock = OutputLock {
                version,
                program: vec![0xAB; len],
            };
            let tx = spend(&[op(1)], vec![out(lock, 1_000)]);
            assert_eq!(
                check_transaction(&tx, params(Network::Regtest).max_block_weight),
                Err(E::MalformedLock),
                "v{version} {len} B"
            );
        }
    }
    // Where active, such an output is created by a valid, signed transaction, and a spend of it
    // never verifies ([LOCK-6], [LOCK-7]): it is unspendable, not invalid.
    let g = regtest();
    assert!(params(Network::Regtest).witness_rules(1).slh_dsa);
    let funding = vec![ml.out(10_000)];
    for (version, short) in [(0x03, k.lock()), (0x04, k.hybrid_lock(&ml))] {
        let odd = OutputLock {
            version,
            program: short.program[..31].to_vec(),
        };
        let mut create = spend(&[op(2)], vec![out(odd.clone(), 9_000)]);
        sign_p2pqh(&mut create, 0, &ml, &funding, g);
        assert_eq!(
            check_transaction(&create, params(Network::Regtest).max_block_weight),
            Ok(())
        );
        assert_eq!(verify_tx_witnesses(&create, &funding, g), Ok(()));
        let spent = vec![out(odd, 9_000)];
        let mut take = spend(&[op(3)], vec![ml.out(8_000)]);
        if version == 0x03 {
            sign_p2slh(&mut take, 0, &k, &spent, g);
        } else {
            sign_p2hyb(&mut take, 0, &ml, &k, &spent, g);
        }
        assert!(verify_tx_witnesses(&take, &spent, g).is_err(), "v{version}");
    }
}

#[test]
fn mixed_inputs_name_the_failing_input() {
    // covers: [LOCK-2] [LOCK-6] [LOCK-7]
    let g = regtest();
    let ml = TestKey::new(6);
    let slh = TestSlhKey::new(6);
    let spent = vec![
        ml.out(100),
        out(slh.lock(), 100),
        out(slh.hybrid_lock(&ml), 100),
    ];
    let mut tx = spend(&[op(1), op(2), op(3)], vec![ml.out(250)]);
    sign_p2pqh(&mut tx, 0, &ml, &spent, g);
    sign_p2slh(&mut tx, 1, &slh, &spent, g);
    sign_p2hyb(&mut tx, 2, &ml, &slh, &spent, g);
    assert_eq!(verify_tx_witnesses(&tx, &spent, g), Ok(()));
    // The error names the failing input.
    let mut bad = tx.clone();
    bad.inputs[2].witness.0[3][0] ^= 1;
    assert_eq!(
        verify_tx_witnesses(&bad, &spent, g),
        Err(E::BadSlhSignature { input: 2 })
    );
}

#[test]
fn the_signature_cache_applies_the_networks_rules() {
    // covers: [POL-10] [LOCK-6]
    let g = regtest();
    let k = TestSlhKey::new(7);
    let pay = TestKey::new(7);
    let spent = vec![out(k.lock(), 100)];
    let mut tx = spend(&[op(1)], vec![pay.out(90)]);
    sign_p2slh(&mut tx, 0, &k, &spent, g);
    let cache = SigCache::default();
    cache
        .verify_and_store(&tx, &spent, g, params(Network::Regtest).witness_rules(1))
        .expect("valid");
    cache
        .verify_for_block(&tx, &spent, g, params(Network::Regtest).witness_rules(1))
        .expect("hit");
    // A forged SLH-DSA signature is caught on regtest, with or without the cache.
    let mut forged = tx.clone();
    forged.inputs[0].witness.0[1][9] ^= 1;
    assert_eq!(
        cache.verify_for_block(
            &forged,
            &spent,
            g,
            params(Network::Regtest).witness_rules(1)
        ),
        Err(E::BadSlhSignature { input: 0 })
    );
    assert_eq!(
        cache.verify_and_store(
            &forged,
            &spent,
            g,
            params(Network::Regtest).witness_rules(1)
        ),
        Err(E::BadSlhSignature { input: 0 })
    );
    // The same forged spend is valid on main, where version 0x03 is still reserved.
    let main = params(Network::Main).genesis_hash;
    assert_eq!(
        cache.verify_and_store(
            &forged,
            &spent,
            main,
            params(Network::Main).witness_rules(1)
        ),
        Ok(())
    );
}

#[test]
fn slh_error_ids_match_messages() {
    for e in [
        E::BadP2slhWitness {
            input: 0,
            reason: "x",
        },
        E::BadHybridWitness {
            input: 0,
            reason: "x",
        },
        E::BadSlhSignature { input: 0 },
    ] {
        assert!(e.to_string().starts_with(&format!("[{}]", e.rule())), "{e}");
        assert!(e.is_witness_failure(), "{e}");
        assert!(
            !e.depends_on_tip() && !e.is_mutation() && e.is_permanent(),
            "{e}"
        );
    }
}
