//! The optional transaction index (`--txindex`): finds the block of any confirmed transaction,
//! so `getrawtransaction` needs no block hash.
//!
//! The index follows the active chain on its own thread ([`Node::run_txindex`]). It never holds
//! the node lock for more than one block. Its database stores the last block it covers, so after a
//! restart (or a crash) it continues from there. If that block left the active chain meanwhile,
//! it first steps back, removing the entries of each block that left, to where it rejoins the
//! active chain.

use std::path::Path;
use std::sync::Mutex;
use std::sync::PoisonError;

use ltr_chain::ChainError;
use ltr_crypto::Hash256;
use ltr_primitives::{Block, BlockHash, Txid};
use ltr_storage::{TxIndexChange, TxIndexDb};

/// Blocks per database commit while catching up.
const BATCH: usize = 100;

/// The index, opened by [`crate::Node::open`] when [`crate::NodeConfig::txindex`] is set.
pub struct TxIndex {
    db: TxIndexDb,
    /// The last indexed block and its height (`None`: nothing yet).
    best: Mutex<Option<(BlockHash, u32)>>,
}

/// Where the index stands, for `getindexinfo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TxIndexInfo {
    /// Height of the last indexed block (`None` before the first).
    pub best_height: Option<u32>,
    /// It covers the whole active chain.
    pub synced: bool,
}

fn hash_of(bytes: &[u8]) -> Result<BlockHash, ChainError> {
    Hash256::from_slice(bytes)
        .map(BlockHash)
        .ok_or_else(|| ChainError::Corrupt("txindex: bad block hash".into()))
}

fn changes(block: &Block, hash: &BlockHash, add: bool, out: &mut Vec<(Txid, BlockHash, bool)>) {
    out.extend(block.txs.iter().map(|t| (t.txid(), *hash, add)));
}

impl TxIndex {
    /// Open `<dir>/indexes/txindex.redb`.
    pub(crate) fn open(dir: &Path) -> Result<Self, ChainError> {
        let db = TxIndexDb::open(&dir.join("indexes").join("txindex.redb"))?;
        Ok(Self {
            db,
            best: Mutex::new(None),
        })
    }

    /// The block that holds `txid`, if indexed.
    pub fn lookup(&self, txid: &Txid) -> Result<Option<BlockHash>, ChainError> {
        self.db
            .get(txid.as_bytes())?
            .map(|b| hash_of(&b))
            .transpose()
    }

    fn best(&self) -> Option<(BlockHash, u32)> {
        *self.best.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where the index stands against the node's active chain.
    pub fn info(&self, node: &crate::Node) -> TxIndexInfo {
        let best = self.best();
        let st = node.state();
        TxIndexInfo {
            best_height: best.map(|b| b.1),
            synced: best.is_some_and(|(h, _)| h == st.chain.tip().hash),
        }
    }

    fn commit(
        &self,
        list: &[(Txid, BlockHash, bool)],
        best: (BlockHash, u32),
    ) -> Result<(), ChainError> {
        let changes: Vec<TxIndexChange<'_>> = list
            .iter()
            .map(|(t, b, add)| {
                let (txid, block) = (t.as_bytes().as_slice(), b.as_bytes().as_slice());
                if *add {
                    TxIndexChange::Add { txid, block }
                } else {
                    TxIndexChange::Remove { txid, block }
                }
            })
            .collect();
        self.db.apply(&changes, best.0.as_bytes())?;
        *self.best.lock().unwrap_or_else(PoisonError::into_inner) = Some(best);
        Ok(())
    }

    /// Bring the index up to the active chain, by at most [`BATCH`] blocks. Returns whether it has
    /// caught up.
    pub(crate) fn sync_step(&self, node: &crate::Node) -> Result<bool, ChainError> {
        // Load the marker on the first call. A block the chain does not know (the chain was
        // deleted and synced again, the index kept): the index is built again from genesis.
        if self.best().is_none()
            && let Some(bytes) = self.db.best_block()?
        {
            let hash = hash_of(&bytes)?;
            let height = node.state().chain.entry(&hash).map(|e| e.height);
            if let Some(height) = height {
                *self.best.lock().unwrap_or_else(PoisonError::into_inner) = Some((hash, height));
            } else {
                tracing::warn!(
                    %hash,
                    "txindex is at a block the chain does not know: building it again from genesis"
                );
                self.db.reset()?;
            }
        }
        // Step back while the last indexed block is not on the active chain.
        if let Some((hash, _)) = self.best() {
            let st = node.state();
            if !st.chain.is_active(&hash) {
                let entry = st
                    .chain
                    .entry(&hash)
                    .ok_or(ChainError::UnknownBlock(hash))?;
                let parent = entry.header.prev_hash;
                let parent_height = entry.height.saturating_sub(1);
                let block = st
                    .chain
                    .read_block(&hash)?
                    .ok_or(ChainError::UnknownBlock(hash))?;
                drop(st);
                let mut list = Vec::new();
                changes(&block, &hash, false, &mut list);
                self.commit(&list, (parent, parent_height))?;
                tracing::debug!(%hash, "txindex: block left the active chain");
                return Ok(false);
            }
        }
        // Forward: one block per lock, checking each time that we are still on the active chain.
        let mut list = Vec::new();
        let mut at = self.best();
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
            drop(st);
            changes(&block, &next, true, &mut list);
            at = Some((next, next_height));
        }
        if let Some(best) = at
            && at != self.best()
        {
            self.commit(&list, best)?;
        }
        let tip = node.state().chain.tip().hash;
        Ok(at.is_some_and(|(h, _)| h == tip))
    }
}
