# Side channels: a timing assessment

**Partial.** This is a statistical timing test of the secret-key operations, run on one machine. It is not an
assessment of power or electromagnetic leakage, which needs a lab, an oscilloscope and specialist analysis, and
it does not prove that the code runs in constant time. An independent audit (`docs/AUDIT.md`) should
repeat and extend it.

## What is tested
`benches/examples/dudect.rs` follows dudect (Reparaz, Balasch and Verbauwhede, "Dude, is my code constant
time?", 2017):
- Each test times one operation on inputs of two classes. Every measurement picks the class at random, so
  drift in the machine's speed affects both classes alike.
- The inputs are prepared outside the timed region.
- Welch's t-test compares the two distributions of times, both in full and below the 50th, 75th, 90th, 95th
  and 99th percentiles, because a leak can hide in the tail. The first 1,000 samples per class set those
  percentiles and are not counted.
- The table reports the largest |t|. As in dudect, |t| above 4.5 is evidence that the time depends on the
  class.

| Operation | Class 0 | Class 1 | Why |
|---|---|---|---|
| ML-KEM-768 decapsulation (the initiator's secret operation in the v2 handshake, [P2P-12]) | valid ciphertexts | random ciphertexts, which take the implicit-rejection path | the Fujisaki–Okamoto re-encryption check must not show whether a ciphertext was valid |
| ML-KEM-768 decapsulation | one fixed ciphertext | random valid ciphertexts | time that depends on the data being decrypted, as in KyberSlash |
| ML-DSA-65 hedged signing (the wallet's operation, [SIG-2]), random 32-byte messages | one fixed key | 64 other keys, chosen at random | time that depends on the secret key |

ML-DSA signing repeats its main loop a random number of times (rejection sampling), so a signature's time
varies widely. That count depends on the message and the per-signature randomness, which FIPS 204 treats as
safe to reveal. The test therefore draws fresh messages in both classes: only a dependence on the key itself
can make the two classes differ.

## Results
Kali Linux (kernel 7.1.5), x86-64, release build, rustc 1.100.1, `ml-kem` 0.3 and `ml-dsa` 0.1.x as locked
in `Cargo.lock`. Each run was single-threaded under `scripts/heavy.sh`, on an otherwise ordinary desktop.

Run of 2026-12-06, scale 1 (`cargo run --release -p ltr-benches --example dudect`):

| Test | Samples | Mean, class 0 | Mean, class 1 | max \|t\| | at | Verdict |
|---|---|---|---|---|---|---|
| ML-KEM-768 decapsulation: valid ciphertexts (0) vs implicit rejection (1) | 200,000 | 101.6 µs | 101.6 µs | 1.70 | ≤ p99 | no evidence of a leak |
| ML-KEM-768 decapsulation: one fixed ciphertext (0) vs random valid ones (1) | 200,000 | 101.5 µs | 101.5 µs | 3.13 | ≤ p75 | no evidence of a leak |
| ML-DSA-65 hedged signing, random messages: one fixed key (0) vs random keys (1) | 20,000 | 1,128.8 µs | 1,114.1 µs | 1.24 | ≤ p75 | no evidence of a leak |

Run of 2026-12-06, scale 5 (`… --example dudect 5`), five times the samples:

| Test | Samples | Mean, class 0 | Mean, class 1 | max \|t\| | at | Verdict |
|---|---|---|---|---|---|---|
| ML-KEM-768 decapsulation: valid ciphertexts (0) vs implicit rejection (1) | 1,000,000 | 102.2 µs | 102.2 µs | 0.89 | ≤ p95 | no evidence of a leak |
| ML-KEM-768 decapsulation: one fixed ciphertext (0) vs random valid ones (1) | 1,000,000 | 102.5 µs | 102.5 µs | 1.83 | all | no evidence of a leak |
| ML-DSA-65 hedged signing, random messages: one fixed key (0) vs random keys (1) | 100,000 | 1,127.4 µs | 1,120.5 µs | 1.84 | ≤ p95 | no evidence of a leak |

A real leak makes |t| grow with the square root of the number of samples. Here |t| did not grow: the largest
value at scale 1 (3.13, fixed ciphertext) fell to 1.83 with five times the samples. So it was noise.

## What this does and does not show
- At about 1 µs resolution (`std::time::Instant`) and these sample counts, neither ML-KEM decapsulation nor
  ML-DSA signing showed a timing difference between the classes.
- The test does not cover:
  - leaks smaller than the noise of a desktop;
  - other CPUs or compilers;
  - cache attacks by a process on the same machine;
  - power or electromagnetic analysis;
  - the 32-byte seeds and the wallet's Argon2id key derivation.
- Hedged signing ([SIG-2]) means a fault or a bad random number generator does not reuse a signing nonce.
  This is a separate protection, not a timing one.

## Open
Power and electromagnetic analysis of ML-DSA signing and ML-KEM decapsulation has not been done. It needs a
lab, measurement equipment and specialist analysis, and belongs with the independent audit (`docs/AUDIT.md`).
It matters most for devices that sign offline (`docs/SIGNER.md`), where an attacker may hold the hardware.
