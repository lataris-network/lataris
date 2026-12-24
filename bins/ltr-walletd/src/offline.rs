//! A wallet service with no node: the Android app's offline signer (docs/ANDROID.md, "Offline
//! signer"; docs/SIGNER.md, "A phone as offline signer").
//!
//! [`OfflineNode`] answers every question about the chain with a refusal and holds nothing that
//! could reach a network: no address, no client, no socket. A [`crate::service::Service`] over it
//! creates and restores wallets, reviews and signs PSLTs, and exports its public keys
//! (`encodewatchframes`); it never syncs, never sends, and knows no fee rate.

use ltr_primitives::{Block, BlockHash, Network, Transaction, Txid};
use ltr_rpc::client::ClientError;
use ltr_wallet::ChainSource;

use crate::node::{HeaderInfo, NodeApi};

/// What every refusal of [`OfflineNode`] says.
pub const OFFLINE: &str =
    "this wallet runs offline: it reviews and signs, and never connects to a node";

/// A node that is not there.
#[derive(Clone, Copy, Debug)]
pub struct OfflineNode {
    network: Network,
}

impl OfflineNode {
    /// No node, on `network` (the network the wallet's PSLTs must name).
    pub const fn new(network: Network) -> Self {
        Self { network }
    }
}

impl ChainSource for OfflineNode {
    fn tip_height(&self) -> Result<u32, String> {
        Err(OFFLINE.into())
    }
    fn block_hash(&self, _: u32) -> Result<Option<BlockHash>, String> {
        Err(OFFLINE.into())
    }
    fn block(&self, _: &BlockHash) -> Result<Block, String> {
        Err(OFFLINE.into())
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        Err(OFFLINE.into())
    }
    fn mempool_tx(&self, _: &Txid) -> Result<Option<Transaction>, String> {
        Err(OFFLINE.into())
    }
    fn caught_up(&self) -> Result<bool, String> {
        Err(OFFLINE.into())
    }
}

impl NodeApi for OfflineNode {
    fn url(&self) -> &'static str {
        "offline"
    }
    fn network(&self) -> Result<Network, String> {
        Ok(self.network)
    }
    fn broadcast(&self, _: &Transaction) -> Result<Txid, ClientError> {
        Err(ClientError::Connection(OFFLINE.into()))
    }
    fn rebroadcast(&self, _: &Transaction) -> Result<Txid, ClientError> {
        Err(ClientError::Connection(OFFLINE.into()))
    }
    fn mempool_entry(&self, _: &Txid) -> Option<(u64, u64, bool)> {
        None
    }
    fn known_height(&self) -> Option<u32> {
        None
    }
    fn fee_rate(&self, _: u32) -> Option<u64> {
        None
    }
    fn best_block_hash(&self) -> Result<BlockHash, String> {
        Err(OFFLINE.into())
    }
    fn header(&self, _: &BlockHash) -> Result<HeaderInfo, String> {
        Err(OFFLINE.into())
    }
    fn follow_events(&self, _: &mut dyn FnMut(&str) -> bool) -> Result<(), String> {
        Err(OFFLINE.into())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use ltr_primitives::{Amount, OutPoint, OutputLock, TxIn, TxOut, Witness};
    use ltr_wallet::file::KdfParams;
    use ltr_wallet::{KeyChain, KeyPath, Mnemonic, OutputRole, Pslt, Wallet, WalletOptions};
    use serde_json::{Value, json};

    use super::*;
    use crate::methods;
    use crate::service::{Service, ServiceConfig};
    use crate::web::WEB_METHODS;

    const PW: &str = "an offline password";
    const NET: Network = Network::Regtest;

    fn offline(dir: &Path) -> Arc<Service> {
        let config = ServiceConfig {
            network: NET,
            dir: dir.to_owned(),
            options: WalletOptions {
                kdf: KdfParams::INSECURE_TEST,
                lookahead: 30,
                ..WalletOptions::default()
            },
            poll: Duration::from_secs(60),
        };
        Arc::new(Service::open(config, OfflineNode::new(NET)).unwrap())
    }

    /// An offline service with a new wallet (from fixed words), locked.
    fn signer(dir: &Path) -> Arc<Service> {
        let svc = offline(dir);
        let mut w = Wallet::create(
            dir,
            NET,
            PW,
            &Mnemonic::from_entropy(&[9; 32]),
            "",
            0,
            WalletOptions {
                kdf: KdfParams::INSECURE_TEST,
                lookahead: 30,
                ..WalletOptions::default()
            },
        )
        .unwrap();
        w.lock();
        svc.install(w);
        svc
    }

    #[test]
    fn the_offline_node_knows_its_network_and_nothing_of_the_chain() {
        let n = OfflineNode::new(Network::Main);
        assert_eq!(n.network(), Ok(Network::Main));
        assert_eq!(n.tip_height(), Err(OFFLINE.into()));
        assert_eq!(n.known_height(), None);
        assert_eq!(n.fee_rate(6), None);
        assert!(n.follow_events(&mut |_| true).is_err());
        let tx = Transaction {
            version: 2,
            inputs: Vec::new(),
            outputs: Vec::new(),
            lock_time: 0,
        };
        assert!(matches!(n.broadcast(&tx), Err(ClientError::Connection(_))));
        // A wallet made on it is born at 0: it never asks the chain's height.
        let tmp = tempfile::tempdir().unwrap();
        let svc = offline(tmp.path());
        let made = methods::web_call(&svc, "page", "createwallet", &json!([PW])).unwrap();
        assert_eq!(made["birth_height"], 0, "{made}");
        // Sending is refused as a node that cannot be reached.
        let e = methods::call(&svc, "finalizepslt", &json!(["not a pslt"])).unwrap_err();
        assert!(
            e.message.contains("pslt") || e.message.contains("PSLT"),
            "{e:?}"
        );
    }

    #[test]
    fn a_watch_only_wallet_made_from_the_signer_s_frames_hands_out_the_signer_s_addresses() {
        let tmp = tempfile::tempdir().unwrap();
        let phone = signer(&tmp.path().join("phone"));
        // The keys in the signer's pool need no unlock; the default is 100 per chain.
        let e = methods::call(&phone, "encodewatchframes", &json!([40, 0, 2500])).unwrap_err();
        assert_eq!(e.code, -13, "keys past the pool of 30 need the seed: {e:?}");
        let x = methods::call(&phone, "encodewatchframes", &json!([20, 0, 2500])).unwrap();
        let frames = x["frames"].as_array().unwrap().clone();
        assert!(
            frames
                .iter()
                .all(|f| f.as_str().unwrap().starts_with("LTRW/"))
        );
        assert_eq!(x["keys"], 40);
        assert_eq!(
            x["receive"],
            json!({ "count": 20, "from": 0, "to": 19, "contiguous": true })
        );
        assert_eq!(x["change"]["count"], 20);
        methods::call(&phone, "unlock", &json!([PW, 60])).unwrap();
        let more = methods::call(&phone, "encodewatchframes", &json!([5, 30])).unwrap();
        assert_eq!(more["receive"]["from"], 30);
        // Out of range.
        for bad in [json!([0]), json!([266]), json!([1, 2_147_483_648_u64])] {
            assert!(
                methods::call(&phone, "encodewatchframes", &bad).is_err(),
                "{bad}"
            );
        }

        // The computer: a browser session reads the frames (any order) and makes the wallet.
        let computer = offline(&tmp.path().join("computer"));
        let mut shuffled = frames.clone();
        shuffled.reverse();
        let seen =
            methods::web_call(&computer, "page", "decodewatchframes", &json!([shuffled])).unwrap();
        assert_eq!(seen["network"], "regtest");
        assert_eq!(seen["first_address"], x["first_address"]);
        let made =
            methods::web_call(&computer, "page", "createwatchonly", &json!([frames])).unwrap();
        assert_eq!(made["keys"], 40, "{made}");
        let info = methods::call(&computer, "getwalletinfo", &json!([])).unwrap();
        assert_eq!(info["kind"], "watchonly");
        // A watch-only wallet has no recovery words to split or check ([WAL-16]).
        for m in ["splitrecoverywords", "checkrecoverysheets"] {
            let e = methods::call(&computer, m, &json!([PW, []])).unwrap_err();
            assert_eq!(
                e.data.as_ref().and_then(|d| d.get("reason")),
                Some(&json!("no_recovery_words")),
                "{m}: {e:?}"
            );
        }
        // It has not seen the chain yet, and its keys may have been used before: no address.
        let e = methods::call(&computer, "getreceiveaddress", &json!([])).unwrap_err();
        assert_eq!(
            e.data.as_ref().and_then(|d| d.get("reason")),
            Some(&json!("wallet_not_synced")),
            "{e:?}"
        );
        let address = &x["first_address"];
        let mine = methods::call(&computer, "validateaddress", &json!([address])).unwrap();
        assert_eq!(mine["mine"], true, "{mine}");
        let mine = methods::call(&phone, "validateaddress", &json!([address])).unwrap();
        assert_eq!(mine["mine"], true, "{mine}");
        assert_eq!(
            mine["path"],
            KeyPath::new(NET, KeyChain::Receive, 0).to_string()
        );
        // The later batch goes in from the command line, and a PSLT's frames are not an export.
        let added = methods::call(&computer, "importwatchkeys", &json!([more["frames"]])).unwrap();
        assert_eq!(added["added"], 10);
        let pslt_frame = frames[0].as_str().unwrap().replacen("LTRW", "LTRP", 1);
        let e = methods::call(&computer, "decodewatchframes", &json!([[pslt_frame]])).unwrap_err();
        assert!(
            e.message.contains("frame") || e.message.contains("PSLT"),
            "{e:?}"
        );
        let e = methods::web_call(
            &computer,
            "page",
            "decodewatchframes",
            &json!([[frames[0]]]),
        )
        .unwrap_err();
        assert_eq!(
            e.data.as_ref().unwrap()["reason"],
            "watch_export_invalid",
            "{e:?}"
        );
    }

    #[test]
    fn a_browser_may_make_a_watch_only_wallet_from_frames_but_not_export_or_add_keys() {
        for m in ["createwatchonly", "decodewatchframes"] {
            assert!(WEB_METHODS.contains(&m), "{m}");
        }
        // Adding keys could replace the key a watch-only wallet holds at an index (its receive
        // address there); exporting is the signer's, from its own screen.
        for m in ["importwatchkeys", "encodewatchframes", "exportwatchkeys"] {
            assert!(!WEB_METHODS.contains(&m), "{m}");
        }
    }

    /// A PSLT spending the signer's coin at receive index 0 (`value` units), paying `outputs`
    /// (lock, units, role).
    fn pslt(phone: &Service, value: u64, outputs: &[(OutputLock, u64, OutputRole)]) -> String {
        let w = phone.wallet().unwrap();
        let g = methods::lock(&w);
        let mut g = g;
        let own = g.addresses(KeyChain::Receive, 0, 1).unwrap()[0].1.lock();
        drop(g);
        let tx = Transaction {
            version: 2,
            inputs: vec![TxIn {
                prevout: OutPoint {
                    txid: "05".repeat(32).parse().unwrap(),
                    vout: 0,
                },
                sequence: 0xFFFF_FFFE,
                witness: Witness::default(),
            }],
            outputs: outputs
                .iter()
                .map(|(lock, units, _)| TxOut {
                    value: Amount::from_units(*units),
                    lock: lock.clone(),
                })
                .collect(),
            lock_time: 0,
        };
        Pslt::new(
            ltr_wallet::genesis_hash(NET),
            tx,
            vec![TxOut {
                value: Amount::from_units(value),
                lock: own,
            }],
            vec![Some(KeyPath::new(NET, KeyChain::Receive, 0))],
            outputs.iter().map(|(_, _, r)| *r).collect(),
        )
        .unwrap()
        .to_base64()
    }

    fn someone_else() -> OutputLock {
        OutputLock::p2pqh(
            &ltr_wallet::derive::derive_key(&[0x44; 64], &KeyPath::new(NET, KeyChain::Receive, 0))
                .public_key(),
        )
    }

    fn own_change(phone: &Service) -> OutputLock {
        let w = phone.wallet().unwrap();
        let a = methods::lock(&w).addresses(KeyChain::Change, 0, 1).unwrap()[0].1;
        a.lock()
    }

    fn refusal(phone: &Service, pslt: &str) -> Value {
        methods::web_call(phone, "page", "decodepslt", &json!([pslt])).unwrap()["refusal"].clone()
    }

    #[test]
    fn the_signer_names_its_refusals_and_only_a_high_fee_is_overridden() {
        let tmp = tempfile::tempdir().unwrap();
        let phone = signer(tmp.path());
        methods::web_unlock(&phone, "page", &json!([PW, 60]), 300).unwrap();
        // Change that is the signer's own: nothing refused, and the change is recognised.
        let fine = pslt(
            &phone,
            100_000_000,
            &[
                (someone_else(), 60_000_000, OutputRole::Payment),
                (own_change(&phone), 39_000_000, OutputRole::Change),
            ],
        );
        let d = methods::web_call(&phone, "page", "decodepslt", &json!([fine])).unwrap();
        assert_eq!(d["refusal"], Value::Null, "{d}");
        assert_eq!(d["outputs"][1]["mine"], "change");
        assert_eq!(d["lock_time"], 0);
        assert_eq!(d["inputs"][0]["sequence"], 0xFFFF_FFFE_u32);
        // A data output: its bytes in hex.
        let note = pslt(
            &phone,
            100_000_000,
            &[
                (someone_else(), 60_000_000, OutputRole::Payment),
                (OutputLock::data(b"a note").unwrap(), 0, OutputRole::Payment),
                (own_change(&phone), 39_000_000, OutputRole::Change),
            ],
        );
        let d = methods::web_call(&phone, "page", "decodepslt", &json!([note])).unwrap();
        assert_eq!(d["outputs"][1]["kind"], "data");
        assert_eq!(d["outputs"][1]["data"], hex::encode(b"a note"));
        assert!(d["outputs"][0].get("data").is_none());
        // A "change" output that pays someone else: refused, and no override signs it.
        let forged = pslt(
            &phone,
            100_000_000,
            &[
                (someone_else(), 60_000_000, OutputRole::Payment),
                (someone_else(), 39_000_000, OutputRole::Change),
            ],
        );
        assert_eq!(
            refusal(&phone, &forged),
            json!({ "reason": "false_change", "overridable": false, "output": 1 })
        );
        for allow in [false, true] {
            let e =
                methods::web_call(&phone, "page", "signpslt", &json!([forged, allow])).unwrap_err();
            assert_eq!(e.data.as_ref().unwrap()["reason"], "invalid_pslt", "{e:?}");
        }
        // A fee far above the limit: refused, signed only with the override.
        let costly = pslt(
            &phone,
            100_000_000,
            &[(someone_else(), 50_000_000, OutputRole::Payment)],
        );
        let r = refusal(&phone, &costly);
        assert_eq!(r["reason"], "fee_rate_above_limit", "{r}");
        assert_eq!(r["overridable"], true);
        assert!(methods::web_call(&phone, "page", "signpslt", &json!([costly, false])).is_err());
        let signed = methods::web_call(&phone, "page", "signpslt", &json!([costly, true])).unwrap();
        assert_eq!(signed["signed"], 1, "{signed}");
        assert_eq!(signed["complete"], true);
        // Another network's PSLT is not this signer's.
        let mut other: Pslt = Pslt::from_base64(&fine).unwrap();
        other.genesis = ltr_wallet::genesis_hash(Network::Devnet);
        let d =
            methods::web_call(&phone, "page", "decodepslt", &json!([other.to_base64()])).unwrap();
        assert_eq!(d["network_matches"], false);
        assert!(
            methods::web_call(
                &phone,
                "page",
                "signpslt",
                &json!([other.to_base64(), true])
            )
            .is_err()
        );
    }
}
