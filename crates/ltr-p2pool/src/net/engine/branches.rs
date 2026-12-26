//! Main blocks that this node's own main chain does not have (§5.7, rule 1; §7.3).
//!
//! A share may name a main block that lost its race. The nodes that saw it accept the share, build on it and never ask
//! again; the main chain of a node that did not see it will never give it the header, since a Lataris node hands out the
//! headers of its active chain only. So the peer that has the share is asked for the header, and for its ancestors as
//! far as one that the node's own main chain has. The node checks each as [BLK-6] to [BLK-8] and [POW-1] say, its proof
//! of work within the sender's budget (§7.2).
//!
//! Nothing here is asked for without end: one question at a time for one block, [`MAX_BRANCH`] headers at most, each
//! peer once and for half a minute; then the block is left alone for a minute, and twice as long after every further
//! time, unless a peer that was not there before has it. An inbound host has two places of the search at most, and a
//! peer this node chose itself takes the place of one of theirs when there is no other.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use ltr_consensus::params::MAX_FUTURE_BLOCK_TIME;
use ltr_consensus::pow::target_from_compact;
use ltr_crypto::merkle_root;
use ltr_p2p::util::PeerId;
use ltr_primitives::{BlockHash, BlockHeader};

use super::{
    ASK_AGAIN, ASK_ELSEWHERE, BAN_SCORE, BLOCK_RETRY, Engine, Need, Origin, Output, ban_key, origin,
};
use crate::ShareId;
use crate::chain::{MainParent, meets};
use crate::net::message::{MAX_MAIN_HEADERS, Message, RawBlock};

/// Main blocks looked for at the same time, and those of them for one inbound host.
const MAX_FETCHES: usize = 16;
const FETCHES_PER_HOST: usize = 2;
/// How long one peer may take to give the headers of a branch, and how long a search goes on without a pause.
const PEER_FOR: Duration = Duration::from_secs(30);
const SEARCH_FOR: Duration = Duration::from_mins(3);
/// Headers from the disk checked at one time.
const FROM_DISK_AT_ONCE: usize = 8;
/// The longest branch followed back. A lost one of this length would be a reorganisation of two hours.
const MAX_BRANCH: usize = 1 + 4 * MAX_MAIN_HEADERS as usize;
/// How long a block nobody could give is left alone, the first time.
const LEFT_ALONE: Duration = Duration::from_mins(1);
/// Questions remembered of a peer that has not answered them.
const KEPT_QUESTIONS: usize = 4 * MAX_FETCHES;
/// How many parents of a share's block are fetched, one after another, when the main chain has none of them.
const MAX_PARENT_BLOCKS: u8 = 6;

/// The search for one main block.
#[derive(Debug)]
pub(super) struct Fetch {
    /// Its header and its ancestors' as far as they have come, the oldest first.
    headers: Vec<BlockHeader>,
    stage: Stage,
    /// Peers that could not give it.
    tried: Vec<PeerId>,
    /// Peers that could not tell yet, and when to ask them again.
    later: Vec<(PeerId, Instant)>,
    /// The peers that had it when it was given up: another one is asked at once.
    passed: Vec<PeerId>,
    /// Whether the header from this node's own disk was tried, since the last pause.
    read: bool,
    /// The inbound host it is looked for; `None` once a peer that this node chose has it too.
    host: Option<IpAddr>,
    /// Since when it is looked for without a pause, and since when the peer asked now is asked.
    since: Instant,
    asked: Instant,
    /// How often nobody could.
    failures: u32,
}

impl Fetch {
    fn new(host: Option<IpAddr>, now: Instant) -> Self {
        Self {
            headers: Vec::new(),
            stage: Stage::Idle,
            tried: Vec::new(),
            later: Vec::new(),
            passed: Vec::new(),
            read: false,
            host,
            since: now,
            asked: now,
            failures: 0,
        }
    }
}

#[derive(Debug)]
enum Stage {
    Idle,
    /// A peer was asked for the headers up to `last`.
    Asked {
        peer: PeerId,
        last: BlockHash,
        most: u8,
        at: Instant,
    },
    /// The main chain looks where they meet it. `None`: they are from this node's own disk.
    Placing(Option<Origin>),
    /// Their proofs of work are being checked, as fast as the sender's budget allows.
    Checking {
        from: Option<Origin>,
        parents: Vec<MainParent>,
        done: usize,
    },
    GivenUp(Instant),
}

/// The parent of a block that the main chain cannot take without it.
#[derive(Debug)]
pub(super) struct ParentBlock {
    id: BlockHash,
    /// The share whose block needs it: who has that can be asked.
    share: ShareId,
    depth: u8,
    asked: Vec<PeerId>,
    since: Instant,
    next: Instant,
}

enum Verdict {
    Valid,
    Invalid,
    /// Too far ahead of this node's clock.
    Early,
    /// The budget, or the proof-of-work engine, gives nothing now.
    Later,
}

impl Engine {
    /// Whether a share waits for the main block `id`.
    fn is_main_wanted(&self, id: &BlockHash) -> bool {
        self.parked.iter().any(|p| p.need == Need::Main(*id))
            || self
                .peers
                .values()
                .any(|p| p.needs == Some(Need::Main(*id)))
            || self.candidate_wants().iter().any(|(i, _)| i == id)
    }

    /// The connected peers whose shares wait for it, outbound ones first: their budget is larger.
    fn have_main(&self, id: &BlockHash) -> Vec<PeerId> {
        let mut out: Vec<PeerId> = self
            .parked
            .iter()
            .filter(|p| p.need == Need::Main(*id))
            .filter_map(|p| p.item.from.as_ref().map(|o| o.peer))
            .chain(
                self.peers
                    .iter()
                    .filter(|(_, p)| p.needs == Some(Need::Main(*id)))
                    .map(|(i, _)| *i),
            )
            .chain(
                self.candidate_wants()
                    .into_iter()
                    .filter(|(i, _)| i == id)
                    .filter_map(|(_, from)| from.map(|o| o.peer)),
            )
            .filter(|i| self.peers.get(i).is_some_and(|p| p.ready))
            .collect();
        out.sort_unstable_by_key(|i| (self.peers.get(i).is_none_or(|p| p.inbound), *i));
        out.dedup();
        out
    }

    /// This node's main chain does not have the block `id`: go on looking for it among the peers.
    pub(super) fn fetch_main(&mut self, id: BlockHash) {
        let now = self.now.at;
        let have = self.have_main(&id);
        // Outbound peers come first.
        let first = have.first().and_then(|p| self.peers.get(p));
        let host = first.filter(|p| p.inbound).map(|p| ban_key(p.addr.ip()));
        let from_disk = self.memory.side.unchecked(&id, MAX_BRANCH);
        if !self.fetches.contains_key(&id) {
            if have.is_empty() && from_disk.is_empty() || !self.room_for_a_fetch(host) {
                return;
            }
            self.fetches.insert(id, Fetch::new(host, now));
        }
        let Some(f) = self.fetches.get_mut(&id) else {
            return;
        };
        if host.is_none() && !have.is_empty() {
            f.host = None;
        }
        match f.stage {
            Stage::Idle => {}
            Stage::GivenUp(_) if have.iter().any(|p| !f.passed.contains(p)) => {
                f.stage = Stage::Idle;
                f.since = now;
            }
            _ => return,
        }
        if !f.read && !from_disk.is_empty() {
            f.read = true;
            f.headers.clone_from(&from_disk);
            f.stage = Stage::Placing(None);
            self.out.push(Output::PlaceBranch(id, from_disk));
            return;
        }
        let waits = |p: &PeerId| f.later.iter().any(|(l, t)| l == p && now < *t);
        let left: Vec<PeerId> = have.into_iter().filter(|p| !f.tried.contains(p)).collect();
        match left.iter().find(|p| !waits(p)) {
            Some(peer) => self.ask_for_headers(id, *peer),
            None if left.is_empty() => self.give_up(id),
            None => {}
        }
    }

    /// A place to look for a block that an inbound host has, or (`None`) a peer this node chose. One that nobody could
    /// give makes room for another, and an inbound host's for such a peer's.
    fn room_for_a_fetch(&mut self, host: Option<IpAddr>) -> bool {
        let of = |f: &Fetch| host.is_some() && f.host == host;
        let full = self.fetches.values().filter(|f| of(f)).count() >= FETCHES_PER_HOST;
        if !full && self.fetches.len() < MAX_FETCHES {
            return true;
        }
        let gives_way = self
            .fetches
            .iter()
            .filter(|(_, f)| !full || of(f))
            .filter_map(|(id, f)| match f.stage {
                Stage::GivenUp(until) => Some((false, until, *id)),
                _ => (host.is_none() && f.host.is_some()).then_some((true, f.since, *id)),
            })
            .min();
        gives_way.is_some_and(|(_, _, id)| self.fetches.remove(&id).is_some())
    }

    fn ask_for_headers(&mut self, id: BlockHash, peer: PeerId) {
        let at = self.now.at;
        let (Some(f), Some(p)) = (self.fetches.get_mut(&id), self.peers.get_mut(&peer)) else {
            return;
        };
        // Nearly always the block's own parent is on the active chain, so one header is enough.
        let (last, most) = match f.headers.first() {
            None => {
                f.asked = at;
                (id, 1)
            }
            Some(oldest) => (oldest.prev_hash, MAX_MAIN_HEADERS),
        };
        f.stage = Stage::Asked {
            peer,
            last,
            most,
            at,
        };
        p.header_questions.push_back(last);
        if p.header_questions.len() > KEPT_QUESTIONS {
            p.header_questions.pop_front();
        }
        self.send(peer, Message::GetMainHeaders { last, most });
    }

    /// `peer` cannot give it: what came from there is worth nothing, another peer is asked.
    fn try_another(&mut self, id: BlockHash, peer: PeerId) {
        if let Some(f) = self.fetches.get_mut(&id) {
            f.tried.push(peer);
            f.headers.clear();
            f.stage = Stage::Idle;
            self.fetch_main(id);
        }
    }

    /// Whether `peer` could not give it, nor anybody else, a moment ago.
    pub(super) fn is_given_up(&self, id: &BlockHash, peer: PeerId) -> bool {
        self.fetches.get(id).is_some_and(|f| {
            f.passed.contains(&peer)
                && matches!(f.stage, Stage::GivenUp(until) if self.now.at < until)
        })
    }

    fn give_up(&mut self, id: BlockHash) {
        let have = self.have_main(&id);
        let Some(f) = self.fetches.get_mut(&id) else {
            return;
        };
        let until = self.now.at + LEFT_ALONE * (1 << f.failures.min(4));
        f.failures += 1;
        if let Stage::Asked { peer, .. } = f.stage {
            f.tried.push(peer);
        }
        // Whoever was not asked in this time has its turn the next time.
        if have.iter().all(|p| f.tried.contains(p)) {
            f.tried.clear();
        }
        f.passed = have;
        f.later.clear();
        f.headers.clear();
        f.stage = Stage::GivenUp(until);
        self.drop_answers(id);
    }

    /// While the main block `id` is left alone, an answer that needs it is not kept, nor asked for again.
    pub(super) fn drop_answers(&mut self, id: BlockHash) {
        let Some(Fetch {
            stage: Stage::GivenUp(until),
            passed,
            ..
        }) = self.fetches.get(&id)
        else {
            return;
        };
        for (i, p) in &mut self.peers {
            if p.needs == Some(Need::Main(id)) && passed.contains(i) {
                p.needs = None;
                p.answer.clear();
                p.request = None;
                p.ask_after = p.ask_after.max(*until);
            }
        }
    }

    /// Blocks came to the main chain several at a time: this node's own Lataris node was off or behind. What nobody could
    /// give meanwhile, while a peer was left alone for it, may be there now.
    pub(super) fn main_goes_on(&mut self) {
        let now = self.now.at;
        let given_up = |f: &Fetch| matches!(f.stage, Stage::GivenUp(_));
        self.fetches.retain(|_, f| !given_up(f));
        self.lookups.retain(|_, again| again.is_none());
        for p in self.peers.values_mut() {
            p.ask_after = p.ask_after.min(now);
        }
    }

    /// What `peer` says of the header `last` and those before it. The answer names the question: one that comes late is
    /// not taken for the answer to another.
    pub(super) fn on_main_headers(
        &mut self,
        peer: PeerId,
        last: BlockHash,
        headers: Option<Vec<BlockHeader>>,
    ) {
        let Some(p) = self.peers.get_mut(&peer) else {
            return;
        };
        let from = origin(peer, p);
        let Some(at) = p.header_questions.iter().position(|q| *q == last) else {
            self.punish(&from, 20, "headers nobody asked for");
            return;
        };
        p.header_questions.remove(at);
        let again = self.now.at + ASK_AGAIN;
        let found = self.fetches.iter_mut().find_map(|(id, f)| match f.stage {
            Stage::Asked {
                peer: asked,
                last: wanted,
                most,
                ..
            } if asked == peer && wanted == last => Some((*id, f, most)),
            _ => None,
        });
        let Some((id, f, most)) = found else {
            return; // too late
        };
        let Some(headers) = headers else {
            f.later.retain(|(p, _)| *p != peer);
            f.later.push((peer, again));
            f.stage = Stage::Idle;
            return;
        };
        let Some(newest) = headers.last() else {
            self.try_another(id, peer);
            return;
        };
        let in_a_row = headers
            .windows(2)
            .all(|w| matches!(w, [a, b] if b.prev_hash == a.hash()));
        if headers.len() > most.into() || newest.hash() != last || !in_a_row {
            self.punish(&from, BAN_SCORE, "headers that are not those asked for");
            self.try_another(id, peer);
            return;
        }
        let Some(f) = self.fetches.get_mut(&id) else {
            return;
        };
        f.headers.splice(..0, headers);
        if f.headers.len() > MAX_BRANCH {
            self.try_another(id, peer);
            return;
        }
        f.stage = Stage::Placing(Some(from));
        self.out.push(Output::PlaceBranch(id, f.headers.clone()));
    }

    /// Where the headers of `id` meet this node's main chain, with what each asks of its child; `None`: they do not.
    pub(super) fn on_placed(&mut self, id: BlockHash, parents: Option<Vec<MainParent>>) {
        let Some(f) = self.fetches.get_mut(&id) else {
            return;
        };
        let Stage::Placing(from) = &f.stage else {
            return;
        };
        let from = from.clone();
        match parents {
            Some(parents) if parents.len() == f.headers.len() + 1 => {
                f.stage = Stage::Checking {
                    from,
                    parents,
                    done: 0,
                };
                self.check_branch(id);
            }
            _ => match from {
                None => {
                    self.memory.side.set_aside(&id);
                    self.ask_the_peers(id);
                }
                Some(o) if self.peers.contains_key(&o.peer) => self.ask_for_headers(id, o.peer),
                Some(o) => self.try_another(id, o.peer),
            },
        }
    }

    /// The header on this node's own disk is no help.
    fn ask_the_peers(&mut self, id: BlockHash) {
        if let Some(f) = self.fetches.get_mut(&id) {
            f.headers.clear();
            f.stage = Stage::Idle;
            self.fetch_main(id);
        }
    }

    fn check_branch(&mut self, id: BlockHash) {
        for n in 0.. {
            let Some(f) = self.fetches.get(&id) else {
                return;
            };
            let Stage::Checking {
                from,
                parents,
                done,
            } = &f.stage
            else {
                return;
            };
            let (from, done) = (from.clone(), *done);
            // A peer's are bounded by its budget.
            if from.is_none() && n >= FROM_DISK_AT_ONCE {
                return;
            }
            let (Some(header), Some(rule), Some(next)) = (
                f.headers.get(done).copied(),
                parents.get(done).copied(),
                parents.get(done + 1).copied(),
            ) else {
                // Every one of them holds.
                self.fetches.remove(&id);
                return;
            };
            match (self.check_main_header(&header, &rule, from.as_ref()), &from) {
                (Verdict::Later, _) => return,
                (Verdict::Invalid, Some(o)) => {
                    self.punish(o, BAN_SCORE, "an invalid main header");
                    self.try_another(id, o.peer);
                    return;
                }
                (Verdict::Early, Some(o)) => {
                    self.try_another(id, o.peer);
                    return;
                }
                (Verdict::Invalid, None) => {
                    self.memory.side.forget(&header.hash());
                    self.ask_the_peers(id);
                    return;
                }
                (Verdict::Early, None) => {
                    self.memory.side.set_aside(&id);
                    self.ask_the_peers(id);
                    return;
                }
                (Verdict::Valid, _) => {
                    let hash = header.hash();
                    let chain = &self.chain;
                    let parents = || chain.main_parents();
                    self.memory.side.insert(hash, header, parents);
                    if let Some(Fetch {
                        stage: Stage::Checking { done, .. },
                        ..
                    }) = self.fetches.get_mut(&id)
                    {
                        *done += 1;
                    }
                    self.main_is_known(hash, next);
                }
            }
        }
    }

    /// [BLK-6], [BLK-7], [BLK-8] and [POW-1] for a header whose parent asks for `rule`.
    fn check_main_header(
        &mut self,
        header: &BlockHeader,
        rule: &MainParent,
        from: Option<&Origin>,
    ) -> Verdict {
        let now = self.now;
        let Ok(target) = target_from_compact(header.bits) else {
            return Verdict::Invalid;
        };
        if header.bits != rule.child_bits || header.time <= rule.mtp {
            return Verdict::Invalid;
        }
        if header.time > now.unix.saturating_add(MAX_FUTURE_BLOCK_TIME) {
            return Verdict::Early;
        }
        if from.is_some_and(|o| !self.budget.take(&o.group, o.inbound, false, 1, now.at)) {
            return Verdict::Later;
        }
        let (met, slow) = meets(&*self.pow, &rule.child_seed, &header.to_bytes(), target);
        if let Some(o) = from {
            self.count_hashes(o, slow);
        }
        match met {
            Ok(Some(_)) => Verdict::Valid,
            Ok(None) => Verdict::Invalid,
            Err(_) => Verdict::Later,
        }
    }

    pub(super) fn tick_fetches(&mut self) {
        let now = self.now.at;
        // What the last run left, a few at a time.
        let looks = |f: &&Fetch| !matches!(f.stage, Stage::GivenUp(_));
        if self.tip.is_some()
            && self.fetches.values().filter(looks).count() < MAX_FETCHES / 2
            && let Some(id) = (self.memory.side).next_new(|id| self.fetches.contains_key(id))
        {
            self.fetch_main(id);
        }
        for id in self.fetches.keys().copied().collect::<Vec<_>>() {
            let wanted = self.is_main_wanted(&id) || self.memory.side.is_new(&id);
            let Some(f) = self.fetches.get_mut(&id) else {
                continue;
            };
            match f.stage {
                Stage::GivenUp(until) if now < until => self.fetch_main(id),
                _ if !wanted => {
                    self.fetches.remove(&id);
                }
                Stage::GivenUp(_) => {
                    f.stage = Stage::Idle;
                    f.since = now;
                    f.read = false;
                    self.fetch_main(id);
                }
                _ if now.duration_since(f.since) >= SEARCH_FOR => self.give_up(id),
                Stage::Asked { peer, at, .. }
                    if now.duration_since(at) >= ASK_ELSEWHERE
                        || now.duration_since(f.asked) >= PEER_FOR =>
                {
                    self.try_another(id, peer);
                }
                Stage::Checking { .. } => self.check_branch(id),
                Stage::Idle => self.fetch_main(id),
                Stage::Asked { .. } | Stage::Placing(_) => {}
            }
        }
    }

    // ----- giving them -----

    /// They are given when the peer's turn comes ([`Self::serve`]).
    pub(super) fn on_get_main_headers(&mut self, peer: PeerId, last: BlockHash, most: u8) {
        let Some(p) = self.peers.get_mut(&peer) else {
            return;
        };
        if p.asked_headers.len() < MAX_FETCHES {
            p.asked_headers.push_back((last, most));
        } else {
            let headers = None;
            self.send(peer, Message::MainHeaders { last, headers });
        }
    }

    pub(super) fn give_headers(&mut self, peer: PeerId, last: BlockHash, most: u8) {
        // What this node learned the same way its main chain need not have.
        let mut out: Vec<BlockHeader> = Vec::new();
        while out.len() < most.into()
            && let Some(h) = self
                .memory
                .side
                .get(out.last().map_or(&last, |h| &h.prev_hash))
        {
            out.push(*h);
        }
        let headers = if !out.is_empty() {
            out.reverse();
            Some(out)
        } else if self.memory.side.unchecked(&last, 1).is_empty() {
            // One question to the main chain at a time, of [`MAX_MAIN_HEADERS`] calls at most.
            self.reading_headers = Some(peer);
            self.out.push(Output::ReadHeaders(peer, last, most));
            return;
        } else {
            // It is given once it is checked.
            if self.fetches.len() < MAX_FETCHES {
                self.fetch_main(last);
            }
            None
        };
        self.give(peer, Message::MainHeaders { last, headers });
    }

    pub(super) fn on_headers_read(
        &mut self,
        peer: PeerId,
        last: BlockHash,
        headers: Option<Vec<BlockHeader>>,
    ) {
        self.reading_headers = None;
        self.give(peer, Message::MainHeaders { last, headers });
    }

    // ----- the parent of a share's block -----

    /// The main chain has no parent for a block of the share `share`: ask a peer that has the share.
    pub(super) fn seek_parent(&mut self, id: BlockHash, share: ShareId, depth: u8) {
        if depth >= MAX_PARENT_BLOCKS || self.parent_blocks.iter().any(|p| p.id == id) {
            return;
        }
        if self.parent_blocks.len() >= usize::from(MAX_PARENT_BLOCKS) {
            self.parent_blocks.remove(0);
        }
        let now = self.now.at;
        self.parent_blocks.push(ParentBlock {
            id,
            share,
            depth: depth + 1,
            asked: Vec::new(),
            since: now,
            next: now,
        });
        self.tick_parent_blocks();
    }

    pub(super) fn tick_parent_blocks(&mut self) {
        let now = self.now.at;
        self.parent_blocks
            .retain(|p| now.duration_since(p.since) < super::PARKED_FOR);
        let mut ask = Vec::new();
        for b in self.parent_blocks.iter_mut().filter(|b| now >= b.next) {
            b.next = now + BLOCK_RETRY;
            let next = self
                .peers
                .iter()
                .find(|(i, p)| p.ready && p.known.contains(&b.share) && !b.asked.contains(i));
            if let Some((peer, _)) = next {
                b.asked.push(*peer);
                ask.push((*peer, b.id));
            }
        }
        for (peer, id) in ask {
            self.send(peer, Message::GetMainBlock(id));
        }
    }

    pub(super) fn on_main_block(&mut self, peer: PeerId, raw: &RawBlock) {
        let (Some(p), Some(block)) = (self.peers.get(&peer), raw.read()) else {
            return;
        };
        let id = block.header.hash();
        let from = origin(peer, p);
        let asked = |b: &ParentBlock| b.id == id && b.asked.contains(&peer);
        let Some(at) = self.parent_blocks.iter().position(asked) else {
            self.punish(&from, 20, "a main block nobody asked for");
            return;
        };
        // Its header is the one a share names; the transactions must be that header's.
        let txids: Vec<_> = block.txs.iter().map(|t| t.txid().0).collect();
        if merkle_root(&txids) != Some(block.header.merkle_root)
            || block.compute_witness_root() != Some(block.header.witness_root)
        {
            self.punish(&from, BAN_SCORE, "a main block with other transactions");
            return;
        }
        let b = self.parent_blocks.remove(at);
        self.hand_in(&block.header, raw.clone(), b.share, b.depth);
    }
}
