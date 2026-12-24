//! Failing storage calls, for unit tests: makes the n-th write, or the n-th opening of a file, of
//! this thread fail once, as a full disk or a process out of file handles would. The calls after
//! it work again.

use std::cell::Cell;
use std::io;

use ltr_storage::StorageError;

use super::Result;
use crate::error::ChainError;

/// What a storage call does that can fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    /// Opens a block or undo file.
    Open,
    /// Writes to a file or commits a database transaction.
    Write,
}

/// How a call fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// The file cannot be opened: the process is out of file handles (`EMFILE`).
    NoHandle,
    /// Nothing is written: the disk is full (`ENOSPC`).
    DiskFull,
    /// The transaction is committed, and the error comes after that (a commit's last sync).
    AfterCommit,
}

pub(crate) const MODES: [Mode; 3] = [Mode::NoHandle, Mode::DiskFull, Mode::AfterCommit];

thread_local! {
    static PLAN: Cell<Option<(Mode, u32)>> = const { Cell::new(None) };
}

/// Make the `n`-th call (from 1) that `mode` applies to fail.
pub(crate) fn arm(mode: Mode, n: u32) {
    PLAN.with(|p| p.set(Some((mode, n))));
}

/// Stop failing calls; whether the armed failure is still to come (nothing failed).
pub(crate) fn disarm() -> bool {
    PLAN.with(Cell::take).is_some()
}

fn hit(errno: i32, wanted: impl Fn(Mode) -> bool) -> Result<()> {
    let Some((mode, n)) = PLAN.with(Cell::get) else {
        return Ok(());
    };
    if !wanted(mode) {
        return Ok(());
    }
    if n > 1 {
        PLAN.with(|p| p.set(Some((mode, n - 1))));
        return Ok(());
    }
    PLAN.with(|p| p.set(None));
    Err(ChainError::Storage(StorageError::Io(
        io::Error::from_raw_os_error(errno),
    )))
}

/// Called before a storage call.
pub(crate) fn before(op: Op) -> Result<()> {
    match op {
        Op::Open => hit(24, |m| m == Mode::NoHandle),
        Op::Write => hit(28, |m| m == Mode::DiskFull),
    }
}

/// Called after a database transaction committed.
pub(crate) fn after() -> Result<()> {
    hit(5, |m| m == Mode::AfterCommit)
}
