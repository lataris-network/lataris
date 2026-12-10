//! The miner against a real node and RPC server (regtest, in-process): through the library and
//! through the `ltr-miner` binary.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use ltr_consensus::testkit::TestKey;
use ltr_miner::miner::{self, MinerConfig};
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, Network};
use ltr_rpc::Auth;
use ltr_rpc::client::Client;
use tokio::sync::Notify;

struct Server {
    url: String,
    node: Arc<Node>,
    _dir: tempfile::TempDir,
}

async fn start() -> Server {
    let dir = tempfile::tempdir().expect("tmp");
    let node = Arc::new(Node::open(NodeConfig::new(dir.path(), Network::Regtest)).expect("node"));
    // The miner connects as `u`, a user with the `mining` role, as a deployment sets it up
    // (`--rpcauth`, docs/RPC.md): everything it calls must be allowed to that role.
    let auth = Arc::new(
        Auth::user_password("admin", "admin-only")
            .with_users(vec![
                ltr_rpc::auth::RpcAuthEntry::new("u", ltr_rpc::Role::Mining, "p").expect("user"),
            ])
            .expect("users"),
    );
    let app = ltr_rpc::router(Arc::clone(&node), None, auth, Arc::new(Notify::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}/", listener.local_addr().expect("addr"));
    tokio::spawn(async move { axum::serve(listener, app).await });
    Server {
        url,
        node,
        _dir: dir,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mines_blocks_that_the_node_accepts() {
    let s = start().await;
    let key = TestKey::new(7);
    let client = Arc::new(Client::with_user(&s.url, "u", "p", Duration::from_secs(90)));
    let config = MinerConfig {
        threads: 3,
        payee: key.lock(),
        tag: b"/test/".to_vec(),
        max_blocks: 12,
        stats_every: Duration::from_secs(1),
        // Roll often, so this run exercises rolling as well as easy solves.
        roll_after: 1,
    };
    let summary = tokio::task::spawn_blocking(move || {
        miner::run(&client, &config, &Arc::new(AtomicBool::new(false)))
    })
    .await
    .unwrap();
    assert_eq!(summary.accepted, 12, "{summary:?}");
    assert!(summary.hashes >= 12);
    assert!(summary.rolls > 0, "{summary:?}");
    // A worker can find a block for a template that a sibling has just made stale: those
    // come back as "inconclusive" or "duplicate" and count as rejected, never as invalid.
    assert!(
        summary.rejected <= summary.found - summary.accepted,
        "{summary:?}"
    );

    let st = s.node.state();
    let chain = &st.chain;
    assert_eq!(chain.height(), 12);
    let mut heights = summary.heights.clone();
    heights.sort_unstable();
    assert_eq!(heights, (1..=12).collect::<Vec<u32>>());
    for h in 1..=12 {
        let hash = chain.block_hash(h).unwrap();
        let block = chain.read_block(&hash).unwrap().unwrap();
        let cb = &block.txs[0];
        assert_eq!(cb.outputs[0].lock, key.lock(), "height {h}");
        assert!(cb.inputs[0].witness.0[0].starts_with(b"/test/"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_command_line_miner_mines_and_reports() {
    let s = start().await;
    let addr = Address::from_lock(&TestKey::new(8).lock(), Network::Regtest)
        .unwrap()
        .to_string();
    let url = s.url.clone();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_ltr-miner"))
            .args(["--network", "regtest", "--address", &addr, "--blocks", "5"])
            .args(["--threads", "2", "--node-url", &url])
            .args(["--node-rpcuser", "u", "--node-rpcpassword", "p"])
            .output()
            .expect("run ltr-miner")
    })
    .await
    .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("accepted 5"), "{stdout}");
    assert!(stderr.contains("block accepted"), "{stderr}");
    assert_eq!(s.node.state().chain.height(), 5);

    // A wrong-network address is refused before any mining.
    let out = Command::new(env!("CARGO_BIN_EXE_ltr-miner"))
        .args([
            "--network",
            "devnet",
            "--address",
            "rlt1qqqq",
            "--node-url",
            &s.url,
        ])
        .output()
        .expect("run ltr-miner");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid --address"));
}

/// A scripted pool for the command line's `--pool` mode: one job, every share accepted.
async fn scripted_pool(
    refuse_authorize: bool,
) -> (
    std::net::SocketAddr,
    tokio::task::JoinHandle<Vec<serde_json::Value>>,
) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (rd, mut wr) = stream.into_split();
        let mut lines = BufReader::new(rd).lines();
        let mut submits = Vec::new();
        while let Ok(Some(line)) = lines.next_line().await {
            let v: serde_json::Value = serde_json::from_str(&line).unwrap();
            let id = v["id"].clone();
            let mut out = Vec::new();
            match v["method"].as_str().unwrap() {
                "subscribe" => out.push(serde_json::json!({"id": id, "result": {
                    "protocol": "lataris-pool/1", "extranonce1": "01020304", "extranonce2_size": 4,
                }, "error": null})),
                "authorize" if refuse_authorize => out
                    .push(serde_json::json!({"id": id, "result": null,
                    "error": {"code": 29, "message": "not a regtest address"}})),
                "authorize" => {
                    out.push(serde_json::json!({"id": id, "result": true, "error": null}));
                    out.push(serde_json::json!({"id": null, "method": "set_target",
                        "params": {"target": "ff".repeat(32), "work": "1"}}));
                    out.push(
                        serde_json::json!({"id": null, "method": "notify", "params": {
                            "job_id": "a", "height": 1, "version": 1, "prev": "11".repeat(32),
                            "coinbase1": "00", "coinbase2": "", "merkle_root": "22".repeat(32),
                            "witness_branch": [], "bits": "1d00ffff", "target": "00".repeat(32),
                            "share_target": "ff".repeat(32), "min_time": 5, "time": 10,
                            "max_time_ahead": 600, "clean": true,
                        }}),
                    );
                }
                "submit" => {
                    submits.push(v["params"].clone());
                    out.push(serde_json::json!({"id": id, "result": {"accepted": true, "block": null}, "error": null}));
                }
                _ => {}
            }
            for o in out {
                if wr.write_all(format!("{o}\n").as_bytes()).await.is_err() {
                    return submits;
                }
            }
        }
        submits
    });
    (addr, task)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_command_line_miner_mines_for_a_pool() {
    let (addr, pool) = scripted_pool(false).await;
    let user = Address::from_lock(&TestKey::new(8).lock(), Network::Regtest)
        .unwrap()
        .to_string();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_ltr-miner"))
            .args([
                "--network",
                "regtest",
                "--pool",
                &addr.to_string(),
                "--user",
                &user,
            ])
            .args(["--worker", "w1", "--shares", "5", "--threads", "1"])
            .output()
            .expect("run ltr-miner")
    })
    .await
    .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    // Every hash is a share here, so more than 5 may be answered before the miner stops.
    let accepted: u64 = stdout
        .split("accepted ")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(accepted >= 5, "{stdout}");
    let submits = pool.await.unwrap();
    assert!(submits.len() >= 5);
    for s in &submits {
        assert_eq!(s["job_id"], "a");
        assert_eq!(s["extranonce2"].as_str().unwrap().len(), 8);
        assert!(s["time"].as_u64().unwrap() >= 10);
        assert!(s["nonce"].is_u64());
    }

    // A refused address ends the run instead of reconnecting for ever.
    let (addr, _pool) = scripted_pool(true).await;
    let user = Address::from_lock(&TestKey::new(8).lock(), Network::Regtest)
        .unwrap()
        .to_string();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_ltr-miner"))
            .args([
                "--network",
                "regtest",
                "--pool",
                &addr.to_string(),
                "--user",
                &user,
            ])
            .output()
            .expect("run ltr-miner")
    })
    .await
    .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("refused authorization"));

    // --user is checked against --network before connecting.
    let out = Command::new(env!("CARGO_BIN_EXE_ltr-miner"))
        .args([
            "--network",
            "devnet",
            "--pool",
            "127.0.0.1:1",
            "--user",
            "rlt1qqqq",
        ])
        .output()
        .expect("run ltr-miner");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid --user"));
}

/// Solo mining on a GPU: needs a Vulkan device, so it runs only when asked for
/// (`cargo test -p ltr-miner --features gpu -- --ignored`).
#[cfg(feature = "gpu")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Vulkan GPU"]
async fn a_gpu_mines_blocks_that_the_node_accepts() {
    let Some(device) = ltr_miner::gpu::devices().into_iter().find(|d| d.hardware) else {
        panic!("no hardware Vulkan device");
    };
    let s = start().await;
    let key = TestKey::new(9);
    let gpu = ltr_miner::gpu::Gpu::open(device.index, 1 << 20).unwrap();
    let client = Arc::new(Client::with_user(&s.url, "u", "p", Duration::from_secs(90)));
    let config = MinerConfig {
        threads: 0,
        payee: key.lock(),
        tag: b"/gpu/".to_vec(),
        max_blocks: 5,
        stats_every: Duration::from_secs(1),
        roll_after: miner::ROLL_AFTER,
    };
    let summary = tokio::task::spawn_blocking(move || {
        miner::run_with(
            &client,
            &config,
            vec![Box::new(gpu)],
            &Arc::new(AtomicBool::new(false)),
        )
    })
    .await
    .unwrap();
    assert_eq!(summary.accepted, 5, "{summary:?} on {}", device.name);
    assert_eq!(s.node.state().chain.height(), 5);
}
