//! Joining a share chain, and going over from one to another that parts from it below what is kept (§5.5).
//!
//! A peer whose answer does not link to this node's chain is *apart*: nothing it says of its chain can be used. Its
//! chain is loaded beside the node's own ([`Loader`]), one peer's at a time, as `getshares` gives it (§8.2), and takes
//! the place of the node's own only if it is worth more ([`crate::fork`]). What the shares claim is weighed before any
//! of them is hashed, so a peer has to forge what its chain lacks, and the first forged share found discourages it.
//!
//! After joining, a node does not mine before it has heard from three groups of outbound peers: the first chain it was
//! shown need not be the pool's.

use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};

use ltr_p2p::powbudget::REFERENCE_EXTRA;
use ltr_p2p::util::PeerId;
use ltr_primitives::{Block, BlockHash};

use super::{ASK_AGAIN, BAN_SCORE, Engine, Kind, Origin, Output, Peer, QUIET, Request, origin};
use crate::ShareId;
use crate::chain::BlockFault;
use crate::chain::join::{Fault, Loader, Step};
use crate::fork::{self, ActiveMain};
use crate::net::message::Message;
use crate::share::Share;

/// How long one answer of the peer may take, and all of them.
const ANSWER_FOR: Duration = Duration::from_secs(60);
const LOAD_FOR: Duration = Duration::from_mins(10);
/// A chain that was no better is not loaded again for this long, then twice as long after every further time.
const LEFT_ALONE: Duration = Duration::from_mins(10);
/// An inbound peer gets this long to come over by itself first: most that are apart are behind, and join now.
const INBOUND_FOR: Duration = Duration::from_mins(5);
/// After an inbound peer's chain that was no better, no other of an inbound peer is loaded for so many times as long as
/// that one took: whoever connects to this node takes a tenth of its time at most.
const INBOUND_REST: u32 = 9;
/// Shares taken in at one time, and main parents looked up at the same time.
const AT_ONCE: usize = 64;
const LOOKUPS: usize = 8;
/// Main block ids read at one time.
const READ: u32 = 64;
const READ_AGAIN: Duration = Duration::from_secs(5);
/// The main chain is behind while its best block is older than this: nothing is decided then.
const BEHIND: u64 = 3_600;
/// How long a node waits for enough peers to hear from, if nothing is under way; and in any case.
const HEAR_FOR: Duration = Duration::from_mins(2);
const HEAR_AT_MOST: Duration = Duration::from_mins(30);

/// Whether a peer's chain links to this node's.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Apart {
    /// It does not.
    pub(super) is: bool,
    /// Its chain is not loaded before this, once it was apart for the first time.
    until: Option<Instant>,
    /// How often it was, and was not worth more. This and the wait outlast a time together.
    times: u32,
}

/// Another chain on its way in.
#[derive(Debug)]
pub(super) struct Candidate {
    from: Origin,
    loader: Loader,
    stage: Stage,
    since: Instant,
    /// When the peer was last asked, or its last block.
    asked: Instant,
    /// Shares that came and wait for their main parents.
    arrived: VecDeque<Box<Share>>,
    /// Nothing is done before this.
    after: Instant,
}

#[derive(Debug)]
enum Stage {
    /// `ended`: a share beyond the clock came, and what follows is left out.
    Loading {
        ended: bool,
    },
    /// It waits to be weighed by what it claims.
    Loaded,
    Proving,
    /// The blocks still to be seen, the next one last, and whether it was asked for.
    Blocks(Vec<ShareId>, bool),
    Checking,
    /// Everything holds: it waits to be weighed again.
    Checked,
}

/// What becomes of a candidate.
enum Next {
    GoOn,
    /// It is given up; its peer is discouraged if there is a reason.
    Lost(Option<&'static str>),
    Won,
}

/// What the comparison of chains needs to know of the main chain.
#[derive(Debug, Default)]
pub(super) struct MainLine {
    /// `N` ([`fork::main_window`]).
    n: u32,
    active: ActiveMain,
    /// When its next part was asked for, or may be.
    reading: Option<Instant>,
    retry: Option<Instant>,
    /// The tip's part of `N` at which the work was last remembered.
    remembered: Option<u32>,
    /// Whether this node has seen the main chain in step since it started.
    followed: bool,
}

impl MainLine {
    pub(super) fn new(n: u32) -> Self {
        Self {
            n,
            ..Self::default()
        }
    }
}

impl Engine {
    /// Whether the main chain is there and not behind.
    pub(super) fn is_in_step(&self) -> bool {
        self.tip
            .is_some_and(|t| t.time.saturating_add(BEHIND) >= self.now.unix)
    }

    /// The lowest main height that counts in a comparison.
    fn counted_from(&self) -> u32 {
        let tip = self.tip.map_or(0, |t| t.height);
        tip.saturating_add(1)
            .saturating_sub(self.main_line.n.saturating_mul(2))
    }

    /// There is a new tip: was this node away until now?
    pub(super) fn follow_main(&mut self) {
        let Some(tip) = self.tip.filter(|_| self.is_in_step()) else {
            return;
        };
        let away = self.memory.past.follow(tip.height, self.main_line.n);
        let empty = self.chain.best() == *self.chain.chain_id();
        if away {
            self.main_line.remembered = None;
            if self.ask_first.is_none() {
                self.ask_first = Some(self.now.at);
                self.heard.clear();
            }
        } else if !self.main_line.followed && !empty {
            // It was off for a while, and its own chain goes on.
            self.may_mine();
        }
        self.main_line.followed = true;
    }

    fn may_mine(&mut self) {
        if self.ask_first.take().is_some() {
            self.out.push(Output::Best(self.chain.best()));
        }
    }

    pub(super) fn tick_joining(&mut self) {
        self.read_active();
        self.remember_work();
        self.hear();
    }

    // ----- the active main chain -----

    fn read_active(&mut self) {
        let now = self.now.at;
        let line = &self.main_line;
        let waits = line.reading.is_some_and(|t| now < t + 6 * READ_AGAIN)
            || line.retry.is_some_and(|t| now < t);
        let Some(tip) = self.tip.filter(|_| !waits) else {
            return;
        };
        let from = self.counted_from();
        // A reorganisation can lower the tip a little.
        self.main_line
            .active
            .forget_below(from.saturating_sub(READ));
        if let Some(at) = self.main_line.active.next(from, &tip) {
            let most = (tip.height - at).saturating_add(1).min(READ);
            self.main_line.reading = Some(now);
            self.out.push(Output::ReadActive(at, most));
        }
    }

    pub(super) fn on_active(&mut self, from: u32, ids: &[BlockHash]) {
        self.main_line.reading = None;
        self.main_line.retry = ids.is_empty().then(|| self.now.at + READ_AGAIN);
        self.main_line.active.put(from, ids);
        self.read_active();
    }

    /// Whether every main block that counts is known, and there is a main chain to measure by.
    fn can_weigh(&self) -> bool {
        let from = self.counted_from();
        self.is_in_step()
            && self
                .tip
                .is_some_and(|t| self.main_line.active.covers(from, &t))
    }

    /// Keep the work of this node's own chain, for longer than its shares.
    fn remember_work(&mut self) {
        let n = self.main_line.n;
        let Some(tip) = self.tip.map(|t| t.height) else {
            return;
        };
        let part = Some(tip / (n / 12).max(1));
        if self.main_line.remembered == part || !self.can_weigh() {
            return;
        }
        self.main_line.remembered = part;
        let (work, lowest) = self.chain.work_by_main(&self.main_line.active);
        self.memory.past.remember(&work, lowest, tip, n);
    }

    /// Whether `other` is worth more than this node's own chain, with what the node remembers of it. Among equals the
    /// own one stays; an empty one gives way to any.
    fn is_worth_more(&self, other: &Loader) -> bool {
        let (n, tip) = (self.main_line.n, self.tip.map_or(0, |t| t.height));
        let of = |chain: &crate::ShareChain| {
            fork::worth(&chain.work_by_main(&self.main_line.active).0, tip, n)
        };
        self.chain.best() == *self.chain.chain_id()
            || of(other.chain()) > of(&self.chain).max(self.memory.past.worth(tip, n))
    }

    // ----- peers that are apart -----

    /// The chain of `peer` does not link to this node's, as far as both are kept.
    pub(super) fn set_apart(&mut self, peer: PeerId) {
        let now = self.now.at;
        if let Some(p) = self.peers.get_mut(&peer) {
            let until = if p.inbound { now + INBOUND_FOR } else { now };
            p.apart.until.get_or_insert(until);
            p.apart.is = true;
            leave(p);
        }
    }

    /// Whether `share`, pushed by a peer that is apart, shows that it has come over to this node's chain.
    pub(super) fn has_come_over(&mut self, peer: PeerId, share: &Share) -> bool {
        let links = self
            .chain
            .height(&share.data.parent)
            .is_some_and(|h| h > 0 && h >= self.chain.base());
        if let Some(p) = self.peers.get_mut(&peer)
            && links
        {
            p.apart.is = false;
        }
        links
    }

    /// Load the chain of a peer that is apart, if no other is being loaded.
    pub(super) fn ask_for_chain(&mut self, id: PeerId) {
        let now = self.now.at;
        let Some(p) = self.peers.get(&id) else {
            return;
        };
        if !p.ready || p.request.is_some() || p.apart.until > Some(now) || !self.is_in_step() {
            return;
        }
        let from = origin(id, p);
        if from.inbound && now < self.inbound_chains {
            return;
        }
        match &self.candidate {
            // Anybody can connect to this node; the peers it chose come first. And one that says nothing holds up nobody.
            Some(c)
                if c.from.inbound && !from.inbound
                    || self.is_quiet(c) && c.from.inbound == from.inbound =>
            {
                if let Some(other) = self.peers.get_mut(&c.from.peer) {
                    leave(other);
                }
            }
            Some(_) => return,
            None => {}
        }
        self.candidate = Some(Candidate {
            from,
            loader: Loader::new(&self.chain),
            stage: Stage::Loading { ended: false },
            since: now,
            asked: now,
            arrived: VecDeque::new(),
            after: now,
        });
        let locator = vec![*self.chain.chain_id()];
        self.ask_candidate(id, locator);
    }

    /// Whether the peer whose chain is to be loaded has sent nothing at all for [`QUIET`].
    fn is_quiet(&self, c: &Candidate) -> bool {
        let r = (self.peers.get(&c.from.peer)).and_then(|p| p.request.as_ref());
        c.asked == c.since
            && r.is_some_and(|r| r.left.is_none())
            && self.now.at.duration_since(c.since) >= QUIET
    }

    fn ask_candidate(&mut self, peer: PeerId, locator: Vec<ShareId>) {
        let stop = *self.chain.chain_id();
        if let Some(p) = self.peers.get_mut(&peer) {
            p.request = Some(Request::new(Kind::Candidate, stop, self.now.at));
            self.send(peer, Message::GetShares { locator, stop });
        }
    }

    pub(super) fn on_candidate_share(&mut self, peer: PeerId, share: Box<Share>) {
        if let Some(c) = self.candidate.as_mut().filter(|c| c.from.peer == peer) {
            c.arrived.push_back(share);
        }
    }

    /// The main blocks the candidate waits for, and its peer.
    pub(super) fn candidate_wants(&self) -> Vec<(BlockHash, Option<Origin>)> {
        self.candidate.as_ref().map_or_else(Vec::new, |c| {
            let from = |id| (id, Some(c.from.clone()));
            c.needs().into_iter().map(from).collect()
        })
    }

    /// Whether the candidate has something to compute now.
    pub(super) fn candidate_is_busy(&self) -> bool {
        self.candidate.as_ref().is_some_and(|c| {
            self.now.at >= c.after
                && match c.stage {
                    Stage::Loading { .. } => c.arrived.front().is_some_and(|s| {
                        let main = &s.header.prev_hash;
                        c.loader.knows_main(main) || self.main.parents.contains_key(main)
                    }),
                    Stage::Proving | Stage::Checking => true,
                    Stage::Loaded | Stage::Blocks(..) | Stage::Checked => false,
                }
        })
    }

    /// The next piece of work on the candidate: one hash at most.
    pub(super) fn step_candidate(&mut self) {
        if let Some(mut c) = self.candidate.take() {
            match self.next_step(&mut c) {
                Next::GoOn => self.candidate = Some(c),
                Next::Lost(why) => self.lose(&c.from, c.since, why),
                Next::Won => self.go_over(c.loader),
            }
        }
    }

    fn next_step(&mut self, c: &mut Candidate) -> Next {
        let now = self.now.at;
        if now < c.after {
            return Next::GoOn;
        }
        match &mut c.stage {
            Stage::Loading { .. } => return self.load(c),
            stage @ (Stage::Loaded | Stage::Checked) => {
                if !self.can_weigh() {
                    return Next::GoOn;
                }
                if !self.is_worth_more(&c.loader) {
                    return Next::Lost(None);
                }
                if matches!(stage, Stage::Checked) {
                    return Next::Won;
                }
                *stage = Stage::Proving;
            }
            Stage::Proving => {
                let (step, slow) = c.loader.prove(&*self.pow);
                match step {
                    Step::Done => {
                        let cost = slow.saturating_mul(REFERENCE_EXTRA).saturating_add(1);
                        self.stats.hashes_joining += cost;
                    }
                    Step::Later => c.after = now + ASK_AGAIN,
                    Step::Failed(_) => {
                        self.stats.bad_work += 1;
                        return Next::Lost(Some("a forged share in its chain"));
                    }
                    Step::End => {
                        let active = &self.main_line.active;
                        let mut blocks = c.loader.blocks();
                        // One on the active main chain is there, and valid.
                        blocks.retain(|b| active.height(&BlockHash(*b)).is_none());
                        c.stage = Stage::Blocks(blocks, false);
                        c.asked = now;
                    }
                }
            }
            Stage::Blocks(left, asked) => match left.last() {
                None => {
                    c.loader.begin_checks();
                    c.stage = Stage::Checking;
                }
                Some(id) if !*asked => {
                    *asked = true;
                    c.asked = now;
                    self.out.push(Output::FindBlock(BlockHash(*id)));
                }
                Some(_) if now.duration_since(c.asked) >= ANSWER_FOR => return Next::Lost(None),
                Some(_) => {}
            },
            Stage::Checking => match c.loader.check() {
                Step::Done | Step::Later => {}
                Step::End => c.stage = Stage::Checked,
                Step::Failed(_) => return Next::Lost(Some("an invalid share in its chain")),
            },
        }
        Next::GoOn
    }

    /// Take in what has come, and ask for the rest.
    fn load(&mut self, c: &mut Candidate) -> Next {
        let now = self.now;
        for _ in 0..AT_ONCE {
            let Some(id) = c.arrived.front().map(|s| s.header.prev_hash) else {
                break;
            };
            if !c.loader.knows_main(&id) {
                match self.main.parents.get(&id) {
                    Some(m) => c.loader.learn_main(id, *m),
                    None if self.is_given_up(&id, c.from.peer) => return Next::Lost(None),
                    None => break,
                }
            }
            let Some(share) = c.arrived.pop_front() else {
                break;
            };
            match c.loader.admit(*share, now.unix) {
                Ok(()) => {}
                Err(Fault::Early) => {
                    c.stage = Stage::Loading { ended: true };
                    c.arrived.clear();
                }
                Err(Fault::Order) => return Next::Lost(None),
                Err(Fault::Invalid(_)) => {
                    return Next::Lost(Some("an invalid share in its chain"));
                }
            }
        }
        for id in c.needs() {
            self.look_up(id, Some(&c.from));
        }
        let Some(r) = self
            .peers
            .get(&c.from.peer)
            .and_then(|p| p.request.as_ref())
        else {
            return Next::Lost(None);
        };
        let ended = matches!(c.stage, Stage::Loading { ended: true });
        let whole = r.left.as_ref().is_some_and(VecDeque::is_empty);
        if !whole && !ended {
            let slow = now.at.duration_since(c.asked) >= ANSWER_FOR
                || now.at.duration_since(c.since) >= LOAD_FOR;
            // With that the time for its answer is over as well, and it is cut.
            return if slow { Next::Lost(None) } else { Next::GoOn };
        }
        if !c.arrived.is_empty() {
            return Next::GoOn;
        }
        if r.more && !ended {
            c.asked = now.at;
            self.ask_candidate(c.from.peer, c.loader.locator());
            return Next::GoOn;
        }
        if let Some(p) = self.peers.get_mut(&c.from.peer) {
            leave(p);
        }
        if !c.loader.end(&mut self.rng) {
            return Next::Lost(None);
        }
        c.stage = Stage::Loaded;
        Next::GoOn
    }

    /// The candidate's next block, from this node's main chain (`None`: it does not have it) or from its peer.
    pub(super) fn on_candidate_block(&mut self, id: &ShareId, block: Option<&Block>, peer: bool) {
        let Some(Candidate {
            stage: Stage::Blocks(left, wanted @ true),
            loader,
            from,
            since,
            asked,
            ..
        }) = &mut self.candidate
        else {
            return;
        };
        if left.last() != Some(id) {
            return;
        }
        let (from, since) = (from.clone(), *since);
        let Some(block) = block else {
            *asked = self.now.at;
            self.send(from.peer, Message::GetFullBlock(*id));
            return;
        };
        match loader.check_block(id, block, self.config.network) {
            Ok(()) => {
                left.pop();
                *wanted = false;
            }
            Err(BlockFault::Another) if !peer => {}
            Err(_) => {
                self.candidate = None;
                self.lose(&from, since, Some("a share whose block is invalid"));
            }
        }
    }

    /// Whether a whole block from `peer` is the one the candidate waits for.
    pub(super) fn is_candidate_block(&self, peer: PeerId, id: &ShareId) -> bool {
        self.candidate.as_ref().is_some_and(|c| {
            c.from.peer == peer
                && matches!(&c.stage, Stage::Blocks(left, true) if left.last() == Some(id))
        })
    }

    /// A chain that was no better, or does not hold: its peer waits, or goes.
    fn lose(&mut self, from: &Origin, since: Instant, why: Option<&'static str>) {
        let now = self.now.at;
        if from.inbound {
            self.inbound_chains = now + now.duration_since(since) * INBOUND_REST;
        }
        if let Some(p) = self.peers.get_mut(&from.peer) {
            leave(p);
            p.apart.is = true;
            p.apart.until = Some(now + LEFT_ALONE * (1 << p.apart.times.min(6)));
            p.apart.times += 1;
        }
        if let Some(why) = why {
            self.stats.invalid += 1;
            self.punish(from, BAN_SCORE, why);
        }
    }

    /// The other chain is this node's from now on. What was under way for the old one is dropped, and every peer is
    /// asked again.
    fn go_over(&mut self, loader: Loader) {
        let now = self.now.at;
        self.chain = loader.finish();
        if let Some(t) = self.tip {
            self.chain.set_main_tip(t.height);
        }
        self.memory.past.forget();
        self.main_line.remembered = None;
        self.parked.clear();
        self.woken.clear();
        self.held.clear();
        for p in self.peers.values_mut() {
            p.apart = Apart::default();
            p.pushed.clear();
            leave(p);
        }
        // What each has shown since may be on this chain.
        let all: Vec<PeerId> = self.peers.keys().copied().collect();
        self.ask_again(&all);
        self.stats.joined += 1;
        self.ask_first = Some(now);
        self.heard.clear();
        self.tell_best = true;
        self.out.push(Output::Best(self.chain.best()));
    }

    // ----- when to mine -----

    /// After joining, or a long time away: may this node mine now?
    fn hear(&mut self) {
        let (Some(since), Some(_)) = (self.ask_first, self.tip) else {
            return;
        };
        let height = self.height();
        let mut all = self.candidate.is_none();
        for p in self.peers.values().filter(|p| !p.inbound && p.ready) {
            let done = if p.apart.is {
                p.apart.times > 0
            } else {
                p.request.is_none() && p.height <= height && p.wants.iter().all(|w| self.settled(w))
            };
            if done {
                self.heard.insert(p.group.clone());
            }
            all &= done;
        }
        let waited = self.now.at.duration_since(since);
        if self.heard.len() >= self.config.hear
            || waited >= HEAR_FOR && all
            || waited >= HEAR_AT_MOST
        {
            self.may_mine();
        }
    }
}

impl Candidate {
    /// The first main parents that its shares wait for.
    fn needs(&self) -> Vec<BlockHash> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for id in self.arrived.iter().map(|s| s.header.prev_hash) {
            if out.len() >= LOOKUPS {
                break;
            }
            if !self.loader.knows_main(&id) && seen.insert(id) {
                out.push(id);
            }
        }
        out
    }
}

/// Nothing of what `p` was asked for is wanted any more. The rest of its answer is still to come.
fn leave(p: &mut Peer) {
    p.wants.clear();
    p.answer.clear();
    p.needs = None;
    match &mut p.request {
        Some(r) if !r.left.as_ref().is_some_and(VecDeque::is_empty) => r.kind = Kind::Left,
        _ => p.request = None,
    }
}
