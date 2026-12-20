//! Where webhooks go: the URL check, the address policy (no loopback, private or reserved
//! target unless `--webhook-allow-private`), one DNS resolution per attempt with the connection
//! made to the address that was checked (a second lookup, which DNS rebinding relies on, never
//! happens), and one HTTP/1.1 `POST` over TCP or TLS. Redirects are never followed: any answer
//! other than 2xx is a failed delivery. One deadline covers the whole attempt: the lookup (run on
//! a thread of its own, so a slow resolver cannot hold it), the connection, the TLS handshake
//! (driven here one read or write at a time) and every read and write after it, each socket
//! timeout cut to what is left.

use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use axum::http::Uri;
use rustls::pki_types::ServerName;

/// Longest a TCP connection may take to open.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest one read or write may wait.
pub const IO_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest one delivery attempt may take, from the lookup to the status line.
pub const ATTEMPT_DEADLINE: Duration = Duration::from_secs(20);
/// The longest webhook URL accepted.
pub const MAX_URL: usize = 2_048;
/// The most of the answer read: its status line is all that counts.
const MAX_STATUS_LINE: usize = 1_024;
/// Addresses of one lookup tried in turn.
const MAX_ADDRESSES: usize = 4;

/// The time limits of one attempt.
#[derive(Clone, Copy, Debug)]
struct Limits {
    connect: Duration,
    io: Duration,
    attempt: Duration,
}

const LIMITS: Limits = Limits {
    connect: CONNECT_TIMEOUT,
    io: IO_TIMEOUT,
    attempt: ATTEMPT_DEADLINE,
};

/// What is left until `deadline`, if anything.
fn remaining(deadline: Instant) -> Option<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
}

const TIMED_OUT: &str = "timed out: the attempt took longer than allowed";

/// Run `f` on a thread of its own and wait for it until `deadline`. One that has not finished
/// by then is left to finish alone (a system lookup ends with the resolver's own timeout).
fn within<T: Send + 'static>(
    deadline: Instant,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("webhook-lookup".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .map_err(|e| format!("cannot start a lookup thread: {e}"))?;
    let left = remaining(deadline).ok_or_else(|| TIMED_OUT.to_owned())?;
    rx.recv_timeout(left).map_err(|_| TIMED_OUT.to_owned())
}

/// The attempt's deadline, applied to one socket before each read or write.
struct Clock {
    sock: TcpStream,
    deadline: Instant,
    io: Duration,
}

impl Clock {
    /// Cut the socket's read and write timeouts to what is left of the attempt (at most the
    /// per-step limit); an error once nothing is.
    fn arm(&self) -> Result<(), String> {
        let left = remaining(self.deadline).ok_or_else(|| TIMED_OUT.to_owned())?;
        let t = Some(self.io.min(left));
        self.sock
            .set_read_timeout(t)
            .and_then(|()| self.sock.set_write_timeout(t))
            .map_err(|e| format!("socket setup: {e}"))
    }
}

impl Clock {
    /// What a failed socket read means. A read that hit its timeout (`WouldBlock` or
    /// `TimedOut` on a socket with a read timeout) is the attempt running out of time when the
    /// deadline has passed, and the peer going quiet for a whole step otherwise; any other
    /// error is the peer's.
    fn read_error(&self, e: &std::io::Error) -> String {
        if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) {
            if remaining(self.deadline).is_none() {
                return TIMED_OUT.to_owned();
            }
            return format!(
                "no answer: the peer sent nothing for {} ms",
                self.io.as_millis()
            );
        }
        format!("no answer: {e}")
    }
}

/// One connection, plain or TLS, each blocking step at most one socket read or write.
trait Conn {
    /// Send all of `bytes`.
    fn send(&mut self, bytes: &[u8], clock: &Clock) -> Result<(), String>;
    /// Read some of the answer into `buf` (0: the connection closed).
    fn recv(&mut self, buf: &mut [u8], clock: &Clock) -> Result<usize, String>;
}

impl Conn for TcpStream {
    fn send(&mut self, mut bytes: &[u8], clock: &Clock) -> Result<(), String> {
        while !bytes.is_empty() {
            clock.arm()?;
            match self.write(bytes) {
                Ok(0) => return Err("cannot send: the connection closed".into()),
                Ok(n) => bytes = bytes.get(n..).unwrap_or_default(),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("cannot send: {e}")),
            }
        }
        Ok(())
    }

    fn recv(&mut self, buf: &mut [u8], clock: &Clock) -> Result<usize, String> {
        clock.arm()?;
        self.read(buf).map_err(|e| clock.read_error(&e))
    }
}

/// TLS over one TCP connection, driven one socket read or write at a time.
struct Tls {
    conn: rustls::ClientConnection,
    tcp: TcpStream,
}

impl Tls {
    /// Write out what TLS has to send.
    fn flush_tls(&mut self, clock: &Clock) -> Result<(), String> {
        while self.conn.wants_write() {
            clock.arm()?;
            self.conn
                .write_tls(&mut self.tcp)
                .map_err(|e| format!("cannot send: {e}"))?;
        }
        Ok(())
    }

    /// Read one piece from the socket into TLS (false: the connection closed).
    fn fill_tls(&mut self, clock: &Clock) -> Result<bool, String> {
        clock.arm()?;
        let n = self
            .conn
            .read_tls(&mut self.tcp)
            .map_err(|e| clock.read_error(&e))?;
        if n == 0 {
            return Ok(false);
        }
        self.conn
            .process_new_packets()
            .map_err(|e| format!("TLS: {e}"))?;
        Ok(true)
    }

    /// The handshake, under the attempt's deadline (a peer sending a byte now and then cannot
    /// stretch it).
    fn handshake(&mut self, clock: &Clock) -> Result<(), String> {
        while self.conn.is_handshaking() {
            self.flush_tls(clock)?;
            if !self.conn.is_handshaking() {
                break;
            }
            if !self.conn.wants_read() {
                return Err("TLS: the handshake stalled".into());
            }
            if !self.fill_tls(clock)? {
                return Err("the connection closed during the TLS handshake".into());
            }
        }
        self.flush_tls(clock)
    }
}

impl Conn for Tls {
    fn send(&mut self, bytes: &[u8], clock: &Clock) -> Result<(), String> {
        self.conn
            .writer()
            .write_all(bytes)
            .map_err(|e| format!("TLS: {e}"))?;
        self.flush_tls(clock)
    }

    fn recv(&mut self, buf: &mut [u8], clock: &Clock) -> Result<usize, String> {
        loop {
            match self.conn.reader().read(buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(0),
                Err(e) => return Err(format!("TLS: {e}")),
            }
            if !self.fill_tls(clock)? {
                return Ok(0);
            }
            self.flush_tls(clock)?;
        }
    }
}

/// `http` or `https`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    /// Plain HTTP.
    Http,
    /// HTTP over TLS, checked against the Mozilla root store (`webpki-roots`).
    Https,
}

/// A checked webhook URL.
#[derive(Clone, Debug)]
pub struct Target {
    scheme: Scheme,
    /// The host without brackets, lower case.
    host: String,
    port: u16,
    /// The `Host` header: the URL's host and port as written.
    authority: String,
    /// Path and query.
    path: String,
    allow_private: bool,
}

impl Target {
    /// Check `url`: `http` or `https`, a host, no user name or password, no fragment. Unless
    /// `allow_private`, a literal loopback, private or reserved address and `localhost` are
    /// refused here; a name is checked each time it is resolved. Errors never repeat the URL,
    /// which may carry a token.
    pub fn parse(url: &str, allow_private: bool) -> Result<Self, String> {
        if url.len() > MAX_URL {
            return Err(format!(
                "the webhook URL is longer than {MAX_URL} characters"
            ));
        }
        if url.chars().any(|c| c.is_control() || c.is_whitespace()) || url.contains('#') {
            return Err(
                "the webhook URL must not contain spaces, control characters or a #fragment".into(),
            );
        }
        let uri: Uri = url
            .parse()
            .map_err(|_| "the webhook URL is not a valid URL".to_owned())?;
        let scheme = match uri.scheme_str().map(str::to_ascii_lowercase).as_deref() {
            Some("http") => Scheme::Http,
            Some("https") => Scheme::Https,
            _ => return Err("the webhook URL must start with http:// or https://".into()),
        };
        let authority = uri
            .authority()
            .ok_or_else(|| "the webhook URL has no host".to_owned())?;
        if authority.as_str().contains('@') {
            return Err("the webhook URL must not carry a user name or password".into());
        }
        let host = authority
            .host()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        if host.is_empty() {
            return Err("the webhook URL has no host".into());
        }
        let port = authority.port_u16().unwrap_or(match scheme {
            Scheme::Http => 80,
            Scheme::Https => 443,
        });
        if port == 0 {
            return Err("the webhook URL's port must not be 0".into());
        }
        let path = match uri
            .path_and_query()
            .map(axum::http::uri::PathAndQuery::as_str)
        {
            None | Some("") => "/".to_owned(),
            Some(p) => p.to_owned(),
        };
        if !allow_private {
            if let Ok(ip) = host.parse::<IpAddr>()
                && !is_public(ip)
            {
                return Err(format!(
                    "the webhook URL points at {ip}, a loopback, private or reserved address: refused unless --webhook-allow-private"
                ));
            }
            if host == "localhost" || host.ends_with(".localhost") {
                return Err(
                    "the webhook URL points at localhost: refused unless --webhook-allow-private"
                        .into(),
                );
            }
        }
        Ok(Self {
            scheme,
            host,
            port,
            authority: authority.as_str().to_owned(),
            path,
            allow_private,
        })
    }

    /// `http` or `https`.
    pub fn scheme(&self) -> Scheme {
        self.scheme
    }

    /// Scheme, host and port, for logs and `getwebhookinfo`: never the path or query, which
    /// may carry a token.
    pub fn origin(&self) -> String {
        let s = match self.scheme {
            Scheme::Http => "http",
            Scheme::Https => "https",
        };
        format!("{s}://{}", self.authority)
    }

    /// Whether loopback and private targets are allowed.
    pub fn allow_private(&self) -> bool {
        self.allow_private
    }

    /// A warning when events go over plain HTTP to a host that may be on the internet: anything but a
    /// literal loopback, private or reserved address or `localhost`. The body (the invoice with its address,
    /// label, message, amounts and txids) and any token in the URL then cross the network unencrypted; the
    /// signature still stops forged events. Plain HTTP is not refused: a receiver on the same machine or LAN
    /// is a fair use of it.
    pub fn plaintext_warning(&self) -> Option<&'static str> {
        let local = self.host.parse::<IpAddr>().is_ok_and(|ip| !is_public(ip))
            || self.host == "localhost"
            || self.host.ends_with(".localhost");
        (self.scheme == Scheme::Http && !local).then_some(
            "the webhook URL uses plain http:// to a host that may be on the internet: invoice data (address, label, message, amounts, txids) and any token in the URL cross the network unencrypted; use https://",
        )
    }

    /// Resolve the host once, by `deadline`, and keep only the addresses the policy allows.
    fn resolve(&self, deadline: Instant) -> Result<Vec<SocketAddr>, String> {
        let (host, port) = (self.host.clone(), self.port);
        let all: Vec<SocketAddr> = within(deadline, move || {
            (host.as_str(), port)
                .to_socket_addrs()
                .map(Iterator::collect::<Vec<_>>)
        })
        .map_err(|e| format!("cannot resolve {}: {e}", self.host))?
        .map_err(|e| format!("cannot resolve {}: {e}", self.host))?;
        let ok = checked(&all, self.allow_private);
        if ok.is_empty() {
            return Err(if all.is_empty() {
                format!("{} resolves to no address", self.host)
            } else {
                format!(
                    "{} resolves only to loopback, private or reserved addresses: refused unless --webhook-allow-private",
                    self.host
                )
            });
        }
        Ok(ok)
    }

    /// One `POST` of `body` with `headers`: resolve, connect to a checked address, send, and
    /// read the status line. Returns the HTTP status.
    pub fn post(&self, headers: &[(&str, String)], body: &[u8]) -> Result<u16, String> {
        self.post_within(headers, body, LIMITS)
    }

    fn post_within(
        &self,
        headers: &[(&str, String)],
        body: &[u8],
        limits: Limits,
    ) -> Result<u16, String> {
        let deadline = Instant::now() + limits.attempt;
        let request = self.request(headers, body);
        let mut last = String::from("no address to try");
        for addr in self.resolve(deadline)?.iter().take(MAX_ADDRESSES) {
            let Some(left) = remaining(deadline) else {
                TIMED_OUT.clone_into(&mut last);
                break;
            };
            match TcpStream::connect_timeout(addr, limits.connect.min(left)) {
                Ok(tcp) => {
                    let clock = Clock {
                        sock: tcp.try_clone().map_err(|e| format!("socket setup: {e}"))?,
                        deadline,
                        io: limits.io,
                    };
                    return self.exchange(tcp, &request, &clock);
                }
                Err(e) => last = format!("cannot connect to {addr}: {e}"),
            }
        }
        Err(last)
    }

    fn exchange(&self, tcp: TcpStream, request: &[u8], clock: &Clock) -> Result<u16, String> {
        tcp.set_nodelay(true)
            .map_err(|e| format!("socket setup: {e}"))?;
        match self.scheme {
            Scheme::Http => {
                let mut s = tcp;
                round_trip(&mut s, request, clock)
            }
            Scheme::Https => {
                // The certificate is checked against the URL's host name, not the address the
                // connection went to.
                let name = ServerName::try_from(self.host.clone())
                    .map_err(|_| format!("{} is not a valid TLS server name", self.host))?;
                let conn = rustls::ClientConnection::new(tls_config()?, name)
                    .map_err(|e| format!("TLS: {e}"))?;
                let mut s = Tls { conn, tcp };
                s.handshake(clock)?;
                round_trip(&mut s, request, clock)
            }
        }
    }

    /// The request bytes. Header values are the service's own (digits, hex, event ids).
    fn request(&self, headers: &[(&str, String)], body: &[u8]) -> Vec<u8> {
        let mut head = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: ltr-walletd/{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
            self.path,
            self.authority,
            env!("CARGO_PKG_VERSION"),
            body.len()
        );
        for (name, value) in headers {
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        let mut out = head.into_bytes();
        out.extend_from_slice(body);
        out
    }
}

/// The TLS client setup: the Mozilla root store, TLS 1.2 and 1.3, built once. The crypto provider
/// is named in code, as rustls 0.23.49 wants (its `ClientConfig::builder()` takes the process
/// default and is deprecated): `ltr_swap::http::tls_provider`, the `ring` provider that is also
/// rustls's process default and the one the workspace's other HTTPS client uses, `ring` being the
/// only provider feature enabled here.
fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    static CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            rustls::ClientConfig::builder_with_provider(ltr_swap::http::tls_provider())
                .with_safe_default_protocol_versions()
                .map(|builder| {
                    Arc::new(builder.with_root_certificates(roots).with_no_client_auth())
                })
                .map_err(|e| format!("TLS setup: {e}"))
        })
        .clone()
}

/// Send `request` and read the answer's status line.
fn round_trip(s: &mut impl Conn, request: &[u8], clock: &Clock) -> Result<u16, String> {
    s.send(request, clock)?;
    let mut buf: Vec<u8> = Vec::with_capacity(256);
    let mut chunk = [0u8; 256];
    loop {
        if let Some(end) = buf.windows(2).position(|w| w == b"\r\n") {
            return parse_status(buf.get(..end).unwrap_or_default());
        }
        if buf.len() >= MAX_STATUS_LINE {
            return Err("the answer's status line is too long".into());
        }
        let n = s.recv(&mut chunk, clock)?;
        if n == 0 {
            return Err("the connection closed before an answer".into());
        }
        buf.extend_from_slice(chunk.get(..n).unwrap_or_default());
    }
}

/// `HTTP/1.x NNN …` → `NNN`.
pub fn parse_status(line: &[u8]) -> Result<u16, String> {
    let text = std::str::from_utf8(line).map_err(|_| "the answer is not HTTP".to_owned())?;
    let mut parts = text.split(' ');
    let version = parts.next().unwrap_or_default();
    let code = parts.next().and_then(|c| c.parse::<u16>().ok());
    match code {
        Some(c) if version.starts_with("HTTP/1.") && (100..=599).contains(&c) => Ok(c),
        _ => Err("the answer is not HTTP/1.x".into()),
    }
}

/// The addresses of a lookup that may be connected to: all of them with `allow_private`,
/// otherwise only public ones ([`is_public`]).
pub fn checked(addrs: &[SocketAddr], allow_private: bool) -> Vec<SocketAddr> {
    addrs
        .iter()
        .copied()
        .filter(|a| allow_private || is_public(a.ip()))
        .collect()
}

/// Whether `ip` is a public unicast address: not loopback, private, link-local, shared
/// (carrier-grade NAT), documentation, benchmarking, multicast, reserved or unspecified. IPv6
/// addresses that embed an IPv4 one (mapped, NAT64, 6to4) are judged by it; outside `2000::/3`
/// nothing is public, nor is the IETF special-purpose block `2001::/23` or `2001:db8::/32`.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => public_v4(a),
        IpAddr::V6(a) => public_v6(a),
    }
}

fn public_v4(a: Ipv4Addr) -> bool {
    let [b0, b1, b2, _] = a.octets();
    let reserved = b0 == 0 // "this network"
        || b0 == 10
        || b0 == 127
        || b0 >= 224 // multicast, reserved, broadcast
        || (b0 == 100 && (64..128).contains(&b1)) // shared address space
        || (b0 == 169 && b1 == 254)
        || (b0 == 172 && (16..32).contains(&b1))
        || (b0 == 192 && b1 == 0 && (b2 == 0 || b2 == 2)) // IETF assignments, TEST-NET-1
        || (b0 == 192 && b1 == 88 && b2 == 99) // 6to4 relay anycast
        || (b0 == 192 && b1 == 168)
        || (b0 == 198 && (b1 == 18 || b1 == 19)) // benchmarking
        || (b0 == 198 && b1 == 51 && b2 == 100) // TEST-NET-2
        || (b0 == 203 && b1 == 0 && b2 == 113); // TEST-NET-3
    !reserved
}

fn embedded_v4(hi: u16, lo: u16) -> Ipv4Addr {
    let [a, b] = hi.to_be_bytes();
    let [c, d] = lo.to_be_bytes();
    Ipv4Addr::new(a, b, c, d)
}

fn public_v6(a: Ipv6Addr) -> bool {
    if let Some(v4) = a.to_ipv4_mapped() {
        return public_v4(v4);
    }
    let [s0, s1, s2, s3, s4, s5, s6, s7] = a.segments();
    if [s0, s1, s2, s3, s4, s5] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return public_v4(embedded_v4(s6, s7));
    }
    if s0 == 0x2002 {
        return public_v4(embedded_v4(s1, s2));
    }
    let global_unicast = s0 & 0xe000 == 0x2000;
    let special = s0 == 0x2001 && s1 < 0x0200;
    let documentation = s0 == 0x2001 && s1 == 0x0db8;
    global_unicast && !special && !documentation
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn public_and_non_public_addresses() {
        for ip in [
            "8.8.8.8",
            "1.1.1.1",
            "100.63.255.255",
            "100.128.0.0",
            "172.15.255.255",
            "172.32.0.0",
            "192.0.1.1",
            "198.17.255.255",
            "2606:4700::1111",
            "2a00:1450::1",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
            "2002:808:808::1",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip} is public");
        }
        for ip in [
            "0.0.0.0",
            "0.1.2.3",
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254", // cloud metadata
            "100.64.0.1",
            "192.0.0.8",
            "192.0.2.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:10.1.2.3",
            "::127.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::1",
            "2002:a00:1::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "2001:db8::1",
            "2001::1",
            "100::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip} is not public");
        }
    }

    #[test]
    fn urls_are_checked() {
        let t = Target::parse("https://Example.COM/hooks/ltr?k=abc", false).unwrap();
        assert_eq!(t.scheme(), Scheme::Https);
        assert_eq!((t.host.as_str(), t.port), ("example.com", 443));
        assert_eq!(t.path, "/hooks/ltr?k=abc");
        assert_eq!(t.origin(), "https://Example.COM");
        let t = Target::parse("http://example.com", false).unwrap();
        assert_eq!((t.port, t.path.as_str()), (80, "/"));
        let t = Target::parse("http://[2606:4700::1111]:8443/x", false).unwrap();
        assert_eq!((t.host.as_str(), t.port), ("2606:4700::1111", 8443));

        for bad in [
            "ftp://example.com/",
            "file:///etc/passwd",
            "example.com/hook",
            "//example.com/hook",
            "http://user:pw@example.com/",
            "http://example.com/a b",
            "http://example.com/a\r\nX: y",
            "http://example.com/#frag",
            "http://example.com:0/",
            "",
        ] {
            assert!(Target::parse(bad, true).is_err(), "{bad} refused");
        }
        let long = format!("https://example.com/{}", "a".repeat(MAX_URL));
        assert!(Target::parse(&long, true).is_err());

        for private in [
            "http://127.0.0.1:8080/",
            "http://10.1.2.3/",
            "http://[::1]/",
            "http://[::ffff:192.168.0.1]/",
            "http://169.254.169.254/latest/meta-data",
            "http://localhost:9000/",
            "http://app.localhost/",
            "http://0.0.0.0/",
        ] {
            let e = Target::parse(private, false).unwrap_err();
            assert!(e.contains("--webhook-allow-private"), "{private}: {e}");
            assert!(Target::parse(private, true).is_ok(), "{private} allowed");
        }
    }

    #[test]
    fn plain_http_to_a_host_that_may_be_public_is_warned_about() {
        for url in [
            "http://shop.example/hook",
            "http://203.0.113.9.nip.io/",
            "http://[2606:4700::1111]/",
            "HTTP://shop.example/",
        ] {
            let t = Target::parse(url, false).unwrap();
            assert!(t.plaintext_warning().is_some(), "{url}");
        }
        // A name may resolve to a LAN address, but nothing says so: still warned about.
        let t = Target::parse("http://receiver.lan:8080/", true).unwrap();
        assert!(t.plaintext_warning().is_some());
        // TLS, or a receiver that is certainly on this machine or the LAN: no warning.
        for (url, private) in [
            ("https://shop.example/hook", false),
            ("http://127.0.0.1:8080/", true),
            ("http://192.168.1.20/hook", true),
            ("http://[::1]/", true),
            ("http://localhost:9000/", true),
        ] {
            let t = Target::parse(url, private).unwrap();
            assert_eq!(t.plaintext_warning(), None, "{url}");
        }
    }

    #[test]
    fn errors_never_repeat_the_url() {
        for bad in ["ftp://h/secret-token", "http://u:secret-token@h/"] {
            assert!(
                !Target::parse(bad, false)
                    .unwrap_err()
                    .contains("secret-token")
            );
        }
    }

    /// A lookup that answers with a private address beside a public one (DNS rebinding) only
    /// ever gives the public one to connect to.
    #[test]
    fn only_checked_addresses_are_connected_to() {
        let mixed: Vec<SocketAddr> = ["127.0.0.1:80", "93.184.216.34:80", "[fd00::1]:80"]
            .iter()
            .map(|a| a.parse().unwrap())
            .collect();
        assert_eq!(
            checked(&mixed, false),
            vec!["93.184.216.34:80".parse::<SocketAddr>().unwrap()]
        );
        assert_eq!(checked(&mixed, true), mixed);
        assert_eq!(checked(&mixed[..1], false), Vec::<SocketAddr>::new());
    }

    /// A host name resolving only to loopback is refused at delivery time, before any
    /// connection.
    #[test]
    fn a_name_resolving_to_loopback_is_refused() {
        // `localhost` is refused when parsed; a name built at runtime is checked when resolved.
        let mut t = Target::parse("http://203.0.113.9:1/", true).unwrap();
        t.host = "localhost".into();
        t.allow_private = false;
        let e = t.post(&[], b"{}").unwrap_err();
        assert!(e.contains("refused unless --webhook-allow-private"), "{e}");
    }

    #[test]
    fn the_request_and_status_line() {
        let t = Target::parse("http://example.com:8080/h?x=1", false).unwrap();
        let req =
            String::from_utf8(t.request(&[("Lataris-Webhook-Id", "e1".into())], b"{}")).unwrap();
        assert!(req.starts_with("POST /h?x=1 HTTP/1.1\r\nHost: example.com:8080\r\n"));
        assert!(req.contains("\r\nContent-Length: 2\r\n"));
        assert!(req.contains("\r\nLataris-Webhook-Id: e1\r\n"));
        assert!(req.ends_with("\r\n\r\n{}"));

        assert_eq!(parse_status(b"HTTP/1.1 204 No Content"), Ok(204));
        assert_eq!(parse_status(b"HTTP/1.0 302 Found"), Ok(302));
        assert!(parse_status(b"HTTP/2 200").is_err());
        assert!(parse_status(b"SSH-2.0-OpenSSH").is_err());
        assert!(parse_status(b"HTTP/1.1 999 x").is_err());
    }

    #[test]
    fn the_tls_setup_builds() {
        // The ring provider with its full TLS 1.3 and 1.2 suites.
        let config = tls_config().unwrap();
        let got: Vec<_> = config
            .crypto_provider()
            .cipher_suites
            .iter()
            .map(rustls::SupportedCipherSuite::suite)
            .collect();
        let want: Vec<_> = rustls::crypto::ring::ALL_CIPHER_SUITES
            .iter()
            .map(rustls::SupportedCipherSuite::suite)
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn a_slow_lookup_is_given_up_on_at_the_deadline() {
        let start = Instant::now();
        let r = within(start + Duration::from_millis(200), || {
            std::thread::sleep(Duration::from_secs(3));
            1
        });
        assert_eq!(r, Err(TIMED_OUT.to_owned()));
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(within(Instant::now() + Duration::from_secs(5), || 5), Ok(5));
    }

    /// A read that timed out once the deadline has passed is the attempt timing out, whatever
    /// the OS calls it (Linux says `WouldBlock`, "Resource temporarily unavailable").
    #[test]
    fn a_read_timeout_after_the_deadline_is_reported_as_timed_out() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let sock = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let past = Clock {
            sock: sock.try_clone().unwrap(),
            deadline: Instant::now(),
            io: Duration::from_millis(800),
        };
        let future = Clock {
            sock,
            deadline: Instant::now() + Duration::from_secs(60),
            io: Duration::from_millis(800),
        };
        for kind in [ErrorKind::WouldBlock, ErrorKind::TimedOut] {
            let e = std::io::Error::from(kind);
            assert_eq!(past.read_error(&e), TIMED_OUT);
            assert!(future.read_error(&e).contains("sent nothing for 800 ms"));
        }
        let reset = std::io::Error::from(ErrorKind::ConnectionReset);
        assert!(past.read_error(&reset).starts_with("no answer: "));
    }

    const SHORT: Limits = Limits {
        connect: Duration::from_secs(1),
        io: Duration::from_millis(800),
        attempt: Duration::from_millis(1_500),
    };

    /// A peer that, once it has read the request or `ClientHello`, sends `first` and then one
    /// byte of `then` every 100 ms (each well within the per-read limit), for up to 15 s.
    fn trickler(first: &'static [u8], then: u8) -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let start = Instant::now();
            if s.write_all(first).is_err() {
                return;
            }
            while start.elapsed() < Duration::from_secs(15) {
                std::thread::sleep(Duration::from_millis(100));
                if s.write_all(&[then]).is_err() {
                    return;
                }
            }
        });
        port
    }

    /// A TLS handshake that a peer drags out a few bytes at a time ends with the attempt's
    /// deadline, not when the peer stops.
    #[test]
    fn a_trickled_tls_handshake_ends_at_the_deadline() {
        // A handshake record announcing 16 KiB, then its body a byte at a time.
        let port = trickler(&[0x16, 0x03, 0x03, 0x40, 0x00, 0x02], 0);
        let t = Target::parse(&format!("https://127.0.0.1:{port}/"), true).unwrap();
        let start = Instant::now();
        let e = t.post_within(&[], b"{}", SHORT).unwrap_err();
        assert!(e.contains("timed out"), "{e}");
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "{:?}",
            start.elapsed()
        );
    }

    /// The same for a plain answer whose status line never ends.
    #[test]
    fn a_trickled_answer_ends_at_the_deadline() {
        let port = trickler(b"HTTP/1.1 200", b' ');
        let t = Target::parse(&format!("http://127.0.0.1:{port}/"), true).unwrap();
        let start = Instant::now();
        let e = t.post_within(&[], b"{}", SHORT).unwrap_err();
        assert!(e.contains("timed out"), "{e}");
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "{:?}",
            start.elapsed()
        );
    }
}
