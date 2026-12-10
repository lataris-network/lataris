//! Header pre-sync ([P2P-19]): checking a peer's header chain without storing it, until it shows
//! enough work to be worth storing.

use std::collections::VecDeque;

use ltr_consensus::asert::{Anchor, next_bits};
use ltr_consensus::params::MTP_WINDOW;
use ltr_consensus::pow::{U256, block_work, target_from_compact};
use ltr_consensus::validation::{
    HeaderContext, check_header_contextual, check_pow, median_time_past,
};
use ltr_consensus::{ConsensusError, Params};
use ltr_primitives::{BlockHash, BlockHeader, Network};

use super::Chainstate;
use crate::error::ChainError;

/// Walks a header chain from a stored header, applying every check [`Chainstate::process_headers`]
/// applies to a header ([BLK-1], [BLK-6], [BLK-7], [BLK-8], the expected `bits`), but storing
/// nothing. Its memory does not grow with the chain.
#[derive(Clone, Debug)]
pub struct HeaderWalker {
    params: &'static Params,
    hash: BlockHash,
    height: u32,
    time: u64,
    /// The time of the chain's height-1 header (ASERT's anchor, [DIFF-1]); 0 before it.
    anchor_time: u64,
    /// The header at the end of the launch period, the later anchor, once walked past.
    relaunch: Option<Anchor>,
    /// The last [`MTP_WINDOW`] times, oldest first.
    times: VecDeque<u64>,
    work: U256,
}

impl HeaderWalker {
    /// The last header walked (or the starting one).
    pub const fn hash(&self) -> BlockHash {
        self.hash
    }

    /// Its height.
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Its time.
    pub const fn time(&self) -> u64 {
        self.time
    }

    /// The chain's total work up to it.
    pub const fn work(&self) -> U256 {
        self.work
    }

    /// The ASERT anchor for the next header ([DIFF-1]).
    fn anchor(&self) -> Anchor {
        let first = Anchor {
            time: self.anchor_time,
            bits: self.params.genesis.header.bits,
        };
        if self.params.asert_anchor_height(self.height) == 1 {
            first
        } else {
            self.relaunch.unwrap_or(first)
        }
    }

    /// Check `h` as the next header and move to it. Errors are those
    /// [`Chainstate::process_headers`] returns for the same header.
    pub fn step(&mut self, h: &BlockHeader, now: u64) -> Result<(), ChainError> {
        if h.prev_hash != self.hash {
            return Err(ChainError::NotAChain(h.hash()));
        }
        check_pow(h, self.params).map_err(ChainError::Invalid)?;
        let times: Vec<u64> = self.times.iter().copied().collect();
        let ctx = HeaderContext {
            height: self.height + 1,
            expected_bits: next_bits(self.params, self.height, self.time, self.anchor()),
            parent_mtp: median_time_past(&times),
        };
        check_header_contextual(h, &ctx, now).map_err(ChainError::Invalid)?;
        let target = target_from_compact(h.bits)
            .map_err(|e| ChainError::Invalid(ConsensusError::BadBits(e)))?;
        self.hash = h.hash();
        self.height += 1;
        self.time = h.time;
        if self.height == 1 {
            self.anchor_time = h.time;
        }
        if self.params.launch_until > 0 && self.height == self.params.launch_until {
            self.relaunch = Some(Anchor {
                time: h.time,
                bits: h.bits,
            });
        }
        if self.times.len() == MTP_WINDOW {
            self.times.pop_front();
        }
        self.times.push_back(h.time);
        self.work += block_work(target);
        Ok(())
    }
}

impl Chainstate {
    /// A walker starting at the stored header `from`.
    pub fn header_walker(&self, from: &BlockHash) -> Option<HeaderWalker> {
        let e = self.index.get(from)?;
        let mut times = VecDeque::with_capacity(MTP_WINDOW);
        let mut cursor = Some(e);
        while let Some(c) = cursor {
            times.push_front(c.header.time);
            if times.len() == MTP_WINDOW || c.height == 0 {
                break;
            }
            cursor = self.index.get(&c.header.prev_hash);
        }
        Some(HeaderWalker {
            params: self.params,
            hash: e.hash,
            height: e.height,
            time: e.header.time,
            anchor_time: self.anchor_time(e),
            relaunch: (self.params.asert_anchor_height(e.height) != 1)
                .then(|| self.asert_anchor(e)),
            times,
            work: e.chainwork,
        })
    }

    /// The work a header chain must reach before it is stored ([P2P-19]): the network's
    /// minimum, or the tip's work less 6 blocks like the tip, whichever is more.
    pub fn presync_threshold(&self) -> U256 {
        let tip = self.tip();
        let six = target_from_compact(tip.header.bits).map_or(U256::ZERO, |t| {
            block_work(t).saturating_mul(U256::from(6u64))
        });
        tip.chainwork
            .saturating_sub(six)
            .max(self.minimum_chain_work())
    }

    /// The network's minimum chain work ([P2P-5], [P2P-19]); on regtest the configured
    /// override, if any ([`super::ChainConfig::minimum_chain_work`]).
    pub fn minimum_chain_work(&self) -> U256 {
        match (self.config.minimum_chain_work, self.params.network) {
            (Some(w), Network::Regtest) => w,
            _ => self.params.minimum_chain_work,
        }
    }

    /// Whether a block that was not requested is worth storing ([P2P-5]): the chain it ends,
    /// counting the work its header claims, has more work than the active tip and at least the
    /// minimum chain work. `None` if its parent is not stored. The claim is checked when the block
    /// is validated: a block whose proof of work does not meet its `bits`, or whose `bits` are not
    /// the expected ones, is rejected before its data is written.
    pub fn unrequested_block_wanted(&self, header: &BlockHeader) -> Option<bool> {
        let parent = self.index.get(&header.prev_hash)?;
        let work = target_from_compact(header.bits).map_or(U256::ZERO, block_work);
        let total = parent.chainwork.saturating_add(work);
        Some(total > self.tip().chainwork && total >= self.minimum_chain_work())
    }
}
