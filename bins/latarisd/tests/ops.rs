//! Node operations on real `latarisd` processes: `gethealth` ([OPS-1]), the `--tor-only` and
//! `--i2p-only` presets ([OPS-2]), `--profile small` ([OPS-3]) and `--mocktime-offset` ([OPS-4]).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use ltr_consensus::testkit::TestKey;
use ltr_functional_tests::{Daemon, free_port, wait_until};
use ltr_primitives::{Address, Network};
use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_latarisd");

fn start(dir: &Path, name: &str, args: &[&str]) -> Daemon {
    Daemon::start(Path::new(BIN), &dir.join(name), args)
}

fn mine(n: &Daemon, count: u32) {
    let addr = Address::from_lock(&TestKey::new(1).lock(), Network::Regtest)
        .unwrap()
        .to_string();
    n.call("generatetoaddress", json!([count, addr]));
}

fn codes(health: &Value) -> Vec<String> {
    health["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["code"].as_str().unwrap().to_owned())
        .collect()
}

fn unix_now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

/// `latarisd` with `args` must refuse to start, saying `needle`. A node that starts instead is
/// stopped after a while and the test fails (rather than waiting for it forever).
fn refused(dir: &Path, args: &[&str], needle: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let log = dir.join("refused.stderr");
    let mut child = Command::new(BIN)
        .arg("--datadir")
        .arg(dir)
        .args(["--rpcport", &free_port().to_string()])
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("{args:?} started and was still running after 30 s");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let err = std::fs::read_to_string(&log).unwrap();
    assert!(!status.success(), "{args:?} started");
    assert!(err.contains(needle), "{args:?}: {err}");
}

#[test]
fn gethealth_reports_chain_peers_disk_and_warnings() {
    // covers: [OPS-1]
    let dir = tempfile::tempdir().unwrap();
    let metrics = free_port();
    let node = start(dir.path(), "a", &["--metricsport", &metrics.to_string()]);
    let h = node.call("gethealth", json!([]));
    assert_eq!(h["status"], "warning", "{h}");
    assert_eq!(codes(&h), ["no_peers", "stale_tip"], "{h}");
    assert_eq!(h["chain"]["chain"], "regtest");
    assert_eq!(h["chain"]["initialblockdownload"], true);
    assert_eq!(
        node.call("getblockchaininfo", json!([]))["initialblockdownload"],
        true
    );
    assert_eq!(h["peers"]["connections"], 0);
    assert_eq!(h["peers"]["networks"]["ipv4"], 0);
    assert!(h["disk"]["free_bytes"].as_u64().unwrap() > 0, "{h}");
    assert!(h["disk"]["datadir_bytes"].as_u64().unwrap() > 0, "{h}");
    assert_eq!(h["mempool"]["maxmempool"], 100_000_000);
    assert_eq!(h["clock"]["offset_secs"], Value::Null);
    assert_eq!(h["fatal_error"], Value::Null);

    // A fresh block ends IBD and the stale tip; the missing peers remain.
    mine(&node, 1);
    let h = node.call("gethealth", json!([]));
    assert_eq!(h["chain"]["initialblockdownload"], false);
    assert_eq!(h["chain"]["blocks"], 1);
    assert_eq!(h["chain"]["verificationprogress"], "1.0000");
    assert_eq!(codes(&h), ["no_peers"], "{h}");
    assert_eq!(
        node.call("getblockchaininfo", json!([]))["initialblockdownload"],
        false
    );

    // The Prometheus page carries the same warnings, one gauge per code.
    let body = ureq::get(&format!("http://127.0.0.1:{metrics}/metrics"))
        .call()
        .unwrap()
        .body_mut()
        .read_to_string()
        .unwrap();
    for line in [
        "ltr_health_warning{code=\"no_peers\"} 1",
        "ltr_health_warning{code=\"stale_tip\"} 0",
        "ltr_health_warning{code=\"low_disk\"} 0",
        "ltr_chain_initial_block_download 0",
        "ltr_chain_verification_progress 1.0000",
    ] {
        assert!(body.lines().any(|l| l == line), "no `{line}` in\n{body}");
    }
    assert!(body.contains("\nltr_disk_free_bytes "), "{body}");

    // Networking switched off is named as such.
    node.call("setnetworkactive", json!([false]));
    assert_eq!(
        codes(&node.call("gethealth", json!([]))),
        ["network_inactive"]
    );
    node.call("setnetworkactive", json!([true]));

    // With a peer, nothing is left to report.
    let other = start(dir.path(), "b", &[]);
    node.connect(&other);
    wait_until("handshake", 30, || node.handshaken_peers() == 1);
    let h = node.call("gethealth", json!([]));
    assert_eq!(h["status"], "ok", "{h}");
    assert_eq!(h["peers"]["connections_out"], 1);
    assert_eq!(h["peers"]["networks"]["ipv4"], 1);
    let offset = h["clock"]["offset_secs"].as_i64().unwrap();
    assert!(offset.abs() <= 5, "same machine, same clock: {h}");
}

#[test]
fn a_shifted_clock_shows_in_the_peers_health_and_is_regtest_only() {
    // covers: [OPS-4] [OPS-1]
    let dir = tempfile::tempdir().unwrap();
    let ahead = start(dir.path(), "ahead", &["--mocktime-offset", "3600"]);
    let skew = ahead.call("gethealth", json!([]))["time"].as_i64().unwrap() - unix_now();
    assert!((3_590..=3_610).contains(&skew), "{skew}");

    let node = start(dir.path(), "a", &[]);
    mine(&node, 1);
    node.connect(&ahead);
    wait_until("handshake", 30, || node.handshaken_peers() == 1);
    let h = node.call("gethealth", json!([]));
    let offset = h["clock"]["offset_secs"].as_i64().unwrap();
    assert!((3_590..=3_610).contains(&offset), "{h}");
    assert_eq!(h["clock"]["peers"], 1);
    assert_eq!(codes(&h), ["clock_offset"], "{h}");
    let peer = &node.call("getpeerinfo", json!([]))[0];
    assert!(
        (3_590..=3_610).contains(&peer["timeoffset"].as_i64().unwrap()),
        "{peer}"
    );
    // The shifted node accepts the honest node's block: it is in its past.
    wait_until("block relayed", 30, || ahead.tip() == node.tip());

    for network in ["main", "devnet"] {
        refused(
            &dir.path().join(network),
            &["--network", network, "--mocktime-offset", "60"],
            "--mocktime-offset is for regtest only",
        );
    }
}

#[test]
fn tor_only_binds_no_clearnet_listener_and_refuses_clearnet_peers() {
    // covers: [OPS-2]
    let dir = tempfile::tempdir().unwrap();
    // Nothing listens on the proxy port: the node must not need Tor to start.
    let proxy = format!("127.0.0.1:{}", free_port());
    let node = start(dir.path(), "tor", &["--tor-only", "--proxy", &proxy]);
    let info = node.call("getnetworkinfo", json!([]));
    assert_eq!(info["localaddress"], Value::Null, "{info}");
    assert_eq!(info["onionaddress"], Value::Null, "{info}");
    assert_eq!(info["onlynet"], json!(["onion"]));
    assert_eq!(info["proxy"], json!(proxy));
    // Its --p2pport is not open.
    assert!(
        std::net::TcpStream::connect(node.p2p_addr()).is_err(),
        "something listens on {}",
        node.p2p_addr()
    );
    // A clearnet addnode is refused; an onion one is taken.
    let e = node.rpc("addnode", json!(["1.2.3.4", "add"])).unwrap_err();
    assert_eq!(e.code, -8, "{e:?}");
    assert!(e.message.contains("ipv4"), "{e:?}");
    let e = node
        .rpc("addnode", json!(["[2001:db8::1]:47533", "onetry"]))
        .unwrap_err();
    assert_eq!(e.code, -8, "{e:?}");
    let onion = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion";
    node.call("addnode", json!([onion, "add"]));
    drop(node);

    let other = dir.path().join("other");
    refused(
        &other,
        &["--network", "regtest", "--tor-only", "--addnode", "1.2.3.4"],
        "clearnet address, which --tor-only refuses",
    );
    refused(
        &other,
        &[
            "--network",
            "regtest",
            "--tor-only",
            "--listen",
            "--p2pbind",
            "0.0.0.0",
        ],
        "not a loopback address, which --tor-only refuses",
    );
    let i2p_name = format!("{}.b32.i2p", "a".repeat(52));
    refused(
        &other,
        &[
            "--network",
            "regtest",
            "--i2p-only",
            "--externalip",
            &i2p_name,
        ],
        "and no listener",
    );
    refused(
        &other,
        &["--network", "regtest", "--tor-only", "--onlynet", "ipv4"],
        "cannot be used with",
    );
    refused(
        &other,
        &[
            "--network",
            "regtest",
            "--i2p-only",
            "--connect",
            "10.0.0.1",
        ],
        "clearnet address, which --i2p-only refuses",
    );

    // --i2p-only: the same shape on I2P.
    let node = start(dir.path(), "i2p", &["--i2p-only", "--i2pproxy", &proxy]);
    let info = node.call("getnetworkinfo", json!([]));
    assert_eq!(info["localaddress"], Value::Null, "{info}");
    assert_eq!(info["onlynet"], json!(["i2p"]));
    assert!(std::net::TcpStream::connect(node.p2p_addr()).is_err());
    let e = node.rpc("addnode", json!(["1.2.3.4", "add"])).unwrap_err();
    assert_eq!(e.code, -8, "{e:?}");
    drop(node);

    // With --listen the P2P port opens on loopback, where the I2P server tunnel points, and the
    // advertised name is taken.
    let node = start(
        dir.path(),
        "i2p-in",
        &[
            "--i2p-only",
            "--i2pproxy",
            &proxy,
            "--listen",
            "--externalip",
            &i2p_name,
        ],
    );
    assert!(node.p2p_addr().ip().is_loopback());
    assert!(
        std::net::TcpStream::connect(node.p2p_addr()).is_ok(),
        "nothing listens on {}",
        node.p2p_addr()
    );
    let info = node.call("getnetworkinfo", json!([]));
    assert_eq!(info["onlynet"], json!(["i2p"]));
    assert_ne!(info["localaddress"], Value::Null, "{info}");
}

#[test]
fn profile_small_reaches_the_running_node() {
    // covers: [OPS-3]
    let dir = tempfile::tempdir().unwrap();
    let node = start(dir.path(), "pi", &["--profile", "small"]);
    assert_eq!(
        node.call("getmempoolinfo", json!([]))["maxmempool"],
        50_000_000
    );
    let info = node.call("getblockchaininfo", json!([]));
    assert_eq!(info["prune_target_size"], 4_096_u64 << 20, "{info}");
    drop(node);
    // What is given explicitly wins.
    let node = start(
        dir.path(),
        "pi2",
        &["--profile", "small", "--maxmempool", "80", "--prune", "0"],
    );
    assert_eq!(
        node.call("getmempoolinfo", json!([]))["maxmempool"],
        80_000_000
    );
    assert_eq!(node.call("getblockchaininfo", json!([]))["pruned"], false);
}
