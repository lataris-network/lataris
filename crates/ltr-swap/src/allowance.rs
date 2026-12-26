//! What one source may cost in one step of a swap: the one place where that is limited.
//!
//! A server of a chain answers what it likes: a height far above the real one, a list of any length, a transaction
//! with ten thousand outputs, each answer as late as the timeout lets it. The next questions follow from the
//! answers, so there is always one more place where they never end. The limit is therefore not at those places. It is
//! in [`Limited`], which stands before every source of Bitcoin, Ethereum and Lataris, a maker's and a wallet's: the
//! quorums and the engines put it there themselves.
//!
//! - In each step ([`step`]) a source has a number of requests and a time. Once one of them is used up, it counts as
//!   failed until the step is over. The others have their own, whatever the one before them did.
//! - For what sends a claim or a refund ([`sending`]) it has a number and a time apart: however long it was read, what
//!   there is to send still goes through it.
//! - What it is asked only because of another source's answers ([`because_of`]) counts apart too: none uses up what the
//!   others have.
//! - A long read of an honest source goes on in the next step where it stopped: whoever reads long keeps what it has.
//!
//! A restore of the Ethereum pairs reads each index in steps too (`steps`), and the open swaps have their turn between
//! them; that of the Bitcoin pairs has limits of its own for each index. What else is asked outside of a step (a quote,
//! a new swap) holds up no swap and is not limited here.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::btc::fees::FeeRate;
use crate::btc::proof::MerkleProof;
use crate::btc::source::{BitcoinSource, ScriptUtxo, TxStatus};
use crate::btc::tx::{OutPoint, Tx};
use crate::chain::ChainTip;
use crate::clock::Clock;
use crate::error::{Result, SwapError};
use crate::eth::rpc::{Block, BlockTag, CallRequest, EthSource, LogFilter, Receipt};
use crate::eth::{Address, Log};
use crate::lataris::bump::LockChild;
use crate::lataris::{
    CarrierTx, LatarisChain, LeafSpendPlan, LtrOutPoint, LtrOutput, LtrSpend, MEMO_LEN,
    PreparedSpend, RawLtrTx,
};

/// A number of requests and a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limit {
    /// How many requests.
    pub requests: u32,
    /// How long all answers together may take. The last one may go past it, by [`LEAST_WAIT`] at most.
    pub time: Duration,
}

const fn limit(requests: u32, secs: u64) -> Limit {
    Limit {
        requests,
        time: Duration::from_secs(secs),
    }
}

/// What one source has in one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// For reading.
    pub look: Limit,
    /// For what sends a claim or a refund.
    pub send: Limit,
    /// For what it is asked because of one other source.
    pub others: Limit,
}

impl Limits {
    /// What such a source can cost in a step at most, next to `others` that are read with it.
    pub const fn most(&self, others: u32) -> Limit {
        let requests = self.look.requests + self.send.requests + self.others.requests * others;
        let last = LEAST_WAIT.as_secs();
        let reading = self.look.time.as_secs() + self.send.time.as_secs() + 2 * last;
        let secs = reading + (self.others.time.as_secs() + last) * others as u64;
        limit(requests, secs)
    }
}

/// One of several operators.
pub const OPERATOR: Limits = Limits {
    look: limit(400, 45),
    send: limit(100, 45),
    others: limit(100, 10),
};
/// A node of the user's own, alone: it is believed, and reads block by block what an operator has an index for. Only
/// one that hangs has to be left alone.
pub const OWN_NODE: Limits = Limits {
    look: limit(20_000, 60),
    send: limit(1_000, 60),
    others: limit(0, 0),
};

/// What a request is waited for at the least, however little is left.
pub const LEAST_WAIT: Duration = Duration::from_secs(5);

/// Which of its limits a source is asked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Account {
    Look,
    Send,
    /// Because of what the source with this number answered.
    Because(u64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Used {
    requests: u32,
    time: Duration,
}

/// A call of a source's method that is going on.
#[derive(Clone, Copy)]
struct Call {
    source: u64,
    account: Account,
    limit: Limit,
    since: Duration,
    /// Its first request is counted.
    counted: bool,
}

struct Step {
    clock: Arc<dyn Clock>,
    used: BTreeMap<(u64, Account), Used>,
    sending: bool,
    because_of: Option<u64>,
    call: Option<Call>,
    /// A source was not asked, for its part was used up.
    short: bool,
}

impl Step {
    /// Count one more request of `call`, if there is still one.
    fn request(&mut self, call: &Call) -> bool {
        let now = self.clock.elapsed();
        let used = self.used.entry((call.source, call.account)).or_default();
        let time = used.time.saturating_add(now.saturating_sub(call.since));
        let left = used.requests < call.limit.requests && time < call.limit.time;
        if left {
            used.requests = used.requests.saturating_add(1);
        }
        self.short |= !left;
        left
    }

    /// What is left of the time of `call`.
    fn left(&self, call: &Call) -> Duration {
        let used = self.used.get(&(call.source, call.account));
        let used = used.map_or(Duration::ZERO, |u| u.time);
        let now = self.clock.elapsed().saturating_sub(call.since);
        call.limit.time.saturating_sub(used).saturating_sub(now)
    }
}

thread_local! {
    static STEP: RefCell<Option<Step>> = const { RefCell::new(None) };
}

/// Runs its closure when it is dropped: also when a step ends by a panic.
struct After<F: FnMut()>(F);

impl<F: FnMut()> Drop for After<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// Change the step of this thread, if one is going on.
fn change<T>(f: impl FnOnce(&mut Step) -> T) -> Option<T> {
    STEP.with_borrow_mut(|s| s.as_mut().map(f))
}

/// Run `f` as one step: every source has its limits anew, by `clock`. A step within a step is a part of it.
pub fn step<T>(clock: &Arc<dyn Clock>, f: impl FnOnce() -> T) -> T {
    if STEP.with_borrow(Option::is_some) {
        return f();
    }
    STEP.set(Some(Step {
        clock: clock.clone(),
        used: BTreeMap::new(),
        sending: false,
        because_of: None,
        call: None,
        short: false,
    }));
    let _over = After(|| drop(STEP.take()));
    f()
}

/// In how many steps something is read at most ([`steps`]).
const MOST_STEPS: u32 = 30;

/// Run `f`, which can have more to read than a step allows, and goes on where it stopped: as often as it fails because
/// a source's part was used up, with `between` after each time.
pub(crate) fn steps<T>(
    clock: &Arc<dyn Clock>,
    between: &mut dyn FnMut(),
    mut f: impl FnMut() -> Result<T>,
) -> Result<T> {
    let mut made = 0;
    loop {
        let (out, short) = step(clock, || (f(), change(|s| s.short).unwrap_or_default()));
        made += 1;
        if out.is_ok() || !short || made == MOST_STEPS {
            return out;
        }
        between();
    }
}

/// Run `f`, which sends a claim or a refund, with what is needed for that.
pub(crate) fn sending<T>(f: impl FnOnce() -> T) -> T {
    let before = change(|s| std::mem::replace(&mut s.sending, true));
    let _after = After(|| {
        change(|s| s.sending = before.unwrap_or_default());
    });
    f()
}

/// Run `f`, which asks sources only because of what `source` answered.
pub(crate) fn because_of<T: ?Sized, R>(source: &Limited<T>, f: impl FnOnce() -> R) -> R {
    let before = change(|s| s.because_of.replace(source.id)).flatten();
    let _after = After(|| {
        change(|s| s.because_of = before);
    });
    f()
}

/// What is said of a source at its limit.
const USED_UP: &str = "no more requests or time in this step: it goes on in the next one";

/// A method of a source makes one more request: an error if the source has none left in this step. For whoever reaches
/// a server; a source that makes a single request a call needs nothing of this. The first request of a call was counted
/// with the call, so it is a later one that is refused: what the call sent before may have arrived, and the error does
/// not say that nothing left ([`SwapError::NeverLeft`]).
pub fn request() -> Result<()> {
    let goes_on = change(|s| {
        let Some(mut call) = s.call else { return true };
        let counted = std::mem::replace(&mut call.counted, true);
        s.call = Some(call);
        !counted || s.request(&call)
    });
    if goes_on.unwrap_or(true) {
        Ok(())
    } else {
        Err(SwapError::Http(USED_UP.into()))
    }
}

/// How long the request that is made now is waited for: `most`, or what the source has left.
pub(crate) fn patience(most: Duration) -> Duration {
    let left = change(|s| s.call.map(|call| s.left(&call))).flatten();
    left.map_or(most, |left| left.max(LEAST_WAIT).min(most))
}

/// A source with its limits (see the module documentation).
pub struct Limited<T: ?Sized> {
    inner: Arc<T>,
    id: u64,
    limits: Limits,
}

impl<T: ?Sized> Limited<T> {
    /// `inner`, for no more than `limits` in a step.
    pub fn new(inner: Arc<T>, limits: Limits) -> Arc<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Arc::new(Self {
            inner,
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            limits,
        })
    }

    /// Ask it by `f`; `sends`: that is needed to send something.
    fn ask<R>(&self, name: &str, sends: bool, f: impl FnOnce(&T) -> Result<R>) -> Result<R> {
        let begun = change(|s| {
            let (account, limit) = match s.because_of {
                Some(other) if other != self.id => (Account::Because(other), self.limits.others),
                _ if sends || s.sending => (Account::Send, self.limits.send),
                _ => (Account::Look, self.limits.look),
            };
            let call = Call {
                source: self.id,
                account,
                limit,
                since: s.clock.elapsed(),
                counted: false,
            };
            s.request(&call).then(|| s.call.replace(call))
        });
        let before = match begun {
            None => return f(&self.inner),
            Some(None) => {
                let e = SwapError::Source {
                    source_name: name.to_string(),
                    detail: USED_UP.into(),
                };
                return Err(e.never_left());
            }
            Some(Some(before)) => before,
        };
        let _over = After(|| {
            change(|s| {
                let Some(call) = std::mem::replace(&mut s.call, before) else {
                    return;
                };
                let took = s.clock.elapsed().saturating_sub(call.since);
                let used = s.used.entry((call.source, call.account)).or_default();
                used.time = used.time.saturating_add(took);
            });
        });
        f(&self.inner)
    }
}

impl BitcoinSource for Limited<dyn BitcoinSource> {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn tip(&self) -> Result<ChainTip> {
        self.ask(self.name(), false, BitcoinSource::tip)
    }
    fn block_hash(&self, height: u64) -> Result<[u8; 32]> {
        self.ask(self.name(), false, |s| s.block_hash(height))
    }
    fn header(&self, hash: &[u8; 32]) -> Result<[u8; 80]> {
        self.ask(self.name(), false, |s| s.header(hash))
    }
    fn tx(&self, txid: &[u8; 32]) -> Result<Option<Tx>> {
        self.ask(self.name(), false, |s| s.tx(txid))
    }
    fn tx_status(&self, txid: &[u8; 32]) -> Result<Option<TxStatus>> {
        self.ask(self.name(), false, |s| s.tx_status(txid))
    }
    fn merkle_proof(&self, txid: &[u8; 32]) -> Result<Option<MerkleProof>> {
        self.ask(self.name(), false, |s| s.merkle_proof(txid))
    }
    fn script_utxos(&self, script_pubkey: &[u8], since: u64) -> Result<Vec<ScriptUtxo>> {
        self.ask(self.name(), false, |s| s.script_utxos(script_pubkey, since))
    }
    fn script_history(&self, script_pubkey: &[u8], since: u64) -> Result<Vec<[u8; 32]>> {
        self.ask(self.name(), false, |s| {
            s.script_history(script_pubkey, since)
        })
    }
    fn at_tip(&self) -> Result<bool> {
        self.ask(self.name(), false, BitcoinSource::at_tip)
    }
    fn outspend(&self, outpoint: &OutPoint) -> Result<Option<[u8; 32]>> {
        self.ask(self.name(), false, |s| s.outspend(outpoint))
    }
    fn broadcast(&self, tx: &Tx) -> Result<[u8; 32]> {
        self.ask(self.name(), true, |s| s.broadcast(tx))
    }
    fn fee_estimate(&self, target_blocks: u16) -> Result<FeeRate> {
        self.ask(self.name(), true, |s| s.fee_estimate(target_blocks))
    }
}

impl EthSource for Limited<dyn EthSource> {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn operator(&self) -> &str {
        self.inner.operator()
    }
    fn new_round(&self) -> bool {
        self.inner.new_round()
    }
    fn cut_off(&self) -> bool {
        self.inner.cut_off()
    }
    fn chain_id(&self) -> Result<u64> {
        self.ask(self.name(), false, EthSource::chain_id)
    }
    fn block(&self, tag: BlockTag) -> Result<Option<Block>> {
        self.ask(self.name(), false, |s| s.block(tag))
    }
    fn code(&self, address: &Address) -> Result<Vec<u8>> {
        self.ask(self.name(), false, |s| s.code(address))
    }
    fn logs(&self, filter: &LogFilter) -> Result<Vec<Log>> {
        self.ask(self.name(), false, |s| s.logs(filter))
    }
    fn call(
        &self,
        req: &CallRequest,
        tag: BlockTag,
    ) -> Result<std::result::Result<Vec<u8>, String>> {
        self.ask(self.name(), false, |s| s.call(req, tag))
    }
    fn estimate_gas(&self, req: &CallRequest) -> Result<std::result::Result<u64, String>> {
        self.ask(self.name(), true, |s| s.estimate_gas(req))
    }
    fn nonce(&self, address: &Address, pending: bool) -> Result<u64> {
        self.ask(self.name(), false, |s| s.nonce(address, pending))
    }
    fn balance(&self, address: &Address) -> Result<u128> {
        self.ask(self.name(), false, |s| s.balance(address))
    }
    fn receipt(&self, hash: &[u8; 32]) -> Result<Option<Receipt>> {
        self.ask(self.name(), false, |s| s.receipt(hash))
    }
    fn send_raw(&self, raw: &[u8]) -> Result<[u8; 32]> {
        self.ask(self.name(), true, |s| s.send_raw(raw))
    }
    fn priority_fee(&self) -> Result<u128> {
        self.ask(self.name(), true, EthSource::priority_fee)
    }
}

/// The name of the Lataris node in an error.
const LATARIS: &str = "the Lataris node";

impl LatarisChain for Limited<dyn LatarisChain> {
    fn genesis(&self) -> [u8; 32] {
        self.inner.genesis()
    }
    fn tip(&self) -> Result<ChainTip> {
        self.ask(LATARIS, false, LatarisChain::tip)
    }
    fn at_tip(&self) -> Result<bool> {
        self.ask(LATARIS, false, LatarisChain::at_tip)
    }
    fn build_fund_tree(
        &self,
        root: &[u8; 32],
        amount: u64,
        memo: Option<&[u8; MEMO_LEN]>,
    ) -> Result<RawLtrTx> {
        self.ask(LATARIS, true, |s| s.build_fund_tree(root, amount, memo))
    }
    fn find_tree_outputs(&self, root: &[u8; 32]) -> Result<Vec<LtrOutput>> {
        self.ask(LATARIS, false, |s| s.find_tree_outputs(root))
    }
    fn leaf_spend_fee(&self, leaf_len: usize, signers: usize) -> Result<u64> {
        self.ask(LATARIS, true, |s| s.leaf_spend_fee(leaf_len, signers))
    }
    fn prepare_leaf_spend(&self, plan: &LeafSpendPlan) -> Result<PreparedSpend> {
        self.ask(LATARIS, true, |s| s.prepare_leaf_spend(plan))
    }
    fn finish_leaf_spend(
        &self,
        prepared: &PreparedSpend,
        sigs: &[Option<Vec<u8>>],
    ) -> Result<RawLtrTx> {
        self.ask(LATARIS, true, |s| s.finish_leaf_spend(prepared, sigs))
    }
    fn broadcast(&self, tx: &RawLtrTx) -> Result<()> {
        self.ask(LATARIS, true, |s| s.broadcast(tx))
    }
    fn find_spend(&self, outpoint: &LtrOutPoint) -> Result<Option<LtrSpend>> {
        self.ask(LATARIS, false, |s| s.find_spend(outpoint))
    }
    fn confirmations(&self, txid: &[u8; 32]) -> Result<Option<u32>> {
        self.ask(LATARIS, false, |s| s.confirmations(txid))
    }
    fn carriers(&self) -> Result<Vec<CarrierTx>> {
        self.ask(LATARIS, false, LatarisChain::carriers)
    }
    fn payout_address(&self) -> Result<String> {
        self.ask(LATARIS, true, LatarisChain::payout_address)
    }
    fn fee_rate_now(&self) -> u64 {
        self.inner.fee_rate_now()
    }
    fn vsize(&self, tx: &RawLtrTx) -> Result<u64> {
        self.ask(LATARIS, true, |s| s.vsize(tx))
    }
    fn rebroadcast(&self, tx: &RawLtrTx) -> Result<()> {
        self.ask(LATARIS, true, |s| s.rebroadcast(tx))
    }
    fn lock_child(&self, lock: &RawLtrTx, rate: u64, budget: u64) -> Result<Option<LockChild>> {
        self.ask(LATARIS, true, |s| s.lock_child(lock, rate, budget))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::atomic::AtomicU32;

    use super::*;
    use crate::clock::ManualClock;

    /// A source whose every answer takes so many seconds, and as many requests as it is asked for.
    struct Asked {
        clock: Arc<ManualClock>,
        secs: AtomicU64,
        requests: AtomicU32,
    }

    impl Asked {
        fn answer(&self, requests: u64) -> Result<u32> {
            for _ in 0..requests {
                request()?;
                self.requests.fetch_add(1, Ordering::SeqCst);
                let secs = self.secs.load(Ordering::SeqCst);
                self.clock.set(self.clock.now() + secs);
            }
            Ok(self.requests.load(Ordering::SeqCst))
        }
    }

    type Source = Arc<Limited<Asked>>;

    fn sources(secs: u64) -> (Arc<dyn Clock>, [Source; 2]) {
        let clock = Arc::new(ManualClock::new(1_000));
        let new = |_| {
            let asked = Asked {
                clock: clock.clone(),
                secs: AtomicU64::new(secs),
                requests: AtomicU32::new(0),
            };
            Limited::new(Arc::new(asked), OPERATOR)
        };
        (clock.clone(), [0, 1].map(new))
    }

    fn read(s: &Source, requests: u64) -> Result<u32> {
        s.ask("one", false, |a| a.answer(requests))
    }

    /// How many calls of one request each `s` answers now.
    fn answers(s: &Source) -> usize {
        (0..1_000_000).take_while(|_| read(s, 1).is_ok()).count()
    }

    /// What one uses up, the others keep; a claim is sent through it all the same; and each step begins anew.
    #[test]
    fn each_source_has_its_own_part_of_a_step() {
        let (clock, [a, b]) = sources(0);
        for _ in 0..3 {
            step(&clock, || {
                assert_eq!(answers(&a), 400);
                let e = read(&a, 1).unwrap_err();
                assert!(e.has_never_left() && matches!(e.kind(), SwapError::Source { .. }));
                assert_eq!(sending(|| answers(&a)), 100);
                assert_eq!(because_of(&b, || answers(&a)), 100);
                // Its own answers are its own cost.
                assert_eq!(because_of(&a, || answers(&a)), 0);
                assert_eq!(answers(&b), 400);
                // A step within a step is a part of it.
                assert_eq!(step(&clock, || answers(&a)), 0);
            });
        }
        // Outside of a step nothing is counted.
        assert!(read(&a, 100_000).is_ok());
    }

    /// The requests that one call makes count each, and the time of all answers together, up to what the last one
    /// is waited for.
    #[test]
    fn what_a_call_takes_counts() {
        let (clock, [a, _]) = sources(0);
        step(&clock, || {
            assert!(read(&a, 399).is_ok());
            // (Its first request went out, and may have carried something.)
            assert!(!read(&a, 2).unwrap_err().has_never_left());
            assert_eq!(a.inner.requests.load(Ordering::SeqCst), 400);
            assert_eq!(answers(&a), 0);
        });
        let (clock, [a, b]) = sources(10);
        step(&clock, || {
            assert!(read(&a, 9).is_err());
            assert_eq!(a.inner.requests.load(Ordering::SeqCst), 5);
            assert_eq!(answers(&a), 0);
            assert_eq!(answers(&b), 5);
        });
    }

    /// A request is waited for no longer than the time that is left, but long enough for an answer.
    #[test]
    fn a_request_is_waited_for_as_long_as_there_is_time() {
        let most = Duration::from_secs(30);
        let (clock, [a, _]) = sources(20);
        assert_eq!(patience(most), most);
        let waits = || {
            a.ask("one", false, |_| Ok(patience(most)))
                .unwrap()
                .as_secs()
        };
        step(&clock, || {
            assert_eq!(patience(most), most);
            assert_eq!(waits(), 30);
            read(&a, 1).unwrap();
            assert_eq!(waits(), 25);
            read(&a, 1).unwrap();
            assert_eq!(waits(), 5);
        });
    }

    /// A step that ends by a panic is over.
    #[test]
    fn a_step_ends_with_its_panic() {
        let (clock, [a, _]) = sources(0);
        let ends = std::panic::AssertUnwindSafe(|| {
            step(&clock, || {
                sending(|| a.ask("one", false, |_| -> Result<()> { panic!("ends") }))
            })
        });
        assert!(std::panic::catch_unwind(ends).is_err());
        assert!(STEP.with_borrow(Option::is_none));
    }
}
