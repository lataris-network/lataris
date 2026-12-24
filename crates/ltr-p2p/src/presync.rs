//! Header pre-sync ([P2P-19]): one peer's low-work header chain, checked but not stored, then
//! downloaded again and checked against commitments before it is stored.
//!
//! RandomX ([POW-3]) costs milliseconds a header, so the first pass checks the proof of work of a
//! salted sample (one header in 32, [`Secret::samples`]) and of each message's last header, while
//! every cheap check and every commitment still covers every header; the redownload, whose headers
//! are the ones stored, checks the proof of work of every header. Each message's hashes are
//! computed on every core before the walk ([`HeaderWalker::preverify`]).

use std::collections::VecDeque;

use ltr_chain::{ChainError, HeaderWalker, PowCheck};
use ltr_consensus::ConsensusError;
use ltr_consensus::pow::U256;
use ltr_crypto::{Tag, tagged_hash};
use ltr_primitives::{BlockHash, BlockHeader};

/// One commitment bit for every this many headers.
pub const COMMITMENT_PERIOD: u32 = 600;
/// Most redownloaded headers held before the chain reaches the threshold (24 commitments).
pub const REDOWNLOAD_BUFFER: usize = 14_400;

/// The node's secret for commitments: a salt and the height offset, random per node.
#[derive(Clone, Copy, Debug)]
pub struct Secret {
    salt: [u8; 32],
    offset: u32,
    period: u32,
}

impl Secret {
    /// A secret with one commitment every `period` headers (600 except in tests).
    pub fn new(salt: [u8; 32], offset: u32, period: u32) -> Self {
        let period = period.max(1);
        Self {
            salt,
            offset: offset % period,
            period,
        }
    }

    /// Whether the pre-sync phase checks the RandomX proof of work of the header `hash` ([P2P-19]): the low 5 bits
    /// of `TaggedHash("LTR/presync", salt ‖ hash ‖ 0x01)` are 0, one header in 32 on average, which a peer cannot
    /// predict. (The redownload checks every header.)
    pub fn samples(&self, hash: &BlockHash) -> bool {
        let mut msg = [0u8; 65];
        msg[..32].copy_from_slice(&self.salt);
        msg[32..64].copy_from_slice(hash.0.as_bytes());
        msg[64] = 1;
        tagged_hash(Tag::Presync, &msg).as_bytes()[0].trailing_zeros() >= 5
    }

    /// The commitment bit for the header `hash` at `height`, if that height carries one.
    pub fn bit(&self, height: u32, hash: &BlockHash) -> Option<bool> {
        if height % self.period != self.offset {
            return None;
        }
        let mut msg = [0u8; 64];
        msg[..32].copy_from_slice(&self.salt);
        msg[32..].copy_from_slice(hash.0.as_bytes());
        Some(tagged_hash(Tag::Presync, &msg).as_bytes()[0] & 1 == 1)
    }
}

/// Where a pre-sync is.
pub enum Phase {
    /// Checking the chain the first time, keeping commitments.
    Presync(HeaderWalker),
    /// Checking it again from the fork point; `held` waits for the threshold.
    Redownload {
        /// The walk from the fork point again.
        walker: HeaderWalker,
        /// Headers checked again, not yet stored.
        held: VecDeque<BlockHeader>,
    },
}

/// One peer's pre-sync ([P2P-19]).
pub struct Presync {
    /// The stored header the chain forks from.
    pub fork: BlockHash,
    /// The median time at the fork point: what the next header's time must be above ([BLK-7]).
    fork_mtp: u64,
    threshold: U256,
    /// Where it is.
    pub phase: Phase,
    bits: VecDeque<bool>,
    checked: u64,
    start: HeaderWalker,
}

/// What the handler does next.
pub enum Next {
    /// Ask the peer for headers after this locator head.
    Ask(BlockHash),
    /// Ask again from the fork point (the redownload starts).
    Redownload,
    /// Store these headers, in order; `done`: the pre-sync is over and later headers take the
    /// ordinary path ([P2P-4]); `more`: the batch was full, ask for the next.
    Store {
        /// The headers to store.
        headers: Vec<BlockHeader>,
        /// The pre-sync is over.
        done: bool,
        /// The peer has more.
        more: bool,
    },
    /// The chain stopped short of the threshold: forget it, no score.
    Abandon(&'static str),
    /// A commitment did not match: score 100.
    Mismatch,
    /// More headers than time allows: disconnect, no score.
    TooLong,
    /// A header failed [P2P-4]'s checks.
    Invalid(ChainError),
    /// The engine cannot check the header after [`Presync::last`] now: ask for it again later.
    Wait(ChainError),
}

/// Whether `e` says only that the proof-of-work engine cannot answer now: no verdict on the header.
pub(crate) fn is_engine_busy(e: &ChainError) -> bool {
    matches!(e, ChainError::Invalid(ConsensusError::PowUnavailable(_)))
}

impl Presync {
    /// Start a pre-sync from the stored header `start` (the fork point), whose median time is
    /// `fork_mtp`.
    pub fn new(start: HeaderWalker, fork_mtp: u64, threshold: U256) -> Self {
        Self {
            fork: start.hash(),
            fork_mtp,
            threshold,
            phase: Phase::Presync(start.clone()),
            bits: VecDeque::new(),
            checked: 0,
            start,
        }
    }

    /// The header the next `headers` message must follow.
    pub fn last(&self) -> BlockHash {
        match &self.phase {
            Phase::Presync(w) | Phase::Redownload { walker: w, .. } => w.hash(),
        }
    }

    /// Take one `headers` message (already known to start after [`Self::last`]); `full`: it held
    /// the most a message may.
    pub fn feed(&mut self, headers: &[BlockHeader], full: bool, secret: &Secret, now: u64) -> Next {
        let last = headers.len().saturating_sub(1);
        match &mut self.phase {
            Phase::Presync(walker) => {
                let sampled = |i: usize, h: &BlockHeader| i == last || secret.samples(&h.hash());
                walker.preverify(headers, now, sampled);
                for (i, h) in headers.iter().enumerate() {
                    let pow = if sampled(i, h) {
                        PowCheck::Full
                    } else {
                        PowCheck::Skip
                    };
                    match walker.step_with(h, now, pow) {
                        Ok(()) => {}
                        Err(e) if is_engine_busy(&e) => return Next::Wait(e),
                        Err(e) => return Next::Invalid(e),
                    }
                    self.checked += 1;
                    // [P2P-19] step 2: more headers than the time rules allow. Each header's time is above
                    // the median of the 11 before it, so the median rises at least a second every six
                    // headers, from the fork point's, and no header is more than two hours ahead.
                    let ahead = now.saturating_add(7_200).saturating_sub(self.fork_mtp);
                    let allowed = ahead.saturating_mul(6);
                    if self.checked > allowed {
                        return Next::TooLong;
                    }
                    if let Some(bit) = secret.bit(walker.height(), &walker.hash()) {
                        self.bits.push_back(bit);
                    }
                }
                if walker.work() >= self.threshold {
                    self.phase = Phase::Redownload {
                        walker: self.start.clone(),
                        held: VecDeque::new(),
                    };
                    return Next::Redownload;
                }
                if full {
                    Next::Ask(walker.hash())
                } else {
                    Next::Abandon("the header chain stopped short of the work needed to store it")
                }
            }
            Phase::Redownload { walker, held } => {
                walker.preverify(headers, now, |_, _| true);
                let mut store = Vec::new();
                for (i, h) in headers.iter().enumerate() {
                    match walker.step(h, now) {
                        Ok(()) => {}
                        Err(e) if is_engine_busy(&e) && store.is_empty() => return Next::Wait(e),
                        // What this message proved is stored; the next one starts at this header.
                        Err(e) if is_engine_busy(&e) => {
                            return Next::Store {
                                headers: store,
                                done: false,
                                more: true,
                            };
                        }
                        Err(e) => return Next::Invalid(e),
                    }
                    if let Some(bit) = secret.bit(walker.height(), &walker.hash())
                        && self.bits.pop_front() != Some(bit)
                    {
                        return Next::Mismatch;
                    }
                    held.push_back(*h);
                    if walker.work() >= self.threshold {
                        // Proven: everything held, and the rest of this message, is stored.
                        store.extend(held.drain(..));
                        store.extend_from_slice(headers.get(i + 1..).unwrap_or_default());
                        return Next::Store {
                            headers: store,
                            done: true,
                            more: full,
                        };
                    }
                    if held.len() > REDOWNLOAD_BUFFER {
                        store.extend(held.pop_front());
                    }
                }
                if !full {
                    return Next::Abandon(
                        "the redownloaded chain stopped short of the work needed",
                    );
                }
                if store.is_empty() {
                    Next::Ask(walker.hash())
                } else {
                    // The oldest held headers are stored; ask for more afterwards.
                    Next::Store {
                        headers: store,
                        done: false,
                        more: true,
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic
    )]

    use ltr_chain::{ChainConfig, Chainstate};
    use ltr_consensus::pow::{U256, block_work, target_from_compact};
    use ltr_consensus::testkit::{TestKey, build_block, use_sha256d_pow};
    use ltr_consensus::{ConsensusError, params};
    use ltr_primitives::{Amount, BlockHeader, Network};

    use super::*;

    const NOW: u64 = 4_000_000_000;

    /// `n` headers on genesis, the one at index `forge` carrying a nonce whose proof of work fails, chosen so that
    /// `secret` samples it or not as `sampled` says; the headers after it are built on it.
    fn chain_with_forgery(
        n: usize,
        forge: usize,
        secret: &Secret,
        sampled: bool,
    ) -> Vec<BlockHeader> {
        use_sha256d_pow();
        let p = params(Network::Regtest);
        let key = TestKey::new(1);
        let mut out: Vec<BlockHeader> = Vec::new();
        let mut parent = p.genesis.header;
        for i in 0..n {
            let height = u32::try_from(i + 1).unwrap();
            let mut h = build_block(
                p,
                &parent,
                height,
                parent.time + 1,
                &key.lock(),
                Amount::ZERO,
                vec![],
            )
            .header;
            if i == forge {
                let target = target_from_compact(h.bits).unwrap();
                loop {
                    h.nonce += 1;
                    let fails = !ltr_consensus::pow::hash_meets_target(h.hash().as_hash(), target);
                    if fails && secret.samples(&h.hash()) == sampled {
                        break;
                    }
                }
            }
            out.push(h);
            parent = h;
        }
        out
    }

    fn walker(dir: &std::path::Path) -> (Chainstate, HeaderWalker) {
        let p = params(Network::Regtest);
        let cs = Chainstate::open(dir, p, ChainConfig::default()).unwrap();
        let w = cs.header_walker(&p.genesis_hash).unwrap();
        (cs, w)
    }

    fn start(cs: &Chainstate, w: HeaderWalker, threshold: U256) -> Presync {
        let mtp = cs.median_time_past(&w.hash());
        Presync::new(w, mtp, threshold)
    }

    fn work_of(n: u64) -> U256 {
        let t = target_from_compact(params(Network::Regtest).pow_limit_bits).unwrap();
        block_work(t) * U256::from(n)
    }

    #[test]
    fn the_first_pass_samples_proof_of_work_and_the_redownload_checks_every_header() {
        // covers: [P2P-19]
        let secret = Secret::new([7; 32], 0, 600);
        let headers = chain_with_forgery(40, 10, &secret, false);
        let dir = tempfile::tempdir().unwrap();
        let (cs, w) = walker(dir.path());
        let mut ps = start(&cs, w, work_of(30));
        // The forged header is not sampled, nor last: the first pass counts its work and asks for the redownload.
        assert!(matches!(
            ps.feed(&headers, false, &secret, NOW),
            Next::Redownload
        ));
        // The redownload checks its proof of work: nothing of the chain is stored.
        match ps.feed(&headers, false, &secret, NOW) {
            Next::Invalid(ChainError::Invalid(ConsensusError::InsufficientWork)) => {}
            _ => panic!("the redownload must catch the forged header"),
        }
    }

    #[test]
    fn a_sampled_forgery_or_a_forged_last_header_ends_the_first_pass() {
        // covers: [P2P-19]
        let secret = Secret::new([9; 32], 0, 600);
        let dir = tempfile::tempdir().unwrap();
        for (headers, what) in [
            (
                chain_with_forgery(40, 10, &secret, true),
                "a sampled header",
            ),
            (
                chain_with_forgery(12, 11, &secret, false),
                "the message's last header",
            ),
        ] {
            let (cs, w) = walker(dir.path());
            let mut ps = start(&cs, w, work_of(1_000));
            match ps.feed(&headers, true, &secret, NOW) {
                Next::Invalid(ChainError::Invalid(ConsensusError::InsufficientWork)) => {}
                _ => panic!("{what}: the first pass must check its proof of work"),
            }
        }
    }

    #[test]
    fn a_pre_sync_waits_at_a_header_the_engine_cannot_check_now() {
        // covers: [P2P-19] [P2P-30]
        use ltr_consensus::testkit::hold_key_busy;
        use_sha256d_pow();
        let p = params(Network::Regtest);
        let key = TestKey::new(78);
        let mut headers: Vec<BlockHeader> = Vec::new();
        let mut parent = p.genesis.header;
        for height in 1..=80 {
            let time = parent.time + 1;
            parent =
                build_block(p, &parent, height, time, &key.lock(), Amount::ZERO, vec![]).header;
            headers.push(parent);
        }
        // Blocks 73 and later are keyed by block 64's id.
        let second = headers[63].hash();
        let secret = Secret::new([7; 32], 0, 600);
        let dir = tempfile::tempdir().unwrap();
        let (cs, w) = walker(dir.path());
        let mut ps = start(&cs, w, work_of(78));

        // The first pass: at a sampled header under the second key, the last one at the latest.
        hold_key_busy(second, true);
        assert!(matches!(
            ps.feed(&headers, true, &secret, NOW),
            Next::Wait(_)
        ));
        let at = headers.iter().position(|h| h.hash() == ps.last()).unwrap();
        assert!((71..79).contains(&at), "{at}");
        assert!(matches!(
            ps.feed(&headers[at + 1..], true, &secret, NOW),
            Next::Wait(_)
        ));
        hold_key_busy(second, false);
        assert!(matches!(
            ps.feed(&headers[at + 1..], true, &secret, NOW),
            Next::Redownload
        ));

        // The redownload checks every header: it waits at the first one under the second key, and loses none.
        hold_key_busy(second, true);
        assert!(matches!(
            ps.feed(&headers, true, &secret, NOW),
            Next::Wait(_)
        ));
        assert_eq!(ps.last(), headers[71].hash());
        hold_key_busy(second, false);
        match ps.feed(&headers[72..], true, &secret, NOW) {
            Next::Store {
                headers: got,
                done: true,
                ..
            } => assert_eq!(got, headers),
            _ => panic!("the chain is proven and stored whole"),
        }
    }

    #[test]
    fn the_length_limit_counts_from_the_median_time_of_the_fork_point() {
        // covers: [P2P-19]
        // The time rule for a header is its parent's median time ([BLK-7]), so a chain may go on from a fork point
        // whose own time is far ahead with times far below it.
        use_sha256d_pow();
        let p = params(Network::Regtest);
        let key = TestKey::new(1);
        let chain = |mut parent: BlockHeader, mut height: u32, times: &[u64]| {
            let mut out = Vec::new();
            for t in times {
                height += 1;
                let h =
                    build_block(p, &parent, height, *t, &key.lock(), Amount::ZERO, vec![]).header;
                out.push(h);
                parent = h;
            }
            out
        };
        let t0 = NOW - 100;
        // Twelve headers a second apart; the fork point's time is almost two hours ahead of now.
        let mut times: Vec<u64> = (0..12).map(|i| t0 + i).collect();
        times.push(NOW + 7_100);
        let stored = chain(p.genesis.header, 0, &times);
        let fork = *stored.last().unwrap();
        let median = t0 + 7;
        // Each header one second above the median before it: as many as the rules allow, more than the 6 × 100 that
        // fit between the fork point's own time and two hours from now.
        let mut all = times.clone();
        for _ in 0..900 {
            let mut last = all[all.len() - 11..].to_vec();
            last.sort_unstable();
            all.push(last[5] + 1);
        }
        let headers = chain(fork, 13, &all[13..]);
        let dir = tempfile::tempdir().unwrap();
        let mut cs = Chainstate::open(dir.path(), p, ChainConfig::default()).unwrap();
        cs.process_headers(&stored, NOW).unwrap();
        assert_eq!(cs.median_time_past(&fork.hash()), median);
        let w = cs.header_walker(&fork.hash()).unwrap();
        let mut ps = start(&cs, w, work_of(100_000));
        let secret = Secret::new([3; 32], 0, 600);
        assert!(
            matches!(ps.feed(&headers, true, &secret, NOW), Next::Ask(_)),
            "a chain the time rules allow"
        );
        // The limit is there: six headers a second from the median to two hours from now.
        ps.checked = 6 * (NOW + 7_200 - median);
        let more = chain(*headers.last().unwrap(), 913, &[NOW + 100]);
        assert!(matches!(ps.feed(&more, true, &secret, NOW), Next::TooLong));
    }

    #[test]
    fn about_one_header_in_thirty_two_is_sampled() {
        // covers: [P2P-19]
        let secret = Secret::new([3; 32], 0, 600);
        let n = 32_000u32;
        let picked = (0..n)
            .filter(|i| secret.samples(&BlockHash(ltr_crypto::sha256(&i.to_le_bytes()))))
            .count();
        assert!((800..1_200).contains(&picked), "{picked} of {n}");
        // Another node's salt picks other headers.
        let other = Secret::new([4; 32], 0, 600);
        let differ = (0..1_000u32)
            .map(|i| BlockHash(ltr_crypto::sha256(&i.to_le_bytes())))
            .filter(|h| secret.samples(h) != other.samples(h))
            .count();
        assert!(differ > 20, "{differ}");
    }
}
