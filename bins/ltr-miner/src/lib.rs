//! `ltr-miner`: a standalone miner for Lataris. Solo, it works through a node's
//! `getblocktemplate` (with long-poll) and `submitblock`; with `--pool`, through a pool that
//! speaks the Lataris pool protocol v1 (docs/POOL.md). It hashes on CPU threads and, with the
//! `gpu` feature, on GPUs through wgpu (Vulkan).
#![forbid(unsafe_code)]

#[cfg(feature = "gpu")]
pub mod gpu;
pub mod hasher;
pub mod miner;
pub mod pool;
pub mod search;
pub mod work;

/// Hash `seconds` worth of a dummy header on `threads` threads; returns hashes per second.
/// No node needed: for sizing a machine.
pub fn bench(threads: usize, seconds: u64) -> u64 {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant};
    let stop = Arc::new(AtomicBool::new(false));
    let total = Arc::new(AtomicU64::new(0));
    let start = Instant::now();
    let handles: Vec<_> = (0..threads.max(1))
        .map(|i| {
            let stop = Arc::clone(&stop);
            let total = Arc::clone(&total);
            std::thread::spawn(move || {
                let mut header = [0u8; hasher::HEADER_LEN];
                header[0] = u8::try_from(i % 256).unwrap_or(0);
                let mut h = hasher::HeaderHasher::new(&header);
                let mut nonce = 0u64;
                let mut sink = 0u8;
                while !stop.load(Ordering::Relaxed) {
                    for _ in 0..miner::CHUNK {
                        sink ^= h.hash(nonce)[0];
                        nonce += 1;
                    }
                    total.fetch_add(miner::CHUNK, Ordering::Relaxed);
                }
                std::hint::black_box(sink);
            })
        })
        .collect();
    std::thread::sleep(Duration::from_secs(seconds.max(1)));
    stop.store(true, Ordering::Relaxed);
    for h in handles {
        let _ = h.join();
    }
    let ms = u64::try_from(start.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .max(1);
    total.load(Ordering::Relaxed).saturating_mul(1000) / ms
}
