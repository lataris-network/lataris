//! Shared pieces of the functional tests: the node binary, a reference wallet synced over RPC, a
//! light wallet, and a peer in the middle that lies about filter headers.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    dead_code,
    unreachable_pub
)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use ltr_functional_tests::Daemon;
use ltr_light::Light;
use ltr_light::engine::LightConfig;
use ltr_light::source::LightSource;
use ltr_p2p::transport::V2_TAG;
use ltr_p2p::wire::{HEADER_LEN, Message, frame, parse_header};
use ltr_primitives::{Address, Amount, Block, BlockHash, COIN, Network, Transaction, Txid, decode};
use ltr_wallet::file::KdfParams;
use ltr_wallet::{ChainSource, KeyChain, Mnemonic, Wallet, WalletOptions};
use serde_json::json;

pub const NET: Network = Network::Regtest;
pub const PW: &str = "test password";

/// Run a test body with a temporary directory and a hard deadline of `secs`. On timeout the
/// `latarisd` processes started under that directory (found by their command lines, killed by PID)
/// are stopped and the test fails, so a hang never holds the shared build lock.
pub fn deadline(secs: u64, body: impl FnOnce(&Path) + Send + 'static) {
    // The nodes are real `latarisd`s, whose blocks carry RandomX-LTR proof of work: the light client
    // in this process checks it with the same engine (not the testkit's stand-in).
    ltr_randomx::RandomxEngine::install(2).expect("the RandomX engine first");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_owned();
    let (tx, rx) = mpsc::channel();
    let p = path.clone();
    let handle = std::thread::spawn(move || {
        body(&p);
        let _ = tx.send(());
    });
    match rx.recv_timeout(Duration::from_secs(secs)) {
        Ok(()) => {
            let _ = handle.join();
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => match handle.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(()) => panic!("the test body ended without finishing"),
        },
        Err(mpsc::RecvTimeoutError::Timeout) => {
            kill_nodes_under(&path);
            panic!("the test timed out after {secs} s");
        }
    }
}

/// Kill (by PID) every `latarisd` whose command line names a path under `dir`.
fn kill_nodes_under(dir: &Path) {
    let needle = dir.display().to_string();
    let Ok(procs) = std::fs::read_dir("/proc") else {
        return;
    };
    for e in procs.flatten() {
        let name = e.file_name();
        let Some(pid) = name
            .to_str()
            .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
        else {
            continue;
        };
        let Ok(cmd) = std::fs::read(e.path().join("cmdline")) else {
            continue;
        };
        let cmd = String::from_utf8_lossy(&cmd).replace('\0', " ");
        if cmd.contains("latarisd") && cmd.contains(&needle) {
            let _ = std::process::Command::new("kill")
                .args(["-9", pid])
                .status();
        }
    }
}

/// The `latarisd` binary: `$LATARISD`, or the one Cargo built beside this test.
pub fn latarisd() -> PathBuf {
    if let Some(p) = std::env::var_os("LATARISD") {
        return PathBuf::from(p);
    }
    // The profile directory (target/debug) is an ancestor of this test's executable, wherever
    // the build directory puts it.
    let name = format!("latarisd{}", std::env::consts::EXE_SUFFIX);
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .map(|d| d.join(&name))
        .find(|b| b.is_file())
        .unwrap_or_else(|| {
            panic!(
                "no {name} above {}: build it first (cargo build -p latarisd) or set LATARISD",
                exe.display()
            )
        })
}

/// A regtest node; with the filter index unless `filters` is false.
pub fn node(dir: &Path, name: &str, filters: bool) -> Daemon {
    let args: &[&str] = if filters {
        &["--blockfilterindex"]
    } else {
        &[]
    };
    Daemon::start(&latarisd(), &dir.join(name), args)
}

/// Wait until the node's filter index has caught up with its tip.
pub fn wait_index(n: &Daemon) {
    ltr_functional_tests::wait_until("the filter index", 60, || {
        let tip = n.call("getblockcount", json!([]));
        let info = n.call("getindexinfo", json!([]));
        let i = &info["basic block filter index"];
        i["synced"] == json!(true) && i["best_block_height"] == tip
    });
}

pub fn address(lock: &ltr_primitives::OutputLock) -> String {
    Address::from_lock(lock, NET).unwrap().to_string()
}

pub fn mine_to(n: &Daemon, count: u32, lock: &ltr_primitives::OutputLock) -> Vec<String> {
    n.call("generatetoaddress", json!([count, address(lock)]))
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

pub fn height(n: &Daemon) -> u32 {
    u32::try_from(n.call("getblockcount", json!([])).as_u64().unwrap()).unwrap()
}

pub fn opts() -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead: 20,
        allow_weak_kdf: false,
        encrypt_db: false,
    }
}

pub fn mnemonic() -> Mnemonic {
    Mnemonic::from_entropy(&[41; 32])
}

/// A wallet that follows a node over RPC: the full-node view the light wallet is compared with.
pub fn reference(dir: &Path) -> Mutex<Wallet> {
    Mutex::new(Wallet::create(&dir.join("reference"), NET, PW, &mnemonic(), "", 0, opts()).unwrap())
}

/// The light wallet: the same words, restored.
pub fn restored(dir: &Path) -> Arc<Mutex<Wallet>> {
    Arc::new(Mutex::new(
        Wallet::create_restored(
            &dir.join("light-wallet"),
            NET,
            PW,
            &mnemonic(),
            "",
            0,
            opts(),
        )
        .unwrap(),
    ))
}

/// The receive address of the reference wallet at `index`.
pub fn receive(w: &Mutex<Wallet>, index: u32) -> ltr_primitives::OutputLock {
    w.lock()
        .unwrap()
        .addresses(KeyChain::Receive, index, 1)
        .unwrap()[0]
        .1
        .lock()
}

/// [`ChainSource`] over a node's RPC.
pub struct Rpc<'a>(pub &'a Daemon);

fn from_hex<T: ltr_primitives::Decode>(v: &serde_json::Value) -> T {
    decode(&hex::decode(v.as_str().unwrap()).unwrap()).unwrap()
}

impl ChainSource for Rpc<'_> {
    fn tip_height(&self) -> Result<u32, String> {
        Ok(height(self.0))
    }
    fn block_hash(&self, h: u32) -> Result<Option<BlockHash>, String> {
        if h > height(self.0) {
            return Ok(None);
        }
        Ok(Some(
            self.0
                .call("getblockhash", json!([h]))
                .as_str()
                .unwrap()
                .parse()
                .unwrap(),
        ))
    }
    fn block(&self, hash: &BlockHash) -> Result<Block, String> {
        Ok(from_hex(
            &self.0.call("getblock", json!([hash.to_string(), 0])),
        ))
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        Ok(self
            .0
            .call("getrawmempool", json!([]))
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t.as_str().unwrap().parse().unwrap())
            .collect())
    }
    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        Ok(self
            .0
            .rpc("getrawtransaction", json!([txid.to_string()]))
            .ok()
            .map(|v| from_hex(&v)))
    }
}

/// A payment of `coins` from the reference wallet to `to`, signed, not sent.
pub fn payment(w: &Mutex<Wallet>, to: &ltr_primitives::OutputLock, coins: u64) -> Transaction {
    let mut g = w.lock().unwrap();
    let to = Address::from_lock(to, NET).unwrap();
    let mut p = g
        .create_pslt(&[(to, Amount::from_units(coins * COIN))], 1)
        .unwrap();
    g.sign_pslt(&mut p).unwrap();
    let tx = p.finalize().unwrap();
    g.record_sent(&tx).unwrap();
    tx
}

pub fn send_rpc(n: &Daemon, tx: &Transaction) {
    use ltr_primitives::Encode;
    n.call("sendrawtransaction", json!([hex::encode(tx.encode())]));
}

/// A light client connected to `peers` only, keeping its files in `dir`.
pub fn light(dir: &Path, peers: &[SocketAddr]) -> Arc<Light> {
    let mut cfg = LightConfig::new(NET, dir);
    cfg.connect = peers.to_vec();
    cfg.dns_seeds.clear();
    cfg.fixed_seeds.clear();
    cfg.request_timeout = Duration::from_secs(10);
    cfg.confirm_probe = Duration::from_secs(3);
    Arc::new(Light::start(cfg).unwrap())
}

/// The wallet's locks, as the light wallet watches them.
pub fn source(light: &Arc<Light>, w: &Arc<Mutex<Wallet>>) -> LightSource {
    let w = Arc::clone(w);
    LightSource::new(
        Arc::clone(light),
        Arc::new(move || w.try_lock().ok().map(|g| g.watched_locks())),
    )
}

/// Sync the light wallet until it reaches `tip`.
pub fn sync_light(w: &Arc<Mutex<Wallet>>, src: &LightSource, tip: u32) {
    let end = std::time::Instant::now() + Duration::from_secs(120);
    loop {
        let r = ltr_wallet::sync(w, src);
        let at = w.lock().unwrap().synced_height();
        if r.is_ok() && at == Some(tip) {
            return;
        }
        assert!(
            std::time::Instant::now() < end,
            "the light wallet did not reach {tip}: at {at:?}, last {r:?}, status {:?}",
            src.light().status()
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A peer in front of `node` that speaks v1 only and falsifies every filter hash it relays in a
/// `cfheaders` answer (everything else passes through unchanged).
pub struct Liar {
    pub addr: SocketAddr,
}

impl Liar {
    pub fn start(node: SocketAddr) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for client in l.incoming() {
                let Ok(client) = client else { return };
                std::thread::spawn(move || {
                    let _ = relay(client, node);
                });
            }
        });
        Self { addr }
    }
}

fn relay(mut client: TcpStream, node: SocketAddr) -> std::io::Result<()> {
    let mut first = [0u8; 16];
    client.read_exact(&mut first)?;
    if first[4..] == V2_TAG {
        // A v1-only peer closes on the v2 hello ([P2P-14]).
        return Ok(());
    }
    let mut up = TcpStream::connect(node)?;
    up.write_all(&first)?;
    let mut c2 = client.try_clone()?;
    let mut u2 = up.try_clone()?;
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut c2, &mut u2);
        let _ = u2.shutdown(std::net::Shutdown::Both);
    });
    let magic = NET.magic();
    loop {
        let mut head = [0u8; HEADER_LEN];
        up.read_exact(&mut head)?;
        let h = parse_header(&head, magic).map_err(std::io::Error::other)?;
        let mut payload = vec![0u8; h.len];
        up.read_exact(&mut payload)?;
        let out = match Message::decode(&h.command, &payload) {
            Ok(Some(Message::CFHeaders {
                filter_type,
                stop,
                previous,
                hashes,
            })) => {
                let hashes = hashes
                    .iter()
                    .map(|hash| {
                        let mut b = hash.to_bytes();
                        b[0] ^= 0xFF;
                        ltr_crypto::Hash256::from_bytes(b)
                    })
                    .collect();
                frame(
                    magic,
                    &Message::CFHeaders {
                        filter_type,
                        stop,
                        previous,
                        hashes,
                    },
                )
            }
            _ => [&head[..], &payload[..]].concat(),
        };
        if client.write_all(&out).is_err() {
            let _ = up.shutdown(std::net::Shutdown::Both);
            return Ok(());
        }
    }
}
