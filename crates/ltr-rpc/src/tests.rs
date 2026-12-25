//! End-to-end RPC tests over real HTTP on a loopback port.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use ltr_consensus::testkit::{
    TestKey, TestSlhKey, private_network, private_network_waiting, sign_p2pqh, spend,
};
use ltr_node::NodeConfig;
use ltr_primitives::encode::Encode;
use ltr_primitives::{Address, Network, OutPoint, TxOut};

struct Server {
    url: String,
    auth: String,
    node: Arc<Node>,
    _dir: tempfile::TempDir,
}

async fn start() -> Server {
    let dir = tempfile::tempdir().expect("tmp");
    let config = NodeConfig::new(dir.path(), Network::Regtest);
    start_with(dir, config).await
}

async fn start_with(dir: tempfile::TempDir, config: NodeConfig) -> Server {
    start_with_auth(dir, config, Auth::user_password("u", "p")).await
}

async fn start_with_auth(dir: tempfile::TempDir, config: NodeConfig, auth: Auth) -> Server {
    start_limited(dir, config, auth, ServeLimits::default()).await
}

async fn start_limited(
    dir: tempfile::TempDir,
    config: NodeConfig,
    auth: Auth,
    limits: ServeLimits,
) -> Server {
    serve(dir, Node::open(config).expect("node"), auth, limits).await
}

/// A server on a private test network.
async fn start_private(params: &'static ltr_consensus::Params) -> Server {
    let dir = tempfile::tempdir().expect("tmp");
    let config = NodeConfig::new(dir.path(), params.network);
    let node = Node::open_private(config, params).expect("node");
    let auth = Auth::user_password("u", "p");
    serve(dir, node, auth, ServeLimits::default()).await
}

async fn serve(dir: tempfile::TempDir, node: Node, auth: Auth, limits: ServeLimits) -> Server {
    let node = Arc::new(node);
    let auth = Arc::new(auth);
    let app = router_with(
        Arc::clone(&node),
        None,
        auth,
        Arc::new(Notify::new()),
        limits,
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move { axum::serve(listener, app).await });
    Server {
        url,
        auth: Auth::header_for("u", "p"),
        node,
        _dir: dir,
    }
}

/// Blocking JSON-RPC call (run on a blocking thread so the server keeps running).
async fn call(s: &Server, method: &str, params: Value) -> Value {
    let (url, auth) = (s.url.clone(), s.auth.clone());
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    tokio::task::spawn_blocking(move || {
        ureq::post(&url)
            .header("Authorization", &auth)
            .send_json(&body)
            .expect("http")
            .body_mut()
            .read_json::<Value>()
            .expect("json")
    })
    .await
    .expect("join")
}

async fn ok(s: &Server, method: &str, params: Value) -> Value {
    let r = call(s, method, params).await;
    assert!(r["error"].is_null(), "{method} failed: {r}");
    r["result"].clone()
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)] // one scenario, step by step
async fn rpc_end_to_end() {
    let s = start().await;
    let key = TestKey::new(1);
    let addr = Address::from_lock(&key.lock(), Network::Regtest)
        .unwrap()
        .to_string();

    // Auth is required.
    let url = s.url.clone();
    let status = tokio::task::spawn_blocking(move || match ureq::post(&url).send_json(json!({})) {
        Err(ureq::Error::StatusCode(c)) => c,
        other => panic!("{other:?}"),
    })
    .await
    .unwrap();
    assert_eq!(status, 401);

    let hashes = ok(&s, "generatetoaddress", json!([101, addr])).await;
    assert_eq!(hashes.as_array().unwrap().len(), 101);
    assert_eq!(ok(&s, "getblockcount", json!([])).await, json!(101));
    let info = ok(&s, "getblockchaininfo", json!([])).await;
    assert_eq!(info["chain"], "regtest");
    assert_eq!(info["bestblockhash"], hashes[100]);

    // Find the height-1 coinbase through the API and spend it with a raw transaction.
    let h1 = ok(&s, "getblockhash", json!([1])).await;
    let block = ok(&s, "getblock", json!([h1, 2])).await;
    let cb = &block["tx"][0];
    assert_eq!(cb["vout"][0]["value"], "50.00000000");
    assert_eq!(cb["vout"][0]["lock"]["address"], json!(addr));
    let cb_txid: ltr_primitives::Txid = cb["txid"].as_str().unwrap().parse().unwrap();
    let utxo = ok(&s, "gettxout", json!([cb_txid.to_string(), 0])).await;
    assert_eq!(utxo["confirmations"], 101);
    assert_eq!(utxo["coinbase"], true);

    let prev = TxOut {
        value: ltr_primitives::Amount::from_units(50 * ltr_primitives::COIN),
        lock: key.lock(),
    };
    let mut tx = spend(
        &[OutPoint::new(cb_txid, 0)],
        vec![key.out(50 * ltr_primitives::COIN - 10_000)],
    );
    sign_p2pqh(&mut tx, 0, &key, &[prev], s.node.params().genesis_hash);
    let hex_tx = hex::encode(tx.encode());
    assert_eq!(
        ok(&s, "sendrawtransaction", json!([hex_tx])).await,
        json!(tx.txid().to_string())
    );
    // Sending again returns the txid instead of failing.
    assert_eq!(
        ok(&s, "sendrawtransaction", json!([hex_tx])).await,
        json!(tx.txid().to_string())
    );
    assert_eq!(
        ok(&s, "getrawmempool", json!([])).await,
        json!([tx.txid().to_string()])
    );
    let entry = ok(&s, "getmempoolentry", json!([tx.txid().to_string()])).await;
    assert_eq!(entry["fee_units"], 10_000);
    assert!(
        ok(&s, "gettxout", json!([cb_txid.to_string(), 0]))
            .await
            .is_null(),
        "spent in mempool"
    );

    // A double spend is rejected with a policy error code.
    let mut ds = spend(
        &[OutPoint::new(cb_txid, 0)],
        vec![key.out(50 * ltr_primitives::COIN - 10_001)],
    );
    let prev = TxOut {
        value: ltr_primitives::Amount::from_units(50 * ltr_primitives::COIN),
        lock: key.lock(),
    };
    sign_p2pqh(&mut ds, 0, &key, &[prev], s.node.params().genesis_hash);
    let r = call(&s, "sendrawtransaction", json!([hex::encode(ds.encode())])).await;
    assert_eq!(r["error"]["code"], error::VERIFY_REJECTED, "{r}");

    // The template includes it; mining confirms it.
    let t = ok(&s, "getblocktemplate", json!([])).await;
    assert_eq!(t["transactions"].as_array().unwrap().len(), 1);
    assert_eq!(t["coinbasevalue"], 50 * ltr_primitives::COIN + 10_000);
    ok(&s, "generatetoaddress", json!([1, addr])).await;
    let raw = ok(
        &s,
        "getrawtransaction",
        json!([
            tx.txid().to_string(),
            true,
            ok(&s, "getbestblockhash", json!([])).await
        ]),
    )
    .await;
    assert_eq!(raw["confirmations"], 1);
    assert_eq!(ok(&s, "getmempoolinfo", json!([])).await["size"], 0);

    // submitblock of a known block, errors, help, batch.
    let tip = ok(&s, "getbestblockhash", json!([])).await;
    let tip_hex = ok(&s, "getblock", json!([tip, 0])).await;
    assert_eq!(ok(&s, "submitblock", json!([tip_hex])).await, "duplicate");
    assert_eq!(
        call(&s, "nosuchmethod", json!([])).await["error"]["code"],
        error::METHOD_NOT_FOUND
    );
    assert_eq!(
        call(&s, "getblockhash", json!(["x"])).await["error"]["code"],
        error::INVALID_PARAMS
    );
    assert_eq!(
        call(&s, "getblockhash", json!([999])).await["error"]["code"],
        error::INVALID_PARAMETER
    );
    assert!(
        ok(&s, "validateaddress", json!([addr])).await["isvalid"]
            .as_bool()
            .unwrap()
    );
    assert!(
        !ok(&s, "validateaddress", json!(["lt1qqqq"])).await["isvalid"]
            .as_bool()
            .unwrap()
    );

    let (url, auth) = (s.url.clone(), s.auth.clone());
    let batch = tokio::task::spawn_blocking(move || {
        ureq::post(&url)
            .header("Authorization", &auth)
            .send_json(json!([{"id": 1, "method": "getblockcount"}, {"id": 2, "method": "uptime"}]))
            .unwrap()
            .body_mut()
            .read_json::<Value>()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(batch[0]["result"], 102);
    assert_eq!(batch[1]["id"], 2);

    // REST.
    let (url, auth) = (s.url.clone(), s.auth.clone());
    let chaininfo = tokio::task::spawn_blocking(move || {
        ureq::get(format!("{url}/rest/chaininfo"))
            .header("Authorization", &auth)
            .call()
            .unwrap()
            .body_mut()
            .read_json::<Value>()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(chaininfo["blocks"], 102);

    // Reorg via invalidateblock puts the transaction back in the mempool.
    ok(&s, "invalidateblock", json!([tip])).await;
    assert_eq!(ok(&s, "getblockcount", json!([])).await, 101);
    assert_eq!(
        ok(&s, "getrawmempool", json!([])).await,
        json!([tx.txid().to_string()])
    );
    ok(&s, "reconsiderblock", json!([tip])).await;
    assert_eq!(ok(&s, "getblockcount", json!([])).await, 102);
    assert_eq!(ok(&s, "getrawmempool", json!([])).await, json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn savings_locks_are_named_by_the_rules_of_the_next_block() {
    // covers: [LOCK-5] [LOCK-6] [LOCK-7]
    // Savings outputs active from height 5; two made at heights 1 and 2, when anyone may spend them.
    let s = start_private(private_network(Network::Regtest, Some(5))).await;
    let slh = TestSlhKey::new(1);
    let locks = [slh.lock(), slh.hybrid_lock(&TestKey::new(1))];
    for lock in &locks {
        s.node.generate(1, lock, 1_000_000).unwrap();
    }
    let any = TestKey::new(2).lock();
    s.node.generate(1, &any, 1_000_000).unwrap();
    for names in [["reserved"; 2], ["p2slh", "p2hyb"]] {
        // Tip 3, then 4: the next block is the last one before the height, then the one at it.
        for (height, name) in [1, 2].into_iter().zip(names) {
            let block = ok(&s, "getblockhash", json!([height])).await;
            let full = ok(&s, "getblock", json!([block, 2])).await;
            let shown = &full["tx"][0]["vout"][0]["lock"]["type"];
            assert_eq!(shown, name, "getblock at height {height}");
            let txid = &full["tx"][0]["txid"];
            let raw = ok(&s, "getrawtransaction", json!([txid, true, block])).await;
            assert_eq!(raw["vout"][0]["lock"]["type"], name);
            let decoded = ok(&s, "decoderawtransaction", json!([raw["hex"]])).await;
            assert_eq!(decoded["vout"][0]["lock"]["type"], name);
            let coin = ok(&s, "gettxout", json!([txid, 0])).await;
            assert_eq!(coin["lock"]["type"], name);
        }
        s.node.generate(1, &any, 1_000_000).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_node_reports_whether_savings_outputs_are_active() {
    // covers: [ADDR-1] [LOCK-6] [LOCK-7]
    let any = TestKey::new(1).lock();
    // A height of 3 and a wait of 2: tip by tip from 1, for the block after it.
    let later = start_private(private_network_waiting(Network::Regtest, 3, 2)).await;
    for (active, versions) in [
        (false, json!([])),
        (true, json!([])),
        (true, json!([])),
        (true, json!([3, 4])),
    ] {
        later.node.generate(1, &any, 1_000_000).unwrap();
        assert_eq!(
            ok(&later, "getblockchaininfo", json!([])).await["savings"],
            json!({
                "activation_height": 3, "active": active, "offered_from": 5,
                "address_versions": versions,
            })
        );
    }
    // No height, as on main and the testnet: never.
    let never = start_private(private_network(Network::Regtest, None)).await;
    never.node.generate(6, &any, 1_000_000).unwrap();
    assert_eq!(
        ok(&never, "getblockchaininfo", json!([])).await["savings"],
        json!({
            "activation_height": null, "active": false, "offered_from": null,
            "address_versions": [],
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn network_methods_report_when_p2p_is_off() {
    let s = start().await;
    for m in [
        "getpeerinfo",
        "getnetworkinfo",
        "listbanned",
        "getconnectioncount",
    ] {
        let r = call(&s, m, json!([])).await;
        assert_eq!(r["error"]["code"], json!(error::P2P_DISABLED), "{m}: {r}");
    }
    let help = ok(&s, "help", json!([])).await;
    assert!(help.as_array().unwrap().contains(&json!("getpeerinfo")));
    let info = ok(&s, "getblockchaininfo", json!([])).await;
    assert_eq!(info["headers"], json!(0));
}

/// Start a call without waiting for it.
fn spawn_call(s: &Server, method: &str, params: &Value) -> tokio::task::JoinHandle<Value> {
    let (url, auth) = (s.url.clone(), s.auth.clone());
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    tokio::task::spawn_blocking(move || {
        ureq::post(&url)
            .header("Authorization", &auth)
            .send_json(&body)
            .expect("http")
            .body_mut()
            .read_json::<Value>()
            .expect("json")
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn getblocktemplate_long_poll() {
    use std::time::{Duration, Instant};
    let s = start().await;
    let key = TestKey::new(2);
    let addr = Address::from_lock(&key.lock(), Network::Regtest)
        .unwrap()
        .to_string();
    ok(&s, "generatetoaddress", json!([101, addr])).await;
    let t = ok(&s, "getblocktemplate", json!([])).await;
    let id = t["longpollid"].as_str().unwrap().to_owned();
    // The same state gives the same id.
    assert_eq!(
        ok(&s, "getblocktemplate", json!([])).await["longpollid"],
        id
    );
    let r = call(&s, "getblocktemplate", json!([{ "longpollid": "x" }])).await;
    assert_eq!(r["error"]["code"], error::INVALID_PARAMETER, "{r}");

    // A long-poll on the current state waits; a new block answers it at once.
    let poll = spawn_call(&s, "getblocktemplate", &json!([{ "longpollid": id }]));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!poll.is_finished(), "nothing changed yet");
    let mined = Instant::now();
    let hashes = ok(&s, "generatetoaddress", json!([1, addr])).await;
    let r = poll.await.unwrap();
    assert!(
        mined.elapsed() < methods::LONGPOLL_MEMPOOL_DELAY,
        "{:?}",
        mined.elapsed()
    );
    assert!(r["error"].is_null(), "{r}");
    let t = &r["result"];
    assert_eq!(t["previousblockhash"], hashes[0]);
    assert_eq!(t["height"], 103);
    assert_ne!(t["longpollid"], json!(id));

    // A new transaction answers it too, but only after the mempool delay.
    let poll = spawn_call(
        &s,
        "getblocktemplate",
        &json!([{ "longpollid": t["longpollid"] }]),
    );
    let polled = Instant::now();
    let h1 = ok(&s, "getblockhash", json!([1])).await;
    let block = ok(&s, "getblock", json!([h1, 2])).await;
    let cb_txid: ltr_primitives::Txid = block["tx"][0]["txid"].as_str().unwrap().parse().unwrap();
    let prev = TxOut {
        value: ltr_primitives::Amount::from_units(50 * ltr_primitives::COIN),
        lock: key.lock(),
    };
    let mut tx = spend(
        &[OutPoint::new(cb_txid, 0)],
        vec![key.out(50 * ltr_primitives::COIN - 20_000)],
    );
    sign_p2pqh(&mut tx, 0, &key, &[prev], s.node.params().genesis_hash);
    ok(&s, "sendrawtransaction", json!([hex::encode(tx.encode())])).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!poll.is_finished(), "a transaction waits for the delay");
    let r = poll.await.unwrap();
    let waited = polled.elapsed();
    assert!(
        waited >= methods::LONGPOLL_MEMPOOL_DELAY && waited < Duration::from_secs(15),
        "{waited:?}"
    );
    assert_eq!(
        r["result"]["transactions"][0]["txid"],
        json!(tx.txid().to_string())
    );
    assert_eq!(r["result"]["fees"], 20_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pruned_node_says_so_and_names_pruned_blocks() {
    // covers: [CHAIN-5]
    let full = start().await;
    let info = ok(&full, "getblockchaininfo", json!([])).await;
    assert_eq!(info["pruned"], json!(false));
    assert!(info.get("pruneheight").is_none() && info.get("prune_target_size").is_none());

    let dir = tempfile::tempdir().expect("tmp");
    let mut config = NodeConfig::new(dir.path(), Network::Regtest);
    config.chain = ltr_chain::ChainConfig {
        max_file_size: 1024,
        prune_target: 6 * 1024,
        prune_keep: 10,
        ..ltr_chain::ChainConfig::default()
    };
    let s = start_with(dir, config).await;
    let key = TestKey::new(1);
    let node = Arc::clone(&s.node);
    let hashes = tokio::task::spawn_blocking(move || {
        node.generate(100, &key.lock(), 1_000_000)
            .expect("generate")
    })
    .await
    .expect("join");
    let info = ok(&s, "getblockchaininfo", json!([])).await;
    assert_eq!(info["pruned"], json!(true));
    assert_eq!(info["prune_target_size"], json!(6 * 1024));
    let first = info["pruneheight"].as_u64().expect("pruneheight");
    assert!(first > 1 && first <= 90, "{info}");

    // An old block: a clear error, for the block and for a transaction in it.
    let old = hashes[0].to_string();
    let r = call(&s, "getblock", json!([old])).await;
    assert_eq!(r["error"]["code"], json!(error::MISC_ERROR), "{r}");
    let msg = r["error"]["message"].as_str().expect("message");
    assert!(msg.contains("pruned"), "{msg}");
    let r = call(
        &s,
        "getrawtransaction",
        json!(["00".repeat(32), false, old]),
    )
    .await;
    assert!(
        r["error"]["message"]
            .as_str()
            .expect("message")
            .contains("pruned"),
        "{r}"
    );
    // A recent block is served as before.
    ok(&s, "getblock", json!([hashes[99].to_string()])).await;
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)] // one scenario, step by step
async fn txout_proofs_prove_inclusion_in_the_active_chain_only() {
    // covers: [RPC-1]
    use crate::txoutproof::{PartialTree, TxOutProof};
    let s = start().await;
    let key = TestKey::new(1);
    let node = Arc::clone(&s.node);
    let lock = key.lock();
    let mined = tokio::task::spawn_blocking(move || node.generate(103, &lock, 1_000_000).unwrap())
        .await
        .unwrap();
    // Three spends of three coinbases, mined into one block of four transactions.
    let mut spends = Vec::new();
    for h in &mined[..3] {
        let cb = s.node.state().chain.read_block(h).unwrap().unwrap().txs[0].clone();
        let prev = cb.outputs[0].clone();
        let mut tx = spend(
            &[OutPoint::new(cb.txid(), 0)],
            vec![key.out(prev.value.units() - 10_000)],
        );
        sign_p2pqh(&mut tx, 0, &key, &[prev], s.node.params().genesis_hash);
        ok(&s, "sendrawtransaction", json!([hex::encode(tx.encode())])).await;
        spends.push(tx.txid());
    }
    let node = Arc::clone(&s.node);
    let lock = key.lock();
    let block_hash =
        tokio::task::spawn_blocking(move || node.generate(1, &lock, 1_000_000).unwrap())
            .await
            .unwrap()[0];
    let block = s
        .node
        .state()
        .chain
        .read_block(&block_hash)
        .unwrap()
        .unwrap();
    let ids: Vec<ltr_crypto::Hash256> = block.txs.iter().map(|t| t.txid().0).collect();
    assert_eq!(ids.len(), 4);
    let bh = block_hash.to_string();
    let txid = |i: usize| ltr_primitives::Txid(ids[i]).to_string();

    // One transaction, then two: the proof gives back exactly those, in block order.
    let proof = ok(&s, "gettxoutproof", json!([[txid(2)], bh])).await;
    assert_eq!(
        ok(&s, "verifytxoutproof", json!([proof])).await,
        json!([txid(2)])
    );
    let proof = ok(&s, "gettxoutproof", json!([[txid(3), txid(1)], bh])).await;
    assert_eq!(
        ok(&s, "verifytxoutproof", json!([proof.clone()])).await,
        json!([txid(1), txid(3)])
    );

    // Requests that cannot be served.
    let r = call(&s, "gettxoutproof", json!([[txid(1)]])).await;
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--txindex"),
        "{r}"
    );
    let r = call(&s, "gettxoutproof", json!([[txid(1), txid(1)], bh])).await;
    assert_eq!(r["error"]["code"], error::INVALID_PARAMETER, "{r}");
    let r = call(&s, "gettxoutproof", json!([["11".repeat(32)], bh])).await;
    assert_eq!(r["error"]["code"], error::INVALID_ADDRESS_OR_KEY, "{r}");
    let r = call(&s, "gettxoutproof", json!([[], bh])).await;
    assert_eq!(r["error"]["code"], error::INVALID_PARAMETER, "{r}");

    // A changed hash no longer reaches the header's root.
    let mut bad = hex::decode(proof.as_str().unwrap()).unwrap();
    let at = 120 + 4 + 1 + 3;
    bad[at] ^= 1;
    let r = call(&s, "verifytxoutproof", json!([hex::encode(&bad)])).await;
    assert_eq!(r["error"]["code"], error::INVALID_PARAMETER, "{r}");

    // CVE-2012-2459: a proof walking a duplicated subtree is refused.
    let mut dup = ids.clone();
    dup.extend_from_slice(&ids);
    let mut matched = [false; 8];
    (matched[3], matched[7]) = (true, true);
    let cve = TxOutProof {
        header: block.header,
        tree: PartialTree::build(&dup, &matched),
    };
    let r = call(&s, "verifytxoutproof", json!([hex::encode(cve.encode())])).await;
    assert_eq!(r["error"]["code"], error::DESERIALIZATION_ERROR, "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("CVE-2012-2459"),
        "{r}"
    );

    // Two inner nodes passed off as a two-transaction block reach the same root; the
    // transaction count gives them away.
    let inner = [
        ltr_crypto::merkle_node(&ids[0], &ids[1]),
        ltr_crypto::merkle_node(&ids[2], &ids[3]),
    ];
    let fake = TxOutProof {
        header: block.header,
        tree: PartialTree::build(&inner, &[true, false]),
    };
    assert_eq!(fake.tree.extract().unwrap().0, block.header.merkle_root);
    let r = call(&s, "verifytxoutproof", json!([hex::encode(fake.encode())])).await;
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("transaction count"),
        "{r}"
    );

    // Garbage is a decode error.
    let r = call(&s, "verifytxoutproof", json!(["00"])).await;
    assert_eq!(r["error"]["code"], error::DESERIALIZATION_ERROR, "{r}");

    // Off the active chain: no txids, an error; back on it, the txids again.
    ok(&s, "invalidateblock", json!([bh])).await;
    let r = call(&s, "verifytxoutproof", json!([proof.clone()])).await;
    assert_eq!(r["error"]["code"], error::INVALID_ADDRESS_OR_KEY, "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("active chain"),
        "{r}"
    );
    ok(&s, "reconsiderblock", json!([bh])).await;
    assert_eq!(
        ok(&s, "verifytxoutproof", json!([proof])).await,
        json!([txid(1), txid(3)])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pruned_block_has_no_txout_proof_but_proofs_still_verify() {
    // covers: [RPC-1] [CHAIN-5]
    let dir = tempfile::tempdir().expect("tmp");
    let mut config = NodeConfig::new(dir.path(), Network::Regtest);
    config.chain = ltr_chain::ChainConfig {
        max_file_size: 1024,
        prune_target: 6 * 1024,
        prune_keep: 10,
        ..ltr_chain::ChainConfig::default()
    };
    let s = start_with(dir, config).await;
    let lock = TestKey::new(1).lock();
    let mine = |n: u32| {
        let node = Arc::clone(&s.node);
        let lock = lock.clone();
        async move {
            tokio::task::spawn_blocking(move || {
                node.generate(n, &lock, 1_000_000).expect("generate")
            })
            .await
            .expect("join")
        }
    };
    // A proof of the first block, made while it is still stored.
    let first = mine(1).await;
    let early = first[0];
    let early_cb = s
        .node
        .state()
        .chain
        .read_block(&early)
        .expect("read")
        .expect("stored")
        .txs[0]
        .txid();
    let early_proof = ok(
        &s,
        "gettxoutproof",
        json!([[early_cb.to_string()], early.to_string()]),
    )
    .await;
    let mut hashes = first;
    hashes.extend(mine(99).await);
    assert!(
        s.node
            .state()
            .chain
            .entry(&early)
            .expect("indexed")
            .is_pruned(),
        "the first block's data is gone"
    );
    // Found in review: no test verified a proof of a block the node no longer stores. Verifying
    // needs only the header, which a pruned node keeps.
    assert_eq!(
        ok(&s, "verifytxoutproof", json!([early_proof])).await,
        json!([early_cb.to_string()])
    );
    let r = call(
        &s,
        "gettxoutproof",
        json!([["00".repeat(32)], hashes[0].to_string()]),
    )
    .await;
    assert_eq!(r["error"]["code"], json!(error::MISC_ERROR), "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .expect("message")
            .contains("pruned"),
        "{r}"
    );
    // A recent block's proof is made, and verifying needs only the header.
    let recent = hashes[99];
    let cb = s
        .node
        .state()
        .chain
        .read_block(&recent)
        .expect("read")
        .expect("stored")
        .txs[0]
        .txid();
    let proof = ok(
        &s,
        "gettxoutproof",
        json!([[cb.to_string()], recent.to_string()]),
    )
    .await;
    assert_eq!(
        ok(&s, "verifytxoutproof", json!([proof])).await,
        json!([cb.to_string()])
    );
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)] // one scenario, step by step
async fn dumptxoutset_loadtxoutset_and_getchainstates() {
    // covers: [CHAIN-6]
    let src = start().await;
    let key = TestKey::new(1);
    let node = Arc::clone(&src.node);
    let lock = key.lock();
    tokio::task::spawn_blocking(move || node.generate(110, &lock, 1_000_000).expect("generate"))
        .await
        .expect("join");
    let info = ok(&src, "gettxoutsetinfo", json!([])).await;
    let d = ok(&src, "dumptxoutset", json!(["utxo.dat"])).await;
    assert_eq!(d["txoutset_hash"], info["hash_serialized"]);
    assert_eq!(d["coins_written"], info["txouts"]);
    assert_eq!(d["base_height"], json!(110));
    let path = d["path"].as_str().expect("path").to_owned();
    assert_eq!(
        std::path::Path::new(&path),
        src.node.dir().join("utxo.dat"),
        "a relative path is under the data directory"
    );
    let r = call(&src, "dumptxoutset", json!(["utxo.dat"])).await;
    let msg = r["error"]["message"].as_str().expect("error").to_owned();
    assert!(msg.contains("already exists"), "{msg}");
    let one = ok(&src, "getchainstates", json!([])).await;
    assert_eq!(one["chainstates"].as_array().expect("list").len(), 1);
    assert_eq!(one["chainstates"][0]["validated"], json!(true));
    let node = Arc::clone(&src.node);
    let lock = key.lock();
    tokio::task::spawn_blocking(move || node.generate(10, &lock, 1_000_000).expect("generate"))
        .await
        .expect("join");
    let blocks: Vec<ltr_primitives::Block> = {
        let st = src.node.state();
        (1..=120)
            .map(|h| {
                let hash = st.chain.block_hash(h).expect("height");
                st.chain.read_block(&hash).expect("read").expect("block")
            })
            .collect()
    };
    let headers: Vec<ltr_primitives::BlockHeader> = blocks.iter().map(|b| b.header).collect();
    let entry = ltr_consensus::params::AssumeUtxo {
        height: 110,
        block_hash: d["base_hash"]
            .as_str()
            .expect("hash")
            .parse()
            .expect("hash"),
        utxo_hash: d["txoutset_hash"]
            .as_str()
            .expect("hash")
            .parse()
            .expect("hash"),
        coin_count: d["coins_written"].as_u64().expect("count"),
    };

    // Regtest trusts no snapshot of its own.
    let plain = start().await;
    plain.node.submit_headers(&headers).expect("headers");
    let r = call(&plain, "loadtxoutset", json!([path])).await;
    let msg = r["error"]["message"].as_str().expect("error").to_owned();
    assert!(msg.contains("not in this release's table"), "{msg}");

    // A node trusting it loads it and reports both chainstates.
    let dir = tempfile::tempdir().expect("tmp");
    let mut config = NodeConfig::new(dir.path(), Network::Regtest);
    config.chain.assume_utxo = Some(vec![entry]);
    let s = start_with(dir, config).await;
    s.node.submit_headers(&headers).expect("headers");
    let loaded = ok(&s, "loadtxoutset", json!([path])).await;
    assert_eq!(loaded["tip_hash"], d["base_hash"]);
    assert_eq!(loaded["coins_loaded"], d["coins_written"]);
    assert_eq!(
        loaded["status"],
        json!("assumed-valid snapshot, background validation in progress")
    );
    let two = ok(&s, "getchainstates", json!([])).await;
    assert_eq!(two["headers"], json!(120));
    let list = two["chainstates"].as_array().expect("list");
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["validated"], json!(true));
    assert_eq!(list[0]["blocks"], json!(0));
    assert_eq!(list[0]["progress"], json!("0.0000"));
    assert_eq!(list[1]["validated"], json!(false));
    assert_eq!(list[1]["blocks"], json!(110));
    assert_eq!(list[1]["snapshot_blockhash"], d["base_hash"]);
    let info2 = ok(&s, "getblockchaininfo", json!([])).await;
    assert_eq!(info2["snapshot"]["base_height"], json!(110));
    assert_eq!(info2["snapshot"]["validated_height"], json!(0));
    assert_eq!(info2["pruned"], json!(true));
    assert_eq!(info2["pruneheight"], json!(111));
    let utxo = ok(&s, "gettxoutsetinfo", json!([])).await;
    assert_eq!(utxo["hash_serialized"], info["hash_serialized"]);
    // The chain cannot move below the base meanwhile.
    let r = call(&s, "invalidateblock", json!([d["base_hash"]])).await;
    let msg = r["error"]["message"].as_str().expect("error").to_owned();
    assert!(msg.contains("snapshot's base"), "{msg}");
    // A block below the base: not stored yet.
    let r = call(&s, "getblock", json!([headers[5].hash().to_string()])).await;
    assert_eq!(r["error"]["code"], json!(error::MISC_ERROR), "{r}");

    // Blocks above the base, then below it; background validation switches to one chainstate.
    let node = Arc::clone(&s.node);
    tokio::task::spawn_blocking(move || {
        for b in blocks[110..].iter().chain(&blocks[..110]) {
            node.submit_block(b).expect("accept");
        }
        node.background_validation_step(u32::MAX).expect("step")
    })
    .await
    .expect("join");
    let after = ok(&s, "getchainstates", json!([])).await;
    let list = after["chainstates"].as_array().expect("list");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["validated"], json!(true));
    assert_eq!(list[0]["blocks"], json!(120));
    assert_eq!(list[0]["snapshot_blockhash"], d["base_hash"]);
    let info3 = ok(&s, "getblockchaininfo", json!([])).await;
    assert!(info3.get("snapshot").is_none(), "{info3}");
    assert_eq!(info3["pruned"], json!(false));
    assert_eq!(
        ok(&s, "gettxoutsetinfo", json!([])).await["hash_serialized"],
        ok(&src, "gettxoutsetinfo", json!([])).await["hash_serialized"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dumptxoutset_writes_only_inside_the_data_directory() {
    let s = start().await;
    let outside = tempfile::tempdir().expect("tmp");
    let absolute = outside.path().join("utxo.dat");
    for path in [
        absolute.to_str().expect("utf-8").to_owned(),
        "../utxo.dat".to_owned(),
        "sub/../../utxo.dat".to_owned(),
        "..".to_owned(),
        ".".to_owned(),
        String::new(),
    ] {
        let r = call(&s, "dumptxoutset", json!([path])).await;
        assert_eq!(
            r["error"]["code"],
            json!(error::INVALID_PARAMETER),
            "{path}: {r}"
        );
        let msg = r["error"]["message"].as_str().expect("message");
        assert!(msg.contains("inside the node's data directory"), "{msg}");
    }
    assert!(!absolute.exists());
    assert!(
        !s.node
            .dir()
            .parent()
            .expect("parent")
            .join("utxo.dat")
            .exists()
    );
    // A name inside it, in a folder of its own too.
    std::fs::create_dir(s.node.dir().join("snapshots")).expect("mkdir");
    for (name, file) in [
        ("utxo.dat", "utxo.dat"),
        ("./snapshots/utxo.dat", "snapshots/utxo.dat"),
    ] {
        let d = ok(&s, "dumptxoutset", json!([name])).await;
        let written = s.node.dir().join(file);
        assert!(written.exists(), "{name}");
        assert_eq!(
            std::fs::canonicalize(d["path"].as_str().expect("path")).expect("path"),
            std::fs::canonicalize(&written).expect("written")
        );
    }
}

/// One raw HTTP request (so nothing adds headers): `(status, head lower-cased, body)`.
async fn raw(s: &Server, request: String) -> (u16, String, String) {
    let addr = s.url.trim_start_matches("http://").to_owned();
    tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let mut c = std::net::TcpStream::connect(addr).expect("connect");
        c.write_all(request.as_bytes()).expect("write");
        let mut out = String::new();
        c.read_to_string(&mut out).expect("read");
        let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
        let status = head
            .split(' ')
            .nth(1)
            .expect("status")
            .parse()
            .expect("status");
        (status, head.to_ascii_lowercase(), body.to_owned())
    })
    .await
    .expect("join")
}

fn post_request(s: &Server, auth: &str, extra: &[(&str, &str)], body: &str) -> String {
    use std::fmt::Write as _;
    let host = s.url.trim_start_matches("http://");
    let mut r = format!(
        "POST / HTTP/1.1\r\nHost: {host}\r\nAuthorization: {auth}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra {
        let _ = write!(r, "{k}: {v}\r\n");
    }
    r.push_str("\r\n");
    r.push_str(body);
    r
}

#[tokio::test(flavor = "multi_thread")]
async fn post_takes_json_from_clients_and_refuses_what_a_web_page_can_send() {
    let s = start().await;
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"getblockcount","params":[]}"#;
    let json_ct = ("Content-Type", "application/json");
    let host = s.url.trim_start_matches("http://").to_owned();
    let origin = format!("http://{host}");
    // What lataris-cli, the SDKs and the services send.
    let (st, _, answer) = raw(&s, post_request(&s, &s.auth, &[json_ct], body)).await;
    assert_eq!(st, 200, "{answer}");
    assert!(answer.contains("\"result\":0"), "{answer}");
    let (st, _, _) = raw(
        &s,
        post_request(&s, &s.auth, &[json_ct, ("Origin", &origin)], body),
    )
    .await;
    assert_eq!(st, 200, "an Origin naming the server itself");
    // A form post or a "simple" fetch from a page: no preflight, so refused by type.
    for ct in [
        "text/plain",
        "application/x-www-form-urlencoded",
        "multipart/form-data; boundary=x",
    ] {
        let (st, _, _) = raw(&s, post_request(&s, &s.auth, &[("Content-Type", ct)], body)).await;
        assert_eq!(st, 415, "{ct}");
    }
    let (st, _, _) = raw(&s, post_request(&s, &s.auth, &[], body)).await;
    assert_eq!(st, 415, "no Content-Type");
    // A browser's own marks of another site or origin.
    for site in ["cross-site", "same-site"] {
        let (st, _, _) = raw(
            &s,
            post_request(&s, &s.auth, &[json_ct, ("Sec-Fetch-Site", site)], body),
        )
        .await;
        assert_eq!(st, 403, "{site}");
    }
    let (st, _, _) = raw(
        &s,
        post_request(
            &s,
            &s.auth,
            &[json_ct, ("Origin", "http://evil.example")],
            body,
        ),
    )
    .await;
    assert_eq!(st, 403);
    // A failed login: a plain 401 that never asks the browser for a password.
    let wrong = Auth::header_for("u", "wrong");
    let (st, head, _) = raw(&s, post_request(&s, &wrong, &[json_ct], body)).await;
    assert_eq!(st, 401);
    assert!(!head.contains("www-authenticate"), "{head}");
    let (st, head, _) = raw(
        &s,
        format!("GET /rest/chaininfo HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(st, 401);
    assert!(!head.contains("www-authenticate"), "{head}");
}

/// A server with the administrator `u:p` and one `--rpcauth` user per role but admin;
/// `(server, [(role, Authorization header)])`.
async fn start_with_users() -> (Server, Vec<(Role, String)>) {
    start_with_users_limited(ServeLimits::default()).await
}

async fn start_with_users_limited(limits: ServeLimits) -> (Server, Vec<(Role, String)>) {
    let dir = tempfile::tempdir().expect("tmp");
    let config = NodeConfig::new(dir.path(), Network::Regtest);
    let mut users = Vec::new();
    let mut headers = Vec::new();
    for (name, role) in [
        ("explorer", Role::Read),
        ("pool", Role::Mining),
        ("walletd", Role::Wallet),
    ] {
        let (password, entry) = auth::RpcAuthEntry::generate(name, role).expect("user");
        // Through its text form, as latarisd reads it.
        users.push(entry.line());
        headers.push((role, Auth::header_for(name, &password)));
    }
    let auth = Auth::user_password("u", "p")
        .with_users(auth::parse_rpcauth(&users).expect("parse"))
        .expect("users");
    (start_limited(dir, config, auth, limits).await, headers)
}

async fn call_as(s: &Server, header: &str, method: &str, params: Value) -> Value {
    let (url, auth) = (s.url.clone(), header.to_owned());
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    tokio::task::spawn_blocking(move || {
        ureq::post(&url)
            .header("Authorization", &auth)
            .send_json(&body)
            .expect("http")
            .body_mut()
            .read_json::<Value>()
            .expect("json")
    })
    .await
    .expect("join")
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)] // one scenario, step by step
async fn rpcauth_users_call_only_their_roles_methods() {
    let (s, users) = start_with_users().await;
    let key = TestKey::new(1);
    let addr = Address::from_lock(&key.lock(), Network::Regtest)
        .unwrap()
        .to_string();
    ok(&s, "generatetoaddress", json!([101, addr])).await;
    let header = |role: Role| users.iter().find(|(r, _)| *r == role).unwrap().1.clone();
    let (read, mining, wallet) = (
        header(Role::Read),
        header(Role::Mining),
        header(Role::Wallet),
    );

    // The explorer's calls (read).
    let best = call_as(&s, &read, "getbestblockhash", json!([])).await;
    assert!(best["error"].is_null(), "{best}");
    for (m, p) in [
        ("getblockchaininfo", json!([])),
        ("getblockcount", json!([])),
        ("getblockhash", json!([1])),
        ("getblock", json!([best["result"], 0])),
        ("getrawmempool", json!([true])),
        ("gettxoutsetinfo", json!([])),
    ] {
        let r = call_as(&s, &read, m, p).await;
        assert!(r["error"].is_null(), "read {m}: {r}");
    }
    // The pool's and miner's (mining), the wallet service's (wallet).
    let t = call_as(&s, &mining, "getblocktemplate", json!([])).await;
    assert!(t["error"].is_null(), "{t}");
    let sub = call_as(&s, &mining, "submitblock", json!(["00"])).await;
    assert_ne!(
        sub["error"]["code"],
        json!(error::METHOD_NOT_ALLOWED),
        "{sub}"
    );
    let fee = call_as(&s, &wallet, "estimatesmartfee", json!([6])).await;
    assert!(fee["error"].is_null(), "{fee}");
    let send = call_as(&s, &wallet, "sendrawtransaction", json!(["00"])).await;
    assert_ne!(
        send["error"]["code"],
        json!(error::METHOD_NOT_ALLOWED),
        "{send}"
    );

    // Outside the role: refused before anything runs, with its own code.
    for (who, m, p) in [
        (&read, "sendrawtransaction", json!(["00"])),
        (&read, "getblocktemplate", json!([])),
        (&read, "submitblock", json!(["00"])),
        (&read, "stop", json!([])),
        (&mining, "sendrawtransaction", json!(["00"])),
        (&mining, "generatetoaddress", json!([1, addr])),
        (&wallet, "getblocktemplate", json!([])),
        (&wallet, "savemempool", json!([])),
        (&wallet, "dumptxoutset", json!(["utxo.dat"])),
        (&wallet, "setban", json!(["10.0.0.1", "add"])),
        (&wallet, "invalidateblock", json!([best["result"]])),
        // The node's peers and its own network addresses are the administrator's.
        (&read, "getpeerinfo", json!([])),
        (&read, "getnodeaddresses", json!([])),
        (&read, "getaddednodeinfo", json!([])),
        (&read, "listbanned", json!([])),
        (&read, "getnetworkinfo", json!([])),
        (&mining, "getpeerinfo", json!([])),
        (&wallet, "getnetworkinfo", json!([])),
    ] {
        let r = call_as(&s, who, m, p).await;
        assert_eq!(
            r["error"]["code"],
            json!(error::METHOD_NOT_ALLOWED),
            "{m}: {r}"
        );
        assert_eq!(
            r["error"]["message"],
            json!("method not allowed for this user")
        );
    }
    assert_eq!(
        ok(&s, "getblockcount", json!([])).await,
        json!(101),
        "nothing was mined"
    );
    assert!(
        !s.node.dir().join("utxo.dat").exists(),
        "nothing was written"
    );
    assert_eq!(ok(&s, "getbestblockhash", json!([])).await, best["result"]);
    // An unknown method is unknown to everyone.
    let r = call_as(&s, &read, "nosuchmethod", json!([])).await;
    assert_eq!(r["error"]["code"], json!(error::METHOD_NOT_FOUND));
    // A batch is judged call by call.
    let (url, auth) = (s.url.clone(), read.clone());
    let batch = tokio::task::spawn_blocking(move || {
        ureq::post(&url)
            .header("Authorization", &auth)
            .send_json(json!([
                {"jsonrpc": "2.0", "id": 1, "method": "getblockcount", "params": []},
                {"jsonrpc": "2.0", "id": 2, "method": "stop", "params": []},
            ]))
            .expect("http")
            .body_mut()
            .read_json::<Value>()
            .expect("json")
    })
    .await
    .unwrap();
    assert_eq!(batch[0]["result"], json!(101));
    assert_eq!(batch[1]["error"]["code"], json!(error::METHOD_NOT_ALLOWED));

    // `help` lists what the user may call.
    let help = |v: &Value| -> Vec<String> {
        v["result"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m.as_str().unwrap().to_owned())
            .collect()
    };
    let mine = help(&call_as(&s, &mining, "help", json!([])).await);
    assert!(mine.contains(&"getblocktemplate".to_owned()) && mine.contains(&"getblock".to_owned()));
    assert!(!mine.contains(&"stop".to_owned()) && !mine.contains(&"sendrawtransaction".to_owned()));
    let all = help(&json!({ "result": ok(&s, "help", json!([])).await }));
    assert_eq!(
        all.len(),
        access::METHOD_ROLES.len(),
        "the administrator sees everything"
    );

    // REST and the event stream are read.
    let (url, auth) = (s.url.clone(), read.clone());
    let rest = tokio::task::spawn_blocking(move || {
        ureq::get(format!("{url}/rest/chaininfo"))
            .header("Authorization", &auth)
            .call()
            .expect("rest")
            .body_mut()
            .read_json::<Value>()
            .expect("json")
    })
    .await
    .unwrap();
    assert_eq!(rest["blocks"], json!(101));
}

/// The `Authorization` header of `role` among `users`.
fn header_of(users: &[(Role, String)], role: Role) -> String {
    users.iter().find(|(r, _)| *r == role).unwrap().1.clone()
}

/// [`raw`], but failing when the server has not answered within 10 seconds (a server waiting
/// for a body that never comes).
async fn raw_within(s: &Server, request: String) -> (u16, String) {
    let addr = s.url.trim_start_matches("http://").to_owned();
    tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let mut c = std::net::TcpStream::connect(addr).expect("connect");
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        // The server may answer and close before a long body is all sent: what it answered
        // is read either way.
        let _ = c.write_all(request.as_bytes());
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match c.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) if out.is_empty() => panic!("no answer: {e}"),
                Err(_) => break,
            }
        }
        let out = String::from_utf8_lossy(&out).into_owned();
        let status = out
            .split(' ')
            .nth(1)
            .expect("status")
            .parse()
            .expect("status");
        (status, out)
    })
    .await
    .expect("join")
}

/// A POST head declaring `length` bytes of JSON, without its body.
fn post_head(s: &Server, auth: &str, length: usize) -> String {
    let host = s.url.trim_start_matches("http://");
    format!(
        "POST / HTTP/1.1\r\nHost: {host}\r\nAuthorization: {auth}\r\n\
         Content-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn each_role_has_its_own_body_and_batch_limits() {
    let (s, users) = start_with_users().await;
    let (read, mining, wallet) = (
        header_of(&users, Role::Read),
        header_of(&users, Role::Mining),
        header_of(&users, Role::Wallet),
    );
    let json_ct = ("Content-Type", "application/json");
    let call = r#"{"jsonrpc":"2.0","id":1,"method":"getblockcount","params":[]}"#;
    // A valid call padded past 1 MiB with white space.
    let big = format!("{call}{}", " ".repeat(MAX_BODY_LIMITED));
    for (who, limited) in [
        (&read, true),
        (&wallet, true),
        (&mining, false),
        (&s.auth, false),
    ] {
        let (st, answer) = raw_within(&s, post_request(&s, who, &[json_ct], &big)).await;
        if limited {
            assert_eq!(st, 413, "{answer}");
        } else {
            assert_eq!(st, 200, "{answer}");
            assert!(answer.contains("\"result\":0"), "{answer}");
        }
        let (st, _, _) = raw(&s, post_request(&s, who, &[json_ct], call)).await;
        assert_eq!(st, 200);
    }
    assert_eq!(max_body(Role::Read), MAX_BODY_LIMITED);
    assert_eq!(max_body(Role::Admin), MAX_BODY);
    // A maximum-weight block in hex fits a mining user's body.
    let max_weight = usize::try_from(ltr_consensus::params::MAX_BLOCK_WEIGHT).unwrap();
    assert!(max_body(Role::Mining) > 2 * max_weight);
    assert!(max_body(Role::Mining) < MAX_BODY);

    // A declared length over the limit is refused at once, before any of the body arrives.
    let (st, _) = raw_within(&s, post_head(&s, &read, 2 << 20)).await;
    assert_eq!(st, 413);
    // Without credentials nothing of the body is waited for, however long it says it is.
    let wrong = Auth::header_for("explorer", "wrong");
    let (st, _) = raw_within(&s, post_head(&s, &wrong, 50_000_000)).await;
    assert_eq!(st, 401);
    // A body sent in chunks, with no declared length, is cut off at the limit too.
    let host = s.url.trim_start_matches("http://");
    let chunk = " ".repeat(512 << 10);
    let mut chunked = format!(
        "POST / HTTP/1.1\r\nHost: {host}\r\nAuthorization: {read}\r\nContent-Type: application/json\r\n\
         Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    );
    for _ in 0..3 {
        use std::fmt::Write as _;
        let _ = write!(chunked, "{:x}\r\n{chunk}\r\n", chunk.len());
    }
    chunked.push_str("0\r\n\r\n");
    let (st, _) = raw_within(&s, chunked).await;
    assert_eq!(st, 413);

    // Batches: 100 calls for the other roles, 1,000 for the administrator.
    let batch = |n: usize| {
        let calls: Vec<Value> = (0..n)
            .map(|i| json!({"jsonrpc": "2.0", "id": i, "method": "getblockcount", "params": []}))
            .collect();
        serde_json::to_string(&calls).unwrap()
    };
    let (_, _, answer) = raw(&s, post_request(&s, &read, &[json_ct], &batch(101))).await;
    let v: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(v["error"]["code"], json!(error::INVALID_REQUEST), "{v}");
    let (_, _, answer) = raw(&s, post_request(&s, &read, &[json_ct], &batch(100))).await;
    let v: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(v.as_array().map(Vec::len), Some(100));
    let (_, _, answer) = raw(&s, post_request(&s, &s.auth, &[json_ct], &batch(101))).await;
    let v: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(v.as_array().map(Vec::len), Some(101));
}

#[tokio::test(flavor = "multi_thread")]
async fn other_roles_get_the_utxo_set_totals_at_most_once_per_interval() {
    let limits = ServeLimits {
        utxo_stats_interval: Duration::from_secs(3600),
        ..ServeLimits::default()
    };
    let (s, users) = start_with_users_limited(limits).await;
    let read = header_of(&users, Role::Read);
    let addr = Address::from_lock(&TestKey::new(1).lock(), Network::Regtest)
        .unwrap()
        .to_string();
    ok(&s, "generatetoaddress", json!([3, addr])).await;
    let first = call_as(&s, &read, "gettxoutsetinfo", json!([])).await;
    assert_eq!(first["result"]["height"], json!(3), "{first}");
    ok(&s, "generatetoaddress", json!([1, addr])).await;
    // The UTXO set is not read again within the interval: the last totals, which say their
    // block.
    let again = call_as(&s, &read, "gettxoutsetinfo", json!([])).await;
    assert_eq!(again["result"], first["result"], "{again}");
    // The administrator's call always reads it.
    assert_eq!(
        ok(&s, "gettxoutsetinfo", json!([])).await["height"],
        json!(4)
    );

    // With a zero interval each new tip is read once, and the same tip is answered from the
    // cache.
    let limits = ServeLimits {
        utxo_stats_interval: Duration::ZERO,
        ..ServeLimits::default()
    };
    let (s, users) = start_with_users_limited(limits).await;
    let read = header_of(&users, Role::Read);
    ok(&s, "generatetoaddress", json!([2, addr])).await;
    assert_eq!(
        call_as(&s, &read, "gettxoutsetinfo", json!([])).await["result"]["height"],
        json!(2)
    );
    ok(&s, "generatetoaddress", json!([1, addr])).await;
    let r = call_as(&s, &read, "gettxoutsetinfo", json!([])).await;
    assert_eq!(r["result"]["height"], json!(3), "{r}");
    assert_eq!(r["result"], ok(&s, "gettxoutsetinfo", json!([])).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn long_polls_over_the_cap_hold_no_thread_and_are_answered_after_a_pause() {
    use std::time::Instant;
    let dir = tempfile::tempdir().expect("tmp");
    let config = NodeConfig::new(dir.path(), Network::Regtest);
    let limits = ServeLimits {
        max_longpolls: 1,
        longpoll_busy_wait: Duration::from_millis(300),
        ..ServeLimits::default()
    };
    let s = start_limited(dir, config, Auth::user_password("u", "p"), limits).await;
    let addr = Address::from_lock(&TestKey::new(2).lock(), Network::Regtest)
        .unwrap()
        .to_string();
    ok(&s, "generatetoaddress", json!([1, addr])).await;
    let id = ok(&s, "getblocktemplate", json!([])).await["longpollid"].clone();
    let first = spawn_call(&s, "getblocktemplate", &json!([{ "longpollid": id }]));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!first.is_finished(), "the first long-poll waits");
    // The second is over the cap: answered after the pause with the current template.
    let started = Instant::now();
    let second = spawn_call(&s, "getblocktemplate", &json!([{ "longpollid": id }]))
        .await
        .unwrap();
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(300) && took < Duration::from_secs(5),
        "{took:?}"
    );
    assert!(second["error"].is_null(), "{second}");
    assert_eq!(second["result"]["longpollid"], id);
    assert!(!first.is_finished(), "the first still waits");
    // A new block answers the first at once.
    ok(&s, "generatetoaddress", json!([1, addr])).await;
    let r = first.await.unwrap();
    assert_eq!(r["result"]["height"], json!(3), "{r}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_txout_proof_names_at_most_a_hundred_txids() {
    let s = start().await;
    let genesis = ok(&s, "getblockhash", json!([0])).await;
    let txids: Vec<String> = (0..=methods::MAX_TXOUTPROOF_TXIDS)
        .map(|i| format!("{i:064x}"))
        .collect();
    let r = call(&s, "gettxoutproof", json!([txids, genesis])).await;
    assert_eq!(r["error"]["code"], json!(error::INVALID_PARAMETER), "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("at most 100"),
        "{r}"
    );
    let dup = vec![format!("{:064x}", 1); 2];
    let r = call(&s, "gettxoutproof", json!([dup, genesis])).await;
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("duplicated"),
        "{r}"
    );
}

// Review finding L21 (round 2): failed logins are limited overall. Twenty wrong passwords a
// minute are checked (401); past that the answer is 429 at once, with Retry-After, whatever the
// password, so a guesser sending many requests at the same time learns nothing more. A
// credential that worked before still passes, so the services using the node keep working.
#[tokio::test(flavor = "multi_thread")]
async fn failed_logins_are_limited_and_a_working_credential_still_passes() {
    let s = start().await;
    assert_eq!(ok(&s, "getblockcount", json!([])).await, json!(0));
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"getblockcount","params":[]}"#;
    let json_ct = ("Content-Type", "application/json");
    // Thirty wrong passwords at the same time.
    let requests: Vec<String> = (0..30)
        .map(|i| {
            post_request(
                &s,
                &Auth::header_for("u", &format!("guess{i}")),
                &[json_ct],
                body,
            )
        })
        .collect();
    let addr = s.url.trim_start_matches("http://").to_owned();
    let statuses = tokio::task::spawn_blocking(move || {
        std::thread::scope(|scope| {
            let handles: Vec<_> = requests
                .iter()
                .map(|r| {
                    let addr = addr.clone();
                    scope.spawn(move || {
                        use std::io::{Read, Write};
                        let mut c = std::net::TcpStream::connect(addr).expect("connect");
                        c.write_all(r.as_bytes()).expect("write");
                        let mut out = String::new();
                        c.read_to_string(&mut out).expect("read");
                        out
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("thread"))
                .collect::<Vec<_>>()
        })
    })
    .await
    .unwrap();
    let free = usize::try_from(login_limit::SOURCE_FAILURES_PER_MINUTE).unwrap();
    let refused = statuses
        .iter()
        .filter(|a| a.starts_with("HTTP/1.1 401"))
        .count();
    let held: Vec<_> = statuses
        .iter()
        .filter(|a| a.starts_with("HTTP/1.1 429"))
        .collect();
    assert_eq!((refused, held.len()), (free, 30 - free), "{statuses:?}");
    assert!(
        held.iter()
            .all(|a| a.to_ascii_lowercase().contains("retry-after: ")),
        "{held:?}"
    );
    // Even the right password, in a header not seen to work before, waits now: no answer tells
    // a guess that is right from one that is wrong.
    let fresh = Auth::header_for("u", "p").replace("Basic ", "Basic  ");
    let (st, _, _) = raw(&s, post_request(&s, &fresh, &[json_ct], body)).await;
    assert_eq!(st, 429);
    // The credential that worked before passes.
    let (st, _, text) = raw(&s, post_request(&s, &s.auth, &[json_ct], body)).await;
    assert_eq!(st, 200, "{text}");
}

/// Send every request in `requests` at the same time, each on its own connection; the status
/// of each answer, in order.
async fn statuses_at_once(s: &Server, requests: Vec<String>) -> Vec<u16> {
    let addr = s.url.trim_start_matches("http://").to_owned();
    tokio::task::spawn_blocking(move || {
        std::thread::scope(|scope| {
            let handles: Vec<_> = requests
                .iter()
                .map(|r| {
                    let addr = addr.clone();
                    scope.spawn(move || {
                        use std::io::{Read, Write};
                        let mut c = std::net::TcpStream::connect(addr).expect("connect");
                        c.write_all(r.as_bytes()).expect("write");
                        let mut out = String::new();
                        c.read_to_string(&mut out).expect("read");
                        out.split(' ')
                            .nth(1)
                            .and_then(|s| s.parse().ok())
                            .expect("status")
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("thread"))
                .collect()
        })
    })
    .await
    .unwrap()
}

/// A request with no `Authorization` header at all, or a scheme other than `Basic`: a plain
/// 401 that spends nothing of the limit on failed logins. Thirty of them, then thirty wrong
/// cookies, and the node's random cookie, never used before, still gets in: anyone on the
/// machine can send requests, but nobody can lock the services that read the cookie out.
#[tokio::test(flavor = "multi_thread")]
async fn requests_without_a_login_spend_nothing_and_the_cookie_always_passes() {
    let dir = tempfile::tempdir().expect("tmp");
    let config = NodeConfig::new(dir.path(), Network::Regtest);
    let cookie_dir = tempfile::tempdir().expect("tmp");
    let auth = Auth::create_cookie(cookie_dir.path()).expect("cookie");
    let mut s = start_with_auth(dir, config, auth).await;
    s.auth = Auth::header_from_cookie(&cookie_dir.path().join(auth::COOKIE_FILE)).expect("read");
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"getblockcount","params":[]}"#;
    let host = s.url.trim_start_matches("http://").to_owned();
    let bare = |extra: &str| {
        format!(
            "POST / HTTP/1.1\r\nHost: {host}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    let mut requests: Vec<String> = (0..30).map(|_| bare("")).collect();
    requests.extend((0..5).map(|_| bare("Authorization: Bearer x\r\n")));
    requests.extend((0..5).map(|_| bare("Authorization: \r\n")));
    let answers = statuses_at_once(&s, requests).await;
    assert!(answers.iter().all(|st| *st == 401), "{answers:?}");
    // Thirty wrong cookies: twenty are checked, the rest wait.
    let wrong: Vec<String> = (0..30)
        .map(|i| {
            let h = Auth::header_for(auth::COOKIE_USER, &format!("guess{i}"));
            post_request(&s, &h, &[("Content-Type", "application/json")], body)
        })
        .collect();
    let answers = statuses_at_once(&s, wrong).await;
    let free = usize::try_from(login_limit::SOURCE_FAILURES_PER_MINUTE).unwrap();
    assert_eq!(
        (
            answers.iter().filter(|st| **st == 401).count(),
            answers.iter().filter(|st| **st == 429).count()
        ),
        (free, 30 - free),
        "{answers:?}"
    );
    // The cookie, never used before, passes all the same.
    let (st, _, text) = raw(
        &s,
        post_request(&s, &s.auth, &[("Content-Type", "application/json")], body),
    )
    .await;
    assert_eq!(st, 200, "{text}");
    assert!(text.contains("\"result\":0"), "{text}");
}

/// The limit still holds for passwords a person chose: with the bucket spent, even the right
/// `--rpcauth` password, never used before, waits (429), next to the random cookie. A generated
/// `--rpcauth` password (the form `lataris-cli rpcauth` makes) passes, like the cookie.
#[tokio::test(flavor = "multi_thread")]
async fn a_right_rpcauth_password_still_waits_once_the_limit_is_spent() {
    let dir = tempfile::tempdir().expect("tmp");
    let config = NodeConfig::new(dir.path(), Network::Regtest);
    let cookie_dir = tempfile::tempdir().expect("tmp");
    let password = "correct horse battery staple";
    let entry = auth::RpcAuthEntry::new("pool", Role::Mining, password).expect("user");
    let (generated, explorer) = auth::RpcAuthEntry::generate("explorer", Role::Read).expect("user");
    let auth = Auth::create_cookie(cookie_dir.path())
        .expect("cookie")
        .with_users(vec![entry, explorer])
        .expect("users");
    let s = start_with_auth(dir, config, auth).await;
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"getblockcount","params":[]}"#;
    let json_ct = ("Content-Type", "application/json");
    let wrong: Vec<String> = (0..30)
        .map(|i| {
            let h = Auth::header_for("pool", &format!("guess{i}"));
            post_request(&s, &h, &[json_ct], body)
        })
        .collect();
    let answers = statuses_at_once(&s, wrong).await;
    assert!(answers.contains(&429), "{answers:?}");
    let right = Auth::header_for("pool", password);
    let (st, head, _) = raw(&s, post_request(&s, &right, &[json_ct], body)).await;
    assert_eq!(st, 429);
    assert!(head.contains("retry-after: "), "{head}");
    // A wrong password of the generated form is not let through, and waits like any other.
    let wrong = Auth::header_for("explorer", &"0".repeat(64));
    let (st, _, _) = raw(&s, post_request(&s, &wrong, &[json_ct], body)).await;
    assert_eq!(st, 429);
    // The generated password, never used before, passes.
    let right = Auth::header_for("explorer", &generated);
    let (st, _, text) = raw(&s, post_request(&s, &right, &[json_ct], body)).await;
    assert_eq!(st, 200, "{text}");
}
