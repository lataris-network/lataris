//! A method's parameters, positional (an array) or named (an object), and amounts in them.

use ltr_primitives::Amount;
use serde_json::Value;

use crate::error::{INVALID_PARAMETER, RpcError};

/// Positional or named parameters.
#[derive(Clone, Debug)]
pub struct Params<'a>(pub &'a Value);

impl<'a> Params<'a> {
    /// Parameter `i` of an array, or `name` of an object; `null` counts as absent.
    pub fn get(&self, i: usize, name: &str) -> Option<&'a Value> {
        let v = match self.0 {
            Value::Array(a) => a.get(i),
            Value::Object(o) => o.get(name),
            _ => None,
        };
        v.filter(|v| !v.is_null())
    }

    /// A string parameter that must be there.
    pub fn str(&self, i: usize, name: &str) -> Result<&'a str, RpcError> {
        self.opt_str(i, name)?
            .ok_or_else(|| RpcError::params(format!("missing parameter: {name}")))
    }

    /// A string parameter.
    pub fn opt_str(&self, i: usize, name: &str) -> Result<Option<&'a str>, RpcError> {
        self.get(i, name)
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| RpcError::params(format!("{name} must be a string")))
            })
            .transpose()
    }

    /// A non-negative integer parameter.
    pub fn opt_u64(&self, i: usize, name: &str) -> Result<Option<u64>, RpcError> {
        self.get(i, name)
            .map(|v| {
                v.as_u64().ok_or_else(|| {
                    RpcError::params(format!("{name} must be a non-negative integer"))
                })
            })
            .transpose()
    }

    /// A boolean parameter.
    pub fn opt_bool(&self, i: usize, name: &str) -> Result<Option<bool>, RpcError> {
        self.get(i, name)
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| RpcError::params(format!("{name} must be true or false")))
            })
            .transpose()
    }

    /// An amount parameter that must be there ([`parse_amount`]).
    pub fn amount(&self, i: usize, name: &str) -> Result<Amount, RpcError> {
        let v = self
            .get(i, name)
            .ok_or_else(|| RpcError::params(format!("missing parameter: {name}")))?;
        parse_amount(v, name)
    }
}

/// A decimal string of coins, or a whole number of coins.
pub fn parse_amount(v: &Value, name: &str) -> Result<Amount, RpcError> {
    let bad = |e: String| {
        RpcError::new(INVALID_PARAMETER, format!("{name}: {e}")).with_reason("amount_invalid")
    };
    match v {
        Value::String(s) => s.parse::<Amount>().map_err(|e| bad(e.to_string())),
        Value::Number(n) if n.is_u64() => n
            .to_string()
            .parse::<Amount>()
            .map_err(|e| bad(e.to_string())),
        _ => Err(bad("pass amounts as decimal strings, e.g. \"1.5\"".into())),
    }
}
