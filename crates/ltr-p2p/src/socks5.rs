//! A SOCKS5 client (RFC 1928, with RFC 1929 username/password authentication), for reaching peers
//! through Tor or I2P ([P2P-21]). Each connection sends fresh random credentials, so Tor puts every
//! peer on its own circuit (its `IsolateSOCKSAuth` default).

use std::io;
use std::net::{IpAddr, SocketAddr};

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
/// can be connected through it, whatever the target. It travels inside the [`io::Error`] of [`connect`]
/// ([`proxy_down`] finds it), so a caller does not blame the peer.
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

/// Connect to `target` through the SOCKS5 proxy at `proxy`. `credentials`, if any, are sent as a
/// username and password (each 1 to 255 bytes).
pub async fn connect(
    proxy: SocketAddr,
    target: &Target,
    credentials: Option<(&[u8], &[u8])>,
) -> io::Result<TcpStream> {
    let is_down = |e: io::Error| down(proxy, &e);
    let mut s = TcpStream::connect(proxy).await.map_err(is_down)?;
    s.set_nodelay(true)?;
    // Greeting: one method, user/password (2) or none (0).
    let method = if credentials.is_some() { 2 } else { 0 };
    s.write_all(&[5, 1, method]).await.map_err(is_down)?;
    let mut choice = [0u8; 2];
    s.read_exact(&mut choice).await.map_err(is_down)?;
    if choice[0] != 5 || choice[1] != method {
        return Err(err("the proxy refused the authentication method"));
    }
    if let Some((user, pass)) = credentials {
        let (Ok(ul), Ok(pl)) = (u8::try_from(user.len()), u8::try_from(pass.len())) else {
            return Err(err("SOCKS5 credentials are at most 255 bytes"));
        };
        let mut msg = vec![1, ul];
        msg.extend_from_slice(user);
        msg.push(pl);
        msg.extend_from_slice(pass);
        s.write_all(&msg).await?;
        let mut status = [0u8; 2];
        s.read_exact(&mut status).await?;
        if status[1] != 0 {
            return Err(err("the proxy rejected the credentials"));
        }
    }
    // CONNECT.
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
    s.write_all(&req).await?;
    let mut head = [0u8; 4];
    s.read_exact(&mut head).await?;
    if head[0] != 5 {
        return Err(err("not a SOCKS5 proxy"));
    }
    if head[1] != 0 {
        return Err(err(format!("proxy: {}", reply_text(head[1]))));
    }
    // Skip the bound address and port.
    let skip = match head[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l).await?;
            usize::from(l[0])
        }
        _ => return Err(err("the proxy sent an unknown address type")),
    };
    let mut rest = vec![0u8; skip + 2];
    s.read_exact(&mut rest).await?;
    Ok(s)
}
