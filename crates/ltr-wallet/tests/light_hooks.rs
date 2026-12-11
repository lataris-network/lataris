//! What a light client needs of the wallet: every lock it recognises
//! ([`Wallet::watched_locks`]), and a chain source that can send the sync back to a block it
//! served without the wallet's transactions ([`ChainSource::rescan_from`]).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::BTreeSet;
use std::sync::Mutex;

use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Block, BlockHash, Encode, LockKind, Network, Transaction, Txid};
use ltr_wallet::file::KdfParams;
use ltr_wallet::{ChainSource, KeyChain, Mnemonic, SavingsKind, Wallet, WalletOptions, sync};

const NET: Network = Network::Regtest;
const PW: &str = "test password";

fn opts() -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead: 20,
        allow_weak_kdf: false,
        encrypt_db: false,
    }
}

fn hd(dir: &std::path::Path, name: &str, seed: u8) -> Wallet {
    Wallet::create(
        &dir.join(name),
        NET,
        PW,
        &Mnemonic::from_entropy(&[seed; 32]),
        "",
        0,
        opts(),
    )
    .unwrap()
}

#[test]
fn watched_locks_are_every_lock_the_wallet_recognises() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = hd(dir.path(), "hd", 3);
    let locks = w.watched_locks();
    assert!(locks.iter().all(|l| w.is_mine(l)));
    // One P2PQH lock per key of the pool on both chains; the rest are the savings window an HD
    // wallet keeps where savings are active (regtest: [WAL-12]).
    let p2pqh = locks
        .iter()
        .filter(|l| matches!(l.kind(), LockKind::P2pqh(_)))
        .count();
    assert_eq!(p2pqh, w.export_watch_keys().len());
    assert!(p2pqh >= 40, "at least the look-ahead on both chains");
    let savings: Vec<_> = locks.iter().filter(|l| l.version >= 3).collect();
    assert_eq!(savings.len(), locks.len() - p2pqh);
    assert_ne!(savings.len(), 0, "the savings window");
    let receive = w.addresses(KeyChain::Receive, 0, 20).unwrap();
    let change = w.addresses(KeyChain::Change, 0, 20).unwrap();
    let set: BTreeSet<Vec<u8>> = locks.iter().map(Encode::encode).collect();
    for (_, a) in receive.iter().chain(&change) {
        assert!(set.contains(&a.lock().encode()), "{a}");
    }
    // Savings locks too ([WAL-12]).
    let s = w.savings_lock(SavingsKind::Hybrid, true).unwrap().lock();
    let s2 = w.savings_lock(SavingsKind::P2slh, true).unwrap().lock();
    let locks = w.watched_locks();
    assert!(locks.contains(&s) && locks.contains(&s2));
    assert!(locks.iter().all(|l| w.is_mine(l)));

    // A multisig wallet watches its P2PQMS locks.
    let bundles: Vec<_> = [11u8, 12]
        .iter()
        .map(|b| {
            hd(dir.path(), &format!("seed-{b}"), *b)
                .export_multisig_keys(0, 30)
                .unwrap()
        })
        .collect();
    let m =
        Wallet::create_multisig(&dir.path().join("ms"), NET, 2, &bundles, None, 0, opts()).unwrap();
    let locks = m.watched_locks();
    assert!(locks.len() >= 20, "{} locks", locks.len());
    assert!(
        locks
            .iter()
            .all(|l| matches!(l.kind(), LockKind::P2pqms(_)))
    );
    assert!(locks.iter().all(|l| m.is_mine(l)));
}

/// A node's chain, with one block served bare (header only) until it is reported back through
/// `rescan_from`: what a light client does when the wallet's window grows past a payment it had
/// already passed.
struct Src<'a> {
    node: &'a Node,
    bare: Mutex<Option<u32>>,
    late: Mutex<Option<u32>>,
}

impl ChainSource for Src<'_> {
    fn tip_height(&self) -> Result<u32, String> {
        Ok(self.node.state().chain.height())
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        Ok(self.node.state().chain.block_hash(height))
    }
    fn block(&self, hash: &BlockHash) -> Result<Block, String> {
        let st = self.node.state();
        let mut b = st
            .chain
            .read_block(hash)
            .map_err(|e| e.to_string())?
            .ok_or("missing")?;
        let bare = *self.bare.lock().unwrap();
        if bare.is_some_and(|h| st.chain.block_hash(h) == Some(*hash)) {
            b.txs.clear();
        }
        Ok(b)
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        Ok(Vec::new())
    }
    fn mempool_tx(&self, _: &Txid) -> Result<Option<Transaction>, String> {
        Ok(None)
    }
    fn rescan_from(&self) -> Result<Option<u32>, String> {
        Ok(self.late.lock().unwrap().take())
    }
}

#[test]
fn rescan_from_sends_the_sync_back_to_a_block_served_bare() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(NodeConfig::new(dir.path().join("node"), NET)).unwrap();
    let w = Mutex::new(hd(dir.path(), "w", 4));
    let mine = w
        .lock()
        .unwrap()
        .addresses(KeyChain::Receive, 0, 1)
        .unwrap()[0]
        .1;
    let other = hd(dir.path(), "other", 5)
        .addresses(KeyChain::Receive, 0, 1)
        .unwrap()[0]
        .1;
    node.generate(2, &other.lock(), 1_000_000).unwrap();
    node.generate(1, &mine.lock(), 1_000_000).unwrap();
    node.generate(2, &other.lock(), 1_000_000).unwrap();
    let src = Src {
        node: &node,
        bare: Mutex::new(Some(3)),
        late: Mutex::new(None),
    };
    sync(&w, &src).unwrap();
    assert_eq!(w.lock().unwrap().synced_height(), Some(5));
    assert!(w.lock().unwrap().history().is_empty(), "block 3 came bare");

    // The source has the whole block now and says so.
    *src.bare.lock().unwrap() = None;
    *src.late.lock().unwrap() = Some(3);
    let r = sync(&w, &src).unwrap();
    assert_eq!(r.disconnected, 3, "blocks 3 to 5 again");
    assert_eq!(r.connected, 3);
    assert_eq!(w.lock().unwrap().synced_height(), Some(5));
    assert_eq!(
        w.lock().unwrap().history().len(),
        1,
        "the payment in block 3"
    );

    // A height above the synced tip needs no going back.
    *src.late.lock().unwrap() = Some(9);
    let r = sync(&w, &src).unwrap();
    assert_eq!((r.connected, r.disconnected), (0, 0));
}
