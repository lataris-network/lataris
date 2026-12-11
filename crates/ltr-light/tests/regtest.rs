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
use ltr_light::PaymentState;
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

        let light = light(&dir.join("light"), &[a.p2p_addr(), b.p2p_addr()]);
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
    deadline(300, |dir| {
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

        let light1 = light(
            &dir.join("light1"),
            &[a.p2p_addr(), b.p2p_addr(), liar.addr],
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
        assert!(!light1.is_banned(&b.p2p_addr()).unwrap());
        assert_eq!(light1.status().filter_headers, Some(tip));
        assert_eq!(w.lock().unwrap().history().len(), 1);
        light1.shutdown();

        // One honest peer against the liar: the filter it serves does not hash to what it
        // claimed, so it is banned, and nothing it disagreed on is taken.
        let light2 = light(&dir.join("light2"), &[a.p2p_addr(), liar.addr]);
        wait_until("the liar to be banned", 120, || {
            light2.is_banned(&liar.addr).unwrap()
        });
        assert!(!light2.is_banned(&a.p2p_addr()).unwrap());
        assert_eq!(light2.status().filter_headers, None);
        light2.shutdown();
    });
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
