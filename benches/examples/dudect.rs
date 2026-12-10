//! A dudect-style timing test of the secret-key operations (ticket T-5; results in
//! `docs/SIDE_CHANNELS.md`).
//!
//! ```text
//! scripts/heavy.sh cargo run --release -p ltr-benches --example dudect [-- <scale>]
//! ```
//!
//! Each test times one operation on inputs of two classes, interleaved in random order, and
//! compares the two timing distributions with Welch's t-test (Reparaz, Balasch and Verbauwhede,
//! "Dude, is my code constant time?", 2017). As in dudect, the test also runs on the times below
//! several percentiles, because a leak often hides in the tail. |t| above 4.5 is evidence that the
//! time depends on the class; below it, this many samples found none. That is not a proof of
//! constant time, and it says nothing of power or electromagnetic leaks.

#![allow(
    clippy::print_stdout,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::float_arithmetic // statistics
)]

use std::hint::black_box;
use std::time::Instant;

use ltr_crypto::mldsa::SecretKey;
use ltr_crypto::mlkem::{CIPHERTEXT_LEN, DecapsulationKey, encapsulate};

/// Welford's running mean and variance.
#[derive(Clone, Copy, Default)]
struct Moments {
    n: f64,
    mean: f64,
    m2: f64,
}

impl Moments {
    fn push(&mut self, x: f64) {
        self.n += 1.0;
        let d = x - self.mean;
        self.mean += d / self.n;
        self.m2 += d * (x - self.mean);
    }

    fn var(&self) -> f64 {
        self.m2 / (self.n - 1.0)
    }
}

fn welch_t(a: &Moments, b: &Moments) -> f64 {
    (a.mean - b.mean) / (a.var() / a.n + b.var() / b.n).sqrt()
}

/// xorshift64*: picks classes and inputs. Not for secrets.
struct Rng(u64);

impl Rng {
    fn new() -> Self {
        let mut seed = [0u8; 8];
        getrandom::fill(&mut seed).expect("OS randomness");
        Self(u64::from_le_bytes(seed) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).expect("fits")
    }

    fn bytes<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0u8; N];
        for chunk in out.chunks_mut(8) {
            let v = self.next().to_le_bytes();
            chunk.copy_from_slice(v.get(..chunk.len()).expect("≤ 8"));
        }
        out
    }
}

/// The percentiles the times are cropped at, as in dudect (none: every sample).
const CROPS: [Option<f64>; 6] = [
    None,
    Some(0.5),
    Some(0.75),
    Some(0.9),
    Some(0.95),
    Some(0.99),
];
/// Samples per class used to set the crop thresholds; they are not counted.
const WARMUP: usize = 1_000;

struct Outcome {
    name: &'static str,
    samples: usize,
    mean_ns: [f64; 2],
    max_t: f64,
    at_crop: Option<f64>,
}

/// Run `samples` measurements; `measure(class, rng)` prepares an input of class 0 or 1 outside
/// the timed region and returns the nanoseconds of the operation alone.
fn run(
    name: &'static str,
    samples: usize,
    rng: &mut Rng,
    mut measure: impl FnMut(usize, &mut Rng) -> u64,
) -> Outcome {
    let mut warm: Vec<f64> = Vec::with_capacity(2 * WARMUP);
    for _ in 0..2 * WARMUP {
        let class = rng.below(2);
        warm.push(measure(class, rng) as f64);
    }
    warm.sort_by(f64::total_cmp);
    let thresholds: Vec<f64> = CROPS
        .iter()
        .map(|c| match c {
            None => f64::INFINITY,
            Some(p) => {
                let i = ((warm.len() as f64) * p) as usize;
                *warm.get(i.min(warm.len() - 1)).expect("non-empty")
            }
        })
        .collect();
    let mut stats = vec![[Moments::default(); 2]; CROPS.len()];
    for _ in 0..samples {
        let class = rng.below(2);
        let t = measure(class, rng) as f64;
        for (s, limit) in stats.iter_mut().zip(&thresholds) {
            if t <= *limit {
                s.get_mut(class).expect("0 or 1").push(t);
            }
        }
    }
    let mut max_t = 0.0f64;
    let mut at_crop = None;
    for (s, crop) in stats.iter().zip(CROPS) {
        let t = welch_t(&s[0], &s[1]).abs();
        if t > max_t {
            max_t = t;
            at_crop = crop;
        }
    }
    Outcome {
        name,
        samples,
        mean_ns: [stats[0][0].mean, stats[0][1].mean],
        max_t,
        at_crop,
    }
}

fn timed<T>(f: impl FnOnce() -> T) -> u64 {
    let start = Instant::now();
    black_box(f());
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

fn main() {
    let scale: usize = std::env::args()
        .nth(1)
        .map_or(1, |s| s.parse().expect("scale: a whole number"));
    let mut rng = Rng::new();
    let mut results = Vec::new();

    // ML-KEM-768 decapsulation, the initiator's secret operation in the v2 handshake ([P2P-12]).
    let dk = DecapsulationKey::from_seed(&rng.bytes::<64>());
    let ek = *dk.encapsulation_key();
    let pool = 256;
    let valid: Vec<[u8; CIPHERTEXT_LEN]> = (0..pool)
        .map(|_| encapsulate(&ek, &rng.bytes::<32>()).expect("encapsulate").0)
        .collect();
    let invalid: Vec<[u8; CIPHERTEXT_LEN]> = (0..pool).map(|_| rng.bytes()).collect();
    results.push(run(
        "ML-KEM-768 decapsulation: valid ciphertexts (0) vs implicit rejection (1)",
        200_000 * scale,
        &mut rng,
        |class, rng| {
            let ct = if class == 0 { &valid } else { &invalid }[rng.below(pool)];
            timed(|| dk.decapsulate(&ct))
        },
    ));
    let fixed = valid[0];
    results.push(run(
        "ML-KEM-768 decapsulation: one fixed ciphertext (0) vs random valid ones (1)",
        200_000 * scale,
        &mut rng,
        |class, rng| {
            let ct = if class == 0 {
                fixed
            } else {
                valid[rng.below(pool)]
            };
            timed(|| dk.decapsulate(&ct))
        },
    ));

    // ML-DSA-65 signing, hedged as the wallet signs (SPEC [SIG-2]), of random 32-byte messages.
    let keys: Vec<SecretKey> = (0..64)
        .map(|_| SecretKey::from_seed(&rng.bytes()))
        .collect();
    let fixed_key = SecretKey::from_seed(&rng.bytes());
    results.push(run(
        "ML-DSA-65 hedged signing, random messages: one fixed key (0) vs random keys (1)",
        20_000 * scale,
        &mut rng,
        |class, rng| {
            let key = if class == 0 {
                &fixed_key
            } else {
                &keys[rng.below(keys.len())]
            };
            let msg = rng.bytes::<32>();
            timed(|| key.sign(&msg, ltr_crypto::TX_SIGNING_CONTEXT))
        },
    ));

    println!("| Test | Samples | Mean, class 0 | Mean, class 1 | max \\|t\\| | at | Verdict |");
    println!("|---|---|---|---|---|---|---|");
    for r in &results {
        let at = r
            .at_crop
            .map_or("all".to_owned(), |p| format!("≤ p{:.0}", p * 100.0));
        let verdict = if r.max_t > 4.5 {
            "**leak suspected**"
        } else {
            "no evidence of a leak"
        };
        println!(
            "| {} | {} | {:.1} µs | {:.1} µs | {:.2} | {at} | {verdict} |",
            r.name,
            r.samples,
            r.mean_ns[0] / 1e3,
            r.mean_ns[1] / 1e3,
            r.max_t
        );
    }
}
