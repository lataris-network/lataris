//! Blocking JSON-RPC client, shared by `lataris-cli`, `ltr-wallet-cli` and `ltr-walletd`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::auth::Auth;

/// Why a call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientError {
    /// The server could not be reached, refused the credentials or sent garbage.
    Connection(String),
    /// The server answered with a JSON-RPC error.
    Rpc {
        /// JSON-RPC error code.
        code: i64,
        /// Error message.
        message: String,
    },
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connection(m) => f.write_str(m),
            Self::Rpc { code, message } => write!(f, "RPC error {code}: {message}"),
        }
    }
}

impl std::error::Error for ClientError {}

enum Credentials {
    /// Re-read on every call, so a restarted server's new cookie is picked up.
    Cookie(PathBuf),
    Header(String),
}

/// A JSON-RPC endpoint.
pub struct Client {
    url: String,
    credentials: Credentials,
    agent: ureq::Agent,
}

impl Client {
    fn new(url: &str, credentials: Credentials, timeout: Duration) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(timeout))
            .build()
            .into();
        Self {
            url: url.to_owned(),
            credentials,
            agent,
        }
    }

    /// Authenticate with the cookie file at `cookie` (see [`Auth::create_cookie`]).
    pub fn with_cookie(url: &str, cookie: &Path, timeout: Duration) -> Self {
        Self::new(url, Credentials::Cookie(cookie.to_owned()), timeout)
    }

    /// Authenticate with a fixed user and password.
    pub fn with_user(url: &str, user: &str, password: &str, timeout: Duration) -> Self {
        Self::new(
            url,
            Credentials::Header(Auth::header_for(user, password)),
            timeout,
        )
    }

    /// The endpoint URL.
    pub fn url(&self) -> &str {
        &self.url
    }

    fn header(&self) -> Result<String, ClientError> {
        match &self.credentials {
            Credentials::Header(h) => Ok(h.clone()),
            Credentials::Cookie(path) => Auth::header_from_cookie(path).map_err(|e| {
                ClientError::Connection(format!(
                    "cannot read {} ({e}); is the server running?",
                    path.display()
                ))
            }),
        }
    }

    /// Follow the server's event stream (`GET /events`, server-sent events). `on_event` gets each
    /// event's name (`block`, `disconnect`, `tx`, `lagged`), and an empty name for each keep-alive
    /// (about every 15 s); returning `false` stops. Without a stop it returns only with an error,
    /// when the connection fails or the server closes it.
    pub fn follow_events(&self, mut on_event: impl FnMut(&str) -> bool) -> Result<(), ClientError> {
        use std::io::BufRead;
        // No overall timeout: the stream stays open for as long as both ends run.
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(5)))
            .build()
            .into();
        let url = format!("{}/events", self.url.trim_end_matches('/'));
        let resp = match agent
            .get(&url)
            .header("Authorization", self.header()?)
            .call()
        {
            Ok(r) => r,
            Err(ureq::Error::StatusCode(401)) => {
                return Err(ClientError::Connection(
                    "authorization failed: wrong credentials or stale cookie".into(),
                ));
            }
            Err(e) => return Err(ClientError::Connection(format!("cannot reach {url}: {e}"))),
        };
        let reader = std::io::BufReader::new(resp.into_body().into_reader());
        for line in reader.lines() {
            let line = line.map_err(|e| ClientError::Connection(format!("event stream: {e}")))?;
            let name = if let Some(n) = line.strip_prefix("event:") {
                n.trim()
            } else if line.starts_with(':') {
                ""
            } else {
                continue;
            };
            if !on_event(name) {
                return Ok(());
            }
        }
        Err(ClientError::Connection("the event stream ended".into()))
    }

    /// Call `method` with positional `params`.
    pub fn call(&self, method: &str, params: &[Value]) -> Result<Value, ClientError> {
        self.request(method, &Value::Array(params.to_vec()))
    }

    /// Call `method` with `params`: an array (positional) or an object (named).
    pub fn request(&self, method: &str, params: &Value) -> Result<Value, ClientError> {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let mut resp = match self
            .agent
            .post(&self.url)
            .header("Authorization", self.header()?)
            .send_json(&body)
        {
            Ok(r) => r,
            Err(ureq::Error::StatusCode(401)) => {
                return Err(ClientError::Connection(
                    "authorization failed: wrong credentials or stale cookie".into(),
                ));
            }
            Err(e) => {
                return Err(ClientError::Connection(format!(
                    "cannot reach {}: {e}",
                    self.url
                )));
            }
        };
        let v: Value = resp
            .body_mut()
            .with_config()
            .limit(crate::MAX_BODY as u64)
            .read_json()
            .map_err(|e| ClientError::Connection(format!("bad response from {}: {e}", self.url)))?;
        match v.get("error") {
            None | Some(Value::Null) => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
            Some(e) => Err(ClientError::Rpc {
                code: e.get("code").and_then(Value::as_i64).unwrap_or(0),
                message: e
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            }),
        }
    }
}

/// Turn a command-line word into a JSON parameter: JSON if it is `true`, `false`, `null`, a
/// decimal integer without leading zeros (at most 15 digits), or starts with `[`, `{` or `"`;
/// otherwise a string. So hashes, hex and addresses are always strings.
pub fn param(word: &str) -> Value {
    let digits = word.strip_prefix('-').unwrap_or(word);
    let integer = word.len() <= 15
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (!digits.starts_with('0') || digits == "0");
    let looks_json =
        matches!(word, "true" | "false" | "null") || word.starts_with(['[', '{', '"']) || integer;
    if looks_json && let Ok(v) = serde_json::from_str(word) {
        return v;
    }
    json!(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameter_parsing() {
        assert_eq!(param("101"), json!(101));
        assert_eq!(param("-3"), json!(-3));
        assert_eq!(param("0"), json!(0));
        assert_eq!(param("true"), json!(true));
        assert_eq!(param("[1,2]"), json!([1, 2]));
        assert_eq!(param("\"x\""), json!("x"));
        let hash = "0000008e370c069c3fb45a7c4f56447cfcff04280b9de5ca4b5ac580da6fe085";
        assert_eq!(param(hash), json!(hash));
        assert_eq!(param("0200ff"), json!("0200ff"));
        assert_eq!(param("0123"), json!("0123"));
        assert_eq!(param("1234567890123456"), json!("1234567890123456"));
        assert_eq!(param("rlt1qxyz"), json!("rlt1qxyz"));
        assert_eq!(param("1.5"), json!("1.5"), "amounts stay decimal strings");
        assert_eq!(param("-"), json!("-"));
    }
}
