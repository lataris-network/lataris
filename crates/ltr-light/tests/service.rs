//! The wallet service (`ltr-walletd`'s `Service`, every method through `ltr_wallet_api::call`)
//! running in-process on the light client, as the Android app runs it: receive, count
//! confirmations, send, and restore from the words, against regtest nodes started here.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ltr_consensus::testkit::TestKey;
use ltr_functional_tests::{sync_blocks, wait_until};
use ltr_light::{Light, LightNode, PaymentState};
use ltr_primitives::Address;
use ltr_wallet::sync;
use ltr_wallet_api::{NodeApi, call};
use ltr_walletd::service::{Service, ServiceConfig};
use serde_json::{Value, json};
use support::*;

/// The wallet service in `dir`, following the light client.
fn service(dir: &Path, light: &Arc<Light>) -> (Arc<Service>, LightNode) {
    let node = LightNode::new(Arc::clone(light));
    let cfg = ServiceConfig {
        network: NET,
        dir: dir.to_owned(),
        options: opts(),
        poll: Duration::from_secs(1),
    };
    let svc = Arc::new(Service::open(cfg, node.clone()).unwrap());
    let weak = Arc::downgrade(&svc);
    node.follow_wallet(move || weak.upgrade()?.wallet());
    (svc, node)
}

fn rpc(svc: &Service, method: &str, params: &Value) -> Value {
    call(svc, method, params).unwrap_or_else(|e| panic!("{method}: {e:?}"))
}

/// Sync the service's wallet until it reaches `tip`.
fn sync_to(svc: &Service, tip: u32) {
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let r = svc.sync_once();
        let at = svc.wallet().and_then(|w| w.lock().unwrap().synced_height());
        if r.is_ok() && at == Some(tip) {
            return;
        }
        assert!(
            Instant::now() < end,
            "the service did not reach {tip}: at {at:?}, last {r:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn units(v: &Value, key: &str) -> u64 {
    v[format!("{key}_units")].as_u64().unwrap()
}

fn mempool(n: &ltr_functional_tests::Daemon) -> Vec<String> {
    n.call("getrawmempool", json!([]))
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap().to_owned())
        .collect()
}

#[test]
#[allow(clippy::too_many_lines)] // one end-to-end scenario, step by step in order
fn the_wallet_service_runs_on_the_light_client() {
    deadline(300, |dir| {
        let a = node(dir, "a", true);
        let b = node(dir, "b", true);
        let c = node(dir, "c", false);
        b.connect(&a);
        c.connect(&a);
        c.connect(&b);
        let giver = reference(dir);
        let other = TestKey::new(77).lock();
        mine_to(&a, 101, &receive(&giver, 0));
        let nodes = [&a, &b, &c];
        let settle = || {
            sync_blocks(&nodes, 60);
            wait_index(&a);
            wait_index(&b);
            height(&a)
        };
        settle();
        let peers = [a.p2p_addr(), b.p2p_addr(), c.p2p_addr()];
        let light1 = light(&dir.join("light1"), &peers);
        let (svc, node) = service(&dir.join("svc1"), &light1);
        assert!(node.url().starts_with("light client"));
        assert_eq!(node.network(), Ok(NET));
        assert_eq!(node.fee_rate(6), Some(1), "the relay policy minimum");

        let words = rpc(&svc, "createwallet", &json!([PW]))["mnemonic"]
            .as_str()
            .unwrap()
            .to_owned();
        sync_to(&svc, height(&a));

        // Receive: seen at one confirmation, confirmed at three.
        let addr = rpc(&svc, "getnewaddress", &json!([]));
        let to = Address::parse_for(addr.as_str().unwrap(), NET)
            .unwrap()
            .lock();
        sync(&giver, &Rpc(&a)).unwrap();
        let pay = payment(&giver, &to, 5);
        send_rpc(&a, &pay);
        mine_to(&a, 1, &other);
        let tip = settle();
        sync_to(&svc, tip);
        let t = rpc(&svc, "gettransaction", &json!([pay.txid().to_string()]));
        assert_eq!(t["confirmations"], json!(1), "{t}");
        assert_eq!(node.payment_state(tip), PaymentState::Confirming(1));
        let bal = rpc(&svc, "getbalances", &json!([]));
        assert_eq!(units(&bal, "total"), 5 * ltr_primitives::COIN, "{bal}");
        mine_to(&a, 2, &other);
        let tip = settle();
        sync_to(&svc, tip);
        let t = rpc(&svc, "gettransaction", &json!([pay.txid().to_string()]));
        assert_eq!(t["confirmations"], json!(3), "{t}");
        assert_eq!(node.payment_state(tip - 2), PaymentState::Confirmed(3));

        // The service hears of new blocks through the node's events.
        let events = node.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = events.follow_events(&mut |name| {
                if name == "block" {
                    let _ = tx.send(());
                    return false;
                }
                true
            });
        });
        mine_to(&a, 1, &other);
        rx.recv_timeout(Duration::from_secs(60))
            .expect("a block event");
        let tip = settle();
        sync_to(&svc, tip);

        // Send: through two peers, confirmed by the third, mined.
        // Unlocked, the wallet extends the key pool it could not extend while locked and scans
        // again ([WAL-5]): the service's sync thread would run now.
        rpc(&svc, "unlock", &json!([PW, 300]));
        sync_to(&svc, tip);
        let away = address(&TestKey::new(78).lock());
        let sent = rpc(&svc, "send", &json!([away, "1"]));
        let txid = sent["txid"].as_str().unwrap().to_owned();
        wait_until("the payment in every mempool", 60, || {
            nodes.iter().all(|n| mempool(n).contains(&txid))
        });
        let pending = rpc(&svc, "gettransaction", &json!([txid]));
        assert_eq!(pending["status"], json!("pending"), "{pending}");
        mine_to(&a, 1, &other);
        let tip = settle();
        sync_to(&svc, tip);
        let t = rpc(&svc, "gettransaction", &json!([txid]));
        assert_eq!(t["confirmations"], json!(1), "{t}");
        let bal = rpc(&svc, "getbalances", &json!([]));
        let fee = units(&t, "fee");
        assert_eq!(
            units(&bal, "total"),
            4 * ltr_primitives::COIN - fee,
            "{bal} {t}"
        );
        let history = rpc(&svc, "listtransactions", &json!([]));

        // Restore from the words, on a second light client, from genesis.
        let light2 = light(&dir.join("light2"), &peers);
        let (svc2, _) = service(&dir.join("svc2"), &light2);
        let restored = rpc(&svc2, "createwallet", &json!([PW, words]));
        assert_eq!(restored["birth_height"], json!(0));
        sync_to(&svc2, tip);
        assert_eq!(rpc(&svc2, "getbalances", &json!([])), bal);
        assert_eq!(
            rpc(&svc2, "listtransactions", &json!([]))
                .as_array()
                .map(Vec::len),
            history.as_array().map(Vec::len)
        );
        light1.shutdown();
        light2.shutdown();
    });
}
