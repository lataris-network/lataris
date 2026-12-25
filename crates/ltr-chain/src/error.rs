//! Chainstate errors.

use ltr_consensus::ConsensusError;
use ltr_primitives::BlockHash;

/// Why a block or chainstate operation failed.
#[derive(Debug, thiserror::Error)]
pub enum ChainError {
    /// The block breaks a consensus rule.
    #[error("invalid block: {0}")]
    Invalid(ConsensusError),
    /// The block was already found invalid.
    #[error("block {0} is known to be invalid")]
    KnownInvalid(BlockHash),
    /// An ancestor of the block is invalid.
    #[error("block {0} has an invalid ancestor")]
    InvalidAncestor(BlockHash),
    /// The parent is unknown; the caller should fetch it.
    #[error("block {block} has unknown parent {parent}")]
    Orphan {
        /// The block.
        block: BlockHash,
        /// Its missing parent.
        parent: BlockHash,
    },
    /// Headers sent together do not form a chain ([P2P-4]); the hash is the first that breaks it.
    #[error("header {0} does not follow the header before it")]
    NotAChain(BlockHash),
    /// No such block.
    #[error("unknown block {0}")]
    UnknownBlock(BlockHash),
    /// Storage failure.
    #[error(transparent)]
    Storage(#[from] ltr_storage::StorageError),
    /// The block's data or undo data was deleted by pruning ([CHAIN-5]).
    #[error(
        "block {0} is pruned (its data or undo data was deleted), so the chain cannot move \
         through it; following this chain needs a new sync from an empty data directory"
    )]
    Pruned(BlockHash),
    /// The stored chain reaches a rule's height, was connected without that rule, and a block to
    /// judge again is pruned ([CHAIN-8]).
    #[error(
        "this release applies a new rule from height {from}, the blocks stored here were connected \
         without it, and block {block} at height {height}, which must be judged again, is pruned (its \
         data or undo data was deleted); {}",
        crate::chainstate::DELETE_AND_SYNC
    )]
    Unjudged {
        /// The rule's height.
        from: u32,
        /// The lowest pruned block to judge again.
        block: BlockHash,
        /// Its height.
        height: u32,
    },
    /// On-disk state is inconsistent.
    #[error("chainstate corrupt: {0}")]
    Corrupt(String),
}

impl ChainError {
    /// The consensus error, if this is a validation failure.
    pub fn consensus(&self) -> Option<&ConsensusError> {
        match self {
            Self::Invalid(e) => Some(e),
            _ => None,
        }
    }
}
