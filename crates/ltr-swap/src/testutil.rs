//! Test helpers shared by this crate's unit tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::error::{Result, SwapError};
use crate::http::{Http, Method, Request, Response};

/// An [`Http`] that answers from a table of `"GET url"` / `"POST url"` to (status, body), and
/// records the POST bodies it got.
#[derive(Default)]
pub(crate) struct CannedHttp {
    pub(crate) answers: Mutex<BTreeMap<String, (u16, Vec<u8>)>>,
    pub(crate) posted: Mutex<Vec<(String, Vec<u8>)>>,
}

impl CannedHttp {
    /// Answer a JSON-RPC call of `method` (any URL) with `result` (or an error when `error` is
    /// a `(code, message)`).
    pub(crate) fn on_rpc(&self, method: &str, result: &str, error: Option<(i64, &str)>) {
        let body = match error {
            None => format!(r#"{{"result":{result},"error":null,"id":"ltr-swap"}}"#),
            Some((code, msg)) => format!(
                r#"{{"result":null,"error":{{"code":{code},"message":"{msg}"}},"id":"ltr-swap"}}"#
            ),
        };
        let status = if error.is_some() { 500 } else { 200 };
        self.answers
            .lock()
            .unwrap()
            .insert(format!("RPC {method}"), (status, body.into_bytes()));
    }

    pub(crate) fn on(&self, method: &str, url: &str, status: u16, body: &str) {
        self.answers.lock().unwrap().insert(
            format!("{method} {url}"),
            (status, body.as_bytes().to_vec()),
        );
    }
}

impl Http for CannedHttp {
    fn send(&self, req: &Request<'_>) -> Result<Response> {
        let m = match req.method {
            Method::Get => "GET",
            Method::Post => "POST",
        };
        if req.method == Method::Post {
            self.posted
                .lock()
                .unwrap()
                .push((req.url.to_string(), req.body.unwrap_or_default().to_vec()));
        }
        let rpc_method = req
            .body
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(b).ok())
            .and_then(|v| v.get("method").and_then(|m| m.as_str()).map(str::to_string));
        let key = match rpc_method {
            Some(method) => format!("RPC {method}"),
            None => format!("{m} {}", req.url),
        };
        match self.answers.lock().unwrap().get(&key) {
            // As the real client: an answer longer than the request's limit is not read.
            Some((_, body)) if body.len() as u64 > req.max_body => Err(SwapError::Http(format!(
                "{key}: the answer is longer than {} bytes",
                req.max_body
            ))),
            Some((status, body)) => Ok(Response {
                status: *status,
                body: body.clone(),
            }),
            None => Err(SwapError::Http(format!("no canned answer for {key}"))),
        }
    }
}
