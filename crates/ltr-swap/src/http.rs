//! HTTP for chain sources and makers: HTTPS only (rustls with the `ring` provider and the
//! Mozilla roots), except plain HTTP to a loopback address when explicitly allowed (local
//! regtest chains and a maker behind its own Caddy on the same host).

use std::sync::Arc;
use std::time::Duration;

use rustls::crypto::CryptoProvider;

use crate::error::{Result, SwapError};

/// Largest response body read.
pub const MAX_BODY: u64 = 8 << 20;
/// Every request's overall timeout.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// A request method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// GET.
    Get,
    /// POST.
    Post,
}

/// A request.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    /// Method.
    pub method: Method,
    /// Absolute URL.
    pub url: &'a str,
    /// Body (POST).
    pub body: Option<&'a [u8]>,
    /// `Content-Type` of the body.
    pub content_type: Option<&'a str>,
    /// `user:password` for HTTP basic authentication (bitcoind RPC).
    pub basic_auth: Option<&'a str>,
    /// Largest response body read ([`MAX_BODY`] unless the client needs more).
    pub max_body: u64,
}

impl<'a> Request<'a> {
    /// A GET of `url`.
    pub const fn get(url: &'a str) -> Self {
        Self {
            method: Method::Get,
            url,
            body: None,
            content_type: None,
            basic_auth: None,
            max_body: MAX_BODY,
        }
    }

    /// A POST of `body` to `url`.
    pub const fn post(url: &'a str, body: &'a [u8], content_type: &'a str) -> Self {
        Self {
            method: Method::Post,
            url,
            body: Some(body),
            content_type: Some(content_type),
            basic_auth: None,
            max_body: MAX_BODY,
        }
    }
}

/// A response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    /// Status code.
    pub status: u16,
    /// Body.
    pub body: Vec<u8>,
}

impl Response {
    /// The body when the status is 2xx, else an error naming the status.
    pub fn ok(self) -> Result<Vec<u8>> {
        if (200..300).contains(&self.status) {
            Ok(self.body)
        } else {
            Err(SwapError::Http(format!(
                "status {}: {}",
                self.status,
                String::from_utf8_lossy(self.body.get(..200).unwrap_or(&self.body))
            )))
        }
    }
}

/// Something that sends HTTP requests.
pub trait Http: Send + Sync {
    /// Send `req`; a non-2xx status is a response, not an error.
    fn send(&self, req: &Request<'_>) -> Result<Response>;
}

/// Refuse a URL that is not HTTPS, unless it is plain HTTP to a loopback host and
/// `allow_plain_loopback`.
pub fn check_url(url: &str, allow_plain_loopback: bool) -> Result<()> {
    if url.starts_with("https://") {
        return Ok(());
    }
    let refuse = || Err(SwapError::Http(format!("refused: {url} is not https")));
    let Some(rest) = url.strip_prefix("http://") else {
        return refuse();
    };
    if !allow_plain_loopback {
        return refuse();
    }
    // The authority ends at the first '/', '?' or '#'; no user info is allowed.
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return refuse();
    }
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if matches!(host, "127.0.0.1" | "localhost" | "::1") {
        Ok(())
    } else {
        refuse()
    }
}

/// The `ring` provider, built by name: the one provider this workspace enables. rustls 0.23.48
/// marks its constructor deprecated because `ring` has no post-quantum key exchange, and rustls
/// 0.23.49 deprecates the `builder()` calls that picked it up by themselves, so a provider has to
/// be named in code, and this is the one place in this workspace that names one. The choice is
/// `ring`'s all the same: it keeps `aws-lc` (C code built with `cmake`) out of the build, the
/// Windows cross-build included, as the desktop app's update check does too. `expect`, not
/// `allow`: the build stops the day rustls lifts the deprecation, and this note is reread.
#[expect(
    deprecated,
    reason = "ring has no post-quantum key exchange; the alternative is aws-lc, built from C with cmake"
)]
fn ring_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// The TLS crypto provider every HTTPS client of this workspace uses (this one's ureq agent and
/// `ltr-walletd`'s webhook client): rustls's process default when one is installed, otherwise
/// `ring` installed as that default now, once, so that anything else in the process which asks
/// rustls for its default gets the same provider.
pub fn tls_provider() -> Arc<CryptoProvider> {
    if let Some(installed) = CryptoProvider::get_default() {
        return Arc::clone(installed);
    }
    // `Err` means another thread installed a provider between the check and here: that one is
    // the default, and it is the one read back below.
    let _ = ring_provider().install_default();
    CryptoProvider::get_default().map_or_else(|| Arc::new(ring_provider()), Arc::clone)
}

/// [`Http`] over ureq and rustls.
pub struct UreqHttp {
    agent: ureq::Agent,
    allow_plain_loopback: bool,
}

impl UreqHttp {
    /// A client; `allow_plain_loopback` permits `http://127.0.0.1…` (local chains).
    pub fn new(allow_plain_loopback: bool) -> Arc<Self> {
        // The ring provider, installed as rustls's process default if none is yet (walletd's TLS
        // client takes the same one), handed to ureq by name: ureq here has no provider of its own.
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::Rustls)
            .root_certs(ureq::tls::RootCerts::WebPki)
            .unversioned_rustls_crypto_provider(tls_provider())
            .build();
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            // A redirect is never followed: it could leave HTTPS, or carry the RPC password
            // elsewhere; a 3xx comes back as it is.
            .max_redirects(0)
            .timeout_global(Some(TIMEOUT))
            .tls_config(tls)
            .build()
            .new_agent();
        Arc::new(Self {
            agent,
            allow_plain_loopback,
        })
    }
}

impl Http for UreqHttp {
    fn send(&self, req: &Request<'_>) -> Result<Response> {
        check_url(req.url, self.allow_plain_loopback)?;
        let err = |e: ureq::Error| SwapError::Http(format!("{}: {e}", req.url));
        let auth = req.basic_auth.map(|a| {
            use base64::Engine as _;
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(a)
            )
        });
        let mut resp = match req.method {
            Method::Get => {
                let mut r = self.agent.get(req.url);
                if let Some(a) = &auth {
                    r = r.header("Authorization", a);
                }
                r.call().map_err(err)?
            }
            Method::Post => {
                let mut r = self.agent.post(req.url).header(
                    "Content-Type",
                    req.content_type.unwrap_or("application/octet-stream"),
                );
                if let Some(a) = &auth {
                    r = r.header("Authorization", a);
                }
                r.send(req.body.unwrap_or_default()).map_err(err)?
            }
        };
        let status = resp.status().as_u16();
        let body = resp
            .body_mut()
            .with_config()
            .limit(req.max_body)
            .read_to_vec()
            .map_err(err)?;
        Ok(Response { status, body })
    }
}

/// How a JSON-RPC client authenticates.
#[derive(Clone, Debug)]
pub enum RpcAuth {
    /// A fixed `user:password`.
    Fixed(String),
    /// The node's cookie file, read at every call (a restarted node writes a new one).
    Cookie(std::path::PathBuf),
}

impl RpcAuth {
    fn credentials(&self) -> Result<String> {
        match self {
            Self::Fixed(s) => Ok(s.clone()),
            Self::Cookie(p) => std::fs::read_to_string(p)
                .map(|s| s.trim().to_string())
                .map_err(|e| SwapError::Http(format!("{}: {e}", p.display()))),
        }
    }
}

/// A JSON-RPC endpoint (`bitcoind`, `latarisd`) with HTTP basic authentication.
pub struct JsonRpc {
    name: String,
    url: String,
    auth: RpcAuth,
    http: Arc<dyn Http>,
    max_body: u64,
}

impl JsonRpc {
    /// `name` for messages; `auth` is `user:password`.
    pub fn new(name: &str, url: &str, auth: &str, http: Arc<dyn Http>) -> Self {
        Self::with_auth(name, url, RpcAuth::Fixed(auth.to_string()), http)
    }

    /// With any [`RpcAuth`].
    pub fn with_auth(name: &str, url: &str, auth: RpcAuth, http: Arc<dyn Http>) -> Self {
        Self {
            name: format!("{name} {url}"),
            url: url.to_string(),
            auth,
            http,
            max_body: MAX_BODY,
        }
    }

    /// The same client, reading answers of up to `max_body` bytes.
    #[must_use]
    pub const fn with_max_body(mut self, max_body: u64) -> Self {
        self.max_body = max_body;
        self
    }

    /// The name used in messages.
    pub fn name(&self) -> &str {
        &self.name
    }

    fn err(&self, detail: &str) -> SwapError {
        SwapError::Source {
            source_name: self.name.clone(),
            detail: detail.to_string(),
        }
    }

    /// Call `method`: the `result`, or the node's error as `(code, message)`.
    pub fn call_raw(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<std::result::Result<serde_json::Value, (i64, String)>> {
        use serde_json::Value;
        let mut obj = serde_json::Map::new();
        obj.insert("jsonrpc".into(), Value::from("1.0"));
        obj.insert("id".into(), Value::from("ltr-swap"));
        obj.insert("method".into(), Value::from(method));
        obj.insert("params".into(), params);
        let body = Value::Object(obj);
        let body = serde_json::to_vec(&body).map_err(|e| self.err(&e.to_string()))?;
        let auth = self.auth.credentials()?;
        let mut req = Request::post(&self.url, &body, "application/json");
        req.basic_auth = Some(&auth);
        req.max_body = self.max_body;
        let resp = self.http.send(&req).map_err(|e| self.err(&e.to_string()))?;
        let v: Value = serde_json::from_slice(&resp.body)
            .map_err(|_| self.err(&format!("{method}: status {} and no JSON", resp.status)))?;
        match v.get("error") {
            Some(e) if !e.is_null() => Ok(Err((
                e.get("code").and_then(Value::as_i64).unwrap_or(0),
                e.get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            ))),
            _ => Ok(Ok(v.get("result").cloned().unwrap_or(Value::Null))),
        }
    }

    /// Call `method`; the `result`, or the node's error.
    pub fn call(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
        self.call_raw(method, params)?
            .map_err(|(code, msg)| self.err(&format!("{method}: {code} {msg}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tls_provider_is_ring_and_the_process_default() {
        let suites = |p: &CryptoProvider| {
            p.cipher_suites
                .iter()
                .map(rustls::SupportedCipherSuite::suite)
                .collect::<Vec<_>>()
        };
        let first = tls_provider();
        // The full ring suites: TLS 1.3 and TLS 1.2.
        let ring: Vec<_> = rustls::crypto::ring::ALL_CIPHER_SUITES
            .iter()
            .map(rustls::SupportedCipherSuite::suite)
            .collect();
        assert_eq!(suites(&first), ring);
        // Installed as the process default, the same one again on every call.
        let default = CryptoProvider::get_default().expect("a default is installed");
        assert!(Arc::ptr_eq(default, &first));
        assert!(Arc::ptr_eq(&tls_provider(), &first));
        // A client built from it works without any process-default lookup of its own.
        let _agent = UreqHttp::new(false);
    }

    #[test]
    fn only_https_or_allowed_loopback() {
        assert!(check_url("https://maker.example/v1/info", false).is_ok());
        assert!(check_url("http://maker.example/v1/info", true).is_err());
        assert!(check_url("http://127.0.0.1:3000/x", false).is_err());
        assert!(check_url("http://127.0.0.1:3000/x", true).is_ok());
        assert!(check_url("http://localhost/x", true).is_ok());
        assert!(check_url("http://[::1]:80/x", true).is_ok());
        assert!(check_url("http://127.0.0.1.evil.example/x", true).is_err());
        assert!(check_url("http://localhost@evil.example/x", true).is_err());
        assert!(check_url("ftp://127.0.0.1/x", true).is_err());
        assert!(
            check_url("HTTPS://maker.example/", false).is_err(),
            "scheme must be exact"
        );
    }

    #[test]
    fn non_2xx_is_an_error_from_ok() {
        assert_eq!(
            Response {
                status: 200,
                body: b"x".to_vec()
            }
            .ok()
            .unwrap_or_default(),
            b"x"
        );
        assert!(
            Response {
                status: 404,
                body: Vec::new()
            }
            .ok()
            .is_err()
        );
    }

    #[test]
    fn a_redirect_is_never_followed() {
        use std::io::{Read as _, Write as _};
        use std::sync::atomic::{AtomicUsize, Ordering};
        // Two loopback servers: the first redirects to the second.
        let second = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let target = format!("http://{}/elsewhere", second.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        second.set_nonblocking(true).unwrap();
        let waiter = std::thread::spawn(move || {
            let end = std::time::Instant::now() + Duration::from_secs(5);
            while std::time::Instant::now() < end {
                if let Ok((mut s, _)) = second.accept() {
                    h.fetch_add(1, Ordering::SeqCst);
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 1\r\n\r\nB");
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let first = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/info", first.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut s, _) = first.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let reply =
                format!("HTTP/1.1 302 Found\r\nlocation: {target}\r\ncontent-length: 0\r\n\r\n");
            let _ = s.write_all(reply.as_bytes());
        });
        let r = UreqHttp::new(true).send(&Request {
            method: Method::Get,
            url: &url,
            body: None,
            content_type: None,
            basic_auth: Some("user:secret"),
            max_body: MAX_BODY,
        });
        server.join().unwrap();
        waiter.join().unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 0, "the redirect was followed");
        assert!(r.is_err() || r.is_ok_and(|resp| resp.status == 302));
    }
}
