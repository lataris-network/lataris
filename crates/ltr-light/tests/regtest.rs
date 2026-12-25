//! The light client against real regtest nodes (`latarisd --blockfilterindex`), started here.
//! Build the node first: `cargo build -p latarisd` (or set `LATARISD`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod support;

use std::time::Duration;

use ltr_consensus::testkit::TestKey;
use ltr_functional_tests::{sync_blocks, wait_until};
use ltr_light::{PaymentState, ScanMode};
use ltr_wallet::{ChainSource, sync};
use serde_json::json;
use support::*;

fn txids(w: &std::sync::Mutex<ltr_wallet::Wallet>) -> Vec<String> {
    let mut v: Vec<String> = w
        .lock()
        .unwrap()
        .history()
        .iter()
        .map(|t| t.txid.to_string())
        .collect();
    v.sort();
    v
}

/// A wallet restored from its words on a light client finds every output a full node shows it:
/// a payment to an address past the first window (found again once a later payment widens the
/// window), coinbases, a spend with its change, and a payment received after.
#[test]
fn restore_from_genesis_finds_every_wallet_output() {
    deadline(300, |dir| {
        let a = node(dir, "a", true);
        let b = node(dir, "b", true);
        b.connect(&a);
        let reference = reference(dir);
        let other = TestKey::new(77).lock();
        // Index 22 is outside the first window of 20; it is paid before index 5, which widens it.
        mine_to(&a, 1, &receive(&reference, 22));
        mine_to(&a, 5, &other);
        mine_to(&a, 1, &receive(&reference, 5));
        mine_to(&a, 101, &receive(&reference, 0));
        sync(&reference, &Rpc(&a)).unwrap();
        let pay = payment(&reference, &other, 3);
        send_rpc(&a, &pay);
        mine_to(&a, 1, &other);
        mine_to(&a, 1, &receive(&reference, 30));
        mine_to(&a, 2, &other);
        let tip = height(&a);
        sync_blocks(&[&a, &b], 60);
        wait_index(&a);
        wait_index(&b);
        sync(&reference, &Rpc(&a)).unwrap();
        // A full-node wallet scans in order and never looks back: index 22's payment came before
        // the payment that widened its window. One rescan with the wider window finds it.
        reference.lock().unwrap().rescan().unwrap();
        sync(&reference, &Rpc(&a)).unwrap();
        assert_eq!(reference.lock().unwrap().synced_height(), Some(tip));

        // By filters only: a machine too slow to have both peers within 15 s would read whole blocks, which
        // finds these outputs in two passes (the next test).
        let light = light_with(&dir.join("light"), &[a.p2p_addr(), b.p2p_addr()], |cfg| {
            cfg.block_scan = false;
        });
        let w = restored(dir);
        let src = source(&light, &w);
        sync_light(&w, &src, tip);

        let (got, want) = (
            w.lock().unwrap().balances(),
            reference.lock().unwrap().balances(),
        );
        assert_eq!(got, want);
        assert_eq!(txids(&w), txids(&reference));
        assert_eq!(txids(&w).len(), 1 + 1 + 101 + 1 + 1, "every output found");
        let st = light.status();
        assert_eq!(st.decided, Some(tip));
        assert_eq!(st.filter_headers, Some(tip));
        assert_eq!(st.filter_peers, 2);
        // Payments count from one confirmation; three confirm them.
        let pay_height = tip - 3;
        assert_eq!(
            PaymentState::of(pay_height, tip, 3),
            PaymentState::Confirmed(4)
        );
        assert_eq!(PaymentState::of(tip, tip, 3), PaymentState::Confirming(1));
        assert!(src.caught_up().unwrap());
        light.shutdown();
    });
}

/// A restore that reads whole blocks (one node, so no filter can be cross-checked) finds in one pass what a
/// wallet on a full node finds in one pass: a payment past the address window, in a block before the
/// payment that widens it, is not among them. One rescan with the wider window finds the rest.
#[test]
fn a_restore_from_whole_blocks_and_one_rescan_find_every_wallet_output() {
    deadline(300, |dir| {
        let a = node(dir, "a", true);
        let reference = reference(dir);
        mine_to(&a, 1, &receive(&reference, 22));
        mine_to(&a, 5, &TestKey::new(77).lock());
        mine_to(&a, 1, &receive(&reference, 5));
        mine_to(&a, 101, &receive(&reference, 0));
        mine_to(&a, 1, &receive(&reference, 30));
        let tip = height(&a);
        wait_index(&a);

        let light = light(&dir.join("light"), &[a.p2p_addr()]);
        let w = restored(dir);
        let src = source(&light, &w);
        for (pass, found) in [("first", 1 + 101), ("rescan", 1 + 1 + 101 + 1)] {
            if pass == "rescan" {
                reference.lock().unwrap().rescan().unwrap();
                w.lock().unwrap().rescan().unwrap();
            }
            sync(&reference, &Rpc(&a)).unwrap();
            sync_light(&w, &src, tip);
            assert_eq!(
                w.lock().unwrap().balances(),
                reference.lock().unwrap().balances(),
                "{pass}"
            );
            assert_eq!(txids(&w), txids(&reference), "{pass}");
            assert_eq!(txids(&w).len(), found, "{pass}");
        }
        assert_eq!(light.status().scan, ScanMode::Blocks);
        light.shutdown();
    });
}

/// A reorganisation across blocks that hold nothing of the wallet's: the header store, the scan
/// and the wallet all follow the new chain, and a payment in it is found.
#[test]
fn reorg_across_non_matching_blocks() {
    deadline(300, |dir| {
        let a = node(dir, "a", true);
        let b = node(dir, "b", true);
        b.connect(&a);
        let reference = reference(dir);
        let other = TestKey::new(77).lock();
        mine_to(&a, 1, &receive(&reference, 0));
        let old = mine_to(&a, 10, &other);
        sync_blocks(&[&a, &b], 60);
        wait_index(&a);
        wait_index(&b);
        let light = light(&dir.join("light"), &[a.p2p_addr(), b.p2p_addr()]);
        let w = restored(dir);
        let src = source(&light, &w);
        sync_light(&w, &src, 11);
        let before = w.lock().unwrap().balances();

        // Block 5 (it pays someone else) is replaced, and the new branch is longer.
        a.call("invalidateblock", json!([old[3]]));
        mine_to(&a, 5, &other);
        mine_to(&a, 1, &receive(&reference, 1));
        mine_to(&a, 4, &other);
        let tip = height(&a);
        assert_eq!(tip, 14);
        sync_blocks(&[&a, &b], 60);
        wait_index(&a);
        wait_index(&b);
        wait_until("the light client to follow", 60, || {
            light.status().tip.map(|t| t.hash.to_string()) == Some(a.tip())
        });
        sync_light(&w, &src, tip);
        let st = light.status();
        assert!(st.reorgs >= 1);
        assert_eq!(st.decided, Some(tip));
        let after = w.lock().unwrap().balances();
        assert!(
            after.total() > before.total(),
            "the payment in the new branch is found"
        );
        sync(&reference, &Rpc(&a)).unwrap();
        assert_eq!(after, reference.lock().unwrap().balances());
        assert_eq!(txids(&w), txids(&reference));
        light.shutdown();
    });
}

/// A peer whose filter headers are false is caught: outvoted beside two honest peers, and with
/// one honest peer because the filter it serves does not hash to what it claimed. Either way it
/// is banned, and the scan goes on only on what the honest peers agree on.
#[test]
fn peer_with_wrong_filter_headers_is_detected() {
    deadline(300, |dir| wrong_filter_headers(dir, None));
}

/// The same cross-check, word for word, with every connection made through a SOCKS5 proxy (Tor's
/// place): one of the honest peers is an onion service the proxy alone can reach, by name. Every
/// connection goes through the proxy with credentials of its own, the liar is caught as before, and
/// no DNS seed or pinned name is looked up.
#[test]
fn the_filter_header_cross_check_runs_unchanged_through_a_proxy() {
    // covers: [P2P-21] [P2P-22]
    deadline(300, |dir| {
        let onion = ltr_p2p::overlay::Overlay::parse(
            "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion",
        )
        .unwrap();
        wrong_filter_headers(dir, Some(onion));
    });
}

/// [`peer_with_wrong_filter_headers_is_detected`], directly (`onion` `None`), or through a SOCKS5
/// stand-in with node `b` reached as the onion service `onion`.
fn wrong_filter_headers(dir: &std::path::Path, onion: Option<ltr_p2p::overlay::Overlay>) {
    let a = node(dir, "a", true);
    let b = node(dir, "b", true);
    b.connect(&a);
    let reference = reference(dir);
    let other = TestKey::new(77).lock();
    mine_to(&a, 12, &other);
    mine_to(&a, 1, &receive(&reference, 0));
    mine_to(&a, 3, &other);
    let tip = height(&a);
    sync_blocks(&[&a, &b], 60);
    wait_index(&a);
    wait_index(&b);
    let liar = Liar::start(a.p2p_addr());

    // Through the proxy, `b` is known by its onion's internal address, which nothing but the
    // proxy can reach; the DNS seed is a name that would be looked up if anything were.
    let proxy = onion.map(|o| Socks::start([(o.name(), b.p2p_addr())].into()));
    let b_addr = onion.map_or(b.p2p_addr(), |o| {
        std::net::SocketAddr::new(std::net::IpAddr::V6(o.internal_ip()), b.p2p_addr().port())
    });
    let routed = |cfg: &mut ltr_light::LightConfig| {
        if let (Some(p), Some(o)) = (&proxy, onion) {
            cfg.proxy = Some(p.addr);
            cfg.overlays = vec![o];
            cfg.dns_seeds = vec!["seed.invalid".into()];
        }
    };

    let light1 = light_with(
        &dir.join("light1"),
        &[a.p2p_addr(), b_addr, liar.addr],
        routed,
    );
    let w = restored(dir);
    let src = source(&light1, &w);
    sync_light(&w, &src, tip);
    // New blocks, one at a time: the rounds about them ask every filter peer.
    for _ in 0..3 {
        mine_to(&a, 1, &other);
        sync_blocks(&[&a, &b], 60);
        wait_index(&a);
        wait_index(&b);
    }
    wait_until("the liar to be banned", 120, || {
        light1.is_banned(&liar.addr).unwrap()
    });
    let tip = height(&a);
    sync_light(&w, &src, tip);
    assert!(!light1.is_banned(&a.p2p_addr()).unwrap());
    assert!(!light1.is_banned(&b_addr).unwrap());
    assert_eq!(light1.status().filter_headers, Some(tip));
    assert_eq!(w.lock().unwrap().history().len(), 1);
    light1.shutdown();

    // One honest peer against the liar: the filter it serves does not hash to what it
    // claimed, so it is banned, and nothing it disagreed on is taken.
    let light2 = light_with(&dir.join("light2"), &[a.p2p_addr(), liar.addr], routed);
    wait_until("the liar to be banned", 120, || {
        light2.is_banned(&liar.addr).unwrap()
    });
    assert!(!light2.is_banned(&a.p2p_addr()).unwrap());
    assert_eq!(light2.status().filter_headers, None);
    light2.shutdown();

    if let (Some(p), Some(o)) = (proxy, onion) {
        let seen = p.seen.lock().unwrap().clone();
        let targets: std::collections::BTreeSet<String> =
            seen.iter().map(|(t, _)| t.clone()).collect();
        let want: std::collections::BTreeSet<String> = [
            a.p2p_addr().to_string(),
            format!("{}:{}", o.name(), b.p2p_addr().port()),
            liar.addr.to_string(),
        ]
        .into();
        assert_eq!(
            targets, want,
            "every peer through the proxy, the onion by name"
        );
        let users: std::collections::BTreeSet<&String> = seen.iter().map(|(_, u)| u).collect();
        assert_eq!(
            users.len(),
            seen.len(),
            "fresh credentials for every connection"
        );
        // Every connection the liar took came through the proxy: none was made directly.
        let through = seen
            .iter()
            .filter(|(t, _)| *t == liar.addr.to_string())
            .count();
        assert_eq!(
            liar.accepted.load(std::sync::atomic::Ordering::SeqCst),
            through
        );
    }
}

/// A peer that serves no filters is used for headers but never asked for a filter (it would hang
/// up), and stays connected.
#[test]
fn peer_without_filters_is_skipped() {
    deadline(300, |dir| {
        let a = node(dir, "a", true);
        let b = node(dir, "b", true);
        let c = node(dir, "c", false);
        b.connect(&a);
        c.connect(&a);
        let reference = reference(dir);
        mine_to(&a, 1, &receive(&reference, 0));
        mine_to(&a, 4, &TestKey::new(77).lock());
        let tip = height(&a);
        sync_blocks(&[&a, &b, &c], 60);
        wait_index(&a);
        wait_index(&b);
        let light = light(
            &dir.join("light"),
            &[c.p2p_addr(), a.p2p_addr(), b.p2p_addr()],
        );
        let w = restored(dir);
        let src = source(&light, &w);
        sync_light(&w, &src, tip);
        let st = light.status();
        assert_eq!((st.peers, st.filter_peers), (3, 2));
        assert_eq!(w.lock().unwrap().history().len(), 1);
        let ours = |n: &ltr_functional_tests::Daemon| {
            n.call("getpeerinfo", json!([]))
                .as_array()
                .unwrap()
                .iter()
                .filter(|p| p["subver"].as_str().unwrap_or("").contains("lataris-light"))
                .count()
        };
        assert_eq!(ours(&c), 1, "still connected to the node without filters");
        assert!(
            !c.log_text()
                .contains("a filter request this node does not serve")
        );
        light.shutdown();
    });
}

/// A transaction goes to two peers and is confirmed by a third that announces it.
#[test]
fn broadcast_is_confirmed_by_another_peer() {
    deadline(300, |dir| {
        let a = node(dir, "a", true);
        let b = node(dir, "b", true);
        let c = node(dir, "c", false);
        b.connect(&a);
        c.connect(&a);
        c.connect(&b);
        let reference = reference(dir);
        mine_to(&a, 101, &receive(&reference, 0));
        sync_blocks(&[&a, &b, &c], 60);
        sync(&reference, &Rpc(&a)).unwrap();
        let light = light(
            &dir.join("light"),
            &[a.p2p_addr(), b.p2p_addr(), c.p2p_addr()],
        );
        light
            .wait_for("three peers", Duration::from_secs(60), |s| s.peers == 3)
            .unwrap();
        let tx = payment(&reference, &TestKey::new(77).lock(), 1);
        let wtxid = light.broadcast(tx.clone()).unwrap();
        wait_until("another peer to announce it", 60, || {
            light
                .broadcast_state(&wtxid)
                .unwrap()
                .is_some_and(|s| s.confirmed_by.is_some())
        });
        let st = light.broadcast_state(&wtxid).unwrap().unwrap();
        assert_eq!(st.sent_to, 2);
        assert_eq!(st.txid, tx.txid());
        for n in [&a, &b, &c] {
            let pool = n.call("getrawmempool", json!([]));
            assert!(
                pool.as_array()
                    .unwrap()
                    .contains(&json!(tx.txid().to_string())),
                "in every mempool"
            );
        }
        // The wallet sees its own payment as pending through the light client's mempool view.
        let src = source(&light, &std::sync::Arc::new(reference));
        let ids = src.mempool_txids().unwrap();
        assert_eq!(ids, vec![tx.txid()]);
        light.shutdown();
    });
}

/// One node that serves filters, as the Android app on main has today: with no second filter
/// peer to cross-check filter headers against, the light client reads whole blocks, and a wallet
/// on it finds what a full node shows it, then spends.
#[test]
fn one_node_is_enough_to_receive_and_spend_from_whole_blocks() {
    deadline(300, |dir| {
        let a = node(dir, "a", true);
        let reference = reference(dir);
        let other = TestKey::new(77).lock();
        mine_to(&a, 1, &receive(&reference, 3));
        mine_to(&a, 101, &receive(&reference, 0));
        let tip = height(&a);
        wait_index(&a);
        sync(&reference, &Rpc(&a)).unwrap();

        let light = light(&dir.join("light"), &[a.p2p_addr()]);
        let w = restored(dir);
        let src = source(&light, &w);
        sync_light(&w, &src, tip);
        assert_eq!(
            w.lock().unwrap().balances(),
            reference.lock().unwrap().balances()
        );
        assert_eq!(txids(&w), txids(&reference));
        assert_eq!(txids(&w).len(), 1 + 101);
        let st = light.status();
        assert_eq!(st.scan, ScanMode::Blocks);
        assert_eq!((st.peers, st.filter_peers), (1, 1));
        assert_eq!(st.filter_headers, None, "no filter header from one peer");
        assert_eq!(st.decided, Some(tip));
        assert!(src.caught_up().unwrap());
        assert!(
            !w.lock().unwrap().restore_scanning(),
            "the restore scan ends: the wallet hands out addresses again"
        );

        // A payment from the light wallet: the node takes it and mines it.
        let tx = payment(&w, &other, 3);
        light.broadcast(tx.clone()).unwrap();
        wait_until("the node to have the payment", 60, || {
            a.call("getrawmempool", json!([]))
                .as_array()
                .unwrap()
                .contains(&json!(tx.txid().to_string()))
        });
        mine_to(&a, 1, &other);
        sync_light(&w, &src, tip + 1);
        sync(&reference, &Rpc(&a)).unwrap();
        assert_eq!(
            w.lock().unwrap().balances(),
            reference.lock().unwrap().balances()
        );
        assert_eq!(txids(&w), txids(&reference));
        assert!(txids(&w).contains(&tx.txid().to_string()));
        assert_eq!(light.status().decided, Some(tip + 1));
        light.shutdown();
    });
}

/// After a restart the light client starts its scan at the wallet's next height, not at 0, and a
/// wallet synced far past the block cache in block mode goes on to the tip (it reads nothing below
/// its own tip, so nothing may wait for it to).
#[test]
fn after_a_restart_the_scan_starts_at_the_wallet_s_tip() {
    deadline(300, |dir| {
        let a = node(dir, "a", true);
        let reference = reference(dir);
        let other = TestKey::new(77).lock();
        mine_to(&a, 1, &receive(&reference, 0));
        mine_to(&a, 60, &other);
        let tip = height(&a);
        wait_index(&a);
        // A block cache of a few blocks: the chain is many times larger.
        let small = |c: &mut ltr_light::LightConfig| c.block_cache_bytes = 4_096;
        let light1 = light_with(&dir.join("light"), &[a.p2p_addr()], small);
        let w = restored(dir);
        let src = source_from(&light1, &w);
        sync_light(&w, &src, tip);
        assert!(!w.lock().unwrap().restore_scanning());
        assert_eq!(
            light1.status().scan_from,
            0,
            "a restore scans from its birth"
        );
        light1.shutdown();
        drop(src);

        mine_to(&a, 3, &other);
        mine_to(&a, 1, &receive(&reference, 1));
        let tip2 = height(&a);
        wait_index(&a);
        let light2 = light_with(&dir.join("light"), &[a.p2p_addr()], small);
        let src = source_from(&light2, &w);
        sync_light(&w, &src, tip2);
        let st = light2.status();
        assert_eq!(st.scan, ScanMode::Blocks);
        assert_eq!(
            st.scan_from,
            tip + 1,
            "nothing below the wallet's tip is read again"
        );
        assert_eq!(st.decided, Some(tip2));
        sync(&reference, &Rpc(&a)).unwrap();
        assert_eq!(txids(&w), txids(&reference));
        light2.shutdown();
    });
}

/// A wallet whose tip is above the light client's header chain (the client's files lost, the
/// wallet kept, no peer reachable) finishes its sync instead of asking again and again for a
/// height with no header.
#[test]
fn a_wallet_ahead_of_the_header_chain_does_not_spin() {
    deadline(300, |dir| {
        let a = node(dir, "a", true);
        mine_to(&a, 10, &TestKey::new(77).lock());
        let tip = height(&a);
        wait_index(&a);
        let light1 = light(&dir.join("light"), &[a.p2p_addr()]);
        let w = restored(dir);
        let src = source_from(&light1, &w);
        sync_light(&w, &src, tip);
        assert!(!w.lock().unwrap().restore_scanning());
        light1.shutdown();
        drop(src);
        // New files, no peer: the header chain is genesis alone.
        let offline = light(&dir.join("light2"), &[]);
        let src = source_from(&offline, &w).with_wait(Duration::from_secs(5));
        let (tx, rx) = std::sync::mpsc::channel();
        let w2 = std::sync::Arc::clone(&w);
        std::thread::spawn(move || {
            let _ = tx.send(sync(&w2, &src).map(|_| ()).map_err(|e| e.to_string()));
        });
        let r = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("the sync returns");
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(offline.status().tip.map(|t| t.height), Some(0));
        offline.shutdown();
    });
}

/// [P2P-16] end to end: the light client pins a real node by the fingerprint the node's
/// `getnetworkinfo` shows (`p2p_fingerprint`), as the app pins the seed. Pinned right, the node
/// is an authenticated peer that backs the chain; pinned to another fingerprint, it is never a
/// peer, and the client stays unverified.
#[test]
fn a_real_node_pinned_by_its_fingerprint_is_authenticated_and_a_wrong_pin_is_refused() {
    use ltr_light::{PinnedSeed, Trust};
    deadline(300, |dir| {
        let a = node(dir, "a", true);
        mine_to(&a, 3, &TestKey::new(77).lock());
        let info = a.call("getnetworkinfo", json!([]));
        let fp = ltr_p2p::identity::parse_fingerprint(info["p2p_fingerprint"].as_str().unwrap())
            .unwrap();
        let addr = a.p2p_addr();

        let light = light_with(&dir.join("light-pinned"), &[addr], |cfg| {
            cfg.pinned = vec![PinnedSeed::new(addr.to_string(), fp)];
        });
        let st = light
            .wait_for(
                "the pinned node backs the chain",
                Duration::from_secs(60),
                |s| s.trust == Trust::Verified && s.verified_height == Some(3),
            )
            .unwrap();
        assert_eq!(st.tip.map(|t| t.height), Some(3));
        let peers = light.peers().unwrap();
        assert_eq!(peers.len(), 1);
        assert!(peers[0].authenticated, "{peers:?}");
        light.shutdown();

        let mut wrong = fp;
        wrong[0] ^= 1;
        let light = light_with(&dir.join("light-wrong"), &[addr], |cfg| {
            cfg.pinned = vec![PinnedSeed::new(addr.to_string(), wrong)];
        });
        assert!(
            light
                .wait_for("a peer", Duration::from_secs(10), |s| s.peers > 0)
                .is_err(),
            "a node without the pinned identity is never a peer"
        );
        let st = light.status();
        assert_eq!(st.trust, Trust::Unverified);
        assert_eq!(st.tip.map(|t| t.height), Some(0), "nothing taken from it");
        light.shutdown();
        // The node is still fine: the refusal cost it nothing.
        assert_eq!(height(&a), 3);
    });
}
