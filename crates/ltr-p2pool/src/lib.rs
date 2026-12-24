//! The share chain of a mining pool with no operator, as `docs/design/p2pool.md` proposes it: Stage 1 of its
//! build plan (§14), the core library without any network.
//!
//! - [`params`]: the share chain's parameters, their 43-byte encoding and the chain id (§17, §5.1).
//! - [`share`]: `ShareData` and `Share`, their exact encodings and limits, the commitment and the coinbase
//!   witness item (§5.1, §5.2).
//! - [`target`]: the share target (ASERT on the share chain, the floor and the ceiling) and a share's weight
//!   (§5.3).
//! - [`split`]: credits and windows, `K_eff`, the split of a block's value and the lottery (§5.4, §6.1–§6.4).
//! - [`coinbase`]: the coinbase a share pays, merkle branches and template trimming (§5.2, §6.2, §6.3).
//! - [`chain`]: a store of shares that validates each one against its parent, its uncles and its main parent
//!   (§5.4–§5.7, §7.1), with the fork choice.
//!
//! The design is a proposal, not a rule of Lataris: nothing here changes what a Lataris node accepts. A block a
//! share describes is an ordinary block (§12).

pub mod chain;
pub mod coinbase;
mod hash;
pub mod params;
pub mod share;
pub mod split;
pub mod target;

pub use chain::{Accepted, Invalid, MainParent, MainView, Rejection, ShareChain, Wait};
pub use params::ChainParams;
pub use share::{Form, PayoutLock, Share, ShareData};

/// A share's id (its header's block id) or the chain id, which stands for the genesis (§5.1).
pub type ShareId = ltr_crypto::Hash256;
