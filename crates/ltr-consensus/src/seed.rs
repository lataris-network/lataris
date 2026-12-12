//! The RandomX key schedule ([POW-2]): which block's id keys the proof of work of a block at height `h`.
//!
//! `seed_height(h) = 0` for `h ≤ E + G`, else `⌊(h − G − 1) / E⌋ · E`, with `E` the network's epoch and `G` its lag
//! (§6.1). The key `K(h)` is the id of the block's own ancestor at that height, so a block on any branch is checked
//! under the key its own chain gives it, and a reorganisation needs no rule of its own. The key changes every `E`
//! blocks, and miners learn the next one `G` blocks before it applies.

use ltr_primitives::BlockHash;

use crate::params::Params;

/// [POW-2]: the height of the block whose id keys a block at `height`, for epoch `epoch` and lag `lag`.
pub const fn seed_height(epoch: u32, lag: u32, height: u32) -> u32 {
    let epoch = if epoch == 0 { 1 } else { epoch };
    if height <= epoch.saturating_add(lag) {
        0
    } else {
        (height - lag - 1) / epoch * epoch
    }
}

impl Params {
    /// [POW-2]: the height of the block whose id keys a block at `height` on this network.
    pub const fn seed_height(&self, height: u32) -> u32 {
        seed_height(self.randomx_epoch, self.randomx_lag, height)
    }

    /// The height of the next key's block once the chain has a block at `height`: the multiple of the epoch that
    /// will key blocks after the current epoch's, `None` while it is still in the future.
    pub const fn next_seed_height(&self, tip_height: u32) -> Option<u32> {
        let next = self.seed_height(tip_height.saturating_add(1)) + self.randomx_epoch;
        if next <= tip_height { Some(next) } else { None }
    }
}

/// The ids a walk along one header chain needs as keys ([POW-2]), kept as it goes: the ids at the two latest
/// multiples of the epoch at or below the walk's height. A walk that starts at a stored header is given those two
/// ids ([`SeedTracker::resume`]); from then on it learns them from the headers it walks, so a chain that crosses an
/// epoch boundary after the stored header is checked under its own keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeedTracker {
    epoch: u32,
    lag: u32,
    /// Height and id of the latest multiple of the epoch at or below the walk's height.
    latest: (u32, BlockHash),
    /// The multiple before it (equal to `latest` at height 0).
    previous: (u32, BlockHash),
}

impl SeedTracker {
    /// A walk from the genesis block.
    pub fn new(params: &Params) -> Self {
        let g = params.genesis_hash;
        Self {
            epoch: params.randomx_epoch.max(1),
            lag: params.randomx_lag,
            latest: (0, g),
            previous: (0, g),
        }
    }

    /// The two heights whose ids [`SeedTracker::resume`] needs for a walk standing at `height`: the latest multiple
    /// of the epoch at or below it, and the one before (both 0 near genesis).
    pub fn needed(params: &Params, height: u32) -> (u32, u32) {
        let e = params.randomx_epoch.max(1);
        let latest = height / e * e;
        (latest, latest.saturating_sub(e))
    }

    /// A walk standing at a stored header: `latest` and `previous` are the ids at the heights [`Self::needed`] gives.
    pub fn resume(params: &Params, height: u32, latest: BlockHash, previous: BlockHash) -> Self {
        let (hl, hp) = Self::needed(params, height);
        Self {
            epoch: params.randomx_epoch.max(1),
            lag: params.randomx_lag,
            latest: (hl, latest),
            previous: (hp, previous),
        }
    }

    /// The key of the block at `next_height` (one above the walk), or `None` if the walk does not stand directly
    /// below it.
    pub fn key_for(&self, next_height: u32) -> Option<BlockHash> {
        let s = seed_height(self.epoch, self.lag, next_height);
        if s == self.latest.0 {
            Some(self.latest.1)
        } else if s == self.previous.0 {
            Some(self.previous.1)
        } else {
            None
        }
    }

    /// The walk moved to the header `id` at `height`.
    pub fn observe(&mut self, height: u32, id: BlockHash) {
        if height.is_multiple_of(self.epoch) && height > self.latest.0 {
            self.previous = self.latest;
            self.latest = (height, id);
        }
    }
}

#[cfg(test)]
mod tests {
    use ltr_crypto::sha256;
    use ltr_primitives::Network;

    use super::*;
    use crate::params::params;

    fn id(height: u32) -> BlockHash {
        BlockHash(sha256(&height.to_le_bytes()))
    }

    #[test]
    fn the_key_changes_at_every_epoch_after_the_lag() {
        // covers: [POW-2]
        for net in Network::ALL {
            let p = params(net);
            let (e, g) = (p.randomx_epoch, p.randomx_lag);
            assert!(g < e, "{net}: the lag is shorter than the epoch");
            for h in [0, 1, e - 1, e, e + g] {
                assert_eq!(p.seed_height(h), 0, "{net} h={h}");
            }
            assert_eq!(p.seed_height(e + g + 1), e, "{net}");
            assert_eq!(p.seed_height(2 * e + g), e, "{net}");
            assert_eq!(p.seed_height(2 * e + g + 1), 2 * e, "{net}");
            assert_eq!(p.seed_height(5 * e + g + 1), 5 * e, "{net}");
            assert_eq!(p.seed_height(u32::MAX), (u32::MAX - g - 1) / e * e, "{net}");
        }
        // The values of §6.1.
        assert_eq!(
            (
                params(Network::Main).randomx_epoch,
                params(Network::Main).randomx_lag
            ),
            (4_096, 128)
        );
        assert_eq!(
            (
                params(Network::Devnet).randomx_epoch,
                params(Network::Devnet).randomx_lag
            ),
            (2_048, 64)
        );
        assert_eq!(
            (
                params(Network::Regtest).randomx_epoch,
                params(Network::Regtest).randomx_lag
            ),
            (64, 8)
        );
    }

    #[test]
    fn the_next_key_is_known_once_its_block_exists() {
        // covers: [POW-2]
        let p = params(Network::Regtest); // E = 64, G = 8
        assert_eq!(p.next_seed_height(0), None);
        assert_eq!(p.next_seed_height(63), None);
        assert_eq!(p.next_seed_height(64), Some(64)); // the key of blocks 73..=136
        assert_eq!(p.next_seed_height(71), Some(64)); // block 72 still uses genesis, block 73 block 64
        assert_eq!(p.next_seed_height(72), None); // block 73 uses 64; the next key, 128, does not exist yet
        assert_eq!(p.next_seed_height(128), Some(128));
    }

    #[test]
    fn a_tracker_gives_the_same_key_as_the_schedule() {
        // covers: [POW-2]
        for net in Network::ALL {
            let p = params(net);
            let mut t = SeedTracker::new(p);
            let ident = |h: u32| if h == 0 { p.genesis_hash } else { id(h) };
            let end = 6 * p.randomx_epoch + p.randomx_lag + 3;
            for h in 0..end {
                assert_eq!(
                    t.key_for(h + 1),
                    Some(ident(p.seed_height(h + 1))),
                    "{net} h={h}"
                );
                t.observe(h + 1, ident(h + 1));
            }
        }
    }

    #[test]
    fn a_resumed_tracker_agrees_with_one_walked_from_genesis() {
        // covers: [POW-2]
        let p = params(Network::Regtest);
        let ident = |h: u32| if h == 0 { p.genesis_hash } else { id(h) };
        for start in [0u32, 1, 63, 64, 65, 71, 72, 73, 127, 128, 200, 1_000] {
            let (hl, hp) = SeedTracker::needed(p, start);
            let mut t = SeedTracker::resume(p, start, ident(hl), ident(hp));
            for h in start..start + 300 {
                assert_eq!(
                    t.key_for(h + 1),
                    Some(ident(p.seed_height(h + 1))),
                    "start {start} h={h}"
                );
                t.observe(h + 1, ident(h + 1));
            }
            // Not directly below: no answer rather than a wrong one.
            assert_eq!(t.key_for(start + 300 + 3 * p.randomx_epoch), None);
        }
    }
}
