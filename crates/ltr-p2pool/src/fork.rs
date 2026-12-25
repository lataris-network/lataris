//! Which share chain a node follows when two of them part below what it keeps (§5.5).
//!
//! Each is worth its work per main block now. A share counts at its main parent, a block of the node's active main
//! chain: no header can be hashed before the block it names exists, so nobody can make work for a time that is over.
//! `N` is the number of main blocks in which a window of shares comes. The worth of a chain is the larger of its mean
//! over the last `N` main blocks and over the last `2N`; so what is shown is at least as new as what is paid for.
//!
//! For its own chain a node also remembers what it was worth before ([`Past`]). While the pool pauses, its chain is
//! worth less with every main block, and a private chain made in the pause with few machines would soon be worth more.
//! So any earlier stretch of `N` main blocks still counts, for its work divided by the windows since it began. A node
//! that joins, or was away for more than `2N` main blocks, has seen nothing of it and takes what it is shown.
//!
//! A node goes over only to a chain that is worth more than its own by the first measure alone. That worth therefore
//! rises with each change, and no set of chains can lead a node round in a circle.

use std::collections::{BTreeMap, HashMap, VecDeque};

use ltr_consensus::pow::U512;
use ltr_crypto::sha256d;
use ltr_primitives::encode::Reader;
use ltr_primitives::{BlockHash, DecodeError, Network};

use crate::chain::ShareChain;
use crate::main_chain::MainTip;
use crate::params::ChainParams;

/// How many parts of `N` main blocks a remembered stretch is made of.
const PARTS: u32 = 12;
/// How many windows back a node remembers: after that a stretch counts for less than a hundredth.
const REMEMBERED: usize = 100;
/// Work is remembered once so many main blocks are above it: later shares name newer main parents (§5.7, rule 3).
const SETTLED: u32 = 12;
/// How far below the last known block the main chain is read again, the first time.
const OVERLAP: u32 = 12;
/// The remembered work's file: its tag, with the format's version.
const TAG: [u8; 8] = *b"LTRPFRK1";

/// `N`: how many main blocks come in the time of a window of shares: 720 on main, 1,440 on the testnet.
pub fn main_window(chain: &ChainParams, network: Network) -> u32 {
    let spacing = ltr_consensus::params(network).target_spacing.max(1);
    let seconds = u64::from(chain.window) * u64::from(chain.spacing);
    u32::try_from(seconds / spacing).unwrap_or(u32::MAX).max(1)
}

/// The ids of the main chain's last blocks: whether a share's main parent is one of them, and at which height.
#[derive(Debug, Default)]
pub struct ActiveMain {
    first: u32,
    ids: VecDeque<BlockHash>,
    at: HashMap<BlockHash, u32>,
    /// How much further down to read, after a reorganisation.
    deeper: u32,
}

impl ActiveMain {
    /// The height of `id` if it is on the active chain, among the blocks known here.
    pub fn height(&self, id: &BlockHash) -> Option<u32> {
        self.at.get(id).copied()
    }

    fn top(&self) -> Option<u32> {
        let len = u32::try_from(self.ids.len()).ok()?;
        (self.first + len).checked_sub(1).filter(|_| len > 0)
    }

    /// Whether every block from `from` to `tip` is known.
    pub fn covers(&self, from: u32, tip: &MainTip) -> bool {
        self.first <= from && self.top() == Some(tip.height) && self.ids.back() == Some(&tip.hash)
    }

    /// The height to read on from so that `from` to `tip` are known; `None` if they are.
    pub fn next(&mut self, from: u32, tip: &MainTip) -> Option<u32> {
        if self.covers(from, tip) {
            return None;
        }
        match self.top() {
            Some(top) if self.first <= from && from <= top => {
                let back = OVERLAP.saturating_add(self.deeper);
                Some(top.min(tip.height).saturating_sub(back).max(from))
            }
            _ => {
                self.cut(0);
                Some(from)
            }
        }
    }

    /// The blocks of the active chain from height `from` up, as the main chain gave them.
    pub fn put(&mut self, from: u32, ids: &[BlockHash]) {
        let Some(lowest) = ids.first() else {
            return;
        };
        if let Some(top) = self.top() {
            if from < self.first || from > top {
                return;
            }
            let known = self.ids.get((from - self.first) as usize);
            if known != Some(lowest) {
                // The chain has changed below: read further down next time.
                self.deeper = self.deeper.saturating_mul(2).max(OVERLAP);
                self.cut(from);
                return;
            }
        }
        self.cut(from);
        self.deeper = 0;
        if self.ids.is_empty() {
            self.first = from;
        }
        for (id, height) in ids.iter().zip(from..) {
            self.ids.push_back(*id);
            self.at.insert(*id, height);
        }
    }

    /// Forget the blocks from `from` up.
    fn cut(&mut self, from: u32) {
        while self.top().is_some_and(|t| t >= from) {
            if let Some(id) = self.ids.pop_back() {
                self.at.remove(&id);
            }
        }
    }

    /// Forget the blocks below `from`.
    pub fn forget_below(&mut self, from: u32) {
        while self.first < from
            && let Some(id) = self.ids.pop_front()
        {
            self.at.remove(&id);
            self.first += 1;
        }
    }
}

/// Work by the height of the main parent.
pub type WorkByMain = BTreeMap<u32, U512>;

/// What a chain is worth: its work in the last `n` main blocks twice, or in the last `2n` once, whichever is more.
pub fn worth(work: &WorkByMain, tip: u32, n: u32) -> U512 {
    let since = |blocks: u32| {
        let from = tip.saturating_add(1).saturating_sub(blocks);
        work.range(from..=tip.max(from))
            .fold(U512::ZERO, |sum, (_, w)| sum.saturating_add(*w))
    };
    let last = since(n);
    last.saturating_add(last).max(since(n.saturating_mul(2)))
}

/// What a node remembers of its own chain's work, for longer than it keeps the shares; and how far it has followed the
/// main chain, by which it knows whether it was away.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Past {
    /// The last main height this node followed; 0: none yet.
    followed: u32,
    /// The number of the first part, and the work of each.
    first: u32,
    work: VecDeque<U512>,
}

impl Past {
    fn part(n: u32) -> u32 {
        (n / PARTS).max(1)
    }

    /// The node's main chain is at `tip` and not behind. Whether the node was away until now: it had missed more than
    /// two windows, or this is its first look; then it remembers nothing.
    pub fn follow(&mut self, tip: u32, n: u32) -> bool {
        let away = self.followed == 0 || tip > self.followed.saturating_add(n.saturating_mul(2));
        if away {
            self.forget();
        }
        self.followed = tip.max(1);
        away
    }

    /// Forget the work: it was another chain's, or this node was away.
    pub fn forget(&mut self) {
        self.work.clear();
    }

    /// Remember the work of the chain the node follows. `work` is complete for main parents from `lowest` up.
    pub fn remember(&mut self, work: &WorkByMain, lowest: u32, tip: u32, n: u32) {
        let part = Self::part(n);
        let from = lowest.max(tip.saturating_add(1).saturating_sub(n.saturating_mul(2)));
        let end = (tip.saturating_add(1).saturating_sub(SETTLED)) / part;
        for i in from.div_ceil(part)..end {
            let sum = work
                .range(i * part..(i + 1) * part)
                .fold(U512::ZERO, |sum, (_, w)| sum.saturating_add(*w));
            if self.work.is_empty() {
                self.first = i;
            }
            let Some(at) = i.checked_sub(self.first).map(|at| at as usize) else {
                continue;
            };
            if self.work.len() <= at {
                self.work.resize(at + 1, U512::ZERO);
            }
            if let Some(w) = self.work.get_mut(at) {
                *w = sum;
            }
        }
        while self.work.len() > REMEMBERED * PARTS as usize {
            self.work.pop_front();
            self.first += 1;
        }
    }

    /// The most that any remembered stretch of `n` main blocks, over for at least `n` more, is still worth: its work
    /// divided by the windows since it began, in the measure of [`worth`].
    pub fn worth(&self, tip: u32, n: u32) -> U512 {
        let part = Self::part(n);
        let parts = (n / part).max(1) as usize;
        let mut most = U512::ZERO;
        for (i, first) in (0..self.work.len()).zip(self.first..) {
            let begin = first.saturating_mul(part);
            let after = begin.saturating_add(n);
            if after.saturating_add(n) > tip.saturating_add(1) {
                break;
            }
            let stretch = self.work.range(i..self.work.len().min(i + parts));
            let sum = stretch.fold(U512::ZERO, |sum, w| sum.saturating_add(*w));
            let blocks = tip.saturating_add(1) - begin;
            let now = sum.saturating_mul(U512::from(n).saturating_mul(U512::from(2)))
                / U512::from(blocks);
            most = most.max(now);
        }
        most
    }

    /// How many parts are remembered: at most 1,200.
    pub fn len(&self) -> usize {
        self.work.len()
    }

    /// Whether nothing is remembered.
    pub fn is_empty(&self) -> bool {
        self.work.is_empty()
    }

    /// For the disk, with the chain and the share it belongs to.
    pub fn serialize(&self, chain: &ShareChain) -> Vec<u8> {
        let mut out = TAG.to_vec();
        out.extend_from_slice(chain.chain_id().as_bytes());
        out.extend_from_slice(chain.best().as_bytes());
        out.extend_from_slice(&self.followed.to_le_bytes());
        out.extend_from_slice(&self.first.to_le_bytes());
        for w in &self.work {
            out.extend_from_slice(&w.to_le_bytes::<64>());
        }
        out.extend_from_slice(sha256d(&out).as_bytes());
        out
    }

    /// What [`Past::serialize`] wrote, if it belongs to `chain`: if that has the share that was the best then.
    pub fn deserialize(bytes: &[u8], chain: &ShareChain) -> Option<Self> {
        let (told, check) = bytes.split_last_chunk::<32>()?;
        if sha256d(told).as_bytes() != check {
            return None;
        }
        let read = || -> Result<(Self, crate::ShareId), DecodeError> {
            let mut r = Reader::new(told);
            let tag = r.array::<8>()?;
            let id = r.array::<32>()?;
            if tag != TAG || id != *chain.chain_id().as_bytes() {
                return Err(DecodeError::Invalid("tag"));
            }
            let best = ltr_crypto::Hash256::from_bytes(r.array::<32>()?);
            let (followed, first) = (r.u32()?, r.u32()?);
            let mut work = VecDeque::new();
            while r.remaining() > 0 && work.len() < REMEMBERED * PARTS as usize {
                work.push_back(U512::from_le_bytes(r.array::<64>()?));
            }
            r.finish()?;
            Ok((
                Self {
                    followed,
                    first,
                    work,
                },
                best,
            ))
        };
        let (past, best) = read().ok()?;
        chain.height(&best).is_some().then_some(past)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::cast_possible_truncation)]
mod tests {
    use super::*;

    const N: u32 = 720;

    /// The same work at every main height from `from` to `to`.
    fn steady(from: u32, to: u32, w: u64) -> WorkByMain {
        (from..=to).map(|h| (h, U512::from(w))).collect()
    }

    fn id(h: u32, branch: u8) -> BlockHash {
        BlockHash(ltr_crypto::sha256(
            &[&h.to_le_bytes()[..], &[branch]].concat(),
        ))
    }

    fn ids(from: u32, to: u32, branch: u8) -> Vec<BlockHash> {
        (from..=to).map(|h| id(h, branch)).collect()
    }

    fn tip(h: u32, branch: u8) -> MainTip {
        MainTip {
            hash: id(h, branch),
            height: h,
            time: 0,
        }
    }

    #[test]
    fn a_window_of_shares_comes_in_720_main_blocks_and_1440_of_the_testnets() {
        let p = ChainParams::testnet();
        assert_eq!(main_window(&p, Network::Main), 720);
        assert_eq!(main_window(&p, Network::Devnet), 1_440);
    }

    #[test]
    fn a_chain_is_worth_its_work_a_main_block_over_one_window_or_two() {
        // All the time the same: both means agree.
        let w = steady(0, 10_000, 100);
        assert_eq!(worth(&w, 10_000, N), U512::from(2 * 720 * 100));
        // Twice the rate in the last window alone.
        let mut grown = steady(0, 9_280, 100);
        grown.extend(steady(9_281, 10_000, 200));
        assert_eq!(worth(&grown, 10_000, N), U512::from(2 * 720 * 200));
        // Nothing in the last window: what is in the one before it counts half.
        assert_eq!(
            worth(&steady(0, 9_280, 100), 10_000, N),
            U512::from(720 * 100)
        );
        // Nothing in the last two, and nothing that names a block above the tip.
        assert_eq!(worth(&steady(0, 8_560, 100), 10_000, N), U512::ZERO);
        assert_eq!(worth(&steady(10_001, 10_100, 100), 10_000, N), U512::ZERO);
    }

    /// The smallest rate of a private chain, in thousandths of the pool's, that is worth more than the pool's own chain
    /// `pause` main blocks after its last share.
    fn needed(pause: u32, remembers: bool) -> u64 {
        let end = 20_000;
        let own = steady(0, end, 1_000);
        let mut past = Past::default();
        past.follow(end, N);
        past.remember(&own, 0, end, N);
        let tip = end + pause;
        past.remember(&own, end - 2 * N, tip, N);
        let mine = worth(&own, tip, N).max(if remembers {
            past.worth(tip, N)
        } else {
            U512::ZERO
        });
        (0..=1_000)
            .find(|r| worth(&steady(0, tip, *r), tip, N) > mine)
            .unwrap_or(1_001)
    }

    #[test]
    fn in_a_pause_a_running_node_still_asks_for_a_good_part_of_the_pools_rate() {
        // 6, 12, 18, 24 and 48 hours. Stretches begin at multiples of 60 main blocks, and the last hour is not in them yet:
        // hence a little less than 40, 33.3 and 20 %.
        let running: Vec<u64> = [360, 720, 1_080, 1_440, 2_880]
            .iter()
            .map(|p| needed(*p, true))
            .collect();
        assert_eq!(running, [751, 501, 396, 331, 199]);
        // A node that joins then sees only the last two windows.
        let joins: Vec<u64> = [360, 720, 1_080, 1_440, 2_880]
            .iter()
            .map(|p| needed(*p, false))
            .collect();
        assert_eq!(joins, [751, 501, 251, 1, 1]);
    }

    #[test]
    fn the_first_shares_after_a_pause_do_not_lower_what_the_past_is_worth() {
        // 12 hours of nothing, then a few light shares: the comparison does not start over with them.
        let (end, back) = (20_000, 20_720);
        let mut own = steady(0, end, 1_000);
        let mut past = Past::default();
        past.follow(end, N);
        past.remember(&own, 0, end, N);
        for tip in back..back + 60 {
            own.insert(tip, U512::from(1));
            past.remember(&own, end - 2 * N, tip, N);
            let mine = worth(&own, tip, N).max(past.worth(tip, N));
            let private = |r| worth(&steady(0, tip, r), tip, N);
            assert!(private(470) <= mine, "at {tip}");
        }
    }

    #[test]
    fn no_set_of_chains_leads_a_node_round_in_a_circle() {
        const N: u32 = 24;
        // Three chains of a random past each, shown to a node again and again in turn while the main chain stands: it
        // goes over twice at most. (With a start of the comparison that depends on the pair, 1 of 250 such sets of three
        // led it round without end, scripts/p2pool_sim.)
        let mut rng = ltr_p2p::util::Rng::from_seed(20_261_220);
        let tip = 10 * N;
        for _ in 0..2_000 {
            let chains: Vec<WorkByMain> = (0..3)
                .map(|_| {
                    let mut rate = 0;
                    (0..=tip)
                        .map(|h| {
                            if h % 12 == 0 {
                                rate = [0, 1, 30, 100, 1_000][(rng.next_u64() % 5) as usize];
                            }
                            (h, U512::from(rate))
                        })
                        .collect()
                })
                .collect();
            let mut past = Past::default();
            past.remember(&chains[0], 0, tip, N);
            let (mut at, mut went) = (0, 0);
            for shown in [1, 2, 0].iter().cycle().take(12) {
                let own = worth(&chains[at], tip, N).max(past.worth(tip, N));
                if *shown != at && worth(&chains[*shown], tip, N) > own {
                    (at, went) = (*shown, went + 1);
                    past.forget();
                }
            }
            assert!(went <= 2, "{went} changes");
        }
    }

    #[test]
    fn what_is_remembered_has_a_bound_and_outlives_the_shares() {
        const N: u32 = 120;
        let mut past = Past::default();
        let mut tip = 0;
        while tip < 200 * N {
            tip += 10;
            // Only the last two windows are ever there to be counted.
            let w = steady(tip.saturating_sub(2 * N), tip, 1);
            past.remember(&w, tip.saturating_sub(2 * N), tip, N);
        }
        assert_eq!(past.len(), 1_200);
        assert_eq!(past.first * 10 + 1_200 * 10, tip - 20);
        // Ten windows later the last stretch began 11 windows, two parts and a block ago.
        assert_eq!(
            past.worth(tip + 10 * N, N),
            U512::from(2 * 120 * 120 / (11 * 120 + 21))
        );
    }

    #[test]
    fn a_node_was_away_when_it_missed_more_than_two_windows() {
        let mut past = Past::default();
        assert!(past.follow(5_000, N), "its first look");
        past.remember(&steady(0, 5_000, 1), 0, 5_000, N);
        assert!(!past.follow(5_001, N));
        assert!(!past.follow(5_001 + 2 * N, N) && !past.is_empty());
        assert!(past.follow(5_002 + 4 * N, N) && past.is_empty());
    }

    #[test]
    fn the_main_chain_is_read_in_pieces_and_again_below_a_reorganisation() {
        let mut a = ActiveMain::default();
        let read = |a: &mut ActiveMain, from: u32, tip: &MainTip, chain: &dyn Fn(u32) -> u8| {
            let mut reads = 0;
            while let Some(at) = a.next(from, tip) {
                let to = tip.height.min(at + 63);
                let ids: Vec<_> = (at..=to).map(|h| id(h, chain(h))).collect();
                a.put(at, &ids);
                reads += 1;
                assert!(reads < 100, "it never ends");
            }
            reads
        };
        assert!(read(&mut a, 100, &tip(400, 0), &|_| 0) <= 6);
        assert_eq!(a.height(&id(100, 0)), Some(100));
        assert_eq!(a.height(&id(99, 0)), None);
        assert_eq!(read(&mut a, 101, &tip(401, 0), &|_| 0), 1);
        // 100 blocks are replaced.
        let fork = |h| u8::from(h > 301);
        assert!(read(&mut a, 101, &tip(402, 1), &fork) <= 8);
        assert_eq!(a.height(&id(301, 0)), Some(301));
        assert_eq!(a.height(&id(302, 0)), None);
        assert_eq!(a.height(&id(302, 1)), Some(302));
        // Everything is, and the chain is shorter than it was.
        assert!(read(&mut a, 101, &tip(390, 2), &|_| 2) <= 12);
        assert!((101..=390).all(|h| a.height(&id(h, 2)) == Some(h)));
        assert_eq!(a.at.len(), 290);
        a.forget_below(200);
        assert_eq!((a.at.len(), a.height(&id(199, 2))), (191, None));
        // An answer that comes too late, or is empty, changes nothing.
        a.put(500, &ids(500, 501, 0));
        a.put(100, &ids(100, 101, 0));
        a.put(300, &[]);
        assert!(a.covers(200, &tip(390, 2)));
    }

    #[test]
    fn the_past_is_kept_on_disk_with_the_chain_it_belongs_to() {
        let genesis = ltr_consensus::params(Network::Devnet).genesis_hash;
        let chain = ShareChain::new(ChainParams::testnet(), &genesis);
        let mut past = Past::default();
        past.follow(5_000, N);
        past.remember(&steady(0, 5_000, 7), 0, 5_000, N);
        let bytes = past.serialize(&chain);
        assert_eq!(Past::deserialize(&bytes, &chain), Some(past));
        for i in 0..bytes.len() {
            let mut bad = bytes.clone();
            bad[i] ^= 1;
            assert_eq!(Past::deserialize(&bad, &chain), None, "byte {i}");
        }
        assert_eq!(Past::deserialize(&bytes[..40], &chain), None);
        let main = ltr_consensus::params(Network::Main).genesis_hash;
        let other = ShareChain::new(ChainParams::testnet(), &main);
        assert_eq!(Past::deserialize(&bytes, &other), None);
    }
}
