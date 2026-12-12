//! Restore from the recovery words alone (design §4.4).
//!
//! Scan `n` until 20 consecutive indices show no trace (no funded deposit address and no swap
//! memo that rebuilds a lock):
//! 1. Lataris: the wallet's transactions with a 78-byte carrier starting `0x01`; for each `n`
//!    derive `H_n` and `k_memo`, decrypt, and accept only if the taker's leaf with the memo's
//!    sibling rebuilds a tree output of that transaction (the taker sold LTR).
//! 2. Bitcoin: the history of the derived deposit address; a transaction with a 78-byte
//!    `OP_RETURN` whose fields rebuild a P2WSH output of it (the taker sold BTC).
//!
//! Both legs are rebuilt and the engine resumes: the chains say whether the swap was claimed,
//! refunded, or still runs. The maker's signed terms are not on chain, so a restored record holds
//! terms rebuilt from the memo (no signature; the maker's Lataris key is unknown and never
//! needed: the taker's leaf and its sibling reach the root). A maker lock not seen at restore is
//! not looked for by amount: such a swap refunds at T1.

use ltr_crypto::hash::Hash256;

use crate::btc::script::{HtlcParams, htlc, memo_from_script, p2wpkh, p2wsh};
use crate::chain::ChainId;
use crate::engine::Engine;
use crate::error::Result;
use crate::lataris::tree::root_from_taker_leaf;
use crate::lataris::{CarrierTx, LeafSpec, LtrOutPoint};
use crate::memo::{MemoFields, open};
use crate::record::{LockOutPoint, Payout, Role, State, SwapRecord};
use crate::terms::{Direction, Signed, Terms};
use crate::timeouts::confirmations;

/// Default gap: stop after this many consecutive unused indices.
pub const GAP: u32 = 20;

/// The least a maker's lock found by a restore must hold before the restored swap claims it,
/// revealing x: 100 times the chain's dust limit (Bitcoin P2WSH 330 sats; a Lataris tree output
/// 6,000 units, [POL-3]). A restore does not know the agreed amount, and anyone can pay a few
/// coins to the swap's lock: such a lock must never buy the preimage.
pub const fn min_restored_lock(chain: ChainId) -> u64 {
    match chain {
        ChainId::Bitcoin => 100 * crate::btc::build::DUST_P2WSH,
        ChainId::Lataris => 100 * 6_000,
        // Never: the Ethereum pairs' engine has its own minimum per asset
        // (`eth::engine::restore::min_restored_lock`).
        ChainId::Ethereum => u64::MAX,
    }
}

/// Funds at a deposit address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DepositFunds {
    /// The index.
    pub n: u32,
    /// The address (`m/84'/c'/7'/0/n`).
    pub address: String,
    /// Confirmed value.
    pub value: u64,
    /// Whether a swap record names this index (else the engine never spends it).
    pub attached: bool,
}

/// What a restore found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RestoreReport {
    /// Swaps rebuilt (ids).
    pub restored: Vec<[u8; 16]>,
    /// Deposit addresses holding coins.
    pub deposits: Vec<DepositFunds>,
}

/// Whether swap index `n` has a Lataris memo that rebuilds one of its lock outputs.
pub(crate) fn index_used_on_lataris(engine: &Engine, n: u32) -> Result<bool> {
    for c in engine.ltr.carriers()? {
        if lataris_match(engine, n, &c)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The memo's fields and the lock output, if carrier `c` is swap `n`'s Lataris lock.
/// A memo's fields, the lock output, its value and the tree's root.
type LatarisMatch = (MemoFields, LtrOutPoint, u64, [u8; 32]);

fn lataris_match(engine: &Engine, n: u32, c: &CarrierTx) -> Result<Option<LatarisMatch>> {
    let h = engine.keys.hash_lock(n)?;
    let Some(f) = open(&*engine.keys.memo_key(n)?, &h, &c.memo) else {
        return Ok(None);
    };
    let leaf = engine.rules.encode_leaf(&LeafSpec {
        threshold: 1,
        keys: vec![engine.keys.lataris_key(n)?.public_key()],
        relative: 0,
        absolute: u64::from(f.t1),
        hash_lock: None,
    })?;
    let root =
        root_from_taker_leaf(&*engine.rules, &leaf, &Hash256::from_bytes(f.sibling)).to_bytes();
    Ok(c.tree_outputs
        .iter()
        .find(|(_, r, _)| *r == root)
        .map(|(op, r, v)| (f, *op, *v, *r)))
}

impl Engine {
    /// Rebuild every swap of this wallet from the chains, scanning indices until `gap`
    /// consecutive ones show nothing. Records that exist are left as they are.
    pub fn restore(&self, gap: u32) -> Result<RestoreReport> {
        let mut report = RestoreReport::default();
        let carriers = self.ltr.carriers()?;
        let known: Vec<SwapRecord> = self.store.list()?;
        let mut misses = 0u32;
        let mut n = 0u32;
        let mut highest: Option<u32> = None;
        while misses < gap {
            let mut referenced = known.iter().any(|r| r.n == n && r.role == Role::Taker);
            for c in &carriers {
                if let Some((f, op, value, root)) = lataris_match(self, n, c)? {
                    referenced = true;
                    if let Some(id) = self.rebuild(
                        n,
                        Direction::SellLtrForBtc,
                        &f,
                        LockOutPoint::Lataris { outpoint: op },
                        value,
                        root,
                        &known,
                    )? {
                        report.restored.push(id);
                    }
                }
            }
            let key = self.keys.deposit_key(n)?;
            let deposit = p2wpkh(key.public());
            let history = self.btc.script_history(&deposit)?;
            for txid in &history {
                let Some(tx) = self.btc.tx(txid)? else {
                    continue;
                };
                for out in &tx.outputs {
                    let Some(memo) = memo_from_script(&out.script_pubkey) else {
                        continue;
                    };
                    let h = self.keys.hash_lock(n)?;
                    let Some(f) = open(&*self.keys.memo_key(n)?, &h, &memo) else {
                        continue;
                    };
                    let params = HtlcParams {
                        hash_lock: h,
                        claim_pk: f.maker_btc_pk,
                        refund_pk: *self.keys.htlc_key(n)?.public(),
                        lock_time: f.t1,
                    };
                    let script = p2wsh(&htlc(&params));
                    let Some(vout) = tx.outputs.iter().position(|o| o.script_pubkey == script)
                    else {
                        continue;
                    };
                    let value = tx.outputs.get(vout).map_or(0, |o| o.value);
                    let outpoint = crate::btc::tx::OutPoint {
                        txid: *txid,
                        vout: u32::try_from(vout)
                            .map_err(|_| crate::error::SwapError::overflow("vout"))?,
                    };
                    referenced = true;
                    if let Some(id) = self.rebuild(
                        n,
                        Direction::SellBtcForLtr,
                        &f,
                        LockOutPoint::Bitcoin { outpoint },
                        value,
                        [0; 32],
                        &known,
                    )? {
                        report.restored.push(id);
                    }
                }
            }
            let utxos = self.btc.script_utxos(&deposit)?;
            let value: u64 = utxos
                .iter()
                .filter(|u| u.height.is_some())
                .map(|u| u.value)
                .fold(0, u64::saturating_add);
            if value > 0 {
                report.deposits.push(DepositFunds {
                    n,
                    address: crate::btc::address::from_script(&deposit, self.networks.bitcoin)?,
                    value,
                    attached: referenced,
                });
            }
            if referenced || !history.is_empty() {
                misses = 0;
                highest = Some(n);
            } else {
                misses = misses.saturating_add(1);
            }
            n = n
                .checked_add(1)
                .ok_or_else(|| crate::error::SwapError::overflow("index"))?;
        }
        if let Some(h) = highest {
            self.store.bump_index_past(h)?;
        }
        Ok(report)
    }

    /// The value of the maker's lock a restored swap may claim: the largest lock on `c2` paying
    /// the swap's lock, if it holds at least [`min_restored_lock`]; else 0 (nothing is claimed,
    /// and a smaller lock is left alone: the swap refunds at T1).
    fn restored_amount(&self, terms: &Terms, c2: ChainId) -> Result<u64> {
        Ok(match self.find_largest_lock(terms, c2)? {
            Some((_, value)) if value >= min_restored_lock(c2) => value,
            _ => 0,
        })
    }

    /// Store a rebuilt record of swap `n` unless one with its lock exists; its id.
    #[allow(clippy::too_many_arguments)]
    fn rebuild(
        &self,
        n: u32,
        direction: Direction,
        f: &MemoFields,
        own: LockOutPoint,
        value: u64,
        ltr_root: [u8; 32],
        known: &[SwapRecord],
    ) -> Result<Option<[u8; 16]>> {
        if known.iter().any(|r| r.n == n && r.role == Role::Taker) {
            return Ok(None);
        }
        let h = self.keys.hash_lock(n)?;
        let ltr_pk = self.keys.lataris_key(n)?.public_key();
        let htlc_pk = *self.keys.htlc_key(n)?.public();
        let (c1, c2) = (direction.c1(), direction.c2());
        // The Bitcoin lock's script, from the memo.
        let btc_params = match direction {
            Direction::SellLtrForBtc => HtlcParams {
                hash_lock: h,
                claim_pk: htlc_pk,
                refund_pk: f.maker_btc_pk,
                lock_time: f.t2,
            },
            Direction::SellBtcForLtr => HtlcParams {
                hash_lock: h,
                claim_pk: f.maker_btc_pk,
                refund_pk: htlc_pk,
                lock_time: f.t1,
            },
        };
        let btc_script_pubkey = p2wsh(&htlc(&btc_params));
        // The Lataris root: from the chain when the taker locked there, else from its claim
        // leaf and the sibling.
        let lataris_root = match direction {
            Direction::SellLtrForBtc => ltr_root,
            Direction::SellBtcForLtr => {
                let leaf = self.rules.encode_leaf(&LeafSpec {
                    threshold: 1,
                    keys: vec![ltr_pk.clone()],
                    relative: 0,
                    absolute: 0,
                    hash_lock: Some(h),
                })?;
                root_from_taker_leaf(&*self.rules, &leaf, &Hash256::from_bytes(f.sibling))
                    .to_bytes()
            }
        };
        let mut id = [0u8; 16];
        id.copy_from_slice(h.get(..16).unwrap_or(&[0; 16]));
        let mut terms = Terms {
            swap_id: id,
            networks: self.networks,
            direction,
            amount_c1: value,
            // Unknown until the maker's lock is seen: the restored swap claims only a lock
            // found below, else refunds at T1.
            amount_c2: 0,
            hash_lock: h,
            t1: u64::from(f.t1),
            t2: u64::from(f.t2),
            fund_by: 0,
            lock_by: 0,
            confirmations_c1: confirmations(c1, self.networks),
            confirmations_c2: confirmations(c2, self.networks),
            taker_ltr_pk: ltr_pk.clone(),
            // Unknown after a restore and never used for the taker's own spends.
            maker_ltr_pk: ltr_pk,
            taker_btc_pk: htlc_pk,
            maker_btc_pk: f.maker_btc_pk,
            lataris_root,
            btc_script_pubkey,
        };
        terms.amount_c2 = self.restored_amount(&terms, c2)?;
        let deposit = self.keys.deposit_key(n)?;
        let mut rec = SwapRecord {
            id,
            role: Role::Taker,
            n,
            terms: Signed {
                bytes: terms.encode(),
                signature: Vec::new(),
            },
            maker_pk: Vec::new(),
            state: State::Locked,
            own_lock: None,
            own_outpoint: Some(own),
            other_outpoint: None,
            claim: None,
            refund_ladder: Vec::new(),
            refund: None,
            cpfp: None,
            bumped_at: None,
            preimage: None,
            payout: Payout {
                btc_script: p2wpkh(deposit.public()),
                ltr_address: self.ltr.payout_address()?,
            },
            memo_nonce: [0; 4],
            maker_url: None,
            sibling: Some(f.sibling),
            restored: true,
            attention: Vec::new(),
            log: Vec::new(),
            version: 0,
        };
        rec.note(self.clock.now(), "restored from the recovery words");
        match self.store.put(&rec) {
            // A record of this swap exists: it is left as it is.
            Err(crate::error::SwapError::Stale(_)) => return Ok(None),
            r => r?,
        }
        Ok(Some(id))
    }
}
