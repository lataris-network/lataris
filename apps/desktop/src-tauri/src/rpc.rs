//! A small JSON-RPC client for the app's own children on 127.0.0.1, with HTTP Basic auth from
//! their cookie files (`__cookie__:<hex>`, mode 0600). It speaks HTTP/1.1 with `Connection: close`
//! and nothing else: no TLS, no redirects, no other hosts.
//!
//! The cookies stay in this process. The web page never sees them: it signs in with a one-time
//! token from `websignin` (see [`crate::supervisor`]).
//!
//! Before the app trusts a port, [`Client::check_identity`] makes sure the program answering there
//! is the one that wrote the cookie: another local user could have bound the port first, or after a
//! child exited.

use std::fmt;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

/// The largest response read (the calls the app makes answer a few hundred bytes).
const MAX_RESPONSE: u64 = 4 << 20;
/// How many made-up passwords go with the cookie in [`Client::check_identity`]. A program that
/// does not know the cookie can only guess which request carries it: one chance in
/// `DECOYS + 1`.
pub const DECOYS: usize = 3;
/// The fewest characters a cookie's secret has for the check (the children write 64 hex digits):
/// a made-up password as long can then never be guessed or equal the cookie.
const MIN_SECRET: usize = 16;

/// What [`Client::check_identity`] found on the port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Identity {
    /// The program that wrote the cookie answers: it refused every made-up password and accepted
    /// the cookie.
    Confirmed,
    /// Nothing settles it yet (nothing listens, no cookie yet, the cookie changed during the
    /// check, no answer in time): ask again later. Why, for the log.
    Unsettled(String),
    /// Another program answers on the port: why, for the operator.
    Impostor(String),
}

/// Why a call failed.
#[derive(Debug)]
pub enum RpcError {
    /// The cookie file is missing or unreadable (the program has not started yet, or has stopped).
    NoCookie(String),
    /// Nothing answered on the port.
    Connect(String),
    /// An HTTP error status (401: the cookie is not this program's).
    Http(u16),
    /// The program answered with a JSON-RPC error.
    Rpc {
        /// JSON-RPC error code.
        code: i64,
        /// Its message.
        message: String,
    },
    /// The answer could not be read.
    Bad(String),
}

impl RpcError {
    /// Whether the program answered at all (an RPC error is an answer).
    pub fn answered(&self) -> bool {
        matches!(self, Self::Rpc { .. })
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCookie(e) => write!(f, "no RPC cookie yet: {e}"),
            Self::Connect(e) => write!(f, "cannot connect: {e}"),
            Self::Http(401) => write!(f, "HTTP 401: the RPC cookie was refused"),
            Self::Http(s) => write!(f, "HTTP {s}"),
            Self::Rpc { code, message } => write!(f, "error {code}: {message}"),
            Self::Bad(e) => write!(f, "bad response: {e}"),
        }
    }
}

impl std::error::Error for RpcError {}

/// A client for one program: its port on 127.0.0.1 and its cookie file.
#[derive(Clone, Debug)]
pub struct Client {
    port: u16,
    cookie: PathBuf,
    timeout: Duration,
}

impl Client {
    /// A client for `127.0.0.1:port`, authenticating with the cookie in `cookie`.
    pub fn new(port: u16, cookie: &Path, timeout: Duration) -> Self {
        Self {
            port,
            cookie: cookie.to_path_buf(),
            timeout,
        }
    }

    /// The same client with another timeout.
    #[must_use]
    pub fn with_timeout(&self, timeout: Duration) -> Self {
        Self {
            timeout,
            ..self.clone()
        }
    }

    /// Call `method` with positional `params`.
    pub fn call(&self, method: &str, params: &Value) -> Result<Value, RpcError> {
        // Read the cookie on every call: each start of the program writes a new one.
        let cookie = self.read_cookie()?;
        answer(&self.post(&cookie, &request_body(method, params))?)
    }

    /// Whether the program answering on the port is the one that wrote the cookie, not another
    /// program that took the port (bound it before the child, or after the child exited).
    ///
    /// The cookie file is readable only by this user, so another user's program cannot know the
    /// cookie. The same `method` call (one that changes nothing) is sent [`DECOYS`] + 1 times at
    /// once: once with the cookie and [`DECOYS`] times with made-up passwords of the same form,
    /// the cookie at a random place. The program that wrote the cookie refuses the made-up ones
    /// (HTTP 401) and answers the cookie. Another program cannot tell them apart: if it accepts
    /// them all, or refuses them all, it is caught; to pass it must guess which one is real.
    pub fn check_identity(&self, method: &str) -> Identity {
        let cookie = match self.read_cookie() {
            Ok(c) => c,
            Err(e) => return Identity::Unsettled(e.to_string()),
        };
        let probes = match probes(&cookie) {
            Ok(p) => p,
            Err(e) => {
                return Identity::Unsettled(format!("{}: {e}", self.cookie.display()));
            }
        };
        let body = request_body(method, &json!([]));
        let answers: Vec<Result<Value, RpcError>> = thread::scope(|s| {
            let started: Vec<_> = probes
                .iter()
                .map(|(_, credential)| {
                    let body = body.as_str();
                    thread::Builder::new()
                        .name("rpc-check".into())
                        .spawn_scoped(s, move || answer(&self.post(credential, body)?))
                })
                .collect();
            started
                .into_iter()
                .map(|t| match t {
                    Ok(h) => h
                        .join()
                        .unwrap_or_else(|_| Err(RpcError::Bad("the check stopped".to_owned()))),
                    Err(e) => Err(RpcError::Connect(format!("cannot start the check: {e}"))),
                })
                .collect()
        });
        // A child writes its cookie before it listens, so a cookie read just before the child
        // wrote a new one is refused by that very child: then the next check settles it.
        let changed = !self.read_cookie().is_ok_and(|now| now == cookie);
        judge(
            probes.iter().map(|(real, _)| *real).zip(answers),
            changed,
            &self.cookie,
        )
    }

    /// The cookie (`user:secret`), read now.
    fn read_cookie(&self) -> Result<String, RpcError> {
        std::fs::read_to_string(&self.cookie)
            .map(|c| c.trim().to_owned())
            .map_err(|e| RpcError::NoCookie(format!("{}: {e}", self.cookie.display())))
    }

    /// POST `body` to `/` with HTTP Basic `credential` (`user:password`); the raw response.
    fn post(&self, credential: &str, body: &str) -> Result<Vec<u8>, RpcError> {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let mut stream = TcpStream::connect_timeout(&addr, self.timeout)
            .map_err(|e| RpcError::Connect(format!("{addr}: {e}")))?;
        stream
            .set_read_timeout(Some(self.timeout))
            .and_then(|()| stream.set_write_timeout(Some(self.timeout)))
            .map_err(|e| RpcError::Connect(e.to_string()))?;
        let request = format!(
            "POST / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Basic {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.port,
            STANDARD.encode(credential),
            body.len()
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|e| RpcError::Connect(e.to_string()))?;
        let mut raw = Vec::new();
        stream
            .take(MAX_RESPONSE)
            .read_to_end(&mut raw)
            .map_err(|e| RpcError::Bad(e.to_string()))?;
        Ok(raw)
    }
}

fn request_body(method: &str, params: &Value) -> String {
    json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string()
}

/// The result of a JSON-RPC response, or why there is none.
fn answer(raw: &[u8]) -> Result<Value, RpcError> {
    let (status, body) = parse_http(raw)?;
    if status != 200 {
        return Err(RpcError::Http(status));
    }
    let v: Value = serde_json::from_slice(&body).map_err(|e| RpcError::Bad(e.to_string()))?;
    if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
        return Err(RpcError::Rpc {
            code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        });
    }
    Ok(v.get("result").cloned().unwrap_or(Value::Null))
}

/// The credentials of one check, in the order they are sent: the cookie (`true`) at a random place
/// among [`DECOYS`] made-up ones (`false`). A made-up one has the cookie's user and as many random
/// lowercase hex digits as its secret, so only the cookie's owner can tell them apart.
fn probes(cookie: &str) -> Result<Vec<(bool, String)>, String> {
    let random = |n: usize| {
        let mut b = vec![0u8; n];
        getrandom::fill(&mut b)
            .map(|()| b)
            .map_err(|e| format!("no randomness available: {e}"))
    };
    let (user, secret) = cookie
        .split_once(':')
        .ok_or_else(|| "the cookie file holds no `user:secret`".to_owned())?;
    if secret.len() < MIN_SECRET {
        return Err(format!(
            "the cookie's secret is shorter than {MIN_SECRET} characters"
        ));
    }
    let place = random(1)?
        .first()
        .map_or(0, |b| usize::from(*b) % (DECOYS + 1));
    let mut out = Vec::with_capacity(DECOYS + 1);
    for i in 0..=DECOYS {
        if i == place {
            out.push((true, cookie.to_owned()));
            continue;
        }
        let made_up: String = random(secret.len())?
            .iter()
            .filter_map(|b| char::from_digit(u32::from(b & 0x0f), 16))
            .collect();
        if made_up.len() != secret.len() || made_up == secret {
            return Err("cannot make a password unlike the cookie".to_owned());
        }
        out.push((false, format!("{user}:{made_up}")));
    }
    Ok(out)
}

/// What the answers to a check's requests say (`true`: the request with the cookie). Only an
/// answer the cookie's owner would never give names another program; anything inconclusive
/// (no connection, no answer in time, an unreadable one) leaves it unsettled.
fn judge(
    answers: impl IntoIterator<Item = (bool, Result<Value, RpcError>)>,
    cookie_changed: bool,
    cookie: &Path,
) -> Identity {
    let mut unsettled = None;
    let mut real = None;
    for (is_real, a) in answers {
        if is_real {
            real = Some(a.map(|_| ()));
            continue;
        }
        match a {
            // Refused, as the cookie's owner refuses it.
            Err(RpcError::Http(401)) => {}
            // It ran the call (an RPC error is an answer too).
            Ok(_) | Err(RpcError::Rpc { .. }) => {
                return Identity::Impostor("it accepted a made-up password".to_owned());
            }
            Err(RpcError::Http(s)) => {
                return Identity::Impostor(format!(
                    "it answered a made-up password with HTTP {s} instead of refusing it"
                ));
            }
            Err(e) => {
                unsettled.get_or_insert_with(|| e.to_string());
            }
        }
    }
    if let Some(e) = unsettled {
        return Identity::Unsettled(e);
    }
    match real {
        Some(Ok(()) | Err(RpcError::Rpc { .. })) => Identity::Confirmed,
        Some(Err(RpcError::Http(401))) if cookie_changed => {
            Identity::Unsettled("the cookie changed during the check".to_owned())
        }
        Some(Err(RpcError::Http(401))) => {
            Identity::Impostor(format!("it refused the cookie in {}", cookie.display()))
        }
        Some(Err(e)) => Identity::Unsettled(e.to_string()),
        None => Identity::Unsettled("the cookie was not sent".to_owned()),
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Split an HTTP/1.1 response into its status and body (decoding a chunked body).
pub fn parse_http(raw: &[u8]) -> Result<(u16, Vec<u8>), RpcError> {
    let bad = |m: &str| RpcError::Bad(m.to_owned());
    let end = find(raw, b"\r\n\r\n").ok_or_else(|| bad("no end of headers"))?;
    let head = std::str::from_utf8(raw.get(..end).unwrap_or_default())
        .map_err(|_| bad("headers are not UTF-8"))?;
    let body = raw.get(end + 4..).unwrap_or_default();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.strip_prefix("HTTP/1."))
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| bad("no status line"))?;
    let mut chunked = false;
    let mut length = None;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            if k == "transfer-encoding" && v.eq_ignore_ascii_case("chunked") {
                chunked = true;
            } else if k == "content-length" {
                length = v.parse::<usize>().ok();
            }
        }
    }
    if chunked {
        return Ok((status, dechunk(body)?));
    }
    let body = match length {
        Some(n) => body
            .get(..n)
            .ok_or_else(|| bad("body shorter than Content-Length"))?,
        None => body,
    };
    Ok((status, body.to_vec()))
}

fn dechunk(mut rest: &[u8]) -> Result<Vec<u8>, RpcError> {
    let bad = |m: &str| RpcError::Bad(m.to_owned());
    let mut out = Vec::new();
    loop {
        let eol = find(rest, b"\r\n").ok_or_else(|| bad("truncated chunk size"))?;
        let size_line = std::str::from_utf8(rest.get(..eol).unwrap_or_default())
            .map_err(|_| bad("chunk size is not text"))?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16).map_err(|_| bad("bad chunk size"))?;
        rest = rest.get(eol + 2..).unwrap_or_default();
        if size == 0 {
            return Ok(out);
        }
        out.extend_from_slice(rest.get(..size).ok_or_else(|| bad("truncated chunk"))?);
        rest = rest
            .get(size + 2..)
            .ok_or_else(|| bad("truncated chunk end"))?;
    }
}

/// Whether `token` looks like a `websignin` token (64 lowercase hex digits), so nothing else can be
/// put into the wallet window's address.
pub fn is_sign_in_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::collections::HashSet;
    use std::io::BufRead;
    use std::net::TcpListener;

    /// One HTTP request from `s`: its head and body.
    fn read_request(s: &TcpStream) -> String {
        let mut r = std::io::BufReader::new(s);
        let mut head = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = v.trim().parse().unwrap();
            }
            head.push_str(&line);
            if line == "\r\n" {
                break;
            }
        }
        let mut body = vec![0; length];
        r.read_exact(&mut body).unwrap();
        head + &String::from_utf8(body).unwrap()
    }

    /// A one-request HTTP server that records the request and answers `response`.
    fn serve_once(response: impl Into<String>) -> (u16, thread::JoinHandle<String>) {
        let response: String = response.into();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let request = read_request(&s);
            (&s).write_all(response.as_bytes()).unwrap();
            request
        });
        (port, h)
    }

    /// A server for one identity check (`DECOYS + 1` requests): it answers a JSON-RPC result when
    /// `accepts(<Authorization header>)`, HTTP 401 otherwise, and records the requests.
    fn serve_check(
        accepts: impl Fn(&str) -> bool + Send + 'static,
    ) -> (u16, thread::JoinHandle<Vec<String>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = thread::spawn(move || {
            (0..=DECOYS)
                .map(|_| {
                    let (s, _) = l.accept().unwrap();
                    let request = read_request(&s);
                    let reply = if accepts(&header(&request, "authorization")) {
                        let body = r#"{"jsonrpc":"2.0","id":1,"result":{"loaded":false}}"#;
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{body}",
                            body.len()
                        )
                    } else {
                        "HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n".to_owned()
                    };
                    (&s).write_all(reply.as_bytes()).unwrap();
                    request
                })
                .collect()
        });
        (port, h)
    }

    fn header(request: &str, name: &str) -> String {
        request
            .split("\r\n")
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map_or_default(|(_, v)| v.trim().to_owned())
    }

    /// A cookie as the children write it.
    const COOKIE: &str =
        "__cookie__:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn basic(credential: &str) -> String {
        format!("Basic {}", STANDARD.encode(credential))
    }

    fn cookie_in(dir: &TempDir) -> PathBuf {
        let p = dir.path().join(".cookie");
        std::fs::write(&p, format!("{COOKIE}\n")).unwrap();
        p
    }

    #[test]
    fn the_program_that_wrote_the_cookie_is_confirmed() {
        let dir = TempDir::new("identity-ok");
        let cookie = cookie_in(&dir);
        let want = basic(COOKIE);
        let (port, server) = serve_check(move |auth| auth == want);
        let c = Client::new(port, &cookie, Duration::from_secs(5));
        assert_eq!(c.check_identity("getwalletinfo"), Identity::Confirmed);
        let requests = server.join().unwrap();
        // The same call each time, the cookie once, and made-up passwords of the cookie's form.
        let bodies: HashSet<&str> = requests
            .iter()
            .map(|r| r.split("\r\n\r\n").nth(1).unwrap())
            .collect();
        assert_eq!(bodies.len(), 1, "{bodies:?}");
        assert!(requests[0].contains(r#""method":"getwalletinfo""#));
        let auths: HashSet<String> = requests
            .iter()
            .map(|r| header(r, "authorization"))
            .collect();
        assert_eq!(auths.len(), DECOYS + 1, "every password differs: {auths:?}");
        assert!(auths.contains(&basic(COOKIE)));
        for a in auths.iter().filter(|a| **a != basic(COOKIE)) {
            let made_up = STANDARD.decode(a.strip_prefix("Basic ").unwrap()).unwrap();
            let made_up = String::from_utf8(made_up).unwrap();
            let (user, secret) = made_up.split_once(':').unwrap();
            assert_eq!(user, "__cookie__");
            assert_eq!(secret.len(), 64, "{secret}");
            assert!(
                secret
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                "{secret}"
            );
        }
    }

    #[test]
    fn a_program_that_accepts_any_password_is_refused() {
        let dir = TempDir::new("identity-any");
        let (port, server) = serve_check(|_| true);
        let found = Client::new(port, &cookie_in(&dir), Duration::from_secs(5)).check_identity("x");
        assert!(
            matches!(&found, Identity::Impostor(why) if why.contains("accepted a made-up password")),
            "{found:?}"
        );
        server.join().unwrap();
    }

    #[test]
    fn a_program_that_refuses_every_password_is_refused() {
        let dir = TempDir::new("identity-none");
        let cookie = cookie_in(&dir);
        let (port, server) = serve_check(|_| false);
        let found = Client::new(port, &cookie, Duration::from_secs(5)).check_identity("x");
        assert!(
            matches!(&found, Identity::Impostor(why) if why.contains("refused the cookie")),
            "{found:?}"
        );
        server.join().unwrap();
    }

    #[test]
    fn no_cookie_or_nothing_listening_settles_nothing() {
        let dir = TempDir::new("identity-unsettled");
        let unused = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let c = Client::new(unused, &dir.path().join(".cookie"), Duration::from_secs(2));
        assert!(matches!(c.check_identity("x"), Identity::Unsettled(_)));
        cookie_in(&dir);
        assert!(matches!(c.check_identity("x"), Identity::Unsettled(_)));
    }

    #[test]
    fn the_cookie_goes_at_a_random_place_among_made_up_passwords() {
        let mut places = HashSet::new();
        for _ in 0..200 {
            let p = probes(COOKIE).unwrap();
            assert_eq!(p.len(), DECOYS + 1);
            assert_eq!(p.iter().filter(|(_, c)| c == COOKIE).count(), 1);
            assert_eq!(p.iter().filter(|(real, _)| *real).count(), 1);
            places.insert(p.iter().position(|(real, _)| *real).unwrap());
        }
        // Each place has a chance of 1 in 4 each time: missing one in 200 tries is (3/4)^200.
        assert_eq!(places.len(), DECOYS + 1, "{places:?}");
        assert!(probes("no-separator").is_err());
        assert!(
            probes("__cookie__:abc").is_err(),
            "too short to make look-alikes"
        );
    }

    #[test]
    fn only_an_answer_the_cookies_owner_never_gives_names_another_program() {
        let p = Path::new("/d/.cookie");
        let ok = || Ok(json!({}));
        let refused = || Err(RpcError::Http(401));
        let rpc_error = || {
            Err(RpcError::Rpc {
                code: -32_601,
                message: "method not found".into(),
            })
        };
        let judged = |a: Vec<(bool, Result<Value, RpcError>)>, changed| judge(a, changed, p);
        assert_eq!(
            judged(vec![(false, refused()), (true, rpc_error())], false),
            Identity::Confirmed,
            "an RPC error is an answer from a program that took the cookie"
        );
        assert!(matches!(
            judged(vec![(false, rpc_error()), (true, ok())], false),
            Identity::Impostor(why) if why.contains("made-up")
        ));
        assert!(matches!(
            judged(vec![(true, ok()), (false, Err(RpcError::Http(403)))], false),
            Identity::Impostor(why) if why.contains("HTTP 403")
        ));
        assert!(matches!(
            judged(vec![(false, refused()), (true, refused())], false),
            Identity::Impostor(why) if why.contains("/d/.cookie")
        ));
        // A cookie read just before the child wrote its new one: the next check settles it.
        assert!(matches!(
            judged(vec![(false, refused()), (true, refused())], true),
            Identity::Unsettled(_)
        ));
        // No answer in time, or an error status for the cookie: not settled, never trusted.
        for a in [
            vec![
                (false, Err(RpcError::Bad("timed out".into()))),
                (true, ok()),
            ],
            vec![(false, refused()), (true, Err(RpcError::Http(500)))],
            vec![(false, refused())],
        ] {
            assert!(matches!(judged(a, false), Identity::Unsettled(_)));
        }
    }

    #[test]
    fn a_call_sends_the_cookie_and_reads_the_result() {
        let dir = TempDir::new("rpc");
        let cookie = dir.path().join(".cookie");
        std::fs::write(&cookie, "__cookie__:abc\n").unwrap();
        let body = r#"{"jsonrpc":"2.0","id":1,"result":{"blocks":7}}"#;
        let (port, server) = serve_once(format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        ));
        let c = Client::new(port, &cookie, Duration::from_secs(5));
        let v = c.call("getblockchaininfo", &json!([])).unwrap();
        assert_eq!(v["blocks"], 7);
        let req = server.join().unwrap();
        assert!(req.starts_with("POST / HTTP/1.1\r\n"), "{req}");
        assert!(req.contains(&format!("Host: 127.0.0.1:{port}\r\n")));
        // latarisd and ltr-walletd refuse a JSON-RPC POST without it (a form or a page could send one).
        assert!(req.contains("Content-Type: application/json\r\n"), "{req}");
        // base64("__cookie__:abc")
        assert!(
            req.contains("Authorization: Basic X19jb29raWVfXzphYmM=\r\n"),
            "{req}"
        );
        assert!(req.contains(r#""method":"getblockchaininfo""#), "{req}");
    }

    #[test]
    fn errors_are_told_apart() {
        let dir = TempDir::new("rpc-errors");
        let cookie = dir.path().join(".cookie");
        let unused = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let c = Client::new(unused, &cookie, Duration::from_secs(2));
        assert!(matches!(
            c.call("x", &json!([])),
            Err(RpcError::NoCookie(_))
        ));
        std::fs::write(&cookie, "__cookie__:abc").unwrap();
        assert!(matches!(c.call("x", &json!([])), Err(RpcError::Connect(_))));

        let (port, s) = serve_once("HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n");
        let e = Client::new(port, &cookie, Duration::from_secs(5)).call("x", &json!([]));
        assert!(matches!(e, Err(RpcError::Http(401))), "{e:?}");
        s.join().unwrap();

        let body = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-18,"message":"no"}}"#;
        let (port, s) = serve_once(format!(
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
            body.len()
        ));
        let e = Client::new(port, &cookie, Duration::from_secs(5))
            .call("x", &json!([]))
            .unwrap_err();
        assert!(e.answered());
        assert!(matches!(e, RpcError::Rpc { code: -18, .. }), "{e:?}");
        s.join().unwrap();
    }

    #[test]
    fn http_parsing() {
        let (s, b) = parse_http(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nokEXTRA").unwrap();
        assert_eq!((s, b.as_slice()), (200, &b"ok"[..]));
        let (_, b) =
            parse_http(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n1;x=y\r\nc\r\n0\r\n\r\n")
                .unwrap();
        assert_eq!(b, b"abc");
        assert!(parse_http(b"HTTP/1.1 200 OK\r\n").is_err());
        assert!(parse_http(b"garbage\r\n\r\n").is_err());
        assert!(parse_http(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort").is_err());
        assert!(
            parse_http(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nff\r\nab").is_err()
        );
    }

    #[test]
    fn only_hex_tokens_pass() {
        assert!(is_sign_in_token(&"ab12".repeat(16)));
        assert!(!is_sign_in_token(&"AB12".repeat(16)));
        assert!(!is_sign_in_token("abc"));
        assert!(!is_sign_in_token(&format!("{}&x=1", "a".repeat(60))));
    }
}
