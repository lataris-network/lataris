//! The encrypted wallet database ([WAL-13], docs/WALLET.md "Encrypted wallet database"):
//! creating one, migrating a plaintext wallet both ways, restarts, wrong passwords, what a
//! locked wallet leaves readable in `wallet.redb`, waiting to sync, and crash safety.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, Block, BlockHash, Network, Transaction, Txid};
use ltr_wallet::file::KdfParams;
use ltr_wallet::{
    ChainSource, KeyChain, LabelRef, Mnemonic, Wallet, WalletError, WalletOptions, WatchKey, sync,
};
use redb::{ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};

const NET: Network = Network::Regtest;
const PW: &str = "test password";
const LABEL: &str = "Landlord rent account zq7";
const TX_LABEL: &str = "January rent payment kx4";

fn opts(encrypt_db: bool) -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead: 25,
        allow_weak_kdf: false,
        encrypt_db,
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
    fn block(&self, hash: &BlockHash) -> Result<Block, String> {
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

fn mnemonic() -> Mnemonic {
    Mnemonic::from_entropy(&[21; 32])
}

/// What a wallet shows, to compare before and after a restart or a migration.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    synced: Option<u32>,
    birth: u32,
    txids: Vec<Txid>,
    balances: ltr_wallet::Balances,
    labels: Vec<(String, String)>,
    tx_labels: Vec<(Txid, String)>,
    receive: Vec<String>,
}

fn seen(w: &Wallet) -> Seen {
    let mut txids: Vec<Txid> = w.history().iter().map(|t| t.txid).collect();
    txids.sort_by_key(|t| *t.as_bytes());
    Seen {
        synced: w.synced_height(),
        birth: w.birth_height(),
        txids,
        balances: w.balances(),
        labels: w
            .labels()
            .iter()
            .map(|(a, l)| (a.clone(), l.clone()))
            .collect(),
        tx_labels: w.tx_labels().iter().map(|(t, l)| (*t, l.clone())).collect(),
        receive: w
            .receive_addresses()
            .iter()
            .map(|r| r.address.to_string())
            .collect(),
    }
}

/// A wallet in `dir` with an address that mined 3 blocks, a label on it and one on a
/// transaction, synced. Returns the address.
fn fill(w: &Mutex<Wallet>, n: &Node) -> Address {
    let addr = w.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    w.lock()
        .unwrap()
        .set_label(&addr.to_string(), LABEL)
        .unwrap();
    n.generate(3, &addr.lock(), 1_000_000).unwrap();
    sync(w, &Src(n)).unwrap();
    let txid = w.lock().unwrap().history()[0].txid;
    w.lock()
        .unwrap()
        .set_label_of(LabelRef::Tx(txid), TX_LABEL)
        .unwrap();
    addr
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// Every byte string of `w` that names it: addresses (text and program), public keys, txids,
/// labels.
fn revealing(w: &Wallet, addr: &Address) -> Vec<(String, Vec<u8>)> {
    let mut out = vec![
        ("address".to_owned(), addr.to_string().into_bytes()),
        ("program".to_owned(), addr.lock().program),
        ("label".to_owned(), LABEL.as_bytes().to_vec()),
        ("tx label".to_owned(), TX_LABEL.as_bytes().to_vec()),
    ];
    for r in w.receive_addresses() {
        out.push((format!("program {}", r.index), r.address.lock().program));
    }
    for k in w.export_watch_keys().iter().take(5) {
        out.push((
            "public key".to_owned(),
            k.public_key.as_bytes()[..64].to_vec(),
        ));
    }
    for t in w.history() {
        out.push(("txid".to_owned(), t.txid.as_bytes().to_vec()));
    }
    out
}

const META: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("meta");
const KEYS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("keys");
const TXS: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("txs");
const LABELS: TableDefinition<'_, &str, &str> = TableDefinition::new("labels");

/// Open `wallet.redb` with redb itself, as someone who copied the file would.
fn raw_tables(dir: &Path) -> (Vec<String>, u64, u64, u64) {
    let db = redb::Database::open(dir.join("wallet.redb")).unwrap();
    let txn = db.begin_read().unwrap();
    let meta: Vec<String> = txn
        .open_table(META)
        .unwrap()
        .iter()
        .unwrap()
        .map(|i| i.unwrap().0.value().to_owned())
        .collect();
    let keys = txn.open_table(KEYS).unwrap().len().unwrap();
    let txs = txn.open_table(TXS).unwrap().len().unwrap();
    let labels = txn.open_table(LABELS).unwrap().len().unwrap();
    (meta, keys, txs, labels)
}

#[test]
fn a_locked_encrypted_wallet_reveals_no_address_or_label_in_its_file() {
    // covers: [WAL-13]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let enc_dir = dir.path().join("enc");
    let plain_dir = dir.path().join("plain");
    let enc =
        Mutex::new(Wallet::create(&enc_dir, NET, PW, &mnemonic(), "", 0, opts(true)).unwrap());
    let plain =
        Mutex::new(Wallet::create(&plain_dir, NET, PW, &mnemonic(), "", 0, opts(false)).unwrap());
    let addr = fill(&enc, &n);
    assert_eq!(
        fill(&plain, &n),
        addr,
        "the same words give the same address"
    );
    let needles = revealing(&enc.lock().unwrap(), &addr);
    assert!(needles.len() >= 13, "{}", needles.len());
    enc.lock().unwrap().lock();
    drop(enc);
    drop(plain);

    // The control: the plaintext wallet's file holds every one of them, so the scan can see them.
    let plain_bytes = std::fs::read(plain_dir.join("wallet.redb")).unwrap();
    for (what, needle) in &needles {
        assert!(
            contains(&plain_bytes, needle),
            "plaintext file lacks the {what}"
        );
    }
    // The encrypted file holds none.
    let enc_bytes = std::fs::read(enc_dir.join("wallet.redb")).unwrap();
    for (what, needle) in &needles {
        assert!(
            !contains(&enc_bytes, needle),
            "encrypted file shows the {what}"
        );
    }
    // Opened with redb directly: the record tables are empty, and the meta table holds only the
    // network, kind, format version and key header.
    let (mut meta, keys, txs, labels) = raw_tables(&enc_dir);
    meta.sort();
    assert_eq!(meta, ["dbcrypt", "kind", "network", "version"]);
    assert_eq!((keys, txs, labels), (0, 0, 0));
    let (_, keys, txs, labels) = raw_tables(&plain_dir);
    assert!(keys > 0 && txs > 0 && labels > 0);

    // Opened by the wallet, locked: it knows its network and kind and nothing else.
    let mut w = Wallet::open(&enc_dir, NET, opts(false)).unwrap();
    assert!(w.db_encrypted());
    assert!(w.is_db_sealed());
    let info = w.info();
    assert!(info.encrypted_db && info.db_locked && info.locked);
    assert_eq!(info.tx_count, 0);
    assert_eq!(w.history(), [] as [ltr_wallet::TxSummary; 0]);
    assert!(w.labels().is_empty());
    assert_eq!(w.receive_addresses(), [] as [ltr_wallet::ReceiveAddress; 0]);
    assert!(!w.is_mine_address(&addr));
    // Nothing can be written while sealed either.
    assert!(matches!(
        w.set_label(&addr.to_string(), "x"),
        Err(WalletError::DbLocked)
    ));
}

#[test]
fn an_encrypted_wallet_round_trips_across_restarts_and_refuses_a_wrong_password() {
    // covers: [WAL-13]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let wdir = dir.path().join("w");
    let w = Mutex::new(Wallet::create(&wdir, NET, PW, &mnemonic(), "", 0, opts(true)).unwrap());
    fill(&w, &n);
    let before = seen(&w.lock().unwrap());
    assert_eq!(before.synced, Some(3));
    assert_eq!(before.txids.len(), 3);
    drop(w);

    // Restart.
    let mut w = Wallet::open(&wdir, NET, opts(false)).unwrap();
    assert!(w.is_db_sealed());
    assert!(matches!(
        w.unlock("wrong password", None),
        Err(WalletError::Decrypt)
    ));
    assert!(w.is_db_sealed(), "a refused password leaves it sealed");
    assert_eq!(w.history(), [] as [ltr_wallet::TxSummary; 0]);
    w.unlock(PW, None).unwrap();
    assert!(!w.is_db_sealed());
    assert_eq!(seen(&w), before);
    // Changes made while unlocked survive the next restart.
    let second = w.new_address(KeyChain::Receive).unwrap();
    w.set_label(&second.to_string(), "second").unwrap();
    let before = seen(&w);
    // Locking forgets everything read from the database.
    w.lock();
    assert!(w.is_db_sealed());
    assert!(w.labels().is_empty());
    drop(w);
    let mut w = Wallet::open(&wdir, NET, opts(false)).unwrap();
    w.unlock(PW, None).unwrap();
    assert_eq!(seen(&w), before);
    assert_eq!(w.labels()[&second.to_string()], "second");

    // An unlock timeout seals it again.
    w.lock();
    w.unlock(PW, Some(Duration::from_millis(1))).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert!(w.is_db_sealed());
    assert_eq!(w.history(), [] as [ltr_wallet::TxSummary; 0]);

    // A new password: the old one no longer opens either file; the new one opens both.
    w.change_password(PW, "new password").unwrap();
    assert!(w.is_db_sealed(), "a locked wallet stays locked");
    drop(w);
    let mut w = Wallet::open(&wdir, NET, opts(false)).unwrap();
    assert!(matches!(w.unlock(PW, None), Err(WalletError::Decrypt)));
    w.unlock("new password", None).unwrap();
    assert_eq!(seen(&w), before);
    assert!(!wdir.join("wallet.redb.new").exists());
}

#[test]
fn a_plaintext_wallet_migrates_to_encrypted_and_back() {
    // covers: [WAL-13]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let wdir = dir.path().join("w");
    let w = Mutex::new(Wallet::create(&wdir, NET, PW, &mnemonic(), "", 0, opts(false)).unwrap());
    let addr = fill(&w, &n);
    let needles = revealing(&w.lock().unwrap(), &addr);
    let before = seen(&w.lock().unwrap());
    w.lock().unwrap().lock();
    drop(w);

    // An existing plaintext wallet, reopened (locked), is encrypted.
    let mut w = Wallet::open(&wdir, NET, opts(false)).unwrap();
    assert!(!w.db_encrypted());
    assert!(matches!(w.encrypt_db("wrong"), Err(WalletError::Decrypt)));
    assert!(!w.db_encrypted(), "a refused password changes nothing");
    w.encrypt_db(PW).unwrap();
    assert!(w.db_encrypted());
    assert!(
        w.is_db_sealed(),
        "the wallet was locked, so it is sealed now"
    );
    assert!(matches!(w.encrypt_db(PW), Err(WalletError::Invalid(_))));
    assert!(!wdir.join("wallet.redb.new").exists());
    // The raw file is read with the wallet closed: an open database holds a lock on its file,
    // and Windows refuses other reads of a locked range.
    drop(w);
    let bytes = std::fs::read(wdir.join("wallet.redb")).unwrap();
    for (what, needle) in &needles {
        assert!(!contains(&bytes, needle), "encrypted file shows the {what}");
    }

    // After a restart, everything is there once unlocked.
    let mut w = Wallet::open(&wdir, NET, opts(false)).unwrap();
    assert!(w.is_db_sealed());
    w.unlock(PW, None).unwrap();
    assert_eq!(seen(&w), before);
    w.lock();

    // And back: decrypting needs the password, and gives a wallet that opens without one.
    assert!(matches!(w.decrypt_db("wrong"), Err(WalletError::Decrypt)));
    w.decrypt_db(PW).unwrap();
    assert!(!w.db_encrypted());
    drop(w);
    let w = Wallet::open(&wdir, NET, opts(false)).unwrap();
    assert!(!w.db_encrypted());
    assert_eq!(seen(&w), before);
    drop(w);
    let bytes = std::fs::read(wdir.join("wallet.redb")).unwrap();
    assert!(contains(&bytes, LABEL.as_bytes()));
}

#[test]
fn a_sealed_wallet_waits_to_sync_and_catches_up_after_unlock() {
    // covers: [WAL-13]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let wdir = dir.path().join("w");
    let w = Mutex::new(Wallet::create(&wdir, NET, PW, &mnemonic(), "", 0, opts(true)).unwrap());
    let addr = fill(&w, &n);
    w.lock().unwrap().lock();
    n.generate(2, &addr.lock(), 1_000_000).unwrap();
    assert!(matches!(sync(&w, &Src(&n)), Err(WalletError::DbLocked)));
    w.lock().unwrap().unlock(PW, None).unwrap();
    assert_eq!(w.lock().unwrap().synced_height(), Some(3));
    let r = sync(&w, &Src(&n)).unwrap();
    assert_eq!(r.connected, 2);
    assert_eq!(w.lock().unwrap().history().len(), 5);
}

#[test]
fn an_interrupted_migration_leaves_a_working_wallet() {
    // covers: [WAL-13]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let wdir = dir.path().join("w");
    let w = Mutex::new(Wallet::create(&wdir, NET, PW, &mnemonic(), "", 0, opts(false)).unwrap());
    fill(&w, &n);
    let before = seen(&w.lock().unwrap());
    drop(w);

    // Stopped before the rename: a partial copy next to the plaintext database is ignored and
    // removed.
    std::fs::write(wdir.join("wallet.redb.new"), b"half a database").unwrap();
    let mut w = Wallet::open(&wdir, NET, opts(false)).unwrap();
    assert_eq!(seen(&w), before);
    assert!(!wdir.join("wallet.redb.new").exists());
    w.encrypt_db(PW).unwrap();
    drop(w);

    // A password change stopped after writing the new wallet.ltw and before renaming the new
    // database: put the old database back in place and the new one beside it.
    let old_db = std::fs::read(wdir.join("wallet.redb")).unwrap();
    let mut w = Wallet::open(&wdir, NET, opts(false)).unwrap();
    w.change_password(PW, "new password").unwrap();
    drop(w);
    std::fs::rename(wdir.join("wallet.redb"), wdir.join("wallet.redb.new")).unwrap();
    std::fs::write(wdir.join("wallet.redb"), &old_db).unwrap();
    let mut w = Wallet::open(&wdir, NET, opts(false)).unwrap();
    assert!(matches!(w.unlock(PW, None), Err(WalletError::Decrypt)));
    w.unlock("new password", None).unwrap();
    assert_eq!(seen(&w), before);
    assert!(
        !wdir.join("wallet.redb.new").exists(),
        "the rename was finished"
    );
    drop(w);
    let mut w = Wallet::open(&wdir, NET, opts(false)).unwrap();
    w.unlock("new password", None).unwrap();
    assert_eq!(seen(&w), before);

    // Stopped before wallet.ltw changed: the old password still opens both, and the new
    // database beside them is dropped.
    drop(w);
    let old_db = std::fs::read(wdir.join("wallet.redb")).unwrap();
    let old_ltw = std::fs::read(wdir.join("wallet.ltw")).unwrap();
    let mut w = Wallet::open(&wdir, NET, opts(false)).unwrap();
    w.unlock("new password", None).unwrap();
    w.change_password("new password", "third password").unwrap();
    drop(w);
    std::fs::rename(wdir.join("wallet.redb"), wdir.join("wallet.redb.new")).unwrap();
    std::fs::write(wdir.join("wallet.redb"), &old_db).unwrap();
    std::fs::write(wdir.join("wallet.ltw"), &old_ltw).unwrap();
    let mut w = Wallet::open(&wdir, NET, opts(false)).unwrap();
    w.unlock("new password", None).unwrap();
    assert_eq!(seen(&w), before);
    assert!(!wdir.join("wallet.redb.new").exists());
}

#[test]
fn only_a_wallet_with_a_password_encrypts_its_database() {
    // covers: [WAL-13]
    let dir = tempfile::tempdir().unwrap();
    let mut hd = Wallet::create(
        &dir.path().join("hd"),
        NET,
        PW,
        &mnemonic(),
        "",
        0,
        opts(false),
    )
    .unwrap();
    let keys: Vec<WatchKey> = hd.export_watch_keys_ahead(30).unwrap();
    let mut watch = Wallet::create_watch_only(&dir.path().join("watch"), NET, &keys, 0).unwrap();
    assert!(matches!(watch.encrypt_db(PW), Err(WalletError::WatchOnly)));
    assert!(!watch.db_encrypted());
}

#[test]
fn an_import_that_clears_then_sets_a_label_keeps_it_across_a_lock() {
    // covers: [WAL-13]
    // A BIP-329 file may name one address twice: "" (clear) and then a label. The last one wins
    // in memory, and must win on disk too, or the label vanishes at the next unlock.
    let dir = tempfile::tempdir().unwrap();
    let wdir = dir.path().join("w");
    let mut w = Wallet::create(&wdir, NET, PW, &mnemonic(), "", 0, opts(true)).unwrap();
    if w.is_db_sealed() {
        w.unlock(PW, None).unwrap();
    }
    let a = w.new_address(KeyChain::Receive).unwrap().to_string();
    let b = w.new_address(KeyChain::Receive).unwrap().to_string();
    w.set_label(&b, "Old").unwrap();
    let jsonl = format!(
        "{{\"type\":\"addr\",\"ref\":\"{a}\",\"label\":\"\"}}\n\
         {{\"type\":\"addr\",\"ref\":\"{a}\",\"label\":\"Rent\"}}\n\
         {{\"type\":\"addr\",\"ref\":\"{b}\",\"label\":\"New\"}}\n\
         {{\"type\":\"addr\",\"ref\":\"{b}\",\"label\":\"\"}}\n"
    );
    let file = ltr_wallet::labels::parse_jsonl(&jsonl, NET).unwrap();
    w.import_labels(&file, false).unwrap();
    assert_eq!(w.labels().get(&a).map(String::as_str), Some("Rent"));
    assert_eq!(w.labels().get(&b), None);
    w.lock();
    assert!(w.is_db_sealed());
    w.unlock(PW, None).unwrap();
    assert_eq!(
        w.labels().get(&a).map(String::as_str),
        Some("Rent"),
        "cleared then set: the label is on disk"
    );
    assert_eq!(w.labels().get(&b), None, "set then cleared: gone on disk");
}

#[test]
fn a_sealed_cosigner_wallet_changes_its_password_and_reveals_its_words() {
    // covers: [WAL-13]
    // A cosigner's slot is in the sealed database, so a sealed cosigner wallet must still count
    // as one with a password, as an HD wallet does.
    let dir = tempfile::tempdir().unwrap();
    let bundles: Vec<Vec<WatchKey>> = [31u8, 32, 33]
        .iter()
        .map(|b| {
            let mut hd = Wallet::create(
                &dir.path().join(format!("seed-{b}")),
                NET,
                PW,
                &Mnemonic::from_entropy(&[*b; 32]),
                "",
                0,
                opts(false),
            )
            .unwrap();
            hd.export_multisig_keys(0, 30).unwrap()
        })
        .collect();
    let words = Mnemonic::from_entropy(&[31; 32]);
    let mdir = dir.path().join("cosigner");
    let w = Wallet::create_multisig(
        &mdir,
        NET,
        2,
        &bundles,
        Some((PW, &words, "")),
        0,
        opts(true),
    )
    .unwrap();
    assert!(w.own_slot().is_some());
    drop(w);
    let mut w = Wallet::open(&mdir, NET, opts(false)).unwrap();
    assert!(w.is_db_sealed());
    let (back, _) = w.reveal_mnemonic(PW).unwrap();
    assert_eq!(back.phrase(), words.phrase());
    w.change_password(PW, "new password").unwrap();
    assert!(w.is_db_sealed(), "a locked wallet stays locked");
    assert!(matches!(w.unlock(PW, None), Err(WalletError::Decrypt)));
    w.unlock("new password", None).unwrap();
    assert_eq!(w.own_slot(), Some(0));
}
