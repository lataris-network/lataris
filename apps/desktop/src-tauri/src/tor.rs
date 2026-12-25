//! The Tor the settings name ([`crate::config::TorSettings`]): whether it answers, and what the
//! screen says of it.
//!
//! The app uses a Tor that already runs; it neither brings nor starts one. What it can see is a
//! SOCKS5 proxy at the address the person gave, one that takes a username and password for each
//! connection as Tor does. It cannot tell Tor from another such proxy (docs/DESKTOP.md, "Through
//! Tor").
//!
//! Nothing here opens a way around Tor: while it does not answer, the node, the wallet service's swap
//! servers and the update check reach nobody.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

/// How long the proxy may take to answer the greeting.
const TIMEOUT: Duration = Duration::from_secs(5);

/// What the screen says of Tor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Not asked yet.
    Checking,
    /// Nothing answers at the address, or something that is not such a proxy.
    NotFound,
    /// It answers; the app's own node has no peer yet, or the app runs no node.
    Found,
    /// It answers, and the app's own node has a peer: every one was reached through it.
    Connected,
}

/// Tor, as the screen sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct View {
    /// The proxy's address (`127.0.0.1:9050`).
    pub address: String,
    /// What is known of it.
    pub state: State,
}

/// The state from the proxy's last answer (`None`: not asked yet) and whether the app's own node has
/// a peer.
pub const fn state(answers: Option<bool>, has_peer: bool) -> State {
    match answers {
        None => State::Checking,
        Some(false) => State::NotFound,
        Some(true) if has_peer => State::Connected,
        Some(true) => State::Found,
    }
}

/// Whether a SOCKS5 proxy that takes a username and password (Tor) answers at `addr`: only the
/// greeting is exchanged, and nothing is asked of it.
pub fn answers(addr: SocketAddr, timeout: Duration) -> bool {
    let ask = || -> std::io::Result<[u8; 2]> {
        let mut s = TcpStream::connect_timeout(&addr, timeout)?;
        s.set_read_timeout(Some(timeout))?;
        s.set_write_timeout(Some(timeout))?;
        // Version 5, one method: username and password.
        s.write_all(&[5, 1, 2])?;
        let mut choice = [0u8; 2];
        s.read_exact(&mut choice)?;
        Ok(choice)
    };
    ask().is_ok_and(|choice| choice == [5, 2])
}

const UNKNOWN: u8 = 0;
const NO: u8 = 1;
const YES: u8 = 2;

/// Asks the proxy at one address again and again, each time in a thread of its own: a proxy that does
/// not answer holds nothing up.
#[derive(Debug)]
pub struct Watch {
    addr: SocketAddr,
    asked: Option<Instant>,
    /// The last answer. A running thread holds a weak reference: one at a time.
    answer: Arc<AtomicU8>,
    asking: Weak<()>,
}

impl Watch {
    /// Watch the proxy at `addr`.
    pub fn new(addr: SocketAddr) -> Self {
        Self {
            addr,
            asked: None,
            answer: Arc::new(AtomicU8::new(UNKNOWN)),
            asking: Weak::new(),
        }
    }

    /// The address watched.
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The last answer (`None`: none yet), asking again when `every` has passed since the last time.
    pub fn look(&mut self, every: Duration) -> Option<bool> {
        let due = self.asked.is_none_or(|t| t.elapsed() >= every);
        if due && self.asking.strong_count() == 0 {
            self.asked = Some(Instant::now());
            let running = Arc::new(());
            self.asking = Arc::downgrade(&running);
            let (addr, answer) = (self.addr, Arc::clone(&self.answer));
            let _ = thread::Builder::new().name("tor".into()).spawn(move || {
                let found = answers(addr, TIMEOUT);
                answer.store(if found { YES } else { NO }, Ordering::SeqCst);
                drop(running);
            });
        }
        match self.answer.load(Ordering::SeqCst) {
            UNKNOWN => None,
            a => Some(a == YES),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Mutex;

    /// The address of nothing: the port of a listener just closed.
    pub(crate) fn nothing_there() -> SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    }

    /// A SOCKS5 stand-in in Tor's place: it takes any username and password, notes the target asked
    /// for (`name:port`) with the username, and refuses it, so that nothing leaves the test.
    #[allow(clippy::type_complexity)]
    pub(crate) fn stand_in() -> (SocketAddr, Arc<Mutex<Vec<(String, Vec<u8>)>>>) {
        fn serve(mut c: TcpStream, seen: &Mutex<Vec<(String, Vec<u8>)>>) -> std::io::Result<()> {
            fn take(c: &mut TcpStream, n: u8) -> std::io::Result<Vec<u8>> {
                let mut b = vec![0u8; n.into()];
                c.read_exact(&mut b)?;
                Ok(b)
            }
            let n = take(&mut c, 2)?[1];
            assert!(take(&mut c, n)?.contains(&2), "username and password");
            c.write_all(&[5, 2])?;
            let n = take(&mut c, 2)?[1];
            let user = take(&mut c, n)?;
            let n = take(&mut c, 1)?[0];
            take(&mut c, n)?;
            c.write_all(&[1, 0])?;
            assert_eq!(take(&mut c, 4)?[3], 3, "asked for by name");
            let n = take(&mut c, 1)?[0];
            let host = String::from_utf8(take(&mut c, n)?).unwrap();
            let port = take(&mut c, 2)?;
            let port = u16::from_be_bytes([port[0], port[1]]);
            seen.lock().unwrap().push((format!("{host}:{port}"), user));
            c.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0])
        }
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = Arc::clone(&seen);
        thread::spawn(move || {
            for c in l.incoming().flatten() {
                let s = Arc::clone(&s);
                thread::spawn(move || {
                    // A probe hangs up after the greeting.
                    let _ = serve(c, &s);
                });
            }
        });
        (addr, seen)
    }

    #[test]
    fn a_proxy_answers_and_nothing_or_another_program_does_not() {
        let short = Duration::from_millis(500);
        let (tor, asked) = stand_in();
        assert!(answers(tor, short));
        // Nothing was asked of it but the greeting.
        assert!(asked.lock().unwrap().is_empty());
        assert!(!answers(nothing_there(), short));
        // A web server, a proxy without usernames, and a program that says nothing.
        for reply in [&b"HTTP/1.1 400 Bad Request\r\n"[..], &[5, 0xFF], &[5, 0]] {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let h = thread::spawn(move || {
                let (mut c, _) = l.accept().unwrap();
                let mut b = [0u8; 3];
                c.read_exact(&mut b).unwrap();
                c.write_all(reply).unwrap();
            });
            assert!(!answers(addr, short), "{reply:?}");
            h.join().unwrap();
        }
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        assert!(!answers(silent.local_addr().unwrap(), short));
    }

    #[test]
    fn connected_needs_an_answer_and_a_peer() {
        for has_peer in [false, true] {
            assert_eq!(state(None, has_peer), State::Checking);
            assert_eq!(state(Some(false), has_peer), State::NotFound);
        }
        assert_eq!(state(Some(true), false), State::Found);
        assert_eq!(state(Some(true), true), State::Connected);
        assert_eq!(
            serde_json::to_string(&View {
                address: "127.0.0.1:9050".into(),
                state: State::NotFound
            })
            .unwrap(),
            r#"{"address":"127.0.0.1:9050","state":"not_found"}"#
        );
    }

    #[test]
    fn a_watch_sees_tor_come_and_go_without_waiting_for_it() {
        let until = |w: &mut Watch, want: bool| {
            let end = Instant::now() + Duration::from_secs(20);
            while w.look(Duration::from_millis(20)) != Some(want) {
                assert!(Instant::now() < end, "never {want}");
                thread::sleep(Duration::from_millis(10));
            }
        };
        let addr = nothing_there();
        let mut watch = Watch::new(addr);
        // The first look only asks.
        let asked = Instant::now();
        let _ = watch.look(Duration::from_secs(60));
        assert!(asked.elapsed() < Duration::from_secs(1));
        until(&mut watch, false);
        // Tor is started at that address, then stopped.
        let l = TcpListener::bind(addr).unwrap();
        let server = thread::spawn(move || {
            for c in l.incoming().take(3) {
                let mut c = c.unwrap();
                let mut greeting = [0u8; 3];
                let _ = c.read_exact(&mut greeting);
                let _ = c.write_all(&[5, 2]);
            }
        });
        until(&mut watch, true);
        until(&mut watch, false);
        server.join().unwrap();
    }
}
