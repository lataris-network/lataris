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

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use ltr_crypto::hash::Hash256;
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{
    Amount, BlockHash, Network, OutPoint, OutputLock, Transaction, TxIn, TxOut, Txid, Witness,
};
use ltr_wallet::derive::KeyChain;
use ltr_wallet::file::KdfParams;
use ltr_wallet::multisig::multisig_keys;
use ltr_wallet::pslt::{Destination, OutputRole, Pslt, TreeInput};
use ltr_wallet::treevault::{self, VaultKind, VaultRole, VaultSheet};
use ltr_wallet::{
    ChainSource, Evicted, Mnemonic, Unconfirmed, VaultAction, VaultSpend, VaultSpendOptions,
    Wallet, WalletError, WalletOptions, sync,
};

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
        WalletError::FeeCap(_) => "fee_too_high",
        _ => "",
    }
}

fn options(replace: bool) -> VaultSpendOptions {
    VaultSpendOptions {
        replace,
        ..VaultSpendOptions::default()
    }
}

/// The options of a spend that takes the place of what waits, with what the node says of it.
fn replacing(chain: &Chain, w: &Mutex<Wallet>, root: &Hash256) -> VaultSpendOptions {
    let state = chain.node.state();
    let evicted = waiting(w, root)
        .into_iter()
        .map(|t| {
            let all = state.mempool.descendants_of(t).into_iter().chain([t]);
            let evicted: Evicted = all
                .map(|t| {
                    let e = state.mempool.get(&t).unwrap();
                    let (fee, vsize) = (e.fee.units(), e.vsize);
                    (t, Unconfirmed { fee, vsize })
                })
                .collect();
            (t, evicted)
        })
        .collect();
    VaultSpendOptions {
        evicted,
        ..options(true)
    }
}

/// The spends of the vault that `w` may replace.
fn waiting(w: &Mutex<Wallet>, root: &Hash256) -> Vec<Txid> {
    let w = g(w);
    w.vault_waiting_spends(w.vault(root).unwrap())
}

/// Sign and send a spend, whatever its fee.
fn send_spend(chain: &Chain, w: &Mutex<Wallet>, mut s: VaultSpend) -> Transaction {
    g(w).sign_pslt_with(&mut s.pslt, true).unwrap();
    let tx = s.pslt.finalize().unwrap();
    chain.send(w, &tx);
    tx
}

/// Both wallets at the chain's tip, with the delay of [`recovery_setup`]'s vault over.
fn claim_opens(chain: &Chain, owner: &Mutex<Wallet>, heir: &Mutex<Wallet>, delay: u32) {
    chain.mine(delay);
    chain.sync(owner);
    chain.sync(heir);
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
    assert!(s.funded && s.total == Amount::ZERO);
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
fn a_replacement_pays_for_and_names_the_waiting_spends_it_conflicts_with() {
    // covers: [WAL-15] [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, _heir, root) = recovery_setup(&chain, dir.path(), 500);
    let to = treevault::address_of(&root, NET).unwrap();
    let payments: Vec<_> = (0..100).map(|_| (to, Amount::from_units(20_000))).collect();
    let mut p = g(&owner).create_pslt(&payments, RATE).unwrap();
    g(&owner).sign_pslt(&mut p).unwrap();
    chain.send(&owner, &p.finalize().unwrap());
    chain.mine(1);
    chain.sync(&owner);
    // Two renewals wait: the coins did not fit in one.
    let send = |rate: u64, replace: bool| {
        let mut w = g(&owner);
        let mut s = w
            .vault_spend_with(&root, VaultAction::Renew, None, rate, &options(replace))
            .unwrap();
        w.sign_pslt(&mut s.pslt).unwrap();
        drop(w);
        let tx = s.pslt.finalize().unwrap();
        chain.send(&owner, &tx);
        (s, tx)
    };
    let waiting = || {
        let w = g(&owner);
        w.vault_waiting_spends(w.vault(&root).unwrap())
    };
    let (_, first) = send(RATE, false);
    let (_, second) = send(RATE, false);
    assert_eq!(waiting().len(), 2);
    // The replacement holds one transaction's worth of coins as well. The node takes it, so its fee
    // covers every spend it conflicts with; those are the ones it names, and any other still waits.
    let (s, tx) = send(RATE, true);
    let spends = |t: &Transaction| {
        t.inputs
            .iter()
            .any(|i| tx.inputs.iter().any(|j| j.prevout == i.prevout))
    };
    let (replaced, stay): (Vec<&Transaction>, Vec<&Transaction>) =
        [&first, &second].into_iter().partition(|t| spends(t));
    assert!(replaced.iter().any(|t| t.txid() == first.txid()));
    let mut names: Vec<Txid> = replaced.iter().map(|t| t.txid()).collect();
    names.sort_unstable();
    assert_eq!(s.replaces, names);
    assert!(s.fee_rate > RATE);
    let mut left: Vec<Txid> = stay.iter().map(|t| t.txid()).collect();
    left.push(tx.txid());
    left.sort_unstable();
    assert_eq!(waiting(), left);
    // One more, with nothing asked for but the same rate: again above what waits.
    let (again, _) = send(RATE, true);
    assert!(again.fee > s.fee && again.fee_rate > s.fee_rate);
    chain.mine(1);
    chain.sync(&owner);
    assert_eq!(waiting(), [] as [Txid; 0]);
    let e = g(&owner)
        .vault_spend_with(&root, VaultAction::Renew, None, RATE, &options(true))
        .unwrap_err();
    assert_eq!(reason(&e), "tx_already_confirmed", "{e}");
}

#[test]
fn a_replacement_leaves_a_waiting_spend_it_does_not_conflict_with() {
    // covers: [WAL-15] [POL-6]
    // Coins of falling value: a renewal takes the most valuable ones that fit, and so does its
    // replacement, so the second renewal, of the rest, is neither named nor paid for.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, _heir, root) = recovery_setup(&chain, dir.path(), 500);
    let to = treevault::address_of(&root, NET).unwrap();
    let payments: Vec<_> = (0..100)
        .map(|i| (to, Amount::from_units(40_000 - 100 * i)))
        .collect();
    let mut p = g(&owner).create_pslt(&payments, RATE).unwrap();
    g(&owner).sign_pslt(&mut p).unwrap();
    chain.send(&owner, &p.finalize().unwrap());
    chain.mine(1);
    chain.sync(&owner);
    let renew = |options: &VaultSpendOptions| {
        g(&owner)
            .vault_spend_with(&root, VaultAction::Renew, None, RATE, options)
            .unwrap()
    };
    let first = renew(&options(false));
    let (first_fee, first) = (first.fee, send_spend(&chain, &owner, first));
    let second = renew(&options(false));
    let second = send_spend(&chain, &owner, second);
    let s = renew(&replacing(&chain, &owner, &root));
    assert_eq!(s.replaces, [first.txid()]);
    let vsize = s.pslt.signed_weight().div_ceil(4);
    assert_eq!(
        s.fee.units(),
        (first_fee.units() + vsize).max(s.fee_rate * vsize)
    );
    let tx = send_spend(&chain, &owner, s);
    let mut left = vec![second.txid(), tx.txid()];
    left.sort_unstable();
    assert_eq!(waiting(&owner, &root), left);
}

#[test]
fn the_owner_sees_the_recovery_keys_claim_while_it_waits_and_after_its_block() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    let s = state(&owner, &root);
    assert!(s.claimable_now > Amount::ZERO && !s.spend_pending && !s.claim_pending);
    let claim = spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
    chain.sync(&owner);
    let s = state(&owner, &root);
    assert!(s.spend_pending && s.claim_pending && !s.claimed);
    assert_eq!(waiting(&owner, &root), [claim]);
    let entry = |w: &Mutex<Wallet>| g(w).history().into_iter().find(|h| h.txid == claim);
    let shown = entry(&owner).expect("the claim is in the owner's history");
    assert_eq!(shown.vault_claim, Some(Amount::from_units(200_000_000)));
    assert_eq!((shown.sent, shown.received), (Amount::ZERO, Amount::ZERO));
    // The holder's own history shows the coins it received, and no claim against it.
    let theirs = entry(&heir).unwrap();
    assert!(theirs.received > Amount::ZERO && theirs.vault_claim.is_none());
    // The file of the history is about the balance: the claim is not in it.
    assert!(!g(&owner).transactions_csv().contains(&claim.to_string()));
    chain.mine(1);
    chain.sync(&owner);
    chain.sync(&heir);
    for w in [&owner, &heir] {
        let s = state(w, &root);
        assert!(s.claimed && !s.claim_pending && !s.spend_pending);
        assert_eq!(s.coins, 0);
        // All of it: the owner took nothing out.
        assert_eq!(s.claimed_total, Amount::from_units(200_000_000));
        assert!(!s.closed_by_owner);
    }
    assert!(entry(&owner).is_some());
}

/// The holder's claim of the vault's coin, spent together with a coin of their own.
fn claim_with_another_coin(chain: &Chain, heir: &Mutex<Wallet>, root: &Hash256) -> Transaction {
    let mine = ltr_crypto::SecretKey::from_seed(&[0x55; 32]);
    let lock = OutputLock::p2pqh(&mine.public_key());
    chain.mine_to(&lock, 1);
    let hash = {
        let state = chain.node.state();
        state.chain.block_hash(state.chain.height()).unwrap()
    };
    chain.mine(100);
    let reward = Src(&chain.node).block(&hash).unwrap().txs[0].clone();
    let vout = reward.outputs.iter().position(|o| o.lock == lock).unwrap();
    let own = reward.outputs[vout].clone();
    let wallet = g(heir);
    let r = wallet.vault(root).unwrap().clone();
    let coin = wallet.vault_coins(Some(root))[0].clone();
    drop(wallet);
    let input = |prevout, sequence| TxIn {
        prevout,
        sequence,
        witness: Witness(Vec::new()),
    };
    let from_reward = OutPoint::new(reward.txid(), u32::try_from(vout).unwrap());
    let tx = Transaction {
        version: 2,
        inputs: vec![
            // A wait longer than the vault's is a claim as well.
            input(coin.outpoint, r.lock + 1),
            input(from_reward, 0xFFFF_FFFE),
        ],
        outputs: vec![TxOut {
            value: Amount::from_units(coin.value.units() + own.value.units() - 100_000),
            lock,
        }],
        lock_time: 0,
    };
    let vault_coin = TxOut {
        value: coin.value,
        lock: treevault::lock_of(root),
    };
    let mut p = Pslt::new(
        ltr_wallet::genesis_hash(NET),
        tx,
        vec![vault_coin, own],
        vec![None, None],
        vec![OutputRole::Payment],
    )
    .unwrap();
    let branch = TreeInput {
        leaf: r.recovery_leaf.clone().unwrap(),
        path: r.recovery_path().unwrap(),
    };
    p.set_tree_input(0, branch).unwrap();
    let key = treevault::recovery_key(&words(2).to_seed(""), NET, r.index);
    let rules = ltr_consensus::params(NET).witness_rules(chain.height() + 1);
    p.sign_tree_input(0, &key, rules).unwrap();
    p.sign_input(1, &mine).unwrap();
    p.finalize().unwrap()
}

#[test]
fn a_claim_that_also_spends_another_coin_is_seen_and_the_owner_can_replace_it() {
    // covers: [WAL-15] [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    chain.sync(&heir);
    let claim = claim_with_another_coin(&chain, &heir, &root);
    chain.node.submit_tx(claim.clone()).unwrap();
    chain.sync(&owner);
    chain.sync(&heir);
    let s = state(&owner, &root);
    assert!(s.spend_pending && s.claim_pending, "not closed: {s:?}");
    assert_eq!(waiting(&owner, &root), [claim.txid()]);
    // The holder's wallet did not build it and does not replace it: the other coin would be left out.
    assert!(state(&heir, &root).spend_pending);
    assert_eq!(waiting(&heir, &root), [] as [Txid; 0]);
    // The owner's wallet does not know the other coin, so not the claim's fee either: the node does.
    let as_the_node_says = replacing(&chain, &owner, &root);
    let s = g(&owner)
        .vault_spend_with(&root, VaultAction::Renew, None, RATE, &as_the_node_says)
        .unwrap();
    assert_eq!(s.replaces, [claim.txid()]);
    assert!(
        s.fee.units() > 100_000,
        "the claim's fee is paid for: {}",
        s.fee
    );
    let renewal = send_spend(&chain, &owner, s);
    chain.mine(1);
    chain.sync(&owner);
    let s = state(&owner, &root);
    assert!(!s.claimed && !s.spend_pending && s.coins == 1);
    assert_eq!(
        g(&owner).vault_coins(Some(&root))[0].outpoint.txid,
        renewal.txid()
    );
}

#[test]
fn a_cancelled_funding_says_so_and_never_reads_closed() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let w = funded(&chain, dir.path(), 1);
    let unlock = chain.height() + 50;
    let amount = Amount::from_units(300_000_000);
    let mut new = g(&w)
        .create_tree_vault(VaultKind::Locked, amount, unlock, None, RATE)
        .unwrap();
    g(&w).save_vault(&new.record).unwrap();
    let root = new.record.root;
    let s = state(&w, &root);
    assert!(!s.funded && !s.funding_dropped, "nothing sent yet: {s:?}");
    g(&w).sign_pslt(&mut new.pslt).unwrap();
    let tx = new.pslt.finalize().unwrap();
    chain.send(&w, &tx);
    chain.sync(&w);
    let s = state(&w, &root);
    assert!(!s.funded && !s.funding_dropped && s.coins == 1, "{s:?}");
    let mut c = g(&w).create_cancel_pslt_with(&tx.txid(), 50, None).unwrap();
    g(&w).sign_pslt(&mut c).unwrap();
    chain.send(&w, &c.finalize().unwrap());
    chain.mine(1);
    chain.sync(&w);
    let s = state(&w, &root);
    assert!(!s.funded && s.funding_dropped && s.coins == 0, "{s:?}");
}

#[test]
fn the_holder_sees_the_owners_spend_wait() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    spend(&chain, &owner, &root, VaultAction::Close).unwrap();
    chain.sync(&heir);
    let s = state(&heir, &root);
    assert!(s.spend_pending && !s.claim_pending && s.coins == 0, "{s:?}");
    assert_eq!(waiting(&heir, &root), [] as [Txid; 0]);
}

#[test]
fn both_sides_answer_each_other_until_a_block_decides() {
    // covers: [WAL-15] [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    let claim = spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
    chain.sync(&owner);
    let s = g(&owner)
        .vault_spend_with(&root, VaultAction::Renew, None, RATE, &options(true))
        .unwrap();
    assert_eq!(s.replaces, [claim]);
    let renewal = send_spend(&chain, &owner, s);
    chain.sync(&heir);
    // The holder's wallet sees the renewal, and does not take its place.
    assert!(state(&heir, &root).spend_pending);
    assert_eq!(waiting(&heir, &root), [] as [Txid; 0]);
    for replace in [true, false] {
        let e = g(&heir)
            .vault_spend_with(&root, VaultAction::Claim, None, 50, &options(replace))
            .unwrap_err();
        let want = ["vault_unconfirmed", "tx_already_confirmed"][usize::from(replace)];
        assert_eq!(reason(&e), want, "{e}");
    }
    chain.mine(1);
    chain.sync(&owner);
    chain.sync(&heir);
    for w in [&owner, &heir] {
        let coins = g(w).vault_coins(Some(&root));
        assert_eq!(coins.len(), 1);
        assert_eq!(coins[0].outpoint.txid, renewal.txid());
        assert!(!state(w, &root).claimed);
    }
}

#[test]
fn a_replaced_spend_that_a_block_takes_after_all_is_the_one_that_counts() {
    // covers: [WAL-15]
    // A renewal waits, the owner closes the vault in its place, and a miner who never saw the close
    // takes the renewal.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, _heir, root) = recovery_setup(&chain, dir.path(), 50);
    let renewal = spend(&chain, &owner, &root, VaultAction::Renew).unwrap();
    let mut s = g(&owner)
        .vault_spend_with(&root, VaultAction::Close, None, RATE, &options(true))
        .unwrap();
    g(&owner).sign_pslt(&mut s.pslt).unwrap();
    let close = s.pslt.finalize().unwrap();
    // The wallet keeps it; the node that mines the next block does not have it.
    g(&owner).record_sent(&close).unwrap();
    assert_eq!(waiting(&owner, &root), [close.txid()]);
    chain.mine(1);
    chain.sync(&owner);
    let coins = g(&owner).vault_coins(Some(&root));
    assert_eq!(coins.len(), 1);
    assert_eq!(coins[0].outpoint.txid, renewal);
    assert!(!state(&owner, &root).spend_pending);
    let status = g(&owner).transaction(&close.txid()).unwrap().status;
    assert_eq!(status, ltr_wallet::TxStatus::Dropped);
}

#[test]
fn a_claim_with_a_child_is_replaced_at_the_cost_of_both() {
    // covers: [WAL-15] [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    let c = g(&heir)
        .vault_spend(&root, VaultAction::Claim, None, RATE)
        .unwrap();
    let fee = c.fee.units();
    let claim = send_spend(&chain, &heir, c);
    // The claim's coin is spent at once, at a higher fee.
    let mut p = g(&heir)
        .create_cpfp_pslt(&claim.txid(), fee, claim.vsize(), 20)
        .unwrap();
    let child_fee = p.fee().unwrap().units();
    g(&heir).sign_pslt(&mut p).unwrap();
    chain.send(&heir, &p.finalize().unwrap());
    chain.sync(&owner);
    let renew = |options: &VaultSpendOptions| {
        g(&owner)
            .vault_spend_with(&root, VaultAction::Renew, None, RATE, options)
            .unwrap()
    };
    // The child pays the holder: the owner's wallet does not keep it, and the node names its fee.
    let blind = renew(&options(true));
    assert!(blind.fee.units() < fee + child_fee);
    let s = renew(&replacing(&chain, &owner, &root));
    let vsize = s.pslt.signed_weight().div_ceil(4);
    assert_eq!(s.fee.units(), fee + child_fee + vsize);
    let renewal = send_spend(&chain, &owner, s);
    assert_eq!(waiting(&owner, &root), [renewal.txid()]);
    assert_eq!(chain.node.state().mempool.entries().len(), 1);
}

#[test]
fn the_holder_replaces_its_own_claim_and_the_child_it_built_on_it() {
    // covers: [WAL-15] [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    let c = g(&heir)
        .vault_spend(&root, VaultAction::Claim, None, RATE)
        .unwrap();
    let fee = c.fee.units();
    let claim = send_spend(&chain, &heir, c);
    let mut p = g(&heir)
        .create_cpfp_pslt(&claim.txid(), fee, claim.vsize(), 20)
        .unwrap();
    let child_fee = p.fee().unwrap().units();
    g(&heir).sign_pslt(&mut p).unwrap();
    chain.send(&heir, &p.finalize().unwrap());
    // Its wallet keeps both, so it works out what the node asks for by itself.
    let s = g(&heir)
        .vault_spend_with(&root, VaultAction::Claim, None, RATE, &options(true))
        .unwrap();
    assert_eq!(s.replaces, [claim.txid()]);
    let vsize = s.pslt.signed_weight().div_ceil(4);
    assert_eq!(s.fee.units(), fee + child_fee + vsize);
    send_spend(&chain, &heir, s);
}

#[test]
fn a_claim_at_the_highest_rate_is_outbid_once_a_high_fee_is_allowed() {
    // covers: [WAL-15] [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    let high = |options: VaultSpendOptions| VaultSpendOptions {
        limits: None,
        ..options
    };
    // Over the wallet's own limit: refused in the plan, before anything is signed.
    let e = g(&heir)
        .vault_spend(&root, VaultAction::Claim, None, 1_000)
        .unwrap_err();
    assert_eq!(reason(&e), "fee_too_high", "{e}");
    let c = g(&heir)
        .vault_spend_with(
            &root,
            VaultAction::Claim,
            None,
            1_000,
            &high(options(false)),
        )
        .unwrap();
    let claim = send_spend(&chain, &heir, c);
    chain.sync(&owner);
    let renew = |options: &VaultSpendOptions| {
        g(&owner).vault_spend_with(&root, VaultAction::Renew, None, RATE, options)
    };
    let e = renew(&replacing(&chain, &owner, &root)).unwrap_err();
    assert_eq!(reason(&e), "fee_too_high", "{e}");
    let s = renew(&high(replacing(&chain, &owner, &root))).unwrap();
    assert_eq!(
        (s.replaces.as_slice(), s.fee_rate),
        ([claim.txid()].as_slice(), 1_001)
    );
    send_spend(&chain, &owner, s);
    // A rate asked for is still held to the highest one.
    let e = g(&owner)
        .vault_spend_with(&root, VaultAction::Renew, None, 1_001, &high(options(true)))
        .unwrap_err();
    assert_eq!(reason(&e), "fee_rate_out_of_range", "{e}");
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
    // Also once fees have doubled, and then nothing below the dust limit is left.
    let doubled = g(&heir)
        .vault_spend(&root, VaultAction::Claim, None, 2 * RATE)
        .unwrap();
    assert_eq!(doubled.amount, Amount::from_units(6_000));
    spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
}

#[test]
fn a_block_reward_paid_to_a_vault_never_holds_up_its_other_coins() {
    // covers: [WAL-15] [BLK-10]
    // Anyone who mines a block can pay its reward to a vault's address. Until it matures no
    // transaction may spend it, so a renewal, a close or a claim that took it would be refused
    // whole, and the recovery key's wait would run out on the coins the owner could not renew.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    chain.mine_to(&treevault::lock_of(&root), 1);
    chain.sync(&owner);
    chain.sync(&heir);
    assert_eq!(state(&owner, &root).coins, 2);
    // The owner's renewal goes through, without the reward, and says that the reward stays.
    let plan = g(&owner).vault_spend(&root, VaultAction::Renew, None, RATE);
    let plan = plan.unwrap();
    assert_eq!((plan.coins.len(), plan.immature), (1, 1));
    spend(&chain, &owner, &root, VaultAction::Renew).unwrap();
    chain.mine(1);
    chain.sync(&owner);
    chain.sync(&heir);
    assert_eq!(state(&owner, &root).coins, 2);
    // So does the claim, once the renewed coin has waited: the reward has not matured, so it is
    // not counted as claimable, although it has waited longer.
    let from = state(&heir, &root).claimable_from.unwrap();
    assert!(chain.height() < from);
    assert_eq!(state(&heir, &root).claimable_now, Amount::ZERO);
    chain.mine(from - chain.height());
    chain.sync(&heir);
    assert!(state(&heir, &root).claimable_now > Amount::ZERO);
    spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
    chain.mine(1);
    chain.sync(&heir);
    chain.sync(&owner);
    // Only the reward is left: it waits, and the owner takes it once it has matured.
    assert_eq!(state(&owner, &root).coins, 1);
    let e = spend(&chain, &owner, &root, VaultAction::Close).unwrap_err();
    assert_eq!(reason(&e), "vault_coins_immature", "{e}");
    chain.mine(100);
    chain.sync(&owner);
    spend(&chain, &owner, &root, VaultAction::Close).unwrap();
    chain.mine(1);
    chain.sync(&owner);
    assert_eq!(state(&owner, &root).coins, 0);
}

#[test]
fn a_sheet_finds_a_vault_funded_below_the_height_it_names() {
    // covers: [WAL-15]
    // The sheet names the maker's tip. When the blocks up to it are replaced by others, the funding
    // can confirm in one of the new blocks, below that height.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, _heir, root) = recovery_setup(&chain, dir.path(), 30);
    let funded_at = g(&owner).vault_coins(Some(&root))[0].height.unwrap();
    let mut sheet = g(&owner).vault_sheet(&root).unwrap();
    sheet.created_height = funded_at + 6;
    chain.mine(10);
    // The holder of the recovery key, on another device.
    let holder = Mutex::new(
        Wallet::create(&dir.path().join("h2"), NET, PW, &words(2), "", 0, opts()).unwrap(),
    );
    chain.sync(&holder);
    let (r, rescan) = g(&holder).import_vault_sheet(&sheet).unwrap();
    assert_eq!(r.role, VaultRole::Recovery);
    assert!(rescan.is_some_and(|h| h <= funded_at), "{rescan:?}");
    chain.sync(&holder);
    assert_eq!(g(&holder).vault_coins(Some(&root)).len(), 1);
}

#[test]
fn a_sheet_looks_no_further_below_its_height_than_the_margin() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let owner = funded(&chain, dir.path(), 1);
    let heir = empty(&chain, dir.path(), 2);
    let (_, _, key) = g(&heir).vault_recovery_key(false).unwrap();
    let root = make_vault(
        &chain,
        &owner,
        VaultKind::Recovery,
        200_000_000,
        5,
        Some(key),
    );
    let funded_at = chain.height();
    chain.mine(1_450);
    for (above, coins) in [(1_441, 0), (1_440, 1)] {
        let mut sheet = g(&owner).vault_sheet(&root).unwrap();
        sheet.created_height = funded_at + above;
        // A wallet of its own for each: the same words, another file.
        let file = dir.path().join(format!("h{above}"));
        let w = Mutex::new(Wallet::create(&file, NET, PW, &words(2), "", 0, opts()).unwrap());
        chain.sync(&w);
        assert_eq!(
            g(&w).sheet_looks_from(&sheet),
            Some(funded_at + above - 1_440)
        );
        let (_, rescan) = g(&w).import_vault_sheet(&sheet).unwrap();
        assert_eq!(rescan, Some(funded_at + above - 1_440));
        chain.sync(&w);
        assert_eq!(
            state(&w, &root).coins,
            coins,
            "{above} blocks above the funding"
        );
    }
}

#[test]
fn the_right_sheet_finds_a_vault_taken_in_with_a_wrong_height() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let owner = funded(&chain, dir.path(), 1);
    let heir = empty(&chain, dir.path(), 2);
    let (_, _, key) = g(&heir).vault_recovery_key(false).unwrap();
    let root = make_vault(
        &chain,
        &owner,
        VaultKind::Recovery,
        200_000_000,
        5,
        Some(key),
    );
    let right = g(&owner).vault_sheet(&root).unwrap();
    chain.mine(20);
    chain.sync(&heir);
    let mut wrong = right.clone();
    wrong.created_height = 4_000_000_000;
    assert_eq!(g(&heir).import_vault_sheet(&wrong).unwrap().1, None);
    chain.sync(&heir);
    assert_eq!(state(&heir, &root).coins, 0);
    let (r, rescan) = g(&heir).import_vault_sheet(&right).unwrap();
    assert_eq!((r.created_height, rescan), (right.created_height, Some(0)));
    chain.sync(&heir);
    assert_eq!(state(&heir, &root).coins, 1);
    // Once more, or a wrong one after it: there is nothing left to look for.
    for sheet in [&right, &wrong] {
        assert_eq!(g(&heir).sheet_looks_from(sheet), None);
        let (r, rescan) = g(&heir).import_vault_sheet(sheet).unwrap();
        assert_eq!((r.created_height, rescan), (right.created_height, None));
    }
    // The owner's wallet found the vault with its funding: its sheet starts no scan there.
    let restored = Mutex::new(
        Wallet::create(&dir.path().join("r"), NET, PW, &words(1), "", 0, opts()).unwrap(),
    );
    chain.sync(&restored);
    assert_eq!(state(&restored, &root).coins, 1);
    assert_eq!(g(&restored).import_vault_sheet(&right).unwrap().1, None);
    spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
}

#[test]
fn a_wallet_that_reads_blocks_again_for_a_sheet_says_so() {
    // covers: [WAL-15]
    // A sheet that names the first block, for a vault nobody ever paid: the wallet reads its whole
    // chain again, and its balance is short of what the blocks still to be read hold.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let heir = funded(&chain, dir.path(), 2);
    let before = g(&heir).balances();
    let (_, _, key) = g(&heir).vault_recovery_key(false).unwrap();
    let someone = ltr_crypto::SecretKey::from_seed(&[0x77; 32]).public_key();
    let sheet = VaultSheet {
        network: NET,
        kind: VaultKind::Recovery,
        lock: 100,
        created_height: 0,
        owner_leaf: treevault::owner_leaf(VaultKind::Recovery, someone, 100).unwrap(),
        recovery_leaf: Some(treevault::recovery_leaf(key, 100).unwrap()),
    };
    assert!(!g(&heir).rescanning());
    assert_eq!(g(&heir).import_vault_sheet(&sheet).unwrap().1, Some(0));
    assert_ne!(g(&heir).balances(), before);
    assert!(g(&heir).rescanning());
    chain.sync(&heir);
    assert!(!g(&heir).rescanning());
    assert_eq!(g(&heir).balances(), before);
}

#[test]
fn a_sheet_imported_while_the_funding_waits_shows_it_at_once() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let owner = funded(&chain, dir.path(), 1);
    let heir = empty(&chain, dir.path(), 2);
    let (_, _, key) = g(&heir).vault_recovery_key(false).unwrap();
    let amount = Amount::from_units(200_000_000);
    let mut new = g(&owner)
        .create_tree_vault(VaultKind::Recovery, amount, 5, Some(key), RATE)
        .unwrap();
    g(&owner).save_vault(&new.record).unwrap();
    g(&owner).sign_pslt(&mut new.pslt).unwrap();
    chain.send(&owner, &new.pslt.finalize().unwrap());
    // The holder's wallet has looked at the funding and found nothing of its own.
    chain.sync(&heir);
    let sheet = g(&owner).vault_sheet(&new.record.root).unwrap();
    g(&heir).import_vault_sheet(&sheet).unwrap();
    chain.sync(&heir);
    let s = state(&heir, &new.record.root);
    assert_eq!((s.pending, s.coins, s.funded), (amount, 1, false));
}

#[test]
fn a_sheet_of_the_owners_keeps_its_key_from_being_used_again() {
    // covers: [WAL-15]
    // The words restored in a wallet that starts above the funding: it has not seen the vault's
    // memo, and would give the vault's key to the next one.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let owner = funded(&chain, dir.path(), 1);
    let unlock = chain.height() + 500;
    let root = make_vault(&chain, &owner, VaultKind::Locked, 300_000_000, unlock, None);
    let sheet = g(&owner).vault_sheet(&root).unwrap();
    let birth = chain.height() + 1;
    let mut late = Wallet::create(
        &dir.path().join("late"),
        NET,
        PW,
        &words(1),
        "",
        birth,
        opts(),
    )
    .unwrap();
    let addr = late.receive_address().unwrap();
    chain.mine_to(&addr.lock(), 1);
    chain.mine(100);
    let late = Mutex::new(late);
    chain.sync(&late);
    assert_eq!(g(&late).vaults(), []);
    let (r, _) = g(&late).import_vault_sheet(&sheet).unwrap();
    assert_eq!((r.role, r.index), (VaultRole::Owner, 0));
    chain.sync(&late);
    let amount = Amount::from_units(100_000_000);
    let next = g(&late)
        .create_tree_vault(VaultKind::Locked, amount, unlock, None, RATE)
        .unwrap();
    assert_eq!(next.record.index, 1);
    assert_ne!(next.record.root, root);
}

#[test]
fn a_vault_paid_by_hand_is_not_found_from_the_words() {
    // covers: [WAL-15]
    // What the pages and docs/WALLET.md tell the owner: only the wallet's own funding carries the
    // memo. The vault here was kept and its funding never sent.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let w = funded(&chain, dir.path(), 1);
    let unlock = chain.height() + 3;
    let amount = Amount::from_units(300_000_000);
    let new = g(&w)
        .create_tree_vault(VaultKind::Locked, amount, unlock, None, RATE)
        .unwrap();
    g(&w).save_vault(&new.record).unwrap();
    let mut p = g(&w).create_pslt(&[(new.address, amount)], RATE).unwrap();
    g(&w).sign_pslt(&mut p).unwrap();
    chain.send(&w, &p.finalize().unwrap());
    chain.mine(5);
    chain.sync(&w);
    assert_eq!(state(&w, &new.record.root).confirmed, amount);
    let sheet = g(&w).vault_sheet(&new.record.root).unwrap();
    let restored = Mutex::new(
        Wallet::create(&dir.path().join("r"), NET, PW, &words(1), "", 0, opts()).unwrap(),
    );
    chain.sync(&restored);
    assert_eq!(g(&restored).vaults(), []);
    // Its sheet finds it.
    g(&restored).import_vault_sheet(&sheet).unwrap();
    chain.sync(&restored);
    assert_eq!(state(&restored, &new.record.root).confirmed, amount);
}

#[test]
fn a_recovery_vault_is_not_made_with_the_wallets_own_recovery_key() {
    // covers: [WAL-15]
    // Vaults shows this wallet's own recovery key beside the form: named there, the vault would have
    // nobody else who can recover it.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let w = funded(&chain, dir.path(), 1);
    let (_, _, first) = g(&w).vault_recovery_key(false).unwrap();
    let (_, _, second) = g(&w).vault_recovery_key(true).unwrap();
    for own in [first, second] {
        let amount = Amount::from_units(100_000_000);
        let e = g(&w)
            .plan_tree_vault(VaultKind::Recovery, amount, 30, Some(&own), RATE)
            .unwrap_err();
        assert_eq!(reason(&e), "vault_recovery_key_own", "{e}");
        let e = g(&w)
            .create_tree_vault(VaultKind::Recovery, amount, 30, Some(own), RATE)
            .unwrap_err();
        assert_eq!(reason(&e), "vault_recovery_key_own", "{e}");
    }
}

#[test]
fn a_new_vault_is_not_locked_for_longer_than_the_wallet_allows() {
    // covers: [WAL-15]
    // A year or a height typed wrong would lock the coins for generations, the owner included.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let w = funded(&chain, dir.path(), 1);
    let amount = Amount::from_units(100_000_000);
    // 30 calendar years hold at most 8 leap days: 10,958 days of 1,440 blocks.
    let max = chain.height() + 15_779_520;
    for lock in [max + 1, 499_999_999] {
        let e = g(&w)
            .plan_tree_vault(VaultKind::Locked, amount, lock, None, RATE)
            .unwrap_err();
        assert_eq!(reason(&e), "vault_height_too_far", "{e}");
        let e = g(&w)
            .create_tree_vault(VaultKind::Locked, amount, lock, None, RATE)
            .unwrap_err();
        assert_eq!(reason(&e), "vault_height_too_far", "{e}");
    }
    g(&w)
        .plan_tree_vault(VaultKind::Locked, amount, max, None, RATE)
        .unwrap();
    g(&w)
        .create_tree_vault(VaultKind::Locked, amount, max, None, RATE)
        .unwrap();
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

/// A key of no wallet here: the holder of the recovery key keeps coins outside the wallet program.
fn outside() -> ltr_crypto::SecretKey {
    ltr_crypto::SecretKey::from_seed(&[0x55; 32])
}

/// `coin` of the vault claimed alone, signed by hand with the recovery key of words 2, together
/// with the coins `own` of [`outside`], paid to [`outside`] less `fee`.
fn claim_by_hand(
    chain: &Chain,
    heir: &Mutex<Wallet>,
    coin: &ltr_wallet::VaultCoin,
    own: &[(OutPoint, TxOut)],
    fee: u64,
) -> Transaction {
    let r = g(heir).vault(&coin.root).unwrap().clone();
    let input = |prevout, sequence| TxIn {
        prevout,
        sequence,
        witness: Witness(Vec::new()),
    };
    let mut inputs = vec![input(coin.outpoint, r.lock)];
    let mut spent = vec![TxOut {
        value: coin.value,
        lock: treevault::lock_of(&coin.root),
    }];
    for (at, out) in own {
        inputs.push(input(*at, 0xFFFF_FFFE));
        spent.push(out.clone());
    }
    let total: u64 = spent.iter().map(|o| o.value.units()).sum();
    let tx = Transaction {
        version: 2,
        inputs,
        outputs: vec![TxOut {
            value: Amount::from_units(total - fee),
            lock: OutputLock::p2pqh(&outside().public_key()),
        }],
        lock_time: 0,
    };
    let n = spent.len();
    let genesis = ltr_wallet::genesis_hash(NET);
    let mut p = Pslt::new(genesis, tx, spent, vec![None; n], vec![OutputRole::Payment]).unwrap();
    p.set_tree_input(
        0,
        TreeInput {
            leaf: r.recovery_leaf.clone().unwrap(),
            path: r.recovery_path().unwrap(),
        },
    )
    .unwrap();
    let key = treevault::recovery_key(&words(2).to_seed(""), NET, r.index);
    let rules = ltr_consensus::params(NET).witness_rules(chain.height() + 1);
    p.sign_tree_input(0, &key, rules).unwrap();
    for i in 1..n {
        p.sign_input(i, &outside()).unwrap();
    }
    p.finalize().unwrap()
}

/// The first output of each of `parents`, all outputs of [`outside`], spent to one of the same.
fn child(parents: &[Transaction], fee: u64) -> Transaction {
    let spent: Vec<TxOut> = parents.iter().map(|p| p.outputs[0].clone()).collect();
    let total: u64 = spent.iter().map(|o| o.value.units()).sum();
    let tx = Transaction {
        version: 2,
        inputs: parents
            .iter()
            .map(|p| TxIn {
                prevout: OutPoint::new(p.txid(), 0),
                sequence: 0xFFFF_FFFE,
                witness: Witness(Vec::new()),
            })
            .collect(),
        outputs: vec![TxOut {
            value: Amount::from_units(total - fee),
            lock: OutputLock::p2pqh(&outside().public_key()),
        }],
        lock_time: 0,
    };
    let n = spent.len();
    let genesis = ltr_wallet::genesis_hash(NET);
    let mut p = Pslt::new(genesis, tx, spent, vec![None; n], vec![OutputRole::Payment]).unwrap();
    for i in 0..n {
        p.sign_input(i, &outside()).unwrap();
    }
    p.finalize().unwrap()
}

/// Every coin of the vault claimed by a transaction of its own at a low fee, and sent.
fn a_claim_of_each(chain: &Chain, heir: &Mutex<Wallet>, root: &Hash256) -> Vec<Transaction> {
    let coins = by_value(heir, root);
    let claims = coins.iter().map(|coin| {
        let claim = claim_by_hand(chain, heir, coin, &[], 3_000);
        chain.node.submit_tx(claim.clone()).unwrap();
        claim
    });
    claims.collect()
}

/// Pay `values` into the vault from `owner`'s coins: anyone can.
fn pay_in(chain: &Chain, owner: &Mutex<Wallet>, root: &Hash256, values: &[u64]) {
    let to = treevault::address_of(root, NET).unwrap();
    let pay: Vec<_> = values
        .iter()
        .map(|v| (to, Amount::from_units(*v)))
        .collect();
    let mut p = g(owner).create_pslt(&pay, RATE).unwrap();
    g(owner).sign_pslt(&mut p).unwrap();
    chain.send(owner, &p.finalize().unwrap());
    chain.mine(1);
    chain.sync(owner);
}

/// No limit on the fee.
fn any_fee(options: VaultSpendOptions) -> VaultSpendOptions {
    VaultSpendOptions {
        limits: None,
        ..options
    }
}

/// The vault's coins, the most valuable first.
fn by_value(w: &Mutex<Wallet>, root: &Hash256) -> Vec<ltr_wallet::VaultCoin> {
    let mut coins = g(w).vault_coins(Some(root));
    coins.sort_by_key(|c| std::cmp::Reverse(c.value));
    coins
}

#[test]
fn more_claims_than_one_replacement_evicts_are_answered_in_two_rounds() {
    // covers: [WAL-15] [POL-6]
    // Five claims, each with 24 transactions built on it: 125 to evict, and the node allows 100.
    for action in [VaultAction::Renew, VaultAction::Close] {
        let dir = tempfile::tempdir().unwrap();
        let chain = Chain::new(dir.path());
        let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
        pay_in(&chain, &owner, &root, &[200_000, 190_000, 180_000, 170_000]);
        claim_opens(&chain, &owner, &heir, 5);
        let mut claims = Vec::new();
        for coin in by_value(&heir, &root) {
            let mut last = claim_by_hand(&chain, &heir, &coin, &[], 2_000);
            claims.push(last.txid());
            chain.node.submit_tx(last.clone()).unwrap();
            for _ in 0..24 {
                last = child(&[last], 2_000);
                chain.node.submit_tx(last.clone()).unwrap();
            }
        }
        assert_eq!(claims.len(), 5);
        let last_claim = claims[4];
        chain.sync(&owner);
        let answer = || {
            let asked = replacing(&chain, &owner, &root);
            g(&owner)
                .vault_spend_with(&root, action, None, RATE, &asked)
                .unwrap()
        };
        // The most valuable first, as many as fit, and the node takes it.
        let first = answer();
        let mut most = claims[..4].to_vec();
        most.sort_unstable();
        assert_eq!(first.replaces, most, "{action:?}");
        assert_eq!(
            (first.coins.len(), first.left, first.claims_left),
            (4, 1, 1)
        );
        let first = send_spend(&chain, &owner, first);
        assert!(state(&owner, &root).claim_pending, "one claim still waits");
        // The rest, at once and at its own price: the first answer is not paid for again.
        let second = answer();
        assert_eq!(second.replaces, [last_claim], "{action:?}");
        assert_eq!(
            (second.coins.len(), second.left, second.claims_left),
            (1, 0, 0)
        );
        let second = send_spend(&chain, &owner, second);
        let mut left = vec![first.txid(), second.txid()];
        left.sort_unstable();
        assert_eq!(waiting(&owner, &root), left);
        assert_eq!(chain.node.state().mempool.entries().len(), 2);
        assert!(!state(&owner, &root).claim_pending);
        chain.mine(1);
        chain.sync(&owner);
        let s = state(&owner, &root);
        assert!(!s.claimed && !s.spend_pending);
        let kept = if action == VaultAction::Renew { 2 } else { 0 };
        assert_eq!(s.coins, kept, "{action:?}");
    }
}

#[test]
fn a_transaction_built_on_several_claims_is_paid_for_once() {
    // covers: [WAL-15] [POL-6]
    // Ten claims of 2 LTR each and one transaction that spends them all: once for less than one of
    // the coins, once for more than any of them.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    pay_in(&chain, &owner, &root, &[200_000_000; 9]);
    claim_opens(&chain, &owner, &heir, 5);
    let claims = a_claim_of_each(&chain, &heir, &root);
    assert_eq!(claims.len(), 10);
    for fee in [150_000_000, 201_000_000] {
        chain.node.submit_tx(child(&claims, fee)).unwrap();
        chain.sync(&owner);
        assert!(state(&owner, &root).claim_pending);
        for action in [VaultAction::Renew, VaultAction::Close] {
            for rate in [RATE, 50] {
                let asked = any_fee(replacing(&chain, &owner, &root));
                let s = g(&owner)
                    .vault_spend_with(&root, action, None, rate, &asked)
                    .unwrap();
                assert_eq!((s.replaces.len(), s.coins.len()), (10, 10), "{fee} {rate}");
                assert_eq!((s.claims_left, s.claims_too_dear, s.left), (0, 0, 0));
                let own = s.fee.units() - fee;
                assert!(own < 1_000_000, "{action:?} {fee} {rate}: {own}");
            }
        }
    }
    let asked = any_fee(replacing(&chain, &owner, &root));
    let s = g(&owner)
        .vault_spend_with(&root, VaultAction::Renew, None, RATE, &asked)
        .unwrap();
    let sent = send_spend(&chain, &owner, s);
    assert_eq!(waiting(&owner, &root), [sent.txid()]);
    assert_eq!(chain.node.state().mempool.entries().len(), 1);
}

#[test]
fn a_claim_that_costs_more_than_its_coin_is_said_to_be_so() {
    // covers: [WAL-15] [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    let own = [a_reward(&chain)];
    claim_opens(&chain, &owner, &heir, 100);
    // The holder pays the miners more than the coin, with one of their own.
    let coin = by_value(&heir, &root).remove(0);
    let fee = coin.value.units() + 1_000_000;
    let claim = claim_by_hand(&chain, &heir, &coin, &own, fee);
    chain.node.submit_tx(claim).unwrap();
    chain.sync(&owner);
    let answer = |action: VaultAction| {
        let asked = any_fee(replacing(&chain, &owner, &root));
        g(&owner).vault_spend_with(&root, action, None, RATE, &asked)
    };
    for action in [VaultAction::Renew, VaultAction::Close] {
        let e = answer(action).unwrap_err();
        assert_eq!(reason(&e), "vault_claim_too_dear", "{e}");
        let WalletError::Reasoned { args, .. } = e else {
            panic!("{e}");
        };
        let [("fee_units", fee), ("total_units", total)] = args[..] else {
            panic!("{args:?}");
        };
        assert!(fee > total && total == coin.value.units(), "{fee} {total}");
    }
}

#[test]
fn a_renewal_larger_than_what_it_evicts_pays_more_for_its_size() {
    // covers: [WAL-15] [POL-6]
    // The claim itself pays a low rate, the transaction built on it a higher one.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    pay_in(&chain, &owner, &root, &[10_000_000; 30]);
    claim_opens(&chain, &owner, &heir, 5);
    let coin = by_value(&heir, &root).remove(0);
    let claim = claim_by_hand(&chain, &heir, &coin, &[], 3_000);
    chain.node.submit_tx(claim.clone()).unwrap();
    chain.node.submit_tx(child(&[claim], 100_000)).unwrap();
    chain.sync(&owner);
    let asked = any_fee(replacing(&chain, &owner, &root));
    let s = g(&owner)
        .vault_spend_with(&root, VaultAction::Renew, None, RATE, &asked)
        .unwrap();
    assert_eq!((s.replaces.len(), s.coins.len()), (1, 31));
    assert!(s.fee.units() > 1_000_000, "{}", s.fee);
    send_spend(&chain, &owner, s);
}

#[test]
fn four_hundred_claims_are_answered() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    pay_in(&chain, &owner, &root, &[20_000; 400]);
    claim_opens(&chain, &owner, &heir, 5);
    assert_eq!(a_claim_of_each(&chain, &heir, &root).len(), 401);
    chain.sync(&owner);
    assert_eq!(waiting(&owner, &root).len(), 401);
    let asked = any_fee(replacing(&chain, &owner, &root));
    let s = g(&owner)
        .vault_spend_with(&root, VaultAction::Renew, None, RATE, &asked)
        .unwrap();
    assert_eq!(s.replaces.len() + s.claims_left, 401);
    assert_eq!((s.claims_too_dear, s.uneconomic), (0, 0));
    send_spend(&chain, &owner, s);
}

/// The reward of a new block, a coin of [`outside`]: it can be spent once it has matured.
fn a_reward(chain: &Chain) -> (OutPoint, TxOut) {
    let lock = OutputLock::p2pqh(&outside().public_key());
    chain.mine_to(&lock, 1);
    let src = Src(&chain.node);
    let hash = src.block_hash(chain.height()).unwrap().unwrap();
    let reward = src.block(&hash).unwrap().txs[0].clone();
    let vout = reward.outputs.iter().position(|o| o.lock == lock).unwrap();
    let at = OutPoint::new(reward.txid(), u32::try_from(vout).unwrap());
    (at, reward.outputs[vout].clone())
}

#[test]
fn a_dear_claim_of_a_small_coin_does_not_set_the_price_of_the_large_one() {
    // covers: [WAL-15] [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    pay_in(&chain, &owner, &root, &[100_000, 4_000_000]);
    let own = [a_reward(&chain)];
    claim_opens(&chain, &owner, &heir, 100);
    let [large, middle, small] = by_value(&heir, &root).try_into().unwrap();
    let first = claim_by_hand(&chain, &heir, &large, &[], 3_000);
    chain.node.submit_tx(first.clone()).unwrap();
    chain.sync(&owner);
    let renew = |options: &VaultSpendOptions| {
        g(&owner).vault_spend_with(&root, VaultAction::Renew, None, RATE, options)
    };
    let asked = || replacing(&chain, &owner, &root);
    // With nothing else claimed it takes the other two coins along.
    assert_eq!(renew(&asked()).unwrap().coins.len(), 3);
    // The others are claimed too, at a high rate; the smallest together with a coin of the holder's
    // own, which pays for any.
    let dear = |coin: &ltr_wallet::VaultCoin, own: &[(OutPoint, TxOut)], rate: u64| {
        let size = claim_by_hand(&chain, &heir, coin, own, 3_000).vsize();
        let tx = claim_by_hand(&chain, &heir, coin, own, rate * size);
        chain.node.submit_tx(tx.clone()).unwrap();
        chain.sync(&owner);
        tx
    };
    let second = dear(&middle, &[], 900);
    let mut price = None;
    for rate in [90, 1_000, 145_000] {
        dear(&small, &own, rate);
        assert_eq!(waiting(&owner, &root).len(), 3);
        for options in [asked(), any_fee(asked())] {
            let s = renew(&options).unwrap();
            assert_eq!(s.replaces, [first.txid()], "{rate}");
            let left = (s.left, s.claims_left, s.claims_too_dear, s.uneconomic);
            assert_eq!(left, (1, 1, 1, 0), "{rate}");
            assert!(s.fee.units() < 10_000, "{rate}: {}", s.fee);
            assert_eq!(*price.get_or_insert(s.fee), s.fee, "{rate}");
        }
    }
    let s = renew(&asked()).unwrap();
    let saved = send_spend(&chain, &owner, s);
    // Then the next one, at what it costs by itself: above the limit, so only when that is allowed.
    let e = renew(&asked()).unwrap_err();
    assert_eq!(reason(&e), "fee_too_high", "{e}");
    let s = renew(&any_fee(asked())).unwrap();
    assert_eq!(
        (s.replaces.as_slice(), s.claims_left, s.claims_too_dear),
        ([second.txid()].as_slice(), 0, 1)
    );
    assert_eq!(s.total, middle.value);
    let next = send_spend(&chain, &owner, s);
    let pool = chain.node.state();
    assert!(pool.mempool.get(&saved.txid()).is_some() && pool.mempool.get(&next.txid()).is_some());
}

#[test]
fn a_mempool_read_that_overlaps_the_replacement_does_not_count_a_coin_twice() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    let claim = spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
    chain.sync(&owner);
    // The node is asked for its mempool while it still holds the claim; the answer is used after
    // the renewal that took the claim's place was sent.
    let read = g(&owner).begin_mempool_read();
    let present = HashSet::from([claim]);
    let asked = replacing(&chain, &owner, &root);
    let s = g(&owner)
        .vault_spend_with(&root, VaultAction::Renew, None, RATE, &asked)
        .unwrap();
    let total = s.total;
    let renewal = send_spend(&chain, &owner, s);
    g(&owner).update_mempool(read, &present, vec![]).unwrap();
    assert_eq!(waiting(&owner, &root).len(), 2);
    let s = g(&owner)
        .vault_spend_with(&root, VaultAction::Close, None, RATE, &options(true))
        .unwrap();
    assert_eq!((s.coins.len(), s.total), (1, total));
    let close = send_spend(&chain, &owner, s);
    assert_ne!(close.txid(), renewal.txid());
    chain.sync(&owner);
    assert_eq!(waiting(&owner, &root), [close.txid()]);
}

/// The node, giving no block above a height: a sync against it stops there.
struct StopsAt<'a>(&'a Node, u32);

impl ChainSource for StopsAt<'_> {
    fn tip_height(&self) -> Result<u32, String> {
        Src(self.0).tip_height()
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        if height > self.1 {
            return Err(format!("no block above {}", self.1));
        }
        Src(self.0).block_hash(height)
    }
    fn block(&self, hash: &BlockHash) -> Result<ltr_primitives::Block, String> {
        Src(self.0).block(hash)
    }
    fn mempool_pause(&self) -> Duration {
        Duration::ZERO
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        Src(self.0).mempool_txids()
    }
    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        Src(self.0).mempool_tx(txid)
    }
}

/// What a sync is about to ask the node for.
#[derive(Clone, Copy, PartialEq)]
enum Asks {
    Hash(u32),
    /// It has said what its mempool holds, and the wallet does not know yet.
    Mempool,
    Transaction,
    CaughtUp,
}

/// The same, where something happens before the node answers, or its answer does not come.
struct Before<'a, F>(StopsAt<'a>, F);

impl<F: Fn(Asks) -> Result<(), String>> ChainSource for Before<'_, F> {
    fn tip_height(&self) -> Result<u32, String> {
        self.0.tip_height()
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        self.1(Asks::Hash(height))?;
        self.0.block_hash(height)
    }
    fn block(&self, hash: &BlockHash) -> Result<ltr_primitives::Block, String> {
        self.0.block(hash)
    }
    fn mempool_pause(&self) -> Duration {
        self.0.mempool_pause()
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        let present = self.0.mempool_txids();
        self.1(Asks::Mempool)?;
        present
    }
    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        self.1(Asks::Transaction)?;
        self.0.mempool_tx(txid)
    }
    fn caught_up(&self) -> Result<bool, String> {
        self.1(Asks::CaughtUp)?;
        self.0.caught_up()
    }
}

/// The same, with a transaction in its mempool that its chain no longer holds.
struct TakenBack<'a>(StopsAt<'a>, Transaction);

impl ChainSource for TakenBack<'_> {
    fn tip_height(&self) -> Result<u32, String> {
        self.0.tip_height()
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        self.0.block_hash(height)
    }
    fn block(&self, hash: &BlockHash) -> Result<ltr_primitives::Block, String> {
        self.0.block(hash)
    }
    fn mempool_pause(&self) -> Duration {
        self.0.mempool_pause()
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        Ok(vec![self.1.txid()])
    }
    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        Ok((*txid == self.1.txid()).then(|| self.1.clone()))
    }
}

#[test]
fn a_rescan_does_not_take_an_old_claim_for_a_new_one() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
    chain.mine(20);
    chain.sync(&owner);
    let settled = state(&owner, &root);
    assert!(settled.claimed && !settled.claim_pending && settled.funded);
    g(&owner).rescan().unwrap();
    assert_eq!(state(&owner, &root), settled);
    // Part of the blocks read, the program started again, and a second rescan before the first is
    // done: still the same.
    sync(&owner, &StopsAt(&chain.node, 3)).unwrap_err();
    assert!(g(&owner).rescanning());
    assert_eq!(state(&owner, &root), settled);
    drop(owner);
    let owner = Mutex::new(Wallet::open(&dir.path().join("w1"), NET, opts()).unwrap());
    assert!(g(&owner).rescanning());
    assert_eq!(state(&owner, &root), settled);
    g(&owner).rescan().unwrap();
    assert_eq!(state(&owner, &root), settled);
    chain.sync(&owner);
    assert!(!g(&owner).rescanning());
    assert_eq!(state(&owner, &root), settled);
}

#[test]
fn a_rescan_asked_for_while_another_ends_is_done_too() {
    // covers: [WAL-15]
    // The wallet is not held while the node says whether it has caught up. A rescan that begins
    // just then takes the blocks back again: the sync reads them before it calls the scan done.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
    chain.mine(20);
    chain.sync(&owner);
    let settled = state(&owner, &root);
    assert!(settled.claimed && !settled.claim_pending);
    g(&owner).rescan().unwrap();
    let asked = AtomicU32::new(0);
    let src = Before(StopsAt(&chain.node, u32::MAX), |what| {
        if what == Asks::CaughtUp && asked.fetch_add(1, Ordering::SeqCst) == 0 {
            g(&owner).rescan().map_err(|e| e.to_string())?;
        }
        Ok(())
    });
    sync(&owner, &src).unwrap();
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    assert!(!g(&owner).rescanning());
    assert_eq!(g(&owner).synced_height(), Some(chain.height()));
    assert_eq!(state(&owner, &root), settled);
}

#[test]
fn a_reorganisation_that_takes_a_claim_back_says_that_it_waits() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    let claim = spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
    chain.mine(1);
    let at = chain.height();
    chain.mine(2);
    chain.sync(&owner);
    let settled = state(&owner, &root);
    assert!(settled.claimed && !settled.claim_pending);
    let waits = |when: &str| {
        let s = state(&owner, &root);
        assert!(s.claim_pending && !s.claimed && s.funded, "{when}: {s:?}");
    };
    g(&owner).rollback_to(Some(at - 1)).unwrap();
    waits("the wallet follows the chain");
    chain.sync(&owner);
    assert_eq!(state(&owner, &root), settled);
    // Also while blocks are read again: what the rescan recorded no longer holds then, whether the
    // claim's block has been read by then ...
    g(&owner).rescan().unwrap();
    sync(&owner, &StopsAt(&chain.node, at)).unwrap_err();
    assert!(g(&owner).rescanning());
    assert_eq!(state(&owner, &root), settled);
    g(&owner).rollback_to(Some(at - 1)).unwrap();
    waits("its block was read again");
    chain.sync(&owner);
    // ... or not yet, and the mempool shows it.
    g(&owner).rescan().unwrap();
    let tx = g(&owner).transaction(&claim).unwrap().tx.clone();
    sync(&owner, &TakenBack(StopsAt(&chain.node, 3), tx)).unwrap_err();
    waits("the mempool holds it");
    chain.sync(&owner);
    assert_eq!(state(&owner, &root), settled);
}

#[test]
fn a_claim_is_seen_and_answered_while_blocks_are_read_again() {
    // covers: [WAL-15] [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    // The holder knows the owner's key from the sheet, and writes the sheet of another vault with
    // it that names the first block: the owner's wallet reads its whole chain again.
    let mut sheet = g(&heir).vault_sheet(&root).unwrap();
    let key = sheet.recovery_key().unwrap().clone();
    sheet.lock = 7;
    sheet.recovery_leaf = Some(treevault::recovery_leaf(key, 7).unwrap());
    sheet.created_height = 0;
    let blocks = chain.height() + 1;
    assert_eq!(g(&owner).sheet_reads_again(&sheet), Some((0, blocks)));
    let before = state(&owner, &root);
    assert_eq!(g(&owner).import_vault_sheet(&sheet).unwrap().1, Some(0));
    assert_eq!(state(&owner, &root), before);
    let claim = spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
    sync(&owner, &StopsAt(&chain.node, 3)).unwrap_err();
    assert!(g(&owner).rescanning());
    assert_eq!(waiting(&owner, &root), [claim]);
    assert!(state(&owner, &root).claim_pending);
    // The renewal needs no block that is still to be read.
    let asked = replacing(&chain, &owner, &root);
    let s = g(&owner)
        .vault_spend_with(&root, VaultAction::Renew, None, RATE, &asked)
        .unwrap();
    assert_eq!(s.replaces, [claim]);
    let renewal = send_spend(&chain, &owner, s);
    chain.sync(&owner);
    assert!(!g(&owner).rescanning());
    assert_eq!(waiting(&owner, &root), [renewal.txid()]);
    chain.mine(1);
    chain.sync(&owner);
    let s = state(&owner, &root);
    assert!(!s.claimed && !s.spend_pending && s.coins == 1, "{s:?}");
}

#[test]
fn a_claim_that_was_dropped_once_is_seen_again_while_blocks_are_read_again() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    let claim = spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
    chain.sync(&owner);
    assert!(state(&owner, &root).claim_pending);
    // The node was started again without its mempool: the claim counts as dropped.
    let read = g(&owner).begin_mempool_read();
    g(&owner)
        .update_mempool(read, &HashSet::new(), vec![])
        .unwrap();
    assert!(!state(&owner, &root).claim_pending);
    // A rescan begins, and the node has the same claim again.
    g(&owner).rescan().unwrap();
    assert!(chain.node.state().mempool.get(&claim).is_some());
    sync(&owner, &StopsAt(&chain.node, 3)).unwrap_err();
    assert!(g(&owner).rescanning());
    assert_eq!(waiting(&owner, &root), [claim]);
    assert!(state(&owner, &root).claim_pending);
}

#[test]
fn a_lost_answer_does_not_hide_a_claim_while_blocks_are_read_again() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let other = funded(&chain, dir.path(), 3);
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    g(&owner).rescan().unwrap();
    let claim = spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
    // Another payment waits, which is none of the owner's.
    let to = g(&other).receive_address().unwrap();
    let mut p = g(&other)
        .create_pslt(&[(to, Amount::from_units(1_000_000))], RATE)
        .unwrap();
    g(&other).sign_pslt(&mut p).unwrap();
    chain.send(&other, &p.finalize().unwrap());
    // The node does not answer the first question about a transaction.
    let asked = AtomicU32::new(0);
    let src = Before(StopsAt(&chain.node, 3), |what| {
        if what == Asks::Transaction && asked.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err("timeout".into());
        }
        Ok(())
    });
    sync(&owner, &src).unwrap_err();
    assert!(g(&owner).rescanning());
    // Four looks: what was seen once is not asked for again.
    assert_eq!(asked.load(Ordering::SeqCst), 3);
    assert_eq!(waiting(&owner, &root), [claim]);
}

#[test]
fn a_claim_is_seen_as_soon_as_the_funding_has_been_read() {
    // covers: [WAL-15] [WAL-8]
    // The owner's words in two more wallets while a claim waits: one that knows the vault from its
    // sheet only, and one restored from the words, which finds the vault in the blocks.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    let funded_at = g(&owner).vault_coins(Some(&root))[0].height.unwrap();
    claim_opens(&chain, &owner, &heir, 20);
    let (path, birth) = (dir.path().join("sheet"), chain.height());
    let by_sheet = Wallet::create(&path, NET, PW, &words(1), "", birth, opts()).unwrap();
    let by_sheet = Mutex::new(by_sheet);
    chain.sync(&by_sheet);
    let claim = spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
    let sheet = g(&owner).vault_sheet(&root).unwrap();
    assert!(g(&by_sheet).import_vault_sheet(&sheet).unwrap().1.is_some());
    assert!(g(&by_sheet).rescanning());
    let path = dir.path().join("restored");
    let restored = Wallet::create_restored(&path, NET, PW, &words(1), "", 0, opts()).unwrap();
    let restored = Mutex::new(restored);
    assert!(g(&restored).restore_scanning());
    for w in [&by_sheet, &restored] {
        sync(w, &StopsAt(&chain.node, funded_at - 1)).unwrap_err();
        assert_eq!(g(w).vault_coins(None), []);
        sync(w, &StopsAt(&chain.node, funded_at + 1)).unwrap_err();
        assert!(g(w).rescanning() || g(w).restore_scanning());
        assert_eq!(waiting(w, &root), [claim]);
        assert!(state(w, &root).claim_pending);
    }
    // Answered while blocks are still to be read.
    let asked = replacing(&chain, &by_sheet, &root);
    let s = g(&by_sheet)
        .vault_spend_with(&root, VaultAction::Renew, None, RATE, &asked)
        .unwrap();
    assert_eq!(s.replaces, [claim]);
    let renewal = send_spend(&chain, &by_sheet, s);
    for w in [&by_sheet, &restored] {
        chain.sync(w);
        assert_eq!(waiting(w, &root), [renewal.txid()]);
    }
}

#[test]
fn a_claim_that_took_the_place_of_a_renewal_during_a_rescan_is_answered_at_its_own_price() {
    // covers: [WAL-15] [POL-6]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    pay_in(&chain, &owner, &root, &[10_000_000; 30]);
    claim_opens(&chain, &owner, &heir, 5);
    let renewal = spend(&chain, &owner, &root, VaultAction::Renew).unwrap();
    g(&owner).rescan().unwrap();
    // The holder claims one coin at a rate that evicts the renewal of all 31.
    let coin = by_value(&heir, &root).pop().unwrap();
    let claim = claim_by_hand(&chain, &heir, &coin, &[], 700_000);
    chain.node.submit_tx(claim.clone()).unwrap();
    assert!(chain.node.state().mempool.get(&renewal).is_none());
    sync(&owner, &StopsAt(&chain.node, 3)).unwrap_err();
    let answer = || {
        assert_eq!(waiting(&owner, &root), [claim.txid()]);
        let asked = any_fee(replacing(&chain, &owner, &root));
        g(&owner)
            .vault_spend_with(&root, VaultAction::Renew, None, RATE, &asked)
            .unwrap()
    };
    let during = answer();
    chain.sync(&owner);
    let after = answer();
    assert_eq!((during.replaces, during.fee), (after.replaces, after.fee));
}

#[test]
fn a_renewal_sent_while_the_node_answers_keeps_its_place() {
    // covers: [WAL-15]
    // A look at the mempool that began before the owner answered the claim still shows the claim.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    claim_opens(&chain, &owner, &heir, 5);
    g(&owner).rescan().unwrap();
    let claim = spend(&chain, &heir, &root, VaultAction::Claim).unwrap();
    let (looks, renewal) = (AtomicU32::new(0), Mutex::new(None));
    let src = Before(StopsAt(&chain.node, 0), |what| {
        if what == Asks::Mempool && looks.fetch_add(1, Ordering::SeqCst) == 1 {
            assert_eq!(waiting(&owner, &root), [claim]);
            let asked = replacing(&chain, &owner, &root);
            let s = g(&owner)
                .vault_spend_with(&root, VaultAction::Renew, None, RATE, &asked)
                .unwrap();
            *renewal.lock().unwrap() = Some(send_spend(&chain, &owner, s).txid());
        }
        Ok(())
    });
    sync(&owner, &src).unwrap_err();
    assert_eq!(looks.load(Ordering::SeqCst), 2);
    let renewal = renewal.lock().unwrap().unwrap();
    assert_eq!(waiting(&owner, &root), [renewal]);
    assert!(!state(&owner, &root).claim_pending);
}

#[test]
fn a_coin_no_renewal_takes_does_not_hide_the_date_of_the_others() {
    // covers: [WAL-15]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, heir, root) = recovery_setup(&chain, dir.path(), 5);
    pay_in(&chain, &owner, &root, &[6_000]);
    claim_opens(&chain, &owner, &heir, 5);
    let s = g(&owner)
        .vault_spend(&root, VaultAction::Renew, None, 5)
        .unwrap();
    assert_eq!((s.coins.len(), s.uneconomic), (1, 1));
    send_spend(&chain, &owner, s);
    chain.mine(1);
    chain.sync(&owner);
    // The small one is worth less than its fee and stays claimable; the renewed one waits anew.
    let s = state(&owner, &root);
    assert_eq!(s.claimable_now, Amount::from_units(6_000));
    let next = by_value(&owner, &root)[0].claimable_from(5);
    assert_eq!((s.claimable_from, s.all_claimable_from), (next, next));
    assert!(next.is_some_and(|h| h > chain.height()), "{next:?}");
}

#[test]
fn a_payment_by_hand_does_not_keep_the_right_sheet_from_finding_the_coins() {
    // covers: [WAL-15]
    // The owner's words in a wallet that looks at no block below the funding, and a sheet with a
    // height that is too high: the vault is known, its coin is not.
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, _heir, root) = recovery_setup(&chain, dir.path(), 500);
    chain.mine(5);
    chain.sync(&owner);
    let right = g(&owner).vault_sheet(&root).unwrap();
    let mut wrong = right.clone();
    wrong.created_height = chain.height() + 5_000;
    let path = dir.path().join("again");
    let birth = chain.height();
    let again = Mutex::new(Wallet::create(&path, NET, PW, &words(1), "", birth, opts()).unwrap());
    chain.sync(&again);
    let (record, rescan) = g(&again).import_vault_sheet(&wrong).unwrap();
    assert_eq!((record.role, rescan), (VaultRole::Owner, None));
    // Someone pays the vault, and that payment is found.
    pay_in(&chain, &owner, &root, &[6_000]);
    chain.sync(&again);
    assert_eq!(state(&again, &root).coins, 1);
    let (_, rescan) = g(&again).import_vault_sheet(&right).unwrap();
    assert!(rescan.is_some());
    chain.sync(&again);
    assert_eq!(state(&again, &root).total, state(&owner, &root).total);
    assert_eq!(state(&again, &root).coins, 2);
    // Now the wallet has the payment the vault was made with, and looks no further.
    let mut low = right.clone();
    low.created_height = 0;
    assert_eq!(g(&again).sheet_looks_from(&low), None);
}

/// The two devices of a 2-of-2 shared wallet, synced: cosigner 0's words are the vault owner's
/// (words 1), cosigner 1's are words 3.
fn shared(chain: &Chain, dir: &Path) -> [Mutex<Wallet>; 2] {
    let bundles = [1, 3].map(|b| multisig_keys(&words(b).to_seed(""), NET, 0, 25));
    [1, 3].map(|b| {
        let dir = dir.join(format!("shared{b}"));
        let own = words(b);
        let w = Wallet::create_multisig(&dir, NET, 2, &bundles, Some((PW, &own, "")), 0, opts())
            .unwrap();
        let w = Mutex::new(w);
        chain.sync(&w);
        assert!(!g(&w).rescanning());
        w
    })
}

/// The confirmed coins of a wallet outside its vaults, in units.
fn confirmed(w: &Mutex<Wallet>) -> u64 {
    g(w).balances().confirmed.units()
}

#[test]
fn a_shared_wallet_refuses_every_vault_call_and_stays_as_it_was() {
    // covers: [WAL-15] [WAL-7]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, _heir, root) = recovery_setup(&chain, dir.path(), 6);
    let sheet = g(&owner).vault_sheet(&root).unwrap();
    let recovery = treevault::recovery_key(&words(2).to_seed(""), NET, 0).public_key();
    let [one, _two] = shared(&chain, dir.path());
    let mut w = g(&one);
    // It read the blocks with the vault's funding, by its own words, and took nothing from them.
    let before = (w.tip(), w.info().next_index, w.history().len());
    assert_eq!(before.2, 0);
    let (recover, lock) = (VaultKind::Recovery, VaultKind::Locked);
    let amount = Amount::from_units(10_000_000);
    let until = chain.height() + 10;
    let refused: Vec<(&str, Option<WalletError>)> = vec![
        ("check", w.check_vaults().err()),
        (
            "plan",
            w.plan_tree_vault(lock, amount, until, None, RATE).err(),
        ),
        (
            "create, locked",
            w.create_tree_vault(lock, amount, until, None, RATE).err(),
        ),
        (
            "create, recovery key",
            w.create_tree_vault(recover, amount, 6, Some(recovery), RATE)
                .err(),
        ),
        (
            "renew",
            w.vault_spend(&root, VaultAction::Renew, None, RATE).err(),
        ),
        (
            "close",
            w.vault_spend(&root, VaultAction::Close, None, RATE).err(),
        ),
        (
            "claim",
            w.vault_spend(&root, VaultAction::Claim, None, RATE).err(),
        ),
        ("sheet", w.vault_sheet(&root).err()),
        ("recovery key", w.vault_recovery_key(false).err()),
        ("new recovery key", w.vault_recovery_key(true).err()),
        ("import", w.import_vault_sheet(&sheet).err()),
    ];
    for (what, e) in refused {
        let e = e.unwrap_or_else(|| panic!("{what} was not refused"));
        assert_eq!(reason(&e), "vaults_not_multisig", "{what}: {e}");
    }
    assert!(w.vaults().is_empty() && w.vault_coins(None).is_empty());
    assert_eq!(w.vault_scan(), None);
    assert!(
        !w.rescanning(),
        "no block is read again for a refused sheet"
    );
    assert_eq!((w.tip(), w.info().next_index, w.history().len()), before);
}

#[test]
fn a_wallet_with_a_vault_refuses_the_calls_of_a_shared_wallet_and_keeps_its_vault() {
    // covers: [WAL-15] [WAL-7]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, _heir, _root) = recovery_setup(&chain, dir.path(), 6);
    let later = [1, 3].map(|b| multisig_keys(&words(b).to_seed(""), NET, 25, 25));
    let mut w = g(&owner);
    let before = (w.tip(), w.vaults(), w.vault_coins(None).len());
    assert!(w.import_multisig_keys(&later).is_err());
    assert!(w.preview_multisig_keys(&later).is_err());
    let e = w.set_unused_multisig_aside(PW).unwrap_err();
    assert_eq!(reason(&e), "not_multisig");
    w.record_setup_saved().unwrap();
    assert!(!w.setup_saved() && w.multisig().is_none());
    // The keys it gives for a shared wallet are none of its vaults' keys.
    let seed = words(1).to_seed("");
    let given = w.export_multisig_keys(0, 25).unwrap();
    assert_eq!(given.len(), 50);
    for i in 0..25 {
        for of_vaults in [
            treevault::owner_key(&seed, NET, i).public_key(),
            treevault::recovery_key(&seed, NET, i).public_key(),
        ] {
            assert!(given.iter().all(|k| k.public_key != of_vaults));
        }
    }
    assert_eq!((w.tip(), w.vaults(), w.vault_coins(None).len()), before);
    assert!(!w.rescanning());
}

#[test]
fn coins_go_between_a_vault_and_a_shared_wallet_of_the_same_words_each_signed_by_its_own() {
    // covers: [WAL-15] [WAL-7] [WAL-4]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, _heir, root) = recovery_setup(&chain, dir.path(), 6);
    let [one, two] = shared(&chain, dir.path());
    let sync_all = || {
        for w in [&owner, &one, &two] {
            chain.sync(w);
        }
    };
    let both = |units: u64| {
        assert_eq!((confirmed(&one), confirmed(&two)), (units, units));
    };

    // The vault is closed to the shared wallet's address. The shared wallet holds the owner's words,
    // and the vault's coin is not its own all the same: it signs nothing.
    let to = g(&one).receive_address().unwrap();
    let s = g(&owner)
        .vault_spend(&root, VaultAction::Close, Some(to), RATE)
        .unwrap();
    let review = g(&one).review_pslt(&s.pslt);
    assert!(review.verified);
    assert_eq!(review.own_inputs, vec![false]);
    assert_eq!(review.destinations, vec![Destination::OwnReceive]);
    assert_eq!(review.leaves_wallet, Amount::ZERO);
    assert_eq!(g(&one).sign_pslt(&mut s.pslt.clone()).unwrap(), 0);
    let paid = s.amount.units();
    send_spend(&chain, &owner, s);
    chain.mine(1);
    sync_all();
    both(paid);
    let closed = state(&owner, &root);
    assert!(closed.closed_by_owner && closed.coins == 0);
    assert_eq!(g(&one).vaults(), []);

    // The shared wallet pays the vault's address: two signatures, and none of them the owner's
    // wallet's, whose words are cosigner 0's.
    let address = treevault::address_of(&root, NET).unwrap();
    let amount = Amount::from_units(50_000_000);
    let mut p = g(&one).create_pslt(&[(address, amount)], RATE).unwrap();
    let fee = p.fee().unwrap().units();
    let review = g(&owner).review_pslt(&p);
    assert_eq!(review.own_inputs, vec![false]);
    assert!(review.destinations.contains(&Destination::OwnVault));
    let e = g(&owner).sign_pslt(&mut p.clone()).unwrap_err();
    let not_its_change = "labelled change but does not pay this wallet";
    assert!(e.to_string().contains(not_its_change), "{e}");
    assert_eq!(
        g(&one)
            .review_pslt(&p)
            .destinations
            .iter()
            .filter(|d| **d == Destination::External)
            .count(),
        1,
        "to a shared wallet the vault is someone else's"
    );
    assert_eq!(g(&one).sign_pslt(&mut p).unwrap(), 1);
    assert!(p.finalize().is_err(), "one signature of two");
    assert_eq!(g(&two).sign_pslt(&mut p).unwrap(), 1);
    chain.send(&one, &p.finalize().unwrap());
    chain.mine(1);
    sync_all();
    let left = paid - amount.units() - fee;
    both(left);
    assert_eq!(g(&owner).vault_coins(Some(&root))[0].value, amount);
}

/// One transaction that spends a coin of each: every wallet signs its own input, on a copy of its
/// own, and the copies combine.
#[test]
fn a_vaults_coin_and_a_shared_wallets_are_spent_together_from_combined_copies() {
    // covers: [WAL-15] [WAL-7] [WAL-4]
    let dir = tempfile::tempdir().unwrap();
    let chain = Chain::new(dir.path());
    let (owner, _heir, root) = recovery_setup(&chain, dir.path(), 6);
    let [one, two] = shared(&chain, dir.path());
    let all = [&owner, &one, &two];
    chain.mine_to(&g(&one).receive_address().unwrap().lock(), 1);
    chain.mine(100);
    for w in all {
        chain.sync(w);
    }
    let coin = g(&owner).vault_coins(Some(&root)).remove(0);
    let r = g(&owner).vault(&root).unwrap().clone();
    let ours = g(&one).utxos().remove(0);
    let to = g(&one).addresses(KeyChain::Receive, 5, 1).unwrap()[0]
        .1
        .lock();
    let input = |prevout| TxIn {
        prevout,
        sequence: 0xFFFF_FFFE,
        witness: Witness(Vec::new()),
    };
    let total = coin.value.units() + ours.output.value.units();
    let tx = Transaction {
        version: 2,
        inputs: vec![input(coin.outpoint), input(ours.outpoint)],
        outputs: vec![TxOut {
            value: Amount::from_units(total - 100_000),
            lock: to,
        }],
        lock_time: 0,
    };
    let vault_coin = TxOut {
        value: coin.value,
        lock: treevault::lock_of(&root),
    };
    let mut p = Pslt::new(
        ltr_wallet::genesis_hash(NET),
        tx,
        vec![vault_coin, ours.output.clone()],
        vec![None, ours.path],
        vec![OutputRole::Payment],
    )
    .unwrap();
    let branch = TreeInput {
        leaf: r.owner_leaf.clone().unwrap(),
        path: r.owner_path(),
    };
    p.set_tree_input(0, branch).unwrap();
    let mut p = g(&one).with_own_policies(p);
    let mut copies = all.map(|w| {
        let mut copy = p.clone();
        let own = g(w).review_pslt(&copy).own_inputs;
        assert_eq!(g(w).sign_pslt(&mut copy).unwrap(), 1);
        (own, copy)
    });
    assert_eq!(
        copies.each_mut().map(|(own, _)| std::mem::take(own)),
        [vec![true, false], vec![false, true], vec![false, true]]
    );
    for (_, copy) in &copies {
        assert!(p.finalize().is_err());
        p.combine(copy).unwrap();
    }
    assert_eq!((p.signatures(0), p.signatures(1)), (1, 2));
    chain.send(&owner, &p.finalize().unwrap());
    chain.mine(1);
    for w in all {
        chain.sync(w);
    }
    let units = total - 100_000;
    assert_eq!((confirmed(&one), confirmed(&two)), (units, units));
    assert_eq!(state(&owner, &root).coins, 0);
}
