//! The maker's HTTPS API (design §3.2) and its JSON messages.
//!
//! - `GET /v1/info`: pairs, limits, timeouts, each chain's tip time.
//! - `POST /v1/quote`: a signed quote, valid 60 s; refused when a tip is stale.
//! - `POST /v1/accept`: the signed quote back, `H` and the taker's keys; signed terms.
//! - `GET /v1/swap/{id}`: the maker's view of a swap.
//! - `POST /v1/abort`: the maker co-signs the joint leaf to return the taker's LTR early, only
//!   while it has not locked (and then never will).

use crate::chain::ChainTip;
use crate::error::Result;
use crate::lataris::PreparedSpend;
use crate::net::SwapNetworks;
use crate::record::State;
use crate::terms::{Direction, Signed};
use crate::timeouts::Timeouts;

/// The API version this crate speaks.
pub const API_VERSION: u32 = 1;

/// One direction a maker trades.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PairInfo {
    /// Which way (from the taker's side).
    pub direction: Direction,
    /// Smallest amount the taker may lock (C1 units).
    pub min_c1: u64,
    /// Largest amount the taker may lock.
    pub max_c1: u64,
    /// The timeouts the maker's terms use.
    pub timeouts: Timeouts,
}

/// `GET /v1/info`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InfoResponse {
    /// [`API_VERSION`].
    pub api_version: u32,
    /// The maker's name.
    pub name: String,
    /// The maker's ML-DSA-65 identity key (hex), whose SHA-256 the maker list names.
    pub identity_pk: String,
    /// The networks.
    pub networks: SwapNetworks,
    /// What it trades.
    pub pairs: Vec<PairInfo>,
    /// Its view of the Lataris tip.
    pub lataris_tip: ChainTip,
    /// Its view of the Bitcoin tip.
    pub bitcoin_tip: ChainTip,
    /// The kill switch is on: no quotes, no new locks.
    pub paused: bool,
}

/// `POST /v1/quote`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QuoteRequest {
    /// Which way.
    pub direction: Direction,
    /// What the taker would lock.
    pub amount_c1: u64,
}

/// `POST /v1/accept`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AcceptRequest {
    /// The signed quote, as the maker gave it.
    pub quote: Signed,
    /// `H` (hex).
    pub hash_lock: String,
    /// The taker's Lataris leaf key (hex, 1,952 bytes).
    pub taker_ltr_pk: String,
    /// The taker's Bitcoin HTLC key (hex, 33 bytes).
    pub taker_btc_pk: String,
}

/// `GET /v1/swap/{id}`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StatusResponse {
    /// The swap's id (hex).
    pub swap_id: String,
    /// The maker's state.
    pub state: State,
    /// The maker's lock transaction (display hex), once built.
    pub lock_txid: Option<String>,
}

/// `POST /v1/abort`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AbortRequest {
    /// The swap's id (hex).
    pub swap_id: String,
    /// The joint-leaf spend the taker prepared.
    pub prepared: PreparedSpend,
}

/// The maker's signature for the joint leaf.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AbortResponse {
    /// ML-DSA-65 signature (hex).
    pub signature: String,
}

/// An error body.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ErrorResponse {
    /// What went wrong.
    pub error: String,
}

/// A maker, over HTTPS ([`crate::client::MakerClient`]) or in-process (tests).
pub trait MakerApi: Send + Sync {
    /// `GET /v1/info`.
    fn info(&self) -> Result<InfoResponse>;
    /// `POST /v1/quote`.
    fn quote(&self, req: &QuoteRequest) -> Result<Signed>;
    /// `POST /v1/accept`.
    fn accept(&self, req: &AcceptRequest) -> Result<Signed>;
    /// `GET /v1/swap/{id}`.
    fn status(&self, swap_id: &[u8; 16]) -> Result<StatusResponse>;
    /// `POST /v1/abort`.
    fn abort(&self, req: &AbortRequest) -> Result<AbortResponse>;
}
