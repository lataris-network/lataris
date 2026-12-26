//! The gas of a maker's claims and refunds: it lies at one address per operator
//! ([`super::claim`]), filled from the inventory address before it is needed.
//!
//! - [`GasPlan::per_swap`] wei cover one swap's claim or refund at one address. A new swap is quoted
//!   and accepted only while two operators' addresses (or the only one's) hold that for every open
//!   swap and the new one ([`GasPlan::enough`]), by the **least** balance any operator shows: one that
//!   says its own address is full changes nothing. So as a rule no open swap waits for a transfer.
//! - A transfer to an operator's address goes by **that operator's own answers**: what the address holds,
//!   what is mined and what waits. The others can neither bring one about nor hold it up. Whatever an
//!   operator says, its address is sent at most [`GasPlan::per_day`] wei in 24 hours.
//! - A transfer waits for the locks the maker still has to send and for what is promised to swaps, unless a
//!   claim or refund that is open now needs it: that one goes first.
//! - A transfer is stored in the [`GasBook`] before it is sent, one at a time for each address. It keeps
//!   its nonce for [`HOLDS_FOR`], whatever an operator says; the one that is next is raised until it
//!   is mined.

use std::sync::{Mutex, PoisonError};

use crate::allowance;
use crate::error::{Result, SwapError};
use crate::eth::contract::CLAIM_GAS;
use crate::eth::engine::claim::{FIRST_TIP_MAX, RAISE_SECS};
use crate::eth::engine::watchdog::raised;
use crate::eth::engine::{EvmEngine, wei};
use crate::eth::keys::{EthKey, MAKER_WALLET_INDEX};
use crate::eth::patience::{Work, during};
use crate::eth::quorum::{Fees, GasView, MAX_FEE_PER_GAS, MAX_PRIORITY_FEE, MIN_PRIORITY_FEE};
use crate::eth::record::{EthTx, EthTxKind, EvmSwapRecord};
use crate::eth::terms::EvmDirection;
use crate::eth::{Address, address_hex};
use crate::record::{Role, State};

/// The gas of a plain transfer.
const TRANSFER_GAS: u64 = 21_000;
const DAY: u64 = 86_400;
/// How long a transfer counts as not yet taken from the inventory's balance (10 minutes): that balance
/// may have been read before.
const SETTLES_FOR: u64 = 600;
/// How long a transaction of the inventory address keeps its nonce from a transfer (10 minutes from
/// when it was first signed).
pub const HOLDS_FOR: u64 = 600;

/// What a maker keeps at each operator's address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GasPlan {
    /// Wei for one swap.
    pub per_swap: u128,
    /// The most wei one address is sent in 24 hours.
    pub per_day: u128,
}

impl GasPlan {
    /// One swap is planned with the claim's full gas at `fee_cap` wei per gas.
    pub fn new(fee_cap: u128, per_day: u128) -> Self {
        Self {
            per_swap: wei(CLAIM_GAS, fee_cap),
            per_day,
        }
    }

    fn for_swaps(&self, records: &[EvmSwapRecord], more: u128) -> u128 {
        let open = records
            .iter()
            .filter(|r| r.role == Role::Maker && !r.counted_state().is_final());
        open.fold(more, |n, _| n.saturating_add(1))
            .saturating_mul(self.per_swap)
    }

    /// Whether `lines` hold the gas of the open swaps of `records` and one more: two of them, or
    /// the only one.
    pub fn enough(&self, lines: &[GasLine], records: &[EvmSwapRecord]) -> bool {
        let need = self.for_swaps(records, 1);
        let full = lines.iter().filter(|l| l.least >= need).count();
        full >= lines.len().clamp(1, 2)
    }
}

/// One operator's address and what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GasLine {
    /// The operator ([`crate::eth::rpc::EthSource::operator`]).
    pub operator: String,
    /// The address claims and refunds go through it from.
    pub address: Address,
    /// The least balance any operator shows, wei.
    pub least: u128,
}

/// A transfer of gas to an operator's address.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TopUp {
    /// The operator.
    pub operator: String,
    /// Its address.
    #[serde(with = "address_hex")]
    pub address: Address,
    /// How much, wei.
    #[serde(with = "crate::eth::contract::u128_string")]
    pub wei: u128,
    /// When it was first signed.
    pub at: u64,
    /// The transaction, in its last version.
    pub tx: EthTx,
    /// Its nonce was used: nothing is left to do.
    pub settled: bool,
}

/// Where transfers of gas are kept, durably: `(at, address)` names one.
pub trait GasBook: Send + Sync {
    /// Store `t`, or its new version.
    fn put_top_up(&self, t: &TopUp) -> Result<()>;
    /// All of them.
    fn top_ups(&self) -> Result<Vec<TopUp>>;
}

/// A [`GasBook`] in memory.
#[derive(Debug, Default)]
pub struct MemGasBook(Mutex<Vec<TopUp>>);

impl GasBook for MemGasBook {
    fn put_top_up(&self, t: &TopUp) -> Result<()> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|o| (o.at, o.address) != (t.at, t.address));
        all.push(t.clone());
        Ok(())
    }

    fn top_ups(&self) -> Result<Vec<TopUp>> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }
}

/// What transfers may still take from the inventory's balance at `now`: one that is not mined for a day
/// at most (its operator may never say that it is).
pub fn in_flight(top_ups: &[TopUp], now: u64) -> u128 {
    let holds = |t: &TopUp| if t.settled { SETTLES_FOR } else { DAY };
    top_ups
        .iter()
        .filter(|t| now < t.at.saturating_add(holds(t)))
        .fold(0, |sum: u128, t| {
            sum.saturating_add(t.wei)
                .saturating_add(wei(t.tx.gas_limit, t.tx.max_fee))
        })
}

/// Whether the maker still has to lock ETH or a token for a swap of `records`: nothing else goes
/// out from the inventory address before, unless a claim or refund needs it.
pub fn lock_is_due(records: &[EvmSwapRecord]) -> bool {
    records.iter().any(|r| {
        r.role == Role::Maker
            && r.state == State::Accepted
            && r.terms()
                .map_or(true, |t| t.pair.direction == EvmDirection::SellLtr)
    })
}

/// How many swaps of `records` have a claim or refund to send from the operators' addresses at `now`.
fn calls_open(records: &[EvmSwapRecord], now: u64) -> u128 {
    let open = |r: &&EvmSwapRecord| {
        r.role == Role::Maker
            && r.terms().is_ok_and(|t| match t.pair.direction {
                // (After T2 it takes its own lock back beside the claim: that one still needs its gas.)
                EvmDirection::BuyLtr => match r.counted_state() {
                    State::Claiming => true,
                    State::RefundPending | State::Refunding => r.preimage.is_some(),
                    _ => false,
                },
                EvmDirection::SellLtr => match r.counted_state() {
                    State::RefundPending | State::Refunding => true,
                    State::Locked => now >= t.t2,
                    // One that is only watched counts towards no limit once the taker is done, but its
                    // refund goes on.
                    _ => {
                        r.state == State::Watching
                            && now >= t.t2
                            && r.watch.as_ref().is_some_and(|w| w.busy)
                    }
                },
            })
    };
    records
        .iter()
        .filter(open)
        .fold(0, |n, _| n.saturating_add(1))
}

impl EvmEngine {
    /// Run `f` as a round of the gas: what it waits for slow operators has a count of its own
    /// ([`crate::eth::patience`]).
    pub fn gas_round<T>(&self, f: impl FnOnce() -> T) -> T {
        during(Work::Gas, || {
            self.eth.new_round();
            allowance::step(&self.clock, f)
        })
    }

    /// Every operator's address with what it holds.
    pub fn gas_lines(&self) -> Result<Vec<GasLine>> {
        let mut lines: Vec<GasLine> = Vec::new();
        for operator in self.eth.operators() {
            if lines.iter().any(|l| l.operator == operator) {
                continue;
            }
            let address = self.eth_keys.operator_key(operator)?.address();
            lines.push(GasLine {
                operator: operator.to_owned(),
                address,
                least: self.eth.balance(&address)?,
            });
        }
        Ok(lines)
    }

    /// Follow the transfers by the answers of the operator at `source` (its place in
    /// [`crate::eth::quorum::EthQuorum::operators`]): one to its address whose nonce is used is settled,
    /// one that waits is sent again. The one that is next at the inventory address is raised once it waited
    /// or cannot be mined by this operator's word, whosever it is and whatever another operator said of it:
    /// everything else stands behind it. What the operator answers, or `None` while a transfer to its
    /// address is that next one or was signed less than [`HOLDS_FOR`] ago.
    pub fn follow_gas(&self, book: &dyn GasBook, source: usize) -> Result<Option<GasView>> {
        let key = self.eth_keys.key(MAKER_WALLET_INDEX)?;
        let operator = self.eth.operators().nth(source);
        let operator = operator.ok_or_else(|| SwapError::Config("no such operator".into()))?;
        let address = self.eth_keys.operator_key(operator)?.address();
        let v = self.eth.gas_view(source, &address, &key.address())?;
        let now = self.clock.now();
        let all = book.top_ups()?;
        let next = all
            .iter()
            .filter(|t| t.tx.nonce == v.mined)
            .max_by_key(|t| (t.tx.max_fee, t.tx.priority))
            .map(|t| t.tx.hash);
        let mut waits = false;
        for mut t in all {
            let own = t.address == address && !t.settled;
            if t.tx.nonce < v.mined {
                if own {
                    t.settled = true;
                    book.put_top_up(&t)?;
                }
                continue;
            }
            let is_next = next == Some(t.tx.hash);
            if !is_next && (!own || t.tx.nonce == v.mined || now >= t.at.saturating_add(DAY)) {
                continue;
            }
            let fits = t.tx.max_fee >= v.base_fee
                && wei(t.tx.gas_limit, t.tx.max_fee).saturating_add(t.wei) <= v.inventory;
            if is_next
                && (!fits || now >= t.tx.sent_at.saturating_add(RAISE_SECS))
                && let Some(fees) = self.gas_fees(&v, t.wei, &[&t.tx])
            {
                t.tx = self.sign_gas(&key, t.address, v.height, t.tx.nonce, fees, t.wei)?;
                book.put_top_up(&t)?;
            }
            let sent = self.eth.broadcast(&t.tx.raw);
            if own && (is_next || now < t.at.saturating_add(HOLDS_FOR)) {
                waits = true;
                sent?;
            }
        }
        Ok((!waits).then_some(v))
    }

    /// The transfer that is due to the address of `v`'s operator, signed; not stored and not sent. What
    /// that address holds, what waits before the transfer and what is mined is what this operator
    /// answers, whatever the others say: it is given no more than [`GasPlan::per_day`] for it. `kept` wei of
    /// the inventory are for other things; a claim or refund that is open now comes before them, and before
    /// a lock: one that cannot be paid then is not made, and nothing is lost by that.
    pub fn gas_due(
        &self,
        book: &dyn GasBook,
        plan: &GasPlan,
        records: &[EvmSwapRecord],
        kept: u128,
        v: &GasView,
    ) -> Result<Option<TopUp>> {
        let now = self.clock.now();
        // What an open claim or refund takes at today's fees.
        let call = wei(
            CLAIM_GAS,
            v.base_fee.saturating_mul(2).saturating_add(FIRST_TIP_MAX),
        );
        let open = calls_open(records, now).saturating_mul(call);
        let urgent = v.balance < open;
        if !urgent && v.balance >= plan.for_swaps(records, 2) {
            return Ok(None);
        }
        let key = self.eth_keys.key(MAKER_WALLET_INDEX)?;
        let from = key.address();
        let of_swaps = |live_only: bool| {
            records
                .iter()
                .filter(move |r| !live_only || !r.state.is_final() || r.needs_settling())
                .flat_map(|r| &r.eth_txs)
                .filter(move |t| t.from == from)
        };
        if !urgent && (lock_is_due(records) || of_swaps(true).any(|t| t.nonce >= v.mined)) {
            return Ok(None);
        }
        let sent = book.top_ups()?;
        // (With the most that their tips can cost: an operator may name high ones.)
        let tip = wei(TRANSFER_GAS, MAX_PRIORITY_FEE);
        let today = sent
            .iter()
            .filter(|t| t.address == v.address && now < t.at.saturating_add(DAY))
            .fold(tip, |sum, t| sum.saturating_add(t.wei).saturating_add(tip));
        let mut wanted = plan.for_swaps(records, 4);
        let mut least = plan.per_swap;
        if urgent {
            // As much as there is, if that pays one of them.
            let room = v.inventory.saturating_sub(call);
            wanted = wanted.max(open).min(v.balance.saturating_add(room));
            least = least.min(call);
        }
        let amount = wanted
            .saturating_sub(v.balance)
            .min(plan.per_day.saturating_sub(today));
        if amount < least {
            return Ok(None);
        }
        let nonce = self.gas_nonce(&sent, v, |n| {
            of_swaps(true)
                .filter(|t| t.nonce == n)
                .map(|t| t.sent_at)
                .min()
        })?;
        let there: Vec<&EthTx> = of_swaps(false)
            .chain(sent.iter().map(|t| &t.tx))
            .filter(|t| t.nonce == nonce)
            .collect();
        let too_little = |have: u128, kept: u128| {
            SwapError::Refused(format!(
                "the inventory address holds {have} wei, too little to send {amount} wei of gas to {} \
                 beside {kept} wei that are promised or kept",
                crate::eth::keys::to_checksum(&v.address)
            ))
        };
        let Some(fees) = self.gas_fees(v, amount, &there) else {
            return Err(too_little(v.inventory, 0));
        };
        if !urgent {
            let all = self.eth.balance(&from).unwrap_or(v.inventory);
            let have = all.min(v.inventory);
            let kept = kept.saturating_add(in_flight(&sent, now));
            let need = amount.saturating_add(wei(TRANSFER_GAS, fees.max_fee));
            if have < need.saturating_add(kept) {
                return Err(too_little(have, kept));
            }
        }
        let tx = self.sign_gas(&key, v.address, v.height, nonce, fees, amount)?;
        Ok(Some(TopUp {
            operator: v.operator.clone(),
            address: v.address,
            wei: amount,
            // Later than each before it to this address: the two name it in the book.
            at: sent
                .iter()
                .filter(|t| t.address == v.address)
                .fold(now, |at, t| at.max(t.at.saturating_add(1))),
            tx,
            settled: false,
        }))
    }

    /// Send a transfer that was stored.
    pub fn send_gas(&self, t: &TopUp) -> Result<()> {
        self.eth.broadcast(&t.tx.raw).map(|_| ())
    }

    /// The nonce of the next transfer to `v`'s operator. Each transaction of the inventory address keeps its
    /// own for [`HOLDS_FOR`], whatever this operator says of it (`of_swap`: when a swap's first one at a
    /// nonce was signed). An earlier transfer to this operator that is not mined stands behind something that
    /// is not either: the next one takes the first open nonce that nothing holds.
    fn gas_nonce(
        &self,
        sent: &[TopUp],
        v: &GasView,
        of_swap: impl Fn(u64) -> Option<u64>,
    ) -> Result<u64> {
        let now = self.clock.now();
        let young = |first: u64| now < first.saturating_add(HOLDS_FOR);
        let held = |n: u64| {
            of_swap(n).is_some_and(young) || sent.iter().any(|t| t.tx.nonce == n && young(t.at))
        };
        let stuck = sent.iter().any(|t| t.address == v.address && !t.settled);
        let mut nonce = if stuck {
            v.mined
        } else {
            v.pending.max(v.mined)
        };
        while held(nonce) {
            nonce = nonce
                .checked_add(1)
                .ok_or_else(|| SwapError::overflow("nonce"))?;
        }
        Ok(nonce)
    }

    /// The fees of a transfer of `amount`, over each of `there` (transactions at its nonce); `None` if
    /// that is more than the inventory address holds by `v`, or than [`MAX_FEE_PER_GAS`]. As `v`'s
    /// operator names them, or as all together do if that is more and can be paid: one too cheap would
    /// hold up the transactions behind it.
    fn gas_fees(&self, v: &GasView, amount: u128, there: &[&EthTx]) -> Option<Fees> {
        let most = v
            .inventory
            .saturating_sub(amount)
            .checked_div(u128::from(TRANSFER_GAS))
            .unwrap_or(0)
            .min(MAX_FEE_PER_GAS);
        let mut priority = v.priority.clamp(MIN_PRIORITY_FEE, FIRST_TIP_MAX);
        let own = v.base_fee.saturating_mul(2).saturating_add(priority);
        let all = self.eth.urgent_fees().map_or(0, |f| f.max_fee);
        let mut max_fee = own.max(all.min(most));
        for t in there {
            max_fee = raised(t.max_fee, max_fee);
            priority = raised(t.priority, priority);
        }
        let max_fee = max_fee.min(most);
        let priority = priority.min(MAX_PRIORITY_FEE).min(max_fee);
        // A tenth more, or nodes keep what is there. (They keep none that its sender cannot pay.)
        let more = |new: u128, old: u128| new > old.saturating_add(old / 10);
        let over = there
            .iter()
            .filter(|t| wei(t.gas_limit, t.max_fee).saturating_add(t.value) <= v.inventory)
            .all(|t| more(max_fee, t.max_fee) && more(priority, t.priority));
        (max_fee > v.base_fee && over).then_some(Fees { max_fee, priority })
    }

    fn sign_gas(
        &self,
        key: &EthKey,
        to: Address,
        height: u64,
        nonce: u64,
        fees: Fees,
        amount: u128,
    ) -> Result<EthTx> {
        let data = Vec::new();
        self.sign_eth(
            key,
            EthTxKind::Gas,
            nonce,
            fees,
            to,
            amount,
            data,
            TRANSFER_GAS,
            height,
        )
    }

    /// Send what `operator`'s address holds back to the inventory address, through that operator
    /// while it is configured (no other one is given a transaction of its address); the
    /// transaction's hash, `None` if there is nothing worth its gas. Only while no swap is open.
    pub fn gas_back(&self, operator: &str) -> Result<Option<[u8; 32]>> {
        let open = |r: &EvmSwapRecord| r.role == Role::Maker && !r.state.is_final();
        if self.store.all()?.iter().any(open) {
            return Err(SwapError::Refused(
                "a swap is open: its claim or refund may need this gas".into(),
            ));
        }
        let key = self.eth_keys.operator_key(operator)?;
        let have = self.eth.balance(&key.address())?;
        let fees = self.eth.fees()?;
        let Some(value) = have
            .checked_sub(wei(TRANSFER_GAS, fees.max_fee))
            .filter(|v| *v > 0)
        else {
            return Ok(None);
        };
        let tx = self.sign_eth(
            &key,
            EthTxKind::Gas,
            self.eth.nonce(&key.address())?,
            fees,
            self.maker_address()?,
            value,
            Vec::new(),
            TRANSFER_GAS,
            self.eth.tip_view()?.height_max,
        )?;
        match self.eth.operators().position(|o| o == operator) {
            Some(source) => self.eth.send_through(source, &tx.raw),
            None => self.eth.broadcast(&tx.raw),
        }
        .map(Some)
    }
}
