//! A `bitcoind -regtest` for the end-to-end tests: the official release, verified and kept outside
//! the repository (`LTR_BITCOIND`, default `~/Downloads/lataris-plans/tools/bitcoind`).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ltr_swap::btc::rpc::BitcoindRpc;
use ltr_swap::http::UreqHttp;
use ltr_swap::net::BtcNetwork;
use serde_json::{Value, json};

/// A running regtest node; stopped (and its data removed with the temp dir) on drop.
pub struct Bitcoind {
    child: Child,
    bin: PathBuf,
    pub rpc_port: u16,
    pub auth: String,
    pub datadir: PathBuf,
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Where the verified binary is.
pub fn binary() -> Option<PathBuf> {
    let p = std::env::var_os("LTR_BITCOIND")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|h| Path::new(&h).join("Downloads/lataris-plans/tools/bitcoind"))
        })?;
    p.exists().then_some(p)
}

impl Bitcoind {
    /// Start a node in `datadir` (txindex, block filters, a fallback fee for regtest).
    pub fn start(bin: &Path, datadir: &Path) -> Self {
        std::fs::create_dir_all(datadir).unwrap();
        let rpc_port = free_port();
        let node = Self {
            child: spawn(bin, datadir, rpc_port, &[]),
            bin: bin.to_path_buf(),
            rpc_port,
            auth: "swap:swap".into(),
            datadir: datadir.to_path_buf(),
        };
        node.wait_for_start();
        node
    }

    /// Stop the node and start it again with `extra` arguments. Its wallets are not loaded then.
    pub fn restart(&mut self, extra: &[&str]) {
        self.stop();
        self.child = spawn(&self.bin, &self.datadir, self.rpc_port, extra);
        self.wait_for_start();
    }

    fn wait_for_start(&self) {
        let start = Instant::now();
        while self.try_call("getblockchaininfo", json!([])).is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "bitcoind did not start"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn stop(&mut self) {
        let _ = self.try_call("stop", json!([]));
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// The RPC URL (optionally of a wallet).
    pub fn url(&self, wallet: Option<&str>) -> String {
        match wallet {
            Some(w) => format!("http://127.0.0.1:{}/wallet/{w}", self.rpc_port),
            None => format!("http://127.0.0.1:{}", self.rpc_port),
        }
    }

    /// A source over its RPC.
    pub fn source(&self, wallet: Option<&str>) -> Arc<BitcoindRpc> {
        Arc::new(BitcoindRpc::new(
            &self.url(wallet),
            &self.auth,
            BtcNetwork::Regtest,
            UreqHttp::new(true),
        ))
    }

    fn try_call(&self, method: &str, params: Value) -> ltr_swap::Result<Value> {
        self.source(None).call(method, params)
    }

    /// Call `method` on the node.
    pub fn call(&self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    }

    /// Call `method` on `wallet`.
    pub fn wallet_call(&self, wallet: &str, method: &str, params: Value) -> Value {
        self.source(Some(wallet))
            .call(method, params)
            .unwrap_or_else(|e| panic!("{wallet} {method}: {e}"))
    }

    /// Mine `n` blocks to `address`, then wait until the block-filter index has them
    /// (`scanblocks` reads it).
    pub fn mine_to(&self, n: u32, address: &str) {
        self.call("generatetoaddress", json!([n, address]));
        self.wait_for_index();
    }

    /// Wait until the block-filter index has reached the tip.
    pub fn wait_for_index(&self) {
        let start = Instant::now();
        loop {
            let tip = self.call("getblockcount", json!([])).as_u64().unwrap();
            let info = self.call("getindexinfo", json!([]));
            let idx = &info["basic block filter index"];
            if idx["synced"].as_bool() == Some(true)
                && idx["best_block_height"].as_u64() == Some(tip)
            {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "the block-filter index did not catch up: {info}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Set the node's clock.
    pub fn set_time(&self, t: u64) {
        self.call("setmocktime", json!([t]));
    }
}

impl Drop for Bitcoind {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn(bin: &Path, datadir: &Path, rpc_port: u16, extra: &[&str]) -> Child {
    let p2p_port = free_port();
    Command::new(bin)
        .args([
            "-regtest",
            "-server",
            "-listen=0",
            "-txindex=1",
            "-blockfilterindex=1",
            "-fallbackfee=0.0002",
            "-printtoconsole=0",
            "-rpcuser=swap",
            "-rpcpassword=swap",
            &format!("-datadir={}", datadir.display()),
            &format!("-rpcport={rpc_port}"),
            &format!("-port={p2p_port}"),
        ])
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start bitcoind")
}
