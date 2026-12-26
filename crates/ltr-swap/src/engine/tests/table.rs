//! Every combination of what the chains can show of the two locks, for both sides, both directions, before T2,
//! between T2 and T1 and after T1, from every state that a swap with a lock out can be in: what a step sends, and how
//! the swap ends. [`crate::course`] has the same table for the decision alone; here the engine reads and acts.

use std::sync::Mutex;

use super::watching::{Locked, locked};
use super::*;
use crate::btc::source::{BitcoinSource, ScriptUtxo, TxStatus};
use crate::btc::tx::OutPoint;
use crate::chain::ChainTip;
use crate::course::{Depth, Lock};
use crate::lataris::{
    CarrierTx, LatarisChain, LeafSpendPlan, LtrOutPoint, LtrOutput, LtrSpend, PreparedSpend,
    RawLtrTx,
};
use crate::record::{LockOutPoint, Role, SwapRecord, Watch};

/// How deep a lock, and what spends it, has to be by the terms: so a block or two are not final.
pub(crate) const AGREED: u32 = 3;
pub(crate) const DEPTHS: [Depth; 3] = [Depth::Waiting, Depth::Mined, Depth::Final];
/// The spend of a lock that nobody's record knows: its id, or its marker in a made-up transaction.
const CLAIMED_BY: [u8; 32] = [0xC1; 32];
const REFUNDED_BY: [u8; 32] = [0xBA; 32];

/// What becomes of a transaction that is given to a server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Takes {
    /// The server has it, and says so.
    #[default]
    It,
    /// The server has it, and its answer is lost.
    Silently,
    /// It certainly never left: nothing answers where the server was.
    Nothing,
    /// The app ends before the first byte.
    End,
}

impl Takes {
    /// `keep` is what the server does with it; what the sender learns.
    pub(crate) fn given(self, keep: impl FnOnce()) -> Result<()> {
        match self {
            Self::It => {
                keep();
                Ok(())
            }
            Self::Silently => {
                keep();
                silent()
            }
            Self::Nothing => silent().map_err(SwapError::never_left),
            Self::End => panic!("the app ends here"),
        }
    }
}

/// What the sources of a chain show of the lock `at`, and what they were given. ([`Lock::Unclear`]: they do not
/// answer.)
pub(crate) struct Cell<L, T> {
    at: Vec<u8>,
    pub(crate) lock: L,
    value: u64,
    pub(crate) is: Lock,
    /// Deep enough to be claimed.
    pub(crate) deep: bool,
    x: [u8; 32],
    pub(crate) sent: Vec<T>,
    /// What each server does with what it is given.
    pub(crate) takes: [Takes; 2],
    /// Every answer of a Lataris node takes so many seconds of this clock, up to what it is waited for.
    pub(crate) slow: Option<(Arc<ManualClock>, u64)>,
}

type Shared<L, T> = Arc<Mutex<Cell<L, T>>>;
type OnBtc = Shared<OutPoint, Tx>;
/// (Of what is sent, for each leaf spend whether it shows x.)
pub(crate) type OnLtr = Shared<LtrOutPoint, bool>;

/// The open lock `lock` at the address `at`.
fn shown<L, T>(at: &[u8], (lock, value): (L, u64), x: [u8; 32]) -> Shared<L, T> {
    Arc::new(Mutex::new(Cell {
        at: at.to_vec(),
        lock,
        value,
        is: Lock::Open,
        deep: true,
        x,
        sent: Vec::new(),
        takes: [Takes::It; 2],
        slow: None,
    }))
}

const fn confirmations(d: Depth) -> u32 {
    match d {
        Depth::Waiting => 0,
        Depth::Mined => 1,
        Depth::Final => 10,
    }
}

/// Whether `is` shows a spend: with x, and how deep.
const fn spend(is: Lock) -> Option<(bool, Depth)> {
    match is {
        Lock::Claimed(d) => Some((true, d)),
        Lock::Back(d) => Some((false, d)),
        _ => None,
    }
}

fn silent<T>() -> Result<T> {
    Err(SwapError::Http("no answer".into()))
}

/// A Bitcoin server that shows one lock as a [`Cell`] says, and of everything else the simulated chain.
struct ShownBtc {
    inner: SimSource,
    /// Which of the two servers it is.
    n: usize,
    cell: OnBtc,
}

impl ShownBtc {
    /// What is shown of the lock, whether it is deep enough, and where it is.
    fn seen(&self) -> (Lock, bool, OutPoint) {
        let c = self.cell.lock().unwrap();
        (c.is, c.deep, c.lock)
    }

    /// The transaction that spends it, with its depth.
    fn spend(&self) -> Option<(Tx, Depth)> {
        let c = self.cell.lock().unwrap();
        let (with_x, depth) = spend(c.is)?;
        let second = if with_x { c.x.to_vec() } else { Vec::new() };
        let tx = Tx {
            version: TX_VERSION,
            inputs: vec![TxIn {
                prevout: c.lock,
                script_sig: vec![],
                sequence: SEQ_RBF,
                witness: vec![vec![1; 71], second].into(),
            }],
            outputs: vec![TxOut {
                value: c.value - 1_000,
                script_pubkey: if with_x { CLAIMED_BY } else { REFUNDED_BY }.to_vec(),
            }],
            lock_time: 0,
        };
        Some((tx, depth))
    }

    fn is_lock(&self, script: &[u8]) -> bool {
        self.cell.lock().unwrap().at == script
    }
}

impl BitcoinSource for ShownBtc {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn tip(&self) -> Result<ChainTip> {
        self.inner.tip()
    }
    fn at_tip(&self) -> Result<bool> {
        self.inner.at_tip()
    }
    fn block_hash(&self, h: u64) -> Result<[u8; 32]> {
        self.inner.block_hash(h)
    }
    fn header(&self, h: &[u8; 32]) -> Result<[u8; 80]> {
        self.inner.header(h)
    }
    fn tx(&self, t: &[u8; 32]) -> Result<Option<Tx>> {
        let (is, _, outpoint) = self.seen();
        match (self.spend(), is) {
            (Some((tx, _)), _) if tx.txid() == *t => Ok(Some(tx)),
            (_, Lock::Unclear) if *t == outpoint.txid => silent(),
            (_, Lock::Missing) if *t == outpoint.txid => Ok(None),
            _ => self.inner.tx(t),
        }
    }
    fn tx_status(&self, t: &[u8; 32]) -> Result<Option<TxStatus>> {
        let (is, deep, outpoint) = self.seen();
        let unmined = TxStatus {
            confirmed: false,
            block_height: None,
            block_hash: None,
        };
        match self.spend() {
            Some((tx, depth)) if tx.txid() == *t => {
                let n = u64::from(confirmations(depth));
                let Some(up) = n.checked_sub(1) else {
                    return Ok(Some(unmined));
                };
                let height = self.inner.tip()?.height - up;
                Ok(Some(TxStatus {
                    confirmed: true,
                    block_height: Some(height),
                    block_hash: Some(self.inner.block_hash(height)?),
                }))
            }
            _ if *t != outpoint.txid => self.inner.tx_status(t),
            _ => match is {
                Lock::Unclear => silent(),
                Lock::Missing => Ok(None),
                _ if deep => self.inner.tx_status(t),
                _ => Ok(Some(unmined)),
            },
        }
    }
    fn merkle_proof(&self, t: &[u8; 32]) -> Result<Option<crate::btc::proof::MerkleProof>> {
        let (_, deep, outpoint) = self.seen();
        if *t == outpoint.txid && !deep {
            return Ok(None);
        }
        self.inner.merkle_proof(t)
    }
    fn script_utxos(&self, s: &[u8], since: u64) -> Result<Vec<ScriptUtxo>> {
        if !self.is_lock(s) {
            return self.inner.script_utxos(s, since);
        }
        match self.seen().0 {
            Lock::Unclear => silent(),
            Lock::Open => self.inner.script_utxos(s, since),
            _ => Ok(vec![]),
        }
    }
    fn script_history(&self, s: &[u8], since: u64) -> Result<Vec<[u8; 32]>> {
        if !self.is_lock(s) {
            return self.inner.script_history(s, since);
        }
        let (is, _, outpoint) = self.seen();
        match is {
            Lock::Unclear => silent(),
            Lock::Missing => Ok(vec![]),
            _ => {
                let spend = self.spend().map(|(tx, _)| tx.txid());
                Ok([Some(outpoint.txid), spend].into_iter().flatten().collect())
            }
        }
    }
    fn outspend(&self, o: &OutPoint) -> Result<Option<[u8; 32]>> {
        let (is, _, outpoint) = self.seen();
        match is {
            _ if *o != outpoint => self.inner.outspend(o),
            Lock::Unclear => silent(),
            _ => Ok(self.spend().map(|(tx, _)| tx.txid())),
        }
    }
    fn broadcast(&self, tx: &Tx) -> Result<[u8; 32]> {
        let takes = self.cell.lock().unwrap().takes[self.n];
        takes.given(|| self.cell.lock().unwrap().sent.push(tx.clone()))?;
        Ok(tx.txid())
    }
    fn fee_estimate(&self, t: u16) -> Result<FeeRate> {
        self.inner.fee_estimate(t)
    }
}

/// The same for a Lataris node.
pub(crate) struct ShownLtr {
    inner: crate::lataris::sim::SimWallet,
    cell: OnLtr,
}

impl ShownLtr {
    /// The node of `inner`'s chain, which shows the lock of `value` at `root` as the cell says.
    pub(crate) fn new(
        inner: crate::lataris::sim::SimWallet,
        root: &[u8; 32],
        lock: (LtrOutPoint, u64),
        x: [u8; 32],
    ) -> (Arc<Self>, OnLtr) {
        let cell = shown(root, lock, x);
        let node = Self {
            inner,
            cell: cell.clone(),
        };
        (Arc::new(node), cell)
    }

    fn seen(&self) -> (Lock, bool, LtrOutPoint) {
        let c = self.cell.lock().unwrap();
        (c.is, c.deep, c.lock)
    }

    /// An answer takes its time, or more than it is waited for.
    fn waits(&self) -> Result<()> {
        let slow = self.cell.lock().unwrap().slow.clone();
        slow.map_or(Ok(()), |(clock, secs)| {
            let most = crate::allowance::patience(crate::http::TIMEOUT).as_secs();
            clock.set(clock.now() + secs.min(most));
            if secs > most { silent() } else { Ok(()) }
        })
    }
}

impl LatarisChain for ShownLtr {
    fn genesis(&self) -> [u8; 32] {
        self.inner.genesis()
    }
    fn tip(&self) -> Result<ChainTip> {
        self.waits()?;
        LatarisChain::tip(&self.inner)
    }
    fn at_tip(&self) -> Result<bool> {
        self.waits()?;
        self.inner.at_tip()
    }
    fn build_fund_tree(
        &self,
        root: &[u8; 32],
        amount: u64,
        memo: Option<&[u8; crate::memo::MEMO_LEN]>,
    ) -> Result<RawLtrTx> {
        self.inner.build_fund_tree(root, amount, memo)
    }
    fn find_tree_outputs(&self, root: &[u8; 32]) -> Result<Vec<LtrOutput>> {
        self.waits()?;
        let c = self.cell.lock().unwrap();
        match c.is {
            _ if root[..] != c.at => self.inner.find_tree_outputs(root),
            Lock::Unclear => silent(),
            Lock::Missing => Ok(vec![]),
            _ => Ok(vec![LtrOutput {
                outpoint: c.lock,
                value: c.value,
                confirmations: if c.deep { 10 } else { 0 },
            }]),
        }
    }
    fn leaf_spend_fee(&self, leaf_len: usize, signers: usize) -> Result<u64> {
        self.waits()?;
        self.inner.leaf_spend_fee(leaf_len, signers)
    }
    fn prepare_leaf_spend(&self, plan: &LeafSpendPlan) -> Result<PreparedSpend> {
        self.waits()?;
        self.inner.prepare_leaf_spend(plan)
    }
    fn finish_leaf_spend(
        &self,
        prepared: &PreparedSpend,
        sigs: &[Option<Vec<u8>>],
    ) -> Result<RawLtrTx> {
        self.inner.finish_leaf_spend(prepared, sigs)
    }
    fn broadcast(&self, tx: &RawLtrTx) -> Result<()> {
        self.waits()?;
        let shows_x = crate::lataris::sim::leaf_spend_shows_x(tx);
        let takes = self.cell.lock().unwrap().takes[0];
        takes.given(|| self.cell.lock().unwrap().sent.extend(shows_x))
    }
    fn find_spend(&self, o: &LtrOutPoint) -> Result<Option<LtrSpend>> {
        self.waits()?;
        let (is, _, outpoint) = self.seen();
        let x = self.cell.lock().unwrap().x;
        match is {
            _ if *o != outpoint => self.inner.find_spend(o),
            Lock::Unclear => silent(),
            is => Ok(spend(is).map(|(with_x, depth)| LtrSpend {
                txid: if with_x { CLAIMED_BY } else { REFUNDED_BY },
                preimage: with_x.then_some(x),
                confirmations: confirmations(depth),
            })),
        }
    }
    fn confirmations(&self, txid: &[u8; 32]) -> Result<Option<u32>> {
        self.waits()?;
        let (is, deep, outpoint) = self.seen();
        match is {
            _ if *txid != outpoint.txid => Ok(None),
            Lock::Unclear => silent(),
            Lock::Missing => Ok(None),
            _ => Ok(Some(if deep { 10 } else { 0 })),
        }
    }
    fn carriers(&self) -> Result<Vec<CarrierTx>> {
        self.inner.carriers()
    }
    fn payout_address(&self) -> Result<String> {
        self.inner.payout_address()
    }
    fn fee_rate_now(&self) -> u64 {
        self.inner.fee_rate_now()
    }
    fn vsize(&self, tx: &RawLtrTx) -> Result<u64> {
        self.inner.vsize(tx)
    }
}

/// One side of a swap on chains that show what the table says.
pub(super) struct Side {
    pub(super) o: Locked,
    role: Role,
    engine: Engine,
    store: Arc<MemStore>,
    btc: OnBtc,
    node: Arc<ShownLtr>,
    pub(super) ltr: OnLtr,
    direction: Direction,
}

/// What a swap did in some steps on unchanged chains.
#[derive(Debug)]
pub(crate) struct Ran {
    /// The states after each step.
    pub(crate) states: Vec<State>,
    /// A spend of the other lock with x was sent.
    pub(crate) claimed: bool,
    /// A spend of the own lock was sent.
    pub(crate) refunded: bool,
    /// Anything with x in it was sent.
    pub(crate) showed_x: bool,
}

/// One combination.
#[derive(Clone, Debug)]
pub(crate) struct Case {
    pub(crate) role: Role,
    /// How the swap got there.
    pub(crate) start: &'static str,
    /// Its record has a claim, so a server may have x.
    pub(crate) claim_made: bool,
    pub(crate) own: Lock,
    pub(crate) other: Lock,
    /// The other lock is deep enough to be claimed.
    pub(crate) deep: bool,
    /// The time of the own lock's refund has come, and of the other one's.
    pub(crate) due: (bool, bool),
}

/// In no block is a spend of it: whoever pays most takes it.
const fn takeable(l: Lock) -> bool {
    matches!(
        l,
        Lock::Open | Lock::Claimed(Depth::Waiting) | Lock::Back(Depth::Waiting)
    )
}

impl Case {
    /// Which of the three rules `ran` breaks, said without [`crate::course`].
    fn broken(&self, ran: &Ran) -> Vec<&'static str> {
        if self.start == WATCHED {
            return self.watch_broken(ran);
        }
        let mut broken = Vec::new();
        let mut must = |holds: bool, rule| {
            if !holds {
                broken.push(rule);
            }
        };
        let (own_due, other_due) = self.due;
        let own = self.own;
        let shown = self.claim_made
            || matches!(own, Lock::Claimed(_))
            || (self.role == Role::Taker && matches!(self.other, Lock::Claimed(_)));
        // (A maker that has not seen x has nothing to do where the taker's lock is, and does not look there.)
        let looks = shown || self.role == Role::Taker;
        let other = if looks { self.other } else { Lock::Unclear };
        // (i) An ending has a final proof, and what has one ends, with nothing sent any more.
        let ends = match (own, other) {
            (_, Lock::Claimed(Depth::Final)) => Some(State::Done),
            (Lock::Back(Depth::Final), _) => Some(State::Refunded),
            (Lock::Claimed(Depth::Final), Lock::Back(Depth::Final)) => Some(State::Lost),
            _ => None,
        };
        let last = *ran.states.last().unwrap();
        if let Some(end) = ends {
            must(ran.states.iter().all(|s| *s == end), "it does not end");
            must(!ran.claimed && !ran.refunded, "it sends after its end");
            return broken;
        }
        must(!last.is_final(), "it ends without a final proof");
        // (iii) x leaves the taker only once its checks hold: in time, with its own lock not seen spent, for a lock of
        // the agreed amount that is deep enough.
        let first = !shown
            && self.role == Role::Taker
            && matches!(self.start, "locked" | UNSENT)
            && matches!(own, Lock::Open | Lock::Missing | Lock::Unclear)
            && other == Lock::Open
            && self.deep
            && !other_due;
        must(shown || first || !ran.showed_x, "it shows x too early");
        // (ii) What is possible is done, and then nothing changes any more.
        must(
            ran.states[ran.states.len() - 2] == last,
            "it changes on and on",
        );
        let mined = other == Lock::Claimed(Depth::Mined) || own == Lock::Back(Depth::Mined);
        let claims = (shown || first) && !mined && takeable(other);
        // (Where a lock cannot be read, or is not there any more, a claim may be sent and does no harm.)
        let tries = shown && !mined && matches!(other, Lock::Unclear | Lock::Missing);
        must(tries || ran.claimed || !claims, "it does not claim");
        must(tries || !ran.claimed || claims, "it claims in vain");
        let refunds = own_due && !mined && takeable(own);
        let enough = (claims || tries) && !other_due;
        must(
            ran.refunded || !refunds || enough,
            "it does not take its lock back",
        );
        must(
            !ran.refunded || own == Lock::Unclear || refunds && (!enough || tries),
            "it refunds in vain",
        );
        broken
    }
}

/// A taker's swap whose first claim certainly reached no server: nobody has x, and all checks count as before it.
pub(crate) const UNSENT: &str = "locked, after a claim that reached nobody";
/// A taker's swap whose maker signed an early refund: that is due before T1.
const EARLY: &str = "early abort";
/// A maker's swap that locks nothing and watches both addresses.
pub(crate) const WATCHED: &str = "watching";

impl Case {
    /// The same for a swap that is only watched: its record does not know that it locked, more than one output may be
    /// at an address, and the taker may still pay until T1. So it goes on until nothing is open on either side.
    fn watch_broken(&self, ran: &Ran) -> Vec<&'static str> {
        let mut broken = Vec::new();
        let mut must = |holds: bool, rule| {
            if !holds {
                broken.push(rule);
            }
        };
        let (own_due, other_due) = self.due;
        let (own, other) = (self.own, self.other);
        let settled = |l| {
            matches!(
                l,
                Lock::Missing | Lock::Claimed(Depth::Final) | Lock::Back(Depth::Final)
            )
        };
        let shown = matches!(own, Lock::Claimed(_));
        let ends = match (own, other) {
            _ if !settled(own) || !settled(other) => None,
            (Lock::Missing, Lock::Missing) => Some(State::Abandoned),
            (_, Lock::Claimed(_)) => Some(State::Done),
            _ if !other_due => None,
            (Lock::Back(_), _) => Some(State::Refunded),
            (Lock::Claimed(_), _) => Some(State::Lost),
            _ => Some(State::Abandoned),
        };
        let last = *ran.states.last().unwrap();
        if let Some(end) = ends {
            must(last == end, "it does not end");
            must(!ran.claimed && !ran.refunded, "it sends after its end");
            return broken;
        }
        must(!last.is_final(), "it ends without a final proof");
        must(
            ran.states[ran.states.len() - 2] == last,
            "it changes on and on",
        );
        let claims = shown && takeable(other);
        let tries = shown && matches!(other, Lock::Unclear | Lock::Missing);
        must(tries || ran.claimed || !claims, "it does not claim");
        must(tries || !ran.claimed || claims, "it claims in vain");
        // Its own lock comes back, over a refund that waits too. Over the taker's claim that waits only if the taker's
        // lock is gone, or can go.
        let gone = matches!(other, Lock::Missing | Lock::Back(Depth::Final));
        let needs = match own {
            Lock::Claimed(_) => gone || other_due && (claims || tries),
            _ => true,
        };
        let may = needs || other_due && !matches!(other, Lock::Claimed(Depth::Final));
        let due = own_due && takeable(own);
        must(
            ran.refunded || !(due && needs),
            "it does not take its lock back",
        );
        must(
            !ran.refunded || own == Lock::Unclear || due && may,
            "it refunds in vain",
        );
        broken
    }
}

/// What the walk through a table found.
pub(crate) struct Table {
    /// Of which direction.
    of: String,
    seen: usize,
    broken: Vec<String>,
}

impl Table {
    pub(crate) fn new(of: &impl std::fmt::Debug) -> Self {
        Self {
            of: format!("{of:?}"),
            seen: 0,
            broken: Vec::new(),
        }
    }

    pub(crate) fn add(&mut self, case: &Case, ran: &Ran) {
        self.seen += 1;
        let broken = case.broken(ran);
        if !broken.is_empty() {
            self.broken
                .push(format!("{}: {case:?}: {ran:?}", broken.join(", ")));
        }
    }

    /// Every combination, `least` or more, keeps the rules.
    pub(crate) fn holds(&self, least: usize) {
        let first = self.broken.iter().take(12).cloned().collect::<Vec<_>>();
        assert!(
            first.is_empty(),
            "{}: {} of {}:\n{}",
            self.of,
            self.broken.len(),
            self.seen,
            first.join("\n")
        );
        assert!(self.seen >= least, "{}", self.seen);
    }
}

/// The server at `n` of the two, which show the lock as `cell` says.
fn server(w: &World, n: usize, cell: &OnBtc) -> Arc<dyn BitcoinSource> {
    Arc::new(ShownBtc {
        inner: w.btc.source(["a", "b"][n]),
        n,
        cell: cell.clone(),
    })
}

const fn wallet(role: Role) -> &'static str {
    match role {
        Role::Taker => "taker",
        Role::Maker => "maker",
    }
}

/// The engine of one side with the records of `store`, which reads Bitcoin from `servers`.
fn reading(
    w: &World,
    role: Role,
    servers: Vec<Arc<dyn BitcoinSource>>,
    store: &Arc<MemStore>,
    node: &Arc<ShownLtr>,
) -> Engine {
    let seed = match role {
        Role::Taker => w.taker_keys_seed,
        Role::Maker => [2u8; 64],
    };
    let wallet = Arc::new(w.ltr.wallet(wallet(role)));
    Engine::new(EngineParts {
        keys: SwapKeys::from_seed(&seed, w.nets).unwrap(),
        store: store.clone(),
        btc: Arc::new(BtcQuorum::new(servers, w.nets.bitcoin).unwrap()),
        ltr: node.clone(),
        rules: Arc::new(SpecTreeRules),
        clock: w.clock.clone(),
    })
    .unwrap()
    .with_rounds(NeverStill::new(w.clock.clone(), wallet))
}

impl Side {
    pub(super) fn new(direction: Direction, role: Role) -> Self {
        let o = locked(direction);
        let w = &o.w;
        for _ in 0..AGREED {
            w.advance(60);
        }
        // (It sees its own lock's output.)
        assert_eq!(w.maker_state(&o.id), State::Locked);
        let taker = o.taker_before.clone();
        let maker = w.maker.store().get(&o.id).unwrap().unwrap();
        assert_eq!((taker.state, maker.state), (State::Locked, State::Locked));
        let (own, others) = (taker.own_outpoint.unwrap(), maker.own_outpoint.unwrap());
        let (on_btc, on_ltr) = match direction {
            Direction::SellBtcForLtr => (own, others),
            Direction::SellLtrForBtc => (others, own),
        };
        let (
            LockOutPoint::Bitcoin { outpoint: on_btc },
            LockOutPoint::Lataris { outpoint: on_ltr },
        ) = (on_btc, on_ltr)
        else {
            panic!("a lock on each chain");
        };
        let keys = SwapKeys::from_seed(&w.taker_keys_seed, w.nets).unwrap();
        let x = *keys.preimage(taker.n).unwrap();
        let btc = shown(&o.terms.btc_script_pubkey, (on_btc, SATS), x);
        let servers = [0, 1].map(|n| server(w, n, &btc));
        let (node, ltr) = ShownLtr::new(
            w.ltr.wallet(wallet(role)),
            &o.terms.lataris_root,
            (on_ltr, LTR),
            x,
        );
        let store = Arc::new(MemStore::default());
        let engine = reading(w, role, servers.to_vec(), &store, &node);
        Self {
            o,
            role,
            engine,
            store,
            btc,
            node,
            ltr,
            direction,
        }
    }

    /// The server at `n`.
    pub(super) fn server(&self, n: usize) -> Arc<dyn BitcoinSource> {
        server(&self.o.w, n, &self.btc)
    }

    /// From now on this side reads Bitcoin from `servers`.
    pub(super) fn reads(&mut self, servers: Vec<Arc<dyn BitcoinSource>>) {
        self.engine = reading(&self.o.w, self.role, servers, &self.store, &self.node);
    }

    /// One step on `rec` while the chains show that ([`Self::run`]); what is stored after it.
    pub(super) fn once(&self, rec: &SwapRecord, shown: (Lock, Lock, bool)) -> SwapRecord {
        self.show(rec, shown);
        let _ = self.engine.step(&rec.id);
        self.store.get_sync(&rec.id)
    }

    /// The record that this side has while both locks are out.
    pub(super) fn record(&self) -> SwapRecord {
        let mut rec = match self.role {
            Role::Taker => self.o.taker_before.clone(),
            Role::Maker => self.o.w.maker.store().get(&self.o.id).unwrap().unwrap(),
        };
        let mut terms = rec.terms().unwrap();
        (terms.confirmations_c1, terms.confirmations_c2) = (AGREED, AGREED);
        rec.terms.bytes = terms.encode();
        rec
    }

    /// The chain of the own lock is Bitcoin.
    fn own_is_btc(&self) -> bool {
        (self.direction == Direction::SellBtcForLtr) == (self.role == Role::Taker)
    }

    /// From now on the servers do that with what they are given.
    pub(super) fn takes(&self, takes: [Takes; 2]) {
        self.btc.lock().unwrap().takes = takes;
        self.ltr.lock().unwrap().takes = takes;
    }

    /// The chains show `own` and `other`, and `rec` is what this side has stored.
    fn show(&self, rec: &SwapRecord, (own, other, deep): (Lock, Lock, bool)) {
        {
            let (mut btc, mut ltr) = (self.btc.lock().unwrap(), self.ltr.lock().unwrap());
            (btc.sent, ltr.sent) = (vec![], vec![]);
            if self.own_is_btc() {
                (btc.is, ltr.is, btc.deep, ltr.deep) = (own, other, true, deep);
            } else {
                (btc.is, ltr.is, btc.deep, ltr.deep) = (other, own, deep, true);
            }
        }
        let mut rec = rec.clone();
        rec.version = self.store.get(&rec.id).unwrap().map_or(0, |r| r.version) + 1;
        self.store.put(&rec).unwrap();
    }

    /// Let the chains show that, and make a step on `rec` in which the app ends ([`Takes::End`]); what is stored.
    pub(super) fn ends_in(&self, rec: &SwapRecord, shown: (Lock, Lock, bool)) -> SwapRecord {
        self.show(rec, shown);
        let step = std::panic::AssertUnwindSafe(|| self.engine.step(&rec.id));
        assert!(std::panic::catch_unwind(step).is_err(), "it goes on");
        self.store.get_sync(&rec.id)
    }

    /// Let the chains show that (own lock, other lock, whether that is deep enough), then make steps on `rec` until
    /// nothing changes any more.
    pub(super) fn run(&self, rec: &SwapRecord, shown: (Lock, Lock, bool)) -> (Ran, SwapRecord) {
        self.show(rec, shown);
        let mut states = vec![];
        for _ in 0..4 {
            // (A step that fails changes nothing.)
            let _ = self.engine.step(&rec.id);
            states.push(self.store.get_sync(&rec.id).state);
        }
        // Whether a spend of the swap's lock was sent, with x or without.
        let btc = |with_x: bool| {
            let c = self.btc.lock().unwrap();
            let mut spends = c
                .sent
                .iter()
                .filter_map(|t| t.inputs.iter().find(|i| i.prevout == c.lock));
            spends.any(|i| i.witness.iter().any(|item| item == c.x) == with_x)
        };
        let ltr = |with_x: bool| self.ltr.lock().unwrap().sent.contains(&with_x);
        let (claimed, refunded) = if self.own_is_btc() {
            (ltr(true), btc(false))
        } else {
            (btc(true), ltr(false))
        };
        let ran = Ran {
            states,
            claimed,
            refunded,
            showed_x: btc(true) || ltr(true),
        };
        (ran, self.store.get_sync(&rec.id))
    }

    /// The record with the claim that this side makes before T2: the taker's first, a maker's once x is shown.
    pub(super) fn claiming(&self) -> SwapRecord {
        let own = match self.role {
            Role::Taker => Lock::Open,
            Role::Maker => Lock::Claimed(Depth::Waiting),
        };
        let rec = self.run(&self.record(), (own, Lock::Open, true)).1;
        assert_eq!(rec.state, State::Claiming);
        assert!(rec.claim.is_some());
        rec
    }

    /// The record after a first claim that certainly reached no server.
    fn unsent(&self) -> SwapRecord {
        self.takes([Takes::Nothing; 2]);
        let open = (Lock::Open, Lock::Open, true);
        let (ran, rec) = self.run(&self.record(), open);
        self.takes([Takes::It; 2]);
        assert!(!ran.showed_x && rec.claim.is_none(), "{rec:?}");
        rec
    }

    /// The records that a swap can be at, with the times that passed: how it got there, and it.
    pub(super) fn starts(
        &self,
        claiming: &SwapRecord,
        own_due: bool,
    ) -> Vec<(&'static str, SwapRecord)> {
        use Lock::{Missing, Open};
        let locked = self.record();
        let with = |rec: &SwapRecord, state| {
            let mut rec = rec.clone();
            rec.state = state;
            rec
        };
        let mut all = vec![
            ("locked", locked.clone()),
            ("claiming", claiming.clone()),
            ("refund pending", with(&locked, State::RefundPending)),
            (
                "refund pending with a claim",
                with(claiming, State::RefundPending),
            ),
        ];
        if self.role == Role::Taker {
            let mut restored = locked.clone();
            restored.restored = true;
            all.push(("restored", restored));
        } else {
            let mut watched = with(&locked, State::Watching);
            watched.watch = Some(Watch::default());
            all.push((WATCHED, watched));
        }
        if let (Role::Taker, Some(LockOutPoint::Lataris { outpoint })) =
            (self.role, locked.own_outpoint)
        {
            let terms = locked.terms().unwrap();
            let leaf = self.engine.taker_leaf(&locked, &terms).unwrap();
            let refund = self
                .engine
                .ltr_leaf_spend(&locked, outpoint, LTR, &leaf, None, 0);
            let mut early = with(&locked, State::Refunding);
            early.refund = Some(refund.unwrap().0);
            all.push((EARLY, early));
        }
        if own_due {
            let refunding = self.run(&locked, (Open, Missing, true)).1;
            assert_eq!(refunding.state, State::Refunding);
            let mut both = refunding.clone();
            (
                both.claim,
                both.other_outpoint,
                both.bumped_at,
                both.preimage,
            ) = (
                claiming.claim.clone(),
                claiming.other_outpoint,
                claiming.bumped_at,
                claiming.preimage,
            );
            all.push(("refunding", refunding));
            all.push(("refunding with a claim", both));
        }
        all
    }
}

fn walk(direction: Direction, role: Role) {
    let s = Side::new(direction, role);
    let mut locks = vec![Lock::Unclear, Lock::Missing, Lock::Open];
    locks.extend(DEPTHS.map(Lock::Claimed));
    locks.extend(DEPTHS.map(Lock::Back));
    let (t1, t2) = (s.o.terms.t1, s.o.terms.t2);
    let mut table = Table::new(&direction);
    let claiming = s.claiming();
    let unsent = (role == Role::Taker).then(|| s.unsent());
    for phase in 0..3 {
        match phase {
            0 => {}
            1 => s.o.w.pass(t2),
            _ => s.o.w.pass(t1),
        }
        let due = match role {
            Role::Taker => (phase == 2, phase >= 1),
            Role::Maker => (phase >= 1, phase == 2),
        };
        let unsent = unsent.clone().map(|rec| (UNSENT, rec));
        for (start, rec) in s.starts(&claiming, due.0).into_iter().chain(unsent) {
            let due = (due.0 || start == EARLY, due.1);
            for own in &locks {
                for other in &locks {
                    for deep in [true, false] {
                        if !deep && *other != Lock::Open {
                            continue;
                        }
                        let case = Case {
                            role,
                            start,
                            claim_made: rec.claim.is_some(),
                            own: *own,
                            other: *other,
                            deep,
                            due,
                        };
                        table.add(&case, &s.run(&rec, (*own, *other, deep)).0);
                    }
                }
            }
        }
    }
    table.holds(1_000);
}

#[test]
fn a_taker_that_sells_btc() {
    walk(Direction::SellBtcForLtr, Role::Taker);
}

#[test]
fn a_taker_that_sells_ltr() {
    walk(Direction::SellLtrForBtc, Role::Taker);
}

#[test]
fn a_maker_that_is_paid_in_btc() {
    walk(Direction::SellBtcForLtr, Role::Maker);
}

#[test]
fn a_maker_that_is_paid_in_ltr() {
    walk(Direction::SellLtrForBtc, Role::Maker);
}
