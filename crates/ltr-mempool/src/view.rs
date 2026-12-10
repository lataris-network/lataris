//! What the mempool needs from the chainstate.

use ltr_chain::Chainstate;
use ltr_consensus::sigcache::SigCache;
use ltr_consensus::{Coin, Params};
use ltr_primitives::OutPoint;

/// Read access to the active chain.
pub trait ChainView {
    /// The unspent coin at `op` in the active chain.
    fn coin(&self, op: &OutPoint) -> Result<Option<Coin>, String>;
    /// Height of the tip.
    fn tip_height(&self) -> u32;
    /// Median time past of the tip.
    fn tip_mtp(&self) -> u64;
    /// Median time past of the active-chain block at `height`.
    fn mtp_at(&self, height: u32) -> u64;
    /// Consensus parameters.
    fn params(&self) -> &'static Params;
    /// Where verified transactions are remembered for block connection ([POL-10]), if anywhere.
    fn sig_cache(&self) -> Option<&SigCache> {
        None
    }
}

impl ChainView for Chainstate {
    fn coin(&self, op: &OutPoint) -> Result<Option<Coin>, String> {
        Chainstate::coin(self, op).map_err(|e| e.to_string())
    }

    fn tip_height(&self) -> u32 {
        self.height()
    }

    fn tip_mtp(&self) -> u64 {
        self.median_time_past(&self.tip().hash)
    }

    fn mtp_at(&self, height: u32) -> u64 {
        self.block_hash(height)
            .map_or(0, |h| self.median_time_past(&h))
    }

    fn params(&self) -> &'static Params {
        Chainstate::params(self)
    }

    fn sig_cache(&self) -> Option<&SigCache> {
        Some(Chainstate::sig_cache(self))
    }
}
