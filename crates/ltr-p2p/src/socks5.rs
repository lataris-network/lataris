//! A SOCKS5 client (RFC 1928, with RFC 1929 username/password authentication), for reaching peers
//! through Tor or I2P ([P2P-21]). Each connection sends fresh random credentials
//! ([`fresh_credentials`]), so Tor puts every peer on its own circuit (its `IsolateSOCKSAuth`
//! default). A host name (an onion name) is sent to the proxy as it is, never looked up here.
//!
//! [`connect`] is the node's (tokio); [`connect_blocking`] is the light client's (plain sockets).
//! Both send the same bytes and read the reply the same way.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Where the proxy is asked to connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// An IP address and port.
    Ip(SocketAddr),
    /// A host name the proxy resolves (an onion or I2P address), and port.
    Host(String, u16),
}

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionRefused, msg.into())
}

fn reply_text(code: u8) -> &'static str {
    match code {
        1 => "general failure",
        2 => "connection not allowed by ruleset",
        3 => "network unreachable",
        4 => "host unreachable",
        5 => "connection refused",
        6 => "TTL expired",
        7 => "command not supported",
        8 => "address type not supported",
        0xF0..=0xF7 => "onion service unreachable or invalid",
        _ => "unknown error",
    }
}

/// The proxy itself could not be reached, or what answers at its address is no SOCKS5 proxy: nothing
/// can be connected through it, whatever the target. It travels inside the [`io::Error`] of
/// [`connect`] and [`connect_blocking`] ([`proxy_down`] finds it), so a caller can say so once
/// instead of blaming each peer. There is no way around a proxy that is down: the caller gets this
/// error, never a direct connection.
#[derive(Debug)]
pub struct ProxyDown {
    proxy: SocketAddr,
    why: String,
}

impl std::fmt::Display for ProxyDown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "no SOCKS5 proxy answers at {} ({}); is Tor running there?",
            self.proxy, self.why
        )
    }
}

impl std::error::Error for ProxyDown {}

/// Whether `e` says that the proxy itself is down ([`ProxyDown`]).
pub fn proxy_down(e: &io::Error) -> bool {
    e.get_ref()
        .is_some_and(<dyn std::error::Error + Send + Sync>::is::<ProxyDown>)
}

/// `e`, met before the proxy had answered as a SOCKS5 proxy, as [`ProxyDown`].
fn down(proxy: SocketAddr, e: &io::Error) -> io::Error {
    let why = match e.kind() {
        io::ErrorKind::ConnectionRefused => "nothing listens there".to_owned(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "no answer in time".to_owned(),
        io::ErrorKind::UnexpectedEof => "it closed the connection".to_owned(),
        _ => e.to_string(),
    };
    io::Error::new(e.kind(), ProxyDown { proxy, why })
}

/// A username and password for one connection, random: with Tor's `IsolateSOCKSAuth` (on by
/// default) every connection gets a circuit of its own, so two peers are never seen on one.
pub fn fresh_credentials() -> (String, String) {
    let r = crate::util::os_random();
    let (user, pass) = r.split_at(16);
    (hex::encode(user), hex::encode(pass))
}

/// The greeting: one method, user/password (2) or none (0).
const fn greeting(with_credentials: bool) -> [u8; 3] {
    [5, 1, if with_credentials { 2 } else { 0 }]
}

/// The proxy's choice of method must be the one offered; an answer that is not SOCKS5's comes from
/// another program.
fn check_choice(proxy: SocketAddr, choice: [u8; 2], with_credentials: bool) -> io::Result<()> {
    let why = if choice[0] != 5 {
        "another program answers there"
    } else if choice[1] != greeting(with_credentials)[2] {
        "it refuses the authentication method"
    } else {
        return Ok(());
    };
    let why = why.to_owned();
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        ProxyDown { proxy, why },
    ))
}

/// The RFC 1929 request for `user` and `pass` (each 1 to 255 bytes).
fn auth_request(user: &[u8], pass: &[u8]) -> io::Result<Vec<u8>> {
    let (Ok(ul), Ok(pl)) = (u8::try_from(user.len()), u8::try_from(pass.len())) else {
        return Err(err("SOCKS5 credentials are at most 255 bytes"));
    };
    let mut msg = vec![1, ul];
    msg.extend_from_slice(user);
    msg.push(pl);
    msg.extend_from_slice(pass);
    Ok(msg)
}

fn check_auth(status: [u8; 2]) -> io::Result<()> {
    if status[1] != 0 {
        return Err(err("the proxy rejected the credentials"));
    }
    Ok(())
}

/// The CONNECT request for `target`: an IP as such, a host name as a name (address type 3), which
/// the proxy resolves.
fn connect_request(target: &Target) -> io::Result<Vec<u8>> {
    let mut req = vec![5, 1, 0];
    let port = match target {
        Target::Ip(a) => {
            match a.ip() {
                IpAddr::V4(v4) => {
                    req.push(1);
                    req.extend_from_slice(&v4.octets());
                }
                IpAddr::V6(v6) => {
                    req.push(4);
                    req.extend_from_slice(&v6.octets());
                }
            }
            a.port()
        }
        Target::Host(host, port) => {
            let Ok(len) = u8::try_from(host.len()) else {
                return Err(err("host name too long for SOCKS5"));
            };
            req.push(3);
            req.push(len);
            req.extend_from_slice(host.as_bytes());
            *port
        }
    };
    req.extend_from_slice(&port.to_be_bytes());
    Ok(req)
}

/// The reply's first four bytes: success, and how the bound address that follows is told
/// (`Ok(Some(n))`: `n` bytes of address; `Ok(None)`: a length byte, then the name).
fn check_reply(head: [u8; 4]) -> io::Result<Option<usize>> {
    if head[0] != 5 {
        return Err(err("not a SOCKS5 proxy"));
    }
    if head[1] != 0 {
        return Err(err(format!("proxy: {}", reply_text(head[1]))));
    }
    match head[3] {
        1 => Ok(Some(4)),
        4 => Ok(Some(16)),
        3 => Ok(None),
        _ => Err(err("the proxy sent an unknown address type")),
    }
}

/// Connect to `target` through the SOCKS5 proxy at `proxy`, which has `answer` to say that it is one:
/// after that it counts as down ([`ProxyDown`]). `credentials`, if any, are sent as a username and
/// password (each 1 to 255 bytes).
pub async fn connect(
    proxy: SocketAddr,
    target: &Target,
    credentials: Option<(&[u8], &[u8])>,
    answer: Duration,
) -> io::Result<TcpStream> {
    let greet = async {
        let mut s = TcpStream::connect(proxy).await?;
        s.set_nodelay(true)?;
        s.write_all(&greeting(credentials.is_some())).await?;
        let mut choice = [0u8; 2];
        s.read_exact(&mut choice).await?;
        Ok((s, choice))
    };
    let (mut s, choice) = tokio::time::timeout(answer, greet)
        .await
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
        .map_err(|e| down(proxy, &e))?;
    check_choice(proxy, choice, credentials.is_some())?;
    if let Some((user, pass)) = credentials {
        s.write_all(&auth_request(user, pass)?).await?;
        let mut status = [0u8; 2];
        s.read_exact(&mut status).await?;
        check_auth(status)?;
    }
    s.write_all(&connect_request(target)?).await?;
    let mut head = [0u8; 4];
    s.read_exact(&mut head).await?;
    // Skip the bound address and port.
    let skip = if let Some(n) = check_reply(head)? {
        n
    } else {
        let mut l = [0u8; 1];
        s.read_exact(&mut l).await?;
        usize::from(l[0])
    };
    let mut rest = vec![0u8; skip + 2];
    s.read_exact(&mut rest).await?;
    Ok(s)
}

/// [`connect`] on a plain blocking socket, all of it (the TCP connection to the proxy included)
/// within `timeout`. The stream comes back with no read or write timeout set.
pub fn connect_blocking(
    proxy: SocketAddr,
    target: &Target,
    credentials: Option<(&[u8], &[u8])>,
    timeout: Duration,
) -> io::Result<std::net::TcpStream> {
    use std::io::{Read, Write};
    let deadline = Instant::now() + timeout;
    let left = || -> io::Result<Duration> {
        let l = deadline.saturating_duration_since(Instant::now());
        if l.is_zero() {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the SOCKS5 proxy did not answer in time",
            ))
        } else {
            Ok(l)
        }
    };
    let is_down = |e: io::Error| down(proxy, &e);
    let mut s = std::net::TcpStream::connect_timeout(&proxy, left()?).map_err(is_down)?;
    s.set_nodelay(true)?;
    // Every read and write ends by the deadline.
    let read = |s: &mut std::net::TcpStream, buf: &mut [u8]| -> io::Result<()> {
        s.set_read_timeout(Some(left()?))?;
        s.read_exact(buf)
    };
    let write = |s: &mut std::net::TcpStream, buf: &[u8]| -> io::Result<()> {
        s.set_write_timeout(Some(left()?))?;
        s.write_all(buf)
    };
    write(&mut s, &greeting(credentials.is_some())).map_err(is_down)?;
    let mut choice = [0u8; 2];
    read(&mut s, &mut choice).map_err(is_down)?;
    check_choice(proxy, choice, credentials.is_some())?;
    if let Some((user, pass)) = credentials {
        write(&mut s, &auth_request(user, pass)?)?;
        let mut status = [0u8; 2];
        read(&mut s, &mut status)?;
        check_auth(status)?;
    }
    write(&mut s, &connect_request(target)?)?;
    let mut head = [0u8; 4];
    read(&mut s, &mut head)?;
    let skip = if let Some(n) = check_reply(head)? {
        n
    } else {
        let mut l = [0u8; 1];
        read(&mut s, &mut l)?;
        usize::from(l[0])
    };
    let mut rest = vec![0u8; skip + 2];
    read(&mut s, &mut rest)?;
    s.set_read_timeout(None)?;
    s.set_write_timeout(None)?;
    Ok(s)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// A one-connection SOCKS5 stand-in that records what it was sent and answers `reply` to the
    /// CONNECT, then echoes one byte when the reply is a success.
    fn stand_in(reply: Vec<u8>) -> (SocketAddr, std::thread::JoinHandle<Vec<u8>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let h = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut seen = Vec::new();
            let mut g = [0u8; 3];
            c.read_exact(&mut g).unwrap();
            seen.extend_from_slice(&g);
            c.write_all(&[5, g[2]]).unwrap();
            if g[2] == 2 {
                let mut v = [0u8; 2];
                c.read_exact(&mut v).unwrap();
                let mut user = vec![0u8; usize::from(v[1])];
                c.read_exact(&mut user).unwrap();
                let mut pl = [0u8; 1];
                c.read_exact(&mut pl).unwrap();
                let mut pass = vec![0u8; usize::from(pl[0])];
                c.read_exact(&mut pass).unwrap();
                seen.extend([v[0], v[1]]);
                seen.extend(&user);
                seen.extend(pl);
                seen.extend(&pass);
                c.write_all(&[1, 0]).unwrap();
            }
            let mut head = [0u8; 5];
            c.read_exact(&mut head).unwrap();
            seen.extend_from_slice(&head);
            let rest = match head[3] {
                1 => 3 + 2,
                4 => 15 + 2,
                _ => usize::from(head[4]) + 2,
            };
            let mut tail = vec![0u8; rest];
            c.read_exact(&mut tail).unwrap();
            seen.extend(&tail);
            c.write_all(&reply).unwrap();
            if reply.get(1) == Some(&0) {
                let mut b = [0u8; 1];
                if c.read_exact(&mut b).is_ok() {
                    let _ = c.write_all(&b);
                }
            }
            seen
        });
        (addr, h)
    }

    #[test]
    fn an_onion_name_goes_to_the_proxy_as_a_name_with_fresh_credentials() {
        // covers: [P2P-21] [P2P-22]
        let name = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion";
        let (proxy, h) = stand_in(vec![5, 0, 0, 3, 4, b'n', b'a', b'm', b'e', 0, 1]);
        let (user, pass) = fresh_credentials();
        let mut s = connect_blocking(
            proxy,
            &Target::Host(name.into(), 47_333),
            Some((user.as_bytes(), pass.as_bytes())),
            Duration::from_secs(5),
        )
        .unwrap();
        s.write_all(&[42]).unwrap();
        let mut b = [0u8; 1];
        s.read_exact(&mut b).unwrap();
        assert_eq!(b, [42], "the stream is the proxied connection");
        let seen = h.join().unwrap();
        let mut want = vec![5, 1, 2, 1, 32];
        want.extend(user.as_bytes());
        want.push(32);
        want.extend(pass.as_bytes());
        want.extend([5, 1, 0, 3, u8::try_from(name.len()).unwrap()]);
        want.extend(name.as_bytes());
        want.extend(47_333u16.to_be_bytes());
        assert_eq!(
            seen, want,
            "the name itself, never an address looked up here"
        );
        assert_ne!(fresh_credentials(), fresh_credentials());
    }

    #[test]
    fn a_refusal_or_a_broken_reply_is_an_error_and_a_silent_proxy_times_out() {
        // covers: [P2P-21]
        let target = Target::Ip("192.0.2.1:47333".parse().unwrap());
        for (reply, needle) in [
            (vec![5, 5, 0, 1, 0, 0, 0, 0, 0, 0], "connection refused"),
            (vec![5, 0xF2, 0, 1, 0, 0, 0, 0, 0, 0], "onion service"),
            (vec![4, 0, 0, 1, 0, 0, 0, 0, 0, 0], "not a SOCKS5 proxy"),
            (vec![5, 0, 0, 9, 0, 0, 0, 0, 0, 0], "unknown address type"),
        ] {
            let (proxy, h) = stand_in(reply);
            let e = connect_blocking(proxy, &target, None, Duration::from_secs(5)).unwrap_err();
            assert!(e.to_string().contains(needle), "{needle}: {e}");
            assert!(
                !proxy_down(&e),
                "the proxy answered: the target failed: {e}"
            );
            let seen = h.join().unwrap();
            assert_eq!(
                seen[..4],
                [5, 1, 0, 5],
                "no credentials: method 0, then CONNECT"
            );
        }
        // A proxy that accepts and says nothing.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = l.local_addr().unwrap();
        let start = Instant::now();
        let e = connect_blocking(proxy, &target, None, Duration::from_millis(300)).unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(3), "{e}");
        assert!(proxy_down(&e), "{e}");
        drop(l);
    }

    #[test]
    fn a_proxy_that_is_off_or_is_another_program_is_named_in_the_error() {
        // covers: [P2P-21]
        let target = Target::Host("example.invalid".into(), 443);
        // Nothing listens: the port of a listener just closed.
        let off = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for e in [
            connect_blocking(off, &target, None, Duration::from_secs(5)).unwrap_err(),
            rt.block_on(connect(off, &target, None, Duration::from_secs(5)))
                .unwrap_err(),
        ] {
            assert!(proxy_down(&e), "{e}");
            let text = e.to_string();
            assert!(
                text.contains(&off.to_string()) && text.contains("SOCKS5 proxy"),
                "{text}"
            );
            // Nothing about the target: it was never asked for, by name or otherwise.
            assert!(!text.contains("example.invalid"), "{text}");
        }
        // A program that is not a SOCKS5 proxy (a web server).
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let web = l.local_addr().unwrap();
        let h = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut g = [0u8; 3];
            c.read_exact(&mut g).unwrap();
            c.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").unwrap();
        });
        let e = connect_blocking(web, &target, None, Duration::from_secs(5)).unwrap_err();
        h.join().unwrap();
        assert!(
            proxy_down(&e) && e.to_string().contains("another program"),
            "{e}"
        );
        // One that accepts and says nothing, and one that takes no username and password.
        for (reply, needle) in [(None, "no answer in time"), (Some([5, 0xff]), "refuses")] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let proxy = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut peer, _) = listener.accept().unwrap();
                let mut greeting = [0u8; 3];
                peer.read_exact(&mut greeting).unwrap();
                if let Some(reply) = reply {
                    peer.write_all(&reply).unwrap();
                }
                // Until the other end hangs up.
                let _ = peer.read(&mut greeting);
            });
            let answer = Duration::from_millis(300);
            let e = rt
                .block_on(connect(proxy, &target, Some((b"u", b"p")), answer))
                .unwrap_err();
            assert!(proxy_down(&e) && e.to_string().contains(needle), "{e}");
            assert!(e.to_string().contains(&proxy.to_string()), "{e}");
            server.join().unwrap();
        }
    }
}
