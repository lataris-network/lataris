//! Savings outputs activated at a later height ([LOCK-6], [LOCK-7], [WAL-12]): a wallet on a private
//! test network (`ltr_consensus::testkit::private_network`) whose genesis is the testnet's, where this
//! release has no height. Everything the wallet does with savings follows the next block's height.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::path::Path;
use std::sync::Mutex;

use ltr_consensus::testkit::{TestKey, private_network, private_network_waiting};
use ltr_consensus::{Params, WitnessRules};
use ltr_node::{Node, NodeConfig};
use ltr_primitives::lock::VERSION_P2HYB;
use ltr_primitives::{
    ActiveVersions, Address, Amount, Block, BlockHash, COIN, Network, OutPoint, OutputLock,
    Transaction, Txid,
};

use super::{Batch, Wallet, WalletOptions};
use crate::coinselect::fee_for;
use crate::derive::KeyChain;
use crate::file::KdfParams;
use crate::mnemonic::Mnemonic;
use crate::pslt::{Destination, Refusal, SavingsNotice};
use crate::savings::{SavingsKind, SavingsPath};
use crate::sync::{ChainSource, sync};
use crate::{CoinControl, OutputRole, Pslt, SpendOptions};

mod late;

const NET: Network = Network::Devnet;
const PW: &str = "test password";
/// The activation height of these tests: past the first mature coinbase.
const A: u32 = 105;

impl Wallet {
    /// Follow the private test network `params`: a test's height in place of this release's. The savings
    /// keys are derived as the first unlock under a release with a height does.
    fn use_params(&mut self, params: &'static Params) {
        assert_eq!(params.genesis_hash, self.params.genesis_hash);
        self.params = params;
        let mut batch = Batch::default();
        self.top_up(&mut batch);
        self.store.commit(&batch).unwrap();
    }
}

struct Src<'a>(&'a Node);

impl ChainSource for Src<'_> {
    fn tip_height(&self) -> Result<u32, String> {
        Ok(self.0.state().chain.height())
    }
    fn block_hash(&self, height: u32) -> Result<Option<BlockHash>, String> {
        Ok(self.0.state().chain.block_hash(height))
    }
    fn block(&self, hash: &BlockHash) -> Result<Block, String> {
        let block = self.0.state().chain.read_block(hash);
        block
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "missing".into())
    }
    fn mempool_txids(&self) -> Result<Vec<Txid>, String> {
        let st = self.0.state();
        Ok(st.mempool.entries().iter().map(|e| e.txid).collect())
    }
    fn mempool_tx(&self, txid: &Txid) -> Result<Option<Transaction>, String> {
        Ok(self.0.state().mempool.get(txid).map(|e| (*e.tx).clone()))
    }
}

/// A node and a wallet on one private network.
struct Net {
    node: Node,
    wallet: Mutex<Wallet>,
    params: &'static Params,
    _dir: tempfile::TempDir,
}

impl Net {
    fn new(params: &'static Params) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = NodeConfig::new(dir.path().join("node"), NET);
        Self {
            node: Node::open_private(config, params).unwrap(),
            wallet: wallet(&dir.path().join("wallet"), 21, params),
            params,
            _dir: dir,
        }
    }

    fn mine_to(&self, height: u32, payee: &OutputLock) {
        let tip = self.node.state().chain.height();
        self.node.generate(height - tip, payee, 1_000_000).unwrap();
        self.sync();
    }

    fn mine(&self, height: u32) {
        self.mine_to(height, &TestKey::new(200).lock());
    }

    fn sync(&self) {
        sync(&self.wallet, &Src(&self.node)).unwrap();
    }

    fn with<T>(&self, f: impl FnOnce(&mut Wallet) -> T) -> T {
        f(&mut self.wallet.lock().unwrap())
    }

    /// The rules of the node's next block.
    fn rules(&self) -> WitnessRules {
        self.params
            .witness_rules(self.node.state().chain.height() + 1)
    }

    /// Finalize `f` under the next block's rules, and send it.
    fn send(&self, f: &Pslt) -> Transaction {
        let tx = f.finalize_with(self.rules(), &[]).unwrap();
        self.node.submit_tx(tx.clone()).unwrap();
        self.with(|w| w.record_sent(&tx)).unwrap();
        tx
    }
}

fn wallet(dir: &Path, words: u8, params: &'static Params) -> Mutex<Wallet> {
    let m = Mnemonic::from_entropy(&[words; 32]);
    let options = WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead: 25,
        allow_weak_kdf: false,
        encrypt_db: false,
    };
    let mut w = Wallet::create(dir, NET, PW, &m, "", 0, options).unwrap();
    w.use_params(params);
    Mutex::new(w)
}

/// Spend exactly the coin `coin`.
fn only(coin: OutPoint) -> SpendOptions {
    SpendOptions {
        coins: CoinControl {
            inputs: vec![coin],
            spend_only: true,
        },
        ..SpendOptions::default()
    }
}

/// A network with coins in the wallet and its first hybrid lock paid in block `A`.
fn paid_at_activation() -> (Net, OutPoint) {
    let n = Net::new(private_network(NET, Some(A)));
    let own = n.with(|w| w.new_address(KeyChain::Receive).unwrap());
    n.mine_to(2, &own.lock());
    n.mine(A - 1);
    let to = n.with(|w| {
        let key = w.savings_lock(SavingsKind::Hybrid, false).unwrap();
        Address::from_lock_active(&key.lock(), NET, w.active_versions()).unwrap()
    });
    let mut f = n.with(|w| {
        w.create_pslt(&[(to, Amount::from_units(4 * COIN))], 2)
            .unwrap()
    });
    n.with(|w| w.sign_pslt(&mut f)).unwrap();
    let tx = n.send(&f);
    n.mine(A);
    let coin = n.with(|w| w.savings_coins()[0]);
    assert_eq!(coin.txid, tx.txid());
    (n, coin)
}

#[test]
fn a_savings_coin_is_sized_signed_and_spent_after_a_later_activation() {
    // covers: [WAL-4] [WAL-12] [LOCK-7]
    let (n, coin) = paid_at_activation();
    let to = Address::from_lock(&TestKey::new(9).lock(), NET).unwrap();
    let pay = [(to, Amount::from_units(COIN))];
    let mut f = n.with(|w| w.create_pslt_with(&pay, 3, &only(coin)).unwrap());
    let review = n.with(|w| w.review_pslt(&f));
    assert_eq!(review.own_inputs, [true], "the wallet's own savings coin");
    assert_eq!(n.with(|w| w.sign_pslt(&mut f)).unwrap(), 1, "signed");
    let tx = n.send(&f);
    assert_eq!(tx.inputs[0].witness.items().len(), 4);
    assert_eq!(review.signed_weight, tx.weight(), "the size shown");
    assert!(f.fee().unwrap().units() >= fee_for(tx.weight(), 3));
    n.mine(A + 1);
    assert_eq!(n.with(|w| w.savings_coins()).len(), 1, "its change");

    // A replacement is sized with its savings input too ([POL-6]).
    let change = n.with(|w| w.savings_coins()[0]);
    let mut f = n.with(|w| w.create_pslt_with(&pay, 2, &only(change)).unwrap());
    n.with(|w| w.sign_pslt(&mut f)).unwrap();
    let old = n.send(&f);
    let mut r = n.with(|w| w.create_bump_pslt(&old.txid(), 5).unwrap());
    n.with(|w| w.sign_pslt(&mut r)).unwrap();
    let new = n.send(&r);
    assert!(r.fee().unwrap().units() >= fee_for(new.weight(), 5));
    assert!(new.outputs.iter().any(|o| o.lock.version == VERSION_P2HYB));
}

#[test]
fn the_wallet_offers_and_signs_savings_by_the_next_block_in_both_directions() {
    // covers: [WAL-12] [WAL-4] [LOCK-5] [LOCK-7]
    let (n, coin) = paid_at_activation();
    let to = Address::from_lock(&TestKey::new(9).lock(), NET).unwrap();
    let pay = [(to, Amount::from_units(COIN))];
    let unsigned = n.with(|w| w.create_pslt_with(&pay, 3, &only(coin)).unwrap());
    // Whether the wallet offers savings, and how many inputs of a savings spend it signs.
    let state = || {
        n.sync();
        n.with(|w| {
            let offered = w.savings_lock(SavingsKind::Hybrid, false).is_ok();
            assert_eq!(offered, w.savings_active());
            assert_eq!(offered, w.signing_rules().slh_dsa);
            assert_eq!(offered, w.recommended_savings().is_some());
            let signed = w.sign_pslt(&mut unsigned.clone()).unwrap_or_else(|e| {
                // Its savings change is not the wallet's below the height either.
                assert!(!offered && e.to_string().contains("labelled change"), "{e}");
                0
            });
            (offered, signed)
        })
    };
    let at = |height| n.node.state().chain.block_hash(height).unwrap();
    assert_eq!(state(), (true, 1), "tip A");
    // A reorganisation to A − 1 leaves the next block at the height; one to A − 2 puts it below, where
    // the input is anyone-can-spend and a signature would mean nothing.
    let (top, below) = (at(A), at(A - 1));
    n.node.invalidate_block(top).unwrap();
    assert!(state().0, "tip A − 1");
    n.node.invalidate_block(below).unwrap();
    assert_eq!(state(), (false, 0), "tip A − 2");
    n.node.reconsider_block(below).unwrap();
    n.node.reconsider_block(top).unwrap();
    assert_eq!(n.node.state().chain.height(), A);
    assert_eq!(state(), (true, 1), "tip A again");
}

#[test]
fn savings_are_offered_only_after_the_wait_and_can_be_spent_during_it() {
    // covers: [WAL-12] [ADDR-1]
    let waiting = private_network_waiting(NET, A, 4);
    let n = Net::new(private_network(NET, Some(A)));
    let own = n.with(|w| w.new_address(KeyChain::Receive).unwrap());
    n.mine_to(2, &own.lock());
    n.mine(A - 1);
    // A savings coin made in block A, as a wallet that does not wait makes one.
    let to = n.with(|w| {
        let key = w.savings_lock(SavingsKind::Hybrid, false).unwrap();
        Address::from_lock_active(&key.lock(), NET, ActiveVersions::SAVINGS).unwrap()
    });
    let mut f = n.with(|w| {
        w.create_pslt(&[(to, Amount::from_units(4 * COIN))], 2)
            .unwrap()
    });
    n.with(|w| w.sign_pslt(&mut f)).unwrap();
    n.send(&f);
    n.with(|w| w.use_params(waiting));
    n.mine(A);
    let coin = n.with(|w| w.savings_coins()[0]);

    // Tips A to A + 2: active, not offered. No lock is handed out, no savings address is paid.
    for tip in A..A + 3 {
        n.mine(tip);
        n.with(|w| {
            assert!(w.savings_active() && !w.savings_offered(), "at {tip}");
            assert_eq!(w.recommended_savings(), None);
            assert_eq!(w.active_versions(), ActiveVersions::NONE);
            let e = w.savings_lock(SavingsKind::Hybrid, true).unwrap_err();
            let wanted = format!("offer them from height {}", A + 4);
            assert!(e.to_string().contains(&wanted), "{e}");
            let pay = [(to, Amount::from_units(COIN))];
            assert!(w.create_pslt(&pay, 2).is_err());
            let all = w.create_sendall_pslt_with(&to, 2, &SpendOptions::default());
            assert!(all.is_err());
        });
    }
    // The coin already there can be spent meanwhile; its change goes to an ordinary address.
    let out = Address::from_lock(&TestKey::new(9).lock(), NET).unwrap();
    let pay = [(out, Amount::from_units(COIN))];
    let mut f = n.with(|w| w.create_pslt_with(&pay, 3, &only(coin)).unwrap());
    assert_eq!(n.with(|w| w.sign_pslt(&mut f)).unwrap(), 1);
    let tx = n.send(&f);
    assert_eq!(tx.outputs.len(), 2);
    assert!(tx.outputs.iter().all(|o| o.lock.version != VERSION_P2HYB));

    // Tip A + 3: the next block is the first one they are offered for.
    n.mine(A + 3);
    n.with(|w| {
        assert_eq!(w.recommended_savings(), Some(SavingsKind::Hybrid));
        w.savings_lock(SavingsKind::Hybrid, true).unwrap();
        let pay = [(to, Amount::from_units(COIN))];
        w.create_pslt(&pay, 2).unwrap();
    });
}

/// A PSLT of `w` paying three coins to its own hybrid savings key on `chain`, whatever the height, with the
/// label `role`, and where that output is.
fn paying_own_savings(w: &mut Wallet, chain: KeyChain, role: OutputRole) -> (Pslt, usize) {
    let path = |p: SavingsPath| p.kind == SavingsKind::Hybrid && p.chain == chain;
    let own = w.savings.values().find(|k| path(k.path)).unwrap().lock();
    let amount = Amount::from_units(3 * COIN);
    let to = Address::from_lock(&TestKey::new(9).lock(), NET).unwrap();
    let mut f = w.create_pslt(&[(to, amount)], 2).unwrap();
    let i = f.tx.outputs.iter().position(|o| o.value == amount).unwrap();
    f.tx.outputs[i].lock = own;
    f.roles[i] = role;
    (f, i)
}

/// Below the height anybody can take an output of version 0x03 or 0x04 ([LOCK-5]), also one that carries this
/// wallet's own savings key: it is counted as leaving the wallet, with a notice that says why. An offline signer knows
/// no height, so it says that instead, and does not call the wallet's real savings change a false label.
#[test]
fn an_output_to_an_own_savings_key_is_the_wallets_only_from_the_height_on() {
    // covers: [WAL-4] [WAL-12] [LOCK-5]
    use KeyChain::{Change, Receive};
    let n = Net::new(private_network(NET, Some(A)));
    let own = n.with(|w| w.new_address(Receive).unwrap());
    n.mine_to(2, &own.lock());
    let dir = tempfile::tempdir().unwrap();
    let signer = wallet(&dir.path().join("signer"), 21, n.params);
    let sent = Amount::from_units(3 * COIN);
    for (tip, in_force) in [(A - 2, false), (A - 1, true)] {
        n.mine(tip);
        for (chain, role) in [
            (Receive, OutputRole::Payment),
            (Change, OutputRole::Change),
            (Receive, OutputRole::Change),
        ] {
            let what = format!("tip {tip}, {chain:?} key labelled {role:?}");
            let (f, i) = n.with(|w| paying_own_savings(w, chain, role));
            let false_label = (chain, role) == (Receive, OutputRole::Change);

            let seen = n.with(|w| w.review_pslt(&f));
            let own = if chain == Change {
                Destination::OwnChange
            } else {
                Destination::OwnReceive
            };
            let label_refused = false_label || (role == OutputRole::Change && !in_force);
            let refused = label_refused.then_some(Refusal::FalseChange(i));
            assert_eq!(seen.refusal_kind(false), refused, "{what}");
            let signed = n.with(|w| w.sign_pslt(&mut f.clone()));
            assert_eq!(signed.is_ok(), !label_refused, "{what}");
            if in_force {
                assert_eq!(seen.destinations[i], own, "{what}");
                assert_eq!(seen.sent_away, Amount::ZERO, "{what}");
                assert_eq!(seen.notices(), Vec::<String>::new(), "{what}");
                assert_eq!(seen.savings_notices(), [], "{what}");
            } else {
                assert_eq!(seen.destinations[i], Destination::External, "{what}");
                assert_eq!(seen.sent_away, sent, "{what}");
                assert_eq!(
                    seen.leaves_wallet,
                    sent.checked_add(f.fee().unwrap()).unwrap()
                );
                let [notice] = &seen.notices()[..] else {
                    panic!("{what}: one notice")
                };
                assert!(
                    notice.starts_with(&format!("output {i} pays a savings key of this wallet"))
                );
                assert!(notice.contains("only from height 105 on"), "{notice}");
                assert!(notice.contains("anybody can take it"), "{notice}");
                let by_parts = SavingsNotice {
                    output: i,
                    from: Some(105),
                    known: true,
                };
                assert_eq!(seen.savings_notices(), [by_parts], "{what}");
            }

            // The offline signer answers the same at every height.
            let mut offline = signer.lock().unwrap();
            let seen = offline.review_pslt(&f);
            assert_eq!(seen.destinations[i], Destination::External, "{what}");
            assert_eq!(seen.sent_away, sent, "{what}");
            let refused = false_label.then_some(Refusal::FalseChange(i));
            assert_eq!(seen.refusal_kind(false), refused, "{what}");
            let [notice] = &seen.notices()[..] else {
                panic!("{what}: one notice")
            };
            assert!(notice.contains("follows no chain"), "{notice}");
            assert!(notice.contains("reached height 105"), "{notice}");
            let by_parts = SavingsNotice {
                output: i,
                from: Some(105),
                known: false,
            };
            assert_eq!(seen.savings_notices(), [by_parts], "{what}");
            assert_eq!(
                offline.sign_pslt(&mut f.clone()).is_ok(),
                !false_label,
                "{what}"
            );
        }
    }
}

#[test]
fn a_wallet_that_follows_no_chain_signs_under_the_rules_its_release_schedules() {
    // covers: [WAL-4] [WAL-12]
    // An offline signer never syncs, so it cannot know the height: it must still sign a savings input,
    // whose signature is valid at any height.
    let (n, coin) = paid_at_activation();
    let to = Address::from_lock(&TestKey::new(9).lock(), NET).unwrap();
    let pay = [(to, Amount::from_units(COIN))];
    let mut f = n.with(|w| w.create_pslt_with(&pay, 3, &only(coin)).unwrap());
    let unsigned = f.clone();
    let dir = tempfile::tempdir().unwrap();
    let signer = wallet(&dir.path().join("signer"), 21, n.params);
    {
        let mut g = signer.lock().unwrap();
        assert_eq!(g.synced_height(), None);
        assert!(!g.savings_active(), "it hands out no savings lock");
        assert!(
            !g.naming_rules().slh_dsa,
            "and names none: it knows no height"
        );
        assert_eq!(g.sign_pslt(&mut f).unwrap(), 1);
    }
    n.send(&f);
    // On a network without a height it has no savings keys: the change is not one it knows, and it
    // signs nothing.
    let never = wallet(&dir.path().join("never"), 21, private_network(NET, None));
    let mut f = unsigned;
    let e = never.lock().unwrap().sign_pslt(&mut f).unwrap_err();
    assert!(e.to_string().contains("does not pay this wallet"), "{e}");
    assert!(!f.is_complete());
}
