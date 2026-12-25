//! Reading Bitcoin through a quorum of independent sources (design §6).
//!
//! A decisive fact must be seen by at least two operators with identical outpoint, amount and
//! script, each with a Merkle proof against a header whose proof of work meets its `bits` within
//! the network's limit; tips may differ by at most 2 blocks or 30 minutes. The user's own
//! `bitcoind` alone is enough (it validates everything itself).
//!
//! A confirmed lock may also rest on one operator's proof, when at least two operators show the
//! proof's block, and each block counted above it, as their chain ([`BtcQuorum::lock_facts`]):
//! an operator that serves bad data, or hides the lock, does not stop the read.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::btc::fees::FeeRate;
use crate::btc::proof::{
    header_hash, header_merkle_root, header_prev, header_time, header_work_ok, verify_merkle,
};
use crate::btc::source::{BitcoinSource, ScriptUtxo};
use crate::btc::tx::{OutPoint, Tx};
use crate::chain::{ChainId, ChainTip, MAX_HEIGHT_SPREAD, TipView, agree_tips, median_time_past};
use crate::error::{Result, SwapError};
use crate::net::{BtcNetwork, SwapNetworks};

/// The highest fee rate an estimate is ever taken at (500 sat/vB): no source, nor all of them
/// together, can make the wallet pay more per byte.
pub const MAX_FEE_RATE: FeeRate = FeeRate(500_000);

/// The headers a median time past is the median of (Bitcoin's `nMedianTimeSpan`).
const MTP_HEADERS: u64 = 11;
/// How long the transactions one source lists for one script may take to read, besides the request
/// under way. A source that needs longer is read as one that is down.
pub(crate) const LIST_TIME: Duration = Duration::from_secs(30);
/// The transactions [`BtcQuorum::trace`] looks at per source, the oldest first: in an honest list
/// the oldest one pays the script, and proves it.
const TRACE_IDS: usize = 8;
/// The id of no transaction.
pub(crate) const NO_TX: [u8; 32] = [0xFF; 32];
/// The transactions that have nothing to do with the address listed a restore reads of one source in
/// all, and the time it spends on them: an honest source lists none.
const RESTORE_STRAY_IDS: usize = 200;
const RESTORE_STRAY_TIME: Duration = Duration::from_secs(600);
/// Headers kept from earlier reads; more start the store anew.
const KEPT_HEADERS: usize = 512;

/// A lock seen by enough sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockFact {
    /// The output.
    pub outpoint: OutPoint,
    /// Its value.
    pub value: u64,
    /// Confirmations, the least any agreeing source gives (0: in the mempool).
    pub confirmations: u64,
}

/// What the sources list for one script ([`BtcQuorum::script_history`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptHistory {
    /// Each answering source (its place among the sources) and the transactions it lists.
    lists: Vec<(usize, Vec<[u8; 32]>)>,
}

/// What a restore has read so far of transactions that are not the wallet's, by source
/// ([`BtcQuorum::history_txs`]).
#[derive(Clone, Debug, Default)]
pub struct RestoreReads {
    /// How many, and how long they took.
    stray: BTreeMap<usize, (usize, Duration)>,
    /// The sources with something listed that was not read.
    unread: BTreeSet<usize>,
}

impl RestoreReads {
    fn done_with(&self, source: usize) -> bool {
        self.stray
            .get(&source)
            .is_some_and(|(n, t)| *n >= RESTORE_STRAY_IDS || *t >= RESTORE_STRAY_TIME)
    }
}

/// Whether a script was ever used, by what its history proves ([`BtcQuorum::trace`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trace {
    /// Nothing listed counts.
    None,
    /// A source lists a transaction that it cannot give or prove, while it answers other requests:
    /// made up, or a failure of the moment.
    Unserved,
    /// A payment to it proves its block, but fewer than the needed sources have that block.
    Disputed,
    /// Enough sources list the same transaction, or a payment to it is in a block they share.
    Agreed,
}

/// Whether `source` answers questions about transactions at all, asked for one that does not exist: a
/// server that is down, overloaded or turns this wallet away fails here too.
fn serves_transactions(source: &dyn BitcoinSource) -> bool {
    matches!(source.tx(&NO_TX), Ok(None))
        && source.tx_status(&NO_TX).is_ok()
        && source.merkle_proof(&NO_TX).is_ok()
}

/// The answer for a source that did not finish in [`LIST_TIME`].
fn too_long(source: &dyn BitcoinSource) -> SwapError {
    SwapError::Source {
        source_name: source.name().to_string(),
        detail: "its list of an address's transactions takes too long to read".into(),
    }
}

/// Several sources read as one.
pub struct BtcQuorum {
    sources: Vec<Arc<dyn BitcoinSource>>,
    network: BtcNetwork,
    /// Whose proof-of-work limit headers are checked against: the network's, except in tests
    /// that run main's timings on the in-memory chain (its headers carry regtest work).
    pow_network: BtcNetwork,
    min_sources: usize,
    fallback_fee: FeeRate,
    /// Headers read before, by hash ([`BtcQuorum::header`]).
    headers: Mutex<HashMap<[u8; 32], [u8; 80]>>,
    /// [`LIST_TIME`], except in tests.
    list_time: Duration,
}

/// One source's sighting of a lock.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Sighting {
    outpoint: OutPoint,
    value: u64,
    /// By the source's own tip (0: in its mempool).
    confirmations: u64,
    /// Those its proof gives without its word: the lock's block and the ones above it, up to K,
    /// that at least `min_sources` sources have at the same heights.
    proven: u64,
}

impl BtcQuorum {
    /// At least two independent sources.
    pub fn new(sources: Vec<Arc<dyn BitcoinSource>>, network: BtcNetwork) -> Result<Self> {
        if sources.len() < 2 {
            return Err(SwapError::Config(
                "Bitcoin needs at least two independent sources, or the user's own bitcoind".into(),
            ));
        }
        Ok(Self {
            sources,
            network,
            pow_network: network,
            min_sources: 2,
            fallback_fee: FeeRate(2_000),
            headers: Mutex::default(),
            list_time: LIST_TIME,
        })
    }

    /// The user's own node, alone.
    pub fn own_node(source: Arc<dyn BitcoinSource>, network: BtcNetwork) -> Self {
        Self {
            sources: vec![source],
            network,
            pow_network: network,
            min_sources: 1,
            fallback_fee: FeeRate(2_000),
            headers: Mutex::default(),
            list_time: LIST_TIME,
        }
    }

    /// Headers checked against regtest's proof-of-work limit: main's timings on the in-memory
    /// chain, whose headers carry regtest work.
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn with_sim_work(mut self) -> Self {
        self.pow_network = BtcNetwork::Regtest;
        self
    }

    /// The fee rate used when no source gives an estimate (regtest gives none).
    #[must_use]
    pub const fn with_fallback_fee(mut self, rate: FeeRate) -> Self {
        self.fallback_fee = rate;
        self
    }

    /// Another [`LIST_TIME`].
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn with_history_time(mut self, time: Duration) -> Self {
        self.list_time = time;
        self
    }

    /// The network.
    pub const fn network(&self) -> BtcNetwork {
        self.network
    }

    /// The agreed tip. Times come from the headers, not from what a server says of them: each
    /// source's tip must be the end of 11 linked headers with work above the floor, whose own
    /// timestamps give its time and its median time past, and the block two under the lowest tip
    /// ([`MAX_HEIGHT_SPREAD`]: servers may differ on the last ones) must be the same for all. So
    /// a source can move its median only by the few blocks above that one, each at the cost of
    /// its work. A source without such headers is left out; the rest decide if at least
    /// `min_sources` are left. The user's own node validates its chain itself.
    pub fn tip_view(&self) -> Result<TipView> {
        if self.min_sources < 2 {
            let tips: Vec<_> = self.sources.iter().filter_map(|s| s.tip().ok()).collect();
            return agree_tips(ChainId::Bitcoin, &tips, self.min_sources);
        }
        let mut seen: Vec<(ChainTip, Vec<[u8; 32]>)> = Vec::new();
        let mut caught = None;
        for s in &self.sources {
            match self.tip_from_headers(s.as_ref()) {
                Ok(t) => seen.push(t),
                Err(e @ SwapError::Disagree(_)) => caught = Some(e),
                Err(_) => {}
            }
        }
        if seen.len() < self.min_sources
            && let Some(e) = caught
        {
            return Err(e);
        }
        let tips: Vec<ChainTip> = seen.iter().map(|(t, _)| *t).collect();
        let view = agree_tips(ChainId::Bitcoin, &tips, self.min_sources)?;
        let shared = view.height_min.saturating_sub(MAX_HEIGHT_SPREAD);
        let mut blocks = seen.iter().map(|(t, hashes)| {
            usize::try_from(t.height.saturating_sub(shared))
                .ok()
                .and_then(|below| hashes.get(below))
        });
        let first = blocks.next().flatten();
        if first.is_none() || blocks.any(|b| b != first) {
            return Err(SwapError::Disagree(format!(
                "Bitcoin: the sources show different blocks at height {shared}"
            )));
        }
        Ok(view)
    }

    /// One source's tip with the time and median time past its last 11 headers give (fewer at the
    /// chain's start), and the hashes of those blocks from the tip down.
    fn tip_from_headers(&self, source: &dyn BitcoinSource) -> Result<(ChainTip, Vec<[u8; 32]>)> {
        let said = source.tip()?;
        let mut hash = said.hash;
        let mut hashes = Vec::new();
        let mut times = Vec::new();
        for _ in 0..said.height.saturating_add(1).min(MTP_HEADERS) {
            let header = self.header(source, &hash)?;
            if !header_work_ok(&header, self.pow_network) {
                return Err(SwapError::Disagree(format!(
                    "{} gave a tip on a header with too little work",
                    source.name()
                )));
            }
            hashes.push(hash);
            times.push(u64::from(header_time(&header)));
            hash = header_prev(&header);
        }
        let (Some(time), Some(mtp)) = (times.first().copied(), median_time_past(&times)) else {
            return Err(SwapError::Range("no header".into()));
        };
        Ok((ChainTip { time, mtp, ..said }, hashes))
    }

    /// The header of block `hash`, checked against that hash. One read before is not asked again:
    /// the hash names its bytes, whichever source gave them.
    fn header(&self, source: &dyn BitcoinSource, hash: &[u8; 32]) -> Result<[u8; 80]> {
        if let Some(h) = self.headers.lock().ok().and_then(|m| m.get(hash).copied()) {
            return Ok(h);
        }
        let header = source.header(hash)?;
        if header_hash(&header) != *hash {
            return Err(SwapError::Disagree(format!(
                "{} served another header",
                source.name()
            )));
        }
        if let Ok(mut kept) = self.headers.lock() {
            if kept.len() >= KEPT_HEADERS {
                kept.clear();
            }
            kept.insert(*hash, header);
        }
        Ok(header)
    }

    /// What one source shows of outputs paying exactly `amount` (any amount: `None`) to
    /// `script_pubkey`, each confirmed one checked by Merkle proof and header proof of work.
    fn sightings(
        &self,
        source: &dyn BitcoinSource,
        script_pubkey: &[u8],
        amount: Option<u64>,
    ) -> Result<Vec<Sighting>> {
        let tip = source.tip()?.height;
        let mut out = Vec::new();
        let history = source.script_history(script_pubkey)?;
        let started = Instant::now();
        for txid in history {
            if started.elapsed() > self.list_time {
                return Err(too_long(source));
            }
            let Some(tx) = source.tx(&txid)? else {
                continue;
            };
            if tx.txid() != txid {
                return Err(SwapError::Disagree(format!(
                    "{} served another transaction",
                    source.name()
                )));
            }
            for (vout, o) in tx.outputs.iter().enumerate() {
                if o.script_pubkey != script_pubkey || amount.is_some_and(|a| a != o.value) {
                    continue;
                }
                let outpoint = OutPoint {
                    txid,
                    vout: u32::try_from(vout).map_err(|_| SwapError::overflow("vout"))?,
                };
                let (confirmations, proven) = self.proven_confirmations(source, &txid, tip)?;
                out.push(Sighting {
                    outpoint,
                    value: o.value,
                    confirmations,
                    proven,
                });
            }
        }
        Ok(out)
    }

    /// The block (height, hash) one source has `txid` in, by a Merkle proof to a header with work
    /// above the floor; `None` if it says the transaction is not in a block, "sources disagree"
    /// if its proof is bad. Whether others have that block is not checked here.
    fn proven_block(
        &self,
        source: &dyn BitcoinSource,
        txid: &[u8; 32],
    ) -> Result<Option<(u64, [u8; 32])>> {
        let Some(status) = source.tx_status(txid)? else {
            return Ok(None);
        };
        let (true, Some(height), Some(hash)) =
            (status.confirmed, status.block_height, status.block_hash)
        else {
            return Ok(None);
        };
        let header = self.header(source, &hash)?;
        let proof = source.merkle_proof(txid)?;
        let ok = header_work_ok(&header, self.pow_network)
            && proof.is_some_and(|p| {
                p.block_height == height && verify_merkle(txid, &p, &header_merkle_root(&header))
            });
        if !ok {
            return Err(SwapError::Disagree(format!(
                "{} gave a bad proof for {}",
                source.name(),
                crate::btc::tx::txid_to_hex(txid)
            )));
        }
        Ok(Some((height, hash)))
    }

    /// Confirmations of `txid` at one source, after checking its proof (0: in the mempool): by
    /// its own tip, and on the blocks enough sources show ([`Sighting::proven`]).
    fn proven_confirmations(
        &self,
        source: &dyn BitcoinSource,
        txid: &[u8; 32],
        tip: u64,
    ) -> Result<(u64, u64)> {
        let Some((height, hash)) = self.proven_block(source, txid)? else {
            return Ok((0, 0));
        };
        // The proof's block must be the one enough sources have at that height: a header with
        // valid work on a branch nobody else follows proves nothing (unconfirmed until then).
        if !self.on_agreed_chain(height, &hash) {
            return Ok((0, 0));
        }
        let claimed = tip
            .checked_sub(height)
            .and_then(|d| d.checked_add(1))
            .unwrap_or(0);
        // The user's own node validates every header itself.
        if self.min_sources < 2 {
            return Ok((claimed, claimed));
        }
        let above = self.check_header_chain(source, height, hash, claimed)?;
        let agreed = (height.saturating_add(1)..)
            .zip(&above)
            .take_while(|(h, at)| self.on_agreed_chain(*h, at))
            .count();
        let proven = u64::try_from(agreed)
            .unwrap_or(0)
            .saturating_add(1)
            .min(claimed);
        Ok((claimed, proven))
    }

    /// Whether at least `min_sources` sources have the block `hash` at `height`.
    fn on_agreed_chain(&self, height: u64, hash: &[u8; 32]) -> bool {
        self.sources
            .iter()
            .filter(|s| s.block_hash(height).is_ok_and(|h| h == *hash))
            .count()
            >= self.min_sources
    }

    /// The headers above the proof's block (at `height`, `hash`), each linked to the one below
    /// and carrying its own work above the network's floor, up to the depth a lock needs (K) or
    /// the source's tip. Without them a server's tip is only its word: two servers could make a
    /// lock look K deep with one header of work. Beyond K the count is the source's word; nothing
    /// is decided on more than K. Returns the hashes checked, lowest first.
    fn check_header_chain(
        &self,
        source: &dyn BitcoinSource,
        height: u64,
        hash: [u8; 32],
        claimed: u64,
    ) -> Result<Vec<[u8; 32]>> {
        let k = u64::from(crate::timeouts::confirmations(
            ChainId::Bitcoin,
            SwapNetworks {
                lataris: ltr_primitives::Network::Regtest,
                bitcoin: self.network,
            },
        ));
        let mut below = hash;
        let mut above = Vec::new();
        for h in (1..claimed.min(k)).map(|i| height.saturating_add(i)) {
            let at = source.block_hash(h)?;
            let header = self.header(source, &at)?;
            if header_prev(&header) != below || !header_work_ok(&header, self.pow_network) {
                return Err(SwapError::Disagree(format!(
                    "{} gave a header at height {h} that does not continue the chain of its proof",
                    source.name()
                )));
            }
            below = at;
            above.push(at);
        }
        Ok(above)
    }

    /// The output paying exactly `amount` (any amount: `None`) to `script_pubkey`, the deepest of
    /// [`BtcQuorum::lock_facts`].
    pub fn lock_fact(&self, script_pubkey: &[u8], amount: Option<u64>) -> Result<Option<LockFact>> {
        let mut best: Option<LockFact> = None;
        for f in self.lock_facts(script_pubkey, amount)? {
            if best.is_none_or(|b| f.confirmations > b.confirmations) {
                best = Some(f);
            }
        }
        Ok(best)
    }

    /// Every output paying exactly `amount` (any amount: `None`) to `script_pubkey` that is a
    /// fact, in one of two ways:
    ///
    /// - at least `min_sources` sources show it, each with a valid proof if it is confirmed; the
    ///   confirmations are the fewest any of them gives, or what a proof shows as below if that is
    ///   more (a source that calls a mined lock unconfirmed holds nothing back);
    /// - one source shows it confirmed, and its proof needs no trust in that source: the
    ///   transaction has the id asked for, its Merkle branch ends in a header carrying work above
    ///   the floor, and at least `min_sources` sources have that block, and each one counted above
    ///   it, at the same height. The confirmations are those blocks, at most K. If one of the
    ///   sources that show those blocks is honest they are the chain's, and the lock is in them,
    ///   whoever gave the proof: the assumption two sightings rest on too.
    ///
    /// A source caught giving a bad proof or a transaction that is not the one asked for is left
    /// out of this read. If fewer than `min_sources` are then left and no proof decides, the
    /// answer is "sources disagree", never "no lock".
    pub fn lock_facts(&self, script_pubkey: &[u8], amount: Option<u64>) -> Result<Vec<LockFact>> {
        let mut seen: Vec<Vec<Sighting>> = Vec::new();
        let mut caught = None;
        for s in &self.sources {
            match self.sightings(s.as_ref(), script_pubkey, amount) {
                Ok(v) => seen.push(v),
                Err(e @ SwapError::Disagree(_)) => caught = Some(e),
                Err(_) => {}
            }
        }
        let mut facts: Vec<LockFact> = Vec::new();
        let candidates: Vec<Sighting> = seen.iter().flatten().copied().collect();
        for c in candidates {
            if facts.iter().any(|f| f.outpoint == c.outpoint) {
                continue;
            }
            let same = |s: &&Sighting| s.outpoint == c.outpoint && s.value == c.value;
            let agreeing: Vec<&Sighting> =
                seen.iter().filter_map(|v| v.iter().find(same)).collect();
            let proven = agreeing.iter().map(|s| s.proven).max().unwrap_or(0);
            let fewest = agreeing.iter().map(|s| s.confirmations).min().unwrap_or(0);
            if agreeing.len() < self.min_sources && proven == 0 {
                continue;
            }
            let confirmations = if agreeing.len() < self.min_sources {
                proven
            } else {
                fewest.max(proven)
            };
            facts.push(LockFact {
                outpoint: c.outpoint,
                value: c.value,
                confirmations,
            });
        }
        match caught {
            Some(e) if facts.is_empty() && seen.len() < self.min_sources => Err(e),
            _ => Ok(facts),
        }
    }

    /// Whether any source shows an output paying exactly `amount` to `script_pubkey`, confirmed
    /// or in its mempool: one is enough (a payment of another amount, dust, is not it). An error
    /// unless at least `min_sources` answered, so a source that cannot be read is never taken for
    /// "nothing there".
    pub fn any_output(&self, script_pubkey: &[u8], amount: u64) -> Result<bool> {
        let mut answered = 0usize;
        for s in &self.sources {
            if let Ok(seen) = self.sightings(s.as_ref(), script_pubkey, Some(amount)) {
                if !seen.is_empty() {
                    return Ok(true);
                }
                answered = answered.saturating_add(1);
            }
        }
        if answered < self.min_sources {
            return Err(SwapError::Disagree(format!(
                "{answered} of {} sources answered",
                self.min_sources
            )));
        }
        Ok(false)
    }

    /// What each source says spends `outpoint`: a transaction that really spends it (checked
    /// by its id and its inputs), per source; an error if no source answered.
    fn spends_of(&self, outpoint: &OutPoint) -> Result<Vec<Tx>> {
        let mut errors = 0usize;
        let mut out = Vec::new();
        for s in &self.sources {
            match s.outspend(outpoint) {
                Ok(Some(txid)) => {
                    if let Ok(Some(tx)) = s.tx(&txid)
                        && tx.txid() == txid
                        && tx.inputs.iter().any(|i| i.prevout == *outpoint)
                    {
                        out.push(tx);
                    }
                }
                Ok(None) => {}
                Err(_) => errors = errors.saturating_add(1),
            }
        }
        if errors == self.sources.len() {
            return Err(SwapError::Disagree("no source answered".into()));
        }
        Ok(out)
    }

    /// The transaction spending `outpoint`, once at least `min_sources` sources show the same
    /// one: a decision (the lock is gone; no refund, no fee bump) never rests on one source.
    pub fn find_spend(&self, outpoint: &OutPoint) -> Result<Option<Tx>> {
        let spends = self.spends_of(outpoint)?;
        Ok(spends
            .iter()
            .find(|t| {
                let id = t.txid();
                spends.iter().filter(|u| u.txid() == id).count() >= self.min_sources
            })
            .cloned())
    }

    /// The preimage of `hash_lock` that a spend of `outpoint` reveals (witness item 1), from any
    /// one source: it proves itself (`SHA256(x) = hash_lock`). Every source's spend is read, so a
    /// source showing some other spend of the outpoint cannot hide the one that reveals x.
    pub fn find_preimage(
        &self,
        outpoint: &OutPoint,
        hash_lock: &[u8; 32],
    ) -> Result<Option<[u8; 32]>> {
        Ok(self.spends_of(outpoint)?.iter().find_map(|tx| {
            tx.inputs
                .iter()
                .find(|i| i.prevout == *outpoint)
                .and_then(|i| i.witness.get(1))
                .and_then(|w| <[u8; 32]>::try_from(w.as_slice()).ok())
                .filter(|x| ltr_crypto::hash::sha256(x).to_bytes() == *hash_lock)
        }))
    }

    /// Confirmations of `txid` (the least among sources that know it; `None` unless enough do).
    pub fn confirmations(&self, txid: &[u8; 32]) -> Result<Option<u64>> {
        let mut confs = Vec::new();
        for s in &self.sources {
            let Ok(tip) = s.tip() else { continue };
            if let Ok(Some(st)) = s.tx_status(txid) {
                let c = match st.block_height {
                    Some(h) if st.confirmed => tip
                        .height
                        .checked_sub(h)
                        .and_then(|d| d.checked_add(1))
                        .unwrap_or(0),
                    _ => 0,
                };
                confs.push(c);
            }
        }
        if confs.len() < self.min_sources {
            return Ok(None);
        }
        Ok(confs.into_iter().min())
    }

    /// Send `tx` through every source; an error only if none took it.
    pub fn broadcast(&self, tx: &Tx) -> Result<()> {
        let mut last = None;
        let mut ok = false;
        for s in &self.sources {
            match s.broadcast(tx) {
                Ok(_) => ok = true,
                Err(e) => last = Some(e),
            }
        }
        match (ok, last) {
            (true, _) => Ok(()),
            (false, Some(e)) => Err(e),
            (false, None) => Err(SwapError::Disagree("no source".into())),
        }
    }

    /// The median of the sources' estimates (the lower middle one of an even count), once at
    /// least `min_sources` give one, else the fallback; never above [`MAX_FEE_RATE`]. A lying
    /// source moves it no further than an honest source's estimate. For funding: a transaction
    /// with a deadline takes [`Self::deadline_fee_estimate`].
    pub fn fee_estimate(&self, target_blocks: u16) -> FeeRate {
        self.estimate_at(target_blocks, |n| n.saturating_sub(1) / 2)
    }

    /// The rate of a transaction with a deadline (a claim, a refund, and their bumps): the upper
    /// median of the sources' estimates (the higher middle one of an even count; of two, the
    /// higher), so one of two sources answering low cannot price it below what it needs (review
    /// F, L3, as review E, M1 for Ethereum). Of three or more it is a real middle, as
    /// [`Self::fee_estimate`]'s; the same fallback and ceiling.
    pub fn deadline_fee_estimate(&self, target_blocks: u16) -> FeeRate {
        self.estimate_at(target_blocks, |n| n / 2)
    }

    /// The estimate at index `pick(count)` of the sorted answers.
    fn estimate_at(&self, target_blocks: u16, pick: fn(usize) -> usize) -> FeeRate {
        let mut rates: Vec<FeeRate> = self
            .sources
            .iter()
            .filter_map(|s| s.fee_estimate(target_blocks).ok())
            .collect();
        rates.sort_unstable();
        let median = if rates.len() < self.min_sources {
            None
        } else {
            rates.get(pick(rates.len())).copied()
        };
        median.unwrap_or(self.fallback_fee).min(MAX_FEE_RATE)
    }

    /// Unspent outputs paying `script_pubkey` that enough sources agree on.
    pub fn script_utxos(&self, script_pubkey: &[u8]) -> Result<Vec<ScriptUtxo>> {
        let lists: Vec<Vec<ScriptUtxo>> = self
            .sources
            .iter()
            .filter_map(|s| s.script_utxos(script_pubkey).ok())
            .collect();
        if lists.len() < self.min_sources {
            return Err(SwapError::Disagree("too few sources answered".into()));
        }
        let mut out: Vec<ScriptUtxo> = Vec::new();
        for u in lists.iter().flatten() {
            if out.iter().any(|o| o.outpoint == u.outpoint) {
                continue;
            }
            let same: Vec<&ScriptUtxo> = lists
                .iter()
                .filter_map(|l| {
                    l.iter()
                        .find(|x| x.outpoint == u.outpoint && x.value == u.value)
                })
                .collect();
            if same.len() >= self.min_sources {
                // Confirmed only if every agreeing source says so.
                let height = if same.iter().all(|x| x.height.is_some()) {
                    same.iter().filter_map(|x| x.height).max()
                } else {
                    None
                };
                out.push(ScriptUtxo { height, ..*u });
            }
        }
        Ok(out)
    }

    /// What each source lists for `script_pubkey`; an error only if none answered.
    pub fn script_history(&self, script_pubkey: &[u8]) -> Result<ScriptHistory> {
        let lists: Vec<_> = self
            .sources
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((i, s.script_history(script_pubkey).ok()?)))
            .collect();
        if lists.is_empty() {
            return Err(SwapError::Disagree("no source gave a history".into()));
        }
        Ok(ScriptHistory { lists })
    }

    /// Whether any source lists a transaction of `script_pubkey`: one is enough. "Never" only if enough
    /// sources answered, and their lists go back to `since`, when the script was made.
    pub(crate) fn ever_listed(&self, script_pubkey: &[u8], since: u64) -> Result<bool> {
        let lists = self.script_history(script_pubkey)?.lists;
        if lists.iter().any(|(_, l)| !l.is_empty()) {
            return Ok(true);
        }
        if lists.len() < self.min_sources {
            return Err(SwapError::Disagree("too few sources gave a history".into()));
        }
        self.looks_back_to(since)?;
        Ok(false)
    }

    /// An error unless enough sources list what a script did since `time`.
    pub(crate) fn looks_back_to(&self, time: u64) -> Result<()> {
        let far = |s: &&Arc<dyn BitcoinSource>| s.history_since(time).unwrap_or(false);
        if self.sources.iter().filter(far).count() < self.min_sources {
            return Err(SwapError::Disagree(
                "too few sources look back to when the swap began".into(),
            ));
        }
        Ok(())
    }

    /// Every output that ever paid `script_pubkey`, spent or not, mempool included, that any source
    /// shows (its transaction has the id listed), with its value; what a source does not give within
    /// its time is left out. An error if too few sources answered.
    pub(crate) fn outputs_of(&self, script_pubkey: &[u8]) -> Result<Vec<(OutPoint, u64)>> {
        let lists = self.script_history(script_pubkey)?.lists;
        if lists.len() < self.min_sources {
            return Err(SwapError::Disagree("too few sources gave a history".into()));
        }
        let mut read: BTreeSet<[u8; 32]> = BTreeSet::new();
        let mut out = Vec::new();
        for (i, list) in &lists {
            let Some(source) = self.sources.get(*i) else {
                continue;
            };
            let started = Instant::now();
            for txid in list {
                if started.elapsed() >= self.list_time {
                    break;
                }
                if read.contains(txid) {
                    continue;
                }
                let Ok(Some(tx)) = source.tx(txid) else {
                    continue;
                };
                if tx.txid() != *txid {
                    continue;
                }
                read.insert(*txid);
                for (vout, o) in tx.outputs.iter().enumerate() {
                    if o.script_pubkey == script_pubkey {
                        let vout = u32::try_from(vout).map_err(|_| SwapError::overflow("vout"))?;
                        out.push((OutPoint { txid: *txid, vout }, o.value));
                    }
                }
            }
        }
        Ok(out)
    }

    /// Whether as many independent servers as are needed answered with an empty list: the script has no
    /// unspent outputs either. Never so for an own node, whose lists go back only so far.
    pub(crate) fn never_listed(&self, history: &ScriptHistory) -> bool {
        self.min_sources > 1
            && history.lists.len() >= self.min_sources
            && history.lists.iter().all(|(_, l)| l.is_empty())
    }

    /// Whether `history`, what the sources list for `script_pubkey`, shows that it was ever paid.
    /// A transaction counts when at least `min_sources` sources list it, or when the one that
    /// lists it proves it: it has that id, pays the script, and is in a block with a valid proof
    /// ([`Trace`] says whether the others have that block). Everything else listed is one
    /// source's word and counts for nothing: a made-up id, a real transaction that has nothing
    /// to do with the script, an unconfirmed one.
    ///
    /// Of each source the [`TRACE_IDS`] oldest are looked at. If a source lists more and none of these
    /// is a payment, it made them up: an honest list of any length begins with one.
    ///
    /// An error if fewer than `min_sources` answered, or if one does not answer any more (or not in
    /// [`LIST_TIME`]) before what it lists was read and too few others contradict it: neither is
    /// "never used". What a source cannot give while it serves transactions otherwise is
    /// [`Trace::Unserved`].
    pub fn trace(&self, history: &ScriptHistory, script_pubkey: &[u8]) -> Result<Trace> {
        let lists = &history.lists;
        if lists.len() < self.min_sources {
            return Err(SwapError::Disagree("too few sources gave a history".into()));
        }
        let twice =
            |t: &[u8; 32]| lists.iter().filter(|(_, l)| l.contains(t)).count() >= self.min_sources;
        if lists.iter().flat_map(|(_, l)| l).any(twice) {
            return Ok(Trace::Agreed);
        }
        let mut found = Trace::None;
        let mut unread = None;
        for (i, list) in lists {
            let Some(source) = self.sources.get(*i) else {
                continue;
            };
            let started = Instant::now();
            for txid in list.iter().rev().take(TRACE_IDS) {
                if started.elapsed() >= self.list_time {
                    unread = Some(too_long(source.as_ref()));
                    break;
                }
                match self.proven_payment(source.as_ref(), txid, script_pubkey) {
                    Ok(Trace::Agreed) => return Ok(Trace::Agreed),
                    Ok(t) => found = found.max(t),
                    // Caught: what it lists is not there.
                    Err(SwapError::Disagree(_)) => {}
                    Err(_) if serves_transactions(source.as_ref()) => {
                        found = found.max(Trace::Unserved);
                    }
                    Err(e) => unread = Some(e),
                }
            }
        }
        match unread {
            Some(e) if found <= Trace::Unserved && lists.len() <= self.min_sources => Err(e),
            _ => Ok(found),
        }
    }

    /// What `txid`, listed by `source` alone, proves of a payment to `script_pubkey`.
    fn proven_payment(
        &self,
        source: &dyn BitcoinSource,
        txid: &[u8; 32],
        script_pubkey: &[u8],
    ) -> Result<Trace> {
        let pays = source.tx(txid)?.is_some_and(|tx| {
            tx.txid() == *txid && tx.outputs.iter().any(|o| o.script_pubkey == script_pubkey)
        });
        if !pays {
            return Ok(Trace::None);
        }
        Ok(match self.proven_block(source, txid)? {
            None => Trace::None,
            Some((height, hash)) if self.on_agreed_chain(height, &hash) => Trace::Agreed,
            Some(_) => Trace::Disputed,
        })
    }

    /// The transactions `history` lists, for a restore to look through for memos, each of which proves
    /// itself: of each source the oldest first (a swap's own come before what anybody sends to the
    /// address later), asked of that source, for up to [`LIST_TIME`]. What one source
    /// lists that has nothing to do with the script counts against it in `reads`, over the whole restore;
    /// at its limit ([`RESTORE_STRAY_IDS`], [`RESTORE_STRAY_TIME`]) its lists are left out, here and
    /// in `history`.
    pub fn history_txs(
        &self,
        history: &mut ScriptHistory,
        script_pubkey: &[u8],
        reads: &mut RestoreReads,
    ) -> Vec<([u8; 32], Tx)> {
        let mut out: Vec<([u8; 32], Tx)> = Vec::new();
        let mut paid: BTreeSet<OutPoint> = BTreeSet::new();
        for (i, list) in &mut history.lists {
            let Some(source) = self.sources.get(*i) else {
                continue;
            };
            let started = Instant::now();
            for txid in list.iter().rev() {
                if out.iter().any(|(t, _)| t == txid) {
                    continue;
                }
                if started.elapsed() >= self.list_time || reads.done_with(*i) {
                    reads.unread.insert(*i);
                    break;
                }
                let asked = Instant::now();
                let own = source.tx(txid);
                let served = matches!(&own, Ok(Some(tx)) if tx.txid() == *txid);
                let tx = if served {
                    own.ok().flatten()
                } else {
                    let others = self.sources.iter().enumerate().filter(|(j, _)| j != i);
                    others
                        .filter_map(|(_, s)| s.tx(txid).ok().flatten())
                        .find(|tx| tx.txid() == *txid)
                };
                let ours = tx.as_ref().is_some_and(|tx| {
                    tx.inputs.iter().any(|x| paid.contains(&x.prevout))
                        || tx.outputs.iter().any(|o| o.script_pubkey == script_pubkey)
                });
                if !served || !ours {
                    let (n, time) = reads.stray.entry(*i).or_default();
                    *n = n.saturating_add(1);
                    *time = time.saturating_add(asked.elapsed());
                }
                let Some(tx) = tx else {
                    reads.unread.insert(*i);
                    continue;
                };
                for (vout, o) in (0u32..).zip(&tx.outputs) {
                    if o.script_pubkey == script_pubkey {
                        paid.insert(OutPoint { txid: *txid, vout });
                    }
                }
                out.push((*txid, tx));
            }
            if reads.done_with(*i) {
                list.clear();
            }
        }
        out
    }

    /// The names of the sources of which `reads` left something out.
    pub fn unread(&self, reads: &RestoreReads) -> Vec<String> {
        reads
            .unread
            .iter()
            .filter_map(|i| self.sources.get(*i))
            .map(|s| s.name().to_string())
            .collect()
    }

    /// A transaction from any source, checked against its id.
    pub fn tx(&self, txid: &[u8; 32]) -> Result<Option<Tx>> {
        for s in &self.sources {
            if let Ok(Some(tx)) = s.tx(txid)
                && &tx.txid() == txid
            {
                return Ok(Some(tx));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::btc::sim::{Lie, SimBitcoin};
    use crate::btc::tx::{TxIn, TxOut};

    const T0: u64 = 1_800_000_000;

    fn chain() -> SimBitcoin {
        let c = SimBitcoin::new(T0).unwrap();
        c.mine(12).unwrap();
        c
    }

    fn quorum(c: &SimBitcoin, lie: Lie) -> BtcQuorum {
        BtcQuorum::new(
            vec![Arc::new(c.source("a")), Arc::new(c.lying_source("b", lie))],
            BtcNetwork::Regtest,
        )
        .unwrap()
    }

    fn p2wsh() -> Vec<u8> {
        let mut s = vec![0x00, 0x20];
        s.extend_from_slice(&[7; 32]);
        s
    }

    /// "Never paid" needs enough sources that say so and look back far enough; "paid" needs one.
    #[test]
    fn never_paid_is_said_only_by_enough_sources_that_look_back() {
        let c = chain();
        let s = p2wsh();
        assert!(!quorum(&c, Lie::None).ever_listed(&s, T0).unwrap());
        let short = quorum(&c, Lie::OldHistory);
        assert!(matches!(
            short.ever_listed(&s, T0),
            Err(SwapError::Disagree(_))
        ));
        c.fund(&s, 5_000).unwrap();
        for lie in [Lie::None, Lie::Hide, Lie::OldHistory] {
            assert!(quorum(&c, lie).ever_listed(&s, T0).unwrap(), "{lie:?}");
        }
        let all = quorum(&c, Lie::Hide).outputs_of(&s).unwrap();
        assert_eq!(all.iter().map(|o| o.1).collect::<Vec<_>>(), [5_000]);
        // A listing whose transaction pays nothing there makes no output up.
        let made_up = quorum(&c, Lie::History([9; 32]));
        assert!(made_up.ever_listed(&s, T0).unwrap());
        assert_eq!(made_up.outputs_of(&s).unwrap().len(), 1);
    }

    /// `inner`, except that it shows `decoy` as the spend of the outpoint it spends, and the
    /// header `replaced.1` as the block at height `replaced.0`.
    struct Twisted {
        inner: crate::btc::sim::SimSource,
        decoy: Option<Tx>,
        replaced: Option<(u64, [u8; 80])>,
    }

    impl BitcoinSource for Twisted {
        fn name(&self) -> &'static str {
            "twisted"
        }
        fn tip(&self) -> Result<ChainTip> {
            self.inner.tip()
        }
        fn block_hash(&self, height: u64) -> Result<[u8; 32]> {
            match self.replaced {
                Some((h, header)) if h == height => Ok(header_hash(&header)),
                _ => self.inner.block_hash(height),
            }
        }
        fn header(&self, hash: &[u8; 32]) -> Result<[u8; 80]> {
            match self.replaced {
                Some((_, header)) if header_hash(&header) == *hash => Ok(header),
                _ => self.inner.header(hash),
            }
        }
        fn tx(&self, txid: &[u8; 32]) -> Result<Option<Tx>> {
            if let Some(d) = self.decoy.as_ref().filter(|d| d.txid() == *txid) {
                return Ok(Some(d.clone()));
            }
            self.inner.tx(txid)
        }
        fn tx_status(&self, txid: &[u8; 32]) -> Result<Option<crate::btc::source::TxStatus>> {
            self.inner.tx_status(txid)
        }
        fn merkle_proof(&self, txid: &[u8; 32]) -> Result<Option<crate::btc::proof::MerkleProof>> {
            self.inner.merkle_proof(txid)
        }
        fn script_utxos(&self, script_pubkey: &[u8]) -> Result<Vec<ScriptUtxo>> {
            self.inner.script_utxos(script_pubkey)
        }
        fn script_history(&self, script_pubkey: &[u8]) -> Result<Vec<[u8; 32]>> {
            self.inner.script_history(script_pubkey)
        }
        fn outspend(&self, outpoint: &OutPoint) -> Result<Option<[u8; 32]>> {
            if let Some(d) = self
                .decoy
                .as_ref()
                .filter(|d| d.inputs.iter().any(|i| i.prevout == *outpoint))
            {
                return Ok(Some(d.txid()));
            }
            self.inner.outspend(outpoint)
        }
        fn broadcast(&self, tx: &Tx) -> Result<[u8; 32]> {
            self.inner.broadcast(tx)
        }
        fn fee_estimate(&self, target_blocks: u16) -> Result<FeeRate> {
            self.inner.fee_estimate(target_blocks)
        }
    }

    #[test]
    fn a_source_listed_first_cannot_hide_the_preimage_behind_another_spend() {
        let c = chain();
        let lock = c.fund(&p2wsh(), 50_000).unwrap();
        c.mine(1).unwrap();
        let x = [9u8; 32];
        let h = ltr_crypto::hash::sha256(&x).to_bytes();
        let spend = |witness: Vec<Vec<u8>>| Tx {
            version: 2,
            inputs: vec![TxIn {
                prevout: lock,
                script_sig: vec![],
                sequence: 0xFFFF_FFFD,
                witness,
            }],
            outputs: vec![TxOut {
                value: 40_000,
                script_pubkey: p2wsh(),
            }],
            lock_time: 0,
        };
        // The second source shows the claim that reveals x; the first, listed first, a
        // well-formed spend of the lock that reveals nothing.
        let claim = spend(vec![vec![1; 72], x.to_vec(), vec![1], vec![0x63]]);
        let decoy = spend(vec![vec![2; 72], vec![0; 32], vec![1], vec![0x63]]);
        let q = BtcQuorum::new(
            vec![
                Arc::new(Twisted {
                    inner: c.source("liar"),
                    decoy: Some(decoy),
                    replaced: None,
                }),
                Arc::new(Twisted {
                    inner: c.source("honest"),
                    decoy: Some(claim),
                    replaced: None,
                }),
            ],
            BtcNetwork::Regtest,
        )
        .unwrap();
        assert_eq!(q.find_preimage(&lock, &h).unwrap(), Some(x));
        // Nothing that does not hash to the lock is taken for x.
        assert_eq!(q.find_preimage(&lock, &[0; 32]).unwrap(), None);
    }

    /// Two servers that agree on a lock's block, but serve a header above it that does not link
    /// to it: the lock is not K deep for them, whatever their tips say. Honest servers' chains pass.
    #[test]
    fn a_lock_is_confirmed_only_through_linked_headers_above_its_block() {
        let c = chain();
        let lock = c.fund(&p2wsh(), 50_000).unwrap();
        c.mine(3).unwrap();
        let at = c.source("a").tip().unwrap().height - 2;
        let honest = BtcQuorum::new(
            vec![Arc::new(c.source("a")), Arc::new(c.source("b"))],
            BtcNetwork::Testnet,
        )
        .unwrap()
        .with_sim_work();
        let f = honest.lock_fact(&p2wsh(), Some(50_000)).unwrap().unwrap();
        assert_eq!((f.outpoint, f.confirmations), (lock, 3));
        // Block at+1 as both servers show it: valid work, but its parent is not the lock's block.
        let a = c.source("a");
        let mut header = a.header(&a.block_hash(at + 1).unwrap()).unwrap();
        header[4..36].copy_from_slice(&[9; 32]);
        let mut nonce = 0u32;
        while !header_work_ok(&header, BtcNetwork::Regtest) {
            nonce += 1;
            header[76..80].copy_from_slice(&nonce.to_le_bytes());
        }
        let twisted = |name: &str| -> Arc<dyn BitcoinSource> {
            Arc::new(Twisted {
                inner: c.source(name),
                decoy: None,
                replaced: Some((at + 1, header)),
            })
        };
        let q = BtcQuorum::new(vec![twisted("a"), twisted("b")], BtcNetwork::Testnet)
            .unwrap()
            .with_sim_work();
        let got = q.lock_fact(&p2wsh(), Some(50_000));
        assert!(
            !matches!(got, Ok(Some(f)) if f.confirmations >= 2),
            "{got:?}"
        );
    }

    /// A source that shows one transaction in Bitcoin's block 100,000, whose header met main's
    /// proof-of-work limit (2^32 hashes a block) but not today's work floor.
    struct OldBlock;

    impl BitcoinSource for OldBlock {
        fn name(&self) -> &'static str {
            "old"
        }
        fn tip(&self) -> Result<ChainTip> {
            Err(SwapError::Range("unused".into()))
        }
        fn block_hash(&self, _height: u64) -> Result<[u8; 32]> {
            Ok(header_hash(&crate::btc::proof::tests::block_100000().0))
        }
        fn header(&self, _hash: &[u8; 32]) -> Result<[u8; 80]> {
            Ok(crate::btc::proof::tests::block_100000().0)
        }
        fn tx(&self, _txid: &[u8; 32]) -> Result<Option<Tx>> {
            Ok(None)
        }
        fn tx_status(&self, _txid: &[u8; 32]) -> Result<Option<crate::btc::source::TxStatus>> {
            Ok(Some(crate::btc::source::TxStatus {
                confirmed: true,
                block_height: Some(100_000),
                block_hash: Some(self.block_hash(100_000)?),
            }))
        }
        fn merkle_proof(&self, _txid: &[u8; 32]) -> Result<Option<crate::btc::proof::MerkleProof>> {
            let txids = crate::btc::proof::tests::block_100000().1;
            Ok(Some(crate::btc::proof::MerkleProof {
                block_height: 100_000,
                pos: 1,
                merkle: crate::btc::proof::merkle_branch(&txids, 1).unwrap(),
            }))
        }
        fn script_utxos(&self, _script_pubkey: &[u8]) -> Result<Vec<ScriptUtxo>> {
            Ok(Vec::new())
        }
        fn script_history(&self, _script_pubkey: &[u8]) -> Result<Vec<[u8; 32]>> {
            Ok(Vec::new())
        }
        fn outspend(&self, _outpoint: &OutPoint) -> Result<Option<[u8; 32]>> {
            Ok(None)
        }
        fn broadcast(&self, _tx: &Tx) -> Result<[u8; 32]> {
            Err(SwapError::Range("unused".into()))
        }
        fn fee_estimate(&self, _target_blocks: u16) -> Result<FeeRate> {
            Err(SwapError::Range("unused".into()))
        }
    }

    #[test]
    fn a_header_with_less_work_than_the_floor_proves_no_confirmation_on_main() {
        let q = BtcQuorum::new(
            vec![Arc::new(OldBlock), Arc::new(OldBlock)],
            BtcNetwork::Main,
        )
        .unwrap();
        let txid = crate::btc::proof::tests::block_100000().1[1];
        let got = q.proven_confirmations(&OldBlock, &txid, 100_000);
        assert!(!matches!(got, Ok((n, p)) if n > 0 || p > 0), "{got:?}");
    }

    #[test]
    fn single_source_only_when_own_node() {
        let c = chain();
        assert!(BtcQuorum::new(vec![Arc::new(c.source("a"))], BtcNetwork::Regtest).is_err());
        let own = BtcQuorum::own_node(Arc::new(c.source("a")), BtcNetwork::Regtest);
        assert_eq!(own.tip_view().unwrap().sources, 1);
    }

    #[test]
    fn tips_within_two_blocks_agree() {
        let c = chain();
        let v = quorum(&c, Lie::Behind(2)).tip_view().unwrap();
        assert_eq!(v.height_max - v.height_min, 2);
        assert!(v.mtp_min < v.mtp_max);
        assert!(matches!(
            quorum(&c, Lie::Behind(3)).tip_view(),
            Err(SwapError::Disagree(_))
        ));
    }

    /// `inner` with a branch of its own on top: its headers from height `from`, the last its tip.
    struct OwnBranch {
        inner: crate::btc::sim::SimSource,
        from: u64,
        headers: Vec<[u8; 80]>,
    }

    impl OwnBranch {
        /// A branch replacing the last `times.len()` blocks of `inner`'s chain, its headers
        /// linked, with regtest work and these times.
        fn new(inner: crate::btc::sim::SimSource, times: &[u64]) -> Self {
            let tip = inner.tip().unwrap().height;
            let from = tip + 1 - u64::try_from(times.len()).unwrap();
            let mut below = inner.block_hash(from - 1).unwrap();
            let mut headers = Vec::new();
            for t in times {
                let mut h = inner.header(&inner.block_hash(tip).unwrap()).unwrap();
                h[4..36].copy_from_slice(&below);
                h[68..72].copy_from_slice(&u32::try_from(*t).unwrap().to_le_bytes());
                let mut nonce = 0u32;
                while !header_work_ok(&h, BtcNetwork::Regtest) {
                    nonce += 1;
                    h[76..80].copy_from_slice(&nonce.to_le_bytes());
                }
                below = header_hash(&h);
                headers.push(h);
            }
            Self {
                inner,
                from,
                headers,
            }
        }
    }

    impl BitcoinSource for OwnBranch {
        fn name(&self) -> &'static str {
            "own branch"
        }
        fn tip(&self) -> Result<ChainTip> {
            let top = self.headers.last().unwrap();
            Ok(ChainTip {
                hash: header_hash(top),
                time: u64::from(header_time(top)),
                ..self.inner.tip()?
            })
        }
        fn block_hash(&self, height: u64) -> Result<[u8; 32]> {
            match height.checked_sub(self.from) {
                Some(i) => Ok(header_hash(&self.headers[usize::try_from(i).unwrap()])),
                None => self.inner.block_hash(height),
            }
        }
        fn header(&self, hash: &[u8; 32]) -> Result<[u8; 80]> {
            match self.headers.iter().find(|h| header_hash(h) == *hash) {
                Some(h) => Ok(*h),
                None => self.inner.header(hash),
            }
        }
        fn tx(&self, txid: &[u8; 32]) -> Result<Option<Tx>> {
            self.inner.tx(txid)
        }
        fn tx_status(&self, txid: &[u8; 32]) -> Result<Option<crate::btc::source::TxStatus>> {
            self.inner.tx_status(txid)
        }
        fn merkle_proof(&self, txid: &[u8; 32]) -> Result<Option<crate::btc::proof::MerkleProof>> {
            self.inner.merkle_proof(txid)
        }
        fn script_utxos(&self, script_pubkey: &[u8]) -> Result<Vec<ScriptUtxo>> {
            self.inner.script_utxos(script_pubkey)
        }
        fn script_history(&self, script_pubkey: &[u8]) -> Result<Vec<[u8; 32]>> {
            self.inner.script_history(script_pubkey)
        }
        fn outspend(&self, outpoint: &OutPoint) -> Result<Option<[u8; 32]>> {
            self.inner.outspend(outpoint)
        }
        fn broadcast(&self, tx: &Tx) -> Result<[u8; 32]> {
            self.inner.broadcast(tx)
        }
        fn fee_estimate(&self, target_blocks: u16) -> Result<FeeRate> {
            self.inner.fee_estimate(target_blocks)
        }
    }

    /// The median time past comes from the last 11 headers of each source: what a server's JSON
    /// says of it neither opens a refund nor holds one back.
    #[test]
    fn a_reported_median_time_past_moves_nothing() {
        let c = chain();
        let honest = quorum(&c, Lie::None).tip_view().unwrap();
        assert_eq!(honest.mtp_min, c.source("a").tip().unwrap().mtp);
        for said in [0, T0 - 90 * 86_400, T0 + 90 * 86_400] {
            let v = quorum(&c, Lie::Mtp(said)).tip_view().unwrap();
            assert_eq!(
                (v.mtp_min, v.mtp_max),
                (honest.mtp_min, honest.mtp_max),
                "{said}"
            );
        }
    }

    /// Headers a source makes itself count only above the block two under the lowest tip, which
    /// must be the same for all: too few to carry the median out of the real blocks' times.
    #[test]
    fn a_branch_of_ones_own_cannot_carry_the_median_away() {
        let c = chain();
        let honest = quorum(&c, Lie::None).tip_view().unwrap();
        let a = c.source("a");
        let time = |h: u64| u64::from(header_time(&a.header(&a.block_hash(h).unwrap()).unwrap()));
        let top = honest.height_min;
        let q = |times: &[u64]| {
            BtcQuorum::new(
                vec![
                    Arc::new(c.source("a")) as Arc<dyn BitcoinSource>,
                    Arc::new(OwnBranch::new(c.source("b"), times)),
                ],
                BtcNetwork::Regtest,
            )
            .unwrap()
        };
        // The tip's own time stays within the 30 minutes tips may differ by; the others' are free.
        let now = time(top);
        let v = q(&[1, now]).tip_view().unwrap();
        assert!(v.mtp_min >= time(top - 7), "{v:?}");
        assert_eq!(v.mtp_max, honest.mtp_max);
        let v = q(&[now + 86_400, now]).tip_view().unwrap();
        assert!(v.mtp_max <= time(top - 3), "{v:?}");
        // One block more and it is another chain.
        assert!(matches!(
            q(&[1, 1, now]).tip_view(),
            Err(SwapError::Disagree(_))
        ));
    }

    /// A source whose last headers are not the blocks it names, or carry no work, is left out:
    /// of three the others decide, of two nothing is decided.
    #[test]
    fn a_tip_without_its_headers_is_not_counted() {
        struct NoWork(crate::btc::sim::SimSource);
        impl BitcoinSource for NoWork {
            fn name(&self) -> &'static str {
                "no work"
            }
            fn tip(&self) -> Result<ChainTip> {
                self.0.tip()
            }
            fn block_hash(&self, height: u64) -> Result<[u8; 32]> {
                self.0.block_hash(height)
            }
            fn header(&self, hash: &[u8; 32]) -> Result<[u8; 80]> {
                let mut h = self.0.header(hash)?;
                h[68..72].copy_from_slice(&[0; 4]);
                Ok(h)
            }
            fn tx(&self, txid: &[u8; 32]) -> Result<Option<Tx>> {
                self.0.tx(txid)
            }
            fn tx_status(&self, t: &[u8; 32]) -> Result<Option<crate::btc::source::TxStatus>> {
                self.0.tx_status(t)
            }
            fn merkle_proof(&self, t: &[u8; 32]) -> Result<Option<crate::btc::proof::MerkleProof>> {
                self.0.merkle_proof(t)
            }
            fn script_utxos(&self, s: &[u8]) -> Result<Vec<ScriptUtxo>> {
                self.0.script_utxos(s)
            }
            fn script_history(&self, s: &[u8]) -> Result<Vec<[u8; 32]>> {
                self.0.script_history(s)
            }
            fn outspend(&self, o: &OutPoint) -> Result<Option<[u8; 32]>> {
                self.0.outspend(o)
            }
            fn broadcast(&self, tx: &Tx) -> Result<[u8; 32]> {
                self.0.broadcast(tx)
            }
            fn fee_estimate(&self, t: u16) -> Result<FeeRate> {
                self.0.fee_estimate(t)
            }
        }
        let c = chain();
        // Listed first, so that no header read from an honest source answers for it.
        let q = |honest: &[&str]| {
            let mut sources: Vec<Arc<dyn BitcoinSource>> = vec![Arc::new(NoWork(c.source("liar")))];
            for n in honest {
                sources.push(Arc::new(c.source(n)));
            }
            BtcQuorum::new(sources, BtcNetwork::Regtest).unwrap()
        };
        assert!(matches!(q(&["a"]).tip_view(), Err(SwapError::Disagree(_))));
        let v = q(&["a", "b"]).tip_view().unwrap();
        assert_eq!(
            (v.sources, v.mtp_min),
            (2, c.source("a").tip().unwrap().mtp)
        );
        // Headers that link but carry less work than the network's floor count no more.
        let main = BtcQuorum::new(
            vec![Arc::new(c.source("a")), Arc::new(c.source("b"))],
            BtcNetwork::Main,
        )
        .unwrap();
        assert!(matches!(main.tip_view(), Err(SwapError::Disagree(_))));
    }

    #[test]
    fn lock_fact_needs_both_sources_and_exact_amount() {
        let c = chain();
        c.fund(&p2wsh(), 50_000).unwrap();
        let q = quorum(&c, Lie::None);
        let f = q.lock_fact(&p2wsh(), Some(50_000)).unwrap().unwrap();
        assert_eq!(f.confirmations, 0, "mempool");
        c.mine(2).unwrap();
        let f = q.lock_fact(&p2wsh(), Some(50_000)).unwrap().unwrap();
        assert_eq!((f.value, f.confirmations), (50_000, 2));
        assert_eq!(
            q.lock_fact(&p2wsh(), Some(49_999)).unwrap(),
            None,
            "exact amount only"
        );
    }

    /// Two sources, one of them caught (another transaction, a bad proof) or hiding the lock: the
    /// other's proof still stands on blocks both show, so the lock is read; unconfirmed, it is one
    /// source's word and is not.
    #[test]
    fn one_hostile_source_of_two_does_not_stop_a_proven_lock() {
        for lie in [Lie::AlteredValues, Lie::BadProof, Lie::Hide] {
            let c = chain();
            let lock = c.fund(&p2wsh(), 50_000).unwrap();
            let q = quorum(&c, lie);
            if lie != Lie::BadProof {
                let got = q.lock_fact(&p2wsh(), Some(50_000));
                assert!(
                    !matches!(got, Ok(Some(_))),
                    "{lie:?} in the mempool: {got:?}"
                );
            }
            c.mine(2).unwrap();
            let f = q.lock_fact(&p2wsh(), Some(50_000)).unwrap().unwrap();
            assert_eq!((f.outpoint, f.value), (lock, 50_000), "{lie:?}");
            assert!(f.confirmations >= 1, "{lie:?}: {f:?}");
            assert_eq!(q.lock_fact(&p2wsh(), Some(49_999)).ok().flatten(), None);
        }
    }

    /// A source that shows the lock but calls it unconfirmed, or counts fewer blocks above it than it
    /// serves itself, does not hold it back: the other's proof counts as far as both show its blocks.
    #[test]
    fn a_source_that_counts_too_few_confirmations_does_not_hold_a_lock_back() {
        for lie in [Lie::Unconfirmed, Lie::Behind(1), Lie::Behind(2)] {
            let c = chain();
            let lock = c.fund(&p2wsh(), 50_000).unwrap();
            let q = quorum(&c, lie);
            let f = q.lock_fact(&p2wsh(), Some(50_000)).unwrap().unwrap();
            assert_eq!(f.confirmations, 0, "{lie:?}: in the mempool");
            c.mine(1).unwrap();
            let f = q.lock_fact(&p2wsh(), Some(50_000)).unwrap().unwrap();
            assert_eq!((f.outpoint, f.confirmations), (lock, 1), "{lie:?}");
        }
    }

    /// Of three sources the one caught is left out, and the two others decide as two do: also on
    /// a lock still in the mempool, and on there being none.
    #[test]
    fn a_caught_source_of_three_is_left_out_of_the_read() {
        let c = chain();
        let q = BtcQuorum::new(
            vec![
                Arc::new(c.source("a")),
                Arc::new(c.lying_source("b", Lie::AlteredValues)),
                Arc::new(c.source("c")),
            ],
            BtcNetwork::Regtest,
        )
        .unwrap();
        c.fund(&p2wsh(), 50_000).unwrap();
        let f = q.lock_fact(&p2wsh(), Some(50_000)).unwrap().unwrap();
        assert_eq!(f.confirmations, 0);
        assert_eq!(q.lock_fact(&p2wsh(), Some(1)).unwrap(), None);
        c.mine(3).unwrap();
        let f = q.lock_fact(&p2wsh(), Some(50_000)).unwrap().unwrap();
        assert_eq!(f.confirmations, 3);
    }

    /// One source alone proves a lock's block, never its depth: a header above it that the other
    /// source does not have at that height is not counted, whatever work it carries.
    #[test]
    fn one_sources_proof_counts_only_blocks_both_sources_show() {
        let c = chain();
        c.fund(&p2wsh(), 50_000).unwrap();
        c.mine(1).unwrap();
        let a = c.source("a");
        let at = a.tip().unwrap().height;
        // The first source's own block above the lock's: linked to it, with valid work.
        let mut own = a.header(&a.block_hash(at).unwrap()).unwrap();
        own[4..36].copy_from_slice(&a.block_hash(at).unwrap());
        let mut nonce = 0u32;
        while !header_work_ok(&own, BtcNetwork::Regtest) {
            nonce += 1;
            own[76..80].copy_from_slice(&nonce.to_le_bytes());
        }
        c.mine(2).unwrap();
        let q = |replaced| {
            BtcQuorum::new(
                vec![
                    Arc::new(Twisted {
                        inner: c.source("a"),
                        decoy: None,
                        replaced,
                    }) as Arc<dyn BitcoinSource>,
                    Arc::new(c.lying_source("b", Lie::Hide)),
                ],
                BtcNetwork::Testnet,
            )
            .unwrap()
            .with_sim_work()
        };
        let depth = |q: &BtcQuorum| {
            q.lock_fact(&p2wsh(), Some(50_000))
                .unwrap()
                .unwrap()
                .confirmations
        };
        assert_eq!(depth(&q(None)), 2, "the test network's K, on both chains");
        assert_eq!(depth(&q(Some((at + 1, own)))), 1, "only the lock's block");
        // Its own block in place of the lock's proves nothing either.
        assert_eq!(
            q(Some((at, own)))
                .lock_fact(&p2wsh(), Some(50_000))
                .ok()
                .flatten(),
            None
        );
    }

    /// A listed transaction is a trace of a script when two sources list it, or when it pays the
    /// script and proves its block; one block the sources do not share leaves it open.
    #[test]
    fn a_trace_is_listed_twice_or_proves_itself() {
        let trace = |q: &BtcQuorum| {
            let h = q.script_history(&p2wsh())?;
            q.trace(&h, &p2wsh())
        };
        let c = chain();
        let other = c.fund(&[0x51], 5_000).unwrap().txid;
        c.mine(1).unwrap();
        for listed in [[0xAA; 32], other] {
            let q = quorum(&c, Lie::History(listed));
            assert_eq!(q.script_history(&p2wsh()).unwrap().lists[1].1, vec![listed]);
            assert_eq!(trace(&q).unwrap(), Trace::None);
        }
        assert_eq!(trace(&quorum(&c, Lie::None)).unwrap(), Trace::None);
        // Paid, not mined: both list it, or it is one source's word.
        c.fund(&p2wsh(), 50_000).unwrap();
        assert_eq!(trace(&quorum(&c, Lie::None)).unwrap(), Trace::Agreed);
        assert_eq!(trace(&quorum(&c, Lie::Hide)).unwrap(), Trace::None);
        c.mine(1).unwrap();
        assert_eq!(trace(&quorum(&c, Lie::Hide)).unwrap(), Trace::Agreed);
        // The other source hides it and has another block at that height.
        let a = c.source("a");
        let at = a.tip().unwrap().height;
        let mut own = a.header(&a.block_hash(at).unwrap()).unwrap();
        own[0] ^= 1;
        let q = BtcQuorum::new(
            vec![
                Arc::new(c.source("a")) as Arc<dyn BitcoinSource>,
                Arc::new(Twisted {
                    inner: c.lying_source("b", Lie::Hide),
                    decoy: None,
                    replaced: Some((at, own)),
                }),
            ],
            BtcNetwork::Regtest,
        )
        .unwrap();
        assert_eq!(trace(&q).unwrap(), Trace::Disputed);
    }

    /// The oldest entries of a list come in any order (one block can hold a payment and what spends it):
    /// a trace looks at eight of them for one that proves itself.
    #[test]
    fn a_trace_looks_at_the_eight_oldest_entries() {
        let c = chain();
        let paid = c.fund(&p2wsh(), 50_000).unwrap().txid;
        let other = c.fund(&[0x51], 5_000).unwrap().txid;
        c.mine(1).unwrap();
        let q = quorum(&c, Lie::Hide);
        for (older, want) in [(0, Trace::Agreed), (7, Trace::Agreed), (8, Trace::None)] {
            let mut listed = vec![paid];
            listed.extend(std::iter::repeat_n(other, older));
            let history = ScriptHistory {
                lists: vec![(0, listed), (1, Vec::new())],
            };
            assert_eq!(q.trace(&history, &p2wsh()).unwrap(), want, "{older}");
        }
    }

    /// A restore names a source that lists what no source gives, and one it gave up on after ten minutes
    /// spent on what is not the wallet's.
    #[test]
    fn a_restore_names_the_source_it_left_something_of() {
        let c = chain();
        let other = c.fund(&[0x51], 5_000).unwrap().txid;
        c.mine(1).unwrap();
        let q = quorum(&c, Lie::None);
        // What it names, and how many transactions of the source were counted, one before.
        let read = |listed, spent| {
            let mut reads = RestoreReads {
                stray: BTreeMap::from([(1, (1, Duration::from_secs(spent)))]),
                ..RestoreReads::default()
            };
            let mut history = ScriptHistory {
                lists: vec![(0, Vec::new()), (1, vec![listed])],
            };
            q.history_txs(&mut history, &p2wsh(), &mut reads);
            (q.unread(&reads), reads.stray[&1].0)
        };
        assert_eq!(read(other, 599), (vec![], 2));
        assert_eq!(read([0xAA; 32], 599), (vec!["b".to_owned()], 2));
        assert_eq!(read(other, 600), (vec!["b".to_owned()], 1));
    }

    #[test]
    fn one_lying_source_cannot_set_the_fee() {
        let c = chain();
        c.set_fee_rate(FeeRate(5_000)).unwrap();
        // One of two sources claims 10,000 sat/vB: the estimate stays the honest one's.
        let q = quorum(&c, Lie::Fee(FeeRate(10_000_000)));
        assert_eq!(q.fee_estimate(2), FeeRate(5_000));
        // Of three, the median.
        let q = BtcQuorum::new(
            vec![
                Arc::new(c.source("a")),
                Arc::new(c.lying_source("b", Lie::Fee(FeeRate(9_000)))),
                Arc::new(c.lying_source("c", Lie::Fee(FeeRate(10_000_000)))),
            ],
            BtcNetwork::Regtest,
        )
        .unwrap();
        assert_eq!(q.fee_estimate(2), FeeRate(9_000));
        // Every source agrees on an absurd rate: the hard ceiling holds.
        c.set_fee_rate(FeeRate(50_000_000)).unwrap();
        let r = quorum(&c, Lie::None).fee_estimate(2);
        assert!(r <= FeeRate(500_000), "{r:?}");
    }

    /// Review F, L3: with two sources, a claim's or a refund's rate is the higher estimate, so
    /// one source answering low cannot price a transaction with a deadline below what it needs
    /// (as review E, M1 for Ethereum). Funding keeps the lower; of three, both are the median.
    #[test]
    fn a_deadline_s_rate_is_the_higher_of_two_sources() {
        let c = chain();
        c.set_fee_rate(FeeRate(5_000)).unwrap();
        let q = quorum(&c, Lie::Fee(FeeRate(1_000)));
        assert_eq!(q.fee_estimate(2), FeeRate(1_000));
        assert_eq!(q.deadline_fee_estimate(2), FeeRate(5_000));
        // One of two answering high moves a deadline's rate no further than the ceiling.
        let q = quorum(&c, Lie::Fee(FeeRate(10_000_000)));
        assert_eq!(q.deadline_fee_estimate(2), MAX_FEE_RATE);
        let q = BtcQuorum::new(
            vec![
                Arc::new(c.source("a")),
                Arc::new(c.lying_source("b", Lie::Fee(FeeRate(1_000)))),
                Arc::new(c.lying_source("c", Lie::Fee(FeeRate(10_000_000)))),
            ],
            BtcNetwork::Regtest,
        )
        .unwrap();
        assert_eq!(q.fee_estimate(2), FeeRate(5_000));
        assert_eq!(q.deadline_fee_estimate(2), FeeRate(5_000));
        // Too few answering: the fallback, as for funding.
        let q = quorum(&c, Lie::None);
        assert_eq!(q.deadline_fee_estimate(2), q.fee_estimate(2));
    }

    #[test]
    fn a_spend_needs_two_sources_and_must_spend_the_outpoint() {
        let c = chain();
        let op = c.fund(&p2wsh(), 50_000).unwrap();
        let unrelated = c.fund(&p2wsh(), 40_000).unwrap();
        c.mine(1).unwrap();
        // One source says `op` was spent by a transaction that does not spend it.
        let q = quorum(&c, Lie::Outspend(unrelated.txid));
        assert_eq!(q.find_spend(&op).unwrap(), None);
    }

    #[test]
    fn a_proof_counts_only_for_a_block_on_the_agreed_chain() {
        let c = chain();
        c.fund(&p2wsh(), 50_000).unwrap();
        c.mine(3).unwrap();
        // One source's chain has other blocks: its proof is against a header the other source
        // does not have, so the lock is not confirmed.
        let f = quorum(&c, Lie::Fork)
            .lock_fact(&p2wsh(), Some(50_000))
            .unwrap()
            .unwrap();
        assert_eq!(f.confirmations, 0);
        let f = quorum(&c, Lie::None)
            .lock_fact(&p2wsh(), Some(50_000))
            .unwrap()
            .unwrap();
        assert_eq!(f.confirmations, 3);
    }

    #[test]
    fn spends_utxos_and_broadcast() {
        let c = chain();
        let op = c.fund(&p2wsh(), 50_000).unwrap();
        c.mine(1).unwrap();
        let q = quorum(&c, Lie::None);
        assert_eq!(q.script_utxos(&p2wsh()).unwrap().len(), 1);
        assert_eq!(q.find_spend(&op).unwrap(), None);
        assert_eq!(q.confirmations(&op.txid).unwrap(), Some(1));
        // An unsigned spend of an HTLC is refused by every source.
        let tx = Tx {
            version: 2,
            inputs: vec![TxIn {
                prevout: op,
                script_sig: vec![],
                sequence: 0xFFFF_FFFD,
                witness: vec![],
            }],
            outputs: vec![TxOut {
                value: 1_000,
                script_pubkey: p2wsh(),
            }],
            lock_time: 0,
        };
        assert!(q.broadcast(&tx).is_err());
        assert_eq!(q.fee_estimate(2), FeeRate(2_000));
        assert_eq!(q.script_history(&p2wsh()).unwrap().lists[0].1.len(), 1);
        assert_eq!(q.tx(&op.txid).unwrap().unwrap().txid(), op.txid);
    }
}
