//! In which order a round steps the open swaps.
//!
//! An operator is waited for only so long ([`crate::eth::patience`]); one that is slow but honest is
//! therefore not asked for every swap of a round when many are open. Would each round start with the
//! same swap, or with one that the timing of the rounds decides, a swap could be left out each time. So
//! each operator has its own turn: when it is asked again, the round starts with the swap at which it was
//! left out.

use std::sync::PoisonError;

use crate::error::Result;
use crate::eth::engine::EvmEngine;
use crate::eth::patience::{Work, during};
use crate::record::State;

type Id = [u8; 16];

/// Whose turn it is.
#[derive(Debug, Default)]
pub(super) struct Turns {
    /// The swap the last round started with.
    last: Id,
    /// By operator, in the order of the quorum's.
    operators: Vec<Turn>,
    /// Rounds started with an operator's turn.
    led: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Turn {
    /// The swap it is asked for next, the first that it was not asked for since.
    next: Id,
    /// When a round last started with it ([`Turns::led`]).
    led: u64,
}

/// The place in `ids` (sorted) of the first at `id` or after it, around the end.
fn place(ids: &[Id], id: &Id) -> usize {
    let i = ids.partition_point(|x| x < id);
    if i < ids.len() { i } else { 0 }
}

impl Turns {
    /// Bring `ids` (sorted) into the order of the next round, and say with which operator's turn it starts:
    /// of those asked `again` after a silence the one that waited longest for that; with none, one
    /// swap after the last round's first.
    fn start(&mut self, ids: &mut [Id], again: &[bool]) -> Option<usize> {
        self.operators.resize(again.len(), Turn::default());
        for t in &mut self.operators {
            t.next = ids.get(place(ids, &t.next)).copied().unwrap_or_default();
        }
        let leads = (0..again.len())
            .filter(|o| again.get(*o) == Some(&true))
            .min_by_key(|o| self.operators.get(*o).map(|t| t.led));
        let first = if let Some(t) = leads.and_then(|o| self.operators.get_mut(o)) {
            self.led = self.led.saturating_add(1);
            t.led = self.led;
            place(ids, &t.next)
        } else {
            let after = ids.partition_point(|x| *x <= self.last);
            if after < ids.len() { after } else { 0 }
        };
        ids.rotate_left(first);
        self.last = ids.first().copied().unwrap_or_default();
        leads
    }

    /// The swap `id` was stepped, with `next` after it: the turn of each operator that was not cut off
    /// moves on past it, and in any case that of `leads`, so that a swap that takes more than an operator
    /// is waited for holds up no other.
    fn stepped(&mut self, id: &Id, next: &Id, cut_off: &[bool], leads: Option<usize>) {
        for (o, t) in self.operators.iter_mut().enumerate() {
            if t.next == *id && (cut_off.get(o) == Some(&false) || leads == Some(o)) {
                t.next = *next;
            }
        }
    }
}

impl EvmEngine {
    /// Step every swap that is not finished, once; an error for each whose record cannot be read.
    pub fn step_all(&self) -> Result<Vec<(Id, Result<State>)>> {
        let mut ids: Vec<Id> = self
            .store
            .list()?
            .into_iter()
            .filter(|r| !r.state.is_final() || r.needs_settling())
            .map(|r| r.id)
            .collect();
        ids.sort_unstable();
        let unread = self.store.unread()?;
        let turns = || self.turns.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out: Vec<_> = during(Work::Swaps, || {
            let again = self.eth.new_round();
            let mut leads = turns().start(&mut ids, &again);
            let after = ids.iter().skip(1).chain(ids.first());
            ids.iter()
                .zip(after)
                .map(|(id, next)| {
                    let state = self.step(id);
                    turns().stepped(id, next, &self.eth.cut_off(), leads.take());
                    (*id, state)
                })
                .collect()
        });
        out.extend(unread.iter().map(|u| (u.id, Err(u.error()))));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn id(n: u8) -> Id {
        [n; 16]
    }

    /// A round over the swaps `1..=n` in which operator `o` is asked for `reach[o]` swaps before it is cut
    /// off; for which swaps each was asked.
    fn round(t: &mut Turns, n: u8, again: &[bool], reach: &[usize]) -> Vec<Vec<u8>> {
        let mut ids: Vec<Id> = (1..=n).map(id).collect();
        let mut leads = t.start(&mut ids, again);
        let mut asked = vec![Vec::new(); reach.len()];
        for (i, x) in ids.iter().enumerate() {
            let cut: Vec<bool> = reach.iter().map(|r| i >= *r).collect();
            for (o, a) in asked.iter_mut().enumerate().filter(|(o, _)| !cut[*o]) {
                let _ = o;
                a.push(x[0]);
            }
            let next = ids.get(i + 1).unwrap_or(&ids[0]);
            t.stepped(x, next, &cut, leads.take());
        }
        asked
    }

    #[test]
    fn each_round_starts_one_further() {
        let mut t = Turns::default();
        let starts: Vec<u8> = (0..5)
            .map(|_| round(&mut t, 3, &[false], &[9])[0][0])
            .collect();
        assert_eq!(starts, [1, 2, 3, 1, 2]);
    }

    /// An operator that is asked for three swaps of ten each time gets to all of them in four rounds,
    /// whatever rounds without it come between, and also if the other is cut off and asked again each
    /// time where that does it the most harm: then in twice as many.
    #[test]
    fn an_operator_goes_on_where_it_was_cut_off() {
        for between in 0..12 {
            let mut t = Turns::default();
            let mut seen = std::collections::BTreeSet::new();
            for _ in 0..4 {
                seen.extend(round(&mut t, 10, &[true, false], &[3, 99])[0].clone());
                for _ in 0..between {
                    round(&mut t, 10, &[false, false], &[0, 99]);
                }
            }
            assert_eq!(seen.len(), 10, "{between} rounds between");
        }
        for reach in 0..=10 {
            let mut t = Turns::default();
            let mut seen = std::collections::BTreeSet::new();
            for _ in 0..8 {
                seen.extend(round(&mut t, 10, &[true, true], &[3, reach])[0].clone());
            }
            assert_eq!(seen.len(), 10, "the other is asked for {reach}");
        }
    }

    /// Swaps come and go: the turn goes on with the next one there.
    #[test]
    fn a_swap_that_ended_loses_no_turn() {
        let mut t = Turns::default();
        assert_eq!(round(&mut t, 6, &[true], &[4])[0], [1, 2, 3, 4]);
        let mut ids: Vec<Id> = [1, 2, 6, 7].map(id).to_vec();
        t.start(&mut ids, &[true]);
        assert_eq!(ids, [6, 7, 1, 2].map(id));
        t.start(&mut Vec::new(), &[true]);
    }
}
