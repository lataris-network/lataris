//! The address window ([WAL-5]): a rescan that looks further for payments after a restore, and
//! keeps the wider window; and a wallet's addresses by index, offline ([WAL-7]): the addresses
//! an offline signer computes for a multisig setup are the coordinator's.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;
use std::sync::Mutex;

use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, Amount, BlockHash, COIN, Network, Transaction, Txid};
use ltr_wallet::file::KdfParams;
use ltr_wallet::wallet::GAP_LIMIT;
use ltr_wallet::{
    ChainSource, InvoiceState, KeyChain, MAX_ADDRESS_SEARCH, MAX_RESCAN_GAP, Mnemonic, RESCANNING,
    Wallet, WalletError, WalletKind, WalletOptions, WatchKey, parse_watch_keys, sync,
    watch_bundle_json,
};

const NET: Network = Network::Regtest;
const PW: &str = "test password";

fn opts(lookahead: u32) -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead,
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

fn mnemonic(b: u8) -> Mnemonic {
    Mnemonic::from_entropy(&[b; 32])
}

fn hd(dir: &Path, name: &str, m: &Mnemonic, lookahead: u32) -> Mutex<Wallet> {
    Mutex::new(Wallet::create(&dir.join(name), NET, PW, m, "", 0, opts(lookahead)).unwrap())
}

fn sync_ok(w: &Mutex<Wallet>, n: &Node) {
    sync(w, &Src(n)).unwrap();
}

fn pay(w: &Mutex<Wallet>, n: &Node, to: &Address, coins: u64) {
    let mut g = w.lock().unwrap();
    let mut f = g
        .create_pslt(&[(*to, Amount::from_units(coins * COIN))], 1)
        .unwrap();
    g.sign_pslt(&mut f).unwrap();
    let tx = f.finalize().unwrap();
    n.submit_tx(tx.clone()).unwrap();
    g.record_sent(&tx).unwrap();
}

fn receive_address(w: &Mutex<Wallet>, index: u32) -> Address {
    w.lock()
        .unwrap()
        .addresses(KeyChain::Receive, index, 1)
        .unwrap()[0]
        .1
}

/// A restored wallet finds a payment `past` addresses after the last used one only after a
/// rescan with a window wider than its lookahead: with the [WAL-5] minimum of 20, a payment 50
/// past is missed and `gap` 60 finds it; with ltr-walletd's lookahead of 100 (the default), a
/// payment 150 past is missed and `gap` 160 finds it. The window is kept across a restart, and a
/// smaller gap later does not shrink it. Without `rescan_with_gap` the second payment is never
/// found, which is what the balance checks after the rescan would catch.
#[test]
fn a_rescan_with_a_wider_window_finds_a_payment_past_the_restore_gap() {
    // covers: [WAL-5]
    let default_lookahead = WalletOptions::default().lookahead;
    assert_eq!(
        default_lookahead, 100,
        "the window ltr-walletd restores with"
    );
    for (lookahead, past, gap) in [(GAP_LIMIT, 50, 60), (default_lookahead, 150, 160)] {
        let dir = tempfile::tempdir().unwrap();
        let n = Node::open(NodeConfig::new(dir.path().join("node"), NET)).unwrap();
        let giver = hd(dir.path(), "giver", &mnemonic(5), 25);
        let giver_addr = receive_address(&giver, 0);
        n.generate(103, &giver_addr.lock(), 1_000_000).unwrap();
        sync_ok(&giver, &n);

        // The old wallet's addresses 0 (paid) and `past` (paid; the ones between never were).
        let m = mnemonic(4);
        let old = hd(dir.path(), "old", &m, 25);
        pay(&giver, &n, &receive_address(&old, 0), 3);
        sync_ok(&giver, &n);
        pay(&giver, &n, &receive_address(&old, past), 4);
        n.generate(1, &giver_addr.lock(), 1_000_000).unwrap();

        let restored = Mutex::new(
            Wallet::create_restored(
                &dir.path().join("restored"),
                NET,
                PW,
                &m,
                "",
                0,
                opts(lookahead),
            )
            .unwrap(),
        );
        sync_ok(&restored, &n);
        {
            let mut g = restored.lock().unwrap();
            assert_eq!(
                g.balances().confirmed.units(),
                3 * COIN,
                "{past} past the last used address is beyond a restore with window {lookahead}"
            );
            assert_eq!(g.info().gap_window, lookahead);
            assert_eq!(g.info().gap_window_set, None);
            assert_eq!(g.rescan_with_gap(gap).unwrap(), gap);
            assert_eq!(g.synced_height(), None, "the scan starts again");
        }
        sync_ok(&restored, &n);
        let mut g = restored.lock().unwrap();
        assert_eq!(
            g.balances().confirmed.units(),
            7 * COIN,
            "the wider window finds the payment {past} past"
        );
        let info = g.info();
        assert_eq!((info.gap_window, info.gap_window_set), (gap, Some(gap)));
        assert!(!info.gap_exceeded);
        // The pool now reaches the window past the payment found.
        assert!(info.pool[0] > past + gap, "{:?}", info.pool);
        // A smaller gap later keeps the wider window.
        assert_eq!(g.rescan_with_gap(GAP_LIMIT).unwrap(), gap);
        drop(g);
        drop(restored);
        let reopened = Wallet::open(&dir.path().join("restored"), NET, opts(lookahead)).unwrap();
        assert_eq!(
            reopened.gap_window_set(),
            Some(gap),
            "the window is kept in the wallet database"
        );
        assert_eq!(reopened.gap_window(), gap);
    }
}

/// A locked wallet keeps the wider window's promise: a payment past the addresses it handed out,
/// found while it cannot derive keys, flags `gap_exceeded` (unlock, and it rescans) instead of
/// silently scanning a narrower window than the one asked for. Without the window check in
/// `note_used`, `gap_exceeded` stays false here (the [WAL-5] minimum of 20 is still met).
#[test]
fn a_locked_scan_with_a_wider_window_asks_for_an_unlock() {
    // covers: [WAL-5]
    let dir = tempfile::tempdir().unwrap();
    let n = Node::open(NodeConfig::new(dir.path().join("node"), NET)).unwrap();
    let giver = hd(dir.path(), "giver", &mnemonic(15), 25);
    let giver_addr = receive_address(&giver, 0);
    n.generate(103, &giver_addr.lock(), 1_000_000).unwrap();
    sync_ok(&giver, &n);
    let m = mnemonic(14);
    let old = hd(dir.path(), "old", &m, 25);
    pay(&giver, &n, &receive_address(&old, 0), 3);
    sync_ok(&giver, &n);
    pay(&giver, &n, &receive_address(&old, 50), 4);
    n.generate(1, &giver_addr.lock(), 1_000_000).unwrap();

    let w = Mutex::new(
        Wallet::create_restored(&dir.path().join("w"), NET, PW, &m, "", 0, opts(GAP_LIMIT))
            .unwrap(),
    );
    sync_ok(&w, &n);
    {
        let mut g = w.lock().unwrap();
        // The restore handed out up to index 19 (WAL-8); the window of 60 reaches index 79.
        g.rescan_with_gap(60).unwrap();
        g.lock();
    }
    sync_ok(&w, &n);
    {
        let mut g = w.lock().unwrap();
        assert_eq!(g.balances().confirmed.units(), 7 * COIN, "within the pool");
        assert!(
            g.info().gap_exceeded,
            "index 50 was never handed out here: the window of 60 past it is not derived yet"
        );
        g.unlock(PW, None).unwrap();
        assert_eq!(
            g.synced_height(),
            None,
            "the unlock extends the pool and rescans"
        );
    }
    sync_ok(&w, &n);
    let mut g = w.lock().unwrap();
    assert!(!g.info().gap_exceeded);
    assert_eq!(g.balances().confirmed.units(), 7 * COIN);
}

/// While a rescan climbs from the birth height, the wallet hands out no address ([WAL-5]): the
/// next one may be an address the old wallet handed out and the scan has not reached its payment
/// yet. Here the old wallet was paid at index 50; the restore hands out from 20, so without the
/// refusal an invoice made during the scan sits on an address the scan later finds paid. The
/// state is kept across a restart and ends when the scan reaches the tip; a plain rescan sets it
/// too. Without the `rescanning` check, `new_address` succeeds during the scan and the first
/// assertion on it fails.
#[test]
fn a_rescan_hands_out_no_address_until_it_reaches_the_tip() {
    // covers: [WAL-5]
    let dir = tempfile::tempdir().unwrap();
    let n = Node::open(NodeConfig::new(dir.path().join("node"), NET)).unwrap();
    let giver = hd(dir.path(), "giver", &mnemonic(25), 25);
    let giver_addr = receive_address(&giver, 0);
    n.generate(103, &giver_addr.lock(), 1_000_000).unwrap();
    sync_ok(&giver, &n);
    let m = mnemonic(24);
    let old = hd(dir.path(), "old", &m, 25);
    let old_50 = receive_address(&old, 50);
    pay(&giver, &n, &receive_address(&old, 0), 3);
    sync_ok(&giver, &n);
    pay(&giver, &n, &old_50, 4);
    n.generate(1, &giver_addr.lock(), 1_000_000).unwrap();

    let path = dir.path().join("w");
    let w =
        Mutex::new(Wallet::create_restored(&path, NET, PW, &m, "", 0, opts(GAP_LIMIT)).unwrap());
    sync_ok(&w, &n);
    {
        let mut g = w.lock().unwrap();
        assert_eq!(
            g.balances().confirmed.units(),
            3 * COIN,
            "index 50 not found yet"
        );
        assert!(!g.rescanning());
        g.rescan_with_gap(60).unwrap();
        assert!(g.rescanning());
        for refused in [
            g.new_address(KeyChain::Receive).map(|_| ()),
            g.receive_address().map(|_| ()),
            g.create_invoice(Amount::from_units(COIN), None, None, None, 1)
                .map(|_| ()),
        ] {
            assert!(
                matches!(&refused, Err(WalletError::Invalid(m)) if m == RESCANNING),
                "{refused:?}"
            );
        }
        assert!(g.invoices().is_empty());
    }
    drop(w);
    // Kept across a restart: the scan has not reached the tip yet.
    let mut reopened = Wallet::open(&path, NET, opts(GAP_LIMIT)).unwrap();
    assert!(reopened.rescanning(), "kept in the wallet database");
    reopened.unlock(PW, None).unwrap();
    let w = Mutex::new(reopened);
    sync_ok(&w, &n);
    let mut g = w.lock().unwrap();
    assert!(!g.rescanning(), "done at the tip");
    assert_eq!(g.balances().confirmed.units(), 7 * COIN);
    let invoice = g
        .create_invoice(Amount::from_units(COIN), None, None, None, 1)
        .unwrap();
    assert_ne!(invoice.address, old_50);
    assert_eq!(
        g.locate_address(&invoice.address, 100)
            .unwrap()
            .map(|p| p.index),
        Some(51),
        "past the payment the scan found"
    );
    assert_eq!(
        g.invoice_status(invoice.id, 2).unwrap().1.state,
        InvoiceState::Unpaid
    );
    // A plain rescan holds addresses back the same way, until the scan is at the tip again.
    g.rescan().unwrap();
    assert!(g.rescanning());
    assert!(g.new_address(KeyChain::Receive).is_err());
    drop(g);
    sync_ok(&w, &n);
    let mut g = w.lock().unwrap();
    assert!(!g.rescanning());
    g.new_address(KeyChain::Receive).unwrap();
}

/// `w` hands out no address and makes no invoice: it has not finished its first scan. (A shared
/// wallet never makes an invoice, and says so.)
fn hands_out_nothing(w: &mut Wallet) {
    assert!(w.rescanning());
    let invoice = w
        .create_invoice(Amount::from_units(COIN), None, None, None, 1)
        .map(|_| ());
    let mut refusals = vec![
        w.new_address(KeyChain::Receive).map(|_| ()),
        w.receive_address().map(|_| ()),
    ];
    if w.kind() == WalletKind::Multisig {
        assert!(
            matches!(&invoice, Err(WalletError::Reasoned { reason, .. }) if *reason == "invoice_shared_wallet"),
            "{invoice:?}"
        );
    } else {
        refusals.push(invoice);
    }
    for refused in refusals {
        assert!(
            matches!(&refused, Err(WalletError::Invalid(m)) if m == RESCANNING),
            "{refused:?}"
        );
    }
    assert!(w.invoices().is_empty());
}

/// An invoice of `w` after its scan sits past the `paid` address and is unpaid.
fn an_invoice_is_new_and_unpaid(w: &Mutex<Wallet>, paid: &Address) {
    let mut g = w.lock().unwrap();
    assert!(!g.rescanning(), "done at the tip");
    let invoice = g
        .create_invoice(Amount::from_units(COIN), None, None, None, 1)
        .unwrap();
    assert_ne!(invoice.address, *paid);
    assert_eq!(
        g.invoice_status(invoice.id, 2).unwrap().1.state,
        InvoiceState::Unpaid
    );
}

/// A watch-only wallet made from the keys of a wallet that was used before (a shop's server set up
/// again), and a coordinator made again from the same cosigners' bundles, scan the chain before they
/// hand out an address: an invoice on an address paid long ago would be credited with that old
/// payment, and a payer would be given an address that is used already. Kept across a restart; one
/// sync at the tip ends it.
#[test]
fn a_wallet_made_from_used_public_keys_scans_before_it_hands_out_an_address() {
    // covers: [WAL-5], [WAL-6], [WAL-7], [WAL-8]
    let dir = tempfile::tempdir().unwrap();
    let n = Node::open(NodeConfig::new(dir.path().join("node"), NET)).unwrap();
    let giver = hd(dir.path(), "giver", &mnemonic(35), 25);
    let giver_addr = receive_address(&giver, 0);
    n.generate(103, &giver_addr.lock(), 1_000_000).unwrap();
    sync_ok(&giver, &n);

    // The shop's wallet and the shared wallet were each paid at their first address.
    let shop = hd(dir.path(), "shop", &mnemonic(36), 25);
    let shop_paid = receive_address(&shop, 0);
    let keys = shop.lock().unwrap().export_watch_keys_ahead(30).unwrap();
    let bundles = multisig_bundles(&[37, 38, 39], dir.path(), 30);
    let coordinator = |name: &str| {
        Wallet::create_multisig(&dir.path().join(name), NET, 2, &bundles, None, 0, opts(25))
            .unwrap()
    };
    let first = Mutex::new(coordinator("first"));
    sync_ok(&first, &n);
    let shared_paid = receive_address(&first, 0);
    pay(&giver, &n, &shop_paid, 3);
    sync_ok(&giver, &n);
    pay(&giver, &n, &shared_paid, 3);
    n.generate(1, &giver_addr.lock(), 1_000_000).unwrap();

    let path = dir.path().join("watch");
    let mut watch = Wallet::create_watch_only(&path, NET, &keys, 0).unwrap();
    hands_out_nothing(&mut watch);
    drop(watch);
    let mut watch = Wallet::open(&path, NET, opts(25)).unwrap();
    hands_out_nothing(&mut watch);
    let watch = Mutex::new(watch);
    sync_ok(&watch, &n);
    an_invoice_is_new_and_unpaid(&watch, &shop_paid);

    let mut again = coordinator("again");
    hands_out_nothing(&mut again);
    let again = Mutex::new(again);
    sync_ok(&again, &n);
    let next = receive_address(&again, 1);
    let mut again = again.into_inner().unwrap();
    assert!(!again.rescanning(), "done at the tip");
    assert_eq!(again.balances().confirmed.units(), 3 * COIN);
    // Past the paid address, whether asked for as the current one or as a new one.
    assert_ne!(next, shared_paid);
    assert_eq!(again.receive_address().unwrap(), next);
    assert_ne!(again.new_address(KeyChain::Receive).unwrap(), shared_paid);
}

/// Refused, changing nothing: a gap above the maximum or below the [WAL-5] minimum, a locked HD
/// wallet, a watch-only wallet (it cannot derive keys: it is told to import more), and a
/// multisig setup with too few keys (it is told to import more from every cosigner).
#[test]
fn a_rescan_window_is_bounded_and_needs_keys_it_can_derive() {
    // covers: [WAL-5]
    let dir = tempfile::tempdir().unwrap();
    let w = hd(dir.path(), "w", &mnemonic(7), 25);
    let mut g = w.lock().unwrap();
    for gap in [MAX_RESCAN_GAP + 1, u32::MAX, GAP_LIMIT - 1, 0] {
        let err = g.rescan_with_gap(gap).unwrap_err();
        assert!(
            matches!(&err, WalletError::Invalid(m) if m.contains(&MAX_RESCAN_GAP.to_string())),
            "{gap}: {err}"
        );
    }
    assert_eq!(g.gap_window_set(), None);
    // At or below the lookahead (25 here) it only rescans: nothing is stored, so `gap_needed`
    // keeps the [WAL-5] minimum. Storing max(gap, lookahead) made this Some(25).
    assert_eq!(g.rescan_with_gap(GAP_LIMIT).unwrap(), 25);
    assert_eq!(
        g.gap_window_set(),
        None,
        "a gap the lookahead covers is not stored"
    );
    let pool = g.info().pool;
    g.lock();
    assert!(matches!(g.rescan_with_gap(60), Err(WalletError::Locked)));
    assert_eq!((g.gap_window_set(), g.info().pool), (None, pool));

    g.unlock(PW, None).unwrap();
    let keys = g.export_watch_keys_ahead(30).unwrap();
    drop(g);
    let mut watch = Wallet::create_watch_only(&dir.path().join("watch"), NET, &keys, 0).unwrap();
    let err = watch.rescan_with_gap(60).unwrap_err();
    assert!(
        matches!(&err, WalletError::Invalid(m) if m.contains("importwatchkeys")),
        "{err}"
    );
    assert_eq!(watch.gap_window_set(), None);

    let bundles = multisig_bundles(&[31, 32, 33], dir.path(), 30);
    let mut coord = Wallet::create_multisig(
        &dir.path().join("coord"),
        NET,
        2,
        &bundles,
        None,
        0,
        opts(25),
    )
    .unwrap();
    let err = coord.rescan_with_gap(60).unwrap_err();
    assert!(
        matches!(&err, WalletError::Invalid(m) if m.contains("importmultisigkeys")),
        "{err}"
    );
    assert_eq!(coord.gap_window_set(), None);
    assert_eq!(
        coord.rescan_with_gap(30).unwrap(),
        30,
        "30 keys from each cosigner"
    );
}

/// Each cosigner's multisig keys `0..count`, as their bundles carry them.
fn multisig_bundles(seeds: &[u8], dir: &Path, count: u32) -> Vec<Vec<WatchKey>> {
    seeds
        .iter()
        .map(|b| {
            let w = hd(dir, &format!("seed-{b}"), &mnemonic(*b), 25);
            let keys = w.lock().unwrap().export_multisig_keys(0, count).unwrap();
            parse_watch_keys(&watch_bundle_json(NET, &keys), NET).unwrap()
        })
        .collect()
}

/// An offline signer's multisig wallet lists the same addresses, at the same indices, as the
/// coordinator of the setup hands out, and finds each one's index; an address of another setup
/// (the same cosigners in another order), of a single-key wallet, or of another network is not
/// its. An HD wallet's listing matches what it hands out too, past its key pool.
#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn offline_addresses_are_the_coordinators() {
    // covers: [WAL-7]
    let dir = tempfile::tempdir().unwrap();
    let bundles = multisig_bundles(&[21, 22, 23], dir.path(), 30);
    let mut coord = Wallet::create_multisig(
        &dir.path().join("coord"),
        NET,
        2,
        &bundles,
        None,
        0,
        opts(25),
    )
    .unwrap();
    let mut signer = Wallet::create_multisig(
        &dir.path().join("signer"),
        NET,
        2,
        &bundles,
        Some((PW, &mnemonic(23), "")),
        0,
        opts(25),
    )
    .unwrap();
    signer.lock();
    // The coordinator's first scan is done (no chain in this test).
    assert!(coord.finish_rescan().unwrap());
    let handed_out: Vec<Address> = (0..8)
        .map(|_| coord.new_address(KeyChain::Receive).unwrap())
        .collect();
    let listed = signer.addresses(KeyChain::Receive, 0, 8).unwrap();
    assert_eq!(
        listed.iter().map(|(_, a)| *a).collect::<Vec<_>>(),
        handed_out
    );
    assert_eq!(
        listed.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
        (0..8).collect::<Vec<_>>()
    );
    // Past the signer's key pool (25 ahead), from the setup itself: still the coordinator's.
    let far = signer.addresses(KeyChain::Receive, 27, 3).unwrap();
    for (index, a) in &far {
        let path = coord.locate_address(a, 30).unwrap().unwrap();
        assert_eq!((path.chain, path.index), (KeyChain::Receive, *index));
    }
    for (i, a) in handed_out.iter().enumerate() {
        let path = signer.locate_address(a, 30).unwrap().unwrap();
        assert_eq!(
            (path.chain, path.index),
            (KeyChain::Receive, u32::try_from(i).unwrap())
        );
    }
    let change = coord.addresses(KeyChain::Change, 2, 1).unwrap()[0].1;
    let path = signer.locate_address(&change, 30).unwrap().unwrap();
    assert_eq!((path.chain, path.index), (KeyChain::Change, 2));
    // At the index the coordinator reported: one key per chain, however far the index is.
    for (index, a) in &far {
        let path = signer.address_at(a, *index).unwrap().unwrap();
        assert_eq!((path.chain, path.index), (KeyChain::Receive, *index));
        assert_eq!(
            signer.address_at(a, index - 1).unwrap(),
            None,
            "another index"
        );
    }
    let path = signer.address_at(&change, 2).unwrap().unwrap();
    assert_eq!((path.chain, path.index), (KeyChain::Change, 2));
    let err = signer.address_at(&change, 30).unwrap_err();
    assert!(
        matches!(&err, WalletError::Invalid(m) if m.contains("has keys for 30")),
        "past the setup's keys, it says so: {err}"
    );
    assert_eq!(
        signer.multisig().unwrap().id(),
        coord.multisig().unwrap().id()
    );
    let err = signer.addresses(KeyChain::Receive, 29, 2).unwrap_err();
    assert!(
        matches!(&err, WalletError::Invalid(m) if m.contains("has keys for 30 receive")),
        "{err}"
    );

    // The same cosigners in another order: another setup, other addresses.
    let reordered: Vec<Vec<WatchKey>> = [2, 0, 1].iter().map(|&i| bundles[i].clone()).collect();
    let mut other = Wallet::create_multisig(
        &dir.path().join("other"),
        NET,
        2,
        &reordered,
        None,
        0,
        opts(25),
    )
    .unwrap();
    assert_ne!(
        other.multisig().unwrap().id(),
        coord.multisig().unwrap().id()
    );
    assert!(other.finish_rescan().unwrap());
    let theirs = other.new_address(KeyChain::Receive).unwrap();
    assert_ne!(theirs, handed_out[0]);
    assert_eq!(signer.locate_address(&theirs, 30).unwrap(), None);
    // Cosigner 23's own single-key wallet, and the setup's address on another network.
    let single = hd(dir.path(), "single", &mnemonic(23), 25);
    let own = receive_address(&single, 0);
    assert_eq!(signer.locate_address(&own, 30).unwrap(), None);
    let elsewhere = Address::from_lock(&handed_out[0].lock(), Network::Devnet).unwrap();
    assert_eq!(signer.locate_address(&elsewhere, 30).unwrap(), None);
    assert!(signer.locate_address(&own, MAX_ADDRESS_SEARCH + 1).is_err());

    // An HD wallet: the listing is what it hands out; past the pool it derives (unlocked).
    let mut g = single.lock().unwrap();
    let given: Vec<Address> = (0..3)
        .map(|_| g.new_address(KeyChain::Receive).unwrap())
        .collect();
    let listed = g.addresses(KeyChain::Receive, 0, 3).unwrap();
    assert_eq!(listed.iter().map(|(_, a)| *a).collect::<Vec<_>>(), given);
    let beyond = g.addresses(KeyChain::Receive, 40, 1).unwrap()[0].1;
    let pool = g.info().pool;
    g.lock();
    assert!(matches!(
        g.addresses(KeyChain::Receive, 40, 1),
        Err(WalletError::Locked)
    ));
    assert!(matches!(
        g.locate_address(&beyond, 41),
        Err(WalletError::Locked)
    ));
    assert_eq!(
        g.locate_address(&given[1], 41).unwrap().map(|p| p.index),
        Some(1),
        "in the pool: no secret needed"
    );
    g.unlock(PW, None).unwrap();
    assert_eq!(
        g.locate_address(&beyond, 41).unwrap().map(|p| p.index),
        Some(40)
    );
    // Far past MAX_ADDRESS_SEARCH, at the index given: one key derived per chain.
    let far_index = MAX_ADDRESS_SEARCH * 3;
    let far_hd = g.addresses(KeyChain::Receive, far_index, 1).unwrap()[0].1;
    assert_eq!(
        g.address_at(&far_hd, far_index).unwrap().map(|p| p.index),
        Some(far_index)
    );
    assert_eq!(g.info().pool, pool, "derived for the search, not kept");
}

/// What a restore from the words finds after a rescan with a window of `gap`.
fn found_after_a_restore(dir: &Path, n: &Node, m: &Mnemonic, gap: u32) -> u64 {
    let home = dir.join(format!("restored-{gap}"));
    let restored =
        Mutex::new(Wallet::create_restored(&home, NET, PW, m, "", 0, opts(GAP_LIMIT)).unwrap());
    sync_ok(&restored, n);
    restored.lock().unwrap().rescan_with_gap(gap).unwrap();
    sync_ok(&restored, n);
    let g = restored.lock().unwrap();
    g.balances().confirmed.units()
}

/// What a restore from the words finds in one scan that looks `window` addresses far from the start.
fn found_at_once(dir: &Path, n: &Node, m: &Mnemonic, window: u32) -> u64 {
    let home = dir.join(format!("at-once-{window}"));
    let restored =
        Mutex::new(Wallet::create_restored(&home, NET, PW, m, "", 0, opts(window)).unwrap());
    sync_ok(&restored, n);
    let g = restored.lock().unwrap();
    g.balances().confirmed.units()
}

/// A shop hands out an address for every order, and most are never paid. `restore_gap_needed` is
/// exactly the window a restore needs then: one less misses the payment that comes after the
/// longest run of unpaid addresses, that many finds it, also when it is paid only later, on the
/// last address handed out.
#[test]
fn the_window_a_restore_needs_is_the_longest_run_of_unpaid_addresses() {
    // covers: [WAL-5]
    let dir = tempfile::tempdir().unwrap();
    let n = Node::open(NodeConfig::new(dir.path().join("node"), NET)).unwrap();
    let giver = hd(dir.path(), "giver", &mnemonic(25), 25);
    let giver_addr = receive_address(&giver, 0);
    n.generate(104, &giver_addr.lock(), 1_000_000).unwrap();
    sync_ok(&giver, &n);
    let m = mnemonic(24);
    let shop = hd(dir.path(), "shop", &m, 25);
    sync_ok(&shop, &n);
    let mut orders: Vec<Address> = Vec::new();
    let mut order = |count: usize| {
        let mut g = shop.lock().unwrap();
        for _ in 0..count {
            let i = g
                .create_invoice(Amount::from_units(COIN), None, None, None, 1_000)
                .unwrap();
            orders.push(i.address);
        }
        orders.clone()
    };
    let needed = || shop.lock().unwrap().restore_gap_needed();
    assert_eq!(needed(), 0, "no address handed out yet");
    let addresses = order(33);
    assert_eq!(needed(), 33);
    let pay_order = |a: &Address| {
        pay(&giver, &n, a, 1);
        n.generate(1, &giver_addr.lock(), 1_000_000).unwrap();
        sync_ok(&giver, &n);
        sync_ok(&shop, &n);
    };
    // The first order is paid, and the last: 31 unpaid ones stand between them.
    pay_order(&addresses[0]);
    assert_eq!(needed(), 32, "the last one handed out may still be paid");
    pay_order(&addresses[32]);
    assert_eq!(needed(), 32, "and a payment to it stays that far away");
    // 40 more, the last of them paid: that run is the longest now.
    let addresses = order(40);
    assert_eq!(needed(), 40);
    pay_order(&addresses[72]);
    assert_eq!(needed(), 40);
    assert_eq!(
        shop.lock().unwrap().restore_gap(),
        None,
        "a restore looks through 100"
    );
    for (gap, coins) in [(39, 2), (40, 3)] {
        assert_eq!(
            found_after_a_restore(dir.path(), &n, &m, gap),
            coins * COIN,
            "with a window of {gap}"
        );
    }
    // Past 100: the number to use, in full hundreds.
    order(101);
    assert_eq!(needed(), 101);
    assert_eq!(shop.lock().unwrap().restore_gap(), Some(200));
}

/// Orders are paid in any order. A restore reads the chain from its start: a payment to a late
/// address in an early block is missed when the window does not reach it from the start, however
/// close the addresses paid in later blocks are to it.
#[test]
fn the_window_a_restore_needs_follows_the_order_of_the_payments() {
    // covers: [WAL-5]
    let dir = tempfile::tempdir().unwrap();
    let n = Node::open(NodeConfig::new(dir.path().join("node"), NET)).unwrap();
    let giver = hd(dir.path(), "giver", &mnemonic(27), 25);
    let giver_addr = receive_address(&giver, 0);
    n.generate(104, &giver_addr.lock(), 1_000_000).unwrap();
    sync_ok(&giver, &n);
    let m = mnemonic(26);
    let shop = hd(dir.path(), "shop", &m, 25);
    sync_ok(&shop, &n);
    let orders: Vec<Address> = (0..110)
        .map(|_| {
            shop.lock()
                .unwrap()
                .create_invoice(Amount::from_units(COIN), None, None, None, 1_000)
                .unwrap()
                .address
        })
        .collect();
    // The last order is paid first, two older ones after it, a block each.
    for order in [&orders[109], &orders[70], &orders[30]] {
        pay(&giver, &n, order, 1);
        n.generate(1, &giver_addr.lock(), 1_000_000).unwrap();
        sync_ok(&giver, &n);
        sync_ok(&shop, &n);
    }
    assert_eq!(shop.lock().unwrap().restore_gap_needed(), 110);
    assert_eq!(
        shop.lock().unwrap().restore_gap(),
        Some(200),
        "a restore looks through 100"
    );
    // One scan that looks this far from the start: 20 reaches none of the three, 109 misses the
    // first one paid.
    for (window, coins) in [(GAP_LIMIT, 0), (109, 2), (110, 3)] {
        assert_eq!(
            found_at_once(dir.path(), &n, &m, window),
            coins * COIN,
            "with a window of {window}"
        );
    }
    // The restore as it is done, and the rescan with the window the service names.
    assert_eq!(found_after_a_restore(dir.path(), &n, &m, 200), 3 * COIN);
}

/// One transaction pays two orders (a customer who settles both at once). A restore looks at all
/// its outputs with the window it had before it, so the second one is as far from the start as it
/// stands in the order of the addresses, however close the first one is to it.
#[test]
fn the_window_a_restore_needs_counts_the_outputs_of_one_transaction_together() {
    // covers: [WAL-5]
    let dir = tempfile::tempdir().unwrap();
    let n = Node::open(NodeConfig::new(dir.path().join("node"), NET)).unwrap();
    let giver = hd(dir.path(), "giver", &mnemonic(29), 25);
    let giver_addr = receive_address(&giver, 0);
    n.generate(104, &giver_addr.lock(), 1_000_000).unwrap();
    sync_ok(&giver, &n);
    let m = mnemonic(28);
    let shop = hd(dir.path(), "shop", &m, 25);
    sync_ok(&shop, &n);
    let orders: Vec<Address> = (0..201)
        .map(|_| {
            shop.lock()
                .unwrap()
                .create_invoice(Amount::from_units(COIN), None, None, None, 1_000)
                .unwrap()
                .address
        })
        .collect();
    let both = {
        let mut g = giver.lock().unwrap();
        let to = [orders[50], orders[140]].map(|a| (a, Amount::from_units(COIN)));
        let mut f = g.create_pslt(&to, 1).unwrap();
        g.sign_pslt(&mut f).unwrap();
        let tx = f.finalize().unwrap();
        g.record_sent(&tx).unwrap();
        tx
    };
    n.submit_tx(both).unwrap();
    n.generate(1, &giver_addr.lock(), 1_000_000).unwrap();
    sync_ok(&giver, &n);
    // The last order is paid in a later block.
    pay(&giver, &n, &orders[200], 1);
    n.generate(1, &giver_addr.lock(), 1_000_000).unwrap();
    sync_ok(&shop, &n);

    let (needed, named) = {
        let g = shop.lock().unwrap();
        (g.restore_gap_needed(), g.restore_gap())
    };
    assert_eq!(needed, 141);
    assert_eq!(named, Some(200), "a restore looks through 100");
    // One address less, and the scan knows only the first of the two when it has seen them: its
    // window then ends before the last order.
    for (window, coins) in [(140, 2), (141, 3)] {
        assert_eq!(
            found_at_once(dir.path(), &n, &m, window),
            coins * COIN,
            "with a window of {window}"
        );
    }
}
