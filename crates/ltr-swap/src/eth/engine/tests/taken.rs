//! The maker took the taker's lock with x: the taker's swap is over only once the maker's lock is claimed too, or
//! went back to the maker for good. No operator alone ends it, and none hides a lock that is open.

use super::watching::{lock_in_contract, locked, pass};
use super::*;
use crate::eth::record::{EthTxKind, EvmSwapRecord};
use crate::lataris::{LatarisChain as _, LtrOutPoint};

const ETHER: u128 = 1_000_000_000_000_000_000;

/// A taker on a new device: it sold LTR, and the maker has them, taken with x.
struct Sold {
    w: World,
    fresh: EvmEngine,
    store: Arc<EvmMemStore>,
    rid: [u8; 16],
    /// The maker's Ethereum lock, which nobody shows yet.
    p: LockParams,
    lid: [u8; 32],
    x: [u8; 32],
}

/// `ltr_final`: the maker's claim of the LTR is as deep as it has to be.
fn sold(ltr_final: bool) -> Sold {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let (fresh, store, rid) = restored_from(&w, &id, &[]);
    let mut maker = w.maker_store.get(&id).unwrap().unwrap();
    let t = maker.terms().unwrap();
    let x = taker_x(&w, &id);
    w.maker.maker_claim_c1(&mut maker, &t, x).unwrap();
    if ltr_final {
        w.ltr.mine(12).unwrap();
    }
    for s in [&w.a, &w.b] {
        s.with(|s| s.balance = ETHER);
        new_raws(s);
    }
    let p = t.eth_lock(&[]);
    let lid = lock_id(31_337, &CONTRACT, &p);
    Sold {
        w,
        fresh,
        store,
        rid,
        p,
        lid,
        x,
    }
}

impl Sold {
    fn rec(&self) -> EvmSwapRecord {
        self.store.get(&self.rid).unwrap().unwrap()
    }

    /// A step, whatever it notes.
    fn step(&self) -> State {
        let _ = self.fresh.step(&self.rid);
        self.rec().state
    }

    fn noted(&self, what: &str) -> bool {
        self.rec().attention.iter().any(|a| a.contains(what))
    }

    /// The claims of lock `p` built on the answers of `s`.
    fn given(&self, s: &FakeSource, p: &LockParams) -> Vec<crate::eth::record::EthTx> {
        let data = crate::eth::contract::claim_data(p, &self.x);
        let mut all = claims_for(&self.store, &self.rid, s);
        all.retain(|t| t.data == data);
        all
    }
}

/// The claims of `store`'s swap that are built on the answers of `s`.
fn claims_for(
    store: &EvmMemStore,
    id: &[u8; 16],
    s: &FakeSource,
) -> Vec<crate::eth::record::EthTx> {
    let mut all = store.get(id).unwrap().unwrap().eth_txs;
    all.retain(|t| t.kind == EthTxKind::Claim && t.built_from.as_ref() == Some(&s.name));
    all
}

/// `s` shows the lock `p` in block 95 and gives it `status`.
fn shows(s: &FakeSource, p: &LockParams, status: Status) {
    let lid = lock_id(31_337, &CONTRACT, p);
    s.with(|st| {
        let blk = st.blocks[&95];
        let log = locked_log(CONTRACT, lid, p, &[], &blk);
        if !st.logs.contains(&log) {
            st.logs.push(log);
        }
        st.status.insert(lid, status);
    });
}

/// A step in state `state`, as a record of before says it.
fn put_state(store: &EvmMemStore, id: &[u8; 16], state: State) {
    let mut rec = store.get(id).unwrap().unwrap();
    rec.version += 1;
    rec.state = state;
    store.put(&rec).unwrap();
}

/// The maker's Ethereum lock is not found: the operators may be behind. The swap looks again until they show it, and
/// claims it then.
#[test]
fn a_lock_that_is_not_found_ends_nothing() {
    for state in [State::Locked, State::RefundPending] {
        let s = sold(true);
        put_state(&s.store, &s.rid, state);
        for _ in 0..3 {
            assert_eq!(s.step(), state);
            assert!(s.noted("not found"), "{:?}", s.rec().attention);
        }
        for f in [&s.w.a, &s.w.b] {
            shows(f, &s.p, Status::Locked);
        }
        assert_eq!(s.step(), State::Claiming);
        assert_eq!(s.step(), State::Claiming);
        assert_eq!(s.given(&s.w.a, &s.p).len(), 1);
        for f in [&s.w.a, &s.w.b] {
            shows(f, &s.p, Status::Claimed);
        }
        assert_eq!(s.step(), State::Done);
    }
}

/// The maker has both: that is no completed swap. It is over once both are final.
#[test]
fn a_maker_that_took_both_locks_ends_the_swap_as_lost() {
    for state in [State::Locked, State::RefundPending] {
        let s = sold(false);
        put_state(&s.store, &s.rid, state);
        for f in [&s.w.a, &s.w.b] {
            shows(f, &s.p, Status::Refunded);
        }
        refunded_at_the_tip(&s.w, s.lid);
        assert!(!s.step().is_final(), "neither is final");
        s.w.eth_to(101);
        assert!(!s.step().is_final(), "the claim of the LTR is not final");
        s.w.ltr.mine(12).unwrap();
        assert_eq!(s.step(), State::Lost);
        let log = s.rec().log;
        assert!(log.last().unwrap().event.contains("before"), "{log:?}");
    }
}

/// One operator hides the lock that is open, is down, says it was claimed or refunded, or makes another one up. The
/// claim goes through the other one at the first nonce, the swap does not end, and it ends as it should once the
/// operator tells the truth.
#[test]
fn one_operator_alone_ends_nothing_and_hides_no_open_lock() {
    #[derive(Clone, Copy, Debug)]
    enum Lie {
        Hides,
        Down,
        Says(Status),
        MakesUp(u128),
        HidesAllButDust,
    }
    let lies = [
        Lie::Hides,
        Lie::Down,
        Lie::Says(Status::Claimed),
        Lie::Says(Status::Refunded),
        Lie::MakesUp(WEI * 1_000),
        Lie::MakesUp(WEI / 1_000),
        Lie::HidesAllButDust,
    ];
    for (lie, state) in lies
        .into_iter()
        .flat_map(|l| [(l, State::Locked), (l, State::RefundPending)])
    {
        let s = sold(true);
        put_state(&s.store, &s.rid, state);
        let (honest, liar) = (&s.w.a, &s.w.b);
        shows(honest, &s.p, Status::Locked);
        let of = |amount| LockParams { amount, ..s.p };
        match lie {
            Lie::Hides => {}
            Lie::Down => liar.with(|f| f.down = true),
            Lie::Says(status) => shows(liar, &s.p, status),
            Lie::MakesUp(amount) => shows(liar, &of(amount), Status::Locked),
            Lie::HidesAllButDust => {
                for f in [honest, liar] {
                    shows(f, &of(1_000), Status::Locked);
                }
            }
        }
        for _ in 0..3 {
            assert!(!s.step().is_final(), "{lie:?}: {:?}", s.rec().log);
        }
        let given = s.given(honest, &s.p);
        assert_eq!(given.len(), 1, "{lie:?}: {:?}", s.rec().attention);
        // (Behind the claim of the other lock that both show, else first.)
        let nonce = u64::from(matches!(lie, Lie::HidesAllButDust));
        assert_eq!(given[0].nonce, nonce, "{lie:?}: it waits for no other call");
        assert_ne!(new_raws(honest).len(), 0);
        let events = s.rec().log.len();
        for _ in 0..5 {
            assert!(!s.step().is_final(), "{lie:?}");
        }
        assert_eq!(
            s.rec().log.len(),
            events,
            "{lie:?}: the record does not grow"
        );
        later(&s.w, 40);
        s.step();
        // (A higher fee brings nothing behind another claim: that one is bid up.)
        let versions = 2 - usize::from(matches!(lie, Lie::HidesAllButDust));
        assert_eq!(
            s.given(honest, &s.p).len(),
            versions,
            "{lie:?}: at a higher fee"
        );

        // Mined, and the operator still lies: that is not agreed.
        shows(honest, &s.p, Status::Claimed);
        honest.with(|f| f.nonce = 1);
        if !matches!(lie, Lie::Says(Status::Claimed) | Lie::HidesAllButDust) {
            assert!(!s.step().is_final(), "{lie:?}");
        }
        if matches!(lie, Lie::HidesAllButDust) {
            continue;
        }
        liar.with(|f| {
            f.down = false;
            f.nonce = 1;
            f.logs.clear();
            f.status.clear();
        });
        shows(liar, &s.p, Status::Claimed);
        for _ in 0..2 {
            s.step();
        }
        assert_eq!(s.rec().state, State::Done, "{lie:?}");
        assert_eq!(s.rec().terms().unwrap().amount_c2, s.p.amount, "{lie:?}");
    }
}

/// A lock of the maker that went back to it does not hide a smaller one that is open.
#[test]
fn a_lock_that_went_back_does_not_hide_an_open_one() {
    let s = sold(true);
    let larger = LockParams {
        amount: 2 * WEI,
        ..s.p
    };
    for f in [&s.w.a, &s.w.b] {
        shows(f, &larger, Status::Refunded);
        shows(f, &s.p, Status::Locked);
    }
    for _ in 0..2 {
        assert_eq!(s.step(), State::Claiming);
    }
    assert_eq!(s.given(&s.w.a, &s.p).len(), 1);
    assert_eq!(s.given(&s.w.a, &larger).len(), 0);
}

/// The operators do not agree on the maker's lock, and its claim of the LTR is gone from the mempool: x was shown, so
/// the claim of the ETH goes on, and the LTR are there to refund at T1.
#[test]
fn a_claim_of_the_maker_that_is_gone_leaves_the_ltr_to_refund() {
    let s = sold(false);
    shows(&s.w.a, &s.p, Status::Locked);
    assert_eq!(s.step(), State::Claiming);
    s.w.ltr.lose_mempool().unwrap();
    assert_eq!(s.step(), State::Claiming);
    assert_ne!(s.given(&s.w.a, &s.p).len(), 0);
    let t = s.rec().terms().unwrap();
    s.w.ltr.mine_until_mtp_above(t.t1 + 1).unwrap();
    s.w.eth_to((t.t1 + 1_200 - T0) / 12 + 5);
    assert_eq!(s.step(), State::Refunding, "{:?}", s.rec().attention);
}

/// An operator that has the claims of a lock it made up mined uses up nonces and their gas, and no more than three: the
/// claim of the lock that is open follows, and is mined.
#[test]
fn claims_of_a_made_up_lock_cannot_keep_the_real_one_from_its_nonce() {
    for amount in [WEI * 1_000, WEI / 1_000] {
        let s = sold(true);
        let (honest, liar) = (&s.w.a, &s.w.b);
        let made_up = LockParams { amount, ..s.p };
        shows(honest, &s.p, Status::Locked);
        shows(liar, &made_up, Status::Locked);
        s.step();
        for round in 0..40 {
            // What is dearest at the first nonce is in the next block.
            let nonce = honest.with(|f| f.nonce);
            let best = s
                .rec()
                .eth_txs
                .into_iter()
                .filter(|t| t.nonce == nonce)
                .max_by_key(|t| (t.max_fee, t.priority))
                .unwrap_or_else(|| panic!("{amount}, {round}: nothing at nonce {nonce}"));
            for f in [honest, liar] {
                f.with(|f| f.nonce = nonce + 1);
            }
            if best.data == crate::eth::contract::claim_data(&s.p, &s.x) {
                assert!(nonce <= 3, "{amount}: {nonce}");
                break;
            }
            assert!(round < 39, "{amount}: the claim was never mined");
            later(&s.w, 40);
            s.step();
        }
    }
}

/// Another lock with the same fields is made up at every look: an operator is given the claims of one only.
#[test]
fn an_operator_is_given_claims_of_one_lock_it_alone_shows() {
    let s = sold(true);
    for n in 1..=6 {
        s.w.b.with(|f| f.logs.clear());
        let amount = WEI * n;
        shows(&s.w.b, &LockParams { amount, ..s.p }, Status::Locked);
        assert!(!s.step().is_final());
        later(&s.w, 40);
    }
    let mut data: Vec<_> = claims_for(&s.store, &s.rid, &s.w.b)
        .into_iter()
        .map(|t| t.data)
        .collect();
    data.dedup();
    assert_eq!(data.len(), 1);
}

/// The only operator that answers says that the maker's lock is claimed, or the own one: that is no agreement, so x is
/// not public by it. It stays where it is once the lock is open after T2, when the maker could take back its own
/// and claim the taker's.
#[test]
fn the_word_of_one_operator_lets_no_x_out() {
    for direction in [EvmDirection::SellLtr, EvmDirection::BuyLtr] {
        let o = locked(direction);
        let w = &o.w;
        let x = taker_x(w, &o.id);
        let mut lid = lock_in_contract(&o.terms).2;
        if direction == EvmDirection::BuyLtr {
            assert_eq!(w.taker.step(&o.id).unwrap(), State::Locked);
            let own = w.taker_store.get(&o.id).unwrap().unwrap().eth_lock;
            lid = lock_id(31_337, &CONTRACT, &own.unwrap());
        }
        let step = || {
            let _ = w.taker.step(&o.id);
            w.taker_store.get(&o.id).unwrap().unwrap()
        };
        pass(w, o.terms.t2);
        w.a.with(|s| s.down = true);
        for status in [Status::Claimed, Status::Locked] {
            w.b.with(|s| s.status.insert(lid, status));
            for _ in 0..3 {
                let rec = step();
                assert!(!rec.state.is_final(), "{direction:?}: {:?}", rec.log);
                assert!(rec.preimage.is_none(), "{direction:?}, {status:?}");
                assert!(rec.ltr_claim.is_none(), "{direction:?}, {status:?}");
            }
        }
        for s in [&w.a, &w.b] {
            let shown = s.with(|s| s.sent.iter().any(|raw| raw.windows(32).any(|b| *b == x)));
            assert!(!shown, "{direction:?}: {:?}", step().log);
        }
    }
}

/// This wallet's claim of before the wipe is in the tip block: a reorganisation can take it back. Only the decisive
/// block ends the swap; if the claim is gone again, a new one is sent.
#[test]
fn a_claim_that_is_mined_ends_the_swap_only_in_the_decisive_block() {
    // (Nor does it matter that T2 is over by then: x was shown.)
    for (reorg, late) in [(false, false), (true, false), (true, true)] {
        let w = world();
        let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
        let (fresh, store, rid) = restored_from(&w, &id, &[WEI]);
        let rec = store.get(&rid).unwrap().unwrap();
        let lid = lock_id(31_337, &CONTRACT, &rec.eth_lock.unwrap());
        let x = taker_x(&w, &id);
        for s in [&w.a, &w.b] {
            s.with(|st| {
                st.balance = ETHER;
                let log = claimed_log(CONTRACT, lid, x, &st.blocks[&100]);
                st.logs.push(log);
                st.status.insert(lid, Status::Claimed);
                st.status_before.insert(lid, (100, Status::Locked));
            });
        }
        assert_eq!(fresh.step(&rid).unwrap(), State::Claiming);
        assert_eq!(fresh.step(&rid).unwrap(), State::Claiming);
        if reorg {
            for s in [&w.a, &w.b] {
                s.with(|st| {
                    st.logs.pop();
                    st.status.insert(lid, Status::Locked);
                    st.status_before.clear();
                });
            }
            if late {
                pass(&w, rec.terms().unwrap().t2);
            }
            assert_eq!(fresh.step(&rid).unwrap(), State::Claiming, "{late}");
            assert_ne!(new_raws(&w.a).len(), 0, "{late}");
            continue;
        }
        w.eth_to(101);
        assert_eq!(fresh.step(&rid).unwrap(), State::Done);
    }
}

/// The refund of the LTR lock by another device, over the outpoint `op`: sent, in no block.
fn refund_elsewhere(w: &World, id: &[u8; 16]) {
    let (again, records) = {
        let q = EthQuorum::new(
            vec![
                w.a.clone() as Arc<dyn EthSource>,
                w.b.clone() as Arc<dyn EthSource>,
            ],
            deployment(),
        )
        .unwrap();
        engine(11, q, &w.ltr, "taker", &w.clock)
    };
    let mut rec = w.taker_store.get(id).unwrap().unwrap();
    rec.state = State::RefundPending;
    rec.version = 1;
    records.put(&rec).unwrap();
    assert_eq!(again.step(id).unwrap(), State::Refunding);
}

/// Another device of the same words refunded the LTR lock: that ends the swap once it is final, not before.
#[test]
fn an_ltr_refund_of_another_device_ends_the_swap_once_it_is_final() {
    for state in [State::Locked, State::RefundPending] {
        let w = world();
        let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
        let (fresh, store, rid) = restored_from(&w, &id, &[]);
        let t = store.get(&rid).unwrap().unwrap().terms().unwrap();
        w.ltr.mine_until_mtp_above(t.t1 + 1).unwrap();
        w.eth_to((t.t1 + 1_200 - T0) / 12 + 5);
        for op in w
            .ltr
            .wallet("taker")
            .find_tree_outputs(&t.lataris_root)
            .unwrap()
        {
            let mut rec = w.taker_store.get(&id).unwrap().unwrap();
            rec.ltr_outpoint = Some(op.outpoint);
            rec.version += 1;
            w.taker_store.put(&rec).unwrap();
        }
        refund_elsewhere(&w, &id);
        put_state(&store, &rid, state);
        // It is in no block: this device sends its own too.
        assert_eq!(fresh.step(&rid).unwrap(), State::Refunding, "{state:?}");
        w.ltr.mine(12).unwrap();
        assert_eq!(fresh.step(&rid).unwrap(), State::Refunded, "{state:?}");
    }
}

/// While the swap waits for its refund the maker takes the LTR with x after all: before T1, or with the refund sent
/// already and in no block.
#[test]
fn a_swap_that_waits_for_its_refund_claims_once_its_ltr_are_taken() {
    let w = world();
    let (id, _) = taker_ready_to_claim(&w);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    let x = taker_x(&w, &id);
    put_state(&w.taker_store, &id, State::RefundPending);
    let mut maker = w.maker_store.get(&id).unwrap().unwrap();
    let terms = maker.terms().unwrap();
    w.maker.maker_claim_c1(&mut maker, &terms, x).unwrap();
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming, "before T1");

    let w = world();
    let (id, _) = taker_ready_to_claim(&w);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    w.ltr.mine_until_mtp_above(terms.t1 + 1).unwrap();
    w.eth_to((terms.t1 + 1_200 - T0) / 12 + 5);
    assert_eq!(w.taker.step(&id).unwrap(), State::Refunding);
    w.ltr.lose_mempool().unwrap();
    let mut maker = w.maker_store.get(&id).unwrap().unwrap();
    let terms = maker.terms().unwrap();
    let x = taker_x(&w, &id);
    w.maker.maker_claim_c1(&mut maker, &terms, x).unwrap();
    w.ltr.mine(12).unwrap();
    assert_eq!(
        w.taker.step(&id).unwrap(),
        State::Claiming,
        "after its refund"
    );
}

/// A taker on a new device that bought LTR.
struct Bought {
    w: World,
    fresh: EvmEngine,
    store: Arc<EvmMemStore>,
    rid: [u8; 16],
    lid: [u8; 32],
}

fn bought(amount: u64) -> Bought {
    let w = world();
    let (fresh, store, rid, lid) = restored_buyer(&w, amount);
    Bought {
        w,
        fresh,
        store,
        rid,
        lid,
    }
}

impl Bought {
    fn rec(&self) -> EvmSwapRecord {
        self.store.get(&self.rid).unwrap().unwrap()
    }

    fn step(&self) -> State {
        let _ = self.fresh.step(&self.rid);
        self.rec().state
    }

    /// The maker took the Ethereum lock, by the word of `on`; whether its x can be read there.
    fn taken(&self, on: &[&Arc<FakeSource>], x_shown: bool) {
        let rec = self.rec();
        let keys = SwapKeys::from_seed(&[11; 64], NETS).unwrap();
        let x = *keys
            .evm_preimage(rec.n, &rec.terms().unwrap().hash_lock)
            .unwrap();
        for s in on {
            s.with(|s| {
                let blk = *s.blocks.values().next_back().unwrap();
                if x_shown {
                    s.logs.push(claimed_log(CONTRACT, self.lid, x, &blk));
                }
                s.status.insert(self.lid, Status::Claimed);
            });
        }
    }

    fn maker_lock(&self) -> LtrOutPoint {
        let root = self.rec().terms().unwrap().lataris_root;
        let all = self.w.ltr.wallet("maker").find_tree_outputs(&root).unwrap();
        all[0].outpoint
    }

    /// The maker sends the refund of its LTR lock, after T2.
    fn maker_refunds(&self) {
        let id = self.w.maker_store.list().unwrap()[0].id;
        let mut rec = self.w.maker_store.get(&id).unwrap().unwrap();
        let t = rec.terms().unwrap();
        self.w.ltr.mine_until_mtp_above(t.t2 + 1).unwrap();
        self.w.clock.set(t.t2 + 1_300);
        rec.ltr_outpoint = Some(self.maker_lock());
        rec.state = State::RefundPending;
        rec.version += 1;
        self.w.maker_store.put(&rec).unwrap();
        assert_eq!(self.w.maker.step(&id).unwrap(), State::Refunding);
    }
}

fn least() -> u64 {
    crate::engine::restore::min_restored_lock(crate::chain::ChainId::Lataris)
}

/// A swap rebuilt from the words knows its own lock from the chain alone. For one look no operator shows it (a
/// reorganisation, or servers that are a block behind): the swap goes on, and its lock comes back at T1.
#[test]
fn a_look_without_the_own_lock_ends_no_restored_swap() {
    for state in [State::Locked, State::RefundPending] {
        let s = bought(least());
        let before = s.rec();
        assert!(before.restored && before.latest_tx(EthTxKind::Lock).is_none());
        put_state(&s.store, &s.rid, state);
        let shown = |status| {
            for op in [&s.w.a, &s.w.b] {
                op.with(|st| st.status.insert(s.lid, status));
            }
        };
        shown(Status::None);
        for _ in 0..3 {
            assert_eq!(s.step(), state);
        }
        let noted = |a: &String| a == "the own lock is not seen yet";
        assert!(
            s.rec().attention.iter().any(noted),
            "{:?}",
            s.rec().attention
        );
        shown(Status::Locked);
        assert_eq!(s.step(), state);
        let t1 = before.terms().unwrap().t1;
        s.w.eth_to((t1 + 1_200 - T0) / 12 + 200);
        let payer = before.eth_lock.unwrap().refund_to;
        for op in [&s.w.a, &s.w.b] {
            op.with(|st| st.balances.insert(payer, WEI));
        }
        assert_eq!(s.step(), State::Refunding);
        assert!(s.rec().latest_tx(EthTxKind::Refund).is_some());
    }
}

/// The LTR that the maker locks for the ether of [`buyer_locked`].
fn agreed() -> u64 {
    let w = world();
    let id = buyer_locked(&w);
    let rec = w.taker_store.get(&id).unwrap().unwrap();
    rec.terms().unwrap().ltr_amount().unwrap()
}

/// The maker took the Ethereum lock and its LTR lock is not found: the node may be behind. Nothing ends.
#[test]
fn an_ltr_lock_that_is_not_found_ends_nothing() {
    for (state, x_shown) in [
        (State::Locked, true),
        (State::Locked, false),
        (State::RefundPending, false),
    ] {
        let s = bought(least());
        let mut rec = s.rec();
        rec.state = state;
        rec.version += 1;
        let found = rec.terms().unwrap();
        // A node that does not know of the lock: none pays to this address.
        let elsewhere = crate::eth::terms::EvmTerms {
            lataris_root: [7; 32],
            ..found.clone()
        };
        rec.terms.bytes = elsewhere.encode();
        s.store.put(&rec).unwrap();
        s.taken(&[&s.w.a, &s.w.b], x_shown);
        for _ in 0..3 {
            assert_eq!(s.step(), state);
            let notes = s.rec().attention;
            assert!(notes.iter().any(|a| a.contains("not found")), "{notes:?}");
        }
        // It does now; the restore had seen no amount.
        let mut rec = s.rec();
        rec.terms.bytes = crate::eth::terms::EvmTerms {
            amount_c2: 0,
            ..found
        }
        .encode();
        rec.version += 1;
        s.store.put(&rec).unwrap();
        assert_eq!(s.step(), State::Claiming);
        assert_eq!(s.rec().terms().unwrap().ltr_amount().unwrap(), least());
        s.w.ltr.mine(12).unwrap();
        assert_eq!(s.step(), State::Done);
    }
}

/// The maker took the Ethereum lock and its LTR back: that is no completed swap, and it is over once both are final.
#[test]
fn a_maker_that_took_both_ends_a_purchase_as_lost() {
    for state in [State::Locked, State::RefundPending] {
        let s = bought(agreed());
        s.maker_refunds();
        s.w.ltr.mine(12).unwrap();
        put_state(&s.store, &s.rid, state);
        s.taken(&[&s.w.a, &s.w.b], true);
        for f in [&s.w.a, &s.w.b] {
            f.with(|f| {
                let top = *f.blocks.keys().next_back().unwrap();
                f.status_before.insert(s.lid, (top, Status::Locked));
            });
        }
        assert!(!s.step().is_final(), "{state:?}: the claim is not final");
        for f in [&s.w.a, &s.w.b] {
            f.with(|f| f.status_before.clear());
        }
        assert_eq!(s.step(), State::Lost, "{state:?}: {:?}", s.rec().attention);
    }
}

/// The maker's refund is on its way and in no block: the claim is sent, and its fee raised, against it.
#[test]
fn an_ltr_refund_of_the_maker_that_is_not_mined_ends_nothing() {
    let s = bought(agreed());
    s.maker_refunds();
    s.taken(&[&s.w.a, &s.w.b], true);
    for _ in 0..3 {
        assert_eq!(s.step(), State::Claiming, "{:?}", s.rec().log);
    }
    let events = s.rec().log.len();
    for _ in 0..5 {
        assert_eq!(s.step(), State::Claiming);
    }
    assert!(s.rec().log.len() <= events + 1);
}

/// With x public nothing is given away for little: any amount is claimed that pays for its own claim, and none waits
/// for the user's word. A claim that is only in the mempool shows x just as well.
#[test]
fn any_amount_of_ltr_is_claimed_once_x_is_public() {
    let s = bought(least() / 2);
    assert_eq!(s.step(), State::Locked);
    s.taken(&[&s.w.a], true);
    assert_eq!(s.step(), State::Claiming, "{:?}", s.rec().attention);
    s.w.ltr.mine(12).unwrap();
    assert_eq!(s.step(), State::Done);

    let s = bought(least());
    assert_eq!(s.step(), State::Locked, "it waits for the amount");
    let before = s.rec();
    s.fresh
        .confirm_restored(&s.rid, u128::from(least()))
        .unwrap();
    assert_eq!(s.step(), State::Claiming);
    // Wiped once more: the claim is still in the mempool.
    let version = s.rec().version + 1;
    s.store.put(&EvmSwapRecord { version, ..before }).unwrap();
    assert_eq!(s.step(), State::Claiming, "{:?}", s.rec().attention);
}

/// The lock of this wallet is mined between two reads, before that of its receipt or before that of the nonce: it is
/// not given up for one that never was.
#[test]
fn a_lock_mined_between_two_reads_is_not_given_up() {
    for (state, receipt) in [State::Locked, State::RefundPending]
        .into_iter()
        .flat_map(|s| [(s, true), (s, false)])
    {
        let w = world();
        let id = buyer_locked(&w);
        let rec = w.taker_store.get(&id).unwrap().unwrap();
        let tx = rec.latest_tx(EthTxKind::Lock).unwrap().clone();
        let lid = lock_id(31_337, &CONTRACT, &rec.eth_lock.unwrap());
        w.clock.set(rec.terms().unwrap().fund_by + 60);
        put_state(&w.taker_store, &id, state);
        for s in [&w.a, &w.b] {
            s.with(|st| {
                let blk = st.blocks[&100];
                st.nonce = tx.nonce + 1;
                if !receipt {
                    st.mined_with_nonce = Some(lid);
                    return;
                }
                let mined = crate::eth::rpc::Receipt {
                    tx_hash: tx.hash,
                    success: true,
                    block_number: blk.number,
                    block_hash: blk.hash,
                    gas_used: 100_000,
                    logs: Vec::new(),
                };
                st.receipts.insert(tx.hash, mined);
            });
        }
        assert_eq!(w.taker.step(&id).unwrap(), state);
        assert_eq!(w.taker_store.get(&id).unwrap().unwrap().eth_txs.len(), 1);
    }
}

/// The refund of the LTR was sent, and the maker's claim of them with x is the one that is mined: the taker turns to
/// the maker's ETH, which are still there.
#[test]
fn a_refund_that_lost_to_the_makers_claim_turns_to_the_eth() {
    for ltr_final in [false, true] {
        let s = sold(ltr_final);
        let mut rec = s.rec();
        let terms = rec.terms().unwrap();
        let leaf = s.fresh.taker_leaf(&rec, &terms).unwrap();
        let (op, amount) = (rec.ltr_outpoint.unwrap(), terms.ltr_amount().unwrap());
        let refund = s
            .fresh
            .ltr_leaf_spend(&rec, op, amount, &leaf, None, terms.t1);
        rec.ltr_refund = Some(refund.unwrap().0);
        s.w.eth_to((terms.t1 + 1_200 - T0) / 12 + 5);
        rec.state = State::Refunding;
        rec.version += 1;
        s.store.put(&rec).unwrap();
        for f in [&s.w.a, &s.w.b] {
            shows(f, &s.p, Status::Locked);
        }
        // (While the maker's claim is in no block, the refund still competes with it.)
        let state = if ltr_final {
            State::Claiming
        } else {
            State::Refunding
        };
        assert_eq!(s.step(), state);
        assert_eq!(s.given(&s.w.a, &s.p).len(), 1);
        for f in [&s.w.a, &s.w.b] {
            shows(f, &s.p, Status::Claimed);
        }
        assert_eq!(s.step(), State::Done);
    }
}

/// The maker was away until T1, and the taker has both: its claim of the ETH, and its LTR back. The maker's swap says
/// so instead of claiming for ever.
#[test]
fn a_maker_whose_claim_of_ltr_came_too_late_ends_as_lost() {
    let w = world();
    let (id, _, lid) = maker_locked_eth(&w);
    let x = taker_x(&w, &id);
    let mut taker = w.taker_store.get(&id).unwrap().unwrap();
    let terms = taker.terms().unwrap();
    let all = w.ltr.wallet("taker").find_tree_outputs(&terms.lataris_root);
    let op = all.unwrap()[0].outpoint;
    taker.ltr_outpoint = Some(op);
    w.ltr.mine_until_mtp_above(terms.t1).unwrap();
    let leaf = w.taker.taker_leaf(&taker, &terms).unwrap();
    let amount = terms.ltr_amount().unwrap();
    let refund = w
        .taker
        .ltr_leaf_spend(&taker, op, amount, &leaf, None, terms.t1);
    w.ltr.wallet("taker").broadcast(&refund.unwrap().0).unwrap();
    w.eth_to((terms.t1 - T0 + 1_200) / 12 + 10);
    for s in [&w.a, &w.b] {
        s.with(|st| {
            let blk = st.blocks[&102];
            st.logs.push(claimed_log(CONTRACT, lid, x, &blk));
            st.status.insert(lid, Status::Claimed);
        });
    }
    let state = |w: &World| {
        let _ = w.maker.step(&id);
        w.maker_store.get(&id).unwrap().unwrap().state
    };
    assert_eq!(state(&w), State::Claiming, "the refund is in no block");
    w.ltr.lose_mempool().unwrap();
    let again = w
        .taker
        .ltr_leaf_spend(&taker, op, amount, &leaf, None, terms.t1);
    w.ltr.wallet("taker").broadcast(&again.unwrap().0).unwrap();
    w.ltr.mine(12).unwrap();
    assert_eq!(state(&w), State::Lost);
}

/// A small lock that both operators show was claimed for the taker, and one of them hides the larger one, which is
/// open: the swap is not over, and the larger one is claimed.
#[test]
fn a_claimed_lock_does_not_hide_a_larger_open_one() {
    let s = sold(true);
    let small = LockParams {
        amount: 1_000,
        ..s.p
    };
    for f in [&s.w.a, &s.w.b] {
        shows(f, &small, Status::Claimed);
    }
    shows(&s.w.a, &s.p, Status::Locked);
    for _ in 0..3 {
        assert_eq!(s.step(), State::Claiming, "{:?}", s.rec().log);
    }
    assert_eq!(s.given(&s.w.a, &s.p).len(), 1);
    for f in [&s.w.a, &s.w.b] {
        shows(f, &s.p, Status::Claimed);
    }
    assert_eq!(s.step(), State::Done);
    assert_eq!(s.rec().terms().unwrap().amount_c2, s.p.amount);
}

/// A larger lock was made in the newest blocks, and is open or taken back, or an older one was taken back there: until
/// that is final it does not hide the smaller one that is open.
#[test]
fn a_lock_in_the_newest_blocks_does_not_hide_an_open_one() {
    for (now, before) in [
        (Status::Refunded, Status::None),
        (Status::Refunded, Status::Locked),
        (Status::Locked, Status::None),
    ] {
        let at = format!("{now:?}, before {before:?}");
        let s = sold(true);
        let larger = LockParams {
            amount: 2 * WEI,
            ..s.p
        };
        let lid = lock_id(31_337, &CONTRACT, &larger);
        for f in [&s.w.a, &s.w.b] {
            shows(f, &larger, now);
            f.with(|f| f.status_before.insert(lid, (100, before)));
            shows(f, &s.p, Status::Locked);
        }
        for _ in 0..2 {
            assert_eq!(s.step(), State::Claiming, "{at}");
        }
        assert_eq!(s.given(&s.w.a, &s.p).len(), 1, "{at}");
        let of_larger = usize::from(now == Status::Locked);
        assert_eq!(s.given(&s.w.a, &larger).len(), of_larger, "{at}");
    }
}

/// The maker took both, and a stranger paid less than its own claim costs to the address of the LTR lock: that counts
/// for nothing.
#[test]
fn dust_does_not_hide_that_the_maker_took_both() {
    let s = bought(agreed());
    s.maker_refunds();
    s.w.ltr.credit("stranger", 10 * least()).unwrap();
    let stranger = s.w.ltr.wallet("stranger");
    let root = s.rec().terms().unwrap().lataris_root;
    let dust = stranger.build_fund_tree(&root, least() / 100, None);
    stranger.broadcast(&dust.unwrap()).unwrap();
    s.w.ltr.mine(12).unwrap();
    s.taken(&[&s.w.a, &s.w.b], true);
    assert_eq!(s.step(), State::Lost, "{:?}", s.rec().attention);
}
