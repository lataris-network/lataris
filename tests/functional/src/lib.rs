//! Functional test harness: runs real `latarisd` processes on regtest and talks to them over
//! JSON-RPC, the way an operator or another program would.
//!
//! Callers pass the binary path (`env!("CARGO_BIN_EXE_latarisd")` from the node package's
//! integration tests), so the binary under test is always the one Cargo just built.
//!
//! Every daemon listens for peers on its own loopback port; [`Daemon::connect`] links two of
//! them, and [`RawPeer`] speaks the wire protocol by hand to test what an honest node would
//! never send.
#![forbid(unsafe_code)]
#![allow(clippy::missing_panics_doc)]

use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How long a node may take to start or stop.
pub const TIMEOUT: Duration = Duration::from_secs(60);

/// An RPC error returned by the node.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    /// Code.
    pub code: i64,
    /// Message.
    pub message: String,
}

/// A free loopback TCP port (racy by nature; good enough for tests).
pub fn free_port() -> u16 {
    match TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()) {
        Ok(addr) => addr.port(),
        Err(e) => panic!("no free port: {e}"),
    }
}

/// A running `latarisd`.
pub struct Daemon {
    bin: PathBuf,
    datadir: PathBuf,
    rpc_port: u16,
    p2p_port: u16,
    child: Option<Child>,
    log: PathBuf,
    env: Vec<(String, String)>,
}

impl Daemon {
    /// Start a regtest node with `datadir` and wait until its RPC answers.
    pub fn start(bin: &Path, datadir: &Path, extra_args: &[&str]) -> Self {
        Self::start_with_env(bin, datadir, extra_args, &[])
    }

    /// [`Daemon::start`] with environment variables set for this process (and its restarts).
    pub fn start_with_env(
        bin: &Path,
        datadir: &Path,
        extra_args: &[&str],
        env: &[(&str, &str)],
    ) -> Self {
        let mut d = Self {
            bin: bin.to_owned(),
            datadir: datadir.to_owned(),
            rpc_port: free_port(),
            p2p_port: free_port(),
            child: None,
            log: datadir.join("latarisd.log"),
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        };
        d.spawn(extra_args);
        d
    }

    fn spawn(&mut self, extra_args: &[&str]) {
        // `free_port` is racy: another test may take the port between choosing and binding it.
        // Then the daemon exits at startup with "Address already in use"; choose again.
        for _ in 0..5 {
            let before = self.log_text().len();
            match self.try_spawn(extra_args) {
                Ok(()) => return,
                Err(_)
                    if self
                        .log_text()
                        .get(before..)
                        .is_some_and(|l| l.contains("Address already in use")) =>
                {
                    self.rpc_port = free_port();
                    self.p2p_port = free_port();
                }
                Err(status) => panic!(
                    "latarisd exited during startup ({status}); log:\n{}",
                    self.log_text()
                ),
            }
        }
        panic!("no free ports after 5 tries; log:\n{}", self.log_text());
    }

    fn try_spawn(&mut self, extra_args: &[&str]) -> Result<(), ExitStatus> {
        std::fs::create_dir_all(&self.datadir).unwrap_or_else(|e| panic!("datadir: {e}"));
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
            .unwrap_or_else(|e| panic!("log file: {e}"));
        // `LTR_TEST_LOG` (a tracing filter such as `info,ltr_p2p=debug`) to debug a test.
        let level = std::env::var("LTR_TEST_LOG").unwrap_or_else(|_| "info".to_owned());
        let mut command = Command::new(&self.bin);
        command
            .args(["--network", "regtest", "--log", &level])
            .arg("--datadir")
            .arg(&self.datadir)
            .args(["--rpcport", &self.rpc_port.to_string()])
            .args(["--p2pport", &self.p2p_port.to_string()])
            .args(extra_args)
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdout(Stdio::null())
            .stderr(log);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(
            &mut command,
            windows_creation_flags(),
        );
        let child = command
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {}: {e}", self.bin.display()));
        self.child = Some(child);
        self.wait_ready()
    }

    fn wait_ready(&mut self) -> Result<(), ExitStatus> {
        let start = Instant::now();
        loop {
            if let Some(status) = self
                .child
                .as_mut()
                .and_then(|c| c.try_wait().ok().flatten())
            {
                return Err(status);
            }
            if self.rpc("getblockcount", json!([])).is_ok() {
                return Ok(());
            }
            assert!(
                start.elapsed() < TIMEOUT,
                "latarisd did not start; log:\n{}",
                self.log_text()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The node's log so far.
    pub fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// RPC port.
    pub fn rpc_port(&self) -> u16 {
        self.rpc_port
    }

    /// Base data directory.
    pub fn datadir(&self) -> &Path {
        &self.datadir
    }

    /// Where the node accepts peers.
    pub fn p2p_addr(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.p2p_port))
    }

    /// Keep this node connected to `other` (`addnode … add`).
    pub fn connect(&self, other: &Self) {
        self.call("addnode", json!([other.p2p_addr().to_string(), "add"]));
    }

    /// The best block hash.
    pub fn tip(&self) -> String {
        self.call("getbestblockhash", json!([]))
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    /// Number of peers that completed the handshake.
    pub fn handshaken_peers(&self) -> usize {
        self.rpc("getpeerinfo", json!([]))
            .ok()
            .and_then(|v| v.as_array().cloned())
            .map_or(0, |a| {
                a.iter()
                    .filter(|p| p["handshake"].as_bool() == Some(true))
                    .count()
            })
    }

    fn auth(&self) -> Option<String> {
        ltr_rpc::Auth::header_from_cookie(
            &self
                .datadir
                .join("regtest")
                .join(ltr_rpc::auth::COOKIE_FILE),
        )
        .ok()
    }

    /// Call `method`; `Err` carries the node's error, or code 0 for transport failures.
    pub fn rpc(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let transport = |m: String| RpcError {
            code: 0,
            message: m,
        };
        let auth = self
            .auth()
            .ok_or_else(|| transport("no cookie yet".into()))?;
        let mut body = json!({ "jsonrpc": "2.0", "id": 1, "method": method });
        if let Some(obj) = body.as_object_mut() {
            obj.insert("params".into(), params);
        }
        let mut resp = ureq::post(format!("http://127.0.0.1:{}/", self.rpc_port))
            .header("Authorization", &auth)
            .send_json(&body)
            .map_err(|e| transport(e.to_string()))?;
        let v: Value = resp
            .body_mut()
            .read_json()
            .map_err(|e| transport(e.to_string()))?;
        if v["error"].is_null() {
            Ok(v["result"].clone())
        } else {
            Err(RpcError {
                code: v["error"]["code"].as_i64().unwrap_or_default(),
                message: v["error"]["message"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            })
        }
    }

    /// Call `method`, panicking on error.
    pub fn call(&self, method: &str, params: Value) -> Value {
        self.rpc(method, params)
            .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
    }

    /// Wait for the process to exit by itself.
    pub fn wait_exit(&mut self) -> ExitStatus {
        let child = self.child.as_mut().unwrap_or_else(|| panic!("not running"));
        let start = Instant::now();
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                self.child = None;
                return status;
            }
            assert!(start.elapsed() < TIMEOUT, "latarisd did not exit");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Stop via the `stop` RPC and wait for a clean exit.
    pub fn stop(&mut self) -> ExitStatus {
        self.call("stop", json!([]));
        self.wait_exit()
    }

    /// The platform's graceful stop, and wait for the exit: SIGTERM (as a service manager or
    /// `devnet/down.sh` sends) on unix, Ctrl-Break to the daemon's process group on Windows (as the
    /// desktop app sends; the daemon is started in its own group, see `try_spawn`).
    pub fn terminate(&mut self) -> ExitStatus {
        let pid = self
            .child
            .as_ref()
            .unwrap_or_else(|| panic!("not running"))
            .id();
        send_graceful_stop(pid);
        self.wait_exit()
    }

    /// SIGKILL: no shutdown code runs at all.
    pub fn kill9(&mut self) {
        if let Some(c) = self.child.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.child = None;
    }

    /// Start again on the same data directory and port.
    pub fn restart(&mut self, extra_args: &[&str]) {
        assert!(self.child.is_none(), "still running");
        self.spawn(extra_args);
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.kill9();
    }
}

/// Ask the process `pid` to stop, as a service manager would: SIGTERM.
#[cfg(unix)]
fn send_graceful_stop(pid: u32) {
    let sent = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .unwrap_or_else(|e| panic!("kill: {e}"));
    assert!(sent.success(), "kill -TERM {pid} failed");
}

/// Ask the process `pid` to stop, as the desktop app does: Ctrl-Break to its process group (the
/// daemon is the only member, see [`windows_creation_flags`]).
#[cfg(windows)]
fn send_graceful_stop(pid: u32) {
    ltr_windows::process::send_ctrl_break(pid)
        .unwrap_or_else(|e| panic!("Ctrl-Break to {pid} failed: {e}"));
}

/// How a daemon is started on Windows: in a process group of its own, so that Ctrl-Break reaches it
/// alone, and, when this process has no console to share, with a console of its own that
/// `send_ctrl_break` attaches to (the desktop app's flags, `process::win::creation_flags`).
#[cfg(windows)]
fn windows_creation_flags() -> u32 {
    use ltr_windows::process::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, has_console};
    if has_console() {
        CREATE_NEW_PROCESS_GROUP
    } else {
        CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
    }
}

/// Poll `cond` every 100 ms until it holds; panic with `what` after `secs`.
pub fn wait_until(what: &str, secs: u64, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !cond() {
        assert!(
            Instant::now() < end,
            "timed out after {secs} s waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Wait until every node has the same best block.
pub fn sync_blocks(nodes: &[&Daemon], secs: u64) {
    wait_until("blocks to sync", secs, || {
        let tips: Vec<String> = nodes.iter().map(|n| n.tip()).collect();
        tips.windows(2).all(|w| w[0] == w[1])
    });
}

/// Wait until every node's mempool holds exactly the same transactions.
pub fn sync_mempools(nodes: &[&Daemon], secs: u64) {
    let pool = |n: &Daemon| {
        let mut v: Vec<String> = n
            .rpc("getrawmempool", json!([]))
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|t| t.as_str().map(str::to_owned))
            .collect();
        v.sort();
        v
    };
    wait_until("mempools to sync", secs, || {
        let pools: Vec<Vec<String>> = nodes.iter().map(|n| pool(n)).collect();
        pools.windows(2).all(|w| w[0] == w[1])
    });
}

/// A hand-driven peer, connecting from a chosen loopback address (127.0.0.2, …) so that
/// discouraging it never affects the honest nodes on 127.0.0.1.
pub struct RawPeer {
    rt: tokio::runtime::Runtime,
    stream: tokio::net::TcpStream,
    magic: [u8; 4],
}

impl RawPeer {
    /// Connect from `from` to `to` on regtest. `None` if the connection is refused.
    pub fn connect(from: [u8; 4], to: SocketAddr) -> Option<Self> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap_or_else(|e| panic!("runtime: {e}"));
        let stream = rt.block_on(async {
            let s = tokio::net::TcpSocket::new_v4().ok()?;
            // Not "refused": the address is not on this machine. Linux answers for all of
            // 127.0.0.0/8; macOS only for 127.0.0.1 until `sudo ifconfig lo0 alias <ip> up`.
            s.bind(SocketAddr::from((from, 0))).unwrap_or_else(|e| {
                panic!(
                    "cannot bind {}: {e} (on macOS: sudo ifconfig lo0 alias {} up)",
                    std::net::Ipv4Addr::from(from),
                    std::net::Ipv4Addr::from(from)
                )
            });
            s.connect(to).await.ok()
        })?;
        Some(Self {
            rt,
            stream,
            magic: ltr_primitives::Network::Regtest.magic(),
        })
    }

    /// Send a message (errors ignored: the node may already have closed the connection).
    pub fn send(&mut self, m: &ltr_p2p::wire::Message) {
        use tokio::io::AsyncWriteExt;
        let bytes = ltr_p2p::wire::frame(self.magic, m);
        let stream = &mut self.stream;
        let _ = self.rt.block_on(stream.write_all(&bytes));
    }

    /// The next message within `secs`, or `None` (closed or quiet).
    pub fn recv(&mut self, secs: u64) -> Option<ltr_p2p::wire::Message> {
        let (stream, magic) = (&mut self.stream, self.magic);
        self.rt.block_on(async {
            loop {
                let r = tokio::time::timeout(
                    Duration::from_secs(secs),
                    ltr_p2p::wire::read_frame(stream, magic),
                )
                .await
                .ok()?
                .ok()?;
                if let Ok(Some(m)) = r.message {
                    return Some(m);
                }
            }
        })
    }

    /// Exchange `version` and `verack`.
    pub fn handshake(&mut self) {
        use ltr_p2p::wire::{Message, PROTOCOL_VERSION, Version};
        self.send(&Message::Version(Version {
            protocol: PROTOCOL_VERSION,
            services: 1,
            time: 0,
            receiver: SocketAddr::from(([127, 0, 0, 1], 1)),
            listen_port: 0,
            nonce: 0x5EED,
            user_agent: "/functional-raw/".into(),
            start_height: 0,
            relay: false,
        }));
        let mut got = (false, false);
        while got != (true, true) {
            match self.recv(10) {
                Some(Message::Version(_)) => got.0 = true,
                Some(Message::Verack) => got.1 = true,
                Some(_) => {}
                None => panic!("handshake: connection closed"),
            }
        }
        self.send(&Message::Verack);
    }

    /// True if the node closes the connection within `secs`.
    pub fn closed_within(&mut self, secs: u64) -> bool {
        use tokio::io::AsyncReadExt;
        let stream = &mut self.stream;
        self.rt.block_on(async {
            let end = Instant::now() + Duration::from_secs(secs);
            let mut buf = [0u8; 4096];
            while Instant::now() < end {
                if let Ok(r) =
                    tokio::time::timeout(Duration::from_millis(200), stream.read(&mut buf)).await
                    && r.map_or(true, |n| n == 0)
                {
                    return true;
                }
            }
            false
        })
    }
}
