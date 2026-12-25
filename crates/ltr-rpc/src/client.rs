//! Blocking JSON-RPC client, shared by `lataris-cli`, `ltr-wallet-cli` and `ltr-walletd`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::auth::Auth;

pub use ltr_json::ClientError;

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
    max_answer: u64,
}

/// The HTTP client of a node or a service. It connects directly, also to a server elsewhere: a proxy that
/// the environment names (`ALL_PROXY` and the like) would be handed the password.
fn agent(timeout: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(timeout)
        .proxy(None)
        .build()
        .into()
}

impl Client {
    fn new(url: &str, credentials: Credentials, timeout: Duration) -> Self {
        let agent = agent(Some(timeout));
        Self {
            url: url.to_owned(),
            credentials,
            agent,
            max_answer: crate::MAX_BODY as u64,
        }
    }

    /// Read answers of up to `bytes` (default: [`crate::MAX_BODY`]), from a server the caller trusts.
    #[must_use]
    pub fn with_max_answer(mut self, bytes: u64) -> Self {
        self.max_answer = bytes;
        self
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
        let agent = agent(None);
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
            .limit(self.max_answer)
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

    /// An answer past the limit is refused, and read where the caller asked for more.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_largest_answer_is_the_caller_s_choice() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut s, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut part = [0; 1024];
                while !request.ends_with(b"}") {
                    let n = s.read(&mut part).unwrap();
                    request.extend_from_slice(part.get(..n).unwrap());
                }
                let body = json!({ "result": "x".repeat(1000) }).to_string();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\
                     Content-Length: {}\r\n\r\n",
                    body.len()
                );
                s.write_all((head + &body).as_bytes()).unwrap();
            }
        });
        let ask = |limit: u64| {
            Client::with_user(&url, "user", "password", Duration::from_secs(10))
                .with_max_answer(limit)
                .call("any", &[])
        };
        assert!(matches!(ask(500), Err(ClientError::Connection(_))));
        assert_eq!(ask(2000).unwrap(), json!("x".repeat(1000)));
        server.join().unwrap();
    }

    #[test]
    fn a_proxy_in_the_environment_is_never_used() {
        const NAME: &str = "client::tests::a_proxy_in_the_environment_is_never_used";
        // The test runs itself again with a proxy in its environment.
        if std::env::var_os("ALL_PROXY").is_none() {
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME])
                .env("ALL_PROXY", "http://127.0.0.1:9")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&run.stdout);
            assert!(run.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        let usual = ureq::Agent::new_with_defaults();
        assert!(usual.config().proxy().is_some(), "ureq by itself takes it");
        for timeout in [None, Some(Duration::from_secs(1))] {
            assert!(agent(timeout).config().proxy().is_none());
        }
    }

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
