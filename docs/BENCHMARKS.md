# Benchmarks

Criterion benchmarks in `benches/` (crate `ltr-benches`):
```sh
scripts/heavy.sh cargo bench -p ltr-benches               # all; or --bench crypto / connect / transport / worst_case / policy_tree
```

Measured 2026-12-05 on the reference machine: AMD Ryzen 5 5600H (6 cores, 12 threads), release
build, stable Rust 1.100.1, nothing else heavy running. Times are criterion's median, with its 95%
interval in brackets.

## RandomX-LTR proof of work (`rx_bench`, 2026-12-11)

```sh
scripts/heavy.sh cargo run --release -p ltr-randomx --example rx_bench -- --threads 12
```

Same machine (AMD Ryzen 5 5600H, 12 threads, 16 MB L3), release build, mode `jit+aes+avx2` (the JIT with W^X,
hardware AES, the AVX2 Argon2d), normal pages. Another project's miner used about two cores during the run, so the
multi-thread figure is low. One run each.

| What | Time | Note |
|---|---|---|
| Cache build (256 MiB, Argon2d, one thread) | 324 ms | average of 3; once per key, at most 2 keys at once in a node |
| Light-mode hash, JIT | **14.71 ms** (68 H/s per thread) | what a node pays to check one header ([POW-3]) |
| Light-mode hash, interpreter and software AES | 163.39 ms | the reference path: asked only when the JIT says a header misses its target |
| Dataset build (2,080 MiB) on 12 threads | 3.9 s | once per key in fast mode (a miner) |
| Fast-mode hash, one thread | 1.639 ms (610 H/s) | pipelined |
| Fast-mode hashes, 12 threads | 1,612 H/s | memory-bound: RandomX wants 2 MiB of L3 per thread, so 8 threads fill this CPU's 16 MB |

What this gives a node: initial sync of a year of main (525,600 headers) is about 7,700 s of light-mode hashing,
**about 2.1 core-hours**, some 11 minutes on 12 threads; a new block costs one hash, 15 ms, at each hop. Memory: one
256 MiB cache steady, two (512 MiB) across an epoch change or a reorganisation across one, plus 2 MiB per thread
that is hashing. A Windows build runs the same JIT code (only the Win64 prologue and epilogue differ), so the
same machine should give the same light-mode figure; the Windows CI job prints `rx_bench` on its runner.

## Signatures and hashing (`--bench crypto`, one thread)
| Operation | Time | Rate |
|---|---|---|
| ML-DSA-65 verify | 227.7 µs [224.9, 231.1] | **4,390 / s per core** |
| ML-DSA-65 sign (hedged) | 1.30 ms [1.25, 1.34] | 772 / s |
| ML-DSA-65 key generation from a seed | 440 µs | 2,270 / s |
| block header hash (SHA-256d) | 210 ns | |
| sighash, a 1-input transaction | 594 ns | |
| sighash, all inputs of a 10-input transaction | 2.92 µs (292 ns per input) | |
| txid + wtxid, a 1-input transaction | 3.17 µs | |

Signing time varies because ML-DSA signing retries until a candidate passes its bounds (rejection
sampling). Verification has no retries.

## Connecting a block (`--bench connect`)
A regtest chain where 101 blocks have matured a coinbase of `n` outputs, then a block with `n` signed
one-input payments. The bench measures `Chainstate::process_block`: context-free and contextual
checks, ML-DSA verification of every input in parallel (rayon, 12 threads), UTXO updates, undo data and
the redb commit. Each sample starts from a fresh copy of the chain directory; copying it is not timed.
"Seen in the mempool" first puts every payment through the mempool's verification (not timed), so
the block finds them in the signature cache ([POL-10]). That is the usual case for a block that
arrives from the network.

| Block | Time | Inputs per second | Seen in the mempool | Inputs per second |
|---|---|---|---|---|
| coinbase + 1 payment | 0.41 ms [0.41, 0.41] | | 0.19 ms [0.18, 0.19] | |
| coinbase + 100 payments | 6.23 ms [6.20, 6.27] | 16,000 | 2.59 ms [2.57, 2.62] | 38,600 |
| coinbase + 1,000 payments | 61.5 ms [60.0, 63.2] | **16,300** | 23.5 ms [23.3, 23.8] | **42,500** |

(Main's limit in this tree is 800,000 WU, ADR 0011 and ADR 0013, both proposed: see "Worst-case blocks" below for full blocks at that limit.)
A full block at the 16M WU limit holds about 2,600 one-input payments (ADR 0006). It connects in about
**0.16 s** cold, or **0.06 s** when its transactions were relayed first. Both are small next to a
30-second devnet block, and negligible next to 10 minutes. Cold, the 1,000-input block reaches 3.7×
the single-core verification rate on 6 cores. What remains with the cache is the sequential part:
UTXO lookups and updates, undo data and the database commit.

## The encrypted P2P transport (`--bench transport`, one thread, 2026-12-06)
The v2 handshake ([P2P-12]) and packets ([P2P-13]). Keys are fresh per handshake, as in the node.

| Operation | Time |
|---|---|
| initiator: X25519 and ML-KEM-768 key generation, `hello` | 97.2 µs [96.6, 98.1] |
| responder: encapsulation, X25519, key schedule, `reply` | 159 µs [159, 159] |
| initiator: key generation and `finish` (decapsulation, X25519, key schedule) | 245 µs [243, 247] |
| **whole handshake, both sides** | **0.41 ms** [0.41, 0.41] |
| seal and open a 64-byte packet | 4.95 µs |
| seal and open a 1 MiB packet | 1.40 ms (**714 MiB/s**) |

A connection costs under half a millisecond of CPU, once, and the handshake sends 2,352 bytes (`hello` 1,232,
`reply` 1,120). After it, each message carries 48 bytes of framing instead of v1's 24. Sealing and opening a
1 MiB block takes 1.4 ms at both ends together. Connecting a block of that size (about 190 one-input payments)
takes about 12 ms cold, at 16,300 inputs/s. The transport is not what limits sync.

## A full, adversarial mempool (`full_mempool_benchmark`, one thread, 2026-12-06)
The acceptance test for review finding R-10. Run with
`scripts/heavy.sh cargo test --release -p ltr-mempool full_mempool -- --ignored --nocapture`.
The pool is filled directly (no signature checks; witnesses have the real ML-DSA-65 sizes) with one-input
payments in chains of 25, the [POL-5] limit, each chain a 1–3 units/vB parent carrying 10–200 units/vB
children. That is the shape that makes eviction and block templates rescore the most. Each entry keeps its
ancestor and descendant package scores in two ordered indexes ([POL-7], [POL-8]); the "plain" columns are the
algorithms they replaced, which scanned every entry for each step.

| Mempool | Block template (800,000 WU) | Evict 10% | One arrival when full |
|---|---|---|---|
| 5,000 transactions, indexes | 4.9 ms | 6.7 ms | |
| 5,000 transactions, plain | 21.4 s | 1.18 s | |
| **212,314 transactions, 300,000,000 vB**, indexes | **4.3 ms** (141 transactions) | | **74 µs** |

A history-based fee estimate over the full pool takes 1.0 ms. Both indexes agree with the plain algorithms
transaction for transaction on random chains (`heap_eviction_and_selection_match_the_plain_algorithms`).

The full pool holds **1,086 MiB** of transactions: an ML-DSA payment's witness counts a quarter toward
vsize, so 300,000,000 vB is about 3.6 bytes of data per vB, not 1. The default limit is therefore
100,000,000 vB (about 360 MiB, still 500 blocks of 800,000 WU); `--maxmempool` changes it.

## Worst-case blocks at main's 800,000 WU (`--bench worst_case`, 2026-12-06)
ADR 0016 ("decide with a benchmark"): how long does it take to verify the most
expensive block each kind of spend can fill? Run with
```sh
RAYON_NUM_THREADS=1 scripts/heavy.sh cargo bench -p ltr-benches --bench worst_case   # one thread
scripts/heavy.sh cargo bench -p ltr-benches --bench worst_case                        # every core
```

**Machine:** AMD Ryzen 5 5600H (Zen 3, family 25 model 80), 6 cores and 12 threads, boost up to 4.28 GHz,
with the SHA extensions (`sha_ni`). Rust 1.100.1, `cargo bench` (release profile with thin LTO). The machine was not otherwise idle (only builds
and tests were kept from running alongside), so the spread columns include that noise. One run of each configuration; each block
figure is 21 repetitions.

**What is timed.** The real validation path, not a loop over the signature crate. For each kind the bench builds
a regtest chain (101 blocks, so a coinbase has matured) and a block 102 that spends mature outputs of that lock,
with real signatures, filled to 800,000 WU (the weight limit of main; regtest's own limit is 16,000,000 WU, and
a regtest chain is the only place where P2SLH and hybrid outputs are active). It times:
- **connect, cold:** `Chainstate::process_block` (ltr-chain): context-free and contextual checks, input lookup,
  `verify_tx_witnesses` for every transaction through the signature cache (empty, so every one is verified),
  UTXO changes, undo data, the redb commit. Each repetition starts from a fresh copy of the chain directory
  (the copy is not timed). Signature verification runs on rayon's pool, so `RAYON_NUM_THREADS=1` gives a
  single-threaded block verification, with the pool size set by the environment rather than the code.
- **connect, cache warm:** the same, after every transaction passed `SigCache::verify_and_store` (not timed),
  as when the block's transactions were relayed first ([POL-10]). Asserted: every transaction is a cache hit.
- **verify_tx_witnesses, all txs:** the consensus check function (`ltr_consensus::validation`) called for each
  transaction in turn on one thread: the signature work plus sighash and key decoding, without the chain.
- **check_block:** the context-free block checks (proof of work, both merkle roots, weight, per-transaction
  checks). Under a millisecond.

Blocks: (a) P2PQH payments, one input and two outputs; (a2) P2PQH with four inputs and one output per
transaction, a denser ML-DSA block (less non-signature weight per signature; more inputs per transaction would fit a few more signatures, not measured); (b) a 16-of-16 P2PQMS input
(the heaviest standard multisig: the witness holds the policy, 16 public keys, and 16 signatures), one input and
two outputs per transaction; (c) P2SLH, one input and two outputs; (d) hybrid, one input and two outputs. The
transaction count is the most that fit under 800,000 WU: the bench asserts that one more would not.

### Single thread (`RAYON_NUM_THREADS=1`), SHA extensions
Medians of 21 repetitions; the spread is p25 to p75, then minimum to maximum.

| Block | Weight (of 800,000) | Txs, inputs | ML-DSA-65 verifies | SLH-DSA-128s verifies | **Connect, cold** (ms) | Cold spread (ms) | Connect, cache warm (ms) | Signature check alone (ms) | Cold, share of a 60 s interval |
|---|---|---|---|---|---|---|---|---|---|
| (a) P2PQH, 1-in-2-out | 798,217 (99.8%) | 137, 137 | 137 | 0 | **38.2** | 37.1 to 39.6; 35.6 to 43.6 | 4.4 | 31.5 | 0.064% |
| (a2) P2PQH, 4-in-1-out | 790,573 (98.8%) | 36, 144 | 144 | 0 | **37.5** | 36.8 to 37.8; 36.0 to 40.7 | 3.7 | 33.1 | 0.063% |
| (b) P2PQMS 16-of-16, 1-in-2-out | 763,915 (95.5%) | 9, 9 | 144 | 0 | **36.0** | 35.7 to 36.4; 35.3 to 37.2 | 3.2 | 34.1 | 0.060% |
| (c) P2SLH, 1-in-2-out | 794,707 (99.3%) | 94, 94 | 0 | 94 | **20.8** | 20.6 to 21.2; 20.3 to 22.4 | 3.7 | 16.4 | 0.035% |
| (d) hybrid, 1-in-2-out | 796,173 (99.5%) | 58, 58 | 58 | 58 | **27.3** | 27.0 to 27.7; 26.5 to 30.6 | 3.7 | 23.1 | 0.046% |

"Signature check alone" is `verify_tx_witnesses` over all transactions of the block (spread, p25 to p75: 31.2 to
31.9, 32.8 to 33.9, 33.9 to 34.5, 16.4 to 16.5, 23.0 to 23.4 ms). Cold connect minus that is 1.9 to 6.7 ms; the two
columns come from separate loops, so they do not add up exactly. The cache-warm time of 3 to 4 ms is the floor that no signature work can remove (UTXO lookups and changes, undo
data, the commit, txids and merkle roots). Block (b) fills only 95.5% of the limit because a 16-of-16 input is
84 KB of witness and a tenth one does not fit; at the same density the last 4.5% would add 34.1 / 0.955 = 35.7
ms to its signature check (arithmetic, not measured).

### Every core (no `RAYON_NUM_THREADS`, 12 threads), SHA extensions
| Block | Connect, cold (ms) | Spread (ms) | Speed-up over one thread | Connect, cache warm (ms) |
|---|---|---|---|---|
| (a) P2PQH, 1-in-2-out | 9.8 | 9.5 to 10.4; 9.2 to 28.8 | 3.9x | 3.7 |
| (a2) P2PQH, 4-in-1-out | 10.3 | 9.9 to 10.8; 9.3 to 12.0 | 3.6x | 3.4 |
| (b) P2PQMS 16-of-16 | 11.3 | 10.3 to 11.6; 9.5 to 12.3 | 3.2x | 3.0 |
| (c) P2SLH | 5.5 | 5.3 to 5.5; 5.2 to 6.1 | 3.8x | 3.4 |
| (d) hybrid | 6.9 | 6.8 to 7.0; 6.6 to 7.2 | 4.0x | 3.5 |

The speed-up is well below 12 because rayon parallelises one transaction per task, only 9 to 137 tasks, on 6
physical cores, and the 3 to 4 ms of sequential work stays. A node that has one core sees the single-thread table.

### Without SHA extensions (single thread, software SHA-256)
All of SLH-DSA-SHA2-128s is SHA-256, and ML-DSA hashes with SHAKE, so a CPU without SHA extensions (older x86-64
servers and VPS hosts) changes SLH-DSA much more than ML-DSA. The reference machine has the extensions, so this table is
the same bench built with `RUSTFLAGS='--cfg sha2_backend="soft"'` (the `sha2` crate's switch to its portable
software code) in its own target directory. It is the software code that such a CPU would run, not a measurement
of such a CPU, which may be slower or faster in other respects.

| Block | Connect, cold (ms) | Spread (ms) | Connect, cache warm (ms) | Signature check alone (ms) | Cold, share of 60 s |
|---|---|---|---|---|---|
| (a) P2PQH, 1-in-2-out | 39.8 | 39.5 to 40.2; 39.4 to 44.0 | 7.8 | 31.7 | 0.066% |
| (a2) P2PQH, 4-in-1-out | 40.4 | 40.3 to 41.2; 40.2 to 42.4 | 7.3 | 33.1 | 0.067% |
| (b) P2PQMS 16-of-16 | 39.5 | 39.5 to 40.1; 39.4 to 41.8 | 6.7 | 33.1 | 0.066% |
| (c) P2SLH | **53.1** | 52.5 to 54.2; 52.3 to 58.5 | 8.3 | 47.5 | 0.089% |
| (d) hybrid | 48.9 | 48.7 to 49.7; 48.2 to 52.0 | 7.3 | 40.8 | 0.082% |

Per 1,000 WU of block (signature check alone divided by block weight), with the extensions / with software
SHA-256: P2PQH 39.5 / 39.7 us, P2PQH 4-in-1-out 41.9 / 41.9 us, 16-of-16 44.6 / 43.3 us, P2SLH 20.6 / 59.8 us,
hybrid 29.0 / 51.2 us. The cache-warm floor rises from 3 to 4 ms to 7 to 8 ms in software because the txid,
merkle and cache-key hashing is SHA-256 too. These agree with the table in ADR 0016 (47 ms for a P2SLH block with
software SHA-256), which came from `crates/ltr-crypto/examples/verify_bench.rs`.

### One signature, and the signature cache
`ltr_crypto::verify` and `slh_verify` called directly (the only place the signature crate is called outside the
validation path), then one transaction with one input through `verify_tx_witnesses` ("no cache": sighash,
program hash, key decoding and verify), through `SigCache::verify_for_block` on an empty cache ("miss": adds the
cache key), and on a cache that holds it ("hit": the key is computed and found, nothing verified). Single thread;
microseconds, median [p25 to p75]; 100 to 1,000 samples each (the counts are in the bench).

| Operation | SHA extensions | Software SHA-256 |
|---|---|---|
| ML-DSA-65 verify, raw | 221.6 [221.3 to 221.9] | 221.0 [220.7 to 221.2] |
| SLH-DSA-SHA2-128s verify, raw | 185.0 [184.6 to 185.8] | 502.1 [499.6 to 502.5] |
| P2PQH input, no cache | 223.4 [223.1 to 224.3] | 228.9 [228.4 to 229.3] |
| P2PQH input, cache miss | 226.6 [226.1 to 227.0] | 245.6 [245.4 to 246.0] |
| **P2PQH input, cache hit** | **3.3** [3.2 to 3.3] | 16.5 [16.5 to 16.5] |
| P2PQMS 16-of-16 input (16 signatures), no cache | 3,599 [3,579 to 3,617] | 3,637 [3,630 to 3,652] |
| P2PQMS 16-of-16 input, cache miss | 3,626 [3,617 to 3,639] | 3,873 [3,869 to 3,905] |
| P2PQMS 16-of-16 input, cache hit | 45.5 [45.2 to 46.1] | 244.1 [243.8 to 246.1] |
| P2SLH input, no cache | 179.8 [179.2 to 180.5] | 527.2 [526.7 to 530.6] |
| P2SLH input, cache miss | 184.3 [183.5 to 184.9] | 550.6 [549.2 to 562.4] |
| P2SLH input, cache hit | 4.4 [4.4 to 4.5] | 23.9 [23.8 to 23.9] |
| hybrid input (two signatures), no cache | 385.6 [383.8 to 386.5] | 699.8 [698.6 to 703.4] |
| hybrid input, cache miss | 393.2 [392.4 to 394.4] | 738.5 [737.2 to 742.4] |
| hybrid input, cache hit | 7.5 [7.4 to 7.6] | 39.2 [39.0 to 39.3] |

A cache hit costs 3.3 us against 223.4 us (the P2PQH input), 68 times less; a whole block that was relayed first
connects in 3 to 4 ms against 20 to 38 ms (a 4.4 ms block against 38.2 ms for (a): 8.7 times). The 16-of-16
hit costs 45 us because the cache key hashes the whole 84 KB witness. A miss adds 3 to 27 us to a verify with the extensions (the 27 is the 16-of-16 input, whose witness is hashed
for the key) and 17 to 236 us without.

### What this says
- **Worst case on the reference machine, one thread, cold cache, a full block of the most expensive spend:** 38.2 ms for
  P2PQH payments (137 ML-DSA verifies), 36.0 ms for 16-of-16 multisig (144), **20.8 ms** for P2SLH (94 SLH-DSA),
  27.3 ms for hybrid (58 + 58). That is at most 0.064% of the 60 s block interval; with software SHA-256 the worst
  is 53.1 ms for P2SLH, 0.089%. One day of full blocks, 1,440 of them, is 1,440 x 38.2 ms = 55 s of
  verification on one thread (arithmetic from the P2PQH row), and 14 s on 12 threads at 9.8 ms.
- **The weight limit bounds the work.** ML-DSA costs about 40 to 45 us per 1,000 WU whatever the shape (single
  signatures, 16-of-16, or four inputs per transaction); no standard spend is much worse per weight unit than
  a P2PQH payment. With SHA extensions SLH-DSA-128s verification is faster than ML-DSA-65 (185 against 222 us), and
  a P2SLH block is about half the cost of a P2PQH block; without them it is 502 us, and a P2SLH block costs 53.1
  against 39.8 ms for P2PQH, 1.3 times, a hybrid block 1.2 times. So allowing P2SLH and hybrid outputs does not
  make the worst-case block slower than a P2PQH block with the extensions (20.8 and 27.3 against 38.2 ms), and
  with software SHA-256 the worst block is 53.1 ms against 39.8 ms (1.33 times). These numbers do not
  indicate a per-block cap on signatures (ADR 0016 reached the same conclusion from `verify_bench`).
- **Cold is the worst case.** A block whose transactions the node has not seen (a miner's own, withheld
  transactions) pays the cold column; a relayed block pays the warm one.
- **Not measured:** a CPU without SHA extensions (the software table is a stand-in), SLH-DSA-SHA2-192s (the
  other parameter set of ADR 0016: its signatures are 16,224 bytes, so about 16.3 kWU per input), initial block
  download over many blocks (disk, memory pressure), invalid blocks (verification stops at the first bad
  signature), and the main network's own chain parameters (the rules measured are the same; its block would be
  built on a chain of 1,000-block maturity and a real proof of work, which costs one hash).

## Worst-case policy-tree spends (`--bench policy_tree`, 2026-12-21)
The ADR 0016-style question for policy-tree outputs (`0x05`: swaps, inheritance, vault delay; ADR 0019, active
from genesis on every network): how long does the most expensive block of policy-tree spends take to verify,
against a block of ordinary ML-DSA payments measured in the same run?
```sh
RAYON_NUM_THREADS=1 scripts/heavy.sh cargo bench -p ltr-benches --bench policy_tree   # one thread
```

**Machine and run:** the same model as above, an AMD Ryzen 5 5600H (6 cores, 12 threads, `sha_ni`), 13.8 GB of
memory, Rust 1.100.1, `cargo bench` (release profile with thin LTO), one thread (`RAYON_NUM_THREADS=1`), run once
on 2026-12-21 at 00:51 UTC. The machine was busy: other builds were queued behind the same lock and the load
average was about 3.5 when the run began, so the spread columns are wide and some maxima are several times the
median. The medians of the cold and signature-only columns are steady (their p25 to p75 ranges are within 1 to
5 ms); the cache-warm column of the largest-witness block is not (see below). Each block figure is 21
repetitions; each one-input figure 200.

**What is timed.** As `worst_case`: a regtest chain of 101 blocks and a block 102 filled to main's 800,000 WU
with real signatures, timed through `Chainstate::process_block` cold (empty signature cache) and warm, through
`verify_tx_witnesses` over every transaction, and `check_block`. The policy-tree blocks take the limits of
[PT-TREE] and [PT-LEAF]: a version 1 leaf (hash lock, so a 32-byte preimage too), eight path hashes (the most a
path may have), and either one key or 16 keys all signing (the most signatures one input can demand: 16
verifies, 9 tagged hashes for the path, and the leaf hash over its 31,295 bytes; 84,527 witness bytes, the
largest witness a policy-tree input can have).

| Block | Weight (of 800,000) | Txs, inputs | Witness bytes per input | ML-DSA verifies | **Connect, cold** (ms) | Connect, cache warm (ms) | Signature check alone (ms) | Cold, share of a 60 s interval |
|---|---|---|---|---|---|---|---|---|
| (a) P2PQH, 1-in-2-out | 798,217 (99.8%) | 137, 137 | 5,261 | 137 | **34.7** | 13.4 | 20.6 | 0.058% |
| (a2) P2PQH, 4-in-1-out | 790,573 (98.8%) | 36, 144 | 5,261 | 144 | **33.0** | 20.1 | 21.7 | 0.055% |
| (t1) tree, depth 8, 1-of-1 hash-lock leaf, 1-in-2-out | 795,517 (99.4%) | 129, 129 | 5,597 | 129 | **32.0** | 12.0 | 20.1 | 0.053% |
| (t1x4) the same, 4-in-1-out | 792,941 (99.1%) | 34, 136 | 5,597 | 136 | **32.3** | 11.1 | 20.6 | 0.054% |
| (t16) tree, depth 8, 16-of-16 hash-lock leaf, 1-in-2-out | 767,092 (95.9%) | 9, 9 | 84,527 | 144 | **34.1** | 56.6 (unstable) | 22.0 | 0.057% |

Spread (ms): median, p25 to p75, min to max.

| Block | Connect, cold | Connect, cache warm | Signature check alone |
|---|---|---|---|
| (a) | 34.7, 34.4 to 35.8, 32.1 to 40.4 | 13.4, 13.0 to 14.1, 11.5 to 27.4 | 20.6, 20.4 to 20.8, 20.3 to 23.9 |
| (a2) | 33.0, 32.2 to 33.5, 30.4 to 41.0 | 20.1, 13.7 to 26.4, 8.7 to 33.3 | 21.7, 21.6 to 21.9, 21.3 to 24.6 |
| (t1) | 32.0, 31.5 to 33.3, 30.9 to 38.8 | 12.0, 11.2 to 15.0, 10.6 to 30.4 | 20.1, 19.9 to 20.4, 19.8 to 25.3 |
| (t1x4) | 32.3, 31.3 to 33.5, 29.3 to 53.5 | 11.1, 8.8 to 17.4, 8.4 to 36.2 | 20.6, 20.6 to 20.8, 20.4 to 22.7 |
| (t16) | 34.1, 32.4 to 39.2, 31.7 to 85.1 | 56.6, 25.5 to 77.5, 9.9 to 109.2 | 22.0, 21.7 to 22.4, 21.6 to 24.6 |

One input through the consensus path (microseconds, median, p25 to p75, min to max): a P2PQH input 148.9
(148.8 to 149.3, 145.0 to 170.5) without the cache and 152.3 on a cache miss; the depth-8 one-key tree input
150.3 (150.0 to 150.9, 146.4 to 167.9) and 155.1; the 16-of-16 tree input 2,408.5 (2,387.8 to 2,445.5, 2,345.2
to 3,358.7) and 2,448.5, which is 150.5 us per signature.

**What this says.**
- **A block of policy-tree spends costs what a block of ordinary payments costs.** The worst block measured, 16-of-16
  leaves at the deepest path, took 34.1 ms cold on one thread and 22.0 ms of signature checking, against 34.7 and
  20.6 ms for P2PQH payments in the same run: 0.057% of the 60 s interval, the same as P2PQH within the spread.
  The weight limit bounds the work: each signature slot carries 3,309 bytes and each key 1,953, so a full block
  holds 129 to 144 ML-DSA verifies whatever the leaf, the same count as P2PQH (137) and 16-of-16 multisig (144).
  The extra hashing of a tree spend (the leaf hash, eight path hashes, the preimage check, one tagged message per
  signature) is about 1.4 us per input for a one-key leaf (150.3 against 148.9 us) and does not show at block level.
- **A full day of worst-case blocks** (1,440) is about 1,440 x 34.1 ms = 49 s of verification on one thread, as for
  P2PQH payments (arithmetic from the cold column).
- **The warm figure of (t16) is not a measurement to rely on.** Its median (56.6 ms) is above its cold median and
  its range runs from 9.9 to 109.2 ms; with nine 84 KB transactions per block the warm path's cache lookups hash
  about 760 KB, but a spread this wide on a busy machine says more about the machine than about the code. Cold
  is the worst case anyway (a block whose transactions no node had seen).
- **Not measured here:** a CPU without SHA extensions (ML-DSA and the tree's tagged hashes would both be slower;
  the tree's share is small), every core (this run is one thread only), and a quiet machine. The figures were
  not repeated or tuned.

## Initial block download over P2P (`scripts/ibd_bench.py`, 2026-12-07)
`python3 -I scripts/ibd_bench.py --rounds 200 --profiles default,small,default,small` on the machine above
(release build, run through `scripts/heavy.sh`, so no other heavy job ran). A regtest source node is given
200 rounds of real ML-DSA payments from `benches/examples/propagation_load.rs` (266 one-input payments,
5,820 WU and 5,406 bytes each), one round per block: 200 blocks of 1.44 MB (about 1.55 M WU, regtest's
limit; about twice main's 800,000 WU, ADR 0013) at the end of a chain of 1,188 blocks, 294.8 MB in all (the rest are the funding blocks: coinbases, one block of coin splits, maturity).
Then a node with an empty data directory starts with `--connect` to the source and no listener, and the
time from its start until its tip is the source's is measured. Both run on the same machine over loopback, so
this measures the node (validation, storage, P2P code), not a network; the source keeps running and shares
the CPU. Peak RSS is the syncing process's `VmHWM` read just before it stops.

| Run | Profile | Time | Blocks/s | MB/s | Peak RSS |
|---|---|---|---|---|---|
| 1 | default | 11.42 s | 104.0 | 25.8 | 77.3 MiB |
| 2 | `small` | 11.37 s | 104.4 | 25.9 | 78.7 MiB |
| 3 | default | 11.33 s | 104.9 | 26.0 | 85.8 MiB |
| 4 | `small` | 11.27 s | 105.4 | 26.2 | 77.3 MiB |

The source node's own peak RSS (it built the chain and held each round in its mempool) was 127.3 MiB. A
shorter run (`--rounds 40`: 319 blocks, 59.0 MB) synced in 2.72 s with either profile, peak RSS 42.6 MiB
(default) and 43.2 MiB (`small`).

What this says:
- **About 26 MB/s** for a fresh node fed over loopback by one peer: the equivalent of about 18 of these
  1.44 MB blocks a second, roughly 4,800 ML-DSA-signed payments a second (arithmetic from the MB/s column).
  Main's blocks are at most about half this size, so the same rate is about 36 full main blocks a second. A real link,
  a slower disk or a smaller CPU will be slower; this run says nothing about them.
- **`--profile small` made no measurable difference to peak memory here** (77–86 MiB either way, the spread
  between two runs of the same profile is larger than between profiles). That is expected from what this
  scenario exercises: the syncing node's mempool stays empty, it has one connection, the chain (295 MB) is far
  below the 4,096 MiB prune target, and the signature cache only fills from relayed transactions. The profile's
  limits are ceilings that matter when the mempool fills and many peers connect; this run does not reach them.
- **Not measured:** peak memory with a full mempool (where `--maxmempool 50` against 100 should matter most;
  the default 100 MvB holds about 360 MiB of post-quantum transactions), with many inbound peers, or with a
  mainnet-sized UTXO set. redb's page cache (1 GiB by default per database, `ltr-storage`) is not changed by
  the profile: it was nowhere near full on a 295 MB chain, but on a long chain it can grow toward that size.
  **Nothing here was run on a Raspberry Pi**: `contrib/configs/pi5.toml` is a starting point, not a measured
  configuration.
