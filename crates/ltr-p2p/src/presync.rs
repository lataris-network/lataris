//! Header pre-sync ([P2P-19]): one peer's low-work header chain, checked but not stored, then
//! downloaded again and checked against commitments before it is stored.

use std::collections::VecDeque;

use ltr_chain::{ChainError, HeaderWalker};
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
    fork_time: u64,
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
}

impl Presync {
    /// Start a pre-sync from the stored header `start` (the fork point).
    pub fn new(start: HeaderWalker, threshold: U256) -> Self {
        Self {
            fork: start.hash(),
            fork_time: start.time(),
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
        match &mut self.phase {
            Phase::Presync(walker) => {
                for h in headers {
                    if let Err(e) = walker.step(h, now) {
                        return Next::Invalid(e);
                    }
                    self.checked += 1;
                    // [P2P-19] step 2: more headers than the time rules allow.
                    let allowed = 6 * (now + 7_200).saturating_sub(self.fork_time);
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
                let mut store = Vec::new();
                for (i, h) in headers.iter().enumerate() {
                    if let Err(e) = walker.step(h, now) {
                        return Next::Invalid(e);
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
