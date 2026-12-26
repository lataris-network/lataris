//! Address sync ([WAL-14], ADR 0021) against a fake wallet service: payments found by address,
//! the window growing with them, reorganisations, pending transactions, the wallet's own
//! broadcasts, a service that lies about bytes or relevance, and a 5,000-address restore.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::{BTreeSet, HashMap};

use ltr_consensus::testkit::{build_block, spend};
use ltr_crypto::Hash256;
use ltr_primitives::encode::Encode;
use ltr_primitives::{
    Address, Amount, Block, BlockHash, Network, OutPoint, OutputLock, Transaction, TxOut, Txid,
};
use ltr_wallet::addrsync::{
    FetchedStatus, FetchedTx, HistoryEntry, HistoryReply, MAX_KEYS_PER_REQUEST, SyncRequest,
    SyncStep, index_key,
};
use ltr_wallet::file::KdfParams;
use ltr_wallet::{KeyChain, Mnemonic, TxStatus, Wallet, WalletError, WalletOptions};

const NET: Network = Network::Regtest;
const PW: &str = "test password";

fn opts(lookahead: u32) -> WalletOptions {
    WalletOptions {
        kdf: KdfParams::INSECURE_TEST,
        lookahead,
        ..WalletOptions::default()
    }
}

fn wallet(restored: bool) -> Wallet {
    Wallet::create_vault(
        [3; 16],
        NET,
        PW,
        &Mnemonic::from_entropy(&[44; 32]),
        "",
        0,
        opts(25),
        restored,
    )
    .unwrap()
}

/// A payment of `units` to `lock` from nowhere in particular (`n` makes each one different).
fn pay(lock: &OutputLock, units: u64, n: u8) -> Transaction {
    let from = OutPoint {
        txid: Txid(Hash256::from_bytes([n; 32])),
        vout: 0,
    };
    spend(
        &[from],
        vec![TxOut {
            value: Amount::from_units(units),
            lock: lock.clone(),
        }],
    )
}

fn receive(w: &mut Wallet, index: u32) -> Address {
    w.addresses(KeyChain::Receive, index, 1).unwrap()[0].1
}

/// A wallet service over a chain and a mempool, answering as `ltr-explorer`'s would.
struct Service {
    chain: Vec<Block>,
    mempool: Vec<Transaction>,
    /// Entries per history answer before it continues (`next`).
    page: usize,
    /// Txids whose bytes it swaps for another transaction's.
    lies: HashMap<Txid, Transaction>,
    /// Txids it lists for every key.
    extra: Vec<Txid>,
}

impl Service {
    fn new() -> Self {
        let genesis = ltr_consensus::params(NET).genesis.clone();
        Self {
            chain: vec![genesis],
            mempool: Vec::new(),
            page: 1000,
            lies: HashMap::new(),
            extra: Vec::new(),
        }
    }

    fn tip(&self) -> (u32, BlockHash) {
        let h = u32::try_from(self.chain.len() - 1).unwrap();
        (h, self.chain.last().unwrap().header.hash())
    }

    /// Mine a block whose coinbase pays nobody we know, with `txs`.
    fn mine(&mut self, txs: Vec<Transaction>) {
        let parent = self.chain.last().unwrap().header;
        let h = u32::try_from(self.chain.len()).unwrap();
        let nobody = OutputLock {
            version: 1,
            program: vec![0xee; 32],
        };
        let b = build_block(
            ltr_consensus::params(NET),
            &parent,
            h,
            parent.time + 60,
            &nobody,
            Amount::ZERO,
            txs,
        );
        self.mempool
            .retain(|t| !b.txs.iter().any(|x| x.txid() == t.txid()));
        self.chain.push(b);
    }

    fn all_txs(&self) -> impl Iterator<Item = &Transaction> {
        self.chain
            .iter()
            .flat_map(|b| b.txs.iter())
            .chain(self.mempool.iter())
    }

    fn touches(&self, tx: &Transaction, keys: &BTreeSet<[u8; 32]>) -> bool {
        tx.outputs
            .iter()
            .any(|o| keys.contains(&index_key(&o.lock)))
            || tx.inputs.iter().any(|i| {
                self.all_txs()
                    .find(|t| t.txid() == i.prevout.txid)
                    .and_then(|t| t.outputs.get(i.prevout.vout as usize))
                    .is_some_and(|o| keys.contains(&index_key(&o.lock)))
            })
    }

    fn history(&self, req: &SyncRequest) -> HistoryReply {
        assert!(req.keys.len() <= MAX_KEYS_PER_REQUEST);
        let reorg = req
            .anchors
            .iter()
            .filter(|(h, hash)| self.chain.get(*h as usize).map(|b| b.header.hash()) != Some(*hash))
            .map(|(h, _)| *h)
            .min();
        let keys: BTreeSet<[u8; 32]> = req.keys.iter().copied().collect();
        let from = req.since.map_or(0, |s| s as usize + 1);
        let mut all = Vec::new();
        for (h, b) in self.chain.iter().enumerate().skip(from) {
            for (pos, tx) in b.txs.iter().enumerate() {
                if self.touches(tx, &keys) || self.extra.contains(&tx.txid()) {
                    all.push(HistoryEntry {
                        txid: tx.txid(),
                        height: u32::try_from(h).unwrap(),
                        pos: u32::try_from(pos).unwrap(),
                    });
                }
            }
        }
        let start: usize = req.after.as_deref().map_or(0, |a| a.parse().unwrap());
        let end = (start + self.page).min(all.len());
        let mut pending: Vec<Txid> = self
            .mempool
            .iter()
            .filter(|t| self.touches(t, &keys))
            .map(Transaction::txid)
            .collect();
        pending.extend(
            self.extra
                .iter()
                .filter(|t| self.mempool.iter().any(|m| m.txid() == **t)),
        );
        HistoryReply {
            tip: self.tip(),
            reorg,
            history: all[start..end].to_vec(),
            pending,
            caught_up: true,
            next: (end < all.len()).then(|| end.to_string()),
        }
    }

    fn txs(&self, txids: &[Txid]) -> Vec<FetchedTx> {
        assert!(txids.len() <= 50);
        let mut out = Vec::new();
        for txid in txids {
            let found = self.chain.iter().enumerate().find_map(|(h, b)| {
                b.txs.iter().position(|t| t.txid() == *txid).map(|p| {
                    (
                        b.txs[p].clone(),
                        FetchedStatus::Confirmed {
                            height: u32::try_from(h).unwrap(),
                            pos: u32::try_from(p).unwrap(),
                        },
                    )
                })
            });
            let found = found.or_else(|| {
                self.mempool
                    .iter()
                    .find(|t| t.txid() == *txid)
                    .map(|t| (t.clone(), FetchedStatus::Pending))
            });
            if let Some((tx, status)) = found {
                let tx = self.lies.get(txid).cloned().unwrap_or(tx);
                out.push(FetchedTx {
                    txid: *txid,
                    bytes: tx.encode(),
                    status,
                });
            }
        }
        out
    }
}

/// What one round asked.
#[derive(Default)]
struct Round {
    requests: Vec<SyncRequest>,
    steps: Vec<SyncStep>,
}

/// One full round at time `now`.
fn round_at(w: &mut Wallet, svc: &Service, now: u64) -> Result<Round, WalletError> {
    let mut r = Round::default();
    while let Some(req) = w.addr_sync_request(now)? {
        assert!(r.requests.len() < 10_000, "a round that never ends");
        let reply = svc.history(&req);
        r.requests.push(req);
        let missing = w.addr_sync_apply_history(reply)?;
        for chunk in missing.chunks(50) {
            r.steps.push(w.addr_sync_apply_txs(&svc.txs(chunk))?);
        }
    }
    Ok(r)
}

fn round(w: &mut Wallet, svc: &Service) -> Round {
    round_at(w, svc, ltr_wallet::wallet::now()).unwrap()
}

fn status(w: &Wallet, tx: &Transaction) -> Option<TxStatus> {
    w.transaction(&tx.txid()).map(|r| r.status)
}

#[test]
fn payments_to_the_wallets_keys_are_found_and_confirmed() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let mut svc = Service::new();
    let (a0, a5) = (receive(&mut w, 0), receive(&mut w, 5));
    let (t1, t2) = (pay(&a0.lock(), 7_000, 1), pay(&a5.lock(), 9_000, 2));
    svc.mine(vec![t1.clone()]);
    svc.mine(vec![]);
    svc.mine(vec![t2.clone()]);
    round(&mut w, &svc);
    assert_eq!(
        status(&w, &t1),
        Some(TxStatus::Confirmed { height: 1, pos: 1 })
    );
    assert_eq!(
        status(&w, &t2),
        Some(TxStatus::Confirmed { height: 3, pos: 1 })
    );
    assert_eq!(w.balances().total(), Amount::from_units(16_000));
    assert_eq!(w.tip(), Some(svc.tip()));
    // The next round asks only what came after the recorded tip.
    let r = round(&mut w, &svc);
    assert!(r.requests.iter().all(|q| q.since == Some(3)));
    assert!(
        r.requests
            .iter()
            .all(|q| q.anchors.first() == Some(&svc.tip()))
    );
}

#[test]
fn every_key_is_asked_once_a_round_in_shuffled_batches_of_100_to_200() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    w.rescan_with_gap(400).unwrap();
    let svc = Service::new();
    let r = round(&mut w, &svc);
    let mut asked = Vec::new();
    for q in &r.requests {
        asked.extend(q.keys.iter().copied());
    }
    let unique: BTreeSet<_> = asked.iter().copied().collect();
    assert_eq!(unique.len(), asked.len(), "a key asked twice");
    let mut expect = BTreeSet::new();
    for chain in KeyChain::ALL {
        for (_, a) in w.addresses(chain, 0, 400).unwrap() {
            expect.insert(index_key(&a.lock()));
        }
    }
    assert_eq!(unique, expect, "every key of the pool, nothing else");
    let sizes: Vec<usize> = r.requests.iter().map(|q| q.keys.len()).collect();
    assert!(sizes.iter().filter(|s| **s < 100).count() <= 1, "{sizes:?}");
    assert!(sizes.iter().all(|s| *s <= 200), "{sizes:?}");
    // Not in index order.
    let first = r.requests[0].keys.clone();
    let in_order: Vec<[u8; 32]> = w
        .addresses(KeyChain::Receive, 0, u32::try_from(first.len()).unwrap())
        .unwrap()
        .iter()
        .map(|(_, a)| index_key(&a.lock()))
        .collect();
    assert_ne!(first, in_order);
}

#[test]
fn the_window_grows_with_the_payments_found() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let mut svc = Service::new();
    // Index 24 is in the first window (25); 40 only once 24 is found to be used.
    let (a24, a40) = (receive(&mut w, 24), receive(&mut w, 40));
    let (t1, t2) = (pay(&a24.lock(), 5_000, 1), pay(&a40.lock(), 6_000, 2));
    svc.mine(vec![t1.clone(), t2.clone()]);
    let r = round(&mut w, &svc);
    assert!(
        r.steps
            .iter()
            .any(|s| matches!(s, SyncStep::More(k) if !k.is_empty()))
    );
    assert!(status(&w, &t1).is_some() && status(&w, &t2).is_some());
    assert_eq!(w.balances().total(), Amount::from_units(11_000));
    // New keys were asked from genesis.
    let late = index_key(&a40.lock());
    assert!(
        r.requests
            .iter()
            .any(|q| q.keys.contains(&late) && q.since.is_none())
    );
}

#[test]
fn keys_derived_after_an_unlock_are_asked_from_genesis() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let mut svc = Service::new();
    svc.mine(vec![]);
    round(&mut w, &svc);
    // Signing locked: the window cannot grow without the seed.
    w.lock_keys();
    let (a24, a30_lock) = (lock_at(24), lock_at(30));
    svc.mine(vec![pay(&a24, 5_000, 1)]);
    svc.mine(vec![pay(&a30_lock, 6_000, 2)]);
    round(&mut w, &svc);
    assert_eq!(w.balances().total(), Amount::from_units(5_000));
    // Unlocked: the keys past 25 are new, and asked from genesis.
    w.unlock(PW, None).unwrap();
    let r = round(&mut w, &svc);
    let k30 = index_key(&a30_lock);
    assert!(
        r.requests
            .iter()
            .any(|q| q.keys.contains(&k30) && q.since.is_none())
    );
    assert_eq!(w.balances().total(), Amount::from_units(11_000));
}

/// The lock of receive address `index` of the test words, from a wallet of its own (works
/// while the wallet under test has signing locked).
fn lock_at(index: u32) -> OutputLock {
    let mut probe = wallet(false);
    receive(&mut probe, index).lock()
}

#[test]
fn a_reorganisation_rolls_back_to_below_the_lowest_anchor_off_the_chain() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let mut svc = Service::new();
    let a = receive(&mut w, 1);
    let t = pay(&a.lock(), 8_000, 1);
    svc.mine(vec![]);
    round(&mut w, &svc);
    svc.mine(vec![t.clone()]);
    round(&mut w, &svc);
    assert_eq!(
        status(&w, &t),
        Some(TxStatus::Confirmed { height: 2, pos: 1 })
    );
    // Block 2 is replaced by two others without the payment; it is not in the mempool either.
    svc.chain.truncate(2);
    svc.mine(vec![]);
    svc.mine(vec![]);
    let r = round(&mut w, &svc);
    assert!(
        r.requests.len() >= 2,
        "the round starts again after the rollback"
    );
    assert_eq!(status(&w, &t), Some(TxStatus::Dropped));
    assert_eq!(w.balances().total(), Amount::ZERO);
    assert_eq!(w.tip(), Some(svc.tip()));
}

#[test]
fn a_pending_payment_confirms_and_a_confirmed_row_wins() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let mut svc = Service::new();
    let a = receive(&mut w, 2);
    let t = pay(&a.lock(), 3_000, 1);
    svc.mempool.push(t.clone());
    round(&mut w, &svc);
    assert_eq!(status(&w, &t), Some(TxStatus::Pending));
    // Listed confirmed and, by a slow mempool view, pending too: confirmed wins.
    svc.mine(vec![t.clone()]);
    svc.extra.push(t.txid());
    svc.mempool.push(t.clone());
    round(&mut w, &svc);
    assert_eq!(
        status(&w, &t),
        Some(TxStatus::Confirmed { height: 1, pos: 1 })
    );
    assert_eq!(w.history().len(), 1, "one row per txid");
}

#[test]
fn a_pending_payment_the_service_no_longer_lists_is_dropped() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let mut svc = Service::new();
    let a = receive(&mut w, 3);
    let t = pay(&a.lock(), 3_000, 1);
    svc.mempool.push(t.clone());
    round(&mut w, &svc);
    assert_eq!(status(&w, &t), Some(TxStatus::Pending));
    // Replaced by a payment elsewhere (RBF): gone from the mempool.
    svc.mempool.clear();
    round(&mut w, &svc);
    assert_eq!(status(&w, &t), Some(TxStatus::Dropped));
    // Back in the mempool: pending again.
    svc.mempool.push(t.clone());
    round(&mut w, &svc);
    assert_eq!(status(&w, &t), Some(TxStatus::Pending));
}

#[test]
fn the_wallets_own_broadcast_stays_pending_for_ten_minutes() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let svc = Service::new();
    let a = receive(&mut w, 4);
    let t = pay(&a.lock(), 3_000, 1);
    w.record_sent(&t).unwrap();
    let sent = w.transaction(&t.txid()).unwrap().time;
    round_at(&mut w, &svc, sent + 60).unwrap();
    assert_eq!(status(&w, &t), Some(TxStatus::Pending), "within the grace");
    round_at(&mut w, &svc, sent + 601).unwrap();
    assert_eq!(status(&w, &t), Some(TxStatus::Dropped), "past it");
}

#[test]
fn bytes_that_are_not_the_txid_asked_for_are_refused() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let mut svc = Service::new();
    let a = receive(&mut w, 0);
    let (t, other) = (pay(&a.lock(), 3_000, 1), pay(&a.lock(), 4_000, 2));
    svc.mine(vec![t.clone()]);
    svc.lies.insert(t.txid(), other);
    let e = round_at(&mut w, &svc, ltr_wallet::wallet::now()).err();
    assert!(matches!(e, Some(WalletError::Invalid(_))), "{e:?}");
    assert_eq!(w.balances().total(), Amount::ZERO);
}

#[test]
fn a_spend_of_the_wallets_coins_it_did_not_sign_is_refused() {
    // covers: [WAL-14]
    // A lying service "confirms" a transaction spending the coin the wallet's pending payment
    // spends, with a signature over another transaction. Accepting it would mark the payment
    // dropped while it can still confirm, and the user would pay again.
    let mut w = wallet(false);
    let mut svc = Service::new();
    let a = receive(&mut w, 0);
    let funding = pay(&a.lock(), 50_000_000, 1);
    svc.mine(vec![funding.clone()]);
    round(&mut w, &svc);
    let stranger = Address::from_lock(
        &OutputLock {
            version: 1,
            program: vec![0x42; 32],
        },
        NET,
    )
    .unwrap();
    let mut p = w
        .create_pslt(&[(stranger, Amount::from_units(10_000_000))], 1)
        .unwrap();
    w.sign_pslt(&mut p).unwrap();
    let payment = p.finalize().unwrap();
    w.record_sent(&payment).unwrap();
    svc.mempool.push(payment.clone());
    let thief = OutputLock {
        version: 1,
        program: vec![0x66; 32],
    };
    let mut forged = spend(
        &[payment.inputs[0].prevout],
        vec![TxOut {
            value: Amount::from_units(49_000_000),
            lock: thief,
        }],
    );
    forged.inputs[0].witness = payment.inputs[0].witness.clone();
    svc.mine(vec![forged.clone()]);
    let e = round_at(&mut w, &svc, ltr_wallet::wallet::now()).err();
    assert!(matches!(e, Some(WalletError::Invalid(_))), "{e:?}");
    assert_eq!(status(&w, &payment), Some(TxStatus::Pending));
    assert_eq!(status(&w, &forged), None);

    // The payment itself, signed by the wallet, is taken when a restored copy finds it confirmed.
    let mut svc = Service::new();
    svc.mine(vec![funding.clone()]);
    svc.mine(vec![payment.clone()]);
    let mut restored = wallet(true);
    round(&mut restored, &svc);
    assert_eq!(
        status(&restored, &payment),
        Some(TxStatus::Confirmed { height: 2, pos: 1 })
    );
}

#[test]
fn a_transaction_that_does_not_touch_the_wallet_is_not_kept() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let mut svc = Service::new();
    let stranger = OutputLock {
        version: 1,
        program: vec![0x42; 32],
    };
    let t = pay(&stranger, 3_000, 1);
    svc.mine(vec![t.clone()]);
    svc.extra.push(t.txid());
    round(&mut w, &svc);
    assert_eq!(status(&w, &t), None);
}

#[test]
fn a_long_history_answer_continues() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let mut svc = Service::new();
    svc.page = 2;
    let mut paid = Vec::new();
    for i in 0..5u8 {
        let a = receive(&mut w, u32::from(i));
        let t = pay(&a.lock(), 1_000, i + 1);
        paid.push(t.clone());
        svc.mine(vec![t]);
    }
    let r = round(&mut w, &svc);
    assert!(r.requests.iter().any(|q| q.after.is_some()));
    assert!(paid.iter().all(|t| status(&w, t).is_some()));
    assert_eq!(w.balances().total(), Amount::from_units(5_000));
}

#[test]
fn an_answer_with_a_height_no_chain_reaches_is_refused_and_asked_for_again() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let mut svc = Service::new();
    let tx = pay(&receive(&mut w, 0).lock(), 500, 1);
    svc.mine(vec![tx.clone()]);
    round(&mut w, &svc);
    svc.mine(vec![]);
    let now = ltr_wallet::wallet::now();
    let too_high = [500_000_000, u32::MAX - 1, u32::MAX];
    for h in too_high {
        let bad: [&dyn Fn(&mut HistoryReply); 3] = [
            &|r| r.tip.0 = h,
            &|r| {
                r.history = vec![HistoryEntry {
                    txid: Txid(Hash256::from_bytes([9; 32])),
                    height: h,
                    pos: 0,
                }];
            },
            &|r| r.reorg = Some(h),
        ];
        for change in bad {
            let req = w.addr_sync_request(now).unwrap().unwrap();
            let mut reply = svc.history(&req);
            change(&mut reply);
            let e = w.addr_sync_apply_history(reply).unwrap_err();
            assert!(e.to_string().contains("height"), "{e}");
            assert_eq!(w.addr_sync_request(now).unwrap(), Some(req), "asked again");
        }
        // A fetched transaction the round did not list carries its own height.
        let other = pay(&receive(&mut w, 1).lock(), 700, 2);
        let fetched = FetchedTx {
            txid: other.txid(),
            bytes: other.encode(),
            status: FetchedStatus::Confirmed { height: h, pos: 0 },
        };
        assert!(w.addr_sync_apply_txs(&[fetched]).is_err());
        assert_eq!(status(&w, &other), None);
    }
    // The wallet is as it was, and goes on with a service that answers well.
    assert_eq!(w.synced_height(), Some(1));
    round(&mut w, &svc);
    assert_eq!(w.synced_height(), Some(2));
    assert_eq!(w.balances().confirmed, Amount::from_units(500));
}

#[test]
fn only_a_recorded_tip_can_be_named_as_off_the_chain() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let mut svc = Service::new();
    let now = ltr_wallet::wallet::now();
    let named = |w: &mut Wallet, svc: &Service, h: u32| {
        let req = w.addr_sync_request(now).unwrap().unwrap();
        let mut reply = svc.history(&req);
        reply.reorg = Some(h);
        w.addr_sync_apply_history(reply)
    };
    // No tip recorded: there is nothing to roll back.
    assert!(named(&mut w, &svc, 0).is_err());
    svc.mine(vec![]);
    round(&mut w, &svc);
    assert!(named(&mut w, &svc, 0).is_err());
    assert_eq!(w.synced_height(), Some(1));
    assert!(named(&mut w, &svc, 1).is_ok());
    assert_eq!(w.synced_height(), None);
}

#[test]
fn a_continued_answer_must_go_on_from_where_the_last_one_ended() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let mut svc = Service::new();
    let lock = receive(&mut w, 0).lock();
    for n in 1..=3 {
        svc.mine(vec![pay(&lock, 100, n)]);
    }
    svc.page = 1;
    let now = ltr_wallet::wallet::now();
    let req = w.addr_sync_request(now).unwrap().unwrap();
    let first = svc.history(&req);
    assert!(first.next.is_some());
    // An empty page that says there is more.
    let mut empty = first.clone();
    empty.history.clear();
    assert!(w.addr_sync_apply_history(empty).is_err());
    w.addr_sync_apply_history(first.clone()).unwrap();
    // The same page again, with another continuation.
    let again = w.addr_sync_request(now).unwrap().unwrap();
    assert_eq!(again.after, first.next);
    let mut same = first;
    same.next = Some("7".into());
    assert!(w.addr_sync_apply_history(same).is_err());
    // The round ends with the right pages.
    let fetch = |w: &mut Wallet, missing: Vec<Txid>| {
        for chunk in missing.chunks(50) {
            w.addr_sync_apply_txs(&svc.txs(chunk)).unwrap();
        }
    };
    let all: Vec<Txid> = svc.chain[1..].iter().map(|b| b.txs[1].txid()).collect();
    fetch(&mut w, all);
    while let Some(req) = w.addr_sync_request(now).unwrap() {
        let missing = w.addr_sync_apply_history(svc.history(&req)).unwrap();
        fetch(&mut w, missing);
    }
    assert_eq!(w.balances().confirmed, Amount::from_units(300));
}

#[test]
fn a_history_that_never_ends_is_refused_and_the_next_round_starts_over() {
    // covers: [WAL-14]
    let mut w = wallet(false);
    let mut svc = Service::new();
    let tx = pay(&receive(&mut w, 0).lock(), 500, 1);
    svc.mine(vec![tx.clone()]);
    let now = ltr_wallet::wallet::now();
    // One transaction, ever higher up, and always more to come: each answer goes on from the one before.
    let mut refused = None;
    let first = svc.history(&w.addr_sync_request(now).unwrap().unwrap());
    for n in 1..=5_000_u32 {
        assert!(w.addr_sync_request(now).unwrap().is_some());
        let mut reply = first.clone();
        reply.history = vec![HistoryEntry {
            txid: Txid(Hash256::from_bytes([9; 32])),
            height: n,
            pos: 0,
        }];
        reply.next = Some(n.to_string());
        if let Err(e) = w.addr_sync_apply_history(reply) {
            refused = Some((n, e.to_string()));
            break;
        }
    }
    let (answers, why) = refused.expect("the round ends");
    assert!(why.contains("does not end"), "{why}");
    // Room for the longest history there may be, at the service's 1,000 entries an answer.
    assert!(answers > 1_000, "{answers}");
    // The next round begins with new requests, and ends with a service that answers well.
    assert_eq!(w.addr_sync_request(now).unwrap().unwrap().after, None);
    round(&mut w, &svc);
    assert_eq!(status(&w, &tx).map(|_| ()), Some(()));
    assert_eq!(w.balances().confirmed, Amount::from_units(500));
}

#[test]
fn a_restore_with_a_5000_address_window_finishes() {
    // covers: [WAL-14]
    let mut w = wallet(true);
    w.rescan_with_gap(ltr_wallet::MAX_RESCAN_GAP).unwrap();
    let mut svc = Service::new();
    let a = receive(&mut w, 1_000);
    let t = pay(&a.lock(), 2_500, 1);
    svc.mine(vec![t.clone()]);
    assert!(w.restore_scanning());
    let r = round(&mut w, &svc);
    assert_eq!(
        status(&w, &t),
        Some(TxStatus::Confirmed { height: 1, pos: 1 })
    );
    assert!(
        !w.restore_scanning(),
        "a caught-up round ends the restore scan"
    );
    assert!(!w.rescanning());
    // Used index 1,000 plus the window on receive, the window on change.
    let asked: usize = r.requests.iter().map(|q| q.keys.len()).sum();
    assert_eq!(asked, 6_001 + 5_000);
    assert!(
        r.requests.len() <= 11_001 / 100 + 4,
        "{} requests",
        r.requests.len()
    );
}

#[test]
fn after_a_wide_restore_the_rounds_ask_only_up_to_the_last_used_key_and_the_lookahead() {
    // covers: [WAL-14]
    // The wallet service allows 20,000 keys per visitor in 10 minutes: a vault that went on asking
    // its whole 5,000-address restore window every round would be refused within two rounds.
    let mut w = wallet(true);
    w.rescan_with_gap(ltr_wallet::MAX_RESCAN_GAP).unwrap();
    let mut svc = Service::new();
    let a = receive(&mut w, 1_000);
    let far = index_key(&receive(&mut w, 1_300).lock());
    svc.mine(vec![pay(&a.lock(), 2_500, 1)]);
    round(&mut w, &svc);
    assert!(!w.restore_scanning());

    // A payment inside the window after the last used key is still found.
    let near = receive(&mut w, 1_010);
    let t = pay(&near.lock(), 3_000, 2);
    svc.mine(vec![t.clone()]);
    let r = round(&mut w, &svc);
    let asked: Vec<[u8; 32]> = r.requests.iter().flat_map(|q| q.keys.clone()).collect();
    assert!(asked.len() < 1_200, "{} keys asked", asked.len());
    assert!(
        !asked.contains(&far),
        "a key far past the last used one was asked"
    );
    assert_eq!(
        status(&w, &t),
        Some(TxStatus::Confirmed { height: 2, pos: 1 })
    );
}

#[test]
fn a_payment_whose_bytes_did_not_come_once_is_found_by_the_next_round() {
    // covers: [WAL-14]
    // A `/txs` answer that is refused (or lost on the way): the payment it was for must not be missing
    // from the wallet for good.
    let mut lost = 0;
    for refusal in 0..3 {
        let mut w = wallet(false);
        let mut svc = Service::new();
        svc.mine(vec![]);
        round(&mut w, &svc);
        let tx = pay(&receive(&mut w, 0).lock(), 500, 1);
        svc.mine(vec![tx.clone()]);
        let now = ltr_wallet::wallet::now();
        let mut hit = false;
        while let Some(req) = w.addr_sync_request(now).unwrap() {
            let missing = w.addr_sync_apply_history(svc.history(&req)).unwrap();
            if missing.is_empty() {
                continue;
            }
            hit = true;
            let mut bad = svc.txs(&missing);
            match refusal {
                0 => {
                    bad[0].status = FetchedStatus::Confirmed {
                        height: u32::MAX,
                        pos: 0,
                    };
                    assert!(w.addr_sync_apply_txs(&bad).is_err());
                }
                1 => {
                    bad[0].bytes = vec![1, 2, 3];
                    assert!(w.addr_sync_apply_txs(&bad).is_err());
                }
                // The request failed on the way: no answer to apply.
                _ => {}
            }
            break;
        }
        assert!(hit);
        // The service answers well from now on.
        for _ in 0..3 {
            round(&mut w, &svc);
        }
        assert_eq!(w.synced_height(), Some(2));
        svc.mine(vec![]);
        round(&mut w, &svc);
        let got = (w.balances().confirmed, status(&w, &tx));
        lost += usize::from(got.1.is_none());
    }
    assert_eq!(lost, 0, "every payment is found");
}

#[test]
fn a_pending_payment_that_is_gone_again_does_not_hold_up_the_round() {
    // covers: [WAL-14]
    // Listed as pending, gone when its bytes are asked for: the round ends as usual, and the payment is found
    // once it is in a block.
    let mut w = wallet(false);
    let mut svc = Service::new();
    svc.mine(vec![]);
    let tx = pay(&receive(&mut w, 0).lock(), 500, 1);
    svc.mempool.push(tx.clone());
    let now = ltr_wallet::wallet::now();
    let mut listed = 0;
    while let Some(req) = w.addr_sync_request(now).unwrap() {
        listed += w.addr_sync_apply_history(svc.history(&req)).unwrap().len();
    }
    assert_eq!((listed, w.synced_height()), (1, Some(1)));
    svc.mempool.clear();
    svc.mine(vec![tx.clone()]);
    round(&mut w, &svc);
    assert_eq!(
        status(&w, &tx),
        Some(TxStatus::Confirmed { height: 2, pos: 1 })
    );
}
