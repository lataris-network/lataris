//! The transaction memory pool (SPEC §8, `[POL-1]`–`[POL-9]`).
//!
//! Holds transactions that are valid for the next block, ordered for mining by ancestor fee rate.
//! Every admission runs the full consensus checks (including signatures) against the current tip,
//! plus the relay policy. Transactions are kept in arrival order, which is also a topological
//! order: a child can't be admitted before its parent.
#![forbid(unsafe_code)]

mod estimator;
mod policy;
mod view;

use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use ltr_consensus::sigcache::SigCache;
use ltr_consensus::validation::{
    check_transaction, check_tx_inputs, is_final, sequence_lock, sequence_lock_satisfied,
    verify_tx_witnesses_with,
};
use ltr_consensus::{Coin, ConsensusError, WitnessRules};
use ltr_primitives::encode::{Decode, Encode, Reader, write_compact_size};
use ltr_primitives::{Amount, Block, BlockHash, OutPoint, Transaction, TxOut, Txid, Wtxid};

pub use estimator::{FeeEstimator, MAX_TARGET};
pub use policy::*;
pub use view::ChainView;

/// Why a transaction was not accepted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MempoolError {
    /// It breaks a consensus rule.
    #[error("{0}")]
    Consensus(#[from] ConsensusError),
    /// It breaks a relay policy rule.
    #[error("[{rule}] {reason}")]
    Policy {
        /// The SPEC policy rule (e.g. `POL-2`).
        rule: &'static str,
        /// What was wrong.
        reason: String,
    },
    /// Already in the mempool.
    #[error("transaction already in the mempool")]
    AlreadyInMempool,
    /// Already confirmed in the active chain.
    #[error("transaction already confirmed")]
    AlreadyConfirmed,
    /// Some inputs are neither in the UTXO set nor created by mempool transactions.
    #[error("missing inputs: {0:?}")]
    MissingInputs(Vec<OutPoint>),
    /// The chainstate could not be read.
    #[error("chain access failed: {0}")]
    Chain(String),
}

fn policy(rule: &'static str, reason: impl Into<String>) -> MempoolError {
    MempoolError::Policy {
        rule,
        reason: reason.into(),
    }
}

/// A transaction in the mempool.
#[derive(Clone, Debug)]
pub struct MempoolEntry {
    /// The transaction.
    pub tx: Arc<Transaction>,
    /// Its id.
    pub txid: Txid,
    /// Its witness id.
    pub wtxid: Wtxid,
    /// Fee paid.
    pub fee: Amount,
    /// Weight.
    pub weight: u64,
    /// Virtual size.
    pub vsize: u64,
    /// Arrival time (Unix seconds).
    pub time: u64,
    /// Tip height when it arrived.
    pub height: u32,
    seq: u64,
    parents: BTreeSet<Txid>,
    children: BTreeSet<Txid>,
    /// Fee and size with all in-mempool ancestors ([POL-8]'s score), kept up to date.
    anc: Rate,
    /// Fee and size with all in-mempool descendants ([POL-7]'s score), kept up to date.
    desc: Rate,
}

impl MempoolEntry {
    /// Fee rate in units per vbyte (rounded down).
    pub fn fee_rate(&self) -> u64 {
        self.fee.units() / self.vsize.max(1)
    }

    /// In-mempool parents.
    pub fn parents(&self) -> &BTreeSet<Txid> {
        &self.parents
    }

    /// In-mempool children.
    pub fn children(&self) -> &BTreeSet<Txid> {
        &self.children
    }
}

/// What [`Mempool::resubmit_after_reorg`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resubmitted {
    /// Transactions from disconnected blocks now in the mempool.
    pub restored: Vec<Accepted>,
    /// Earlier mempool transactions still valid against the new tip.
    pub kept: usize,
}

/// Result of a successful admission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Accepted {
    /// Transaction id.
    pub txid: Txid,
    /// Witness id.
    pub wtxid: Wtxid,
    /// Fee paid.
    pub fee: Amount,
    /// Virtual size.
    pub vsize: u64,
    /// Transactions it replaced ([POL-6]), descendants included.
    pub replaced: Vec<Txid>,
}

/// Summary numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MempoolInfo {
    /// Number of transactions.
    pub count: usize,
    /// Total virtual size.
    pub vsize: u64,
    /// Total fees.
    pub total_fee: u64,
    /// Configured maximum virtual size.
    pub max_vsize: u64,
    /// Minimum relay fee rate (units/vB).
    pub min_relay_fee_rate: u64,
}

/// A package's fee and virtual size, ordered by fee rate (compared without division).
#[derive(Clone, Copy, Debug, Default)]
struct Rate {
    fee: u64,
    size: u64,
}

impl Rate {
    fn of(e: &MempoolEntry) -> Self {
        Self {
            fee: e.fee.units(),
            size: e.vsize,
        }
    }

    fn add(self, e: &MempoolEntry) -> Self {
        Self {
            fee: self.fee + e.fee.units(),
            size: self.size + e.vsize,
        }
    }

    fn sub(self, e: &MempoolEntry) -> Self {
        Self {
            fee: self.fee.saturating_sub(e.fee.units()),
            size: self.size.saturating_sub(e.vsize),
        }
    }

    /// The same fee and size (not merely the same rate).
    fn same(self, other: Self) -> bool {
        (self.fee, self.size) == (other.fee, other.size)
    }
}

impl Ord for Rate {
    fn cmp(&self, other: &Self) -> Ordering {
        (u128::from(self.fee) * u128::from(other.size))
            .cmp(&(u128::from(other.fee) * u128::from(self.size)))
    }
}

impl PartialOrd for Rate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Rate {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Rate {}

/// The mempool.
#[derive(Clone, Debug, Default)]
pub struct Mempool {
    config: MempoolConfig,
    entries: HashMap<Txid, MempoolEntry>,
    by_wtxid: HashMap<Wtxid, Txid>,
    spenders: HashMap<OutPoint, Txid>,
    total_vsize: u64,
    next_seq: u64,
    estimator: FeeEstimator,
    /// Every entry by ancestor score: the best (highest rate, then oldest) last ([POL-8]).
    by_anc: BTreeSet<ScoreKey>,
    /// Every entry by descendant score: the first to evict (lowest rate, then newest) first
    /// ([POL-7]).
    by_desc: BTreeSet<ScoreKey>,
}

/// An index key: a package rate, then the arrival order reversed, then the txid.
type ScoreKey = (Rate, Reverse<u64>, Txid);

/// What [`Mempool::gather_inputs`] found.
#[derive(Default)]
struct Inputs {
    coins: Vec<Coin>,
    conflicts: BTreeSet<Txid>,
    parents: BTreeSet<Txid>,
}

/// A transaction that passed every check of [`Mempool::check`]: what its signatures must be valid
/// for, and what adding it does.
#[derive(Clone, Debug)]
pub struct Checked {
    /// The outputs it spends, in input order.
    pub spent: Vec<TxOut>,
    /// The next block's witness rules.
    pub rules: WitnessRules,
    fee: Amount,
    parents: BTreeSet<Txid>,
    evicted: Vec<Txid>,
}

/// Proof that a transaction's signatures were verified, and what for: only [`Checked::verify`]
/// makes one.
#[derive(Debug)]
pub struct Verified {
    wtxid: Wtxid,
    spent: Vec<TxOut>,
    rules: WitnessRules,
}

impl Checked {
    /// Verify the signatures of `tx`, the transaction checked, and remember a success in `cache`
    /// for its block ([POL-10]).
    pub fn verify(
        &self,
        tx: &Transaction,
        genesis: BlockHash,
        cache: &SigCache,
    ) -> Result<Verified, ConsensusError> {
        cache.verify_and_store(tx, &self.spent, genesis, self.rules)?;
        Ok(Verified {
            wtxid: tx.wtxid(),
            spent: self.spent.clone(),
            rules: self.rules,
        })
    }
}

/// Fee rate comparison `a_fee / a_size > b_fee / b_size` without division.
fn rate_gt(a_fee: u64, a_size: u64, b_fee: u64, b_size: u64) -> bool {
    u128::from(a_fee) * u128::from(b_size) > u128::from(b_fee) * u128::from(a_size)
}

impl Mempool {
    /// An empty mempool.
    pub fn new(config: MempoolConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    /// The configuration.
    pub fn config(&self) -> &MempoolConfig {
        &self.config
    }

    /// Number of transactions.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up by txid.
    pub fn get(&self, txid: &Txid) -> Option<&MempoolEntry> {
        self.entries.get(txid)
    }

    /// Look up by wtxid.
    pub fn get_by_wtxid(&self, wtxid: &Wtxid) -> Option<&MempoolEntry> {
        self.by_wtxid.get(wtxid).and_then(|t| self.entries.get(t))
    }

    /// The mempool transaction spending `op`, if any.
    pub fn spender(&self, op: &OutPoint) -> Option<Txid> {
        self.spenders.get(op).copied()
    }

    /// All entries in arrival (topological) order.
    pub fn entries(&self) -> Vec<&MempoolEntry> {
        let mut v: Vec<_> = self.entries.values().collect();
        v.sort_by_key(|e| e.seq);
        v
    }

    /// Summary numbers.
    pub fn info(&self) -> MempoolInfo {
        MempoolInfo {
            count: self.entries.len(),
            vsize: self.total_vsize,
            total_fee: self.entries.values().map(|e| e.fee.units()).sum(),
            max_vsize: self.config.max_vsize,
            min_relay_fee_rate: self.config.min_relay_fee_rate,
        }
    }

    /// An output created by a mempool transaction, if it exists.
    pub fn output(&self, op: &OutPoint) -> Option<&TxOut> {
        self.entries
            .get(&op.txid)
            .and_then(|e| e.tx.outputs.get(op.vout as usize))
    }

    // -----------------------------------------------------------------------------------------
    // Admission
    // -----------------------------------------------------------------------------------------

    /// Validate `tx` against the chain tip and policy, then add it (replacing conflicts if it
    /// qualifies under [POL-6]).
    pub fn accept(
        &mut self,
        tx: Transaction,
        chain: &impl ChainView,
        now: u64,
    ) -> Result<Accepted, MempoolError> {
        self.accept_verified(tx, chain, now, None)
    }

    /// [`Mempool::accept`], with the signatures already verified if `verified` says so for the same
    /// transaction, witness included, the outputs it spends now and the witness rules that hold
    /// now. Otherwise they are verified here. Every other check is made here in any case.
    pub fn accept_verified(
        &mut self,
        tx: Transaction,
        chain: &impl ChainView,
        now: u64,
        verified: Option<&Verified>,
    ) -> Result<Accepted, MempoolError> {
        let checked = self.check(&tx, chain)?;
        // Signatures last: the most expensive check.
        let done = verified.is_some_and(|v| {
            v.rules == checked.rules && v.spent == checked.spent && v.wtxid == tx.wtxid()
        });
        if !done {
            let genesis = chain.params().genesis_hash;
            match chain.sig_cache() {
                Some(cache) => {
                    cache.verify_and_store(&tx, &checked.spent, genesis, checked.rules)?;
                }
                None => verify_tx_witnesses_with(&tx, &checked.spent, genesis, checked.rules)?,
            }
        }
        self.add(tx, checked, chain.tip_height(), now)
    }

    /// Everything [`Mempool::accept`] checks but the signatures, against the tip and the pool as
    /// they are now; changes nothing.
    pub fn check(&self, tx: &Transaction, chain: &impl ChainView) -> Result<Checked, MempoolError> {
        let txid = tx.txid();
        if self.entries.contains_key(&txid) {
            return Err(MempoolError::AlreadyInMempool);
        }
        if tx.is_coinbase() {
            return Err(policy("POL-2", "a coinbase can only appear in a block"));
        }
        check_transaction(tx, chain.params().max_block_weight)?;
        let next_height = chain.tip_height() + 1;
        let rules = chain.params().witness_rules(next_height);
        check_standard_tx_with(tx, rules)?;

        let tip_mtp = chain.tip_mtp();
        if !is_final(tx, next_height, tip_mtp) {
            return Err(ConsensusError::NonFinal(txid).into());
        }

        let Inputs {
            coins,
            conflicts,
            parents,
        } = self.gather_inputs(tx, chain, next_height)?;
        check_standard_inputs_with(tx, &coins, rules)?;

        let fee = check_tx_inputs(tx, &coins, next_height, chain.params().coinbase_maturity)?;
        let lock = sequence_lock(tx, &coins, |h| chain.mtp_at(h));
        if !sequence_lock_satisfied(lock, next_height, tip_mtp) {
            return Err(ConsensusError::SequenceLocked(txid).into());
        }

        let vsize = tx.vsize();
        if u128::from(fee.units()) < u128::from(vsize) * u128::from(self.config.min_relay_fee_rate)
        {
            return Err(policy(
                "POL-1",
                format!("fee {} below minimum relay fee for {vsize} vB", fee.units()),
            ));
        }

        // [POL-6] replacement.
        let evicted = if conflicts.is_empty() {
            Vec::new()
        } else {
            self.check_replacement(tx, &conflicts, &parents, fee, vsize)?
        };
        let evicted_set: HashSet<Txid> = evicted.iter().copied().collect();
        if parents.iter().any(|p| evicted_set.contains(p)) {
            return Err(policy(
                "POL-6",
                "spends an output of a transaction it replaces",
            ));
        }

        self.check_package_limits(&parents, vsize)?;
        Ok(Checked {
            spent: coins.into_iter().map(|c| c.output).collect(),
            rules,
            fee,
            parents,
            evicted,
        })
    }

    /// Add a transaction [`Mempool::check`] passed against the pool as it is, its signatures valid.
    fn add(
        &mut self,
        tx: Transaction,
        checked: Checked,
        tip_height: u32,
        now: u64,
    ) -> Result<Accepted, MempoolError> {
        let Checked {
            fee,
            parents,
            evicted,
            ..
        } = checked;
        let (txid, wtxid) = (tx.txid(), tx.wtxid());
        let (weight, vsize) = (tx.weight(), tx.vsize());
        let replaced = self.remove_leaves_first(&evicted);
        let seq = self.next_seq;
        self.next_seq += 1;
        self.insert_entry(MempoolEntry {
            tx: Arc::new(tx),
            txid,
            wtxid,
            fee,
            weight,
            vsize,
            time: now,
            height: tip_height,
            seq,
            parents,
            children: BTreeSet::new(),
            anc: Rate::default(),
            desc: Rate::default(),
        });
        let trimmed = self.evict_to_size();
        if !self.entries.contains_key(&txid) {
            // It does not stay, so nothing leaves for it: what it replaced, and what was evicted
            // to make room, goes back as it was.
            let mut back: Vec<MempoolEntry> = replaced;
            for e in trimmed {
                if e.txid == txid {
                    self.estimator.record_failed(e.fee_rate());
                } else {
                    back.push(e);
                }
            }
            // Parents before children.
            back.sort_unstable_by_key(|e| e.seq);
            for e in back {
                self.insert_entry(e);
            }
            return Err(policy("POL-7", "mempool full: fee rate too low to stay"));
        }
        for e in &trimmed {
            self.estimator.record_failed(e.fee_rate());
        }
        Ok(Accepted {
            txid,
            wtxid,
            fee,
            vsize,
            replaced: evicted,
        })
    }

    /// The coins `tx` spends (mempool outputs count as created at `next_height`, [POL-4]), the
    /// mempool transactions it conflicts with, and its in-mempool parents.
    fn gather_inputs(
        &self,
        tx: &Transaction,
        chain: &impl ChainView,
        next_height: u32,
    ) -> Result<Inputs, MempoolError> {
        let mut found = Inputs::default();
        let mut missing = Vec::new();
        for input in &tx.inputs {
            let op = input.prevout;
            if let Some(spender) = self.spenders.get(&op) {
                found.conflicts.insert(*spender);
            }
            if let Some(out) = self.output(&op) {
                found.parents.insert(op.txid);
                found.coins.push(Coin {
                    output: out.clone(),
                    height: next_height,
                    is_coinbase: false,
                });
            } else if let Some(coin) = chain.coin(&op).map_err(MempoolError::Chain)? {
                found.coins.push(coin);
            } else {
                missing.push(op);
            }
        }
        if missing.is_empty() {
            return Ok(found);
        }
        // Any of its own outputs in the UTXO set means it is already confirmed. Output 0 alone is not
        // enough: once its payee spends it, a payer sending the same transaction again would read
        // "missing inputs" as "never sent", and pay a second time.
        let txid = tx.txid();
        for vout in 0..tx.outputs.len() {
            let vout =
                u32::try_from(vout).map_err(|_| MempoolError::Chain("output index".into()))?;
            if chain
                .coin(&OutPoint::new(txid, vout))
                .map_err(MempoolError::Chain)?
                .is_some()
            {
                return Err(MempoolError::AlreadyConfirmed);
            }
        }
        Err(MempoolError::MissingInputs(missing))
    }

    /// [POL-5] for a new transaction of `vsize` with in-mempool `parents`.
    fn check_package_limits(
        &self,
        parents: &BTreeSet<Txid>,
        vsize: u64,
    ) -> Result<(), MempoolError> {
        let ancestors = self.ancestors_of(parents);
        if ancestors.len() + 1 > self.config.max_ancestors {
            return Err(policy(
                "POL-5",
                format!(
                    "more than {} unconfirmed ancestors",
                    self.config.max_ancestors.saturating_sub(1)
                ),
            ));
        }
        let ancestor_vsize: u64 = ancestors
            .iter()
            .filter_map(|a| self.entries.get(a))
            .map(|e| e.vsize)
            .sum();
        if ancestor_vsize + vsize > self.config.max_package_vsize {
            return Err(policy("POL-5", "ancestor package too large"));
        }
        for a in &ancestors {
            // The ancestor itself, its current descendants, and the new transaction.
            if self.descendants_of(*a).len() + 2 > self.config.max_descendants {
                return Err(policy(
                    "POL-5",
                    format!(
                        "ancestor {a} would exceed {} descendants",
                        self.config.max_descendants
                    ),
                ));
            }
        }
        Ok(())
    }

    /// [POL-6]. Returns every transaction that would be evicted.
    fn check_replacement(
        &self,
        tx: &Transaction,
        conflicts: &BTreeSet<Txid>,
        parents: &BTreeSet<Txid>,
        fee: Amount,
        vsize: u64,
    ) -> Result<Vec<Txid>, MempoolError> {
        let mut evicted: BTreeSet<Txid> = BTreeSet::new();
        for c in conflicts {
            evicted.insert(*c);
            evicted.extend(self.descendants_of(*c));
        }
        if evicted.len() > self.config.max_replacements {
            return Err(policy(
                "POL-6",
                format!(
                    "would replace {} transactions (max {})",
                    evicted.len(),
                    self.config.max_replacements
                ),
            ));
        }
        for c in conflicts {
            let e = self
                .entries
                .get(c)
                .ok_or_else(|| MempoolError::Chain("conflict vanished".into()))?;
            if !rate_gt(fee.units(), vsize, e.fee.units(), e.vsize) {
                return Err(policy(
                    "POL-6",
                    format!("fee rate not higher than replaced transaction {c}"),
                ));
            }
        }
        let (evicted_fees, evicted_vsize) = evicted
            .iter()
            .filter_map(|t| self.entries.get(t))
            .fold((0_u64, 0_u64), |(fees, vsize), e| {
                (fees + e.fee.units(), vsize + e.vsize)
            });
        let required = u128::from(evicted_fees)
            + u128::from(vsize) * u128::from(self.config.min_relay_fee_rate);
        if u128::from(fee.units()) < required {
            return Err(policy(
                "POL-6",
                format!("fee {} must be at least {required}", fee.units()),
            ));
        }
        // [POL-6] compares the package too. (Follows from the fee unless `tx` is larger.)
        if !rate_gt(fee.units(), vsize, evicted_fees, evicted_vsize) {
            return Err(policy(
                "POL-6",
                "fee rate not higher than that of all the transactions it replaces together",
            ));
        }
        // (d) no new unconfirmed inputs.
        let original_inputs: HashSet<OutPoint> = conflicts
            .iter()
            .filter_map(|c| self.entries.get(c))
            .flat_map(|e| e.tx.inputs.iter().map(|i| i.prevout))
            .collect();
        for input in &tx.inputs {
            if parents.contains(&input.prevout.txid) && !original_inputs.contains(&input.prevout) {
                return Err(policy("POL-6", "replacement adds a new unconfirmed input"));
            }
        }
        Ok(evicted.into_iter().collect())
    }

    fn ancestors_of(&self, parents: &BTreeSet<Txid>) -> BTreeSet<Txid> {
        let mut out = BTreeSet::new();
        let mut queue: VecDeque<Txid> = parents.iter().copied().collect();
        while let Some(t) = queue.pop_front() {
            if out.insert(t)
                && let Some(e) = self.entries.get(&t)
            {
                queue.extend(e.parents.iter().copied());
            }
        }
        out
    }

    /// All in-mempool descendants of `txid` (not including it).
    pub fn descendants_of(&self, txid: Txid) -> BTreeSet<Txid> {
        let mut out = BTreeSet::new();
        let mut queue: VecDeque<Txid> = self
            .entries
            .get(&txid)
            .map_or_else(VecDeque::new, |e| e.children.iter().copied().collect());
        while let Some(t) = queue.pop_front() {
            if out.insert(t)
                && let Some(e) = self.entries.get(&t)
            {
                queue.extend(e.children.iter().copied());
            }
        }
        out
    }

    // -----------------------------------------------------------------------------------------
    // Removal
    // -----------------------------------------------------------------------------------------

    /// Remove one entry (its descendants stay; their parent link is dropped).
    fn remove_one(&mut self, txid: &Txid) -> Option<MempoolEntry> {
        // Take it out of its relatives' package scores while the links still reach them. Callers
        // that remove several remove leaves first, so each relative is subtracted once.
        let (ancestors, descendants) = {
            let e = self.entries.get(txid)?;
            (self.ancestors_of(&e.parents), self.descendants_of(*txid))
        };
        let gone = self.entries.get(txid)?.clone();
        for a in ancestors {
            self.rescore(&a, |e| e.desc = e.desc.sub(&gone));
        }
        for d in descendants {
            self.rescore(&d, |e| e.anc = e.anc.sub(&gone));
        }
        self.by_anc.remove(&Self::anc_key(&gone));
        self.by_desc.remove(&Self::desc_key(&gone));
        let e = self.entries.remove(txid)?;
        self.by_wtxid.remove(&e.wtxid);
        self.total_vsize -= e.vsize;
        for input in &e.tx.inputs {
            if self.spenders.get(&input.prevout) == Some(txid) {
                self.spenders.remove(&input.prevout);
            }
        }
        for p in &e.parents {
            if let Some(pe) = self.entries.get_mut(p) {
                pe.children.remove(txid);
            }
        }
        for c in &e.children {
            if let Some(ce) = self.entries.get_mut(c) {
                ce.parents.remove(txid);
            }
        }
        Some(e)
    }

    /// Remove `txid` and all its descendants. Returns the removed txids.
    pub fn remove_with_descendants(&mut self, txid: Txid) -> Vec<Txid> {
        let mut all: Vec<Txid> = vec![txid];
        all.extend(self.descendants_of(txid));
        self.remove_leaves_first(&all)
            .into_iter()
            .map(|e| e.txid)
            .collect()
    }

    /// Remove every present entry of `txids`, children before parents (arrival order is
    /// topological), so package scores stay exact. Returns the removed entries.
    fn remove_leaves_first(&mut self, txids: &[Txid]) -> Vec<MempoolEntry> {
        let mut order: Vec<(u64, Txid)> = txids
            .iter()
            .filter_map(|t| self.entries.get(t).map(|e| (e.seq, *t)))
            .collect();
        order.sort_unstable_by(|a, b| b.cmp(a));
        order.dedup();
        order
            .into_iter()
            .filter_map(|(_, t)| self.remove_one(&t))
            .collect()
    }

    fn anc_key(e: &MempoolEntry) -> ScoreKey {
        (e.anc, Reverse(e.seq), e.txid)
    }

    fn desc_key(e: &MempoolEntry) -> ScoreKey {
        (e.desc, Reverse(e.seq), e.txid)
    }

    /// Change an entry's package scores and keep both indexes in step.
    fn rescore(&mut self, txid: &Txid, change: impl FnOnce(&mut MempoolEntry)) {
        let Some(e) = self.entries.get_mut(txid) else {
            return;
        };
        self.by_anc.remove(&Self::anc_key(e));
        self.by_desc.remove(&Self::desc_key(e));
        change(e);
        self.by_anc.insert(Self::anc_key(e));
        self.by_desc.insert(Self::desc_key(e));
    }

    /// Link a new entry (its parents present) into the pool, the indexes and its ancestors'
    /// descendant scores.
    fn insert_entry(&mut self, mut e: MempoolEntry) {
        let ancestors = self.ancestors_of(&e.parents);
        e.anc = ancestors
            .iter()
            .filter_map(|a| self.entries.get(a))
            .fold(Rate::of(&e), Rate::add);
        e.desc = Rate::of(&e);
        let added = e.clone();
        for a in ancestors {
            self.rescore(&a, |x| x.desc = x.desc.add(&added));
        }
        for p in &e.parents {
            if let Some(pe) = self.entries.get_mut(p) {
                pe.children.insert(e.txid);
            }
        }
        for input in &e.tx.inputs {
            self.spenders.insert(input.prevout, e.txid);
        }
        self.by_wtxid.insert(e.wtxid, e.txid);
        self.total_vsize += e.vsize;
        self.by_anc.insert(Self::anc_key(&e));
        self.by_desc.insert(Self::desc_key(&e));
        self.entries.insert(e.txid, e);
    }

    /// The block at `height` was connected: drop its transactions and anything that now conflicts
    /// with it. The estimator ages one block and learns how long each of them waited ([POL-12]).
    pub fn remove_for_block(&mut self, block: &Block, height: u32) -> Vec<Txid> {
        let mut removed = Vec::new();
        self.estimator.decay();
        for tx in &block.txs {
            let txid = tx.txid();
            if let Some(e) = self.remove_one(&txid) {
                self.estimator
                    .record_confirmed(e.fee_rate(), height.saturating_sub(e.height));
                removed.push(txid);
            }
            if tx.is_coinbase() {
                continue;
            }
            for input in &tx.inputs {
                if let Some(spender) = self.spenders.get(&input.prevout).copied() {
                    removed.extend(self.remove_with_descendants(spender));
                }
            }
        }
        removed
    }

    /// After a reorg ([POL-9]): offer `disconnected` transactions (oldest block first, in block
    /// order) and then every current mempool transaction back, against the new tip. Each is asked
    /// for when the one before it was judged: a caller need not hold them all.
    pub fn resubmit_after_reorg(
        &mut self,
        disconnected: impl IntoIterator<Item = Transaction>,
        chain: &impl ChainView,
        now: u64,
    ) -> Resubmitted {
        let old: Vec<(Transaction, u64)> = self
            .entries()
            .into_iter()
            .map(|e| ((*e.tx).clone(), e.time))
            .collect();
        let estimator = std::mem::take(&mut self.estimator);
        *self = Self::new(self.config.clone());
        self.estimator = estimator;
        let mut out = Resubmitted::default();
        for tx in disconnected.into_iter().filter(|t| !t.is_coinbase()) {
            if let Ok(a) = self.accept(tx, chain, now) {
                out.restored.push(a);
            }
        }
        for (tx, time) in old {
            out.kept += usize::from(self.accept(tx, chain, time).is_ok());
        }
        out
    }

    /// [POL-7]: evict the lowest descendant-package fee rate (with its descendants) until within
    /// the size limit; among equal rates, the newest. The descendant-score index makes each
    /// eviction O(log n) plus the [POL-5]-bounded rescoring of its relatives. Returns what was
    /// evicted, for the caller to record as failed to confirm ([POL-12]) or to put back.
    fn evict_to_size(&mut self) -> Vec<MempoolEntry> {
        let mut evicted = Vec::new();
        while self.total_vsize > self.config.max_vsize {
            let Some(&(_, _, txid)) = self.by_desc.first() else {
                break;
            };
            let mut all: Vec<Txid> = vec![txid];
            all.extend(self.descendants_of(txid));
            evicted.extend(self.remove_leaves_first(&all));
        }
        evicted
    }

    /// [`Mempool::evict_to_size`] for good.
    #[cfg(any(test, feature = "fuzzing"))]
    fn trim_to_size(&mut self) {
        for e in self.evict_to_size() {
            self.estimator.record_failed(e.fee_rate());
        }
    }

    /// [POL-11]: drop transactions that arrived more than the expiry before `now`, with their
    /// descendants. Returns the removed txids.
    pub fn expire(&mut self, now: u64) -> Vec<Txid> {
        let cutoff = now.saturating_sub(self.config.expiry_secs);
        let mut old: Vec<(u64, Txid)> = self
            .entries
            .values()
            .filter(|e| e.time < cutoff)
            .map(|e| (e.seq, e.txid))
            .collect();
        old.sort_unstable();
        let mut removed = Vec::new();
        for (_, txid) in old {
            removed.extend(self.remove_failed(txid));
        }
        removed
    }

    /// Remove `txid` with its descendants, each recorded as failed to confirm ([POL-12]).
    fn remove_failed(&mut self, txid: Txid) -> Vec<Txid> {
        let mut all: Vec<Txid> = vec![txid];
        all.extend(self.descendants_of(txid));
        let removed = self.remove_leaves_first(&all);
        for e in &removed {
            self.estimator.record_failed(e.fee_rate());
        }
        removed.into_iter().map(|e| e.txid).collect()
    }

    /// The fee rate likely to confirm within `target` blocks, learnt from which transactions
    /// confirmed how fast ([POL-12]); `None` until there is enough history. `tip` is the current
    /// height.
    pub fn estimate_from_history(&self, target: u32, tip: u32) -> Option<u64> {
        self.estimator
            .estimate(
                target,
                self.entries
                    .values()
                    .map(|e| (e.fee_rate(), tip.saturating_sub(e.height))),
            )
            .map(|r| r.max(self.config.min_relay_fee_rate))
    }

    /// The fee history, for saving.
    pub fn estimator(&self) -> &FeeEstimator {
        &self.estimator
    }

    /// Replace the fee history (loaded from disk).
    pub fn set_estimator(&mut self, e: FeeEstimator) {
        self.estimator = e;
    }

    // -----------------------------------------------------------------------------------------
    // Mining and fee estimation
    // -----------------------------------------------------------------------------------------

    /// `e` with its ancestors that are not yet `included`, and their combined fee and size.
    fn package<'a>(
        &'a self,
        e: &'a MempoolEntry,
        included: &HashSet<Txid>,
    ) -> (Vec<&'a MempoolEntry>, Rate) {
        let mut package: Vec<&MempoolEntry> = self
            .ancestors_of(&e.parents)
            .iter()
            .filter(|a| !included.contains(*a))
            .filter_map(|a| self.entries.get(a))
            .collect();
        let rate = package.iter().fold(Rate::of(e), |r, p| r.add(p));
        package.push(e);
        (package, rate)
    }

    /// Choose transactions for a block of at most `max_weight` (excluding the coinbase), by
    /// ancestor fee rate ([POL-8]); among equal rates, the earlier arrival. Returned in a valid
    /// (topological) order with their fees. Candidates come from the ancestor-score index, best
    /// first; including a package rescores only its members' descendants (bounded by [POL-5]),
    /// which wait in a small heap. After 1,000 packages in a row that do not fit, the block counts
    /// as full, so a template costs O(k log n) for the k transactions it looks at.
    pub fn select_for_block(&self, max_weight: u64) -> Vec<(Arc<Transaction>, Amount)> {
        const MAX_MISSES: usize = 1_000;
        let mut included: HashSet<Txid> = HashSet::new();
        let mut skipped: HashSet<Txid> = HashSet::new();
        let mut weight_used = 0u64;
        let mut out: Vec<&MempoolEntry> = Vec::new();
        // Packages whose ancestors were partly included, with their current scores.
        let mut modified: HashMap<Txid, Rate> = HashMap::new();
        let mut heap: BinaryHeap<ScoreKey> = BinaryHeap::new();
        let mut index = self.by_anc.iter().rev().peekable();
        let mut misses = 0usize;
        loop {
            while index.peek().is_some_and(|(_, _, t)| {
                included.contains(t) || skipped.contains(t) || modified.contains_key(t)
            }) {
                index.next();
            }
            while heap.peek().is_some_and(|(r, _, t)| {
                included.contains(t)
                    || skipped.contains(t)
                    || !modified.get(t).is_some_and(|m| m.same(*r))
            }) {
                heap.pop();
            }
            let txid = match (index.peek(), heap.peek()) {
                (Some(a), Some(b)) if b > *a => heap.pop().map(|k| k.2),
                (Some(_), _) => index.next().map(|k| k.2),
                (None, Some(_)) => heap.pop().map(|k| k.2),
                (None, None) => None,
            };
            let Some(txid) = txid else { break };
            let Some(e) = self.entries.get(&txid) else {
                continue;
            };
            let (mut package, _) = self.package(e, &included);
            let package_weight: u64 = package.iter().map(|p| p.weight).sum();
            if weight_used + package_weight > max_weight {
                skipped.insert(txid);
                misses += 1;
                if misses >= MAX_MISSES {
                    break;
                }
                continue;
            }
            misses = 0;
            package.sort_by_key(|p| p.seq);
            let mut touched = BTreeSet::new();
            for p in package {
                included.insert(p.txid);
                weight_used += p.weight;
                touched.extend(self.descendants_of(p.txid));
                out.push(p);
            }
            for t in touched {
                if included.contains(&t) || skipped.contains(&t) {
                    continue;
                }
                if let Some(d) = self.entries.get(&t) {
                    let (_, r) = self.package(d, &included);
                    modified.insert(t, r);
                    heap.push((r, Reverse(d.seq), t));
                }
            }
        }
        out.sort_by_key(|e| e.seq);
        out.into_iter()
            .map(|e| (Arc::clone(&e.tx), e.fee))
            .collect()
    }

    /// Fee rate (units/vB) likely to confirm within `target_blocks`: the marginal rate at the
    /// point where `target_blocks` blocks' worth of the best-paying transactions is filled, or
    /// the minimum relay fee rate if the mempool holds less than that.
    pub fn estimate_fee_rate(&self, target_blocks: u32, max_block_weight: u64) -> u64 {
        let capacity = u64::from(target_blocks.max(1)) * (max_block_weight / 4);
        let mut by_rate: Vec<&MempoolEntry> = self.entries.values().collect();
        by_rate.sort_by(|a, b| {
            (u128::from(b.fee.units()) * u128::from(a.vsize))
                .cmp(&(u128::from(a.fee.units()) * u128::from(b.vsize)))
        });
        let mut used = 0u64;
        for e in by_rate {
            used += e.vsize;
            if used > capacity {
                return e.fee_rate().max(self.config.min_relay_fee_rate) + 1;
            }
        }
        self.config.min_relay_fee_rate
    }

    // -----------------------------------------------------------------------------------------
    // Persistence
    // -----------------------------------------------------------------------------------------

    /// Serialize all entries (arrival order) as `count ‖ (time u64 ‖ tx)*`.
    pub fn dump(&self) -> Vec<u8> {
        let entries = self.entries();
        let mut out = Vec::new();
        out.extend_from_slice(b"LTMP");
        write_compact_size(&mut out, entries.len() as u64);
        for e in entries {
            out.extend_from_slice(&e.time.to_le_bytes());
            e.tx.encode_to(&mut out);
        }
        out
    }

    /// Parse a [`Mempool::dump`] (the caller re-admits each transaction).
    pub fn parse_dump(
        bytes: &[u8],
    ) -> Result<Vec<(Transaction, u64)>, ltr_primitives::DecodeError> {
        let mut r = Reader::new(bytes);
        if r.take(4)? != b"LTMP" {
            return Err(ltr_primitives::DecodeError::Invalid("mempool dump magic"));
        }
        let n = r.length("mempool entries", 10_000_000)?;
        let mut out = Vec::with_capacity(n.min(bytes.len() / 64));
        for _ in 0..n {
            let time = r.u64()?;
            out.push((Transaction::decode_from(&mut r)?, time));
        }
        r.finish()?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests;

/// Review finding R-13: the stateful fuzz target drives the pool through these, and checks its
/// invariants after every step.
#[cfg(any(test, feature = "fuzzing"))]
impl Mempool {
    /// Insert `tx` without any checks: it spends `parents` (entries of the pool) and other,
    /// confirmed coins. Fuzzing and tests only.
    #[doc(hidden)]
    pub fn fuzz_insert(&mut self, tx: Transaction, fee: u64, parents: &[Txid], time: u64) {
        let weight = tx.weight();
        self.next_seq += 1;
        self.insert_entry(MempoolEntry {
            txid: tx.txid(),
            wtxid: tx.wtxid(),
            tx: Arc::new(tx),
            fee: Amount::from_units(fee),
            weight,
            vsize: weight.div_ceil(4),
            time,
            height: 0,
            seq: self.next_seq,
            parents: parents.iter().copied().collect(),
            children: BTreeSet::new(),
            anc: Rate::default(),
            desc: Rate::default(),
        });
    }

    /// Evict down to `max_vsize` ([POL-7]). Fuzzing and tests only.
    #[doc(hidden)]
    pub fn fuzz_trim(&mut self, max_vsize: u64) {
        self.config.max_vsize = max_vsize;
        self.trim_to_size();
    }

    /// Every structural invariant, or the first one broken: links are symmetric and point into
    /// the pool, parents arrived before children, the spender and wtxid maps and the total size
    /// match the entries, and each entry's kept package scores equal a fresh count and are
    /// indexed exactly once.
    #[doc(hidden)]
    pub fn check_invariants(&self) -> Result<(), String> {
        let mut vsize = 0u64;
        let mut inputs = 0usize;
        for (txid, e) in &self.entries {
            if *txid != e.txid || self.by_wtxid.get(&e.wtxid) != Some(txid) {
                return Err(format!("{txid}: id maps"));
            }
            vsize += e.vsize;
            for p in &e.parents {
                let pe = self
                    .entries
                    .get(p)
                    .ok_or(format!("{txid}: missing parent"))?;
                if !pe.children.contains(txid) || pe.seq >= e.seq {
                    return Err(format!("{txid}: parent link or order"));
                }
            }
            for c in &e.children {
                let ce = self
                    .entries
                    .get(c)
                    .ok_or(format!("{txid}: missing child"))?;
                if !ce.parents.contains(txid) {
                    return Err(format!("{txid}: child link"));
                }
            }
            for input in &e.tx.inputs {
                inputs += 1;
                if self.spenders.get(&input.prevout) != Some(txid) {
                    return Err(format!("{txid}: spender map"));
                }
            }
            let anc = self
                .ancestors_of(&e.parents)
                .iter()
                .filter_map(|a| self.entries.get(a))
                .fold(Rate::of(e), Rate::add);
            let desc = self
                .descendants_of(e.txid)
                .iter()
                .filter_map(|d| self.entries.get(d))
                .fold(Rate::of(e), Rate::add);
            if !e.anc.same(anc) || !e.desc.same(desc) {
                return Err(format!("{txid}: kept package scores"));
            }
            if !self.by_anc.contains(&Self::anc_key(e))
                || !self.by_desc.contains(&Self::desc_key(e))
            {
                return Err(format!("{txid}: score index"));
            }
        }
        if vsize != self.total_vsize {
            return Err("total vsize".into());
        }
        if inputs != self.spenders.len() || self.by_wtxid.len() != self.entries.len() {
            return Err("map sizes".into());
        }
        if self.by_anc.len() != self.entries.len() || self.by_desc.len() != self.entries.len() {
            return Err("index sizes".into());
        }
        Ok(())
    }
}
