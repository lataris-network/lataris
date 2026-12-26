//! The taker's first claim: x counts as public from the moment that a server may have it, and not before.

use super::table::{Side, Takes};
use super::*;
use crate::course::{Depth, Lock};
use crate::record::Role;

const BOTH: [Direction; 2] = [Direction::SellBtcForLtr, Direction::SellLtrForBtc];
const OPEN: (Lock, Lock, bool) = (Lock::Open, Lock::Open, true);

/// A first claim that certainly reached no server has shown nothing. The record is as before it, so the next claim
/// goes out only after all checks once more: in time it does, after T2 the own lock comes back and x stays here.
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
        assert!(same.other_outpoint.is_some());
        same.other_outpoint.clone_from(&locked.other_outpoint);
        assert_eq!(same, locked, "{direction:?}");

        s.takes([Takes::It; 2]);
        let (ran, claimed) = s.run(&unsent, OPEN);
        assert!(ran.claimed, "{direction:?}: {ran:?}");
        assert_eq!(claimed.state, State::Claiming);

        s.o.w.pass(s.o.terms.t2);
        let (ran, late) = s.run(&unsent, OPEN);
        assert!(!ran.showed_x, "{direction:?}: {ran:?}");
        assert_eq!(late.state, State::RefundPending);
        s.o.w.pass(s.o.terms.t1);
        let gone = (Lock::Open, Lock::Back(Depth::Final), true);
        let (ran, _) = s.run(&late, gone);
        assert!(ran.refunded && !ran.showed_x, "{direction:?}: {ran:?}");
    }
}

/// One server that may have the claim is enough, whatever the others say and whichever of them is asked last: the
/// maker may know x. So the claim goes on after T2 as well.
#[test]
fn a_claim_that_one_server_may_have_goes_on() {
    use Takes::{It, Nothing, Silently};
    for direction in BOTH {
        // (Of Lataris there is one node.)
        let ways = match direction {
            Direction::SellBtcForLtr => vec![[Silently; 2]],
            Direction::SellLtrForBtc => vec![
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
            assert!(rec.claim.is_some(), "{what}");
            s.takes([It; 2]);
            s.o.w.pass(s.o.terms.t2);
            let (ran, _) = s.run(&rec, OPEN);
            assert!(ran.claimed, "{what}: {ran:?}");
        }
    }
}

/// The record has the claim before the first byte leaves. If the app ends then, nobody knows whether one did: the
/// claim counts as sent. So does every claim in a record of an earlier version of this wallet.
#[test]
fn a_claim_that_is_stored_counts_as_sent() {
    for direction in BOTH {
        let s = Side::new(direction, Role::Taker);
        s.takes([Takes::End; 2]);
        let rec = s.ends_in(&s.record(), OPEN);
        assert_eq!(rec.state, State::Claiming, "{direction:?}");
        assert!(rec.claim.is_some(), "{direction:?}");
        s.takes([Takes::It; 2]);
        s.o.w.pass(s.o.terms.t2);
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
            assert!(rec.claim.is_some(), "{direction:?}, {role:?}");
        }
    }
}
