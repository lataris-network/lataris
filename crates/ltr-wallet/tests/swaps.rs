//! What the wallet keeps and builds for swaps (docs/SWAPS.md): swap rows in `wallet.redb`
//! ([WAL-13] row kind 8, sealed like the rest of an encrypted database), the swap counter, the
//! seed the swap keys come from, and the transaction that funds a swap's policy-tree lock with the
//! swap's 78-byte memo beside it.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;
use std::sync::Mutex;

use ltr_node::{Node, NodeConfig};
use ltr_primitives::lock::{LockKind, VERSION_POLICY_TREE};
use ltr_primitives::{Amount, BlockHash, Network, Transaction, Txid};
use ltr_wallet::file::KdfParams;
use ltr_wallet::{ChainSource, Mnemonic, TxStatus, Wallet, WalletError, WalletOptions, sync};

const PW: &str = "test password";

fn opts(encrypt_db: bool) -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead: 25,
        allow_weak_kdf: false,
        encrypt_db,
    }
}

fn create(dir: &Path, network: Network, encrypt_db: bool) -> Wallet {
    let m = Mnemonic::from_entropy(&[7; 32]);
    Wallet::create(dir, network, PW, &m, "", 0, opts(encrypt_db)).unwrap()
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

#[test]
fn swap_rows_survive_a_reopen() {
    // covers: [WAL-13] (swap rows, kind 8)
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w");
    {
        let mut w = create(&path, Network::Regtest, false);
        assert_eq!(w.swap_rows(), vec![]);
        w.put_swap_row([1; 16], b"first".to_vec()).unwrap();
        w.put_swap_row([2; 16], b"second".to_vec()).unwrap();
        w.put_swap_row([1; 16], b"first, changed".to_vec()).unwrap();
    }
    let w = Wallet::open(&path, Network::Regtest, opts(false)).unwrap();
    assert_eq!(
        w.swap_rows(),
        vec![
            ([1; 16], b"first, changed".to_vec()),
            ([2; 16], b"second".to_vec())
        ]
    );
    assert_eq!(w.swap_row(&[2; 16]), Some(b"second".to_vec()));
    assert_eq!(w.swap_row(&[3; 16]), None);
}

#[test]
fn swap_counter_never_repeats() {
    // covers: [WAL-13] (the one counter `n` of every swap, design §4.1)
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w");
    {
        let mut w = create(&path, Network::Regtest, false);
        assert_eq!(w.next_swap_index().unwrap(), 0);
        assert_eq!(w.next_swap_index().unwrap(), 1);
    }
    let mut w = Wallet::open(&path, Network::Regtest, opts(false)).unwrap();
    assert_eq!(
        (w.swap_index(), w.swap_index()),
        (2, 2),
        "reading uses none"
    );
    assert_eq!(w.next_swap_index().unwrap(), 2, "survives a reopen");
    w.bump_swap_index_past(10).unwrap();
    assert_eq!(w.next_swap_index().unwrap(), 11);
    w.bump_swap_index_past(3).unwrap();
    assert_eq!(w.next_swap_index().unwrap(), 12, "never goes back");
}

#[test]
fn swap_rows_are_sealed_in_an_encrypted_db() {
    // covers: [WAL-13]
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w");
    {
        let mut w = create(&path, Network::Regtest, true);
        w.put_swap_row([9; 16], b"terms and state".to_vec())
            .unwrap();
        assert_eq!(w.next_swap_index().unwrap(), 0);
    }
    // Nothing of it is on disk in plaintext.
    let bytes = std::fs::read(path.join("wallet.redb")).unwrap();
    assert!(
        !bytes.windows(15).any(|w| w == b"terms and state"),
        "a swap row in plaintext"
    );
    let mut w = Wallet::open(&path, Network::Regtest, opts(true)).unwrap();
    assert!(
        w.swap_rows().is_empty(),
        "sealed until the password is given"
    );
    assert!(matches!(
        w.put_swap_row([8; 16], b"x".to_vec()),
        Err(WalletError::DbLocked)
    ));
    w.unlock(PW, None).unwrap();
    assert_eq!(w.swap_row(&[9; 16]), Some(b"terms and state".to_vec()));
    assert_eq!(w.next_swap_index().unwrap(), 1);
    w.lock();
    assert!(w.swap_rows().is_empty(), "forgotten with the rest at lock");
    // Decrypting and encrypting again carry the rows.
    w.unlock(PW, None).unwrap();
    w.decrypt_db(PW).unwrap();
    assert_eq!(w.swap_row(&[9; 16]), Some(b"terms and state".to_vec()));
    drop(w);
    let mut w = Wallet::open(&path, Network::Regtest, opts(false)).unwrap();
    assert_eq!(w.swap_row(&[9; 16]), Some(b"terms and state".to_vec()));
    w.unlock(PW, None).unwrap();
    w.encrypt_db(PW).unwrap();
    assert_eq!(w.next_swap_index().unwrap(), 2);
    drop(w);
    let mut w = Wallet::open(&path, Network::Regtest, opts(true)).unwrap();
    w.unlock(PW, None).unwrap();
    assert_eq!(w.swap_row(&[9; 16]), Some(b"terms and state".to_vec()));
}

#[test]
fn open_swap_rows_stay_in_memory_across_a_lock_of_an_encrypted_db() {
    // covers: docs/SWAPS.md "Keys while locked" (review C, M2: an encrypted database's open swaps
    // go on while it is locked)
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w");
    let mut w = create(&path, Network::Regtest, true);
    // The swap engine says which rows are open swaps: here, every row but "done".
    w.hold_swap_rows(std::sync::Arc::new(|row: &[u8]| row != b"done"));
    w.put_swap_row([1; 16], b"open".to_vec()).unwrap();
    w.put_swap_row([2; 16], b"done".to_vec()).unwrap();
    w.lock();
    assert!(w.is_db_sealed());
    assert!(w.swap_rows_held(), "the open swaps were kept at the seal");
    assert_eq!(w.swap_rows(), vec![([1; 16], b"open".to_vec())]);
    assert_eq!(
        w.swap_row(&[2; 16]),
        None,
        "a finished swap goes with the rest"
    );
    // An open swap steps on while sealed; nothing new starts.
    w.put_swap_row([1; 16], b"claimed".to_vec()).unwrap();
    assert!(matches!(
        w.put_swap_row([3; 16], b"new".to_vec()),
        Err(WalletError::DbLocked)
    ));
    assert!(matches!(w.next_swap_index(), Err(WalletError::DbLocked)));
    // Nothing of it reached the disk in plaintext. (Read while the wallet stays open, as the test
    // goes on with what it holds in memory; Windows refuses reading a file an open database locks,
    // so the check runs elsewhere — the sealing code is the same on every system.)
    #[cfg(not(windows))]
    {
        let bytes = std::fs::read(path.join("wallet.redb")).unwrap();
        assert!(!bytes.windows(7).any(|b| b == b"claimed"));
    }
    // A second lock (an unlock timeout while sealed) keeps what was written.
    w.lock();
    assert_eq!(w.swap_row(&[1; 16]), Some(b"claimed".to_vec()));
    // The unlock writes it to the database.
    w.unlock(PW, None).unwrap();
    assert!(!w.swap_rows_held());
    assert_eq!(w.swap_row(&[1; 16]), Some(b"claimed".to_vec()));
    assert_eq!(w.swap_row(&[2; 16]), Some(b"done".to_vec()));
    drop(w);
    let mut w = Wallet::open(&path, Network::Regtest, opts(true)).unwrap();
    assert!(!w.swap_rows_held(), "after a restart, nothing is held");
    assert_eq!(w.swap_rows(), vec![]);
    w.unlock(PW, None).unwrap();
    assert_eq!(w.swap_row(&[1; 16]), Some(b"claimed".to_vec()));
}

#[test]
fn without_a_hold_a_lock_forgets_every_swap_row() {
    // covers: [WAL-13] (the default: nothing of an encrypted database stays in memory)
    let dir = tempfile::tempdir().unwrap();
    let mut w = create(&dir.path().join("w"), Network::Regtest, true);
    w.put_swap_row([1; 16], b"open".to_vec()).unwrap();
    w.lock();
    assert!(!w.swap_rows_held());
    assert_eq!(w.swap_rows(), vec![]);
    assert!(matches!(
        w.put_swap_row([1; 16], b"claimed".to_vec()),
        Err(WalletError::DbLocked)
    ));
}

#[test]
fn swap_seed_needs_an_unlock() {
    // covers: [WAL-1] (the swap keys come from the same seed, design §4.1)
    let dir = tempfile::tempdir().unwrap();
    let mut w = create(&dir.path().join("w"), Network::Regtest, false);
    w.lock();
    assert!(matches!(w.swap_seed(), Err(WalletError::Locked)));
    w.unlock(PW, None).unwrap();
    let seed = w.swap_seed().unwrap();
    assert_eq!(*seed, *Mnemonic::from_entropy(&[7; 32]).to_seed(""));
}

/// A regtest wallet with mature coins, synced to `node`.
fn funded(dir: &Path) -> (Node, Mutex<Wallet>) {
    let node = Node::open(NodeConfig::new(dir.join("node"), Network::Regtest)).unwrap();
    let mut w = create(&dir.join("w"), Network::Regtest, false);
    let addr = w.receive_address().unwrap();
    node.generate(102, &addr.lock(), 1_000_000).unwrap();
    let w = Mutex::new(w);
    sync(&w, &Src(&node)).unwrap();
    (node, w)
}

#[test]
fn funding_pslt_pays_the_tree_and_the_memo() {
    // covers: [PT-TREE] [WAL-4] (design §4.3: the memo as a data carrier beside the lock)
    let dir = tempfile::tempdir().unwrap();
    let (node, w) = funded(dir.path());
    let mut g = w.lock().unwrap();
    g.unlock(PW, None).unwrap();
    let root = [0x5a; 32];
    let mut memo = [0u8; 78];
    memo[0] = 0x01;
    let amount = Amount::from_units(250_000_000);
    let mut pslt = g.create_tree_funding_pslt(&root, amount, &memo, 2).unwrap();
    assert_eq!(g.sign_pslt(&mut pslt).unwrap(), pslt.tx.inputs.len());
    let tx = pslt.finalize().unwrap();
    let tree: Vec<_> = tx
        .outputs
        .iter()
        .filter(|o| o.lock.version == VERSION_POLICY_TREE)
        .collect();
    assert_eq!(tree.len(), 1);
    assert_eq!(tree[0].lock.program, root.to_vec());
    assert_eq!(tree[0].value, amount);
    let data: Vec<_> = tx
        .outputs
        .iter()
        .filter_map(|o| match o.lock.kind() {
            LockKind::DataCarrier(d) => Some(d.to_vec()),
            _ => None,
        })
        .collect();
    assert_eq!(data, vec![memo.to_vec()]);
    // The node takes it (policy-tree outputs are standard where active, [POL-2]).
    node.submit_tx(tx.clone()).unwrap();
}

#[test]
fn funding_tx_is_recorded_as_pending() {
    // covers: [WAL-4] (two payments never pick the same coins)
    let dir = tempfile::tempdir().unwrap();
    let (_node, w) = funded(dir.path());
    let mut g = w.lock().unwrap();
    g.unlock(PW, None).unwrap();
    let mut pslt = g
        .create_tree_funding_pslt(&[1; 32], Amount::from_units(100_000_000), &[1; 78], 2)
        .unwrap();
    g.sign_pslt(&mut pslt).unwrap();
    let tx = pslt.finalize().unwrap();
    g.record_sent(&tx).unwrap();
    assert_eq!(
        g.transaction(&tx.txid()).map(|r| r.status),
        Some(TxStatus::Pending)
    );
    let spent: Vec<_> = tx.inputs.iter().map(|i| i.prevout).collect();
    assert!(
        g.utxos()
            .iter()
            .filter(|u| u.spendable)
            .all(|u| !spent.contains(&u.outpoint)),
        "the funding's coins are no longer offered"
    );
}

#[test]
fn policy_trees_are_active_for_funding_on_main_and_the_testnet() {
    // covers: design §2.4 (wallets create a 0x05 output only where the rule is active for the
    // next block: every network, from genesis, SPEC §6.1)
    for net in [Network::Main, Network::Devnet] {
        let dir = tempfile::tempdir().unwrap();
        // Building needs no unlock (and the test's weak key derivation would be refused off regtest).
        let mut w = create(&dir.path().join("w"), net, false);
        assert!(w.policy_tree_active(), "{net}");
        // A wallet that has not synced still cannot fund one, but not for want of the rule.
        let e = w
            .create_tree_funding_pslt(&[1; 32], Amount::from_units(100_000_000), &[1; 78], 2)
            .unwrap_err();
        assert!(!e.to_string().contains("not active"), "{net}: {e}");
    }
}

#[test]
fn funding_refuses_a_lock_below_the_dust_limit() {
    // covers: [POL-3] (policy-tree dust 6,000 units)
    let dir = tempfile::tempdir().unwrap();
    let (_node, w) = funded(dir.path());
    let mut g = w.lock().unwrap();
    let e = g
        .create_tree_funding_pslt(&[1; 32], Amount::from_units(5_999), &[1; 78], 2)
        .unwrap_err();
    assert!(e.to_string().contains("dust"), "{e}");
}

#[test]
fn swap_settings_are_kept_beside_the_records() {
    // covers: [WAL-13] (the makers a user adds stay with the wallet)
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w");
    {
        let mut w = create(&path, Network::Regtest, false);
        w.put_swap_setting("makers", b"[1]".to_vec()).unwrap();
        w.put_swap_row([4; 16], b"r".to_vec()).unwrap();
        assert!(w.put_swap_setting("counter", vec![]).is_err());
        assert!(w.put_swap_setting("sixteen bytes!!!", vec![]).is_err());
    }
    let w = Wallet::open(&path, Network::Regtest, opts(false)).unwrap();
    assert_eq!(w.swap_setting("makers"), Some(b"[1]".to_vec()));
    assert_eq!(w.swap_rows().len(), 1);
}
