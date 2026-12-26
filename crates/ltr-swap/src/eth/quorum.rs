//! Reading Ethereum through a quorum of JSON-RPC operators (design §6).
//!
//! - Every source must be on the deployment's chain and serve exactly the pinned runtime code.
//! - Tips may differ by at most 2 blocks and 30 minutes ([`agree_tips`]); Ethereum's time is
//!   the latest block's timestamp (it stands in for the median time past).
//! - A decision reads at the decisive height: `finalized` on the main network, else `K − 1`
//!   blocks under the lowest tip, and every source must give that height the same hash.
//! - A lock is a fact when at least `min_sources` sources show the identical `Locked` event
//!   (id, fields, memo, block, block hash), its id rebuilds from its fields, its block is
//!   canonical on each of them, and they agree on its status.
//! - A preimage proves itself: one source showing `x` with `SHA256(x) = H` is enough.
//! - A receipt counts when the agreeing sources have it in a block that is still canonical; a
//!   reorganised one is unknown again (the transaction is sent again or rebuilt).
//! - The tip is a view of one chain: the block [`MAX_HEIGHT_SPREAD`] under the lowest tip must
//!   have the same hash and timestamp on every source, and no source's tip may be older than it
//!   (a source following another chain, or lying about time below the agreed history, makes
//!   "sources disagree").
//! - Nothing that ends a swap rests on one source: statuses must be the same on every answering
//!   source (at least `min_sources`), a nonce counts as used only when every answering source
//!   shows it used, and fees and the next nonce are medians.
//! - A claim whose x is public and a refund need no agreement: each operator's answers serve only
//!   what is sent through it ([`EthQuorum::sender_views`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ltr_crypto::hash::sha256;

use crate::allowance::{Limited, Limits, OPERATOR, OWN_NODE};
use crate::chain::{ChainId, ChainTip, MAX_HEIGHT_SPREAD, TipView, agree_tips};
use crate::error::{Result, SwapError};
use crate::eth::abi::word_u128;
use crate::eth::contract::{
    CLAIMED_TOPIC, LOCKED_TOPIC, LockParams, LockedEvent, Status, parse_claimed, parse_locked,
    status_data,
};
use crate::eth::rpc::{Block, BlockTag, CallRequest, EthSource, LogFilter, Receipt};
use crate::eth::{Address, Deployment, Log, keccak256};

/// A lock seen by enough sources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockFact {
    /// The event.
    pub event: LockedEvent,
    /// Confirmations under the lowest tip.
    pub confirmations: u64,
    /// Its block is at or under the decisive height (finalized on main).
    pub decisive: bool,
    /// Its agreed status now.
    pub status: Status,
}

/// EIP-1559 fees for a transaction sent now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fees {
    /// `maxFeePerGas`: twice the median base fee plus the tip, at most [`MAX_FEE_PER_GAS`].
    pub max_fee: u128,
    /// `maxPriorityFeePerGas`.
    pub priority: u128,
}

/// What one operator answers about the sender of a claim and the lock it claims: what the version
/// of the claim that goes through that operator is built from ([`EthQuorum::sender_views`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SenderView {
    /// The operator, for [`EthQuorum::send_through`].
    pub source: usize,
    /// Who it is ([`EthSource::operator`]).
    pub operator: String,
    /// The address that sends through it.
    pub address: Address,
    /// Its latest height.
    pub height: u64,
    /// That block's time.
    pub time: u64,
    /// That block's base fee, wei.
    pub base_fee: u128,
    /// The tip it suggests, wei ([`MIN_PRIORITY_FEE`] if it suggests none).
    pub priority: u128,
    /// The sender's nonce in that block: transactions mined.
    pub mined: u64,
    /// The sender's next nonce, those waiting in its mempool counted.
    pub pending: u64,
    /// The sender's balance, wei.
    pub balance: u128,
    /// The lock's status.
    pub status: Status,
}

/// The most blocks one `eth_getLogs` asks for: public providers cap the range (review E, M2).
pub const LOG_WINDOW: u64 = 1_000;
/// A long search asks for so many windows under the tip each time; what is older it keeps.
const RECENT_WINDOWS: u64 = 8;
/// After this the older part of a long search is read again too: a server can have missed something in it.
const KEPT_FOR: Duration = Duration::from_secs(3_600);
/// Most searches kept.
const KEPT_SEARCHES: usize = 1_000;
/// Most logs that one search takes from a source.
const MOST_LOGS: usize = 10_000;
/// Blocks that a search starts below the first that can hold what it is for.
const BELOW: u64 = 1_000;

/// The least tip offered (1 gwei) when sources suggest less.
pub const MIN_PRIORITY_FEE: u128 = 1_000_000_000;
/// The highest tip ever offered (100 gwei): no source, nor all of them together, sets more.
pub const MAX_PRIORITY_FEE: u128 = 100_000_000_000;
/// The highest `maxFeePerGas` of any transaction, first or replacement (1,000 gwei).
pub const MAX_FEE_PER_GAS: u128 = 1_000_000_000_000;

/// The median of `values` (the lower middle one of an even count), once at least `min` are
/// given: a lying source moves it no further than an honest source's value.
fn median(mut values: Vec<u128>, min: usize) -> Option<u128> {
    if values.is_empty() || values.len() < min {
        return None;
    }
    values.sort_unstable();
    values.get(values.len().saturating_sub(1) / 2).copied()
}

/// The upper median (the higher middle one of an even count): with two sources, the higher.
fn upper_median(mut values: Vec<u128>, min: usize) -> Option<u128> {
    if values.is_empty() || values.len() < min {
        return None;
    }
    values.sort_unstable();
    values.get(values.len() / 2).copied()
}

/// The locks that enough sources show, and what fewer do: the source's name and the event.
type LocksSeen = (Vec<LockFact>, Vec<(String, LockedEvent)>);

/// From where on the logs of a swap are searched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Since {
    /// None is in a block before this one.
    pub block: u64,
    /// None is in a block from before this time (0: not known).
    pub time: u64,
}

impl Since {
    /// From `block` on.
    pub const fn block(block: u64) -> Self {
        Self { block, time: 0 }
    }
}

/// A block's height and time, up to which a source is searched.
type Tip = (u64, u64);

/// What a search asks one source for: its place among the sources, and the topics.
type Search = (usize, Vec<Option<[u8; 32]>>);

/// The older part of a long search, which is not asked for again ([`EthQuorum::logs_from`]).
struct Kept {
    since: Instant,
    from: u64,
    /// The first block that was not searched.
    next: u64,
    logs: Vec<Log>,
}

/// Several sources read as one.
pub struct EthQuorum {
    sources: Vec<Arc<Limited<dyn EthSource>>>,
    deployment: Deployment,
    min_sources: usize,
    from_block: u64,
    log_window: u64,
    kept: Mutex<HashMap<Search, Kept>>,
}

/// One operator's answers about the gas at its own address ([`crate::eth::keys::EthKeys::operator_key`]):
/// no agreement is asked for, they serve only what fills that address (`engine::gas`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GasView {
    /// The operator ([`EthSource::operator`]).
    pub operator: String,
    /// The address claims and refunds go through it from.
    pub address: Address,
    /// What that holds, wei.
    pub balance: u128,
    /// What the address that is filled from holds, wei.
    pub inventory: u128,
    /// The next nonce of the address that is filled from, after what is mined.
    pub mined: u64,
    /// The same after what waits.
    pub pending: u64,
    /// The latest block.
    pub height: u64,
    /// Its base fee.
    pub base_fee: u128,
    /// The tip it suggests.
    pub priority: u128,
}

/// The newest block of an agreed view.
const fn newest(view: &TipView) -> Tip {
    (view.height_max, view.mtp_max)
}

impl EthQuorum {
    /// At least two independent operators.
    pub fn new(sources: Vec<Arc<dyn EthSource>>, deployment: Deployment) -> Result<Self> {
        if sources.len() < 2 {
            return Err(SwapError::Config(
                "Ethereum needs at least two independent JSON-RPC operators".into(),
            ));
        }
        Ok(Self::over(sources, OPERATOR, deployment, 2))
    }

    /// `sources`, each for no more than `limits` in a step ([`crate::allowance`]).
    fn over(
        sources: Vec<Arc<dyn EthSource>>,
        limits: Limits,
        deployment: Deployment,
        min_sources: usize,
    ) -> Self {
        Self {
            sources: sources
                .into_iter()
                .map(|s| Limited::new(s, limits))
                .collect(),
            deployment,
            min_sources,
            from_block: 0,
            log_window: LOG_WINDOW,
            kept: Mutex::default(),
        }
    }

    /// The operator's own node alone (a maker's).
    pub fn own_node(source: Arc<dyn EthSource>, deployment: Deployment) -> Self {
        Self::over(vec![source], OWN_NODE, deployment, 1)
    }

    /// Search logs from this block (the deployment's).
    #[must_use]
    pub const fn with_from_block(mut self, block: u64) -> Self {
        self.from_block = block;
        self
    }

    /// Ask `eth_getLogs` for at most `blocks` blocks at a time.
    #[must_use]
    pub const fn with_log_window(mut self, blocks: u64) -> Self {
        self.log_window = if blocks == 0 { 1 } else { blocks };
        self
    }

    /// The deployment's block: logs are never searched before it.
    pub const fn from_block(&self) -> u64 {
        self.from_block
    }

    /// The first block that can hold what a search for `since` is for, on a chain with the block `to`: never before the
    /// deployment's, and no more blocks below `to` than the time since then has room for. Both come from the answer of
    /// the source that is searched: one that makes up a height is asked for a few blocks of its own, and none is asked
    /// for less because of what another one says.
    fn first_block(&self, since: Since, to: Tip) -> u64 {
        let from = since.block.max(self.from_block);
        match self.deployment.network.least_block_secs() {
            Some(secs) if since.time > 0 => {
                let blocks = to.1.saturating_sub(since.time) / secs;
                from.max(to.0.saturating_sub(blocks))
            }
            _ => from,
        }
    }

    /// The logs of this contract with `topics` that the source at `source` shows up to its block `to`, asked for in
    /// windows of at most `log_window` blocks. Of a long search the part that is [`RECENT_WINDOWS`] below the tip is
    /// kept, also when the source fails or its limit is reached before the search is over: the next one goes on
    /// there, so each comes to its end.
    fn logs_from(
        &self,
        source: usize,
        topics: &[Option<[u8; 32]>],
        since: Since,
        to: Tip,
    ) -> Result<Vec<Log>> {
        let s = self.source(source)?;
        let first = self.first_block(since, to);
        let kept = || self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let search = (source, topics.to_vec());
        let before = kept().remove(&search);
        let mut old = before
            .filter(|k| k.from <= first && k.next <= to.0)
            .unwrap_or_else(|| {
                let from = first.saturating_sub(BELOW).max(self.from_block);
                let from = from.max(since.block);
                Kept {
                    since: Instant::now(),
                    from,
                    next: from,
                    logs: Vec::new(),
                }
            });
        let stays =
            to.0.saturating_sub(self.log_window.saturating_mul(RECENT_WINDOWS));
        let asked = |l: &Log| {
            let mut topics = topics.iter().enumerate();
            l.address == self.deployment.contract
                && topics.all(|(i, t)| t.is_none_or(|t| l.topics.get(i) == Some(&t)))
        };
        let mut recent = Vec::new();
        let mut start = old.next;
        let mut read = Ok(());
        while start <= to.0 {
            let end = start
                .saturating_add(self.log_window.saturating_sub(1))
                .min(to.0);
            let logs = s.logs(&LogFilter {
                address: self.deployment.contract,
                topics: topics.to_vec(),
                from_block: start,
                to_block: BlockTag::Number(end),
            });
            let logs = match logs {
                Ok(logs) => logs.into_iter().filter(asked),
                Err(e) => {
                    read = Err(e);
                    break;
                }
            };
            if end < stays {
                old.logs.extend(logs);
                old.next = end.saturating_add(1);
            } else {
                recent.extend(logs);
            }
            if old.logs.len().saturating_add(recent.len()) > MOST_LOGS {
                return Err(SwapError::Source {
                    source_name: s.name().to_string(),
                    detail: format!("more than {MOST_LOGS} logs of one swap"),
                });
            }
            start = match end.checked_add(1) {
                Some(s) => s,
                None => break,
            };
        }
        let out = read.map(|()| old.logs.iter().cloned().chain(recent).collect());
        if old.next > old.from && (out.is_err() || old.since.elapsed() < KEPT_FOR) {
            let mut kept = kept();
            if kept.len() >= KEPT_SEARCHES {
                kept.clear();
            }
            kept.insert(search, old);
        }
        out
    }

    /// The source at `source` ([`SenderView::source`]).
    fn source(&self, source: usize) -> Result<&Limited<dyn EthSource>> {
        let s = self.sources.get(source).map(|s| &**s);
        s.ok_or_else(|| SwapError::Config("no such operator".into()))
    }

    /// The pinned deployment.
    pub const fn deployment(&self) -> &Deployment {
        &self.deployment
    }

    /// The chain id.
    pub const fn chain_id(&self) -> u64 {
        self.deployment.network.chain_id()
    }

    /// Every answer of the sources that answer; fewer than `min_sources` answers fail.
    fn each<T>(&self, what: &str, f: impl Fn(&dyn EthSource) -> Result<T>) -> Result<Vec<T>> {
        self.each_at(what, |_, s| f(s))
    }

    /// The same; `f` gets the place of the source too.
    fn each_at<T>(
        &self,
        what: &str,
        f: impl Fn(usize, &dyn EthSource) -> Result<T>,
    ) -> Result<Vec<T>> {
        let mut out = Vec::with_capacity(self.sources.len());
        let mut errors = Vec::new();
        for (i, s) in self.sources.iter().enumerate() {
            match f(i, &**s) {
                Ok(v) => out.push(v),
                Err(e) => errors.push(format!("{}: {e}", s.name())),
            }
        }
        if out.len() < self.min_sources {
            return Err(SwapError::Disagree(format!(
                "{what}: {} of {} sources answered ({})",
                out.len(),
                self.min_sources,
                errors.join("; ")
            )));
        }
        Ok(out)
    }

    /// Check every source's chain id and the contract's code hash.
    pub fn verify(&self) -> Result<()> {
        let want = self.chain_id();
        for id in self.each("chain id", |s| s.chain_id())? {
            if id != want {
                return Err(SwapError::Network(format!(
                    "a source is on chain {id}, not {want}"
                )));
            }
        }
        let codes = self.each("contract code", |s| s.code(&self.deployment.contract))?;
        if codes
            .iter()
            .any(|c| keccak256(c) != self.deployment.code_hash)
        {
            return Err(SwapError::Disagree(
                "a source serves other code at the SwapLock address than the pinned code".into(),
            ));
        }
        Ok(())
    }

    fn latest_blocks(&self) -> Result<Vec<Block>> {
        self.each("tip", |s| {
            s.block(BlockTag::Latest)?.ok_or_else(|| SwapError::Source {
                source_name: s.name().to_string(),
                detail: "no latest block".into(),
            })
        })
    }

    /// The agreed tip: heights within 2 blocks and times within 30 minutes ([`agree_tips`]), on
    /// one chain (the block [`MAX_HEIGHT_SPREAD`] under the lowest tip the same on every source),
    /// and no tip older than that block.
    pub fn tip_view(&self) -> Result<TipView> {
        let latest = self.latest_blocks()?;
        let tips: Vec<ChainTip> = latest
            .iter()
            .map(|b| ChainTip {
                height: b.number,
                hash: b.hash,
                time: b.timestamp,
                mtp: b.timestamp,
            })
            .collect();
        let view = agree_tips(ChainId::Ethereum, &tips, self.min_sources)?;
        let anchor = self.canonical_block(view.height_min.saturating_sub(MAX_HEIGHT_SPREAD))?;
        if latest.iter().any(|b| b.timestamp < anchor.timestamp) {
            return Err(SwapError::Disagree(format!(
                "a source's tip is older than block {} of the agreed chain",
                anchor.number
            )));
        }
        Ok(view)
    }

    /// The height decisions read at, its hash the same on every source.
    pub fn decisive_height(&self) -> Result<u64> {
        let h = if self.deployment.network.uses_finalized() {
            self.each("finalized block", |s| {
                s.block(BlockTag::Finalized)?
                    .ok_or_else(|| SwapError::Source {
                        source_name: s.name().to_string(),
                        detail: "no finalized block".into(),
                    })
            })?
            .iter()
            .map(|b| b.number)
            .min()
            .unwrap_or(0)
        } else {
            let tip = self.tip_view()?.height_min;
            let k = u64::from(self.deployment.network.confirmations());
            tip.saturating_sub(k.saturating_sub(1))
        };
        self.canonical_hash(h)?;
        Ok(h)
    }

    /// Block `n`, with the same hash and timestamp on every answering source.
    fn canonical_block(&self, n: u64) -> Result<Block> {
        let blocks = self.each("block", |s| {
            s.block(BlockTag::Number(n))?
                .ok_or_else(|| SwapError::Source {
                    source_name: s.name().to_string(),
                    detail: format!("no block {n}"),
                })
        })?;
        match blocks.split_first() {
            Some((first, rest))
                if rest
                    .iter()
                    .all(|b| b.hash == first.hash && b.timestamp == first.timestamp) =>
            {
                Ok(*first)
            }
            _ => Err(SwapError::Disagree(format!("sources differ on block {n}"))),
        }
    }

    /// The hash of block `n`, the same on every answering source.
    fn canonical_hash(&self, n: u64) -> Result<[u8; 32]> {
        Ok(self.canonical_block(n)?.hash)
    }

    /// Whether `source` has `hash` at height `n`.
    fn canonical_on(source: &dyn EthSource, n: u64, hash: &[u8; 32]) -> bool {
        matches!(source.block(BlockTag::Number(n)), Ok(Some(b)) if b.hash == *hash)
    }

    /// Whether any answering source shows the taker acting on a swap: a `Locked` event of
    /// `hash_lock` locking `amount` (from block `from`), or a transaction of `address` waiting in
    /// its mempool (its pending nonce above its mined one). One source is enough; an error unless
    /// enough sources answer, so silence is never taken for "nothing there".
    pub fn taker_trace(
        &self,
        hash_lock: &[u8; 32],
        amount: u128,
        address: &Address,
        from: Since,
    ) -> Result<bool> {
        let topics = [Some(LOCKED_TOPIC), None, Some(*hash_lock)];
        let to = newest(&self.tip_view()?);
        let seen = self.each_at("trace", |i, s| {
            if s.nonce(address, true)? > s.nonce(address, false)? {
                return Ok(true);
            }
            Ok(self
                .logs_from(i, &topics, from, to)?
                .iter()
                .filter_map(parse_locked)
                .any(|e| e.params.hash_lock == *hash_lock && e.params.amount == amount))
        })?;
        Ok(seen.into_iter().any(|b| b))
    }

    /// The locks of `hash_lock` seen by enough sources (design §6), searched from the deployment.
    pub fn locks(&self, hash_lock: &[u8; 32]) -> Result<Vec<LockFact>> {
        self.locks_from(hash_lock, Since::block(self.from_block))
    }

    /// The locks of `hash_lock` seen by enough sources, searched `from` a swap's own start in bounded windows.
    pub fn locks_from(&self, hash_lock: &[u8; 32], from: Since) -> Result<Vec<LockFact>> {
        Ok(self.locks_and_others(hash_lock, from)?.0)
    }

    /// [`Self::locks_from`], and what fewer sources show: the source's name and the event.
    pub(crate) fn locks_and_others(&self, hash_lock: &[u8; 32], from: Since) -> Result<LocksSeen> {
        let topics = [Some(LOCKED_TOPIC), None, Some(*hash_lock)];
        let to = newest(&self.tip_view()?);
        let chain_id = self.chain_id();
        // Each source's canonical, well-formed events of this contract.
        let seen: Vec<(String, Vec<LockedEvent>)> = self.each_at("locks", |i, s| {
            let events = self
                .logs_from(i, &topics, from, to)?
                .iter()
                .filter_map(parse_locked)
                .filter(|e| e.params.hash_lock == *hash_lock && e.id_rebuilds(chain_id))
                .filter(|e| Self::canonical_on(s, e.block_number, &e.block_hash))
                .collect();
            Ok((s.name().to_string(), events))
        })?;
        let mut facts: Vec<LockedEvent> = Vec::new();
        let mut others = Vec::new();
        for (name, e) in seen
            .iter()
            .flat_map(|(n, all)| all.iter().map(move |e| (n, e)))
        {
            if facts.iter().any(|f| f.id == e.id) {
                continue;
            }
            let shows = |all: &[LockedEvent]| all.iter().any(|o| o.id == e.id);
            let mut same_id = seen
                .iter()
                .flat_map(|(_, all)| all)
                .filter(|o| o.id == e.id);
            if same_id.any(|o| o != e) {
                return Err(SwapError::Disagree(format!(
                    "sources differ on lock {}",
                    hex::encode(e.id)
                )));
            }
            if seen.iter().filter(|(_, all)| shows(all)).count() >= self.min_sources {
                facts.push(e.clone());
            } else {
                others.push((name.clone(), e.clone()));
            }
        }
        if facts.is_empty() {
            return Ok((Vec::new(), others));
        }
        let tip = self.tip_view()?.height_min;
        let decisive = self.decisive_height()?;
        let facts: Result<Vec<_>> = facts
            .into_iter()
            .map(|event| {
                let status = self.status(&event.id)?;
                Ok(LockFact {
                    confirmations: tip
                        .checked_sub(event.block_number)
                        .map_or(0, |d| d.saturating_add(1)),
                    decisive: event.block_number <= decisive,
                    status,
                    event,
                })
            })
            .collect();
        Ok((facts?, others))
    }

    /// Every lock of `hash_lock` that `ours` takes and that any source shows in its chain up to its own latest block
    /// (well formed, its id rebuilt from its fields), the largest first: of each source `most`, its largest. No
    /// agreement is asked for, and a source that fails shows nothing.
    pub(crate) fn locks_by_any(
        &self,
        hash_lock: &[u8; 32],
        from: Since,
        most: usize,
        ours: impl Fn(&LockParams) -> bool,
    ) -> Vec<LockParams> {
        let topics = [Some(LOCKED_TOPIC), None, Some(*hash_lock)];
        let chain_id = self.chain_id();
        let of_one = |(i, s): (usize, &Arc<Limited<dyn EthSource>>)| -> Option<Vec<LockParams>> {
            let to = s.block(BlockTag::Latest).ok().flatten()?;
            let logs = self.logs_from(i, &topics, from, (to.number, to.timestamp));
            let mut events: Vec<LockedEvent> = logs
                .ok()?
                .iter()
                .filter_map(parse_locked)
                .filter(|e| ours(&e.params) && e.id_rebuilds(chain_id))
                .collect();
            events.sort_by_key(|e| std::cmp::Reverse(e.params.amount));
            events.dedup_by_key(|e| e.id);
            let there = |e: &LockedEvent| Self::canonical_on(&**s, e.block_number, &e.block_hash);
            Some(
                events
                    .into_iter()
                    .filter(there)
                    .map(|e| e.params)
                    .take(most)
                    .collect(),
            )
        };
        let mut all: Vec<LockParams> = Vec::new();
        for p in self.sources.iter().enumerate().filter_map(of_one).flatten() {
            if !all.contains(&p) {
                all.push(p);
            }
        }
        all.sort_by_key(|p| std::cmp::Reverse(p.amount));
        all
    }

    /// Every lock as `want`, with any memo, that any source shows in its chain (well formed, its id rebuilt
    /// from its fields), those most sources show first, from block `from`. No more than `most` for each
    /// source, its oldest: one that makes them up takes no place of another's. An error if too few
    /// answered.
    pub(crate) fn locks_shown(
        &self,
        want: &LockParams,
        from: Since,
        most: usize,
    ) -> Result<Vec<LockParams>> {
        let topics = [Some(LOCKED_TOPIC), None, Some(want.hash_lock)];
        let to = newest(&self.tip_view()?);
        let chain_id = self.chain_id();
        let seen = self.each_at("locks", |i, s| {
            let mut locks: Vec<LockParams> = Vec::new();
            for l in self.logs_from(i, &topics, from, to)? {
                if locks.len() >= most {
                    break;
                }
                if let Some(e) = parse_locked(&l)
                    && e.params
                        == (LockParams {
                            memo_hash: e.params.memo_hash,
                            ..*want
                        })
                    && e.id_rebuilds(chain_id)
                    && !locks.contains(&e.params)
                    && Self::canonical_on(s, e.block_number, &e.block_hash)
                {
                    locks.push(e.params);
                }
            }
            Ok(locks)
        })?;
        let mut all: Vec<(usize, LockParams)> = Vec::new();
        for p in seen.iter().flatten() {
            match all.iter_mut().find(|(_, q)| q == p) {
                Some((n, _)) => *n = n.saturating_add(1),
                None => all.push((1, *p)),
            }
        }
        all.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        Ok(all.into_iter().map(|(_, p)| p).collect())
    }

    /// The status of lock `id` as each source that answers says it; too few answers are an error.
    pub(crate) fn statuses(&self, id: &[u8; 32]) -> Result<Vec<Status>> {
        self.each("status", |s| self.status_on(s, id, BlockTag::Latest))
    }

    /// The status of lock `id`, the same on every answering source.
    pub fn status(&self, id: &[u8; 32]) -> Result<Status> {
        self.status_at(id, BlockTag::Latest)
    }

    /// The status of lock `id` at the decisive height (finalized on main, `K − 1` blocks under the
    /// lowest tip elsewhere), the same on every answering source: what a reorganisation no longer
    /// takes back.
    pub fn decisive_status(&self, id: &[u8; 32]) -> Result<Status> {
        self.status_at(id, BlockTag::Number(self.decisive_height()?))
    }

    /// The status of lock `id` in block `tag`, as `source` answers it.
    fn status_on(&self, source: &dyn EthSource, id: &[u8; 32], tag: BlockTag) -> Result<Status> {
        let req = CallRequest {
            from: None,
            to: self.deployment.contract,
            value: 0,
            data: status_data(id),
        };
        match source.call(&req, tag)? {
            Ok(w) => Status::from_word(&w),
            Err(why) => Err(SwapError::Source {
                source_name: source.name().to_string(),
                detail: format!("status reverted: {why}"),
            }),
        }
    }

    /// The status of lock `id` in block `tag`, the same on every answering source.
    fn status_at(&self, id: &[u8; 32], tag: BlockTag) -> Result<Status> {
        let all = self.each("status", |s| self.status_on(s, id, tag))?;
        match all.split_first() {
            Some((first, rest)) if rest.iter().all(|s| s == first) => Ok(*first),
            _ => Err(SwapError::Disagree(format!(
                "sources differ on the status of lock {}",
                hex::encode(id)
            ))),
        }
    }

    /// The preimage of `hash_lock` revealed by a claim of lock `id`, from any source (it proves
    /// itself). `Ok(None)` only when every source answered and none shows it: a source that fails
    /// is an error, never "nothing found" (review E, H1), so a caller waiting for x tries again.
    pub fn preimage(
        &self,
        id: &[u8; 32],
        hash_lock: &[u8; 32],
        from: Since,
    ) -> Result<Option<[u8; 32]>> {
        let topics = [Some(CLAIMED_TOPIC), Some(*id)];
        let to = newest(&self.tip_view()?);
        let mut errors = Vec::new();
        for (i, s) in self.sources.iter().enumerate() {
            let logs = match self.logs_from(i, &topics, from, to) {
                Ok(l) => l,
                Err(e) => {
                    errors.push(format!("{}: {e}", s.name()));
                    continue;
                }
            };
            let x = logs
                .iter()
                .filter_map(parse_claimed)
                .filter(|(i, _)| i == id)
                .map(|(_, x)| x)
                .find(|x| sha256(x).to_bytes() == *hash_lock);
            if x.is_some() {
                return Ok(x);
            }
        }
        if errors.is_empty() {
            Ok(None)
        } else {
            Err(SwapError::Disagree(format!(
                "the claim's logs: {}",
                errors.join("; ")
            )))
        }
    }

    /// The preimage of `hash_lock` revealed by a claim of lock `id`, if any one source shows the
    /// claim's log up to its own latest block. x proves itself (`SHA256(x) = hash_lock`), so no
    /// agreement is asked for: neither on the tips nor on the lock's status, and a source that
    /// fails or shows nothing hides nothing the others show. `None` says only that no source
    /// showed it this time.
    pub fn preimage_seen(
        &self,
        id: &[u8; 32],
        hash_lock: &[u8; 32],
        from: Since,
    ) -> Option<[u8; 32]> {
        let topics = [Some(CLAIMED_TOPIC), Some(*id)];
        self.sources.iter().enumerate().find_map(|(i, s)| {
            let to = s.block(BlockTag::Latest).ok().flatten()?;
            self.logs_from(i, &topics, from, (to.number, to.timestamp))
                .ok()?
                .iter()
                .filter_map(parse_claimed)
                .filter(|(i, _)| i == id)
                .map(|(_, x)| x)
                .find(|x| sha256(x).to_bytes() == *hash_lock)
        })
    }

    /// The receipt of `hash` and its confirmations, once enough sources have it in a block that
    /// is still canonical for them.
    pub fn receipt(&self, hash: &[u8; 32]) -> Result<Option<(Receipt, u64)>> {
        let all = self.each("receipt", |s| {
            Ok(s.receipt(hash)?
                .filter(|r| Self::canonical_on(s, r.block_number, &r.block_hash)))
        })?;
        let found: Vec<&Receipt> = all.iter().flatten().collect();
        let Some(first) = found.first() else {
            return Ok(None);
        };
        if found.iter().any(|r| {
            r.block_hash != first.block_hash
                || r.block_number != first.block_number
                || r.success != first.success
        }) {
            return Err(SwapError::Disagree(format!(
                "sources differ on transaction {}",
                hex::encode(hash)
            )));
        }
        if found.len() < self.min_sources {
            return Ok(None);
        }
        let tip = self.tip_view()?.height_min;
        let conf = tip
            .checked_sub(first.block_number)
            .map_or(0, |d| d.saturating_add(1));
        Ok(Some(((*first).clone(), conf)))
    }

    /// Simulate on every source; the median gas estimate (one source cannot inflate it: review E,
    /// H2). Refused if any source says it reverts (a claim that would show x first, design §6).
    pub fn simulate(&self, req: &CallRequest) -> Result<u64> {
        let all = self.each("simulation", |s| s.estimate_gas(req))?;
        let mut gas = Vec::with_capacity(all.len());
        for r in all {
            match r {
                Ok(g) => gas.push(u128::from(g)),
                Err(why) => {
                    return Err(SwapError::Refused(format!("the call would revert: {why}")));
                }
            }
        }
        median(gas, self.min_sources)
            .and_then(|g| u64::try_from(g).ok())
            .ok_or_else(|| SwapError::Disagree("simulation: too few answers".into()))
    }

    /// A read-only call answered the same by every source (a token balance, an allowance).
    pub fn call_u128(&self, to: &Address, data: &[u8]) -> Result<u128> {
        let req = CallRequest {
            from: None,
            to: *to,
            value: 0,
            data: data.to_vec(),
        };
        let all = self.each("call", |s| match s.call(&req, BlockTag::Latest)? {
            Ok(w) => word_u128(w.get(..32).unwrap_or(&w)),
            Err(why) => Err(SwapError::Source {
                source_name: s.name().to_string(),
                detail: format!("call reverted: {why}"),
            }),
        })?;
        match all.split_first() {
            Some((first, rest)) if rest.iter().all(|v| v == first) => Ok(*first),
            _ => Err(SwapError::Disagree(
                "sources differ on a call's result".into(),
            )),
        }
    }

    /// Fees for a transaction now: twice the median base fee of the sources' latest blocks plus
    /// the median suggested tip (the tip between [`MIN_PRIORITY_FEE`] and [`MAX_PRIORITY_FEE`];
    /// [`MIN_PRIORITY_FEE`] when fewer than `min_sources` suggest one), never above
    /// [`MAX_FEE_PER_GAS`]. One lying source cannot raise them past an honest source's values.
    pub fn fees(&self) -> Result<Fees> {
        self.fees_by(median)
    }

    /// Fees for a claim, refund or withdrawal, which must be mined in time: as [`Self::fees`] but
    /// the upper median (with two sources, the higher value), so one source answering a base fee
    /// of 0 cannot price the transaction at the tip alone (review E, M1). Still within
    /// [`MAX_FEE_PER_GAS`] and [`MAX_PRIORITY_FEE`].
    pub fn urgent_fees(&self) -> Result<Fees> {
        self.fees_by(upper_median)
    }

    fn fees_by(&self, pick: fn(Vec<u128>, usize) -> Option<u128>) -> Result<Fees> {
        let bases: Vec<u128> = self.latest_blocks()?.iter().map(|b| b.base_fee).collect();
        let base = pick(bases, self.min_sources).unwrap_or(0);
        let tips: Vec<u128> = self
            .sources
            .iter()
            .filter_map(|s| s.priority_fee().ok())
            .collect();
        let priority = pick(tips, self.min_sources)
            .unwrap_or(MIN_PRIORITY_FEE)
            .clamp(MIN_PRIORITY_FEE, MAX_PRIORITY_FEE);
        let max_fee = base
            .saturating_mul(2)
            .saturating_add(priority)
            .min(MAX_FEE_PER_GAS);
        Ok(Fees {
            max_fee,
            priority: priority.min(max_fee),
        })
    }

    /// The next nonce of `address` (pending): the median of the sources' answers, so one source
    /// cannot push a transaction behind a nonce gap where it never mines.
    pub fn nonce(&self, address: &Address) -> Result<u64> {
        let all: Vec<u128> = self
            .each("nonce", |s| s.nonce(address, true))?
            .into_iter()
            .map(u128::from)
            .collect();
        median(all, self.min_sources)
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| SwapError::Disagree("nonce: too few answers".into()))
    }

    /// The nonce of `address` in the tip's state (transactions mined) that every answering
    /// source has reached: a transaction counts as replaced or dropped only when all of them
    /// show its nonce used (one source cannot make the engine give up on a pending lock).
    pub fn mined_nonce(&self, address: &Address) -> Result<u64> {
        Ok(self
            .each("nonce", |s| s.nonce(address, false))?
            .into_iter()
            .min()
            .unwrap_or(0))
    }

    /// The greatest mined nonce of `address` any source reports: a trace of use (restore, and
    /// the check that a new swap index is unused, count any source's sign of activity).
    pub fn any_mined_nonce(&self, address: &Address) -> Result<u64> {
        Ok(self
            .each("nonce", |s| s.nonce(address, false))?
            .into_iter()
            .max()
            .unwrap_or(0))
    }

    /// The ETH balance of `address`, the least any source reports.
    pub fn balance(&self, address: &Address) -> Result<u128> {
        let all = self.each("balance", |s| s.balance(address))?;
        Ok(all.into_iter().min().unwrap_or(0))
    }

    /// A maker's round starts: which operators are asked again after a silence
    /// ([`EthSource::new_round`]), in the order of [`Self::operators`].
    pub(crate) fn new_round(&self) -> Vec<bool> {
        self.sources.iter().map(|s| s.new_round()).collect()
    }

    /// Which operators are not asked for the rest of this round ([`EthSource::cut_off`]).
    pub(crate) fn cut_off(&self) -> Vec<bool> {
        self.sources.iter().map(|s| s.cut_off()).collect()
    }

    /// The operators ([`EthSource::operator`]), in the order of [`SenderView::source`].
    pub fn operators(&self) -> impl Iterator<Item = &str> {
        self.sources.iter().map(|s| s.operator())
    }

    /// What each operator says of lock `id` and the address that sends through it (`addresses`, in
    /// the order of [`Self::operators`]), for a claim whose x is public or a refund: no agreement is
    /// asked for, each answer serves only what is sent through the operator that gave it
    /// (`engine::claim`). With them, why the others are missing.
    pub fn sender_views(
        &self,
        addresses: &[Address],
        id: &[u8; 32],
    ) -> (Vec<SenderView>, Vec<String>) {
        let mut views = Vec::with_capacity(self.sources.len());
        let mut silent = Vec::new();
        for (source, (s, address)) in self.sources.iter().zip(addresses).enumerate() {
            let view = || -> Result<SenderView> {
                let tip = s
                    .block(BlockTag::Latest)?
                    .ok_or_else(|| SwapError::Source {
                        source_name: s.name().to_string(),
                        detail: "no latest block".into(),
                    })?;
                Ok(SenderView {
                    source,
                    operator: s.operator().to_string(),
                    address: *address,
                    height: tip.number,
                    time: tip.timestamp,
                    base_fee: tip.base_fee,
                    priority: s.priority_fee().unwrap_or(MIN_PRIORITY_FEE),
                    mined: s.nonce(address, false)?,
                    pending: s.nonce(address, true)?,
                    balance: s.balance(address)?,
                    status: self.status_on(&**s, id, BlockTag::Latest)?,
                })
            };
            match view() {
                Ok(v) => views.push(v),
                Err(e) => silent.push(format!("{}: {e}", s.operator())),
            }
        }
        (views, silent)
    }

    /// What the operator at `source` (its place in [`Self::operators`]) answers about the gas at its own
    /// `address` and about `from`, the address that is filled from.
    pub fn gas_view(&self, source: usize, address: &Address, from: &Address) -> Result<GasView> {
        let s = self.source(source)?;
        let tip = s
            .block(BlockTag::Latest)?
            .ok_or_else(|| SwapError::Source {
                source_name: s.name().to_string(),
                detail: "no latest block".into(),
            })?;
        Ok(GasView {
            operator: s.operator().to_string(),
            address: *address,
            balance: s.balance(address)?,
            inventory: s.balance(from)?,
            mined: s.nonce(from, false)?,
            pending: s.nonce(from, true)?,
            height: tip.number,
            base_fee: tip.base_fee,
            priority: s.priority_fee().unwrap_or(MIN_PRIORITY_FEE),
        })
    }

    /// Whether one operator ([`SenderView::source`]) has a receipt of `hash` that did not revert.
    pub fn succeeded_on(&self, source: usize, hash: &[u8; 32]) -> bool {
        self.sources
            .get(source)
            .is_some_and(|s| matches!(s.receipt(hash), Ok(Some(r)) if r.success))
    }

    /// The status of lock `id` in the latest block of one operator ([`SenderView::source`]).
    pub fn status_through(&self, source: usize, id: &[u8; 32]) -> Result<Status> {
        let s = self.source(source)?;
        self.status_on(s, id, BlockTag::Latest)
    }

    /// Send `raw` through one operator ([`SenderView::source`]).
    pub fn send_through(&self, source: usize, raw: &[u8]) -> Result<[u8; 32]> {
        self.source(source)?.send_raw(raw)
    }

    /// Send `raw` to every source; done if one takes it. The error says that `raw` never left
    /// ([`SwapError::NeverLeft`]) only if that is certain for each of them.
    pub fn broadcast(&self, raw: &[u8]) -> Result<[u8; 32]> {
        let mut errors = Vec::new();
        let mut ok = None;
        for s in &self.sources {
            match s.send_raw(raw) {
                Ok(h) => ok = Some(h),
                Err(e) => errors.push(e),
            }
        }
        ok.ok_or_else(|| {
            let whys: Vec<_> = errors.iter().map(ToString::to_string).collect();
            let why = format!("no source took the transaction: {}", whys.join("; "));
            let never_left = SwapError::of_all(errors).is_some_and(|e| e.has_never_left());
            if never_left {
                SwapError::Refused(why).never_left()
            } else {
                SwapError::Refused(why)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::indexing_slicing,
        clippy::many_single_char_names
    )]
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::allowance;
    use crate::clock::{Clock, ManualClock};
    use crate::eth::contract::{CLAIMED_TOPIC, LockParams, lock_id, memo_hash};
    use crate::eth::fake::{FakeSource, block, claimed_log, locked_log};
    use crate::eth::rpc::Receipt;
    use crate::eth::{Asset, EvmNetwork, keccak256};
    use ltr_crypto::hash::sha256;

    const T0: u64 = 1_800_000_000;
    const CODE: &[u8] = &[0x60, 0x80, 0x60, 0x40];
    const CONTRACT: [u8; 20] = [0xcc; 20];

    fn deployment() -> Deployment {
        Deployment {
            network: EvmNetwork::Anvil,
            contract: CONTRACT,
            code_hash: keccak256(CODE),
            tokens: vec![(Asset::Usdc, [0xdd; 20])],
        }
    }

    fn two(h1: u64, h2: u64) -> (Arc<FakeSource>, Arc<FakeSource>, EthQuorum) {
        let a = Arc::new(FakeSource::new("a", 31_337, CODE, h1, T0));
        let b = Arc::new(FakeSource::new("b", 31_337, CODE, h2, T0));
        let q = EthQuorum::new(
            vec![
                a.clone() as Arc<dyn EthSource>,
                b.clone() as Arc<dyn EthSource>,
            ],
            deployment(),
        )
        .unwrap();
        (a, b, q)
    }

    fn params(x: &[u8; 32]) -> LockParams {
        LockParams {
            token: [0; 20],
            amount: 1_000,
            recipient: [0x11; 20],
            refund_to: [0x22; 20],
            hash_lock: sha256(x).to_bytes(),
            timelock: T0 + 7_200,
            memo_hash: memo_hash(&[]),
        }
    }

    fn add_lock(s: &FakeSource, p: &LockParams, at: u64) -> [u8; 32] {
        let id = lock_id(31_337, &CONTRACT, p);
        s.with(|st| {
            let blk = st.blocks[&at];
            st.logs.push(locked_log(CONTRACT, id, p, &[], &blk));
            st.status.insert(id, Status::Locked);
        });
        id
    }

    #[test]
    fn one_source_is_not_a_quorum() {
        let a = Arc::new(FakeSource::new("a", 31_337, CODE, 10, T0));
        assert!(EthQuorum::new(vec![a.clone() as Arc<dyn EthSource>], deployment()).is_err());
        let own = EthQuorum::own_node(a, deployment());
        assert!(own.tip_view().is_ok(), "a maker's own node alone");
    }

    #[test]
    fn tips_agree_within_two_blocks_and_30_min() {
        let (_, _, q) = two(100, 102);
        let v = q.tip_view().unwrap();
        assert_eq!(v.chain, ChainId::Ethereum);
        assert_eq!((v.height_min, v.height_max), (100, 102));
        assert_eq!(
            (v.mtp_min, v.mtp_max),
            (T0 + 1_200, T0 + 1_224),
            "timestamps"
        );
        let (_, _, q) = two(100, 103);
        assert!(matches!(q.tip_view(), Err(SwapError::Disagree(_))));
    }

    #[test]
    fn chain_id_and_code_hash_are_pinned() {
        let (a, _, q) = two(10, 10);
        q.verify().unwrap();
        a.with(|s| s.chain_id = 1);
        assert!(q.verify().is_err(), "another chain");
        a.with(|s| {
            s.chain_id = 31_337;
            s.code = vec![0xfe];
        });
        assert!(
            matches!(q.verify(), Err(SwapError::Disagree(_))),
            "a source serving other code"
        );
    }

    #[test]
    fn decisive_block_hash_must_agree() {
        let (a, _, q) = two(20, 20);
        // Anvil: K = 2, so the decisive height is the tip minus one.
        assert_eq!(q.decisive_height().unwrap(), 19);
        a.with(|s| {
            s.blocks.insert(19, block(19, 0xbb, T0));
        });
        assert!(matches!(q.decisive_height(), Err(SwapError::Disagree(_))));
    }

    #[test]
    fn decisive_height_on_main_is_finalized() {
        let a = Arc::new(FakeSource::new("a", 1, CODE, 100, T0));
        let b = Arc::new(FakeSource::new("b", 1, CODE, 100, T0));
        a.with(|s| s.finalized = Some(40));
        b.with(|s| s.finalized = Some(36));
        let mut d = deployment();
        d.network = EvmNetwork::Mainnet;
        let q = EthQuorum::new(vec![a as Arc<dyn EthSource>, b as Arc<dyn EthSource>], d).unwrap();
        assert_eq!(
            q.decisive_height().unwrap(),
            36,
            "the lesser finalized block"
        );
    }

    #[test]
    fn lock_fact_needs_two_sources() {
        let (a, b, q) = two(30, 30);
        let x = [5u8; 32];
        let p = params(&x);
        add_lock(&a, &p, 25);
        assert!(
            q.locks(&p.hash_lock).unwrap().is_empty(),
            "one source shows it"
        );
        let id = add_lock(&b, &p, 25);
        let facts = q.locks(&p.hash_lock).unwrap();
        assert_eq!(facts.len(), 1);
        let f = &facts[0];
        assert_eq!(f.event.id, id);
        assert_eq!(f.event.params, p);
        assert_eq!(f.confirmations, 6, "blocks 25..=30");
        assert!(f.decisive, "under the decisive height");
        assert_eq!(f.status, Status::Locked);
    }

    #[test]
    fn fresh_lock_is_not_decisive() {
        let (a, b, q) = two(30, 30);
        let p = params(&[5; 32]);
        add_lock(&a, &p, 30);
        add_lock(&b, &p, 30);
        let f = &q.locks(&p.hash_lock).unwrap()[0];
        assert_eq!(f.confirmations, 1);
        assert!(!f.decisive);
    }

    #[test]
    fn lock_fact_fields_must_be_identical() {
        let (a, b, q) = two(30, 30);
        let p = params(&[5; 32]);
        add_lock(&a, &p, 25);
        add_lock(&b, &p, 25);
        // The second source puts the same lock in another block: a fork between operators.
        b.with(|s| {
            s.blocks.insert(25, block(25, 0xbb, T0));
            s.logs[0].block_hash = s.blocks[&25].hash;
        });
        assert!(matches!(q.locks(&p.hash_lock), Err(SwapError::Disagree(_))));
    }

    #[test]
    fn lock_in_a_reorged_block_is_not_seen() {
        let (a, b, q) = two(30, 30);
        let p = params(&[5; 32]);
        add_lock(&a, &p, 25);
        add_lock(&b, &p, 25);
        // Both sources reorganised block 25 away, but serve the stale log (a cache).
        for s in [&a, &b] {
            s.with(|st| {
                st.blocks.insert(25, block(25, 0xbb, T0));
            });
        }
        assert_eq!(q.locks(&p.hash_lock).unwrap().len(), 0);
    }

    #[test]
    fn events_of_other_contracts_or_bad_ids_are_ignored() {
        let (a, b, q) = two(30, 30);
        let p = params(&[5; 32]);
        for s in [&a, &b] {
            s.with(|st| {
                let blk = st.blocks[&25];
                // A wrong id for these fields.
                st.logs.push(locked_log(CONTRACT, [9; 32], &p, &[], &blk));
            });
        }
        assert_eq!(q.locks(&p.hash_lock).unwrap().len(), 0);
    }

    #[test]
    fn statuses_must_agree() {
        let (a, b, q) = two(30, 30);
        let p = params(&[5; 32]);
        let id = add_lock(&a, &p, 25);
        add_lock(&b, &p, 25);
        assert_eq!(q.status(&id).unwrap(), Status::Locked);
        b.with(|s| {
            s.status.insert(id, Status::Claimed);
        });
        assert!(matches!(q.status(&id), Err(SwapError::Disagree(_))));
    }

    #[test]
    fn reorged_receipt_is_unknown() {
        let (a, b, q) = two(60, 60);
        let r = Receipt {
            tx_hash: [3; 32],
            success: true,
            block_number: 50,
            block_hash: a.with(|s| s.blocks[&50].hash),
            gas_used: 21_000,
            logs: Vec::new(),
        };
        for s in [&a, &b] {
            s.with(|st| {
                st.receipts.insert([3; 32], r.clone());
            });
        }
        let (got, conf) = q.receipt(&[3; 32]).unwrap().unwrap();
        assert_eq!((got.block_number, conf), (50, 11));
        for s in [&a, &b] {
            s.with(|st| {
                st.blocks.insert(50, block(50, 0xbb, T0));
            });
        }
        assert_eq!(
            q.receipt(&[3; 32]).unwrap(),
            None,
            "its block is no longer canonical"
        );
    }

    /// Counts the requests for logs, and shows `top` as its newest block.
    struct Asked {
        inner: Arc<FakeSource>,
        top: Block,
        logs: AtomicUsize,
    }

    impl EthSource for Asked {
        fn name(&self) -> &str {
            self.inner.name()
        }
        fn chain_id(&self) -> Result<u64> {
            self.inner.chain_id()
        }
        fn block(&self, t: BlockTag) -> Result<Option<Block>> {
            match t {
                BlockTag::Latest => Ok(Some(self.top)),
                t => self.inner.block(t),
            }
        }
        fn code(&self, a: &Address) -> Result<Vec<u8>> {
            self.inner.code(a)
        }
        fn logs(&self, f: &LogFilter) -> Result<Vec<Log>> {
            self.logs.fetch_add(1, Ordering::SeqCst);
            self.inner.logs(f)
        }
        fn call(
            &self,
            r: &CallRequest,
            t: BlockTag,
        ) -> Result<std::result::Result<Vec<u8>, String>> {
            self.inner.call(r, t)
        }
        fn estimate_gas(&self, r: &CallRequest) -> Result<std::result::Result<u64, String>> {
            self.inner.estimate_gas(r)
        }
        fn nonce(&self, a: &Address, p: bool) -> Result<u64> {
            self.inner.nonce(a, p)
        }
        fn balance(&self, a: &Address) -> Result<u128> {
            self.inner.balance(a)
        }
        fn receipt(&self, h: &[u8; 32]) -> Result<Option<Receipt>> {
            self.inner.receipt(h)
        }
        fn send_raw(&self, raw: &[u8]) -> Result<[u8; 32]> {
            self.inner.send_raw(raw)
        }
        fn priority_fee(&self) -> Result<u128> {
            self.inner.priority_fee()
        }
    }

    /// Two operators whose newest block is `top`; the first shows the claim of lock 4 with `x` in block `at`.
    fn far(network: EvmNetwork, top: Block, at: u64, x: [u8; 32]) -> ([Arc<Asked>; 2], EthQuorum) {
        let ops = ["a", "b"].map(|name| {
            let inner = Arc::new(FakeSource::new(name, network.chain_id(), CODE, 1, T0));
            inner.with(|s| s.most = Some(2_000));
            let shown = Block { number: at, ..top };
            if name == "a" {
                inner.with(|s| s.logs.push(claimed_log(CONTRACT, [4; 32], x, &shown)));
            }
            Arc::new(Asked {
                inner,
                top,
                logs: AtomicUsize::new(0),
            })
        });
        let sources = ops.clone().map(|s| s as Arc<dyn EthSource>).to_vec();
        let of = Deployment {
            network,
            ..deployment()
        };
        (ops, EthQuorum::new(sources, of).unwrap())
    }

    /// A search goes back as many blocks as there can be since the swap began, counted from the newest block of the
    /// operator that is asked: a height that is made up costs no more than a real one, and nothing that can be there
    /// is left out.
    #[test]
    fn a_search_goes_back_no_further_than_the_swap() {
        let x = [5u8; 32];
        let h = sha256(&x).to_bytes();
        // The swap began two hours ago: 600 blocks today, 1,200 if they come twice as fast.
        let since = |top: &Block| Since {
            block: 0,
            time: top.timestamp - 7_200,
        };
        for height in [900, 21_000_000, 1 << 50, u64::MAX] {
            for back in [0, 599, 1_200] {
                let top = Block {
                    number: height,
                    ..block(1, 0xaa, T0)
                };
                let at = height.saturating_sub(back);
                let (ops, q) = far(EvmNetwork::Sepolia, top, at, x);
                assert_eq!(q.preimage_seen(&[4; 32], &h, since(&top)), Some(x));
                let asked = ops[0].logs.load(Ordering::SeqCst);
                assert!(asked <= 4, "{height}: {asked} requests");
            }
        }
    }

    /// A search that is longer than what an operator is asked for in a step goes on in the next one, and once it was
    /// at its end only the newest blocks are asked for again. (Of a local chain no block time is known.)
    #[test]
    fn a_long_search_ends_after_some_steps() {
        let x = [5u8; 32];
        let h = sha256(&x).to_bytes();
        let top = Block {
            number: 900_000,
            ..block(1, 0xaa, T0)
        };
        for at in [3, 500_000, 899_999] {
            let (ops, q) = far(EvmNetwork::Anvil, top, at, x);
            let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(T0));
            let search =
                || allowance::step(&clock, || q.preimage_seen(&[4; 32], &h, Since::block(0)));
            let steps = (1..9).find(|_| search() == Some(x));
            assert_eq!(steps, Some(3), "{at}");
            let asked = || ops[0].logs.load(Ordering::SeqCst);
            assert!(asked() <= 901, "{}", asked());
            // Everything found stays found, and costs a few requests.
            let before = asked();
            assert_eq!(search(), Some(x));
            assert!(asked() - before <= 10, "{}", asked() - before);
        }
    }

    /// An operator that lists more events than one swap can have is read as one that is down, however few requests they
    /// took: they are not all kept.
    #[test]
    fn more_events_than_one_swap_can_have_are_not_read() {
        let x = [5u8; 32];
        let h = sha256(&x).to_bytes();
        for (listed, seen) in [(MOST_LOGS - 1, Some(x)), (MOST_LOGS, None)] {
            let (a, _, q) = two(30, 30);
            a.with(|s| {
                let at = s.blocks[&29];
                let other = claimed_log(CONTRACT, [4; 32], [6; 32], &at);
                s.logs = vec![other; listed];
                s.logs.push(claimed_log(CONTRACT, [4; 32], x, &at));
            });
            assert_eq!(q.preimage_seen(&[4; 32], &h, Since::block(0)), seen);
        }
    }

    #[test]
    fn preimage_one_source_enough_if_sha256_matches() {
        let (a, _, q) = two(30, 30);
        let x = [5u8; 32];
        let h = sha256(&x).to_bytes();
        a.with(|s| {
            s.logs.push(Log {
                address: CONTRACT,
                topics: vec![CLAIMED_TOPIC, [4; 32]],
                data: [6u8; 32].to_vec(),
                block_number: 29,
                block_hash: s.blocks[&29].hash,
                tx_hash: [0; 32],
                log_index: 0,
            });
        });
        assert_eq!(
            q.preimage(&[4; 32], &h, Since::block(0)).unwrap(),
            None,
            "not the preimage of H"
        );
        a.with(|s| s.logs[0].data = x.to_vec());
        assert_eq!(q.preimage(&[4; 32], &h, Since::block(0)).unwrap(), Some(x));
    }

    #[test]
    fn simulate_refuses_if_any_source_reverts() {
        let (a, _, q) = two(30, 30);
        let req = CallRequest {
            from: Some([0x11; 20]),
            to: CONTRACT,
            value: 0,
            data: vec![1, 2, 3, 4],
        };
        assert_eq!(q.simulate(&req).unwrap(), 60_000);
        a.with(|s| s.reverts = true);
        assert!(matches!(q.simulate(&req), Err(SwapError::Refused(_))));
    }

    fn set_base_fee(s: &FakeSource, at: u64, fee: u128) {
        s.with(|st| {
            let mut top = st.blocks[&at];
            top.base_fee = fee;
            st.blocks.insert(at, top);
        });
    }

    #[test]
    fn one_lying_source_cannot_set_the_fees() {
        const GWEI: u128 = 1_000_000_000;
        // One of two sources claims a base fee of 5,000 gwei and a tip of 900 gwei: the fees stay
        // the honest one's (the lower middle of two).
        let (a, _, q) = two(30, 30);
        set_base_fee(&a, 30, 5_000 * GWEI);
        a.with(|s| s.priority = 900 * GWEI);
        let f = q.fees().unwrap();
        assert_eq!(f.priority, GWEI);
        assert_eq!(f.max_fee, 2 * GWEI + GWEI);
        // Of three, the median.
        let c = Arc::new(FakeSource::new("c", 31_337, CODE, 30, T0));
        let (a, b) = (
            Arc::new(FakeSource::new("a", 31_337, CODE, 30, T0)),
            Arc::new(FakeSource::new("b", 31_337, CODE, 30, T0)),
        );
        set_base_fee(&a, 30, 3 * GWEI);
        set_base_fee(&b, 30, 7 * GWEI);
        set_base_fee(&c, 30, 10_000 * GWEI);
        b.with(|s| s.priority = 2 * GWEI);
        c.with(|s| s.priority = 500 * GWEI);
        let q3 = EthQuorum::new(
            vec![
                a as Arc<dyn EthSource>,
                b as Arc<dyn EthSource>,
                c.clone() as Arc<dyn EthSource>,
            ],
            deployment(),
        )
        .unwrap();
        let f = q3.fees().unwrap();
        assert_eq!(f.priority, 2 * GWEI);
        assert_eq!(f.max_fee, 2 * 7 * GWEI + 2 * GWEI);
        // Every source agrees on absurd fees: the ceilings hold.
        let (a, b, q) = two(30, 30);
        for s in [&a, &b] {
            set_base_fee(s, 30, 100_000 * GWEI);
            s.with(|st| st.priority = 10_000 * GWEI);
        }
        let f = q.fees().unwrap();
        assert_eq!(f.max_fee, MAX_FEE_PER_GAS);
        assert_eq!(f.priority, MAX_PRIORITY_FEE);
    }

    #[test]
    fn balances_take_the_lesser_and_one_source_moves_no_nonce() {
        let (a, b, q) = two(30, 30);
        a.with(|s| {
            s.balance = 5;
            s.nonce = 3;
        });
        b.with(|s| {
            s.balance = 9;
            s.nonce = 400;
        });
        assert_eq!(q.balance(&[1; 20]).unwrap(), 5);
        assert_eq!(q.nonce(&[1; 20]).unwrap(), 3, "the median, not the liar's");
        assert_eq!(
            q.mined_nonce(&[1; 20]).unwrap(),
            3,
            "used only when all show it"
        );
        assert_eq!(
            q.any_mined_nonce(&[1; 20]).unwrap(),
            400,
            "any trace counts"
        );
    }

    #[test]
    fn a_source_on_another_chain_or_with_an_old_tip_is_caught() {
        // Same heights and times, but b's blocks are another chain's.
        let (_, b, q) = two(30, 30);
        b.with(|s| {
            for n in 0..=30 {
                s.blocks.insert(n, block(n, 0xbb, T0));
            }
        });
        assert!(matches!(q.tip_view(), Err(SwapError::Disagree(_))));
        // A tip whose timestamp is older than the agreed block under it.
        let (_, b, q) = two(30, 30);
        b.with(|s| {
            let mut top = s.blocks[&30];
            top.timestamp = T0 + 12 * 20;
            s.blocks.insert(30, top);
        });
        assert!(matches!(q.tip_view(), Err(SwapError::Disagree(_))));
        let (_, _, q) = two(30, 31);
        assert!(q.tip_view().is_ok());
    }

    #[test]
    fn broadcast_reaches_every_source() {
        let (a, b, q) = two(30, 30);
        b.with(|s| s.down = true);
        let h = q.broadcast(&[2, 0xc0]).unwrap();
        assert_eq!(h, keccak256(&[2, 0xc0]));
        assert_eq!(a.with(|s| s.sent.len()), 1);
        a.with(|s| s.down = true);
        assert!(q.broadcast(&[2, 0xc0]).is_err(), "no source took it");
    }

    #[test]
    fn logs_are_read_in_windows_from_the_given_block() {
        // Both operators refuse ranges of 60 blocks or more; the tip is at 200.
        let (a, b, q) = two(200, 200);
        let q = q.with_log_window(50);
        let p = params(&[5; 32]);
        add_lock(&a, &p, 180);
        add_lock(&b, &p, 180);
        for s in [&a, &b] {
            s.with(|st| st.max_log_range = Some(60));
        }
        assert_eq!(
            q.locks_from(&p.hash_lock, Since::block(0)).unwrap().len(),
            1
        );
        assert_eq!(q.locks(&p.hash_lock).unwrap().len(), 1);
        // Not before the block a search starts from.
        assert_eq!(
            q.locks_from(&p.hash_lock, Since::block(190)).unwrap().len(),
            0
        );
    }
}
