//! What the log says of a proxy that is off and on again. It has a file of its own because it reads the
//! log of the whole process.

#![cfg(feature = "node")]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ltr_node::{Node, NodeConfig};
use ltr_p2p::{P2p, P2pConfig};
use ltr_primitives::Network;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tracing::field::{Field, Visit};
use tracing::span;
use tracing::{Event, Level, Metadata, Subscriber};

/// Keeps each event of the peer-to-peer service at INFO or above, as one line of text.
struct Log(Arc<Mutex<Vec<String>>>);

struct Text(String);

impl Visit for Text {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = write!(self.0, "{}={value:?} ", field.name());
    }
}

impl Subscriber for Log {
    fn enabled(&self, m: &Metadata<'_>) -> bool {
        m.target().starts_with("ltr_p2p") && *m.level() <= Level::INFO
    }
    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }
    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
    fn event(&self, e: &Event<'_>) {
        let mut text = Text(String::new());
        e.record(&mut text);
        self.0.lock().unwrap().push(text.0);
    }
    fn enter(&self, _: &span::Id) {}
    fn exit(&self, _: &span::Id) {}
}

/// A SOCKS5 proxy at `addr` that reaches nobody (Tor without a network), until it is aborted; and how
/// many asked it.
async fn proxy(addr: SocketAddr, asked: Arc<Mutex<usize>>) -> tokio::task::JoinHandle<()> {
    let listener = TcpListener::bind(addr).await.unwrap();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = listener.accept().await {
            let mut buf = [0u8; 256];
            // The greeting, the credentials, the request: each comes in one piece on loopback.
            for answer in [&[5u8, 2][..], &[1, 0], &[5, 4, 0, 1, 0, 0, 0, 0, 0, 0]] {
                if c.read(&mut buf).await.unwrap_or(0) == 0 {
                    break;
                }
                let _ = c.write_all(answer).await;
            }
            *asked.lock().unwrap() += 1;
        }
    })
}

async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !cond() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proxy_that_is_off_and_one_that_answers_again_are_each_said_once() {
    // covers: [P2P-21]
    let lines = Arc::new(Mutex::new(Vec::new()));
    tracing::subscriber::set_global_default(Log(Arc::clone(&lines))).unwrap();
    let said = |what: &str| {
        let lines = lines.lock().unwrap();
        lines.iter().filter(|l| l.contains(what)).count()
    };
    let (down, up) = ("no outbound connection until", "answers again");

    let at = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let dir = tempfile::tempdir().unwrap();
    let mut nc = NodeConfig::new(dir.path(), Network::Regtest);
    nc.persist_mempool = false;
    let node = Arc::new(Node::open(nc).unwrap());
    let mut config = P2pConfig {
        proxy: Some(at),
        addnode: vec!["192.0.2.7:47573".parse().unwrap()],
        ..P2pConfig::default()
    };
    config.timing.retry = Duration::from_millis(100);
    let p2p = P2p::start(node, config, &tokio::runtime::Handle::current()).unwrap();

    let asked = Arc::new(Mutex::new(0));
    for round in 1..=2 {
        // Off: several dials fail with it (one a second, at the pace of the maintenance).
        wait_for("the proxy to be named", || said(down) == round).await;
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert_eq!((said(down), said(up)), (round, round - 1));
        // On, and it reaches nobody: every dial still fails.
        *asked.lock().unwrap() = 0;
        let on = proxy(at, Arc::clone(&asked)).await;
        wait_for("four dials through it", || *asked.lock().unwrap() >= 4).await;
        assert_eq!((said(down), said(up)), (round, round));
        on.abort();
        let _ = on.await;
    }
    p2p.shutdown();
}
