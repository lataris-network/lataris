//! A maker over HTTPS ([`MakerApi`]): no relay, the app talks to the maker directly (design §1).
//! The maker sees the app's IP address, amounts and hashes (stated in the swap screen's help).

use std::sync::Arc;

use crate::error::{Result, SwapError};
use crate::http::{Http, Request};
use crate::protocol::{
    AbortRequest, AbortResponse, AcceptRequest, ErrorResponse, InfoResponse, MakerApi,
    QuoteRequest, StatusResponse,
};
use crate::terms::Signed;

/// A maker at a base URL (`https://maker.example`).
pub struct MakerClient {
    base: String,
    http: Arc<dyn Http>,
}

impl MakerClient {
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

impl MakerApi for MakerClient {
    fn info(&self) -> Result<InfoResponse> {
        self.get("/v1/info")
    }

    fn quote(&self, req: &QuoteRequest) -> Result<Signed> {
        self.post("/v1/quote", req)
    }

    fn accept(&self, req: &AcceptRequest) -> Result<Signed> {
        self.post("/v1/accept", req)
    }

    fn status(&self, swap_id: &[u8; 16]) -> Result<StatusResponse> {
        self.get(&format!("/v1/swap/{}", hex::encode(swap_id)))
    }

    fn abort(&self, req: &AbortRequest) -> Result<AbortResponse> {
        self.post("/v1/abort", req)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::terms::Direction;
    use crate::testutil::CannedHttp;

    #[test]
    fn quote_round_trip_and_refusal_text() {
        let http = Arc::new(CannedHttp::default());
        let c = MakerClient::new("https://maker.example/", http.clone());
        http.on(
            "POST",
            "https://maker.example/v1/quote",
            200,
            r#"{"bytes":"0102","signature":"03"}"#,
        );
        let q = c
            .quote(&QuoteRequest {
                direction: Direction::SellBtcForLtr,
                amount_c1: 1,
            })
            .unwrap();
        assert_eq!(q.bytes, vec![1, 2]);
        http.on(
            "POST",
            "https://maker.example/v1/accept",
            409,
            r#"{"error":"the quote has expired"}"#,
        );
        let req = AcceptRequest {
            quote: q,
            hash_lock: String::new(),
            taker_ltr_pk: String::new(),
            taker_btc_pk: String::new(),
        };
        let e = c.accept(&req).unwrap_err().to_string();
        assert!(e.contains("the quote has expired"), "{e}");
    }
}
