//! The header chain ([P2P-4] without the blocks): every header from genesis, with the cheap checks
//! of a full node ([POW-1], [BLK-6]–[BLK-8], [DIFF-1]) on every header and RandomX ([POW-3]) on the
//! headers [`crate::powcheck`] selects, the chain with the most work kept as the active one, in a
//! [`RecordFile`] so a restart continues where it stopped.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use ltr_consensus::ConsensusError;
use ltr_consensus::Params;
use ltr_consensus::asert::{Anchor, next_bits};
use ltr_consensus::params::MTP_WINDOW;
use ltr_consensus::pow::{U256, block_work, target_from_compact};
use ltr_consensus::seed::SeedTracker;
use ltr_consensus::validation::{
    HeaderContext, check_bits, check_header_contextual, median_time_past,
};
use ltr_primitives::{BlockHash, BlockHeader, Network, decode};

use crate::error::{HeaderError, StoreError};
use crate::powcheck::{self, Draws, Keyed};
use crate::store::RecordFile;

/// Headers whose hash → height lookup is kept in memory: about 35 days of 1-minute blocks, some
/// 3 MB. Older blocks are found by height only.
pub const RECENT: u32 = 50_000;
/// The longest weaker branch kept for one peer.
pub const MAX_BRANCH: usize = 20_000;
/// Most hashes in a locator ([P2P-4]).
pub const MAX_LOCATOR: usize = 101;
/// Headers found invalid that are remembered (32 KiB).
pub const MAX_FAILED: usize = 1_024;

const FILE: &str = "headers.dat";
const TAG: [u8; 8] = *b"LTRLHDR1";
const RECORD: usize = ltr_primitives::HEADER_SIZE + 32;

/// The active chain's tip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tip {
    /// Its height.
    pub height: u32,
    /// Its hash.
    pub hash: BlockHash,
    /// The chain's total work up to it ([CHAIN-1]).
    pub work: U256,
    /// Its time.
    pub time: u64,
}

/// What a block on top of the active tip must carry: what [`HeaderChain::connect`] demands of the
/// tip's child, from the same walk that checks every header. A miner's work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NextBlock {
    /// Its height.
    pub height: u32,
    /// Its parent: the active tip.
    pub prev_hash: BlockHash,
    /// The `bits` it must have ([DIFF-1]).
    pub bits: u32,
    /// The median time past of its parent: its time must be later ([BLK-7]).
    pub parent_mtp: u64,
    /// Its RandomX key ([POW-2]).
    pub seed: BlockHash,
    /// The next epoch's key, once its block is on the active chain.
    pub next_seed: Option<BlockHash>,
}

/// What [`HeaderChain::connect`] did with a batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connected {
    /// The tip moved forward over heights `from..=to`.
    Extended {
        /// First new height.
        from: u32,
        /// The new tip height.
        to: u32,
    },
    /// A chain with more work replaced every block above `fork`.
    Reorged {
        /// The last block both chains share.
        fork: u32,
        /// The new tip height.
        to: u32,
    },
    /// A valid branch with no more work than the tip, kept in the peer's [`Branch`]; `more`: the
    /// batch was full, so the peer may have more of it.
    Weaker {
        /// Ask the peer for the rest.
        more: bool,
    },
    /// Nothing new.
    Known,
}

/// A peer's branch with less work than the active chain so far.
#[derive(Clone, Debug, Default)]
pub struct Branch {
    base: Option<(u32, BlockHash)>,
    /// Its headers above `base`, each with its height and key.
    headers: Vec<Keyed>,
    walker: Option<Walker>,
}

impl Branch {
    /// The branch's last header, if any.
    pub fn tip(&self) -> Option<BlockHash> {
        self.headers.last().map(|(h, _, _)| h.hash())
    }

    /// Headers held.
    pub fn len(&self) -> usize {
        self.headers.len()
    }

    /// Nothing held.
    pub fn is_empty(&self) -> bool {
        self.headers.is_empty()
    }
}

/// Checks headers one after another from a known one, as a full node does.
#[derive(Clone, Debug)]
struct Walker {
    hash: BlockHash,
    height: u32,
    time: u64,
    /// The time of the chain's block 1 (ASERT's anchor, [DIFF-1]); 0 before it.
    anchor_time: u64,
    /// The block at the end of the launch period, the later anchor, once passed.
    relaunch: Option<Anchor>,
    /// The last [`MTP_WINDOW`] times, oldest first.
    times: VecDeque<u64>,
    work: U256,
    /// The RandomX keys ahead ([POW-2]).
    seeds: SeedTracker,
}

impl Walker {
    fn anchor(&self, params: &Params) -> Anchor {
        let first = Anchor {
            time: self.anchor_time,
            bits: params.genesis.header.bits,
        };
        if params.asert_anchor_height(self.height) == 1 {
            first
        } else {
            self.relaunch.unwrap_or(first)
        }
    }

    /// What the header after this one must meet: the context [`check_header_contextual`] checks it in (its
    /// height, `bits` and the median time past before it), and its key ([POW-2]) if the walk knows it.
    fn child(&self, params: &Params) -> Option<(HeaderContext, Option<BlockHash>)> {
        let height = self.height.checked_add(1)?;
        let times: Vec<u64> = self.times.iter().copied().collect();
        let ctx = HeaderContext {
            height,
            expected_bits: next_bits(params, self.height, self.time, self.anchor(params)),
            parent_mtp: median_time_past(&times),
        };
        Some((ctx, self.seeds.key_for(height)))
    }

    /// Check `h` as the next header (everything but RandomX, which [`crate::powcheck`] decides) and move to it.
    /// Returns its height and key ([POW-2]).
    fn step(
        &mut self,
        params: &Params,
        h: &BlockHeader,
        now: u64,
    ) -> Result<(u32, BlockHash), HeaderError> {
        if h.prev_hash != self.hash {
            return Err(HeaderError::NotAChain);
        }
        check_bits(h, params).map_err(HeaderError::Invalid)?;
        let (ctx, key) = self.child(params).ok_or(HeaderError::NotAChain)?;
        let height = ctx.height;
        check_header_contextual(h, &ctx, now).map_err(|e| {
            if e.is_permanent() {
                HeaderError::Invalid(e)
            } else {
                HeaderError::TooNew(e)
            }
        })?;
        let key = key.ok_or(HeaderError::NotAChain)?;
        // Every chain passes through the release's checkpoint.
        if let Some(cp) = params.light_checkpoint
            && height == cp.height
            && h.hash() != cp.hash
        {
            return Err(HeaderError::Checkpoint(cp.height));
        }
        let target = target_from_compact(h.bits)
            .map_err(|e| HeaderError::Invalid(ConsensusError::BadBits(e)))?;
        self.hash = h.hash();
        self.height = height;
        self.seeds.observe(height, self.hash);
        self.time = h.time;
        if height == 1 {
            self.anchor_time = h.time;
        }
        if params.launch_until > 0 && height == params.launch_until {
            self.relaunch = Some(Anchor {
                time: h.time,
                bits: h.bits,
            });
        }
        if self.times.len() == MTP_WINDOW {
            self.times.pop_front();
        }
        self.times.push_back(h.time);
        self.work = self.work.saturating_add(block_work(target));
        Ok((height, key))
    }
}

fn encode_record(h: &BlockHeader, work: &U256) -> Vec<u8> {
    let mut v = Vec::with_capacity(RECORD);
    v.extend_from_slice(&h.to_bytes());
    v.extend_from_slice(&work.to_be_bytes::<32>());
    v
}

fn decode_record(bytes: &[u8]) -> Result<(BlockHeader, U256), StoreError> {
    let bad = || StoreError::Io(std::io::Error::other("a damaged header record"));
    let (h, w) = bytes
        .split_at_checked(ltr_primitives::HEADER_SIZE)
        .ok_or_else(bad)?;
    let header: BlockHeader = decode(h).map_err(|_| bad())?;
    let work = U256::try_from_be_slice(w).ok_or_else(bad)?;
    Ok((header, work))
}

/// The header chain.
#[derive(Debug)]
pub struct HeaderChain {
    params: &'static Params,
    file: RecordFile,
    tip: Tip,
    recent: HashMap<BlockHash, u32>,
    /// The hashes in `recent`, lowest height first.
    recent_order: VecDeque<(u32, BlockHash)>,
    recent_limit: u32,
    /// Which headers get RandomX ([`crate::powcheck`]).
    draws: Draws,
    /// Headers found without valid proof of work.
    failed: Failed,
}

/// The ids of the last [`MAX_FAILED`] headers found without valid proof of work: a batch holding one, or building on
/// one, is refused without RandomX, so sending a chain again draws no fresh samples and costs no hashing.
#[derive(Debug, Default)]
struct Failed {
    set: HashSet<BlockHash>,
    order: VecDeque<BlockHash>,
}

impl Failed {
    fn insert(&mut self, id: BlockHash) {
        if self.set.insert(id) {
            self.order.push_back(id);
            if self.order.len() > MAX_FAILED
                && let Some(old) = self.order.pop_front()
            {
                self.set.remove(&old);
            }
        }
    }

    /// The first header of `headers` (or the parent of the first) found invalid before.
    fn hit(&self, headers: &[BlockHeader]) -> Option<BlockHash> {
        let first = headers.first()?;
        std::iter::once(first.prev_hash)
            .chain(headers.iter().map(BlockHeader::hash))
            .find(|id| self.set.contains(id))
    }
}

impl std::fmt::Debug for Draws {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::System => "Draws::System",
            Self::Seeded(_) => "Draws::Seeded",
        })
    }
}

impl HeaderChain {
    /// Open the chain in `dir`, starting it at genesis if it is new.
    pub fn open(dir: &Path, network: Network) -> Result<Self, StoreError> {
        let params = ltr_consensus::params(network);
        let path = dir.join(FILE);
        let mut file = RecordFile::open(&path, TAG, network.magic(), RECORD)?;
        let genesis = params.genesis.header;
        let genesis_work = block_work(target_from_compact(genesis.bits).unwrap_or(U256::ZERO));
        if file.is_empty() {
            file.append(&[&encode_record(&genesis, &genesis_work)])?;
        } else if decode_record(&file.read(0)?)?.0 != genesis {
            return Err(StoreError::WrongFile {
                path: path.display().to_string(),
                what: "header",
            });
        }
        let mut c = Self {
            params,
            file,
            tip: Tip {
                height: 0,
                hash: params.genesis_hash,
                work: genesis_work,
                time: genesis.time,
            },
            recent: HashMap::new(),
            recent_order: VecDeque::new(),
            recent_limit: RECENT,
            draws: Draws::System,
            failed: Failed::default(),
        };
        // Records are checked one by one; their links are checked here, from the top down, as
        // far as the recent window reaches.
        let last = c.file.len().saturating_sub(1);
        let from = last.saturating_sub(c.recent_limit);
        let mut keep = last;
        let mut prev: Option<BlockHash> = None;
        for h in (from..=last).rev() {
            let (header, _) = decode_record(&c.file.read(h)?)?;
            if prev.is_some_and(|p| p != header.hash()) {
                keep = h;
            }
            prev = Some(header.prev_hash);
        }
        if keep != last {
            tracing::warn!(from = keep, "header records that do not link were dropped");
            c.file.truncate(keep.saturating_add(1))?;
        }
        c.reload_tip()?;
        Ok(c)
    }

    /// Read the tip from the last record and rebuild the recent window.
    fn reload_tip(&mut self) -> Result<(), StoreError> {
        let height = self.file.len().saturating_sub(1);
        let (header, work) = decode_record(&self.file.read(height)?)?;
        self.tip = Tip {
            height,
            hash: header.hash(),
            work,
            time: header.time,
        };
        self.recent.clear();
        self.recent_order.clear();
        for h in height.saturating_sub(self.recent_limit.saturating_sub(1))..=height {
            let hash = decode_record(&self.file.read(h)?)?.0.hash();
            self.remember(h, hash);
        }
        Ok(())
    }

    fn remember(&mut self, height: u32, hash: BlockHash) {
        self.recent.insert(hash, height);
        self.recent_order.push_back((height, hash));
        while self.recent_order.len() > usize::try_from(self.recent_limit).unwrap_or(usize::MAX) {
            if let Some((_, old)) = self.recent_order.pop_front() {
                self.recent.remove(&old);
            }
        }
    }

    /// Draw RandomX samples from a fixed sequence (tests).
    pub fn seed_draws(&mut self, seed: u64) {
        self.draws = Draws::Seeded(seed);
    }

    /// What the client may claim about its chain at `now` ([`powcheck::Verification`]).
    pub fn verification(&self, now: u64) -> powcheck::Verification {
        powcheck::verification(self.params, now)
    }

    /// The network's parameters.
    pub const fn params(&self) -> &'static Params {
        self.params
    }

    /// The active tip.
    pub const fn tip(&self) -> Tip {
        self.tip
    }

    /// The header at `height` on the active chain with the chain's work up to it ([CHAIN-1]).
    pub fn entry_at(&mut self, height: u32) -> Result<Option<(BlockHeader, U256)>, StoreError> {
        self.record(height)
    }

    fn record(&mut self, height: u32) -> Result<Option<(BlockHeader, U256)>, StoreError> {
        if height > self.tip.height {
            return Ok(None);
        }
        decode_record(&self.file.read(height)?).map(Some)
    }

    /// The header at `height` on the active chain.
    pub fn header_at(&mut self, height: u32) -> Result<Option<BlockHeader>, StoreError> {
        Ok(self.record(height)?.map(|(h, _)| h))
    }

    /// The hash at `height` on the active chain.
    pub fn hash_at(&mut self, height: u32) -> Result<Option<BlockHash>, StoreError> {
        Ok(self.header_at(height)?.map(|h| h.hash()))
    }

    /// The height of `hash` if it is one of the last [`RECENT`] blocks of the active chain.
    pub fn height_of(&self, hash: &BlockHash) -> Option<u32> {
        self.recent.get(hash).copied()
    }

    /// A locator for `getheaders`: the tip and the 9 before it, then back in doubling steps,
    /// genesis last; each with its height.
    pub fn locator(&mut self) -> Result<Vec<(BlockHash, u32)>, StoreError> {
        self.locator_from(self.tip.height)
    }

    /// A locator as [`HeaderChain::locator`], starting at `height` (at most the tip).
    pub fn locator_from(&mut self, height: u32) -> Result<Vec<(BlockHash, u32)>, StoreError> {
        let mut out = Vec::with_capacity(32);
        let mut height = height.min(self.tip.height);
        let mut step = 1u32;
        loop {
            if let Some(h) = self.hash_at(height)? {
                out.push((h, height));
            }
            if height == 0 || out.len() >= MAX_LOCATOR - 1 {
                break;
            }
            if out.len() >= 10 {
                step = step.saturating_mul(2);
            }
            height = height.saturating_sub(step);
        }
        if out.last().map(|(_, h)| *h) != Some(0) {
            out.push((self.params.genesis_hash, 0));
        }
        Ok(out)
    }

    /// The height of `hash` on the active chain: the recent window, or a hint the store confirms.
    fn find(
        &mut self,
        hash: &BlockHash,
        hints: &[(BlockHash, u32)],
    ) -> Result<Option<u32>, StoreError> {
        if let Some(h) = self.height_of(hash) {
            return Ok(Some(h));
        }
        for (hint, h) in hints {
            if hint == hash && self.hash_at(*h)? == Some(*hash) {
                return Ok(Some(*h));
            }
        }
        Ok(None)
    }

    /// A walker standing on the active chain's block at `height`.
    fn walker_at(&mut self, height: u32) -> Result<Walker, HeaderError> {
        let (header, work) = self.record(height)?.ok_or(HeaderError::NotConnecting)?;
        let mut times = VecDeque::with_capacity(MTP_WINDOW);
        let low = height.saturating_sub(u32::try_from(MTP_WINDOW).unwrap_or(11).saturating_sub(1));
        for h in low..=height {
            if let Some(hd) = self.header_at(h)? {
                times.push_back(hd.time);
            }
        }
        let anchor_time = if height >= 1 {
            self.header_at(1)?.map_or(0, |h| h.time)
        } else {
            0
        };
        let lu = self.params.launch_until;
        let relaunch = if lu > 0 && height >= lu {
            self.header_at(lu)?.map(|h| Anchor {
                time: h.time,
                bits: h.bits,
            })
        } else {
            None
        };
        let (hl, hp) = SeedTracker::needed(self.params, height);
        let latest = self.hash_at(hl)?.ok_or(HeaderError::NotConnecting)?;
        let previous = self.hash_at(hp)?.ok_or(HeaderError::NotConnecting)?;
        Ok(Walker {
            hash: header.hash(),
            height,
            time: header.time,
            anchor_time,
            relaunch,
            times,
            work,
            seeds: SeedTracker::resume(self.params, height, latest, previous),
        })
    }

    /// What a block on top of the active tip must carry ([`NextBlock`]): what [`HeaderChain::connect`] would
    /// demand of the tip's child, from the same walk.
    pub fn next_block(&mut self) -> Result<NextBlock, HeaderError> {
        let tip = self.tip;
        let (ctx, key) = self
            .walker_at(tip.height)?
            .child(self.params)
            .ok_or(HeaderError::NotAChain)?;
        let next_seed = match self.params.next_seed_height(tip.height) {
            Some(h) => self.hash_at(h)?,
            None => None,
        };
        Ok(NextBlock {
            height: ctx.height,
            prev_hash: tip.hash,
            bits: ctx.expected_bits,
            parent_mtp: ctx.parent_mtp,
            seed: key.ok_or(HeaderError::NotAChain)?,
            next_seed,
        })
    }

    /// Replace everything above `parent` with `headers` (already checked), ending at `work`.
    fn adopt(&mut self, parent: u32, headers: &[BlockHeader]) -> Result<u32, StoreError> {
        let mut walker_work = self.record(parent)?.map_or(U256::ZERO, |(_, w)| w);
        let mut records = Vec::with_capacity(headers.len());
        for h in headers {
            let target = target_from_compact(h.bits).unwrap_or(U256::ZERO);
            walker_work = walker_work.saturating_add(block_work(target));
            records.push(encode_record(h, &walker_work));
        }
        let first = parent.saturating_add(1);
        if self.file.len() > first {
            self.file.truncate(first)?;
            while self.recent_order.back().is_some_and(|(h, _)| *h >= first) {
                if let Some((_, old)) = self.recent_order.pop_back() {
                    self.recent.remove(&old);
                }
            }
        }
        let refs: Vec<&[u8]> = records.iter().map(Vec::as_slice).collect();
        self.file.append(&refs)?;
        for (i, h) in (first..).zip(headers) {
            self.remember(i, h.hash());
        }
        let height = self.file.len().saturating_sub(1);
        let last = headers.last().copied();
        if let Some(l) = last {
            self.tip = Tip {
                height,
                hash: l.hash(),
                work: walker_work,
                time: l.time,
            };
        }
        Ok(height)
    }

    /// RandomX on the headers of `batch` at `picked`. A header that fails is remembered ([`Failed`]).
    fn check(&mut self, batch: &[Keyed], picked: &[usize]) -> Result<(), HeaderError> {
        powcheck::verify(batch, picked, self.params).map_err(|(i, e)| {
            if e.is_permanent() {
                if let Some((h, _, _)) = batch.get(i) {
                    self.failed.insert(h.hash());
                }
                HeaderError::Invalid(e)
            } else {
                HeaderError::PowUnavailable(e)
            }
        })
    }

    /// Take `headers` from a peer whose weaker branch so far is `branch`. `hints` are hashes the
    /// peer was sent in a locator, with their heights; `now` is the local time ([BLK-8]).
    pub fn connect(
        &mut self,
        headers: &[BlockHeader],
        branch: &mut Branch,
        hints: &[(BlockHash, u32)],
        now: u64,
    ) -> Result<Connected, HeaderError> {
        let Some(first) = headers.first() else {
            return Ok(Connected::Known);
        };
        for pair in headers.windows(2) {
            if let [a, b] = pair
                && b.prev_hash != a.hash()
            {
                return Err(HeaderError::NotAChain);
            }
        }
        if let Some(id) = self.failed.hit(headers) {
            *branch = Branch::default();
            return Err(HeaderError::KnownInvalid(id));
        }
        // Continuing the peer's weaker branch, if its base is still on the active chain.
        let continues = match (branch.tip(), branch.base) {
            (Some(t), Some((h, hash))) => t == first.prev_hash && self.hash_at(h)? == Some(hash),
            _ => false,
        };
        let (parent, mut walker, mut kept, new) = if continues {
            let (Some((parent, _)), Some(w)) = (branch.base, branch.walker.clone()) else {
                return Err(HeaderError::NotConnecting);
            };
            (parent, w, std::mem::take(&mut branch.headers), headers)
        } else {
            *branch = Branch::default();
            let p = self
                .find(&first.prev_hash, hints)?
                .ok_or(HeaderError::NotConnecting)?;
            // Skip what the active chain already has.
            let mut skip = 0usize;
            for (h, header) in (p.saturating_add(1)..).zip(headers) {
                if h > self.tip.height || self.hash_at(h)? != Some(header.hash()) {
                    break;
                }
                skip = skip.saturating_add(1);
            }
            let Some(rest) = headers.get(skip..).filter(|r| !r.is_empty()) else {
                return Ok(Connected::Known);
            };
            let parent = p.saturating_add(u32::try_from(skip).map_err(|_| HeaderError::NotAChain)?);
            (parent, self.walker_at(parent)?, Vec::new(), rest)
        };
        let mut keyed: Vec<Keyed> = Vec::with_capacity(new.len());
        for h in new {
            let (height, key) = walker.step(self.params, h, now)?;
            keyed.push((*h, height, key));
        }
        if parent == self.tip.height && kept.is_empty() {
            // Extending the active chain: RandomX on the window, the last day and the drawn samples
            // (docs/LIGHT.md), before anything is kept. Its keys are the chain's own: pinned.
            let picked = powcheck::select(&keyed, self.params, now, &mut self.draws);
            powcheck::pin_keys(&keyed, &picked);
            self.check(&keyed, &picked)?;
            let to = self.adopt(parent, new)?;
            return Ok(Connected::Extended {
                from: parent.saturating_add(1),
                to,
            });
        }
        if walker.work > self.tip.work {
            // A fork with more claimed work: before it replaces the active chain, RandomX on every header above the
            // fork point (and the checkpoint), never samples. Honest reorganisations are a block or two deep, under
            // the key the engine holds already. The fork's keys are not pinned: a key the engine does not hold waits
            // for its limit on other keys, a longer one for a pinned key's cache, and the headers under keys it holds
            // are checked first, so a fork without work fails before any cache is built for it. A failure bans the
            // sender (`crate::engine`) and is remembered.
            kept.extend(keyed);
            let every = powcheck::every_header(&kept, self.params);
            let (held, others) = powcheck::held_keys_first(&kept, &every);
            self.check(&kept, &held)?;
            self.check(&kept, &others)?;
            let headers: Vec<BlockHeader> = kept.iter().map(|(h, _, _)| *h).collect();
            let extends = parent == self.tip.height;
            let to = self.adopt(parent, &headers)?;
            return Ok(if extends {
                Connected::Extended {
                    from: parent.saturating_add(1),
                    to,
                }
            } else {
                Connected::Reorged { fork: parent, to }
            });
        }
        // A branch with no more claimed work than the tip: kept without RandomX (checked whole if it overtakes), so
        // it costs no hashing and no cache.
        kept.extend(keyed);
        if kept.len() > MAX_BRANCH {
            return Err(HeaderError::TooLong(MAX_BRANCH));
        }
        let base_hash = self.hash_at(parent)?.ok_or(HeaderError::NotConnecting)?;
        *branch = Branch {
            base: Some((parent, base_hash)),
            headers: kept,
            walker: Some(walker),
        };
        Ok(Connected::Weaker {
            more: headers.len() >= ltr_p2p::wire::MAX_HEADERS,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use ltr_consensus::testkit::{TestKey, build_block, mine};
    use ltr_primitives::Amount;

    const NET: Network = Network::Regtest;
    const NOW: u64 = ltr_consensus::params::TEST_GENESIS_TIME + 10_000_000;

    fn params() -> &'static Params {
        ltr_consensus::params(NET)
    }

    /// `n` headers on top of `parent` at `height`, each 600 s after the last; `tag` makes chains
    /// differ.
    fn chain_from(parent: &BlockHeader, height: u32, n: u32, tag: u8) -> Vec<BlockHeader> {
        chain_with_fakes(parent, height, n, tag, &[])
    }

    /// [`chain_from`], except that the headers at the heights in `fake` carry no proof of work: their nonce is moved
    /// until their hash misses the target ([POW-3]). Every other check passes.
    fn chain_with_fakes(
        parent: &BlockHeader,
        height: u32,
        n: u32,
        tag: u8,
        fake: &[u32],
    ) -> Vec<BlockHeader> {
        let key = TestKey::new(tag);
        let mut out = Vec::new();
        let mut prev = *parent;
        for i in 0..n {
            let h = height + i;
            let mut header = build_block(
                params(),
                &prev,
                h,
                prev.time + 600,
                &key.lock(),
                Amount::ZERO,
                vec![],
            )
            .header;
            if fake.contains(&h) {
                let target = target_from_compact(header.bits).unwrap();
                while ltr_consensus::pow::hash_meets_target(header.hash().as_hash(), target) {
                    header.nonce += 1;
                }
            }
            prev = header;
            out.push(header);
        }
        out
    }

    fn genesis() -> BlockHeader {
        params().genesis.header
    }

    fn open(dir: &Path) -> HeaderChain {
        HeaderChain::open(dir, NET).unwrap()
    }

    #[test]
    fn extends_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(dir.path());
        assert_eq!(c.tip().height, 0);
        assert_eq!(c.tip().hash, params().genesis_hash);
        let a = chain_from(&genesis(), 1, 5, 1);
        let mut b = Branch::default();
        assert_eq!(
            c.connect(&a, &mut b, &[], NOW).unwrap(),
            Connected::Extended { from: 1, to: 5 }
        );
        assert_eq!(c.tip().hash, a[4].hash());
        assert_eq!(c.hash_at(3).unwrap(), Some(a[2].hash()));
        assert_eq!(c.height_of(&a[1].hash()), Some(2));
        assert_eq!(c.connect(&a, &mut b, &[], NOW).unwrap(), Connected::Known);
        let work = c.tip().work;
        drop(c);
        let mut c = open(dir.path());
        assert_eq!(c.tip().height, 5);
        assert_eq!(c.tip().work, work);
        assert_eq!(c.header_at(5).unwrap(), Some(a[4]));
        assert_eq!(c.header_at(6).unwrap(), None);
        assert_eq!(c.height_of(&a[2].hash()), Some(3));
    }

    #[test]
    fn switches_to_more_work_and_truncates() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(dir.path());
        let a = chain_from(&genesis(), 1, 5, 1);
        c.connect(&a, &mut Branch::default(), &[], NOW).unwrap();
        let fork = chain_from(&a[1], 3, 4, 2);
        assert_eq!(
            c.connect(&fork, &mut Branch::default(), &[], NOW).unwrap(),
            Connected::Reorged { fork: 2, to: 6 }
        );
        assert_eq!(c.hash_at(3).unwrap(), Some(fork[0].hash()));
        assert_eq!(
            c.height_of(&a[2].hash()),
            None,
            "the old blocks are forgotten"
        );
        drop(c);
        let mut c = open(dir.path());
        assert_eq!(c.tip().hash, fork[3].hash());
        assert_eq!(c.hash_at(2).unwrap(), Some(a[1].hash()));
    }

    #[test]
    fn keeps_equal_work_tip_and_switches_when_the_branch_overtakes() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(dir.path());
        let a = chain_from(&genesis(), 1, 5, 1);
        c.connect(&a, &mut Branch::default(), &[], NOW).unwrap();
        let fork = chain_from(&a[1], 3, 4, 2);
        let mut b = Branch::default();
        assert_eq!(
            c.connect(&fork[..3], &mut b, &[], NOW).unwrap(),
            Connected::Weaker { more: false }
        );
        assert_eq!(c.tip().hash, a[4].hash(), "equal work keeps the tip");
        assert_eq!(b.len(), 3);
        assert_eq!(
            c.connect(&fork[3..], &mut b, &[], NOW).unwrap(),
            Connected::Reorged { fork: 2, to: 6 }
        );
        assert!(b.is_empty());
        assert_eq!(c.tip().hash, fork[3].hash());
    }

    #[test]
    fn a_fork_of_headers_without_work_under_a_real_work_tail_is_refused() {
        // Security review D, H1, on regtest: the honest chain has 40 blocks; an attacker's fork from block 30 carries
        // 10 headers without proof of work under 6 mined for real (the window). 16 headers against 10: it claims more
        // work. Sampled at ln(10^6)/144 ≈ 9.6 % each, the 10 fake headers all escaped about one try in three.
        let a = chain_from(&genesis(), 1, 40, 1);
        let fakes: Vec<u32> = (31..=40).collect();
        let fork = chain_with_fakes(&a[29], 31, 16, 2, &fakes);
        for seed in 0..20 {
            let dir = tempfile::tempdir().unwrap();
            let mut c = open(dir.path());
            c.seed_draws(seed);
            c.connect(&a, &mut Branch::default(), &[], NOW).unwrap();
            let got = c.connect(&fork, &mut Branch::default(), &[], NOW);
            assert!(
                matches!(
                    got,
                    Err(HeaderError::Invalid(ConsensusError::InsufficientWork))
                ),
                "seed {seed}: {got:?}"
            );
            assert_eq!(c.tip().hash, a[39].hash(), "seed {seed}");
        }
    }

    #[test]
    fn a_client_that_was_away_checks_every_header_of_the_last_day() {
        // The same fork offered to a client whose tip is the fork point (offline while the fork was made): it extends
        // the client's chain, so it is not a reorganisation, and the honest chain, when it comes, claims less work.
        // Every header of the last day is checked when extending, whatever the draws.
        let a = chain_from(&genesis(), 1, 30, 1);
        let fakes: Vec<u32> = (31..=40).collect();
        let ext = chain_with_fakes(&a[29], 31, 16, 2, &fakes);
        let now = ext[15].time + 600;
        for seed in 0..20 {
            let dir = tempfile::tempdir().unwrap();
            let mut c = open(dir.path());
            c.seed_draws(seed);
            c.connect(&a, &mut Branch::default(), &[], now).unwrap();
            let got = c.connect(&ext, &mut Branch::default(), &[], now);
            assert!(
                matches!(
                    got,
                    Err(HeaderError::Invalid(ConsensusError::InsufficientWork))
                ),
                "seed {seed}: {got:?}"
            );
            assert_eq!(c.tip().hash, a[29].hash(), "seed {seed}");
        }
    }

    #[test]
    fn a_weaker_branch_costs_no_randomx() {
        // Security review D, M1: a branch with no more claimed work than the tip is kept without RandomX, so a peer's
        // branch can neither have a cache built for its keys nor evict the active chain's. Blocks 73 to 80 are keyed
        // by block 64's id ([POW-2]), on a chain only this test makes (tag 96), and the engine can hash nothing under
        // it here.
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(dir.path());
        let a = chain_from(&genesis(), 1, 80, 96);
        c.connect(&a, &mut Branch::default(), &[], NOW).unwrap();
        let key = a[63].hash();
        ltr_consensus::testkit::hold_key_busy(key, true);
        let fork = chain_from(&a[74], 76, 4, 95);
        let got = c.connect(&fork, &mut Branch::default(), &[], NOW);
        ltr_consensus::testkit::hold_key_busy(key, false);
        assert_eq!(got.unwrap(), Connected::Weaker { more: false });
        assert_eq!(c.tip().hash, a[79].hash());
    }

    #[test]
    fn a_branch_kept_unchecked_is_checked_in_full_when_it_overtakes() {
        // The fork of `a_fork_of_headers_without_work_under_a_real_work_tail_is_refused` in two batches: the 10
        // headers without work have the tip's claimed work and are
        // kept without RandomX; the 6 real ones make the branch the chain with more work, and it is checked whole.
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(dir.path());
        let a = chain_from(&genesis(), 1, 40, 1);
        let fakes: Vec<u32> = (31..=40).collect();
        let fork = chain_with_fakes(&a[29], 31, 16, 2, &fakes);
        c.connect(&a, &mut Branch::default(), &[], NOW).unwrap();
        let mut b = Branch::default();
        assert_eq!(
            c.connect(&fork[..10], &mut b, &[], NOW).unwrap(),
            Connected::Weaker { more: false }
        );
        let got = c.connect(&fork[10..], &mut b, &[], NOW);
        assert!(
            matches!(
                got,
                Err(HeaderError::Invalid(ConsensusError::InsufficientWork))
            ),
            "{got:?}"
        );
        assert_eq!(c.tip().hash, a[39].hash());
    }

    #[test]
    fn an_honest_reorg_of_one_or_two_blocks_still_switches() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(dir.path());
        let a = chain_from(&genesis(), 1, 40, 1);
        c.connect(&a, &mut Branch::default(), &[], NOW).unwrap();
        // Another block at the tip's height, then one on it: one block replaced.
        let one = chain_from(&a[38], 40, 2, 2);
        assert_eq!(
            c.connect(&one, &mut Branch::default(), &[], NOW).unwrap(),
            Connected::Reorged { fork: 39, to: 41 }
        );
        // Back to the first side over two blocks.
        let two = chain_from(&a[38], 40, 3, 3);
        assert_eq!(
            c.connect(&two, &mut Branch::default(), &[], NOW).unwrap(),
            Connected::Reorged { fork: 39, to: 42 }
        );
        assert_eq!(c.tip().hash, two[2].hash());
    }

    #[test]
    fn a_fork_below_the_recent_window_connects_by_a_checked_hint() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(dir.path());
        c.recent_limit = 2;
        let a = chain_from(&genesis(), 1, 5, 1);
        c.connect(&a, &mut Branch::default(), &[], NOW).unwrap();
        assert_eq!(c.height_of(&a[1].hash()), None, "outside the window");
        let fork = chain_from(&a[1], 3, 4, 2);
        assert!(matches!(
            c.connect(&fork, &mut Branch::default(), &[], NOW),
            Err(HeaderError::NotConnecting)
        ));
        // A hint is checked against the store: the wrong height is no help.
        assert!(matches!(
            c.connect(&fork, &mut Branch::default(), &[(a[1].hash(), 3)], NOW),
            Err(HeaderError::NotConnecting)
        ));
        assert_eq!(
            c.connect(&fork, &mut Branch::default(), &[(a[1].hash(), 2)], NOW)
                .unwrap(),
            Connected::Reorged { fork: 2, to: 6 }
        );
    }

    #[test]
    fn invalid_headers_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(dir.path());
        let a = chain_from(&genesis(), 1, 2, 1);
        c.connect(&a, &mut Branch::default(), &[], NOW).unwrap();
        let mut next = chain_from(&a[1], 3, 1, 1)[0];
        // Bits other than regtest's fixed ones ([DIFF-1]), with valid proof of work for them.
        let mut wrong_bits = next;
        wrong_bits.bits = 0x207F_FFFE;
        let mut blk = ltr_primitives::Block {
            header: wrong_bits,
            txs: vec![],
        };
        mine(&mut blk);
        assert!(matches!(
            c.connect(&[blk.header], &mut Branch::default(), &[], NOW),
            Err(HeaderError::Invalid(ConsensusError::WrongBits { .. }))
        ));
        // No proof of work ([POW-3]).
        let target = target_from_compact(next.bits).unwrap();
        while ltr_consensus::pow::hash_meets_target(next.hash().as_hash(), target) {
            next.nonce += 1;
        }
        assert!(matches!(
            c.connect(&[next], &mut Branch::default(), &[], NOW),
            Err(HeaderError::Invalid(ConsensusError::InsufficientWork))
        ));
        // Time at or before the median time past ([BLK-7]).
        let mut old = chain_from(&a[1], 3, 1, 1)[0];
        old.time = a[0].time;
        let mut blk = ltr_primitives::Block {
            header: old,
            txs: vec![],
        };
        mine(&mut blk);
        assert!(matches!(
            c.connect(&[blk.header], &mut Branch::default(), &[], NOW),
            Err(HeaderError::Invalid(ConsensusError::TimeTooOld { .. }))
        ));
        // Too far ahead of now ([BLK-8]): maybe valid later, so not a ban.
        let late = chain_from(&a[1], 3, 1, 1);
        assert!(matches!(
            c.connect(&late, &mut Branch::default(), &[], late[0].time - 3 * 3600),
            Err(HeaderError::TooNew(_))
        ));
        assert_eq!(c.tip().height, 2, "nothing was stored");
    }

    #[test]
    fn not_connecting_and_not_a_chain() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(dir.path());
        let a = chain_from(&genesis(), 1, 4, 1);
        assert!(matches!(
            c.connect(&a[2..], &mut Branch::default(), &[], NOW),
            Err(HeaderError::NotConnecting)
        ));
        assert!(matches!(
            c.connect(&[a[0], a[2]], &mut Branch::default(), &[], NOW),
            Err(HeaderError::NotAChain)
        ));
    }

    #[test]
    fn locator_shape() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(dir.path());
        let a = chain_from(&genesis(), 1, 30, 1);
        c.connect(&a, &mut Branch::default(), &[], NOW).unwrap();
        let heights: Vec<u32> = c.locator().unwrap().iter().map(|(_, h)| *h).collect();
        let mut want: Vec<u32> = (21..=30).rev().collect();
        want.extend([19, 15, 7, 0]);
        assert_eq!(heights, want);
        let loc = c.locator().unwrap();
        assert_eq!(loc[0].0, a[29].hash());
        assert_eq!(loc.last().unwrap().0, params().genesis_hash);
    }

    #[test]
    fn next_block_is_what_connect_demands_of_the_tip_s_child_across_a_key_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = open(dir.path());
        let p = params();
        let payee = TestKey::new(3).lock();
        let mut held = vec![genesis()];
        for i in 0..80u32 {
            let nb = c.next_block().unwrap();
            let tip = c.tip();
            let parent = *held.last().unwrap();
            assert_eq!((nb.height, nb.prev_hash), (tip.height + 1, tip.hash));
            assert_eq!(nb.bits, p.pow_limit_bits, "regtest does not retarget");
            let times: Vec<u64> = held.iter().map(|h| h.time).collect();
            assert_eq!(nb.parent_mtp, median_time_past(&times));
            // [POW-2]: the id at the seed height; regtest's key changes at 73 (epoch 64, lag 8),
            // and the next key is known from block 64 to block 71.
            let seed_at = p.seed_height(nb.height) as usize;
            assert_eq!(nb.seed, held[seed_at].hash(), "height {}", nb.height);
            let next = p
                .next_seed_height(tip.height)
                .map(|h| held[h as usize].hash());
            assert_eq!(nb.next_seed, next, "height {}", nb.height);
            if nb.height == 73 {
                assert_ne!(nb.seed, p.genesis_hash);
            }
            if nb.height == 66 {
                assert!(nb.next_seed.is_some());
            }
            // Its time: the earliest it allows on every other block, so the median matters.
            let time = if i % 2 == 0 {
                nb.parent_mtp + 1
            } else {
                parent.time + 600
            };
            let early = build_block(
                p,
                &parent,
                nb.height,
                nb.parent_mtp,
                &payee,
                Amount::ZERO,
                vec![],
            );
            assert!(matches!(
                c.connect(&[early.header], &mut Branch::default(), &[], NOW),
                Err(HeaderError::Invalid(ConsensusError::TimeTooOld { .. }))
            ));
            let child = build_block(p, &parent, nb.height, time, &payee, Amount::ZERO, vec![]);
            assert_eq!(child.header.bits, nb.bits);
            assert_eq!(
                c.connect(&[child.header], &mut Branch::default(), &[], NOW)
                    .unwrap(),
                Connected::Extended {
                    from: nb.height,
                    to: nb.height
                }
            );
            held.push(child.header);
        }
    }

    #[test]
    fn next_block_bits_follow_asert_from_block_1_on_the_testnet() {
        // [DIFF-1] where it retargets: the testnet (30 s blocks, 1,800 s half-life), anchored at
        // block 1. Each header carries the bits `next_block` gives, checked against the formula
        // with the anchor taken by hand, and the chain takes it.
        let net = Network::Devnet;
        let p = ltr_consensus::params(net);
        let dir = tempfile::tempdir().unwrap();
        let mut c = HeaderChain::open(dir.path(), net).unwrap();
        let payee = TestKey::new(4).lock();
        let start = ltr_consensus::params::TEST_GENESIS_TIME + 1_000;
        let now = start + 1_000_000;
        let gaps = [10u64, 90, 31, 7, 200, 45, 30, 1, 120, 60];
        let mut parent = p.genesis.header;
        let mut anchor_time = 0;
        let mut seen = HashSet::new();
        for i in 0..30usize {
            let nb = c.next_block().unwrap();
            let want = if nb.height == 1 {
                p.genesis.header.bits
            } else {
                next_bits(
                    p,
                    nb.height - 1,
                    parent.time,
                    Anchor {
                        time: anchor_time,
                        bits: p.genesis.header.bits,
                    },
                )
            };
            assert_eq!(nb.bits, want, "height {}", nb.height);
            seen.insert(nb.bits);
            let time = if i == 0 {
                start
            } else {
                parent.time + gaps[i % gaps.len()]
            };
            let mut b = build_block(p, &parent, nb.height, time, &payee, Amount::ZERO, vec![]);
            b.header.bits = nb.bits;
            mine(&mut b);
            assert_eq!(
                c.connect(&[b.header], &mut Branch::default(), &[], now)
                    .unwrap(),
                Connected::Extended {
                    from: nb.height,
                    to: nb.height
                }
            );
            if nb.height == 1 {
                anchor_time = time;
            }
            parent = b.header;
        }
        assert!(seen.len() >= 3, "the difficulty moved: {seen:?}");
    }
}
