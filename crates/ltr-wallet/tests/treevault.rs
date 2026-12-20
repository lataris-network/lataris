//! Vaults on regtest, end to end ([WAL-15], docs/WALLET.md "Vaults"): a node in this process,
//! wallets that fund, wait, spend, renew and claim vaults, a restore from the words alone, the
//! recovery key's side through the sheet, and a watch-only wallet that builds a spend for the
//! owner's wallet to sign. Every spend goes through the node's mempool and into a block.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use ltr_crypto::hash::Hash256;
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{
    Amount, BlockHash, Network, OutputLock, Transaction, TxIn, TxOut, Txid, Witness,
};
use ltr_wallet::file::KdfParams;
use ltr_wallet::pslt::{Destination, OutputRole, Pslt, TreeInput};
use ltr_wallet::treevault::{self, VaultKind, VaultRole, VaultSheet};
use ltr_wallet::{ChainSource, Mnemonic, VaultAction, Wallet, WalletError, WalletOptions, sync};

const PW: &str = "test password";
const NET: Network = Network::Regtest;
const RATE: u64 = 2;

fn opts() -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead: 25,
        allow_weak_kdf: false,
        encrypt_db: false,
    }
}

fn words(b: u8) -> Mnemonic {
    Mnemonic::from_entropy(&[b; 32])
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

struct Chain {
    node: Node,
    /// Pays the blocks it mines, so test wallets see only their own coins.
    miner: OutputLock,
}

impl Chain {
    fn new(dir: &Path) -> Self {
        let node = Node::open(NodeConfig::new(dir.join("node"), NET)).unwrap();
        let miner = OutputLock::p2pqh(&ltr_crypto::SecretKey::from_seed(&[0xEE; 32]).public_key());
        Self { node, miner }
    }
    fn height(&self) -> u32 {
        self.node.state().chain.height()
    }
    fn mine(&self, n: u32) {
        self.node.generate(n, &self.miner, 1_000_000).unwrap();
    }
    fn mine_to(&self, lock: &OutputLock, n: u32) {
        self.node.generate(n, lock, 1_000_000).unwrap();
    }
    fn sync(&self, w: &Mutex<Wallet>) {
        sync(w, &Src(&self.node)).unwrap();
    }
    fn send(&self, w: &Mutex<Wallet>, tx: &Transaction) {
        self.node.submit_tx(tx.clone()).unwrap();
        g(w).record_sent(tx).unwrap();
    }
}

fn g(w: &Mutex<Wallet>) -> MutexGuard<'_, Wallet> {
    w.lock().unwrap()
}

/// A regtest wallet from words `b`, with mature coins, synced.
fn funded(chain: &Chain, dir: &Path, b: u8) -> Mutex<Wallet> {
    let mut w = Wallet::create(
        &dir.join(format!("w{b}")),
        NET,
        PW,
        &words(b),
        "",
        0,
        opts(),
    )
    .unwrap();
    let addr = w.receive_address().unwrap();
    chain.mine_to(&addr.lock(), 2);
    chain.mine(100);
    let w = Mutex::new(w);
    chain.sync(&w);
    w
}

/// An empty regtest wallet from words `b`, synced.
fn empty(chain: &Chain, dir: &Path, b: u8) -> Mutex<Wallet> {
    let w = Wallet::create(
        &dir.join(format!("w{b}")),
        NET,
        PW,
        &words(b),
        "",
        0,
        opts(),
    )
    .unwrap();
    let w = Mutex::new(w);
    chain.sync(&w);
    w
}

/// Fund a new vault from `w` and confirm it; returns its root.
fn make_vault(
    chain: &Chain,
    w: &Mutex<Wallet>,
    kind: VaultKind,
    amount: u64,
    lock: u32,
    recovery: Option<ltr_crypto::PublicKey>,
) -> Hash256 {
    let mut new = g(w)
        .create_tree_vault(kind, Amount::from_units(amount), lock, recovery, RATE)
        .unwrap();
    g(w).save_vault(&new.record).unwrap();
    assert_eq!(
        g(w).sign_pslt(&mut new.pslt).unwrap(),
        new.pslt.tx.inputs.len()
    );
    let tx = new.pslt.finalize().unwrap();
    chain.send(w, &tx);
    chain.mine(1);
    chain.sync(w);
    new.record.root
}

fn spend(
    chain: &Chain,
    w: &Mutex<Wallet>,
    root: &Hash256,
    action: VaultAction,
) -> Result<Txid, WalletError> {
    let mut s = g(w).vault_spend(root, action, None, RATE)?;
    let signed = g(w).sign_pslt(&mut s.pslt)?;
    assert_eq!(signed, s.coins.len(), "every vault input signed");
    let tx = s.pslt.finalize()?;
    chain.send(w, &tx);
    Ok(tx.txid())
}

/// A vault's state, read under one lock of the wallet.
fn state(w: &Mutex<Wallet>, root: &Hash256) -> ltr_wallet::VaultState {
    let wallet = g(w);
    wallet.vault_state(wallet.vault(root).unwrap())
}

fn reason(e: &WalletError) -> &'static str {
    match e {
        WalletError::Reasoned { reason, .. } => reason,
        _ => "",
    }
}

#[test]
fn locked_vault_waits_for_its_height() {
    // covers: [WAL-15] [PT-TIME]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let w = funded(&chain, dir.path(), 1);
    let before = g(&w).balances().total();
    let unlock = chain.height() + 6;
    let root = make_vault(&chain, &w, VaultKind::Locked, 300_000_000, unlock, None);
    {
        let wallet = g(&w);
        let r = wallet.vault(&root).unwrap();
        assert_eq!(
            (r.role, r.kind, r.lock),
            (VaultRole::Owner, VaultKind::Locked, unlock)
        );
        let coins = wallet.vault_coins(Some(&root));
        assert_eq!(coins.len(), 1);
        assert_eq!(coins[0].value, Amount::from_units(300_000_000));
        assert!(coins[0].height.is_some());
        let s = wallet.vault_state(r);
        assert!(!s.owner_can_spend);
        assert_eq!(s.confirmed, Amount::from_units(300_000_000));
        // Not an ordinary coin: no payment spends it and no balance counts it.
        assert!(
            wallet
                .utxos()
                .iter()
                .all(|u| u.outpoint != coins[0].outpoint)
        );
        assert!(wallet.balances().total() < before);
    }
    // Early: the wallet refuses, and so does the chain.
    let e = g(&w)
        .vault_spend(&root, VaultAction::Close, None, RATE)
        .unwrap_err();
    assert_eq!(reason(&e), "vault_locked", "{e}");
    let early = hand_built_close(&chain, &w, &root, unlock);
    let refused = chain.node.submit_tx(early);
    assert!(
        refused.is_err(),
        "the chain took a spend before the unlock height"
    );
    // At the unlock height: the owner spends.
    chain.mine(unlock - chain.height());
    chain.sync(&w);
    assert!(state(&w, &root).owner_can_spend);
    spend(&chain, &w, &root, VaultAction::Close).unwrap();
    chain.mine(1);
    chain.sync(&w);
    let wallet = g(&w);
    assert!(
        wallet.vault_coins(Some(&root)).is_empty(),
        "no coin left in the vault"
    );
    let s = wallet.vault_state(wallet.vault(&root).unwrap());
    assert!(s.ever_funded && s.total == Amount::ZERO);
    // Back in the ordinary balance, less two fees.
    let after = wallet.balances().total();
    assert!(
        before.units() - after.units() < 1_000_000,
        "{before} → {after}"
    );
    // Both vault transactions also moved the wallet's ordinary coins (the funding spent them, the
    // close paid a receive address of the wallet): both stay in the history.
    let txids = wallet.vault_transactions(&root);
    assert_eq!(txids.len(), 2);
    let history: Vec<Txid> = wallet.history().iter().map(|s| s.txid).collect();
    for t in &txids {
        assert!(history.contains(t), "{t} is not in the history");
    }
}

/// The owner's close of a locked vault, signed by hand with `lock_time = unlock`, bypassing the
/// wallet's own check: what the chain says about a spend before the unlock height.
fn hand_built_close(chain: &Chain, w: &Mutex<Wallet>, root: &Hash256, unlock: u32) -> Transaction {
    let wallet = g(w);
    let r = wallet.vault(root).unwrap().clone();
    let coin = wallet.vault_coins(Some(root))[0].clone();
    let seed = words(1).to_seed("");
    let key = treevault::owner_key(&seed, NET, r.index);
    let to = OutputLock::p2pqh(&key.public_key());
    let tx = Transaction {
        version: 2,
        inputs: vec![TxIn {
            prevout: coin.outpoint,
            sequence: 0xFFFF_FFFE,
            witness: Witness(Vec::new()),
        }],
        outputs: vec![TxOut {
            value: Amount::from_units(coin.value.units() - 100_000),
            lock: to,
        }],
        lock_time: u64::from(unlock),
    };
    let mut p = Pslt::new(
        ltr_wallet::genesis_hash(NET),
        tx,
        vec![TxOut {
            value: coin.value,
            lock: treevault::lock_of(root),
        }],
        vec![None],
        vec![OutputRole::Payment],
    )
    .unwrap();
    p.set_tree_input(
        0,
        TreeInput {
            leaf: r.owner_leaf.clone().unwrap(),
            path: Vec::new(),
        },
    )
    .unwrap();
    let rules = ltr_consensus::params(NET).witness_rules(chain.height() + 1);
    p.sign_tree_input(0, &key, rules).unwrap();
    p.finalize().unwrap()
}

/// The owner (words 1) makes a recovery vault for the recovery key of wallet `heir` (words 2)
/// with `delay`; the heir imports the sheet.
fn recovery_setup(
    chain: &Chain,
    dir: &Path,
    delay: u32,
) -> (Mutex<Wallet>, Mutex<Wallet>, Hash256) {
    let owner = funded(chain, dir, 1);
    let heir = empty(chain, dir, 2);
    let (text, index, pk) = g(&heir).vault_recovery_key(false).unwrap();
    assert_eq!(index, 0);
    let (_, key) = treevault::decode_recovery_key(&text, NET).unwrap();
    assert_eq!(key, pk);
    let root = make_vault(
        chain,
        &owner,
        VaultKind::Recovery,
        200_000_000,
        delay,
        Some(key),
    );
    let sheet = g(&owner).vault_sheet(&root).unwrap();
    // Through the file's text, as the heir receives it.
    let text = serde_json::to_string_pretty(&sheet.to_json()).unwrap();
    let sheet = VaultSheet::from_json(&serde_json::from_str(&text).unwrap(), NET).unwrap();
    let (record, rescan) = g(&heir).import_vault_sheet(&sheet).unwrap();
    assert_eq!(record.role, VaultRole::Recovery);
    assert_eq!(record.root, root);
    assert!(
        rescan.is_some(),
        "the vault's coin is in a block the heir had scanned"
    );
    chain.sync(&heir);
    (owner, heir, root)
}

#[test]
fn recovery_key_claims_only_after_the_delay() {
    // covers: [WAL-15] [PT-TIME] [TX-9]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let delay = 8;
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), delay);
    let coin = g(&heir).vault_coins(Some(&root));
    assert_eq!(coin.len(), 1, "the heir found the coin from the sheet");
    let confirmed = coin[0].height.unwrap();
    {
        let wallet = g(&heir);
        let s = wallet.vault_state(wallet.vault(&root).unwrap());
        assert_eq!(s.claimable_now, Amount::ZERO);
        assert_eq!(s.claimable_from, Some(confirmed + delay - 1));
    }
    // Early: refused by the wallet; a claim signed anyway is refused by the chain.
    let e = g(&heir)
        .vault_spend(&root, VaultAction::Claim, None, RATE)
        .unwrap_err();
    assert_eq!(reason(&e), "vault_not_claimable_yet", "{e}");
    // The owner's close, shown to the heir's wallet: not its input, and it signs nothing.
    let mut close = g(&owner)
        .vault_spend(&root, VaultAction::Close, None, RATE)
        .unwrap()
        .pslt;
    assert_eq!(g(&heir).review_pslt(&close).own_inputs, vec![false]);
    assert_eq!(g(&heir).sign_pslt(&mut close).unwrap(), 0);
    // The owner's wallet cannot claim, the heir's cannot close.
    assert_eq!(
        reason(
            &g(&owner)
                .vault_spend(&root, VaultAction::Claim, None, RATE)
                .unwrap_err()
        ),
        "vault_not_recovery"
    );
    assert_eq!(
        reason(
            &g(&heir)
                .vault_spend(&root, VaultAction::Close, None, RATE)
                .unwrap_err()
        ),
        "vault_not_owner"
    );
    chain.mine(confirmed + delay - 2 - chain.height());
    chain.sync(&heir);
    let early = forced_claim(&chain, &heir, &root);
    let refused = chain.node.submit_tx(early);
    assert!(refused.is_err(), "the chain took a claim before the delay");
    // One more block: the claim goes through.
    chain.mine(1);
    chain.sync(&heir);
    let heir_before = g(&heir).balances().total();
    // The heir's claim, reviewed by the heir's wallet: its input, paid to itself, only the fee leaves.
    let plan = g(&heir)
        .vault_spend(&root, VaultAction::Claim, None, RATE)
        .unwrap();
    let review = g(&heir).review_pslt(&plan.pslt);
    assert_eq!(review.own_inputs, vec![true]);
    assert_eq!(review.leaves_wallet, plan.fee);
    spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
    chain.mine(1);
    chain.sync(&heir);
    chain.sync(&owner);
    assert!(g(&heir).balances().total().units() > heir_before.units() + 199_000_000);
    // The owner's wallet sees the coin gone.
    assert!(
        g(&owner).vault_coins(Some(&root)).is_empty(),
        "no coin left in the vault"
    );
    assert!(
        g(&heir).vault_coins(Some(&root)).is_empty(),
        "no coin left in the vault"
    );
}

/// The heir's claim built and signed one block early by hand (the wallet's check skipped).
fn forced_claim(chain: &Chain, heir: &Mutex<Wallet>, root: &Hash256) -> Transaction {
    let wallet = g(heir);
    let r = wallet.vault(root).unwrap().clone();
    let coin = wallet.vault_coins(Some(root))[0].clone();
    let key = treevault::recovery_key(&words(2).to_seed(""), NET, r.index);
    let tx = Transaction {
        version: 2,
        inputs: vec![TxIn {
            prevout: coin.outpoint,
            sequence: r.lock,
            witness: Witness(Vec::new()),
        }],
        outputs: vec![TxOut {
            value: Amount::from_units(coin.value.units() - 100_000),
            lock: OutputLock::p2pqh(&key.public_key()),
        }],
        lock_time: 0,
    };
    let mut p = Pslt::new(
        ltr_wallet::genesis_hash(NET),
        tx,
        vec![TxOut {
            value: coin.value,
            lock: treevault::lock_of(root),
        }],
        vec![None],
        vec![OutputRole::Payment],
    )
    .unwrap();
    p.set_tree_input(
        0,
        TreeInput {
            leaf: r.recovery_leaf.clone().unwrap(),
            path: r.recovery_path().unwrap(),
        },
    )
    .unwrap();
    let rules = ltr_consensus::params(NET).witness_rules(chain.height() + 1);
    p.sign_tree_input(0, &key, rules).unwrap();
    p.finalize().unwrap()
}

#[test]
fn owner_renewal_restarts_the_wait_and_closing_leaves_nothing() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let delay = 5;
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), delay);
    // The owner spends at any time: a renewal pays the vault again, the heir's wait restarts.
    chain.mine(delay);
    chain.sync(&owner);
    chain.sync(&heir);
    let s = state(&heir, &root);
    assert!(s.claimable_now > Amount::ZERO, "the first coin had waited");
    // A renewal pays the wallet's own vault: only the fee leaves the wallet.
    let plan = g(&owner)
        .vault_spend(&root, VaultAction::Renew, None, RATE)
        .unwrap();
    let review = g(&owner).review_pslt(&plan.pslt);
    assert_eq!(review.own_inputs, vec![true]);
    assert_eq!(review.destinations, vec![Destination::OwnVault]);
    assert_eq!(review.leaves_wallet, plan.fee);
    spend(&chain, &owner, &root, VaultAction::Renew).unwrap();
    chain.mine(1);
    chain.sync(&owner);
    chain.sync(&heir);
    // Nothing of either wallet's ordinary coins moved: no empty entry in either history.
    for w in [&owner, &heir] {
        assert!(
            g(w).history()
                .iter()
                .all(|s| s.coinbase || s.sent > Amount::ZERO || s.received > Amount::ZERO),
            "an entry with nothing sent or received"
        );
    }
    let coins = g(&heir).vault_coins(Some(&root));
    assert_eq!(coins.len(), 1, "one new coin in the same vault");
    let renewed_at = coins[0].height.unwrap();
    assert!(coins[0].value < Amount::from_units(200_000_000));
    let e = g(&heir)
        .vault_spend(&root, VaultAction::Claim, None, RATE)
        .unwrap_err();
    assert_eq!(reason(&e), "vault_not_claimable_yet");
    assert_eq!(
        state(&heir, &root).claimable_from,
        Some(renewed_at + delay - 1)
    );
    // Nothing else changed: the terms, the role, the address.
    let r = g(&owner).vault(&root).unwrap().clone();
    assert_eq!(
        (r.kind, r.lock, r.role),
        (VaultKind::Recovery, delay, VaultRole::Owner)
    );
    // The owner closes: nothing is left for the recovery key.
    spend(&chain, &owner, &root, VaultAction::Close).unwrap();
    chain.mine(delay + 1);
    chain.sync(&owner);
    chain.sync(&heir);
    assert!(
        g(&heir).vault_coins(Some(&root)).is_empty(),
        "no coin left in the vault"
    );
    assert_eq!(
        reason(
            &g(&heir)
                .vault_spend(&root, VaultAction::Claim, None, RATE)
                .unwrap_err()
        ),
        "vault_empty"
    );
}

#[test]
fn restore_from_the_words_finds_both_kinds() {
    // covers: [WAL-15] [WAL-8]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let w = funded(&chain, dir.path(), 1);
    let heir = empty(&chain, dir.path(), 2);
    let (_, _, heir_key) = g(&heir).vault_recovery_key(false).unwrap();
    let locked = make_vault(
        &chain,
        &w,
        VaultKind::Locked,
        100_000_000,
        chain.height() + 4,
        None,
    );
    let recovery = make_vault(
        &chain,
        &w,
        VaultKind::Recovery,
        150_000_000,
        30,
        Some(heir_key),
    );
    let original_sheet = g(&w).vault_sheet(&recovery).unwrap();
    // A new wallet from the same words, in another directory: no database, only the words.
    let restored = Wallet::create_restored(
        &dir.path().join("restored"),
        NET,
        PW,
        &words(1),
        "",
        0,
        opts(),
    )
    .unwrap();
    let restored = Mutex::new(restored);
    chain.sync(&restored);
    {
        let r = g(&restored);
        let found: Vec<_> = r
            .vaults()
            .iter()
            .map(|v| (v.root, v.kind, v.role))
            .collect();
        assert!(
            found.contains(&(locked, VaultKind::Locked, VaultRole::Owner)),
            "{found:?}"
        );
        assert!(
            found.contains(&(recovery, VaultKind::Recovery, VaultRole::Owner)),
            "{found:?}"
        );
        assert_eq!(r.vault_coins(Some(&locked)).len(), 1);
        assert_eq!(r.vault_coins(Some(&recovery)).len(), 1);
        assert_eq!(r.vault(&recovery).unwrap().lock, 30);
    }
    // The recovery vault's sheet needs the recovery key's leaf, which the words do not hold.
    assert_eq!(
        reason(&g(&restored).vault_sheet(&recovery).unwrap_err()),
        "vault_sheet_unavailable"
    );
    // The locked vault's sheet is complete, and the owner spends both from the words alone.
    g(&restored).vault_sheet(&locked).unwrap();
    chain.mine(4);
    chain.sync(&restored);
    spend(&chain, &restored, &locked, VaultAction::Close).unwrap();
    spend(&chain, &restored, &recovery, VaultAction::Close).unwrap();
    chain.mine(1);
    chain.sync(&restored);
    assert!(
        g(&restored).vault_coins(None).is_empty(),
        "no coin left in the vault"
    );
    // A new vault of the restored wallet takes the next index: no owner key is used twice.
    let next = g(&restored)
        .create_tree_vault(
            VaultKind::Locked,
            Amount::from_units(10_000_000),
            chain.height() + 2,
            None,
            RATE,
        )
        .unwrap();
    assert_eq!(next.record.index, 2);
    // Importing the printed sheet completes the restored record.
    let (r, rescan) = g(&restored).import_vault_sheet(&original_sheet).unwrap();
    assert_eq!((r.role, rescan), (VaultRole::Owner, None));
    g(&restored).vault_sheet(&recovery).unwrap();
}

#[test]
fn a_watch_only_wallet_follows_a_vault_and_the_owner_signs_its_spend() {
    // covers: [WAL-15] [WAL-4] [WAL-6]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let w = funded(&chain, dir.path(), 1);
    let root = make_vault(
        &chain,
        &w,
        VaultKind::Locked,
        120_000_000,
        chain.height() + 3,
        None,
    );
    let keys = g(&w).export_watch_keys();
    let watch = Wallet::create_watch_only(&dir.path().join("watch"), NET, &keys, 0).unwrap();
    let watch = Mutex::new(watch);
    chain.sync(&watch);
    let sheet = g(&w).vault_sheet(&root).unwrap();
    let (r, _) = g(&watch).import_vault_sheet(&sheet).unwrap();
    assert_eq!(r.role, VaultRole::Watch);
    chain.sync(&watch);
    assert_eq!(g(&watch).vault_coins(Some(&root)).len(), 1);
    chain.mine(3);
    chain.sync(&watch);
    chain.sync(&w);
    // The watch-only wallet builds the spend; it cannot sign it.
    let mut s = g(&watch)
        .vault_spend(&root, VaultAction::Close, None, RATE)
        .unwrap();
    assert!(matches!(
        g(&watch).sign_pslt(&mut s.pslt),
        Err(WalletError::WatchOnly)
    ));
    // Its own review: the watched vault's coin is counted as the wallet's, paid back to the
    // wallet's receive address, so only the fee leaves.
    let review = g(&watch).review_pslt(&s.pslt);
    assert!(!review.verified);
    assert_eq!(review.own_inputs, vec![true]);
    assert_eq!(review.destinations, vec![Destination::OwnReceive]);
    assert_eq!(review.leaves_wallet, s.fee);
    // The PSLT travels to the owner's wallet, which signs the vault input. Its review counts the
    // vault's coin as the wallet's own; paid back to the wallet, only the fee leaves it.
    let mut pslt = Pslt::from_base64(&s.pslt.to_base64()).unwrap();
    let review = g(&w).review_pslt(&pslt);
    assert!(review.verified);
    assert_eq!(review.own_inputs, vec![true]);
    assert_eq!(review.leaves_wallet, s.fee);
    // The same close paying someone else: the whole vault leaves the wallet, and the review says so.
    let stranger = empty(&chain, dir.path(), 3);
    let elsewhere = g(&stranger).receive_address().unwrap();
    let away = g(&watch)
        .vault_spend(&root, VaultAction::Close, Some(elsewhere), RATE)
        .unwrap();
    let away = Pslt::from_base64(&away.pslt.to_base64()).unwrap();
    let review = g(&w).review_pslt(&away);
    assert_eq!(review.own_inputs, vec![true]);
    assert_eq!(review.leaves_wallet, Amount::from_units(120_000_000));
    assert_eq!(
        review.sent_away.checked_add(away.fee().unwrap()),
        Some(Amount::from_units(120_000_000))
    );
    // The watch-only wallet's own judgement, from what it keeps, agrees.
    assert_eq!(
        g(&watch).review_pslt(&away).leaves_wallet,
        Amount::from_units(120_000_000)
    );
    assert_eq!(g(&w).sign_pslt(&mut pslt).unwrap(), 1);
    let tx = pslt.finalize().unwrap();
    chain.send(&w, &tx);
    chain.mine(1);
    chain.sync(&watch);
    assert!(
        g(&watch).vault_coins(Some(&root)).is_empty(),
        "no coin left in the vault"
    );
}

#[test]
fn a_watch_only_wallet_counts_a_payment_to_a_watched_vault_as_leaving() {
    // covers: [WAL-15] [WAL-4]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let w = funded(&chain, dir.path(), 1);
    let stranger = funded(&chain, dir.path(), 3);
    chain.sync(&w);
    let root = make_vault(
        &chain,
        &stranger,
        VaultKind::Locked,
        50_000_000,
        chain.height() + 50,
        None,
    );
    let keys = g(&w).export_watch_keys();
    let watch = Wallet::create_watch_only(&dir.path().join("watch"), NET, &keys, 0).unwrap();
    let watch = Mutex::new(watch);
    chain.sync(&watch);
    // A watch-only wallet takes any sheet (it holds no key to check one against): here a stranger's.
    let sheet = g(&stranger).vault_sheet(&root).unwrap();
    let (r, _) = g(&watch).import_vault_sheet(&sheet).unwrap();
    assert_eq!(r.role, VaultRole::Watch);
    chain.sync(&watch);
    // A payment to that vault leaves the wallet, in the watch-only review as in the signer's.
    let to = treevault::address_of(&root, NET).unwrap();
    let amount = Amount::from_units(70_000_000);
    let p = g(&watch).create_pslt(&[(to, amount)], RATE).unwrap();
    let vout =
        p.tx.outputs
            .iter()
            .position(|o| o.lock == to.lock())
            .unwrap();
    for (who, wallet) in [("watch-only", &watch), ("signer", &w)] {
        let review = g(wallet).review_pslt(&p);
        assert_eq!(review.destinations[vout], Destination::External, "{who}");
        assert_eq!(review.sent_away, amount, "{who}");
        assert_eq!(
            review.leaves_wallet.checked_sub(p.fee().unwrap()),
            Some(amount),
            "{who}"
        );
    }
}

#[test]
fn change_moved_into_the_wallets_own_vault_is_refused_as_false_change() {
    // covers: [WAL-15] [WAL-4]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 20);
    let to = g(&heir).receive_address().unwrap();
    let honest = g(&owner)
        .create_pslt(&[(to, Amount::from_units(10_000_000))], RATE)
        .unwrap();
    let change = honest
        .roles
        .iter()
        .position(|r| *r == OutputRole::Change)
        .unwrap();
    assert_eq!(
        g(&owner).review_pslt(&honest).false_change,
        Vec::<usize>::new()
    );
    // Altered: the change pays the owner's own recovery vault, where the recovery key's holder
    // can claim it after the delay. Labelled change, it is refused.
    let mut altered = honest.clone();
    altered.tx.outputs[change].lock = treevault::lock_of(&root);
    let review = g(&owner).review_pslt(&altered);
    assert_eq!(review.destinations[change], Destination::OwnVault);
    assert_eq!(review.false_change, vec![change]);
    let e = g(&owner).sign_pslt(&mut altered).unwrap_err();
    assert!(e.to_string().contains("labelled change"), "{e}");
    assert!((0..altered.tx.inputs.len()).all(|i| !altered.is_signed(i)));
    // Change moved to a receive address of the wallet is not its change either.
    let mut altered = honest.clone();
    altered.tx.outputs[change].lock = g(&owner).receive_address().unwrap().lock();
    let review = g(&owner).review_pslt(&altered);
    assert_eq!(review.destinations[change], Destination::OwnReceive);
    assert_eq!(review.false_change, vec![change]);
    // The honest payment signs.
    let mut honest = honest;
    assert_eq!(
        g(&owner).sign_pslt(&mut honest).unwrap(),
        honest.tx.inputs.len()
    );
    // A renewal pays the same vault as a payment, not as change: it reviews clean and signs.
    let mut renew = g(&owner)
        .vault_spend(&root, VaultAction::Renew, None, RATE)
        .unwrap();
    let review = g(&owner).review_pslt(&renew.pslt);
    assert_eq!(review.destinations, vec![Destination::OwnVault]);
    assert_eq!(review.false_change, Vec::<usize>::new());
    assert_eq!(g(&owner).sign_pslt(&mut renew.pslt).unwrap(), 1);
}

/// `pslt` with input 0's branch replaced by the same leaf on a path that does not give the root of
/// the coin it spends.
fn with_a_wrong_path(pslt: &Pslt, root: &Hash256) -> Pslt {
    let mut forged = pslt.clone();
    let leaf = forged.tree_inputs[0].clone().unwrap().leaf;
    let tree = TreeInput {
        leaf,
        path: vec![Hash256::from_bytes([7; 32])],
    };
    assert_ne!(tree.root(), Some(*root));
    // Set directly: Pslt::set_tree_input and decoding refuse it, a caller in this process may not.
    forged.tree_inputs[0] = Some(tree);
    forged
}

#[test]
fn a_vault_input_counts_only_when_its_branch_rebuilds_the_spent_coins_root() {
    // covers: [WAL-15] [WAL-4]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, _heir, root) = recovery_setup(&chain, dir.path(), 20);
    let honest = g(&owner)
        .vault_spend(&root, VaultAction::Close, None, RATE)
        .unwrap()
        .pslt;
    assert_eq!(g(&owner).review_pslt(&honest).own_inputs, vec![true]);
    // The owner's own leaf, on a path to another root: not the wallet's input, and not signed.
    let mut forged = with_a_wrong_path(&honest, &root);
    assert_eq!(g(&owner).review_pslt(&forged).own_inputs, vec![false]);
    assert_eq!(g(&owner).sign_pslt(&mut forged).unwrap(), 0);
    assert!(!forged.is_signed(0));
    // Locked, judged by the records alone: the same.
    g(&owner).lock();
    assert_eq!(g(&owner).review_pslt(&forged).own_inputs, vec![false]);
    assert_eq!(g(&owner).review_pslt(&honest).own_inputs, vec![true]);
}

#[test]
fn a_vault_found_while_locked_counts_as_its_input_only_once_its_owner_leaf_is_known() {
    // covers: [WAL-15] [WAL-4]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, _heir, root) = recovery_setup(&chain, dir.path(), 20);
    let honest = g(&owner)
        .vault_spend(&root, VaultAction::Close, None, RATE)
        .unwrap()
        .pslt;
    // The same words restored and scanned while locked: the vault is found from its memo, with no
    // owner leaf (nor its hash) until the next unlock.
    let restored =
        Wallet::create_restored(&dir.path().join("r"), NET, PW, &words(1), "", 0, opts()).unwrap();
    let restored = Mutex::new(restored);
    g(&restored).lock();
    chain.sync(&restored);
    {
        let r = g(&restored);
        let v = r.vault(&root).unwrap();
        assert_eq!(v.role, VaultRole::Owner);
        assert!(v.owner_leaf_hash.is_none());
    }
    // Nothing yet says which branch is the owner's: the input is not counted as the wallet's.
    assert_eq!(g(&restored).review_pslt(&honest).own_inputs, vec![false]);
    g(&restored).unlock(PW, None).unwrap();
    assert!(g(&restored).vault(&root).unwrap().owner_leaf_hash.is_some());
    // Unlocked: the owner's leaf on a path to another root is still not signed; the honest spend is.
    let mut forged = with_a_wrong_path(&honest, &root);
    assert_eq!(g(&restored).review_pslt(&forged).own_inputs, vec![false]);
    assert_eq!(g(&restored).sign_pslt(&mut forged).unwrap(), 0);
    assert!(!forged.is_signed(0));
    let mut honest = honest;
    assert_eq!(g(&restored).review_pslt(&honest).own_inputs, vec![true]);
    assert_eq!(g(&restored).sign_pslt(&mut honest).unwrap(), 1);
}

#[test]
fn a_sheet_without_this_wallets_keys_is_refused_and_a_vault_found_while_locked_is_completed() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let w = funded(&chain, dir.path(), 1);
    let stranger = empty(&chain, dir.path(), 3);
    let heir = empty(&chain, dir.path(), 2);
    let (_, _, heir_key) = g(&heir).vault_recovery_key(false).unwrap();
    let root = make_vault(
        &chain,
        &w,
        VaultKind::Recovery,
        50_000_000,
        10,
        Some(heir_key),
    );
    let sheet = g(&w).vault_sheet(&root).unwrap();
    assert_eq!(
        reason(&g(&stranger).import_vault_sheet(&sheet).unwrap_err()),
        "vault_sheet_not_ours"
    );
    // A restore whose scan runs locked still finds the vault (the memo key is kept); the owner
    // leaf is derived at the next unlock.
    let restored =
        Wallet::create_restored(&dir.path().join("r"), NET, PW, &words(1), "", 0, opts()).unwrap();
    let restored = Mutex::new(restored);
    g(&restored).lock();
    chain.sync(&restored);
    {
        let r = g(&restored);
        let v = r.vault(&root).expect("found while locked");
        assert!(v.owner_leaf.is_none());
        assert_eq!(r.vault_coins(Some(&root)).len(), 1);
    }
    g(&restored).unlock(PW, None).unwrap();
    assert!(g(&restored).vault(&root).unwrap().owner_leaf.is_some());
    spend(&chain, &restored, &root, VaultAction::Close).unwrap();
}

#[test]
fn a_vault_with_many_small_coins_is_spent_in_batches() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, _heir, root) = recovery_setup(&chain, dir.path(), 500);
    // Anyone can pay the vault: 100 small coins, and 3 worth less than their own input's fee at
    // the rate used below.
    let to = treevault::address_of(&root, NET).unwrap();
    let mut payments: Vec<_> = (0..100).map(|_| (to, Amount::from_units(20_000))).collect();
    payments.extend((0..3).map(|_| (to, Amount::from_units(6_000))));
    let mut p = g(&owner).create_pslt(&payments, RATE).unwrap();
    g(&owner).sign_pslt(&mut p).unwrap();
    let tx = p.finalize().unwrap();
    chain.send(&owner, &tx);
    chain.mine(1);
    chain.sync(&owner);
    assert_eq!(state(&owner, &root).coins, 104);
    let rate = 8;
    // The renewal takes as many coins as one standard transaction holds, largest first, and
    // says how many wait for the next one.
    let first = g(&owner)
        .vault_spend(&root, VaultAction::Renew, None, rate)
        .unwrap();
    assert!(first.pslt.signed_weight() <= 400_000);
    assert_eq!(
        first.uneconomic, 3,
        "the coins worth less than their fee stay"
    );
    assert!(
        first.left > 0,
        "{} coins taken, weight {}",
        first.coins.len(),
        first.pslt.signed_weight()
    );
    assert_eq!(first.coins.len() + first.left + first.uneconomic, 104);
    assert_eq!(first.coins[0].value, Amount::from_units(200_000_000));
    let mut s = first;
    assert_eq!(g(&owner).sign_pslt(&mut s.pslt).unwrap(), s.coins.len());
    chain.send(&owner, &s.pslt.finalize().unwrap());
    chain.mine(1);
    chain.sync(&owner);
    // Again: the rest, with the renewed coin.
    let mut second = g(&owner)
        .vault_spend(&root, VaultAction::Renew, None, rate)
        .unwrap();
    assert_eq!((second.left, second.uneconomic), (0, 3));
    g(&owner).sign_pslt(&mut second.pslt).unwrap();
    chain.send(&owner, &second.pslt.finalize().unwrap());
    chain.mine(1);
    chain.sync(&owner);
    // At a lower rate the small coins are worth their fee: the close takes everything.
    let close = spend(&chain, &owner, &root, VaultAction::Close);
    assert!(close.is_ok(), "{close:?}");
    chain.mine(1);
    chain.sync(&owner);
    assert_eq!(state(&owner, &root).coins, 0);
}

#[test]
fn a_vault_too_small_to_spend_is_refused_and_the_smallest_is_spent() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let w = funded(&chain, dir.path(), 1);
    let heir = empty(&chain, dir.path(), 2);
    let (_, _, heir_key) = g(&heir).vault_recovery_key(false).unwrap();
    let unlock = chain.height() + 3;
    // At the policy-tree dust limit a vault could never pay its own spend.
    for (kind, lock, key) in [
        (VaultKind::Locked, unlock, None),
        (VaultKind::Recovery, 10, Some(heir_key.clone())),
    ] {
        let e = g(&w)
            .plan_tree_vault(kind, Amount::from_units(6_000), lock, key.as_ref(), RATE)
            .unwrap_err();
        assert_eq!(reason(&e), "vault_amount_too_small", "{e}");
        let e = g(&w)
            .create_tree_vault(kind, Amount::from_units(6_000), lock, key.clone(), RATE)
            .unwrap_err();
        assert_eq!(reason(&e), "vault_amount_too_small", "{e}");
        let min = g(&w).min_vault_amount(kind, lock, RATE);
        assert!(min.units() > 6_000);
        let below = Amount::from_units(min.units() - 1);
        assert_eq!(
            reason(
                &g(&w)
                    .plan_tree_vault(kind, below, lock, key.as_ref(), RATE)
                    .unwrap_err()
            ),
            "vault_amount_too_small"
        );
    }
    // The smallest locked vault is made and spent at its height.
    let min = g(&w).min_vault_amount(VaultKind::Locked, unlock, RATE);
    let root = make_vault(&chain, &w, VaultKind::Locked, min.units(), unlock, None);
    chain.mine(unlock - chain.height());
    chain.sync(&w);
    spend(&chain, &w, &root, VaultAction::Close).unwrap();
    // The smallest recovery vault is claimed by the recovery key after its delay.
    let min = g(&w).min_vault_amount(VaultKind::Recovery, 2, RATE);
    let root = make_vault(
        &chain,
        &w,
        VaultKind::Recovery,
        min.units(),
        2,
        Some(heir_key),
    );
    let sheet = g(&w).vault_sheet(&root).unwrap();
    g(&heir).import_vault_sheet(&sheet).unwrap();
    chain.mine(1);
    chain.sync(&heir);
    spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
}

#[test]
fn vaults_are_refused_on_main_by_the_one_switch() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let mut w = Wallet::create(
        &dir.path().join("w"),
        Network::Main,
        PW,
        &words(1),
        "",
        0,
        WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            lookahead: 25,
            allow_weak_kdf: true,
            encrypt_db: false,
        },
    )
    .unwrap();
    let e = w.check_vaults();
    assert_eq!(e.is_ok(), treevault::VAULTS_ON_MAIN);
    if !treevault::VAULTS_ON_MAIN {
        let e = w
            .create_tree_vault(
                VaultKind::Locked,
                Amount::from_units(10_000_000),
                10,
                None,
                RATE,
            )
            .unwrap_err();
        assert_eq!(reason(&e), "vaults_unavailable");
        assert_eq!(
            reason(&w.vault_recovery_key(false).unwrap_err()),
            "vaults_unavailable"
        );
    }
}
