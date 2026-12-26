//! An in-memory Lataris chain with policy-tree outputs: the test double of [`LatarisChain`] used
//! until the consensus side (S8) lands, by the engine's tests and the end-to-end tests.
//!
//! It enforces the rules a swap depends on, as design §2.2 states them: the leaf and path must
//! rebuild the output's root ([PT-TREE]); the leaf must decode ([PT-LEAF]); a version-1 leaf
//! needs a 32-byte preimage of its hash ([PT-HASH]); an absolute lock needs `lock_time ≥ T`
//! and the tip's median time past above `lock_time` ([PT-TIME]); exactly `m` ML-DSA-65 signatures
//! over `TaggedHash("LTR/ptsig", sighash ‖ leaf_hash)` under `"LATARIS/tree/v1"` ([PT-SIG]).
//! Wallets are balances; a transaction is JSON. Nothing here is consensus code.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use ltr_crypto::hash::{Hash256, sha256, sha256d};
use ltr_crypto::mldsa::{Signature, verify};

use crate::chain::{ChainTip, median_time_past};
use crate::error::{Result, SwapError};
use crate::lataris::{
    CarrierTx, LatarisChain, LeafSpendPlan, LtrOutPoint, LtrOutput, LtrSpend, MEMO_LEN,
    PreparedSpend, RawLtrTx, SpecTreeRules, TREE_SIGNING_CONTEXT, TreeRules, decode_leaf,
    tree_message,
};

/// Fee per byte of a leaf spend in the double.
pub const FEE_PER_BYTE: u64 = 1;
/// Fee of a funding transaction in the double.
pub const FUND_FEE: u64 = 1_000;
/// Size of a funding transaction in the double (its fee is 1 unit per byte).
pub const FUND_VSIZE: u64 = 1_000;
/// Size of a lock's child in the double.
pub const CHILD_VSIZE: u64 = 500;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
enum SimTxKind {
    Fund {
        wallet: String,
        root: [u8; 32],
        amount: u64,
        memo: Option<Vec<u8>>,
    },
    Spend {
        plan: LeafSpendPlan,
        sigs: Vec<Option<Vec<u8>>>,
    },
    /// A wallet's payment of `fee` for its pending funding `parent` (CPFP, [POL-8]).
    Child {
        wallet: String,
        parent: [u8; 32],
        fee: u64,
    },
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct SimTx {
    kind: SimTxKind,
    nonce: u64,
}

impl SimTx {
    /// The txid: the hash of the transaction without signatures (as Lataris txids exclude
    /// witnesses).
    fn txid(&self) -> Result<[u8; 32]> {
        let mut bare = self.clone();
        if let SimTxKind::Spend { sigs, .. } = &mut bare.kind {
            sigs.clear();
        }
        Ok(sha256d(&to_json(&bare)?).to_bytes())
    }
}

fn to_json<T: serde::Serialize>(v: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(v).map_err(|e| SwapError::Decode(e.to_string()))
}

/// Whether the leaf spend `raw` shows a preimage; `None` if it is no spend of a leaf.
#[cfg(test)]
pub(crate) fn leaf_spend_shows_x(raw: &RawLtrTx) -> Option<bool> {
    let tx: SimTx = serde_json::from_slice(&raw.bytes).ok()?;
    match tx.kind {
        SimTxKind::Spend { plan, .. } => Some(plan.preimage.is_some()),
        _ => None,
    }
}

struct Entry {
    tx: SimTx,
    height: Option<u64>,
}

struct State {
    genesis: [u8; 32],
    spacing: u64,
    next_time: u64,
    blocks: Vec<u64>,
    txs: BTreeMap<[u8; 32], Entry>,
    mempool: Vec<[u8; 32]>,
    spends: BTreeMap<LtrOutPoint, [u8; 32]>,
    balances: BTreeMap<String, u64>,
    addresses: BTreeMap<String, String>,
    counter: u64,
    /// The rate wallets price at (units per byte).
    fee_rate: u64,
    /// Refused below this rate.
    relay_floor: u64,
    /// Left in the mempool below this rate (with children).
    mining_floor: u64,
    syncing: bool,
}

impl SimTx {
    /// Its size in bytes (the double's vsize).
    fn vsize(&self) -> u64 {
        match &self.kind {
            SimTxKind::Fund { .. } => FUND_VSIZE,
            SimTxKind::Child { .. } => CHILD_VSIZE,
            SimTxKind::Spend { plan, sigs } => {
                spend_bytes(plan.leaf.len(), sigs.iter().filter(|s| s.is_some()).count())
            }
        }
    }

    /// Its fee.
    fn fee(&self) -> u64 {
        match &self.kind {
            SimTxKind::Fund { .. } => FUND_FEE,
            SimTxKind::Child { fee, .. } => *fee,
            SimTxKind::Spend { plan, .. } => plan.fee,
        }
    }
}

/// The double's size of a leaf spend with `signers` signatures and a leaf of `leaf_len` bytes.
fn spend_bytes(leaf_len: usize, signers: usize) -> u64 {
    let bytes = signers
        .saturating_mul(ltr_crypto::SIGNATURE_LEN)
        .saturating_add(leaf_len)
        .saturating_add(400);
    u64::try_from(bytes).unwrap_or(u64::MAX)
}

impl State {
    fn tip(&self) -> Result<ChainTip> {
        let height = self
            .blocks
            .len()
            .checked_sub(1)
            .ok_or_else(|| SwapError::Range("no blocks".into()))?;
        let time = *self
            .blocks
            .last()
            .ok_or_else(|| SwapError::Range("no blocks".into()))?;
        let start = self.blocks.len().saturating_sub(11);
        let mtp = median_time_past(self.blocks.get(start..).unwrap_or_default())
            .ok_or_else(|| SwapError::Range("no blocks".into()))?;
        let height = u64::try_from(height).map_err(|_| SwapError::overflow("height"))?;
        Ok(ChainTip {
            height,
            hash: sha256(&height.to_le_bytes()).to_bytes(),
            time,
            mtp,
        })
    }

    fn confirmations(&self, height: Option<u64>) -> Result<u32> {
        let Some(h) = height else { return Ok(0) };
        let tip = self.tip()?.height;
        let c = tip
            .checked_sub(h)
            .and_then(|d| d.checked_add(1))
            .ok_or_else(|| SwapError::overflow("confirmations"))?;
        u32::try_from(c).map_err(|_| SwapError::overflow("confirmations"))
    }

    fn tree_output(&self, op: &LtrOutPoint) -> Option<([u8; 32], u64)> {
        let e = self.txs.get(&op.txid)?;
        match (&e.tx.kind, op.vout) {
            (SimTxKind::Fund { root, amount, .. }, 0) => Some((*root, *amount)),
            _ => None,
        }
    }

    fn pending_debits(&self, wallet: &str) -> u64 {
        self.mempool
            .iter()
            .filter_map(|id| self.txs.get(id))
            .filter_map(|e| match &e.tx.kind {
                SimTxKind::Fund {
                    wallet: w, amount, ..
                } if w == wallet => amount.checked_add(FUND_FEE),
                SimTxKind::Child { wallet: w, fee, .. } if w == wallet => Some(*fee),
                _ => None,
            })
            .fold(0u64, u64::saturating_add)
    }

    fn check(&self, tx: &SimTx) -> Result<()> {
        match &tx.kind {
            SimTxKind::Fund {
                wallet,
                amount,
                memo,
                ..
            } => {
                let balance = self.balances.get(wallet).copied().unwrap_or(0);
                let need = amount
                    .checked_add(FUND_FEE)
                    .and_then(|n| n.checked_add(self.pending_debits(wallet)))
                    .ok_or_else(|| SwapError::overflow("amount"))?;
                if balance < need {
                    return Err(SwapError::Refused(format!("{wallet}: insufficient funds")));
                }
                if memo.as_ref().is_some_and(|m| m.len() != MEMO_LEN) {
                    return Err(SwapError::Refused("a memo is 78 bytes".into()));
                }
                Ok(())
            }
            SimTxKind::Spend { plan, sigs } => self.check_spend(plan, sigs),
            SimTxKind::Child {
                wallet,
                parent,
                fee,
            } => {
                let funds_it = self.txs.get(parent).is_some_and(
                    |e| matches!(&e.tx.kind, SimTxKind::Fund { wallet: w, .. } if w == wallet),
                );
                if !funds_it {
                    return Err(SwapError::Refused("not a funding of this wallet".into()));
                }
                let balance = self.balances.get(wallet).copied().unwrap_or(0);
                let need = fee.saturating_add(self.pending_debits(wallet));
                if balance < need {
                    return Err(SwapError::Refused(format!("{wallet}: insufficient funds")));
                }
                Ok(())
            }
        }
    }

    fn check_spend(&self, plan: &LeafSpendPlan, sigs: &[Option<Vec<u8>>]) -> Result<()> {
        let refuse = |why: &str| Err(SwapError::Refused(why.to_string()));
        let Some((root, value)) = self.tree_output(&plan.outpoint) else {
            return refuse("not a policy-tree output");
        };
        if self
            .spends
            .get(&plan.outpoint)
            .and_then(|t| self.txs.get(t))
            .is_some_and(|e| e.height.is_some())
        {
            return refuse("already spent");
        }
        if plan.value != value || plan.fee > value {
            return refuse("wrong value or fee");
        }
        let rules = SpecTreeRules;
        let leaf =
            decode_leaf(&plan.leaf).map_err(|e| SwapError::Refused(format!("PT-LEAF: {e}")))?;
        let leaf_hash = rules.leaf_hash(&plan.leaf);
        let path: Vec<Hash256> = plan.path.iter().map(|p| Hash256::from_bytes(*p)).collect();
        if path.len() > 8 || rules.fold(leaf_hash, &path).to_bytes() != root {
            return refuse("PT-TREE: the leaf and path do not give the root");
        }
        let mtp = self.tip()?.mtp;
        if leaf.absolute != 0 && plan.lock_time < leaf.absolute {
            return refuse("PT-TIME: lock_time below the leaf's lock");
        }
        if plan.lock_time != 0 && plan.lock_time >= mtp {
            return refuse("PT-TIME: not final (tip MTP not above lock_time)");
        }
        match (leaf.hash_lock, plan.preimage) {
            (Some(h), Some(x)) if sha256(&x).to_bytes() == h => {}
            (Some(_), _) => return refuse("PT-HASH: preimage missing or wrong"),
            (None, Some(_)) => return refuse("PT-HASH: a preimage on a version-0 leaf"),
            (None, None) => {}
        }
        if sigs.len() != leaf.keys.len()
            || sigs.iter().filter(|s| s.is_some()).count() != usize::from(leaf.threshold)
        {
            return refuse("PT-SIG: wrong number of signatures");
        }
        let message = spend_message(plan)?;
        for (key, sig) in leaf.keys.iter().zip(sigs) {
            if let Some(sig) = sig {
                let ok = Signature::from_slice(sig)
                    .is_ok_and(|s| verify(key, &message, TREE_SIGNING_CONTEXT, &s));
                if !ok {
                    return refuse("PT-SIG: bad signature");
                }
            }
        }
        Ok(())
    }

    fn mine_one(&mut self) -> Result<()> {
        let mtp = self.tip()?.mtp;
        let time = self.next_time.max(mtp.saturating_add(1));
        let height = u64::try_from(self.blocks.len()).map_err(|_| SwapError::overflow("height"))?;
        self.blocks.push(time);
        let pool = std::mem::take(&mut self.mempool);
        // A funding counts with its children's fees and sizes ([POL-8]); a child is mined with its
        // parent, or after it.
        let package = |s: &Self, id: &[u8; 32]| -> (u64, u64) {
            let Some(e) = s.txs.get(id) else {
                return (0, 1);
            };
            let mut fee = e.tx.fee();
            let mut size = e.tx.vsize();
            for c in &pool {
                if let Some(SimTxKind::Child { parent, .. }) = s.txs.get(c).map(|x| &x.tx.kind)
                    && parent == id
                    && let Some(ce) = s.txs.get(c)
                {
                    fee = fee.saturating_add(ce.tx.fee());
                    size = size.saturating_add(ce.tx.vsize());
                }
            }
            (fee, size)
        };
        let mut mined: Vec<[u8; 32]> = Vec::new();
        for id in &pool {
            let Some(e) = self.txs.get(id) else { continue };
            let ok = match &e.tx.kind {
                SimTxKind::Child { parent, .. } => {
                    mined.contains(parent)
                        || self.txs.get(parent).is_some_and(|p| p.height.is_some())
                }
                SimTxKind::Fund { .. } => {
                    let (fee, size) = package(self, id);
                    fee >= self.mining_floor.saturating_mul(size)
                }
                SimTxKind::Spend { .. } => {
                    e.tx.fee() >= self.mining_floor.saturating_mul(e.tx.vsize())
                }
            };
            if ok {
                mined.push(*id);
            } else {
                self.mempool.push(*id);
            }
        }
        for id in mined {
            let Some(e) = self.txs.get_mut(&id) else {
                continue;
            };
            e.height = Some(height);
            match &e.tx.kind {
                SimTxKind::Fund { wallet, amount, .. } => {
                    let debit = amount.saturating_add(FUND_FEE);
                    let b = self.balances.entry(wallet.clone()).or_insert(0);
                    *b = b.saturating_sub(debit);
                }
                SimTxKind::Child { wallet, fee, .. } => {
                    let fee = *fee;
                    let b = self.balances.entry(wallet.clone()).or_insert(0);
                    *b = b.saturating_sub(fee);
                }
                SimTxKind::Spend { plan, .. } => {
                    let credit = plan.value.saturating_sub(plan.fee);
                    if let Some(w) = self.addresses.get(&plan.dest).cloned() {
                        let b = self.balances.entry(w).or_insert(0);
                        *b = b.saturating_add(credit);
                    }
                }
            }
        }
        self.next_time = time.saturating_add(self.spacing);
        Ok(())
    }
}

fn spend_message(plan: &LeafSpendPlan) -> Result<[u8; 32]> {
    let unsigned = to_json(&SimTx {
        kind: SimTxKind::Spend {
            plan: plan.clone(),
            sigs: Vec::new(),
        },
        nonce: 0,
    })?;
    let sighash = sha256(&unsigned);
    Ok(tree_message(&sighash, &SpecTreeRules.leaf_hash(&plan.leaf)).to_bytes())
}

/// The simulated chain, shared by every wallet made from it.
#[derive(Clone)]
pub struct SimLataris {
    inner: Arc<Mutex<State>>,
}

impl SimLataris {
    /// A chain with `genesis`, its genesis block at `start_time`, blocks `spacing` seconds apart.
    pub fn new(genesis: [u8; 32], start_time: u64, spacing: u64) -> Self {
        Self {
            inner: Arc::new(Mutex::new(State {
                genesis,
                spacing,
                next_time: start_time.saturating_add(spacing),
                blocks: vec![start_time],
                txs: BTreeMap::new(),
                mempool: Vec::new(),
                spends: BTreeMap::new(),
                balances: BTreeMap::new(),
                addresses: BTreeMap::new(),
                counter: 0,
                fee_rate: FEE_PER_BYTE,
                relay_floor: 0,
                mining_floor: 0,
                syncing: false,
            })),
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        self.inner.lock().map_err(|_| SwapError::Source {
            source_name: "sim".into(),
            detail: "poisoned".into(),
        })
    }

    /// A wallet named `name` on this chain.
    pub fn wallet(&self, name: &str) -> SimWallet {
        SimWallet {
            chain: self.clone(),
            name: name.to_string(),
        }
    }

    /// Give `wallet` `amount` (confirmed).
    pub fn credit(&self, wallet: &str, amount: u64) -> Result<()> {
        let mut s = self.lock()?;
        let b = s.balances.entry(wallet.to_string()).or_insert(0);
        *b = b
            .checked_add(amount)
            .ok_or_else(|| SwapError::overflow("balance"))?;
        Ok(())
    }

    /// The confirmed balance of `wallet`.
    pub fn balance(&self, wallet: &str) -> Result<u64> {
        Ok(self.lock()?.balances.get(wallet).copied().unwrap_or(0))
    }

    /// Mine `n` blocks, each `spacing` after the last (or one second after the MTP).
    pub fn mine(&self, n: u32) -> Result<()> {
        let mut s = self.lock()?;
        for _ in 0..n {
            s.mine_one()?;
        }
        Ok(())
    }

    /// The next block's time.
    pub fn set_time(&self, t: u64) -> Result<()> {
        self.lock()?.next_time = t;
        Ok(())
    }

    /// Mine until the tip's median time past is above `t`.
    pub fn mine_until_mtp_above(&self, t: u64) -> Result<()> {
        let mut s = self.lock()?;
        if s.next_time <= t {
            s.next_time = t.saturating_add(1);
        }
        for _ in 0..64 {
            if s.tip()?.mtp > t {
                return Ok(());
            }
            s.mine_one()?;
        }
        Err(SwapError::Range("the MTP did not pass the time".into()))
    }

    /// Whether its node says that it knows of later blocks than it has.
    pub fn set_syncing(&self, syncing: bool) -> Result<()> {
        self.lock()?.syncing = syncing;
        Ok(())
    }

    /// Every node forgets its mempool.
    pub fn lose_mempool(&self) -> Result<()> {
        let mut s = self.lock()?;
        for txid in std::mem::take(&mut s.mempool) {
            s.txs.remove(&txid);
            s.spends.retain(|_, by| *by != txid);
        }
        Ok(())
    }

    /// How many transactions wait in the mempool.
    pub fn mempool_len(&self) -> Result<usize> {
        Ok(self.lock()?.mempool.len())
    }

    /// The fee rate wallets price leaf spends at and report ([`LatarisChain::fee_rate_now`]),
    /// units per byte.
    pub fn set_fee_rate(&self, rate: u64) -> Result<()> {
        self.lock()?.fee_rate = rate;
        Ok(())
    }

    /// The relay floor: a transaction paying less per byte is refused ([POL-1]).
    pub fn set_relay_floor(&self, rate: u64) -> Result<()> {
        self.lock()?.relay_floor = rate;
        Ok(())
    }

    /// The miners' floor: a transaction (with its children, [POL-8]) paying less per byte stays
    /// in the mempool (a fee spike).
    pub fn set_mining_floor(&self, rate: u64) -> Result<()> {
        self.lock()?.mining_floor = rate;
        Ok(())
    }

    /// The tip.
    pub fn tip(&self) -> Result<ChainTip> {
        self.lock()?.tip()
    }
}

/// One wallet of a [`SimLataris`].
#[derive(Clone)]
pub struct SimWallet {
    chain: SimLataris,
    name: String,
}

impl SimWallet {
    /// The wallet's name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl LatarisChain for SimWallet {
    fn genesis(&self) -> [u8; 32] {
        self.chain.lock().map_or([0; 32], |s| s.genesis)
    }

    fn tip(&self) -> Result<ChainTip> {
        self.chain.tip()
    }

    fn at_tip(&self) -> Result<bool> {
        Ok(!self.chain.lock()?.syncing)
    }

    fn build_fund_tree(
        &self,
        root: &[u8; 32],
        amount: u64,
        memo: Option<&[u8; MEMO_LEN]>,
    ) -> Result<RawLtrTx> {
        let mut s = self.chain.lock()?;
        s.counter = s.counter.saturating_add(1);
        let tx = SimTx {
            kind: SimTxKind::Fund {
                wallet: self.name.clone(),
                root: *root,
                amount,
                memo: memo.map(|m| m.to_vec()),
            },
            nonce: s.counter,
        };
        s.check(&tx)?;
        Ok(RawLtrTx {
            txid: tx.txid()?,
            bytes: to_json(&tx)?,
        })
    }

    fn find_tree_outputs(&self, root: &[u8; 32]) -> Result<Vec<LtrOutput>> {
        let s = self.chain.lock()?;
        let mut out = Vec::new();
        for (txid, e) in &s.txs {
            if let SimTxKind::Fund {
                root: r, amount, ..
            } = &e.tx.kind
                && r == root
            {
                out.push(LtrOutput {
                    outpoint: LtrOutPoint {
                        txid: *txid,
                        vout: 0,
                    },
                    value: *amount,
                    confirmations: s.confirmations(e.height)?,
                });
            }
        }
        Ok(out)
    }

    fn leaf_spend_fee(&self, leaf_len: usize, signers: usize) -> Result<u64> {
        let rate = self.chain.lock()?.fee_rate;
        spend_bytes(leaf_len, signers)
            .checked_mul(rate)
            .ok_or_else(|| SwapError::overflow("fee"))
    }

    fn prepare_leaf_spend(&self, plan: &LeafSpendPlan) -> Result<PreparedSpend> {
        Ok(PreparedSpend {
            plan: plan.clone(),
            message: spend_message(plan)?,
            unsigned: Vec::new(),
        })
    }

    fn finish_leaf_spend(
        &self,
        prepared: &PreparedSpend,
        sigs: &[Option<Vec<u8>>],
    ) -> Result<RawLtrTx> {
        let tx = SimTx {
            kind: SimTxKind::Spend {
                plan: prepared.plan.clone(),
                sigs: sigs.to_vec(),
            },
            nonce: 0,
        };
        Ok(RawLtrTx {
            txid: tx.txid()?,
            bytes: to_json(&tx)?,
        })
    }

    fn broadcast(&self, raw: &RawLtrTx) -> Result<()> {
        let tx: SimTx =
            serde_json::from_slice(&raw.bytes).map_err(|e| SwapError::Decode(e.to_string()))?;
        let txid = tx.txid()?;
        let mut s = self.chain.lock()?;
        if s.txs.contains_key(&txid) {
            return Ok(());
        }
        s.check(&tx)?;
        if tx.fee() < s.relay_floor.saturating_mul(tx.vsize()) {
            return Err(SwapError::Refused(
                "[POL-1] fee below minimum relay fee".into(),
            ));
        }
        if let SimTxKind::Spend { plan, .. } = &tx.kind {
            // [POL-6]: a spend of an output a mempool transaction spends replaces it when it pays
            // at least that one's fee plus one unit per byte of its own size.
            if let Some(old) = s.spends.get(&plan.outpoint).copied() {
                let old_fee = s.txs.get(&old).map_or(0, |e| e.tx.fee());
                if tx.fee() < old_fee.saturating_add(tx.vsize()) {
                    return Err(SwapError::Refused(format!(
                        "[POL-6] fee {} must be at least {}",
                        tx.fee(),
                        old_fee.saturating_add(tx.vsize())
                    )));
                }
                s.txs.remove(&old);
                s.mempool.retain(|t| *t != old);
            }
            s.spends.insert(plan.outpoint, txid);
        }
        s.txs.insert(txid, Entry { tx, height: None });
        s.mempool.push(txid);
        Ok(())
    }

    fn find_spend(&self, outpoint: &LtrOutPoint) -> Result<Option<LtrSpend>> {
        let s = self.chain.lock()?;
        let Some(txid) = s.spends.get(outpoint).copied() else {
            return Ok(None);
        };
        let Some(e) = s.txs.get(&txid) else {
            return Ok(None);
        };
        let preimage = match &e.tx.kind {
            SimTxKind::Spend { plan, .. } => plan.preimage,
            SimTxKind::Fund { .. } | SimTxKind::Child { .. } => None,
        };
        Ok(Some(LtrSpend {
            txid,
            preimage,
            confirmations: s.confirmations(e.height)?,
        }))
    }

    fn confirmations(&self, txid: &[u8; 32]) -> Result<Option<u32>> {
        let s = self.chain.lock()?;
        match s.txs.get(txid) {
            Some(e) => Ok(Some(s.confirmations(e.height)?)),
            None => Ok(None),
        }
    }

    fn carriers(&self) -> Result<Vec<CarrierTx>> {
        let s = self.chain.lock()?;
        let mut out = Vec::new();
        for (txid, e) in &s.txs {
            if let SimTxKind::Fund {
                wallet,
                root,
                amount,
                memo: Some(m),
            } = &e.tx.kind
                && *wallet == self.name
                && let Ok(memo) = <[u8; MEMO_LEN]>::try_from(m.as_slice())
            {
                out.push(CarrierTx {
                    txid: *txid,
                    memo,
                    tree_outputs: vec![(
                        LtrOutPoint {
                            txid: *txid,
                            vout: 0,
                        },
                        *root,
                        *amount,
                    )],
                });
            }
        }
        Ok(out)
    }

    fn payout_address(&self) -> Result<String> {
        let mut s = self.chain.lock()?;
        s.counter = s.counter.saturating_add(1);
        let a = format!("sim:{}:{}", self.name, s.counter);
        s.addresses.insert(a.clone(), self.name.clone());
        Ok(a)
    }

    fn fee_rate_now(&self) -> u64 {
        self.chain.lock().map_or(FEE_PER_BYTE, |s| s.fee_rate)
    }

    fn vsize(&self, tx: &RawLtrTx) -> Result<u64> {
        let tx: SimTx =
            serde_json::from_slice(&tx.bytes).map_err(|e| SwapError::Decode(e.to_string()))?;
        Ok(tx.vsize())
    }

    fn lock_child(
        &self,
        lock: &RawLtrTx,
        rate: u64,
        budget: u64,
    ) -> Result<Option<crate::lataris::bump::LockChild>> {
        let mut s = self.chain.lock()?;
        let ours = s.txs.get(&lock.txid).is_some_and(|e| {
            e.height.is_none()
                && matches!(&e.tx.kind, SimTxKind::Fund { wallet, .. } if *wallet == self.name)
        });
        if !ours {
            return Ok(None);
        }
        let fee = rate
            .saturating_mul(FUND_VSIZE.saturating_add(CHILD_VSIZE))
            .saturating_sub(FUND_FEE)
            .max(CHILD_VSIZE)
            .min(budget);
        if fee < CHILD_VSIZE {
            return Ok(None);
        }
        s.counter = s.counter.saturating_add(1);
        let tx = SimTx {
            kind: SimTxKind::Child {
                wallet: self.name.clone(),
                parent: lock.txid,
                fee,
            },
            nonce: s.counter,
        };
        s.check(&tx)?;
        Ok(Some(crate::lataris::bump::LockChild {
            tx: RawLtrTx {
                txid: tx.txid()?,
                bytes: to_json(&tx)?,
            },
            fee,
            parent_fee: FUND_FEE,
        }))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::lataris::{SwapTree, sign_tree};
    use ltr_crypto::mldsa::SecretKey;

    const T0: u64 = 1_800_000_000;

    fn key(i: u8) -> SecretKey {
        SecretKey::from_seed(&[i; 32])
    }

    struct Setup {
        chain: SimLataris,
        taker: SimWallet,
        maker: SimWallet,
        tree: SwapTree,
        outpoint: LtrOutPoint,
        x: [u8; 32],
    }

    fn setup() -> Setup {
        let chain = SimLataris::new([1; 32], T0, 30);
        chain.mine(11).unwrap();
        chain.credit("taker", 1_000_000).unwrap();
        let taker = chain.wallet("taker");
        let maker = chain.wallet("maker");
        let x = [42u8; 32];
        let h = sha256(&x).to_bytes();
        let t1 = T0 + 3_600;
        let tree = SwapTree::sells_ltr(
            &SpecTreeRules,
            &key(1).public_key(),
            &key(2).public_key(),
            &h,
            t1,
        )
        .unwrap();
        let fund = taker
            .build_fund_tree(&tree.root.to_bytes(), 500_000, Some(&[1; MEMO_LEN]))
            .unwrap();
        taker.broadcast(&fund).unwrap();
        chain.mine(1).unwrap();
        let outs = taker.find_tree_outputs(&tree.root.to_bytes()).unwrap();
        assert_eq!(outs.len(), 1);
        assert_eq!(outs[0].confirmations, 1);
        Setup {
            outpoint: outs[0].outpoint,
            chain,
            taker,
            maker,
            tree,
            x,
        }
    }

    fn plan(
        s: &Setup,
        leaf: &crate::lataris::BuiltLeaf,
        preimage: Option<[u8; 32]>,
        lock_time: u64,
        dest: &str,
    ) -> LeafSpendPlan {
        LeafSpendPlan {
            outpoint: s.outpoint,
            value: 500_000,
            leaf: leaf.bytes.clone(),
            path: leaf.path_bytes(),
            preimage,
            lock_time,
            dest: dest.to_string(),
            fee: 5_000,
        }
    }

    fn signed(w: &SimWallet, p: &LeafSpendPlan, sigs: &[Option<&SecretKey>]) -> RawLtrTx {
        let prep = w.prepare_leaf_spend(p).unwrap();
        let sigs: Vec<_> = sigs
            .iter()
            .map(|k| k.map(|k| sign_tree(k, &prep.message).unwrap()))
            .collect();
        w.finish_leaf_spend(&prep, &sigs).unwrap()
    }

    #[test]
    fn claim_needs_preimage_and_key() {
        let s = setup();
        let dest = s.maker.payout_address().unwrap();
        let wrong_x = plan(&s, &s.tree.maker, Some([0; 32]), 0, &dest);
        assert!(
            s.maker
                .broadcast(&signed(&s.maker, &wrong_x, &[Some(&key(2))]))
                .is_err()
        );
        let no_x = plan(&s, &s.tree.maker, None, 0, &dest);
        assert!(
            s.maker
                .broadcast(&signed(&s.maker, &no_x, &[Some(&key(2))]))
                .is_err()
        );
        let good = plan(&s, &s.tree.maker, Some(s.x), 0, &dest);
        assert!(
            s.maker
                .broadcast(&signed(&s.maker, &good, &[Some(&key(3))]))
                .is_err(),
            "wrong key"
        );
        s.maker
            .broadcast(&signed(&s.maker, &good, &[Some(&key(2))]))
            .unwrap();
        let spend = s.taker.find_spend(&s.outpoint).unwrap().unwrap();
        assert_eq!(spend.preimage, Some(s.x));
        s.chain.mine(1).unwrap();
        assert_eq!(s.chain.balance("maker").unwrap(), 495_000);
        assert_eq!(
            s.chain.balance("taker").unwrap(),
            1_000_000 - 500_000 - FUND_FEE
        );
    }

    #[test]
    fn refund_waits_for_mtp() {
        let s = setup();
        let t1 = s.tree.taker.spec.absolute;
        let dest = s.taker.payout_address().unwrap();
        let early = plan(&s, &s.tree.taker, None, t1, &dest);
        assert!(
            s.taker
                .broadcast(&signed(&s.taker, &early, &[Some(&key(1))]))
                .is_err()
        );
        let below = plan(&s, &s.tree.taker, None, t1 - 1, &dest);
        s.chain.mine_until_mtp_above(t1).unwrap();
        assert!(
            s.taker
                .broadcast(&signed(&s.taker, &below, &[Some(&key(1))]))
                .is_err(),
            "lock_time below T"
        );
        s.taker
            .broadcast(&signed(&s.taker, &early, &[Some(&key(1))]))
            .unwrap();
        s.chain.mine(1).unwrap();
        assert_eq!(
            s.chain.balance("taker").unwrap(),
            1_000_000 - FUND_FEE - 5_000
        );
    }

    #[test]
    fn joint_needs_both_signatures() {
        let s = setup();
        let dest = s.taker.payout_address().unwrap();
        let p = plan(&s, &s.tree.joint, None, 0, &dest);
        assert!(
            s.taker
                .broadcast(&signed(&s.taker, &p, &[Some(&key(1)), None]))
                .is_err()
        );
        s.taker
            .broadcast(&signed(&s.taker, &p, &[Some(&key(1)), Some(&key(2))]))
            .unwrap();
    }

    #[test]
    fn hidden_leaf_cannot_spend() {
        let s = setup();
        let rules = SpecTreeRules;
        // A leaf that is not in the tree, with a path that folds elsewhere.
        let other = SwapTree::sells_ltr(
            &rules,
            &key(1).public_key(),
            &key(4).public_key(),
            &[0; 32],
            T0 + 1,
        )
        .unwrap();
        let dest = s.maker.payout_address().unwrap();
        let p = plan(&s, &other.maker, Some([0; 32]), 0, &dest);
        assert!(
            s.maker
                .broadcast(&signed(&s.maker, &p, &[Some(&key(4))]))
                .is_err()
        );
    }

    /// A claim of `s`'s lock by the maker paying `fee`.
    fn claim_at(s: &Setup, dest: &str, fee: u64) -> RawLtrTx {
        let mut p = plan(s, &s.tree.maker, Some(s.x), 0, dest);
        p.fee = fee;
        signed(&s.maker, &p, &[Some(&key(2))])
    }

    #[test]
    fn a_spend_paying_enough_more_replaces_one_in_the_mempool() {
        let s = setup();
        let dest = s.maker.payout_address().unwrap();
        let first = claim_at(&s, &dest, 5_000);
        s.maker.broadcast(&first).unwrap();
        let size = s.maker.vsize(&first).unwrap();
        assert!(
            size > 5_000,
            "a one-signature claim is over 5,000 bytes: {size}"
        );
        // [POL-6]: at least the evicted fee plus one unit per byte of its own size.
        let short = claim_at(&s, &dest, 5_000 + size - 1);
        assert!(s.maker.broadcast(&short).is_err());
        let more = claim_at(&s, &dest, 5_000 + size);
        s.maker.broadcast(&more).unwrap();
        assert_eq!(s.maker.confirmations(&first.txid).unwrap(), None, "evicted");
        assert_eq!(
            s.maker.find_spend(&s.outpoint).unwrap().unwrap().txid,
            more.txid
        );
        s.chain.mine(1).unwrap();
        assert_eq!(s.maker.confirmations(&more.txid).unwrap(), Some(1));
        // A confirmed spend is never replaced.
        let late = claim_at(&s, &dest, 20_000);
        assert!(s.maker.broadcast(&late).is_err());
    }

    #[test]
    fn miners_leave_what_pays_under_their_floor_in_the_mempool() {
        let s = setup();
        let dest = s.maker.payout_address().unwrap();
        s.chain.set_mining_floor(2).unwrap();
        let low = claim_at(&s, &dest, 5_000);
        s.maker.broadcast(&low).unwrap();
        s.chain.mine(3).unwrap();
        assert_eq!(s.maker.confirmations(&low.txid).unwrap(), Some(0), "held");
        let size = s.maker.vsize(&low).unwrap();
        let high = claim_at(&s, &dest, 2 * size);
        s.maker.broadcast(&high).unwrap();
        s.chain.mine(1).unwrap();
        assert_eq!(s.maker.confirmations(&high.txid).unwrap(), Some(1));
    }

    #[test]
    fn the_relay_floor_refuses_and_the_fee_rate_prices_leaf_spends() {
        let s = setup();
        let dest = s.maker.payout_address().unwrap();
        s.chain.set_relay_floor(2).unwrap();
        let low = claim_at(&s, &dest, 5_000);
        assert!(s.maker.broadcast(&low).is_err(), "under the relay floor");
        s.chain.set_fee_rate(3).unwrap();
        assert_eq!(s.maker.fee_rate_now(), 3);
        let one = s.maker.leaf_spend_fee(s.tree.maker.bytes.len(), 1).unwrap();
        let p = plan(&s, &s.tree.maker, Some(s.x), 0, &dest);
        let size = s
            .maker
            .vsize(&signed(&s.maker, &p, &[Some(&key(2))]))
            .unwrap();
        assert_eq!(one, 3 * size, "a leaf spend is priced at the rate");
    }

    #[test]
    fn a_lock_s_child_pays_for_both_from_the_wallet() {
        let chain = SimLataris::new([1; 32], T0, 30);
        chain.mine(11).unwrap();
        chain.credit("taker", 1_000_000).unwrap();
        let taker = chain.wallet("taker");
        chain.set_mining_floor(3).unwrap();
        let fund = taker
            .build_fund_tree(&[5; 32], 500_000, Some(&[1; MEMO_LEN]))
            .unwrap();
        taker.broadcast(&fund).unwrap();
        chain.mine(2).unwrap();
        assert_eq!(taker.confirmations(&fund.txid).unwrap(), Some(0), "held");
        assert_eq!(taker.vsize(&fund).unwrap(), FUND_VSIZE);
        assert!(
            taker.lock_child(&fund, 3, 100).unwrap().is_none(),
            "a budget that buys no child"
        );
        let child = taker.lock_child(&fund, 3, 10_000).unwrap().unwrap();
        assert_eq!(child.parent_fee, FUND_FEE);
        assert_eq!(child.fee, 3 * (FUND_VSIZE + CHILD_VSIZE) - FUND_FEE);
        taker.broadcast(&child.tx).unwrap();
        chain.mine(1).unwrap();
        assert_eq!(taker.confirmations(&fund.txid).unwrap(), Some(1));
        assert_eq!(taker.confirmations(&child.tx.txid).unwrap(), Some(1));
        assert_eq!(
            chain.balance("taker").unwrap(),
            1_000_000 - 500_000 - FUND_FEE - child.fee
        );
    }

    #[test]
    fn insufficient_funds_and_carriers() {
        let s = setup();
        assert!(s.maker.build_fund_tree(&[0; 32], 1, None).is_err());
        let c = s.taker.carriers().unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].tree_outputs[0].1, s.tree.root.to_bytes());
        assert_eq!(s.maker.carriers().unwrap().len(), 0);
    }
}
