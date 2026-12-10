//! Valid and invalid cases for every consensus rule enforced in `validation.rs`.
//! Each test names the rules it covers (`covers:`), which `tests/rule_coverage.rs` checks.

use ltr_primitives::{Amount, Network, OutPoint, OutputLock, SEQUENCE_FINAL, Txid, Witness};

use crate::coin::Coin;
use crate::error::ConsensusError as E;
use crate::params::{MAX_BLOCK_WEIGHT, params};
use crate::testkit::{TestKey, build_block, coinbase, finalize, mine, sign_p2pqh, spend};
use crate::validation::*;

fn op(i: u8) -> OutPoint {
    OutPoint::new(Txid(ltr_crypto::sha256(&[i])), 0)
}

fn coin(key: &TestKey, units: u64, height: u32, is_coinbase: bool) -> Coin {
    Coin {
        output: key.out(units),
        height,
        is_coinbase,
    }
}

fn regtest() -> &'static crate::Params {
    params(Network::Regtest)
}

// ------------------------------- transactions -------------------------------

#[test]
fn tx3_inputs_and_outputs_required() {
    // covers: [TX-3]
    let k = TestKey::new(1);
    assert_eq!(
        check_transaction(&spend(&[], vec![k.out(1)]), MAX_BLOCK_WEIGHT),
        Err(E::NoInputs)
    );
    assert_eq!(
        check_transaction(&spend(&[op(1)], vec![]), MAX_BLOCK_WEIGHT),
        Err(E::NoOutputs)
    );
    assert_eq!(
        check_transaction(&spend(&[op(1)], vec![k.out(1)]), MAX_BLOCK_WEIGHT),
        Ok(())
    );
}

#[test]
fn tx4_money_range() {
    // covers: [TX-4]
    let k = TestKey::new(1);
    let max = ltr_primitives::MAX_MONEY;
    assert_eq!(
        check_transaction(&spend(&[op(1)], vec![k.out(max)]), MAX_BLOCK_WEIGHT),
        Ok(())
    );
    assert_eq!(
        check_transaction(&spend(&[op(1)], vec![k.out(max + 1)]), MAX_BLOCK_WEIGHT),
        Err(E::OutputTooLarge)
    );
    assert_eq!(
        check_transaction(
            &spend(&[op(1)], vec![k.out(max), k.out(1)]),
            MAX_BLOCK_WEIGHT
        ),
        Err(E::OutputSumTooLarge)
    );
}

#[test]
fn tx10_any_version_is_valid_by_consensus() {
    // covers: [TX-10]
    let k = TestKey::new(1);
    for version in [0, 1, 2, 3, u32::MAX] {
        let mut tx = spend(&[op(1)], vec![k.out(1)]);
        tx.version = version;
        assert_eq!(
            check_transaction(&tx, MAX_BLOCK_WEIGHT),
            Ok(()),
            "version {version}"
        );
    }
}

#[test]
fn tx5_no_duplicate_inputs() {
    // covers: [TX-5]
    let k = TestKey::new(1);
    assert_eq!(
        check_transaction(&spend(&[op(1), op(1)], vec![k.out(1)]), MAX_BLOCK_WEIGHT),
        Err(E::DuplicateInput(op(1)))
    );
    assert_eq!(
        check_transaction(&spend(&[op(1), op(2)], vec![k.out(1)]), MAX_BLOCK_WEIGHT),
        Ok(())
    );
}

#[test]
fn tx6_coinbase_shape() {
    // covers: [TX-6]
    let k = TestKey::new(1);
    assert_eq!(
        check_transaction(&coinbase(5, vec![k.out(1)], &[0; 100]), MAX_BLOCK_WEIGHT),
        Ok(())
    );
    assert!(matches!(
        check_transaction(&coinbase(5, vec![k.out(1)], &[0; 101]), MAX_BLOCK_WEIGHT),
        Err(E::BadCoinbase(_))
    ));
    let mut two_items = coinbase(5, vec![k.out(1)], b"x");
    two_items.inputs[0].witness = Witness(vec![vec![], vec![]]);
    assert!(matches!(
        check_transaction(&two_items, MAX_BLOCK_WEIGHT),
        Err(E::BadCoinbase(_))
    ));
    let mut seq = coinbase(5, vec![k.out(1)], b"x");
    seq.inputs[0].sequence = 0;
    assert!(matches!(
        check_transaction(&seq, MAX_BLOCK_WEIGHT),
        Err(E::BadCoinbase(_))
    ));
    // A null prevout in a non-coinbase.
    assert_eq!(
        check_transaction(
            &spend(&[op(1), OutPoint::NULL], vec![k.out(1)]),
            MAX_BLOCK_WEIGHT
        ),
        Err(E::NullPrevout)
    );
}

#[test]
fn lock1_lock4_output_locks() {
    // covers: [LOCK-1] [LOCK-4]
    let k = TestKey::new(1);
    let data = |v| ltr_primitives::TxOut {
        value: Amount::from_units(v),
        lock: OutputLock::data(b"memo").expect("short"),
    };
    assert_eq!(
        check_transaction(&spend(&[op(1)], vec![k.out(1), data(0)]), MAX_BLOCK_WEIGHT),
        Ok(())
    );
    assert_eq!(
        check_transaction(&spend(&[op(1)], vec![data(1)]), MAX_BLOCK_WEIGHT),
        Err(E::DataCarrierValue)
    );
    let malformed = ltr_primitives::TxOut {
        value: Amount::from_units(1),
        lock: OutputLock {
            version: 1,
            program: vec![0; 20],
        },
    };
    assert_eq!(
        check_transaction(&spend(&[op(1)], vec![malformed]), MAX_BLOCK_WEIGHT),
        Err(E::MalformedLock)
    );
}

#[test]
fn tx2_weight_limit() {
    // covers: [TX-2] [BLK-4]
    let k = TestKey::new(1);
    let tx = spend(&[op(1)], vec![k.out(1)]);
    let w = tx.weight();
    assert_eq!(check_transaction(&tx, w), Ok(()));
    assert_eq!(check_transaction(&tx, w - 1), Err(E::TxTooHeavy(w)));
}

#[test]
fn tx7_coinbase_height() {
    // covers: [TX-7]
    let p = regtest();
    let k = TestKey::new(1);
    let block = build_block(
        p,
        &p.genesis.header,
        1,
        p.genesis.header.time + 1,
        &k.lock(),
        Amount::ZERO,
        vec![],
    );
    let ctx = HeaderContext {
        height: 1,
        expected_bits: p.pow_limit_bits,
        parent_mtp: 0,
    };
    assert_eq!(check_block_contextual(&block, &ctx), Ok(()));
    let ctx2 = HeaderContext { height: 2, ..ctx };
    assert_eq!(
        check_block_contextual(&block, &ctx2),
        Err(E::CoinbaseHeight {
            expected: 2,
            found: 1
        })
    );
}

#[test]
fn tx8_finality() {
    // covers: [TX-8] [BLK-9]
    let k = TestKey::new(1);
    let mut tx = spend(&[op(1)], vec![k.out(1)]);
    tx.inputs[0].sequence = 0;
    tx.lock_time = 100; // height lock
    assert!(
        !is_final(&tx, 100, 0),
        "locked until a block above height 100"
    );
    assert!(is_final(&tx, 101, 0));
    tx.lock_time = 600_000_000; // time lock
    assert!(!is_final(&tx, 1, 600_000_000));
    assert!(is_final(&tx, 1, 600_000_001));
    tx.inputs[0].sequence = SEQUENCE_FINAL; // final sequences disable the lock
    assert!(is_final(&tx, 1, 0));
}

#[test]
fn tx9_relative_locks() {
    // covers: [TX-9]
    let k = TestKey::new(1);
    let mut tx = spend(&[op(1)], vec![k.out(1)]);
    let c = coin(&k, 10, 50, false);
    // Height: spendable 10 blocks after the coin (at height 60).
    tx.inputs[0].sequence = 10;
    let lock = sequence_lock(&tx, std::slice::from_ref(&c), |_| 0);
    assert!(!sequence_lock_satisfied(lock, 59, 0));
    assert!(sequence_lock_satisfied(lock, 60, 0));
    // Time: 2 × 512 s after the MTP of the block before the coin's block.
    tx.inputs[0].sequence = SEQUENCE_TYPE_FLAG | 2;
    let lock = sequence_lock(&tx, std::slice::from_ref(&c), |h| {
        assert_eq!(h, 49);
        1_000_000
    });
    assert!(!sequence_lock_satisfied(lock, 1000, 1_000_000 + 1023));
    assert!(sequence_lock_satisfied(lock, 1000, 1_000_000 + 1024));
    // Disabled by bit 31, and ignored for version 1.
    tx.inputs[0].sequence = SEQUENCE_DISABLE_FLAG | 0xC350;
    assert!(sequence_lock_satisfied(
        sequence_lock(&tx, std::slice::from_ref(&c), |_| 0),
        1,
        0
    ));
    tx.inputs[0].sequence = 50_000;
    tx.version = 1;
    assert!(sequence_lock_satisfied(
        sequence_lock(&tx, std::slice::from_ref(&c), |_| 0),
        1,
        0
    ));
}

#[test]
fn blk10_blk11_inputs() {
    // covers: [BLK-10] [BLK-11]
    let k = TestKey::new(1);
    let tx = spend(&[op(1)], vec![k.out(90)]);
    // Fee 10.
    assert_eq!(
        check_tx_inputs(&tx, &[coin(&k, 100, 5, false)], 6, 100),
        Ok(Amount::from_units(10))
    );
    // Outputs exceed inputs.
    assert_eq!(
        check_tx_inputs(&tx, &[coin(&k, 89, 5, false)], 6, 100),
        Err(E::InsufficientInputs(tx.txid()))
    );
    // Coinbase maturity: created at 5, spendable at 105.
    assert_eq!(
        check_tx_inputs(&tx, &[coin(&k, 100, 5, true)], 104, 100),
        Err(E::ImmatureCoinbase(op(1)))
    );
    assert_eq!(
        check_tx_inputs(&tx, &[coin(&k, 100, 5, true)], 105, 100),
        Ok(Amount::from_units(10))
    );
}

#[test]
fn blk10_main_maturity_is_1000_blocks() {
    // covers: [BLK-10] (ADR 0011: main's coinbase maturity, c + 999 immature, c + 1000 spendable)
    let main = params(Network::Main);
    assert_eq!(main.coinbase_maturity, 1_000);
    let k = TestKey::new(1);
    let tx = spend(&[op(1)], vec![k.out(90)]);
    let c = 50_000;
    assert_eq!(
        check_tx_inputs(
            &tx,
            &[coin(&k, 100, c, true)],
            c + 999,
            main.coinbase_maturity
        ),
        Err(E::ImmatureCoinbase(op(1)))
    );
    assert_eq!(
        check_tx_inputs(
            &tx,
            &[coin(&k, 100, c, true)],
            c + 1_000,
            main.coinbase_maturity
        ),
        Ok(Amount::from_units(10))
    );
}

#[test]
fn blk4_main_weight_limit_exactly() {
    // covers: [BLK-4] (ADR 0011 amendment 1: main's 800,000 WU, at the limit and one over)
    // Regtest's easy proof of work with main's weight limit: check_block reads only the limit.
    let mut p = regtest().clone();
    p.max_block_weight = params(Network::Main).max_block_weight;
    assert_eq!(p.max_block_weight, 800_000);
    let k = TestKey::new(1);
    let at = |target: u64| {
        // A transaction padded with witness bytes (1 WU each; check_block does not verify them),
        // the last item resized until the block weighs exactly `target`.
        let mut block = build_block(
            &p,
            &p.genesis.header,
            1,
            p.genesis.header.time + 1,
            &k.lock(),
            Amount::ZERO,
            vec![spend(&[op(1)], vec![k.out(1)])],
        );
        block.txs[1].inputs[0].witness = Witness(vec![vec![7u8; 40_000]; 19]);
        block.txs[1].inputs[0].witness.0.push(Vec::new());
        for _ in 0..8 {
            let w = block.weight();
            if w == target {
                break;
            }
            let last = block.txs[1].inputs[0].witness.0.last_mut().expect("item");
            let len = i64::try_from(last.len()).expect("len") + i64::try_from(target).expect("t")
                - i64::try_from(w).expect("w");
            last.resize(usize::try_from(len.max(0)).expect("len"), 7);
        }
        finalize(&mut block);
        mine(&mut block);
        block
    };
    let exact = at(p.max_block_weight);
    let over = at(p.max_block_weight + 1);
    assert_eq!(
        exact.weight(),
        p.max_block_weight,
        "padding reaches the limit exactly"
    );
    assert_eq!(over.weight(), p.max_block_weight + 1);
    assert_eq!(check_block(&exact, &p), Ok(()));
    assert_eq!(
        check_block(&over, &p),
        Err(E::BlockTooHeavy(p.max_block_weight + 1))
    );
}

// ------------------------------- witnesses -------------------------------

#[test]
fn lock2_p2pqh_witness_and_signature() {
    // covers: [LOCK-2] [SIG-1] [SIG-2] [SIG-3] [SIG-4]
    let p = regtest();
    let k = TestKey::new(1);
    let spent = vec![k.out(100)];
    let mut tx = spend(&[op(1)], vec![k.out(90)]);
    sign_p2pqh(&mut tx, 0, &k, &spent, p.genesis_hash);
    assert_eq!(verify_tx_witnesses(&tx, &spent, p.genesis_hash), Ok(()));

    // A different network's genesis (replay protection).
    assert_eq!(
        verify_tx_witnesses(&tx, &spent, params(Network::Devnet).genesis_hash),
        Err(E::BadSignature { input: 0 })
    );
    // Changing the spent amount the signer committed to.
    assert_eq!(
        verify_tx_witnesses(&tx, &[k.out(101)], p.genesis_hash),
        Err(E::BadSignature { input: 0 })
    );
    // Changing an output after signing.
    let mut changed = tx.clone();
    changed.outputs[0] = k.out(89);
    assert_eq!(
        verify_tx_witnesses(&changed, &spent, p.genesis_hash),
        Err(E::BadSignature { input: 0 })
    );
    // Wrong key for the output.
    let other = TestKey::new(2);
    let mut wrong = spend(&[op(1)], vec![k.out(90)]);
    sign_p2pqh(&mut wrong, 0, &other, &spent, p.genesis_hash);
    assert!(matches!(
        verify_tx_witnesses(&wrong, &spent, p.genesis_hash),
        Err(E::BadP2pqhWitness { .. })
    ));
    // Signature with a trailing sighash byte (3,310 bytes) is invalid.
    let mut long = tx.clone();
    long.inputs[0].witness.0[1].push(1);
    assert!(matches!(
        verify_tx_witnesses(&long, &spent, p.genesis_hash),
        Err(E::BadP2pqhWitness { .. })
    ));
    // Wrong item count.
    let mut three = tx.clone();
    three.inputs[0].witness.0.push(vec![]);
    assert!(matches!(
        verify_tx_witnesses(&three, &spent, p.genesis_hash),
        Err(E::BadP2pqhWitness { .. })
    ));
}

#[test]
fn lock3_multisig() {
    // covers: [LOCK-3]
    use ltr_crypto::TX_SIGNING_CONTEXT;
    use ltr_primitives::{MultisigPolicy, SighashCache, TxOut};
    let p = regtest();
    let keys: Vec<_> = (1..=3).map(TestKey::new).collect();
    let policy =
        MultisigPolicy::new(2, keys.iter().map(|k| k.pk.clone()).collect()).expect("policy");
    let spent = vec![TxOut {
        value: Amount::from_units(100),
        lock: OutputLock::p2pqms(&policy),
    }];
    let mut tx = spend(&[op(1)], vec![keys[0].out(90)]);
    let msg = SighashCache::new(&tx, &spent, p.genesis_hash)
        .expect("c")
        .sighash(0)
        .expect("i");
    let sig = |i: usize| {
        keys[i]
            .sk
            .sign(msg.as_bytes(), TX_SIGNING_CONTEXT)
            .expect("s")
            .as_bytes()
            .to_vec()
    };
    let set = |tx: &mut ltr_primitives::Transaction, slots: Vec<Vec<u8>>| {
        let mut items = vec![policy.to_bytes()];
        items.extend(slots);
        tx.inputs[0].witness = Witness(items);
    };

    set(&mut tx, vec![sig(0), vec![], sig(2)]);
    assert_eq!(verify_tx_witnesses(&tx, &spent, p.genesis_hash), Ok(()));
    // Only one signature.
    set(&mut tx, vec![sig(0), vec![], vec![]]);
    assert!(matches!(
        verify_tx_witnesses(&tx, &spent, p.genesis_hash),
        Err(E::BadMultisigWitness { .. })
    ));
    // Three signatures where exactly two are required.
    set(&mut tx, vec![sig(0), sig(1), sig(2)]);
    assert!(matches!(
        verify_tx_witnesses(&tx, &spent, p.genesis_hash),
        Err(E::BadMultisigWitness { .. })
    ));
    // Signature in the wrong slot.
    set(&mut tx, vec![sig(1), sig(0), vec![]]);
    assert_eq!(
        verify_tx_witnesses(&tx, &spent, p.genesis_hash),
        Err(E::BadSignature { input: 0 })
    );
    // Missing slot.
    set(&mut tx, vec![sig(0), sig(1)]);
    assert!(matches!(
        verify_tx_witnesses(&tx, &spent, p.genesis_hash),
        Err(E::BadMultisigWitness { .. })
    ));
}

#[test]
fn lock3_policy_keys_must_be_distinct() {
    // covers: [LOCK-3]
    use ltr_crypto::TX_SIGNING_CONTEXT;
    use ltr_crypto::hash::{Tag, tagged_hash};
    use ltr_primitives::{SighashCache, Transaction, TxOut};
    let p = regtest();
    let keys: Vec<_> = (0..=3).map(TestKey::new).collect();
    // Spend an output committing to policy `m`-of-`policy` (key numbers, encoded by hand so
    // that a key may repeat), signed in the slots `signed` by the key in each slot.
    let check = |m: u8, policy: &[usize], signed: &[usize]| {
        let mut bytes = vec![m, u8::try_from(policy.len()).expect("n")];
        for &k in policy {
            bytes.extend_from_slice(keys[k].pk.as_bytes());
        }
        let spent = vec![TxOut {
            value: Amount::from_units(100),
            lock: OutputLock {
                version: 2,
                program: tagged_hash(Tag::P2pqms, &bytes).as_bytes().to_vec(),
            },
        }];
        let mut tx: Transaction = spend(&[op(1)], vec![keys[0].out(90)]);
        let msg = SighashCache::new(&tx, &spent, p.genesis_hash)
            .expect("c")
            .sighash(0)
            .expect("i");
        let mut items = vec![bytes];
        for (slot, &k) in policy.iter().enumerate() {
            items.push(if signed.contains(&slot) {
                keys[k]
                    .sk
                    .sign(msg.as_bytes(), TX_SIGNING_CONTEXT)
                    .expect("s")
                    .as_bytes()
                    .to_vec()
            } else {
                vec![]
            });
        }
        tx.inputs[0].witness = Witness(items);
        verify_tx_witnesses(&tx, &spent, p.genesis_hash)
    };
    let twice = Err(E::BadMultisigWitness {
        input: 0,
        reason: "policy lists the same key twice",
    });

    // Valid: distinct keys.
    assert_eq!(check(2, &[1, 2], &[0, 1]), Ok(()));
    assert_eq!(check(2, &[1, 2, 3], &[0, 2]), Ok(()));
    // Invalid: one key in two adjacent slots, signing both (one signer counted twice).
    assert_eq!(check(2, &[1, 1], &[0, 1]), twice);
    assert_eq!(check(2, &[2, 1, 1], &[1, 2]), twice);
    // Invalid: the same key in non-adjacent slots, signing both.
    assert_eq!(check(2, &[1, 2, 1], &[0, 2]), twice);
    // Invalid even when the repeated key signs only once: the policy itself is refused.
    assert_eq!(check(2, &[1, 2, 1], &[0, 1]), twice);
    assert_eq!(check(1, &[3, 2, 1, 2], &[0]), twice);
    assert_eq!(twice.map_err(|e| e.rule()), Err("LOCK-3"));
}

#[test]
fn lock5_reserved_versions_are_anyone_can_spend() {
    // covers: [LOCK-5]
    let p = regtest();
    let k = TestKey::new(1);
    let spent = vec![ltr_primitives::TxOut {
        value: Amount::from_units(5),
        lock: OutputLock {
            version: 9,
            program: vec![],
        },
    }];
    let tx = spend(&[op(1)], vec![k.out(5)]);
    assert_eq!(verify_tx_witnesses(&tx, &spent, p.genesis_hash), Ok(()));
    // Data carriers can never be spent.
    let data = vec![ltr_primitives::TxOut {
        value: Amount::ZERO,
        lock: OutputLock::data(b"x").expect("data"),
    }];
    assert_eq!(
        verify_tx_witnesses(&tx, &data, p.genesis_hash),
        Err(E::SpendUnspendable { input: 0 })
    );
}

// ------------------------------- blocks -------------------------------

#[test]
fn blk1_proof_of_work() {
    // covers: [BLK-1] [HASH-3] [CONV-3]
    let p = regtest();
    let k = TestKey::new(1);
    let mut block = build_block(
        p,
        &p.genesis.header,
        1,
        p.genesis.header.time + 30,
        &k.lock(),
        Amount::ZERO,
        vec![],
    );
    assert_eq!(check_block(&block, p), Ok(()));
    // Find a nonce whose hash misses the target (about half of all nonces do on regtest).
    while check_pow(&block.header, p).is_ok() {
        block.header.nonce = block.header.nonce.wrapping_add(1);
    }
    assert_eq!(check_pow(&block.header, p), Err(E::InsufficientWork));
    // A valid compact target that is easier than the regtest limit (0xffff << 240 > 0x7fffff << 232).
    block.header.bits = 0x2100_FFFF;
    assert_eq!(check_pow(&block.header, p), Err(E::TargetAboveLimit));
    block.header.bits = 0x0480_0001;
    assert!(matches!(check_pow(&block.header, p), Err(E::BadBits(_))));
}

#[test]
fn blk2_blk3_blk5_structure() {
    // covers: [BLK-2] [BLK-3] [BLK-5] [HASH-5]
    let p = regtest();
    let k = TestKey::new(1);
    let base = build_block(
        p,
        &p.genesis.header,
        1,
        p.genesis.header.time + 1,
        &k.lock(),
        Amount::ZERO,
        vec![],
    );

    let mut empty = base.clone();
    empty.txs.clear();
    mine(&mut empty);
    assert_eq!(check_block(&empty, p), Err(E::NoTransactions));

    let tx = spend(&[op(1)], vec![k.out(1)]);
    // Reordering a valid block's transactions is a mutation (root mismatch), never FirstNotCoinbase.
    let mut reordered = base.clone();
    reordered.txs.push(tx.clone());
    finalize(&mut reordered);
    reordered.txs.swap(0, 1);
    mine(&mut reordered);
    let err = check_block(&reordered, p).expect_err("mutated");
    assert_eq!(err, E::BadMerkleRoot);
    assert!(err.is_mutation());

    let mut first_not_cb = base.clone();
    first_not_cb.txs = vec![tx.clone()];
    finalize(&mut first_not_cb);
    mine(&mut first_not_cb);
    assert_eq!(check_block(&first_not_cb, p), Err(E::FirstNotCoinbase));

    let mut two_cb = base.clone();
    two_cb.txs.push(coinbase(1, vec![k.out(1)], b"other"));
    finalize(&mut two_cb);
    mine(&mut two_cb);
    assert_eq!(check_block(&two_cb, p), Err(E::ExtraCoinbase));

    let mut bad_root = base.clone();
    bad_root.txs.push(tx.clone());
    mine(&mut bad_root); // header roots not updated
    assert_eq!(check_block(&bad_root, p), Err(E::BadMerkleRoot));

    let mut bad_witness = base.clone();
    bad_witness.txs.push(tx.clone());
    finalize(&mut bad_witness);
    bad_witness.txs[1].inputs[0].witness.0.push(vec![1]); // changes wtxid only
    mine(&mut bad_witness);
    assert_eq!(check_block(&bad_witness, p), Err(E::BadWitnessRoot));

    let mut dup = base.clone();
    dup.txs.push(tx.clone());
    dup.txs.push(tx.clone());
    finalize(&mut dup);
    mine(&mut dup);
    assert_eq!(check_block(&dup, p), Err(E::DuplicateTx(tx.txid())));
}

#[test]
fn blk6_blk7_blk8_header_context() {
    // covers: [BLK-6] [BLK-7] [BLK-8]
    let p = regtest();
    let h = p.genesis.header;
    let ctx = HeaderContext {
        height: 1,
        expected_bits: h.bits,
        parent_mtp: h.time,
    };
    let mut next = h;
    next.time = h.time + 1;
    assert_eq!(check_header_contextual(&next, &ctx, h.time), Ok(()));
    let wrong_bits = HeaderContext {
        expected_bits: 0x1E00_FFFF,
        ..ctx
    };
    assert!(matches!(
        check_header_contextual(&next, &wrong_bits, h.time),
        Err(E::WrongBits { .. })
    ));
    next.time = h.time; // not after MTP
    assert!(matches!(
        check_header_contextual(&next, &ctx, h.time),
        Err(E::TimeTooOld { .. })
    ));
    next.time = h.time + 7_201;
    let err = check_header_contextual(&next, &ctx, h.time).expect_err("too new");
    assert!(matches!(err, E::TimeTooNew { .. }));
    assert!(!err.is_permanent(), "[BLK-8] failures are temporary");
    next.time = h.time + 7_200;
    assert_eq!(check_header_contextual(&next, &ctx, h.time), Ok(()));
}

#[test]
fn rule_ids_match_messages() {
    // Every error's message starts with its rule id (except the SIG-2 alias for multisig/p2pqh).
    let samples = [
        E::NoInputs,
        E::OutputTooLarge,
        E::DuplicateInput(op(1)),
        E::BadCoinbase("x"),
        E::CoinbaseHeight {
            expected: 1,
            found: 2,
        },
        E::MalformedLock,
        E::InsufficientWork,
        E::BlockTooHeavy(1),
        E::TimeTooNew { time: 1, now: 0 },
        E::OutputOverwrite(op(1)),
    ];
    for e in samples {
        assert!(e.to_string().starts_with(&format!("[{}]", e.rule())), "{e}");
    }
}

/// Found in review: no block-level vector at the weight limit, and the header and
/// tx-count overhead of [BLK-4] was untested.
#[test]
fn blk4_block_weight_limit_exactly() {
    // covers: [BLK-4]
    let p = regtest();
    let k = TestKey::new(1);
    let b = build_block(
        p,
        &p.genesis.header,
        1,
        p.genesis.header.time + 1,
        &k.lock(),
        Amount::ZERO,
        vec![],
    );
    // The weight is 4 × (header + CompactSize(tx count) + base sizes) + witness sizes.
    let base: usize = b
        .txs
        .iter()
        .map(ltr_primitives::Transaction::base_size)
        .sum();
    let total: usize = b
        .txs
        .iter()
        .map(|t| ltr_primitives::Encode::encode(t).len())
        .sum();
    let expect = 4 * (120 + 1 + base) + (total - base);
    assert_eq!(b.weight(), expect as u64);
    assert_eq!(ltr_primitives::Encode::encode(&b).len(), 120 + 1 + total);
    // At the limit: valid. One weight unit over: invalid.
    let mut at = p.clone();
    at.max_block_weight = b.weight();
    assert_eq!(check_block(&b, &at), Ok(()));
    let mut under = p.clone();
    under.max_block_weight = b.weight() - 1;
    assert!(matches!(check_block(&b, &under), Err(E::BlockTooHeavy(_))));
    assert_eq!(p.max_block_weight, MAX_BLOCK_WEIGHT);
}

// ----------- boundaries found by mutation testing (docs/TESTING.md, Mutation testing) -----------

#[test]
fn coinbase_witness_errors_name_their_cause() {
    // covers: [TX-6]
    let k = TestKey::new(1);
    let too_long = coinbase(5, vec![k.out(1)], &[0; 101]);
    assert_eq!(
        check_transaction(&too_long, MAX_BLOCK_WEIGHT),
        Err(E::BadCoinbase("witness item longer than 100 bytes"))
    );
    let mut two_items = coinbase(5, vec![k.out(1)], b"x");
    two_items.inputs[0].witness = Witness(vec![vec![], vec![]]);
    assert_eq!(
        check_transaction(&two_items, MAX_BLOCK_WEIGHT),
        Err(E::BadCoinbase("witness must have exactly one item"))
    );
    let mut none = coinbase(5, vec![k.out(1)], b"x");
    none.inputs[0].witness = Witness(vec![]);
    assert_eq!(
        check_transaction(&none, MAX_BLOCK_WEIGHT),
        Err(E::BadCoinbase("witness must have exactly one item"))
    );
}

#[test]
fn the_lock_time_threshold_belongs_to_the_time_locks() {
    // covers: [TX-8]
    let k = TestKey::new(1);
    let mut tx = spend(&[op(1)], vec![k.out(1)]);
    tx.inputs[0].sequence = 0;
    // 499_999_999 is the last height lock; the block height is far above it only for a time lock.
    tx.lock_time = 499_999_999;
    assert!(!is_final(&tx, 499_999_999, u64::MAX));
    assert!(is_final(&tx, 500_000_000, 0));
    // 500_000_000 is the first time lock: it compares with the MTP, not the height.
    tx.lock_time = 500_000_000;
    assert!(!is_final(&tx, u32::MAX, 500_000_000));
    assert!(!is_final(&tx, u32::MAX, 0));
    assert!(is_final(&tx, 0, 500_000_001));
}

#[test]
fn a_block_with_a_non_final_transaction_is_rejected() {
    // covers: [TX-8] [BLK-9]
    let p = regtest();
    let k = TestKey::new(1);
    let ctx = HeaderContext {
        height: 1,
        expected_bits: p.pow_limit_bits,
        parent_mtp: 0,
    };
    let block_with = |tx| {
        build_block(
            p,
            &p.genesis.header,
            1,
            p.genesis.header.time + 1,
            &k.lock(),
            Amount::ZERO,
            vec![tx],
        )
    };
    let final_tx = spend(&[op(1)], vec![k.out(1)]);
    assert_eq!(check_block_contextual(&block_with(final_tx), &ctx), Ok(()));
    let mut locked = spend(&[op(2)], vec![k.out(1)]);
    locked.inputs[0].sequence = 0;
    locked.lock_time = 1_000;
    assert_eq!(
        check_block_contextual(&block_with(locked.clone()), &ctx),
        Err(E::NonFinal(locked.txid()))
    );
    let later = HeaderContext {
        height: 1_001,
        ..ctx
    };
    let mut block = block_with(locked);
    block.txs[0].lock_time = 1_001;
    assert_eq!(check_block_contextual(&block, &later), Ok(()));
}

#[test]
fn inputs_that_add_up_above_max_money_overflow() {
    // covers: [BLK-11]
    let k = TestKey::new(1);
    let max = Amount::MAX_MONEY.units();
    let tx = spend(&[op(1), op(2)], vec![k.out(1)]);
    // Each input is valid money; only their sum is not.
    assert_eq!(
        check_tx_inputs(
            &tx,
            &[coin(&k, max, 5, false), coin(&k, 1, 5, false)],
            6,
            100
        ),
        Err(E::InputOverflow)
    );
    // One input above MAX_MONEY on its own.
    let one = spend(&[op(1)], vec![k.out(1)]);
    assert_eq!(
        check_tx_inputs(&one, &[coin(&k, max + 1, 5, false)], 6, 100),
        Err(E::InputOverflow)
    );
    // Exactly MAX_MONEY in total is fine.
    assert_eq!(
        check_tx_inputs(&one, &[coin(&k, max, 5, false)], 6, 100),
        Ok(Amount::from_units(max - 1))
    );
}

#[test]
fn an_on_schedule_chain_keeps_its_bits_when_retargeting_is_on() {
    // covers: [DIFF-1]
    // The test builder assumes the chain keeps to schedule; with retargeting switched on, ASERT
    // must then return the anchor's bits at every height (the exponent is exactly zero).
    let mut p = regtest().clone();
    p.no_retarget = false;
    let k = TestKey::new(1);
    let mut parent = p.genesis.header;
    for height in 1..=7u32 {
        let time = parent.time + p.target_spacing;
        let block = build_block(&p, &parent, height, time, &k.lock(), Amount::ZERO, vec![]);
        assert_eq!(block.header.bits, p.genesis.header.bits, "height {height}");
        parent = block.header;
    }
}

#[test]
fn a_header_that_misses_a_tiny_target_fails_without_searching_for_a_nonce() {
    // covers: [BLK-1]
    let p = regtest();
    let mut header = p.genesis.header;
    header.bits = 0x0300_0001; // the target is 1
    assert_eq!(check_pow(&header, p), Err(E::InsufficientWork));
}
