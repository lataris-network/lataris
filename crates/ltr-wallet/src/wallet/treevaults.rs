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
//! derived at the first unlock where vaults are open; it reads memos, it spends nothing) and
//! `treevault/scan` (the one-time vault scan, [`super::vaultscan`]).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};

use ltr_crypto::hash::Hash256;
use ltr_crypto::mldsa::{PublicKey, SecretKey};
use ltr_primitives::lock::VERSION_POLICY_TREE;
use ltr_primitives::ptree::{self, PolicyLeaf};
use ltr_primitives::{
    Address, Amount, LockKind, OutPoint, OutputLock, Transaction, TxIn, TxOut, Txid, Witness,
};
use zeroize::Zeroizing;

use super::vaultchoice::{Evicted, Offer, Unconfirmed, WaitingSpend};
use super::{DUST_LIMIT, SEQUENCE_ENABLE_LOCKTIME, Wallet, WalletKind, stage_meta};
use crate::coinselect::fee_for;
use crate::error::{Result, WalletError};
use crate::fees::FeeLimits;
use crate::pslt::{MAX_FEE_RATE, OutputRole, Pslt, TreeInput};
use crate::store::{Batch, TxRecord, TxStatus};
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
    pub(super) records: BTreeMap<[u8; 32], VaultRecord>,
    /// The next owner index.
    next: u32,
    /// The recovery key index handed out.
    recovery_index: u32,
    /// The memo key, once derived.
    pub(super) memo_key: Option<Zeroizing<[u8; 32]>>,
    /// The one-time vault scan ([`super::vaultscan`]), once recorded.
    pub(super) scan: Option<super::vaultscan::VaultScan>,
    /// The block that scan could not read at the last sync.
    pub(super) scan_stopped: Option<u32>,
    /// What was known of the vaults when the wallet began to read its blocks again
    /// ([`super::reread`]).
    pub(super) reread: super::reread::Reread,
    /// Transactions of the mempool that the sync has looked at while it reads those blocks.
    pub(super) looked: HashSet<Txid>,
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
    /// A block reward paid to the vault's address: the tip height from which it can be spent at
    /// all ([BLK-10]). `None` for any other coin.
    pub matures_from: Option<u32>,
}

impl VaultCoin {
    /// Whether the chain at `tip` lets the coin be spent: confirmed, and matured if it is a block
    /// reward.
    fn spendable_at(&self, tip: u32) -> bool {
        self.height.is_some() && self.matures_from.is_none_or(|from| tip >= from)
    }

    /// The tip height from which a recovery key with a wait of `delay` blocks can claim the coin
    /// ([TX-9]; a block reward also waits until it matures); `None` while unconfirmed.
    pub fn claimable_from(&self, delay: u32) -> Option<u32> {
        let from = self.height?.saturating_add(delay).saturating_sub(1);
        Some(self.matures_from.map_or(from, |m| m.max(from)))
    }
}

/// What a vault's coins can do now, at the wallet's synced tip.
// Facts that are true or not on their own: none of them follows from the others.
#[allow(clippy::struct_excessive_bools)]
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
    /// coin that is still waiting ([`VaultCoin::claimable_from`]), if any is waiting.
    pub claimable_from: Option<u32>,
    /// The tip height from which every confirmed coin is claimable (the last one to open).
    pub all_claimable_from: Option<u32>,
    /// Whether a block holds a payment into it: only then does it exist on the chain.
    pub funded: bool,
    /// Whether every payment into it was dropped before a block took it (a funding cancelled,
    /// replaced or expired): it never held a coin.
    pub funding_dropped: bool,
    /// Whether a spend of its coins waits for a block, whoever signed it and whether or not this
    /// wallet may replace it.
    pub spend_pending: bool,
    /// Whether one of those is a claim: the holder of the recovery key is taking the coins.
    pub claim_pending: bool,
    /// Whether the recovery key has taken coins of it: its claim is in a block.
    pub claimed: bool,
    /// The value of those coins.
    pub claimed_total: Amount,
    /// Whether the owner has taken coins out of it, in a block: a renewal pays them back.
    pub closed_by_owner: bool,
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

/// How [`Wallet::vault_spend_with`] builds a spend.
#[derive(Clone, Debug)]
pub struct VaultSpendOptions {
    /// Take the place of the vault's spends that wait for a block ([`Wallet::vault_waiting_spends`]).
    pub replace: bool,
    /// The fee cap; `None` lifts it (an explicit override). Then a spend that takes the place of
    /// others may also pay more than [`MAX_FEE_RATE`]: the owner can outbid any claim.
    pub limits: Option<FeeLimits>,
    /// What the node says of those spends, by transaction id. The wallet works out what is not here
    /// from the transactions it keeps.
    pub evicted: HashMap<Txid, Evicted>,
}

impl Default for VaultSpendOptions {
    fn default() -> Self {
        Self {
            replace: false,
            limits: Some(FeeLimits::default()),
            evicted: HashMap::new(),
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
    /// The coins it spends, largest first; the coins a waiting claim takes come before the others.
    pub coins: Vec<VaultCoin>,
    /// The coins that could be spent and are not: they did not fit in one standard transaction, or
    /// taking them along would have made the others dearer. The same action again takes them.
    pub left: usize,
    /// The waiting claims it does not take the place of, though it could be done: one replacement
    /// evicts at most [`super::MAX_EVICTED`] transactions, and a claim of a small coin at a high
    /// rate is not answered at the expense of the others. The same action again answers the next.
    pub claims_left: usize,
    /// The waiting claims that cost more to take the place of than their coins are worth, however
    /// it is done: their fees and those of what is built on them are higher.
    pub claims_too_dear: usize,
    /// The coins left out because each is worth less than the fee of its own input at this rate.
    pub uneconomic: usize,
    /// The coins left out because they are block rewards that have not matured: a transaction that
    /// spent one would be refused whole.
    pub immature: usize,
    /// The spends of the vault, still waiting for a block, that this one takes the place of.
    pub replaces: Vec<Txid>,
    /// The fee rate it was built at (units/vB): the one asked for, or the higher one that taking
    /// the place of [`Self::replaces`] needs.
    pub fee_rate: u64,
    /// The value of the coins it spends.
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

/// A vault spend's `fee` over `vsize` virtual bytes against `limits`, and against what the signer
/// refuses without an explicit override ([WAL-4]): a fee above the amount paid `away` to someone
/// else. Nothing with the cap lifted.
fn check_spend_fee(
    limits: Option<FeeLimits>,
    fee: Amount,
    vsize: u64,
    away: Option<Amount>,
) -> Result<()> {
    let Some(limits) = limits else {
        return Ok(());
    };
    if let Some(why) = limits.exceeded(fee, vsize) {
        return Err(WalletError::FeeCap(why));
    }
    if let Some(amount) = away.filter(|a| fee > *a) {
        return Err(WalletError::FeeCap(format!(
            "the fee of {fee} LTR is larger than the amount sent ({amount} LTR); allow a high fee \
             explicitly if this is intended"
        )));
    }
    Ok(())
}

/// Whether `input`, which spends a coin of the vault `r`, is signed on the recovery key's branch:
/// its witness begins with the leaf it spends by ([PT-SPEND]). Read from the leaf, not from the
/// sequence number, which a claim may set higher than the vault's wait.
fn on_recovery_branch(r: &VaultRecord, input: &TxIn) -> bool {
    r.recovery_leaf_hash.is_some_and(|want| {
        input
            .witness
            .items()
            .first()
            .is_some_and(|leaf| ptree::leaf_hash(leaf) == want)
    })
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
        } else if key == super::vaultscan::SCAN_META {
            v.scan = Some(super::vaultscan::VaultScan::decode(value)?);
        } else if key == super::reread::REREAD_META {
            v.reread = super::reread::Reread::decode(value)?;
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
            return Err(Self::no_shared_vaults());
        }
        self.check_policy_tree_active()
    }

    fn no_shared_vaults() -> WalletError {
        WalletError::reasoned(
            "vaults_not_multisig",
            "a shared (multisig) wallet has no vaults",
        )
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
        self.vault_scan_on_unlock(batch);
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
        self.look_again();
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
        let spent: HashSet<OutPoint> = self
            .txs
            .values()
            .filter(|r| Self::is_active(r) && !r.tx.is_coinbase())
            .flat_map(|r| r.tx.inputs.iter().map(|i| i.prevout))
            .collect();
        let mut out = self.vault_outputs(root);
        out.retain(|c| !spent.contains(&c.outpoint));
        out
    }

    /// Every output ever paid to a vault (or to the vault with `root`), spent or not, oldest first.
    fn vault_outputs(&self, root: Option<&Hash256>) -> Vec<VaultCoin> {
        let mut out = Vec::new();
        for r in self.txs.values().filter(|r| Self::is_active(r)) {
            let txid = r.tx.txid();
            let height = self.settled_height(&txid, r);
            // As an ordinary coin's maturity is counted ([`Self::utxos`]).
            let matures_from = height.filter(|_| r.tx.is_coinbase()).map(|h| {
                h.saturating_add(self.params.coinbase_maturity)
                    .saturating_sub(1)
            });
            for (vout, o) in r.tx.outputs.iter().enumerate() {
                let Some(found) = self.vault_root_of(o) else {
                    continue;
                };
                if root.is_some_and(|want| want.as_bytes() != &found) {
                    continue;
                }
                let outpoint = OutPoint::new(txid, u32::try_from(vout).unwrap_or(u32::MAX));
                out.push(VaultCoin {
                    root: Hash256::from_bytes(found),
                    outpoint,
                    value: o.value,
                    height,
                    matures_from,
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

    /// The spends of the vault `r` that wait for a block and that this wallet may replace: those that
    /// spend a confirmed coin of the vault, whatever else they spend and whatever is built on them.
    /// The owner may replace any of them, a claim by the recovery key included; the recovery key's
    /// holder only its own claims (every input a coin of the vault on the recovery branch), never the
    /// owner's renewal. What each costs to replace is what `node` says of it, or else what this wallet
    /// works out from the transactions it keeps ([`Self::known_evicted`]).
    fn waiting_spends(&self, r: &VaultRecord, node: &HashMap<Txid, Evicted>) -> Vec<WaitingSpend> {
        let coins: HashMap<OutPoint, VaultCoin> = self
            .vault_outputs(Some(&r.root))
            .into_iter()
            .filter(|c| c.height.is_some())
            .map(|c| (c.outpoint, c))
            .collect();
        let mut out = Vec::new();
        for (txid, tx) in self
            .txs
            .iter()
            .filter(|(txid, t)| self.waits_for_a_block(txid, t) && !t.tx.is_coinbase())
            .map(|(txid, t)| (*txid, &t.tx))
        {
            let spent: Vec<VaultCoin> = tx
                .inputs
                .iter()
                .filter_map(|i| coins.get(&i.prevout).cloned())
                .collect();
            if spent.is_empty() {
                continue;
            }
            let claim = tx
                .inputs
                .iter()
                .any(|i| coins.contains_key(&i.prevout) && on_recovery_branch(r, i));
            if r.role == VaultRole::Recovery
                && !(spent.len() == tx.inputs.len()
                    && tx.inputs.iter().all(|i| on_recovery_branch(r, i)))
            {
                continue;
            }
            out.push(WaitingSpend {
                txid,
                coins: spent,
                evicted: node
                    .get(&txid)
                    .cloned()
                    .unwrap_or_else(|| self.known_evicted(txid, tx)),
                claim,
                pays_vault: tx
                    .outputs
                    .iter()
                    .any(|o| self.vault_root_of(o) == Some(r.root.to_bytes())),
            });
        }
        out.sort_unstable_by_key(|w| w.txid);
        out
    }

    /// What replacing `tx` evicts as far as this wallet knows: itself and the unconfirmed
    /// transactions built on it that the wallet keeps. A fee it cannot work out (a coin it does not
    /// know is spent) counts as nothing, so the node may ask for more.
    fn known_evicted(&self, txid: Txid, tx: &Transaction) -> Evicted {
        let known = |tx: &Transaction| Unconfirmed {
            fee: self.known_fee(tx).unwrap_or(0),
            vsize: tx.vsize(),
        };
        let mut family = Evicted::from([(txid, known(tx))]);
        loop {
            let before = family.len();
            for (id, t) in self
                .txs
                .iter()
                .filter(|(txid, t)| self.waits_for_a_block(txid, t))
            {
                if !family.contains_key(id)
                    && t.tx
                        .inputs
                        .iter()
                        .any(|i| family.contains_key(&i.prevout.txid))
                {
                    family.insert(*id, known(&t.tx));
                }
            }
            if family.len() == before {
                return family;
            }
        }
    }

    /// The fee of `tx`, when the wallet keeps every transaction whose output it spends.
    fn known_fee(&self, tx: &Transaction) -> Option<u64> {
        let values: Option<Vec<Amount>> = tx
            .inputs
            .iter()
            .map(|i| {
                self.txs
                    .get(&i.prevout.txid)
                    .and_then(|r| r.tx.outputs.get(i.prevout.vout as usize))
                    .map(|o| o.value)
            })
            .collect();
        let taken = Amount::checked_sum(values?)?;
        let paid = Amount::checked_sum(tx.outputs.iter().map(|o| o.value))?;
        taken.checked_sub(paid).map(Amount::units)
    }

    /// The spends of the vault `r`, still waiting for a block, that [`Self::vault_spend_with`]
    /// can replace.
    pub fn vault_waiting_spends(&self, r: &VaultRecord) -> Vec<Txid> {
        self.waiting_spends(r, &HashMap::new())
            .iter()
            .map(|w| w.txid)
            .collect()
    }

    /// What the holder of the recovery key takes with `tx` out of vaults this wallet owns or watches:
    /// the value of the vault coins it spends on the recovery branch. `None` for any other
    /// transaction, and in the holder's own wallet.
    pub(super) fn vault_claim_of(&self, tx: &Transaction) -> Option<Amount> {
        if self.tree_vaults.records.is_empty() || tx.is_coinbase() {
            return None;
        }
        let taken: Vec<Amount> = tx
            .inputs
            .iter()
            .filter_map(|i| {
                let coin = self
                    .txs
                    .get(&i.prevout.txid)?
                    .tx
                    .outputs
                    .get(i.prevout.vout as usize)?;
                let r = self.tree_vaults.records.get(&self.vault_root_of(coin)?)?;
                (r.role != VaultRole::Recovery && on_recovery_branch(r, i)).then_some(coin.value)
            })
            .collect();
        if taken.is_empty() {
            return None;
        }
        Amount::checked_sum(taken)
    }

    /// Read into `s` what happened to the vault `r`: its funding and the spends of its coins, dropped
    /// transactions left out.
    fn vault_events(&self, r: &VaultRecord, s: &mut VaultState) {
        let root = r.root.to_bytes();
        let mut dropped = false;
        let mut paid = false;
        for (txid, t) in &self.txs {
            let confirmed = self.settled_height(txid, t).is_some();
            let pays =
                t.tx.outputs
                    .iter()
                    .any(|o| self.vault_root_of(o) == Some(root));
            if pays {
                paid |= Self::is_active(t);
                dropped |= !Self::is_active(t);
                s.funded |= confirmed;
            }
            if !Self::is_active(t) || t.tx.is_coinbase() {
                continue;
            }
            for i in &t.tx.inputs {
                let Some(coin) = self
                    .txs
                    .get(&i.prevout.txid)
                    .and_then(|p| p.tx.outputs.get(i.prevout.vout as usize))
                    .filter(|o| self.vault_root_of(o) == Some(root))
                else {
                    continue;
                };
                let claim = on_recovery_branch(r, i);
                s.spend_pending |= !confirmed;
                s.claim_pending |= !confirmed && claim;
                s.claimed |= confirmed && claim;
                if confirmed && claim {
                    let more = s.claimed_total.checked_add(coin.value);
                    s.claimed_total = more.unwrap_or(Amount::MAX_MONEY);
                }
                s.closed_by_owner |= confirmed && !claim && !pays;
            }
        }
        s.funding_dropped = dropped && !paid;
    }

    /// Whether the transaction `r` waits for a block: one whose block is only being read again does
    /// not ([`super::reread`]).
    fn waits_for_a_block(&self, txid: &Txid, r: &TxRecord) -> bool {
        r.status == TxStatus::Pending && self.settled_height(txid, r).is_none()
    }

    /// Whether a transaction that is confirmed or waits for a block pays the vault with `root`.
    fn vault_is_paid(&self, root: &Hash256) -> bool {
        self.txs.values().filter(|r| Self::is_active(r)).any(|r| {
            r.tx.outputs
                .iter()
                .any(|o| self.vault_root_of(o) == Some(root.to_bytes()))
        })
    }

    /// What the vault `r`'s coins can do at the synced tip, or at the one the wallet had reached
    /// before it began to read its blocks again ([`Self::followed_tip`]).
    pub fn vault_state(&self, r: &VaultRecord) -> VaultState {
        let tip = self.followed_tip().unwrap_or(0);
        let mut s = VaultState::default();
        self.vault_events(r, &mut s);
        let add = |a: Amount, b: Amount| a.checked_add(b).unwrap_or(Amount::MAX_MONEY);
        for c in self.vault_coins(Some(&r.root)) {
            s.coins += 1;
            s.total = add(s.total, c.value);
            let Some(from) = c.claimable_from(r.lock) else {
                s.pending = add(s.pending, c.value);
                continue;
            };
            s.confirmed = add(s.confirmed, c.value);
            if r.kind == VaultKind::Recovery {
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

    /// The tip, once `kind` with `lock` is a vault this wallet may make now: a locked vault's height
    /// is past the tip and at most [`treevault::MAX_LOCK_AHEAD`] blocks ahead of it.
    fn check_new_terms(&self, kind: VaultKind, lock: u32) -> Result<u32> {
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
        let max = tip.saturating_add(treevault::MAX_LOCK_AHEAD);
        if kind == VaultKind::Locked && lock > max {
            return Err(WalletError::reasoned(
                "vault_height_too_far",
                format!(
                    "block {lock} is more than {} blocks (about 30 years) ahead of the tip {tip}: \
                     nobody could spend the coins before it; choose block {max} or an earlier one",
                    treevault::MAX_LOCK_AHEAD
                ),
            )
            .with_arg("max", u64::from(max)));
        }
        Ok(tip)
    }

    /// Refuse this wallet's own recovery key `k` for its own vault: nobody else could claim it, and
    /// with the words lost neither could anyone. Checked only while the wallet is unlocked.
    fn check_not_own_recovery_key(&mut self, k: &PublicKey) -> Result<()> {
        if let Some(seed) = self.seed()
            && self.own_recovery_index(k, &seed).is_some()
        {
            return Err(WalletError::reasoned(
                "vault_recovery_key_own",
                "this recovery key belongs to this wallet: a recovery vault needs the key of the \
                 person who will hold it",
            ));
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
        let tip = self.check_new_terms(kind, lock)?;
        self.check_vault_amount(kind, lock, amount, fee_rate)?;
        if let Some(k) = &recovery {
            self.check_not_own_recovery_key(k)?;
        }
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
        self.check_new_terms(kind, lock)?;
        self.check_vault_amount(kind, lock, amount, fee_rate)?;
        if let Some(k) = recovery {
            self.check_not_own_recovery_key(k)?;
        }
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

    /// Forget the vault with `root` if nothing pays it (its funding was never sent, or the node
    /// refused it). Its owner index stays used.
    pub fn forget_unfunded_vault(&mut self, root: &Hash256) -> Result<bool> {
        if self.vault(root).is_none() || self.vault_is_paid(root) {
            return Ok(false);
        }
        let mut batch = Batch::default();
        stage_meta(&mut batch, format!("{RECORD_META}{}", root_hex(root)), None);
        self.store.commit(&batch)?;
        self.tree_vaults.records.remove(root.as_bytes());
        Ok(true)
    }

    /// Forget the vault with `root` whose funding `txid`, recorded under the request `id` before it
    /// was sent ([`Wallet::record_sent_for_request`]), the node refused: nothing was sent, so the
    /// payment is kept as dropped, and a repeat of the request starts anew. Its owner index stays
    /// used.
    pub fn forget_refused_vault(&mut self, root: &Hash256, txid: &Txid, id: &str) -> Result<()> {
        let mut batch = Batch::default();
        if let Some(r) = self.txs.get_mut(txid)
            && r.status == TxStatus::Pending
        {
            r.status = TxStatus::Dropped;
            batch.txs.push(r.clone());
        }
        if self.requests.remove(id).is_some() {
            stage_meta(&mut batch, format!("{}{id}", super::REQUEST_META), None);
        }
        self.store.commit(&batch)?;
        self.forget_unfunded_vault(root)?;
        Ok(())
    }

    /// The vault of this wallet that `tx` pays, if it pays one.
    pub fn vault_funded_by(&self, tx: &Transaction) -> Option<&VaultRecord> {
        tx.outputs
            .iter()
            .find_map(|o| self.vault_root_of(o))
            .and_then(|root| self.tree_vaults.records.get(&root))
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
    pub fn vault_spend(
        &mut self,
        root: &Hash256,
        action: VaultAction,
        destination: Option<Address>,
        fee_rate: u64,
    ) -> Result<VaultSpend> {
        self.vault_spend_with(
            root,
            action,
            destination,
            fee_rate,
            &VaultSpendOptions::default(),
        )
    }

    /// [`Self::vault_spend`] with `options`. With `replace`, a spend that takes the place of the
    /// vault's spends that wait for a block ([`Self::vault_waiting_spends`]): it spends their coins
    /// too, at `fee_rate` or as much above theirs as a replacement needs ([POL-6]), the fees of what
    /// is built on them included. A renewal sent at too low a fee would otherwise wait while the
    /// recovery key's delay runs out, and a claim would go through unanswered. Claims are answered
    /// first, the most valuable before the others, as many as one replacement may evict and as long
    /// as none makes the others dearer ([`super::vaultchoice`]): [`VaultSpend::claims_left`] counts
    /// the rest, and the same call again answers them. The fee is held to `limits` here, before
    /// anything is signed.
    #[allow(clippy::too_many_lines)] // one spend, built and sized in one place
    pub fn vault_spend_with(
        &mut self,
        root: &Hash256,
        action: VaultAction,
        destination: Option<Address>,
        fee_rate: u64,
        options: &VaultSpendOptions,
    ) -> Result<VaultSpend> {
        self.check_vaults()?;
        if fee_rate == 0 || fee_rate > MAX_FEE_RATE {
            return Err(WalletError::fee_rate_range(MAX_FEE_RATE));
        }
        let r = self
            .vault(root)
            .cloned()
            .ok_or_else(|| Self::vault_err(root))?;
        let tip = self.followed_tip().ok_or_else(|| {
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
        let mut waits = if options.replace {
            self.waiting_spends(&r, &options.evicted)
        } else {
            Vec::new()
        };
        if options.replace && waits.is_empty() {
            return Err(WalletError::reasoned(
                "tx_already_confirmed",
                "no payment out of this vault is waiting for a block",
            ));
        }
        let mut free = self.vault_coins(Some(root));
        free.retain(|c| !waits.iter().any(|w| w.coins.contains(c)));
        // Anyone who mines a block can pay its reward to a vault's address. Until it matures no
        // block may spend it ([BLK-10]): it stays, so that it never holds up the other coins.
        let waiting: Vec<u32> = free
            .iter()
            .filter(|c| c.height.is_some() && !c.spendable_at(tip))
            .filter_map(|c| c.matures_from)
            .collect();
        let eligible = |c: &VaultCoin| {
            c.spendable_at(tip)
                && (action != VaultAction::Claim
                    || c.claimable_from(r.lock).is_some_and(|from| tip >= from))
        };
        free.retain(&eligible);
        for w in &mut waits {
            w.coins.retain(&eligible);
        }
        waits.retain(|w| !w.coins.is_empty());
        if free.is_empty() && waits.is_empty() {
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
                _ => waiting.iter().min().map_or_else(
                    || WalletError::reasoned("vault_empty", "this vault holds no coins"),
                    |from| {
                        WalletError::reasoned(
                            "vault_coins_immature",
                            format!(
                                "this vault holds only block rewards that have not matured: they \
                                 can be spent from block {from} (the tip is {tip})"
                            ),
                        )
                        .with_arg("height", u64::from(*from))
                    },
                ),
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
        let some: Vec<VaultCoin> = waits
            .iter()
            .flat_map(|w| &w.coins)
            .chain(&free)
            .cloned()
            .collect();
        let weights: RefCell<HashMap<usize, u64>> = RefCell::default();
        let weigh = |n: usize| -> Result<u64> {
            if let Some(w) = weights.borrow().get(&n) {
                return Ok(*w);
            }
            let coins: Vec<VaultCoin> = some.iter().cycle().take(n).cloned().collect();
            let w = build(&coins, Amount::ZERO)?.signed_weight();
            weights.borrow_mut().insert(n, w);
            Ok(w)
        };
        let chosen = Offer {
            action,
            free: &free,
            waits: &waits,
            rate: fee_rate,
            limits: options.limits,
            dust,
            weigh: &weigh,
        }
        .choose()?;
        let (total, fee) = (chosen.total, chosen.fee);
        let claims = action != VaultAction::Claim
            && (chosen.replaces.iter()).any(|i| waits.get(*i).is_some_and(|w| w.claim));
        let amount = total
            .checked_sub(fee)
            .filter(|a| a.units() >= dust)
            .ok_or_else(|| {
                if claims && fee > total {
                    return WalletError::reasoned(
                        "vault_claim_too_dear",
                        format!(
                            "taking the place of the recovery key's claim costs {fee} LTR, more than \
                             its coins are worth ({total} LTR)"
                        ),
                    )
                    .with_arg("fee_units", fee.units())
                    .with_arg("total_units", total.units());
                }
                WalletError::reasoned(
                    "amount_below_dust",
                    format!("after the fee of {fee} what is left is below the dust limit of {dust} units"),
                )
                .with_arg("dust", dust)
            })?;
        let away = (action != VaultAction::Renew && !self.is_mine(&dest_lock)).then_some(amount);
        check_spend_fee(options.limits, fee, chosen.weight.div_ceil(4), away)?;
        let pslt = build(&chosen.coins, amount)?;
        let mut replaces: Vec<Txid> = chosen
            .replaces
            .iter()
            .filter_map(|i| waits.get(*i))
            .map(|w| w.txid)
            .collect();
        replaces.sort_unstable();
        Ok(VaultSpend {
            pslt,
            action,
            coins: chosen.coins,
            left: chosen.left,
            claims_left: chosen.claims_left,
            claims_too_dear: chosen.claims_too_dear,
            uneconomic: chosen.uneconomic,
            immature: waiting.len(),
            replaces,
            fee_rate: chosen.rate,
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
        pslt.sign_tree_input(i, &key, self.signing_rules())?;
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
    /// already scanned: the wallet then scans again from [`treevault::SHEET_SCAN_MARGIN`] blocks
    /// below the sheet's height (lowering its birth height if needed), and is [`Self::rescanning`]
    /// until that reaches the tip. So does a vault taken in before from a sheet that named a higher
    /// height, which may have hidden its coins ([`Self::sheet_looks_from`]). Returns the record and
    /// the height it scans again from, when it does. The caller first makes sure that the node still
    /// has the block at [`Self::sheet_looks_from`].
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
            WalletKind::Multisig => return Err(Self::no_shared_vaults()),
        };
        let from = self.sheet_looks_from(sheet);
        let record = match self.vault(&root).cloned() {
            // Known: fill in what it lacked (the recovery leaf of a vault restored from words).
            Some(mut r) => {
                if r.recovery_leaf.is_none() {
                    r.recovery_leaf.clone_from(&sheet.recovery_leaf);
                }
                if r.owner_leaf.is_none() {
                    r.owner_leaf = Some(sheet.owner_leaf.clone());
                    r.owner_leaf_hash = Some(sheet.owner_leaf.hash());
                }
                if from.is_some() {
                    r.created_height = sheet.created_height;
                }
                r
            }
            None => VaultRecord::from_sheet(sheet, role, index),
        };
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
        let mut rescan = None;
        if let Some(from) = from {
            if from < self.birth {
                self.birth = from;
                batch
                    .meta
                    .push(("birth".into(), from.to_le_bytes().to_vec()));
            }
            if self.synced_height().is_some_and(|h| h >= from) {
                self.begin_rescan(from.checked_sub(1), &mut batch);
                self.rescanning = true;
                rescan = Some(from);
            }
        }
        self.store.commit(&batch)?;
        Ok((record, rescan))
    }

    /// The lowest block whose coins the import of `sheet` looks for ([`Self::import_vault_sheet`]):
    /// [`treevault::SHEET_SCAN_MARGIN`] below the height it names. `None` when there is nothing to
    /// look for: the vault is known, and was looked for from as low a height before, or this wallet
    /// made it and has found the payment it made it with.
    pub fn sheet_looks_from(&self, sheet: &VaultSheet) -> Option<u32> {
        if let Some(r) = self.vault(&sheet.root())
            && (sheet.created_height >= r.created_height || self.found_with_its_funding(r))
        {
            return None;
        }
        Some(
            sheet
                .created_height
                .saturating_sub(treevault::SHEET_SCAN_MARGIN),
        )
    }

    /// The blocks the import of `sheet` reads again: from which one on, and how many. `None` when it
    /// reads none.
    pub fn sheet_reads_again(&self, sheet: &VaultSheet) -> Option<(u32, u32)> {
        let from = self.sheet_looks_from(sheet)?;
        self.synced_height().filter(|h| *h >= from)?;
        let blocks = self.followed_tip()?.saturating_sub(from).saturating_add(1);
        Some((from, blocks))
    }

    /// Whether a block holds the payment this wallet made the vault `r` with: it spends the wallet's
    /// own coins and carries the vault's memo ([WAL-15]). Anyone can pay a vault: another payment
    /// says nothing about whether the wallet has seen all of its coins.
    fn found_with_its_funding(&self, r: &VaultRecord) -> bool {
        let Some(key) = &self.tree_vaults.memo_key else {
            return false;
        };
        r.role == VaultRole::Owner
            && self.txs.iter().any(|(txid, t)| {
                self.settled_height(txid, t).is_some()
                    && self.spends_mine(&t.tx)
                    && t.tx.outputs.iter().any(|o| match o.lock.kind() {
                        LockKind::DataCarrier(d) => {
                            treevault::looks_like_memo(d)
                                && treevault::open_memo(key, d, &r.root).is_some()
                        }
                        _ => false,
                    })
            })
    }

    /// Which of this wallet's keys `sheet` holds: its recovery key, or its owner key.
    fn find_sheet_key(&self, sheet: &VaultSheet, seed: &[u8; 64]) -> Option<(VaultRole, u32)> {
        let net = self.network();
        if let Some(j) = sheet
            .recovery_key()
            .and_then(|k| self.own_recovery_index(k, seed))
        {
            return Some((VaultRole::Recovery, j));
        }
        let k = sheet.owner_key()?;
        let end = self.tree_vaults.next.saturating_add(KEY_SEARCH);
        (0..=end)
            .find(|i| treevault::owner_key(seed, net, *i).public_key() == *k)
            .map(|i| (VaultRole::Owner, i))
    }

    /// The index of `k` among the recovery keys this wallet hands out, if it is one of them.
    fn own_recovery_index(&self, k: &PublicKey, seed: &[u8; 64]) -> Option<u32> {
        let net = self.network();
        let end = self.tree_vaults.recovery_index.saturating_add(KEY_SEARCH);
        (0..=end).find(|j| treevault::recovery_key(seed, net, *j).public_key() == *k)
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
                let txid = r.tx.txid();
                (self.settled_height(&txid, r).unwrap_or(u32::MAX), txid)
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
