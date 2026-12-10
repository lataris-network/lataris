//! Savings accounts ([WAL-12], ADR 0016) against a real (in-process) regtest node, where P2SLH
//! and hybrid outputs are active: receiving, migrating in batches over time, spending (alone and
//! mixed with P2PQH coins), restoring from the words; and the refusals on devnet and main, where
//! they are not.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::many_single_char_names
)]

use std::path::Path;
use std::sync::Mutex;

use ltr_consensus::testkit::TestKey;
use ltr_node::{Node, NodeConfig};
use ltr_primitives::lock::{VERSION_P2HYB, VERSION_P2PQH, VERSION_P2SLH};
use ltr_primitives::{
    ActiveVersions, Address, AddressError, AddressKind, Amount, BlockHash, COIN, Network, OutPoint,
    Transaction, Txid,
};
use ltr_wallet::coinselect::fee_for;
use ltr_wallet::file::KdfParams;
use ltr_wallet::savings::{input_weight, witness_template};
use ltr_wallet::{
    ChainSource, CoinControl, Destination, KeyChain, MigrationOptions, Mnemonic, OutputRole, Pslt,
    SavingsKind, SpendOptions, Wallet, WalletError, WalletOptions, sync,
};

const NET: Network = Network::Regtest;
const PW: &str = "test password";

fn opts() -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead: 25,
        allow_weak_kdf: false,
        encrypt_db: false,
    }
}

struct Src<'a>(&'a Node);

impl ChainSource for Src<'_> {
    fn tip_height(&self) -> Result<u32, String> {
        Ok(self.0.state().chain.height())
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        Ok(self.0.state().chain.block_hash(height))
    }
    fn block(&self, hash: &BlockHash) -> Result<ltr_primitives::Block, String> {
        self.0
            .state()
            .chain
            .read_block(hash)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "missing".into())
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        Ok(self
            .0
            .state()
            .mempool
            .entries()
            .iter()
            .map(|e| e.txid)
            .collect())
    }
    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        Ok(self.0.state().mempool.get(txid).map(|e| (*e.tx).clone()))
    }
}

fn node(dir: &Path) -> Node {
    Node::open(NodeConfig::new(dir.join("node"), NET)).unwrap()
}

fn hd(dir: &Path, name: &str, b: u8, net: Network) -> Mutex<Wallet> {
    let m = Mnemonic::from_entropy(&[b; 32]);
    Mutex::new(Wallet::create(&dir.join(name), net, PW, &m, "", 0, opts()).unwrap())
}

fn sync_ok(w: &Mutex<Wallet>, n: &Node) {
    sync(w, &Src(n)).unwrap();
}

fn other() -> ltr_primitives::OutputLock {
    TestKey::new(200).lock()
}

/// Sign, finalize, check the exact signed size and fee, and broadcast.
fn sign_and_send(w: &Mutex<Wallet>, n: &Node, mut f: Pslt, rate: u64) -> Transaction {
    let expected_weight = f.signed_weight();
    let mut g = w.lock().unwrap();
    assert_eq!(g.sign_pslt(&mut f).unwrap(), f.tx.inputs.len());
    let tx = f.finalize().unwrap();
    assert_eq!(tx.weight(), expected_weight, "the size estimate is exact");
    assert!(
        f.fee().unwrap().units() >= fee_for(tx.weight(), rate),
        "pays the rate asked for"
    );
    n.submit_tx(tx.clone()).unwrap();
    g.record_sent(&tx).unwrap();
    tx
}

fn migrate_options(rate: u64, batches: u32, spacing: u32) -> MigrationOptions {
    MigrationOptions {
        fee_rate: rate,
        batches,
        spacing_blocks: spacing,
        limits: Some(ltr_wallet::FeeLimits::default()),
    }
}

fn kinds(tx: &Transaction, w: &Wallet) -> Vec<u8> {
    tx.inputs
        .iter()
        .map(|i| {
            w.transaction(&i.prevout.txid).unwrap().tx.outputs[i.prevout.vout as usize]
                .lock
                .version
        })
        .collect()
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn receive_migrate_spend_and_restore_on_regtest() {
    // covers: [WAL-12] [LOCK-6] [LOCK-7]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", 31, NET);
    let b = hd(dir.path(), "b", 32, NET);
    let a_addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let b_addr = b.lock().unwrap().new_address(KeyChain::Receive).unwrap();

    // Receive: a P2SLH lock, reused until something pays it, is paid by a block's coinbase.
    let p2slh = a
        .lock()
        .unwrap()
        .savings_lock(SavingsKind::P2slh, false)
        .unwrap();
    assert_eq!(p2slh.lock().version, VERSION_P2SLH);
    assert_eq!(p2slh.path.to_string(), "m/205'/1'/3'/0'/0'");
    assert_eq!(
        a.lock()
            .unwrap()
            .savings_lock(SavingsKind::P2slh, false)
            .unwrap(),
        p2slh,
        "shown again until paid"
    );
    n.generate(1, &p2slh.lock(), 1_000_000).unwrap();
    n.generate(103, &a_addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    // Tip 104: coinbases at heights 1 to 5 are mature for the next block.
    {
        let g = a.lock().unwrap();
        assert_eq!(g.savings_balances().confirmed.units(), 50 * COIN);
        assert_eq!(
            g.balances().confirmed.units(),
            4 * 50 * COIN,
            "savings apart"
        );
        assert_eq!(g.savings_coins().len(), 1);
        let locks = g.savings_receive_locks();
        assert_eq!(locks.len(), 1);
        assert_eq!((locks[0].1.units(), locks[0].2), (50 * COIN, 1));
    }
    let next = a
        .lock()
        .unwrap()
        .savings_lock(SavingsKind::P2slh, false)
        .unwrap();
    assert_eq!(next.path.index, 1, "a paid lock is not shown again");

    // Migrate: a dry run changes nothing and shows exactly what a run sends.
    let plan = a
        .lock()
        .unwrap()
        .plan_migration(&migrate_options(2, 2, 0))
        .unwrap();
    assert_eq!(
        plan.target,
        SavingsKind::Hybrid,
        "the recommended lock on regtest"
    );
    assert_eq!(plan.batches.len(), 2);
    assert_eq!(plan.due(), 2, "no spacing: every batch at once");
    let moved: usize = plan.batches.iter().map(|b| b.coins.len()).sum();
    assert_eq!(moved, 5, "four P2PQH coins and the P2SLH one");
    assert_eq!(plan.skipped_waiting, 99, "immature coinbases wait");
    assert_eq!(plan.skipped_dust.len(), 0);
    let again = a
        .lock()
        .unwrap()
        .plan_migration(&migrate_options(2, 2, 0))
        .unwrap();
    assert_eq!(again, plan, "planning is repeatable and changes nothing");
    let mut migrated = Amount::ZERO;
    for batch in &plan.batches {
        let f = a
            .lock()
            .unwrap()
            .build_migration(&plan, batch, Some(ltr_wallet::FeeLimits::default()))
            .unwrap();
        assert_eq!(f.fee(), Some(batch.fee));
        assert_eq!(
            f.signed_weight().div_ceil(4),
            batch.vsize,
            "the plan's size"
        );
        assert_eq!(f.tx.outputs.len(), 1);
        assert_eq!(f.tx.outputs[0].lock.version, VERSION_P2HYB);
        let tx = sign_and_send(&a, &n, f, 2);
        migrated = migrated.checked_add(tx.outputs[0].value).unwrap();
    }
    a.lock().unwrap().record_migration(&plan, 2).unwrap();
    assert_eq!(a.lock().unwrap().migration_schedule(), None);
    // The two batches pay two different hybrid locks.
    let locks = a.lock().unwrap().savings_receive_locks();
    let hybrid: Vec<_> = locks
        .iter()
        .filter(|(k, _, _)| k.path.kind == SavingsKind::Hybrid)
        .collect();
    assert_eq!(hybrid.len(), 2);
    assert_ne!(hybrid[0].0, hybrid[1].0);

    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    {
        let g = a.lock().unwrap();
        let s = g.savings_balances();
        assert_eq!(s.confirmed, migrated);
        assert_eq!(s.unconfirmed, Amount::ZERO);
        assert_eq!(g.savings_coins().len(), 2, "the P2SLH coin moved too");
    }

    // Restore: the 24 words find the savings coins.
    let restored = hd(dir.path(), "restored", 31, NET);
    sync_ok(&restored, &n);
    let coins = |w: &Mutex<Wallet>| {
        let mut v: Vec<(OutPoint, Amount)> = w
            .lock()
            .unwrap()
            .utxos()
            .into_iter()
            .map(|u| (u.outpoint, u.output.value))
            .collect();
        v.sort();
        v
    };
    assert_eq!(coins(&restored), coins(&a));
    assert_eq!(
        restored.lock().unwrap().savings_balances(),
        a.lock().unwrap().savings_balances()
    );

    // Spend one hybrid coin alone (coin control): both signatures, change back to savings.
    let savings_coin = a.lock().unwrap().savings_coins()[0];
    let only_savings = SpendOptions {
        coins: CoinControl {
            inputs: vec![savings_coin],
            spend_only: true,
        },
        ..SpendOptions::default()
    };
    let f = a
        .lock()
        .unwrap()
        .create_pslt_with(&[(b_addr, Amount::from_units(10 * COIN))], 3, &only_savings)
        .unwrap();
    assert_eq!(
        f.savings_paths[0].map(|p| p.kind),
        Some(SavingsKind::Hybrid)
    );
    assert_eq!(f.key_hints[0], None);
    let review = a.lock().unwrap().review_pslt(&f);
    let change_at =
        f.tx.outputs
            .iter()
            .position(|o| o.lock.version == VERSION_P2HYB)
            .expect("change goes back to a hybrid lock");
    assert_eq!(review.destinations[change_at], Destination::OwnChange);
    assert_eq!(review.sent_away.units(), 10 * COIN);
    let spent = sign_and_send(&a, &n, f.clone(), 3);
    assert_eq!(
        spent.inputs[0].witness.items().len(),
        4,
        "[pk_ml, pk_slh, sig_ml, sig_slh]"
    );
    // Another copy of the same PSLT round-trips through base64 with its savings record.
    assert_eq!(Pslt::from_base64(&f.to_base64()).unwrap(), f);

    // Mixed inputs: more than every P2PQH coin holds, with one of them named first.
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let total_standard = a.lock().unwrap().balances().confirmed.units();
    let want = total_standard + 20 * COIN;
    // Without include_savings that is short of funds: savings move only when asked.
    let err = a
        .lock()
        .unwrap()
        .create_pslt_with(
            &[(b_addr, Amount::from_units(want))],
            2,
            &SpendOptions::default(),
        )
        .unwrap_err();
    assert!(
        matches!(err, WalletError::InsufficientFunds { .. }),
        "{err}"
    );
    let standard = a
        .lock()
        .unwrap()
        .utxos()
        .into_iter()
        .find(|u| u.spendable && u.savings.is_none())
        .unwrap();
    let mixed = SpendOptions {
        coins: CoinControl {
            inputs: vec![standard.outpoint],
            spend_only: false,
        },
        include_savings: true,
        ..SpendOptions::default()
    };
    let f = a
        .lock()
        .unwrap()
        .create_pslt_with(&[(b_addr, Amount::from_units(want))], 2, &mixed)
        .unwrap();
    let tx = sign_and_send(&a, &n, f, 2);
    let k = kinds(&tx, &a.lock().unwrap());
    assert_eq!(k[0], VERSION_P2PQH, "the named coin first");
    assert!(k.contains(&VERSION_P2HYB), "{k:?}");

    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    sync_ok(&b, &n);
    assert_eq!(
        b.lock().unwrap().balances().confirmed.units(),
        10 * COIN + want
    );
    // The restored wallet agrees again after the savings spends.
    sync_ok(&restored, &n);
    assert_eq!(coins(&restored), coins(&a));
}

#[test]
fn migration_in_batches_over_time_leaves_dust_alone() {
    // covers: [WAL-12]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", 41, NET);
    let addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(104, &addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    // A coin worth less than spending a P2PQH input costs at 5 units/vB (1,357 vB × 5).
    let own = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let mut f = a
        .lock()
        .unwrap()
        .create_pslt(&[(own, Amount::from_units(6_000))], 1)
        .unwrap();
    a.lock().unwrap().sign_pslt(&mut f).unwrap();
    let tx = f.finalize().unwrap();
    n.submit_tx(tx.clone()).unwrap();
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let tip = a.lock().unwrap().synced_height().unwrap();

    let plan = a
        .lock()
        .unwrap()
        .plan_migration(&migrate_options(5, 3, 4))
        .unwrap();
    assert_eq!(plan.skipped_dust.len(), 1);
    assert_eq!(plan.skipped_dust[0].output.value.units(), 6_000);
    assert_eq!(plan.batches.len(), 3);
    let heights: Vec<u32> = plan.batches.iter().map(|b| b.not_before).collect();
    assert_eq!(heights, [tip + 1, tip + 5, tip + 9]);
    assert_eq!(plan.due(), 1);
    // A batch that is not due is refused.
    assert!(
        a.lock()
            .unwrap()
            .build_migration(&plan, &plan.batches[1], None)
            .is_err()
    );
    let f = a
        .lock()
        .unwrap()
        .build_migration(&plan, &plan.batches[0], None)
        .unwrap();
    sign_and_send(&a, &n, f, 5);
    a.lock().unwrap().record_migration(&plan, 1).unwrap();
    let schedule = a.lock().unwrap().migration_schedule().unwrap();
    assert_eq!(
        (
            schedule.batches_left,
            schedule.spacing_blocks,
            schedule.next_height
        ),
        (2, 4, tip + 5)
    );

    // Before it is due, the next run has nothing to send; the schedule survives a restart.
    let next = a
        .lock()
        .unwrap()
        .plan_migration(&migrate_options(5, 1, 0))
        .unwrap();
    assert!(next.continuing);
    assert_eq!(
        next.batches.len(),
        2,
        "the schedule's count, not the options'"
    );
    assert_eq!(next.due(), 0);
    drop(a);
    let a = Mutex::new(Wallet::open(&dir.path().join("a"), NET, opts()).unwrap());
    assert_eq!(a.lock().unwrap().migration_schedule(), Some(schedule));
    a.lock().unwrap().unlock(PW, None).unwrap();

    // Four blocks later the second batch is due.
    n.generate(4, &other(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let plan = a
        .lock()
        .unwrap()
        .plan_migration(&migrate_options(5, 1, 0))
        .unwrap();
    assert_eq!(plan.due(), 1);
    let f = a
        .lock()
        .unwrap()
        .build_migration(&plan, &plan.batches[0], None)
        .unwrap();
    sign_and_send(&a, &n, f, 5);
    a.lock().unwrap().record_migration(&plan, 1).unwrap();
    assert_eq!(
        a.lock()
            .unwrap()
            .migration_schedule()
            .map(|s| s.batches_left),
        Some(1)
    );
    assert!(a.lock().unwrap().cancel_migration().unwrap());
    assert_eq!(a.lock().unwrap().migration_schedule(), None);

    // The fee cap applies: 101 units/vB is above the default 100.
    let err = a
        .lock()
        .unwrap()
        .plan_migration(&migrate_options(101, 1, 0))
        .unwrap_err();
    assert!(matches!(err, WalletError::FeeCap(_)), "{err}");
}

/// The change output of `f`, if it has one.
fn change_of(f: &Pslt) -> Option<ltr_primitives::TxOut> {
    f.tx.outputs
        .iter()
        .zip(&f.roles)
        .find(|(_, r)| **r == OutputRole::Change)
        .map(|(o, _)| o.clone())
}

/// Spend exactly the coin `coin` (coin control, nothing added).
fn only(coin: OutPoint) -> SpendOptions {
    SpendOptions {
        coins: CoinControl {
            inputs: vec![coin],
            spend_only: true,
        },
        ..SpendOptions::default()
    }
}

#[test]
fn bumping_a_savings_spend_keeps_its_change_in_savings_above_the_hybrid_dust_limit() {
    // covers: [WAL-12] [POL-3] [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", 71, NET);
    let b = hd(dir.path(), "b", 72, NET);
    let a_addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let b_addr = b.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let hybrid = a
        .lock()
        .unwrap()
        .savings_lock(SavingsKind::Hybrid, false)
        .unwrap();
    // Two hybrid coinbases and three P2PQH ones are mature for the next block (tip 104).
    n.generate(2, &hybrid.lock(), 1_000_000).unwrap();
    n.generate(102, &a_addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let savings = a.lock().unwrap().savings_coins();
    assert_eq!(savings.len(), 2);

    // A savings spend whose hybrid change holds 12,000 units, above the hybrid dust limit.
    let probe = a
        .lock()
        .unwrap()
        .create_pslt_with(
            &[(b_addr, Amount::from_units(10 * COIN))],
            1,
            &only(savings[0]),
        )
        .unwrap();
    let c = change_of(&probe).unwrap().value.units();
    let amount = Amount::from_units(10 * COIN + c - 12_000);
    let f = a
        .lock()
        .unwrap()
        .create_pslt_with(&[(b_addr, amount)], 1, &only(savings[0]))
        .unwrap();
    let change = change_of(&f).unwrap();
    assert_eq!(
        (change.value.units(), change.lock.version),
        (12_000, VERSION_P2HYB)
    );
    let old = sign_and_send(&a, &n, f, 1);
    // Doubling the rate costs about 3,400 units more: what is left of the change is above the
    // P2PQH dust limit but below the hybrid one, so it goes to the fee instead of making an
    // output that nodes refuse ([POL-3]).
    let r = a.lock().unwrap().create_bump_pslt(&old.txid(), 2).unwrap();
    for o in
        r.tx.outputs
            .iter()
            .filter(|o| o.lock.version == VERSION_P2HYB)
    {
        assert!(o.value.units() >= 10_000, "a hybrid output of {}", o.value);
    }
    sign_and_send(&a, &n, r, 2);

    // A savings spend with no change: its bump adds a P2PQH coin, and the new change still goes
    // back to a hybrid change lock.
    let probe = a
        .lock()
        .unwrap()
        .create_pslt_with(
            &[(b_addr, Amount::from_units(10 * COIN))],
            1,
            &only(savings[1]),
        )
        .unwrap();
    let c = change_of(&probe).unwrap().value.units();
    let amount = Amount::from_units(10 * COIN + c - 2_000);
    let f = a
        .lock()
        .unwrap()
        .create_pslt_with(&[(b_addr, amount)], 1, &only(savings[1]))
        .unwrap();
    assert!(
        change_of(&f).is_none(),
        "2,000 units of change go to the fee"
    );
    let old = sign_and_send(&a, &n, f, 1);
    let r = a.lock().unwrap().create_bump_pslt(&old.txid(), 3).unwrap();
    assert_eq!(r.tx.inputs.len(), 2, "a P2PQH coin added to pay the fee");
    let change = change_of(&r).unwrap();
    assert_eq!(
        change.lock.version, VERSION_P2HYB,
        "the change of a savings spend stays in savings"
    );
    let review = a.lock().unwrap().review_pslt(&r);
    let at = r.tx.outputs.iter().position(|o| *o == change).unwrap();
    assert_eq!(review.destinations[at], Destination::OwnChange);
    sign_and_send(&a, &n, r, 3);
}

#[test]
fn a_failed_migration_run_gives_its_locks_back_and_a_restore_still_finds_the_coins() {
    // covers: [WAL-12]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", 81, NET);
    let addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(104, &addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let target = SavingsKind::Hybrid;

    // A run builds and signs every due batch, each into a new lock; then its first broadcast is
    // refused, and nothing goes out.
    let plan = a
        .lock()
        .unwrap()
        .plan_migration(&migrate_options(2, 5, 0))
        .unwrap();
    assert_eq!(plan.batches.len(), 5);
    let start = a.lock().unwrap().savings_receive_next(target);
    for batch in &plan.batches {
        let mut g = a.lock().unwrap();
        let mut f = g.build_migration(&plan, batch, None).unwrap();
        g.sign_pslt(&mut f).unwrap();
        f.finalize().unwrap();
    }
    let end = a.lock().unwrap().savings_receive_next(target);
    assert_eq!(end, start + 5);
    // Nothing went out: no migration is in progress, so the next run's own options count.
    a.lock().unwrap().record_migration(&plan, 0).unwrap();
    assert_eq!(a.lock().unwrap().migration_schedule(), None);
    // The five locks are given back: the next run uses the same indexes.
    assert!(
        a.lock()
            .unwrap()
            .release_savings_receive(target, start, end)
            .unwrap()
    );
    assert_eq!(a.lock().unwrap().savings_receive_next(target), start);
    // Not when a lock was handed out since the run began.
    let held = a.lock().unwrap().savings_lock(target, true).unwrap();
    assert_eq!(held.path.index, start);
    assert!(
        !a.lock()
            .unwrap()
            .release_savings_receive(target, start, start)
            .unwrap()
    );
    assert_eq!(a.lock().unwrap().savings_receive_next(target), start + 1);

    // The next run, in one batch, goes out.
    let plan = a
        .lock()
        .unwrap()
        .plan_migration(&migrate_options(2, 1, 0))
        .unwrap();
    assert!(!plan.continuing);
    assert_eq!(
        plan.batches.len(),
        1,
        "this run's own batches, not the failed one's"
    );
    let f = a
        .lock()
        .unwrap()
        .build_migration(&plan, &plan.batches[0], None)
        .unwrap();
    sign_and_send(&a, &n, f, 2);
    a.lock().unwrap().record_migration(&plan, 1).unwrap();
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let savings = a.lock().unwrap().savings_balances();
    assert!(savings.confirmed > Amount::ZERO);

    // Restoring from the words finds it: its lock is within the restore gap.
    let restored = hd(dir.path(), "restored", 81, NET);
    sync_ok(&restored, &n);
    assert_eq!(restored.lock().unwrap().savings_balances(), savings);
}

#[test]
fn a_batch_too_small_for_a_hybrid_output_is_told_apart_from_dust() {
    // covers: [WAL-12]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", 91, NET);
    let b = hd(dir.path(), "b", 92, NET);
    let a_addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(104, &a_addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let b1 = b.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let b2 = b.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let f = a
        .lock()
        .unwrap()
        .create_pslt(
            &[
                (b1, Amount::from_units(11_000)),
                (b2, Amount::from_units(COIN)),
            ],
            1,
        )
        .unwrap();
    sign_and_send(&a, &n, f, 1);
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&b, &n);

    // In two batches, the 11,000-unit coin is alone in one: it pays its own spend (about 1,400
    // units at 1 unit/vB), so it is not dust, but what would arrive is below the hybrid dust
    // limit of 10,000 units.
    let plan = b
        .lock()
        .unwrap()
        .plan_migration(&migrate_options(1, 2, 0))
        .unwrap();
    assert_eq!(plan.batches.len(), 1);
    assert!(plan.skipped_dust.is_empty(), "{:?}", plan.skipped_dust);
    let small: Vec<u64> = plan
        .skipped_small
        .iter()
        .map(|u| u.output.value.units())
        .collect();
    assert_eq!(small, [11_000]);
    // In one batch it moves with the other coin.
    let plan = b
        .lock()
        .unwrap()
        .plan_migration(&migrate_options(1, 1, 0))
        .unwrap();
    assert_eq!(plan.batches.len(), 1);
    assert_eq!(plan.batches[0].coins.len(), 2);
    assert_eq!(plan.skipped_small, []);
}

#[test]
fn input_weights_are_those_of_full_witnesses() {
    for kind in SavingsKind::ALL {
        let w = witness_template(kind);
        let expected = match kind {
            SavingsKind::P2slh => 8_053,
            SavingsKind::Hybrid => 13_320,
        };
        assert_eq!(input_weight(kind), expected, "{kind:?}");
        assert_eq!(
            w.items().len(),
            if kind == SavingsKind::Hybrid { 4 } else { 2 }
        );
    }
}

#[test]
fn savings_are_refused_where_not_active() {
    // covers: [WAL-12] [LOCK-5]
    let dir = tempfile::tempdir().unwrap();
    for (i, net) in [Network::Devnet, Network::Main].into_iter().enumerate() {
        let w = hd(dir.path(), net.name(), 50 + u8::try_from(i).unwrap(), net);
        let mut g = w.lock().unwrap();
        assert!(!g.savings_active());
        assert_eq!(g.recommended_savings(), None);
        let msg = g.check_savings().unwrap_err().to_string();
        assert!(
            msg.contains(&format!("not active on {}", net.name())) && msg.contains("regtest only"),
            "{msg}"
        );
        for kind in SavingsKind::ALL {
            let err = g.savings_lock(kind, false).unwrap_err().to_string();
            assert!(err.contains("not active"), "{err}");
        }
        let err = g
            .plan_migration(&migrate_options(1, 1, 0))
            .unwrap_err()
            .to_string();
        assert!(err.contains("not active"), "{err}");
        assert_eq!(g.savings_receive_locks().len(), 0);
        assert_eq!(g.savings_balances().total(), Amount::ZERO);
    }
    // A watch-only wallet has no savings keys even on regtest.
    let seed_wallet = hd(dir.path(), "signer", 60, NET);
    let keys = seed_wallet.lock().unwrap().export_watch_keys();
    let watch = Wallet::create_watch_only(&dir.path().join("watch"), NET, &keys, 0).unwrap();
    let msg = watch.check_savings().unwrap_err().to_string();
    assert!(msg.contains("only an HD wallet"), "{msg}");
}

#[test]
fn a_savings_address_is_handed_out_and_paid_where_active() {
    // covers: [ADDR-1] [WAL-12] [LOCK-6] [LOCK-7]
    // ADR 0020, option A: on regtest (active at genesis) a wallet hands out `rlt1r…` and
    // `rlt1y…` addresses, another wallet pays one with its kind's dust limit ([POL-3]), and the
    // coins arrive as savings.
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "payer", 71, NET);
    let b = hd(dir.path(), "saver", 72, NET);
    let a_addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(101, &a_addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    sync_ok(&b, &n);

    let (hybrid_key, hybrid, p2slh) = {
        let mut g = b.lock().unwrap();
        assert_eq!(g.active_versions(), ActiveVersions::SAVINGS);
        let hk = g.savings_lock(SavingsKind::Hybrid, false).unwrap();
        let sk = g.savings_lock(SavingsKind::P2slh, false).unwrap();
        let h = Address::from_lock_active(&hk.lock(), NET, g.active_versions()).unwrap();
        let s = Address::from_lock_active(&sk.lock(), NET, g.active_versions()).unwrap();
        // Without the wallet's word that savings are active, no address.
        assert_eq!(Address::from_lock(&hk.lock(), NET), None);
        (hk, h, s)
    };
    let text = hybrid.to_string();
    assert!(text.starts_with("rlt1y"), "{text}");
    assert!(p2slh.to_string().starts_with("rlt1r"), "{p2slh}");
    assert_eq!(hybrid.kind(), AddressKind::P2hyb);
    assert_eq!(hybrid.lock(), hybrid_key.lock(), "pays the [LOCK-7] lock");

    // The payer reads it only with its own activation state.
    let parsed = {
        let g = a.lock().unwrap();
        assert_eq!(
            Address::parse_for(&text, NET),
            Err(AddressError::NotActive {
                version: VERSION_P2HYB,
                network: NET
            })
        );
        Address::parse_for_active(&text, NET, g.active_versions()).unwrap()
    };
    assert_eq!(parsed, hybrid);

    // Each kind's own dust limit, not the P2PQH one.
    for (to, below, limit) in [(hybrid, 9_999, 10_000), (p2slh, 5_999, 6_000)] {
        let err = a
            .lock()
            .unwrap()
            .create_pslt(&[(to, Amount::from_units(below))], 1)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(&format!("dust limit of {limit} units")),
            "{err}"
        );
    }

    let f = a
        .lock()
        .unwrap()
        .create_pslt(&[(parsed, Amount::from_units(COIN))], 2)
        .unwrap();
    let tx = sign_and_send(&a, &n, f, 2);
    assert!(
        tx.outputs
            .iter()
            .any(|o| o.lock == hybrid_key.lock() && o.value.units() == COIN)
    );
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&b, &n);
    let mut g = b.lock().unwrap();
    assert_eq!(g.savings_balances().confirmed.units(), COIN);
    assert!(g.is_mine_address(&hybrid));
    assert_eq!(g.savings_path_of(&hybrid.lock()), Some(hybrid_key.path));

    // Labels know savings addresses where they are active, and a BIP-329 export reads back.
    g.set_label(&text, "rainy day").unwrap();
    let exported = g.export_labels();
    assert!(
        exported
            .iter()
            .any(|r| r.target == ltr_wallet::LabelRef::Addr(hybrid))
    );
    let jsonl = ltr_wallet::labels::to_jsonl(&exported);
    assert!(
        ltr_wallet::labels::parse_jsonl(&jsonl, NET).is_err(),
        "refused without the state"
    );
    let back = ltr_wallet::labels::parse_jsonl_active(&jsonl, NET, g.active_versions()).unwrap();
    assert_eq!(back.records.len(), exported.len());
}

#[test]
fn savings_addresses_are_refused_where_savings_are_not_active() {
    // covers: [ADDR-1] [WAL-12]
    let dir = tempfile::tempdir().unwrap();
    for (i, net) in [Network::Devnet, Network::Main].into_iter().enumerate() {
        let w = hd(dir.path(), net.name(), 80 + u8::try_from(i).unwrap(), net);
        let mut g = w.lock().unwrap();
        assert_eq!(g.active_versions(), ActiveVersions::NONE);
        let lock = TestKey::new(9).lock();
        let savings = ltr_primitives::OutputLock {
            version: VERSION_P2HYB,
            program: lock.program,
        };
        let text = Address::from_lock_active(&savings, net, ActiveVersions::SAVINGS)
            .unwrap()
            .to_string();
        let err = g.set_label(&text, "x").unwrap_err().to_string();
        assert!(
            err.contains(&format!("savings outputs are not active on {}", net.name())),
            "{err}"
        );
        assert!(g.savings_lock(SavingsKind::Hybrid, true).is_err());
    }
}
