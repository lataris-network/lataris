//! The light client's errors.

use ltr_consensus::ConsensusError;
use ltr_primitives::BlockHash;

/// A store file could not be used.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Reading or writing failed.
    #[error("light client store: {0}")]
    Io(#[from] std::io::Error),
    /// The file is not one of ours, or belongs to another network or format.
    #[error("{path} is not a light client {what} file for this network")]
    WrongFile {
        /// The file.
        path: String,
        /// What it should hold.
        what: &'static str,
    },
    /// A record of the wrong size was written (a bug in the caller).
    #[error("record of {got} bytes, expected {expected}")]
    RecordSize {
        /// Bytes given.
        got: usize,
        /// Bytes per record.
        expected: usize,
    },
    /// A record past the end was read (a bug in the caller).
    #[error("record {index} is past the end ({len} records)")]
    OutOfRange {
        /// Asked for.
        index: u32,
        /// Records held.
        len: u32,
    },
    /// The file holds more records than a height can count.
    #[error("the store file is too large")]
    TooLarge,
}

/// Why a batch of headers was not taken.
#[derive(Debug, thiserror::Error)]
pub enum HeaderError {
    /// The first header's parent is unknown here: ask with a locator.
    #[error("headers that do not connect to the known chain")]
    NotConnecting,
    /// The headers do not follow one another.
    #[error("headers that are not a chain")]
    NotAChain,
    /// A header breaks a consensus rule ([POW-1]–[POW-3], [BLK-6]–[BLK-8], [DIFF-1]).
    #[error("invalid header: {0}")]
    Invalid(ConsensusError),
    /// A header already found without valid proof of work, sent again (or a header on it): refused without RandomX.
    #[error("a header already found invalid: {0}")]
    KnownInvalid(BlockHash),
    /// A chain that does not pass through this release's light checkpoint (docs/LIGHT.md).
    #[error("a chain that does not pass through the release's checkpoint at height {0}")]
    Checkpoint(u32),
    /// The proof of work could not be checked now (no memory for RandomX): try again later.
    #[error("proof of work not checked now: {0}")]
    PowUnavailable(ConsensusError),
    /// A header is too far in the future for now ([BLK-8]); it may be fine later.
    #[error("header too far in the future: {0}")]
    TooNew(ConsensusError),
    /// A weaker branch longer than the client keeps.
    #[error("a weaker branch longer than {0} headers")]
    TooLong(usize),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// A light client error.
#[derive(Debug, thiserror::Error)]
pub enum LightError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The client has stopped.
    #[error("the light client has stopped")]
    Stopped,
    /// Waited too long.
    #[error("timed out: {0}")]
    Timeout(String),
    /// No peer to do it with.
    #[error("{0}")]
    NoPeers(String),
    /// A setting is unusable.
    #[error("{0}")]
    Config(String),
    /// Starting a thread failed.
    #[error("could not start a thread: {0}")]
    Thread(std::io::Error),
}
