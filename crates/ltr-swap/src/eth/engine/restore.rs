//! Restore of Ethereum-pair swaps from the recovery words alone (design §4.4).
//!
//! For each `n` until [`crate::engine::restore::GAP`] consecutive indices show no trace:
//! 1. Lataris: the wallet's transactions with a 78-byte carrier of version `0x02`; a memo that
//!    opens under `k_memo(n)` and `H_n` counts only if the taker's refund leaf (T1, key `n`)
//!    with its sibling rebuilds a tree output of that transaction (the taker sold LTR). The
//!    maker's Ethereum lock is then the one with `H_n`, recipient the swap address `n`,
//!    `refundTo` the memo's maker address, timelock T2 and an empty memo.
//! 2. Ethereum: every `Locked` event of `H_n` whose `refundTo` is the swap address `n` is tried;
//!    only a memo that opens and whose T1, asset and maker address are the lock's counts (the
//!    contract emitted the event, and the id rebuilds from its fields and the memo: a bogus
//!    memo, even on a copied lock, is ignored). The maker's Lataris lock is the tree rebuilt
//!    from the taker's claim leaf and the memo's sibling (the taker sold ETH or a token).
//!
//! A restored swap continues from what the chains show; a counterparty lock not seen at
//! restore is not looked for by amount, so that swap refunds at T1. A restore does not know the
//! agreed amount and anyone can lock a few units to the same fields: it takes the largest lock
//! found, and never reveals `x` for one under [`min_restored_lock`] (it refunds at T1 instead).

use ltr_crypto::hash::Hash256;

use crate::error::{Result, SwapError};
use crate::eth::contract::memo_hash;
use crate::eth::engine::EvmEngine;
use crate::eth::memo::{EvmMemoFields, open_evm, open_evm_slice};
use crate::eth::quorum::LockFact;
use crate::eth::record::EvmSwapRecord;
use crate::eth::terms::{EvmDirection, EvmPair, EvmTerms};
use crate::eth::{Address, Asset};
use crate::lataris::tree::root_from_taker_leaf;
use crate::lataris::{CarrierTx, LeafSpec, LtrOutPoint};
use crate::record::{Role, State};
use crate::terms::Signed;

/// The least a counterparty's Ethereum lock found by a restore must hold before the restored
/// swap claims it, revealing `x`: 0.01 ETH, or 10 dollar-token units (about the Bitcoin pairs'
/// 100 × dust). The Lataris leg uses [`crate::engine::restore::min_restored_lock`].
pub const fn min_restored_lock(asset: Asset) -> u128 {
    match asset {
        Asset::Eth => 10_000_000_000_000_000,
        Asset::Usdc | Asset::Usdt => 10_000_000,
    }
}

/// What a restore found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EvmRestoreReport {
    /// Swaps rebuilt (ids).
    pub restored: Vec<[u8; 16]>,
    /// Swap addresses holding ETH: index, address, wei, whether a swap names them.
    pub funded: Vec<(u32, Address, u128, bool)>,
}

/// The taker sold LTR in this carrier: the memo, the lock output, its value and the root.
type LtrMatch = (EvmMemoFields, LtrOutPoint, u64, [u8; 32]);

impl EvmEngine {
    fn ltr_match(&self, n: u32, c: &CarrierTx) -> Result<Option<LtrMatch>> {
        let h = self.keys.hash_lock(n)?;
        let Some(f) = open_evm(&*self.keys.memo_key(n)?, &h, &c.memo) else {
            return Ok(None);
        };
        let leaf = self.rules.encode_leaf(&LeafSpec {
            threshold: 1,
            keys: vec![self.keys.lataris_key(n)?.public_key()],
            relative: 0,
            absolute: u64::from(f.t1),
            hash_lock: None,
        })?;
        let root =
            root_from_taker_leaf(&*self.rules, &leaf, &Hash256::from_bytes(f.sibling)).to_bytes();
        Ok(c.tree_outputs
            .iter()
            .find(|(_, r, _)| *r == root)
            .map(|(op, r, v)| (f, *op, *v, *r)))
    }

    /// The taker's own Ethereum locks of swap `n` among `facts`, with their memos.
    fn eth_matches(&self, n: u32, facts: &[LockFact]) -> Result<Vec<(EvmMemoFields, LockFact)>> {
        let hash_lock = self.keys.hash_lock(n)?;
        let memo_key = self.keys.memo_key(n)?;
        let me = self.eth_keys.key(n)?.address();
        Ok(facts
            .iter()
            .filter(|fact| fact.event.params.refund_to == me)
            .filter_map(|fact| {
                let memo = open_evm_slice(&memo_key, &hash_lock, &fact.event.memo)?;
                let lock = &fact.event.params;
                let ok = u64::from(memo.t1) == lock.timelock
                    && lock.recipient == memo.maker_eth
                    && self.deployment().asset_of(&lock.token) == Some(memo.asset);
                ok.then(|| (memo, fact.clone()))
            })
            .collect())
    }

    /// Whether swap index `n` has a trace on Lataris (a memo of ours) or Ethereum (a lock of
    /// `H_n`, or a used swap address).
    pub(crate) fn index_used(&self, n: u32) -> Result<bool> {
        for c in self.ltr.carriers()? {
            if self.ltr_match(n, &c)?.is_some() {
                return Ok(true);
            }
        }
        if !self.eth.locks(&self.keys.hash_lock(n)?)?.is_empty() {
            return Ok(true);
        }
        Ok(self.eth.any_mined_nonce(&self.eth_keys.key(n)?.address())? > 0)
    }

    /// Rebuild every Ethereum-pair swap of this wallet from the chains, scanning indices until
    /// `gap` consecutive ones show nothing. Records that exist are left as they are.
    pub fn restore(&self, gap: u32) -> Result<EvmRestoreReport> {
        let mut report = EvmRestoreReport::default();
        let carriers = self.ltr.carriers()?;
        let known: Vec<EvmSwapRecord> = self.store.list()?;
        let (mut n, mut misses, mut highest) = (0u32, 0u32, None);
        while misses < gap {
            let mut referenced = known.iter().any(|r| r.n == n && r.role == Role::Taker);
            let h = self.keys.hash_lock(n)?;
            let facts = self.eth.locks(&h)?;
            for c in &carriers {
                if let Some(m) = self.ltr_match(n, c)? {
                    referenced = true;
                    if let Some(id) = self.rebuild_sold_ltr(n, m, &facts, &known)? {
                        report.restored.push(id);
                    }
                }
            }
            for (m, fact) in self.eth_matches(n, &facts)? {
                referenced = true;
                if let Some(id) = self.rebuild_sold_evm(n, &m, &fact, &known)? {
                    report.restored.push(id);
                }
            }
            let address = self.eth_keys.key(n)?.address();
            // Agreed values only (the least balance, the nonce every source has reached): one
            // source showing activity at every address must not keep the scan going for ever.
            let balance = self.eth.balance(&address)?;
            let used = self.eth.mined_nonce(&address)? > 0;
            if balance > 0 {
                report.funded.push((n, address, balance, referenced));
            }
            if referenced || used || balance > 0 || !facts.is_empty() {
                misses = 0;
                highest = Some(n);
            } else {
                misses = misses.saturating_add(1);
            }
            n = n
                .checked_add(1)
                .ok_or_else(|| SwapError::overflow("index"))?;
        }
        if let Some(h) = highest {
            self.counter.bump_index_past(h)?;
        }
        Ok(report)
    }

    #[allow(clippy::too_many_arguments)]
    fn restored_terms(
        &self,
        n: u32,
        pair: EvmPair,
        m: &EvmMemoFields,
        amount_c1: u128,
        amount_c2: u128,
        lataris_root: [u8; 32],
    ) -> Result<EvmTerms> {
        let h = self.keys.hash_lock(n)?;
        let ltr_pk = self.keys.lataris_key(n)?.public_key();
        let mut swap_id = [0u8; 16];
        swap_id.copy_from_slice(h.get(..16).unwrap_or(&[0; 16]));
        let (c1, c2) = (pair.direction.c1(), pair.direction.c2());
        Ok(EvmTerms {
            swap_id,
            lataris: self.lataris,
            chain_id: self.eth.chain_id(),
            contract: self.deployment().contract,
            pair,
            token: self.deployment().token(pair.asset)?,
            amount_c1,
            amount_c2,
            hash_lock: h,
            t1: u64::from(m.t1),
            t2: u64::from(m.t2),
            fund_by: 0,
            lock_by: 0,
            confirmations_c1: self.k_of_chain(c1),
            confirmations_c2: self.k_of_chain(c2),
            taker_ltr_pk: ltr_pk.clone(),
            // Unknown after a restore and never needed: the taker's leaf and its sibling reach
            // the root.
            maker_ltr_pk: ltr_pk,
            taker_eth: self.eth_keys.key(n)?.address(),
            maker_eth: m.maker_eth,
            lataris_root,
        })
    }

    fn k_of_chain(&self, chain: crate::chain::ChainId) -> u32 {
        match chain {
            crate::chain::ChainId::Ethereum => self.deployment().network.confirmations(),
            _ => self.ltr_confirmations(),
        }
    }

    fn store_restored(
        &self,
        n: u32,
        terms: &EvmTerms,
        sibling: [u8; 32],
        known: &[EvmSwapRecord],
        fill: impl FnOnce(&mut EvmSwapRecord),
    ) -> Result<Option<[u8; 16]>> {
        if known.iter().any(|r| r.n == n && r.role == Role::Taker) {
            return Ok(None);
        }
        let mut rec = EvmSwapRecord {
            id: terms.swap_id,
            role: Role::Taker,
            n,
            terms: Signed {
                bytes: terms.encode(),
                signature: Vec::new(),
            },
            maker_pk: Vec::new(),
            state: State::Locked,
            ltr_lock: None,
            ltr_outpoint: None,
            ltr_claim: None,
            ltr_refund: None,
            eth_memo: Vec::new(),
            eth_lock: None,
            eth_txs: Vec::new(),
            preimage: None,
            payout_ltr: self.ltr.payout_address()?,
            payout_eth: terms.taker_eth,
            memo_nonce: [0; 4],
            maker_url: None,
            sibling: Some(sibling),
            restored: true,
            attention: Vec::new(),
            log: Vec::new(),
            version: 0,
            sweep_to: None,
            swept: false,
        };
        fill(&mut rec);
        rec.note(self.clock.now(), "restored from the recovery words");
        // Created once: a record that appeared since the scan began is left as it is.
        match self.store.put(&rec) {
            Err(SwapError::Stale(_)) => return Ok(None),
            r => r?,
        }
        Ok(Some(rec.id))
    }

    /// The taker sold LTR (its lock and memo on Lataris).
    fn rebuild_sold_ltr(
        &self,
        n: u32,
        (m, op, value, root): LtrMatch,
        facts: &[LockFact],
        known: &[EvmSwapRecord],
    ) -> Result<Option<[u8; 16]>> {
        let pair = EvmPair {
            asset: m.asset,
            direction: EvmDirection::SellLtr,
        };
        let me = self.eth_keys.key(n)?.address();
        let token = self.deployment().token(m.asset)?;
        // The maker's lock: exactly the fields the memo and the words give, any amount; of
        // several (a few units locked to the same fields), the largest.
        let maker_lock = facts
            .iter()
            .filter(|f| {
                let p = &f.event.params;
                p.recipient == me
                    && p.refund_to == m.maker_eth
                    && p.timelock == u64::from(m.t2)
                    && p.token == token
                    && p.memo_hash == memo_hash(&[])
            })
            .max_by_key(|f| f.event.params.amount);
        let amount_c2 = maker_lock.map_or(0, |f| f.event.params.amount);
        let terms = self.restored_terms(n, pair, &m, u128::from(value), amount_c2, root)?;
        self.store_restored(n, &terms, m.sibling, known, |rec| {
            rec.ltr_outpoint = Some(op);
            rec.eth_lock = maker_lock.map(|f| f.event.params);
        })
    }

    /// The taker sold ETH or a token (its lock and memo on Ethereum).
    fn rebuild_sold_evm(
        &self,
        n: u32,
        m: &EvmMemoFields,
        fact: &LockFact,
        known: &[EvmSwapRecord],
    ) -> Result<Option<[u8; 16]>> {
        let pair = EvmPair {
            asset: m.asset,
            direction: EvmDirection::BuyLtr,
        };
        let h = self.keys.hash_lock(n)?;
        let leaf = self.rules.encode_leaf(&LeafSpec {
            threshold: 1,
            keys: vec![self.keys.lataris_key(n)?.public_key()],
            relative: 0,
            absolute: 0,
            hash_lock: Some(h),
        })?;
        let root =
            root_from_taker_leaf(&*self.rules, &leaf, &Hash256::from_bytes(m.sibling)).to_bytes();
        // Of several outputs to the tree (anyone can pay a few units to it), the largest.
        let maker_lock = self
            .ltr
            .find_tree_outputs(&root)?
            .into_iter()
            .max_by_key(|o| o.value);
        let amount_c2 = maker_lock.map_or(0, |o| u128::from(o.value));
        let terms = self.restored_terms(n, pair, m, fact.event.params.amount, amount_c2, root)?;
        let memo = fact.event.memo.clone();
        let params = fact.event.params;
        self.store_restored(n, &terms, m.sibling, known, |rec| {
            rec.eth_lock = Some(params);
            rec.eth_memo = memo;
            rec.ltr_outpoint = maker_lock.map(|o| o.outpoint);
        })
    }
}
