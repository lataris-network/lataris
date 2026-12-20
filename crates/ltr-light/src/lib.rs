//! The Lataris light client: it follows the chain by headers alone, learns from compact block
//! filters ([P2P-20]) which blocks concern a wallet, and fetches only those (`docs/LIGHT.md`).
//! While too few filter peers are connected to cross-check the filters, it reads whole blocks
//! instead (block mode).
//!
//! [`engine::Engine`] makes every decision without I/O; [`Light`] runs it over plain sockets;
//! [`source::LightSource`] lets an `ltr-wallet` wallet follow the chain through it, and
//! [`LightNode`] serves the wallet service (`ltr-wallet-api`'s `NodeApi`).
#![forbid(unsafe_code)]

pub mod addrbook;
pub mod block;
pub mod cfheaders;
pub mod conn;
pub mod driver;
pub mod engine;
pub mod error;
pub mod fees;
pub mod headers;
pub mod node;
pub mod pins;
pub mod powcheck;
pub mod scan;
pub mod source;
pub mod store;

pub use block::{BlockError, PaymentState, verify_block};
pub use driver::Light;
pub use engine::{
    BroadcastState, LightConfig, PeerInfo, ScanCheckpoint, ScanMode, Status, Trust, scan_checkpoint,
};
pub use error::{HeaderError, LightError, StoreError};
pub use fees::{FeeOracle, FeePolicy};
pub use headers::NextBlock;
pub use node::LightNode;
pub use pins::PinnedSeed;
pub use source::LightSource;
