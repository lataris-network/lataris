//! Consensus data structures and their canonical encoding (SPEC §2–§5).
#![forbid(unsafe_code)]

pub mod address;
pub mod amount;
pub mod block;
pub mod encode;
pub mod filter;
pub mod ids;
pub mod lock;
pub mod network;
pub mod ptree;
pub mod sighash;
pub mod stamp;
pub mod transaction;

#[cfg(any(test, feature = "test-strategies"))]
pub mod testutil;

#[cfg(kani)]
mod kani_proofs;

pub use address::{ActiveVersions, Address, AddressError, AddressKind};
pub use amount::{Amount, COIN, MAX_MONEY};
pub use block::{Block, BlockHeader, HEADER_SIZE};
pub use encode::{Decode, DecodeError, Encode, Reader, decode};
pub use ids::{BlockHash, Txid, Wtxid};
pub use lock::{LockKind, MultisigPolicy, OutputLock};
pub use network::Network;
pub use ptree::{LeafError, PolicyLeaf};
pub use sighash::{SIGHASH_ALL, SighashCache, SighashError};
pub use transaction::{OutPoint, SEQUENCE_FINAL, Transaction, TxIn, TxOut, Witness};
