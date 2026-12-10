//! The optional compact block filter index (`--blockfilterindex`, [P2P-20]): the basic filter and
//! filter header of every block of the active chain, for light clients.
//!
//! Like the transaction index ([`crate::txindex`]) it follows the active chain on its own thread
//! and continues after a restart from the last block it covers. When that block leaves the active
//! chain it steps back to where it rejoins it; the filters of blocks that left stay, since a
//! filter and its header depend only on the block and its ancestors.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use ltr_chain::ChainError;
use ltr_crypto::Hash256;
use ltr_primitives::BlockHash;
use ltr_primitives::filter::{build, elements, filter_hash, filter_header};
use ltr_storage::FilterIndexDb;

/// Blocks per database commit while catching up.
const BATCH: usize = 100;

/// A block's filter and its header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockFilter {
    /// The basic filter ([P2P-20] 2).
    pub filter: Vec<u8>,
    /// Its header ([P2P-20] 3).
    pub header: Hash256,
}

/// The index, opened by [`crate::Node::open`] when [`crate::NodeConfig::blockfilterindex`] is set.
pub struct BlockFilterIndex {
    db: FilterIndexDb,
    /// The last indexed active block and its height (`None`: nothing yet).
    best: Mutex<Option<(BlockHash, u32)>>,
}

fn hash_of(bytes: &[u8]) -> Result<BlockHash, ChainError> {
    Hash256::from_slice(bytes)
        .map(BlockHash)
        .ok_or_else(|| ChainError::Corrupt("blockfilterindex: bad block hash".into()))
}

impl BlockFilterIndex {
    /// Open `<dir>/indexes/blockfilter.redb`.
    pub(crate) fn open(dir: &Path) -> Result<Self, ChainError> {
        let db = FilterIndexDb::open(&dir.join("indexes").join("blockfilter.redb"))?;
        Ok(Self {
            db,
            best: Mutex::new(None),
        })
    }

    /// The filter of `block`, if indexed.
    pub fn get(&self, block: &BlockHash) -> Result<Option<BlockFilter>, ChainError> {
        let Some(v) = self.db.get(block.as_bytes())? else {
            return Ok(None);
        };
        let (header, filter) = v.split_at_checked(32).ok_or_else(|| {
            ChainError::Corrupt(format!("blockfilterindex: short entry for {block}"))
        })?;
        Ok(Some(BlockFilter {
            filter: filter.to_vec(),
            header: Hash256::from_slice(header).unwrap_or(Hash256::ZERO),
        }))
    }

    /// The last indexed active block and its height.
    pub fn best(&self) -> Option<(BlockHash, u32)> {
        *self.best.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_best(&self, best: Option<(BlockHash, u32)>) {
        *self.best.lock().unwrap_or_else(PoisonError::into_inner) = best;
    }

    /// Bring the index up to the active chain, by at most [`BATCH`] blocks. Returns whether it has
    /// caught up.
    pub(crate) fn sync_step(&self, node: &crate::Node) -> Result<bool, ChainError> {
        // A block the chain does not know (the chain was deleted and synced again, the index
        // kept): the index is built again from genesis.
        if self.best().is_none()
            && let Some(bytes) = self.db.best_block()?
        {
            let hash = hash_of(&bytes)?;
            let height = node.state().chain.entry(&hash).map(|e| e.height);
            if let Some(height) = height {
                self.set_best(Some((hash, height)));
            } else {
                tracing::warn!(
                    %hash,
                    "blockfilterindex is at a block the chain does not know: building it again \
                     from genesis"
                );
                self.db.reset()?;
            }
        }
        // Step back while the last indexed block is not on the active chain (nothing to remove).
        if let Some((hash, height)) = self.best() {
            let st = node.state();
            if !st.chain.is_active(&hash) {
                let parent = st
                    .chain
                    .entry(&hash)
                    .ok_or(ChainError::UnknownBlock(hash))?
                    .header
                    .prev_hash;
                drop(st);
                self.db.apply(&[], parent.as_bytes())?;
                self.set_best(Some((parent, height.saturating_sub(1))));
                return Ok(false);
            }
        }
        let mut entries = Vec::new();
        let mut at = self.best();
        let mut previous = match at {
            Some((h, _)) => self.get(&h)?.map_or(Hash256::ZERO, |f| f.header),
            None => Hash256::ZERO,
        };
        for _ in 0..BATCH {
            let st = node.state();
            let next_height = match at {
                None => 0,
                Some((hash, height)) => {
                    if !st.chain.is_active(&hash) {
                        break;
                    }
                    height.saturating_add(1)
                }
            };
            let Some(next) = st.chain.block_hash(next_height) else {
                break;
            };
            let block = st
                .chain
                .read_block(&next)?
                .ok_or(ChainError::UnknownBlock(next))?;
            let spent: Vec<_> = if next_height == 0 {
                Vec::new()
            } else {
                st.chain
                    .read_undo(&next)?
                    .ok_or(ChainError::UnknownBlock(next))?
                    .into_iter()
                    .map(|c| c.output.lock)
                    .collect()
            };
            drop(st);
            let filter = build(&next, &elements(&block, &spent));
            let header = filter_header(&filter_hash(&filter), &previous);
            let mut value = header.as_bytes().to_vec();
            value.extend_from_slice(&filter);
            entries.push((next.as_bytes().to_vec(), value));
            previous = header;
            at = Some((next, next_height));
        }
        if let Some(best) = at
            && at != self.best()
        {
            self.db.apply(&entries, best.0.as_bytes())?;
            self.set_best(Some(best));
        }
        let tip = node.state().chain.tip().hash;
        Ok(at.is_some_and(|(h, _)| h == tip))
    }
}
