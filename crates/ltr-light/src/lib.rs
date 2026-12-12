//! The Lataris light client: it follows the chain by headers alone, learns from compact block
//! filters ([P2P-20]) which blocks concern a wallet, and fetches only those (`docs/LIGHT.md`).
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
pub mod headers;
pub mod node;
pub mod powcheck;
pub mod scan;
pub mod source;
pub mod store;

pub use block::{BlockError, PaymentState, verify_block};
pub use driver::Light;
pub use engine::{BroadcastState, LightConfig, Status};
pub use error::{HeaderError, LightError, StoreError};
pub use node::LightNode;
pub use source::LightSource;
