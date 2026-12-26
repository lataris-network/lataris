//! `ltr-miner`: a standalone miner for Lataris. Solo, it works through a node's
//! `getblocktemplate` (with long-poll) and `submitblock`; with `--pool`, through a pool that
//! speaks the Lataris pool protocol v2 (docs/POOL.md); with `--p2pool`, on the test network and regtest, in the pool
//! without an operator (docs/P2POOL.md). It hashes RandomX-LTR ([POW-4]) on CPU
//! threads: in fast mode with the 2,080 MiB dataset where the memory allows, in light mode with the
//! 256 MiB cache otherwise. There is no GPU miner: RandomX is made of 64-bit integer and
//! floating-point work that general-purpose CPUs do best (ADR 0022).
#![forbid(unsafe_code)]

pub mod hasher;
#[cfg(feature = "cli")]
pub mod miner;
#[cfg(feature = "cli")]
pub mod output;
#[cfg(feature = "cli")]
pub mod p2pool;
#[cfg(feature = "cli")]
pub mod pool;
pub mod search;
pub mod work;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use hasher::{HEADER_LEN, Mode, Prepared};
use ltr_primitives::BlockHash;

/// What [`bench()`] measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bench {
    /// Hashes per second over all threads.
    pub rate: u64,
    /// Whether it ran in fast mode.
    pub fast: bool,
    /// Milliseconds it took to prepare the key (the dataset or cache).
    pub prepare_ms: u64,
}

/// Prepare a dummy key in `mode` and hash for `seconds` on `threads` threads. No node needed: for sizing a machine.
pub fn bench(threads: usize, seconds: u64, mode: Mode, large_pages: bool) -> Result<Bench, String> {
    let threads = threads.max(1);
    let started = Instant::now();
    let seed = BlockHash(ltr_crypto::sha256(b"ltr-miner bench"));
    let prepared = Arc::new(Prepared::build(seed, mode, threads, large_pages)?);
    let prepare_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let stop = Arc::new(AtomicBool::new(false));
    let total = Arc::new(AtomicU64::new(0));
    let handles: Vec<_> = (0..threads)
        .map(|i| {
            let (stop, total, prepared) =
                (Arc::clone(&stop), Arc::clone(&total), Arc::clone(&prepared));
            std::thread::spawn(move || {
                let Ok(mut s) = search::RxSearch::new(prepared, large_pages) else {
                    return;
                };
                let mut header = [0u8; HEADER_LEN];
                header[0] = u8::try_from(i % 256).unwrap_or(0);
                let mut nonce = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    let batch = s.batch();
                    let Ok(out) = s.search(&header, nonce, batch, &[0; 32], 1) else {
                        return;
                    };
                    nonce += out.tried;
                    total.fetch_add(out.tried, Ordering::Relaxed);
                }
            })
        })
        .collect();
    let start = Instant::now();
    std::thread::sleep(Duration::from_secs(seconds.max(1)));
    stop.store(true, Ordering::Relaxed);
    for h in handles {
        let _ = h.join();
    }
    let ms = u64::try_from(start.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .max(1);
    Ok(Bench {
        rate: total.load(Ordering::Relaxed).saturating_mul(1000) / ms,
        fast: prepared.is_fast(),
        prepare_ms,
    })
}
