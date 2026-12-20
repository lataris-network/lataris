//! Vaults in the wallet ([WAL-15], [`crate::treevault`]): the vaults it made, holds the recovery
//! key of, or watches; their coins, found while following the chain; funding, spending, renewing
//! and claiming; recovery sheets and recovery keys.
//!
//! Vault coins are not the wallet's ordinary coins ([`Wallet::is_mine`] is false for them): no
//! payment, balance or migration counts or spends them. A transaction that pays a vault's root or
//! spends one of its coins is a wallet transaction ([`Wallet::is_relevant`]), so the chain scan
//! keeps it, and [`Wallet::vault_coins`] reads the coins from those transactions.
//!
//! Meta records: `treevault/r/<root hex>` (a [`VaultRecord`]), `treevault/next` (the next owner
//! index), `treevault/rk` (the recovery key handed out) and `treevault/memokey` (the memo key,
//! derived at the first unlock where vaults are open; it reads memos, it spends nothing).

use std::collections::BTreeMap;

use ltr_crypto::hash::Hash256;
use ltr_crypto::mldsa::{PublicKey, SecretKey};
use ltr_primitives::lock::VERSION_POLICY_TREE;
use ltr_primitives::ptree::PolicyLeaf;
use ltr_primitives::{
    Address, Amount, LockKind, OutPoint, OutputLock, Transaction, TxIn, TxOut, Txid, Witness,
};
use zeroize::Zeroizing;

use super::{DUST_LIMIT, SEQUENCE_ENABLE_LOCKTIME, Wallet, WalletKind, stage_meta};
use crate::coinselect::fee_for;
use crate::error::{Result, WalletError};
use crate::pslt::{OutputRole, Pslt, TreeInput};
use crate::savings::MAX_STANDARD_WEIGHT;
use crate::store::{Batch, TxStatus};
use crate::treevault::{
    self, KEY_SEARCH, MemoFields, VaultKind, VaultRecord, VaultRole, VaultSheet,
};

const RECORD_META: &str = "treevault/r/";
const NEXT_META: &str = "treevault/next";
const RECOVERY_KEY_META: &str = "treevault/rk";
const MEMO_KEY_META: &str = "treevault/memokey";

/// The dust limit of a policy-tree output ([POL-3]).
const DUST_LIMIT_VAULT: u64 = super::swaps::DUST_LIMIT_POLICY_TREE;

/// What the wallet keeps of its vaults.
#[derive(Default)]
pub(super) struct TreeVaults {
    /// By root.
    records: BTreeMap<[u8; 32], VaultRecord>,
    /// The next owner index.
    next: u32,
    /// The recovery key index handed out.
    recovery_index: u32,
    /// The memo key, once derived.
    memo_key: Option<Zeroizing<[u8; 32]>>,
}

/// A coin of a vault.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VaultCoin {
    /// The vault's root.
    pub root: Hash256,
    /// Where it is.
    pub outpoint: OutPoint,
    /// Its value.
    pub value: Amount,
    /// The height of its block; `None` while unconfirmed.
    pub height: Option<u32>,
}

/// What a vault's coins can do now, at the wallet's synced tip.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VaultState {
    /// Every unspent coin, confirmed or not.
    pub total: Amount,
    /// Unconfirmed coins.
    pub pending: Amount,
    /// Confirmed coins.
    pub confirmed: Amount,
    /// How many unspent coins.
    pub coins: usize,
    /// A locked vault: whether its owner can spend now (the tip has reached the unlock height).
    /// A recovery vault: always true for confirmed coins (the owner spends at any time).
    pub owner_can_spend: bool,
    /// A recovery vault: the confirmed value the recovery key can claim now.
    pub claimable_now: Amount,
    /// A recovery vault: the tip height from which the recovery key can claim its first confirmed
    /// coin that is still waiting (`coin height + delay − 1`), if any is waiting.
    pub claimable_from: Option<u32>,
    /// The tip height from which every confirmed coin is claimable (the last one to open).
    pub all_claimable_from: Option<u32>,
    /// Whether any coin of it was ever seen (unspent or spent).
    pub ever_funded: bool,
}

/// Spending a vault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultAction {
    /// The owner takes every confirmed coin out (a locked vault from its unlock height).
    Close,
    /// The owner pays every confirmed coin of a recovery vault back to the same vault: the
    /// recovery key's wait starts again.
    Renew,
    /// The recovery key takes the coins that have waited the delay.
    Claim,
}

impl VaultAction {
    /// The name in the API.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Close => "close",
            Self::Renew => "renew",
            Self::Claim => "claim",
        }
    }

    /// From [`Self::name`].
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "close" => Some(Self::Close),
            "renew" => Some(Self::Renew),
            "claim" => Some(Self::Claim),
            _ => None,
        }
    }
}

/// A vault spend, built and not signed.
#[derive(Clone, Debug)]
pub struct VaultSpend {
    /// The PSLT: every input a coin of the vault with its leaf and path ([WAL-4] records 3, 4).
    pub pslt: Pslt,
    /// What it does.
    pub action: VaultAction,
    /// The coins it spends: as many as one standard transaction holds, largest first.
    pub coins: Vec<VaultCoin>,
    /// The coins that would be spent but did not fit ([`MAX_STANDARD_WEIGHT`]): the same action
    /// again takes them.
    pub left: usize,
    /// The coins left out because each is worth less than the fee of its own input at this rate.
    pub uneconomic: usize,
    /// Their value.
    pub total: Amount,
    /// The fee, at the exact signed size.
    pub fee: Amount,
    /// What arrives.
    pub amount: Amount,
    /// Where it goes (the vault's own address for a renewal).
    pub destination: Address,
}

/// A new vault, built and not yet funded.
#[derive(Clone, Debug)]
pub struct NewVault {
    /// The funding PSLT: the vault's output, its memo, change back to the wallet.
    pub pslt: Pslt,
    /// The record to keep before the funding is sent ([`Wallet::save_vault`]).
    pub record: VaultRecord,
    /// The vault's address.
    pub address: Address,
}

fn root_hex(root: &Hash256) -> String {
    hex::encode(root.as_bytes())
}

fn key_matches(leaf: &PolicyLeaf, pk: &PublicKey) -> bool {
    leaf.keys().first() == Some(pk)
}

impl Wallet {
    /// Read a vault meta record (`true` when `key` was one).
    pub(super) fn load_vault_meta(&mut self, key: &str, value: &[u8]) -> Result<bool> {
        let v = &mut self.tree_vaults;
        if key.strip_prefix(RECORD_META).is_some() {
            let r = VaultRecord::decode(value)?;
            v.records.insert(r.root.to_bytes(), r);
        } else if key == NEXT_META {
            v.next = meta_value(value)?;
        } else if key == RECOVERY_KEY_META {
            v.recovery_index = meta_value(value)?;
        } else if key == MEMO_KEY_META {
            let k: [u8; 32] = value
                .try_into()
                .map_err(|_| WalletError::Db("bad vault memo key".into()))?;
            v.memo_key = Some(Zeroizing::new(k));
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// Refused unless this wallet can have vaults here: vaults open on its network
    /// ([`treevault::check_network`]), a single-key or watch-only wallet, policy trees active.
    pub fn check_vaults(&self) -> Result<()> {
        treevault::check_network(self.network())?;
        if self.kind == WalletKind::Multisig {
            return Err(WalletError::reasoned(
                "vaults_not_multisig",
                "a multisig wallet has no vaults",
            ));
        }
        self.check_policy_tree_active()
    }

    /// Every vault, by root.
    pub fn vaults(&self) -> Vec<VaultRecord> {
        self.tree_vaults.records.values().cloned().collect()
    }

    /// The vault with `root`.
    pub fn vault(&self, root: &Hash256) -> Option<&VaultRecord> {
        self.tree_vaults.records.get(root.as_bytes())
    }

    fn vault_err(root: &Hash256) -> WalletError {
        WalletError::reasoned(
            "vault_unknown",
            format!("this wallet has no vault {}", root_hex(root)),
        )
    }

    /// The vault root `lock` pays, if it pays one of this wallet's vaults.
    fn vault_root_of(&self, out: &TxOut) -> Option<[u8; 32]> {
        self.vault_root_of_lock(&out.lock)
    }

    fn vault_root_of_lock(&self, lock: &OutputLock) -> Option<[u8; 32]> {
        if lock.version != VERSION_POLICY_TREE {
            return None;
        }
        let root: [u8; 32] = lock.program.as_slice().try_into().ok()?;
        self.tree_vaults.records.contains_key(&root).then_some(root)
    }

    /// Whether `tx` pays one of this wallet's vaults or spends one of their coins.
    pub(super) fn touches_vault(&self, tx: &Transaction) -> bool {
        if self.tree_vaults.records.is_empty() {
            return false;
        }
        tx.outputs.iter().any(|o| self.vault_root_of(o).is_some())
            || (!tx.is_coinbase()
                && tx.inputs.iter().any(|i| {
                    self.txs
                        .get(&i.prevout.txid)
                        .and_then(|r| r.tx.outputs.get(i.prevout.vout as usize))
                        .is_some_and(|o| self.vault_root_of(o).is_some())
                }))
    }

    /// The locks of every vault, for a light client's filters.
    pub(super) fn vault_locks(&self) -> Vec<OutputLock> {
        self.tree_vaults
            .records
            .values()
            .map(|r| treevault::lock_of(&r.root))
            .collect()
    }

    /// Learn the vaults whose memos `tx` carries ([WAL-15]): a restore from the words finds them
    /// in the wallet's own funding transactions. Only memos this wallet's memo key opens, bound to
    /// a policy-tree output of the same transaction, count. Returns whether it learned one. Nothing
    /// where vaults are off ([`treevault::available`]).
    pub(super) fn learn_vault_memos(
        &mut self,
        tx: &Transaction,
        height: Option<u32>,
        batch: &mut Batch,
    ) -> bool {
        if !treevault::available(self.network()) {
            return false;
        }
        let Some(key) = self.tree_vaults.memo_key.clone() else {
            return false;
        };
        let memos: Vec<&[u8]> = tx
            .outputs
            .iter()
            .filter_map(|o| match o.lock.kind() {
                LockKind::DataCarrier(d) if treevault::looks_like_memo(d) => Some(d),
                _ => None,
            })
            .collect();
        if memos.is_empty() {
            return false;
        }
        let roots: Vec<Hash256> = tx
            .outputs
            .iter()
            .filter(|o| o.lock.version == VERSION_POLICY_TREE)
            .filter_map(|o| Hash256::from_slice(&o.lock.program))
            .collect();
        let mut learned = false;
        for memo in memos {
            for root in &roots {
                if self.tree_vaults.records.contains_key(root.as_bytes()) {
                    continue;
                }
                let Some(f) = treevault::open_memo(&key, memo, root) else {
                    continue;
                };
                let created = height.or(self.synced_height()).unwrap_or(0);
                let mut record = memo_record(&f, *root, created);
                // Unlocked, the owner leaf is derived and checked now; otherwise at the next unlock.
                if let Some(seed) = self.seed_now().map(|s| Zeroizing::new(*s)) {
                    self.fill_owner_leaf(&mut record, &seed);
                }
                self.stage_vault(&record, batch);
                if f.index >= self.tree_vaults.next {
                    self.tree_vaults.next = f.index.saturating_add(1);
                    stage_meta(
                        batch,
                        NEXT_META.into(),
                        Some(self.tree_vaults.next.to_le_bytes().to_vec()),
                    );
                }
                tracing::info!(root = %root_hex(root), kind = %f.kind, "found a vault from its memo");
                learned = true;
            }
        }
        learned
    }

    /// Derive the owner leaf of an owner record that lacks it, and check it gives the root.
    fn fill_owner_leaf(&self, r: &mut VaultRecord, seed: &[u8; 64]) -> bool {
        if r.role != VaultRole::Owner || r.owner_leaf.is_some() {
            return false;
        }
        let pk = treevault::owner_key(seed, self.network(), r.index).public_key();
        let Ok(leaf) = treevault::owner_leaf(r.kind, pk, r.lock) else {
            return false;
        };
        let hash = leaf.hash();
        if treevault::root_of(&hash, r.recovery_leaf_hash.as_ref()) != r.root {
            tracing::warn!(root = %root_hex(&r.root), "a vault's owner key does not give its root");
            return false;
        }
        r.owner_leaf_hash = Some(hash);
        r.owner_leaf = Some(leaf);
        true
    }

    /// With the seed in memory (an unlock, a creation, a restore): keep the memo key, and derive
    /// the owner leaves of vaults found while locked. Nothing where vaults are off
    /// ([`treevault::available`]): no memo key is derived or written there. Should vaults be turned
    /// on there, the key is derived at the wallet's next unlock (every unlock comes here).
    pub(super) fn vaults_on_unlock(&mut self, seed: &[u8; 64], batch: &mut Batch) {
        if self.kind != WalletKind::Hd || !treevault::available(self.network()) {
            return;
        }
        if self.tree_vaults.memo_key.is_none() {
            let key = treevault::memo_key(seed, self.network());
            stage_meta(batch, MEMO_KEY_META.into(), Some(key.to_vec()));
            self.tree_vaults.memo_key = Some(key);
        }
        let missing: Vec<VaultRecord> = self
            .tree_vaults
            .records
            .values()
            .filter(|r| r.role == VaultRole::Owner && r.owner_leaf.is_none())
            .cloned()
            .collect();
        for mut r in missing {
            if self.fill_owner_leaf(&mut r, seed) {
                self.stage_vault(&r, batch);
            }
        }
    }

    fn stage_vault(&mut self, r: &VaultRecord, batch: &mut Batch) {
        stage_meta(
            batch,
            format!("{RECORD_META}{}", root_hex(&r.root)),
            Some(r.encode()),
        );
        self.tree_vaults
            .records
            .insert(r.root.to_bytes(), r.clone());
    }

    /// The unspent coins of every vault, or of the vault with `root`, oldest first.
    pub fn vault_coins(&self, root: Option<&Hash256>) -> Vec<VaultCoin> {
        let spent: std::collections::HashSet<OutPoint> = self
            .txs
            .values()
            .filter(|r| Self::is_active(r) && !r.tx.is_coinbase())
            .flat_map(|r| r.tx.inputs.iter().map(|i| i.prevout))
            .collect();
        let mut out = Vec::new();
        for r in self.txs.values().filter(|r| Self::is_active(r)) {
            let txid = r.tx.txid();
            let height = match r.status {
                TxStatus::Confirmed { height, .. } => Some(height),
                _ => None,
            };
            for (vout, o) in r.tx.outputs.iter().enumerate() {
                let Some(found) = self.vault_root_of(o) else {
                    continue;
                };
                if root.is_some_and(|want| want.as_bytes() != &found) {
                    continue;
                }
                let outpoint = OutPoint::new(txid, u32::try_from(vout).unwrap_or(u32::MAX));
                if spent.contains(&outpoint) {
                    continue;
                }
                out.push(VaultCoin {
                    root: Hash256::from_bytes(found),
                    outpoint,
                    value: o.value,
                    height,
                });
            }
        }
        out.sort_by_key(|c| {
            (
                c.height.unwrap_or(u32::MAX),
                c.outpoint.txid,
                c.outpoint.vout,
            )
        });
        out
    }

    /// Whether any transaction of the wallet ever paid the vault with `root`.
    fn vault_ever_funded(&self, root: &Hash256) -> bool {
        self.txs.values().any(|r| {
            r.tx.outputs
                .iter()
                .any(|o| o.lock.version == VERSION_POLICY_TREE && o.lock.program == root.as_bytes())
        })
    }

    /// What the vault `r`'s coins can do at the synced tip.
    pub fn vault_state(&self, r: &VaultRecord) -> VaultState {
        let tip = self.synced_height().unwrap_or(0);
        let mut s = VaultState {
            ever_funded: self.vault_ever_funded(&r.root),
            ..VaultState::default()
        };
        let add = |a: Amount, b: Amount| a.checked_add(b).unwrap_or(Amount::MAX_MONEY);
        for c in self.vault_coins(Some(&r.root)) {
            s.coins += 1;
            s.total = add(s.total, c.value);
            let Some(h) = c.height else {
                s.pending = add(s.pending, c.value);
                continue;
            };
            s.confirmed = add(s.confirmed, c.value);
            if r.kind == VaultKind::Recovery {
                let from = h.saturating_add(r.lock).saturating_sub(1);
                if tip >= from {
                    s.claimable_now = add(s.claimable_now, c.value);
                } else {
                    s.claimable_from = Some(s.claimable_from.map_or(from, |f| f.min(from)));
                }
                s.all_claimable_from = Some(s.all_claimable_from.map_or(from, |f| f.max(from)));
            }
        }
        s.owner_can_spend = match r.kind {
            VaultKind::Locked => tip >= r.lock,
            VaultKind::Recovery => true,
        };
        s
    }

    /// The smallest amount a new vault of `kind` with `lock` takes: the policy-tree dust limit
    /// plus the fee of spending its one coin by its heaviest branch at twice `fee_rate` (at least
    /// 1 unit/vB), so that what a close, a renewal or a claim leaves is never below the dust limit
    /// even when fees have risen.
    pub fn min_vault_amount(&self, kind: VaultKind, lock: u32, fee_rate: u64) -> Amount {
        let weight = one_coin_spend_weight(self.params.genesis_hash, kind, lock);
        let rate = fee_rate.max(1).saturating_mul(2);
        Amount::from_units(DUST_LIMIT_VAULT.saturating_add(fee_for(weight, rate)))
    }

    fn check_vault_amount(
        &self,
        kind: VaultKind,
        lock: u32,
        amount: Amount,
        fee_rate: u64,
    ) -> Result<()> {
        let min = self.min_vault_amount(kind, lock, fee_rate);
        if amount < min {
            return Err(WalletError::reasoned(
                "vault_amount_too_small",
                format!("a vault of {amount} could never be spent: the smallest vault holds {min}"),
            )
            .with_arg("min_units", min.units()));
        }
        Ok(())
    }

    /// Build a new vault: its owner key is the next unused vault key, its funding pays `amount`
    /// to it with the memo beside it. `lock` is the unlock height (locked) or the delay in blocks
    /// (recovery); `recovery` the recovery key (recovery only). Needs the wallet unlocked.
    pub fn create_tree_vault(
        &mut self,
        kind: VaultKind,
        amount: Amount,
        lock: u32,
        recovery: Option<PublicKey>,
        fee_rate: u64,
    ) -> Result<NewVault> {
        self.check_vaults()?;
        if self.kind != WalletKind::Hd {
            return Err(WalletError::WatchOnly);
        }
        treevault::check_terms(kind, lock)?;
        let tip = self.synced_height().ok_or_else(|| {
            WalletError::reasoned("wallet_not_synced", "the wallet has not synced yet")
        })?;
        if kind == VaultKind::Locked && lock <= tip {
            return Err(WalletError::reasoned(
                "vault_height_passed",
                format!(
                    "block {lock} is already in the chain (the tip is {tip}): choose a later height"
                ),
            )
            .with_arg("tip", u64::from(tip)));
        }
        self.check_vault_amount(kind, lock, amount, fee_rate)?;
        let seed = self.seed().ok_or(WalletError::Locked)?;
        if self.tree_vaults.memo_key.is_none() {
            let mut batch = Batch::default();
            self.vaults_on_unlock(&seed, &mut batch);
            self.store.commit(&batch)?;
        }
        let key = self
            .tree_vaults
            .memo_key
            .clone()
            .ok_or(WalletError::Locked)?;
        let index = self.tree_vaults.next;
        let owner = treevault::owner_key(&seed, self.network(), index).public_key();
        let owner_leaf = treevault::owner_leaf(kind, owner, lock)?;
        let recovery_leaf = match (kind, recovery) {
            (VaultKind::Recovery, Some(k)) => Some(treevault::recovery_leaf(k, lock)?),
            (VaultKind::Recovery, None) => {
                return Err(WalletError::reasoned(
                    "vault_recovery_key_missing",
                    "a recovery vault needs the recovery key",
                ));
            }
            (VaultKind::Locked, _) => None,
        };
        let sheet = VaultSheet {
            network: self.network(),
            kind,
            lock,
            created_height: tip,
            owner_leaf,
            recovery_leaf,
        };
        let root = sheet.root();
        let fields = MemoFields {
            index,
            kind,
            lock,
            recovery_leaf_hash: sheet
                .recovery_leaf
                .as_ref()
                .map_or([0; 32], |l| l.hash().to_bytes()),
        };
        let memo = treevault::seal_memo(&key, treevault::random_nonce()?, &fields, &root);
        let pslt = self.create_tree_funding_pslt(&root.to_bytes(), amount, &memo, fee_rate)?;
        let address = treevault::address_of(&root, self.network())
            .ok_or_else(|| WalletError::Invalid("no address for the vault".into()))?;
        Ok(NewVault {
            pslt,
            record: VaultRecord::from_sheet(&sheet, VaultRole::Owner, index),
            address,
        })
    }

    /// The funding a new vault of `kind` paying `amount` would have, without the keys: the same
    /// checks as [`Self::create_tree_vault`] and a PSLT of the same size (another root, a memo of
    /// the same length), for a plan shown before the password is asked for.
    pub fn plan_tree_vault(
        &mut self,
        kind: VaultKind,
        amount: Amount,
        lock: u32,
        recovery: Option<&PublicKey>,
        fee_rate: u64,
    ) -> Result<Pslt> {
        self.check_vaults()?;
        if self.kind != WalletKind::Hd {
            return Err(WalletError::WatchOnly);
        }
        treevault::check_terms(kind, lock)?;
        let tip = self.synced_height().ok_or_else(|| {
            WalletError::reasoned("wallet_not_synced", "the wallet has not synced yet")
        })?;
        if kind == VaultKind::Locked && lock <= tip {
            return Err(WalletError::reasoned(
                "vault_height_passed",
                format!(
                    "block {lock} is already in the chain (the tip is {tip}): choose a later height"
                ),
            )
            .with_arg("tip", u64::from(tip)));
        }
        self.check_vault_amount(kind, lock, amount, fee_rate)?;
        if kind == VaultKind::Recovery && recovery.is_none() {
            return Err(WalletError::reasoned(
                "vault_recovery_key_missing",
                "a recovery vault needs the recovery key",
            ));
        }
        let memo = [treevault::MEMO_VERSION; treevault::MEMO_LEN];
        self.create_tree_funding_pslt(&[0x5a; 32], amount, &memo, fee_rate)
    }

    /// Keep `record` (before its funding is sent, so the scan knows its coins) and count its index
    /// as used.
    pub fn save_vault(&mut self, record: &VaultRecord) -> Result<()> {
        let mut batch = Batch::default();
        self.stage_vault(record, &mut batch);
        if record.role == VaultRole::Owner && record.index >= self.tree_vaults.next {
            self.tree_vaults.next = record.index.saturating_add(1);
            stage_meta(
                &mut batch,
                NEXT_META.into(),
                Some(self.tree_vaults.next.to_le_bytes().to_vec()),
            );
        }
        self.store.commit(&batch)
    }

    /// Forget the vault with `root` if nothing ever paid it (its funding was never sent). Its
    /// owner index stays used.
    pub fn forget_unfunded_vault(&mut self, root: &Hash256) -> Result<bool> {
        if self.vault(root).is_none() || self.vault_ever_funded(root) {
            return Ok(false);
        }
        let mut batch = Batch::default();
        stage_meta(&mut batch, format!("{RECORD_META}{}", root_hex(root)), None);
        self.store.commit(&batch)?;
        self.tree_vaults.records.remove(root.as_bytes());
        Ok(true)
    }

    /// Name the vault with `root`.
    pub fn set_vault_label(&mut self, root: &Hash256, label: &str) -> Result<()> {
        crate::payreq::check_text("label", label)?;
        let mut r = self
            .vault(root)
            .cloned()
            .ok_or_else(|| Self::vault_err(root))?;
        label.clone_into(&mut r.label);
        let mut batch = Batch::default();
        self.stage_vault(&r, &mut batch);
        self.store.commit(&batch)
    }

    /// The leaf and path this wallet spends the vault `r` with for `action`.
    fn spend_branch(&mut self, r: &VaultRecord, action: VaultAction) -> Result<TreeInput> {
        match action {
            VaultAction::Close | VaultAction::Renew => {
                if r.role == VaultRole::Recovery {
                    return Err(WalletError::reasoned(
                        "vault_not_owner",
                        "this wallet holds the recovery key of this vault, not the owner's key: it can only claim",
                    ));
                }
                if action == VaultAction::Renew && r.kind != VaultKind::Recovery {
                    return Err(WalletError::reasoned(
                        "vault_renew_locked",
                        "only a recovery vault is renewed",
                    ));
                }
                let mut r = r.clone();
                if r.owner_leaf.is_none() {
                    let seed = self.seed().ok_or(WalletError::Locked)?;
                    if self.fill_owner_leaf(&mut r, &seed) {
                        self.save_vault(&r)?;
                    }
                }
                let leaf = r.owner_leaf.clone().ok_or(WalletError::Locked)?;
                Ok(TreeInput {
                    leaf,
                    path: r.owner_path(),
                })
            }
            VaultAction::Claim => {
                if r.role != VaultRole::Recovery {
                    return Err(WalletError::reasoned(
                        "vault_not_recovery",
                        "only the wallet that holds the recovery key claims this vault",
                    ));
                }
                let (Some(leaf), Some(path)) = (r.recovery_leaf.clone(), r.recovery_path()) else {
                    return Err(WalletError::reasoned(
                        "vault_sheet_needed",
                        "import the vault's recovery sheet first",
                    ));
                };
                Ok(TreeInput { leaf, path })
            }
        }
    }

    /// Build the spend of the vault with `root` for `action`, at `fee_rate`, to `destination`
    /// (default: a new receive address of this wallet; a renewal pays the vault itself). Only
    /// confirmed coins are spent: for a claim, those that have waited the delay. Not signed.
    #[allow(clippy::too_many_lines)] // one spend, built and sized in one place
    pub fn vault_spend(
        &mut self,
        root: &Hash256,
        action: VaultAction,
        destination: Option<Address>,
        fee_rate: u64,
    ) -> Result<VaultSpend> {
        self.check_vaults()?;
        if fee_rate == 0 || fee_rate > crate::pslt::MAX_FEE_RATE {
            return Err(WalletError::fee_rate_range(crate::pslt::MAX_FEE_RATE));
        }
        let r = self
            .vault(root)
            .cloned()
            .ok_or_else(|| Self::vault_err(root))?;
        let tip = self.synced_height().ok_or_else(|| {
            WalletError::reasoned("wallet_not_synced", "the wallet has not synced yet")
        })?;
        let tree = self.spend_branch(&r, action)?;
        if r.kind == VaultKind::Locked && tip < r.lock {
            return Err(WalletError::reasoned(
                "vault_locked",
                format!(
                    "this vault is locked until block {} (the tip is {tip})",
                    r.lock
                ),
            )
            .with_arg("height", u64::from(r.lock)));
        }
        let eligible: Vec<VaultCoin> = self
            .vault_coins(Some(root))
            .into_iter()
            .filter(|c| match (c.height, action) {
                (None, _) => false,
                (Some(h), VaultAction::Claim) => tip >= h.saturating_add(r.lock).saturating_sub(1),
                (Some(_), _) => true,
            })
            .collect();
        if eligible.is_empty() {
            let state = self.vault_state(&r);
            return Err(match (action, state.claimable_from) {
                (VaultAction::Claim, Some(from)) => WalletError::reasoned(
                    "vault_not_claimable_yet",
                    format!(
                        "the recovery key can claim this vault from block {from} (the tip is {tip})"
                    ),
                )
                .with_arg("height", u64::from(from)),
                _ if state.pending > Amount::ZERO => WalletError::reasoned(
                    "vault_unconfirmed",
                    "this vault's coins are not confirmed yet",
                ),
                _ => WalletError::reasoned("vault_empty", "this vault holds no coins"),
            });
        }
        let (dest_lock, destination, dust) = if action == VaultAction::Renew {
            let a = treevault::address_of(root, self.network())
                .ok_or_else(|| WalletError::Invalid("no address for the vault".into()))?;
            (a.lock(), a, DUST_LIMIT_VAULT)
        } else {
            let a = match destination {
                Some(a) => {
                    if a.network() != self.network() {
                        return Err(WalletError::Invalid(format!(
                            "{a} is not a {} address",
                            self.network().name()
                        )));
                    }
                    a
                }
                None => self.receive_address()?,
            };
            let dust = if a.kind() == ltr_primitives::AddressKind::PolicyTree {
                DUST_LIMIT_VAULT
            } else {
                DUST_LIMIT
            };
            (a.lock(), a, dust)
        };
        let sequence = match action {
            VaultAction::Claim => r.lock,
            _ => SEQUENCE_ENABLE_LOCKTIME,
        };
        let genesis = self.params.genesis_hash;
        let vault_lock = treevault::lock_of(root);
        // The spend of `coins` paying `value`: every input a coin of the vault on the same branch.
        let build = |coins: &[VaultCoin], value: Amount| -> Result<Pslt> {
            let tx = Transaction {
                version: 2,
                inputs: coins
                    .iter()
                    .map(|c| TxIn {
                        prevout: c.outpoint,
                        sequence,
                        witness: Witness(Vec::new()),
                    })
                    .collect(),
                outputs: vec![TxOut {
                    value,
                    lock: dest_lock.clone(),
                }],
                lock_time: u64::from(tip),
            };
            let spent = coins
                .iter()
                .map(|c| TxOut {
                    value: c.value,
                    lock: vault_lock.clone(),
                })
                .collect();
            let mut p = Pslt::new(
                genesis,
                tx,
                spent,
                vec![None; coins.len()],
                vec![OutputRole::Payment],
            )?;
            for i in 0..coins.len() {
                p.set_tree_input(i, tree.clone())?;
            }
            Ok(p)
        };
        let (coins, left, uneconomic) = select_vault_coins(eligible, fee_rate, |c| {
            build(c, Amount::ZERO).map(|p| p.signed_weight())
        })?;
        let total = Amount::checked_sum(coins.iter().map(|c| c.value))
            .ok_or_else(|| WalletError::Invalid("vault total overflows".into()))?;
        let weight = build(&coins, total)?.signed_weight();
        let fee = Amount::from_units(fee_for(weight, fee_rate));
        let amount = total
            .checked_sub(fee)
            .filter(|a| a.units() >= dust)
            .ok_or_else(|| {
                WalletError::reasoned(
                    "amount_below_dust",
                    format!("after the fee of {fee} what is left is below the dust limit of {dust} units"),
                )
                .with_arg("dust", dust)
            })?;
        let pslt = build(&coins, amount)?;
        Ok(VaultSpend {
            pslt,
            action,
            coins,
            left,
            uneconomic,
            total,
            fee,
            amount,
            destination,
        })
    }

    /// The vault record, branch and key role of input `i` of `pslt`, when it spends one of this
    /// wallet's vaults by a leaf and path that rebuild the coin's root.
    fn vault_branch_of(&self, pslt: &Pslt, i: usize) -> Option<(&VaultRecord, TreeInput)> {
        let spent = pslt.spent.get(i)?;
        let root = self.vault_root_of(spent)?;
        let tree = pslt.tree_inputs.get(i).cloned().flatten()?;
        (tree.root()?.to_bytes() == root).then_some(())?;
        Some((self.tree_vaults.records.get(&root)?, tree))
    }

    /// The key this wallet signs input `i` of `pslt` with: the owner key on the owner's leaf, the
    /// recovery key on the recovery leaf, each derived from `seed` and found in the leaf the PSLT
    /// spends by ([PT-LEAF]: the leaf is rebuilt from the key and the vault's terms, so its hash
    /// matches only when the key is this wallet's). Nothing for any other input.
    fn vault_key_for(&self, pslt: &Pslt, i: usize, seed: &[u8; 64]) -> Option<SecretKey> {
        if self.kind != WalletKind::Hd {
            return None;
        }
        let (r, tree) = self.vault_branch_of(pslt, i)?;
        let net = self.network();
        let (key, leaf) = match r.role {
            VaultRole::Owner => {
                let key = treevault::owner_key(seed, net, r.index);
                let leaf = treevault::owner_leaf(r.kind, key.public_key(), r.lock).ok()?;
                (key, leaf)
            }
            VaultRole::Recovery => {
                let key = treevault::recovery_key(seed, net, r.index);
                let leaf = treevault::recovery_leaf(key.public_key(), r.lock).ok()?;
                (key, leaf)
            }
            VaultRole::Watch => return None,
        };
        (leaf.hash() == tree.leaf.hash() && key_matches(&tree.leaf, &key.public_key()))
            .then_some(key)
    }

    /// Whether input `i` of `pslt` spends a coin of one of this wallet's vaults that it signs:
    /// with `seed`, exactly the inputs [`Self::sign_vault_input`] signs; without, judged by the
    /// records alone (the branch is the one the record holds for its role). A watch-only wallet's
    /// vault input counts as its own: counted, its value is shown leaving the wallet unless an
    /// output of the wallet's own takes it back, which never understates what leaves.
    pub(super) fn vault_input_is_own(
        &self,
        pslt: &Pslt,
        i: usize,
        seed: Option<&[u8; 64]>,
    ) -> bool {
        if let Some(seed) = seed {
            return self.vault_key_for(pslt, i, seed).is_some();
        }
        self.vault_branch_of(pslt, i).is_some_and(|(r, tree)| {
            let hash = Some(tree.leaf.hash());
            match r.role {
                VaultRole::Owner | VaultRole::Watch => hash == r.owner_leaf_hash,
                VaultRole::Recovery => hash == r.recovery_leaf_hash,
            }
        })
    }

    /// Whether `lock` pays a vault this wallet owns: with `seed`, one whose owner leaf the seed
    /// derives again and whose root it gives; without, by the records, and only an owner's record.
    /// A watch-only wallet's vault (`role: watch`) is never its own output: it takes any sheet,
    /// having no key to check one against, so a payment to a vault it follows leaves the wallet in
    /// its review. Its inputs are counted as its own ([`Self::vault_input_is_own`]), so that what
    /// leaves the wallet is never understated either way.
    pub(super) fn output_is_own_vault(&self, lock: &OutputLock, seed: Option<&[u8; 64]>) -> bool {
        let Some(r) = self
            .vault_root_of_lock(lock)
            .and_then(|root| self.tree_vaults.records.get(&root))
        else {
            return false;
        };
        match seed {
            Some(seed) => {
                self.kind == WalletKind::Hd
                    && r.role == VaultRole::Owner
                    && treevault::owner_leaf(
                        r.kind,
                        treevault::owner_key(seed, self.network(), r.index).public_key(),
                        r.lock,
                    )
                    .is_ok_and(|leaf| {
                        treevault::root_of(&leaf.hash(), r.recovery_leaf_hash.as_ref()) == r.root
                    })
            }
            None => r.role == VaultRole::Owner,
        }
    }

    /// Sign input `i` of `pslt`, a vault's coin, with this wallet's key for its branch
    /// ([PT-SIG]), under the rules of the next block. Returns whether it signed.
    pub(super) fn sign_vault_input(
        &self,
        pslt: &mut Pslt,
        i: usize,
        seed: &[u8; 64],
    ) -> Result<bool> {
        let Some(key) = self.vault_key_for(pslt, i, seed) else {
            return Ok(false);
        };
        let next = self.synced_height().map_or(0, |h| h.saturating_add(1));
        pslt.sign_tree_input(i, &key, self.params.witness_rules(next))?;
        Ok(true)
    }

    /// The recovery sheet of the vault with `root`. An owner restored from the words alone has
    /// no recovery leaf for a recovery vault: the sheet printed at its creation is needed then.
    pub fn vault_sheet(&mut self, root: &Hash256) -> Result<VaultSheet> {
        self.check_vaults()?;
        let mut r = self
            .vault(root)
            .cloned()
            .ok_or_else(|| Self::vault_err(root))?;
        if r.owner_leaf.is_none() {
            let seed = self.seed().ok_or(WalletError::Locked)?;
            if self.fill_owner_leaf(&mut r, &seed) {
                self.save_vault(&r)?;
            }
        }
        r.sheet(self.network()).ok_or_else(|| {
            WalletError::reasoned(
                "vault_sheet_unavailable",
                "this wallet does not know the recovery key of this vault (it was restored from \
                 the recovery words): import the sheet printed when the vault was made",
            )
        })
    }

    /// The recovery key this wallet gives to someone else's vault: the same one until `fresh`.
    /// Returns its text form and index. Needs the wallet unlocked.
    pub fn vault_recovery_key(&mut self, fresh: bool) -> Result<(String, u32, PublicKey)> {
        self.check_vaults()?;
        if self.kind != WalletKind::Hd {
            return Err(WalletError::WatchOnly);
        }
        let seed = self.seed().ok_or(WalletError::Locked)?;
        if fresh {
            let next = self
                .tree_vaults
                .recovery_index
                .checked_add(1)
                .ok_or_else(|| WalletError::Invalid("no recovery key index left".into()))?;
            let mut batch = Batch::default();
            stage_meta(
                &mut batch,
                RECOVERY_KEY_META.into(),
                Some(next.to_le_bytes().to_vec()),
            );
            self.store.commit(&batch)?;
            self.tree_vaults.recovery_index = next;
        }
        let index = self.tree_vaults.recovery_index;
        let pk = treevault::recovery_key(&seed, self.network(), index).public_key();
        Ok((
            treevault::encode_recovery_key(self.network(), index, &pk),
            index,
            pk,
        ))
    }

    /// Import a vault's sheet: as the recovery key's holder (the sheet's recovery key is one this
    /// wallet derives), as the owner (its owner key is: the sheet completes a vault restored from
    /// the words), or, in a watch-only wallet, to follow it. A new vault's coins may be in blocks
    /// already scanned: the wallet then scans again from the sheet's height (lowering its birth
    /// height if needed). Returns the record and that height when it rescans.
    pub fn import_vault_sheet(&mut self, sheet: &VaultSheet) -> Result<(VaultRecord, Option<u32>)> {
        self.check_vaults()?;
        if sheet.network != self.network() {
            return Err(WalletError::reasoned(
                "vault_sheet_network",
                "this vault sheet is for another network",
            ));
        }
        let root = sheet.root();
        let (role, index) = match self.kind {
            WalletKind::WatchOnly => (VaultRole::Watch, 0),
            WalletKind::Hd => {
                let seed = self.seed().ok_or(WalletError::Locked)?;
                self.find_sheet_key(sheet, &seed).ok_or_else(|| {
                    WalletError::reasoned(
                        "vault_sheet_not_ours",
                        "neither key on this vault sheet belongs to this wallet",
                    )
                })?
            }
            WalletKind::Multisig => {
                return Err(WalletError::reasoned(
                    "vaults_not_multisig",
                    "a multisig wallet has no vaults",
                ));
            }
        };
        if let Some(old) = self.vault(&root).cloned() {
            // Known: fill in what it lacked (the recovery leaf of a vault restored from words).
            let mut r = old;
            if r.recovery_leaf.is_none() {
                r.recovery_leaf.clone_from(&sheet.recovery_leaf);
            }
            if r.owner_leaf.is_none() {
                r.owner_leaf = Some(sheet.owner_leaf.clone());
                r.owner_leaf_hash = Some(sheet.owner_leaf.hash());
            }
            self.save_vault(&r)?;
            return Ok((r, None));
        }
        let record = VaultRecord::from_sheet(sheet, role, index);
        let mut batch = Batch::default();
        self.stage_vault(&record, &mut batch);
        if role == VaultRole::Owner && index >= self.tree_vaults.next {
            self.tree_vaults.next = index.saturating_add(1);
            stage_meta(
                &mut batch,
                NEXT_META.into(),
                Some(self.tree_vaults.next.to_le_bytes().to_vec()),
            );
        }
        let from = sheet.created_height;
        let mut rescan = None;
        if from < self.birth {
            self.birth = from;
            batch
                .meta
                .push(("birth".into(), from.to_le_bytes().to_vec()));
        }
        if self.synced_height().is_some_and(|h| h >= from) {
            self.stage_rollback(from.checked_sub(1), &mut batch);
            rescan = Some(from);
        }
        self.store.commit(&batch)?;
        Ok((record, rescan))
    }

    /// Which of this wallet's keys `sheet` holds: its recovery key, or its owner key.
    fn find_sheet_key(&self, sheet: &VaultSheet, seed: &[u8; 64]) -> Option<(VaultRole, u32)> {
        let net = self.network();
        if let Some(k) = sheet.recovery_key() {
            let end = self.tree_vaults.recovery_index.saturating_add(KEY_SEARCH);
            if let Some(j) =
                (0..=end).find(|j| treevault::recovery_key(seed, net, *j).public_key() == *k)
            {
                return Some((VaultRole::Recovery, j));
            }
        }
        let k = sheet.owner_key()?;
        let end = self.tree_vaults.next.saturating_add(KEY_SEARCH);
        (0..=end)
            .find(|i| treevault::owner_key(seed, net, *i).public_key() == *k)
            .map(|i| (VaultRole::Owner, i))
    }

    /// The transactions of the wallet that pay or spend the vault with `root`, newest first.
    pub fn vault_transactions(&self, root: &Hash256) -> Vec<Txid> {
        let mut out: Vec<(u32, Txid)> = self
            .txs
            .values()
            .filter(|r| r.status != TxStatus::Dropped)
            .filter(|r| {
                r.tx.outputs
                    .iter()
                    .any(|o| self.vault_root_of(o) == Some(root.to_bytes()))
                    || r.tx.inputs.iter().any(|i| {
                        self.txs
                            .get(&i.prevout.txid)
                            .and_then(|p| p.tx.outputs.get(i.prevout.vout as usize))
                            .is_some_and(|o| self.vault_root_of(o) == Some(root.to_bytes()))
                    })
            })
            .map(|r| {
                let h = match r.status {
                    TxStatus::Confirmed { height, .. } => height,
                    _ => u32::MAX,
                };
                (h, r.tx.txid())
            })
            .collect();
        out.sort_unstable_by(|a, b| b.cmp(a));
        out.into_iter().map(|(_, t)| t).collect()
    }
}

/// The signed weight of a spend of one vault coin by its heaviest branch, to the heavier of a
/// policy-tree output (a renewal) and an ordinary one; keys of the right size stand in for the
/// vault's own, which the weight does not depend on.
fn one_coin_spend_weight(genesis: ltr_primitives::BlockHash, kind: VaultKind, lock: u32) -> u64 {
    // About the weight of such a spend, for terms no leaf can be made of (refused anyway).
    const FALLBACK: u64 = 8_000;
    let owner = SecretKey::from_seed(&[0x11; 32]).public_key();
    let recovery = SecretKey::from_seed(&[0x22; 32]).public_key();
    let Ok(owner_leaf) = treevault::owner_leaf(kind, owner.clone(), lock) else {
        return FALLBACK;
    };
    let branches: Vec<TreeInput> = match kind {
        VaultKind::Locked => vec![TreeInput {
            leaf: owner_leaf,
            path: Vec::new(),
        }],
        VaultKind::Recovery => {
            let Ok(recovery_leaf) = treevault::recovery_leaf(recovery, lock) else {
                return FALLBACK;
            };
            vec![
                TreeInput {
                    path: vec![recovery_leaf.hash()],
                    leaf: owner_leaf.clone(),
                },
                TreeInput {
                    path: vec![owner_leaf.hash()],
                    leaf: recovery_leaf,
                },
            ]
        }
    };
    let ordinary = OutputLock::p2pqh(&owner);
    let mut heaviest = 0;
    for tree in branches {
        let Some(root) = tree.root() else {
            return FALLBACK;
        };
        for to in [treevault::lock_of(&root), ordinary.clone()] {
            let tx = Transaction {
                version: 2,
                inputs: vec![TxIn {
                    prevout: OutPoint::new(Txid(Hash256::from_bytes([0; 32])), 0),
                    sequence: lock,
                    witness: Witness(Vec::new()),
                }],
                outputs: vec![TxOut {
                    value: Amount::ZERO,
                    lock: to,
                }],
                lock_time: 0,
            };
            let spent = vec![TxOut {
                value: Amount::ZERO,
                lock: treevault::lock_of(&root),
            }];
            let weight = Pslt::new(genesis, tx, spent, vec![None], vec![OutputRole::Payment])
                .and_then(|mut p| {
                    p.set_tree_input(0, tree.clone())?;
                    Ok(p.signed_weight())
                })
                .unwrap_or(FALLBACK);
            heaviest = heaviest.max(weight);
        }
    }
    heaviest
}

/// Choose the coins of a vault spend from `eligible` (oldest first): the coins worth more than
/// their own input's fee at `fee_rate`, largest first, as many as keep the signed spend within
/// [`MAX_STANDARD_WEIGHT`] (`weight_of` sizes a spend of some coins). Returns the coins, how many
/// worth spending did not fit, and how many were left out as worth less than their fee. With no
/// coin worth its fee, the largest one alone (the spend's own dust check then refuses it).
fn select_vault_coins(
    eligible: Vec<VaultCoin>,
    fee_rate: u64,
    weight_of: impl Fn(&[VaultCoin]) -> Result<u64>,
) -> Result<(Vec<VaultCoin>, usize, usize)> {
    let one = weight_of(eligible.get(..1).unwrap_or(&[]))?;
    let per_input = match eligible.get(..2) {
        Some(two) => weight_of(two)?.saturating_sub(one).max(1),
        None => one,
    };
    let input_fee = fee_for(per_input, fee_rate);
    let (mut worth, dust): (Vec<VaultCoin>, Vec<VaultCoin>) = eligible
        .into_iter()
        .partition(|c| c.value.units() > input_fee);
    let uneconomic = dust.len();
    if worth.is_empty() {
        let largest = dust.into_iter().max_by_key(|c| c.value);
        return Ok((
            largest.into_iter().collect(),
            0,
            uneconomic.saturating_sub(1),
        ));
    }
    // Stable: equal values stay oldest first.
    worth.sort_by_key(|c| std::cmp::Reverse(c.value));
    let room = MAX_STANDARD_WEIGHT.saturating_sub(one) / per_input;
    let mut n = worth.len().min(
        usize::try_from(room)
            .unwrap_or(usize::MAX)
            .saturating_add(1),
    );
    while n > 1 && weight_of(worth.get(..n).unwrap_or(&[]))? > MAX_STANDARD_WEIGHT {
        n -= 1;
    }
    let left = worth.len() - n;
    worth.truncate(n);
    Ok((worth, left, uneconomic))
}

/// The record of a vault found from its memo: the owner's, with the owner leaf still to derive.
fn memo_record(f: &MemoFields, root: Hash256, created: u32) -> VaultRecord {
    let recovery =
        (f.kind == VaultKind::Recovery).then(|| Hash256::from_bytes(f.recovery_leaf_hash));
    VaultRecord {
        role: VaultRole::Owner,
        kind: f.kind,
        index: f.index,
        lock: f.lock,
        created_height: created,
        root,
        // A locked vault's root is its owner leaf's hash.
        owner_leaf_hash: (f.kind == VaultKind::Locked).then_some(root),
        recovery_leaf_hash: recovery,
        owner_leaf: None,
        recovery_leaf: None,
        label: String::new(),
    }
}

fn meta_value(value: &[u8]) -> Result<u32> {
    <[u8; 4]>::try_from(value)
        .map(u32::from_le_bytes)
        .map_err(|_| WalletError::Db("bad vault counter".into()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use ltr_primitives::Network;

    use super::*;
    use crate::file::KdfParams;
    use crate::{Mnemonic, WalletOptions};

    const PW: &str = "test password";

    fn holds_memo_key(w: &Wallet) -> bool {
        w.tree_vaults.memo_key.is_some()
            || w.store
                .load()
                .unwrap()
                .meta
                .iter()
                .any(|(k, _)| k == MEMO_KEY_META)
    }

    #[test]
    fn a_wallet_where_vaults_are_off_derives_and_keeps_no_memo_key() {
        // covers: [WAL-15]
        let dir = tempfile::tempdir().unwrap();
        let opts = WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            lookahead: 25,
            allow_weak_kdf: true,
            encrypt_db: false,
        };
        let words = Mnemonic::from_entropy(&[1; 32]);
        for net in [Network::Main, Network::Regtest] {
            let path = dir.path().join(net.name());
            let mut w = Wallet::create(&path, net, PW, &words, "", 0, opts).unwrap();
            w.lock();
            w.unlock(PW, None).unwrap();
            assert_eq!(
                holds_memo_key(&w),
                treevault::available(net),
                "{}",
                net.name()
            );
            drop(w);
            // Read again from the database alone.
            let w = Wallet::open(&path, net, opts).unwrap();
            assert_eq!(
                holds_memo_key(&w),
                treevault::available(net),
                "{}",
                net.name()
            );
        }
    }
}
