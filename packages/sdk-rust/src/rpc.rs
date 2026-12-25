//! JSON-RPC 2.0 over HTTP with Basic auth, for `latarisd` (docs/RPC.md) and `ltr-walletd`
//! (docs/WALLET.md), with the services' cookie files. Blocking.
//!
//! Plain HTTP only (no TLS): both services listen on loopback, and the cookie is the key to the whole
//! API (the wallet's can spend), so keep the client on the same machine as the service, or behind
//! your own authenticated tunnel. Proxy settings in the environment are ignored for the same reason:
//! the credentials never go through a proxy.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ltr_primitives::Network;
use serde_json::{Value, json};

use crate::error::{Error, RpcError};
use crate::network::{default_rpc_port, default_wallet_port};

/// How long a call may take by default.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long connecting may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// The largest answer read (the node's own request limit, `ltr_rpc::MAX_BODY`).
pub const MAX_RESPONSE_BYTES: u64 = 64 << 20;
/// How much of an error answer is kept for diagnosis, in characters.
const BODY_SNIPPET: usize = 500;

/// HTTP Basic credentials: for a cookie file, `__cookie__` and the hex after the colon.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    /// The user name.
    pub username: String,
    /// The password.
    pub password: String,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print the password.
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .field("password", &"<hidden>")
            .finish()
    }
}

/// A function that reads credentials.
pub type CredentialFn = dyn Fn() -> Result<Credentials, Error> + Send + Sync;

/// Where a client gets its credentials.
#[derive(Clone, Default)]
pub enum CredentialSource {
    /// No `Authorization` header.
    #[default]
    None,
    /// Fixed credentials: a 401 is final.
    Fixed(Credentials),
    /// A cookie file, read for the first call and again once after a 401, so a client follows a
    /// service that restarted (and wrote a new cookie) without being restarted itself.
    Cookie(PathBuf),
    /// A function, called like a cookie file is read.
    Custom(Arc<CredentialFn>),
}

impl fmt::Debug for CredentialSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Fixed(c) => f.debug_tuple("Fixed").field(c).finish(),
            Self::Cookie(p) => f.debug_tuple("Cookie").field(p).finish(),
            Self::Custom(_) => f.write_str("Custom(..)"),
        }
    }
}

impl CredentialSource {
    fn load(&self) -> Result<Option<Credentials>, Error> {
        match self {
            Self::None => Ok(None),
            Self::Fixed(c) => Ok(Some(c.clone())),
            Self::Cookie(path) => read_cookie(path).map(Some),
            Self::Custom(f) => f().map(Some),
        }
    }

    const fn rereadable(&self) -> bool {
        matches!(self, Self::Cookie(_) | Self::Custom(_))
    }
}

/// The services' default base directory, where the node puts it: `~/.lataris` (`$HOME`) on unix and
/// `%LOCALAPPDATA%\Lataris` on Windows, which has no `HOME`.
pub fn default_data_dir() -> Result<PathBuf, Error> {
    default_data_dir_in(|name| std::env::var_os(name))
}

#[cfg(unix)]
fn default_data_dir_in(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Result<PathBuf, Error> {
    env("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".lataris"))
        .ok_or_else(|| {
            Error::Credentials("no home directory: give the data directory explicitly".into())
        })
}

#[cfg(windows)]
fn default_data_dir_in(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Result<PathBuf, Error> {
    env("LOCALAPPDATA")
        .filter(|d| !d.is_empty())
        .map(|d| PathBuf::from(d).join("Lataris"))
        .ok_or_else(|| {
            Error::Credentials("LOCALAPPDATA is not set: give the data directory explicitly".into())
        })
}

fn base_dir(data_dir: Option<&Path>) -> Result<PathBuf, Error> {
    data_dir.map_or_else(default_data_dir, |d| Ok(d.to_owned()))
}

/// The node's cookie file: `<datadir>/<network>/.cookie` (docs/RPC.md).
pub fn node_cookie_path(network: Network, data_dir: Option<&Path>) -> Result<PathBuf, Error> {
    Ok(base_dir(data_dir)?.join(network.name()).join(".cookie"))
}

/// The wallet service's cookie file: `<walletdir>/.cookie`, by default
/// `<datadir>/<network>/wallet/.cookie` (docs/WALLET.md).
pub fn wallet_cookie_path(
    network: Network,
    wallet_dir: Option<&Path>,
    data_dir: Option<&Path>,
) -> Result<PathBuf, Error> {
    let dir = match wallet_dir {
        Some(d) => d.to_owned(),
        None => base_dir(data_dir)?.join(network.name()).join("wallet"),
    };
    Ok(dir.join(".cookie"))
}

/// Credentials from a cookie file's text (`__cookie__:<hex>`, or any `user:password`).
pub fn parse_cookie(text: &str) -> Result<Credentials, Error> {
    let line = text.trim();
    match line.split_once(':') {
        Some((user, password))
            if !user.is_empty() && !password.is_empty() && !line.contains(['\r', '\n']) =>
        {
            Ok(Credentials {
                username: user.to_owned(),
                password: password.to_owned(),
            })
        }
        _ => Err(Error::Credentials(
            "the cookie file does not hold one user:password line".into(),
        )),
    }
}

/// Read a cookie file: [`Error::Credentials`] when it is missing or malformed.
pub fn read_cookie(path: &Path) -> Result<Credentials, Error> {
    let text = std::fs::read_to_string(path).map_err(|e| {
        Error::Credentials(format!(
            "cannot read {} ({e}): is the service running, and is this its data directory?",
            path.display()
        ))
    })?;
    parse_cookie(&text)
}

/// Standard base64 with padding (RFC 4648), for the `Authorization` header.
fn base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let sym = |i: u32| {
        let c = usize::try_from(i & 63).ok().and_then(|i| ALPHABET.get(i));
        char::from(c.copied().unwrap_or(b'='))
    };
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let n = (b(0) << 16) | (b(1) << 8) | b(2);
        out.push(sym(n >> 18));
        out.push(sym(n >> 12));
        out.push(if chunk.len() > 1 { sym(n >> 6) } else { '=' });
        out.push(if chunk.len() > 2 { sym(n) } else { '=' });
    }
    out
}

fn authorization(c: &Credentials) -> String {
    format!(
        "Basic {}",
        base64(format!("{}:{}", c.username, c.password).as_bytes())
    )
}

/// Refuse a floating-point number anywhere in the parameters: amounts travel as decimal strings of
/// LTR, and the wallet service reads a bare number as whole LTR, not units.
fn check_no_float(v: &Value) -> Result<(), Error> {
    match v {
        Value::Number(n) if n.is_f64() => Err(Error::Invalid(
            "pass amounts as decimal strings of LTR (format_ltr), never floating-point numbers"
                .into(),
        )),
        Value::Array(items) => items.iter().try_for_each(check_no_float),
        Value::Object(o) => o.values().try_for_each(check_no_float),
        _ => Ok(()),
    }
}

fn check_params(params: Value) -> Result<Value, Error> {
    let params = match params {
        Value::Null => Value::Array(Vec::new()),
        p @ (Value::Array(_) | Value::Object(_)) => p,
        _ => {
            return Err(Error::Invalid(
                "parameters are a list (positional) or an object (named)".into(),
            ));
        }
    };
    check_no_float(&params)?;
    Ok(params)
}

/// Check one JSON-RPC response object and return its result, or its error.
pub fn read_response(body: Value, id: u64, method: &str) -> Result<Value, Error> {
    let Value::Object(mut r) = body else {
        return Err(Error::Response(format!(
            "{method}: the answer is not a JSON-RPC response"
        )));
    };
    if r.get("id").and_then(Value::as_u64) != Some(id) {
        return Err(Error::Response(format!(
            "{method}: the answer is for another request (id {})",
            r.get("id").unwrap_or(&Value::Null)
        )));
    }
    match r.remove("error") {
        None | Some(Value::Null) => {}
        Some(e) => {
            let code = e.get("code").and_then(Value::as_i64);
            let message = e.get("message").and_then(Value::as_str);
            let (Some(code), Some(message)) = (code, message) else {
                return Err(Error::Response(format!(
                    "{method}: malformed error in the answer"
                )));
            };
            return Err(Error::Rpc(RpcError {
                code,
                message: message.to_owned(),
                method: method.to_owned(),
            }));
        }
    }
    r.remove("result").ok_or_else(|| {
        Error::Response(format!(
            "{method}: the answer has neither a result nor an error"
        ))
    })
}

/// A JSON-RPC 2.0 client for `latarisd` or `ltr-walletd` (`POST /` with Basic auth). One client may
/// be shared between threads.
///
/// Amounts in answers come as decimal strings with integer `*_units` beside them; the typed clients
/// read both. A number with a fraction elsewhere in a raw answer (`pingtime`, for example) is read by
/// `serde_json` as an `f64`.
pub struct JsonRpcClient {
    url: String,
    auth: CredentialSource,
    agent: ureq::Agent,
    timeout: Duration,
    credentials: Mutex<Option<Credentials>>,
    next_id: AtomicU64,
}

impl fmt::Debug for JsonRpcClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsonRpcClient")
            .field("url", &self.url)
            .field("auth", &self.auth)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl JsonRpcClient {
    /// A client for `url` (for example `http://127.0.0.1:47534/`), with a 30-second timeout.
    pub fn new(url: impl Into<String>, auth: CredentialSource) -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .max_redirects(0)
            .proxy(None)
            .build()
            .into();
        Self {
            url: url.into(),
            auth,
            agent,
            timeout: DEFAULT_TIMEOUT,
            credentials: Mutex::new(None),
            next_id: AtomicU64::new(1),
        }
    }

    /// The same client with another default timeout (a `getblocktemplate` long-poll needs more than
    /// 60 seconds).
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The service's URL.
    pub fn url(&self) -> &str {
        &self.url
    }

    fn header(&self, fresh: bool) -> Result<Option<String>, Error> {
        let mut cached = self
            .credentials
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if fresh || cached.is_none() {
            *cached = self.auth.load()?;
        }
        Ok(cached.as_ref().map(authorization))
    }

    fn transport(&self, what: &str, e: &ureq::Error) -> Error {
        let timed_out = matches!(e, ureq::Error::Timeout(_));
        let message = if timed_out {
            format!("{what}: no answer from {} in time", self.url)
        } else {
            format!("{what}: cannot reach {} ({e})", self.url)
        };
        Error::Transport {
            url: self.url.clone(),
            message,
            timed_out,
        }
    }

    fn post(&self, body: &str, what: &str, timeout: Duration) -> Result<Value, Error> {
        let mut retried = false;
        loop {
            let mut req = self
                .agent
                .post(&self.url)
                .config()
                .timeout_global(Some(timeout))
                .build()
                .header("Content-Type", "application/json")
                .header("Accept", "application/json");
            if let Some(h) = self.header(retried)? {
                req = req.header("Authorization", h);
            }
            let mut resp = req.send(body).map_err(|e| self.transport(what, &e))?;
            let status = resp.status().as_u16();
            let raw = resp
                .body_mut()
                .with_config()
                .limit(MAX_RESPONSE_BYTES)
                .read_to_vec()
                .map_err(|e| self.transport(what, &e))?;
            if status == 401 {
                if self.auth.rereadable() && !retried {
                    retried = true;
                    continue;
                }
                return Err(Error::Auth {
                    message: format!("{what}: the credentials were refused (401)"),
                    body: snippet(&raw),
                });
            }
            if status != 200 {
                return Err(Error::Http {
                    status,
                    message: format!("{what}: HTTP {status} from {}", self.url),
                    body: snippet(&raw),
                });
            }
            return serde_json::from_slice(&raw)
                .map_err(|e| Error::Response(format!("{what}: the answer is not JSON ({e})")));
        }
    }

    fn take_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Call `method` with `params`: a list (positional), an object (named; the wallet service only)
    /// or `null` (none). Returns the raw result, or an [`Error`] ([`Error::Rpc`] for an error
    /// answer).
    pub fn call(&self, method: &str, params: Value) -> Result<Value, Error> {
        self.call_with_timeout(method, params, self.timeout)
    }

    /// [`Self::call`] with its own timeout.
    pub fn call_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, Error> {
        let params = check_params(params)?;
        let id = self.take_id();
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        read_response(self.post(&body.to_string(), method, timeout)?, id, method)
    }

    /// Several calls in one request. Each answer is the result, or the [`RpcError`] of that call, in
    /// the order of the calls; an answer that is malformed or missing fails the whole batch.
    pub fn batch(
        &self,
        calls: Vec<(String, Value)>,
    ) -> Result<Vec<Result<Value, RpcError>>, Error> {
        if calls.is_empty() {
            return Ok(Vec::new());
        }
        let mut requests = Vec::with_capacity(calls.len());
        let mut ids = Vec::with_capacity(calls.len());
        for (method, params) in &calls {
            let id = self.take_id();
            ids.push(id);
            requests.push(
                json!({"jsonrpc": "2.0", "id": id, "method": method, "params": check_params(params.clone())?}),
            );
        }
        let answer = self.post(&Value::Array(requests).to_string(), "batch", self.timeout)?;
        let Value::Array(answers) = answer else {
            return Err(Error::Response("batch: the answer is not a list".into()));
        };
        let mut by_id: HashMap<u64, Value> = answers
            .into_iter()
            .filter_map(|a| Some((a.get("id")?.as_u64()?, a)))
            .collect();
        ids.into_iter()
            .zip(calls)
            .map(|(id, (method, _))| {
                let answer = by_id
                    .remove(&id)
                    .ok_or_else(|| Error::Response(format!("batch: no answer for {method}")))?;
                match read_response(answer, id, &method) {
                    Ok(v) => Ok(Ok(v)),
                    Err(Error::Rpc(e)) => Ok(Err(e)),
                    Err(e) => Err(e),
                }
            })
            .collect()
    }
}

fn snippet(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw)
        .chars()
        .take(BODY_SNIPPET)
        .collect()
}

/// `http://<host>:<port>/`.
pub fn local_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/")
}

/// A client for the local node of `network`, authenticated by its cookie file (in `data_dir`, by
/// default `~/.lataris`), on `port` (by default the network's).
pub fn node_rpc(
    network: Network,
    data_dir: Option<&Path>,
    port: Option<u16>,
) -> Result<JsonRpcClient, Error> {
    let port = port.unwrap_or_else(|| default_rpc_port(network));
    Ok(JsonRpcClient::new(
        local_url(port),
        CredentialSource::Cookie(node_cookie_path(network, data_dir)?),
    ))
}

/// A client for the local `ltr-walletd` of `network`, authenticated by its cookie file.
pub fn wallet_rpc(
    network: Network,
    wallet_dir: Option<&Path>,
    data_dir: Option<&Path>,
    port: Option<u16>,
) -> Result<JsonRpcClient, Error> {
    let port = port.unwrap_or_else(|| default_wallet_port(network));
    Ok(JsonRpcClient::new(
        local_url(port),
        CredentialSource::Cookie(wallet_cookie_path(network, wallet_dir, data_dir)?),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[cfg(unix)]
    #[test]
    fn the_default_data_dir_is_where_the_node_keeps_it_on_unix() {
        let env = |name: &str| (name == "HOME").then(|| OsString::from("/home/ann"));
        assert_eq!(
            default_data_dir_in(env).unwrap(),
            Path::new("/home/ann/.lataris")
        );
        // An empty HOME, and the Windows variables, are no home.
        let empty = |name: &str| (name == "HOME").then(OsString::new);
        assert!(default_data_dir_in(empty).is_err());
        let windows = |name: &str| {
            matches!(name, "LOCALAPPDATA" | "USERPROFILE").then(|| OsString::from("/x"))
        };
        assert!(default_data_dir_in(windows).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn the_default_data_dir_is_where_the_node_keeps_it_on_windows() {
        let env = |name: &str| {
            match name {
                "LOCALAPPDATA" => Some(r"C:\Users\ann\AppData\Local"),
                "USERPROFILE" | "HOME" => Some(r"C:\Users\ann"),
                _ => None,
            }
            .map(OsString::from)
        };
        assert_eq!(
            default_data_dir_in(env).unwrap(),
            Path::new(r"C:\Users\ann\AppData\Local\Lataris")
        );
        let none = |name: &str| (name == "USERPROFILE").then(|| OsString::from(r"C:\Users\ann"));
        assert!(default_data_dir_in(none).is_err());
    }

    #[test]
    fn a_proxy_in_the_environment_is_never_used() {
        const NAME: &str = "rpc::tests::a_proxy_in_the_environment_is_never_used";
        // The test runs itself again with a proxy in its environment.
        if std::env::var_os("ALL_PROXY").is_none() {
            let run = std::process::Command::new(std::env::current_exe().expect("this program"))
                .args(["--exact", NAME])
                .env("ALL_PROXY", "http://127.0.0.1:9")
                .output()
                .expect("run");
            let said = String::from_utf8_lossy(&run.stdout);
            assert!(run.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        let usual = ureq::Agent::new_with_defaults();
        assert!(usual.config().proxy().is_some(), "ureq by itself takes it");
        let client = JsonRpcClient::new("http://127.0.0.1:47534/", CredentialSource::None);
        assert!(client.agent.config().proxy().is_none());
    }

    #[test]
    fn base64_rfc4648_vectors() {
        for (input, out) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(input.as_bytes()), out, "{input:?}");
        }
        assert_eq!(base64(&[0xfb, 0xff]), "+/8=");
    }

    #[test]
    fn cookies() {
        let c = parse_cookie("__cookie__:abc123\n").expect("cookie");
        assert_eq!(
            (c.username.as_str(), c.password.as_str()),
            ("__cookie__", "abc123")
        );
        assert_eq!(
            parse_cookie("u:p:q").expect("colon in password").password,
            "p:q"
        );
        for bad in ["", "nocolon", ":p", "u:", "u:p\nv:q"] {
            assert!(
                matches!(parse_cookie(bad), Err(Error::Credentials(_))),
                "{bad:?}"
            );
        }
        assert!(
            !format!("{c:?}").contains("abc123"),
            "the password is never printed"
        );
    }

    #[test]
    fn default_paths() {
        let d = Path::new("/d");
        assert_eq!(
            node_cookie_path(Network::Regtest, Some(d)).expect("path"),
            Path::new("/d/regtest/.cookie")
        );
        assert_eq!(
            wallet_cookie_path(Network::Main, None, Some(d)).expect("path"),
            Path::new("/d/main/wallet/.cookie")
        );
        assert_eq!(
            wallet_cookie_path(Network::Main, Some(Path::new("/w")), Some(d)).expect("path"),
            Path::new("/w/.cookie")
        );
    }

    #[test]
    fn floats_never_leave_the_client() {
        assert!(matches!(check_params(json!([1.5])), Err(Error::Invalid(_))));
        assert!(matches!(
            check_params(json!({"a": {"b": [0.1]}})),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(check_params(json!("x")), Err(Error::Invalid(_))));
        assert_eq!(check_params(Value::Null).expect("none"), json!([]));
        assert_eq!(
            check_params(json!([1, -2, "1.5"])).expect("ints"),
            json!([1, -2, "1.5"])
        );
    }
}
