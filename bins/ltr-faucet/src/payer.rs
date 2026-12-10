//! Batched payouts: every interval, one transaction pays every queued claim (up to a cap).
//!
//! What a round guarantees, even across crashes: the claims of a batch are paid by at most one
//! transaction. They are never put back in the queue and never put in an unrelated transaction.
//! 1. A pending batch (signed and recorded, maybe broadcast) is settled first. If the wallet sees
//!    one of its versions in a block, its claims are paid by that version. If it sees one in the
//!    mempool, the round waits for a block. Otherwise the latest version is broadcast again (the
//!    same transaction: it can confirm only once). The node already having it in a block also
//!    counts as paid; no answer keeps the batch pending.
//!
//!    A batch that waits in the mempool longer than the bump interval (default
//!    [`DEFAULT_BUMP_AFTER_SECS`], for example while the mempool is full of better-paying
//!    transactions) is replaced as in step 2 by a version at twice the latest version's fee rate,
//!    at most the highest fee rate (default [`DEFAULT_MAX_FEE_RATE`]), and the wait starts again.
//!    The versions of a batch stay within [`MAX_VERSIONS`]; a bump the wallet cannot build is
//!    tried again only after another interval.
//! 2. When the node refuses the latest version in two rounds (an interval apart, so the wallet
//!    has seen anything it sent), it is replaced: a new transaction pays the same claims and
//!    spends **every coin the refused one spends**, plus more if the fee needs it. A refusal does
//!    not prove that the refused transaction cannot confirm (it may be in other nodes' mempools,
//!    or already in a block the wallet has not seen, with its outputs spent), but two
//!    transactions that spend the same coin cannot both confirm. Each version spends every coin
//!    of the one before it, so at most one version of a batch ever confirms. When the wallet
//!    cannot build the replacement (a coin of it is spent elsewhere), the round fails and the
//!    batch stays pending for the operator (`--abandon-batch`, docs/TESTNET.md). After
//!    [`MAX_VERSIONS`] versions the faucet stops signing new ones: a node that refuses all of them
//!    refuses for a lasting reason (a fee rate under its minimum, a policy), and each version adds
//!    a lookup to every round. Each round still broadcasts the latest version, and fails, so the
//!    status page shows that payouts are stuck until the operator acts.
//! 3. Otherwise the queued claims are signed into one transaction, which is recorded as the
//!    pending batch **before** it is broadcast. No new batch starts while one is pending.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use crate::store::{Batch, Claim, Store, StoreError};
use crate::wallet::{BroadcastError, PayWallet, TxState, WalletError};

/// Refused broadcasts of one version of a batch before it is replaced.
pub const MAX_REJECTIONS: u32 = 2;

/// Versions of one batch at most (the first and its replacements).
pub const MAX_VERSIONS: usize = 4;

/// Seconds a batch's latest version may wait in the mempool before it is replaced at a higher
/// fee rate: thirty blocks of the testnet.
pub const DEFAULT_BUMP_AFTER_SECS: u64 = 1_800;

/// The highest fee rate (units/vB) a replacement pays by default: half the wallet service's own
/// signing cap, so the wallet signs it without an override.
pub const DEFAULT_MAX_FEE_RATE: u64 = 50;

/// What a round did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing to pay.
    Idle,
    /// A block holds a transaction paying these claims.
    Paid {
        /// Its txid.
        txid: String,
        /// The claims it pays.
        claims: Vec<u64>,
    },
    /// The batch's transaction is in the mempool, waiting for a block.
    Sent {
        /// Its txid.
        txid: String,
    },
    /// A batch is pending and its fate is not known yet; tried again next round.
    Pending {
        /// Its txid.
        txid: String,
        /// Why it is still pending.
        reason: String,
    },
}

/// Why a round failed (the claims stay where they were).
#[derive(Debug, thiserror::Error)]
pub enum PayError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The wallet failed before anything was recorded.
    #[error(transparent)]
    Wallet(#[from] WalletError),
    /// The node refuses every version of the pending batch, and no more are signed.
    #[error(
        "the node refuses every version of the pending batch ({versions}, latest {txid}: {why}); \
         no more replacements are signed. Check --fee-rate against the node's minimum relay fee, \
         and see --abandon-batch in docs/TESTNET.md"
    )]
    Stuck {
        /// The latest version's txid.
        txid: String,
        /// How many versions were signed.
        versions: usize,
        /// The node's latest refusal.
        why: String,
    },
}

/// The payer's latest observations, for the status page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PayerStatus {
    /// When the last round ran (Unix seconds).
    pub last_round: Option<u64>,
    /// The last round's failure, if it failed.
    pub last_error: Option<String>,
    /// Why the pending batch is not with the network yet, when the last round left it so (the
    /// node refused it or did not answer).
    pub pending: Option<String>,
    /// The wallet's confirmed balance (units), as last read.
    pub balance: Option<u64>,
    /// An address that pays the faucet.
    pub address: Option<String>,
}

/// Pays queued claims through a wallet.
pub struct Payer<W> {
    store: Arc<Store>,
    wallet: W,
    max_claims: usize,
    fee_rate: Option<u64>,
    bump_after: u64,
    max_fee_rate: u64,
    /// When a fee bump last failed to build (Unix seconds): the next try waits an interval.
    bump_failed: Mutex<Option<u64>>,
    status: Arc<Mutex<PayerStatus>>,
}

/// One output per address, summing repeated addresses.
fn outputs_of(claims: &[Claim]) -> BTreeMap<String, u64> {
    let mut outputs: BTreeMap<String, u64> = BTreeMap::new();
    for c in claims {
        let e = outputs.entry(c.address.clone()).or_insert(0);
        *e = e.saturating_add(c.amount);
    }
    outputs
}

impl<W: PayWallet> Payer<W> {
    /// Pay from `wallet` at most `max_claims` claims per transaction, at `fee_rate` units/vB (the
    /// wallet's estimate when `None`).
    pub fn new(store: Arc<Store>, wallet: W, max_claims: usize, fee_rate: Option<u64>) -> Self {
        Self {
            store,
            wallet,
            max_claims: max_claims.max(1),
            fee_rate,
            bump_after: DEFAULT_BUMP_AFTER_SECS,
            max_fee_rate: DEFAULT_MAX_FEE_RATE,
            bump_failed: Mutex::new(None),
            status: Arc::default(),
        }
    }

    /// Replace a batch that waited `bump_after` seconds in the mempool by one at a higher fee
    /// rate, at most `max_fee_rate` units/vB.
    #[must_use]
    pub fn with_bump(mut self, bump_after: u64, max_fee_rate: u64) -> Self {
        self.bump_after = bump_after.max(1);
        self.max_fee_rate = max_fee_rate;
        self
    }

    /// The status the API shows; updated by [`Self::round`].
    pub fn status(&self) -> Arc<Mutex<PayerStatus>> {
        Arc::clone(&self.status)
    }

    /// The wallet.
    pub fn wallet(&self) -> &W {
        &self.wallet
    }

    /// One round at `now`; records its outcome in the status.
    pub fn round(&self, now: u64) -> Result<Outcome, PayError> {
        let result = self.pay(now);
        let balance = self.wallet.balance().ok();
        let mut st = self.status.lock().unwrap_or_else(PoisonError::into_inner);
        st.last_round = Some(now);
        st.last_error = result.as_ref().err().map(ToString::to_string);
        st.pending = match &result {
            Ok(Outcome::Pending { reason, .. }) => Some(reason.clone()),
            _ => None,
        };
        if balance.is_some() {
            st.balance = balance;
        }
        if st.address.is_none() {
            st.address = self.wallet.address().ok();
        }
        result
    }

    fn pay(&self, now: u64) -> Result<Outcome, PayError> {
        if let Some(batch) = self.store.pending_batch()? {
            return self.settle(&batch, now);
        }
        let claims = self.store.queued(self.max_claims)?;
        if claims.is_empty() {
            return Ok(Outcome::Idle);
        }
        self.wallet.prepare()?;
        let signed = self
            .wallet
            .create_signed(&outputs_of(&claims), self.fee_rate, &[])?;
        let batch = Batch {
            txid: signed.txid,
            pslt: signed.pslt,
            claims: claims.iter().map(|c| c.id).collect(),
            created: now,
            rejections: 0,
            replaced: Vec::new(),
            fee_rate: signed.fee_rate,
            sent: now,
        };
        self.store.begin_batch(&batch)?;
        tracing::info!(txid = %batch.txid, claims = batch.claims.len(), "batch signed and recorded");
        self.broadcast(&batch, true, now)
    }

    /// Settle a batch recorded in an earlier round (or before a restart).
    fn settle(&self, batch: &Batch, now: u64) -> Result<Outcome, PayError> {
        let mut in_mempool = None;
        for txid in batch.txids() {
            match self.wallet.tx_state(txid) {
                Ok(TxState::Confirmed) => return self.paid(batch, txid),
                Ok(TxState::Mempool) => in_mempool = in_mempool.or(Some(txid)),
                Ok(TxState::Unknown) => {}
                Err(e) => {
                    return Ok(Outcome::Pending {
                        txid: batch.txid.clone(),
                        reason: e.to_string(),
                    });
                }
            }
        }
        if let Some(txid) = in_mempool {
            let waiting = Outcome::Sent {
                txid: txid.to_owned(),
            };
            let Some(rate) = self.bump_rate(batch, now) else {
                return Ok(waiting);
            };
            tracing::warn!(
                txid = %batch.txid,
                from = ?batch.fee_rate,
                to = rate,
                "batch waited too long in the mempool: replacing it at a higher fee rate"
            );
            return match self.replace(batch, Some(rate), now) {
                // The node refused the new version: the one in the mempool still pays.
                Ok(Outcome::Pending { .. } | Outcome::Idle) => Ok(waiting),
                Ok(out) => Ok(out),
                Err(e) => {
                    tracing::warn!(txid = %batch.txid, error = %e, "fee bump failed; tried again after another interval");
                    *self
                        .bump_failed
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = Some(now);
                    Ok(waiting)
                }
            };
        }
        self.broadcast(batch, true, now)
    }

    /// The fee rate to replace `batch` at, when its latest version has waited in the mempool
    /// for the bump interval (since it was signed, and since a failed bump): twice its rate (at
    /// least one more), at most the highest fee rate. `None` when not due, when the rate is not
    /// known, at the cap, or at [`MAX_VERSIONS`].
    fn bump_rate(&self, batch: &Batch, now: u64) -> Option<u64> {
        let failed = *self
            .bump_failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let since = failed.map_or(batch.sent, |f| f.max(batch.sent));
        if now.saturating_sub(since) < self.bump_after {
            return None;
        }
        if batch.replaced.len().saturating_add(1) >= MAX_VERSIONS {
            tracing::debug!(txid = %batch.txid, "batch waits in the mempool; no more versions are signed");
            return None;
        }
        let current = batch.fee_rate?;
        let next = current
            .saturating_mul(2)
            .max(current.saturating_add(1))
            .min(self.max_fee_rate);
        (next > current).then_some(next)
    }

    /// Broadcast the batch's latest version; when it has been refused often enough and
    /// `may_replace`, replace it (signed at `now`).
    fn broadcast(&self, batch: &Batch, may_replace: bool, now: u64) -> Result<Outcome, PayError> {
        match self.wallet.broadcast(&batch.pslt) {
            Ok(_) => Ok(Outcome::Sent {
                txid: batch.txid.clone(),
            }),
            Err(BroadcastError::AlreadyConfirmed) => self.paid(batch, &batch.txid),
            Err(BroadcastError::Rejected(why)) => {
                let n = self.store.note_rejection()?;
                let versions = batch.replaced.len().saturating_add(1);
                if n < MAX_REJECTIONS || !may_replace {
                    tracing::warn!(txid = %batch.txid, %why, "batch refused; checking again next round");
                    Ok(Outcome::Pending {
                        txid: batch.txid.clone(),
                        reason: why,
                    })
                } else if versions >= MAX_VERSIONS {
                    Err(PayError::Stuck {
                        txid: batch.txid.clone(),
                        versions,
                        why,
                    })
                } else {
                    tracing::warn!(txid = %batch.txid, %why, "batch refused again: replacing it with one that spends the same coins");
                    self.replace(batch, None, now)
                }
            }
            Err(BroadcastError::Unknown(why)) => {
                tracing::warn!(txid = %batch.txid, %why, "batch outcome unknown; trying again next round");
                Ok(Outcome::Pending {
                    txid: batch.txid.clone(),
                    reason: why,
                })
            }
        }
    }

    /// Sign a new version of `batch` at `fee_rate` (the configured rate when `None`), signed at
    /// `now`: the same claims, spending every coin its latest version spends, so that at most one
    /// version can confirm. Record it, then broadcast it.
    fn replace(&self, batch: &Batch, fee_rate: Option<u64>, now: u64) -> Result<Outcome, PayError> {
        let spend = self.wallet.inputs(&batch.pslt)?;
        if spend.is_empty() {
            return Err(WalletError(format!("batch {} spends no coins", batch.txid)).into());
        }
        let mut claims = Vec::with_capacity(batch.claims.len());
        for id in &batch.claims {
            claims.push(self.store.get(*id)?.ok_or_else(|| {
                WalletError(format!("claim {id} of batch {} is missing", batch.txid))
            })?);
        }
        self.wallet.prepare()?;
        let signed =
            self.wallet
                .create_signed(&outputs_of(&claims), fee_rate.or(self.fee_rate), &spend)?;
        let Some(next) =
            self.store
                .replace_batch(&signed.txid, &signed.pslt, signed.fee_rate, now)?
        else {
            return Ok(Outcome::Idle);
        };
        tracing::info!(old = %batch.txid, txid = %next.txid, "batch replaced");
        // A refusal of the new version waits for the next rounds.
        self.broadcast(&next, false, now)
    }

    fn paid(&self, batch: &Batch, txid: &str) -> Result<Outcome, PayError> {
        self.store.finish_batch(txid)?;
        tracing::info!(%txid, claims = batch.claims.len(), "batch paid");
        Ok(Outcome::Paid {
            txid: txid.to_owned(),
            claims: batch.claims.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use std::collections::{HashMap, VecDeque};
    use std::net::IpAddr;

    use super::*;
    use crate::store::{ClaimStatus, Limits};
    use crate::wallet::Signed;

    const T0: u64 = 1_800_000_000;

    /// A wallet that records what it was asked and answers broadcasts from a script. The n-th
    /// signed transaction is `pslt-n`, txid `n` in hex; it spends the coins it was told to and
    /// one coin of its own, `c<n>:0`.
    /// What one signing was asked: the payments and the coins to spend.
    type SignCall = (BTreeMap<String, u64>, Vec<String>);

    #[derive(Default)]
    struct FakeWallet {
        signed: Mutex<Vec<SignCall>>,
        inputs: Mutex<HashMap<String, Vec<String>>>,
        broadcasts: Mutex<Vec<String>>,
        answers: Mutex<VecDeque<Result<String, BroadcastError>>>,
        states: Mutex<HashMap<String, TxState>>,
        fail_sign: Mutex<bool>,
        /// Refuse every broadcast the script does not answer.
        refuse_all: Mutex<bool>,
        /// The fee rate of each signed transaction (1 when the payer leaves it to the wallet).
        rates: Mutex<Vec<Option<u64>>>,
        /// Signing attempts, failed ones included.
        attempts: Mutex<usize>,
    }

    impl FakeWallet {
        fn answer(&self, a: Result<String, BroadcastError>) {
            self.answers.lock().unwrap().push_back(a);
        }
        fn set(&self, n: usize, state: TxState) {
            self.states.lock().unwrap().insert(txid(n), state);
        }
    }

    fn txid(n: usize) -> String {
        format!("{n:064x}")
    }

    impl PayWallet for Arc<FakeWallet> {
        fn prepare(&self) -> Result<(), WalletError> {
            Ok(())
        }
        fn create_signed(
            &self,
            outputs: &BTreeMap<String, u64>,
            fee_rate: Option<u64>,
            spend: &[String],
        ) -> Result<Signed, WalletError> {
            *self.attempts.lock().unwrap() += 1;
            if *self.fail_sign.lock().unwrap() {
                return Err(WalletError("insufficient funds".into()));
            }
            let mut s = self.signed.lock().unwrap();
            s.push((outputs.clone(), spend.to_vec()));
            let n = s.len();
            let mut coins = spend.to_vec();
            coins.push(format!("c{n}:0"));
            self.inputs
                .lock()
                .unwrap()
                .insert(format!("pslt-{n}"), coins);
            let rate = Some(fee_rate.unwrap_or(1));
            self.rates.lock().unwrap().push(rate);
            Ok(Signed {
                txid: txid(n),
                pslt: format!("pslt-{n}"),
                fee_rate: rate,
            })
        }
        fn inputs(&self, pslt: &str) -> Result<Vec<String>, WalletError> {
            self.inputs
                .lock()
                .unwrap()
                .get(pslt)
                .cloned()
                .ok_or_else(|| WalletError("not a pslt".into()))
        }
        fn broadcast(&self, pslt: &str) -> Result<String, BroadcastError> {
            self.broadcasts.lock().unwrap().push(pslt.to_owned());
            let answer = self.answers.lock().unwrap().pop_front().unwrap_or_else(|| {
                if *self.refuse_all.lock().unwrap() {
                    Err(BroadcastError::Rejected("min relay fee not met".into()))
                } else {
                    Ok("ok".into())
                }
            });
            if answer.is_ok() {
                // The node took it: the wallet sees it in the mempool.
                let n: usize = pslt.trim_start_matches("pslt-").parse().unwrap();
                self.set(n, TxState::Mempool);
            }
            answer
        }
        fn tx_state(&self, txid: &str) -> Result<TxState, WalletError> {
            Ok(self
                .states
                .lock()
                .unwrap()
                .get(txid)
                .copied()
                .unwrap_or(TxState::Unknown))
        }
        fn balance(&self) -> Result<u64, WalletError> {
            Ok(42)
        }
        fn address(&self) -> Result<String, WalletError> {
            Ok("tlt1faucet".into())
        }
    }

    fn setup(dir: &std::path::Path) -> (Arc<Store>, Arc<FakeWallet>, Payer<Arc<FakeWallet>>) {
        let store = Arc::new(Store::open(&dir.join("f.redb")).unwrap());
        let wallet = Arc::new(FakeWallet::default());
        let payer = Payer::new(Arc::clone(&store), Arc::clone(&wallet), 2, None);
        (store, wallet, payer)
    }

    fn claim(store: &Store, address: &str) -> u64 {
        let limits = Limits {
            amount: 100,
            per_address: 5,
            per_ip: 100,
            per_ip48: 100,
            window: 86_400,
            hourly_budget: 1_000_000,
            share_v4_24: 100,
            share_v6_40: 100,
            share_v6_32: 100,
        };
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        store.claim(address, ip, &limits, T0).unwrap().unwrap().id
    }

    fn status(store: &Store, id: u64) -> (ClaimStatus, Option<String>) {
        let c = store.get(id).unwrap().unwrap();
        (c.status, c.txid)
    }

    #[test]
    fn one_transaction_pays_many_claims_and_sums_repeated_addresses() {
        let dir = tempfile::tempdir().unwrap();
        let (store, wallet, payer) = setup(dir.path());
        assert_eq!(payer.round(T0).unwrap(), Outcome::Idle);
        let ids = [
            claim(&store, "tlt1a"),
            claim(&store, "tlt1a"),
            claim(&store, "tlt1b"),
        ];
        assert_eq!(
            payer.round(T0 + 60).unwrap(),
            Outcome::Sent { txid: txid(1) },
            "at most two claims per batch"
        );
        assert_eq!(
            wallet.signed.lock().unwrap()[0],
            (BTreeMap::from([("tlt1a".to_owned(), 200)]), Vec::new()),
            "one output per address"
        );
        wallet.set(1, TxState::Confirmed);
        assert_eq!(
            payer.round(T0 + 120).unwrap(),
            Outcome::Paid {
                txid: txid(1),
                claims: vec![ids[0], ids[1]],
            }
        );
        assert_eq!(
            payer.round(T0 + 180).unwrap(),
            Outcome::Sent { txid: txid(2) }
        );
        wallet.set(2, TxState::Confirmed);
        assert!(
            matches!(payer.round(T0 + 240).unwrap(), Outcome::Paid { claims, .. } if claims == [ids[2]])
        );
        assert_eq!(payer.round(T0 + 300).unwrap(), Outcome::Idle);
        for id in ids {
            assert_eq!(store.get(id).unwrap().unwrap().status, ClaimStatus::Paid);
        }
        let st = payer.status();
        let st = st.lock().unwrap();
        assert_eq!((st.balance, st.last_round), (Some(42), Some(T0 + 300)));
        assert_eq!(st.address.as_deref(), Some("tlt1faucet"));
    }

    #[test]
    fn a_payout_counts_as_paid_only_once_a_block_holds_it() {
        let dir = tempfile::tempdir().unwrap();
        let (store, wallet, payer) = setup(dir.path());
        let id = claim(&store, "tlt1a");
        assert_eq!(payer.round(T0).unwrap(), Outcome::Sent { txid: txid(1) });
        assert_eq!(
            status(&store, id),
            (ClaimStatus::Sending, Some(txid(1))),
            "accepted into the mempool is not paid yet"
        );
        assert_eq!(
            payer.round(T0 + 60).unwrap(),
            Outcome::Sent { txid: txid(1) }
        );
        // The node dropped it (expiry, eviction, a restart): the same transaction goes out again.
        wallet.set(1, TxState::Unknown);
        assert_eq!(
            payer.round(T0 + 120).unwrap(),
            Outcome::Sent { txid: txid(1) }
        );
        assert_eq!(*wallet.broadcasts.lock().unwrap(), ["pslt-1", "pslt-1"]);
        wallet.set(1, TxState::Confirmed);
        assert!(matches!(
            payer.round(T0 + 180).unwrap(),
            Outcome::Paid { .. }
        ));
        assert_eq!(status(&store, id), (ClaimStatus::Paid, Some(txid(1))));
        assert_eq!(wallet.signed.lock().unwrap().len(), 1, "signed once");
    }

    #[test]
    fn an_unknown_outcome_keeps_the_batch_and_never_signs_a_second_one() {
        let dir = tempfile::tempdir().unwrap();
        let (store, wallet, payer) = setup(dir.path());
        let id = claim(&store, "tlt1a");
        wallet.answer(Err(BroadcastError::Unknown("timeout".into())));
        wallet.answer(Err(BroadcastError::Unknown("timeout".into())));
        assert!(matches!(payer.round(T0).unwrap(), Outcome::Pending { .. }));
        assert!(matches!(
            payer.round(T0 + 60).unwrap(),
            Outcome::Pending { .. }
        ));
        claim(&store, "tlt1b");
        // The third broadcast of the same transaction succeeds, and a block takes it.
        assert_eq!(
            payer.round(T0 + 120).unwrap(),
            Outcome::Sent { txid: txid(1) }
        );
        wallet.set(1, TxState::Confirmed);
        assert_eq!(
            payer.round(T0 + 180).unwrap(),
            Outcome::Paid {
                txid: txid(1),
                claims: vec![id]
            }
        );
        assert_eq!(wallet.signed.lock().unwrap().len(), 1, "signed once");
        assert_eq!(
            *wallet.broadcasts.lock().unwrap(),
            ["pslt-1", "pslt-1", "pslt-1"],
            "the same transaction each time"
        );
        // Only now is the next claim paid, in a new transaction.
        assert_eq!(
            payer.round(T0 + 240).unwrap(),
            Outcome::Sent { txid: txid(2) }
        );
    }

    #[test]
    fn a_batch_the_wallet_already_knows_is_not_broadcast_again() {
        let dir = tempfile::tempdir().unwrap();
        let (store, wallet, payer) = setup(dir.path());
        claim(&store, "tlt1a");
        wallet.answer(Err(BroadcastError::Unknown("connection reset".into())));
        assert!(matches!(payer.round(T0).unwrap(), Outcome::Pending { .. }));
        // It reached the network after all, and the wallet saw it in a block.
        wallet.set(1, TxState::Confirmed);
        assert!(matches!(
            payer.round(T0 + 60).unwrap(),
            Outcome::Paid { .. }
        ));
        assert_eq!(wallet.broadcasts.lock().unwrap().len(), 1);
        // The node saying it is already in a block also counts as paid.
        claim(&store, "tlt1b");
        wallet.answer(Err(BroadcastError::AlreadyConfirmed));
        assert!(matches!(
            payer.round(T0 + 120).unwrap(),
            Outcome::Paid { .. }
        ));
    }

    #[test]
    fn a_refused_batch_is_replaced_by_one_spending_the_same_coins_and_paid_once() {
        // The reviewer's case: the first broadcast got no answer, but the node had taken the
        // transaction and relayed it. Later the node dropped it and refuses it (fee, or spent
        // inputs because it is in a block the wallet has not seen). Requeuing its claims would
        // pay them twice when the first transaction confirms.
        let dir = tempfile::tempdir().unwrap();
        let (store, wallet, payer) = setup(dir.path());
        let id = claim(&store, "tlt1a");
        wallet.answer(Err(BroadcastError::Unknown("timeout".into())));
        wallet.answer(Err(BroadcastError::Rejected("fee too low".into())));
        wallet.answer(Err(BroadcastError::Rejected(
            "missing or spent inputs".into(),
        )));
        assert!(matches!(payer.round(T0).unwrap(), Outcome::Pending { .. }));
        assert!(matches!(
            payer.round(T0 + 60).unwrap(),
            Outcome::Pending { .. }
        ));
        claim(&store, "tlt1b");
        // Refused twice: replaced, never requeued.
        assert_eq!(
            payer.round(T0 + 120).unwrap(),
            Outcome::Sent { txid: txid(2) }
        );
        {
            let signed = wallet.signed.lock().unwrap();
            assert_eq!(signed.len(), 2);
            assert_eq!(signed[1].0, signed[0].0, "the same payments");
            assert_eq!(
                signed[1].1,
                ["c1:0"],
                "the replacement spends every coin of the refused transaction"
            );
        }
        assert_eq!(status(&store, id), (ClaimStatus::Sending, Some(txid(2))));
        assert_eq!(
            store.queued(10).unwrap().len(),
            1,
            "only the new claim is queued"
        );
        // The replacement is refused twice too: the next one spends every coin of both.
        wallet.set(2, TxState::Unknown);
        wallet.answer(Err(BroadcastError::Rejected("fee too low".into())));
        wallet.answer(Err(BroadcastError::Rejected("fee too low".into())));
        assert!(matches!(
            payer.round(T0 + 180).unwrap(),
            Outcome::Pending { .. }
        ));
        assert_eq!(
            payer.round(T0 + 240).unwrap(),
            Outcome::Sent { txid: txid(3) }
        );
        assert_eq!(wallet.signed.lock().unwrap()[2].1, ["c1:0", "c2:0"]);
        // A peer mines the first version after all: the claim is paid by it, once.
        wallet.set(1, TxState::Confirmed);
        wallet.set(3, TxState::Unknown);
        assert_eq!(
            payer.round(T0 + 300).unwrap(),
            Outcome::Paid {
                txid: txid(1),
                claims: vec![id]
            }
        );
        assert_eq!(status(&store, id), (ClaimStatus::Paid, Some(txid(1))));
        assert_eq!(
            wallet
                .signed
                .lock()
                .unwrap()
                .iter()
                .filter(|(o, _)| o.contains_key("tlt1a"))
                .count(),
            3,
            "three versions of one batch, no unrelated transaction"
        );
    }

    #[test]
    fn a_replacement_the_wallet_cannot_build_leaves_the_batch_pending() {
        let dir = tempfile::tempdir().unwrap();
        let (store, wallet, payer) = setup(dir.path());
        let id = claim(&store, "tlt1a");
        wallet.answer(Err(BroadcastError::Rejected(
            "missing or spent inputs".into(),
        )));
        wallet.answer(Err(BroadcastError::Rejected(
            "missing or spent inputs".into(),
        )));
        assert!(matches!(payer.round(T0).unwrap(), Outcome::Pending { .. }));
        // Its coin is spent elsewhere: the wallet refuses to spend it again.
        *wallet.fail_sign.lock().unwrap() = true;
        assert!(payer.round(T0 + 60).is_err());
        assert_eq!(status(&store, id), (ClaimStatus::Sending, Some(txid(1))));
        assert!(store.pending_batch().unwrap().is_some());
        assert_eq!(store.queued(10).unwrap().len(), 0, "never requeued");
    }

    #[test]
    fn a_batch_the_node_always_refuses_stops_being_replaced_and_says_so() {
        // A fee rate under the node's minimum: every version is refused. The faucet must not sign
        // a new version every two rounds for ever, and the status must not look healthy.
        let dir = tempfile::tempdir().unwrap();
        let (store, wallet, payer) = setup(dir.path());
        let id = claim(&store, "tlt1a");
        *wallet.refuse_all.lock().unwrap() = true;
        let first = payer.round(T0).unwrap();
        assert!(matches!(first, Outcome::Pending { .. }), "{first:?}");
        {
            let st = payer.status();
            let st = st.lock().unwrap();
            assert_eq!(st.last_error, None);
            assert_eq!(
                st.pending.as_deref(),
                Some("min relay fee not met"),
                "a refused batch shows on the status page"
            );
        }
        let mut failed = 0;
        for i in 1..30u64 {
            if payer.round(T0 + 60 * i).is_err() {
                failed += 1;
            }
        }
        assert_eq!(
            wallet.signed.lock().unwrap().len(),
            MAX_VERSIONS,
            "no more versions than the cap"
        );
        let batch = store.pending_batch().unwrap().unwrap();
        assert_eq!(batch.txids().count(), MAX_VERSIONS);
        assert!(failed > 20, "the rounds after the cap fail: {failed}");
        let last = payer.status().lock().unwrap().last_error.clone().unwrap();
        assert!(last.contains("no more replacements"), "{last}");
        assert_eq!(status(&store, id).0, ClaimStatus::Sending);
        assert_eq!(store.queued(10).unwrap().len(), 0, "never requeued");
        // The latest version is still broadcast each round: once the node takes it, it pays.
        *wallet.refuse_all.lock().unwrap() = false;
        assert_eq!(
            payer.round(T0 + 3_600).unwrap(),
            Outcome::Sent {
                txid: txid(MAX_VERSIONS)
            }
        );
        let st = payer.status();
        let st = st.lock().unwrap();
        assert_eq!((st.last_error.as_ref(), st.pending.as_ref()), (None, None));
    }

    #[test]
    fn a_wallet_failure_before_signing_leaves_the_claims_queued() {
        let dir = tempfile::tempdir().unwrap();
        let (store, wallet, payer) = setup(dir.path());
        let id = claim(&store, "tlt1a");
        *wallet.fail_sign.lock().unwrap() = true;
        assert!(payer.round(T0).is_err());
        assert_eq!(store.get(id).unwrap().unwrap().status, ClaimStatus::Queued);
        assert!(
            payer
                .status()
                .lock()
                .unwrap()
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("insufficient funds"))
        );
        *wallet.fail_sign.lock().unwrap() = false;
        assert!(matches!(
            payer.round(T0 + 60).unwrap(),
            Outcome::Sent { .. }
        ));
        assert_eq!(payer.status().lock().unwrap().last_error, None);
    }

    #[test]
    fn a_batch_waiting_too_long_in_the_mempool_is_replaced_at_a_higher_fee_rate() {
        // Finding L25: a payout below the fee rates of a mempool full of other transactions
        // waited for ever. It is now replaced at twice the rate after the interval, a bounded
        // number of times.
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&dir.path().join("f.redb")).unwrap());
        let wallet = Arc::new(FakeWallet::default());
        let payer =
            Payer::new(Arc::clone(&store), Arc::clone(&wallet), 2, Some(2)).with_bump(600, 20);
        let id = claim(&store, "tlt1a");
        assert_eq!(payer.round(T0).unwrap(), Outcome::Sent { txid: txid(1) });
        assert_eq!(
            payer.round(T0 + 599).unwrap(),
            Outcome::Sent { txid: txid(1) },
            "in the mempool, not long enough"
        );
        assert_eq!(wallet.signed.lock().unwrap().len(), 1);
        assert_eq!(
            payer.round(T0 + 600).unwrap(),
            Outcome::Sent { txid: txid(2) }
        );
        assert_eq!(
            wallet.signed.lock().unwrap()[1].1,
            ["c1:0"],
            "the new version spends every coin of the one it replaces"
        );
        assert_eq!(status(&store, id), (ClaimStatus::Sending, Some(txid(2))));
        // The wait starts again with each version, and the rate doubles.
        assert_eq!(
            payer.round(T0 + 1_000).unwrap(),
            Outcome::Sent { txid: txid(2) }
        );
        assert_eq!(
            payer.round(T0 + 1_200).unwrap(),
            Outcome::Sent { txid: txid(3) }
        );
        assert_eq!(
            payer.round(T0 + 1_800).unwrap(),
            Outcome::Sent { txid: txid(4) }
        );
        assert_eq!(
            *wallet.rates.lock().unwrap(),
            [Some(2), Some(4), Some(8), Some(16)]
        );
        // At the cap of versions: no more, however long it waits.
        for i in 1..10u64 {
            assert!(matches!(
                payer.round(T0 + 1_800 + 600 * i).unwrap(),
                Outcome::Sent { .. }
            ));
        }
        assert_eq!(wallet.signed.lock().unwrap().len(), MAX_VERSIONS);
        // A block takes the first version after all: the claim is paid by it, once.
        wallet.set(1, TxState::Confirmed);
        assert_eq!(
            payer.round(T0 + 9_000).unwrap(),
            Outcome::Paid {
                txid: txid(1),
                claims: vec![id]
            }
        );
    }

    #[test]
    fn a_fee_bump_stops_at_the_highest_fee_rate_and_a_failed_one_waits_an_interval() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&dir.path().join("f.redb")).unwrap());
        let wallet = Arc::new(FakeWallet::default());
        let payer =
            Payer::new(Arc::clone(&store), Arc::clone(&wallet), 2, Some(2)).with_bump(600, 3);
        claim(&store, "tlt1a");
        assert_eq!(payer.round(T0).unwrap(), Outcome::Sent { txid: txid(1) });
        // The wallet cannot build the bump: the round still reports the batch in the mempool,
        // and the next try waits an interval.
        *wallet.fail_sign.lock().unwrap() = true;
        assert_eq!(
            payer.round(T0 + 600).unwrap(),
            Outcome::Sent { txid: txid(1) }
        );
        assert_eq!(payer.status().lock().unwrap().last_error, None);
        assert_eq!(*wallet.attempts.lock().unwrap(), 2);
        assert_eq!(
            payer.round(T0 + 660).unwrap(),
            Outcome::Sent { txid: txid(1) }
        );
        assert_eq!(*wallet.attempts.lock().unwrap(), 2, "not tried every round");
        *wallet.fail_sign.lock().unwrap() = false;
        assert_eq!(
            payer.round(T0 + 1_200).unwrap(),
            Outcome::Sent { txid: txid(2) }
        );
        // 2 → 3 (twice would be 4, over the highest rate), then nothing more.
        assert_eq!(
            payer.round(T0 + 2_400).unwrap(),
            Outcome::Sent { txid: txid(2) }
        );
        assert_eq!(*wallet.rates.lock().unwrap(), [Some(2), Some(3)]);
    }

    #[test]
    fn a_bump_the_node_refuses_leaves_the_waiting_version_in_charge() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&dir.path().join("f.redb")).unwrap());
        let wallet = Arc::new(FakeWallet::default());
        let payer =
            Payer::new(Arc::clone(&store), Arc::clone(&wallet), 2, Some(2)).with_bump(600, 50);
        claim(&store, "tlt1a");
        assert_eq!(payer.round(T0).unwrap(), Outcome::Sent { txid: txid(1) });
        wallet.answer(Err(BroadcastError::Rejected(
            "replacement fee too low".into(),
        )));
        assert_eq!(
            payer.round(T0 + 600).unwrap(),
            Outcome::Sent { txid: txid(1) },
            "the first version still waits in the mempool"
        );
        assert_eq!(payer.status().lock().unwrap().pending, None);
        // An interval after the refused version, the next one doubles its rate again.
        assert_eq!(
            payer.round(T0 + 1_200).unwrap(),
            Outcome::Sent { txid: txid(3) }
        );
        assert_eq!(*wallet.rates.lock().unwrap(), [Some(2), Some(4), Some(8)]);
        assert_eq!(wallet.signed.lock().unwrap()[2].1, ["c1:0", "c2:0"]);
    }

    #[test]
    fn a_restart_with_a_pending_batch_broadcasts_the_same_transaction() {
        // A crash after the batch was recorded and before (or while) it was broadcast.
        let dir = tempfile::tempdir().unwrap();
        let id;
        {
            let (store, wallet, payer) = setup(dir.path());
            id = claim(&store, "tlt1a");
            wallet.answer(Err(BroadcastError::Unknown("killed".into())));
            assert!(matches!(payer.round(T0).unwrap(), Outcome::Pending { .. }));
        }
        let (store, wallet, payer) = setup(dir.path());
        claim(&store, "tlt1b");
        assert_eq!(
            payer.round(T0 + 60).unwrap(),
            Outcome::Sent { txid: txid(1) }
        );
        assert!(
            wallet.signed.lock().unwrap().is_empty(),
            "nothing new was signed"
        );
        assert_eq!(*wallet.broadcasts.lock().unwrap(), ["pslt-1"]);
        wallet.set(1, TxState::Confirmed);
        assert_eq!(
            payer.round(T0 + 120).unwrap(),
            Outcome::Paid {
                txid: txid(1),
                claims: vec![id]
            }
        );
    }
}
