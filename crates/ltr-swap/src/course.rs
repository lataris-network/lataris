//! Where a swap goes from here: decided in one place, for both engines, both sides and both directions.
//!
//! An engine reads what the chains show of the two locks into [`Facts`], [`next`] says what to do, and the engine
//! does that. Three things are decided elsewhere: whether a maker that has not locked still will
//! (`maker_wait_for_taker`), what a maker does about a lock that its record does not know (`engine/watching.rs`), and
//! the early return through the joint leaf, which the taker asks for (`taker_abort`). The rules are:
//!
//! - **An ending needs a proof that is final.** A swap is over once one of the two locks is this side's for good:
//!   the other one's claimed ([`End::Done`]) or its own back ([`End::Refunded`]); once both are the other side's for
//!   good ([`End::Lost`]); or if this side never locked and has nothing to claim ([`End::Abandoned`]). What a source
//!   does not show, or says otherwise than the others, ends nothing.
//! - **x leaves the taker once, after all its checks** ([`May::Now`]). From then on, or once a spend shows it, x
//!   protects nothing any more: the other lock is claimed at once, whatever the checks would say. It has left when the
//!   first claim may have reached a server; one that certainly reached none is taken back, and x is private still.
//! - **The own lock is taken back once it is due**, unless the claim of the other lock is all that this side needs.
//!   That is so while the other side cannot take its lock back: after that, both are out, and one of them is
//!   mined. What cannot be read holds up neither: a claim or a refund of what is gone fails, and shows nothing.
//! - A transaction that is in a block is waited for. One that is in none gives way to one that pays more.
//!
//! A step changes nothing but by this. So with unchanged chains a swap ends, or waits for one named event
//! ([`Until`]); the tests walk every combination.

use crate::record::{Role, State};

/// How deep a spend is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Depth {
    /// In no block.
    Waiting,
    /// In a block, not final.
    Mined,
    /// As deep as a lock has to be before it is claimed; on Ethereum in a decisive block.
    Final,
}

/// What the chains show of one lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lock {
    /// It cannot be told: a source fails, is behind, or says something else than another.
    Unclear,
    /// Nothing was ever locked, and nothing can be any more.
    Never,
    /// No lock is shown.
    Missing,
    /// Unspent.
    Open,
    /// Claimed with x, which only the side can that the lock is for. (Which of its transactions did it says
    /// nothing: an earlier version, or one of another device, does the same.)
    Claimed(Depth),
    /// Back with the side that made it.
    Back(Depth),
}

/// What a side's own checks say about the one step that it cannot take back: to lock, or for the taker to show x.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum May {
    /// All of them hold.
    Now,
    /// Not yet: they are made again.
    Later,
    /// It is too late, or not worth it.
    Never,
}

/// What is known when a step is decided.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Facts {
    pub(crate) role: Role,
    pub(crate) state: State,
    /// This side's lock.
    pub(crate) own: Lock,
    /// The other side's.
    pub(crate) other: Lock,
    /// The own lock can be taken back: its time has come on its chain.
    pub(crate) own_due: bool,
    /// So can the other side take back the other one. (Looked at only while the own lock is due.)
    pub(crate) other_due: bool,
    /// More than the taker may know x: a claim with it may have reached a server, or a spend shows it.
    pub(crate) x_public: bool,
    pub(crate) may: May,
}

/// How a swap ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    Done,
    Refunded,
    Lost,
    Abandoned,
}

/// What a swap waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Until {
    /// The sources answer, and agree.
    Sources,
    /// The own lock is shown.
    OwnLock,
    /// The other side's lock is shown.
    OtherLock,
    /// The checks can be made again ([`May::Later`]).
    Checks,
    /// The own lock is due; a maker that waits for x gets it before.
    OwnDue,
    /// The other side's lock is due (a watched swap: until then it may still be made, or claimed).
    OtherDue,
    /// The claim or the refund that is out is in a block.
    InBlock,
    /// The spend that decides is final.
    Final,
}

/// What to do now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// The swap is over.
    End(End),
    /// Lock.
    Lock,
    /// Lock nothing, and watch both locks: the record cannot say that nothing was locked.
    Watch,
    /// Claim the other lock, take back the own one, or both; or neither, and wait.
    Go {
        claim: bool,
        refund: bool,
        until: Until,
    },
}

impl Facts {
    /// Of a swap that nothing is locked for by its record. (A taker's says so before its lock is sent, so for a taker
    /// `own` is [`Lock::Never`].)
    pub(crate) const fn unlocked(role: Role, may: May, own: Lock, other: Lock) -> Self {
        Self {
            role,
            state: State::Accepted,
            own,
            other,
            own_due: false,
            other_due: false,
            x_public: false,
            may,
        }
    }
}

impl End {
    /// Why, in a side's own log.
    pub(crate) const fn why(self, role: Role) -> &'static str {
        match (self, role) {
            (Self::Done, Role::Taker) => "claim confirmed: the maker's lock is claimed with x",
            (Self::Done, Role::Maker) => "claim confirmed: the taker's lock is claimed with x",
            (Self::Refunded, _) => "refund confirmed: this side's lock was refunded",
            (Self::Lost, Role::Taker) => {
                "the maker claimed this wallet's lock with x, and its own lock came back to it before this \
                 wallet's claim was mined"
            }
            (Self::Lost, Role::Maker) => {
                "the taker claimed this maker's lock with x, and its own lock came back to it before this \
                 maker's claim was mined"
            }
            (Self::Abandoned, _) => "nothing of this side is locked, and nothing will be",
        }
    }
}

/// Why the own lock is taken back.
pub(crate) const fn due(role: Role) -> &'static str {
    match role {
        Role::Taker => "T1 passed, and the maker's lock is not this wallet's yet",
        Role::Maker => "T2 passed, and the taker's lock is not this maker's yet",
    }
}

/// Why a swap of which `f` is known goes on in another state with nothing to send; `why` its checks failed.
pub(crate) const fn waiting<'a>(f: &Facts, why: &'a str) -> &'a str {
    match (f.own, f.other) {
        (_, Lock::Claimed(_)) => "the claim of the other side's lock is in a block",
        (Lock::Back(_), _) => "the refund of this side's lock is in a block",
        (_, Lock::Back(_)) => {
            "the other side's lock came back to it before this side's claim was mined: this side's own is \
             refunded once it is due, unless the other side claims it with x first"
        }
        _ => why,
    }
}

/// What the user is told about a swap that goes on: `claims` if a claim goes out, `late` once the maker should have
/// locked.
pub(crate) const fn note(f: &Facts, claims: bool, late: bool) -> Option<&'static str> {
    let public = f.x_public || f.own.shows_x();
    Some(match (f.own, f.other) {
        (Lock::Missing, _) => "the own lock is not seen yet",
        (_, Lock::Missing) if public => {
            "x is public, and the other side's lock is not found: looking again"
        }
        (_, Lock::Back(Depth::Mined)) if public => {
            "x is public, and the refund of the other side's lock is not final yet: looking again"
        }
        (_, Lock::Unclear) if claims => {
            "x is public, and where the other side's lock stands is not settled yet: looking again"
        }
        (Lock::Back(Depth::Mined | Depth::Waiting), _) if !matches!(f.state, State::Refunding) => {
            "this side's lock is spent, by a refund that is not final yet"
        }
        (_, Lock::Missing) if late && matches!((f.role, f.state), (Role::Taker, State::Locked)) => {
            "the maker has not locked: the refund opens at T1"
        }
        _ => return None,
    })
}

impl Lock {
    /// It can be spent by whoever pays enough: nothing in a block has.
    const fn takeable(self) -> bool {
        matches!(
            self,
            Self::Open | Self::Claimed(Depth::Waiting) | Self::Back(Depth::Waiting)
        )
    }

    const fn shows_x(self) -> bool {
        matches!(self, Self::Claimed(_))
    }
}

impl Next {
    /// The state that this leaves a swap in of which `f` is known.
    pub(crate) const fn state(self, f: &Facts) -> State {
        match self {
            Self::End(End::Done) => State::Done,
            Self::End(End::Refunded) => State::Refunded,
            Self::End(End::Lost) => State::Lost,
            Self::End(End::Abandoned) => State::Abandoned,
            Self::Lock => State::Locked,
            Self::Watch => State::Watching,
            Self::Go { refund: true, .. } => State::Refunding,
            Self::Go { claim: true, .. } => State::Claiming,
            Self::Go { .. } => match (f.state, f.own, f.other) {
                (State::Accepted | State::Watching, ..) => f.state,
                (_, _, Lock::Claimed(_)) => State::Claiming,
                (_, Lock::Back(_), _) => State::Refunding,
                // Only the own lock is left.
                (State::Locked | State::Claiming, _, Lock::Back(Depth::Final)) => {
                    State::RefundPending
                }
                (State::Locked | State::Claiming, ..)
                    if matches!(f.may, May::Never) && !f.x_public =>
                {
                    State::RefundPending
                }
                _ => f.state,
            },
        }
    }
}

/// What to do with a swap of which `f` is known.
pub(crate) const fn next(f: &Facts) -> Next {
    match f.state {
        State::Accepted => return unlocked(f),
        State::Watching => return watched(f),
        _ => {}
    }
    // One of the two locks is this side's for good, or none is.
    match (f.own, f.other) {
        (_, Lock::Claimed(Depth::Final)) => return Next::End(End::Done),
        (Lock::Back(Depth::Final), _) => return Next::End(End::Refunded),
        (Lock::Claimed(Depth::Final), Lock::Back(Depth::Final)) => return Next::End(End::Lost),
        _ => {}
    }
    // One is in a block: what it brings is waited for.
    if matches!(f.other, Lock::Claimed(Depth::Mined)) || matches!(f.own, Lock::Back(Depth::Mined)) {
        return wait(Until::Final);
    }
    let public = f.x_public || f.own.shows_x() || f.other.shows_x();
    let claim = if public {
        f.other.takeable() || matches!(f.other, Lock::Unclear)
    } else {
        first_claim(f)
    };
    let settled = matches!(f.other, Lock::Never | Lock::Back(Depth::Final));
    if matches!(f.own, Lock::Never) && !claim && (settled || !public) {
        return Next::End(End::Abandoned);
    }
    let there = f.own.takeable() || matches!(f.own, Lock::Unclear);
    let refund = f.own_due && there && (!claim || f.other_due);
    if claim || refund {
        let until = Until::InBlock;
        return Next::Go {
            claim,
            refund,
            until,
        };
    }
    // Nothing to send: the own lock tells what is waited for, and if that is gone the other one.
    wait(match (f.own, f.other) {
        (Lock::Unclear, _) | (Lock::Claimed(Depth::Mined | Depth::Final), Lock::Unclear) => {
            Until::Sources
        }
        (Lock::Missing, _) => Until::OwnLock,
        (Lock::Never | Lock::Claimed(_), Lock::Missing | Lock::Never) => Until::OtherLock,
        (Lock::Claimed(Depth::Mined | Depth::Final), _) | (Lock::Never, Lock::Back(_)) => {
            Until::Final
        }
        (Lock::Open | Lock::Claimed(Depth::Waiting) | Lock::Back(_) | Lock::Never, _) => {
            let checks = matches!(
                (f.role, f.state, f.may, f.other),
                (
                    Role::Taker,
                    State::Locked | State::Claiming,
                    May::Later,
                    Lock::Open
                )
            );
            if checks && !public {
                Until::Checks
            } else {
                Until::OwnDue
            }
        }
    })
}

const fn wait(until: Until) -> Next {
    Next::Go {
        claim: false,
        refund: false,
        until,
    }
}

/// Whether the taker shows x now, which nobody else knows: only while it waits for the other lock, its own is not
/// seen spent or due, and all its checks hold. (It also waits if it was told of a claim that is gone again, and that
/// never showed x.)
const fn first_claim(f: &Facts) -> bool {
    matches!(
        (f.role, f.state, f.own, f.other, f.may),
        (
            Role::Taker,
            State::Locked | State::Claiming,
            Lock::Open | Lock::Missing | Lock::Unclear,
            Lock::Open,
            May::Now
        )
    ) && !f.own_due
}

/// Nothing is locked by the record. A taker's is the only one of its wallet's words; a maker's may be an older
/// copy, so it gives up only what the chains show nothing of.
const fn unlocked(f: &Facts) -> Next {
    match (f.may, f.role) {
        (May::Now, _) => Next::Lock,
        (May::Later, _) => wait(Until::Checks),
        (May::Never, Role::Taker) => Next::End(End::Abandoned),
        (May::Never, Role::Maker) => match (f.own, f.other) {
            (Lock::Never, Lock::Never) => Next::End(End::Abandoned),
            _ => Next::Watch,
        },
    }
}

/// A maker's swap that locks nothing. What is found at the own lock's address is claimed or taken back output by
/// output ([`crate::engine::watching`]); here is only whether that is over: nothing is left there, and the other
/// lock is claimed, or is back and could not be made any more.
const fn watched(f: &Facts) -> Next {
    if matches!((f.own, f.other), (Lock::Never, Lock::Never)) {
        return Next::End(End::Abandoned);
    }
    let until = match (f.own, f.other) {
        (Lock::Unclear, _) | (_, Lock::Unclear) => Until::Sources,
        (Lock::Open | Lock::Claimed(Depth::Waiting) | Lock::Back(Depth::Waiting), _) => {
            if f.own_due {
                Until::InBlock
            } else {
                Until::OwnDue
            }
        }
        (Lock::Claimed(Depth::Mined) | Lock::Back(Depth::Mined), _)
        | (_, Lock::Claimed(Depth::Mined) | Lock::Back(Depth::Mined)) => Until::Final,
        (_, Lock::Claimed(Depth::Final)) => return Next::End(End::Done),
        (_, Lock::Open | Lock::Claimed(Depth::Waiting) | Lock::Back(Depth::Waiting)) => {
            Until::InBlock
        }
        (own, Lock::Never | Lock::Missing | Lock::Back(Depth::Final)) => {
            if !f.other_due {
                Until::OtherDue
            } else if matches!(own, Lock::Back(Depth::Final)) {
                return Next::End(End::Refunded);
            } else if f.x_public || own.shows_x() {
                return Next::End(End::Lost);
            } else {
                return Next::End(End::Abandoned);
            }
        }
    };
    wait(until)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEPTHS: [Depth; 3] = [Depth::Waiting, Depth::Mined, Depth::Final];
    const OPEN_STATES: [State; 6] = [
        State::Accepted,
        State::Locked,
        State::Claiming,
        State::RefundPending,
        State::Refunding,
        State::Watching,
    ];

    fn locks() -> Vec<Lock> {
        let mut all = vec![Lock::Unclear, Lock::Never, Lock::Missing, Lock::Open];
        all.extend(DEPTHS.map(Lock::Claimed));
        all.extend(DEPTHS.map(Lock::Back));
        all
    }

    /// Every combination of what can be known.
    fn all() -> Vec<Facts> {
        let mut all = Vec::new();
        for role in [Role::Taker, Role::Maker] {
            for state in OPEN_STATES {
                for own in locks() {
                    for other in locks() {
                        for may in [May::Now, May::Later, May::Never] {
                            if state == State::Accepted {
                                if role == Role::Maker || own == Lock::Never {
                                    all.push(Facts::unlocked(role, may, own, other));
                                }
                                continue;
                            }
                            for bits in 0..8 {
                                all.push(Facts {
                                    role,
                                    state,
                                    own,
                                    other,
                                    own_due: bits & 1 != 0,
                                    other_due: bits & 2 != 0,
                                    x_public: bits & 4 != 0,
                                    may,
                                });
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(all.len(), (10 + 1) * 10 * 3 + 2 * 5 * 10 * 10 * 3 * 8);
        all
    }

    /// (These say it once more, and not through the code above.)
    fn in_no_block(l: Lock) -> bool {
        l == Lock::Open || l == Lock::Claimed(Depth::Waiting) || l == Lock::Back(Depth::Waiting)
    }

    fn last(l: Lock) -> bool {
        l == Lock::Never || l == Lock::Claimed(Depth::Final) || l == Lock::Back(Depth::Final)
    }

    fn public(f: &Facts) -> bool {
        f.x_public || matches!(f.own, Lock::Claimed(_)) || matches!(f.other, Lock::Claimed(_))
    }

    fn with_a_lock_out(f: &Facts) -> bool {
        !matches!(f.state, State::Accepted | State::Watching)
    }

    /// Nothing ends while a lock that this side can still take is open, or its own spend is not final.
    #[test]
    fn an_ending_needs_a_final_proof() {
        for f in all() {
            let Next::End(end) = next(&f) else { continue };
            let proven = match end {
                End::Done => f.other == Lock::Claimed(Depth::Final),
                End::Refunded => f.own == Lock::Back(Depth::Final),
                End::Lost => {
                    // (A watched swap: nothing is left at the own lock's address.)
                    let gone = f.state == State::Watching && f.own == Lock::Missing;
                    public(&f) && (gone || last(f.own)) && f.own != Lock::Back(Depth::Final)
                }
                // (Before it locked, x is nowhere.)
                End::Abandoned if f.state == State::Accepted => f.own == Lock::Never,
                End::Abandoned => {
                    // (Once x is public the other lock is this side's to claim, until that is settled.)
                    let over = !public(&f) || last(f.other);
                    f.own == Lock::Never && over || f.state == State::Watching
                }
            };
            assert!(proven, "{f:?}: {end:?}");
            if f.state == State::Watching {
                // Both are settled, or nothing was ever there and nothing can come any more.
                for l in [f.own, f.other] {
                    assert!(last(l) || l == Lock::Missing, "{f:?}: {end:?}");
                }
                let none = f.own == Lock::Never && f.other == Lock::Never;
                assert!(
                    f.other_due || none || f.other == Lock::Claimed(Depth::Final),
                    "{f:?}"
                );
            } else if end == End::Lost {
                assert_eq!(f.other, Lock::Back(Depth::Final), "{f:?}");
            } else if f.state == State::Accepted {
                assert_eq!((f.may, f.own), (May::Never, Lock::Never), "{f:?}");
                assert!(f.role == Role::Taker || f.other == Lock::Never, "{f:?}");
            }
        }
    }

    /// What is possible is done: nothing rests while a step of its own would bring it on.
    #[test]
    fn whatever_is_possible_is_done() {
        for f in all().into_iter().filter(with_a_lock_out) {
            let mine = f.other == Lock::Claimed(Depth::Final) || f.own == Lock::Back(Depth::Final);
            let lost = f.own == Lock::Claimed(Depth::Final) && f.other == Lock::Back(Depth::Final);
            let Next::Go { claim, refund, .. } = next(&f) else {
                let open = public(&f) && (in_no_block(f.other) || f.other == Lock::Unclear);
                assert!(mine || lost || f.own == Lock::Never && !open, "{f:?}");
                continue;
            };
            assert!(!mine && !lost, "{f:?}");
            let in_a_block =
                f.other == Lock::Claimed(Depth::Mined) || f.own == Lock::Back(Depth::Mined);
            if public(&f) && in_no_block(f.other) {
                assert_eq!(claim, !in_a_block, "{f:?}");
            }
            // The own lock comes back once it is due, unless the claim is enough: while the other side cannot
            // take the other lock back.
            let enough = claim && !f.other_due;
            let there = in_no_block(f.own) || f.own == Lock::Unclear;
            let takes = f.own_due && there && !in_a_block && !enough;
            assert_eq!(refund, takes, "{f:?}");
            assert!(
                !claim || in_no_block(f.other) || f.other == Lock::Unclear,
                "{f:?}"
            );
        }
    }

    /// x leaves the taker for the first time only when all its checks hold, its own lock is not touched, and the
    /// maker's is open. A maker without x claims nothing.
    #[test]
    fn x_leaves_only_once_the_checks_hold() {
        let mut first = 0;
        for f in all().into_iter().filter(|f| !public(f)) {
            if !matches!(next(&f), Next::Go { claim: true, .. }) {
                continue;
            }
            first += 1;
            assert_eq!(f.role, Role::Taker, "{f:?}");
            assert!(matches!(f.state, State::Locked | State::Claiming), "{f:?}");
            assert_eq!((f.other, f.may), (Lock::Open, May::Now), "{f:?}");
            assert!(!last(f.own) && !matches!(f.own, Lock::Back(_)), "{f:?}");
            assert!(!f.own_due, "{f:?}");
        }
        assert_eq!(first, 12, "each with the maker's lock due or not");
    }

    /// With unchanged chains a swap comes to an end, or to a wait for something that has not happened yet; and
    /// it does the same in every step from then on.
    #[test]
    fn unchanged_chains_lead_to_an_end_or_a_named_wait() {
        for start in all() {
            let mut f = start;
            let mut seen = Vec::new();
            let last = loop {
                let n = next(&f);
                let state = n.state(&f);
                if state.is_final() || matches!(n, Next::Lock) {
                    break None;
                }
                if state == f.state {
                    break Some(n);
                }
                seen.push(f.state);
                assert!(
                    !seen.contains(&state),
                    "{start:?}: round in circles by {seen:?}"
                );
                f.x_public |= matches!(n, Next::Go { claim: true, .. });
                f.state = state;
            };
            let Some(Next::Go {
                claim,
                refund,
                until,
            }) = last
            else {
                assert!(last.is_none(), "{start:?}: {last:?}");
                continue;
            };
            let ahead = match until {
                Until::Sources => f.own == Lock::Unclear || f.other == Lock::Unclear,
                Until::OwnLock => f.own == Lock::Missing,
                Until::OtherLock => matches!(f.other, Lock::Missing | Lock::Never),
                Until::Checks => {
                    let waits = [State::Accepted, State::Locked, State::Claiming];
                    f.may == May::Later && waits.contains(&f.state)
                }
                Until::OwnDue => !f.own_due,
                Until::OtherDue => !f.other_due,
                Until::InBlock => claim || refund || f.state == State::Watching,
                Until::Final => [f.own, f.other]
                    .iter()
                    .any(|l| matches!(l, Lock::Claimed(Depth::Mined) | Lock::Back(Depth::Mined))),
            };
            assert!(ahead, "{start:?}: waits for {until:?}, in {f:?}");
        }
    }
}
