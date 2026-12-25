//! Wallet behaviour against a real (in-process) node: restore, sending, reorgs, watch-only and
//! offline signing, the gap limit, locking, persistence.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::many_single_char_names
)]

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use ltr_consensus::testkit::TestKey;
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, Amount, BlockHash, COIN, Network, Transaction, Txid};
use ltr_wallet::file::KdfParams;
use ltr_wallet::wallet::DUST_LIMIT;
use ltr_wallet::{
    ChainSource, Destination, KeyChain, MAX_FEE_RATE, Mnemonic, OutputRole, Pslt, TxStatus, Wallet,
    WalletError, WalletKind, WalletOptions, WatchKey, sync,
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

fn mnemonic(b: u8) -> Mnemonic {
    Mnemonic::from_entropy(&[b; 32])
}

fn hd(dir: &Path, name: &str, m: &Mnemonic) -> Mutex<Wallet> {
    Mutex::new(Wallet::create(&dir.join(name), NET, PW, m, "", 0, opts()).unwrap())
}

fn sync_ok(w: &Mutex<Wallet>, n: &Node) {
    sync(w, &Src(n)).unwrap();
}

fn other() -> ltr_primitives::OutputLock {
    TestKey::new(200).lock()
}

/// Build, sign, finalize and broadcast a payment from `w`.
fn pay(w: &Mutex<Wallet>, n: &Node, to: &Address, coins: u64, fee_rate: u64) -> Transaction {
    let mut g = w.lock().unwrap();
    let mut f = g
        .create_pslt(&[(*to, Amount::from_units(coins * COIN))], fee_rate)
        .unwrap();
    assert_eq!(g.sign_pslt(&mut f).unwrap(), f.tx.inputs.len());
    let tx = f.finalize().unwrap();
    n.submit_tx(tx.clone()).unwrap();
    g.record_sent(&tx).unwrap();
    tx
}

#[test]
fn restore_gives_the_same_addresses() {
    // covers: [WAL-2] [WAL-5]
    let dir = tempfile::tempdir().unwrap();
    let m = mnemonic(11);
    let a = hd(dir.path(), "a", &m);
    let b = hd(dir.path(), "b", &m);
    let c = Mutex::new(
        Wallet::create(
            &dir.path().join("c"),
            NET,
            PW,
            &m,
            "another passphrase",
            0,
            opts(),
        )
        .unwrap(),
    );
    for chain in KeyChain::ALL {
        for _ in 0..5 {
            let x = a.lock().unwrap().new_address(chain).unwrap();
            assert_eq!(x, b.lock().unwrap().new_address(chain).unwrap());
            assert_ne!(
                x,
                c.lock().unwrap().new_address(chain).unwrap(),
                "the passphrase changes every key"
            );
        }
    }
    assert!(matches!(
        Wallet::create(&dir.path().join("a"), NET, PW, &m, "", 0, opts()),
        Err(WalletError::AlreadyExists(_))
    ));
}

#[test]
fn send_receive_and_three_block_reorg() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let ma = mnemonic(1);
    let a = hd(dir.path(), "a", &ma);
    let b = hd(dir.path(), "b", &mnemonic(2));
    let a_addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let b_addr = b.lock().unwrap().new_address(KeyChain::Receive).unwrap();

    n.generate(101, &a_addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let bal = a.lock().unwrap().balances();
    // Tip 101: coinbases at heights 1 and 2 are mature for the next block.
    assert_eq!(bal.confirmed.units(), 2 * 50 * COIN);
    assert_eq!(bal.immature.units(), 99 * 50 * COIN);

    let tx = pay(&a, &n, &b_addr, 10, 2);
    sync_ok(&a, &n);
    sync_ok(&b, &n);
    assert_eq!(b.lock().unwrap().balances().unconfirmed.units(), 10 * COIN);
    let sent = a
        .lock()
        .unwrap()
        .history()
        .into_iter()
        .find(|s| s.txid == tx.txid())
        .unwrap();
    let fee = sent.fee.unwrap().units();
    assert!(fee >= tx.vsize() * 2, "pays the requested fee rate");
    assert_eq!(
        sent.sent.units() - sent.received.units() - fee,
        10 * COIN,
        "net is the payment plus the fee"
    );

    // Confirm it at height 102.
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    sync_ok(&b, &n);
    assert_eq!(b.lock().unwrap().balances().confirmed.units(), 10 * COIN);
    assert!(matches!(
        a.lock().unwrap().transaction(&tx.txid()).unwrap().status,
        TxStatus::Confirmed { height: 102, .. }
    ));

    // Reorg out blocks 100–102. The payment's coinbase input (height 1 or 2) is immature for a
    // block at height 100, so the node can't take it back: it disappears from the chain.
    let h100 = n.state().chain.block_hash(100).unwrap();
    n.invalidate_block(h100).unwrap();
    n.generate(4, &other(), 1_000_000).unwrap(); // new heights 100–103: longer than before
    let report = sync(&a, &Src(&n)).unwrap();
    assert_eq!(report.disconnected, 3);
    sync_ok(&b, &n);
    assert_eq!(
        b.lock().unwrap().balances().total().units(),
        0,
        "the payment is gone"
    );
    // The new chain is past the payment's lock time, so its sender still counts on it and has it to offer
    // the node again. Where the node refuses it, the next sync does not find it there: it is dropped.
    let status = || a.lock().unwrap().transaction(&tx.txid()).unwrap().status;
    assert_eq!(status(), TxStatus::Pending);
    let due = a.lock().unwrap().take_payments_to_offer_again();
    assert_eq!(due, std::slice::from_ref(&tx));
    a.lock().unwrap().offered_again(&tx.txid(), true);
    sync_ok(&a, &n);
    assert_eq!(status(), TxStatus::Dropped);

    // The reorged wallet agrees exactly with a fresh restore of the same mnemonic.
    let fresh = hd(dir.path(), "fresh", &ma);
    sync_ok(&fresh, &n);
    let (x, y) = (
        a.lock().unwrap().balances(),
        fresh.lock().unwrap().balances(),
    );
    assert_eq!(x, y);
    let utxos = |w: &Mutex<Wallet>| {
        w.lock()
            .unwrap()
            .utxos()
            .into_iter()
            .map(|u| (u.outpoint, u.output.value))
            .collect::<Vec<_>>()
    };
    assert_eq!(utxos(&a), utxos(&fresh));

    // Persistence: reopening gives the same state.
    drop(a);
    let reopened = Wallet::open(&dir.path().join("a"), NET, opts()).unwrap();
    assert_eq!(reopened.balances(), x);
    assert_eq!(reopened.synced_height(), Some(103));
}

#[test]
fn watch_only_and_offline_signing_round_trip() {
    // covers: [WAL-4]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let m = mnemonic(3);
    let hot = hd(dir.path(), "hot", &m);
    let addr = hot.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(102, &addr.lock(), 1_000_000).unwrap();

    // Export public keys (as JSON) to a watch-only wallet.
    let exported: Vec<serde_json::Value> = hot
        .lock()
        .unwrap()
        .export_watch_keys()
        .iter()
        .map(WatchKey::to_json)
        .collect();
    let keys: Vec<WatchKey> = exported
        .iter()
        .map(|v| WatchKey::from_json(v).unwrap())
        .collect();
    let watch =
        Mutex::new(Wallet::create_watch_only(&dir.path().join("watch"), NET, &keys, 0).unwrap());
    sync_ok(&watch, &n);
    sync_ok(&hot, &n);
    assert_eq!(
        watch.lock().unwrap().balances(),
        hot.lock().unwrap().balances()
    );
    assert_eq!(watch.lock().unwrap().kind(), WalletKind::WatchOnly);

    // The watch-only wallet builds; it cannot sign.
    let dest = Address::from_lock(&other(), NET).unwrap();
    let mut f = watch
        .lock()
        .unwrap()
        .create_pslt(&[(dest, Amount::from_units(7 * COIN))], 3)
        .unwrap();
    assert!(matches!(
        watch.lock().unwrap().sign_pslt(&mut f),
        Err(WalletError::WatchOnly)
    ));
    let text = f.to_base64();

    // An offline signer: restored from the mnemonic, never synced, knows nothing of the chain.
    let offline = hd(dir.path(), "offline", &m);
    let mut g = Pslt::from_base64(&text).unwrap();
    assert_eq!(
        g.fee(),
        f.fee(),
        "the signer sees the fee from the PSLT alone"
    );
    assert_eq!(
        offline.lock().unwrap().sign_pslt(&mut g).unwrap(),
        g.tx.inputs.len()
    );
    let tx = Pslt::from_base64(&g.to_base64())
        .unwrap()
        .finalize()
        .unwrap();

    // Back online: broadcast from the watch-only side.
    n.submit_tx(tx.clone()).unwrap();
    watch.lock().unwrap().record_sent(&tx).unwrap();
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&watch, &n);
    sync_ok(&hot, &n);
    assert_eq!(
        watch.lock().unwrap().balances(),
        hot.lock().unwrap().balances()
    );
    assert!(matches!(
        hot.lock().unwrap().transaction(&tx.txid()).unwrap().status,
        TxStatus::Confirmed { .. }
    ));

    // A signer for another network refuses.
    let main = Mutex::new(
        Wallet::create(
            &dir.path().join("main"),
            Network::Main,
            PW,
            &m,
            "",
            0,
            opts(),
        )
        .unwrap(),
    );
    let mut h = Pslt::from_base64(&text).unwrap();
    assert!(main.lock().unwrap().sign_pslt(&mut h).is_err());
}

#[test]
fn a_pass_through_input_and_output_do_not_hide_a_high_fee() {
    // Review finding M4: another party's input and output passing through the same transaction
    // used to count as "sent", so a fee larger than what the wallet really sends was signed.
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let w = hd(dir.path(), "w", &mnemonic(14));
    let addr = w.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(102, &addr.lock(), 1_000_000).unwrap();
    sync_ok(&w, &n);
    let mut g = w.lock().unwrap();
    let dest = Address::from_lock(&other(), NET).unwrap();
    let honest = g
        .create_pslt(&[(dest, Amount::from_units(COIN / 100))], 3)
        .unwrap();
    assert_eq!(honest.tx.inputs.len(), 1);
    let change = honest
        .roles
        .iter()
        .position(|r| *r == OutputRole::Change)
        .expect("change output");
    // The creator moves 0.01 LTR of the change into the fee: a fee above the 0.01 LTR sent, at a
    // rate under the 1,000 units/vB limit.
    let mut high = honest.clone();
    let c = high.tx.outputs[change].value.units();
    high.tx.outputs[change].value = Amount::from_units(c - COIN / 100);
    let why = g.review_pslt(&high).refusal(false).unwrap();
    assert!(why.contains("larger than the amount sent"), "{why}");
    // The same with someone else's 5 LTR passing through: in, and straight back out to them.
    let them = TestKey::new(202);
    let mut through = high.clone();
    through.tx.inputs.push(ltr_primitives::TxIn {
        prevout: ltr_primitives::OutPoint::new(Txid::ZERO, 7),
        sequence: 0xFFFF_FFFE,
        witness: ltr_primitives::Witness(Vec::new()),
    });
    through.spent.push(them.out(5 * COIN));
    through.key_hints.push(None);
    through.policies.push(None);
    through.savings_paths.push(None);
    through.tree_inputs.push(None);
    through.unknown.inputs.push(Vec::new());
    through.tx.outputs.push(them.out(5 * COIN));
    through.roles.push(OutputRole::Payment);
    through.unknown.outputs.push(Vec::new());
    let through = Pslt::from_base64(&through.to_base64()).unwrap();
    let review = g.review_pslt(&through);
    assert_eq!(review.own_inputs, vec![true, false]);
    assert_eq!(review.sent_away, Amount::from_units(COIN / 100));
    assert!(review.verified);
    let why = review.refusal(false).unwrap();
    assert!(why.contains("larger than the amount sent"), "{why}");
    let mut signing = through.clone();
    assert!(g.sign_pslt(&mut signing).is_err());
    // An explicit override still signs the wallet's own input.
    assert_eq!(g.sign_pslt_with(&mut signing, true).unwrap(), 1);
}

#[test]
fn the_signer_judges_change_by_its_own_keys() {
    // covers: [WAL-4]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let w = hd(dir.path(), "w", &mnemonic(4));
    let addr = w.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(102, &addr.lock(), 1_000_000).unwrap();
    sync_ok(&w, &n);
    let mut g = w.lock().unwrap();
    let dest = Address::from_lock(&other(), NET).unwrap();
    let honest = g
        .create_pslt(&[(dest, Amount::from_units(7 * COIN))], 3)
        .unwrap();
    let change = honest
        .roles
        .iter()
        .position(|r| *r == OutputRole::Change)
        .expect("change output");

    // The honest PSLT: change recognised, 7 LTR leave the wallet, nothing to refuse.
    let review = g.review_pslt(&honest);
    assert_eq!(review.destinations[change], Destination::OwnChange);
    assert_eq!(review.sent_away, Amount::from_units(7 * COIN));
    assert_eq!(review.false_change, Vec::<usize>::new());
    assert_eq!(review.refusal(false), None);
    assert!(review.fee_rate().is_some_and(|r| (3..=4).contains(&r)));

    // A compromised online machine points the "change" at an attacker: never signed, not even
    // with the fee limits lifted.
    let mut swapped = honest.clone();
    swapped.tx.outputs[change].lock = TestKey::new(201).lock();
    let review = g.review_pslt(&swapped);
    assert_eq!(review.destinations[change], Destination::External);
    assert_eq!(review.false_change, vec![change]);
    for allow in [false, true] {
        let err = g.sign_pslt_with(&mut swapped, allow).unwrap_err();
        assert!(err.to_string().contains("labelled change"), "{err}");
    }
    assert!(!swapped.is_signed(0), "nothing was signed");

    // A fee that eats the change: refused unless explicitly allowed.
    let mut greedy = honest.clone();
    greedy.tx.outputs[change].value = Amount::from_units(DUST_LIMIT);
    let review = g.review_pslt(&greedy);
    assert!(review.fee_rate().unwrap() > MAX_FEE_RATE);
    assert!(g.sign_pslt(&mut greedy.clone()).is_err());
    assert_eq!(
        g.sign_pslt_with(&mut greedy, true).unwrap(),
        greedy.tx.inputs.len()
    );

    // The builder refuses a custom rate above the limit too.
    assert!(matches!(
        g.create_pslt(&[(dest, Amount::from_units(COIN))], MAX_FEE_RATE + 1),
        Err(WalletError::Reasoned {
            reason: "fee_too_high",
            ..
        })
    ));

    // A key hint cannot make the signer sign for a lock it does not hold.
    let mut hinted = honest.clone();
    assert!(
        hinted.key_hints[0].is_some(),
        "input 0 carries a hint to the wallet's own path"
    );
    hinted.spent[0].lock = other();
    assert_eq!(
        g.sign_pslt(&mut hinted).unwrap(),
        hinted.tx.inputs.len() - 1
    );
    assert!(!hinted.is_signed(0));
}

#[test]
fn gap_limit_and_locked_rescan() {
    // covers: [WAL-5]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let m = mnemonic(4);
    let giver = hd(dir.path(), "giver", &mnemonic(5));
    let giver_addr = giver
        .lock()
        .unwrap()
        .new_address(KeyChain::Receive)
        .unwrap();
    n.generate(103, &giver_addr.lock(), 1_000_000).unwrap();
    sync_ok(&giver, &n);

    // Pay index 15 and index 34 (within 20 of 15) of the receiving mnemonic.
    let source = hd(dir.path(), "source", &m);
    let addrs: Vec<Address> = (0..35)
        .map(|_| {
            source
                .lock()
                .unwrap()
                .new_address(KeyChain::Receive)
                .unwrap()
        })
        .collect();
    pay(&giver, &n, &addrs[15], 3, 1);
    sync_ok(&giver, &n);
    pay(&giver, &n, &addrs[34], 4, 1);
    n.generate(1, &other(), 1_000_000).unwrap();

    // Unlocked restore with the minimum window: finds both.
    let r = hd(dir.path(), "restore", &m);
    sync_ok(&r, &n);
    assert_eq!(r.lock().unwrap().balances().confirmed.units(), 7 * COIN);

    // Locked restore: index 34 is beyond the initial window and the pool can't grow, so only
    // index 15 is found; unlocking extends the pool and rescans.
    let l = hd(dir.path(), "locked", &m);
    l.lock().unwrap().lock();
    sync_ok(&l, &n);
    assert_eq!(l.lock().unwrap().balances().confirmed.units(), 3 * COIN);
    assert!(l.lock().unwrap().info().gap_exceeded);
    l.lock().unwrap().unlock(PW, None).unwrap();
    sync_ok(&l, &n);
    assert_eq!(l.lock().unwrap().balances().confirmed.units(), 7 * COIN);
    assert!(!l.lock().unwrap().info().gap_exceeded);
}

#[test]
fn locking() {
    // covers: [WAL-3]
    let dir = tempfile::tempdir().unwrap();
    let w = hd(dir.path(), "w", &mnemonic(6));
    let mut g = w.lock().unwrap();
    assert!(!g.is_locked(), "new wallets start unlocked");
    g.lock();
    assert!(g.is_locked());
    // Receiving addresses still come from the pool.
    g.new_address(KeyChain::Receive).unwrap();
    assert!(matches!(g.unlock("nope", None), Err(WalletError::Decrypt)));
    g.unlock(PW, Some(Duration::ZERO)).unwrap();
    assert!(g.is_locked(), "a zero timeout locks at once");
    g.unlock(PW, Some(Duration::from_secs(600))).unwrap();
    assert!(!g.is_locked());
    g.change_password(PW, "new password").unwrap();
    g.lock();
    assert!(g.unlock(PW, None).is_err());
    g.unlock("new password", None).unwrap();
    let (m, passphrase) = g.reveal_mnemonic("new password").unwrap();
    assert_eq!(m, mnemonic(6));
    assert_eq!(passphrase.as_str(), "");
    drop(g);
    drop(w); // releases the database file
    assert!(matches!(
        Wallet::open(&dir.path().join("w"), Network::Main, opts()),
        Err(WalletError::WrongNetwork { .. })
    ));
    let mut reopened = Wallet::open(&dir.path().join("w"), NET, opts()).unwrap();
    assert!(reopened.is_locked(), "opened wallets start locked");
}

/// [WAL-5]: transactions built but never broadcast (cancelled reviews) don't move change beyond
/// the gap, and showing the receive address again doesn't use up addresses.
#[test]
fn unsent_transactions_and_repeat_views_keep_within_the_gap() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let m = mnemonic(7);
    let a = hd(dir.path(), "a", &m);
    let b_addr = Address::from_lock(&other(), NET).unwrap();

    // The receive address stays the same until something pays it.
    let first = a.lock().unwrap().receive_address().unwrap();
    for _ in 0..30 {
        assert_eq!(a.lock().unwrap().receive_address().unwrap(), first);
    }
    n.generate(101, &first.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let second = a.lock().unwrap().receive_address().unwrap();
    assert_ne!(second, first, "a paid address is not shown again");
    let listed = a.lock().unwrap().receive_addresses();
    assert_eq!(listed.len(), 2);
    assert_eq!((listed[0].address, listed[0].tx_count), (first, 101));
    assert_eq!(listed[0].received.units(), 101 * 50 * COIN);
    assert_eq!(
        (listed[1].address, listed[1].received),
        (second, Amount::ZERO)
    );
    assert!(a.lock().unwrap().is_mine_address(&first));
    assert!(!a.lock().unwrap().is_mine_address(&b_addr));

    // 30 reviews that are cancelled: every one pays change to the same address.
    let change_of = |f: &Pslt| {
        f.tx.outputs
            .iter()
            .zip(&f.roles)
            .find(|(_, r)| **r == OutputRole::Change)
            .map(|(o, _)| o.lock.clone())
            .unwrap()
    };
    let cancelled: Vec<_> = (0..30)
        .map(|_| {
            let f = a
                .lock()
                .unwrap()
                .create_pslt(&[(b_addr, Amount::from_units(COIN))], 1)
                .unwrap();
            change_of(&f)
        })
        .collect();
    assert!(cancelled.windows(2).all(|w| w[0] == w[1]));

    // The real send uses it too; the next one moves on.
    let tx = pay(&a, &n, &b_addr, 1, 1);
    assert!(tx.outputs.iter().any(|o| o.lock == cancelled[0]));
    sync_ok(&a, &n);
    let next = a
        .lock()
        .unwrap()
        .create_pslt(&[(b_addr, Amount::from_units(COIN))], 1)
        .unwrap();
    assert_ne!(change_of(&next), cancelled[0]);

    // A restore finds everything.
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let fresh = hd(dir.path(), "fresh", &m);
    sync_ok(&fresh, &n);
    assert_eq!(
        fresh.lock().unwrap().balances(),
        a.lock().unwrap().balances()
    );
}

/// Sign, finalize, submit and record a PSLT made by `g`.
fn sign_and_send(g: &mut Wallet, n: &Node, mut f: Pslt) -> Transaction {
    assert_eq!(g.sign_pslt(&mut f).unwrap(), f.tx.inputs.len());
    let tx = f.finalize().unwrap();
    n.submit_tx(tx.clone()).unwrap();
    g.record_sent(&tx).unwrap();
    tx
}

fn fee_of(w: &Wallet, txid: Txid) -> u64 {
    w.history()
        .into_iter()
        .find(|s| s.txid == txid)
        .and_then(|s| s.fee)
        .unwrap()
        .units()
}

#[test]
fn a_stuck_payment_is_bumped_from_its_change() {
    // covers: [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", &mnemonic(5));
    let addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(101, &addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let dest = Address::from_lock(&other(), NET).unwrap();
    let old = pay(&a, &n, &dest, 10, 1);
    let mut g = a.lock().unwrap();
    let old_fee = fee_of(&g, old.txid());
    assert_eq!(
        g.fee_rate_of(&old.txid()),
        Some(old_fee.div_ceil(old.vsize()))
    );

    // Not above the current rate: refused before anything is built.
    let err = g.create_bump_pslt(&old.txid(), 1).unwrap_err();
    assert!(
        err.to_string().contains("above the payment's current"),
        "{err}"
    );

    let f = g.create_bump_pslt(&old.txid(), 4).unwrap();
    let replacement = sign_and_send(&mut g, &n, f);
    // The same coins and the same payment; only the change paid for the higher fee.
    let prevouts = |t: &Transaction| {
        let mut v: Vec<_> = t.inputs.iter().map(|i| i.prevout).collect();
        v.sort();
        v
    };
    assert_eq!(prevouts(&replacement), prevouts(&old));
    assert_eq!(replacement.lock_time, old.lock_time);
    assert!(
        replacement
            .outputs
            .iter()
            .any(|o| o.lock == other() && o.value == Amount::from_units(10 * COIN))
    );
    let new_fee = fee_of(&g, replacement.txid());
    assert!(new_fee >= replacement.vsize() * 4, "pays the new rate");
    assert!(new_fee >= old_fee + replacement.vsize(), "[POL-6] (b)");

    // The node took it in place of the old one, and the wallet agrees.
    {
        let state = n.state();
        assert!(state.mempool.get(&replacement.txid()).is_some());
        assert!(state.mempool.get(&old.txid()).is_none());
    }
    assert_eq!(
        g.transaction(&old.txid()).unwrap().status,
        TxStatus::Dropped
    );
    let err = g.create_bump_pslt(&old.txid(), 8).unwrap_err();
    assert!(err.to_string().contains("only a pending payment"), "{err}");
    drop(g);

    // Once confirmed, there is nothing left to bump.
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let mut g = a.lock().unwrap();
    assert!(matches!(
        g.transaction(&replacement.txid()).unwrap().status,
        TxStatus::Confirmed { .. }
    ));
    assert!(g.create_bump_pslt(&replacement.txid(), 8).is_err());
    assert_eq!(g.fee_rate_of(&replacement.txid()), None);
}

#[test]
fn a_bump_adds_a_confirmed_coin_when_the_change_is_too_small() {
    // covers: [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", &mnemonic(6));
    let addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    // Tip 101: two mature 50 LTR coinbases.
    n.generate(101, &addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let dest = Address::from_lock(&other(), NET).unwrap();
    let mut g = a.lock().unwrap();
    // 49.99 LTR from one 50 LTR coin: about 0.01 LTR of change.
    let f = g
        .create_pslt(&[(dest, Amount::from_units(50 * COIN - COIN / 100))], 1)
        .unwrap();
    let old = sign_and_send(&mut g, &n, f);
    assert_eq!(old.inputs.len(), 1, "one coin is enough");

    // At the highest rate (the fee cap lifted) the change cannot pay: the other (confirmed)
    // coin joins.
    let f = g
        .create_bump_pslt_with(&old.txid(), MAX_FEE_RATE, None)
        .unwrap();
    assert_eq!(f.tx.inputs.len(), 2);
    assert_eq!(
        f.tx.inputs[0].prevout, old.inputs[0].prevout,
        "the old coin stays"
    );
    let replacement = sign_and_send(&mut g, &n, f);
    assert!(n.state().mempool.get(&replacement.txid()).is_some());
    assert!(n.state().mempool.get(&old.txid()).is_none());
    let fee = fee_of(&g, replacement.txid());
    assert!(fee >= replacement.vsize() * MAX_FEE_RATE);

    // Nothing left to add: a bump that cannot be paid for is refused, not half-built.
    let err = g
        .create_bump_pslt_with(&replacement.txid(), MAX_FEE_RATE, None)
        .unwrap_err();
    assert!(
        err.to_string().contains("above the payment's current"),
        "{err}"
    );
}

#[test]
fn a_received_payment_is_sped_up_by_a_child() {
    // covers: [POL-8]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", &mnemonic(7));
    let b = hd(dir.path(), "b", &mnemonic(8));
    let a_addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let b_addr = b.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(101, &a_addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    sync_ok(&b, &n);
    // A pays B at the minimum rate.
    let parent = pay(&a, &n, &b_addr, 10, 1);
    sync_ok(&b, &n);
    let (parent_fee, parent_vsize) = {
        let st = n.state();
        let e = st.mempool.get(&parent.txid()).unwrap();
        (e.fee.units(), e.vsize)
    };
    let mut g = b.lock().unwrap();
    // B cannot replace A's payment, but can pay for it with a child.
    assert!(g.create_bump_pslt(&parent.txid(), 10).is_err());
    let f = g
        .create_cpfp_pslt(&parent.txid(), parent_fee, parent_vsize, 10)
        .unwrap();
    assert_eq!(f.tx.inputs[0].prevout.txid, parent.txid());
    let child = sign_and_send(&mut g, &n, f);
    let child_fee = fee_of(&g, child.txid());
    let package = (parent_fee + child_fee) / (parent_vsize + child.vsize());
    assert!(
        package >= 10,
        "parent and child together pay {package} units/vB"
    );
    drop(g);
    // A block with room for one package takes both, parent first ([POL-8]).
    let picked: Vec<Txid> = n
        .state()
        .mempool
        .select_for_block(parent.weight() + child.weight())
        .iter()
        .map(|(t, _)| t.txid())
        .collect();
    assert_eq!(picked, vec![parent.txid(), child.txid()]);
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&b, &n);
    let g = b.lock().unwrap();
    assert!(matches!(
        g.transaction(&child.txid()).unwrap().status,
        TxStatus::Confirmed { .. }
    ));
    assert_eq!(
        g.balances().confirmed.units(),
        10 * COIN - child_fee,
        "B keeps the payment less the child's fee"
    );
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn bumps_and_children_keep_to_the_fee_cap() {
    // covers: [POL-6] [POL-8]
    use ltr_wallet::{DEFAULT_MAX_FEE_RATE, FeeLimits};
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", &mnemonic(47));
    let b = hd(dir.path(), "b", &mnemonic(48));
    let a_addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let b_addr = b.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(101, &a_addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    sync_ok(&b, &n);
    // A pays B 1 LTR at 1 unit/vB.
    let parent = pay(&a, &n, &b_addr, 1, 1);
    sync_ok(&b, &n);
    let cap =
        |max: u64| Some(FeeLimits::new(DEFAULT_MAX_FEE_RATE, Amount::from_units(max)).unwrap());
    let is_cap = |r: Result<Pslt, WalletError>| match r {
        Err(WalletError::FeeCap(why)) => why,
        other => panic!("expected the fee cap, got {other:?}"),
    };

    // A bump: one unit/vB over the default cap is refused (a mistyped 900 for 90 is too) ...
    let mut g = a.lock().unwrap();
    let why = is_cap(g.create_bump_pslt(&parent.txid(), DEFAULT_MAX_FEE_RATE + 1));
    assert!(why.contains("cap of 100 units/vB"), "{why}");
    is_cap(g.create_bump_pslt(&parent.txid(), 900));
    // ... exactly at it builds, paying no more than the cap over its signed size.
    let at = g
        .create_bump_pslt(&parent.txid(), DEFAULT_MAX_FEE_RATE)
        .unwrap();
    let fee = at.fee().unwrap().units();
    assert!(fee <= DEFAULT_MAX_FEE_RATE * at.signed_weight().div_ceil(4));
    // The absolute cap is checked on the replacement built: its fee exactly passes, a unit
    // less of cap refuses it.
    assert!(
        g.create_bump_pslt_with(&parent.txid(), DEFAULT_MAX_FEE_RATE, cap(fee))
            .is_ok()
    );
    is_cap(g.create_bump_pslt_with(&parent.txid(), DEFAULT_MAX_FEE_RATE, cap(fee - 1)));
    // Lifted for this payment: up to the signer's limit only.
    assert!(
        g.create_bump_pslt_with(&parent.txid(), DEFAULT_MAX_FEE_RATE + 1, None)
            .is_ok()
    );
    assert!(matches!(
        g.create_bump_pslt_with(&parent.txid(), MAX_FEE_RATE + 1, None),
        Err(WalletError::Reasoned {
            reason: "fee_rate_out_of_range",
            ..
        })
    ));
    drop(g);

    // A child: the same, on the rate asked for and on the child's own fee.
    let (parent_fee, parent_vsize) = {
        let st = n.state();
        let e = st.mempool.get(&parent.txid()).unwrap();
        (e.fee.units(), e.vsize)
    };
    let mut g = b.lock().unwrap();
    let child = |g: &mut Wallet, rate: u64, limits: Option<FeeLimits>| {
        g.create_cpfp_pslt_with(&parent.txid(), parent_fee, parent_vsize, rate, limits)
    };
    let why = is_cap(g.create_cpfp_pslt(
        &parent.txid(),
        parent_fee,
        parent_vsize,
        DEFAULT_MAX_FEE_RATE + 1,
    ));
    assert!(why.contains("cap of 100 units/vB"), "{why}");
    let at = g
        .create_cpfp_pslt(
            &parent.txid(),
            parent_fee,
            parent_vsize,
            DEFAULT_MAX_FEE_RATE,
        )
        .unwrap();
    let fee = at.fee().unwrap().units();
    assert!(
        fee <= DEFAULT_MAX_FEE_RATE * (parent_vsize + at.signed_weight().div_ceil(4)),
        "within the cap over parent and child"
    );
    assert!(child(&mut g, DEFAULT_MAX_FEE_RATE, cap(fee)).is_ok());
    is_cap(child(&mut g, DEFAULT_MAX_FEE_RATE, cap(fee - 1)));
    assert!(child(&mut g, DEFAULT_MAX_FEE_RATE + 1, None).is_ok());
    // The child sends nothing away, so the signer's "fee above the amount sent" check never
    // applies to it: the cap is what limits its fee.
    assert_eq!(g.review_pslt(&at).sent_away, Amount::ZERO);
}

/// Pay `units` to each of `addrs` from `w`, 500 outputs to a transaction.
fn pay_each(w: &Mutex<Wallet>, n: &Node, addrs: &[Address], units: u64) {
    for chunk in addrs.chunks(500) {
        let payments: Vec<(Address, Amount)> = chunk
            .iter()
            .map(|a| (*a, Amount::from_units(units)))
            .collect();
        let mut g = w.lock().unwrap();
        let f = g.create_pslt(&payments, 1).unwrap();
        sign_and_send(&mut g, n, f);
    }
}

#[test]
fn a_watch_only_wallet_follows_a_thousand_receipts_and_takes_more_keys() {
    // covers: [WAL-6]
    use ltr_wallet::{KEY_POOL_WARN, parse_watch_keys, watch_bundle_json};
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    // The signer stays offline: it never syncs and does not know what the merchant hands out.
    let signer = hd(dir.path(), "signer", &mnemonic(7));
    let funder = hd(dir.path(), "funder", &mnemonic(8));
    let addr = funder
        .lock()
        .unwrap()
        .new_address(KeyChain::Receive)
        .unwrap();
    n.generate(101, &addr.lock(), 1_000_000).unwrap();
    sync_ok(&funder, &n);

    let bundle = {
        let mut s = signer.lock().unwrap();
        let keys = s.export_watch_keys_ahead(1_000).unwrap();
        watch_bundle_json(NET, &keys)
    };
    let keys = parse_watch_keys(&bundle, NET).unwrap();
    assert_eq!(keys.len(), 2_000, "1,000 per chain");
    assert!(
        parse_watch_keys(&bundle, Network::Devnet).is_err(),
        "another network"
    );
    let mut v2 = bundle.clone();
    v2["version"] = serde_json::json!(2);
    assert!(parse_watch_keys(&v2, NET).is_err(), "an unknown version");

    let watch =
        Mutex::new(Wallet::create_watch_only(&dir.path().join("merchant"), NET, &keys, 0).unwrap());
    assert_eq!(watch.lock().unwrap().keys_left(), [1_000, 1_000]);
    assert!(
        watch.lock().unwrap().export_watch_keys_ahead(10).is_err(),
        "only the signer exports"
    );

    // The merchant hands out 1,000 addresses, once its first scan is done; the shop's customers pay
    // each one.
    sync_ok(&watch, &n);
    let mut addrs = Vec::new();
    for i in 0..1_000u32 {
        let mut g = watch.lock().unwrap();
        addrs.push(g.new_address(KeyChain::Receive).unwrap());
        let left = g.keys_left()[0];
        assert_eq!(left, 999 - i);
        if i == 900 {
            assert!(left < KEY_POOL_WARN, "it warns well before the end");
        }
    }
    assert!(matches!(
        watch.lock().unwrap().new_address(KeyChain::Receive),
        Err(WalletError::KeyPoolEmpty)
    ));
    pay_each(&funder, &n, &addrs, COIN / 100);
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&watch, &n);
    {
        let g = watch.lock().unwrap();
        assert_eq!(g.utxos().len(), 1_000, "every receipt is seen");
        assert_eq!(g.balances().confirmed, Amount::from_units(10 * COIN));
    }

    // More keys from the offline signer, from where the merchant's pool ends.
    let start = watch.lock().unwrap().info().pool[0];
    assert_eq!(start, 1_000);
    let more = signer
        .lock()
        .unwrap()
        .export_watch_keys_range(start, 500)
        .unwrap();
    let more = parse_watch_keys(&watch_bundle_json(NET, &more), NET).unwrap();
    assert_eq!(
        watch.lock().unwrap().import_watch_keys(&more).unwrap(),
        1_000
    );
    assert_eq!(
        watch.lock().unwrap().import_watch_keys(&more).unwrap(),
        0,
        "a second import adds nothing"
    );
    assert_eq!(watch.lock().unwrap().keys_left()[0], 500);
    let next = watch
        .lock()
        .unwrap()
        .new_address(KeyChain::Receive)
        .unwrap();
    let mut s = signer.lock().unwrap();
    assert_eq!(
        next,
        s.export_watch_keys_range(1_000, 1)
            .map(|k| {
                Address::from_lock(&ltr_primitives::OutputLock::p2pqh(&k[0].public_key), NET)
                    .unwrap()
            })
            .unwrap(),
        "the merchant continues at index 1,000"
    );
    assert!(
        s.import_watch_keys(&more).is_err(),
        "a signing wallet takes no watch keys"
    );
}

/// Each cosigner's multisig keys, as their bundles carry them.
fn multisig_bundles(seeds: &[u8], dir: &Path) -> Vec<Vec<WatchKey>> {
    use ltr_wallet::{parse_watch_keys, watch_bundle_json};
    seeds
        .iter()
        .map(|b| {
            let w = hd(dir, &format!("seed-{b}"), &mnemonic(*b));
            let keys = w.lock().unwrap().export_multisig_keys(0, 30).unwrap();
            parse_watch_keys(&watch_bundle_json(NET, &keys), NET).unwrap()
        })
        .collect()
}

fn multisig(dir: &Path, name: &str, bundles: &[Vec<WatchKey>], seed: Option<u8>) -> Mutex<Wallet> {
    let m = seed.map(mnemonic);
    let signer = m.as_ref().map(|m| (PW, m, ""));
    Mutex::new(
        Wallet::create_multisig(&dir.join(name), NET, 2, bundles, signer, 0, opts()).unwrap(),
    )
}

#[test]
fn a_two_of_three_payment_across_three_wallets_one_offline() {
    // covers: [WAL-7], [LOCK-3]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let bundles = multisig_bundles(&[21, 22, 23], dir.path());
    // A coordinator that only watches; Alice online; Carol air-gapped (never syncs).
    let coord = multisig(dir.path(), "coord", &bundles, None);
    let alice = multisig(dir.path(), "alice", &bundles, Some(21));
    let carol = multisig(dir.path(), "carol", &bundles, Some(23));
    assert_eq!(alice.lock().unwrap().own_slot(), Some(0));
    assert_eq!(carol.lock().unwrap().own_slot(), Some(2));
    assert_eq!(coord.lock().unwrap().own_slot(), None);
    assert_eq!(coord.lock().unwrap().kind(), WalletKind::Multisig);

    // Every cosigner's wallet shows the same address, once its first scan is done; it is a P2PQMS
    // address.
    sync_ok(&coord, &n);
    sync_ok(&alice, &n);
    let addr = coord
        .lock()
        .unwrap()
        .new_address(KeyChain::Receive)
        .unwrap();
    assert_eq!(
        alice
            .lock()
            .unwrap()
            .new_address(KeyChain::Receive)
            .unwrap(),
        addr
    );
    assert!(addr.to_string().len() > 10);
    assert_eq!(addr.lock().version, 2, "P2PQMS");
    n.generate(101, &addr.lock(), 1_000_000).unwrap();
    sync_ok(&coord, &n);
    sync_ok(&alice, &n);
    let before = coord.lock().unwrap().balances().total();
    assert!(coord.lock().unwrap().balances().confirmed > Amount::ZERO);

    // The coordinator builds; Alice signs online; Carol signs from the PSLT text alone.
    let dest = Address::from_lock(&other(), NET).unwrap();
    let f = coord
        .lock()
        .unwrap()
        .create_pslt(&[(dest, Amount::from_units(3 * COIN))], 2)
        .unwrap();
    assert!(f.policies.iter().all(Option::is_some));
    let text = f.to_base64();
    let mut a = Pslt::from_base64(&text).unwrap();
    assert_eq!(alice.lock().unwrap().sign_pslt(&mut a).unwrap(), 1);
    assert!(!a.is_complete(), "one of two signatures");
    assert!(a.finalize().is_err());
    let mut c = Pslt::from_base64(&text).unwrap();
    let review = carol.lock().unwrap().review_pslt(&c);
    assert!(
        review.false_change.is_empty(),
        "Carol recognises the multisig change"
    );
    assert_eq!(review.sent_away, Amount::from_units(3 * COIN));
    assert_eq!(carol.lock().unwrap().sign_pslt(&mut c).unwrap(), 1);
    // Combine the two halves (in either order) and broadcast.
    let mut both = Pslt::from_base64(&c.to_base64()).unwrap();
    both.combine(&a).unwrap();
    assert!(both.is_complete());
    let tx = both.finalize().unwrap();
    assert_eq!(
        tx.weight(),
        f.signed_weight(),
        "the size was known before signing"
    );
    assert!(tx.weight().div_ceil(4) * 2 <= f.fee().unwrap().units());
    n.submit_tx(tx.clone()).unwrap();
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&coord, &n);
    let after = coord.lock().unwrap().balances().total();
    let spent = Amount::from_units(3 * COIN)
        .checked_add(f.fee().unwrap())
        .unwrap();
    assert_eq!(
        after.checked_add(spent),
        Some(before),
        "only the payment and its fee left"
    );
    assert!(matches!(
        coord
            .lock()
            .unwrap()
            .transaction(&tx.txid())
            .unwrap()
            .status,
        TxStatus::Confirmed { .. }
    ));
}

#[test]
fn multisig_setups_refuse_mistakes_and_forged_change() {
    // covers: [WAL-7], [WAL-4]
    use ltr_primitives::{MultisigPolicy, OutputLock, TxOut};
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let bundles = multisig_bundles(&[31, 32, 33], dir.path());
    let create = |name: &str, b: &[Vec<WatchKey>], seed: Option<u8>| {
        let m = seed.map(mnemonic);
        Wallet::create_multisig(
            &dir.path().join(name),
            NET,
            2,
            b,
            m.as_ref().map(|m| (PW, m, "")),
            0,
            opts(),
        )
    };
    // The same cosigner twice (one seed, two slots) would let one person spend a 2-of-3.
    let twice = vec![bundles[0].clone(), bundles[0].clone(), bundles[2].clone()];
    assert!(create("twice", &twice, None).is_err());
    // Single-key (account 0) keys are not multisig keys.
    let single: Vec<WatchKey> = hd(dir.path(), "single", &mnemonic(34))
        .lock()
        .unwrap()
        .export_watch_keys_range(0, 30)
        .unwrap();
    let wrong_account = vec![bundles[0].clone(), bundles[1].clone(), single];
    assert!(create("account", &wrong_account, None).is_err());
    // A mnemonic that is not one of the cosigners.
    assert!(create("stranger", &bundles, Some(35)).is_err());
    assert!(
        create("one", &bundles[..1], None).is_err(),
        "at least two cosigners"
    );

    let coord = Mutex::new(create("coord", &bundles, None).unwrap());
    drop(create("bob", &bundles, Some(32)).unwrap());
    sync_ok(&coord, &n);
    let addr = coord
        .lock()
        .unwrap()
        .new_address(KeyChain::Receive)
        .unwrap();
    n.generate(101, &addr.lock(), 1_000_000).unwrap();
    sync_ok(&coord, &n);

    // Bob's wallet reopens from disk as the same cosigner, and unlocks.
    let mut bob = Wallet::open(&dir.path().join("bob"), NET, opts()).unwrap();
    assert_eq!(
        (bob.kind(), bob.own_slot()),
        (WalletKind::Multisig, Some(1))
    );
    assert!(bob.is_locked());
    bob.unlock(PW, None).unwrap();
    // A single-key wallet of the same seed does not count multisig coins as its own.
    let bob_single = hd(dir.path(), "bob-single", &mnemonic(32));
    assert!(!bob_single.lock().unwrap().is_mine(&addr.lock()));

    // A compromised coordinator swaps the change for a policy of the attacker's keys (still
    // labelled change): Bob refuses to sign.
    let dest = Address::from_lock(&other(), NET).unwrap();
    let mut f = coord
        .lock()
        .unwrap()
        .create_pslt(&[(dest, Amount::from_units(COIN))], 1)
        .unwrap();
    let change = f
        .roles
        .iter()
        .position(|r| *r == OutputRole::Change)
        .unwrap();
    let attacker =
        MultisigPolicy::new(2, vec![TestKey::new(201).pk, TestKey::new(202).pk]).unwrap();
    let value = f.tx.outputs[change].value;
    f.tx.outputs[change] = TxOut {
        value,
        lock: OutputLock::p2pqms(&attacker),
    };
    let review = bob.review_pslt(&f);
    assert_eq!(review.false_change, vec![change]);
    assert!(bob.sign_pslt(&mut f).is_err());
}

/// Pay each `(address, units)` from `w` in one transaction and broadcast it.
fn pay_units(w: &Mutex<Wallet>, n: &Node, to: &[(Address, u64)]) -> Transaction {
    let mut g = w.lock().unwrap();
    let outs: Vec<(Address, Amount)> = to
        .iter()
        .map(|(a, u)| (*a, Amount::from_units(*u)))
        .collect();
    let mut f = g.create_pslt(&outs, 2).unwrap();
    g.sign_pslt(&mut f).unwrap();
    let tx = f.finalize().unwrap();
    n.submit_tx(tx.clone()).unwrap();
    g.record_sent(&tx).unwrap();
    tx
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn invoices_follow_the_chain_and_survive_a_restart() {
    // covers: [WAL-8]
    use ltr_wallet::{InvoiceState, PaymentUri};
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", &mnemonic(31));
    let b = hd(dir.path(), "b", &mnemonic(32));
    let a_addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(101, &a_addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    sync_ok(&b, &n);
    let now = ltr_wallet::wallet::now();

    // Each invoice gets its own fresh address, which the Receive address never reuses.
    let (one, two, late) = {
        let mut g = b.lock().unwrap();
        let shown = g.receive_address().unwrap();
        let one = g
            .create_invoice(
                Amount::from_units(3 * COIN),
                Some("Rent"),
                Some("June"),
                None,
                now,
            )
            .unwrap();
        let two = g
            .create_invoice(Amount::from_units(COIN), None, None, Some(3_600), now)
            .unwrap();
        let late = g
            .create_invoice(Amount::from_units(COIN), None, None, Some(1), now - 10)
            .unwrap();
        assert_eq!((one.id, two.id, late.id), (1, 2, 3));
        let addrs = [shown, one.address, two.address, late.address];
        for (i, x) in addrs.iter().enumerate() {
            assert!(!addrs[i + 1..].contains(x), "addresses are never shared");
        }
        let next = g.receive_address().unwrap();
        assert_eq!(
            next, shown,
            "the Receive page keeps its own unpaid address, never an invoice's"
        );
        assert_eq!(
            g.labels().get(&one.address.to_string()).map(String::as_str),
            Some("Rent")
        );
        assert!(
            g.create_invoice(Amount::from_units(DUST_LIMIT - 1), None, None, None, now)
                .is_err()
        );
        assert!(
            g.create_invoice(Amount::from_units(COIN), None, None, Some(0), now)
                .is_err()
        );
        assert!(
            g.create_invoice(Amount::from_units(COIN), Some("a\nb"), None, None, now)
                .is_err()
        );
        // Within 256 characters each, but a link longer than the parsers read (each CJK
        // character is 9 bytes encoded): refused, and no address is used up for it.
        let cjk = "付".repeat(256);
        let before = g.receive_addresses().len();
        let e = g
            .create_invoice(Amount::from_units(COIN), Some(&cjk), Some(&cjk), None, now)
            .unwrap_err()
            .to_string();
        assert!(e.contains("at most 4096"), "{e}");
        assert_eq!(g.receive_addresses().len(), before);
        assert_eq!(g.invoices().len(), 3);
        let uri = PaymentUri::parse(&one.uri().to_string(), NET).unwrap();
        assert_eq!(uri.address, one.address);
        assert_eq!(uri.amount, Some(one.amount));
        assert_eq!(uri.message.as_deref(), Some("June"));
        (one, two, late)
    };
    // Every status at once (one pass over the transactions) agrees with each one alone.
    let all_agree = |w: &Mutex<Wallet>| {
        let g = w.lock().unwrap();
        let now = ltr_wallet::wallet::now();
        let each: Vec<_> = g
            .invoices()
            .keys()
            .filter_map(|id| g.invoice_status(*id, now))
            .collect();
        assert_eq!(g.invoice_statuses(now), each);
        assert_eq!(each.len(), 3);
    };
    all_agree(&b);
    let state = |id: u64| {
        let g = b.lock().unwrap();
        let (_, s) = g.invoice_status(id, ltr_wallet::wallet::now()).unwrap();
        s
    };
    assert_eq!(state(1).state, InvoiceState::Unpaid);
    assert_eq!(state(3).state, InvoiceState::Expired);

    // Exact, short and late payments: pending, then judged once in a block.
    let tx = pay_units(
        &a,
        &n,
        &[
            (one.address, 3 * COIN),
            (two.address, COIN / 2),
            (late.address, COIN),
        ],
    );
    sync_ok(&b, &n);
    assert_eq!(state(1).state, InvoiceState::Pending);
    assert_eq!(state(1).received.units(), 3 * COIN);
    assert_eq!(state(1).txids, vec![tx.txid()]);
    // Late, and not in a block: pending, never "paid".
    assert_eq!(
        (state(3).state, state(3).late),
        (InvoiceState::Pending, true)
    );
    assert!(!state(1).late);
    all_agree(&b);
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&b, &n);
    all_agree(&b);
    assert_eq!(
        (state(1).state, state(1).confirmations),
        (InvoiceState::Paid, 1)
    );
    assert_eq!(state(2).state, InvoiceState::Underpaid);
    assert_eq!(state(2).received.units(), COIN / 2);
    assert_eq!((state(3).state, state(3).late), (InvoiceState::Paid, true));

    // Restart: the same invoices and statuses.
    let before: Vec<_> = (1..=3).map(state).collect();
    drop(b);
    let b = Mutex::new(Wallet::open(&dir.path().join("b"), NET, opts()).unwrap());
    let g = b.lock().unwrap();
    assert_eq!(g.invoices().len(), 3);
    assert_eq!(g.invoices().get(&1), Some(&one));
    let after: Vec<_> = (1..=3)
        .map(|id| g.invoice_status(id, ltr_wallet::wallet::now()).unwrap().1)
        .collect();
    assert_eq!(after, before);
    drop(g);

    // A reorganisation that takes the payments away (they spend coinbases that are immature
    // again below height 101): back to unpaid.
    let h100 = n.state().chain.block_hash(100).unwrap();
    n.invalidate_block(h100).unwrap();
    n.generate(4, &other(), 1_000_000).unwrap();
    sync_ok(&b, &n);
    all_agree(&b);
    let g = b.lock().unwrap();
    let s = g.invoice_status(1, ltr_wallet::wallet::now()).unwrap().1;
    assert_eq!((s.state, s.received), (InvoiceState::Unpaid, Amount::ZERO));
    assert_eq!(
        g.invoice_status(3, ltr_wallet::wallet::now())
            .unwrap()
            .1
            .state,
        InvoiceState::Expired
    );
}

/// A wallet with `n` confirmed, mature coinbase coins of 50 LTR (and many immature ones).
fn funded(dir: &Path, n: &Node, name: &str, seed: u8, coins: u32) -> Mutex<Wallet> {
    let w = hd(dir, name, &mnemonic(seed));
    let addr = w.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    // Tip 99 + coins: the coinbases at heights 1..=coins are mature for the next block.
    n.generate(99 + coins, &addr.lock(), 1_000_000).unwrap();
    sync_ok(&w, n);
    w
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn coin_control_and_frozen_coins() {
    use ltr_wallet::{CoinControl, SpendOptions};
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = funded(dir.path(), &n, "a", 41, 4);
    let to = hd(dir.path(), "b", &mnemonic(42))
        .lock()
        .unwrap()
        .new_address(KeyChain::Receive)
        .unwrap();
    let mut g = a.lock().unwrap();
    let coins: Vec<_> = g
        .utxos()
        .into_iter()
        .filter(|u| u.spendable)
        .map(|u| u.outpoint)
        .collect();
    assert_eq!(coins.len(), 4);
    let (c0, c1, c2, c3) = (coins[0], coins[1], coins[2], coins[3]);

    // Freezing is only for unspent coins of the wallet; it shows in the coin list.
    let foreign = ltr_primitives::OutPoint::new(Txid::ZERO, 0);
    assert!(g.set_frozen(&[c0, foreign], true).is_err());
    assert!(g.frozen().is_empty(), "a refused freeze changes nothing");
    g.set_frozen(&[c0, c1], true).unwrap();
    let frozen: Vec<_> = g
        .utxos()
        .into_iter()
        .filter(|u| u.frozen)
        .map(|u| u.outpoint)
        .collect();
    assert_eq!(frozen, vec![c0, c1]);

    // Automatic selection never takes a frozen coin, even when it would need it.
    for _ in 0..20 {
        let f = g
            .create_pslt(&[(to, Amount::from_units(60 * COIN))], 2)
            .unwrap();
        assert!(f.tx.inputs.iter().all(|i| [c2, c3].contains(&i.prevout)));
    }
    match g.create_pslt(&[(to, Amount::from_units(120 * COIN))], 2) {
        Err(WalletError::InsufficientFunds { available, .. }) => {
            assert_eq!(available, 100 * COIN, "frozen coins are not available");
        }
        other => panic!("{other:?}"),
    }

    let with = |inputs: Vec<ltr_primitives::OutPoint>, spend_only: bool| SpendOptions {
        coins: CoinControl { inputs, spend_only },
        ..SpendOptions::default()
    };
    let pay = |g: &mut Wallet, coins: u64, o: &SpendOptions| {
        g.create_pslt_with(&[(to, Amount::from_units(coins * COIN))], 2, o)
    };
    // An explicit list: a frozen, unknown, repeated or empty choice is refused.
    let e = pay(&mut g, 10, &with(vec![c0], true))
        .unwrap_err()
        .to_string();
    assert!(e.contains("frozen"), "{e}");
    let e = pay(&mut g, 10, &with(vec![foreign], true))
        .unwrap_err()
        .to_string();
    assert!(e.contains("not an unspent coin"), "{e}");
    let e = pay(&mut g, 10, &with(vec![c2, c2], true))
        .unwrap_err()
        .to_string();
    assert!(e.contains("chosen twice"), "{e}");
    assert!(pay(&mut g, 10, &with(vec![], true)).is_err());
    // Spend only the chosen coin.
    let f = pay(&mut g, 10, &with(vec![c3], true)).unwrap();
    assert_eq!(
        f.tx.inputs.iter().map(|i| i.prevout).collect::<Vec<_>>(),
        vec![c3]
    );
    assert!(matches!(
        pay(&mut g, 60, &with(vec![c3], true)),
        Err(WalletError::InsufficientFunds { available, .. }) if available == 50 * COIN
    ));
    // The chosen coin first, then an unfrozen one added because it is not enough.
    let f = pay(&mut g, 60, &with(vec![c3], false)).unwrap();
    let spent: Vec<_> = f.tx.inputs.iter().map(|i| i.prevout).collect();
    assert_eq!(spent, vec![c3, c2]);

    // Frozen coins stay frozen across a restart; unfreezing makes them selectable again.
    drop(g);
    drop(a);
    let mut g = Wallet::open(&dir.path().join("a"), NET, opts()).unwrap();
    assert_eq!(g.frozen().iter().copied().collect::<Vec<_>>(), vec![c0, c1]);
    assert!(pay(&mut g, 10, &with(vec![c1], true)).is_err());
    g.set_frozen(&[c1], false).unwrap();
    let f = pay(&mut g, 10, &with(vec![c1], true)).unwrap();
    assert_eq!(f.tx.inputs[0].prevout, c1);
    assert!(
        g.create_pslt(&[(to, Amount::from_units(120 * COIN))], 2)
            .is_ok()
    );
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn labels_export_import_and_restart() {
    use ltr_wallet::labels::{LabelRef, parse_jsonl, to_jsonl};
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = funded(dir.path(), &n, "a", 43, 2);
    let (addr, coin, txid) = {
        let mut g = a.lock().unwrap();
        let u = g.utxos().into_iter().find(|u| u.spendable).unwrap();
        let addr = Address::from_lock(&u.output.lock, NET).unwrap();
        g.set_label(&addr.to_string(), "Mining").unwrap();
        g.set_label_of(LabelRef::Tx(u.outpoint.txid), "Block reward")
            .unwrap();
        g.set_label_of(LabelRef::Output(u.outpoint), "Savings")
            .unwrap();
        g.set_frozen(&[u.outpoint], true).unwrap();
        // Labels are checked like payment-request text.
        assert!(
            g.set_label_of(LabelRef::Tx(u.outpoint.txid), &"x".repeat(257))
                .is_err()
        );
        assert!(
            g.set_label_of(LabelRef::Tx(u.outpoint.txid), "a\u{202e}b")
                .is_err()
        );
        assert_eq!(g.coin_label(&u).map(String::as_str), Some("Savings"));
        (addr, u.outpoint, u.outpoint.txid)
    };
    let text = to_jsonl(&a.lock().unwrap().export_labels());
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "{text}");
    assert!(lines[0].contains("\"type\":\"addr\"") && lines[0].contains("Mining"));
    assert!(lines[1].contains("\"type\":\"tx\"") && lines[1].contains(&txid.to_string()));
    assert!(lines[2].contains("\"spendable\":false") && lines[2].contains("Savings"));

    // Everything survives a restart.
    drop(a);
    let mut g = Wallet::open(&dir.path().join("a"), NET, opts()).unwrap();
    assert_eq!(
        g.labels().get(&addr.to_string()).map(String::as_str),
        Some("Mining")
    );
    assert_eq!(
        g.tx_labels().get(&txid).map(String::as_str),
        Some("Block reward")
    );
    assert_eq!(
        g.output_labels().get(&coin).map(String::as_str),
        Some("Savings")
    );
    assert!(g.frozen().contains(&coin));
    assert_eq!(to_jsonl(&g.export_labels()), text);

    // A restored copy takes the file before it has synced: the coin is frozen when it is found.
    let fresh = hd(dir.path(), "fresh", &mnemonic(43));
    let report = fresh
        .lock()
        .unwrap()
        .import_labels(&parse_jsonl(&text, NET).unwrap(), false)
        .unwrap();
    assert_eq!(
        (
            report.addresses,
            report.transactions,
            report.outputs,
            report.frozen
        ),
        (1, 1, 1, 1)
    );
    sync_ok(&fresh, &n);
    let found = fresh.lock().unwrap().utxos();
    assert!(found.iter().any(|u| u.outpoint == coin && u.frozen));
    assert_eq!(to_jsonl(&fresh.lock().unwrap().export_labels()), text);

    // A later line wins: set then clear in one file leaves nothing, also after a restart.
    let clear = format!(
        "{{\"type\":\"tx\",\"ref\":\"{txid}\",\"label\":\"tmp\"}}\n{{\"type\":\"tx\",\"ref\":\"{txid}\",\"label\":\"\"}}\n{{\"type\":\"output\",\"ref\":\"{txid}:{}\",\"spendable\":true}}\n",
        coin.vout
    );
    g.import_labels(&parse_jsonl(&clear, NET).unwrap(), false)
        .unwrap();
    assert!(g.tx_labels().is_empty() && g.frozen().is_empty());
    drop(g);
    let g = Wallet::open(&dir.path().join("a"), NET, opts()).unwrap();
    assert!(g.tx_labels().is_empty() && g.frozen().is_empty());

    // A file naming another network's address is refused as a whole.
    let main = Address::from_lock(&other(), Network::Main).unwrap();
    let foreign = format!("{text}{{\"type\":\"addr\",\"ref\":\"{main}\",\"label\":\"x\"}}\n");
    let e = parse_jsonl(&foreign, NET).unwrap_err().to_string();
    assert!(e.contains("line 4") && e.contains("regtest"), "{e}");
}

#[test]
fn an_imported_label_file_adds_no_contact_unasked() {
    // A label of an address that is not the wallet's is an address-book entry, offered by name
    // on Send. A file from elsewhere must not add "Landlord" for another address, or rename the
    // real one, without the user seeing it: those records are held back and listed.
    use ltr_wallet::ContactLabel;
    use ltr_wallet::labels::parse_jsonl;
    let dir = tempfile::tempdir().unwrap();
    let w = hd(dir.path(), "w", &mnemonic(55));
    let mut g = w.lock().unwrap();
    let own = g.new_address(KeyChain::Receive).unwrap();
    let landlord = Address::from_lock(&other(), NET).unwrap();
    let attacker = Address::from_lock(&TestKey::new(77).lock(), NET).unwrap();
    g.set_label(&landlord.to_string(), "Landlord").unwrap();
    let file = format!(
        "{{\"type\":\"addr\",\"ref\":\"{own}\",\"label\":\"Savings\"}}\n\
         {{\"type\":\"addr\",\"ref\":\"{attacker}\",\"label\":\"Landlord\"}}\n\
         {{\"type\":\"addr\",\"ref\":\"{landlord}\",\"label\":\"old\"}}\n"
    );
    let parsed = parse_jsonl(&file, NET).unwrap();

    // By default: the wallet's own address is labelled, the two contacts are held back.
    let report = g.import_labels(&parsed, false).unwrap();
    assert_eq!((report.addresses, report.contacts), (1, 0));
    assert_eq!(
        g.labels().get(&own.to_string()).map(String::as_str),
        Some("Savings")
    );
    assert_eq!(g.labels().get(&attacker.to_string()), None);
    assert_eq!(
        g.labels().get(&landlord.to_string()).map(String::as_str),
        Some("Landlord")
    );
    let mut expected = vec![
        ContactLabel {
            address: attacker.to_string(),
            label: Some("Landlord".into()),
            current: None,
        },
        ContactLabel {
            address: landlord.to_string(),
            label: Some("old".into()),
            current: Some("Landlord".into()),
        },
    ];
    expected.sort_by(|x, y| x.address.cmp(&y.address));
    assert_eq!(report.held_back, expected);

    // Asked for, they are applied, and nothing is held back.
    let report = g.import_labels(&parsed, true).unwrap();
    assert_eq!((report.addresses, report.contacts), (1, 2));
    assert_eq!(report.held_back, Vec::<ContactLabel>::new());
    assert_eq!(
        g.labels().get(&attacker.to_string()).map(String::as_str),
        Some("Landlord")
    );
    // A record that changes nothing is not listed as held back.
    let again = g.import_labels(&parsed, false).unwrap();
    assert_eq!(again.held_back, Vec::<ContactLabel>::new());
}

#[test]
fn the_fee_cap_holds_at_its_exact_boundaries() {
    use ltr_wallet::{CoinControl, DEFAULT_MAX_FEE_RATE, FeeLimits, SpendOptions};
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = funded(dir.path(), &n, "a", 44, 2);
    let to = Address::from_lock(&other(), NET).unwrap();
    let mut g = a.lock().unwrap();
    let coin = g
        .utxos()
        .into_iter()
        .find(|u| u.spendable)
        .unwrap()
        .outpoint;
    let only = |limits: Option<FeeLimits>| SpendOptions {
        coins: CoinControl {
            inputs: vec![coin],
            spend_only: true,
        },
        limits,
        include_savings: false,
    };
    let pay = |g: &mut Wallet, rate: u64, o: &SpendOptions| {
        g.create_pslt_with(&[(to, Amount::from_units(COIN))], rate, o)
    };
    // The default rate cap: exactly at it builds, one above is refused unless lifted.
    let at = pay(
        &mut g,
        DEFAULT_MAX_FEE_RATE,
        &only(Some(FeeLimits::default())),
    )
    .unwrap();
    let e = pay(
        &mut g,
        DEFAULT_MAX_FEE_RATE + 1,
        &only(Some(FeeLimits::default())),
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("above this wallet's cap of 100 units/vB"), "{e}");
    assert!(pay(&mut g, DEFAULT_MAX_FEE_RATE + 1, &only(None)).is_ok());
    assert!(
        g.create_pslt(&[(to, Amount::from_units(COIN))], DEFAULT_MAX_FEE_RATE + 1)
            .is_err()
    );
    assert!(
        pay(&mut g, MAX_FEE_RATE + 1, &only(None)).is_err(),
        "the signer limit stays"
    );

    // The absolute cap: a fee of exactly the cap builds, one unit less of cap refuses it.
    let fee = at.fee().unwrap();
    let cap =
        |max: u64| Some(FeeLimits::new(DEFAULT_MAX_FEE_RATE, Amount::from_units(max)).unwrap());
    assert!(pay(&mut g, DEFAULT_MAX_FEE_RATE, &only(cap(fee.units()))).is_ok());
    let e = pay(&mut g, DEFAULT_MAX_FEE_RATE, &only(cap(fee.units() - 1)))
        .unwrap_err()
        .to_string();
    assert!(e.contains("above this wallet's cap"), "{e}");
}

#[test]
fn a_changeless_match_above_the_cap_takes_change_instead() {
    // Branch-and-bound gives a changeless match everything left over, up to the cost of a
    // change output and of spending it: at a rate near the cap that can be nearly twice the
    // rate. A payment asked for at the cap is then built with change, not refused.
    use ltr_wallet::DEFAULT_MAX_FEE_RATE;
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = funded(dir.path(), &n, "a", 49, 2);
    let b = hd(dir.path(), "b", &mnemonic(50));
    let to = Address::from_lock(&other(), NET).unwrap();
    let pay_to = [(to, Amount::from_units(COIN))];
    // What one coin paying 1 LTR with change pays at the cap (A's coins are far larger, so
    // A's payment has change; B's keys and A's weigh the same).
    let with_change = a
        .lock()
        .unwrap()
        .create_pslt(&pay_to, DEFAULT_MAX_FEE_RATE)
        .unwrap();
    assert_eq!(
        (with_change.tx.inputs.len(), with_change.tx.outputs.len()),
        (1, 2)
    );
    let fee = with_change.fee().unwrap().units();
    // B holds one coin of 20,000 units more than that: change of 20,000 fits, and without change
    // the fee would take those 20,000 and the change output's own fee.
    let b_addr = b.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    pay_units(&a, &n, &[(b_addr, COIN + fee + 20_000)]);
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&b, &n);
    let mut g = b.lock().unwrap();
    assert_eq!(g.utxos().len(), 1);
    let f = g.create_pslt(&pay_to, DEFAULT_MAX_FEE_RATE).unwrap();
    assert_eq!(f.tx.outputs.len(), 2, "a payment and its change");
    assert_eq!(f.fee().unwrap().units(), fee);
    assert!(f.tx.outputs.iter().any(|o| o.value.units() == 20_000));
    // Lifted, the cheaper changeless match is still taken.
    let lifted = ltr_wallet::SpendOptions {
        limits: None,
        ..ltr_wallet::SpendOptions::default()
    };
    let f = g
        .create_pslt_with(&pay_to, DEFAULT_MAX_FEE_RATE, &lifted)
        .unwrap();
    assert_eq!(f.tx.outputs.len(), 1);
    assert_eq!(f.fee().unwrap().units(), fee + 20_000);
}

#[test]
fn a_lifted_cap_still_holds_what_is_built_to_the_rate_limit() {
    // "Allow a high fee" lifts the cap, not the limit of 1,000 units/vB: a changeless match that
    // gives the fee everything left over must not take a payment asked for at 1,000 above it.
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = funded(dir.path(), &n, "a", 56, 2);
    let b = hd(dir.path(), "b", &mnemonic(57));
    let to = Address::from_lock(&other(), NET).unwrap();
    let pay_to = [(to, Amount::from_units(COIN))];
    let lifted = ltr_wallet::SpendOptions {
        limits: None,
        ..ltr_wallet::SpendOptions::default()
    };
    let with_change = a
        .lock()
        .unwrap()
        .create_pslt_with(&pay_to, MAX_FEE_RATE, &lifted)
        .unwrap();
    assert_eq!(
        (with_change.tx.inputs.len(), with_change.tx.outputs.len()),
        (1, 2)
    );
    let fee = with_change.fee().unwrap().units();
    // One coin 20,000 units above that: change fits, and without it the fee would be above
    // 1,000 units/vB.
    let b_addr = b.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    pay_units(&a, &n, &[(b_addr, COIN + fee + 20_000)]);
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&b, &n);
    let mut g = b.lock().unwrap();
    let f = g.create_pslt_with(&pay_to, MAX_FEE_RATE, &lifted).unwrap();
    assert_eq!(f.tx.outputs.len(), 2, "a payment and its change");
    assert_eq!(f.fee().unwrap().units(), fee);
    let review = g.review_pslt(&f);
    assert!(review.fee_rate().unwrap() <= MAX_FEE_RATE, "{review:?}");
    // Paying 16,000 more leaves 4,000: too little for change, and too much for the fee at
    // 1,000 units/vB. Refused, even with the cap lifted.
    let more = [(to, Amount::from_units(COIN + 16_000))];
    let e = g
        .create_pslt_with(&more, MAX_FEE_RATE, &lifted)
        .unwrap_err()
        .to_string();
    assert!(e.contains("above the limit of 1000"), "{e}");
}

#[test]
fn a_restore_with_history_derives_the_self_test_address() {
    // covers: [WAL-9]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let m = mnemonic(51);
    let a = hd(dir.path(), "a", &m);
    let first = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let card = a.lock().unwrap().self_test_address().unwrap();
    assert_eq!(card, first);
    n.generate(1, &first.lock(), 1_000_000).unwrap();
    // A restore of the words, after its first address was paid.
    let r = hd(dir.path(), "restored", &m);
    sync_ok(&r, &n);
    let mut g = r.lock().unwrap();
    assert_eq!(g.self_test_address(), Some(card));
    let listed = g.receive_addresses();
    let zero = listed.iter().find(|x| x.index == 0).unwrap();
    assert_eq!(zero.address, card, "the restore derives it, at index 0");
    assert_eq!(zero.tx_count, 1, "with its history");
    // It is not what Receive hands out next: that address was paid, so a new one is.
    assert_ne!(g.receive_address().unwrap(), card);
    assert_eq!(g.test_restore(m.phrase(), "").unwrap(), (card, true));
}

#[test]
fn a_restore_test_needs_a_self_test_address() {
    // covers: [WAL-9]
    let dir = tempfile::tempdir().unwrap();
    let bundles = multisig_bundles(&[52, 53, 54], dir.path());
    // A cosigner holding its own words: no self-test address, so no answer either way.
    let ms = multisig(dir.path(), "ms", &bundles, Some(52));
    let g = ms.lock().unwrap();
    assert_eq!(g.self_test_address(), None);
    let e = g.test_restore(mnemonic(52).phrase(), "").unwrap_err();
    assert!(
        matches!(e, WalletError::Invalid(_)) && e.to_string().contains("self-test address"),
        "{e}"
    );
}

#[test]
fn a_recovery_card_self_test_address_and_a_test_restore() {
    // covers: [WAL-9]
    use ltr_wallet::first_receive_address;
    let dir = tempfile::tempdir().unwrap();
    let m = mnemonic(45);
    let a = hd(dir.path(), "a", &m);
    let g = a.lock().unwrap();
    let card = g.self_test_address().unwrap();
    assert_eq!(card, first_receive_address(&m, "", NET).unwrap());
    // It is the address a fresh restore hands out first.
    let fresh = hd(dir.path(), "fresh", &m);
    assert_eq!(
        fresh
            .lock()
            .unwrap()
            .new_address(KeyChain::Receive)
            .unwrap(),
        card
    );
    assert!(g.created().is_some());

    // Typed words: case and spacing do not matter; nothing is imported.
    let typed = format!("  {}  ", m.phrase().to_uppercase().replace(' ', "   "));
    assert_eq!(g.test_restore(&typed, "").unwrap(), (card, true));
    let (other_addr, ok) = g.test_restore(m.phrase(), "a passphrase").unwrap();
    assert!(!ok && other_addr != card, "a passphrase gives other keys");
    let (_, ok) = g.test_restore(mnemonic(46).phrase(), "").unwrap();
    assert!(!ok);
    let mut words: Vec<&str> = m.phrase().split(' ').collect();
    words.swap(0, 1);
    assert!(
        g.test_restore(&words.join(" "), "").is_err(),
        "a checksum error is an error"
    );
    assert!(g.test_restore("abandon", "").is_err());
    let created = g.created();
    drop(g);
    drop(a);
    let g = Wallet::open(&dir.path().join("a"), NET, opts()).unwrap();
    assert_eq!(g.created(), created, "the creation date is kept");
    assert_eq!(g.self_test_address(), Some(card));
}

/// [WAL-8] after a restore: the restored wallet hands out no address until its scan reaches the
/// tip, then none from before the restore, and a late payment to an old invoice's link is an
/// ordinary receipt, never credited to a new invoice. Without the change, the restored wallet's
/// first invoice took the old unpaid invoice's address (index 1, just after the last paid one)
/// and the late payment made it `paid`.
#[test]
#[allow(clippy::too_many_lines)] // one scenario, read top to bottom
fn a_restore_never_reuses_an_old_invoice_address_or_credits_an_old_link() {
    // covers: [WAL-8]
    use ltr_wallet::{InvoiceState, RESTORE_SCANNING};
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", &mnemonic(61));
    let words = mnemonic(62);
    let b = hd(dir.path(), "b", &words);
    let a_addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(101, &a_addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    sync_ok(&b, &n);
    let now = ltr_wallet::wallet::now();
    let amount = Amount::from_units(2 * COIN);

    // The old wallet: three invoices (indexes 0, 1, 2) and a Receive address (3); one paid.
    let (paid, old) = {
        let mut g = b.lock().unwrap();
        let paid = g.create_invoice(amount, None, None, None, now).unwrap();
        let old = g
            .create_invoice(amount, Some("Old"), None, None, now)
            .unwrap();
        g.create_invoice(amount, None, None, None, now).unwrap();
        g.receive_address().unwrap();
        (paid, old)
    };
    pay(&a, &n, &paid.address, 2, 2);
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    sync_ok(&b, &n);
    let handed_out: Vec<Address> = b
        .lock()
        .unwrap()
        .receive_addresses()
        .iter()
        .map(|r| r.address)
        .collect();
    assert_eq!(handed_out.len(), 4);

    // The restore: nothing is handed out while it scans.
    let r = Mutex::new(
        Wallet::create_restored(&dir.path().join("r"), NET, PW, &words, "", 0, opts()).unwrap(),
    );
    {
        let mut g = r.lock().unwrap();
        assert!(g.restore_scanning());
        for e in [
            g.new_address(KeyChain::Receive).unwrap_err(),
            g.receive_address().unwrap_err(),
            g.create_invoice(amount, None, None, None, now).unwrap_err(),
        ] {
            assert_eq!(e.to_string(), RESTORE_SCANNING);
        }
    }
    sync_ok(&r, &n);
    let (new, shown) = {
        let mut g = r.lock().unwrap();
        assert!(!g.restore_scanning());
        // The last paid index is 0: indexes 0 to 19 are from before the restore, and 20 is the
        // last one a [WAL-5] restore scans.
        assert_eq!(g.pre_restore_receive_end(), Some(20));
        let new = g.create_invoice(amount, None, None, None, now).unwrap();
        let shown = g.receive_address().unwrap();
        for x in [new.address, shown] {
            assert!(
                !handed_out.contains(&x),
                "an old address handed out again: {x}"
            );
        }
        // Invoice numbers start again (they are not in the words); the addresses do not.
        assert_eq!(new.id, 1);
        let listed = g.receive_addresses();
        assert!(
            listed
                .iter()
                .all(|x| (x.index < 20) == g.is_pre_restore_receive_index(x.index))
        );
        // The payment found by the scan was to an address from before the restore.
        let found = g.history();
        assert_eq!(found.len(), 1);
        let tx = g.transaction(&found[0].txid).unwrap().tx.clone();
        assert!(g.pays_pre_restore_address(&tx));
        (new, shown)
    };

    // A late payment from the old link, of exactly the new invoice's amount.
    let late = pay(&a, &n, &old.address, 2, 2);
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    sync_ok(&b, &n);
    sync_ok(&r, &n);
    let later = ltr_wallet::wallet::now();
    {
        let g = b.lock().unwrap();
        let (_, s) = g.invoice_status(old.id, later).unwrap();
        assert_eq!(
            s.state,
            InvoiceState::Paid,
            "the old wallet credits its own invoice"
        );
    }
    {
        let g = r.lock().unwrap();
        let (_, s) = g.invoice_status(new.id, later).unwrap();
        assert_eq!(
            s.state,
            InvoiceState::Unpaid,
            "never credited to the new invoice"
        );
        assert_eq!(s.txids, Vec::<Txid>::new());
        // An ordinary receipt, to an address from before the restore.
        assert!(g.pays_pre_restore_address(&late));
        let entry = g
            .history()
            .into_iter()
            .find(|h| h.txid == late.txid())
            .unwrap();
        assert_eq!(entry.received, amount);
        assert!(!g.pays_pre_restore_address(&Transaction {
            outputs: vec![ltr_primitives::TxOut {
                value: amount,
                lock: new.address.lock()
            }],
            ..late.clone()
        }));
    }

    // An address with history is never handed out, even one this wallet has no record of
    // handing out: pay the next one from another copy of the words, then ask.
    let next = {
        let mut c = Wallet::create(&dir.path().join("c"), NET, PW, &words, "", 0, opts()).unwrap();
        let mut last = None;
        for _ in 0..=r.lock().unwrap().info().next_index[0] {
            last = Some(c.new_address(KeyChain::Receive).unwrap());
        }
        last.unwrap()
    };
    pay(&a, &n, &next, 1, 2);
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&r, &n);
    {
        let mut g = r.lock().unwrap();
        for fresh in [
            g.receive_address().unwrap(),
            g.new_address(KeyChain::Receive).unwrap(),
        ] {
            assert_ne!(fresh, next);
            assert_ne!(fresh, shown);
            assert!(!handed_out.contains(&fresh));
        }
    }

    // The state survives a restart.
    drop(r);
    let g = Wallet::open(&dir.path().join("r"), NET, opts()).unwrap();
    assert!(!g.restore_scanning());
    assert_eq!(g.pre_restore_receive_end(), Some(20));
}

/// A node that has the chain only up to `.1` and says it has not caught up with the network (in
/// its initial block download, [OPS-1]).
struct Behind<'a>(&'a Node, u32);

impl ChainSource for Behind<'_> {
    fn tip_height(&self) -> Result<u32, String> {
        Ok(self.0.state().chain.height().min(self.1))
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        if height > self.1 {
            return Ok(None);
        }
        Src(self.0).block_hash(height)
    }
    fn block(&self, hash: &BlockHash) -> Result<ltr_primitives::Block, String> {
        Src(self.0).block(hash)
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        Ok(Vec::new())
    }
    fn mempool_tx(&self, _: &Txid) -> Result<Option<Transaction>, String> {
        Ok(None)
    }
    fn caught_up(&self) -> Result<bool, String> {
        Ok(false)
    }
}

/// [WAL-8]: a restore's scan is not done while the node is still catching up with the network.
/// The old wallet handed out receive indexes 0 to 20 and was paid at index 10, in a block the
/// node does not have yet. Without the change, the first sync (to the node's partial chain,
/// nothing found) ended the scan with its first index at 19, an address the old wallet handed
/// out, and later syncs never moved it.
#[test]
fn a_restore_scan_waits_for_a_node_that_is_still_catching_up() {
    // covers: [WAL-8]
    use ltr_wallet::RESTORE_SCANNING;
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", &mnemonic(63));
    let words = mnemonic(64);
    let b = hd(dir.path(), "b", &words);
    let a_addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(101, &a_addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let handed_out: Vec<Address> = (0..=20)
        .map(|_| b.lock().unwrap().new_address(KeyChain::Receive).unwrap())
        .collect();
    pay(&a, &n, &handed_out[10], 2, 2);
    n.generate(1, &other(), 1_000_000).unwrap();
    assert_eq!(n.state().chain.height(), 102);

    let r = Mutex::new(
        Wallet::create_restored(&dir.path().join("r"), NET, PW, &words, "", 0, opts()).unwrap(),
    );
    // At the tip of a node that is still catching up: still scanning, nothing handed out.
    sync(&r, &Behind(&n, 101)).unwrap();
    {
        let mut g = r.lock().unwrap();
        assert_eq!(g.synced_height(), Some(101));
        assert!(g.restore_scanning());
        assert_eq!(g.pre_restore_receive_end(), None);
        assert_eq!(
            g.new_address(KeyChain::Receive).unwrap_err().to_string(),
            RESTORE_SCANNING
        );
    }
    // The node has caught up: the scan finds the payment at index 10 and starts at 30.
    sync_ok(&r, &n);
    let mut g = r.lock().unwrap();
    assert!(!g.restore_scanning());
    assert_eq!(g.pre_restore_receive_end(), Some(30));
    let first = g.new_address(KeyChain::Receive).unwrap();
    assert!(
        !handed_out.contains(&first),
        "an old address handed out again: {first}"
    );
}

/// Runs of the creation races ([`two_creates_at_once_keep_exactly_the_winners_words`]):
/// `LTR_W2_RUNS` overrides.
fn w2_runs(default: usize) -> usize {
    std::env::var("LTR_W2_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[test]
fn two_creates_at_once_keep_exactly_the_winners_words() {
    // covers: finding W-2 (the directory was checked apart from the write, and the secrets file
    // was renamed over whatever was there): two wallets made at once in one directory, with
    // different words and passwords; exactly one is made, and its file holds its own words.
    let opts = WalletOptions {
        lookahead: 20,
        ..opts()
    };
    let tmp = tempfile::tempdir().unwrap();
    let mut bad = Vec::new();
    for run in 0..w2_runs(20) {
        let dir = tmp.path().join(format!("w{run}"));
        let barrier = std::sync::Barrier::new(2);
        let results: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..2u8)
                .map(|i| {
                    let (dir, barrier) = (&dir, &barrier);
                    s.spawn(move || {
                        let m = Mnemonic::from_entropy(&[i + 1; 32]);
                        let pw = format!("password number {i}");
                        barrier.wait();
                        let made = Wallet::create(dir, NET, &pw, &m, "", 0, opts);
                        (m, pw, made)
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let won: Vec<_> = results.iter().filter(|r| r.2.is_ok()).collect();
        if won.len() != 1 {
            bad.push(format!("run {run}: {} wallets made", won.len()));
        }
        for (_, _, r) in &results {
            if let Err(e) = r
                && !matches!(e, WalletError::AlreadyExists(_))
            {
                bad.push(format!("run {run}: the other call failed with {e}"));
            }
        }
        for (m, pw, w) in won {
            match w.as_ref().unwrap().reveal_mnemonic(pw) {
                Ok((words, _)) if words.phrase() == m.phrase() => {}
                Ok(_) => bad.push(format!("run {run}: the file holds another wallet's words")),
                Err(e) => bad.push(format!("run {run}: the winner's password: {e}")),
            }
        }
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.contains("tmp"))
            .collect();
        if !leftovers.is_empty() {
            bad.push(format!("run {run}: left {leftovers:?}"));
        }
    }
    assert!(bad.is_empty(), "{} problems: {bad:#?}", bad.len());
}

#[test]
fn an_empty_wallet_file_left_by_an_interrupted_creation_does_not_block_the_next() {
    // covers: finding W-2 (where hard links are not available, a crash between claiming
    // wallet.ltw and the rename leaves it empty)
    let tmp = tempfile::tempdir().unwrap();
    let m = Mnemonic::from_entropy(&[4; 32]);
    let dir = tmp.path().join("w");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("wallet.ltw"), b"").unwrap();
    let w = Wallet::create(&dir, NET, PW, &m, "", 0, opts()).unwrap();
    assert_eq!(w.reveal_mnemonic(PW).unwrap().0.phrase(), m.phrase());
    drop(w);
    // Never a file that holds something, nor an empty one beside a database.
    for (secrets, db) in [(&b"x"[..], false), (&b""[..], true)] {
        let dir = tmp.path().join(format!("w{}{db}", secrets.len()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("wallet.ltw"), secrets).unwrap();
        if db {
            std::fs::write(dir.join("wallet.redb"), b"x").unwrap();
        }
        let refused = match Wallet::create(&dir, NET, PW, &m, "", 0, opts()) {
            Err(WalletError::AlreadyExists(_)) => db,
            Err(WalletError::Reasoned { reason, .. }) => !db && reason == "wallet_unfinished",
            _ => false,
        };
        assert!(refused);
        assert_eq!(std::fs::read(dir.join("wallet.ltw")).unwrap(), secrets);
    }
}

#[test]
fn temporary_wallet_files_of_an_interrupted_creation_are_removed_on_open_and_password_change() {
    // covers: finding W-2 (a crash after the link leaves wallet.<hex>.tmp, the words under the
    // password of that time)
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("w");
    let m = Mnemonic::from_entropy(&[5; 32]);
    drop(Wallet::create(&dir, NET, PW, &m, "", 0, opts()).unwrap());
    let stale = |n: u8| dir.join(format!("wallet.{}.tmp", hex::encode([n; 8])));
    let names = || {
        let mut v: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    };
    std::fs::write(stale(1), b"old secrets").unwrap();
    std::fs::write(dir.join("wallet.notmine.tmp"), b"keep").unwrap();
    let target = tmp.path().join("elsewhere");
    std::fs::write(&target, b"not ours").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, stale(2)).unwrap();
    let mut w = Wallet::open(&dir, NET, opts()).unwrap();
    assert!(!stale(1).exists(), "removed on open");
    assert!(
        dir.join("wallet.notmine.tmp").exists(),
        "another name is left alone"
    );
    #[cfg(unix)]
    assert!(
        std::fs::symlink_metadata(stale(2)).is_ok(),
        "a link is never removed"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"not ours");
    std::fs::write(stale(3), b"old secrets").unwrap();
    w.change_password(PW, "a new password here").unwrap();
    assert!(
        !stale(3).exists(),
        "removed on a password change: {:?}",
        names()
    );
    // Not while a creation holds the directory's creation lock.
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .open(dir.join(".create.lock"))
        .unwrap();
    lock.lock().unwrap();
    std::fs::write(stale(4), b"in progress").unwrap();
    drop(w);
    drop(Wallet::open(&dir, NET, opts()).unwrap());
    assert!(stale(4).exists(), "a creation under way keeps its file");
}

/// A source that answers for its mempool and then, before the answer reaches the wallet, lets
/// something else happen once (a payment the wallet sends meanwhile).
struct Meanwhile<'a, F: Fn()>(&'a Node, F, std::cell::Cell<bool>);

impl<F: Fn()> ChainSource for Meanwhile<'_, F> {
    fn tip_height(&self) -> Result<u32, String> {
        Src(self.0).tip_height()
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        Src(self.0).block_hash(height)
    }
    fn block(&self, hash: &BlockHash) -> Result<ltr_primitives::Block, String> {
        Src(self.0).block(hash)
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        let answer = Src(self.0).mempool_txids()?;
        if !self.2.replace(true) {
            (self.1)();
        }
        Ok(answer)
    }
    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        Src(self.0).mempool_tx(txid)
    }
}

/// A source whose node gets a block after it was asked for its tip and before it is asked for its
/// mempool: the block takes its payments out of that mempool.
struct BlockBetween<'a, F: Fn()>(&'a Node, F, std::cell::Cell<bool>);

impl<F: Fn()> ChainSource for BlockBetween<'_, F> {
    fn tip_height(&self) -> Result<u32, String> {
        Src(self.0).tip_height()
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        Src(self.0).block_hash(height)
    }
    fn block(&self, hash: &BlockHash) -> Result<ltr_primitives::Block, String> {
        Src(self.0).block(hash)
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        if !self.2.replace(true) {
            (self.1)();
        }
        Src(self.0).mempool_txids()
    }
    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        Src(self.0).mempool_tx(txid)
    }
}

/// A block that arrives between the wallet's two questions (the tip, then the mempool) holds the
/// payments that are no longer in the mempool: the same sync reads it, and none of them is ever
/// marked dropped, not even until the next sync.
#[test]
fn a_block_between_the_tip_and_the_mempool_drops_no_payment() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let w = funded(dir.path(), &n, "w", 41, 6);
    let shop = hd(dir.path(), "shop", &mnemonic(42));
    let to = shop.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let tx = pay(&w, &n, &to, 1, 2);
    sync_ok(&shop, &n);
    assert_eq!(status(&shop, &tx), TxStatus::Pending);
    let height = n.state().chain.height() + 1;

    let mine = || {
        n.generate(1, &other(), 1_000_000).unwrap();
    };
    sync(&shop, &BlockBetween(&n, mine, std::cell::Cell::new(false))).unwrap();
    assert!(
        matches!(status(&shop, &tx), TxStatus::Confirmed { height: h, .. } if h == height),
        "{:?}",
        status(&shop, &tx)
    );
    assert_eq!(shop.lock().unwrap().synced_height(), Some(height));
}

/// A rescan asked for while a sync is ending (the node is answering for its mempool) starts after
/// that sync's last block: the sync does not take the scan for done, but does it.
#[test]
fn a_rescan_asked_for_while_a_sync_ends_is_done_not_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let w = funded(dir.path(), &n, "w", 43, 3);
    let (balance, height) = {
        let g = w.lock().unwrap();
        (g.balances(), g.synced_height())
    };
    sync_meanwhile(&w, &n, || w.lock().unwrap().rescan().unwrap());
    let g = w.lock().unwrap();
    assert_eq!(g.synced_height(), height, "scanned again to the tip");
    assert!(!g.rescanning(), "and only then done");
    assert_eq!(g.balances(), balance);
}

/// A signed payment of one coin from `w`, neither recorded nor sent.
fn built(w: &Mutex<Wallet>) -> Transaction {
    let mut g = w.lock().unwrap();
    let to = Address::from_lock(&other(), NET).unwrap();
    let mut f = g.create_pslt(&[(to, Amount::from_units(COIN))], 2).unwrap();
    assert_eq!(g.sign_pslt(&mut f).unwrap(), f.tx.inputs.len());
    f.finalize().unwrap()
}

fn status(w: &Mutex<Wallet>, tx: &Transaction) -> TxStatus {
    w.lock().unwrap().transaction(&tx.txid()).unwrap().status
}

fn sync_meanwhile(w: &Mutex<Wallet>, n: &Node, then: impl Fn()) {
    sync(w, &Meanwhile(n, then, std::cell::Cell::new(false))).unwrap();
}

/// The wallet service reads the node's mempool without holding the wallet, so a payment can be
/// recorded and sent between the node's answer and its use. Such an answer does not show the
/// payment and proves nothing about it: only a mempool read begun after the wallet's own broadcast
/// ended may mark it dropped.
#[test]
fn a_mempool_answer_older_than_a_payments_broadcast_does_not_drop_it() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let w = funded(dir.path(), &n, "w", 31, 6);
    let request = |tx: &Transaction| ltr_wallet::SentRequest::new(b"params", tx.txid());

    // Recorded under a request id and sent, all after the node answered.
    let tx = built(&w);
    sync_meanwhile(&w, &n, || {
        w.lock()
            .unwrap()
            .record_sent_for_request(&tx, "one", request(&tx))
            .unwrap();
        n.submit_tx(tx.clone()).unwrap();
        w.lock().unwrap().broadcast_ended(&tx.txid());
    });
    assert_eq!(status(&w, &tx), TxStatus::Pending, "sent after the answer");
    sync_ok(&w, &n);
    assert_eq!(status(&w, &tx), TxStatus::Pending);
    let first = tx.clone();

    // Recorded before the read began; its broadcast reached the node only after the answer.
    let tx = built(&w);
    w.lock()
        .unwrap()
        .record_sent_for_request(&tx, "two", request(&tx))
        .unwrap();
    sync_meanwhile(&w, &n, || {
        n.submit_tx(tx.clone()).unwrap();
        w.lock().unwrap().broadcast_ended(&tx.txid());
    });
    assert_eq!(
        status(&w, &tx),
        TxStatus::Pending,
        "recorded before, sent after"
    );
    let second = tx.clone();

    // Its broadcast still under way when the read is used: no verdict yet either.
    let tx = built(&w);
    w.lock()
        .unwrap()
        .record_sent_for_request(&tx, "three", request(&tx))
        .unwrap();
    sync_ok(&w, &n);
    assert_eq!(status(&w, &tx), TxStatus::Pending, "broadcast under way");
    // The broadcast ended and the node does not have the payment (it refused it): the next read
    // says so.
    w.lock().unwrap().broadcast_ended(&tx.txid());
    sync_ok(&w, &n);
    assert_eq!(status(&w, &tx), TxStatus::Dropped, "refused by the node");

    // A payment recorded once sent (no request id), sent after the answer.
    let tx = built(&w);
    sync_meanwhile(&w, &n, || {
        n.submit_tx(tx.clone()).unwrap();
        w.lock().unwrap().record_sent(&tx).unwrap();
    });
    assert_eq!(
        status(&w, &tx),
        TxStatus::Pending,
        "record_sent after the answer"
    );

    // Two reads under way at once, the older answer used last: it is not used. The newer answer is
    // the node's mempool as it is, the older one is from before any of these payments.
    sync_ok(&w, &n);
    let (older, newer) = {
        let mut g = w.lock().unwrap();
        (g.begin_mempool_read(), g.begin_mempool_read())
    };
    let held: std::collections::HashSet<Txid> =
        Src(&n).mempool_txids().unwrap().into_iter().collect();
    for sent in [&first, &second, &tx] {
        assert!(held.contains(&sent.txid()), "the node holds the payment");
    }
    let empty = std::collections::HashSet::new();
    w.lock()
        .unwrap()
        .update_mempool(newer, &held, Vec::new())
        .unwrap();
    w.lock()
        .unwrap()
        .update_mempool(older, &empty, Vec::new())
        .unwrap();
    for (sent, which) in [(&first, "first"), (&second, "second"), (&tx, "last")] {
        assert_eq!(
            status(&w, sent),
            TxStatus::Pending,
            "an older answer last: the {which} payment"
        );
    }

    // A payment the node had and lost is still seen as dropped by the next read, as before.
    let tx = built(&w);
    n.submit_tx(tx.clone()).unwrap();
    w.lock().unwrap().record_sent(&tx).unwrap();
    sync_ok(&w, &n);
    assert_eq!(status(&w, &tx), TxStatus::Pending);
    n.state().mempool.remove_with_descendants(tx.txid());
    sync_ok(&w, &n);
    assert_eq!(status(&w, &tx), TxStatus::Dropped, "really gone");
}
