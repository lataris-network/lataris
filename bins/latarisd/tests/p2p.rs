//! Several real `latarisd` processes on regtest, connected over P2P: sync, relay,
//! partition and reorganisation, address discovery, banning a peer that sends an invalid
//! block, and rejoining after a hard kill.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;

use ltr_consensus::testkit::{TestKey, build_block, sign_p2pqh, spend};
use ltr_functional_tests::{Daemon, RawPeer, sync_blocks, sync_mempools, wait_until};
use ltr_p2p::wire::Message;
use ltr_primitives::encode::Encode;
use ltr_primitives::{
    Address, Amount, BlockHeader, Network, OutPoint, Transaction, TxOut, Txid, decode,
};
use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_latarisd");

fn params() -> &'static ltr_consensus::Params {
    ltr_consensus::params(Network::Regtest)
}

fn address(key: &TestKey) -> String {
    Address::from_lock(&key.lock(), Network::Regtest)
        .unwrap()
        .to_string()
}

fn start(dir: &Path, name: &str, args: &[&str]) -> Daemon {
    Daemon::start(Path::new(BIN), &dir.join(name), args)
}

fn mine(n: &Daemon, count: u32) -> Vec<String> {
    mine_to(n, count, &TestKey::new(1))
}

/// Mine paying `key`: two nodes mining the same height in the same second to the same key
/// would build identical blocks.
fn mine_to(n: &Daemon, count: u32, key: &TestKey) -> Vec<String> {
    n.call("generatetoaddress", json!([count, address(key)]))
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h.as_str().unwrap().to_owned())
        .collect()
}

fn height(n: &Daemon) -> u64 {
    n.call("getblockcount", json!([])).as_u64().unwrap()
}

fn mempool(n: &Daemon) -> Vec<String> {
    n.call("getrawmempool", json!([]))
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap().to_owned())
        .collect()
}

/// A signed spend of the height-`h` coinbase (paid to `TestKey(1)`) to `TestKey(2)`.
fn spend_coinbase(n: &Daemon, h: u64) -> Transaction {
    let hash = n.call("getblockhash", json!([h]));
    let block = n.call("getblock", json!([hash, 1]));
    let txid: Txid = block["tx"][0].as_str().unwrap().parse().unwrap();
    let o = n.call("gettxout", json!([txid.to_string(), 0, false]));
    let prev = TxOut {
        value: Amount::from_units(o["value_units"].as_u64().unwrap()),
        lock: TestKey::new(1).lock(),
    };
    let mut tx = spend(
        &[OutPoint::new(txid, 0)],
        vec![TestKey::new(2).out(prev.value.units() - 10_000)],
    );
    sign_p2pqh(&mut tx, 0, &TestKey::new(1), &[prev], params().genesis_hash);
    tx
}

fn send(n: &Daemon, tx: &Transaction) -> Value {
    n.call("sendrawtransaction", json!([hex::encode(tx.encode())]))
}

#[test]
#[allow(clippy::too_many_lines)] // one scenario, step by step
fn three_nodes_sync_relay_partition_and_reorg() {
    let dir = tempfile::tempdir().unwrap();
    let n0 = start(dir.path(), "n0", &[]);
    let n1 = start(dir.path(), "n1", &[]);
    let n2 = start(dir.path(), "n2", &[]);
    n1.connect(&n0);
    n2.connect(&n1);
    wait_until("n1 to have two peers", 30, || n1.handshaken_peers() >= 2);
    let all = [&n0, &n1, &n2];

    // Sync: blocks mined on n0 reach every node.
    mine(&n0, 110);
    sync_blocks(&all, 60);
    assert_eq!(height(&n2), 110);

    // Relay: a payment sent to n2 reaches every mempool, and n0's block confirms it everywhere.
    let pay = spend_coinbase(&n2, 1);
    let pay_id = pay.txid().to_string();
    send(&n2, &pay);
    sync_mempools(&all, 30);
    assert_eq!(mempool(&n0), vec![pay_id.clone()]);
    mine(&n0, 1);
    sync_blocks(&all, 30);
    sync_mempools(&all, 30);
    assert_eq!(mempool(&n2), Vec::<String>::new(), "confirmed everywhere");

    // Partition: n0 goes dark and builds a 2-block fork confirming a payment only it knows.
    let base = height(&n0);
    n0.call("setnetworkactive", json!([false]));
    wait_until("n0 to drop its peers", 30, || {
        n0.call("getconnectioncount", json!([])) == json!(0)
    });
    let fork = mine(&n0, 1);
    let lonely = spend_coinbase(&n0, 2);
    let lonely_id = lonely.txid().to_string();
    send(&n0, &lonely);
    let fork2 = mine(&n0, 1);
    assert_eq!(mempool(&n0), Vec::<String>::new(), "mined into n0's fork");
    // Meanwhile the majority grows a longer chain.
    mine_to(&n2, 4, &TestKey::new(3));
    sync_blocks(&[&n1, &n2], 30);
    assert_eq!(height(&n0), base + 2);
    assert_eq!(height(&n1), base + 4);

    // Heal: n0 reconnects and reorganises onto the chain with more work.
    n0.call("setnetworkactive", json!([true]));
    sync_blocks(&all, 60);
    assert_eq!(height(&n0), base + 4);
    let at = |h: u64| {
        n0.call("getblockhash", json!([h]))
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_ne!(at(base + 1), fork[0], "n0's fork is no longer active");
    assert_ne!(at(base + 2), fork2[0]);
    // The payment from the abandoned fork returns to n0's mempool and is relayed again.
    sync_mempools(&all, 30);
    assert_eq!(mempool(&n2), vec![lonely_id]);
    mine(&n1, 1);
    sync_blocks(&all, 30);
    sync_mempools(&all, 30);
    assert_eq!(mempool(&n0), Vec::<String>::new());

    // Reorg by operator: invalidating the tip on one node makes it follow, then rejoin.
    let tip = n2.tip();
    n2.call("invalidateblock", json!([tip]));
    assert_ne!(n2.tip(), tip);
    n2.call("reconsiderblock", json!([tip]));
    sync_blocks(&all, 30);
    assert_eq!(n2.tip(), tip);

    // Every node saw only honest peers.
    for n in all {
        let peers = n.call("getpeerinfo", json!([]));
        assert!(
            peers
                .as_array()
                .unwrap()
                .iter()
                .all(|p| p["misbehavior"] == json!(0)),
            "{peers}"
        );
        assert_eq!(n.call("listbanned", json!([])), json!([]));
    }
}

#[test]
fn addresses_spread_and_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let n0 = start(dir.path(), "n0", &[]);
    let n1 = start(dir.path(), "n1", &[]);
    let mut n2 = start(dir.path(), "n2", &[]);
    n1.connect(&n0);
    wait_until("n1 and n0 to shake hands", 30, || {
        n1.handshaken_peers() == 1
    });
    n2.connect(&n1);

    // n2 was only told about n1; it learns n0 from n1 (getaddr) and connects by itself.
    let n2_listen = n2.p2p_addr().to_string();
    wait_until("n2 to connect to n0 on its own", 60, || {
        n0.call("getpeerinfo", json!([]))
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["addrlisten"] == json!(n2_listen) && p["handshake"] == json!(true))
    });
    let known = n2.call("getnodeaddresses", json!([100]));
    let ports: Vec<u64> = known
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["port"].as_u64().unwrap())
        .collect();
    assert!(ports.contains(&u64::from(n0.p2p_addr().port())), "{known}");
    let info = n2.call("getnetworkinfo", json!([]));
    assert_eq!(info["connections"], json!(2), "{info}");

    // peers.dat is saved on shutdown: restarted without any peer named, n2 reconnects.
    assert!(n2.stop().success());
    assert!(n2.datadir().join("regtest").join("peers.dat").exists());
    n2.restart(&[]);
    wait_until("n2 to reconnect from peers.dat", 60, || {
        n2.handshaken_peers() >= 1
    });
    mine(&n0, 3);
    sync_blocks(&[&n0, &n1, &n2], 30);
}

#[test]
fn a_peer_sending_an_invalid_block_is_banned() {
    let dir = tempfile::tempdir().unwrap();
    let mut n0 = start(dir.path(), "n0", &[]);
    let n1 = start(dir.path(), "n1", &[]);
    n1.connect(&n0);
    mine(&n0, 5);
    sync_blocks(&[&n0, &n1], 30);

    // A peer on 127.0.0.2 sends a block whose coinbase pays one unit more than allowed.
    let mut raw = RawPeer::connect([127, 0, 0, 2], n0.p2p_addr()).expect("connect");
    raw.handshake();
    let tip = n0.tip();
    let header_hex = n0.call("getblockheader", json!([tip, false]));
    let parent: BlockHeader = decode(&hex::decode(header_hex.as_str().unwrap()).unwrap()).unwrap();
    let mut bad = build_block(
        params(),
        &parent,
        5 + 1,
        parent.time + 1,
        &TestKey::new(9).lock(),
        Amount::from_units(1),
        vec![],
    );
    // Real proof of work, as the node checks it (RandomX-LTR, keyed by genesis below height 73), so the
    // block fails for its coinbase alone ([BLK-11]).
    let _ = ltr_randomx::RandomxEngine::install(1);
    let engine = ltr_consensus::pow::engine().unwrap();
    let target = ltr_consensus::pow::target_from_compact(bad.header.bits).unwrap();
    while !ltr_consensus::pow::hash_meets_target(
        &engine
            .hash(&params().genesis_hash, &bad.header.to_bytes())
            .unwrap(),
        target,
    ) {
        bad.header.nonce += 1;
    }
    raw.send(&Message::Block(Box::new(bad.clone())));
    assert!(raw.closed_within(10), "the peer is disconnected");

    // Discouraged for a day; the block is not accepted; honest peers are untouched.
    let bans = n0.call("listbanned", json!([]));
    assert_eq!(bans.as_array().unwrap().len(), 1, "{bans}");
    assert_eq!(bans[0]["address"], json!("127.0.0.2"));
    let until = bans[0]["banned_until"].as_u64().unwrap();
    let now = ltr_node_now();
    assert!(
        until > now + 23 * 3600 && until <= now + 24 * 3600 + 60,
        "{until}"
    );
    assert_eq!(n0.tip(), tip);
    assert_eq!(n0.handshaken_peers(), 1, "n1 is still connected");
    let refused = RawPeer::connect([127, 0, 0, 2], n0.p2p_addr())
        .is_none_or(|mut again| again.closed_within(5));
    assert!(refused, "new connections from 127.0.0.2 are refused");

    // The ban is saved: it holds after a restart, until cleared.
    assert!(n0.stop().success());
    n0.restart(&[]);
    assert_eq!(
        n0.call("listbanned", json!([]))[0]["address"],
        json!("127.0.0.2")
    );
    n0.call("clearbanned", json!([]));
    assert_eq!(n0.call("listbanned", json!([])), json!([]));
    let mut back = RawPeer::connect([127, 0, 0, 2], n0.p2p_addr()).expect("connect");
    back.handshake();
    // Nothing the bad block created was ever spendable.
    assert!(
        n0.call("gettxout", json!([bad.txs[0].txid().to_string(), 0]))
            .is_null()
    );
}

fn ltr_node_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn a_hard_killed_node_rejoins_and_catches_up() {
    let dir = tempfile::tempdir().unwrap();
    let n0 = start(dir.path(), "n0", &[]);
    let n0_addr = n0.p2p_addr().to_string();
    let mut n1 = start(dir.path(), "n1", &["--addnode", &n0_addr]);
    wait_until("n1 to connect", 30, || n1.handshaken_peers() == 1);
    mine(&n0, 105);
    sync_blocks(&[&n0, &n1], 30);

    n1.kill9();
    mine(&n0, 15);
    let pay = spend_coinbase(&n0, 3);
    send(&n0, &pay);
    n1.restart(&["--addnode", &n0_addr]);
    sync_blocks(&[&n0, &n1], 60);
    assert_eq!(height(&n1), 120);
    // The mempool is synced through announcements made after the reconnect.
    mine(&n0, 1);
    sync_blocks(&[&n0, &n1], 30);
    let block = n1.call("getblock", json!([n1.tip(), 1]));
    assert!(
        block["tx"]
            .as_array()
            .unwrap()
            .contains(&json!(pay.txid().to_string())),
        "{block}"
    );
}

#[test]
fn invalidateblock_does_not_ban_the_peers_that_relay_it() {
    let dir = tempfile::tempdir().unwrap();
    let n0 = start(dir.path(), "n0", &[]);
    let n1 = start(dir.path(), "n1", &[]);
    n1.connect(&n0);
    wait_until("a handshake", 30, || n1.handshaken_peers() >= 1);
    let all = [&n0, &n1];
    mine(&n0, 5);
    sync_blocks(&all, 30);

    // The operator of n1 rejects block 5; n0 keeps building on it and announces more.
    let five = n1.call("getblockhash", json!([5]));
    n1.call("invalidateblock", json!([five]));
    assert_eq!(height(&n1), 4);
    let six = mine(&n0, 2).swap_remove(0);
    // n1 stores the first new header (as having an invalid ancestor) once n0 announces it.
    wait_until("n1 to hear of block 6", 30, || {
        n1.rpc("getblockheader", json!([six])).is_ok()
    });
    std::thread::sleep(std::time::Duration::from_secs(1));
    // No score, no ban, still connected: n0 broke no rule.
    assert_eq!(n1.call("listbanned", json!([])), json!([]));
    assert_eq!(n0.call("listbanned", json!([])), json!([]));
    assert!(n1.handshaken_peers() >= 1, "still connected");
    assert_eq!(height(&n1), 4, "the operator's choice holds");

    // n1 mines its own branch past n0's: n0 reorganises onto it, a real reorg over P2P.
    mine_to(&n1, 4, &TestKey::new(5));
    sync_blocks(&all, 30);
    assert_eq!(height(&n0), 8);
    assert_eq!(n0.tip(), n1.tip());
    assert_eq!(n0.call("listbanned", json!([])), json!([]));
}

/// M11: real daemons with and without the encrypted transport ([P2P-12]–[P2P-14]).
#[test]
fn v1_and_v2_daemons_interoperate_and_report_their_transport() {
    // covers: [P2P-14]
    let dir = tempfile::tempdir().unwrap();
    let new = start(dir.path(), "new", &[]);
    let old = start(dir.path(), "old", &["--v2transport=false"]);
    let peer = start(dir.path(), "peer", &[]);
    old.connect(&new); // v1-only dials v2: v1
    new.connect(&peer); // v2 dials v2: encrypted
    peer.connect(&old); // v2 dials v1-only: refused hello, then v1
    for n in [&new, &old, &peer] {
        wait_until("two peers each", 30, || n.handshaken_peers() >= 2);
    }
    mine(&new, 3);
    sync_blocks(&[&new, &old, &peer], 30);

    let info = |n: &Daemon| -> Vec<(String, Value)> {
        n.call("getpeerinfo", json!([]))
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p["transport_protocol_type"].as_str().unwrap().to_owned(),
                    p["session_id"].clone(),
                )
            })
            .collect()
    };
    let (i_new, i_old, i_peer) = (info(&new), info(&old), info(&peer));
    assert!(
        i_old.iter().all(|(t, s)| t == "v1" && s.is_null()),
        "{i_old:?}"
    );
    let v2_new: Vec<_> = i_new.iter().filter(|(t, _)| t == "v2").collect();
    let v2_peer: Vec<_> = i_peer.iter().filter(|(t, _)| t == "v2").collect();
    assert_eq!(
        (v2_new.len(), v2_peer.len()),
        (1, 1),
        "{i_new:?} {i_peer:?}"
    );
    assert_eq!(
        v2_new[0].1, v2_peer[0].1,
        "the two ends show the same session id"
    );
    assert_eq!(v2_new[0].1.as_str().unwrap().len(), 64);
    assert_eq!(i_new.iter().filter(|(t, _)| t == "v1").count(), 1);
    assert_eq!(i_peer.iter().filter(|(t, _)| t == "v1").count(), 1);
}

/// [P2P-15]: the block-relay-only peers of a clean shutdown are dialled first on the next start,
/// even when the address manager knows nothing.
#[test]
fn anchors_bring_back_the_outbound_peers_after_a_restart() {
    // covers: [P2P-15]
    let dir = tempfile::tempdir().unwrap();
    // n0 makes no automatic connections, so the n0-n2 connection is n2's to make; n2 makes only
    // block-relay-only ones ([P2P-18]).
    let none = ["--maxoutbound", "0", "--maxblockrelay", "0"];
    let n0 = start(dir.path(), "n0", &none);
    let n1 = start(dir.path(), "n1", &none);
    let mut n2 = start(dir.path(), "n2", &["--maxoutbound", "0"]);
    n1.connect(&n0);
    wait_until("n1 and n0", 30, || n1.handshaken_peers() == 1);
    n2.connect(&n1);
    // n2 learns n0 from n1 and connects to it by itself: a block-relay-only peer.
    let auto = |n: &Daemon| -> Vec<String> {
        n.call("getpeerinfo", json!([]))
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| {
                p["connection_type"] == json!("block-relay-only") && p["handshake"] == json!(true)
            })
            .map(|p| p["addr"].as_str().unwrap().to_owned())
            .collect()
    };
    wait_until("n2's automatic connection to n0", 60, || {
        !auto(&n2).is_empty()
    });
    assert_eq!(auto(&n2), vec![n0.p2p_addr().to_string()]);

    assert!(n2.stop().success());
    let net = n2.datadir().join("regtest");
    let saved =
        ltr_p2p::anchors::deserialize(&std::fs::read(net.join("anchors.dat")).unwrap()).unwrap();
    assert_eq!(saved, vec![n0.p2p_addr()]);
    // Forget every address: only the anchor can bring n0 back.
    std::fs::remove_file(net.join("peers.dat")).unwrap();
    n2.restart(&[]);
    wait_until("n2 to reconnect to its anchor", 30, || {
        auto(&n2) == vec![n0.p2p_addr().to_string()]
    });
    assert!(
        !net.join("anchors.dat").exists(),
        "anchors are read once, then deleted"
    );
    assert!(n2.log_text().contains("connecting to anchor"));
}

/// [P2P-16] with real daemons: `--addnode <addr>#<fingerprint>` connects only to the node that proves
/// that identity.
#[test]
fn addnode_with_a_fingerprint_authenticates_the_peer() {
    // covers: [P2P-16]
    let dir = tempfile::tempdir().unwrap();
    let b = start(dir.path(), "b", &[]);
    let fp = b.call("getnetworkinfo", json!([]))["p2p_fingerprint"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(fp.len(), 64);
    let pin = format!("{}#{fp}", b.p2p_addr());
    let a = start(dir.path(), "a", &["--addnode", &pin]);
    wait_until("the pinned connection", 30, || a.handshaken_peers() == 1);
    let peers = a.call("getpeerinfo", json!([]));
    assert_eq!(peers[0]["authenticated"], json!(true), "{peers}");
    mine(&b, 2);
    sync_blocks(&[&a, &b], 30);

    // The same address pinned to another fingerprint: refused.
    let wrong = format!("{}#{}", b.p2p_addr(), "00".repeat(32));
    let c = start(dir.path(), "c", &["--addnode", &wrong]);
    std::thread::sleep(std::time::Duration::from_secs(4));
    assert_eq!(c.handshaken_peers(), 0);
    assert!(
        c.log_text().contains("authentication failed"),
        "{}",
        c.log_text()
    );
    // A malformed fingerprint stops the node at start.
    let bad = format!("{}#abcd", b.p2p_addr());
    let out = std::process::Command::new(BIN)
        .args(["--network", "regtest", "--addnode", &bad])
        .arg("--datadir")
        .arg(dir.path().join("d"))
        .output()
        .unwrap();
    assert!(!out.status.success());
}
