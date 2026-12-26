//! The calls that wait for no agreement of the operators: the claim of an Ethereum lock whose `x`
//! is public already (the maker's always, the taker's once its first claim may have reached an operator), and the
//! refund of the own lock once it is open. Neither shows anything, so nothing is hidden by waiting.
//!
//! Anyone may send a claim or a refund: the contract pays the lock's recipient, or its owner. So a
//! maker sends them from **one address per operator** ([`crate::eth::keys::EthKeys::operator_key`]),
//! apart from its inventory address, and gives an operator only what is signed for that operator's
//! address, built on that operator's answers and this wallet's own records. What holds by that:
//!
//! > With at least one operator that is honest, reachable and quick enough, and gas at its address, each
//! > claim and refund of the maker is mined through it, whatever the other operators answer, collect or
//! > broadcast, for any number of swaps, after any history, also with lost records.
//!
//! What the others can take is time, within limits ([`crate::eth::patience`], [`super::gas`]). An operator
//! can spend the gas of its own address, and nothing else. If several are honest, the
//! call of each can reach a block: the first does the job, the others revert and cost their gas.
//!
//! - The calls of several swaps line up at the nonces of an address ([`EvmEngine::place`]), and so do
//!   those for several locks of one swap.
//! - An operator gets a call only while it shows that lock open itself. One that is behind gets it once it
//!   is not; a lock that another one made up costs nothing at its address.
//! - Fees: `maxFeePerGas` follows the base fee the operator names (the chain charges its real one);
//!   the tip, which is really paid, starts at no more than [`FIRST_TIP_MAX`], rises by a quarter with
//!   each replacement ([`RAISE_SECS`]) and never passes [`tip_ceiling`].
//! - A call whose nonce was used is built again only if that operator has no receipt of one that went
//!   through: servers behind one address can show the nonce before they show the lock claimed.
//!
//! A taker has one address per swap, and all operators share it. Whatever one of them spreads is the
//! claim of that same lock, so whichever version is mined does the job; each is priced over all others
//! at its nonce, whoever they were built for. The claimed coins lie at that address, so an operator is
//! given the call at no more than [`TAKER_NONCES`] nonces: with more it could burn them as gas. A wallet restored
//! from its words may have to claim locks that one operator alone shows (`super::settle`). Those claims stand
//! at one nonce, the larger lock's over the smaller's, and a nonce that may have gone to a larger one does not
//! count for a smaller.

use std::collections::BTreeSet;

use crate::error::{Result, SwapError};
use crate::eth::ZERO_ADDRESS;
use crate::eth::contract::{
    CLAIM_GAS, LockParams, PLAIN_PAY_GAS, REFUND_GAS, Status, called_amount, called_lock,
    claim_data, refund_data,
};
use crate::eth::engine::watchdog::raised;
use crate::eth::engine::{EvmEngine, MAX_FEE_CAP, MAX_GAS_SHARE_BPS, wei};
use crate::eth::keys::EthKey;
use crate::eth::quorum::{Fees, MAX_PRIORITY_FEE, MIN_PRIORITY_FEE, SenderView};
use crate::eth::record::{EthTx, EthTxKind, EvmSwapRecord};
use crate::record::Role;

/// Seconds a version waits to be mined before it is replaced at higher fees (three blocks).
pub const RAISE_SECS: u64 = 36;
/// The highest tip a first version offers (5 gwei); replacements rise from there.
pub const FIRST_TIP_MAX: u128 = 5_000_000_000;
/// At how many nonces one operator is given a taker's call at most.
const TAKER_NONCES: usize = 3;
/// How many versions of a maker's call its record keeps for each operator: one that moves its nonce
/// for ever makes no record grow.
const KEPT_VERSIONS: usize = 64;
/// How long a transaction no record explains (they were lost) keeps the first open nonce (10 min).
const UNKNOWN_HOLDS_FOR: u64 = 600;

/// The highest tip a claim or refund of `p` ever offers: for ETH, what costs a tenth of the amount
/// ([`MAX_GAS_SHARE_BPS`]) at the claim's gas limit, but never under 3 gwei; for a token, which has
/// no common unit with gas, [`MAX_PRIORITY_FEE`]. A tip an operator names can never eat the claim.
/// ([`tip_limit`] says how much of it a version with a given fee cap may offer.)
pub(crate) fn tip_ceiling(p: &LockParams) -> u128 {
    if p.token != ZERO_ADDRESS {
        return MAX_PRIORITY_FEE;
    }
    let share = p.amount.saturating_mul(MAX_GAS_SHARE_BPS) / 10_000;
    per_gas(share, CLAIM_GAS).clamp(MIN_PRIORITY_FEE.saturating_mul(3), MAX_PRIORITY_FEE)
}

/// The tip a version with the fee cap `max_fee` may offer: `ceiling` at 1,024 gwei, over any cap,
/// and an eighth more with each doubling on the way there. A version too cheap to be mined therefore
/// tips so little that the fair one, whose fee cap is twice the base fee or more, can always tip
/// the tenth more that nodes ask of a replacement.
fn tip_limit(ceiling: u128, max_fee: u128) -> u128 {
    const GWEI: u128 = 1_000_000_000;
    let mut limit = ceiling;
    let mut at = GWEI << 10;
    while at > GWEI && at > max_fee {
        at /= 2;
        limit = limit.saturating_mul(8) / 9;
    }
    // In a straight line between two doublings.
    let over = max_fee.saturating_sub(at).min(at);
    let eighth = (limit / 8)
        .saturating_mul(over)
        .checked_div(at)
        .unwrap_or(0);
    limit.saturating_add(eighth).min(ceiling)
}

/// The fee per gas `wei` pays for `gas`.
fn per_gas(wei: u128, gas: u64) -> u128 {
    wei.checked_div(u128::from(gas)).unwrap_or(0)
}

/// What `tx` can cost its sender.
fn cost(tx: &EthTx) -> u128 {
    wei(tx.gas_limit, tx.max_fee).saturating_add(tx.value)
}

/// The dearest of `txs` at `nonce` that can be mined by the word of `view`'s operator, and that its operator
/// did not refuse: the one a node keeps.
fn best<'a>(
    txs: impl IntoIterator<Item = &'a EthTx>,
    nonce: u64,
    view: &SenderView,
) -> Option<&'a EthTx> {
    txs.into_iter()
        .filter(|t| t.nonce == nonce && !t.refused)
        .filter(|t| cost(t) <= view.balance && t.max_fee >= view.base_fee)
        .max_by_key(|t| rank(t))
}

/// The order of a mempool: which of two transactions at one nonce a node keeps.
const fn rank(t: &EthTx) -> (u128, u128, [u8; 32]) {
    (t.max_fee, t.priority, t.hash)
}

const fn word(kind: EthTxKind) -> &'static str {
    if matches!(kind, EthTxKind::Claim) {
        "claim"
    } else {
        "refund"
    }
}

/// The calls for another lock from the same address: another swap's, or for one more of the same swap.
struct Other {
    /// That lock.
    lock: [u8; 32],
    txs: Vec<EthTx>,
}

/// One call to send: what it does to which lock.
struct Call {
    kind: EthTxKind,
    lock: [u8; 32],
    data: Vec<u8>,
    /// The gas it is sent with while the address pays that.
    gas: u64,
    ceiling: u128,
    /// The time it opens at (a refund's T): an operator gets it once it shows the lock open and a
    /// block of that time.
    opens: Option<u64>,
}

/// Fees over each of `rivals` (transactions at the same nonce), so that a node takes the new version in
/// their place: a quarter more, at least the tenth nodes ask for, and what `view` names as fair.
/// `None` if that is more than `most` per gas or a tip over the [`tip_limit`] of `ceiling`.
fn over<'a>(
    rivals: impl Iterator<Item = &'a EthTx>,
    view: &SenderView,
    most: u128,
    ceiling: u128,
) -> Option<Fees> {
    let tenth_more = |old: u128| old.saturating_add(old / 10).saturating_add(1);
    // At most half the ceiling at first: there is room to outbid.
    let first = view
        .priority
        .clamp(MIN_PRIORITY_FEE, FIRST_TIP_MAX)
        .min(ceiling / 2);
    let (mut fee, mut tip, mut least_fee, mut least_tip) = (0, first, 0, 0);
    // (A node keeps none that its sender cannot pay.)
    for t in rivals.filter(|t| cost(t) <= view.balance) {
        fee = raised(t.max_fee, fee);
        tip = raised(t.priority, tip);
        least_fee = tenth_more(t.max_fee).max(least_fee);
        least_tip = tenth_more(t.priority).max(least_tip);
    }
    let fair = view.base_fee.saturating_mul(2).saturating_add(tip);
    let max_fee = fee.max(fair).min(most);
    let priority = tip.min(tip_limit(ceiling, max_fee)).min(max_fee);
    (max_fee > view.base_fee && max_fee >= least_fee && priority >= least_tip)
        .then_some(Fees { max_fee, priority })
}

impl EvmEngine {
    /// Send the claim of `p` with the public `x`: through every operator that shows the lock open,
    /// each in a version that fits it (see the module documentation).
    pub(crate) fn claim_openly(
        &self,
        rec: &mut EvmSwapRecord,
        p: &LockParams,
        x: &[u8; 32],
    ) -> Result<()> {
        let call = Call {
            kind: EthTxKind::Claim,
            lock: self.id_of(p),
            data: claim_data(p, x),
            gas: CLAIM_GAS,
            ceiling: tip_ceiling(p),
            opens: None,
        };
        self.send_openly(rec, &call)
    }

    /// Send the refund of the own lock `p`, which opens at `t`, the same way: through every operator
    /// that shows the lock open and its chain's time at `t` or later. The contract refuses it before,
    /// so an operator that is wrong about either spends the gas of a call that reverts.
    pub(crate) fn refund_openly(
        &self,
        rec: &mut EvmSwapRecord,
        p: &LockParams,
        t: u64,
    ) -> Result<()> {
        let call = Call {
            kind: EthTxKind::Refund,
            lock: self.id_of(p),
            data: refund_data(p),
            gas: REFUND_GAS,
            ceiling: tip_ceiling(p),
            opens: Some(t),
        };
        self.send_openly(rec, &call)
    }

    /// The key `rec`'s calls go through `operator` with.
    fn open_key(&self, rec: &EvmSwapRecord, operator: &str) -> Result<EthKey> {
        match rec.role {
            Role::Taker => self.eth_keys.key(rec.n),
            Role::Maker => self.eth_keys.operator_key(operator),
        }
    }

    fn send_openly(&self, rec: &mut EvmSwapRecord, call: &Call) -> Result<()> {
        let keys = self.eth.operators().map(|o| self.open_key(rec, o));
        let keys = match keys.collect::<Result<Vec<_>>>() {
            Ok(keys) => keys,
            Err(_) if rec.latest_tx(call.kind).is_some() => {
                self.resend_openly(rec, call.kind, &call.lock);
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let what = word(call.kind);
        let addresses: Vec<_> = keys.iter().map(EthKey::address).collect();
        let (mut views, silent) = self.eth.sender_views(&addresses, &call.lock);
        for e in silent {
            rec.attention
                .push(format!("sending the {what} without {e}"));
        }
        let records = self.store.list()?;
        // The cheapest first: where operators share an address, each dearer version is then priced
        // above it.
        views.sort_by_key(|v| {
            v.base_fee
                .saturating_mul(2)
                .min(per_gas(v.balance, call.gas))
        });
        for v in &views {
            if v.status != Status::Locked || call.opens.is_some_and(|t| v.time < t) {
                continue;
            }
            let Some(key) = keys.get(v.source) else {
                continue;
            };
            let others = self.others(&records, rec, call, v);
            let Some(tx) = self.version(rec, key, call, &others, v)? else {
                continue;
            };
            let sent = self.eth.send_through(v.source, &tx.raw);
            let refused = matches!(sent, Err(SwapError::Refused(_)));
            let mut kept = rec.eth_txs.iter_mut();
            if let Some(t) = kept.find(|t| t.hash == tx.hash && t.refused != refused) {
                t.refused = refused;
                self.save(rec)?;
            }
            if let Err(e) = sent {
                rec.attention.push(format!("{what} not sent yet: {e}"));
            }
        }
        Ok(())
    }

    /// Without the swap's keys (a taker's restart, and the wallet not unlocked since): the versions of
    /// `kind` made before are sent again, through every operator that shows `lock` open the one
    /// at its first open nonce that fits it, else the dearest. No new one can be made.
    pub(crate) fn resend_openly(&self, rec: &mut EvmSwapRecord, kind: EthTxKind, lock: &[u8; 32]) {
        let what = word(kind);
        let Some(from) = rec.latest_tx(kind).map(|t| t.from) else {
            return;
        };
        rec.attention.push(format!(
            "the {what} is sent again as it is: unlock the wallet to raise its fee"
        ));
        let addresses: Vec<_> = self.eth.operators().map(|_| from).collect();
        let (views, _) = self.eth.sender_views(&addresses, lock);
        for v in &views {
            if v.status != Status::Locked {
                continue;
            }
            let made = |t: &&EthTx| t.kind == kind && t.from == from && t.nonce >= v.mined;
            let first = rec.eth_txs.iter().filter(made).map(|t| t.nonce).min();
            let version = first.and_then(|n| {
                let here = || rec.eth_txs.iter().filter(made).filter(|t| t.nonce == n);
                best(here(), n, v).or_else(|| here().max_by_key(|t| rank(t)))
            });
            if let Some(tx) = version
                && let Err(e) = self.eth.send_through(v.source, &tx.raw)
            {
                rec.attention.push(format!("{what} not sent yet: {e}"));
            }
        }
    }

    /// What is not mined yet at `view`'s address beside `call` of `rec`: the calls of the other `records`
    /// and those of `rec` for other locks, together for each lock.
    fn others(
        &self,
        records: &[EvmSwapRecord],
        rec: &EvmSwapRecord,
        call: &Call,
        view: &SenderView,
    ) -> Vec<Other> {
        let (chain_id, contract) = (self.eth.chain_id(), self.deployment().contract);
        let mut all = Vec::new();
        let rest = records.iter().filter(|r| r.id != rec.id);
        for r in rest.chain(std::iter::once(rec)) {
            let mut of_swap: Vec<Other> = Vec::new();
            let open = |t: &&EthTx| t.from == view.address && t.nonce >= view.mined;
            for t in r.eth_txs.iter().filter(open) {
                if r.id == rec.id && (t.kind != call.kind || t.data == call.data) {
                    continue;
                }
                let named = matches!(t.kind, EthTxKind::Claim | EthTxKind::Refund)
                    .then(|| called_lock(chain_id, &contract, &t.data))
                    .flatten();
                let Some(lock) = named.or_else(|| r.eth_lock.as_ref().map(|p| self.id_of(p)))
                else {
                    continue;
                };
                match of_swap.iter_mut().find(|o| o.lock == lock) {
                    Some(o) => o.txs.push(t.clone()),
                    None => of_swap.push(Other {
                        lock,
                        txs: vec![t.clone()],
                    }),
                }
            }
            all.extend(of_swap);
        }
        all
    }

    /// Where a call (`mine`: its versions) stands in the line of `view`'s address, and what the calls
    /// before it can cost: at the first open nonce no other call holds with a dearer transaction that
    /// can be mined, while its lock is open by that operator's word. Each other call holds one nonce,
    /// its first. A lock that the operator does not know (yet) holds one at a maker's address; at a taker's, where
    /// all calls are for one swap, another operator may have made it up.
    fn place(
        &self,
        role: Role,
        view: &SenderView,
        mine: &[EthTx],
        others: &[Other],
    ) -> (u64, u128) {
        let now = self.clock.now();
        let open = |o: &Other| match self.eth.status_through(view.source, &o.lock) {
            Ok(Status::Locked) => true,
            Ok(Status::None) => role == Role::Maker,
            _ => false,
        };
        let recorded = || {
            let all = mine.iter().chain(others.iter().flat_map(|o| &o.txs));
            all.filter(|t| !t.refused)
        };
        let mut ahead: BTreeSet<usize> = BTreeSet::new();
        let (mut nonce, mut before) = (view.mined, 0u128);
        loop {
            let own = best(mine, nonce, view).map(rank);
            let holder = others
                .iter()
                .enumerate()
                .filter(|(i, _)| !ahead.contains(i))
                .filter_map(|(i, o)| Some((i, o, best(&o.txs, nonce, view)?)))
                .filter(|(_, o, t)| own.is_none_or(|own| own < rank(t)) && open(o))
                .max_by_key(|(_, _, t)| rank(t));
            if let Some((i, _, t)) = holder {
                ahead.insert(i);
                before = before.saturating_add(cost(t));
                nonce = nonce.saturating_add(1);
                continue;
            }
            // Something waits there that no record explains (they were lost): it goes first, unless
            // the call stood behind it for too long already.
            let late =
                |t: &EthTx| t.nonce > nonce && now >= t.sent_at.saturating_add(UNKNOWN_HOLDS_FOR);
            if nonce >= view.pending
                || recorded().any(|t| t.nonce == nonce)
                || mine.iter().any(late)
            {
                return (nonce, before);
            }
            nonce = recorded()
                .map(|t| t.nonce)
                .filter(|n| (nonce..view.pending).contains(n))
                .min()
                .unwrap_or(view.pending);
        }
    }

    /// The version of `call` to send through `view`'s operator now: the one that fits it, raised
    /// if it waited long enough, or a new one (stored before it is returned). `None` while none
    /// fits and no new one is due.
    fn version(
        &self,
        rec: &mut EvmSwapRecord,
        key: &EthKey,
        call: &Call,
        others: &[Other],
        view: &SenderView,
    ) -> Result<Option<EthTx>> {
        let now = self.clock.now();
        // (The same call for another lock of the swap is another call.)
        let is_mine =
            |t: &&EthTx| t.kind == call.kind && t.from == view.address && t.data == call.data;
        let mine: Vec<EthTx> = rec.eth_txs.iter().filter(is_mine).cloned().collect();
        let (nonce, before) = self.place(rec.role, view, &mine, others);
        let here: Vec<&EthTx> = mine.iter().filter(|t| t.nonce == nonce).collect();
        let held = best(here.iter().copied(), nonce, view);
        // Its nonce was used, by this operator's word: by a call that went through?
        let mut used = mine.iter().rev().filter(|t| t.nonce < view.mined).take(8);
        if here.is_empty() && used.any(|t| self.eth.succeeded_on(view.source, &t.hash)) {
            return Ok(None);
        }
        let for_it = |t: &EthTx| t.built_from.as_ref() == Some(&view.operator);
        // (A time ahead of the clock is a clock that was set back: nothing to wait for.)
        let waits = |t: &EthTx| t.sent_at <= now && now < t.sent_at.saturating_add(RAISE_SECS);
        // Behind other calls of this wallet a higher fee brings nothing.
        if held.is_some_and(|t| waits(t) || nonce != view.mined)
            || here.iter().any(|t| for_it(t) && waits(t))
        {
            // (One that was refused is offered again: what stood in its place may be gone.)
            let offered = here.iter().copied().filter(|t| for_it(t));
            return Ok(held.or_else(|| offered.max_by_key(|t| rank(t))).cloned());
        }
        let size = called_amount(&call.data);
        let to_larger = |nonce: u64| {
            let mut claims = rec.eth_txs.iter().filter(|t| t.kind == call.kind);
            claims.any(|t| t.nonce == nonce && called_amount(&t.data) > size)
        };
        let given: BTreeSet<u64> = mine
            .iter()
            .filter(|t| for_it(t) && !to_larger(t.nonce))
            .map(|t| t.nonce)
            .collect();
        if rec.role == Role::Taker && !given.contains(&nonce) && given.len() >= TAKER_NONCES {
            rec.attention.push(format!(
                "{} says that {TAKER_NONCES} nonces of the {} were used: it is given no more",
                view.operator,
                word(call.kind)
            ));
            return Ok(None);
        }
        let left = view.balance.saturating_sub(before);
        let gas = open_gas(call, held, view.base_fee, left);
        let most = per_gas(left, gas).min(MAX_FEE_CAP);
        let theirs = others.iter().flat_map(|o| &o.txs);
        let all = here
            .iter()
            .copied()
            .chain(theirs.filter(|t| t.nonce == nonce && !t.refused));
        // An older call of another swap that is beyond the limits is mined by itself, or no node keeps it.
        let fees = over(all, view, most, call.ceiling)
            .or_else(|| over(here.iter().copied(), view, most, call.ceiling));
        let Some(fees) = fees else {
            if held.is_none() {
                rec.attention.push(format!(
                    "{} says {} holds {} wei and names a base fee of {} wei: nothing within the \
                     limits can be sent at nonce {nonce} now",
                    view.operator,
                    crate::eth::keys::to_checksum(&view.address),
                    view.balance,
                    view.base_fee,
                ));
            }
            return Ok(held.cloned());
        };
        let mut tx = self.sign_eth(
            key,
            call.kind,
            nonce,
            fees,
            self.deployment().contract,
            0,
            call.data.clone(),
            gas,
            view.height,
        )?;
        tx.built_from = Some(view.operator.clone());
        let kept = |t: &EthTx| is_mine(&t) && for_it(t);
        if rec.role == Role::Maker
            && rec.eth_txs.iter().filter(|t| kept(t)).count() >= KEPT_VERSIONS
        {
            if let Some(oldest) = rec.eth_txs.iter().position(kept) {
                rec.eth_txs.remove(oldest);
            }
        } else {
            rec.note(
                now,
                format!(
                    "{:?} (as {} answers): {}",
                    call.kind,
                    view.operator,
                    hex::encode(tx.hash)
                ),
            );
        }
        rec.eth_txs.push(tx.clone());
        self.save(rec)?;
        Ok(Some(tx))
    }
}

/// The gas limit of `call`'s next version: its full one; while the address has not `left` for that at
/// today's fees, what a payment to a plain address takes. Never what one operator estimates: a
/// call that runs out of gas uses its nonce and brings nothing.
fn open_gas(call: &Call, held: Option<&EthTx>, base_fee: u128, left: u128) -> u64 {
    let fair = base_fee.saturating_mul(2).saturating_add(MIN_PRIORITY_FEE);
    let fee = held.map_or(fair, |t| t.max_fee.max(fair));
    if wei(call.gas, fee) <= left {
        call.gas
    } else {
        PLAIN_PAY_GAS
    }
}
