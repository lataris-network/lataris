//! Readers for the services' JSON results. Every field is checked against what the API documents, so
//! a changed or broken service gives [`Error::Response`] naming the field, never a wrong number. The
//! same checks as `packages/sdk/src/json.ts`.

use serde_json::{Map, Value};

use crate::amount::read_amount;
use crate::error::Error;

/// A JSON object as the services return it.
pub type JsonObject = Map<String, Value>;

fn bad(what: &str, message: impl std::fmt::Display) -> Error {
    Error::Response(format!("{what}: {message}"))
}

pub(crate) fn obj(value: Value, what: &str) -> Result<JsonObject, Error> {
    match value {
        Value::Object(o) => Ok(o),
        _ => Err(bad(what, "expected an object")),
    }
}

pub(crate) fn arr(value: Value, what: &str) -> Result<Vec<Value>, Error> {
    match value {
        Value::Array(a) => Ok(a),
        _ => Err(bad(what, "expected a list")),
    }
}

pub(crate) fn string(o: &JsonObject, key: &str, what: &str) -> Result<String, Error> {
    o.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| bad(what, format!("{key} is not text")))
}

/// A string, or `None` when the field is `null` or missing.
pub(crate) fn opt_string(o: &JsonObject, key: &str, what: &str) -> Result<Option<String>, Error> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(bad(what, format!("{key} is not text"))),
    }
}

pub(crate) fn boolean(o: &JsonObject, key: &str, what: &str) -> Result<bool, Error> {
    o.get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| bad(what, format!("{key} is not true or false")))
}

/// A non-negative integer (heights, counts, ids, Unix seconds, fee rates).
pub(crate) fn int(o: &JsonObject, key: &str, what: &str) -> Result<u64, Error> {
    o.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| bad(what, format!("{key} is not a whole number")))
}

/// A non-negative integer, or `None` when the field is `null` or missing.
pub(crate) fn opt_int(o: &JsonObject, key: &str, what: &str) -> Result<Option<u64>, Error> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => int(o, key, what).map(Some),
    }
}

/// The amount `key` in units: see [`read_amount`].
pub(crate) fn units(o: &JsonObject, key: &str, what: &str) -> Result<u64, Error> {
    read_amount(o, key).map_err(|e| bad(what, e))
}

/// A list of strings.
pub(crate) fn strings(o: &JsonObject, key: &str, what: &str) -> Result<Vec<String>, Error> {
    let Some(Value::Array(items)) = o.get(key) else {
        return Err(bad(what, format!("{key} is not a list")));
    };
    items
        .iter()
        .enumerate()
        .map(|(i, v)| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| bad(what, format!("{key}[{i}] is not text")))
        })
        .collect()
}

fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A 64-digit lowercase hex hash or transaction id from an answer.
pub(crate) fn hash(value: &Value, what: &str) -> Result<String, Error> {
    match value.as_str() {
        Some(s) if is_hash(s) => Ok(s.to_owned()),
        _ => Err(bad(what, "not a 64-digit hex hash")),
    }
}

/// A hash or txid the caller gives: 64 hex digits, sent in lowercase.
pub(crate) fn check_hash(value: &str, what: &str) -> Result<String, Error> {
    let lower = value.to_ascii_lowercase();
    if is_hash(&lower) {
        Ok(lower)
    } else {
        Err(Error::Invalid(format!("{what} must be 64 hex digits")))
    }
}

/// Hex the caller gives (a transaction): whole bytes, sent in lowercase.
pub(crate) fn check_hex(value: &str, what: &str) -> Result<String, Error> {
    let ok = !value.is_empty()
        && value.len().is_multiple_of(2)
        && value.bytes().all(|b| b.is_ascii_hexdigit());
    if ok {
        Ok(value.to_ascii_lowercase())
    } else {
        Err(Error::Invalid(format!("{what} must be hex")))
    }
}
