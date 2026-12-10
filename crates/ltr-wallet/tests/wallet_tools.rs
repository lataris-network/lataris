//! Message signatures ([WAL-11]), the Argon2 floor ([WAL-3]), reorganisation events, the health
//! facts, the CSV history and the rescue drill, against a real (in-process) node.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::many_single_char_names // a, b, n, g, d: wallets, the node, a guard, the drill
)]

use std::path::Path;
use std::sync::Mutex;

use ltr_consensus::testkit::TestKey;
use ltr_crypto::mldsa::SecretKey;
use ltr_crypto::{Sha256Writer, sha256};
use ltr_node::{Node, NodeConfig};
use ltr_primitives::encode::Encode;
use ltr_primitives::lock::p2pqh_program;
use ltr_primitives::{
    Address, Amount, BlockHash, COIN, LockKind, Network, OutPoint, Transaction, Txid,
};
use ltr_wallet::file::KdfParams;
use ltr_wallet::wallet::{BACKUP_REMINDER_SECS, CSV_COLUMNS, STUCK_PAYMENT_SECS, WalletEventKind};
use ltr_wallet::{
    ChainSource, KeyChain, Mnemonic, TxStatus, Wallet, WalletError, WalletOptions, WatchKey, sync,
    verify_message,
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

fn hd(dir: &Path, name: &str, seed: u8) -> Mutex<Wallet> {
    Mutex::new(
        Wallet::create(
            &dir.join(name),
            NET,
            PW,
            &Mnemonic::from_entropy(&[seed; 32]),
            "",
            0,
            opts(),
        )
        .unwrap(),
    )
}

fn sync_ok(w: &Mutex<Wallet>, n: &Node) {
    sync(w, &Src(n)).unwrap();
}

fn other() -> ltr_primitives::OutputLock {
    TestKey::new(200).lock()
}

fn pay(w: &Mutex<Wallet>, n: &Node, to: &Address, units: u64) -> Transaction {
    let mut g = w.lock().unwrap();
    let mut f = g
        .create_pslt(&[(*to, Amount::from_units(units))], 2)
        .unwrap();
    g.sign_pslt(&mut f).unwrap();
    let tx = f.finalize().unwrap();
    n.submit_tx(tx.clone()).unwrap();
    g.record_sent(&tx).unwrap();
    tx
}

#[test]
fn a_reorganisation_that_takes_wallet_transactions_out_is_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", 1);
    let b = hd(dir.path(), "b", 2);
    let bystander = hd(dir.path(), "c", 3);
    let a_addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let b_addr = b.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(101, &a_addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let tx = pay(&a, &n, &b_addr, 10 * COIN);
    n.generate(1, &other(), 1_000_000).unwrap(); // the payment confirms at 102
    for w in [&a, &b, &bystander] {
        sync_ok(w, &n);
    }
    assert_eq!(
        b.lock().unwrap().events().count(),
        0,
        "no reorganisation yet"
    );

    // Blocks 100..=102 are replaced: a's coinbases at 100 and 101 and the payment go.
    let h100 = n.state().chain.block_hash(100).unwrap();
    n.invalidate_block(h100).unwrap();
    n.generate(4, &other(), 1_000_000).unwrap();
    for w in [&a, &b, &bystander] {
        sync_ok(w, &n);
    }
    let g = b.lock().unwrap();
    let events: Vec<_> = g.events().collect();
    assert_eq!(events.len(), 1);
    let WalletEventKind::Reorg {
        fork_height,
        blocks,
        txs,
    } = &events[0].kind;
    assert_eq!(*fork_height, Some(99));
    assert_eq!(*blocks, 3);
    assert_eq!(txs, &vec![(tx.txid(), 102)]);
    drop(g);
    let g = a.lock().unwrap();
    let WalletEventKind::Reorg { txs, .. } = &g.events().next().unwrap().kind;
    let heights: Vec<u32> = txs.iter().map(|(_, h)| *h).collect();
    assert_eq!(
        heights,
        [100, 101, 102],
        "its two coinbases and the payment"
    );
    drop(g);
    assert_eq!(
        bystander.lock().unwrap().events().count(),
        0,
        "a reorganisation that touched none of its transactions is not an event"
    );

    // A rescan rolls back every block too, but is no reorganisation.
    b.lock().unwrap().rescan().unwrap();
    sync_ok(&b, &n);
    assert_eq!(b.lock().unwrap().events().count(), 1);

    // Kept across a restart, and listed from a given time.
    let time = b.lock().unwrap().events().next().unwrap().time;
    drop(b);
    let b = Wallet::open(&dir.path().join("b"), NET, opts()).unwrap();
    assert_eq!(b.events().count(), 1);
    assert_eq!(b.events_since(time).len(), 1);
    assert_eq!(b.events_since(time + 1).len(), 0);
}

#[test]
fn payments_waiting_for_a_block_and_the_backup_reminder() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", 4);
    let addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(101, &addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let tx = pay(&a, &n, &Address::from_lock(&other(), NET).unwrap(), COIN);
    sync_ok(&a, &n);
    let g = a.lock().unwrap();
    let seen = g.transaction(&tx.txid()).unwrap().time;
    // Exactly 24 hours is not yet "more than 24 hours"; one second more is.
    assert_eq!(
        g.stuck_payments(seen + STUCK_PAYMENT_SECS, STUCK_PAYMENT_SECS),
        []
    );
    let stuck = g.stuck_payments(seen + STUCK_PAYMENT_SECS + 1, STUCK_PAYMENT_SECS);
    assert_eq!(stuck.len(), 1);
    assert_eq!(stuck[0].txid, tx.txid());
    assert!(
        stuck[0].outgoing,
        "the wallet paid it: bumpfee can replace it"
    );
    drop(g);
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    assert_eq!(
        a.lock()
            .unwrap()
            .stuck_payments(seen + 10 * STUCK_PAYMENT_SECS, STUCK_PAYMENT_SECS),
        [],
        "confirmed now"
    );

    // Confirmed three days ago, then taken out of the chain by a reorganisation: it has waited
    // since the reorganisation, not since the wallet first saw it.
    let reorg_at = seen + 3 * STUCK_PAYMENT_SECS;
    let height = n.state().chain.height();
    a.lock()
        .unwrap()
        .reorg_to(Some(height - 1), reorg_at)
        .unwrap();
    let g = a.lock().unwrap();
    assert_eq!(g.transaction(&tx.txid()).unwrap().status, TxStatus::Pending);
    assert_eq!(
        g.stuck_payments(reorg_at + 60, STUCK_PAYMENT_SECS),
        [],
        "left the chain a minute ago: not stuck"
    );
    let stuck = g.stuck_payments(reorg_at + STUCK_PAYMENT_SECS + 1, STUCK_PAYMENT_SECS);
    assert_eq!(stuck.len(), 1);
    assert_eq!(stuck[0].since, reorg_at);
    drop(g);
    sync_ok(&a, &n);

    // An incoming payment waiting for a block is not the wallet's to replace.
    let b = hd(dir.path(), "b", 5);
    let b_addr = b.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let incoming = pay(&a, &n, &b_addr, COIN);
    sync_ok(&b, &n);
    let g = b.lock().unwrap();
    let since = g.transaction(&incoming.txid()).unwrap().time;
    let stuck = g.stuck_payments(since + STUCK_PAYMENT_SECS + 1, STUCK_PAYMENT_SECS);
    assert_eq!(stuck.len(), 1);
    assert!(
        !stuck[0].outgoing,
        "incoming: only cpfp or the sender can speed it up"
    );
    drop(g);

    // Never checked: due. Checked: not due for 90 days, then due again; kept across a restart.
    let mut g = a.lock().unwrap();
    assert_eq!(g.backup_verified(), None);
    assert!(g.backup_check_due(1_000));
    g.record_backup_verified(1_000).unwrap();
    assert!(!g.backup_check_due(1_000 + BACKUP_REMINDER_SECS));
    assert!(g.backup_check_due(1_000 + BACKUP_REMINDER_SECS + 1));
    drop(g);
    drop(a);
    let reopened = Wallet::open(&dir.path().join("a"), NET, opts()).unwrap();
    assert_eq!(reopened.backup_verified(), Some(1_000));

    // A watch-only wallet has no words to check.
    let keys: Vec<WatchKey> = reopened.export_watch_keys();
    let watch = Wallet::create_watch_only(&dir.path().join("w"), NET, &keys, 0).unwrap();
    assert!(!watch.backup_check_due(1_000));
}

#[test]
fn the_wallet_signs_messages_with_its_own_keys_only() {
    // covers: [WAL-11]
    let dir = tempfile::tempdir().unwrap();
    let a = hd(dir.path(), "a", 5);
    let mut g = a.lock().unwrap();
    let mine = g.new_address(KeyChain::Receive).unwrap().to_string();
    let change = g.new_address(KeyChain::Change).unwrap().to_string();
    let proof = g.sign_message(&mine, "hello from a").unwrap().to_base64();
    assert!(verify_message(NET, &mine, "hello from a", &proof).unwrap());
    assert!(!verify_message(NET, &change, "hello from a", &proof).unwrap());
    // Hedged: a second signature differs, and verifies too.
    let again = g.sign_message(&mine, "hello from a").unwrap().to_base64();
    assert_ne!(proof, again);
    assert!(verify_message(NET, &mine, "hello from a", &again).unwrap());
    // A change address is the wallet's too.
    let c = g.sign_message(&change, "x").unwrap().to_base64();
    assert!(verify_message(NET, &change, "x", &c).unwrap());
    // Someone else's address, and another network's, are refused.
    let theirs = Address::from_lock(&other(), NET).unwrap().to_string();
    assert!(matches!(
        g.sign_message(&theirs, "x"),
        Err(WalletError::Invalid(_))
    ));
    let main = Address::from_lock(&other(), Network::Main)
        .unwrap()
        .to_string();
    assert!(g.sign_message(&main, "x").is_err());
    // Locked: no signature.
    g.lock();
    assert!(matches!(
        g.sign_message(&mine, "x"),
        Err(WalletError::Locked)
    ));
    g.unlock(PW, None).unwrap();
    assert!(g.sign_message(&mine, "x").is_ok());
    // A watch-only copy holds no key.
    let keys = g.export_watch_keys();
    drop(g);
    let mut watch = Wallet::create_watch_only(&dir.path().join("w"), NET, &keys, 0).unwrap();
    assert!(matches!(
        watch.sign_message(&mine, "x"),
        Err(WalletError::WatchOnly)
    ));
}

#[test]
fn weak_key_derivation_parameters_are_refused_on_main_and_testnet_unless_allowed() {
    // covers: [WAL-3]
    let dir = tempfile::tempdir().unwrap();
    let m = Mnemonic::from_entropy(&[6; 32]);
    // Main and the public test network (devnet) hold the floor; only regtest is unchecked.
    for net in [Network::Main, Network::Devnet] {
        let path = dir.path().join(net.name());
        // A wallet file written with parameters far below the floor.
        drop(Wallet::create(&path, net, PW, &m, "", 0, opts()).unwrap());
        let mut w = Wallet::open(&path, net, opts()).unwrap();
        assert!(w.enforces_kdf_floor(), "{net}");
        assert!(
            matches!(w.unlock(PW, None), Err(WalletError::WeakKdf(_))),
            "{net}"
        );
        assert!(matches!(
            w.reveal_mnemonic(PW),
            Err(WalletError::WeakKdf(_))
        ));
        assert!(matches!(
            w.change_password(PW, "new password"),
            Err(WalletError::WeakKdf(_))
        ));
        assert!(w.is_locked());
        drop(w);

        // --allow-weak-kdf opens it; changing the password re-encrypts it with the defaults,
        // after which it opens without the flag.
        let allow = WalletOptions {
            kdf: KdfParams::DEFAULT,
            allow_weak_kdf: true,
            ..opts()
        };
        let mut w = Wallet::open(&path, net, allow).unwrap();
        assert!(!w.enforces_kdf_floor());
        w.unlock(PW, None).unwrap();
        w.change_password(PW, "new password").unwrap();
        drop(w);
        let header = std::fs::read(path.join("wallet.ltw")).unwrap();
        assert_eq!(
            ltr_wallet::file::read_params(&header).unwrap(),
            KdfParams::DEFAULT
        );
        let mut w = Wallet::open(&path, net, opts()).unwrap();
        w.unlock("new password", None).unwrap();
    }

    // Regtest is not checked: the same weak file opens there.
    let mut r = Wallet::create(&dir.path().join("regtest"), NET, PW, &m, "", 0, opts()).unwrap();
    assert!(!r.enforces_kdf_floor());
    r.lock();
    r.unlock(PW, None).unwrap();
}

#[test]
fn a_new_password_needs_at_least_ten_characters() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mnemonic::from_entropy(&[7; 32]);
    // The web wallet's floor and words, on every network and for every way a password is set.
    for short in ["", "pw", "123456789", "ninechars"] {
        for net in [Network::Main, Network::Devnet, NET] {
            let err = Wallet::create(&dir.path().join("short"), net, short, &m, "", 0, opts())
                .err()
                .unwrap();
            assert_eq!(
                err.to_string(),
                "Use at least 10 characters.",
                "{short:?} {net}"
            );
        }
        let restored =
            Wallet::create_restored(&dir.path().join("short"), NET, short, &m, "", 0, opts());
        assert!(restored.is_err(), "{short:?}");
    }
    assert!(
        !dir.path().join("short").join("wallet.ltw").exists(),
        "nothing written"
    );
    // Ten characters (counted as characters, not bytes) are enough.
    let mut w =
        Wallet::create(&dir.path().join("ok"), NET, "0123456789", &m, "", 0, opts()).unwrap();
    assert!(matches!(
        w.change_password("0123456789", "too short"),
        Err(WalletError::Invalid(e)) if e == "Use at least 10 characters."
    ));
    w.change_password("0123456789", "éééééééééé").unwrap();
    w.lock();
    w.unlock("éééééééééé", None).unwrap();
    // A multisig cosigner's wallet too.
    let bundle = w.export_multisig_keys(0, 30).unwrap();
    let other = Wallet::create(
        &dir.path().join("o"),
        NET,
        PW,
        &Mnemonic::from_entropy(&[8; 32]),
        "",
        0,
        opts(),
    )
    .unwrap()
    .export_multisig_keys(0, 30)
    .unwrap();
    let err = Wallet::create_multisig(
        &dir.path().join("ms"),
        NET,
        2,
        &[bundle, other],
        Some(("short", &m, "")),
        0,
        opts(),
    )
    .err()
    .unwrap();
    assert_eq!(err.to_string(), "Use at least 10 characters.");
}

#[cfg(unix)]
#[test]
fn wallet_files_are_private_and_wider_modes_are_tightened_on_open() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let set =
        |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wallet");
    let m = Mnemonic::from_entropy(&[5; 32]);
    let w = Wallet::create(&path, NET, PW, &m, "", 0, opts()).unwrap();
    drop(w);
    assert_eq!(mode(&path), 0o700, "the directory");
    assert_eq!(mode(&path.join("wallet.redb")), 0o600, "the database");
    assert_eq!(mode(&path.join("wallet.ltw")), 0o600, "the secrets");
    // A copy restored with wider modes (a backup tool, a hand-made directory) is made private
    // again when the wallet opens.
    set(&path, 0o755);
    set(&path.join("wallet.redb"), 0o644);
    set(&path.join("wallet.ltw"), 0o664);
    let w = Wallet::open(&path, NET, opts()).unwrap();
    assert_eq!(mode(&path), 0o700);
    assert_eq!(mode(&path.join("wallet.redb")), 0o600);
    assert_eq!(mode(&path.join("wallet.ltw")), 0o600);
    drop(w);
    // An existing directory a new wallet is made in is tightened too; so is a database written
    // again in full (an encryption, here).
    let made = dir.path().join("made");
    std::fs::create_dir(&made).unwrap();
    set(&made, 0o777);
    let mut w = Wallet::create(&made, NET, PW, &m, "", 0, opts()).unwrap();
    assert_eq!(mode(&made), 0o700);
    w.encrypt_db(PW).unwrap();
    assert_eq!(mode(&made.join("wallet.redb")), 0o600);
}

/// Parse the CSV the wallet writes (quoted cells with `""` escapes, CRLF lines).
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for line in text.split("\r\n").filter(|l| !l.is_empty()) {
        let mut cells = Vec::new();
        let mut cell = String::new();
        let mut quoted = false;
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match (c, quoted) {
                ('"', true) if chars.peek() == Some(&'"') => {
                    cell.push('"');
                    chars.next();
                }
                ('"', _) => quoted = !quoted,
                (',', false) => cells.push(std::mem::take(&mut cell)),
                _ => cell.push(c),
            }
        }
        cells.push(cell);
        rows.push(cells);
    }
    rows
}

#[test]
fn the_history_as_csv() {
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", 7);
    let b = hd(dir.path(), "b", 8);
    let a_addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    let b_addr = b.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(101, &a_addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let tx = pay(&a, &n, &b_addr, 150_000_000);
    n.generate(1, &other(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    sync_ok(&b, &n);
    // A label that a spreadsheet would run as a formula, with a quote and a comma in it.
    let mut g = b.lock().unwrap();
    g.set_label(&b_addr.to_string(), "=HYPERLINK(\"http://evil\",\"x\")")
        .unwrap();
    let csv = g.transactions_csv();
    drop(g);
    let rows = parse_csv(&csv);
    assert_eq!(rows[0], CSV_COLUMNS);
    assert_eq!(rows.len(), 2);
    let r = &rows[1];
    assert_eq!(r[1], tx.txid().to_string());
    assert_eq!(r[2], "receive");
    assert_eq!(r[3], "1.50000000");
    assert_eq!(r[4], "", "the receiver paid no fee");
    assert_eq!(r[5], "1");
    assert_eq!(
        r[6], "'=HYPERLINK(\"http://evil\",\"x\")",
        "defused with a leading quote"
    );
    assert_eq!(r[7], b_addr.to_string());
    assert!(r[0].ends_with('Z') && r[0].len() == 20, "{}", r[0]);

    let csv = a.lock().unwrap().transactions_csv();
    let rows = parse_csv(&csv);
    let fee = a
        .lock()
        .unwrap()
        .history()
        .into_iter()
        .find(|s| s.txid == tx.txid())
        .unwrap()
        .fee
        .unwrap();
    let send = rows.iter().find(|r| r[1] == tx.txid().to_string()).unwrap();
    assert_eq!(send[2], "send");
    assert_eq!(send[3], "-1.50000000", "the payment, without the fee");
    assert_eq!(send[4], fee.to_string());
    assert_eq!(send[7], b_addr.to_string(), "where it went");
    // 101 coinbases and the payment; mined ones say so.
    assert_eq!(rows.len(), 1 + 101 + 1);
    assert_eq!(rows.iter().filter(|r| r[2] == "mined").count(), 101);
    // Every row has the eight columns, even with commas and quotes inside cells.
    assert!(rows.iter().all(|r| r.len() == 8));
}

#[test]
fn the_rescue_drill_matches_the_draft_and_is_refused_on_main() {
    // covers: [WAL-2]
    let dir = tempfile::tempdir().unwrap();
    let n = node(dir.path());
    let a = hd(dir.path(), "a", 9);
    let addr = a.lock().unwrap().new_address(KeyChain::Receive).unwrap();
    n.generate(101, &addr.lock(), 1_000_000).unwrap();
    sync_ok(&a, &n);
    let mut g = a.lock().unwrap();
    let coin = g.utxos().into_iter().find(|u| u.spendable).unwrap();
    let d = g.rescue_drill(coin.outpoint).unwrap();
    assert_eq!(d.vectors_checked, 5);
    // KeyGen(xi) gives the coin's key.
    let pk = SecretKey::from_seed(&d.xi).public_key();
    let LockKind::P2pqh(program) = coin.output.lock.kind() else {
        panic!("a P2PQH coin")
    };
    assert_eq!(p2pqh_program(&pk).as_bytes(), program);
    // The spend: the coin, back to its address, and the reveal "LTRX" || 0u32 || 0u8 || xi.
    assert_eq!(d.spend.inputs[0].prevout, coin.outpoint);
    assert!(d.spend.inputs[0].witness.items().is_empty(), "unsigned");
    assert_eq!(d.spend.outputs[0].lock, coin.output.lock);
    let reveal = &d.spend.outputs[1];
    assert_eq!(reveal.value, Amount::ZERO);
    assert_eq!(reveal.lock.version, 0, "a data carrier");
    assert_eq!(reveal.lock.program, d.reveal_program);
    assert_eq!(
        reveal.lock.program,
        [b"LTRX".as_slice(), &[0, 0, 0, 0, 0], d.xi.as_slice()].concat()
    );
    // C = TaggedHash("LTR/rescue", xi || outpoint || txid of the spend), recomputed here.
    let tag = sha256(b"LTR/rescue");
    let mut h = Sha256Writer::new();
    h.update(tag.as_bytes());
    h.update(tag.as_bytes());
    h.update(d.xi.as_slice());
    h.update(&coin.outpoint.encode());
    h.update(d.spend.txid().as_bytes());
    assert_eq!(h.finalize().to_bytes(), d.commitment);
    assert_eq!(d.commit_program[..4], *b"LTRR");
    assert_eq!(d.commit_program[4..], d.commitment);
    // Nothing changed in the wallet: the coin is still unspent.
    assert!(g.utxos().iter().any(|u| u.outpoint == coin.outpoint));
    // Locked: no xi; a coin the wallet does not have: refused.
    g.lock();
    assert!(matches!(
        g.rescue_drill(coin.outpoint),
        Err(WalletError::Locked)
    ));
    g.unlock(PW, None).unwrap();
    assert!(g.rescue_drill(OutPoint::new(Txid::ZERO, 0)).is_err());
    drop(g);

    // On main the drill is refused before anything is derived.
    let mut main = Wallet::create(
        &dir.path().join("main"),
        Network::Main,
        PW,
        &Mnemonic::from_entropy(&[9; 32]),
        "",
        0,
        WalletOptions {
            allow_weak_kdf: true,
            ..opts()
        },
    )
    .unwrap();
    let err = main.rescue_drill(coin.outpoint).err().unwrap();
    assert!(err.to_string().contains("refused on main"), "{err}");
}
