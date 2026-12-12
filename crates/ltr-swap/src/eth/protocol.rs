//! The maker's API for Ethereum pairs (LIP draft, Ethereum revision), beside the Bitcoin
//! pairs' `/v1/…`:
//!
//! - `GET /v1/evm/info`: the pinned deployment, pairs, limits, timeouts, both tips.
//! - `POST /v1/evm/quote`: a signed [`crate::eth::terms::EvmQuote`], valid 60 s; refused while
//!   a tip is stale or the kill switch is on.
//! - `POST /v1/evm/accept`: the quote back, `H`, the taker's Lataris key and swap address;
//!   signed [`crate::eth::terms::EvmTerms`].
//! - `GET /v1/evm/swap/{id}`: the maker's view of a swap.
//!
//! Amounts are decimal strings (wei do not fit a JSON number).

use std::sync::Arc;

use crate::chain::ChainTip;
use crate::error::{Result, SwapError};
use crate::eth::contract::u128_string;
use crate::eth::terms::EvmPair;
use crate::eth::{Address, Deployment, address_hex};
use crate::http::{Http, Request};
use crate::protocol::ErrorResponse;
use crate::record::State;
use crate::terms::Signed;
use crate::timeouts::Timeouts;

/// The API version of `/v1/evm/…`.
pub const EVM_API_VERSION: u32 = 1;

/// One Ethereum pair a maker trades.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EvmPairInfo {
    /// What and which way.
    pub pair: EvmPair,
    /// Smallest amount the taker may lock (C1 units).
    #[serde(with = "u128_string")]
    pub min_c1: u128,
    /// Largest amount the taker may lock.
    #[serde(with = "u128_string")]
    pub max_c1: u128,
    /// The timeouts the maker's terms use.
    pub timeouts: Timeouts,
}

/// `GET /v1/evm/info`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EvmInfoResponse {
    /// [`EVM_API_VERSION`].
    pub api_version: u32,
    /// The maker's name.
    pub name: String,
    /// The maker's ML-DSA-65 identity key (hex).
    pub identity_pk: String,
    /// The Lataris network.
    #[serde(with = "crate::net::serde_network")]
    pub lataris: ltr_primitives::Network,
    /// The `SwapLock` deployment the maker uses (the app checks it against its own pin).
    pub deployment: Deployment,
    /// The maker's address.
    #[serde(with = "address_hex")]
    pub maker_eth: Address,
    /// What it trades.
    pub pairs: Vec<EvmPairInfo>,
    /// Its view of the Lataris tip.
    pub lataris_tip: ChainTip,
    /// Its view of the Ethereum tip.
    pub eth_tip: ChainTip,
    /// The kill switch is on.
    pub paused: bool,
}

/// `POST /v1/evm/quote`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EvmQuoteRequest {
    /// What and which way.
    pub pair: EvmPair,
    /// What the taker would lock.
    #[serde(with = "u128_string")]
    pub amount_c1: u128,
}

/// `POST /v1/evm/accept`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EvmAcceptRequest {
    /// The signed quote, as the maker gave it.
    pub quote: Signed,
    /// `H` (hex).
    pub hash_lock: String,
    /// The taker's Lataris leaf key (hex).
    pub taker_ltr_pk: String,
    /// The taker's swap address.
    #[serde(with = "address_hex")]
    pub taker_eth: Address,
}

/// `GET /v1/evm/swap/{id}`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EvmStatusResponse {
    /// The swap's id (hex).
    pub swap_id: String,
    /// The maker's state.
    pub state: State,
    /// The maker's lock transaction (hex), once built.
    pub lock_tx: Option<String>,
}

/// A maker of Ethereum pairs, over HTTPS ([`EvmMakerClient`]) or in-process (tests).
pub trait EvmMakerApi: Send + Sync {
    /// `GET /v1/evm/info`.
    fn info(&self) -> Result<EvmInfoResponse>;
    /// `POST /v1/evm/quote`.
    fn quote(&self, req: &EvmQuoteRequest) -> Result<Signed>;
    /// `POST /v1/evm/accept`.
    fn accept(&self, req: &EvmAcceptRequest) -> Result<Signed>;
    /// `GET /v1/evm/swap/{id}`.
    fn status(&self, swap_id: &[u8; 16]) -> Result<EvmStatusResponse>;
}

/// A maker at a base URL.
pub struct EvmMakerClient {
    base: String,
    http: Arc<dyn Http>,
}

impl EvmMakerClient {
    /// A client of the maker at `base`.
    pub fn new(base: &str, http: Arc<dyn Http>) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            http,
        }
    }

    /// The base URL.
    pub fn url(&self) -> &str {
        &self.base
    }

    fn read<T: serde::de::DeserializeOwned>(&self, status: u16, body: &[u8]) -> Result<T> {
        if (200..300).contains(&status) {
            return serde_json::from_slice(body)
                .map_err(|e| SwapError::Http(format!("{}: bad JSON: {e}", self.base)));
        }
        let why = serde_json::from_slice::<ErrorResponse>(body).map_or_else(
            |_| String::from_utf8_lossy(body.get(..200).unwrap_or(body)).to_string(),
            |e| e.error,
        );
        Err(SwapError::Refused(format!("maker {}: {why}", self.base)))
    }

    fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        let url = format!("{}{path}", self.base);
        let r = self.http.send(&Request::get(&url))?;
        self.read(r.status, &r.body)
    }

    fn post<B: serde::Serialize, T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T> {
        let url = format!("{}{path}", self.base);
        let bytes = serde_json::to_vec(body).map_err(|e| SwapError::Http(e.to_string()))?;
        let r = self
            .http
            .send(&Request::post(&url, &bytes, "application/json"))?;
        self.read(r.status, &r.body)
    }
}

impl EvmMakerApi for EvmMakerClient {
    fn info(&self) -> Result<EvmInfoResponse> {
        self.get("/v1/evm/info")
    }

    fn quote(&self, req: &EvmQuoteRequest) -> Result<Signed> {
        self.post("/v1/evm/quote", req)
    }

    fn accept(&self, req: &EvmAcceptRequest) -> Result<Signed> {
        self.post("/v1/evm/accept", req)
    }

    fn status(&self, swap_id: &[u8; 16]) -> Result<EvmStatusResponse> {
        self.get(&format!("/v1/evm/swap/{}", hex::encode(swap_id)))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::eth::Asset;
    use crate::eth::terms::EvmDirection;
    use crate::testutil::CannedHttp;

    #[test]
    fn evm_client_paths_and_refusals() {
        let http = Arc::new(CannedHttp::default());
        let c = EvmMakerClient::new("https://maker.example/", http.clone());
        http.on(
            "POST",
            "https://maker.example/v1/evm/quote",
            200,
            r#"{"bytes":"0102","signature":"03"}"#,
        );
        let q = c
            .quote(&EvmQuoteRequest {
                pair: EvmPair {
                    asset: Asset::Usdc,
                    direction: EvmDirection::BuyLtr,
                },
                amount_c1: 5_000_000,
            })
            .unwrap();
        assert_eq!(q.bytes, vec![1, 2]);
        let posted = http.posted.lock().unwrap().last().unwrap().1.clone();
        let v: serde_json::Value = serde_json::from_slice(&posted).unwrap();
        assert_eq!(v["amount_c1"], "5000000", "u128 as a decimal string");
        assert_eq!(v["pair"]["asset"], "usdc");
        assert_eq!(v["pair"]["direction"], "buy_ltr");
        http.on(
            "POST",
            "https://maker.example/v1/evm/accept",
            409,
            r#"{"error":"refused: paused"}"#,
        );
        let err = c
            .accept(&EvmAcceptRequest {
                quote: q,
                hash_lock: "00".repeat(32),
                taker_ltr_pk: String::new(),
                taker_eth: [1; 20],
            })
            .unwrap_err();
        assert!(err.to_string().contains("paused"));
        http.on(
            "GET",
            &format!("https://maker.example/v1/evm/swap/{}", "07".repeat(16)),
            200,
            r#"{"swap_id":"07","state":"locked","lock_tx":null}"#,
        );
        assert_eq!(c.status(&[7; 16]).unwrap().state, State::Locked);
    }
}
