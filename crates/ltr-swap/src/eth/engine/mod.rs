//! The engine of Ethereum pairs (LTR ↔ ETH, USDC; USDT on main), one state machine for both
//! roles, driven by [`EvmEngine::step`] like the Bitcoin pairs' [`crate::engine::Engine`].
//!
//! - Taker selling LTR: once its swap address holds the claim's gas (estimate × 3) and I1
//!   holds, it funds the Lataris tree with the memo (`0x02`) → waits for the maker's `SwapLock`
//!   lock: exact fields, at the decisive depth, seen by two operators → I3 → has every operator
//!   simulate a call that needs what the claim needs (never the claim itself: it holds `x`) →
//!   claims (reveals `x`) → done; or refunds its LTR at T1.
//! - Taker buying LTR: once its swap address holds the amount and the gas, it approves exactly
//!   (`approve(0)` first when an allowance is left: USDT) and locks with the memo → waits for the
//!   maker's Lataris lock → I3 → claims it with `x` → done; or refunds on Ethereum at T1.
//! - Maker: signs terms (`T1`, `T2` from each chain's tip time) → waits for the taker's lock at
//!   depth → I2 → locks → reads `x` (the `Claimed` event or the Lataris spend) → claims → done;
//!   or refunds at T2.
//!
//! **One swap, one writer** (as the Bitcoin pairs' engine): [`EvmEngine::step`] holds the swap's
//! own lock from reading its record to storing it, and every store is a compare and swap on
//! [`EvmSwapRecord::version`], so a step that read an older record never overwrites a newer one.
//!
//! Records are stored before anything is broadcast. Ethereum transactions are idempotent at the
//! contract (a lock id exists once; a claim or refund needs status Locked), so a transaction
//! whose nonce was taken is rebuilt from the contract's state rather than replayed; one still
//! pending is re-sent, and replaced at 1.25× its fees after [`BUMP_AFTER_BLOCKS`] blocks. A claim
//! whose `x` is public and a refund wait for no agreement: they go through each operator that
//! answers ([`claim`]), a maker's from one address per operator ([`gas`]).

pub mod claim;
pub mod gas;
pub mod maker;
pub mod restore;
pub mod settle;
mod taker;
mod turns;
pub mod watchdog;
pub mod watching;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ltr_crypto::hash::Hash256;
use ltr_primitives::Network;

use crate::allowance::{self, Limited, OWN_NODE};
use crate::chain::{ChainId, TipView, agree_tips};
use crate::clock::Clock;
use crate::engine::{PauseFn, is_passing};
use crate::error::{Result, SwapError};
use crate::eth::contract::{LockParams, Status, lock_id};
use crate::eth::keys::{EthKey, EthKeys, MAKER_WALLET_INDEX};
use crate::eth::quorum::{EthQuorum, Fees, LockFact, Since};
use crate::eth::record::{EthTx, EthTxKind, EvmSwapRecord};
use crate::eth::store::EvmSwapStore;
use crate::eth::terms::{EvmDirection, EvmTerms};
use crate::eth::tx::Eip1559Tx;
use crate::eth::{Address, Deployment, FRESHNESS};
use crate::keys::SwapKeys;
use crate::lataris::bump::{Ctx, LtrTxKind, Outcome};
use crate::lataris::{
    BuiltLeaf, LatarisChain, LeafSpec, LeafSpendPlan, LtrOutPoint, RawLtrTx, TreeRules, sign_tree,
};
use crate::net::{BtcNetwork, SwapNetworks};
use crate::record::{Role, State};
use crate::rounds::RoundBook;
use crate::store::SwapStore;
use crate::timeouts::{Views, freshness};

/// Blocks an Ethereum transaction may stay pending before it is replaced at higher fees.
pub const BUMP_AFTER_BLOCKS: u64 = 3;
/// The highest `maxFeePerGas` a transaction or its replacement offers (1,000 gwei).
pub const MAX_FEE_CAP: u128 = crate::eth::quorum::MAX_FEE_PER_GAS;
/// The gas limit for an estimate of `est`: 30% and 10,000 more, no more than `cap` (or the
/// estimate itself); refused when the estimate is above `cap`.
pub(crate) fn limit_from_estimate(est: u64, cap: u64) -> Result<u64> {
    if est > cap {
        return Err(SwapError::Refused(format!(
            "not sending: the operators estimate {est} gas, above the cap of {cap}"
        )));
    }
    Ok(est
        .saturating_mul(13)
        .checked_div(10)
        .unwrap_or(est)
        .saturating_add(10_000)
        .min(cap.max(est)))
}

/// The most gas a call of `kind` is ever sent with: twice the gas report's maximum for the call
/// (`token`: a token's lock or transfer). An estimate above it is refused, never clamped (a
/// transaction that runs out of gas still shows a claim's x), so one operator's answer cannot
/// make a transaction no honest node takes (review E, H2).
pub const fn gas_cap(kind: EthTxKind, token: bool) -> u64 {
    use crate::eth::contract::{APPROVE_GAS, CLAIM_GAS, LOCK_GAS_ETH, LOCK_GAS_TOKEN};
    let one = match kind {
        EthTxKind::Approve => APPROVE_GAS,
        EthTxKind::Lock if token => LOCK_GAS_TOKEN,
        EthTxKind::Lock => LOCK_GAS_ETH,
        EthTxKind::Claim | EthTxKind::Refund | EthTxKind::Withdraw => CLAIM_GAS,
        EthTxKind::Sweep if token => 100_000,
        EthTxKind::Sweep | EthTxKind::Gas => 50_000,
    };
    one.saturating_mul(2)
}

/// A transaction that commits ETH (a lock, or the claim a taker selling LTR will need) may cost
/// at most this share of the ETH amount in gas at its maximum fee, in basis points (10 %, as the
/// Bitcoin funding); above it the swap waits for lower fees. Tokens have no common unit with
/// gas: their fees are bounded by the median and [`MAX_FEE_CAP`] alone.
pub const MAX_GAS_SHARE_BPS: u128 = 1_000;
/// The gas shown and required for a later claim or refund is the estimate times this (design
/// §7, "Gas ETH").
pub const GAS_SHOWN_FACTOR: u128 = 3;
/// Confirmations after which a claim or refund counts as done.
pub const DONE_CONFIRMATIONS: u64 = 1;
/// Blocks a failed withdrawal waits before it is tried again (about an hour on Ethereum).
pub const WITHDRAW_RETRY_BLOCKS: u64 = 300;
/// Blocks under the tip a new swap's log searches start (a source a little behind still answers
/// the window that holds the swap's events).
pub const SEARCH_MARGIN: u64 = 16;
/// T1 is less than this after a swap began, in every schedule (a day).
const LONGEST_D1: u64 = 86_400;

/// What a swap's lock guards: nothing but the right to read, decide and store its record.
type SwapLock = Arc<Mutex<()>>;

/// What an engine is made of.
pub struct EvmEngineParts {
    /// This wallet's swap keys (Lataris leaves, `x`, `H`, `k_memo`, the maker identity).
    pub keys: SwapKeys,
    /// This wallet's Ethereum keys (`m/44'/60'/7'`).
    pub eth_keys: EthKeys,
    /// The swap-index counter, shared with the Bitcoin pairs' engine (one `n` for all chains).
    pub counter: Arc<dyn SwapStore>,
    /// Where Ethereum-pair records live.
    pub store: Arc<dyn EvmSwapStore>,
    /// Ethereum, through a quorum of operators, pinned to one `SwapLock` deployment.
    pub eth: Arc<EthQuorum>,
    /// The Lataris wallet and node.
    pub ltr: Arc<dyn LatarisChain>,
    /// How Lataris locks are built.
    pub rules: Arc<dyn TreeRules>,
    /// The wall clock.
    pub clock: Arc<dyn Clock>,
}

/// What a swap needs on its Ethereum address before the app goes on (the screen shows it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GasNeed {
    /// The address.
    pub address: Address,
    /// ETH it holds, wei (the least any operator reports).
    pub eth_balance: u128,
    /// ETH it needs, wei: the amount when it sells ETH, and the gas (estimate × 3).
    pub eth_needed: u128,
    /// Token units it holds and needs, when it sells a token.
    pub token: Option<(u128, u128)>,
}

impl GasNeed {
    /// Whether the address holds what it needs.
    pub fn met(&self) -> bool {
        self.eth_balance >= self.eth_needed && self.token.is_none_or(|(have, need)| have >= need)
    }
}

/// The engine of Ethereum pairs of one wallet.
pub struct EvmEngine {
    lataris: Network,
    genesis: [u8; 32],
    keys: SwapKeys,
    eth_keys: EthKeys,
    counter: Arc<dyn SwapStore>,
    store: Arc<dyn EvmSwapStore>,
    eth: Arc<EthQuorum>,
    ltr: Arc<dyn LatarisChain>,
    rules: Arc<dyn TreeRules>,
    clock: Arc<dyn Clock>,
    paused: PauseFn,
    rounds: Option<Arc<dyn RoundBook>>,
    fund_by_secs: u64,
    lock_by_secs: u64,
    /// One lock per swap (see the module documentation).
    swap_locks: Mutex<HashMap<[u8; 16], SwapLock>>,
    /// In which order the next round steps them.
    turns: Mutex<turns::Turns>,
}

impl EvmEngine {
    /// An engine; refuses a deployment the build does not allow (USDT off main, another network
    /// than the keys'), a Lataris node on another
    /// network, and operators on another chain or serving other code than the pinned one.
    pub fn new(parts: EvmEngineParts) -> Result<Self> {
        let lataris = parts.keys.networks().lataris;
        parts.eth.deployment().check_allowed(lataris)?;
        let genesis = *ltr_wallet::genesis_hash(lataris).as_bytes();
        if parts.ltr.genesis() != genesis {
            return Err(SwapError::Network(
                "the Lataris node is on another network".into(),
            ));
        }
        parts.eth.verify()?;
        Ok(Self::assemble(parts, lataris, genesis))
    }

    /// An engine over a deployment the release does not pin (scripted operators on a public
    /// network's chain id): for tests of what happens before any chain is read.
    #[cfg(test)]
    pub(crate) fn new_unpinned(parts: EvmEngineParts) -> Self {
        let lataris = parts.keys.networks().lataris;
        let genesis = *ltr_wallet::genesis_hash(lataris).as_bytes();
        Self::assemble(parts, lataris, genesis)
    }

    fn assemble(parts: EvmEngineParts, lataris: Network, genesis: [u8; 32]) -> Self {
        Self {
            lataris,
            genesis,
            keys: parts.keys,
            eth_keys: parts.eth_keys,
            counter: parts.counter,
            store: parts.store,
            eth: parts.eth,
            ltr: Limited::new(parts.ltr, OWN_NODE),
            rules: parts.rules,
            clock: parts.clock,
            paused: Arc::new(|| false),
            rounds: None,
            fund_by_secs: u64::MAX,
            lock_by_secs: u64::MAX,
            swap_locks: Mutex::new(HashMap::new()),
            turns: Mutex::default(),
        }
    }

    /// The maker's kill switch.
    #[must_use]
    pub fn with_pause(mut self, paused: PauseFn) -> Self {
        self.paused = paused;
        self
    }

    /// Where the maker's service notes that it runs ([`crate::rounds`]): no lock is sent for a swap that was
    /// accepted before a gap. A maker needs it: without one it accepts and locks nothing.
    #[must_use]
    pub fn with_rounds(mut self, rounds: Arc<dyn RoundBook>) -> Self {
        self.rounds = Some(rounds);
        self
    }

    /// The service's time ([`crate::rounds::time`]).
    pub fn time(&self) -> u64 {
        crate::rounds::time(&*self.clock, &*self.ltr)
    }

    /// The most the maker gives the taker to fund and holds a swap before it locks, in seconds
    /// after acceptance; by default the schedule's (as [`crate::engine::Engine::with_deadlines`]).
    #[must_use]
    pub const fn with_deadlines(mut self, fund_by_secs: u64, lock_by_secs: u64) -> Self {
        self.fund_by_secs = fund_by_secs;
        self.lock_by_secs = lock_by_secs;
        self
    }

    /// `fund_by` and `lock_by` of a swap accepted at `now` under `schedule`, within this
    /// maker's deadlines.
    pub(crate) fn deadlines(
        &self,
        now: u64,
        schedule: &crate::timeouts::Schedule,
    ) -> Result<(u64, u64)> {
        crate::engine::deadlines_within(now, schedule, self.fund_by_secs, self.lock_by_secs)
    }

    /// The Lataris network.
    pub const fn lataris(&self) -> Network {
        self.lataris
    }

    /// The Lataris genesis hash terms are signed for.
    pub const fn genesis(&self) -> [u8; 32] {
        self.genesis
    }

    /// The pinned deployment.
    pub fn deployment(&self) -> &Deployment {
        self.eth.deployment()
    }

    /// The store.
    pub fn store(&self) -> &Arc<dyn EvmSwapStore> {
        &self.store
    }

    /// The Ethereum quorum.
    pub fn eth(&self) -> &Arc<EthQuorum> {
        &self.eth
    }

    /// The swap keys (a wallet keeps only open swaps' keys while it is locked).
    pub const fn keys(&self) -> &SwapKeys {
        &self.keys
    }

    /// The Ethereum keys.
    pub const fn eth_keys(&self) -> &EthKeys {
        &self.eth_keys
    }

    /// The maker's inventory address (`m/44'/60'/7'/0/0` of its seed).
    pub fn maker_address(&self) -> Result<Address> {
        Ok(self.eth_keys.key(MAKER_WALLET_INDEX)?.address())
    }

    /// The agreed tip of `chain`.
    pub fn view(&self, chain: ChainId) -> Result<TipView> {
        match chain {
            ChainId::Lataris => agree_tips(ChainId::Lataris, &[self.ltr.tip()?], 1),
            ChainId::Ethereum => self.eth.tip_view(),
            ChainId::Bitcoin => Err(SwapError::Refused(
                "Bitcoin pairs run in the Bitcoin engine".into(),
            )),
        }
    }

    fn freshness(&self, chain: ChainId) -> u64 {
        match chain {
            // The Bitcoin network does not matter to the Lataris limit.
            ChainId::Lataris => freshness(
                ChainId::Lataris,
                SwapNetworks {
                    lataris: self.lataris,
                    bitcoin: BtcNetwork::Regtest,
                },
            ),
            ChainId::Ethereum | ChainId::Bitcoin => FRESHNESS,
        }
    }

    /// K of the Lataris chain.
    fn ltr_confirmations(&self) -> u32 {
        crate::timeouts::confirmations(
            ChainId::Lataris,
            SwapNetworks {
                lataris: self.lataris,
                bitcoin: BtcNetwork::Regtest,
            },
        )
    }

    fn views(&self, terms: &EvmTerms) -> Result<Views> {
        let (c1, c2) = (terms.pair.direction.c1(), terms.pair.direction.c2());
        Ok(Views {
            now: self.clock.now(),
            c1: self.view(c1)?,
            c2: self.view(c2)?,
            fresh_c1: self.freshness(c1),
            fresh_c2: self.freshness(c2),
        })
    }

    fn get(&self, id: &[u8; 16]) -> Result<EvmSwapRecord> {
        self.store
            .get(id)?
            .ok_or_else(|| SwapError::Store(format!("no swap {}", hex::encode(id))))
    }

    /// The lock of swap `id` (locks nobody holds are forgotten).
    fn swap_lock(&self, id: &[u8; 16]) -> SwapLock {
        let mut locks = self
            .swap_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        locks.retain(|k, l| k == id || Arc::strong_count(l) > 1);
        Arc::clone(locks.entry(*id).or_default())
    }

    /// Hold `lock`, waiting for it.
    fn hold(lock: &SwapLock) -> MutexGuard<'_, ()> {
        lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Store `rec` as its next version (compare and swap: [`SwapError::Stale`] if the stored
    /// record moved on since `rec` was read).
    fn save(&self, rec: &mut EvmSwapRecord) -> Result<()> {
        rec.version = rec
            .version
            .checked_add(1)
            .ok_or_else(|| SwapError::overflow("version"))?;
        self.store.put(rec)
    }

    /// Store a new record (version 0): created once, so of two requests racing to create the
    /// same swap only one stores it; the other gets `exists`.
    fn create(&self, rec: &EvmSwapRecord, exists: &str) -> Result<()> {
        match self.store.put(rec) {
            Err(SwapError::Stale(_)) => Err(SwapError::Refused(exists.into())),
            r => r,
        }
    }

    /// Advance swap `id` as far as the chains allow now, and no source takes more than its part of the time
    /// ([`crate::allowance`]); its state afterwards.
    pub fn step(&self, id: &[u8; 16]) -> Result<State> {
        allowance::step(&self.clock, || self.one_step(id))
    }

    fn one_step(&self, id: &[u8; 16]) -> Result<State> {
        let lock = self.swap_lock(id);
        let _held = Self::hold(&lock);
        let mut rec = self.get(id)?;
        if rec.state.is_final() && !rec.needs_settling() {
            return Ok(rec.state);
        }
        let rests = |w: &crate::record::Watch| w.rests(self.clock.now());
        if rec.watch.as_ref().is_some_and(rests) {
            return Ok(rec.state);
        }
        let before = rec.clone();
        rec.attention.clear();
        let r = if rec.state.is_final() {
            self.settle(&mut rec)
        } else {
            match rec.role {
                Role::Taker => self.taker_step(&mut rec),
                Role::Maker => self.maker_step(&mut rec),
            }
        };
        if let Err(e) = r {
            if !is_passing(&e) {
                return Err(e);
            }
            rec.attention.push(e.to_string());
        }
        if rec != before {
            self.save(&mut rec)?;
        }
        Ok(rec.state)
    }

    /// An ended swap: withdraw what the contract owes, then send the swap address's coins on.
    fn settle(&self, rec: &mut EvmSwapRecord) -> Result<()> {
        if rec.needs_withdraw() {
            self.withdraw(rec)?;
        }
        if rec.needs_sweep() {
            self.sweep(rec)?;
        }
        Ok(())
    }

    /// Refuse while policy trees are not active for the next Lataris block (every network activates
    /// them at genesis, SPEC §6.1): a tree lock would be anyone-can-spend there. Nothing is quoted,
    /// accepted or locked on Lataris until they are.
    pub(crate) fn trees_active(&self) -> Result<()> {
        let tip = self.ltr.tip()?;
        let next = u32::try_from(tip.height.saturating_add(1)).unwrap_or(u32::MAX);
        if ltr_wallet::policy_tree_active(self.lataris, next) {
            Ok(())
        } else {
            Err(SwapError::Refused(
                "policy trees are not active on this Lataris network yet".into(),
            ))
        }
    }

    /// Move `rec` to `state`, noting why.
    fn set_state(&self, rec: &mut EvmSwapRecord, state: State, why: &str) {
        rec.state = state;
        rec.note(self.clock.now(), format!("{state:?}: {why}"));
    }

    /// The Ethereum key this wallet uses in `rec`: the swap's for a taker, the inventory key
    /// for a maker.
    fn eth_key(&self, rec: &EvmSwapRecord) -> Result<EthKey> {
        match rec.role {
            Role::Taker => self.eth_keys.key(rec.n),
            Role::Maker => self.eth_keys.key(MAKER_WALLET_INDEX),
        }
    }

    /// Persist `rec`, then send the Lataris transaction `raw` (a failed send is noted; the next
    /// step sends it again).
    fn send_ltr(&self, rec: &mut EvmSwapRecord, raw: &RawLtrTx, what: &str) -> Result<()> {
        self.try_ltr(rec, raw, what).map(|_| ())
    }

    /// The same; whether `raw` may have left ([`SwapError::NeverLeft`]).
    fn try_ltr(&self, rec: &mut EvmSwapRecord, raw: &RawLtrTx, what: &str) -> Result<bool> {
        rec.note(
            self.clock.now(),
            format!("{what}: {}", hex::encode(raw.txid)),
        );
        self.save(rec)?;
        let Err(e) = self.ltr.broadcast(raw) else {
            return Ok(true);
        };
        rec.attention.push(format!("{what} not sent yet: {e}"));
        Ok(!e.has_never_left())
    }

    /// Send `raw` again if the node does not know it; its confirmations.
    fn resend_ltr(&self, rec: &mut EvmSwapRecord, raw: &RawLtrTx) -> Result<Option<u32>> {
        let c = self.ltr.confirmations(&raw.txid)?;
        if c.is_none()
            && let Err(e) = self.ltr.broadcast(raw)
        {
            rec.attention.push(format!("not sent yet: {e}"));
        }
        Ok(c)
    }

    /// Build and sign `kind` calls from `key` with consecutive nonces from the next one. Refused
    /// when the address (the least balance any operator reports) cannot pay every call's value and
    /// its gas at the maximum fee: such a transaction is refused by honest nodes, and a claim
    /// handed to a dishonest one would show x without being mined (review E, H2).
    fn build_eth(
        &self,
        key: &EthKey,
        calls: &[(EthTxKind, Address, u128, Vec<u8>, u64)],
    ) -> Result<Vec<EthTx>> {
        let fees = if calls.iter().any(|c| urgent(c.0)) {
            self.eth.urgent_fees()?
        } else {
            self.eth.fees()?
        };
        let need = calls.iter().fold(0u128, |sum, (_, _, value, _, gas)| {
            sum.saturating_add(*value)
                .saturating_add(wei(*gas, fees.max_fee))
        });
        let have = self.eth.balance(&key.address())?;
        if have < need {
            return Err(SwapError::Refused(format!(
                "not sending: {} holds {have} wei, the transactions need up to {need} wei with their gas",
                crate::eth::keys::to_checksum(&key.address())
            )));
        }
        let height = self.eth.tip_view()?.height_max;
        let mut nonce = self.eth.nonce(&key.address())?;
        let mut out = Vec::with_capacity(calls.len());
        for (kind, to, value, data, gas) in calls {
            out.push(self.sign_eth(
                key,
                *kind,
                nonce,
                fees,
                *to,
                *value,
                data.clone(),
                *gas,
                height,
            )?);
            nonce = nonce
                .checked_add(1)
                .ok_or_else(|| SwapError::overflow("nonce"))?;
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn sign_eth(
        &self,
        key: &EthKey,
        kind: EthTxKind,
        nonce: u64,
        fees: Fees,
        to: Address,
        value: u128,
        data: Vec<u8>,
        gas_limit: u64,
        height: u64,
    ) -> Result<EthTx> {
        let tx = Eip1559Tx {
            chain_id: self.eth.chain_id(),
            nonce,
            max_priority_fee_per_gas: fees.priority,
            max_fee_per_gas: fees.max_fee,
            gas_limit,
            to: Some(to),
            value,
            data: data.clone(),
        };
        let s = tx.sign(key.secret())?;
        Ok(EthTx {
            kind,
            raw: s.raw,
            hash: s.hash,
            from: s.from,
            nonce,
            max_fee: fees.max_fee,
            priority: fees.priority,
            gas_limit,
            to,
            value,
            data,
            sent_height: height,
            sent_at: self.clock.now(),
            built_from: None,
            refused: false,
        })
    }

    /// Persist `rec` with `txs` appended, then broadcast them in order (failures noted).
    fn send_eth(&self, rec: &mut EvmSwapRecord, txs: &[EthTx], what: &str) -> Result<()> {
        self.try_eth(rec, txs, what).map(|_| ())
    }

    /// The same; whether any of `txs` may have left ([`SwapError::NeverLeft`]).
    fn try_eth(&self, rec: &mut EvmSwapRecord, txs: &[EthTx], what: &str) -> Result<bool> {
        for t in txs {
            rec.note(
                self.clock.now(),
                format!("{what} ({:?}): {}", t.kind, hex::encode(t.hash)),
            );
        }
        rec.eth_txs.extend(txs.iter().cloned());
        self.save(rec)?;
        let mut may_have_left = false;
        for t in txs {
            if let Err(e) = self.eth.broadcast(&t.raw) {
                rec.attention.push(format!("{what} not sent yet: {e}"));
                may_have_left |= !e.has_never_left();
                break;
            }
            may_have_left = true;
        }
        Ok(may_have_left)
    }

    /// The gas limit of a call, from the median simulation of the operators, with a margin; refused
    /// above `cap` ([`gas_cap`]).
    fn gas_limit(
        &self,
        cap: u64,
        from: &Address,
        to: &Address,
        value: u128,
        data: &[u8],
    ) -> Result<u64> {
        let est = self.eth.simulate(&crate::eth::rpc::CallRequest {
            from: Some(*from),
            to: *to,
            value,
            data: data.to_vec(),
        })?;
        limit_from_estimate(est, cap)
    }

    /// From where on `rec`'s logs are searched: a little under the tip when the swap began, or the deployment's block,
    /// and in no block from before the swap can have begun by its T1.
    pub fn search_from(&self, rec: &EvmSwapRecord) -> Since {
        Since {
            block: rec.eth_from_block.unwrap_or(0).max(self.eth.from_block()),
            time: rec
                .terms()
                .map_or(0, |terms| terms.t1.saturating_sub(LONGEST_D1)),
        }
    }

    /// The block a new swap's logs are searched from: [`SEARCH_MARGIN`] under the lowest tip.
    pub(crate) fn search_start(&self) -> Result<u64> {
        Ok(self
            .eth
            .tip_view()?
            .height_min
            .saturating_sub(SEARCH_MARGIN)
            .max(self.eth.from_block()))
    }

    /// The fact of the Ethereum lock with exactly `want`'s fields (any memo when `any_memo`),
    /// searched `from` there.
    fn eth_lock_fact(
        &self,
        want: &LockParams,
        any_memo: bool,
        from: Since,
    ) -> Result<Option<LockFact>> {
        Ok(self
            .eth
            .locks_from(&want.hash_lock, from)?
            .into_iter()
            .find(|f| {
                let p = &f.event.params;
                p.token == want.token
                    && p.amount == want.amount
                    && p.recipient == want.recipient
                    && p.refund_to == want.refund_to
                    && p.timelock == want.timelock
                    && (any_memo || p.memo_hash == want.memo_hash)
            }))
    }

    /// The id of an Ethereum lock with these fields.
    fn id_of(&self, p: &LockParams) -> [u8; 32] {
        lock_id(self.eth.chain_id(), &self.deployment().contract, p)
    }

    /// Its status.
    fn status_of(&self, p: &LockParams) -> Result<Status> {
        self.eth.status(&self.id_of(p))
    }

    /// The taker's Lataris leaf (refund at T1 when it sells LTR, claim with `H` when it buys)
    /// with its path, checked against the root.
    fn taker_leaf(&self, rec: &EvmSwapRecord, terms: &EvmTerms) -> Result<BuiltLeaf> {
        let pk = self.keys.lataris_key(rec.n)?.public_key();
        let spec = match terms.pair.direction {
            EvmDirection::SellLtr => LeafSpec {
                threshold: 1,
                keys: vec![pk],
                relative: 0,
                absolute: terms.t1,
                hash_lock: None,
            },
            EvmDirection::BuyLtr => LeafSpec {
                threshold: 1,
                keys: vec![pk],
                relative: 0,
                absolute: 0,
                hash_lock: Some(terms.hash_lock),
            },
        };
        let bytes = self.rules.encode_leaf(&spec)?;
        let hash = self.rules.leaf_hash(&bytes);
        let sibling = match rec.sibling {
            Some(s) => Hash256::from_bytes(s),
            None => terms.lataris_tree(&*self.rules)?.taker_sibling(),
        };
        let leaf = BuiltLeaf {
            spec,
            bytes,
            hash,
            path: vec![sibling],
        };
        if self.rules.fold(hash, &leaf.path).to_bytes() != terms.lataris_root {
            return Err(SwapError::Refused(
                "the taker's leaf does not rebuild the Lataris root".into(),
            ));
        }
        Ok(leaf)
    }

    /// A signed spend of this wallet's `leaf` of the Lataris tree, with its plan.
    fn ltr_leaf_spend(
        &self,
        rec: &EvmSwapRecord,
        outpoint: LtrOutPoint,
        value: u64,
        leaf: &BuiltLeaf,
        preimage: Option<[u8; 32]>,
        lock_time: u64,
    ) -> Result<(RawLtrTx, LeafSpendPlan)> {
        let key = self.keys.lataris_key(rec.n)?;
        let fee = self.ltr.leaf_spend_fee(leaf.bytes.len(), 1)?;
        let plan = LeafSpendPlan {
            outpoint,
            value,
            leaf: leaf.bytes.clone(),
            path: leaf.path_bytes(),
            preimage,
            lock_time,
            dest: rec.payout_ltr.clone(),
            fee,
        };
        let prepared = self.ltr.prepare_leaf_spend(&plan)?;
        let sig = sign_tree(&key, &prepared.message)?;
        Ok((self.ltr.finish_leaf_spend(&prepared, &[Some(sig)])?, plan))
    }

    /// Follow the Lataris transaction `raw` this wallet just built, to be stored and sent next
    /// ([`crate::lataris::bump`]): `amount` is what it moves, `deadline` the relevant timeout on
    /// the Lataris clock.
    fn follow_ltr(
        &self,
        rec: &mut EvmSwapRecord,
        kind: LtrTxKind,
        raw: &RawLtrTx,
        plan: Option<&LeafSpendPlan>,
        amount: u64,
        deadline: u64,
    ) {
        let read = self
            .ltr
            .tip()
            .and_then(|tip| self.ltr.vsize(raw).map(|v| (tip, v)));
        match read {
            Ok((tip, vsize)) => {
                rec.ltr_fees.follow(
                    kind,
                    raw,
                    plan,
                    vsize,
                    amount,
                    (tip.height, tip.mtp),
                    deadline,
                );
            }
            Err(e) => rec
                .attention
                .push(format!("the fee of this {kind:?} is not followed: {e}")),
        }
    }

    /// Advance the fee watch of this wallet's Lataris `kind` whose version sent last is
    /// `current`: sent again, replaced at a higher fee (stored, then sent), or a lock given a
    /// child. `x` for a claim.
    fn ltr_fee_step(
        &self,
        rec: &mut EvmSwapRecord,
        kind: LtrTxKind,
        current: &RawLtrTx,
        x: Option<[u8; 32]>,
    ) -> Result<()> {
        if rec.ltr_fees.watch(kind).is_none() {
            return Ok(());
        }
        let tip = self.ltr.tip()?;
        let ctx = Ctx {
            ltr: &*self.ltr,
            height: tip.height,
            mtp: tip.mtp,
            now: self.clock.now(),
            key: self.keys.lataris_key(rec.n).ok(),
            preimage: x,
            // The engine of Ethereum pairs is built with the keys its lock state allows: a
            // wallet that cannot sign refuses the child itself.
            wallet_locked: self.keys.is_retained(),
        };
        match rec.ltr_fees.step(kind, current, &ctx)? {
            Outcome::Nothing | Outcome::Rebroadcast => {}
            Outcome::Stuck(why) => rec.attention.push(why),
            Outcome::Replaced(new) => {
                match kind {
                    LtrTxKind::Claim => rec.ltr_claim = Some(new.clone()),
                    LtrTxKind::Refund => rec.ltr_refund = Some(new.clone()),
                    LtrTxKind::Lock => {}
                }
                let what = format!("{kind:?} fee bump (RBF)");
                self.send_ltr(rec, &new, &what)?;
            }
            Outcome::Child(child) => self.send_ltr(rec, &child, "lock child (CPFP)")?,
        }
        Ok(())
    }

    /// The Lataris lock of `terms` paying exactly `amount`, with its confirmations.
    fn ltr_lock(&self, terms: &EvmTerms, amount: u64) -> Result<Option<(LtrOutPoint, u32)>> {
        Ok(self
            .ltr
            .find_tree_outputs(&terms.lataris_root)?
            .into_iter()
            .filter(|o| o.value == amount)
            .max_by_key(|o| o.confirmations)
            .map(|o| (o.outpoint, o.confirmations)))
    }

    /// The preimage revealed by a spend of the Lataris lock at `outpoint`.
    fn ltr_preimage(&self, terms: &EvmTerms, outpoint: &LtrOutPoint) -> Result<Option<[u8; 32]>> {
        Ok(self
            .ltr
            .find_spend(outpoint)?
            .and_then(|s| s.preimage)
            .filter(|x| ltr_crypto::hash::sha256(x).to_bytes() == terms.hash_lock))
    }

    /// What swap `id` needs on its Ethereum address now.
    pub fn gas_needed(&self, id: &[u8; 16]) -> Result<GasNeed> {
        let rec = self.get(id)?;
        let terms = rec.terms()?;
        let address = self.eth_key(&rec)?.address();
        self.need_for(&terms, rec.role, &address)
    }
}

/// Whether a transaction of `kind` must be mined in time (a claim, a refund, a withdrawal): it
/// takes the operators' higher fees ([`EthQuorum::urgent_fees`]).
pub(crate) const fn urgent(kind: EthTxKind) -> bool {
    matches!(
        kind,
        EthTxKind::Claim | EthTxKind::Refund | EthTxKind::Withdraw
    )
}

/// `a × b`, saturating (gas × fee, in wei).
pub(crate) fn wei(gas: u64, fee: u128) -> u128 {
    u128::from(gas).saturating_mul(fee)
}

/// Why `gas_wei` is too much to spend committing `amount` wei ([`MAX_GAS_SHARE_BPS`]), if it is.
pub(crate) fn gas_share_too_high(gas_wei: u128, amount: u128) -> Option<String> {
    let most = amount.saturating_mul(MAX_GAS_SHARE_BPS) / 10_000;
    (gas_wei > most).then(|| {
        format!(
            "waiting for lower fees: the gas would cost up to {gas_wei} wei, more than {most} \
             (10 % of the amount)"
        )
    })
}
