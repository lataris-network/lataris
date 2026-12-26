//! What has become of the shares of this node's own miner. Each was valid here when it was found, and yet one that comes
//! to the others too late is an uncle, or nothing at all: whatever the cause, this is where it shows.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::Engine;
use crate::ShareId;
use crate::share::Share;

/// The time that is looked back on.
const HOUR: Duration = Duration::from_hours(1);
/// The most shares that are remembered, the newest.
const KEPT: usize = 4_096;
/// One that is not in the chain may still be named as an uncle, so long at most.
const UNDECIDED: Duration = Duration::from_mins(2);

/// The own shares of the last hour that a node has seen itself, by what they are on its chain now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OwnShares {
    /// Shares of the chain.
    pub shares: u32,
    /// Uncles that the chain names.
    pub uncles: u32,
    /// Neither: they count for nothing. One that may still be named is in none of the three.
    pub not_counted: u32,
}

/// One the miner found.
#[derive(Clone, Copy, Debug)]
pub(super) struct Found {
    at: Instant,
    id: ShareId,
    height: u64,
}

impl Engine {
    pub(super) fn remember_own(&mut self, share: &Share) {
        if self.own.len() >= KEPT {
            self.own.pop_front();
        }
        self.own.push_back(Found {
            at: self.now.at,
            id: share.id(),
            height: share.data.height,
        });
    }

    /// What has become of the shares that this node's miner found in the last hour.
    pub fn own_shares(&self) -> OwnShares {
        let age = |f: &Found| self.now.at.saturating_duration_since(f.at);
        let recent = || self.own.iter().filter(|f| age(f) < HOUR);
        let mut out = OwnShares::default();
        let Some(lowest) = recent().map(|f| f.height).min() else {
            return out;
        };
        let (mut shares, mut uncles) = (HashSet::new(), HashSet::<ShareId>::new());
        let mut id = self.chain.best();
        while let Some(s) = self.chain.share(&id).filter(|s| s.data.height >= lowest) {
            shares.insert(id);
            uncles.extend(&s.data.uncles);
            id = s.data.parent;
        }
        let best = self.chain.height(&self.chain.best()).unwrap_or(0);
        let depth = u64::from(self.config.chain.uncle_depth);
        for f in recent() {
            if shares.contains(&f.id) {
                out.shares += 1;
            } else if uncles.contains(&f.id) {
                out.uncles += 1;
            } else if age(f) >= UNDECIDED || f.height.saturating_add(depth) <= best {
                out.not_counted += 1;
            }
        }
        out
    }
}
