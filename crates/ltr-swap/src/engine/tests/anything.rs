//! What one source can cost in one step, whatever it answers: every method of a Bitcoin server by dice, against a step
//! from every state that a swap with a lock out can be in. The other server is honest, and is heard in the same step.

use std::sync::Mutex;

use super::table::{Side, WATCHED};
use super::*;
use crate::allowance::{OPERATOR, OWN_NODE, patience};
use crate::btc::proof::MerkleProof;
use crate::btc::source::{ScriptUtxo, TxStatus};
use crate::btc::tx::OutPoint;
use crate::chain::ChainTip;
use crate::course::{Depth, Lock};
use crate::record::Role;

/// Numbers that follow from a seed.
pub(crate) struct Dice(Mutex<u64>);

impl Dice {
    pub(crate) fn new(seed: u64) -> Self {
        Self(Mutex::new(seed))
    }

    pub(crate) fn number(&self) -> u64 {
        let mut s = self.0.lock().unwrap();
        *s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let z = (*s ^ (*s >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub(crate) fn below(&self, n: u64) -> u64 {
        self.number() % n
    }

    pub(crate) fn hash(&self) -> [u8; 32] {
        let mut h = [0; 32];
        for part in h.chunks_mut(8) {
            part.copy_from_slice(&self.number().to_be_bytes());
        }
        h
    }

    /// A height or a time: near `real`, far above it, far below it, or any.
    pub(crate) fn near(&self, real: u64) -> u64 {
        match self.below(6) {
            0 => real,
            1 => real.saturating_add(1 << 50),
            2 => u64::MAX,
            3 => 0,
            4 => real.saturating_add(self.below(5_000)),
            _ => self.number(),
        }
    }
}

/// A source that is asked more often than this in one step, some more times than it has requests, ends the test: one
/// that has always one more answer would be asked for ever, and the test would hang, not fail.
pub(crate) const ENDLESS: u32 = 700;

/// How a source answers: as it likes, and as late as it likes.
pub(crate) struct Manner {
    pub(crate) dice: Dice,
    clock: Arc<ManualClock>,
    /// Each answer takes that long; `None`: some time or other.
    secs: Option<u64>,
    /// Of ten answers so many are what the chain shows.
    honest: u64,
    /// It never fails, and says what keeps it being asked.
    pub(crate) steady: bool,
    asked: AtomicU32,
    /// Until then it answers as the chain is, at once: an engine checks its sources when it is built.
    awake: AtomicBool,
}

impl Manner {
    pub(crate) fn new(seed: u64, clock: &Arc<ManualClock>) -> Self {
        let dice = Dice::new(seed);
        let secs = [
            Some(0),
            Some(0),
            Some(1),
            Some(4),
            Some(29),
            Some(300),
            None,
        ];
        Self {
            secs: secs[usize::try_from(seed % 7).unwrap()],
            honest: [0, 2, 5, 9][usize::try_from(seed / 7 % 4).unwrap()],
            steady: (seed / 28).is_multiple_of(2),
            dice,
            clock: clock.clone(),
            asked: AtomicU32::new(0),
            awake: AtomicBool::new(false),
        }
    }

    pub(crate) fn wakes(&self) {
        self.awake.store(true, Ordering::SeqCst);
    }

    pub(crate) fn asked(&self) -> u32 {
        self.asked.load(Ordering::SeqCst)
    }

    /// One request: it takes its time, up to what it is waited for. Then what the chain shows (`true`) or anything.
    pub(crate) fn answers(&self) -> Result<bool> {
        if !self.awake.load(Ordering::SeqCst) {
            return Ok(true);
        }
        let before = self.asked.fetch_add(1, Ordering::SeqCst);
        assert!(before < ENDLESS, "it is asked without an end");
        let most = patience(crate::http::TIMEOUT).as_secs();
        let secs = self.secs.unwrap_or_else(|| self.dice.below(40));
        self.clock.set(self.clock.now() + secs.min(most));
        if secs > most {
            return Err(SwapError::Http("timeout".into()));
        }
        Ok(self.dice.below(10) < self.honest)
    }

    /// The same for an answer that may also fail.
    pub(crate) fn or_fails(&self) -> Result<bool> {
        let honest = self.answers()?;
        if !honest && !self.steady && self.dice.below(8) == 0 {
            return Err(SwapError::Http("no answer".into()));
        }
        Ok(honest)
    }
}

/// A Bitcoin server that answers anything.
pub(super) struct Anything {
    inner: Arc<dyn BitcoinSource>,
    manner: Manner,
    /// The transactions that it made up, which it can be asked for.
    made: Mutex<Vec<([u8; 32], Tx)>>,
}

impl Anything {
    pub(super) fn new(inner: Arc<dyn BitcoinSource>, manner: Manner) -> Arc<Self> {
        Arc::new(Self {
            inner,
            manner,
            made: Mutex::new(Vec::new()),
        })
    }

    /// A transaction with `n` outputs to `script` that spends `prevout`, with 32 bytes of any kind where x would be.
    fn made_up(&self, script: &[u8], n: usize, prevout: OutPoint) -> [u8; 32] {
        let dice = &self.manner.dice;
        let same = dice.below(2) == 0;
        let output = |_| TxOut {
            value: if same { SATS } else { dice.near(SATS) },
            script_pubkey: script.to_vec(),
        };
        let input = TxIn {
            prevout,
            script_sig: vec![],
            sequence: SEQ_RBF,
            witness: vec![vec![1; 71], dice.hash().to_vec(), vec![1]].into(),
        };
        let tx = Tx {
            version: TX_VERSION,
            inputs: vec![input; [1, 1, 40][usize::try_from(dice.below(3)).unwrap()]],
            outputs: (0..n).map(output).collect(),
            lock_time: 0,
        };
        let id = tx.txid();
        self.made.lock().unwrap().push((id, tx));
        id
    }
}

impl BitcoinSource for Anything {
    fn name(&self) -> &'static str {
        "anything"
    }
    fn tip(&self) -> Result<ChainTip> {
        let honest = self.manner.or_fails()?;
        let real = self.inner.tip()?;
        let dice = &self.manner.dice;
        Ok(if honest {
            real
        } else {
            ChainTip {
                height: dice.near(real.height),
                hash: dice.hash(),
                time: dice.near(real.time),
                mtp: dice.near(real.mtp),
            }
        })
    }
    fn at_tip(&self) -> Result<bool> {
        Ok(self.manner.or_fails()? || self.manner.dice.below(2) == 0)
    }
    fn block_hash(&self, h: u64) -> Result<[u8; 32]> {
        if self.manner.or_fails()? {
            return self.inner.block_hash(h);
        }
        Ok(self.manner.dice.hash())
    }
    fn header(&self, h: &[u8; 32]) -> Result<[u8; 80]> {
        if self.manner.or_fails()? {
            return self.inner.header(h);
        }
        Ok([0x20; 80])
    }
    fn tx(&self, t: &[u8; 32]) -> Result<Option<Tx>> {
        let honest = self.manner.or_fails()?;
        let made = self.made.lock().unwrap();
        if let Some((_, tx)) = made.iter().find(|(id, _)| id == t) {
            return Ok(Some(tx.clone()));
        }
        drop(made);
        if honest {
            return self.inner.tx(t);
        }
        let id = self.made_up(&[0x51], 1, OutPoint { txid: *t, vout: 0 });
        let made = self.made.lock().unwrap();
        Ok(made
            .iter()
            .find(|(m, _)| *m == id)
            .map(|(_, tx)| tx.clone()))
    }
    fn tx_status(&self, t: &[u8; 32]) -> Result<Option<TxStatus>> {
        if self.manner.or_fails()? {
            return self.inner.tx_status(t);
        }
        let dice = &self.manner.dice;
        let height = dice.near(self.inner.tip()?.height);
        Ok((dice.below(5) > 0).then(|| TxStatus {
            confirmed: dice.below(4) > 0,
            block_height: Some(height),
            block_hash: Some(dice.hash()),
        }))
    }
    fn merkle_proof(&self, t: &[u8; 32]) -> Result<Option<MerkleProof>> {
        if self.manner.or_fails()? {
            return self.inner.merkle_proof(t);
        }
        Ok(None)
    }
    fn script_utxos(&self, s: &[u8], since: u64) -> Result<Vec<ScriptUtxo>> {
        if self.manner.or_fails()? {
            return self.inner.script_utxos(s, since);
        }
        let dice = &self.manner.dice;
        let height = dice.near(self.inner.tip()?.height);
        let utxo = |vout| ScriptUtxo {
            outpoint: OutPoint {
                txid: dice.hash(),
                vout,
            },
            value: if vout % 2 == 0 { SATS } else { dice.number() },
            height: Some(height),
        };
        Ok((0..2_000).map(utxo).collect())
    }
    fn script_history(&self, s: &[u8], since: u64) -> Result<Vec<[u8; 32]>> {
        let honest = self.manner.or_fails()?;
        let real = self.inner.script_history(s, since)?;
        if honest {
            return Ok(real);
        }
        let dice = &self.manner.dice;
        let nowhere = OutPoint {
            txid: dice.hash(),
            vout: 0,
        };
        let mut all = match dice.below(4) {
            0 => vec![],
            1 => (0..5_000).map(|_| dice.hash()).collect(),
            2 => vec![self.made_up(s, 5_000, nowhere)],
            _ => (0..60).map(|_| self.made_up(s, 40, nowhere)).collect(),
        };
        let at = usize::try_from(dice.below(all.len() as u64 + 1)).unwrap();
        all.splice(at..at, real);
        Ok(all)
    }
    fn outspend(&self, o: &OutPoint) -> Result<Option<[u8; 32]>> {
        if self.manner.or_fails()? {
            return self.inner.outspend(o);
        }
        Ok(match self.manner.dice.below(3) {
            0 => None,
            1 => Some(self.manner.dice.hash()),
            _ => Some(self.made_up(&[0x51], 1, *o)),
        })
    }
    fn broadcast(&self, tx: &Tx) -> Result<[u8; 32]> {
        if self.manner.or_fails()? {
            return self.inner.broadcast(tx);
        }
        Ok(self.manner.dice.hash())
    }
    fn fee_estimate(&self, t: u16) -> Result<FeeRate> {
        if self.manner.or_fails()? {
            return self.inner.fee_estimate(t);
        }
        Ok(FeeRate(self.manner.dice.near(2_000)))
    }
}

/// `asked` requests and `secs` seconds are no more than what an operator has in a step.
pub(crate) fn holds(what: &str, asked: u32, secs: u64) {
    let most = OPERATOR.most(1);
    assert!(asked <= most.requests, "{what}: asked {asked} times");
    assert!(secs <= most.time.as_secs(), "{what}: took {secs} s");
}

/// What a step may see of the two locks: the own one, the other one, and whether that is deep enough.
pub(crate) fn shows() -> Vec<(Lock, Lock, bool)> {
    let owns = [Lock::Open, Lock::Missing, Lock::Claimed(Depth::Mined)];
    let others = [Lock::Open, Lock::Missing, Lock::Back(Depth::Mined)];
    let all = owns.into_iter();
    all.flat_map(|own| others.map(|other| (own, other, true)))
        .collect()
}

/// Every state, both sides and directions, before T2 and after T1: no step takes more than its part, and what the
/// honest server shows is read in it, whichever of the two is asked first.
#[test]
fn no_server_costs_more_than_its_part() {
    let (mut requests, mut time, mut seed) = (0, 0, 0);
    for direction in [Direction::SellBtcForLtr, Direction::SellLtrForBtc] {
        for role in [Role::Taker, Role::Maker] {
            let mut s = Side::new(direction, role);
            let honest = [0, 1].map(|n| s.server(n));
            let claiming = s.claiming();
            for due in [false, true] {
                if due {
                    s.o.w.pass(s.o.terms.t1);
                }
                s.reads(honest.to_vec());
                for (start, rec) in s.starts(&claiming, due) {
                    for shown in shows() {
                        seed += 1;
                        let clock = s.o.w.clock.clone();
                        let liar = Anything::new(honest[1].clone(), Manner::new(seed, &clock));
                        let mut servers = vec![honest[0].clone(), liar.clone() as _];
                        if seed % 2 == 0 {
                            servers.reverse();
                        }
                        s.reads(servers);
                        liar.manner.wakes();
                        let began = clock.now();
                        let after = s.once(&rec, shown);
                        let secs = clock.now() - began;
                        clock.set(began);
                        let what =
                            format!("{seed}: {direction:?} {role:?} {start} {due} {shown:?}");
                        let asked = liar.manner.asked();
                        holds(&what, asked, secs);
                        (requests, time) = (asked.max(requests), secs.max(time));
                        // The taker's claim, which one server shows, is all that a maker needs to be paid.
                        let paid = role == Role::Maker && matches!(shown.0, Lock::Claimed(_));
                        assert!(
                            !paid || start == WATCHED || after.preimage.is_some(),
                            "{what}: x is not read: {after:?}"
                        );
                    }
                }
            }
        }
    }
    // (The dice do reach what a server has: else this says nothing.)
    assert!(requests >= OPERATOR.look.requests, "{requests}");
    assert!(time >= OPERATOR.look.time.as_secs(), "{time}");
}

/// The same for a wallet's own node, which hangs in every answer.
#[test]
fn a_node_that_hangs_costs_no_more_than_its_part() {
    let mut time = 0;
    for direction in [Direction::SellBtcForLtr, Direction::SellLtrForBtc] {
        for role in [Role::Taker, Role::Maker] {
            let s = Side::new(direction, role);
            let claiming = s.claiming();
            s.o.w.pass(s.o.terms.t1);
            for (start, rec) in s.starts(&claiming, true) {
                for shown in shows() {
                    for wait in [1, 29, 300] {
                        let clock = s.o.w.clock.clone();
                        s.ltr.lock().unwrap().slow = Some((clock.clone(), wait));
                        let began = clock.now();
                        s.once(&rec, shown);
                        let secs = clock.now() - began;
                        clock.set(began);
                        s.ltr.lock().unwrap().slow = None;
                        let what = format!("{direction:?} {role:?} {start} {shown:?} {wait}");
                        assert!(secs <= OWN_NODE.most(0).time.as_secs(), "{what}: {secs} s");
                        time = secs.max(time);
                    }
                }
            }
        }
    }
    assert!(time >= OWN_NODE.look.time.as_secs(), "{time}");
}

/// An own node that does not answer tells no time, and there is no second one to go by: a lock on Lataris is not taken
/// back by the device's clock alone.
#[test]
fn a_node_that_is_silent_brings_no_refund() {
    let s = Side::new(Direction::SellLtrForBtc, Role::Taker);
    let clock = s.o.w.clock.clone();
    clock.set(s.o.terms.t1 + 1);
    s.ltr.lock().unwrap().slow = Some((clock, 300));
    let after = s.once(&s.record(), (Lock::Open, Lock::Missing, true));
    assert_eq!((after.state, after.refund), (State::Locked, None));
}
