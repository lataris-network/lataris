//! Savings addresses without a loaded wallet, on a network that activates savings outputs at a later
//! height ([ADDR-1], ADR 0020): the node's height decides.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use ltr_consensus::testkit::{TestKey, TestSlhKey, private_network, private_network_waiting};
use ltr_json::ClientError;
use ltr_primitives::{ActiveVersions, Address, Block, BlockHash, Network, Transaction, Txid};
use ltr_wallet::clock::Instant;
use ltr_wallet::{ChainSource, Wallet, WalletError, WalletOptions};

use super::{active_versions, address, pslt_rules, validate_address};
use crate::attempts::PasswordGuard;
use crate::host::{Host, SyncStatus, UnlockOrigin};
use crate::node::{HeaderInfo, NodeApi};

const NONE: &str = "not in this test";

/// A node that knows its height and nothing else (`None`: it cannot be reached), and how often it was asked.
struct HeightOnly(Mutex<Option<u32>>, AtomicU32);

impl ChainSource for HeightOnly {
    fn tip_height(&self) -> Result<u32, String> {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0.lock().unwrap().ok_or_else(|| NONE.into())
    }
    fn block_hash(&self, _: u32) -> Result<Option<BlockHash>, String> {
        Err(NONE.into())
    }
    fn block(&self, _: &BlockHash) -> Result<Block, String> {
        Err(NONE.into())
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        Err(NONE.into())
    }
    fn mempool_tx(&self, _: &Txid) -> Result<Option<Transaction>, String> {
        Err(NONE.into())
    }
}

impl NodeApi for HeightOnly {
    fn url(&self) -> &'static str {
        NONE
    }
    fn network(&self) -> Result<Network, String> {
        Err(NONE.into())
    }
    fn broadcast(&self, _: &Transaction) -> Result<Txid, ClientError> {
        Err(ClientError::Connection(NONE.into()))
    }
    fn mempool_entry(&self, _: &Txid) -> Option<(u64, u64, bool)> {
        None
    }
    fn fee_rate(&self, _: u32) -> Option<u64> {
        None
    }
    fn best_block_hash(&self) -> Result<BlockHash, String> {
        Err(NONE.into())
    }
    fn header(&self, _: &BlockHash) -> Result<HeaderInfo, String> {
        Err(NONE.into())
    }
    fn follow_events(&self, _: &mut dyn FnMut(&str) -> bool) -> Result<(), String> {
        Err(NONE.into())
    }
}

/// A service with no wallet, on the private test network `params`.
struct NoWallet {
    params: &'static ltr_consensus::Params,
    node: HeightOnly,
    send_lock: Mutex<()>,
    passwords: PasswordGuard,
}

impl NoWallet {
    fn new(params: &'static ltr_consensus::Params) -> Self {
        Self {
            params,
            node: HeightOnly(Mutex::new(None), AtomicU32::new(0)),
            send_lock: Mutex::new(()),
            passwords: PasswordGuard::default(),
        }
    }

    /// Whether savings addresses are accepted with the node's tip at `tip`.
    fn accepts_at(&self, tip: Option<u32>) -> bool {
        *self.node.0.lock().unwrap() = tip;
        let v = active_versions(self);
        assert!(v == ActiveVersions::SAVINGS || v == ActiveVersions::NONE);
        v == ActiveVersions::SAVINGS
    }
}

impl Host for NoWallet {
    fn network(&self) -> Network {
        self.params.network
    }
    fn params(&self) -> &'static ltr_consensus::Params {
        self.params
    }
    fn wallet(&self) -> Option<Arc<Mutex<Wallet>>> {
        None
    }
    fn node(&self) -> &dyn NodeApi {
        &self.node
    }
    fn options(&self) -> WalletOptions {
        WalletOptions::default()
    }
    fn status(&self) -> SyncStatus {
        SyncStatus::default()
    }
    fn wake(&self) {}
    fn send_lock(&self) -> &Mutex<()> {
        &self.send_lock
    }
    fn passwords(&self) -> &PasswordGuard {
        &self.passwords
    }
    fn unlock_origin(&self) -> Option<UnlockOrigin> {
        None
    }
    fn note_unlock(&self, _: Option<Instant>) {}
    fn note_lock(&self) {}
    fn rescan(
        &self,
        _: &Mutex<Wallet>,
        _: Option<u32>,
        _: Option<&UnlockOrigin>,
    ) -> Result<u32, WalletError> {
        Err(WalletError::Invalid(NONE.into()))
    }
    fn change_watched(&self, _: &Mutex<Wallet>, _: &mut dyn FnMut(&mut Wallet)) {}
    crate::no_wallet_directory!();
}

#[test]
fn without_a_wallet_savings_addresses_are_accepted_from_the_nodes_height() {
    // covers: [ADDR-1]
    let net = Network::Devnet;
    let svc = NoWallet::new(private_network(net, Some(500)));
    let slh = TestSlhKey::new(1);
    for lock in [slh.lock(), slh.hybrid_lock(&TestKey::new(1))] {
        let a = Address::from_lock_active(&lock, net, ActiveVersions::SAVINGS).unwrap();
        let a = a.to_string();
        // Tip 498: the next block, 499, is below the height. A node that does not answer: refused.
        for tip in [Some(498), None] {
            assert!(!svc.accepts_at(tip), "{tip:?}");
            assert!(!pslt_rules(&svc).slh_dsa, "decodepslt names it reserved");
            assert!(address(&svc, &a).is_err());
            assert_eq!(validate_address(&svc, &a)["valid"], false);
        }
        for tip in [499, 5_000] {
            assert!(svc.accepts_at(Some(tip)), "{tip}");
            assert!(pslt_rules(&svc).slh_dsa);
            assert_eq!(address(&svc, &a).unwrap().to_string(), a);
            assert_eq!(validate_address(&svc, &a)["savings"], true);
        }
    }
    // With a wait after the height, from its end ([WAL-12]).
    let waiting = NoWallet::new(private_network_waiting(net, 500, 10));
    assert!(!waiting.accepts_at(Some(499)) && !waiting.accepts_at(Some(508)));
    // Meanwhile what exists is named by the rules that protect it (docs/RPC.md, "Savings outputs").
    assert!(pslt_rules(&waiting).slh_dsa, "named at 508");
    assert!(waiting.accepts_at(Some(509)));
    // From genesis (regtest): whatever the node says. Without a height: never.
    assert!(NoWallet::new(ltr_consensus::params(Network::Regtest)).accepts_at(None));
    for net in [Network::Main, Network::Devnet] {
        assert!(!NoWallet::new(ltr_consensus::params(net)).accepts_at(Some(u32::MAX)));
    }
}

/// Where no rule has a height above 0, as on every network today, naming a PSLT's locks and judging an
/// address asks the node nothing: `decodepslt` answers without one.
#[test]
fn the_node_is_asked_for_its_height_only_where_a_later_one_is_set() {
    // covers: [ADDR-1]
    let asked = |params: &'static ltr_consensus::Params| {
        let svc = NoWallet::new(params);
        let savings = pslt_rules(&svc).slh_dsa;
        let by_rules = svc.node.1.swap(0, Ordering::SeqCst);
        active_versions(&svc);
        (savings, by_rules, svc.node.1.load(Ordering::SeqCst))
    };
    for net in [Network::Main, Network::Devnet] {
        assert_eq!(asked(ltr_consensus::params(net)), (false, 0, 0), "{net:?}");
    }
    let regtest = ltr_consensus::params(Network::Regtest);
    assert_eq!(asked(regtest), (true, 0, 0), "from genesis");
    let later = private_network(Network::Devnet, Some(500));
    assert_eq!(asked(later), (false, 1, 1), "a later height");
}
