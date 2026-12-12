//! Measures RandomX-LTR on this machine (docs/BENCHMARKS.md): cache build, light-mode hashing (JIT and interpreter),
//! dataset build and fast-mode hashing.
//!
//! `cargo run --release -p ltr-randomx --example rx_bench [-- --threads N] [--no-dataset] [--large-pages]`
//!
//! The dataset needs about 2.1 GB of free memory; `--no-dataset` skips it.
#![allow(
    clippy::print_stdout,
    clippy::expect_used,
    clippy::float_arithmetic,
    clippy::cast_precision_loss
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ltr_randomx::{Cache, Dataset, FastVm, LightVm, Options};

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn header(n: u64) -> [u8; 120] {
    let mut h = [7u8; 120];
    h[112..].copy_from_slice(&n.to_le_bytes());
    h
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let threads = args
        .iter()
        .position(|a| a == "--threads")
        .and_then(|i| args.get(i + 1))
        .and_then(|t| t.parse().ok())
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, usize::from));
    let large = args.iter().any(|a| a == "--large-pages");
    let no_dataset = args.iter().any(|a| a == "--no-dataset");
    let opts = Options {
        large_pages: large,
        ..Options::default()
    };
    println!("mode: {}", ltr_randomx::mode_summary());

    let mut builds = Vec::new();
    let mut cache = None;
    for i in 0..3u8 {
        let t = Instant::now();
        let c = Cache::new(&[i; 32], &opts).expect("cache");
        builds.push(t.elapsed());
        cache = Some(c);
    }
    let cache = Arc::new(cache.expect("cache"));
    let avg = builds.iter().map(|d| ms(*d)).sum::<f64>() / 3.0;
    println!("cache build (256 MiB, Argon2d): {avg:.0} ms average of 3");

    let mut vm = LightVm::new(Arc::clone(&cache), &opts).expect("vm");
    vm.hash(&header(0)).expect("hash");
    let n = 200u64;
    let t = Instant::now();
    for i in 0..n {
        vm.hash(&header(i)).expect("hash");
    }
    let per = ms(t.elapsed()) / n as f64;
    println!(
        "light hash, {}: {per:.2} ms ({:.0} H/s, one thread)",
        if vm.jit() { "JIT" } else { "interpreter" },
        1000.0 / per
    );

    let reference = Arc::new(Cache::new(&[2u8; 32], &Options::reference()).expect("cache"));
    let mut rvm = LightVm::new(reference, &Options::reference()).expect("vm");
    let n = 20u64;
    let t = Instant::now();
    for i in 0..n {
        rvm.hash(&header(i)).expect("hash");
    }
    let per = ms(t.elapsed()) / n as f64;
    println!("light hash, interpreter + software AES (the reference path): {per:.2} ms");

    if no_dataset {
        return;
    }
    let t = Instant::now();
    let dataset = Arc::new(Dataset::build(&cache, threads, &opts).expect("dataset"));
    println!(
        "dataset build (2,080 MiB) on {threads} threads: {:.1} s (large pages: {})",
        t.elapsed().as_secs_f64(),
        dataset.large_pages()
    );
    let mut fvm = FastVm::new(Arc::clone(&dataset), &opts).expect("vm");
    let n = 2_000u64;
    fvm.hash_first(&header(0)).expect("first");
    let t = Instant::now();
    for i in 1..=n {
        fvm.hash_next(&header(i)).expect("next");
    }
    fvm.hash_last().expect("last");
    let per = ms(t.elapsed()) / n as f64;
    println!(
        "fast hash, one thread: {per:.3} ms ({:.0} H/s)",
        1000.0 / per
    );

    let stop = Arc::new(AtomicBool::new(false));
    let total = Arc::new(AtomicU64::new(0));
    let handles: Vec<_> = (0..threads)
        .map(|w| {
            let (stop, total, dataset) =
                (Arc::clone(&stop), Arc::clone(&total), Arc::clone(&dataset));
            std::thread::spawn(move || {
                let mut vm = FastVm::new(dataset, &opts).expect("vm");
                let base = (w as u64) << 40;
                vm.hash_first(&header(base)).expect("first");
                let mut i = 1;
                while !stop.load(Ordering::Relaxed) {
                    vm.hash_next(&header(base + i)).expect("next");
                    i += 1;
                    if i % 64 == 0 {
                        total.fetch_add(64, Ordering::Relaxed);
                    }
                }
            })
        })
        .collect();
    let t = Instant::now();
    std::thread::sleep(Duration::from_secs(10));
    stop.store(true, Ordering::Relaxed);
    for h in handles {
        let _ = h.join();
    }
    let rate = total.load(Ordering::Relaxed) as f64 / t.elapsed().as_secs_f64();
    println!("fast hash, {threads} threads: {rate:.0} H/s");
}
