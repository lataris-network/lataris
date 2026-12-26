//! The pool against a real node and RPC server (regtest, in-process): a job reproduces a block
//! the node accepts; a pool block is accepted; stale and duplicate shares are refused over the
//! wire; connections that do not mine lose their slot; a block whose `submitblock` answer is lost
//! is still credited; `ltr-miner`'s pool mode mines through it. The node and the pool check
//! RandomX-LTR: this test binary installs the RandomX engine before any node, and computes shares'
//! proof-of-work hashes with it, under each job's key ([POW-2]).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use ltr_consensus::pow::{U256, hash_meets_target, hash_to_u256};
use ltr_consensus::testkit::{TestKey, sign_p2pqh, spend};
use ltr_crypto::{Hash256, Tag, merkle_node, tagged_hash};
use ltr_node::{Node, NodeConfig};
use ltr_pool::job::Template;
use ltr_pool::ledger::{Ledger, balances};
use ltr_pool::metrics::Metrics;
use ltr_pool::protocol::PROTOCOL;
use ltr_pool::protocol::parse_target_hex;
use ltr_pool::server::{Pool, PoolConfig, spawn_template_poller};
use ltr_primitives::encode::Encode;
use ltr_primitives::{Address, BlockHash, BlockHeader, Network, OutPoint};
use ltr_rpc::Auth;
use ltr_rpc::client::Client;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::Notify;

struct Server {
    url: String,
    node: Arc<Node>,
    _dir: tempfile::TempDir,
}

async fn start_node() -> Server {
    ltr_randomx::RandomxEngine::install(2).expect("the RandomX engine, before any node");
    let dir = tempfile::tempdir().expect("tmp");
    let node = Arc::new(Node::open(NodeConfig::new(dir.path(), Network::Regtest)).expect("node"));
    // The pool connects as `u`, a user with the `mining` role, as a deployment sets it up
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

impl Drop for Server {
    // Open getblocktemplate long-polls return at once, so the test runtime does not wait 60 s
    // for them at shutdown.
    fn drop(&mut self) {
        self.node.begin_shutdown();
    }
}

fn rpc(s: &Server) -> Arc<Client> {
    Arc::new(Client::with_user(&s.url, "u", "p", Duration::from_secs(90)))
}

fn addr(key: &TestKey, network: Network) -> String {
    Address::from_lock(&key.lock(), network)
        .unwrap()
        .to_string()
}

/// Spend the coinbase of block `height` (paid to `from`) to `to`, into the mempool.
fn pay(s: &Server, from: &TestKey, height: u32, to: &TestKey) {
    let cb = {
        let st = s.node.state();
        let hash = st.chain.block_hash(height).expect("height");
        st.chain
            .read_block(&hash)
            .expect("read")
            .expect("block")
            .txs[0]
            .clone()
    };
    let prev = cb.outputs[0].clone();
    let mut tx = spend(
        &[OutPoint::new(cb.txid(), 0)],
        vec![to.out(prev.value.units() - 100_000)],
    );
    sign_p2pqh(&mut tx, 0, from, &[prev], s.node.params().genesis_hash);
    s.node.submit_tx(tx).expect("accepted into the mempool");
}

async fn call(client: &Arc<Client>, method: &'static str, params: Vec<Value>) -> Value {
    let client = Arc::clone(client);
    tokio::task::spawn_blocking(move || client.call(method, &params))
        .await
        .unwrap()
        .unwrap_or_else(|e| panic!("{method}: {e}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_reproduces_a_block_the_node_accepts() {
    let s = start_node().await;
    let key = TestKey::new(1);
    s.node.generate(103, &key.lock(), 1_000_000).unwrap();
    // Three payments: the witness tree has four leaves, the branch two steps.
    for h in 1..=3 {
        pay(&s, &key, h, &TestKey::new(9));
    }
    let client = rpc(&s);
    let gbt = call(&client, "getblocktemplate", vec![]).await;
    assert_eq!(gbt["transactions"].as_array().unwrap().len(), 3);
    let pool_key = TestKey::new(2);
    let t = Template::from_gbt(&gbt, 1, Network::Regtest, &pool_key.lock(), b"/pool/").unwrap();
    assert_eq!(t.witness_branch.len(), 2);

    let (salt, en1, en2) = ([0, 0, 0, 9], [1, 2, 3, 4], [5, 6, 7, 8]);
    let time = t.cur_time.max(t.min_time);
    let nonce = (0..1000u64)
        .find(|&n| {
            hash_meets_target(
                &Hash256::from_bytes(
                    pow_under(&t.seed_hash, &t.header(&salt, &en1, &en2, time, n))
                        .to_be_bytes::<32>(),
                ),
                t.target,
            )
        })
        .expect("a regtest nonce");
    let block = t.block(&salt, &en1, &en2, time, nonce).unwrap();
    assert_eq!(
        block.hash(),
        t.header(&salt, &en1, &en2, time, nonce).hash()
    );
    assert_eq!(block.compute_merkle_root(), Some(block.header.merkle_root));
    assert_eq!(
        block.compute_witness_root(),
        Some(block.header.witness_root)
    );
    assert_eq!(block.txs.len(), 4);

    let answer = call(
        &client,
        "submitblock",
        vec![json!(hex::encode(block.encode()))],
    )
    .await;
    assert_eq!(
        answer,
        Value::Null,
        "the node takes the block as its new tip"
    );
    let st = s.node.state();
    assert_eq!(st.chain.height(), 104);
    assert_eq!(st.chain.block_hash(104), Some(block.hash()));
    assert!(st.mempool.is_empty(), "the three payments are confirmed");
}

struct PoolUnderTest {
    addr: SocketAddr,
    metrics_url: String,
    /// The operator's address as `ltr-pool` serves it: metrics, `/stats` and the dashboard, worker
    /// names hidden.
    base_url: String,
    /// The same with `--stats-worker-names`.
    named_url: String,
    pool: Arc<Pool>,
    _dir: tempfile::TempDir,
}

async fn start_pool(
    s: &Server,
    pool_key: &TestKey,
    cfg: impl FnOnce(&mut PoolConfig),
) -> PoolUnderTest {
    start_pool_submitting_to(s, rpc(s), pool_key, cfg).await
}

/// A pool that takes templates from `s` and submits blocks (and asks about them) through
/// `submit_node`.
async fn start_pool_submitting_to(
    s: &Server,
    submit_node: Arc<Client>,
    pool_key: &TestKey,
    cfg: impl FnOnce(&mut PoolConfig),
) -> PoolUnderTest {
    let node = rpc(s);
    let metrics = Arc::new(Metrics::default());
    let templates = spawn_template_poller(
        Arc::clone(&node),
        Network::Regtest,
        pool_key.lock(),
        b"/pool/".to_vec(),
        Arc::clone(&metrics),
    )
    .unwrap();
    let address = Address::from_lock(&pool_key.lock(), Network::Regtest).unwrap();
    let mut config = PoolConfig::new(address, Network::Regtest);
    // Scripted miners send shares as fast as the test runs and from one address: the share rate
    // and the per-address limit have tests of their own.
    config.max_submits_per_sec = 1_000_000;
    config.max_submits_per_sec_new = 1_000_000;
    config.max_per_ip = 32;
    cfg(&mut config);
    let dir = tempfile::tempdir().unwrap();
    let ledger = Ledger::open(&dir.path().join("ledger.jsonl"), 4).unwrap();
    let pool = Pool::new(config, templates, submit_node, ledger, Arc::clone(&metrics)).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(Arc::clone(&pool).serve(listener, std::future::pending()));
    let ml = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let metrics_url = format!("http://{}/metrics", ml.local_addr().unwrap());
    tokio::spawn(ltr_pool::metrics::serve(
        ml,
        Arc::clone(&metrics),
        std::future::pending(),
    ));
    let mut urls = Vec::new();
    for names in [false, true] {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        urls.push(format!("http://{}", l.local_addr().unwrap()));
        tokio::spawn(ltr_pool::stats::serve(
            l,
            Arc::clone(&metrics),
            Some(Arc::clone(&pool)),
            names,
            std::future::pending(),
        ));
    }
    let [base_url, named_url] = <[String; 2]>::try_from(urls).unwrap();
    PoolUnderTest {
        addr,
        metrics_url,
        base_url,
        named_url,
        pool,
        _dir: dir,
    }
}

/// A protocol client written from docs/POOL.md, for the tests.
struct Miner {
    rd: tokio::io::Lines<BufReader<OwnedReadHalf>>,
    wr: OwnedWriteHalf,
    next_id: u64,
    notes: Vec<Value>,
}

impl Miner {
    async fn connect(addr: SocketAddr) -> Self {
        Self::over(TcpStream::connect(addr).await.unwrap())
    }

    /// Connect from the local address `from` (a loopback address other than 127.0.0.1, on
    /// Linux).
    #[cfg(target_os = "linux")]
    async fn connect_from(from: &str, addr: SocketAddr) -> Self {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind(format!("{from}:0").parse().unwrap()).unwrap();
        Self::over(socket.connect(addr).await.unwrap())
    }

    fn over(stream: TcpStream) -> Self {
        let (rd, wr) = stream.into_split();
        Self {
            rd: BufReader::new(rd).lines(),
            wr,
            next_id: 1,
            notes: Vec::new(),
        }
    }

    async fn line(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(30), self.rd.next_line())
            .await
            .expect("the pool answers within 30 s")
            .unwrap()
            .expect("connection open");
        serde_json::from_str(&line).unwrap()
    }

    /// Send a request and return its response; notifications on the way are kept.
    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let line = json!({"id": id, "method": method, "params": params}).to_string() + "\n";
        self.wr.write_all(line.as_bytes()).await.unwrap();
        loop {
            let v = self.line().await;
            if v["id"] == json!(id) {
                return v;
            }
            self.notes.push(v);
        }
    }

    /// The next notification `method` (kept or new).
    async fn note(&mut self, method: &str) -> Value {
        if let Some(i) = self.notes.iter().position(|n| n["method"] == method) {
            return self.notes.remove(i)["params"].clone();
        }
        loop {
            let v = self.line().await;
            if v["method"] == method {
                return v["params"].clone();
            }
            self.notes.push(v);
        }
    }
}

fn code(response: &Value) -> i64 {
    response["error"]["code"]
        .as_i64()
        .unwrap_or_else(|| panic!("an error: {response}"))
}

/// RandomX-LTR of `header` under `seed` ([POW-3]), as a number ([CONV-3]).
fn pow_under(seed: &BlockHash, header: &BlockHeader) -> U256 {
    let engine = ltr_consensus::pow::engine().expect("engine");
    hash_to_u256(&engine.hash(seed, &header.to_bytes()).expect("hash"))
}

/// RandomX-LTR of `header` under the key `job` names ([POW-2]).
fn pow(job: &Value, header: &BlockHeader) -> U256 {
    let seed: BlockHash = job["seed_hash"].as_str().unwrap().parse().unwrap();
    pow_under(&seed, header)
}

/// The header for a job, rebuilt as docs/POOL.md §5 says.
fn header(job: &Value, en1: &[u8], en2: &[u8], time: u64, nonce: u64) -> BlockHeader {
    let mut cb = hex::decode(job["coinbase1"].as_str().unwrap()).unwrap();
    cb.extend_from_slice(en1);
    cb.extend_from_slice(en2);
    cb.extend(hex::decode(job["coinbase2"].as_str().unwrap()).unwrap());
    let witness_root = job["witness_branch"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b.as_str().unwrap().parse::<Hash256>().unwrap())
        .fold(tagged_hash(Tag::Wtxid, &cb), |acc, b| merkle_node(&acc, &b));
    BlockHeader {
        version: u32::try_from(job["version"].as_u64().unwrap()).unwrap(),
        prev_hash: job["prev"].as_str().unwrap().parse::<BlockHash>().unwrap(),
        merkle_root: job["merkle_root"].as_str().unwrap().parse().unwrap(),
        witness_root,
        time,
        bits: u32::from_str_radix(job["bits"].as_str().unwrap(), 16).unwrap(),
        nonce,
    }
}

fn submit(job: &Value, en2: &[u8], time: u64, nonce: u64) -> Value {
    json!({"job_id": job["job_id"], "extranonce2": hex::encode(en2), "time": time, "nonce": nonce})
}

async fn metrics_text(url: &str) -> String {
    let url = url.to_owned();
    tokio::task::spawn_blocking(move || {
        ureq::get(&url)
            .call()
            .unwrap()
            .body_mut()
            .read_to_string()
            .unwrap()
    })
    .await
    .unwrap()
}

/// `GET url`: status, content type, content security policy and body.
async fn fetch(url: &str) -> (u16, String, String, String) {
    let url = url.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut r = ureq::get(&url).call().unwrap();
        let header = |name: &str| {
            r.headers()
                .get(name)
                .map_or_else(String::new, |v| v.to_str().unwrap().to_owned())
        };
        let (ct, csp) = (header("content-type"), header("content-security-policy"));
        (
            r.status().as_u16(),
            ct,
            csp,
            r.body_mut().read_to_string().unwrap(),
        )
    })
    .await
    .unwrap()
}

async fn stats(base: &str) -> Value {
    let (status, ct, _, body) = fetch(&format!("{base}/stats")).await;
    assert_eq!((status, ct.as_str()), (200, "application/json"));
    serde_json::from_str(&body).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pool_block_is_accepted_and_bad_shares_are_refused() {
    let s = start_node().await;
    let pool_key = TestKey::new(3);
    let miner_key = TestKey::new(4);
    // Every hash is a share (work 1), so shares that are not blocks exist on regtest too.
    let p = start_pool(&s, &pool_key, |c| {
        c.fee_bps = 100;
        c.vardiff.start_work = 1;
        c.vardiff.min_work = 1;
        c.vardiff.retarget_secs = 3600;
    })
    .await;
    // The share windows count in whole minutes of the wall clock; a minute boundary between the shares
    // and the read of `/stats` (a slow run, or just bad luck) would move them out of the 1-minute window.
    // So the windows' clock stands still, half way through a minute, for the whole test.
    p.pool.metrics().set_clock(1_800_000_030);
    let mut m = Miner::connect(p.addr).await;

    // Order of the handshake.
    let r = m
        .call(
            "authorize",
            json!({"user": addr(&miner_key, Network::Regtest)}),
        )
        .await;
    assert_eq!(code(&r), 25, "authorize before subscribe");
    let r = m
        .call(
            "subscribe",
            json!({"agent": "test/1", "protocol": PROTOCOL}),
        )
        .await;
    let en1 = hex::decode(r["result"]["extranonce1"].as_str().unwrap()).unwrap();
    assert_eq!(en1.len(), 4);
    assert_eq!(r["result"]["extranonce2_size"], 4);
    assert_eq!(r["result"]["protocol"], "lataris-pool/2");
    let r = m
        .call("submit", submit(&json!({"job_id": "0"}), &[0; 4], 1, 1))
        .await;
    assert_eq!(code(&r), 24, "submit before authorize");
    let r = m
        .call(
            "authorize",
            json!({"user": addr(&miner_key, Network::Devnet)}),
        )
        .await;
    assert_eq!(code(&r), 29, "another network's address");
    let r = m
        .call(
            "authorize",
            json!({"user": addr(&miner_key, Network::Regtest), "worker": "rig-1"}),
        )
        .await;
    assert_eq!(r["result"], true, "{r}");
    let target = m.note("set_target").await;
    assert_eq!(
        parse_target_hex(target["target"].as_str().unwrap()),
        Some(U256::MAX)
    );
    let job = m.note("notify").await;
    assert_eq!(job["clean"], true);
    assert_eq!(job["height"], 1);
    let share_target = parse_target_hex(job["share_target"].as_str().unwrap()).unwrap();
    let block_target = parse_target_hex(job["target"].as_str().unwrap()).unwrap();
    assert_eq!(share_target, U256::MAX);
    let time = job["time"].as_u64().unwrap();
    let min_time = job["min_time"].as_u64().unwrap();
    let en2 = [0, 0, 0, 7];

    // Refused before any hashing.
    let r = m
        .call("submit", submit(&json!({"job_id": "nope"}), &en2, time, 0))
        .await;
    assert_eq!(code(&r), 21, "unknown job");
    let r = m.call("submit", submit(&job, &[1, 2, 3], time, 0)).await;
    assert_eq!(code(&r), 28, "short extranonce2");
    let r = m.call("submit", submit(&job, &en2, min_time - 1, 0)).await;
    assert_eq!(code(&r), 27, "time before min_time");
    let r = m.call("submit", submit(&job, &en2, time + 3600, 0)).await;
    assert_eq!(code(&r), 27, "time too far ahead");

    // A share that is not a block, then the same share again.
    let hash_of = |n: u64| pow(&job, &header(&job, &en1, &en2, time, n));
    let plain = (0..1000u64).find(|&n| hash_of(n) > block_target).unwrap();
    let r = m.call("submit", submit(&job, &en2, time, plain)).await;
    assert_eq!(r["result"], json!({"accepted": true, "block": null}), "{r}");
    let r = m.call("submit", submit(&job, &en2, time, plain)).await;
    assert_eq!(code(&r), 22, "duplicate");

    // A block.
    let win = (0..1000u64).find(|&n| hash_of(n) <= block_target).unwrap();
    let r = m.call("submit", submit(&job, &en2, time, win)).await;
    let hash = header(&job, &en1, &en2, time, win).hash();
    assert_eq!(r["result"]["block"]["result"], "accepted", "{r}");
    assert_eq!(r["result"]["block"]["hash"], hash.to_string());
    assert_eq!(s.node.state().chain.height(), 1);
    assert_eq!(s.node.state().chain.block_hash(1), Some(hash));

    // The next job is clean; the old one is stale.
    let next = m.note("notify").await;
    assert_eq!(
        (next["clean"].clone(), next["height"].clone()),
        (json!(true), json!(2))
    );
    let other = (0..1000u64).find(|&n| n != plain && n != win).unwrap();
    let r = m.call("submit", submit(&job, &en2, time, other)).await;
    assert_eq!(code(&r), 26, "stale");

    // The block pays the pool; the ledger owes the miner and the fee.
    let block = {
        let st = s.node.state();
        st.chain.read_block(&hash).unwrap().unwrap()
    };
    let cb = &block.txs[0];
    assert_eq!(cb.outputs[0].lock, pool_key.lock());
    // The tag, the job's salt (the end of its coinbase1), then the extranonces.
    let cb1 = hex::decode(job["coinbase1"].as_str().unwrap()).unwrap();
    let mut witness = b"/pool/".to_vec();
    witness.extend_from_slice(&cb1[cb1.len() - 4..]);
    witness.extend_from_slice(&en1);
    witness.extend_from_slice(&en2);
    assert_eq!(cb.inputs[0].witness.0, vec![witness]);
    let reward = cb.outputs[0].value.units();
    let fee = reward / 100;
    let (blocks, owed) = p.pool.with_blocks(|b| (b.to_vec(), balances(b)));
    assert_eq!(blocks.len(), 1);
    assert_eq!((blocks[0].height, blocks[0].reward), (1, reward));
    let want: BTreeMap<String, u64> = [
        (addr(&miner_key, Network::Regtest), reward - fee),
        (addr(&pool_key, Network::Regtest), fee),
    ]
    .into();
    assert_eq!(owed, want);

    let text = metrics_text(&p.metrics_url).await;
    for line in [
        "ltr_pool_blocks_accepted_total 1\n",
        "ltr_pool_shares_accepted_total 2\n",
        "ltr_pool_shares_rejected_total{reason=\"duplicate\"} 1\n",
        "ltr_pool_shares_rejected_total{reason=\"stale\"} 1\n",
        "ltr_pool_connections 1\n",
        "ltr_pool_workers 1\n",
    ] {
        assert!(text.contains(line), "{line} in\n{text}");
    }

    // `/stats` (docs/POOL.md §9) says the same, with no miner's address of any kind.
    let refused: u64 = text
        .lines()
        .filter(|l| l.starts_with("ltr_pool_shares_rejected_total{"))
        .map(|l| l.rsplit(' ').next().unwrap().parse::<u64>().unwrap())
        .sum();
    assert!(refused >= 2);
    let st = stats(&p.base_url).await;
    assert_eq!(st["network"], "regtest");
    assert_eq!(st["fee_bps"], 100);
    assert_eq!(st["shares"], json!({"accepted": 2, "rejected": refused}));
    assert_eq!(
        (&st["blocks"]["found"], &st["blocks"]["accepted"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(
        st["blocks"]["recent"],
        json!([{"height": 1, "hash": hash.to_string(), "time": blocks[0].time, "reward": reward}])
    );
    assert_eq!(st["job"]["height"], 2, "the current job is the next block");
    assert_eq!(st["job"]["prev_hash"], hash.to_string());
    assert_eq!(
        st["workers"],
        json!({"connected": 1, "names_shown": false, "names": null})
    );
    // Both shares were accepted within the last minute: every window holds them, at work 1 each.
    let windows = st["windows"].as_array().unwrap();
    assert_eq!(
        windows
            .iter()
            .map(|w| w["minutes"].clone())
            .collect::<Vec<_>>(),
        [json!(10), json!(1), json!(60)]
    );
    for w in windows {
        assert_eq!((&w["shares"], &w["work"]), (&json!(2), &json!("2")), "{w}");
        assert_eq!(w["estimate"], true);
    }
    assert_eq!(st["hashrate"], windows[0]);
    let body = st.to_string();
    for secret in [
        addr(&miner_key, Network::Regtest),
        addr(&pool_key, Network::Regtest),
        "127.0.0.1".to_owned(),
        "rig-1".to_owned(),
    ] {
        assert!(!body.contains(&secret), "{secret} in {body}");
    }
    // With --stats-worker-names, the names (and still no address).
    let named = stats(&p.named_url).await;
    assert_eq!(
        named["workers"],
        json!({"connected": 1, "names_shown": true, "names": [{"name": "rig-1", "connections": 1}]})
    );
    assert!(!named.to_string().contains("127.0.0.1"));

    // The dashboard: the page, its script and styles from this origin, under a strict policy.
    for (path, want) in [
        ("/", "text/html; charset=utf-8"),
        ("/dashboard.js", "text/javascript; charset=utf-8"),
        ("/dashboard.css", "text/css; charset=utf-8"),
    ] {
        let (status, ct, csp, body) = fetch(&format!("{}{path}", p.base_url)).await;
        assert_eq!((status, ct.as_str()), (200, want), "{path}");
        assert_eq!(csp, ltr_pool::stats::CSP, "{path}");
        assert_ne!(body, "", "{path}");
    }
    let (_, _, csp, _) = fetch(&p.metrics_url).await;
    assert_eq!(csp, ltr_pool::stats::CSP);

    // The miner leaves: no connected worker, and its name goes from the list.
    drop(m);
    let mut left = Value::Null;
    for _ in 0..100 {
        left = stats(&p.named_url).await;
        if left["workers"]["connected"] == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        left["workers"],
        json!({"connected": 0, "names_shown": true, "names": []})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stats_and_the_dashboard_refuse_an_address_that_is_not_loopback() {
    let l = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let r = ltr_pool::stats::serve(
        l,
        Arc::new(Metrics::default()),
        None,
        false,
        std::future::pending(),
    )
    .await;
    let e = r.unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    assert!(e.to_string().contains("not a loopback address"), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn connection_limits_and_oversized_lines() {
    let s = start_node().await;
    let p = start_pool(&s, &TestKey::new(5), |c| c.max_per_ip = 1).await;
    let mut first = Miner::connect(p.addr).await;
    let r = first.call("subscribe", json!({"protocol": PROTOCOL})).await;
    assert!(r["error"].is_null());
    // A second connection from the same address is closed at once.
    let mut second = Miner::connect(p.addr).await;
    let closed = tokio::time::timeout(Duration::from_secs(10), second.rd.next_line()).await;
    assert!(matches!(closed, Ok(Ok(None) | Err(_))), "{closed:?}");
    // A line over 4 KiB closes the connection.
    let long = format!(
        "{{\"id\":1,\"method\":\"subscribe\",\"params\":{{\"agent\":\"{}\"}}}}\n",
        "a".repeat(5000)
    );
    first.wr.write_all(long.as_bytes()).await.unwrap();
    let closed = tokio::time::timeout(Duration::from_secs(10), first.rd.next_line()).await;
    assert!(matches!(closed, Ok(Ok(None) | Err(_))), "{closed:?}");
}

/// Whether the pool closed `m`'s connection within `secs`.
async fn closed_within(m: &mut Miner, secs: u64) -> bool {
    tokio::time::timeout(Duration::from_secs(secs), async {
        while let Ok(Some(_)) = m.rd.next_line().await {}
    })
    .await
    .is_ok()
}

/// Subscribe and authorize `m` as `user`: its `extranonce1` and first job.
async fn sign_in(m: &mut Miner, user: &str) -> (Vec<u8>, Value) {
    let r = m.call("subscribe", json!({"protocol": PROTOCOL})).await;
    let en1 = hex::decode(r["result"]["extranonce1"].as_str().unwrap()).unwrap();
    assert!(m.call("authorize", json!({"user": user})).await["error"].is_null());
    (en1, m.note("notify").await)
}

/// A share for `job` that is not a block, so the tip stays (with every hash a share:
/// `start_work` 1); the pool's answer.
async fn mine_one(m: &mut Miner, en1: &[u8], job: &Value) -> Value {
    let block_target = parse_target_hex(job["target"].as_str().unwrap()).unwrap();
    let (en2, time) = ([0, 0, 0, 1], job["time"].as_u64().unwrap());
    let nonce = (0..1000u64)
        .find(|&n| pow(job, &header(job, en1, &en2, time, n)) > block_target)
        .unwrap();
    m.call("submit", submit(job, &en2, time, nonce)).await
}

// Review finding M12: a slot is not held by a connection that authorizes and never mines, even
// when it only sends empty lines or repeats `authorize`: the first share is due soon after
// authorizing, long before the idle timeout.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_without_accepted_shares_is_closed() {
    let s = start_node().await;
    let p = start_pool(&s, &TestKey::new(10), |c| {
        c.first_share_timeout = Duration::from_secs(2);
        c.vardiff.start_work = 1;
        c.vardiff.min_work = 1;
    })
    .await;
    assert_eq!(p.pool.config().idle_timeout, Duration::from_secs(600));
    let user = addr(&TestKey::new(11), Network::Regtest);
    let mut m = Miner::connect(p.addr).await;
    assert!(m.call("subscribe", json!({"protocol": PROTOCOL})).await["error"].is_null());
    assert!(m.call("authorize", json!({"user": user})).await["error"].is_null());
    let Miner { mut rd, mut wr, .. } = m;
    let keepalive = tokio::spawn(async move {
        for i in 0..40u32 {
            let line = if i % 2 == 0 {
                "\n".to_owned()
            } else {
                json!({"id": 100 + i, "method": "authorize", "params": {"user": user}}).to_string()
                    + "\n"
            };
            if wr.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });
    let start = Instant::now();
    let closed = tokio::time::timeout(Duration::from_secs(8), async {
        while let Ok(Some(_)) = rd.next_line().await {}
    })
    .await;
    assert!(closed.is_ok(), "the connection stayed open for 8 s");
    assert!(start.elapsed() >= Duration::from_millis(1500));
    keepalive.abort();

    // A connection that mined keeps its slot past the first-share deadline, until the idle
    // timeout.
    let p = start_pool(&s, &TestKey::new(12), |c| {
        c.first_share_timeout = Duration::from_secs(1);
        c.idle_timeout = Duration::from_secs(4);
        c.vardiff.start_work = 1;
        c.vardiff.min_work = 1;
        c.vardiff.retarget_secs = 3600;
    })
    .await;
    let mut m = Miner::connect(p.addr).await;
    let (en1, job) = sign_in(&mut m, &addr(&TestKey::new(13), Network::Regtest)).await;
    assert_eq!(
        mine_one(&mut m, &en1, &job).await["result"]["accepted"],
        true
    );
    let start = Instant::now();
    assert!(
        closed_within(&mut m, 10).await,
        "closed after the idle timeout"
    );
    assert!(
        start.elapsed() >= Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
}

// Review finding NR1: a miner faster than its share target reaches the per-tip share cap. Those
// shares met their target: they are refused without counting as errors, so the miner stays
// connected (here vardiff cannot raise the target: `max_work` 1, every hash a share).
#[tokio::test(flavor = "multi_thread")]
async fn a_miner_over_the_share_cap_is_not_disconnected() {
    let s = start_node().await;
    let p = start_pool(&s, &TestKey::new(14), |c| {
        c.vardiff.start_work = 1;
        c.vardiff.min_work = 1;
        c.vardiff.max_work = 1;
        c.max_errors = 5;
    })
    .await;
    let mut m = Miner::connect(p.addr).await;
    let (en1, job) = sign_in(&mut m, &addr(&TestKey::new(15), Network::Regtest)).await;
    let block_target = parse_target_hex(job["target"].as_str().unwrap()).unwrap();
    let (en2, time) = ([0, 0, 0, 2], job["time"].as_u64().unwrap());
    let cap = ltr_pool::share::MAX_SHARES_PER_TIP;
    let mut nonce = 0u64;
    let (mut accepted, mut refused) = (0usize, 0usize);
    while accepted + refused < cap + 3 * 5 {
        // A share that is not a block, so the tip (and its count) stays.
        while pow(&job, &header(&job, &en1, &en2, time, nonce)) <= block_target {
            nonce += 1;
        }
        let r = m.call("submit", submit(&job, &en2, time, nonce)).await;
        nonce += 1;
        if r["result"]["accepted"] == true {
            accepted += 1;
        } else {
            assert!(
                r["error"]["message"]
                    .as_str()
                    .is_some_and(|t| t.contains("too many shares")),
                "{r}"
            );
            refused += 1;
        }
    }
    assert_eq!((accepted, refused), (cap, 15));
    // Still connected, and still answered: a bad share is refused as before.
    let r = m.call("submit", submit(&job, &[1, 2, 3], time, 0)).await;
    assert!(r["error"].is_object(), "{r}");
    assert!(
        !closed_within(&mut m, 1).await,
        "the pool closed the connection"
    );
}

// A miner whose line broke without a word connects again while the pool still holds the old connection.
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_connection_gives_its_place_to_a_new_one_from_its_address() {
    let s = start_node().await;
    let p = start_pool(&s, &TestKey::new(14), |c| {
        c.max_per_ip = 2;
        c.silent_after = Duration::from_secs(3);
        c.vardiff.start_work = 1;
        c.vardiff.min_work = 1;
        c.vardiff.retarget_secs = 3600;
    })
    .await;
    let user = addr(&TestKey::new(15), Network::Regtest);
    let mut silent = Miner::connect(p.addr).await;
    let mut heard = Miner::connect(p.addr).await;
    for m in [&mut silent, &mut heard] {
        let (en1, job) = sign_in(m, &user).await;
        assert_eq!(mine_one(m, &en1, &job).await["result"]["accepted"], true);
    }
    // Both were heard from just now: the address has its share of the connections.
    let mut early = Miner::connect(p.addr).await;
    assert!(closed_within(&mut early, 10).await);
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let r = heard.call("authorize", json!({"user": user})).await;
        assert_eq!(r["result"], true);
    }
    let mut again = Miner::connect(p.addr).await;
    let r = again.call("subscribe", json!({"protocol": PROTOCOL})).await;
    assert!(r["error"].is_null(), "{r}");
    assert!(closed_within(&mut silent, 10).await);
    // One place was made, by the one that had said nothing.
    let mut more = Miner::connect(p.addr).await;
    assert!(closed_within(&mut more, 10).await);
    let r = heard.call("authorize", json!({"user": user})).await;
    assert_eq!(r["result"], true);
}

// An accepted share lowers the count by one.
#[tokio::test(flavor = "multi_thread")]
async fn shares_below_the_target_add_up_across_good_ones() {
    let s = start_node().await;
    let p = start_pool(&s, &TestKey::new(14), |c| {
        // Harder than a block, so the share target is the block target, which half of all hashes miss.
        c.vardiff.start_work = 4;
        c.vardiff.min_work = 4;
        c.vardiff.retarget_secs = 3600;
        c.max_errors = 5;
    })
    .await;
    let mut m = Miner::connect(p.addr).await;
    let (en1, mut job) = sign_in(&mut m, &addr(&TestKey::new(15), Network::Regtest)).await;
    let mut sent = 0;
    // Three misses and a good share, repeated.
    'rounds: for _ in 0..10 {
        let target = parse_target_hex(job["share_target"].as_str().unwrap()).unwrap();
        let (en2, time) = ([0, 0, 0, 2], job["time"].as_u64().unwrap());
        let mut nonces = 0..u64::MAX;
        for good in [false, false, false, true] {
            let nonce = nonces
                .find(|n| (pow(&job, &header(&job, &en1, &en2, time, *n)) <= target) == good)
                .unwrap();
            let r = m.call("submit", submit(&job, &en2, time, nonce)).await;
            sent += 1;
            if good {
                assert_eq!(r["result"]["accepted"], true, "{r}");
            } else {
                assert_eq!(code(&r), 23, "{r}");
                if sent == 7 {
                    break 'rounds;
                }
            }
        }
        // The good one was a block: the next job is on it.
        let old = job["prev"].clone();
        while job["prev"] == old {
            job = m.note("notify").await;
        }
    }
    assert_eq!(sent, 7, "3 misses, 1 taken back, 3 more");
    assert!(
        closed_within(&mut m, 5).await,
        "five misses beyond the good shares"
    );
}

/// Sends shares that miss their target on `m` until the pool closes it, at most `most`; how many it hashed.
#[cfg(target_os = "linux")]
async fn misses(m: &mut Miner, en1: &[u8], job: &Value, from: &mut u64, most: u32) -> u32 {
    let target = parse_target_hex(job["share_target"].as_str().unwrap()).unwrap();
    let (en2, time) = ([0, 0, 0, 2], job["time"].as_u64().unwrap());
    let mut hashed = 0;
    for _ in 0..most {
        let nonce = (*from..*from + 10_000)
            .find(|n| pow(job, &header(job, en1, &en2, time, *n)) > target)
            .unwrap();
        *from = nonce + 1;
        let r = m.call("submit", submit(job, &en2, time, nonce)).await;
        match code(&r) {
            23 => hashed += 1,
            // Refused before it was hashed.
            31 => return hashed,
            other => panic!("code {other}: {r}"),
        }
    }
    hashed
}

// Connecting again does not clear the count of shares that missed their target.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn misses_add_up_across_the_connections_of_a_subnet() {
    let s = start_node().await;
    let p = start_pool(&s, &TestKey::new(14), |c| {
        c.vardiff.start_work = 4;
        c.vardiff.min_work = 4;
        c.vardiff.retarget_secs = 3600;
        c.max_errors = 5;
        c.max_submits_per_sec_new = 100;
    })
    .await;
    let user = addr(&TestKey::new(15), Network::Regtest);
    // One that has mined is not judged by its neighbours.
    let mut good = Miner::connect_from("127.0.0.9", p.addr).await;
    let (en1, job) = sign_in(&mut good, &user).await;
    let target = parse_target_hex(job["share_target"].as_str().unwrap()).unwrap();
    let (en2, time) = ([0, 0, 0, 2], job["time"].as_u64().unwrap());
    let nonce = (0..10_000)
        .find(|n| pow(&job, &header(&job, &en1, &en2, time, *n)) <= target)
        .unwrap();
    let r = good.call("submit", submit(&job, &en2, time, nonce)).await;
    assert_eq!(r["result"]["accepted"], true, "{r}");
    // Four misses a connection, one below what closes it, from two addresses of the subnet.
    let (mut hashed, mut nonce, start) = (0, 0, Instant::now());
    for n in 0..12 {
        let from = ["127.0.0.1", "127.0.0.2"][n % 2];
        let mut m = Miner::connect_from(from, p.addr).await;
        let (en1, job) = sign_in(&mut m, &user).await;
        hashed += misses(&mut m, &en1, &job, &mut nonce, 4).await;
    }
    // Four times what one connection may miss, and one more for every 10 seconds that this took.
    let most = 20 + 1 + start.elapsed().as_secs() / 10;
    assert!(
        u64::from(hashed) <= most,
        "{hashed} of 48 shares were hashed, not {most}"
    );
    // Another subnet is not touched by it.
    let mut m = Miner::connect_from("127.0.1.1", p.addr).await;
    let (en1, job) = sign_in(&mut m, &user).await;
    assert_eq!(misses(&mut m, &en1, &job, &mut nonce, 2).await, 2);
    let r = good.call("authorize", json!({"user": user})).await;
    assert_eq!(r["result"], true, "{r}");
}

// Review finding M12: one IPv4 /24 (or IPv6 /48) holds at most `max_per_subnet` connections,
// whatever the number of its addresses.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn one_subnet_holds_at_most_its_share_of_the_slots() {
    let s = start_node().await;
    let p = start_pool(&s, &TestKey::new(14), |c| c.max_per_subnet = 2).await;
    let mut first = Miner::connect_from("127.0.0.1", p.addr).await;
    let mut second = Miner::connect_from("127.0.0.2", p.addr).await;
    assert!(first.call("subscribe", json!({"protocol": PROTOCOL})).await["error"].is_null());
    assert!(
        second
            .call("subscribe", json!({"protocol": PROTOCOL}))
            .await["error"]
            .is_null()
    );
    // A third address of the same /24 is closed at once.
    let mut third = Miner::connect_from("127.0.0.3", p.addr).await;
    assert!(closed_within(&mut third, 10).await);
    // The first two are still served.
    assert!(first.call("subscribe", json!({"protocol": PROTOCOL})).await["error"].is_null());
    assert!(
        second
            .call("subscribe", json!({"protocol": PROTOCOL}))
            .await["error"]
            .is_null()
    );
    let text = metrics_text(&p.metrics_url).await;
    assert!(
        text.contains("ltr_pool_connections_refused_total 1\n"),
        "{text}"
    );
}

// Review finding M12: when the pool is full, a new connection takes the slot of one that has not
// mined; connections that mine keep theirs.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_pool_makes_room_by_closing_a_connection_that_does_not_mine() {
    let s = start_node().await;
    let p = start_pool(&s, &TestKey::new(15), |c| {
        c.max_connections = 2;
        c.vardiff.start_work = 1;
        c.vardiff.min_work = 1;
        c.vardiff.retarget_secs = 3600;
    })
    .await;
    let user = addr(&TestKey::new(16), Network::Regtest);
    let mut miner = Miner::connect(p.addr).await;
    let (en1, job) = sign_in(&mut miner, &user).await;
    assert_eq!(
        mine_one(&mut miner, &en1, &job).await["result"]["accepted"],
        true
    );

    let mut idle = Miner::connect(p.addr).await;
    assert!(idle.call("subscribe", json!({"protocol": PROTOCOL})).await["error"].is_null());
    // Full: the next connection is served, and the one that never mined is closed.
    let mut next = Miner::connect(p.addr).await;
    assert!(next.call("subscribe", json!({"protocol": PROTOCOL})).await["error"].is_null());
    assert!(
        closed_within(&mut idle, 10).await,
        "the idle connection kept its slot"
    );
    // Once every connection has mined, a new one is refused.
    let (en1, job) = sign_in(&mut next, &user).await;
    assert_eq!(
        mine_one(&mut next, &en1, &job).await["result"]["accepted"],
        true
    );
    let mut late = Miner::connect(p.addr).await;
    assert!(closed_within(&mut late, 10).await, "a miner lost its slot");
    assert!(miner.call("subscribe", json!({"protocol": PROTOCOL})).await["error"].is_null());
    assert!(next.call("subscribe", json!({"protocol": PROTOCOL})).await["error"].is_null());
    let text = metrics_text(&p.metrics_url).await;
    assert!(
        text.contains("ltr_pool_connections_evicted_total 1\n"),
        "{text}"
    );
    assert!(text.contains("ltr_pool_connections 2\n"), "{text}");
}

/// A node in front of `s` whose `submitblock` hands the block to `s` at once but answers only
/// after `delay`: past the pool's timeout, the answer is lost.
async fn node_with_a_slow_submitblock(s: &Server, delay: Duration) -> String {
    let real = rpc(s);
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |body: axum::body::Bytes| {
            let real = Arc::clone(&real);
            async move {
                let req: Value = serde_json::from_slice(&body).unwrap();
                let method = req["method"].as_str().unwrap().to_owned();
                let params = req["params"].as_array().cloned().unwrap_or_default();
                let slow = method == "submitblock";
                let answer = tokio::task::spawn_blocking(move || real.call(&method, &params))
                    .await
                    .unwrap();
                if slow {
                    tokio::time::sleep(delay).await;
                }
                axum::Json(match answer {
                    Ok(v) => json!({"jsonrpc": "2.0", "id": req["id"], "result": v}),
                    Err(ltr_rpc::client::ClientError::Rpc { code, message }) => json!({
                        "jsonrpc": "2.0", "id": req["id"],
                        "error": {"code": code, "message": message},
                    }),
                    Err(e) => panic!("{e}"),
                })
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

// Review finding L30: a block the node took is credited even when the answer to `submitblock`
// never reached the pool (a timeout).
#[tokio::test(flavor = "multi_thread")]
async fn a_block_whose_submitblock_answer_is_lost_is_still_credited() {
    let s = start_node().await;
    let url = node_with_a_slow_submitblock(&s, Duration::from_secs(4)).await;
    // The pool waits 1 s for the node's answer.
    let submit_node = Arc::new(Client::with_user(&url, "u", "p", Duration::from_secs(1)));
    let pool_key = TestKey::new(17);
    let miner_key = TestKey::new(18);
    let p = start_pool_submitting_to(&s, submit_node, &pool_key, |c| {
        c.vardiff.start_work = 1;
        c.vardiff.min_work = 1;
        c.vardiff.retarget_secs = 3600;
    })
    .await;
    let mut m = Miner::connect(p.addr).await;
    let r = m.call("subscribe", json!({"protocol": PROTOCOL})).await;
    let en1 = hex::decode(r["result"]["extranonce1"].as_str().unwrap()).unwrap();
    assert!(
        m.call(
            "authorize",
            json!({"user": addr(&miner_key, Network::Regtest)})
        )
        .await["error"]
            .is_null()
    );
    let job = m.note("notify").await;
    let block_target = parse_target_hex(job["target"].as_str().unwrap()).unwrap();
    let (en2, time) = ([0, 0, 0, 3], job["time"].as_u64().unwrap());
    let win = (0..1000u64)
        .find(|&n| pow(&job, &header(&job, &en1, &en2, time, n)) <= block_target)
        .unwrap();
    let r = m.call("submit", submit(&job, &en2, time, win)).await;
    let hash = header(&job, &en1, &en2, time, win).hash();
    let result = r["result"]["block"]["result"].as_str().unwrap_or_default();
    assert!(result.starts_with("node error"), "{r}");
    assert_eq!(
        s.node.state().chain.block_hash(1),
        Some(hash),
        "the node took it"
    );
    // The pool asks the node and records the block.
    let mut blocks = Vec::new();
    for _ in 0..150 {
        blocks = p.pool.with_blocks(<[_]>::to_vec);
        if !blocks.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(blocks.len(), 1, "the block was never credited");
    assert_eq!(blocks[0].hash, hash.to_string());
    let reward = s.node.state().chain.read_block(&hash).unwrap().unwrap().txs[0].outputs[0]
        .value
        .units();
    let want: BTreeMap<String, u64> = [(addr(&miner_key, Network::Regtest), reward)].into();
    assert_eq!(balances(&blocks), want);
    let text = metrics_text(&p.metrics_url).await;
    assert!(
        text.contains("ltr_pool_blocks_accepted_total 1\n"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn ltr_miner_mines_through_the_pool() {
    let s = start_node().await;
    let pool_key = TestKey::new(6);
    let miner_key = TestKey::new(7);
    let p = start_pool(&s, &pool_key, |_| {}).await;
    let config = ltr_miner::pool::PoolConfig {
        pool: p.addr.to_string(),
        user: addr(&miner_key, Network::Regtest),
        worker: "cpu".into(),
        threads: 2,
        max_shares: 4,
        stats_every: Duration::from_secs(1),
        roll_after: 1 << 32,
        mode: ltr_miner::hasher::Mode::Light,
        large_pages: false,
    };
    let summary = tokio::task::spawn_blocking(move || {
        ltr_miner::pool::run(&config, &Arc::new(AtomicBool::new(false)))
    })
    .await
    .unwrap()
    .unwrap();
    assert!(summary.accepted >= 4, "{summary:?}");
    assert!(summary.blocks >= 1, "{summary:?}");
    assert_eq!(summary.connections, 1);

    // Every block the node took is in the ledger, paid to the pool, owed to the miner.
    let height = s.node.state().chain.height();
    assert!(height >= 1);
    let (blocks, owed) = p.pool.with_blocks(|b| (b.to_vec(), balances(b)));
    assert_eq!(u32::try_from(blocks.len()).unwrap(), height);
    let total: u64 = blocks.iter().map(|b| b.reward).sum();
    let want: BTreeMap<String, u64> = [(addr(&miner_key, Network::Regtest), total)].into();
    assert_eq!(owed, want);
    let st = s.node.state();
    for h in 1..=height {
        let block = st
            .chain
            .read_block(&st.chain.block_hash(h).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(block.txs[0].outputs[0].lock, pool_key.lock(), "height {h}");
    }
}

// The refused-authorization path: the miner gives up instead of reconnecting.
#[tokio::test(flavor = "multi_thread")]
async fn ltr_miner_stops_when_the_pool_refuses_its_address() {
    let s = start_node().await;
    let p = start_pool(&s, &TestKey::new(8), |_| {}).await;
    let config = ltr_miner::pool::PoolConfig {
        pool: p.addr.to_string(),
        user: addr(&TestKey::new(9), Network::Devnet),
        worker: String::new(),
        threads: 1,
        max_shares: 1,
        stats_every: Duration::from_secs(60),
        roll_after: 1 << 32,
        mode: ltr_miner::hasher::Mode::Light,
        large_pages: false,
    };
    let r = tokio::task::spawn_blocking(move || {
        ltr_miner::pool::run(&config, &Arc::new(AtomicBool::new(false)))
    })
    .await
    .unwrap();
    assert!(r.unwrap_err().contains("refused authorization"));
}

// Protocol v2 (RandomX-LTR): a miner that does not ask for it would hash with the wrong algorithm.
#[tokio::test(flavor = "multi_thread")]
async fn a_miner_that_does_not_ask_for_version_2_is_refused_at_subscribe() {
    let s = start_node().await;
    let p = start_pool(&s, &TestKey::new(11), |_| {}).await;
    let mut m = Miner::connect(p.addr).await;
    let r = m.call("subscribe", json!({"agent": "old/1"})).await;
    assert_eq!(code(&r), 30, "no version asked for");
    let r = m
        .call("subscribe", json!({"protocol": "lataris-pool/1"}))
        .await;
    assert_eq!(code(&r), 30, "version 1");
    let r = m.call("subscribe", json!({"protocol": PROTOCOL})).await;
    assert!(r["error"].is_null(), "{r}");
    assert_eq!(r["result"]["protocol"], PROTOCOL);
}

// docs/POOL.md §6: each share costs the pool a RandomX hash, so a connection may send one a second
// until a share of it is accepted, four a second after.
#[tokio::test(flavor = "multi_thread")]
async fn shares_over_the_rate_are_refused_before_they_are_hashed() {
    let s = start_node().await;
    let p = start_pool(&s, &TestKey::new(12), |c| {
        c.max_submits_per_sec = 4;
        c.max_submits_per_sec_new = 1;
        c.vardiff.start_work = 1;
        c.vardiff.min_work = 1;
    })
    .await;
    let mut m = Miner::connect(p.addr).await;
    let (en1, job) = sign_in(&mut m, &addr(&TestKey::new(13), Network::Regtest)).await;
    let r = mine_one(&mut m, &en1, &job).await;
    assert_eq!(r["result"]["accepted"], true, "{r}");
    // The second share in the same second, before the first was accepted, would have been refused;
    // now the connection has mined: four a second.
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    let (en2, time) = ([0, 0, 0, 2], job["time"].as_u64().unwrap());
    let mut codes = Vec::new();
    for n in 0..5u64 {
        let r = m.call("submit", submit(&job, &en2, time, 10_000 + n)).await;
        codes.push(r["error"]["code"].as_i64());
    }
    assert!(codes[..4].iter().all(|c| *c != Some(31)), "{codes:?}");
    assert_eq!(codes[4], Some(31), "the fifth share in a second");
    // A new connection, with no accepted share yet, gets one a second (an unknown job id counts too).
    let mut fresh = Miner::connect(p.addr).await;
    let (_, job2) = sign_in(&mut fresh, &addr(&TestKey::new(14), Network::Regtest)).await;
    let t2 = job2["time"].as_u64().unwrap();
    let r = fresh
        .call(
            "submit",
            submit(&json!({"job_id": "nope"}), &[0, 0, 0, 3], t2, 1),
        )
        .await;
    assert_eq!(code(&r), 21, "{r}");
    let r = fresh
        .call("submit", submit(&job2, &[0, 0, 0, 3], t2, 2))
        .await;
    assert_eq!(code(&r), 31, "{r}");
}
