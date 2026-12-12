//! Chainstate: block index, most-work chain selection, UTXO set, reorgs ([CHAIN-1], ADR 0007),
//! pruning ([CHAIN-5]), UTXO snapshots ([CHAIN-6]), the start-up check of stored data and the
//! reindex from the block files ([CHAIN-7]).
#![forbid(unsafe_code)]

pub mod chainstate;
pub mod error;
pub mod index;
pub mod snapshot;

pub use chainstate::{
    BackgroundOutcome, BlockOutcome, ChainConfig, ChainEvent, Chainstate, DumpInfo, HeaderWalker,
    HeadersOutcome, MAX_LOCATOR, MIN_BLOCKS_TO_KEEP, PowCheck, REINDEX_DIR, REINDEX_NEEDED,
    ReindexError, ReindexProgress, ReindexReport, STARTUP_CHECK_BLOCKS, SnapshotStatus,
    UtxoSetInfo, reindex, verify_pow_batch,
};
pub use error::ChainError;
pub use index::BlockEntry;
pub use snapshot::SnapshotError;
