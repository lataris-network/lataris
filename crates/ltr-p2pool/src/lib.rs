//! The share chain of a mining pool with no operator, as `docs/design/p2pool.md` proposes it: Stages 1 and 2 of its
//! build plan (§14), the chain itself and the network that passes its shares on, and a miner's jobs on it.
//!
//! - [`params`]: the share chain's parameters, their encoding and the chain id (§17, §5.1).
//! - [`share`]: `ShareData` and `Share`, their exact encodings and limits, the commitment and the coinbase
//!   witness item (§5.1, §5.2).
//! - [`target`]: the share target (ASERT on the share chain, the floor and the ceiling) and a share's weight
//!   (§5.3).
//! - [`split`]: credits and windows, `K_eff`, the split of a block's value and the lottery (§5.4, §6.1–§6.4).
//! - [`coinbase`]: the coinbase a share pays, merkle branches and template trimming (§5.2, §6.2, §6.3).
//! - [`chain`]: a store of shares that validates each one against its parent, its uncles and its main parent
//!   (§5.4–§5.7, §7.1), with the fork choice.
//! - [`fork`]: which of two share chains a node follows when they part below what it keeps (§5.5).
//! - [`disk`]: the share chain's file (§10).
//! - [`main_chain`]: what a share-chain node asks of the main chain; [`main_rpc`]: a full node's answers over its RPC.
//! - [`job`]: what a miner hashes for its next share.
//! - [`net`]: the share network (§7, §8): messages, connections, sync, relay and budgets; and a running miner's jobs.
//!
//! The design is a proposal, not a rule of Lataris: nothing here changes what a Lataris node accepts. A block a
//! share describes is an ordinary block (§12).

pub mod chain;
pub mod coinbase;
pub mod disk;
pub mod fork;
mod hash;
pub mod job;
pub mod main_chain;
pub mod main_rpc;
pub mod net;
pub mod params;
pub mod share;
pub mod split;
pub mod target;

pub use chain::{
    Accepted, Checked, Figures, Invalid, MainParent, MainView, Proved, Rejection, ShareChain, Wait,
};
pub use params::ChainParams;
pub use share::{PayoutLock, Share, ShareData};

/// A share's id (its header's block id) or the chain id, which stands for the genesis (§5.1).
pub type ShareId = ltr_crypto::Hash256;
