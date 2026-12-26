//! Restore from the recovery words alone (design §4.4).
//!
//! Scan `n` until [`GAP`] consecutive indices show no trace (no funded deposit address and no swap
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

use crate::btc::quorum::{RestoreReads, ScriptHistory, Trace};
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

/// Default gap: stop after this many consecutive indices without a trace.
pub const GAP: u32 = 100;
/// The most indices in a row a wallet leaves without a trace on the chain of the swap it starts: those of
/// starts that failed, those passed over, and those the other chain's swaps took. Half of [`GAP`], so that a lock
/// that never confirms, which leaves none either, still loses no later swap.
const MAX_RUN: u32 = GAP / 2;

/// The index a restore would have to find something at before it gets as far as `n` for sure: none if a
/// swap of `used` (the indices whose lock was sent) or a trace on the chain, `traced`, is near enough.
pub(crate) fn out_of_reach(
    n: u32,
    used: impl Iterator<Item = u32>,
    traced: impl Fn(u32) -> Result<bool>,
) -> Result<Option<u32>> {
    let mut last = used.filter(|u| *u < n).max();
    loop {
        let end = last.map_or(MAX_RUN.saturating_sub(1), |l| l.saturating_add(MAX_RUN));
        if n <= end {
            return Ok(None);
        }
        if !traced(end)? {
            return Ok(Some(end));
        }
        last = Some(end);
    }
}

/// Whether a swap of `role` in `state` sent a lock (which leaves a trace once it is mined).
pub(crate) const fn leaves_a_trace(role: Role, state: State) -> bool {
    matches!(role, Role::Taker) && !matches!(state, State::Accepted | State::Abandoned)
}

/// Why no swap starts at an index a restore could miss.
pub(crate) fn beyond_reach(coin: &str, address: &str) -> crate::error::SwapError {
    crate::error::SwapError::Refused(format!(
        "this wallet's last {MAX_RUN} swap numbers were never paid on this chain, and a restore from the \
         recovery words could miss a swap started now. Send a small amount of {coin} to this wallet's own \
         swap address {address} and start again once it has confirmed (the amount stays there)"
    ))
}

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

/// What a restored swap says while its claim waits for the user.
pub(crate) const CONFIRM_AMOUNT: &str = "the recovery words do not hold the amount this swap \
    agreed on: confirm the amount found in the maker's lock to claim it; without that nothing is \
    revealed and the refund opens at T1";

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
    /// The servers that listed more for the wallet's addresses than was read, or transactions that
    /// no server gave: a swap that only they show may be missing.
    pub incomplete: Vec<String>,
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
    /// consecutive ones show nothing. Records that exist are left as they are, also one another
    /// thread stores meanwhile (a record is created once): swaps can be stepped and started during
    /// a restore. What one server makes this read is bounded ([`BtcQuorum::history_txs`]);
    /// the report names a server of which something was left out.
    ///
    /// [`BtcQuorum::history_txs`]: crate::btc::quorum::BtcQuorum::history_txs
    pub fn restore(&self, gap: u32) -> Result<RestoreReport> {
        self.restore_with(gap, &mut || {})
    }

    /// [`Self::restore`], calling `between` after each index: a thread that also steps the open
    /// swaps does so there.
    pub fn restore_with(&self, gap: u32, between: &mut dyn FnMut()) -> Result<RestoreReport> {
        let mut report = RestoreReport::default();
        let carriers = self.ltr.carriers()?;
        let mut misses = 0u32;
        let mut n = 0u32;
        let mut highest: Option<u32> = None;
        let mut reads = RestoreReads::default();
        while misses < gap {
            let mut referenced = self.recorded(n)?;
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
                    )? {
                        report.restored.push(id);
                    }
                }
            }
            let key = self.keys.deposit_key(n)?;
            let deposit = p2wpkh(key.public());
            let mut history = self
                .btc
                .script_history(&deposit, self.networks.bitcoin_since())?;
            for (txid, tx) in &self.btc.history_txs(&mut history, &deposit, &mut reads) {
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
                    )? {
                        report.restored.push(id);
                    }
                }
            }
            let value = self.held_at(&deposit, &history)?;
            if value > 0 {
                report.deposits.push(DepositFunds {
                    n,
                    address: crate::btc::address::from_script(&deposit, self.networks.bitcoin)?,
                    value,
                    attached: referenced,
                });
            }
            if referenced || value > 0 || self.agreed_history(&history, &deposit) {
                misses = 0;
                highest = Some(n);
            } else {
                misses = misses.saturating_add(1);
            }
            n = n
                .checked_add(1)
                .ok_or_else(|| crate::error::SwapError::overflow("index"))?;
            between();
        }
        if let Some(h) = highest {
            self.store.bump_index_past(h)?;
        }
        report.incomplete = self.btc.unread(&reads);
        Ok(report)
    }

    /// Whether this wallet has a swap of index `n`. Read again at each use: a swap that starts while a restore
    /// runs is stored before its lock is sent, so whoever finds the lock finds the record.
    fn recorded(&self, n: u32) -> Result<bool> {
        let mut records = self.store.list()?.into_iter();
        Ok(records.any(|r| r.n == n && r.role == Role::Taker))
    }

    /// Refuses index `n` if a restore from the words could stop before it ([`GAP`]).
    pub(crate) fn within_reach(&self, n: u32) -> Result<()> {
        let records = self.store.list()?;
        let used = records.iter().filter(|r| leaves_a_trace(r.role, r.state));
        let deposit = |m| Ok(p2wpkh(self.keys.deposit_key(m)?.public()));
        let traced = |m| {
            let script = deposit(m)?;
            Ok(self.agreed_history(
                &self
                    .btc
                    .script_history(&script, self.networks.bitcoin_since())?,
                &script,
            ))
        };
        match out_of_reach(n, used.map(|r| r.n), traced)? {
            None => Ok(()),
            Some(m) => {
                let address =
                    crate::btc::address::from_script(&deposit(m)?, self.networks.bitcoin)?;
                Err(beyond_reach("Bitcoin", &address))
            }
        }
    }

    /// The confirmed coins at `deposit`; asked for only if a server lists anything for it.
    fn held_at(&self, deposit: &[u8], history: &ScriptHistory) -> Result<u64> {
        if self.btc.never_listed(history) {
            return Ok(0);
        }
        let utxos = self
            .btc
            .script_utxos(deposit, self.networks.bitcoin_since())?;
        let confirmed = utxos.iter().filter(|u| u.height.is_some());
        Ok(confirmed.map(|u| u.value).fold(0, u64::saturating_add))
    }

    /// Whether what the sources list for a deposit address keeps a restore's scan going: only what
    /// they agree on, since one source listing transactions for every address must not keep it
    /// open for ever. (A swap funded from the address counts whoever lists it, by its memo.)
    fn agreed_history(&self, history: &ScriptHistory, deposit: &[u8]) -> bool {
        self.btc.trace(history, deposit).ok() == Some(Trace::Agreed)
    }

    /// The user says that `amount`, what restored swap `id` found in the maker's lock, is what the
    /// swap agreed on: its next step may claim that lock, revealing `x`. Refused for any other
    /// amount than the one found (the user confirms what they saw), for one under
    /// [`min_restored_lock`], and once the swap no longer waits for a claim. A lock of another
    /// amount is never claimed on this word: the engine looks only for `amount`.
    pub fn confirm_restored(&self, id: &[u8; 16], amount: u64) -> Result<()> {
        let lock = self.swap_lock(id);
        let _held = Self::hold(&lock);
        let mut rec = self
            .store
            .get(id)?
            .ok_or_else(|| crate::error::SwapError::Store("no such swap".into()))?;
        let terms = rec.terms()?;
        if rec.restored && rec.confirmed_amount == Some(amount) {
            return Ok(());
        }
        if !rec.awaits_amount(&terms) {
            return Err(crate::error::SwapError::Refused(
                "this swap does not wait for its amount to be confirmed".into(),
            ));
        }
        if amount != terms.amount_c2 {
            return Err(crate::error::SwapError::Refused(
                "this is not the amount found in the maker's lock: look at the swap again".into(),
            ));
        }
        rec.confirmed_amount = Some(amount);
        rec.note(
            self.clock.now(),
            "the amount of the maker's lock was confirmed",
        );
        self.save(&mut rec)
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
    ) -> Result<Option<[u8; 16]>> {
        if self.recorded(n)? {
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
        let to = p2wpkh(self.keys.deposit_key(n)?.public());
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
                btc_script: to,
                ltr_address: self.ltr.payout_address()?,
            },
            memo_nonce: [0; 4],
            maker_url: None,
            sibling: Some(f.sibling),
            restored: true,
            attention: Vec::new(),
            log: Vec::new(),
            version: 0,
            ltr_fees: crate::lataris::bump::LtrFees::default(),
            sweeps: Vec::new(),
            confirmed_amount: None,
            watch: None,
        };
        rec.note(self.clock.now(), "restored from the recovery words");
        self.keep_restored(&rec)
    }

    /// Store `rec`, which was rebuilt. If a record of this swap exists, that one is left as it is, also if this program
    /// cannot read it: `None`.
    fn keep_restored(&self, rec: &SwapRecord) -> Result<Option<[u8; 16]>> {
        match self.store.put(rec) {
            Err(crate::error::SwapError::Stale(_)) => Ok(None),
            Err(_) if self.store.unread()?.iter().any(|u| u.id == rec.id) => Ok(None),
            r => r.map(|()| Some(rec.id)),
        }
    }
}
