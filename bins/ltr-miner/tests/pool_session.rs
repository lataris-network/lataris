//! The pool client against stand-in pools that do not do their part: whatever the pool or the line does, the miner
//! hashes on a current job or connects again within a bounded wait, over one connection at a time.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use ltr_consensus::testkit::TestKey;
use ltr_miner::hasher::Mode;
use ltr_miner::pool::{Patience, PoolConfig, PoolSummary, run_with};
use ltr_primitives::{Address, Network};
use serde_json::{Value, json};

/// Longer than any of these runs needs; a miner that waits for ever is told by it.
const LIMIT: Duration = Duration::from_secs(60);

fn patience() -> Patience {
    Patience {
        ask_after: Duration::from_millis(300),
        silent_for: Duration::from_millis(1500),
        answer_within: Duration::from_millis(1500),
        job_within: Duration::from_millis(1500),
        block_pause: Duration::from_millis(200),
        hasher_within: Duration::from_secs(30),
    }
}

/// The pool's end of one connection.
struct Line {
    rd: BufReader<TcpStream>,
    wr: TcpStream,
}

impl Line {
    /// The miner's next request; `None` when it closed the connection (or said nothing for [`LIMIT`]).
    fn recv(&mut self) -> Option<Value> {
        let mut line = String::new();
        match self.rd.read_line(&mut line) {
            Ok(n) if n > 0 => Some(serde_json::from_str(&line).expect("JSON from the miner")),
            _ => None,
        }
    }

    fn send(&mut self, v: &Value) {
        let _ = writeln!(self.wr, "{v}");
    }

    fn accept(&mut self, request: &Value) {
        self.send(&json!({"id": request["id"], "error": null, "result": {"accepted": true, "block": null}}));
    }

    fn refuse(&mut self, request: &Value, code: i64, message: &str) {
        self.send(&json!({"id": request["id"], "result": null, "error": {"code": code, "message": message}}));
    }

    /// Answer `subscribe`; then `authorize` is the next request.
    fn subscribe(&mut self) {
        let r = self.recv().expect("subscribe");
        assert_eq!(r["method"], "subscribe");
        self.send(&json!({"id": r["id"], "error": null, "result": {
            "protocol": "lataris-pool/2", "extranonce1": "01020304", "extranonce2_size": 4}}));
    }

    /// Answer `subscribe` and `authorize`.
    fn greet(&mut self) {
        self.subscribe();
        let r = self.recv().expect("authorize");
        assert_eq!(r["method"], "authorize");
        self.send(&json!({"id": r["id"], "result": true, "error": null}));
    }

    /// Send a job: `share` and `block` are the first byte of the targets (`ff`: every hash, `00`: none).
    fn job(&mut self, id: &str, seed: &str, share: &str, block: &str) {
        self.send(&json!({"id": null, "method": "notify", "params": {
            "job_id": id, "height": 1, "version": 1, "prev": "11".repeat(32),
            "coinbase1": "00", "coinbase2": "", "merkle_root": "22".repeat(32),
            "witness_branch": [], "bits": "1d00ffff", "target": block.repeat(32),
            "share_target": share.repeat(32), "seed_hash": seed.repeat(32),
            "min_time": 5, "time": 10, "max_time_ahead": 600, "clean": true,
        }}));
    }

    /// The next share; a repeated `authorize` on the way is answered, as docs/POOL.md §3 has it.
    fn share(&mut self) -> Option<Value> {
        loop {
            let r = self.recv()?;
            if r["method"] == "submit" {
                return Some(r);
            }
            assert_eq!(r["method"], "authorize", "{r}");
            self.send(&json!({"id": r["id"], "result": true, "error": null}));
        }
    }

    /// Accept every share until the miner leaves: their job ids.
    fn accept_all(&mut self) -> Vec<Value> {
        let mut jobs = Vec::new();
        while let Some(s) = self.share() {
            jobs.push(s["params"]["job_id"].clone());
            self.accept(&s);
        }
        jobs
    }
}

/// A pool that gives its connections, one after another, to `script` with their number (0, 1, …), until it returns
/// what it saw.
fn stand_in<T: Send + 'static>(
    mut script: impl FnMut(usize, Line) -> Option<T> + Send + 'static,
) -> (SocketAddr, mpsc::Receiver<T>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for n in 0.. {
            let (stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(LIMIT)).unwrap();
            let line = Line {
                wr: stream.try_clone().unwrap(),
                rd: BufReader::new(stream),
            };
            if let Some(seen) = script(n, line) {
                let _ = tx.send(seen);
                return;
            }
        }
    });
    (addr, rx)
}

fn config(addr: SocketAddr, max_shares: u64) -> PoolConfig {
    PoolConfig {
        pool: addr.to_string(),
        user: "x".into(),
        worker: "rig".into(),
        threads: 1,
        max_shares,
        stats_every: Duration::from_secs(60),
        roll_after: 1 << 32,
        mode: Mode::Light,
        large_pages: false,
    }
}

/// Mine until `max_shares` shares are accepted; a run longer than [`LIMIT`] fails.
fn mine(addr: SocketAddr, max_shares: u64) -> Result<PoolSummary, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let run = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            let _ = tx.send(run_with(&config(addr, max_shares), patience(), &stop));
        })
    };
    let r = rx.recv_timeout(LIMIT);
    stop.store(true, Ordering::Relaxed);
    run.join().unwrap();
    r.expect("the miner sat idle: neither mining nor connecting again")
}

#[test]
fn a_line_that_goes_dead_is_replaced_and_the_old_connection_closed_first() {
    // The first connection goes dead with no end of stream, as when a router forgets it: nothing is read or
    // answered any more. The second one works.
    let mut dead = None;
    let (addr, seen) = stand_in(move |n, mut line| {
        line.greet();
        if n == 0 {
            line.job("a", "66", "ff", "00");
            let s = line.share().unwrap();
            line.accept(&s);
            // A job no hash meets: the miner has nothing to send, so no write fails either.
            line.job("b", "66", "00", "00");
            dead = Some(line);
            return None;
        }
        let mut old: Line = dead.take().unwrap();
        while old.recv().is_some() {}
        line.job("c", "66", "ff", "00");
        Some(line.accept_all())
    });
    let s = mine(addr, 4).unwrap();
    assert_eq!(s.connections, 2);
    let jobs = seen.recv_timeout(LIMIT).unwrap();
    assert!(jobs.len() >= 3 && jobs.iter().all(|j| j == "c"), "{jobs:?}");
}

#[test]
fn a_pool_that_never_answers_a_share_is_left() {
    let (addr, _seen) = stand_in(|n, mut line| {
        line.greet();
        line.job("a", "66", "ff", "00");
        if n == 0 {
            // Jobs and signs of life go on; the shares get no answer.
            while line.share().is_some() {
                line.job("a", "66", "ff", "00");
            }
            return None;
        }
        line.accept_all();
        Some(())
    });
    let s = mine(addr, 3).unwrap();
    assert_eq!(s.connections, 2);
    assert!(s.accepted >= 3);
}

#[test]
fn a_refused_block_with_no_new_job_does_not_stop_the_miner() {
    // Every hash is a block. The pool refuses the first (too many shares a second) and sends no new job.
    let (addr, seen) = stand_in(|_, mut line| {
        line.greet();
        line.job("a", "66", "ff", "ff");
        let s = line.share().unwrap();
        line.refuse(&s, 31, "too many shares a second");
        Some(line.accept_all())
    });
    let s = mine(addr, 3).unwrap();
    assert_eq!((s.connections, s.rejected), (1, 1));
    assert!(seen.recv_timeout(LIMIT).unwrap().len() >= 3);
}

#[test]
fn shares_of_a_lost_connection_are_not_sent_on_the_next() {
    let (addr, seen) = stand_in(|n, mut line| {
        line.greet();
        if n == 0 {
            line.job("a", "66", "ff", "00");
            line.share().unwrap();
            // Closed while the miner has more shares of job "a" to send.
            return None;
        }
        // Its job is held back: only shares of the lost connection could come now.
        std::thread::sleep(Duration::from_millis(700));
        line.job("b", "66", "ff", "00");
        Some(line.accept_all())
    });
    let s = mine(addr, 3).unwrap();
    assert_eq!(s.connections, 2);
    let jobs = seen.recv_timeout(LIMIT).unwrap();
    assert!(jobs.len() >= 3 && jobs.iter().all(|j| j == "b"), "{jobs:?}");
}

#[test]
fn a_new_randomx_key_in_the_middle_of_a_session_is_mined_on() {
    let (addr, seen) = stand_in(|_, mut line| {
        line.greet();
        line.job("a", "66", "ff", "00");
        let s = line.share().unwrap();
        line.accept(&s);
        line.job("b", "77", "ff", "00");
        loop {
            let s = line.share().unwrap();
            line.accept(&s);
            if s["params"]["job_id"] == "b" {
                line.accept_all();
                return Some(());
            }
        }
    });
    // More than the shares of one batch of the first job.
    let s = mine(addr, 40).unwrap();
    assert_eq!(s.connections, 1);
    seen.recv_timeout(LIMIT).unwrap();
}

#[test]
fn a_quiet_session_with_a_working_pool_is_kept() {
    // No share and no new job for several times the longest wait; the pool only answers when asked.
    let (addr, seen) = stand_in(|_, mut line| {
        line.greet();
        line.job("a", "66", "00", "00");
        let start = Instant::now();
        let mut asked = 0;
        while start.elapsed() < Duration::from_secs(6) {
            let r = line.recv().expect("the miner left a working pool");
            assert_eq!(r["method"], "authorize", "{r}");
            assert_eq!(r["params"], json!({"user": "x", "worker": "rig"}));
            line.send(&json!({"id": r["id"], "result": true, "error": null}));
            asked += 1;
        }
        line.job("b", "66", "ff", "00");
        line.accept_all();
        Some(asked)
    });
    let s = mine(addr, 2).unwrap();
    assert_eq!(s.connections, 1);
    let asked = seen.recv_timeout(LIMIT).unwrap();
    assert!((5..=20).contains(&asked), "{asked}");
    // The answers to the questions are not shares.
    assert!(s.accepted <= s.sent, "{s:?}");
}

#[test]
fn a_pool_that_sends_no_job_is_left() {
    let (addr, _seen) = stand_in(|n, mut line| {
        line.greet();
        if n == 0 {
            // Signs of life, but no job.
            assert_eq!(line.share(), None);
            return None;
        }
        line.job("a", "66", "ff", "00");
        line.accept_all();
        Some(())
    });
    assert_eq!(mine(addr, 2).unwrap().connections, 2);
}

#[test]
fn a_pool_that_finds_every_share_stale_and_sends_no_new_job_is_left() {
    let (addr, _seen) = stand_in(|n, mut line| {
        line.greet();
        line.job("a", "66", "ff", "00");
        if n == 0 {
            // The first share is good; then the block it builds on is no longer the newest one.
            let s = line.share().unwrap();
            line.accept(&s);
            while let Some(s) = line.share() {
                line.refuse(&s, 26, "stale");
            }
            return None;
        }
        line.accept_all();
        Some(())
    });
    assert_eq!(mine(addr, 3).unwrap().connections, 2);
}

#[test]
fn an_address_the_pool_has_taken_before_is_not_given_up_on() {
    // After a session, the pool refuses the address once (a pool that is starting, or one that makes it wait).
    let (addr, _seen) = stand_in(|n, mut line| {
        if n == 1 {
            line.subscribe();
            let r = line.recv().unwrap();
            line.refuse(&r, 24, "not now");
            return None;
        }
        line.greet();
        line.job("a", "66", "ff", "00");
        if n == 0 {
            let s = line.share().unwrap();
            line.accept(&s);
            return None;
        }
        line.accept_all();
        Some(())
    });
    assert_eq!(mine(addr, 4).unwrap().connections, 2);
}

#[test]
fn a_log_nobody_reads_does_not_stop_the_miner() {
    // The program's standard error is a pipe that is never read, as a console window held by a text selection or a
    // launcher that forgot its pipe is: it takes 64 KiB, then every write waits. The pool refuses each share with a
    // long message, so the log reaches that soon.
    let shares = Arc::new(AtomicU64::new(0));
    let count = Arc::clone(&shares);
    let (addr, _seen) = stand_in(move |_, mut line| {
        line.greet();
        line.job("a", "66", "ff", "00");
        while let Some(s) = line.share() {
            count.fetch_add(1, Ordering::Relaxed);
            line.refuse(&s, 20, &"m".repeat(3000));
        }
        None::<()>
    });
    let user = Address::from_lock(&TestKey::new(8).lock(), Network::Regtest)
        .unwrap()
        .to_string();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ltr-miner"))
        .args(["--network", "regtest", "--pool", &addr.to_string()])
        .args(["--user", &user, "--threads", "1", "--mode", "light"])
        .args(["--stats-secs", "1"])
        .stderr(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let reached = |n: u64| {
        let start = Instant::now();
        while shares.load(Ordering::Relaxed) < n && start.elapsed() < LIMIT {
            std::thread::sleep(Duration::from_millis(100));
        }
        shares.load(Ordering::Relaxed) >= n
    };
    // 100 refusals fill the pipe; the next progress lines have to wait too.
    let filled = reached(100);
    std::thread::sleep(Duration::from_secs(5));
    let before = shares.load(Ordering::Relaxed);
    let goes_on = reached(before + 20);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(filled, "no 100 shares");
    assert!(goes_on, "the miner stopped after {before} shares");
}

/// The program, asked to stop while a pool that took its connection does not answer: at the first request, and at
/// the second.
#[cfg(unix)]
#[test]
fn a_signal_ends_the_miner_while_it_connects() {
    for answered in [false, true] {
        let (asked, waiting) = mpsc::channel();
        let (addr, _seen) = stand_in(move |_, mut line| {
            if answered {
                line.subscribe();
            }
            let request = line.recv();
            let _ = asked.send(request.is_some());
            // Nothing more, until the miner closes the connection.
            let _ = line.recv();
            None::<()>
        });
        let user = Address::from_lock(&TestKey::new(8).lock(), Network::Regtest)
            .unwrap()
            .to_string();
        let mut child = Command::new(env!("CARGO_BIN_EXE_ltr-miner"))
            .args(["--network", "regtest", "--pool", &addr.to_string()])
            .args(["--user", &user, "--threads", "1", "--mode", "light"])
            .stderr(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        assert_eq!(waiting.recv_timeout(LIMIT), Ok(true));
        let start = Instant::now();
        let sent = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        let ended = loop {
            match child.try_wait().unwrap() {
                Some(status) => break Some(status),
                None if start.elapsed() > Duration::from_secs(5) => break None,
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        if ended.is_none() {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        let took = start.elapsed();
        assert!(ended.is_some_and(|s| s.success()), "{ended:?}");
        assert!(took < Duration::from_secs(2), "it took {took:?}");
    }
}

/// Run the miner for `secs` seconds against `script`; when each connection came, and what the run says.
fn watched(
    secs: u64,
    mut script: impl FnMut(usize, Line) + Send + 'static,
) -> (Vec<Instant>, PoolSummary) {
    let (tx, rx) = mpsc::channel();
    let (addr, _seen) = stand_in(move |n, line| {
        let _ = tx.send(Instant::now());
        script(n, line);
        None::<()>
    });
    let stop = Arc::new(AtomicBool::new(false));
    let run = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || run_with(&config(addr, 0), patience(), &stop).unwrap())
    };
    std::thread::sleep(Duration::from_secs(secs));
    stop.store(true, Ordering::Relaxed);
    let summary = run.join().unwrap();
    (rx.try_iter().collect(), summary)
}

#[test]
fn a_pool_that_does_not_know_the_session_is_left_though_its_jobs_go_on() {
    for code in [24, 25] {
        let (came, summary) = watched(8, move |_, mut line| {
            line.greet();
            let mut n = 0;
            loop {
                n += 1;
                line.job(&format!("{n}"), "66", "ff", "00");
                let Some(s) = line.share() else { return };
                line.refuse(&s, code, "no");
            }
        });
        assert!(came.len() >= 3, "code {code}: {} connections", came.len());
        assert_eq!(summary.accepted, 0);
    }
}

#[test]
fn only_an_answer_to_a_share_counts_as_one() {
    let (_, summary) = watched(6, |_, mut line| {
        line.greet();
        line.job("a", "66", "ff", "00");
        // Shares are never answered; what comes instead is no answer.
        let mut wr = line.wr.try_clone().unwrap();
        let _reader = std::thread::spawn(move || while line.recv().is_some() {});
        while [
            "0",
            "{}",
            "[]",
            "{\"id\":null}",
            "{\"id\":999999,\"result\":true}",
        ]
        .iter()
        .all(|text| writeln!(wr, "{text}").is_ok())
        {
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    assert!(summary.sent > 0);
    assert_eq!(summary.accepted, 0);
    assert!(
        summary.connections >= 2,
        "left for having no answer: {summary:?}"
    );
}

#[test]
fn a_job_before_a_login_that_fails_is_not_worked_on() {
    // The first connection sends a job and refuses the login; the next one logs in and has no job yet.
    let (came, summary) = watched(6, |n, mut line| {
        if n > 0 {
            line.greet();
            while line.share().is_some() {}
            return;
        }
        line.subscribe();
        let r = line.recv().unwrap();
        line.job("a", "66", "ff", "00");
        std::thread::sleep(Duration::from_millis(300));
        line.refuse(&r, 20, "busy");
    });
    assert!(came.len() >= 2);
    assert_eq!(summary.sent, 0, "a share of the first connection's job");
}
