//! Lataris pool protocol v2 messages (docs/POOL.md §2–§3): newline-delimited JSON over TCP.
//!
//! Version 2 (RandomX-LTR, ADR 0022) adds the RandomX keys to `notify` (`seed_hash`, `next_seed_hash`). A miner
//! asks for it in `subscribe` (`"protocol": "lataris-pool/2"`); one that asks for another version, or none, is
//! refused, so a version 1 miner cannot submit work hashed with the wrong algorithm.
//!
//! A miner sends requests `{"id", "method", "params"}`; the pool answers each with
//! `{"id", "result", "error"}` and sends notifications `{"id": null, "method", "params"}`.

use ltr_consensus::pow::U256;
use serde_json::{Value, json};

/// The protocol name and version, returned by `subscribe`.
pub const PROTOCOL: &str = "lataris-pool/2";
/// Longest line a miner may send, in bytes, newline included (docs/POOL.md §2).
pub const MAX_CLIENT_LINE: usize = 4096;
/// Longest line the pool sends. Miners should accept lines of this length.
pub const MAX_POOL_LINE: usize = 65_536;
/// Longest `agent` and `worker` strings.
pub const MAX_NAME_LEN: usize = 64;

/// The error codes of docs/POOL.md §3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    /// The line is not JSON.
    Parse,
    /// JSON, but not a request object.
    InvalidRequest,
    /// Unknown method.
    UnknownMethod,
    /// Missing or malformed parameters.
    BadParams,
    /// Anything else.
    Other,
    /// The job id is unknown (never sent on this connection, or too old).
    JobNotFound,
    /// The same header was already credited.
    Duplicate,
    /// The header's hash is above the job's share target.
    LowDifficulty,
    /// `submit` before `authorize`, or a second user on one connection.
    Unauthorized,
    /// `authorize` before `subscribe`.
    NotSubscribed,
    /// The job's parent block is no longer the tip.
    Stale,
    /// `time` is outside the window of docs/POOL.md §6.
    BadTime,
    /// `extranonce2` is not exactly the subscribed size.
    BadExtranonce2,
    /// The payout address is not valid for the pool's network.
    BadAddress,
    /// The miner speaks another protocol version.
    WrongProtocol,
    /// More shares a second than the connection may send.
    TooFast,
}

impl ErrorCode {
    /// The numeric code.
    pub fn code(self) -> i64 {
        match self {
            Self::Parse => -32_700,
            Self::InvalidRequest => -32_600,
            Self::UnknownMethod => -32_601,
            Self::BadParams => -32_602,
            Self::Other => 20,
            Self::JobNotFound => 21,
            Self::Duplicate => 22,
            Self::LowDifficulty => 23,
            Self::Unauthorized => 24,
            Self::NotSubscribed => 25,
            Self::Stale => 26,
            Self::BadTime => 27,
            Self::BadExtranonce2 => 28,
            Self::BadAddress => 29,
            Self::WrongProtocol => 30,
            Self::TooFast => 31,
        }
    }
}

/// A request from a miner.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    /// Echoed in the response: a number or a string.
    pub id: Value,
    /// The method.
    pub method: String,
    /// Its parameters (an object; `null` when absent).
    pub params: Value,
}

/// A request that could not be read: the id to answer with (`null` if unknown), the code and
/// a message.
pub type BadRequest = (Value, ErrorCode, String);

/// Parse one line (without its newline).
pub fn parse_request(line: &[u8]) -> Result<Request, BadRequest> {
    let v: Value = serde_json::from_slice(line)
        .map_err(|e| (Value::Null, ErrorCode::Parse, format!("not JSON: {e}")))?;
    let Value::Object(mut o) = v else {
        return Err((
            Value::Null,
            ErrorCode::InvalidRequest,
            "not an object".into(),
        ));
    };
    let id = o.remove("id").unwrap_or(Value::Null);
    if !(id.is_u64() || id.is_string()) {
        return Err((
            Value::Null,
            ErrorCode::InvalidRequest,
            "id must be a non-negative integer or a string".into(),
        ));
    }
    let Some(Value::String(method)) = o.remove("method") else {
        return Err((id, ErrorCode::InvalidRequest, "no method".into()));
    };
    let params = o.remove("params").unwrap_or(Value::Null);
    if !(params.is_object() || params.is_null()) {
        return Err((id, ErrorCode::BadParams, "params must be an object".into()));
    }
    Ok(Request { id, method, params })
}

/// A success response line (no newline).
pub fn response_ok(id: &Value, result: &Value) -> String {
    json!({ "id": id, "result": result, "error": null }).to_string()
}

/// An error response line (no newline).
pub fn response_err(id: &Value, code: ErrorCode, message: &str) -> String {
    json!({
        "id": id,
        "result": null,
        "error": { "code": code.code(), "message": message },
    })
    .to_string()
}

/// A notification line (no newline).
pub fn notification(method: &str, params: &Value) -> String {
    json!({ "id": null, "method": method, "params": params }).to_string()
}

/// A target as 64 hex digits, big-endian (the order a hash is compared in, [CONV-3]).
pub fn target_hex(t: U256) -> String {
    hex::encode(t.to_be_bytes::<32>())
}

/// Read [`target_hex`] back.
pub fn parse_target_hex(s: &str) -> Option<U256> {
    let bytes: [u8; 32] = hex::decode(s).ok()?.try_into().ok()?;
    Some(U256::from_be_bytes(bytes))
}

/// A `submit` request's parameters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submit {
    /// The job.
    pub job_id: String,
    /// The miner's extranonce (raw bytes; length checked against the job later).
    pub extranonce2: Vec<u8>,
    /// Header time.
    pub time: u64,
    /// Header nonce.
    pub nonce: u64,
}

/// Read `submit` parameters.
pub fn parse_submit(p: &Value) -> Result<Submit, String> {
    let job_id = p
        .get("job_id")
        .and_then(Value::as_str)
        .ok_or("job_id must be a string")?;
    if job_id.len() > MAX_NAME_LEN {
        return Err("job_id too long".into());
    }
    let en2 = p
        .get("extranonce2")
        .and_then(Value::as_str)
        .ok_or("extranonce2 must be a hex string")?;
    if en2.len() > 2 * MAX_NAME_LEN {
        return Err("extranonce2 too long".into());
    }
    let extranonce2 = hex::decode(en2).map_err(|_| "extranonce2 is not hex")?;
    let time = p
        .get("time")
        .and_then(Value::as_u64)
        .ok_or("time must be an unsigned integer")?;
    let nonce = p
        .get("nonce")
        .and_then(Value::as_u64)
        .ok_or("nonce must be an unsigned 64-bit integer")?;
    Ok(Submit {
        job_id: job_id.to_owned(),
        extranonce2,
        time,
        nonce,
    })
}

/// An optional short name (`agent`, `worker`): printable ASCII, at most [`MAX_NAME_LEN`].
pub fn parse_name(p: &Value, field: &str) -> Result<String, String> {
    match p.get(field) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s))
            if s.len() <= MAX_NAME_LEN && s.bytes().all(|b| b.is_ascii_graphic() || b == b' ') =>
        {
            Ok(s.clone())
        }
        Some(_) => Err(format!(
            "{field} must be printable ASCII, at most {MAX_NAME_LEN} bytes"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_requests_and_refuses_malformed_ones() {
        let r = parse_request(br#"{"id":7,"method":"subscribe","params":{"agent":"x"}}"#)
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!((r.id, r.method.as_str()), (json!(7), "subscribe"));
        let r = parse_request(br#"{"id":"a","method":"subscribe"}"#)
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(r.params, Value::Null);

        let code = |line: &[u8]| parse_request(line).err().map(|e| e.1);
        assert_eq!(code(b"{"), Some(ErrorCode::Parse));
        assert_eq!(code(b"[1]"), Some(ErrorCode::InvalidRequest));
        assert_eq!(
            code(br#"{"id":-1,"method":"x"}"#),
            Some(ErrorCode::InvalidRequest)
        );
        assert_eq!(code(br#"{"id":1}"#), Some(ErrorCode::InvalidRequest));
        assert_eq!(
            code(br#"{"id":1,"method":"x","params":[1]}"#),
            Some(ErrorCode::BadParams)
        );
    }

    #[test]
    fn reads_submit_parameters() {
        let p = json!({"job_id": "1f", "extranonce2": "0a0b0c0d", "time": 5, "nonce": u64::MAX});
        assert_eq!(
            parse_submit(&p),
            Ok(Submit {
                job_id: "1f".into(),
                extranonce2: vec![10, 11, 12, 13],
                time: 5,
                nonce: u64::MAX
            })
        );
        for bad in [
            json!({"job_id": 1, "extranonce2": "00", "time": 5, "nonce": 1}),
            json!({"job_id": "1", "extranonce2": "zz", "time": 5, "nonce": 1}),
            json!({"job_id": "1", "extranonce2": "00", "time": -5, "nonce": 1}),
            json!({"job_id": "1", "extranonce2": "00", "time": 5, "nonce": 1.5}),
            json!({"job_id": "1", "extranonce2": "00", "time": 5}),
        ] {
            assert!(parse_submit(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn targets_round_trip_big_endian() {
        let t = U256::from(0x1234u64) << 200;
        let h = target_hex(t);
        assert_eq!(h.len(), 64);
        assert!(h.starts_with("00000000001234"), "{h}");
        assert_eq!(parse_target_hex(&h), Some(t));
        assert_eq!(parse_target_hex("00"), None);
        assert_eq!(
            parse_name(&json!({"worker": "rig-1"}), "worker"),
            Ok("rig-1".into())
        );
        assert!(parse_name(&json!({"worker": "a\nb"}), "worker").is_err());
    }
}
