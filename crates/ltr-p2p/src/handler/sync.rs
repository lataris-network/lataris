//! Headers-first sync ([P2P-4]), block download ([P2P-5]) and block announcement ([P2P-6]).

use std::collections::HashSet;
use std::time::{Duration, Instant};

use ltr_chain::{BlockEntry, ChainError, PowCheck};
use ltr_consensus::ConsensusError;
use ltr_primitives::{Block, BlockHash, BlockHeader};

use super::Handler;
use crate::io::PeerId;
use crate::peer::MAX_BLOCKS_IN_FLIGHT;
use crate::presync::{Next, Presync, is_engine_busy};
use crate::wire::{
    Inv, InvKind, MAX_HEADERS, Message, NETWORK_LIMITED_MARGIN, NETWORK_LIMITED_MIN_BLOCKS,
    SERVICE_NETWORK, SERVICE_NETWORK_LIMITED,
};

/// What a chain of headers is to be done with ([`Handler::start_presync`]).
pub(super) enum HeaderPath {
    /// It has too little work to be stored: the pre-sync took it.
    Presync,
    /// Its first so many headers go on to [P2P-4].
    Store(usize),
}

/// How long until a peer is asked again for headers the proof-of-work engine could not check ([P2P-30]): a cache for
/// a key the chain did not pin is built at most this often.
const ENGINE_BUSY_RETRY: Duration = Duration::from_secs(10);

/// Most headers in a tip announcement ([P2P-6]).
pub(crate) const MAX_ANNOUNCE_HEADERS: usize = 8;

/// The block's transactions don't match its header: altered in transit, not invalid ([P2P-10]).
const fn is_mutated(e: &ConsensusError) -> bool {
    matches!(
        e,
        ConsensusError::BadMerkleRoot
            | ConsensusError::BadWitnessRoot
            | ConsensusError::NoTransactions
    )
}

impl Handler {
    /// Ask `id` for headers after our best header's parent ([P2P-4]). Starting one back means a
    /// peer on the same best header still answers with it, so we learn the peer has that chain
    /// and can fetch its blocks from it ([P2P-5]): a node restarted with headers ahead of its
    /// blocks would otherwise never download them from peers that are on its best header.
    pub(super) fn start_headers_sync(&mut self, id: PeerId) {
        // [P2P-19]: a pre-sync asks for its own headers.
        if self.peers.get(&id).is_some_and(|p| p.presync.is_some()) {
            return;
        }
        let locator = {
            let st = self.node.state();
            let best = st.chain.best_header();
            let from = if best.height == 0 {
                best.hash
            } else {
                best.header.prev_hash
            };
            st.chain.locator(&from)
        };
        if let Some(p) = self.peers.get_mut(&id) {
            p.send(&Message::GetHeaders {
                locator,
                stop: BlockHash::ZERO,
            });
        }
    }

    pub(super) fn on_getheaders(&mut self, id: PeerId, locator: &[BlockHash], stop: BlockHash) {
        let headers = {
            let st = self.node.state();
            let fork = st.chain.find_fork(locator);
            let stop = (stop != BlockHash::ZERO).then_some(stop);
            st.chain.active_headers(fork, stop.as_ref(), MAX_HEADERS)
        };
        if let Some(p) = self.peers.get_mut(&id) {
            if let Some(last) = headers.last() {
                p.sent_tip = Some(last.hash());
            }
            p.send(&Message::Headers(headers));
        }
    }

    /// Remember that `id` has `hash` if it is more work than what we knew it had.
    pub(super) fn note_peer_has(&mut self, id: PeerId, hash: BlockHash) {
        let st = self.node.state();
        let Some(new) = st.chain.entry(&hash).map(|e| e.chainwork) else {
            return;
        };
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        let current = p
            .best_known
            .and_then(|h| st.chain.entry(&h))
            .map(|e| e.chainwork);
        if current.is_none_or(|c| new > c) {
            p.best_known = Some(hash);
        }
    }

    /// [P2P-30]: take the RandomX hashes `headers` may cost from the peer's budgets. False: none
    /// left now; the message is set aside and the peer asked again shortly, with no score.
    ///
    /// Headers not in a pre-sync are charged in two parts, as they are hashed: first the pre-sync's
    /// sample (a new chain is probed that way, [P2P-19]), then the rest when they go on to [P2P-4],
    /// which checks every header ([`Self::charge_rest`]).
    pub(super) fn charge_pow(&mut self, id: PeerId, headers: &[BlockHeader]) -> bool {
        self.charge(id, headers, false)
    }

    /// The second part of [`Self::charge_pow`]: the headers the sample left out, now hashed in full.
    pub(super) fn charge_rest(&mut self, id: PeerId, headers: &[BlockHeader]) -> bool {
        self.charge(id, headers, true)
    }

    fn charge(&mut self, id: PeerId, headers: &[BlockHeader], rest: bool) -> bool {
        let Some(first) = headers.first() else {
            return true;
        };
        let (new, own_chain, phase) = {
            let st = self.node.state();
            let in_presync = self.peers.get(&id).is_some_and(|p| p.presync.is_some());
            if !in_presync && st.chain.entry(&first.prev_hash).is_none() {
                return true; // not connected: nothing is hashed, the headers in between are asked for
            }
            let new = headers
                .iter()
                .filter(|h| st.chain.entry(&h.hash()).is_none())
                .count();
            let own = first.prev_hash == st.chain.tip().hash
                || first.prev_hash == st.chain.best_header().hash;
            let phase = self.peers.get(&id).and_then(|p| {
                p.presync
                    .as_ref()
                    .map(|ps| matches!(ps.phase, crate::presync::Phase::Presync(_)))
            });
            (new, own, phase)
        };
        let all = u64::try_from(new).unwrap_or(u64::MAX);
        let sample = if all == 0 { 0 } else { all / 32 + 1 };
        let now = Instant::now();
        match phase {
            // The pre-sync's first pass hashes one header in 32 and the last.
            Some(true) => return self.charge_group(id, sample, false, now),
            // Its redownload was earned: the peer showed the threshold's work by samples it could not
            // predict. Only the global ceiling applies.
            Some(false) => return self.charge_global(id, all, now),
            None => {}
        }
        let cost = if rest { all - sample } else { sample };
        let tip = own_chain && new <= MAX_ANNOUNCE_HEADERS;
        self.charge_group(id, cost, tip, now)
    }

    /// [`Self::charge_pow`] against the global ceiling of the peer's direction alone.
    fn charge_global(&mut self, id: PeerId, cost: u64, now: Instant) -> bool {
        let inbound = self
            .peers
            .get(&id)
            .is_some_and(|p| p.kind == crate::peer::ConnKind::Inbound);
        if self.pow_budget.take_global(inbound, cost, now) {
            return true;
        }
        self.defer_pow(id, cost, now);
        false
    }

    /// Set a message aside for want of budget ([P2P-30]).
    fn defer_pow(&mut self, id: PeerId, cost: u64, now: Instant) {
        tracing::debug!(
            peer = id,
            cost,
            "proof-of-work budget spent: headers set aside"
        );
        if let Some(p) = self.peers.get_mut(&id) {
            p.pow_deferred = Some(now + Duration::from_secs(2));
        }
    }

    /// [`Self::charge_pow`] against the peer's group, direction and the global ceiling.
    fn charge_group(&mut self, id: PeerId, cost: u64, tip: bool, now: Instant) -> bool {
        let Some(p) = self.peers.get(&id) else {
            return false;
        };
        let group = self.addrman.group(&p.addr.ip());
        let inbound = p.kind == crate::peer::ConnKind::Inbound;
        if self.pow_budget.take(&group, inbound, tip, cost, now) {
            return true;
        }
        self.defer_pow(id, cost, now);
        false
    }

    /// Ask again the peers whose headers were set aside for want of budget, or because the engine could not check
    /// them then ([P2P-30]).
    pub(super) fn retry_pow_deferred(&mut self, now: Instant) {
        let due: Vec<PeerId> = self
            .peers
            .iter()
            .filter(|(_, p)| p.pow_deferred.is_some_and(|t| now >= t))
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            let resume = self.peers.get_mut(&id).and_then(|p| {
                p.pow_deferred = None;
                p.presync.as_ref().map(|ps| (ps.last(), ps.fork))
            });
            match resume {
                Some((last, fork)) if last != fork => self.presync_getheaders(id, Some(last), fork),
                Some((_, fork)) => self.presync_getheaders(id, None, fork),
                None => self.start_headers_sync(id),
            }
        }
    }

    pub(super) fn on_headers(&mut self, id: PeerId, headers: &[BlockHeader]) {
        // Whether the peer has more is told by the length of the message as it came, whatever part of
        // it is new here.
        let full = headers.len() == MAX_HEADERS;
        if !self.charge_pow(id, headers) {
            return;
        }
        if self.peers.get(&id).is_some_and(|p| p.presync.is_some()) {
            self.continue_presync(id, headers, full);
            return;
        }
        let Some(first) = headers.first() else {
            return; // nothing more: the peer has no headers after our locator
        };
        let mut headers = headers;
        let parent_known = self.node.state().chain.entry(&first.prev_hash).is_some();
        if parent_known {
            match self.start_presync(id, headers, full) {
                Ok(HeaderPath::Presync) => return,
                Ok(HeaderPath::Store(n)) => headers = headers.get(..n).unwrap_or(headers),
                Err(e) => {
                    self.on_chain_error(id, &e, false);
                    return;
                }
            }
        }
        if !parent_known {
            // [P2P-4]: ask for the headers in between; [P2P-10]: penalise a peer that keeps
            // sending headers that never connect.
            let n = self.peers.get_mut(&id).map_or(0, |p| {
                p.unconnecting_headers += 1;
                p.unconnecting_headers
            });
            if n.is_multiple_of(10) {
                self.misbehave(id, 20, "10 headers messages that do not connect");
            }
            self.start_headers_sync(id);
            return;
        }
        if !self.charge_rest(id, headers) {
            return;
        }
        match self.node.submit_headers(headers) {
            Ok(outcome) => {
                if let Some(p) = self.peers.get_mut(&id) {
                    p.unconnecting_headers = 0;
                }
                if let Some(last) = outcome.last {
                    self.note_peer_has(id, last);
                    if full {
                        let locator = self.node.state().chain.locator(&last);
                        if let Some(p) = self.peers.get_mut(&id) {
                            p.send(&Message::GetHeaders {
                                locator,
                                stop: BlockHash::ZERO,
                            });
                        }
                    }
                }
                self.schedule_downloads();
            }
            Err(e) => self.on_chain_error(id, &e, false),
        }
    }

    /// [P2P-19]: if `headers` (connecting to a stored header) form a chain with less work than
    /// the threshold, start a pre-sync for the peer instead of storing them ([`HeaderPath::Presync`],
    /// also if the peer is already in one). `full`: the message they came in held the most one may. Headers
    /// already stored are skipped. Each new header is checked
    /// as it would be stored (proof of work, the expected `bits`, the time rules) before its work
    /// counts, so a forged header cannot claim the work that skips the pre-sync; the headers after the
    /// one that reaches the threshold pass every check but RandomX, which [P2P-4] computes for each of
    /// them. `Err`: a header failed those checks, and nothing was stored. A header after the threshold
    /// that is only too far ahead in time ends what goes on to [P2P-4]: those before it are stored.
    pub(super) fn start_presync(
        &mut self,
        id: PeerId,
        headers: &[BlockHeader],
        full: bool,
    ) -> Result<HeaderPath, ChainError> {
        let all = HeaderPath::Store(headers.len());
        let now = ltr_node::now();
        let (walker, fork_mtp, threshold, known, new) = {
            let st = self.node.state();
            let known = headers
                .iter()
                .take_while(|h| st.chain.entry(&h.hash()).is_some())
                .count();
            let new = headers.get(known..).unwrap_or_default();
            let Some(first) = new.first() else {
                return Ok(all); // headers we have: nothing new to fear
            };
            let Some(walker) = st.chain.header_walker(&first.prev_hash) else {
                return Ok(all); // not connected: the caller asks for what is between
            };
            let mtp = st.chain.median_time_past(&first.prev_hash);
            (walker, mtp, st.chain.presync_threshold(), known, new)
        };
        // The work is counted as the pre-sync counts it: every cheap check, and RandomX for a salted sample and
        // the last header, computed on every core and outside the node's lock. A chain that reaches the threshold
        // goes to [P2P-4], which checks every header's proof of work before it stores one.
        let secret = self.presync_secret;
        let last = new.len().saturating_sub(1);
        let sampled = |i: usize, h: &BlockHeader| i == last || secret.samples(&h.hash());
        walker.preverify(new, now, sampled);
        let mut check = walker.clone();
        for (i, h) in new.iter().enumerate() {
            let enough = check.work() >= threshold;
            let pow = if !enough && sampled(i, h) {
                PowCheck::Full
            } else {
                PowCheck::Skip
            };
            match check.step_with(h, now, pow) {
                Ok(()) => {}
                Err(ChainError::Invalid(e)) if enough && !e.is_permanent() => {
                    tracing::debug!(peer = id, error = %e, "headers not acceptable yet: left out");
                    return Ok(HeaderPath::Store(known + i));
                }
                Err(e) => return Err(e),
            }
        }
        if check.work() >= threshold {
            return Ok(all);
        }
        let Some(p) = self.peers.get_mut(&id) else {
            return Ok(all);
        };
        if p.presync.is_some() {
            return Ok(HeaderPath::Presync); // one pre-sync at a time; this chain is not stored meanwhile
        }
        tracing::debug!(peer = id, fork = %walker.hash(), "header pre-sync: a low-work chain");
        p.presync = Some(Box::new(Presync::new(walker, fork_mtp, threshold)));
        self.continue_presync(id, new, full);
        Ok(HeaderPath::Presync)
    }

    /// [P2P-19]: the next `headers` message of a pre-sync; `full`: the message, as it came, held the
    /// most one may.
    fn continue_presync(&mut self, id: PeerId, headers: &[BlockHeader], full: bool) {
        let now = ltr_node::now();
        let secret = self.presync_secret;
        let Some(ps) = self.peers.get_mut(&id).and_then(|p| p.presync.as_mut()) else {
            return;
        };
        if headers.first().is_some_and(|h| h.prev_hash != ps.last()) {
            return; // not the continuation (an announcement, say): ignored meanwhile
        }
        let fork = ps.fork;
        let next = ps.feed(headers, full, &secret, now);
        let last = ps.last();
        let end = !matches!(next, Next::Ask(_) | Next::Redownload | Next::Wait(_))
            && !matches!(next, Next::Store { done: false, .. });
        if end && let Some(p) = self.peers.get_mut(&id) {
            p.presync = None;
        }
        match next {
            Next::Ask(head) => self.presync_getheaders(id, Some(head), fork),
            Next::Redownload => {
                tracing::debug!(peer = id, "header pre-sync: enough work; downloading again");
                self.presync_getheaders(id, None, fork);
            }
            Next::Store {
                headers,
                done,
                more,
            } => {
                if done {
                    tracing::debug!(peer = id, "header pre-sync: verified; storing");
                }
                let mut stored = None;
                for chunk in headers.chunks(MAX_HEADERS) {
                    match self.node.submit_headers(chunk) {
                        Ok(outcome) => stored = outcome.last.or(stored),
                        Err(e) => {
                            if let Some(p) = self.peers.get_mut(&id) {
                                p.presync = None;
                            }
                            self.on_chain_error(id, &e, false);
                            return;
                        }
                    }
                }
                if let Some(s) = stored {
                    self.note_peer_has(id, s);
                }
                if more {
                    match (done, stored) {
                        (true, Some(s)) => self.presync_getheaders(id, None, s),
                        (false, _) => self.presync_getheaders(id, Some(last), fork),
                        (true, None) => {}
                    }
                }
                self.schedule_downloads();
            }
            Next::Abandon(why) => tracing::debug!(peer = id, "header pre-sync ended: {why}"),
            Next::TooLong => {
                if let Some(p) = self.peers.get_mut(&id) {
                    p.drop_with("more pre-sync headers than the time rules allow");
                }
            }
            Next::Mismatch => {
                self.misbehave(id, 100, "header pre-sync: the peer served another chain");
            }
            Next::Invalid(e) | Next::Wait(e) => self.on_chain_error(id, &e, false),
        }
    }

    /// `getheaders` for a pre-sync: a locator for the stored header `from`, led by `head` (a
    /// header checked but not stored) if there is one.
    fn presync_getheaders(&mut self, id: PeerId, head: Option<BlockHash>, from: BlockHash) {
        let mut locator: Vec<BlockHash> = head.into_iter().collect();
        locator.extend(self.node.state().chain.locator(&from));
        if let Some(p) = self.peers.get_mut(&id) {
            p.send(&Message::GetHeaders {
                locator,
                stop: BlockHash::ZERO,
            });
        }
    }

    pub(super) fn on_block(&mut self, id: PeerId, block: &Block) {
        let hash = block.hash();
        // [P2P-5]: a block nobody asked this peer for is stored only if it ends a chain with more
        // work than the tip (and at least the minimum chain work). One whose chain has exactly the
        // tip's work is dropped without a score: an honest miner that found a block at the tip's
        // height a moment after another sends just that (review finding P-1).
        let requested = self
            .peers
            .get(&id)
            .is_some_and(|p| p.blocks_in_flight.contains_key(&hash));
        if !requested {
            let (have, wanted, tie) = {
                let st = self.node.state();
                (
                    st.chain.entry(&hash).is_some_and(BlockEntry::has_data),
                    st.chain.unrequested_block_wanted(&block.header),
                    st.chain.claimed_chain_work(&block.header) == Some(st.chain.tip().chainwork),
                )
            };
            match (have, wanted) {
                (true, _) => return,
                (false, Some(true)) => {}
                (false, None) => {
                    // Its parent is unknown: learn the headers in between; nothing is stored.
                    self.start_headers_sync(id);
                    return;
                }
                (false, Some(false)) if tie => {
                    tracing::debug!(peer = id, block = %hash, "an unrequested block with the tip's work: dropped");
                    return;
                }
                (false, Some(false)) => {
                    self.misbehave(
                        id,
                        10,
                        "an unrequested block without more work than the tip",
                    );
                    return;
                }
            }
        }
        // [P2P-30]: a block whose header is not stored yet costs a hash.
        let header_known = self.node.state().chain.entry(&hash).is_some();
        if !header_known && !self.charge_pow(id, std::slice::from_ref(&block.header)) {
            return;
        }
        let result = self.node.submit_block(block);
        if matches!(&result, Err(ChainError::Invalid(c)) if is_mutated(c)) {
            // Transactions that do not match the header say nothing about the real block: only
            // this peer's own request for it ends, and a request from another peer, or a compact
            // block another peer is completing, stays ([P2P-5], [P2P-10]).
            if self
                .partial_blocks
                .get(&hash)
                .is_some_and(|(p, _)| *p == id)
            {
                self.forget_partial(&hash);
            }
            if let Some(p) = self.peers.get_mut(&id)
                && p.blocks_in_flight.remove(&hash).is_some()
            {
                self.blocks_in_flight.remove(&hash);
            }
        } else {
            self.no_longer_wanted(&hash);
        }
        match result {
            Ok(outcome) => {
                if outcome == ltr_chain::BlockOutcome::NewTip
                    && let Some(p) = self.peers.get_mut(&id)
                {
                    p.last_block = Some(Instant::now()); // [P2P-18] step 4
                }
                self.note_peer_has(id, hash);
            }
            Err(e) => self.on_chain_error(id, &e, true),
        }
        self.schedule_downloads();
    }

    /// Nobody has to send `hash` any more, whichever way it came: every request for it ends, also that of a peer which
    /// was to send only its missing transactions. One that stayed open would get an honest peer dropped after the
    /// block timeout ([P2P-5]).
    pub(super) fn no_longer_wanted(&mut self, hash: &BlockHash) {
        self.forget_partial(hash);
        self.blocks_in_flight.remove(hash);
        for p in self.peers.values_mut() {
            p.blocks_in_flight.remove(hash);
        }
    }

    /// Score a peer for a header or block that failed ([P2P-10]).
    pub(super) fn on_chain_error(&mut self, id: PeerId, e: &ChainError, block: bool) {
        let what = if block { "block" } else { "headers" };
        match e {
            ChainError::Invalid(c) if block && is_mutated(c) => {
                if let Some(p) = self.peers.get_mut(&id) {
                    p.drop_with(format!("mutated block: {c}"));
                }
            }
            ChainError::Invalid(c) if !c.is_permanent() => {
                tracing::debug!(peer = id, error = %c, "{what} not acceptable yet");
                if is_engine_busy(e)
                    && let Some(p) = self.peers.get_mut(&id)
                {
                    p.pow_deferred = Some(Instant::now() + ENGINE_BUSY_RETRY);
                }
            }
            ChainError::KnownInvalid(h) | ChainError::InvalidAncestor(h)
                if self.node.state().chain.invalidated_by_operator(h) =>
            {
                tracing::debug!(peer = id, block = %h, "{what} on a chain invalidated by the operator: ignored");
            }
            ChainError::Invalid(_)
            | ChainError::KnownInvalid(_)
            | ChainError::InvalidAncestor(_)
            | ChainError::NotAChain(_) => self.misbehave(id, 100, &format!("invalid {what}: {e}")),
            ChainError::Orphan { .. } => self.start_headers_sync(id),
            // [CHAIN-5]: a chain this node cannot follow; the node stops on it.
            ChainError::UnknownBlock(_)
            | ChainError::Storage(_)
            | ChainError::Corrupt(_)
            | ChainError::Unjudged { .. }
            | ChainError::Pruned(_) => {
                tracing::error!(peer = id, error = %e, "cannot process {what}");
            }
        }
    }

    /// Request missing blocks of the best chains peers have, in height order, at most
    /// [`MAX_BLOCKS_IN_FLIGHT`] per peer ([P2P-5]).
    pub(super) fn schedule_downloads(&mut self) {
        if self.node.is_stopping() {
            return; // e.g. after a storage failure: asking again would only fail again
        }
        let mut plan: Vec<(PeerId, Vec<(BlockHash, bool)>)> = Vec::new();
        {
            let st = self.node.state();
            let tip_work = st.chain.tip().chainwork;
            let tip_hash = st.chain.tip().hash;
            let mut taken: HashSet<BlockHash> = self.blocks_in_flight.keys().copied().collect();
            let background = st.chain.background_blocks_wanted(1024);
            for p in self.peers.values() {
                if !p.handshake_done || p.disconnect.is_some() {
                    continue;
                }
                let free = MAX_BLOCKS_IN_FLIGHT.saturating_sub(p.blocks_in_flight.len());
                let Some(target) = p.best_known else {
                    continue;
                };
                let Some(e) = st.chain.entry(&target) else {
                    continue;
                };
                if free == 0 || e.is_failed() {
                    continue;
                }
                let (services, start) = p
                    .version
                    .as_ref()
                    .map_or((0, 0), |v| (v.services, v.start_height));
                if e.chainwork <= tip_work {
                    // [CHAIN-6]: nothing new above our tip from this peer, but while a UTXO
                    // snapshot is validated in the background, the blocks below its base still
                    // come from peers that serve old blocks (SERVICE_NETWORK) and are at least
                    // that high; otherwise background validation would stop once the snapshot
                    // chainstate has caught up with its peers.
                    if services & SERVICE_NETWORK == 0 {
                        continue;
                    }
                    let picks: Vec<(BlockHash, bool)> = background
                        .iter()
                        .filter(|h| !taken.contains(*h))
                        .filter(|h| st.chain.entry(h).is_some_and(|b| b.height <= e.height))
                        .take(free)
                        .map(|h| (*h, false))
                        .collect();
                    taken.extend(picks.iter().map(|(h, _)| *h));
                    if !picks.is_empty() {
                        plan.push((p.id, picks));
                    }
                    continue;
                }
                // [P2P-25]: a peer that serves only recent blocks is not asked for blocks more
                // than NETWORK_LIMITED_MIN_BLOCKS - NETWORK_LIMITED_MARGIN below its tip (the
                // higher of the best block it announced and the height its `version` gave).
                let limited =
                    services & SERVICE_NETWORK == 0 && services & SERVICE_NETWORK_LIMITED != 0;
                let lowest = if limited {
                    e.height.max(start).saturating_sub(
                        NETWORK_LIMITED_MIN_BLOCKS.saturating_sub(NETWORK_LIMITED_MARGIN),
                    )
                } else {
                    0
                };
                // [P2P-17]: only the newest block the peer announced, when it extends our tip,
                // is asked for in compact form: we likely have its transactions in the mempool.
                // While catching up, blocks come whole.
                let picks: Vec<(BlockHash, bool)> = st
                    .chain
                    .missing_blocks(&target, 1024)
                    .into_iter()
                    .filter(|h| !taken.contains(h) && !p.stalled.contains(h))
                    .filter(|h| st.chain.entry(h).is_some_and(|b| b.height >= lowest))
                    .take(free)
                    .map(|h| {
                        let on_tip = st
                            .chain
                            .entry(&h)
                            .is_some_and(|e| e.header.prev_hash == tip_hash);
                        (h, on_tip && h == target && p.cmpct.is_some())
                    })
                    .collect();
                taken.extend(picks.iter().map(|(h, _)| *h));
                if !picks.is_empty() {
                    plan.push((p.id, picks));
                }
            }
        }
        let now = Instant::now();
        for (id, hashes) in plan {
            let Some(p) = self.peers.get_mut(&id) else {
                continue;
            };
            let inv: Vec<Inv> = hashes
                .iter()
                .map(|(h, compact)| Inv {
                    kind: if *compact {
                        InvKind::CompactBlock
                    } else {
                        InvKind::Block
                    },
                    hash: h.0,
                })
                .collect();
            for (h, _) in hashes {
                p.blocks_in_flight.insert(h, now);
                self.blocks_in_flight.insert(h, id);
            }
            tracing::debug!(peer = id, count = inv.len(), "requesting blocks");
            p.send(&Message::GetData(inv));
        }
    }

    /// A block request the peer could not serve: let another peer have it.
    pub(super) fn block_not_found(&mut self, id: PeerId, hash: BlockHash) {
        if self
            .partial_blocks
            .get(&hash)
            .is_some_and(|(p, _)| *p == id)
        {
            self.forget_partial(&hash);
        }
        if let Some(p) = self.peers.get_mut(&id)
            && p.blocks_in_flight.remove(&hash).is_some()
        {
            self.blocks_in_flight.remove(&hash);
            // Don't ask this peer again for this chain until it announces more.
            p.best_known = None;
        }
    }

    /// [P2P-5], [P2P-17]: the block extending the tip, in flight from one peer (in full or as a
    /// compact block waiting for `blocktxn`) for longer than `tip_stall` while another peer has
    /// it, is asked from that other peer; the first keeps its connection. A peer cannot hold up
    /// the next block for the whole block timeout by announcing it and never delivering.
    pub(super) fn check_tip_stalls(&mut self, now: Instant) {
        let limit = self.config.timing.tip_stall;
        let stalled: Vec<(BlockHash, PeerId)> = {
            let st = self.node.state();
            let tip = st.chain.tip().hash;
            self.blocks_in_flight
                .iter()
                .filter(|(h, owner)| {
                    st.chain.entry(h).is_some_and(|e| e.header.prev_hash == tip)
                        && self
                            .peers
                            .get(*owner)
                            .and_then(|p| p.blocks_in_flight.get(*h))
                            .is_some_and(|since| now.duration_since(*since) > limit)
                        && self.peers.values().any(|q| {
                            q.id != **owner
                                && q.handshake_done
                                && q.disconnect.is_none()
                                && !q.stalled.contains(*h)
                                && q.best_known.is_some_and(|k| st.chain.is_ancestor(h, &k))
                        })
                })
                .map(|(h, owner)| (*h, *owner))
                .collect()
        };
        if stalled.is_empty() {
            return;
        }
        for (hash, owner) in stalled {
            tracing::debug!(peer = owner, block = %hash, "the next block stalled: asking another peer");
            if self
                .partial_blocks
                .get(&hash)
                .is_some_and(|(p, _)| *p == owner)
            {
                self.forget_partial(&hash);
            }
            self.blocks_in_flight.remove(&hash);
            if let Some(p) = self.peers.get_mut(&owner) {
                p.blocks_in_flight.remove(&hash);
                p.stalled.insert(hash);
            }
        }
        self.schedule_downloads();
    }

    /// The active tip moved: announce it ([P2P-6]) and forget rejections ([P2P-7]).
    pub(super) fn on_tip_changed(&mut self) {
        self.recent_rejects.clear();
        for p in self.peers.values_mut() {
            p.stalled.clear();
        }
        let mut out: Vec<(PeerId, Vec<BlockHeader>, BlockHash)> = Vec::new();
        let mut push: Vec<PeerId> = Vec::new();
        {
            let st = self.node.state();
            let tip = st.chain.tip().hash;
            let has = |known: Option<BlockHash>, h: &BlockHash| {
                known.is_some_and(|k| st.chain.is_ancestor(h, &k))
            };
            for p in self.peers.values() {
                if !p.handshake_done || p.disconnect.is_some() {
                    continue;
                }
                let mut headers = Vec::new();
                let mut cursor = st.chain.entry(&tip);
                while let Some(e) = cursor {
                    if headers.len() >= MAX_ANNOUNCE_HEADERS
                        || has(p.best_known, &e.hash)
                        || has(p.sent_tip, &e.hash)
                    {
                        break;
                    }
                    headers.push(e.header);
                    if e.height == 0 {
                        break;
                    }
                    cursor = st.chain.entry(&e.header.prev_hash);
                }
                if headers.len() == 1 && p.cmpct == Some(true) {
                    // [P2P-17]: one new block to a peer that asked for high bandwidth goes as a
                    // compact block, without a `headers` announcement first.
                    push.push(p.id);
                } else if !headers.is_empty() {
                    headers.reverse();
                    out.push((p.id, headers, tip));
                }
            }
        }
        for (id, headers, tip) in out {
            if let Some(p) = self.peers.get_mut(&id) {
                p.sent_tip = Some(tip);
                p.send(&Message::Headers(headers));
            }
        }
        if !push.is_empty() {
            let tip = self.node.state().chain.tip().hash;
            let block = self.node.state().chain.read_block(&tip).ok().flatten();
            if let Some(block) = block {
                let cb = self.compact(&block);
                for id in push {
                    if let Some(p) = self.peers.get_mut(&id) {
                        p.sent_tip = Some(tip);
                        p.send(&Message::CmpctBlock(Box::new(cb.clone())));
                    }
                }
            }
        }
        self.schedule_downloads();
    }
}
