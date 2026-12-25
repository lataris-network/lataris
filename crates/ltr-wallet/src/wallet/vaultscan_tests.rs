//! The one-time vault scan on a chain ([`super`]): a node in this process, on regtest standing
//! for the main network through the test's own switch ([`treevault::test_switch`]), so the
//! switch-on path runs while [`treevault::VAULTS_ON_MAIN`] stays as committed.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::cell::Cell;
use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use ltr_crypto::hash::Hash256;
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Amount, Block, BlockHash, Network, OutputLock, Transaction, Txid};

use super::{SCAN_META, VaultScan};
use crate::file::KdfParams;
use crate::store::TxStatus;
use crate::treevault::{self, VaultKind, test_switch};
use crate::{
    ChainSource, Mnemonic, SyncReport, VaultAction, Wallet, WalletOptions, WatchKey, sync,
};

const PW: &str = "test password";
const NET: Network = Network::Regtest;
const RATE: u64 = 2;
const VAULT: u64 = 300_000_000;

fn opts() -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead: 25,
        allow_weak_kdf: false,
        encrypt_db: false,
    }
}

fn words() -> Mnemonic {
    Mnemonic::from_entropy(&[7; 32])
}

/// The node as a chain source; counts the blocks it serves, and with `fail_after`, fails every
/// block asked for after that many (a scan cut short).
struct Src<'a> {
    node: &'a Node,
    served: Cell<u32>,
    fail_after: Option<u32>,
    /// Once it has served that many blocks the node is on another branch for one answer: it names
    /// another block at the height asked for.
    strays_after: Cell<Option<u32>>,
}

impl<'a> Src<'a> {
    fn new(node: &'a Node) -> Self {
        Self {
            node,
            served: Cell::new(0),
            fail_after: None,
            strays_after: Cell::new(None),
        }
    }
}

impl ChainSource for Src<'_> {
    fn tip_height(&self) -> Result<u32, String> {
        Ok(self.node.state().chain.height())
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        let strays = (self.strays_after.get()).is_some_and(|n| self.served.get() >= n);
        if strays {
            self.strays_after.set(None);
        }
        let height = height.saturating_sub(u32::from(strays));
        Ok(self.node.state().chain.block_hash(height))
    }
    fn block(&self, hash: &BlockHash) -> Result<Block, String> {
        if self.fail_after.is_some_and(|n| self.served.get() >= n) {
            return Err("the connection to the node was lost".into());
        }
        self.served.set(self.served.get() + 1);
        self.node
            .state()
            .chain
            .read_block(hash)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "missing".into())
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        Ok(self
            .node
            .state()
            .mempool
            .entries()
            .iter()
            .map(|e| e.txid)
            .collect())
    }
    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        Ok(self.node.state().mempool.get(txid).map(|e| (*e.tx).clone()))
    }
}

fn g(w: &Mutex<Wallet>) -> MutexGuard<'_, Wallet> {
    w.lock().unwrap()
}

fn miner() -> OutputLock {
    OutputLock::p2pqh(&ltr_crypto::SecretKey::from_seed(&[0xEE; 32]).public_key())
}

fn synced(node: &Node, w: &Mutex<Wallet>) -> (SyncReport, u32) {
    let src = Src::new(node);
    let r = sync(w, &src).unwrap();
    (r, src.served.get())
}

fn create(dir: &Path, name: &str) -> Mutex<Wallet> {
    Mutex::new(Wallet::create(&dir.join(name), NET, PW, &words(), "", 0, opts()).unwrap())
}

fn holds_scan_record(w: &Wallet) -> bool {
    w.store
        .load()
        .unwrap()
        .meta
        .iter()
        .any(|(k, _)| k == SCAN_META)
}

/// What a wallet knows of its vaults: roots, unspent coins, and every transaction it keeps.
fn vault_view(w: &Wallet) -> (Vec<Hash256>, Vec<crate::VaultCoin>, BTreeSet<Txid>) {
    (
        w.vaults().iter().map(|r| r.root).collect(),
        w.vault_coins(None),
        w.txs.keys().copied().collect(),
    )
}

/// A chain on which the words' wallets hold mature coins, and on which, while the switch was off
/// for them, other software with the same words made a locked vault and a third party paid into
/// it. Returns the node, the vault's root, and the wallets `names` synced with the switch off
/// (made before any of it, as a wallet on main is today).
fn chain_with_a_vault_made_elsewhere(
    dir: &Path,
    names: &[&str],
) -> (Node, Hash256, Vec<Mutex<Wallet>>) {
    let (node, root, ours, _) = chain_with_a_vault_of(dir, names, VaultKind::Locked);
    (node, root, ours)
}

/// [`chain_with_a_vault_made_elsewhere`] with a vault of `kind`, and the other software's wallet.
fn chain_with_a_vault_of(
    dir: &Path,
    names: &[&str],
    kind: VaultKind,
) -> (Node, Hash256, Vec<Mutex<Wallet>>, Mutex<Wallet>) {
    test_switch::set(Some(false));
    let node = Node::open(NodeConfig::new(dir.join("node"), NET)).unwrap();
    let ours: Vec<Mutex<Wallet>> = names.iter().map(|n| create(dir, n)).collect();
    let addr = g(&ours[0]).receive_address().unwrap();
    node.generate(2, &addr.lock(), 1_000_000).unwrap();
    node.generate(100, &miner(), 1_000_000).unwrap();
    for w in &ours {
        synced(&node, w);
        assert!(g(w).balances().total() > Amount::ZERO);
    }
    // Elsewhere, where vaults are open: the same words make and fund a vault.
    test_switch::set(Some(true));
    let other = create(dir, "elsewhere");
    synced(&node, &other);
    let (lock, recovery) = match kind {
        VaultKind::Locked => (node.state().chain.height() + 1_000, None),
        VaultKind::Recovery => (
            500,
            Some(ltr_crypto::SecretKey::from_seed(&[0xDD; 32]).public_key()),
        ),
    };
    let mut new = g(&other)
        .create_tree_vault(kind, Amount::from_units(VAULT), lock, recovery, RATE)
        .unwrap();
    g(&other).save_vault(&new.record).unwrap();
    g(&other).sign_pslt(&mut new.pslt).unwrap();
    let tx = new.pslt.finalize().unwrap();
    node.submit_tx(tx.clone()).unwrap();
    g(&other).record_sent(&tx).unwrap();
    node.generate(1, &miner(), 1_000_000).unwrap();
    node.generate(3, &miner(), 1_000_000).unwrap();
    // A third party pays into it (a block's reward here), touching none of the wallet's coins.
    node.generate(1, &treevault::lock_of(&new.record.root), 1_000_000)
        .unwrap();
    node.generate(2, &miner(), 1_000_000).unwrap();
    synced(&node, &other);
    assert_eq!(g(&other).vault_coins(None).len(), 2);
    test_switch::set(Some(false));
    for w in &ours {
        synced(&node, w);
    }
    (node, new.record.root, ours, other)
}

/// Spend the vault from `w` and send it; returns the transaction, not yet in a block.
fn spend_vault(
    node: &Node,
    w: &Mutex<Wallet>,
    root: &Hash256,
    action: VaultAction,
    to: Option<ltr_primitives::Address>,
) -> Transaction {
    let mut s = g(w).vault_spend(root, action, to, RATE).unwrap();
    g(w).sign_pslt(&mut s.pslt).unwrap();
    let tx = s.pslt.finalize().unwrap();
    node.submit_tx(tx.clone()).unwrap();
    g(w).record_sent(&tx).unwrap();
    tx
}

/// An address of nobody here.
fn outside() -> ltr_primitives::Address {
    let key = ltr_crypto::SecretKey::from_seed(&[0xCC; 32]).public_key();
    ltr_primitives::Address::from_lock(&OutputLock::p2pqh(&key), NET).unwrap()
}

#[test]
fn a_vault_closed_while_the_scan_is_under_way_does_not_leave_a_coin_that_is_not_there() {
    // covers: [WAL-15]
    // The renewal is in a block synced with the switch off, so it is not kept. The coin it made is
    // then spent to an outside address in a block synced while the scan has not reached the renewal:
    // that spend touches nothing the wallet knows yet.
    let dir = tempfile::tempdir().unwrap();
    let (node, root, ours, other) = chain_with_a_vault_of(dir.path(), &["a"], VaultKind::Recovery);
    // The third party's payment is a block's reward: it is spent once it has matured.
    node.generate(100, &miner(), 1_000_000).unwrap();
    test_switch::set(Some(true));
    synced(&node, &other);
    spend_vault(&node, &other, &root, VaultAction::Renew, None);
    node.generate(1, &miner(), 1_000_000).unwrap();
    synced(&node, &other);
    test_switch::set(Some(false));
    let w = &ours[0];
    synced(&node, w);

    test_switch::set(Some(true));
    g(w).lock();
    g(w).unlock(PW, None).unwrap();
    let src = Src {
        fail_after: Some(30),
        ..Src::new(&node)
    };
    assert!(sync(w, &src).unwrap().vault_scan_pending);
    // Closed elsewhere, to an outside address, while the scan waits at block 31.
    let close = spend_vault(&node, &other, &root, VaultAction::Close, Some(outside()));
    node.generate(1, &miner(), 1_000_000).unwrap();
    synced(&node, &other);
    assert_eq!(g(&other).vault_coins(None).len(), 0);
    let src = Src {
        fail_after: Some(1),
        ..Src::new(&node)
    };
    let r = sync(w, &src).unwrap();
    assert!(r.connected == 1 && r.vault_scan_pending);

    // The scan goes on to its end: the wallet knows the vault is empty, and by which transaction.
    let (r, _) = synced(&node, w);
    assert!(!r.vault_scan_pending);
    assert_eq!(g(w).vault_scan(), Some(VaultScan::Done { from: 1 }));
    assert!(g(w).txs.contains_key(&close.txid()));
    assert_eq!(g(w).vault_coins(Some(&root)), vec![]);
    test_switch::set(None);
}

#[test]
fn the_scan_confirms_a_vault_transaction_the_wallet_kept_as_dropped() {
    // covers: [WAL-15]
    // A renewal in a synced block, not kept there, seen once in the mempool while the node was on
    // another branch, and gone from it when the node came back: the chain has it, so it counts.
    let dir = tempfile::tempdir().unwrap();
    let (node, root, ours, other) = chain_with_a_vault_of(dir.path(), &["a"], VaultKind::Recovery);
    node.generate(100, &miner(), 1_000_000).unwrap();
    test_switch::set(Some(true));
    synced(&node, &other);
    let renewal = spend_vault(&node, &other, &root, VaultAction::Renew, None);
    node.generate(1, &miner(), 1_000_000).unwrap();
    synced(&node, &other);
    test_switch::set(Some(false));
    let w = &ours[0];
    synced(&node, w);
    test_switch::set(Some(true));
    g(w).lock();
    g(w).unlock(PW, None).unwrap();
    let src = Src {
        fail_after: Some(30),
        ..Src::new(&node)
    };
    assert!(sync(w, &src).unwrap().vault_scan_pending);
    let txid = renewal.txid();
    {
        let mut w = g(w);
        let read = w.begin_mempool_read();
        w.update_mempool(read, &[txid].into(), vec![renewal])
            .unwrap();
        let read = w.begin_mempool_read();
        w.update_mempool(read, &[].into(), vec![]).unwrap();
        assert_eq!(w.txs[&txid].status, TxStatus::Dropped);
    }
    synced(&node, w);
    assert!(matches!(g(w).txs[&txid].status, TxStatus::Confirmed { .. }));
    assert_eq!(g(w).vault_coins(None), g(&other).vault_coins(None));
    test_switch::set(None);
}

#[test]
fn a_scan_whose_blocks_the_node_no_longer_has_says_where_it_stopped() {
    // covers: [WAL-15]
    // The vault was closed elsewhere in a block of the scan. A pruned node does not have it any
    // more: the wallet still counts the coin, so it has to say that it is not done.
    let dir = tempfile::tempdir().unwrap();
    let (node, root, ours, other) = chain_with_a_vault_of(dir.path(), &["a"], VaultKind::Recovery);
    node.generate(100, &miner(), 1_000_000).unwrap();
    test_switch::set(Some(true));
    synced(&node, &other);
    spend_vault(&node, &other, &root, VaultAction::Close, Some(outside()));
    node.generate(1, &miner(), 1_000_000).unwrap();
    test_switch::set(Some(false));
    let w = &ours[0];
    synced(&node, w);
    test_switch::set(Some(true));
    g(w).lock();
    g(w).unlock(PW, None).unwrap();
    assert_eq!(g(w).vault_scan_stopped_at(), None);
    for _ in 0..2 {
        let gone = Src {
            fail_after: Some(0),
            ..Src::new(&node)
        };
        assert!(sync(w, &gone).unwrap().vault_scan_pending);
        assert_eq!(g(w).vault_scan_stopped_at(), Some(1));
        assert_eq!(g(w).vault_coins(None).len(), 1);
    }
    assert!(!g(w).note_vault_scan_stop(), "said once");
    // A node that has them: the scan ends, and the coin is gone.
    synced(&node, w);
    assert_eq!(g(w).vault_scan_stopped_at(), None);
    assert_eq!(g(w).vault_scan(), Some(VaultScan::Done { from: 1 }));
    assert_eq!(g(w).vault_coins(None), vec![]);
    test_switch::set(None);
}

#[test]
fn the_scan_reads_only_the_blocks_the_wallet_synced() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let (node, _, ours) = chain_with_a_vault_made_elsewhere(dir.path(), &["a"]);
    let w = &ours[0];
    test_switch::set(Some(true));
    g(w).lock();
    g(w).unlock(PW, None).unwrap();
    // The node names another block after the scan's fifth: the scan waits for the next sync, which
    // follows the node first. That is no missing block.
    let strays = Src {
        strays_after: Cell::new(Some(5)),
        ..Src::new(&node)
    };
    assert!(sync(w, &strays).unwrap().vault_scan_pending);
    assert_eq!(g(w).vault_scan_next(), Some(6));
    assert_eq!(g(w).vault_scan_stopped_at(), None);
    // A block that is not the one synced at that height is not taken, under either name.
    let at = |h: u32| node.state().chain.block_hash(h).unwrap();
    let block = |h: u32| Src::new(&node).block(&at(h)).unwrap();
    for (named, given) in [(5, 5), (5, 6), (6, 5)] {
        let taken = g(w).apply_vault_scan_block(6, at(named), &block(given));
        assert!(taken.is_err(), "block {given} as {named}");
    }
    assert_eq!(g(w).vault_scan_next(), Some(6));
    synced(&node, w);
    assert_eq!(g(w).vault_coins(None).len(), 2);
    test_switch::set(None);
}

#[test]
fn a_wallet_synced_with_the_switch_off_finds_its_vault_once_the_switch_is_on() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let (node, root, ours) = chain_with_a_vault_made_elsewhere(dir.path(), &["a"]);
    let w = &ours[0];
    // Switch off: the funding was kept (it spent the wallet's coins), the vault is not known,
    // nothing is read again and no scan is recorded, even after an unlock.
    g(w).lock();
    g(w).unlock(PW, None).unwrap();
    let (r, served) = synced(&node, w);
    assert_eq!((r.vault_scanned, served, r.connected), (0, 0, 0));
    assert!(g(w).vaults().is_empty() && g(w).vault_coins(None).is_empty());
    assert!(g(w).vault_scan().is_none() && !holds_scan_record(&g(w)));
    assert!(g(w).tree_vaults.memo_key.is_none());

    // The switch comes on: a sync before the first unlock has no memo key and waits.
    test_switch::set(Some(true));
    g(w).lock();
    let (r, served) = synced(&node, w);
    assert_eq!((r.vault_scanned, served), (0, 0));
    assert!(g(w).vault_scan().is_none());
    // The first unlock, then the first sync: the scan reads the synced blocks again, once.
    g(w).unlock(PW, None).unwrap();
    let tip = node.state().chain.height();
    let (r, served) = synced(&node, w);
    assert!(!r.vault_scan_pending);
    assert_eq!(r.vault_scanned, tip, "blocks 1 to the tip, read again");
    assert_eq!(served, tip);
    assert_eq!(r.vault_found, 1, "the third party's payment into the vault");
    {
        let wallet = g(w);
        assert_eq!(wallet.vault_scan(), Some(VaultScan::Done { from: 1 }));
        assert_eq!(
            wallet.vaults().iter().map(|v| v.root).collect::<Vec<_>>(),
            vec![root]
        );
        let coins = wallet.vault_coins(Some(&root));
        assert_eq!(coins.len(), 2, "the funding and the payment into it");
        assert!(coins.iter().all(|c| c.height.is_some()));
        // Ordinary coins are as they were: no vault coin is spendable as one.
        assert!(
            wallet
                .utxos()
                .iter()
                .all(|u| coins.iter().all(|c| c.outpoint != u.outpoint))
        );
    }
    // Never twice: later syncs read nothing again, and a reopened wallet has the record.
    let (r, served) = synced(&node, w);
    assert_eq!((r.vault_scanned, served), (0, 0));
    let path = dir.path().join("a");
    drop(ours);
    let reopened = Mutex::new(Wallet::open(&path, NET, opts()).unwrap());
    assert_eq!(g(&reopened).vault_scan(), Some(VaultScan::Done { from: 1 }));
    let (r, served) = synced(&node, &reopened);
    assert_eq!((r.vault_scanned, served), (0, 0));
    assert_eq!(g(&reopened).vault_coins(Some(&root)).len(), 2);
    test_switch::set(None);
}

#[test]
fn an_interrupted_scan_resumes_and_ends_as_an_uninterrupted_one() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let (node, root, ours) =
        chain_with_a_vault_made_elsewhere(dir.path(), &["whole", "cut", "rolled"]);
    test_switch::set(Some(true));
    for w in &ours {
        g(w).lock();
        g(w).unlock(PW, None).unwrap();
    }
    let (whole, cut, rolled) = (&ours[0], &ours[1], &ours[2]);
    synced(&node, whole);
    assert_eq!(g(whole).vault_scan(), Some(VaultScan::Done { from: 1 }));

    // The connection is lost after 30 blocks: the sync itself ends well, the scan waits.
    for w in [cut, rolled] {
        let src = Src {
            fail_after: Some(30),
            ..Src::new(&node)
        };
        let r = sync(w, &src).unwrap();
        assert!(r.vault_scan_pending);
        assert_eq!(r.vault_scanned, 30);
        let end = node.state().chain.height() + 1;
        assert_eq!(
            g(w).vault_scan(),
            Some(VaultScan::Pending {
                from: 1,
                next: 31,
                end
            })
        );
    }
    // A crash: the wallet is opened again from its files, locked, and goes on from block 31.
    let path = dir.path().join("cut");
    let [whole, cut, rolled] = <[Mutex<Wallet>; 3]>::try_from(ours).ok().unwrap();
    drop(cut);
    let cut = Mutex::new(Wallet::open(&path, NET, opts()).unwrap());
    assert_eq!(g(&cut).vault_scan_next(), Some(31));
    let (r, _) = synced(&node, &cut);
    assert!(!r.vault_scan_pending);
    assert_eq!(r.vault_scanned, node.state().chain.height() - 30);
    // A rollback below the scan's next block: the sync applies those blocks again with the
    // vault known, so the scan is done and nothing is lost.
    g(&rolled).rollback_to(Some(20)).unwrap();
    assert_eq!(g(&rolled).vault_scan(), Some(VaultScan::Done { from: 1 }));
    synced(&node, &rolled);

    let expect = vault_view(&g(&whole));
    assert_eq!(expect.1.len(), 2);
    assert!(expect.0.contains(&root));
    for w in [&cut, &rolled] {
        assert_eq!(vault_view(&g(w)), expect);
        assert_eq!(g(w).vault_scan(), g(&whole).vault_scan());
        assert_eq!(g(w).balances(), g(&whole).balances());
    }
    test_switch::set(None);
}

#[test]
fn a_wallet_made_after_the_switch_and_a_watch_only_wallet_never_rescan() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let (node, root, ours) = chain_with_a_vault_made_elsewhere(dir.path(), &["old"]);
    test_switch::set(Some(true));
    // Made (restored from the same words) after the switch: done at once, from its birth; its own
    // sync reads every memo, so it finds the vault without reading any block twice.
    let new = create(dir.path(), "new");
    assert_eq!(g(&new).vault_scan(), Some(VaultScan::Done { from: 0 }));
    let (r, served) = synced(&node, &new);
    assert_eq!(r.vault_scanned, 0);
    assert_eq!(served, r.connected);
    assert_eq!(g(&new).vault_coins(Some(&root)).len(), 2);

    // Watch-only: no memo key, so no scan and no record; its vaults come from a sheet, whose
    // import scans from the sheet's height itself.
    let keys: Vec<WatchKey> = g(&ours[0]).export_watch_keys_ahead(5).unwrap();
    let watch =
        Mutex::new(Wallet::create_watch_only(&dir.path().join("watch"), NET, &keys, 0).unwrap());
    let (r, served) = synced(&node, &watch);
    assert_eq!(r.vault_scanned, 0);
    assert_eq!(served, r.connected);
    assert!(g(&watch).vault_scan().is_none() && !holds_scan_record(&g(&watch)));
    assert!(g(&watch).check_vaults().is_ok());
    test_switch::set(None);
}

#[test]
fn a_spend_sent_while_the_mempool_was_read_is_not_taken_for_replaced() {
    // covers: [WAL-15]
    // The answer is older than this wallet's own renewal and shows another spend of the same coin,
    // which the wallet had not seen when it sent.
    let dir = tempfile::tempdir().unwrap();
    test_switch::set(Some(true));
    let (node, root, ours, other) = chain_with_a_vault_of(dir.path(), &["a"], VaultKind::Recovery);
    test_switch::set(Some(true));
    let w = &ours[0];
    synced(&node, w);
    g(w).lock();
    g(w).unlock(PW, None).unwrap();
    synced(&node, w);
    let spend = |w: &Mutex<Wallet>, rate: u64| {
        let mut s = g(w)
            .vault_spend(&root, VaultAction::Renew, None, rate)
            .unwrap();
        g(w).sign_pslt(&mut s.pslt).unwrap();
        s.pslt.finalize().unwrap()
    };
    let (theirs, own) = (spend(&other, RATE), spend(w, 2 * RATE));
    let read = g(w).begin_mempool_read();
    g(w).record_sent(&own).unwrap();
    let present = HashSet::from([theirs.txid()]);
    let status = || g(w).txs.get(&own.txid()).unwrap().status;
    g(w).look_at_vault_spends(read, &present, vec![theirs.clone()])
        .unwrap();
    assert_eq!(status(), TxStatus::Pending);
    // A read that began later decides.
    let read = g(w).begin_mempool_read();
    g(w).look_at_vault_spends(read, &present, vec![]).unwrap();
    assert_eq!(status(), TxStatus::Dropped);
    test_switch::set(None);
}
