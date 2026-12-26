//! The table of the Bitcoin pairs ([`crate::engine::tests::table`]) for Ethereum pairs: every combination of what the
//! chains can show of the two locks, for both sides, both directions and all times, from every state that a swap with
//! a lock out can be in. What waits to be mined, the contract does not show. Two operators may not agree: then one
//! shows the lock open, and the other one shows none.

use super::watching::{Locked, at, lock_in_contract, locked, pass};
use super::*;
use crate::course::{Depth, Lock};
use crate::engine::tests::table::{
    AGREED, Case, DEPTHS, OnLtr, Ran, ShownLtr, Table, Takes, UNSENT, WATCHED,
};
use crate::eth::contract::{claim_data, refund_data};
use crate::eth::record::{EthTxKind, EvmSwapRecord};
use crate::record::{Role, Watch};

/// One side of a swap on chains that show what the table says.
pub(super) struct Side {
    pub(super) o: Locked,
    role: Role,
    direction: EvmDirection,
    engine: EvmEngine,
    store: Arc<EvmMemStore>,
    node: Arc<ShownLtr>,
    pub(super) ltr: OnLtr,
    x: [u8; 32],
}

/// The engine of one side with the records of `store`, which reads Ethereum from `operators`.
fn reading(
    w: &World,
    role: Role,
    operators: Vec<Arc<dyn EthSource>>,
    store: &Arc<EvmMemStore>,
    node: &Arc<ShownLtr>,
) -> EvmEngine {
    let (wallet, seed) = match role {
        Role::Taker => ("taker", 11),
        Role::Maker => ("maker", 22),
    };
    let wallet = Arc::new(w.ltr.wallet(wallet));
    EvmEngine::new(EvmEngineParts {
        keys: SwapKeys::from_seed(&[seed; 64], NETS).unwrap(),
        eth_keys: EthKeys::from_seed(&[seed; 64]).unwrap(),
        counter: Arc::new(MemStore::default()),
        store: store.clone(),
        eth: Arc::new(EthQuorum::new(operators, deployment()).unwrap()),
        ltr: node.clone(),
        rules: Arc::new(SpecTreeRules),
        clock: w.clock.clone(),
    })
    .unwrap()
    .with_rounds(NeverStill::new(w.clock.clone(), wallet))
}

impl Side {
    pub(super) fn new(direction: EvmDirection, role: Role) -> Self {
        let o = locked(direction);
        let w = &o.w;
        if direction == EvmDirection::BuyLtr {
            // The taker's record of its lock, which is there already.
            assert_eq!(w.taker.step(&o.id).unwrap(), State::Locked);
        }
        let x = taker_x(w, &o.id);
        let wallet = match role {
            Role::Taker => "taker",
            Role::Maker => "maker",
        };
        let amount = o.terms.ltr_amount().unwrap();
        let outputs = w
            .ltr
            .wallet(wallet)
            .find_tree_outputs(&o.terms.lataris_root);
        let lock = outputs.unwrap()[0].outpoint;
        let (node, ltr) = ShownLtr::new(
            w.ltr.wallet(wallet),
            &o.terms.lataris_root,
            (lock, amount),
            x,
        );
        let operators = vec![
            w.a.clone() as Arc<dyn EthSource>,
            w.b.clone() as Arc<dyn EthSource>,
        ];
        let store = Arc::new(EvmMemStore::default());
        let engine = reading(w, role, operators, &store, &node);
        Self {
            o,
            role,
            direction,
            engine,
            store,
            node,
            ltr,
            x,
        }
    }

    /// From now on this side reads Ethereum from `operators`.
    pub(super) fn reads(&mut self, operators: Vec<Arc<dyn EthSource>>) {
        self.engine = reading(&self.o.w, self.role, operators, &self.store, &self.node);
    }

    /// One step on `rec` while the chains show that ([`Self::run`]); what is stored after it.
    pub(super) fn once(&self, rec: &EvmSwapRecord, shown: (Lock, Lock, bool)) -> EvmSwapRecord {
        self.show(rec, shown);
        let _ = self.engine.step(&rec.id);
        self.store.get(&rec.id).unwrap().unwrap()
    }

    /// The record that this side has while both locks are out.
    pub(super) fn record(&self) -> EvmSwapRecord {
        let w = &self.o.w;
        let mut rec = match self.role {
            Role::Taker => w.taker_store.get(&self.o.id),
            Role::Maker => w.maker_store.get(&self.o.id),
        }
        .unwrap()
        .unwrap();
        assert_eq!(rec.state, State::Locked);
        let mut terms = rec.terms().unwrap();
        (terms.confirmations_c1, terms.confirmations_c2) = (AGREED, AGREED);
        rec.terms.bytes = terms.encode();
        let lock = self.ltr.lock().unwrap().lock;
        if self.own_is_ltr() {
            rec.ltr_outpoint = Some(lock);
        } else {
            rec.eth_lock = Some(lock_in_contract(&self.o.terms).0);
        }
        rec
    }

    pub(super) fn own_is_ltr(&self) -> bool {
        (self.direction == EvmDirection::SellLtr) == (self.role == Role::Taker)
    }

    /// Let the operators show the lock in the contract as `is`.
    fn contract_shows(&self, is: Lock, deep: bool) {
        let (p, memo, lid) = lock_in_contract(&self.o.terms);
        for (i, s) in [&self.o.w.a, &self.o.w.b].into_iter().enumerate() {
            s.with(|st| {
                let tip = *st.blocks.values().next_back().unwrap();
                let old = st.blocks[&101];
                st.logs.clear();
                st.sent.clear();
                st.simulated.clear();
                st.status_before.clear();
                // (The calls that a lock was made with took their nonces.)
                st.nonce = u64::from(!matches!(is, Lock::Missing | Lock::Unclear));
                let shown = match is {
                    Lock::Unclear if i == 0 => Lock::Open,
                    Lock::Unclear => Lock::Missing,
                    is => is,
                };
                let status = match shown {
                    Lock::Open => Status::Locked,
                    Lock::Claimed(_) => Status::Claimed,
                    Lock::Back(_) => Status::Refunded,
                    _ => Status::None,
                };
                st.status.insert(lid, status);
                if status == Status::None {
                    return;
                }
                let made = if deep { old } else { tip };
                if !deep {
                    st.status_before.insert(lid, (tip.number, Status::None));
                }
                st.logs.push(locked_log(CONTRACT, lid, &p, &memo, &made));
                if let Lock::Claimed(d) | Lock::Back(d) = shown {
                    let spent = if d == Depth::Final { old } else { tip };
                    if d != Depth::Final {
                        st.status_before.insert(lid, (tip.number, Status::Locked));
                    }
                    if status == Status::Claimed {
                        st.logs.push(claimed_log(CONTRACT, lid, self.x, &spent));
                    }
                }
            });
        }
    }

    /// From now on the servers do that with what they are given.
    pub(super) fn takes(&self, takes: [Takes; 2]) {
        self.ltr.lock().unwrap().takes = takes;
        self.o.w.a.with(|st| st.takes = takes[0]);
        self.o.w.b.with(|st| st.takes = takes[1]);
    }

    /// The chains show `own` and `other`, and `rec` is what this side has stored.
    fn show(&self, rec: &EvmSwapRecord, (own, other, deep): (Lock, Lock, bool)) {
        let (eth, ltr) = if self.own_is_ltr() {
            (other, own)
        } else {
            (own, other)
        };
        self.contract_shows(eth, deep || !self.own_is_ltr());
        {
            let mut c = self.ltr.lock().unwrap();
            (c.is, c.deep) = (ltr, deep || self.own_is_ltr());
            c.sent.clear();
        }
        let mut rec = rec.clone();
        rec.version = self.store.get(&rec.id).unwrap().map_or(0, |r| r.version) + 1;
        self.store.put(&rec).unwrap();
    }

    /// Let the chains show that, and make a step on `rec` in which the app ends ([`Takes::End`]); what is stored.
    pub(super) fn ends_in(&self, rec: &EvmSwapRecord, shown: (Lock, Lock, bool)) -> EvmSwapRecord {
        self.show(rec, shown);
        let step = std::panic::AssertUnwindSafe(|| self.engine.step(&rec.id));
        assert!(std::panic::catch_unwind(step).is_err(), "it goes on");
        self.store.get(&rec.id).unwrap().unwrap()
    }

    /// Let the chains show that (own lock, other lock, whether that is deep enough), then make steps on `rec` until
    /// nothing changes any more.
    pub(super) fn run(
        &self,
        rec: &EvmSwapRecord,
        shown: (Lock, Lock, bool),
    ) -> (Ran, EvmSwapRecord) {
        self.show(rec, shown);
        let mut states = vec![];
        for _ in 0..4 {
            // (A note of what failed comes back as an error, with the record stored.)
            let _ = self.engine.step(&rec.id);
            states.push(self.store.get(&rec.id).unwrap().unwrap().state);
        }
        let (p, _, _) = lock_in_contract(&self.o.terms);
        let given = |data: &[u8]| {
            [&self.o.w.a, &self.o.w.b].iter().any(|s| {
                s.with(|st| {
                    let mut all = st.sent.iter();
                    all.any(|raw| raw.windows(data.len()).any(|part| part == data))
                })
            })
        };
        let simulated = |data: &[u8]| {
            [&self.o.w.a, &self.o.w.b].iter().any(|s| {
                s.with(|st| {
                    let mut all = st.simulated.iter();
                    all.any(|call| call.data.windows(data.len()).any(|part| part == data))
                })
            })
        };
        let ltr = |with_x: bool| self.ltr.lock().unwrap().sent.contains(&with_x);
        let (claimed, refunded) = if self.own_is_ltr() {
            (given(&claim_data(&p, &self.x)), ltr(false))
        } else {
            (ltr(true), given(&refund_data(&p)))
        };
        let ran = Ran {
            states,
            claimed,
            refunded,
            showed_x: ltr(true) || given(&self.x) || simulated(&self.x),
        };
        (ran, self.store.get(&rec.id).unwrap().unwrap())
    }

    /// The record with the claim that this side makes before T2: the taker's first, a maker's once x is shown.
    pub(super) fn claiming(&self) -> EvmSwapRecord {
        let own = match self.role {
            Role::Taker => Lock::Open,
            Role::Maker => Lock::Claimed(Depth::Mined),
        };
        let rec = self.run(&self.record(), (own, Lock::Open, true)).1;
        assert_eq!(rec.state, State::Claiming);
        assert!(made(&rec));
        rec
    }

    /// The record after a first claim that certainly reached no server.
    fn unsent(&self) -> EvmSwapRecord {
        self.takes([Takes::Nothing; 2]);
        let open = (Lock::Open, Lock::Open, true);
        let (ran, rec) = self.run(&self.record(), open);
        self.takes([Takes::It; 2]);
        assert!(!ran.showed_x && !made(&rec), "{rec:?}");
        rec
    }

    /// The records that a swap can be at, with the times that passed: how it got there, and it.
    pub(super) fn starts(
        &self,
        claiming: &EvmSwapRecord,
        own_due: bool,
    ) -> Vec<(&'static str, EvmSwapRecord)> {
        let locked = self.record();
        let with = |rec: &EvmSwapRecord, state| {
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
        if own_due {
            let refunding = self.run(&locked, (Lock::Open, Lock::Missing, true)).1;
            assert_eq!(refunding.state, State::Refunding);
            let mut both = refunding.clone();
            both.ltr_claim.clone_from(&claiming.ltr_claim);
            both.eth_txs.extend(claiming.eth_txs.iter().cloned());
            both.eth_lock = both.eth_lock.or(claiming.eth_lock);
            both.ltr_outpoint = both.ltr_outpoint.or(claiming.ltr_outpoint);
            all.push(("refunding", refunding));
            all.push(("refunding with a claim", both));
        }
        all
    }
}

fn made(rec: &EvmSwapRecord) -> bool {
    rec.ltr_claim.is_some() || rec.eth_txs.iter().any(|t| t.kind == EthTxKind::Claim)
}

fn walk(direction: EvmDirection, role: Role) {
    let s = Side::new(direction, role);
    let w = &s.o.w;
    let mut on_ltr = vec![Lock::Unclear, Lock::Missing, Lock::Open];
    on_ltr.extend(DEPTHS.map(Lock::Claimed));
    on_ltr.extend(DEPTHS.map(Lock::Back));
    let mut in_contract = on_ltr.clone();
    in_contract.retain(|l| {
        !matches!(
            l,
            Lock::Claimed(Depth::Waiting) | Lock::Back(Depth::Waiting)
        )
    });
    let (owns, others) = if s.own_is_ltr() {
        (&on_ltr, &in_contract)
    } else {
        (&in_contract, &on_ltr)
    };
    let mut table = Table::new(&direction);
    let claiming = s.claiming();
    let unsent = (role == Role::Taker).then(|| s.unsent());
    for phase in 0..3 {
        match phase {
            0 => at(w, w.clock.now() + 600),
            1 => pass(w, s.o.terms.t2),
            _ => pass(w, s.o.terms.t1),
        }
        let due = match role {
            Role::Taker => (phase == 2, phase >= 1),
            Role::Maker => (phase >= 1, phase == 2),
        };
        let unsent = unsent.clone().map(|rec| (UNSENT, rec));
        for (start, rec) in s.starts(&claiming, due.0).into_iter().chain(unsent) {
            for own in owns {
                for other in others {
                    for deep in [true, false] {
                        if !deep && *other != Lock::Open {
                            continue;
                        }
                        let case = Case {
                            role,
                            start,
                            claim_made: made(&rec),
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
    table.holds(800);
}

#[test]
fn a_taker_that_sells_ltr() {
    walk(EvmDirection::SellLtr, Role::Taker);
}

#[test]
fn a_taker_that_buys_ltr() {
    walk(EvmDirection::BuyLtr, Role::Taker);
}

#[test]
fn a_maker_that_is_paid_in_ltr() {
    walk(EvmDirection::SellLtr, Role::Maker);
}

#[test]
fn a_maker_that_is_paid_in_eth() {
    walk(EvmDirection::BuyLtr, Role::Maker);
}
