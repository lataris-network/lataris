//! `ltr-miner --p2pool` against a real node and RPC server (regtest, in-process), as a program: what it refuses, what it
//! mines, how it ends and goes on, what it does while the node is away, and that two of them share one pool. Every proof of work is RandomX-LTR in light
//! mode, and on regtest every share is a main block.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{BufRead, BufReader, Read};
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ltr_consensus::testkit::TestKey;
use ltr_node::{Node, NodeConfig};
use ltr_primitives::{Address, Block, Network, OutputLock};
use ltr_rpc::Auth;
use ltr_rpc::auth::RpcAuthEntry;
use tokio::runtime::Runtime;
use tokio::sync::Notify;

/// Far more than anything here takes.
const LONG: Duration = Duration::from_secs(120);

/// A node of `network` with nothing but an RPC server, whose user `u` has the role a miner needs.
struct Server {
    node: Arc<Node>,
    auth: Arc<Auth>,
    addr: SocketAddr,
    /// `None` while it is away.
    serving: Option<Runtime>,
    dir: tempfile::TempDir,
}

impl Server {
    fn start(network: Network) -> Self {
        // The tests of this file share the process, and so the engine.
        let _ = ltr_randomx::RandomxEngine::install(1);
        let dir = tempfile::tempdir().expect("tmp");
        let config = NodeConfig::new(dir.path().join("node"), network);
        let node = Arc::new(Node::open(config).expect("node"));
        let user = RpcAuthEntry::new("u", ltr_rpc::Role::Mining, "p").expect("user");
        let auth = Auth::user_password("admin", "admin-only").with_users(vec![user]);
        let mut server = Self {
            node,
            auth: Arc::new(auth.expect("users")),
            addr: "127.0.0.1:0".parse().unwrap(),
            serving: None,
            dir,
        };
        server.come_back();
        server
    }

    /// Answer again, where it did before.
    fn come_back(&mut self) {
        let runtime = Runtime::new().unwrap();
        let (node, auth) = (Arc::clone(&self.node), Arc::clone(&self.auth));
        let app = ltr_rpc::router(node, None, auth, Arc::new(Notify::new()));
        let listener = runtime.block_on(tokio::net::TcpListener::bind(self.addr));
        let listener = listener.unwrap();
        self.addr = listener.local_addr().unwrap();
        runtime.spawn(async move { axum::serve(listener, app).await });
        self.serving = Some(runtime);
    }

    /// Answer nobody, and end every connection.
    fn go_away(&mut self) {
        self.serving.take().unwrap().shutdown_background();
    }

    fn height(&self) -> u32 {
        self.node.state().chain.height()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if self.serving.is_some() {
            self.go_away();
        }
    }
}

fn payee(n: u8) -> OutputLock {
    TestKey::new(n).lock()
}

fn miner(network: &str, address: &str, more: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_ltr-miner"));
    c.args(["--p2pool", "--network", network, "--address", address]);
    c.args(["--threads", "1", "--mode", "light"]).args(more);
    // Nothing of the machine's own settings.
    for name in ["LTR_DATADIR", "LTR_NODE_URL", "LTR_NODE_COOKIE", "LTR_LOG"] {
        c.env_remove(name);
    }
    c
}

/// The miner of `payee(n)` beside `s`, with its share chain in `dir`.
fn miner_at(s: &Server, n: u8, dir: &Path, more: &[&str]) -> Command {
    let to = Address::from_lock(&payee(n), Network::Regtest).unwrap();
    let mut c = miner("regtest", &to.to_string(), more);
    c.arg("--p2pool-dir").arg(dir);
    c.arg("--node-url").arg(format!("http://{}/", s.addr));
    c.args(["--node-rpcuser", "u", "--node-rpcpassword", "p"]);
    c
}

/// A miner that runs, and what it has said. None outlives its test.
struct Running {
    child: Child,
    log: Arc<Mutex<String>>,
    readers: Vec<JoinHandle<()>>,
}

impl Running {
    fn new(mut c: Command) -> Self {
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().expect("run ltr-miner");
        let log = Arc::new(Mutex::new(String::new()));
        let read = |from: Box<dyn Read + Send>| {
            let to = Arc::clone(&log);
            std::thread::spawn(move || {
                for line in BufReader::new(from).lines().map_while(Result::ok) {
                    let mut log = to.lock().unwrap();
                    log.push_str(&line);
                    log.push('\n');
                }
            })
        };
        let readers = vec![
            read(Box::new(child.stdout.take().unwrap())),
            read(Box::new(child.stderr.take().unwrap())),
        ];
        Self {
            child,
            log,
            readers,
        }
    }

    /// Wait until it has ended, `most` at most: whether it ended well.
    fn ends(&mut self, most: Duration) -> bool {
        let end = Instant::now() + most;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < end, "it goes on: {}", self.log());
            std::thread::sleep(Duration::from_millis(20));
        };
        for r in self.readers.drain(..) {
            r.join().unwrap();
        }
        status.success()
    }

    fn log(&self) -> String {
        self.log.lock().unwrap().clone()
    }

    /// Wait until it says something of which `find` makes a value.
    fn says<T>(&mut self, find: impl Fn(&str) -> Option<T>) -> T {
        let end = Instant::now() + LONG;
        loop {
            if let Some(t) = find(&self.log()) {
                return t;
            }
            let ended = self.child.try_wait().unwrap();
            assert!(ended.is_none() && Instant::now() < end, "{}", self.log());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// What the miner with this directory says about itself, if it has said anything.
fn status(dir: &Path) -> Option<serde_json::Value> {
    let bytes = std::fs::read(dir.join("status.json")).ok()?;
    Some(serde_json::from_slice(&bytes).expect("whole"))
}

/// Whether `c` ends well, and what it says.
fn result(c: Command) -> (bool, String) {
    let mut m = Running::new(c);
    (m.ends(LONG), m.log())
}

#[cfg(unix)]
fn terminate(m: &Running) {
    let pid = m.child.id().to_string();
    let told = Command::new("kill").args(["-TERM", &pid]).status();
    assert!(told.unwrap().success());
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The coinbase outputs of the block at `height`.
fn paid(node: &Node, height: u32) -> Vec<(OutputLock, u64)> {
    let st = node.state();
    let id = st.chain.block_hash(height).unwrap();
    let block: Block = st.chain.read_block(&id).unwrap().unwrap();
    let outputs = block.txs[0].outputs.iter();
    outputs.map(|o| (o.lock.clone(), o.value.units())).collect()
}

#[test]
fn it_is_refused_on_main_and_for_an_address_of_another_network_before_anything_starts() {
    let dir = tempfile::tempdir().unwrap();
    let shares = dir.path().join("shares");
    let to = |network| {
        let address = Address::from_lock(&payee(1), network).unwrap();
        address.to_string()
    };
    for (network, address, why) in [
        ("main", to(Network::Main), "test network and regtest only"),
        ("testnet", to(Network::Regtest), "invalid --address"),
        ("regtest", to(Network::Main), "invalid --address"),
    ] {
        let mut c = miner(network, &address, &["--node-url", "http://127.0.0.1:9/"]);
        c.arg("--p2pool-dir").arg(&shares);
        let (well, said) = result(c);
        assert!(!well && said.contains(why), "{network}: {said}");
        assert!(!shares.exists(), "{network}");
    }
    // It is one of three ways to mine, and its options belong to it.
    let here = to(Network::Regtest);
    let pool = ["--pool", "127.0.0.1:9", "--user", &here];
    let (_, said) = result(miner("regtest", &here, &pool));
    assert!(said.contains("cannot be used with"), "{said}");
    let mut solo = Command::new(env!("CARGO_BIN_EXE_ltr-miner"));
    solo.args(["--address", &here, "--p2pool-peer", "127.0.0.1"]);
    assert!(result(solo).1.contains("--p2pool"));
}

#[test]
fn it_mines_blocks_through_the_share_chain_and_goes_on_after_a_restart() {
    let s = Server::start(Network::Regtest);
    let shares = s.dir.path().join("a/shares");
    let run = |more: &[&str]| {
        let (well, said) = result(miner_at(&s, 1, &shares, more));
        assert!(well, "{said}");
        said
    };
    let first = run(&["--blocks", "3"]);
    assert!(first.contains("accepted 3"), "{first}");
    assert!(first.contains("share found"), "{first}");
    let height = s.height();
    assert!(height >= 3, "{first}");
    // Every block pays the miner, and names a share.
    for h in 1..=height {
        let value = ltr_consensus::params(Network::Regtest).subsidy(h).units();
        assert_eq!(paid(&s.node, h), [(payee(1), value)]);
    }
    // What it said about itself last.
    let status = status(&shares).unwrap();
    assert_eq!(status["running"], false, "{status}");
    assert_eq!(status["network"], "regtest");
    assert_eq!(status["found"]["blocks_accepted"], 3, "{status}");
    // The next run goes on from the best share.
    let shares_found = first.split("share found height=").skip(1);
    let heights = shares_found.map(|s| s.split_whitespace().next().unwrap().parse::<u64>());
    let best = heights.map(Result::unwrap).max().unwrap();
    let second = run(&["--shares", "2"]);
    let from = format!(
        "share-chain node started network=\"regtest\" dir={} height={best} ",
        shares.display()
    );
    assert!(second.contains(&from), "{first}\n{second}");
    // The second may have been found before the Lataris node had taken the first, and stand on the same main block.
    assert!(s.height() > height, "{second}");
}

#[test]
fn it_tells_programs_and_people_how_it_stands() {
    let mut s = Server::start(Network::Regtest);
    let shares = s.dir.path().join("shares");
    let mut m = Running::new(miner_at(&s, 1, &shares, &["--stats-secs", "1"]));
    // It is alone in its pool: all of a block is its own, and that is what is expected.
    let alone = |v: &serde_json::Value| {
        let value = ltr_consensus::params(Network::Regtest).subsidy(1).units();
        let own = &v["own"];
        // A block is counted once the node has answered, which may be after its share is.
        let counted = v["found"]["blocks_accepted"].as_u64() > Some(0);
        (v["mining"] == true && own["shares"].as_u64() > Some(0) && counted).then(|| {
            assert_eq!(
                (&v["running"], &v["mode"]),
                (&true.into(), &"light".into()),
                "{v}"
            );
            assert_eq!(own["part_ppm"], 1_000_000, "{v}");
            assert_eq!(own["expected_units_of_next_block"], value, "{v}");
            assert_eq!(own["shares"], v["pool"]["window"]["shares"], "{v}");
            // Blocks come so fast here that it is late for some of its own shares.
            let hour = &own["found_in_last_hour"];
            assert_eq!(hour["shares"], own["shares"], "{v}");
            assert_eq!(hour["uncles"], own["uncles"], "{v}");
        })
    };
    m.says(|_| alone(&status(&shares)?));
    m.says(|log| log.contains("mining in light mode").then_some(()));
    let line = m.says(|log| {
        let line = log.lines().find(|l| l.contains("of the next block"))?;
        Some(line.to_owned())
    });
    assert!(
        line.contains("100.00 %") && line.contains("expected"),
        "{line}"
    );
    // A status that cannot be written is said, and that it is written again.
    let blocked = shares.join("status.json.new");
    let block = std::iter::repeat_with(|| std::fs::create_dir(&blocked));
    assert!(block.take(1_000).any(|made| made.is_ok()));
    m.says(|log| log.contains("status.json cannot be written").then_some(()));
    std::fs::remove_dir(&blocked).unwrap();
    m.says(|log| log.contains("status.json is written again").then_some(()));
    // Without its node it says why it does not mine.
    s.go_away();
    let why = m.says(|_| {
        let v = status(&shares)?;
        let why = v["not_mining_because"].as_str()?;
        (v["mining"] == false && why.contains("Lataris node")).then(|| why.to_owned())
    });
    assert!(why.contains("gives no work"), "{why}");
}

#[cfg(unix)]
#[test]
fn a_share_chain_that_cannot_be_written_is_said() {
    let s = Server::start(Network::Regtest);
    let shares = s.dir.path().join("shares");
    let mut m = Running::new(miner_at(&s, 1, &shares, &["--stats-secs", "1"]));
    m.says(|log| log.contains("block accepted").then_some(()));
    // Its directory is gone, as with a disk that was taken out.
    std::fs::rename(&shares, s.dir.path().join("away")).unwrap();
    m.says(|log| {
        log.contains("the share chain cannot be written to the disk")
            .then_some(())
    });
}

#[cfg(unix)]
#[test]
fn a_directory_has_one_miner_and_a_signal_ends_it_soon() {
    let s = Server::start(Network::Regtest);
    let shares = s.dir.path().join("shares");
    let mut first = Running::new(miner_at(&s, 1, &shares, &[]));
    first.says(|log| log.contains("block accepted").then_some(()));
    let (well, said) = result(miner_at(&s, 1, &shares, &[]));
    assert!(!well, "{said}");
    assert!(
        said.contains("another program has this share chain"),
        "{said}"
    );

    terminate(&first);
    assert!(first.ends(LONG), "{}", first.log());
    assert!(!first.log().contains("in time"), "{}", first.log());
    // The directory is free, and whole.
    let (well, said) = result(miner_at(&s, 1, &shares, &["--shares", "1"]));
    assert!(well && !said.contains("height=0 "), "{said}");
}

#[cfg(unix)]
#[test]
fn a_node_that_never_answers_does_not_hold_up_the_end() {
    // Connections are taken, and nothing is ever said on them.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut s = Server::start(Network::Regtest);
    s.go_away();
    s.addr = silent.local_addr().unwrap();
    let shares = s.dir.path().join("shares");
    let mut m = Running::new(miner_at(&s, 1, &shares, &[]));
    m.says(|log| log.contains("share-chain node started").then_some(()));
    // Its bounds are 3, 5 and half a second; a question to the node takes 30.
    terminate(&m);
    assert!(m.ends(Duration::from_secs(25)), "{}", m.log());
}

#[test]
fn it_waits_while_the_node_is_away_and_goes_on_by_itself() {
    let mut s = Server::start(Network::Regtest);
    let shares = s.dir.path().join("shares");
    let mut m = Running::new(miner_at(&s, 1, &shares, &[]));
    m.says(|log| log.contains("block accepted").then_some(()));
    s.go_away();
    // Nothing is mined on what it had.
    m.says(|log| log.contains("not mining: the Lataris node").then_some(()));
    let height = s.height();
    s.come_back();
    m.says(|log| {
        let (_, after) = log.split_once("not mining: the Lataris node")?;
        after.contains("block accepted").then_some(())
    });
    assert!(s.height() > height);
}

#[test]
fn beside_a_node_without_connections_it_makes_no_share_on_the_test_network() {
    let s = Server::start(Network::Devnet);
    let to = Address::from_lock(&payee(1), Network::Devnet).unwrap();
    let mut c = miner("testnet", &to.to_string(), &["--shares", "1"]);
    c.arg("--p2pool-dir").arg(s.dir.path().join("shares"));
    c.arg("--node-url").arg(format!("http://{}/", s.addr));
    c.args(["--node-rpcuser", "u", "--node-rpcpassword", "p"]);
    let mut m = Running::new(c);
    m.says(|log| {
        log.contains("not mining: the Lataris node has no connection")
            .then_some(())
    });
    assert!(!m.log().contains("share found"), "{}", m.log());
}

#[test]
fn two_miners_share_the_blocks_they_find() {
    let s = Server::start(Network::Regtest);
    let dir = |n: &str| s.dir.path().join(n);
    let listen = ["--p2pool-listen", "127.0.0.1:0"];
    let mut a = Running::new(miner_at(&s, 1, &dir("a"), &listen));
    let addr = a.says(|log| {
        let (_, rest) = log.split_once("listening=127.0.0.1:")?;
        Some(format!("127.0.0.1:{}", rest.split_whitespace().next()?))
    });
    let mut b = Running::new(miner_at(&s, 2, &dir("b"), &["--p2pool-peer", &addr]));
    let end = Instant::now() + LONG;
    loop {
        // Both found shares of one chain when a block pays both.
        let height = s.height();
        let last = paid(&s.node, height);
        let gets = |n| last.iter().any(|(lock, _)| *lock == payee(n));
        if height > 0 && gets(1) && gets(2) {
            let value = ltr_consensus::params(Network::Regtest).subsidy(height);
            let all: u64 = last.iter().map(|(_, v)| v).sum();
            assert_eq!(all, value.units());
            break;
        }
        for m in [&mut a, &mut b] {
            assert!(m.child.try_wait().unwrap().is_none(), "{}", m.log());
        }
        assert!(Instant::now() < end, "{}\n\n{}", a.log(), b.log());
        std::thread::sleep(Duration::from_millis(50));
    }
}
