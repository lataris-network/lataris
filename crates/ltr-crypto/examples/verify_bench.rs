//! Verification time of SLH-DSA-SHA2-128s and ML-DSA-65 per signature and per weight unit
//! (ADR 0016, [POL-2]). One thread, a 32-byte message with the transaction context.
//!
//! ```text
//! cargo run --release -p ltr-crypto --example verify_bench [runs]
//! ```
//!
//! SHA-256 (all of SLH-DSA-SHA2-128s) uses the CPU's SHA extensions when it has them. To measure
//! the software SHA-256 that a CPU without them runs, build with
//! `RUSTFLAGS='--cfg sha2_backend="soft"'` (in its own target directory). ML-DSA-65 hashes with
//! SHAKE (Keccak), which has no such extension on x86-64.
#![allow(clippy::print_stdout)] // a benchmark that prints its figures

use std::error::Error;
use std::hint::black_box;
use std::time::Instant;

use ltr_crypto::{SecretKey, SlhSecretKey, TX_SIGNING_CONTEXT, slh_verify, verify};

/// Input weights from ADR 0016: 160 WU of base data plus the witness.
const P2PQH_INPUT_WU: u128 = 5_428;
const P2SLH_INPUT_WU: u128 = 8_053;
const P2HYB_INPUT_WU: u128 = 13_320;
/// Maximum block weight on main (SPEC §6.1).
const MAIN_BLOCK_WU: u128 = 800_000;

fn time_ns(runs: u32, mut f: impl FnMut() -> bool) -> Result<u128, Box<dyn Error>> {
    let start = Instant::now();
    for _ in 0..runs {
        if !black_box(f()) {
            return Err("a valid signature did not verify".into());
        }
    }
    Ok(start.elapsed().as_nanos() / u128::from(runs.max(1)))
}

fn report(name: &str, per_sig_ns: u128, input_wu: u128) {
    let per_kwu_ns = per_sig_ns * 1_000 / input_wu;
    let inputs = MAIN_BLOCK_WU / input_wu;
    let block_us = inputs * per_sig_ns / 1_000;
    println!(
        "{name:<8} {:>7} µs/verify  {input_wu:>6} WU/input  {:>5} µs per 1,000 WU  \
         800,000-WU block of {inputs} inputs: {:>6} µs",
        per_sig_ns / 1_000,
        per_kwu_ns / 1_000,
        block_us,
    );
}

fn main() -> Result<(), Box<dyn Error>> {
    let runs: u32 = match std::env::args().nth(1) {
        Some(arg) => arg.parse()?,
        None => 400,
    };
    let message = [7u8; 32];

    let ml = SecretKey::from_seed(&[1; 32]);
    let ml_pk = ml.public_key();
    let ml_sig = ml.sign_deterministic(&message, TX_SIGNING_CONTEXT)?;

    let slh = SlhSecretKey::from_seeds(&[1; 16], &[2; 16], &[3; 16]);
    let slh_pk = slh.public_key();
    let slh_sig = slh.sign_deterministic(&message, TX_SIGNING_CONTEXT)?;

    let ml_verify = || verify(&ml_pk, &message, TX_SIGNING_CONTEXT, &ml_sig);
    let slh_verify_once = || slh_verify(&slh_pk, &message, TX_SIGNING_CONTEXT, &slh_sig);

    // Warm up caches and the CPU clock.
    time_ns(runs / 10 + 1, ml_verify)?;
    time_ns(runs / 10 + 1, slh_verify_once)?;

    let ml_ns = time_ns(runs, ml_verify)?;
    let slh_ns = time_ns(runs, slh_verify_once)?;
    let hyb_ns = time_ns(runs, || ml_verify() && slh_verify_once())?;

    println!("runs per measurement: {runs}");
    report("P2PQH", ml_ns, P2PQH_INPUT_WU);
    report("P2SLH", slh_ns, P2SLH_INPUT_WU);
    report("hybrid", hyb_ns, P2HYB_INPUT_WU);
    Ok(())
}
