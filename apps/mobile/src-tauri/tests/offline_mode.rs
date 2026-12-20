//! The offline signer mode opens nothing to the network (docs/ANDROID.md, "Offline signer"): in a process of its
//! own (this test binary, one test), the app starts in that mode with its own starter ([`starter`]), and after a
//! wallet's creation, an export of its keys, an unlock, the review of a payment, its signature and a lock, the
//! process holds no socket and no proof-of-work engine is installed.
//!
//! The socket count is a snapshot, taken after each of those steps: a socket opened and closed between two counts
//! would not be seen. What makes the mode safe is its structure (the offline node holds no client and the light
//! client is never built, `node::start_offline_with`); this test checks that nothing in those steps leaves a socket
//! behind.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    missing_docs,
    unreachable_pub
)]

use std::collections::HashMap;
use std::path::Path;

use lataris_mobile_lib::bridge::ApiRequest;
use lataris_mobile_lib::mode::{self, Mode};
use lataris_mobile_lib::node::{self, SIGNER_KEYS, Target};
use lataris_mobile_lib::signer::ExportRequest;
use lataris_mobile_lib::{App, starter};
use ltr_primitives::{Address, Amount, Network, OutPoint, Transaction, TxIn, TxOut, Txid, Witness};
use ltr_wallet::file::KdfParams;
use ltr_wallet::{KeyChain, KeyPath, OutputRole, Pslt, WalletOptions};
use serde_json::{Value, json};

/// The sockets this process holds: its open files that are sockets (`/proc/self/fd`, Linux).
fn sockets() -> Vec<String> {
    std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(|e| std::fs::read_link(e.ok()?.path()).ok())
        .map(|l| l.to_string_lossy().into_owned())
        .filter(|l| l.starts_with("socket:"))
        .collect()
}

/// The names of this process's threads.
fn threads() -> Vec<String> {
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(|e| std::fs::read_to_string(e.ok()?.path().join("comm")).ok())
        .map(|n| n.trim().to_owned())
        .collect()
}

fn rpc(app: &App, rt: &tokio::runtime::Runtime, method: &str, params: Value) -> Value {
    let request = ApiRequest {
        method: "POST".into(),
        path: "/api/rpc".into(),
        headers: HashMap::from([("content-type".into(), "application/json".into())]),
        body: Some(
            json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string(),
        ),
    };
    let r = rt.block_on(app.api(request)).unwrap();
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert!(v["error"].is_null(), "{method}: {v}");
    v["result"].clone()
}

#[test]
fn the_offline_signer_opens_no_socket_and_installs_no_proof_of_work_engine() {
    // The check sees a socket when there is one.
    let before = sockets();
    let probe = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    assert_eq!(sockets().len(), before.len() + 1, "the check sees sockets");
    drop(probe);
    assert_eq!(sockets(), before);
    assert!(before.is_empty(), "the test starts with none: {before:?}");

    let dir = tempfile::tempdir().unwrap();
    // The test's own runtime, for the page's calls (its signal driver holds a pair of local sockets): what it
    // holds is the baseline, and the app adds nothing to it.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let baseline = sockets();

    // The app's own start, on main, as an install whose mode file says signer.
    mode::save(dir.path(), Mode::Signer).unwrap();
    let app = App::new(
        dir.path().join("app"),
        &Target::on(Network::Main),
        mode::load(dir.path()),
        starter(),
    );
    assert_eq!(app.mode(), Mode::Signer);
    assert!(app.light().is_none(), "no light client");
    assert_eq!(app.service().unwrap().node().url(), "offline");
    assert_eq!(
        ltr_consensus::pow::installed_name(),
        "none",
        "no proof-of-work engine"
    );
    assert_eq!(sockets(), baseline);
    app.stop();
    drop(app);

    // A wallet on the signer's key pool (a quick key derivation here; the app's is the default), through what the
    // phone does with it.
    let app = App::new(
        dir.path().join("signer"),
        &Target::on(Network::Regtest),
        Mode::Signer,
        Box::new(|files: &Path, target: &Target, _| {
            node::start_offline_with(
                files,
                target.network,
                WalletOptions {
                    kdf: KdfParams::INSECURE_TEST,
                    lookahead: SIGNER_KEYS,
                    ..WalletOptions::default()
                },
            )
        }),
    );
    let password = "an offline wallet password";
    rpc(&app, &rt, "createwallet", json!([password]));
    rpc(&app, &rt, "lock", json!([]));
    // The last keys it recognises, with the wallet locked: they are in its pool, derived in this process.
    let x = app
        .export(ExportRequest {
            start: SIGNER_KEYS - 150,
            count: 150,
            frame_bytes: 1_000,
        })
        .unwrap();
    assert_eq!(x["receive"]["to"], SIGNER_KEYS - 1);
    assert_eq!(sockets(), baseline, "none after the export");
    rpc(&app, &rt, "unlock", json!([password, 60]));
    let info = rpc(&app, &rt, "getwalletinfo", json!([]));
    assert_eq!(info["kind"], "hd");
    assert_eq!(sockets(), baseline, "none after the unlock");

    // A payment as a computer would build it: a coin of receive key 0, 0.4 LTR to someone else, the rest less the
    // fee to change key 5. The phone reviews it and signs it.
    let (spent_lock, change_lock) = {
        let wallet = app.service().unwrap().wallet().unwrap();
        let mut w = wallet.lock().unwrap();
        let receive = w.addresses(KeyChain::Receive, 0, 1).unwrap()[0].1.lock();
        let change = w.addresses(KeyChain::Change, 5, 1).unwrap()[0].1.lock();
        (receive, change)
    };
    let elsewhere = ltr_wallet::Wallet::create(
        &dir.path().join("elsewhere"),
        Network::Regtest,
        "a password elsewhere",
        &ltr_wallet::Mnemonic::from_entropy(&[4; 32]),
        "",
        0,
        WalletOptions {
            kdf: KdfParams::INSECURE_TEST,
            lookahead: 20,
            ..WalletOptions::default()
        },
    )
    .unwrap()
    .addresses(KeyChain::Receive, 0, 1)
    .unwrap()[0]
        .1;
    let tx = Transaction {
        version: 2,
        inputs: vec![TxIn {
            prevout: OutPoint::new(Txid::ZERO, 0),
            sequence: 0xffff_fffd,
            witness: Witness(Vec::new()),
        }],
        outputs: vec![
            TxOut {
                value: Amount::from_units(40_000_000),
                lock: elsewhere.lock(),
            },
            TxOut {
                value: Amount::from_units(59_990_000),
                lock: change_lock,
            },
        ],
        lock_time: 0,
    };
    let pslt = Pslt::new(
        ltr_wallet::genesis_hash(Network::Regtest),
        tx,
        vec![TxOut {
            value: Amount::from_units(100_000_000),
            lock: spent_lock,
        }],
        vec![Some(KeyPath::new(Network::Regtest, KeyChain::Receive, 0))],
        vec![OutputRole::Payment, OutputRole::Change],
    )
    .unwrap()
    .to_base64();
    let review = rpc(&app, &rt, "decodepslt", json!({ "pslt": pslt }));
    assert_eq!(review["refusal"], Value::Null, "{review}");
    assert_eq!(review["outputs"][1]["mine"], "change", "{review}");
    assert_eq!(
        review["outputs"][0]["address"],
        json!(Address::to_string(&elsewhere))
    );
    assert_eq!(sockets(), baseline, "none after the review");
    let signed = rpc(&app, &rt, "signpslt", json!({ "pslt": pslt }));
    assert_eq!(signed["complete"], true, "{signed}");
    assert_eq!(sockets(), baseline, "none after the signature");
    rpc(&app, &rt, "lock", json!([]));
    assert_eq!(sockets(), baseline, "none through a wallet's use");
    assert_eq!(ltr_consensus::pow::installed_name(), "none");
    let names = threads();
    assert!(
        !names
            .iter()
            .any(|n| n.contains("light") || n.contains("sync") || n.contains("pow")),
        "{names:?}"
    );
    app.stop();
}
