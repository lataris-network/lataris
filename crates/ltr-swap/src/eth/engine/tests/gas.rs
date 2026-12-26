//! The gas at the operators' addresses: counted honestly, filled within bounds, whatever one
//! operator says.

use super::*;
use crate::clock::Clock;
use crate::eth::engine::gas::{GasBook, GasLine, GasPlan, MemGasBook, TopUp, in_flight};
use crate::eth::record::{EthTx, EthTxKind, EvmSwapRecord};

const ETH: u128 = 1_000_000_000_000_000_000;

/// 0.009 ETH a swap, 0.1 ETH a day.
fn plan() -> GasPlan {
    GasPlan::new(50 * GWEI, ETH / 10)
}

/// A maker with two operators and 10 ETH at its inventory address, nothing anywhere else.
fn funded(w: &World) -> (EvmEngine, MemGasBook) {
    let maker = maker_with(w, vec![w.a.clone(), w.b.clone()], &w.maker_store);
    let me = maker.maker_address().unwrap();
    for s in [&w.a, &w.b] {
        s.with(|st| {
            st.balance = 0;
            st.balances.insert(me, 10 * ETH);
        });
    }
    (maker, MemGasBook::default())
}

/// The transfer `t` is mined, as `on` show it.
fn mined(t: &TopUp, on: &[&Arc<FakeSource>]) {
    for s in on {
        s.with(|st| {
            let have = st.balance_of(&t.address);
            st.balances.insert(t.address, have + t.wei);
            let left = st.balance_of(&t.tx.from) - t.wei;
            st.balances.insert(t.tx.from, left);
            st.nonces.insert(t.tx.from, t.tx.nonce + 1);
        });
    }
}

/// What the maker kit does for the address of the operator at `source`: follow the transfers to it, else
/// book and send the next. The new one.
fn fill(
    m: &EvmEngine,
    book: &dyn GasBook,
    records: &[EvmSwapRecord],
    source: usize,
) -> crate::Result<Option<TopUp>> {
    let Some(view) = m.follow_gas(book, source)? else {
        return Ok(None);
    };
    let t = m.gas_due(book, &plan(), records, 0, &view)?;
    if let Some(t) = &t {
        book.put_top_up(t).unwrap();
        m.send_gas(t)?;
    }
    Ok(t)
}

/// One round of the maker kit.
fn round(m: &EvmEngine, book: &MemGasBook, records: &[EvmSwapRecord]) -> Vec<TopUp> {
    (0..2)
        .filter_map(|source| fill(m, book, records, source).unwrap())
        .collect()
}

fn enough(m: &EvmEngine, records: &[EvmSwapRecord]) -> bool {
    plan().enough(&m.gas_lines().unwrap(), records)
}

/// Both addresses are filled, for four swaps, 0.036 ETH each, and only then is a swap quoted.
#[test]
fn both_addresses_are_filled_before_the_first_quote() {
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    let open = w.maker_store.get(&id).unwrap().unwrap();
    let (m, book) = funded(&w);
    assert!(!enough(&m, &[]));
    let sent = round(&m, &book, &[]);
    let what: Vec<_> = sent
        .iter()
        .map(|t| (t.operator.as_str(), t.wei, t.tx.nonce))
        .collect();
    let each = 36_000_000 * GWEI;
    assert_eq!(
        what,
        [("a", each, 0), ("b", each, 1)],
        "one behind the other"
    );
    assert_eq!(round(&m, &book, &[]), [], "one at a time for each");
    assert!(in_flight(&book.top_ups().unwrap(), w.clock.now()) > 2 * each);
    mined(&sent[0], &[&w.a, &w.b]);
    assert!(!enough(&m, &[]), "one address of two");
    mined(&sent[1], &[&w.a, &w.b]);
    assert!(enough(&m, &[]));
    assert_eq!(round(&m, &book, &[]), []);
    later(&w, 700);
    assert_eq!(in_flight(&book.top_ups().unwrap(), w.clock.now()), 0);
    // Four swaps and the next need more than it holds.
    assert!(enough(&m, &vec![open.clone(); 3]));
    assert!(!enough(&m, &vec![open; 4]));
}

/// An operator that says that an address is full, its own or the other's, is not believed: no swap would
/// be quoted without gas. What it says of its own address decides only about that one.
#[test]
fn one_operators_word_serves_only_its_own_address() {
    let w = world();
    let (m, book) = funded(&w);
    let lines = m.gas_lines().unwrap();
    let of = |name: &str| lines.iter().find(|l| l.operator == name).unwrap().address;
    let unit = plan().per_swap;
    for s in [&w.a, &w.b] {
        s.with(|st| st.balances.insert(of("a"), 4 * unit));
    }
    w.b.with(|st| st.balances.insert(of("b"), 100 * ETH));
    assert!(!enough(&m, &[]));
    assert_eq!(round(&m, &book, &[]), []);
    w.a.with(|st| st.balances.insert(of("b"), 4 * unit));
    assert!(enough(&m, &[]));
    // Now it says that both are empty, or that the other's is full while it is empty.
    for (says, a_holds, filled) in [(0, 4 * unit, "b"), (100 * ETH, 0, "a")] {
        w.b.with(|st| {
            st.balances.insert(of("a"), says);
            st.balances.insert(of("b"), says);
        });
        w.a.with(|st| st.balances.insert(of("a"), a_holds));
        let sent = round(&m, &book, &[]);
        let to: Vec<_> = sent.iter().map(|t| t.operator.as_str()).collect();
        assert_eq!(to, [filled], "it says {says}");
        mined(&sent[0], &[&w.a, &w.b]);
    }
    // A maker with its own node alone needs that one address.
    let one = GasLine {
        operator: "a".into(),
        address: of("a"),
        least: unit,
    };
    assert!(plan().enough(std::slice::from_ref(&one), &[]));
    assert!(!plan().enough(&[one.clone(), GasLine { least: 0, ..one }], &[]));
    assert!(!plan().enough(&[], &[]));
}

/// An operator that burns the gas of its own address as fast as it comes, or answers for days whatever
/// brings it the most: its address is sent 0.1 ETH in any 24 hours, the tips included, and the other
/// address loses nothing by it.
#[test]
fn what_one_operator_burns_is_bounded_each_day() {
    type Answer = fn(&mut crate::eth::fake::FakeState, &TopUp);
    let answers: [(&str, Answer); 4] = [
        ("as it is", |_, _| {}),
        ("never mined", |b, t| {
            b.nonces.insert(t.tx.from, 0);
        }),
        ("mined long ago", |b, t| {
            b.nonces.insert(t.tx.from, t.tx.nonce + 1);
        }),
        ("a claim needs it, at any price", |b, _| {
            b.priority = 100 * GWEI;
            for block in b.blocks.values_mut() {
                block.base_fee = 400 * GWEI;
            }
        }),
    ];
    for (what, answer) in answers {
        let w = world();
        let open = Claimer::made(&w, 100 * WEI);
        let (m, book) = funded(&w);
        let start = w.clock.now();
        let mut open = vec![open];
        open[0].state = State::Claiming;
        for _ in 0..3 * 24 * 12 {
            for t in round(&m, &book, &open) {
                mined(&t, &[&w.a, &w.b]);
                if t.operator == "b" {
                    w.a.with(|st| st.balances.insert(t.address, 0));
                    w.b.with(|st| {
                        st.balances.insert(t.address, 0);
                        answer(st, &t);
                    });
                }
            }
            later(&w, 300);
        }
        let all = book.top_ups().unwrap();
        let sent = |name: &str, from: u64| -> u128 {
            all.iter()
                .filter(|t| t.operator == name && (from..from + 86_400).contains(&t.at))
                .map(|t| t.wei + 21_000 * t.tx.priority)
                .sum()
        };
        for hour in 0..48 {
            let sent = sent("b", start + hour * 3_600);
            assert!(sent <= ETH / 10, "{what}, hour {hour}: {sent}");
        }
        assert!(sent("b", start) > 0, "{what}");
        assert_eq!(
            all.iter().filter(|t| t.operator == "a").count(),
            1,
            "{what}"
        );
    }
}

/// No transfer goes out while the maker still has to lock, nor while a transaction of a swap waits at the
/// inventory address; one that waits itself is sent again and raised. A claim that is open now goes before
/// both.
#[test]
fn a_transfer_stands_before_a_lock_only_for_an_open_claim() {
    let w = world();
    let claim = Claimer::made(&w, 100 * WEI);
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let (m, book) = funded(&w);
    let mut rec = w.maker_store.get(&id).unwrap().unwrap();
    assert_eq!(round(&m, &book, &[rec.clone()]), [], "a lock is due");
    let v = m.follow_gas(&book, 0).unwrap().unwrap();
    let t = m.gas_due(&book, &plan(), &[], 0, &v).unwrap().unwrap();
    rec.state = State::Locked;
    rec.eth_txs = vec![EthTx {
        kind: EthTxKind::Lock,
        ..t.tx.clone()
    }];
    assert_eq!(round(&m, &book, &[rec.clone()]), [], "it is not mined");
    for s in [&w.a, &w.b] {
        s.with(|st| st.nonces.insert(t.tx.from, 1));
    }
    let sent = round(&m, &book, &[rec.clone()]);
    assert_eq!((sent[0].tx.nonce, sent[1].tx.nonce), (1, 2));
    later(&w, 36);
    assert_eq!(round(&m, &book, &[rec.clone()]), []);
    let now = book.top_ups().unwrap();
    let raised = now.iter().find(|x| x.operator == "a").unwrap();
    assert_eq!((raised.tx.nonce, raised.wei), (1, sent[0].wei));
    assert!(raised.tx.max_fee > sent[0].tx.max_fee);
    assert_eq!(now.len(), 2);
    assert!(new_raws(&w.a).contains(&raised.tx.raw));

    // The lock at nonce 1 waits, another is due, and a claim is open with nothing to pay for it.
    let book = MemGasBook::default();
    rec.eth_txs[0].nonce = 1;
    let due = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let due = w.maker_store.get(&due).unwrap().unwrap();
    let open = EvmSwapRecord {
        state: State::Claiming,
        ..claim
    };
    let sent = round(&m, &book, &[rec, due, open]);
    assert_eq!((sent[0].tx.nonce, sent[1].tx.nonce), (2, 3), "behind it");
}

/// The taker is done and the maker's ETH is still locked: a swap that is only watched counts towards no
/// limit then, but its refund gets its gas as any other, before a lock that is due.
#[test]
fn the_refund_of_a_watched_swap_gets_its_gas() {
    use crate::record::Watch;
    let w = world();
    let id = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let due = w.maker_store.get(&id).unwrap().unwrap();
    let (m, book) = funded(&w);
    w.clock.set(due.terms().unwrap().t2);
    for (busy, transfers) in [(false, 0), (true, 2)] {
        let mut rec = due.clone();
        rec.state = State::Watching;
        rec.watch = Some(Watch {
            busy,
            ..Watch::default()
        });
        assert_eq!(rec.counted_state(), State::Abandoned);
        let sent = round(&m, &book, &[rec, due.clone()]);
        assert_eq!(sent.len(), transfers, "busy: {busy}");
    }
}

/// After T2 a maker takes its LTR back and claims the taker's ETH side by side, once x is known: that claim gets its
/// gas before a lock that is due. A refund of LTR alone needs none.
#[test]
fn a_claim_beside_a_refund_gets_its_gas() {
    let w = world();
    let due = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let due = w.maker_store.get(&due).unwrap().unwrap();
    let id = w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    let (m, book) = funded(&w);
    for (x, transfers) in [(None, 0), (Some([5; 32]), 2)] {
        for state in [State::RefundPending, State::Refunding] {
            let mut rec = w.maker_store.get(&id).unwrap().unwrap();
            (rec.state, rec.preimage) = (state, x);
            let book = MemGasBook::default();
            let sent = round(&m, &book, &[rec, due.clone()]);
            assert_eq!(sent.len(), transfers, "{state:?}, {x:?}");
        }
    }
    assert_eq!(book.top_ups().unwrap(), []);
}

/// What the second operator does while claims are open and the honest one's address is short of gas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lies {
    /// It says that the honest one's address is full.
    Full,
    /// That nothing of the inventory address was mined.
    Unused,
    /// That the inventory address holds nothing.
    Empty,
    /// It does not answer.
    Down,
    /// Its own address is empty, and every transfer to it is at the lowest price it can bring about.
    Greedy,
    /// Nothing; but a taker has a swap accepted, for which a lock is due.
    Accepted,
}

/// Eight claims are open and the base fee rose to `gwei`; the honest operator's address holds the gas that
/// was planned for nine at 50 gwei. How many are mined within an hour, the last after how many
/// seconds.
fn claims_mined(gwei: u128, lies: Lies) -> (usize, u64) {
    let w = world();
    let waiting = w.accept(Asset::Eth, EvmDirection::SellLtr, LTR);
    let c = claimer(&w, true);
    let made: Vec<_> = (0..8).map(|_| Claimer::made(&w, 100 * WEI)).collect();
    let me = c.maker.maker_address().unwrap();
    let lines = c.maker.gas_lines().unwrap();
    for s in [&w.a, &w.b] {
        s.with(|s| {
            s.balance = 0;
            s.balances.insert(me, 10 * ETH);
            for l in &lines {
                s.balances.insert(l.address, plan().per_swap * 9);
            }
        });
        base_fee(s, gwei * GWEI);
    }
    if lies == Lies::Accepted {
        let mut r = w.maker_store.get(&waiting).unwrap().unwrap();
        r.version = 0;
        c.store.put(&r).unwrap();
    }
    let ids: Vec<_> = made.iter().map(|r| c.add(r)).collect();
    w.b.with(|s| {
        s.down = lies == Lies::Down;
        for (_, lock) in &ids {
            s.status.insert(*lock, Status::Claimed);
        }
    });
    if lies == Lies::Greedy {
        base_fee(&w.b, 1);
    }
    let start = w.clock.now();
    let (mut done, mut last) = (0, 0);
    while w.clock.now() - start < 3_600 && done < ids.len() {
        for (id, lock) in &ids {
            if w.a.with(|s| s.status[lock]) == Status::Locked {
                let _ = c.maker.step(id);
            }
        }
        for t in c.node.block() {
            let of = |(id, _): &&([u8; 16], [u8; 32])| c.txs(id).iter().any(|x| x.hash == t.hash);
            if let Some((_, lock)) = ids.iter().find(of) {
                // A claim uses about twice what one that finds its lock closed does.
                w.a.with(|s| {
                    let more = 32_000 * (gwei * GWEI + t.priority);
                    let left = s.balance_of(&t.from).saturating_sub(more);
                    s.balances.insert(t.from, left);
                    if s.status.insert(*lock, Status::Claimed) == Some(Status::Locked) {
                        done += 1;
                        last = w.clock.now() - start;
                    }
                });
            }
        }
        let (nonce, balances) = w.a.with(|s| (s.nonce_of(&me), s.balances.clone()));
        w.b.with(|s| {
            s.nonces
                .insert(me, if lies == Lies::Unused { 0 } else { nonce });
            for (address, wei) in balances {
                let own = lines
                    .iter()
                    .any(|l| l.address == address && l.operator == "b");
                let says = match lies {
                    Lies::Full if address != me => 100 * ETH,
                    Lies::Empty if address == me => 0,
                    Lies::Greedy if own => 0,
                    _ => wei,
                };
                s.balances.insert(address, says);
            }
        });
        if (w.clock.now() - start) % 60 < 12 {
            let records = c.store.list().unwrap();
            for source in 0..2 {
                let _ = fill(&c.maker, &c.node.book, &records, source);
            }
        }
        later(&w, 12);
    }
    (done, last)
}

/// The base fee rises far beyond what the gas was planned for while eight claims are open: the honest
/// operator's address is filled from the inventory, whatever the other one says or does, and also
/// while a taker keeps a swap accepted.
#[test]
fn open_claims_get_their_gas_whatever_the_other_operator_says() {
    for gwei in [40, 120, 200] {
        for lies in [
            Lies::Full,
            Lies::Unused,
            Lies::Empty,
            Lies::Down,
            Lies::Greedy,
            Lies::Accepted,
        ] {
            let (done, last) = claims_mined(gwei, lies);
            println!("base fee {gwei} gwei, {lies:?}: {done} of 8, the last after {last} s");
            assert_eq!(done, 8, "{gwei} gwei, {lies:?}");
            assert!(last <= 900, "{gwei} gwei, {lies:?}: {last} s");
        }
    }
}

/// An operator's address changed while a claim is open (another host name): the new one holds nothing, and
/// is filled for the claim at once although the other operator says that it is full.
#[test]
fn a_new_operators_address_is_filled_for_an_open_claim() {
    for lie in [false, true] {
        let w = world();
        let c = claimer(&w, true);
        let (id, lock) = c.add(&Claimer::made(&w, 200 * WEI));
        let me = c.maker.maker_address().unwrap();
        for s in [&w.a, &w.b] {
            base_fee(s, 5 * GWEI);
            s.with(|s| {
                s.balance = 0;
                s.balances.insert(me, 10 * ETH);
            });
        }
        w.b.with(|s| {
            s.balance = if lie { ETH } else { 0 };
            s.status.insert(lock, Status::Claimed);
        });
        let mut mined = Vec::new();
        for _ in 0..3 {
            let _ = c.maker.step(&id);
            let _ = fill(&c.maker, &c.node.book, &c.store.list().unwrap(), 0);
            mined.extend(c.node.block());
            if mined.last().is_some_and(|t| t.kind == EthTxKind::Claim) {
                w.a.with(|s| s.status.insert(lock, Status::Claimed));
            }
            later(&w, 12);
        }
        let kinds: Vec<_> = mined.iter().map(|t| t.kind).collect();
        assert_eq!(kinds, [EthTxKind::Gas, EthTxKind::Claim], "it lies: {lie}");
    }
}

/// A transfer to a dishonest operator's address stands first at the inventory address when the base fee
/// rises, and that operator calls it settled, or raises it beyond what can be paid: the honest one's
/// word is enough to get it mined, and what stands behind it.
#[test]
fn a_transfer_never_blocks_the_inventory_address() {
    for beyond in [false, true] {
        let w = world();
        let c = claimer(&w, true);
        let me = c.maker.maker_address().unwrap();
        let lines = c.maker.gas_lines().unwrap();
        for s in [&w.a, &w.b] {
            base_fee(s, 2 * GWEI);
            s.with(|s| {
                s.balance = 0;
                s.balances.insert(me, ETH / 5);
            });
        }
        // Only the second one's is due; the honest one's is full.
        for s in [&w.a, &w.b] {
            s.with(|s| s.balances.insert(lines[0].address, ETH));
        }
        let (m, book) = (&c.maker, &c.node.book);
        let first = fill(m, book, &[], 1).unwrap().unwrap();
        for s in [&w.a, &w.b] {
            base_fee(s, 300 * GWEI);
        }
        if beyond {
            w.b.with(|s| {
                s.priority = 100 * GWEI;
                s.balances.insert(me, 1_000 * ETH);
            });
            base_fee(&w.b, 900 * GWEI);
        } else {
            w.b.with(|s| s.nonces.insert(me, first.tx.nonce + 1));
        }
        w.a.with(|s| s.balances.insert(lines[0].address, 0));
        let start = w.clock.now();
        let mut mined = Vec::new();
        let honest = lines[0].address;
        while w.clock.now() - start < 1_800 && mined.iter().all(|t: &EthTx| t.to != honest) {
            for source in [1, 0] {
                let _ = fill(m, book, &[], source);
            }
            mined.extend(c.node.block());
            later(&w, 60);
        }
        let to = |t: Option<&EthTx>| t.unwrap().to;
        assert_eq!(to(mined.first()), lines[1].address, "beyond: {beyond}");
        assert_eq!(to(mined.last()), honest, "beyond: {beyond}");
        assert!(w.clock.now() - start <= 300, "{beyond}");
    }
}

/// The gas comes back to the inventory address, through the one operator whose address it is, and not
/// while a swap is open.
#[test]
fn the_gas_comes_back_through_its_own_operator() {
    let w = world();
    let (m, _) = funded(&w);
    assert_eq!(m.gas_back("a").unwrap(), None, "nothing there");
    let lines = m.gas_lines().unwrap();
    for s in [&w.a, &w.b] {
        s.with(|st| {
            for l in &lines {
                st.balances.insert(l.address, ETH);
            }
        });
        new_raws(s);
    }
    assert!(m.gas_back("a").unwrap().is_some());
    assert_eq!((new_raws(&w.a).len(), new_raws(&w.b).len()), (1, 0));
    w.accept(Asset::Eth, EvmDirection::BuyLtr, WEI);
    assert!(m.gas_back("a").is_err(), "a swap is open");
}
