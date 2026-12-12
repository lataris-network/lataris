# ADR 0022: RandomX-LTR proof of work
Status: **accepted** (2026-12-11, the owner's decision). Amends ADR 0005 (difficulty: the bits change, ASERT does
not), ADR 0013 (launch: unchanged, re-measured in hashes of RandomX) and ADR 0014 (borrowed hash power: the threat
moves from SHA-256 machines to rented and borrowed CPUs). Supersedes the SHA-256 hardware analysis of ADR 0017 and
keeps its 120-byte header. Withdraws [BLK-1].

**Context.** SHA-256d proof of work leaves the chain to whoever owns or rents SHA-256 machines (ADR 0014, 0017). The
owner chose a proof of work designed for ordinary processors, with a memory-hard dataset and random programs that
match what general-purpose CPUs do well.

**Decision.**
- **Algorithm.** RandomX, reference implementation release v2.0.1 (commit `aaafe713`), version 2, every parameter at
  its default except the Argon2 salt `LTR/RandomX/1` ([POW-4]). The salt makes the cache and dataset Lataris-only, so
  software and rented capacity tuned for other RandomX networks need a change to mine here; it enters only Argon2d
  and costs no security. Version 2 because it is the current release (programs of 384 instructions, fewer rounding
  changes, AES mixing, deeper prefetch); its changes from version 1 have no third-party review yet, so the main
  network does not open before one (docs/LAUNCH.md, docs/AUDIT.md).
- **What is hashed.** `pow_hash = RandomX-LTR(K(h), 120 header bytes)` ([POW-3]); the block id stays
  `SHA256d(header)` ([HASH-3]), so links, locators, proofs, filters and the explorer are unchanged and an id costs a
  microsecond, not milliseconds.
- **Key schedule** ([POW-2]): `seed_height(h) = 0 if h ≤ E + G, else ⌊(h − G − 1)/E⌋·E`, the key being the block's own
  ancestor at that height. E/G: main 4,096/128 (a key about every 2.8 days, announced 2.1 hours ahead), testnet
  2,048/64 (daily at 30-second blocks), regtest 64/8.
- **Difficulty.** ASERT, its half-lives and the launch period are unchanged. `pow_limit`: main `0x1f00ffff` (about
  2^16 hashes), testnet `0x1f3fffff` (2^10), regtest `0x207fffff`. Genesis bits: main and regtest at their limits;
  testnet from the measured hash rate (docs/BENCHMARKS.md).
- **Genesis is rebuilt, not mined.** Genesis is exempt from proof of work ([GEN-1]); mining it under its own id is
  circular. Each network keeps its coinbase and time, takes nonce 0 and its new bits, and so gets a new genesis id,
  which keys blocks 1 to E + G.
- **Implementation.** `crates/ltr-randomx` vendors the reference C++ (`VENDOR.md`: commit, tarball SHA-256, the one
  changed line), builds it with `cc` and explicit per-file flags (`-ffp-contract=off` everywhere), and is the second
  crate allowed `unsafe` (only its module `sys`). `ltr-consensus` stays pure Rust and defines the `PowHasher` trait;
  programs install the RandomX engine at start. The JIT runs with W^X (`RANDOMX_FLAG_SECURE`) where the system allows
  executable memory, the interpreter elsewhere; when the JIT says a header misses its target, the interpreter
  decides, so a JIT fault cannot split this node from the network.
- **Checks.** Three oracles: Lataris vectors computed by go-randomx v5.0.1 (pinned by commit and module SHA-256,
  hardware and software floating point) and by the C++ JIT and interpreter; upstream's own v2 vectors run on the
  vendored sources; and the Python rules check, which takes RandomX outputs from an oracle file only the Go side
  writes.
- **Node.** Cheap checks before RandomX; a header stored (even as failed) only after its proof of work passed; a
  block's header hashed once; batches verified on all cores outside the chainstate lock. At most two caches (512 MiB;
  `--randomxcaches 1`); the active chain pins the keys it needs.
- **P2P** ([P2P-19], [P2P-21]): pre-sync keeps its commitments and redownload and samples RandomX; per-/16 budgets and
  a reserved lane for the active chain's own work.
- **Mining.** Fast mode (2 GiB dataset) on machines with the memory, light mode otherwise; the GPU miner is removed
  (WGSL has no 64-bit integers or doubles, which RandomX is built from); pool protocol v2 carries the keys.
- **Light clients.** Every header of the last window and work-weighted samples of the rest, with a checkpoint per
  release and a maximum age (docs/LIGHT.md). The browser wallet keeps trusting its wallet service.

**Consequences.** Verifying costs about 15 ms a header instead of a microsecond: new DoS paths, slower initial sync
(about 2.1 core-hours a year of main), and hops that each add a hash to propagation (ADR 0011 stays proposed until its
stale-rate run is repeated). Mining needs about 2 GB of memory to be fast. Release builds now need a C++ compiler.
Hash power can be rented (cloud CPUs) or borrowed (botnets): the exposure is different, not smaller, and is answered
by work-based confirmations (ADR 0014) and the launch ramp (ADR 0013).
