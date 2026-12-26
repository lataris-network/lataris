//! Helpers of the end-to-end tests.
#![allow(dead_code)]

pub mod anvil;
pub mod bitcoind;
pub mod esplora_shim;
pub mod rpc_proxy;

use ltr_swap::rounds::{MAX_GAP, RoundBook};

/// The maker's service went on running until `time`, by its own clock, and noted that in `book` as the kit
/// does: a test's clock jumps.
pub fn runs_until(book: &dyn RoundBook, time: u64) {
    let mut at = book.rounds().unwrap().map_or(time, |r| r.last);
    while at.saturating_add(MAX_GAP) < time {
        at += MAX_GAP;
        book.beat(at).unwrap();
    }
    book.beat(time).unwrap();
}
