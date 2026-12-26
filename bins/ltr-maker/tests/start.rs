//! `ltr-maker run` starts before `bitcoind` does: it notes that it runs, waits, and serves once the node has
//! shown that it is on the right chain.
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ltr_maker::store::RedbStore;
use ltr_swap::rounds::{RoundBook as _, Rounds};
use ltr_swap::store::SwapStore as _;

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    since.as_secs()
}

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// The service, stopped at the end of the test, and what it wrote.
struct Service {
    child: Child,
    said: Arc<Mutex<String>>,
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Service {
    fn start(config: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ltr-maker"))
            .args(["run", "--config", config.to_str().unwrap()])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let said = Arc::new(Mutex::new(String::new()));
        let pipes: [Box<dyn Read + Send>; 2] = [
            Box::new(child.stdout.take().unwrap()),
            Box::new(child.stderr.take().unwrap()),
        ];
        for pipe in pipes {
            let said = said.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                    let mut said = said.lock().unwrap();
                    said.push_str(&line);
                    said.push('\n');
                }
            });
        }
        Self { child, said }
    }

    fn said(&self) -> String {
        self.said.lock().unwrap().clone()
    }

    fn wait_for(&mut self, what: &str) {
        let start = Instant::now();
        while !self.said().contains(what) {
            let ended = self.child.try_wait().unwrap();
            assert!(ended.is_none(), "ended ({ended:?}): {}", self.said());
            assert!(start.elapsed() < Duration::from_secs(60), "{}", self.said());
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// A node at `port` that says it is on `chain`, whatever it is asked.
fn bitcoind(port: u16, chain: &'static str) {
    let l = TcpListener::bind(("127.0.0.1", port)).unwrap();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let mut c = c.unwrap();
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut length = 0;
            let mut line = String::new();
            while r.read_line(&mut line).is_ok_and(|n| n > 2) {
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                line.clear();
            }
            let _ = r.read_exact(&mut vec![0; length]);
            let body = format!(r#"{{"result":{{"chain":"{chain}"}},"error":null,"id":"x"}}"#);
            let n = body.len();
            let _ = write!(
                c,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {n}\r\n\
                 Connection: close\r\n\r\n{body}"
            );
        }
    });
}

/// A maker's directory with its configuration; the service listens at `api` and asks `bitcoind`, whose
/// cookie file is not there yet.
fn kit(dir: &Path, api: u16, bitcoind: u16) -> (PathBuf, PathBuf) {
    let toml = |p: &Path| p.to_str().unwrap().replace('\\', "\\\\");
    let (pass, cookie) = (dir.join("pass"), dir.join("bitcoind.cookie"));
    std::fs::write(&pass, "a password for this test only\n").unwrap();
    let mut text = ltr_maker::config::EXAMPLE.to_string();
    for (from, to) in [
        ("/var/lib/ltr-maker/maker.ltw", toml(&dir.join("maker.ltw"))),
        ("/var/lib/ltr-maker", toml(dir)),
        ("/run/credentials/ltr-maker.service/passphrase", toml(&pass)),
        ("/var/lib/bitcoind/regtest/.cookie", toml(&cookie)),
        ("127.0.0.1:8090", format!("127.0.0.1:{api}")),
        ("127.0.0.1:18443", format!("127.0.0.1:{bitcoind}")),
        ("127.0.0.1:19443", format!("127.0.0.1:{}", free_port())),
    ] {
        assert!(text.contains(from), "{from}");
        text = text.replace(from, &to);
    }
    let config = dir.join("maker.toml");
    std::fs::write(&config, text).unwrap();
    let init = Command::new(env!("CARGO_BIN_EXE_ltr-maker"))
        .args(["init", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(init.status.success());
    (config, cookie)
}

/// The computer starts, the kit before its `bitcoind`, on an older copy of the records: the gap is noted at
/// once, the kit waits and says so, and serves only after the node has answered.
#[test]
fn the_service_runs_before_bitcoind_answers() {
    let dir = tempfile::tempdir().unwrap();
    let (api, node) = (free_port(), free_port());
    let (config, cookie) = kit(dir.path(), api, node);
    let records = dir.path().join("swaps.redb");
    {
        let store = RedbStore::open(&records).unwrap();
        store.next_index().unwrap();
        store.beat(now() - 3_600).unwrap();
    }
    let started = now();
    let mut service = Service::start(&config);
    service.wait_for("waiting for bitcoind");
    std::thread::sleep(Duration::from_millis(1_500));
    assert!(service.child.try_wait().unwrap().is_none());
    assert!(TcpStream::connect(("127.0.0.1", api)).is_err());
    let up = now();
    std::fs::write(cookie, "__cookie__:0123").unwrap();
    bitcoind(node, "regtest");
    service.wait_for("maker listening");
    drop(service);
    let Rounds {
        last,
        locks_from,
        since,
    } = RedbStore::open(&records)
        .unwrap()
        .rounds()
        .unwrap()
        .unwrap();
    assert_eq!(locks_from, 1);
    assert!((started..up).contains(&since), "{started} {since} {up}");
    assert!(last >= since);
}

/// A node on another chain ends the start, also when it answers late.
#[test]
fn a_node_on_another_chain_ends_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let (api, node) = (free_port(), free_port());
    let (config, cookie) = kit(dir.path(), api, node);
    let mut service = Service::start(&config);
    service.wait_for("waiting for bitcoind");
    std::fs::write(cookie, "__cookie__:0123").unwrap();
    bitcoind(node, "main");
    let start = Instant::now();
    let status = loop {
        if let Some(s) = service.child.try_wait().unwrap() {
            break s;
        }
        assert!(start.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(!status.success());
    std::thread::sleep(Duration::from_millis(200));
    let said = service.said();
    assert!(said.contains("bitcoind is on main"), "{said}");
    assert!(!said.contains("maker listening"), "{said}");
}
