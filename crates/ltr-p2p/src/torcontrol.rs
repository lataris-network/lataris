//! The node's own onion service through Tor's control port ([P2P-31]): `--torcontrol <ip:port>`
//! asks a Tor that is already running to publish an onion service for the node's onion listener
//! ([P2P-27]), so the operator edits no `torrc`.
//!
//! # What this relies on in Tor's control protocol
//!
//! Written from Tor's `control-spec.txt`; every command below is sent as one line ending in CRLF,
//! and every reply is read as `<3 digits><sep><text>` lines (`-` more lines follow, ` ` the last
//! line, `+` a data block follows, ended by a line holding `.`).
//!
//! - `PROTOCOLINFO 1` → `250-PROTOCOLINFO 1`, `250-AUTH METHODS=<m1,m2,…> [COOKIEFILE="<path>"]`,
//!   `250-VERSION Tor="<version>"`, `250 OK`. Only `METHODS` and `COOKIEFILE` are used.
//! - `SAFECOOKIE`: `AUTHCHALLENGE SAFECOOKIE <64 hex: client nonce>` →
//!   `250 AUTHCHALLENGE SERVERHASH=<64 hex> SERVERNONCE=<64 hex>`. The cookie is the 32 bytes of the
//!   cookie file (`COOKIEFILE`, or `--torcookiefile`). The node checks
//!   `SERVERHASH = HMAC-SHA256("Tor safe cookie authentication server-to-controller hash",
//!   cookie ‖ client nonce ‖ server nonce)` before it sends anything that depends on the cookie,
//!   then `AUTHENTICATE <64 hex>` with `HMAC-SHA256("Tor safe cookie authentication
//!   controller-to-server hash", cookie ‖ client nonce ‖ server nonce)` → `250 OK`. A control port
//!   that does not know the cookie therefore learns nothing about it.
//! - `HASHEDPASSWORD`: `AUTHENTICATE "<password>"` (a quoted string, `\` and `"` escaped by `\`)
//!   → `250 OK`.
//! - `NULL`: `AUTHENTICATE` → `250 OK`, used only when Tor offers `NULL` and nothing else and the
//!   control port is on a loopback address.
//! - Plain `COOKIE` (the cookie itself sent to the port) is never used: a hostile control port could
//!   name any 32-byte file as its cookie and be sent its contents. Tor offers `SAFECOOKIE` wherever
//!   it offers `COOKIE`.
//! - `GETINFO net/listeners/socks` → `250-net/listeners/socks="<ip:port>" …`, `250 OK`: Tor's SOCKS
//!   ports, asked only when the operator gave no `--proxy` or `--onion`.
//! - `ADD_ONION NEW:ED25519-V3 Port=<virtual>,<ip:port>` (first use) or
//!   `ADD_ONION ED25519-V3:<base64> Port=<virtual>,<ip:port>` (the saved key) →
//!   `250-ServiceID=<56 base32>`, `250-PrivateKey=ED25519-V3:<base64>` (first use only), `250 OK`.
//!   No `Flags=Detach`: Tor removes the service when this connection closes, so it lives exactly
//!   as long as the node's connection to Tor.
//! - `GETINFO version`, now and then while the service is up ([`Timing::keepalive`]): any answer shows
//!   that Tor is still there, also on another computer that went away without closing the connection.
//! - Asynchronous events (`6xx`) are never subscribed to; any that arrive are skipped, a bounded
//!   number of them.
//!
//! # What is checked
//!
//! Every line is at most [`MAX_LINE`] bytes, every reply at most [`MAX_REPLY_LINES`] lines, and
//! every reply comes within [`Timing::reply`]; anything else ends the connection with an error,
//! never a panic. The cookie file is opened without waiting for it and read only if it is a regular
//! file, and one that Tor names must be on this computer. The service id Tor returns is advertised
//! only if it is a valid Tor v3 onion name (base32, version 3, checksum), and after a reconnect only
//! if it is the name published before.
//! The private key Tor creates is written to [`KEY_FILE`] in the node's data directory, readable by
//! its owner only, before the name is advertised, and sent back to Tor on every later
//! connection, so the onion address stays the same. The key is never logged and goes nowhere but
//! that file and Tor's control port: of an answer that refuses a command holding the key or the
//! password only the code is reported, since the text may quote the command.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hkdf::hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use zeroize::Zeroizing;

use crate::overlay::{Net, Overlay};

/// The file in the node's data directory that keeps the onion service's private key.
pub const KEY_FILE: &str = "onion_v3_private_key";
/// The longest line read from the control port, in bytes (line end included).
pub const MAX_LINE: usize = 4_096;
/// The most lines one reply may have (data lines included).
pub const MAX_REPLY_LINES: usize = 64;
/// Asynchronous event lines skipped per reply, and unasked-for lines tolerated while the
/// connection is idle, before the control port is taken for a broken one.
const MAX_UNASKED: usize = 64;
/// The largest key file read.
const MAX_KEY_FILE: u64 = 1_024;

/// Tor's two SAFECOOKIE keys (control-spec, `AUTHCHALLENGE`).
const SERVER_KEY: &[u8] = b"Tor safe cookie authentication server-to-controller hash";
const CLIENT_KEY: &[u8] = b"Tor safe cookie authentication controller-to-server hash";
/// The prefix of an ED25519-V3 key blob.
const KEY_PREFIX: &str = "ED25519-V3:";

/// Timers; tests shorten them.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// How long Tor may take to answer one command (and to accept the connection).
    pub reply: Duration,
    /// The first wait before a new connection after a failure or a lost connection.
    pub backoff_min: Duration,
    /// The longest wait between attempts, and how long a published service has to stay up before the
    /// next loss counts as a new one.
    pub backoff_max: Duration,
    /// How often Tor is asked for a sign of life while the service is up.
    pub keepalive: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            reply: Duration::from_secs(30),
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            keepalive: Duration::from_mins(2),
        }
    }
}

/// What `--torcontrol` and its companions set.
#[derive(Clone)]
pub struct Config {
    /// Tor's control port.
    pub control: SocketAddr,
    /// For `HASHEDPASSWORD` (`--torpassword`, `--torpasswordfile`).
    pub password: Option<Zeroizing<String>>,
    /// The cookie file for `SAFECOOKIE`, instead of the one Tor names (`--torcookiefile`).
    pub cookie_file: Option<PathBuf>,
    /// Where the service's private key is kept ([`KEY_FILE`] in the node's data directory).
    pub key_file: PathBuf,
    /// The port peers dial on the onion address.
    pub virtual_port: u16,
    /// Where Tor sends the service's connections: the node's onion listener ([P2P-27]).
    pub target: SocketAddr,
    /// Ask Tor for its SOCKS port (no `--proxy` or `--onion` was given).
    pub find_socks: bool,
    /// Timers.
    pub timing: Timing,
}

impl Config {
    /// Settings for the control port at `control`, keeping the key in `key_file`, publishing
    /// `virtual_port`; the target is set when the onion listener is bound.
    pub fn new(control: SocketAddr, key_file: PathBuf, virtual_port: u16) -> Self {
        Self {
            control,
            password: None,
            cookie_file: None,
            key_file,
            virtual_port,
            target: SocketAddr::from(([127, 0, 0, 1], 0)),
            find_socks: false,
            timing: Timing::default(),
        }
    }
}

impl Config {
    /// Authenticate with this password (`HASHEDPASSWORD`), held in memory that is wiped when
    /// dropped.
    pub fn set_password(&mut self, password: &str) {
        self.password = Some(Zeroizing::new(password.to_owned()));
    }
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("control", &self.control)
            .field("password", &self.password.as_ref().map(|_| "<hidden>"))
            .field("cookie_file", &self.cookie_file)
            .field("key_file", &self.key_file)
            .field("virtual_port", &self.virtual_port)
            .field("target", &self.target)
            .field("find_socks", &self.find_socks)
            .finish_non_exhaustive()
    }
}

/// Why talking to the control port failed.
#[derive(Debug, thiserror::Error)]
pub enum TorError {
    /// The connection failed or closed.
    #[error("Tor's control port: {0}")]
    Io(#[from] std::io::Error),
    /// The port answered outside the protocol (too long, malformed, too late, a bad service id).
    #[error("Tor's control port answered outside the protocol: {0}")]
    Protocol(String),
    /// Authentication was not possible or failed.
    #[error("authentication with Tor's control port: {0}")]
    Auth(String),
    /// Tor refused a command.
    #[error("Tor refused: {0}")]
    Refused(String),
    /// The key file could not be read or written.
    #[error("the onion service key file {}: {error}", path.display())]
    KeyFile {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        error: String,
    },
}

fn protocol(msg: impl Into<String>) -> TorError {
    TorError::Protocol(msg.into())
}

/// `text` as it may be shown in a log or an error: printable ASCII only, at most 200 characters.
fn shown(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .take(200)
        .collect()
}

/// [`shown`] for a path, which the control port may have named.
fn shown_path(path: &Path) -> String {
    shown(&path.to_string_lossy())
}

/// One reply: its status code and the text of each line (data lines included, unstuffed).
#[derive(Debug)]
struct Reply {
    code: u16,
    lines: Vec<String>,
}

/// A line's status code, separator and text.
fn split_status(line: &str) -> Result<(u16, u8, &str), TorError> {
    let bytes = line.as_bytes();
    let (Some(digits), Some(&sep)) = (bytes.get(..3), bytes.get(3)) else {
        return Err(protocol("a line without a status code"));
    };
    if !digits.iter().all(u8::is_ascii_digit) {
        return Err(protocol("a line without a status code"));
    }
    let code = digits
        .iter()
        .fold(0u16, |acc, d| acc * 10 + u16::from(d - b'0'));
    Ok((code, sep, line.get(4..).unwrap_or_default()))
}

/// The control connection: bounded lines, replies by a deadline.
struct Conn {
    rd: BufReader<OwnedReadHalf>,
    wr: OwnedWriteHalf,
    timeout: Duration,
    /// The line being read: kept here, so a read given up in the middle of one loses nothing.
    line: Vec<u8>,
}

impl Conn {
    /// Send one command line. A command never holds a line break (it would be a second command).
    async fn send(&mut self, cmd: &str) -> Result<(), TorError> {
        if cmd.contains(['\r', '\n', '\0']) {
            return Err(protocol("a command with a line break"));
        }
        let mut line = Zeroizing::new(Vec::with_capacity(cmd.len() + 2));
        line.extend_from_slice(cmd.as_bytes());
        line.extend_from_slice(b"\r\n");
        tokio::time::timeout(self.timeout, self.wr.write_all(&line))
            .await
            .map_err(|_| protocol("it did not take a command in time"))??;
        Ok(())
    }

    /// The next line without its line end; `None` at the end of the connection.
    async fn read_line(&mut self) -> Result<Option<String>, TorError> {
        loop {
            let line = &mut self.line;
            let buf = self.rd.fill_buf().await?;
            if buf.is_empty() {
                return if line.is_empty() {
                    Ok(None)
                } else {
                    Err(protocol("the connection closed in the middle of a line"))
                };
            }
            let (take, done) = match buf.iter().position(|&b| b == b'\n') {
                Some(i) => (i + 1, true),
                None => (buf.len(), false),
            };
            if line.len().saturating_add(take) > MAX_LINE {
                return Err(protocol(format!("a line longer than {MAX_LINE} bytes")));
            }
            line.extend_from_slice(buf.get(..take).unwrap_or_default());
            self.rd.consume(take);
            if done {
                break;
            }
        }
        let mut line = std::mem::take(&mut self.line);
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        String::from_utf8(line)
            .map(Some)
            .map_err(|_| protocol("a line that is not UTF-8"))
    }

    /// The next reply, within the reply deadline.
    async fn reply(&mut self) -> Result<Reply, TorError> {
        tokio::time::timeout(self.timeout, self.read_reply())
            .await
            .map_err(|_| protocol("no answer in time"))?
    }

    async fn read_reply(&mut self) -> Result<Reply, TorError> {
        let mut lines = Vec::new();
        let mut code = None;
        let mut events = 0usize;
        loop {
            if lines.len() >= MAX_REPLY_LINES {
                return Err(protocol(format!(
                    "a reply of more than {MAX_REPLY_LINES} lines"
                )));
            }
            let line = self
                .read_line()
                .await?
                .ok_or_else(|| protocol("the connection closed before the reply ended"))?;
            let (c, sep, text) = split_status(&line)?;
            // An asynchronous event (never asked for): skipped, a bounded number of them.
            if (600..700).contains(&c) && code.is_none() {
                events += 1;
                if events > MAX_UNASKED {
                    return Err(protocol("too many events nobody asked for"));
                }
                if sep == b'+' {
                    self.skip_data().await?;
                }
                continue;
            }
            match code {
                None => code = Some(c),
                Some(k) if k != c => return Err(protocol("one reply with two status codes")),
                Some(_) => {}
            }
            lines.push(text.to_owned());
            match sep {
                b' ' => return Ok(Reply { code: c, lines }),
                b'-' => {}
                b'+' => self.read_data(&mut lines).await?,
                _ => return Err(protocol("a line with an unknown separator")),
            }
        }
    }

    /// A data block, up to its `.` line, into `lines` (dot-stuffing undone).
    async fn read_data(&mut self, lines: &mut Vec<String>) -> Result<(), TorError> {
        loop {
            if lines.len() >= MAX_REPLY_LINES {
                return Err(protocol(format!(
                    "a reply of more than {MAX_REPLY_LINES} lines"
                )));
            }
            let line = self
                .read_line()
                .await?
                .ok_or_else(|| protocol("the connection closed inside a data block"))?;
            if line == "." {
                return Ok(());
            }
            lines.push(line.strip_prefix('.').map_or(line.clone(), str::to_owned));
        }
    }

    async fn skip_data(&mut self) -> Result<(), TorError> {
        for _ in 0..MAX_REPLY_LINES {
            match self.read_line().await? {
                Some(l) if l == "." => return Ok(()),
                Some(_) => {}
                None => return Err(protocol("the connection closed inside a data block")),
            }
        }
        Err(protocol(format!(
            "a data block of more than {MAX_REPLY_LINES} lines"
        )))
    }

    /// Send `cmd` and read its reply, which must be `250`; the error has the reply's text.
    async fn call(&mut self, cmd: &str) -> Result<Reply, TorError> {
        self.send(cmd).await?;
        let r = self.reply().await?;
        if r.code == 250 {
            Ok(r)
        } else {
            let text = shown(&r.lines.join(" | "));
            Err(TorError::Refused(format!("{} {text}", r.code)))
        }
    }

    /// [`Conn::call`] for a command `name` that holds a secret: the error has the reply's code alone.
    async fn call_secret(&mut self, name: &str, cmd: &str) -> Result<Reply, TorError> {
        self.send(cmd).await?;
        let r = self.reply().await?;
        if r.code == 250 {
            Ok(r)
        } else {
            Err(TorError::Refused(format!("{name}, with code {}", r.code)))
        }
    }
}

/// What `PROTOCOLINFO` said.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProtocolInfo {
    /// The authentication methods Tor accepts, upper case.
    pub methods: Vec<String>,
    /// The cookie file Tor names, if any.
    pub cookie_file: Option<PathBuf>,
}

/// A quoted string's contents from the start of `s` (which begins with `"`), and the rest. The contents
/// are bytes: Tor writes each one that is not printable ASCII as `\ooo`, its value in octal.
fn unquote(s: &str) -> Option<(Vec<u8>, &str)> {
    let mut out = Vec::new();
    let mut rest = s.strip_prefix('"')?;
    loop {
        let c = rest.chars().next()?;
        rest = rest.get(c.len_utf8()..)?;
        match c {
            '"' => return Some((out, rest)),
            '\\' => {
                let digits = rest.bytes().take(3);
                let digits = digits.take_while(|b| (b'0'..=b'7').contains(b)).count();
                if digits > 0 {
                    let (octal, tail) = rest.split_at_checked(digits)?;
                    out.push(u8::from_str_radix(octal, 8).ok()?);
                    rest = tail;
                    continue;
                }
                let escaped = rest.chars().next()?;
                rest = rest.get(escaped.len_utf8()..)?;
                let c = match escaped {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    other => other,
                };
                out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            }
            c => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
}

/// The path Tor wrote as `bytes`: any on Unix, elsewhere UTF-8.
fn path_of(bytes: Vec<u8>) -> Result<PathBuf, TorError> {
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStringExt;
        Ok(std::ffi::OsString::from_vec(bytes).into())
    };
    #[cfg(not(unix))]
    let path = String::from_utf8(bytes).map(PathBuf::from).map_err(|_| {
        TorError::Auth("Tor names a cookie file in another encoding; give --torcookiefile".into())
    });
    path
}

/// Parse the lines of a `PROTOCOLINFO 1` reply.
fn parse_protocolinfo(lines: &[String]) -> Result<ProtocolInfo, TorError> {
    let mut info = ProtocolInfo::default();
    let mut version_ok = false;
    let mut auth = false;
    for l in lines {
        if let Some(v) = l.strip_prefix("PROTOCOLINFO ") {
            version_ok = v.trim() == "1";
        } else if let Some(rest) = l.strip_prefix("AUTH ") {
            auth = true;
            let mut rest = rest.trim_start();
            while !rest.is_empty() {
                if let Some(m) = rest.strip_prefix("METHODS=") {
                    let (list, tail) = m.split_once(' ').unwrap_or((m, ""));
                    info.methods = list
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(str::to_ascii_uppercase)
                        .collect();
                    rest = tail.trim_start();
                } else if let Some(q) = rest.strip_prefix("COOKIEFILE=") {
                    let (path, tail) = unquote(q)
                        .ok_or_else(|| protocol("a cookie file name that is not quoted"))?;
                    info.cookie_file = Some(path_of(path)?);
                    rest = tail.trim_start();
                } else {
                    // Something later versions may add: skipped.
                    rest = rest.split_once(' ').map_or("", |(_, t)| t.trim_start());
                }
            }
        }
    }
    if !version_ok {
        return Err(protocol("PROTOCOLINFO is not version 1"));
    }
    if !auth || info.methods.is_empty() {
        return Err(protocol("PROTOCOLINFO names no authentication method"));
    }
    Ok(info)
}

/// How the node authenticates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Method {
    /// `SAFECOOKIE` with the cookie in this file.
    SafeCookie(PathBuf),
    /// `HASHEDPASSWORD` with the configured password.
    Password,
    /// No authentication: Tor offers nothing else, on loopback.
    Null,
}

/// The method to use with what Tor offers (`info`) and what the operator gave (`cfg`): a password
/// if one was given and Tor takes one, otherwise `SAFECOOKIE`, and `NULL` only when it is all Tor
/// offers and the control port is on this machine.
pub fn choose_method(info: &ProtocolInfo, cfg: &Config) -> Result<Method, TorError> {
    let offers = |m: &str| info.methods.iter().any(|x| x == m);
    let list = info.methods.join(",");
    if cfg.password.is_some() && offers("HASHEDPASSWORD") {
        return Ok(Method::Password);
    }
    if offers("SAFECOOKIE") {
        return match cfg.cookie_file.clone().or_else(|| info.cookie_file.clone()) {
            Some(p) if cfg.cookie_file.is_none() && !on_this_computer(&p) => {
                Err(TorError::Auth(format!(
                    "Tor names a cookie file that is not on this computer ({}); give --torcookiefile",
                    shown_path(&p)
                )))
            }
            Some(p) => Ok(Method::SafeCookie(p)),
            None => Err(TorError::Auth(
                "Tor offers SAFECOOKIE but names no cookie file; give --torcookiefile".into(),
            )),
        };
    }
    if cfg.password.is_some() {
        return Err(TorError::Auth(format!(
            "a password was given, but Tor does not take one (it offers {list})"
        )));
    }
    if info.methods == ["NULL"] {
        return if cfg.control.ip().is_loopback() {
            Ok(Method::Null)
        } else {
            Err(TorError::Auth(
                "Tor's control port asks for no authentication, which the node accepts only on a \
                 loopback address; protect it with CookieAuthentication or HashedControlPassword"
                    .into(),
            ))
        };
    }
    Err(TorError::Auth(format!(
        "Tor offers {list}; the node authenticates with SAFECOOKIE (Tor's cookie file) or \
         HASHEDPASSWORD (--torpassword or --torpasswordfile)"
    )))
}

/// `s` as a control-protocol quoted string; `None` if it holds a line break or NUL.
fn quote(s: &str) -> Option<Zeroizing<String>> {
    if s.contains(['\r', '\n', '\0']) {
        return None;
    }
    let mut out = Zeroizing::new(String::with_capacity(s.len() + 2));
    out.push('"');
    for c in s.chars() {
        if c == '\\' || c == '"' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    Some(out)
}

/// HMAC-SHA256 of `parts` under `key`.
fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(key) else {
        // HMAC takes a key of any length.
        return [0; 32];
    };
    for p in parts {
        mac.update(p);
    }
    mac.finalize().into_bytes().into()
}

/// Compare without stopping at the first difference.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The values of `KEY=VALUE` words in `text`.
fn word<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.split(' ')
        .find_map(|w| w.strip_prefix(key).and_then(|w| w.strip_prefix('=')))
}

/// Whether the control port may name `path` as its cookie file: a full path without the two leading
/// separators of a Windows network share or device, which would be asked for the file with this
/// account's credentials.
fn on_this_computer(path: &Path) -> bool {
    let name = path.to_string_lossy();
    let mut start = name.chars().map(|c| matches!(c, '/' | '\\'));
    let two = start.next() == Some(true) && start.next() == Some(true);
    path.is_absolute() && !two
}

/// Open `path` for reading, without waiting for another program where it is a pipe.
fn open_at_once(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    let f = {
        use rustix::fs::{Mode, OFlags, open};
        let how = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
        open(path, how, Mode::empty())?.into()
    };
    #[cfg(not(unix))]
    let f = std::fs::File::open(path)?;
    Ok(f)
}

/// [`read_cookie`] on a thread of its own, within `limit`: a file system may take its time.
async fn cookie(path: &Path, limit: Duration) -> Result<Zeroizing<[u8; 32]>, TorError> {
    let file = path.to_owned();
    let read = tokio::task::spawn_blocking(move || read_cookie(&file));
    match tokio::time::timeout(limit, read).await {
        Ok(Ok(cookie)) => cookie,
        _ => Err(TorError::Auth(format!(
            "the cookie file {} could not be read in time",
            shown_path(path)
        ))),
    }
}

/// Read the 32-byte cookie at `path`, a regular file.
fn read_cookie(path: &Path) -> Result<Zeroizing<[u8; 32]>, TorError> {
    use std::io::Read;
    let bad = |e: String| TorError::Auth(format!("the cookie file {}: {e}", shown_path(path)));
    let f = open_at_once(path).map_err(|e| bad(e.to_string()))?;
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return Err(bad("not a regular file".into()));
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(33));
    f.take(33)
        .read_to_end(&mut bytes)
        .map_err(|e| bad(e.to_string()))?;
    let mut cookie = Zeroizing::new([0u8; 32]);
    if bytes.len() != 32 {
        return Err(bad("a cookie holds exactly 32 bytes".into()));
    }
    cookie.copy_from_slice(&bytes);
    Ok(cookie)
}

/// Whether `blob` is an `ED25519-V3:` key in base64 (64 bytes: 86 digits, padding optional).
fn valid_key_blob(blob: &str) -> bool {
    let Some(b64) = blob.strip_prefix(KEY_PREFIX) else {
        return false;
    };
    let body = b64
        .strip_suffix("==")
        .unwrap_or_else(|| b64.trim_end_matches('='));
    body.len() == 86
        && body
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/')
}

/// The onion service named by a `ServiceID` value, if it is a valid v3 name.
fn service(id: &str) -> Option<Overlay> {
    if id.len() != 56
        || !id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || (b'2'..=b'7').contains(&c))
    {
        return None;
    }
    Overlay::parse(&format!("{id}.onion")).filter(|o| o.net == Net::Tor)
}

/// The saved key, if the file exists; made private first if others could read it.
pub fn load_key(path: &Path) -> Result<Option<Zeroizing<String>>, TorError> {
    use std::io::Read;
    let bad = |error: String| TorError::KeyFile {
        path: path.to_owned(),
        error,
    };
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(bad(e.to_string())),
    };
    let mut text = Zeroizing::new(String::new());
    f.take(MAX_KEY_FILE)
        .read_to_string(&mut text)
        .map_err(|e| bad(e.to_string()))?;
    let blob = Zeroizing::new(text.trim().to_owned());
    if !valid_key_blob(&blob) {
        return Err(bad(
            "it holds no ED25519-V3 onion service key; move it away to have a new key (and a new \
             onion address) made"
                .into(),
        ));
    }
    make_private(path);
    Ok(Some(blob))
}

/// Write `blob` to `path`, readable by its owner only, replacing nothing that exists.
pub fn save_key(path: &Path, blob: &str) -> Result<(), TorError> {
    use std::io::Write;
    let bad = |e: std::io::Error| TorError::KeyFile {
        path: path.to_owned(),
        error: e.to_string(),
    };
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = dir.join(format!(".{KEY_FILE}.tmp"));
    // A temporary file left by a crash keeps its mode when opened again: start a new one.
    match std::fs::remove_file(&tmp) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(bad(e)),
        _ => {}
    }
    {
        #[cfg(unix)]
        let mut f = {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)
                .map_err(bad)?
        };
        #[cfg(windows)]
        let mut f = ltr_windows::private::create_file(&tmp, ltr_windows::private::Create::Truncate)
            .map_err(bad)?;
        #[cfg(not(any(unix, windows)))]
        let mut f = std::fs::File::create(&tmp).map_err(bad)?;
        let mut line = Zeroizing::new(blob.as_bytes().to_vec());
        line.push(b'\n');
        f.write_all(&line).map_err(bad)?;
        f.sync_all().map_err(bad)?;
    }
    if path.exists() {
        let _ = std::fs::remove_file(&tmp);
        return Err(TorError::KeyFile {
            path: path.to_owned(),
            error: "it appeared while the new key was written; it is kept as it is".into(),
        });
    }
    std::fs::rename(&tmp, path).map_err(bad)
}

/// Make the key file readable by its owner only, as it is created: a copy restored from a
/// backup may be readable by others, and whoever reads it can run this node's onion service.
fn make_private(path: &Path) {
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).and_then(|m| {
            let mode = m.permissions().mode() & 0o7777;
            let group_and_others = mode & 0o077;
            if group_and_others == 0 {
                return Ok(false);
            }
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o700))
                .map(|()| true)
        })
    };
    #[cfg(windows)]
    let changed = ltr_windows::private::is_owner_only(path).and_then(|private| {
        if private {
            Ok(false)
        } else {
            ltr_windows::private::restrict(path).map(|()| true)
        }
    });
    #[cfg(not(any(unix, windows)))]
    let changed: std::io::Result<bool> = Ok(false);
    match changed {
        Ok(false) => {}
        Ok(true) => tracing::warn!(
            file = %path.display(),
            "the onion service key file was readable by other users and is now private; if \
             someone may have copied it, stop the node and move it away (a new onion address is \
             made at the next start)"
        ),
        Err(e) => tracing::warn!(
            file = %path.display(),
            error = %e,
            "the onion service key file may be readable by other users and could not be made private"
        ),
    }
}

/// An authenticated connection to Tor's control port.
pub struct Session {
    conn: Conn,
    control: SocketAddr,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("control", &self.control)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Connect to `cfg.control`, ask `PROTOCOLINFO` and authenticate.
    pub async fn connect(cfg: &Config) -> Result<Self, TorError> {
        let stream = tokio::time::timeout(cfg.timing.reply, TcpStream::connect(cfg.control))
            .await
            .map_err(|_| protocol("it did not accept the connection in time"))??;
        let _ = stream.set_nodelay(true);
        let (rd, wr) = stream.into_split();
        let mut conn = Conn {
            rd: BufReader::with_capacity(MAX_LINE, rd),
            wr,
            timeout: cfg.timing.reply,
            line: Vec::new(),
        };
        let r = conn.call("PROTOCOLINFO 1").await?;
        let info = parse_protocolinfo(&r.lines)?;
        let method = choose_method(&info, cfg)?;
        authenticate(&mut conn, cfg, &method).await?;
        Ok(Self {
            conn,
            control: cfg.control,
        })
    }

    /// Tor's SOCKS ports (`GETINFO net/listeners/socks`), as this node reaches them: a port Tor
    /// bound on every address, or on its own loopback when the control port is elsewhere, is
    /// taken at the control port's address.
    pub async fn socks_ports(&mut self) -> Result<Vec<SocketAddr>, TorError> {
        const KEY: &str = "net/listeners/socks=";
        let r = self.conn.call("GETINFO net/listeners/socks").await?;
        let mut value = String::new();
        let mut found = false;
        for l in &r.lines {
            if let Some(v) = l.strip_prefix(KEY) {
                found = true;
                value.push_str(v);
            } else if found && l != "OK" {
                value.push(' ');
                value.push_str(l);
            }
        }
        if !found {
            return Err(protocol("GETINFO did not answer net/listeners/socks"));
        }
        let mut out = Vec::new();
        let mut rest = value.trim_start();
        while !rest.is_empty() {
            let (item, tail) = if rest.starts_with('"') {
                unquote(rest).ok_or_else(|| protocol("a SOCKS listener that is not quoted"))?
            } else {
                let (a, b) = rest.split_once(' ').unwrap_or((rest, ""));
                (a.as_bytes().to_vec(), b)
            };
            rest = tail.trim_start();
            let item = String::from_utf8_lossy(&item);
            let Ok(a) = item.parse::<SocketAddr>() else {
                continue; // a Unix socket or something else this node cannot use
            };
            let ip = a.ip();
            let here = self.control.ip();
            let reached = if ip.is_unspecified() || (ip.is_loopback() && !here.is_loopback()) {
                SocketAddr::new(here, a.port())
            } else {
                a
            };
            out.push(reached);
        }
        Ok(out)
    }

    /// Publish the onion service (`ADD_ONION`) with the saved key, or a new one that is then
    /// saved; returns its name. With `expected`, Tor must name that service.
    pub async fn add_onion(
        &mut self,
        cfg: &Config,
        expected: Option<Overlay>,
    ) -> Result<Overlay, TorError> {
        let saved = load_key(&cfg.key_file)?;
        let ports = format!("Port={},{}", cfg.virtual_port, cfg.target);
        let cmd = Zeroizing::new(match &saved {
            Some(k) => format!("ADD_ONION {} {ports}", k.as_str()),
            None => format!("ADD_ONION NEW:ED25519-V3 {ports}"),
        });
        let r = self.conn.call_secret("ADD_ONION", &cmd).await?;
        let mut id = None;
        let mut key: Option<Zeroizing<String>> = None;
        for l in &r.lines {
            if let Some(v) = l.strip_prefix("ServiceID=") {
                if id.is_some() {
                    return Err(protocol("two service ids"));
                }
                id = Some(v.to_owned());
            } else if let Some(v) = l.strip_prefix("PrivateKey=") {
                key = Some(Zeroizing::new(v.to_owned()));
            }
        }
        let id = id.ok_or_else(|| protocol("ADD_ONION named no service id"))?;
        let onion =
            service(&id).ok_or_else(|| protocol("its service id is not a valid v3 onion name"))?;
        if let Some(e) = expected
            && e != onion
        {
            return Err(protocol(format!(
                "it named {onion} for the onion service published before as {e}"
            )));
        }
        if saved.is_none() {
            let key = key.ok_or_else(|| protocol("ADD_ONION NEW returned no private key"))?;
            if !valid_key_blob(&key) {
                return Err(protocol(
                    "ADD_ONION NEW returned a key that is not ED25519-V3",
                ));
            }
            save_key(&cfg.key_file, &key)?;
            tracing::info!(file = %cfg.key_file.display(), "onion service key saved");
        }
        Ok(onion)
    }

    /// Wait until the connection ends (Tor stopped or restarted), and say why. Lines Tor sends
    /// meanwhile are skipped, a bounded number of them. Every `keepalive` Tor is asked something: a
    /// computer that is gone never closes its connections.
    pub async fn wait_closed(&mut self, keepalive: Duration) -> TorError {
        let mut unasked = 0usize;
        loop {
            match tokio::time::timeout(keepalive, self.conn.read_line()).await {
                Ok(Ok(None)) => return protocol("the connection closed"),
                Ok(Ok(Some(_))) => {
                    unasked += 1;
                    if unasked > MAX_UNASKED {
                        return protocol("too many lines nobody asked for");
                    }
                }
                Ok(Err(e)) => return e,
                // A refusal is an answer too.
                Err(_) => match self.conn.call("GETINFO version").await {
                    Ok(_) | Err(TorError::Refused(_)) => {}
                    Err(e) => return e,
                },
            }
        }
    }
}

async fn authenticate(conn: &mut Conn, cfg: &Config, method: &Method) -> Result<(), TorError> {
    let auth_err = |e: TorError| match e {
        TorError::Refused(m) => TorError::Auth(format!("Tor refused it: {m}")),
        e => e,
    };
    match method {
        Method::Null => conn.call("AUTHENTICATE").await.map_err(auth_err)?,
        Method::Password => {
            let pw = cfg.password.as_ref().map_or("", |p| p.as_str());
            let q = quote(pw)
                .ok_or_else(|| TorError::Auth("the password holds a line break".into()))?;
            let cmd = Zeroizing::new(format!("AUTHENTICATE {}", q.as_str()));
            conn.call_secret("AUTHENTICATE", &cmd)
                .await
                .map_err(auth_err)?
        }
        Method::SafeCookie(path) => {
            let cookie = cookie(path, cfg.timing.reply).await?;
            let client_nonce = crate::util::os_random();
            let r = conn
                .call(&format!(
                    "AUTHCHALLENGE SAFECOOKIE {}",
                    hex::encode(client_nonce)
                ))
                .await
                .map_err(auth_err)?;
            let text = r.lines.first().map_or("", String::as_str);
            let hex32 = |key: &str| -> Result<[u8; 32], TorError> {
                word(text, key)
                    .and_then(|h| hex::decode(h).ok())
                    .and_then(|b| <[u8; 32]>::try_from(b).ok())
                    .ok_or_else(|| protocol(format!("AUTHCHALLENGE without a valid {key}")))
            };
            let server_hash = hex32("SERVERHASH")?;
            let server_nonce = hex32("SERVERNONCE")?;
            let parts: [&[u8]; 3] = [cookie.as_ref(), &client_nonce, &server_nonce];
            // Tor proves it knows the cookie before the node sends anything derived from it.
            if !constant_time_eq(&hmac(SERVER_KEY, &parts), &server_hash) {
                return Err(TorError::Auth(
                    "the control port does not know Tor's cookie (its SAFECOOKIE server hash is \
                     wrong): it may not be Tor, or the cookie file is another Tor's"
                        .into(),
                ));
            }
            let client_hash = Zeroizing::new(hex::encode(hmac(CLIENT_KEY, &parts)));
            let cmd = Zeroizing::new(format!("AUTHENTICATE {}", client_hash.as_str()));
            conn.call_secret("AUTHENTICATE", &cmd)
                .await
                .map_err(auth_err)?
        }
    };
    Ok(())
}

/// What the publishing loop tells the P2P service.
pub trait Hooks: Send + Sync {
    /// The onion service `onion` is up on `port`: advertise it.
    fn published(&self, onion: Overlay, port: u16);
    /// The service is gone with the control connection: stop advertising it.
    fn withdrawn(&self);
    /// Tor's SOCKS port, for onion addresses when no proxy was given.
    fn socks_port(&self, addr: SocketAddr);
}

/// Keep the onion service published for as long as the task runs: connect, authenticate,
/// publish, wait for the connection to end, and start again after a wait that doubles from
/// [`Timing::backoff_min`] to [`Timing::backoff_max`]. `first` is a session already open (the
/// start-up check of `--tor-only`). The wait starts again from the shortest only when the service
/// stayed up for [`Timing::backoff_max`]. That Tor cannot be reached, or that it takes the service and
/// closes again and again, is logged once, until the service has stayed up; the node runs on without
/// it meanwhile.
pub async fn run(cfg: Config, first: Option<Session>, hooks: Arc<dyn Hooks>) {
    let mut first = first;
    let mut backoff = cfg.timing.backoff_min;
    let mut said = false;
    // The last service did not stay up: the next ones are told of once they do.
    let mut unsteady = false;
    let mut published: Option<Overlay> = None;
    loop {
        let attempt = async {
            let mut s = match first.take() {
                Some(s) => s,
                None => Session::connect(&cfg).await?,
            };
            if cfg.find_socks {
                match s.socks_ports().await {
                    Ok(ports) => {
                        if let Some(a) = ports.first() {
                            hooks.socks_port(*a);
                        }
                    }
                    Err(e) => tracing::debug!(error = %e, "Tor named no SOCKS port"),
                }
            }
            let onion = s.add_onion(&cfg, published).await?;
            Ok::<_, TorError>((s, onion))
        }
        .await;
        match attempt {
            Ok((mut s, onion)) => {
                if published.is_none() {
                    tracing::info!(
                        address = %format!("{onion}:{}", cfg.virtual_port),
                        target = %cfg.target,
                        "onion service published through Tor's control port"
                    );
                } else if !unsteady {
                    tracing::info!("onion service published again");
                }
                published = Some(onion);
                hooks.published(onion, cfg.virtual_port);
                let Timing {
                    keepalive,
                    backoff_min,
                    backoff_max,
                    ..
                } = cfg.timing;
                let short = tokio::time::timeout(backoff_max, s.wait_closed(keepalive)).await;
                let short_lived = short.is_ok();
                let why = if let Ok(why) = short {
                    why
                } else {
                    if unsteady {
                        tracing::info!("onion service published again");
                    }
                    unsteady = false;
                    backoff = backoff_min;
                    s.wait_closed(keepalive).await
                };
                drop(s);
                hooks.withdrawn();
                if unsteady {
                    tracing::debug!(error = %why, "Tor's control port closed the connection again");
                } else {
                    tracing::warn!(
                        error = %why,
                        "the connection to Tor's control port ended: the onion service is withdrawn until Tor is back"
                    );
                }
                unsteady = short_lived;
                said = true;
            }
            Err(e) => {
                if said {
                    tracing::debug!(error = %e, "Tor's control port: trying again later");
                } else {
                    tracing::warn!(
                        control = %cfg.control,
                        error = %e,
                        "no onion service: Tor's control port cannot publish one; the node runs \
                         without it and tries again in the background"
                    );
                    said = true;
                }
            }
        }
        tokio::time::sleep(backoff).await;
        backoff = backoff.saturating_mul(2).min(cfg.timing.backoff_max);
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#[path = "torcontrol_tests.rs"]
mod tests;
