//! The taker's first claim: when x leaves this wallet, and when it counts as public.

use super::table::Side;
use super::watching::pass;
use super::*;
use crate::course::{Depth, Lock};
use crate::engine::tests::table::Takes;
use crate::eth::contract::release_data;
use crate::eth::engine::wei;
use crate::eth::record::{EthTxKind, EvmSwapRecord};
use crate::record::Role;

/// Before the first claim no operator is shown x, also not with the call that they simulate: one that says it would
/// fail has learned nothing that takes the taker's LTR.
#[test]
fn what_is_simulated_before_the_first_claim_has_no_x() {
    let w = world();
    let (id, _) = taker_ready_to_claim(&w);
    let x = taker_x(&w, &id);
    let rec = w.taker_store.get(&id).unwrap().unwrap();
    let p = rec.terms().unwrap().eth_lock(&[]);
    w.b.with(|st| st.calls_off = true);
    assert_eq!(w.taker.step(&id).unwrap(), State::Locked);
    assert_eq!(claims(&w, &id).len(), 0);
    for s in [&w.a, &w.b] {
        let asked = s.with(|st| std::mem::take(&mut st.simulated));
        assert!(!asked.is_empty(), "every operator is asked");
        for call in asked {
            assert!(!call.data.windows(32).any(|part| part == x), "x is shown");
            // The recipient could give the same lock back: the same checks and the same way of paying.
            assert_eq!(call.from, Some(p.recipient));
            assert_eq!(call.data, release_data(&p));
        }
    }
    w.b.with(|st| st.calls_off = false);
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    assert_eq!(claims(&w, &id).len(), 1);
}

/// Giving a lock back can cost less than claiming it (a token's first payment to an address): where the address
/// cannot pay the full claim gas, the claim gets that much more than what was simulated.
#[test]
fn a_claim_gets_more_gas_than_the_call_that_was_simulated() {
    use crate::eth::contract::{CLAIM_GAS, CLAIM_OVER_RELEASE};
    let w = world();
    let (id, _) = taker_ready_to_claim(&w);
    let fee = w.taker.eth.urgent_fees().unwrap().max_fee;
    for s in [&w.a, &w.b] {
        s.with(|st| st.balance = wei(CLAIM_GAS - 1, fee));
    }
    assert_eq!(w.taker.step(&id).unwrap(), State::Claiming);
    let gas = claims(&w, &id)[0].gas_limit;
    assert_eq!(gas, (60_000 + CLAIM_OVER_RELEASE) * 13 / 10 + 10_000);
}

const BOTH: [EvmDirection; 2] = [EvmDirection::SellLtr, EvmDirection::BuyLtr];
const OPEN: (Lock, Lock, bool) = (Lock::Open, Lock::Open, true);

fn claim_made(rec: &EvmSwapRecord) -> bool {
    rec.ltr_claim.is_some() || rec.eth_txs.iter().any(|t| t.kind == EthTxKind::Claim)
}

/// As for the Bitcoin pairs: a first claim that certainly reached no server has shown nothing, and goes out only after
/// all checks once more.
#[test]
fn a_first_claim_that_reached_nobody_has_shown_nothing() {
    for direction in BOTH {
        let s = Side::new(direction, Role::Taker);
        let locked = s.record();
        s.takes([Takes::Nothing; 2]);
        let (ran, unsent) = s.run(&locked, OPEN);
        assert!(!ran.showed_x, "{direction:?}");
        let noted = |a: &String| a.starts_with("claim not sent yet: ");
        assert!(unsent.attention.iter().any(noted), "{unsent:?}");
        let mut same = unsent.clone();
        (same.version, same.attention) = (locked.version, locked.attention.clone());
        // (That the step found the maker's lock stays, too.)
        assert!(same.eth_lock.is_some() && same.ltr_outpoint.is_some());
        same.eth_lock.clone_from(&locked.eth_lock);
        same.ltr_outpoint.clone_from(&locked.ltr_outpoint);
        assert_eq!(same, locked, "{direction:?}");

        s.takes([Takes::It; 2]);
        let (ran, claimed) = s.run(&unsent, OPEN);
        assert!(ran.claimed, "{direction:?}: {ran:?}");
        assert_eq!(claimed.state, State::Claiming);

        pass(&s.o.w, s.o.terms.t2);
        let (ran, late) = s.run(&unsent, OPEN);
        assert!(!ran.showed_x, "{direction:?}: {ran:?}");
        assert_eq!(late.state, State::RefundPending);
        pass(&s.o.w, s.o.terms.t1);
        let gone = (Lock::Open, Lock::Back(Depth::Final), true);
        let (ran, _) = s.run(&late, gone);
        assert!(ran.refunded && !ran.showed_x, "{direction:?}: {ran:?}");
    }
}

/// One operator that may have the claim is enough, whatever the other says and whichever of them is asked last.
#[test]
fn a_claim_that_one_operator_may_have_goes_on() {
    use Takes::{It, Nothing, Silently};
    for direction in BOTH {
        // (Of Lataris there is one node.)
        let ways = match direction {
            EvmDirection::BuyLtr => vec![[Silently; 2]],
            EvmDirection::SellLtr => vec![
                [Silently; 2],
                [Silently, Nothing],
                [Nothing, Silently],
                [Nothing, It],
            ],
        };
        for takes in ways {
            let s = Side::new(direction, Role::Taker);
            s.takes(takes);
            let (_, rec) = s.run(&s.record(), OPEN);
            let what = format!("{direction:?}, {takes:?}");
            assert_eq!(rec.state, State::Claiming, "{what}");
            assert!(claim_made(&rec), "{what}");
            s.takes([It; 2]);
            pass(&s.o.w, s.o.terms.t2);
            let (ran, _) = s.run(&rec, OPEN);
            assert!(ran.claimed, "{what}: {ran:?}");
        }
    }
}

/// The record has the claim before the first byte leaves: if the app ends then, the claim counts as sent. So does every
/// claim in a record of an earlier version of this wallet.
#[test]
fn a_claim_that_is_stored_counts_as_sent() {
    for direction in BOTH {
        let s = Side::new(direction, Role::Taker);
        s.takes([Takes::End; 2]);
        let rec = s.ends_in(&s.record(), OPEN);
        assert_eq!(rec.state, State::Claiming, "{direction:?}");
        assert!(claim_made(&rec), "{direction:?}");
        s.takes([Takes::It; 2]);
        pass(&s.o.w, s.o.terms.t2);
        let (ran, _) = s.run(&rec, OPEN);
        assert!(ran.claimed, "{direction:?}: {ran:?}");
    }
}

/// Only the first claim is taken back: with x on a chain, one that reached nobody is kept and sent again.
#[test]
fn a_later_claim_that_reached_nobody_is_kept() {
    for direction in BOTH {
        for role in [Role::Taker, Role::Maker] {
            let s = Side::new(direction, role);
            s.takes([Takes::Nothing; 2]);
            let taken = (Lock::Claimed(Depth::Mined), Lock::Open, true);
            let (_, rec) = s.run(&s.record(), taken);
            assert_eq!(rec.state, State::Claiming, "{direction:?}, {role:?}");
            assert!(claim_made(&rec), "{direction:?}, {role:?}");
        }
    }
}
