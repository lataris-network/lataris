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
/// the environment names (`ALL_PROXY` and the like) would be handed the password. It follows no redirect: a server that
/// sends one has read the request, whatever happens at the other address.
fn agent(timeout: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(timeout)
        .max_redirects(0)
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
        let authorization = self.header()?;
        let sent = self.send(&authorization, method, params);
        self.read(sent.map_err(|e| self.unanswered(&e))?)
    }

    /// [`Self::call`], for a caller to whom it matters whether the server can have read `params`. A failure says so:
    /// `false` only if it is certain that no byte of the request left (there is no cookie to read, the server's name is
    /// not known, nothing listens at its address), `true` for every other one, an answer and a timeout too.
    pub fn call_or_unsent(
        &self,
        method: &str,
        params: &[Value],
    ) -> Result<Value, (ClientError, bool)> {
        let authorization = self.header().map_err(|e| (e, false))?;
        let sent = self.send(&authorization, method, &Value::Array(params.to_vec()));
        let resp = sent.map_err(|e| (self.unanswered(&e), may_have_left(&e)))?;
        self.read(resp).map_err(|e| (e, true))
    }

    fn send(
        &self,
        authorization: &str,
        method: &str,
        params: &Value,
    ) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        self.agent
            .post(&self.url)
            .header("Authorization", authorization)
            .send_json(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
    }

    /// Why a request got no answer.
    fn unanswered(&self, e: &ureq::Error) -> ClientError {
        ClientError::Connection(match e {
            ureq::Error::StatusCode(401) => {
                "authorization failed: wrong credentials or stale cookie".into()
            }
            e => format!("cannot reach {}: {e}", self.url),
        })
    }

    fn read(&self, mut resp: ureq::http::Response<ureq::Body>) -> Result<Value, ClientError> {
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

/// Whether a request that failed with `e` may have reached the server. Only a connection that is being made is refused,
/// and it is made before anything is sent.
fn may_have_left(e: &ureq::Error) -> bool {
    match e {
        ureq::Error::HostNotFound => false,
        ureq::Error::Io(io) => io.kind() != std::io::ErrorKind::ConnectionRefused,
        _ => true,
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

    /// Whether the server can have read a request is said for certain only where nothing was sent: no cookie, no such
    /// name, nothing listening. A server that answers, refuses, hangs up or is silent may have it.
    #[test]
    fn a_request_that_never_left_says_so() {
        use std::io::{Read, Write};
        /// A server that reads a request and answers `reply`; without one it keeps silent.
        fn server(reply: Option<&'static str>) -> String {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/", l.local_addr().unwrap());
            std::thread::spawn(move || {
                let mut open = Vec::new();
                for mut c in l.incoming().flatten() {
                    let _ = c.read(&mut [0; 4096]);
                    match reply {
                        Some(r) => drop(c.write_all(r.as_bytes())),
                        None => open.push(c),
                    }
                }
            });
            url
        }
        let ask = |url: &str, seconds: u64| {
            let c = Client::with_user(url, "user", "password", Duration::from_secs(seconds));
            let (e, may_have_left) = c.call_or_unsent("any", &[]).unwrap_err();
            // The same failure as that of a plain call.
            assert!(matches!(e, ClientError::Connection(_)), "{url}: {e}");
            may_have_left
        };
        let off = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let nowhere = format!("http://{}/", off.local_addr().unwrap());
        drop(off);
        // Windows asks a closed port three times, for two seconds, before it says that nothing listens there.
        assert!(!ask(&nowhere, 30));
        let cookie = Path::new("/nonexistent/.cookie");
        let c = Client::with_cookie(&nowhere, cookie, Duration::from_secs(1));
        assert!(!c.call_or_unsent("any", &[]).unwrap_err().1);
        let unauthorized = "HTTP/1.1 401 No\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
        for reply in [Some(""), Some("no HTTP\r\n\r\n"), Some(unauthorized)] {
            assert!(ask(&server(reply), 30), "{reply:?}");
        }
        assert!(ask(&server(None), 1), "silent");
        // One that read the request and names another place, where nothing listens.
        let elsewhere = format!(
            "HTTP/1.1 302 Found\r\nlocation: {nowhere}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
        );
        assert!(ask(&server(Some(elsewhere.leak())), 30), "a redirect");
        // An answer is one, also if it is an error.
        let error = "HTTP/1.1 200 OK\r\ncontent-length: 35\r\nconnection: close\r\n\r\n\
                     {\"error\":{\"code\":-26,\"message\":\"\"}}";
        let c = Client::with_user(&server(Some(error)), "u", "p", Duration::from_secs(1));
        let (e, may_have_left) = c.call_or_unsent("any", &[]).unwrap_err();
        assert!(matches!(e, ClientError::Rpc { code: -26, .. }), "{e}");
        assert!(may_have_left);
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
