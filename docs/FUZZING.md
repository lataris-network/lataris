# Fuzzing

Every decoder of untrusted bytes, and every P2P message, has a coverage-guided fuzz target
(cargo-fuzz: libFuzzer with AddressSanitizer). Since review finding R-13, four **stateful** targets
also run programs of operations against a model or invariants (`asert`, `addrman`, `mempool_ops`,
`chain_reorg`), and `faucet_stamp` does the same for the faucet's proof-of-work stamp. They live in `fuzz/`, a separate workspace pinned to
`nightly-2026-12-05` (`fuzz/rust-toolchain.toml`); everything else builds with stable.

```sh
rustup toolchain install nightly-2026-12-05 --profile minimal && cargo install --locked cargo-fuzz   # once
scripts/fuzz.sh            # every target, 60 s each (scripts/fuzz.sh 600 tx block: longer, chosen targets)
```
`fuzz.sh` builds the targets, then writes a **seed corpus** of valid objects (`fuzz/examples/seeds.rs`),
because random bytes almost never form a signed 5 KB transaction. It runs the targets one at a time
under `scripts/heavy.sh`, with inputs up to 64 KiB and RSS capped at 2 GiB. A crash leaves its input
in `fuzz/artifacts/<target>/`.

`scripts/check.sh` runs the **regression replay**, `scripts/fuzz.sh --replay`: it builds every target, writes
the seeds, and runs each target once over every input of `fuzz/corpus/<target>` (`-runs=0`, inputs up to
64 KiB, a 60-second timeout per input). It **fails** when the pinned nightly or `cargo-fuzz` is missing,
rather than skipping as it did before: a gate that passes because a tool is absent shows nothing. Each
run's whole output goes to `fuzz/artifacts/<target>/last-replay.log` and its exit status is checked
directly, so no pipe can hide a crash. To skip the replay on purpose, for example on a machine without the
nightly:
```sh
LTR_SKIP_FUZZ=1 scripts/check.sh      # prints a banner that the fuzz regression was SKIPPED, and its last
                                      # line says "ALL GREEN, EXCEPT THE FUZZ REGRESSION, WHICH WAS SKIPPED"
```

## Targets and oracles
Not crashing is the minimum. Each target also checks a property:

| Target | Input | Property checked beyond "no panic, no sanitizer error" |
|---|---|---|
| `tx` | `Transaction` (P2P `tx`, `sendrawtransaction`, mempool.dat) | `encode(decode(b)) = b` ([SER-6]); ids, weight and `check_transaction` run |
| `block` | `Block` (P2P `block`, `submitblock`, block files) | canonical; `check_block` on all three networks |
| `header` | `BlockHeader` (P2P `headers`) | canonical; `check_pow`, compact targets and difficulty on all networks |
| `output_lock` | `OutputLock`, multisig policy (witness item) | canonical; an address made from a lock parses back to itself; policy bytes exact |
| `p2p_message` | the first byte selects one of the 15 commands (or an unknown one), the rest is the payload; the 24-byte frame header | every message that decodes re-encodes to the same payload |
| `address` | text: addresses on every network, amounts | the canonical (lowercase) form round-trips; amounts print and parse back to the same value |
| `mnemonic` | text | a phrase that parses re-parses to the same words |
| `pslt` | PSLT binary and base64 | canonical; the binary and base64 decoders accept the same PSLTs |
| `wallet_file` | wallet file header | the KDF parameters read from the file are within bounds before Argon2 runs |
| `disk` | the first byte selects: block index entry, coin, undo data, wallet key entry, wallet tx record, peers.dat, banlist.dat, mempool.dat, anchors.dat | canonical where the format is; peers.dat and banlist.dat reload after saving; anchors.dat has one encoding and at most 2 entries |
| `mldsa` | public key ‖ signature ‖ message | strict lengths; `ml-dsa` (used by the node) and `fips204` (independent) agree on every verification ([SIG-4]) |
| `transport` | the first byte selects: a v2 `hello` body for the responder, or packet contents | a well-formed `hello` gets a reply of exactly 1,120 bytes or a key refusal, nothing else; sealed contents open to themselves; one flipped bit anywhere in a packet is refused, and the stream still opens the genuine packet afterwards ([P2P-12], [P2P-13]) |
| `asert` | anchor, heights, timestamps, half-life, anchor bits, on every network | the target stays within `1..=pow_limit`; a later parent time never makes it harder; more blocks in the same time never make it easier; `next_bits` always gives a valid compact target ([DIFF-1]) |
| `addrman` | a program: learn addresses from sources, attempts, successes, selection (with a skip rule), sampling, save and reload | after every step each entry sits in its own cell of the table its `tried` flag names and every occupied cell holds an entry placed there; selection and samples return only known addresses and honour the skip rule; a save reloads to the same addresses and saves again byte for byte ([P2P-9]) |
| `mempool_ops` | a program: arrivals spending pool and confirmed outputs, removals with descendants, eviction to a size, expiry, block templates (no signatures: the structure only) | after every step links are symmetric, parents arrived before children, the spender, wtxid and size totals match, and every kept ancestor and descendant score equals a fresh count and is indexed once ([POL-5]–[POL-8], [POL-11]); templates are in a valid order, within their weight, without repeats |
| `chain_reorg` | a program on regtest with a coinbase maturity of 1: mine blocks with payments on any known block (forks, reorgs), invalidate, reconsider, restart | after every step the node's UTXO set equals a model of its tip's branch (every coinbase and payment output on it, minus what it spent) and its height matches; a restart changes neither tip nor coins ([CHAIN-1], [BLK-*]) |
| `payment_uri` | the first byte selects: text for `PaymentUri::parse` on every network, or fields (network, program, amount, label, message) to build a link | whatever parses formats to a canonical link that parses back to the same value (and a link past 4,096 bytes once encoded is refused by `check_uri_len` and by `parse`); amounts are the integer reading of the plain decimal text (1 to 9 digits, at most 8 decimals), never zero, never above 21,000,000; labels and messages pass `check_text` ([WAL-8]) |
| `slh_witness` | the first byte selects: a whole `Transaction` whose inputs spend 0x03 or 0x04 outputs with the program derived from their own witness keys, or one witness per input cut at the exact key and signature sizes | on regtest the consensus input check never panics and returns `Ok` exactly when an independent re-check (exact sizes, program equals the key hash, every signature verified with `ltr-crypto` over the sighash) says so, and every refusal is a witness failure; on main and devnet, and under the base rules, versions 0x03 and 0x04 are anyone-can-spend for any witness ([LOCK-5], [LOCK-6], [LOCK-7], [SIG-5]) |
| `faucet_stamp` | a program on one `Stamps` (known secret, used-set capped at 3): craft a challenge with a correct tag, claim it with a solved nonce, verify arbitrary text, verify a challenge with a digit changed, cut or extended | every verdict, error for error (`Malformed`, `Unknown`, `Expired`, `TooEasy`, `Reused`, `Busy`), equals a model written from the module's specification; a stamp that verifies is `Reused` the second time; a changed challenge never verifies |
| `pslt_frames` | the first byte selects: text, one frame per line, for a `FrameCollector`; a payload that is framed, then reordered, copied, cut and corrupted; one payload repeated under every frame number | no panic; a collector never holds more than 1 MiB; `finish` returns bytes only when their checksum is the one every accepted frame names, and `pslt_from_frames` a PSLT only when the bytes are its canonical encoding; a refused or repeated frame never changes the progress; intact frames in any order, with copies, give the payload back; a missing, altered or foreign frame never does |
| `ptree_leaf` | a policy-tree leaf ([PT-LEAF]), and the same bytes as a path ([PT-TREE]) | a leaf that decodes encodes back to exactly the same bytes ([SER-6]) and its fields rebuild the same leaf; a path folds to a root exactly when it is a whole number of 32-byte hashes, at most 8 |
| `ptree_witness` | the first byte selects whether each spent root is the one its own witness gives; the rest is a whole `Transaction` spending version 0x05 outputs | on every network (each activates the policy tree at genesis) a refusal is a witness failure named by a [PT-*] rule and a success holds exactly `m` signatures per input; under the base rules version 0x05 is anyone-can-spend for any witness ([LOCK-5]) |

## Results
Measured on an AMD Ryzen 5 5600H (6 cores, 12 threads), one fuzz process at a time; the figures are
libFuzzer's own counters, one run per target.

**The first pass.** On the first 20-second pass, two targets failed, and both failures were real bugs:
- `disk`: a wallet `TxRecord` marked pending or dropped was accepted with a non-zero block position,
  and re-encoded differently. Two encodings for one record broke [SER-6]. Fixed: unconfirmed records
  must carry zeros (`ltr-wallet/src/store.rs`, test `unconfirmed_records_have_one_encoding`).
- `pslt`: an PSLT with no inputs decoded from binary, but the base64 path refused it. Fixed: the binary
  decoder enforces the same rule (test `no_inputs_is_refused_by_every_decoder`).

After the fixes, every target ran for 60 s with no failures:

| Target | Executions | Coverage (edges) | Corpus |
|---|---|---|---|
| address | 7.9 M | 352 | 106 |
| block | 3.3 M | 762 | 317 |
| disk | 0.39 M | 1,661 | 644 |
| pslt | 3.4 M | 930 | 471 |
| header | 7.3 M | 422 | 47 |
| mldsa | 0.17 M | 1,411 | 106 |
| mnemonic | 1.6 M | 818 | 527 |
| output_lock | 8.3 M | 287 | 28 |
| p2p_message | 3.7 M | 1,036 | 564 |
| tx | 4.5 M | 500 | 267 |
| wallet_file | 15.6 M | 59 | 8 |

**`transport`.** The target of the encrypted transport ran for 120 s: 77,197 executions, 1,642 edges, a
corpus of 53, no failures.

**The first campaign (ticket T-6).** Every target ran for 30 minutes (`-max_total_time=1800`), six
hours in all, one target at a time, starting from the corpus the earlier runs left in `fuzz/corpus/`.
There were 1.65 billion executions, and **no failures**: no crash, no sanitizer report, no broken
property. Each run's last libFuzzer lines are in `fuzz/artifacts/<target>/last-run.log` (not committed).

| Target | Executions | Coverage (edges) | Corpus (inputs, size) |
|---|---|---|---|
| address | 202.5 M | 352 | 111 (2.5 KB) |
| block | 51.3 M | 773 | 359 (698 KB) |
| disk | 8.0 M | 1,787 | 901 (815 KB) |
| pslt | 133.0 M | 947 | 448 (269 KB) |
| header | 229.2 M | 422 | 50 (5.6 KB) |
| mldsa | 2.6 M | 1,417 | 157 (1.1 MB) |
| mnemonic | 36.1 M | 820 | 578 (1.4 MB) |
| output_lock | 264.7 M | 289 | 34 (23 KB) |
| p2p_message | 88.2 M | 1,066 | 616 (517 KB) |
| transport | 1.2 M | 1,642 | 66 (100 KB) |
| tx | 95.0 M | 502 | 290 (198 KB) |
| wallet_file | 537.9 M | 59 | 8 (547 B) |

What the numbers say:
- **Coverage had levelled off.** Thirty times the run time of the 60-second pass added at most 8 % more
  edges (`disk`: 1,661 to 1,787; `block`: 762 to 773; `header` and `address` none). The decoders are
  small and fully reached; finding more needs inputs with more structure, not more time. For blocks
  that next step is the differential walk (`docs/TESTING.md`, "Differential walk"), which builds valid
  chains, mutates them, and compares the node's verdicts with the Python reference.
- **`wallet_file` is narrow by design**: only the header read before any password is tried (59 edges).
  Decryption is not fuzzed, because each attempt costs a full Argon2 run.
- **`mldsa` and `transport` are slow by nature**: each input is two signature verifications, or a
  ML-KEM handshake. They had the fewest executions, and still covered the most edges per input.

**The stateful targets (review finding R-13).** Each new target ran for 120 s, one at a time:

| Target | Programs run | Coverage (edges) | Corpus | Result |
|---|---|---|---|---|
| asert | 16.8 M | 377 | 100 | no failures |
| addrman | 56,015 (after the fix) | 1,091 | 540 | one finding, fixed (below) |
| mempool_ops | 262,523 | 1,955 | 1,622 | no failures |
| chain_reorg | 11,404 | 7,320 | 389 | no failures |

- **Finding, `addrman`:** the peers file saved its entries in hash-map order, so the same tables saved to
  different bytes after a reload. Nothing was lost (every address came back to its own cell), but the file
  was not reproducible. Fixed: entries and overlay names are saved in table order
  (`ltr-p2p/src/addrman.rs`, test `the_same_tables_always_save_to_the_same_bytes`); the crash input replays
  clean.
- **`chain_reorg` is slow by nature** (about 95 programs a second: each step mines and validates real
  blocks with ML-DSA signatures, and some reopen the database), so 120 s is a smoke run. It reached the
  most edges of any target. It belongs in the nightly campaign with hours per run.
- **`mempool_ops` checks the structure, not policy:** it inserts without signatures or chain checks, through
  `fuzz_insert`, a hidden method compiled only with the `fuzzing` feature (or in tests). Policy and
  signatures are covered by the unit tests and the `tx` target.

The corpus is kept in `fuzz/corpus/` between runs, not committed. Hours per target, run each night with
the corpus kept, are the nightly campaign (below).

**The payment, savings and faucet parsers: `payment_uri`, `slh_witness`, `faucet_stamp`, `pslt_frames`.**
Each target ran for 300 s (`scripts/fuzz.sh 300 payment_uri slh_witness faucet_stamp pslt_frames`), one at
a time, starting from the seed corpus (`fuzz/examples/seeds.rs`: links on every network, signed P2SLH,
hybrid and mixed spends, frames of a PSLT, a crafted and claimed challenge). One run per target, so no
spread: the executions per second are the average over the 300 s.

| Target | Executions | per second | Coverage (edges) | Corpus (libFuzzer, inputs, size) | Peak RSS | Result |
|---|---|---|---|---|---|---|
| payment_uri | 4,526,976 | 15,039 | 1,084 | 646 (101 KB) | 524 MB | no failures |
| slh_witness | 538,497 | 1,789 | 1,862 | 409 (1,133 KB) | 403 MB | no failures |
| faucet_stamp | 140,569 | 467 | 660 | 470 (62 KB) | 564 MB | no failures |
| pslt_frames | 11,174 | 37 | 1,374 | 395 (1,442 KB) | 573 MB | no failures |

No crash, no sanitizer report, no broken property in any of the four. Notes:
- **`slh_witness`** reaches the real SLH-DSA verifier only from the seeds (a signature that verifies
  needs the signing key); from the exact-size mode the verifiers see arbitrary bytes and must refuse
  them. The differential half uses the same crates (`ltr-crypto` verifiers over the sighash), so it
  catches a mistake in the consensus glue (sizes, program, item count, rules by network), not in
  SLH-DSA itself. An input can need an ML-DSA and an SLH-DSA verification (hybrid), and the oracle verifies
  every input a second time, which is why it runs at only 1.8 k a second.
- **`faucet_stamp`** needs `ltr-faucet` as a library dependency, which brings axum, tokio and redb into the
  fuzz workspace's build. The
  model re-implements the verdict order from the module's documentation, so it guards the order and the
  single use of a challenge, not the choice of SHA-256. Challenges of up to 10 bits are solved inside the
  target (about 1,000 SHA-256 hashes on average); this was not profiled.
- **`pslt_frames` is slow by construction:** the bulk mode adds up to 4,096 frames of up to 2,500 bytes
  (the memory cap is the property), and every mode decodes the frames twice. 37 a second is the average;
  the 300 s run is a smoke run, and the corpus kept in `fuzz/corpus/` carries over to longer ones.

## Nightly campaign
`scripts/fuzz_nightly.sh` runs every target (or the ones named) for hours each, one after another, under
AddressSanitizer (`--sanitizer address`, `-O`):
```sh
scripts/fuzz_nightly.sh                      # 1 hour per target (LTR_FUZZ_HOURS, or --hours 0.5, --seconds 600)
scripts/fuzz_nightly.sh --hours 3 chain_reorg pslt_frames --out /path/to/night
```
- **Corpora are kept.** Each target fuzzes `fuzz/corpus/<target>`, the directory `fuzz.sh` and the replay use,
  so what one night adds is the next night's starting point and part of `check.sh`'s regression set. It is
  not committed (tens of megabytes, and growing); `.github/workflows/fuzz-nightly.yml` carries it between
  nights in the Actions cache.
- **Crashes are kept.** Crash, timeout, leak and out-of-memory inputs go to `OUT/<target>/` (default
  `fuzz/artifacts/nightly-<UTC date>/`) under libFuzzer's names, with the log of each run. A crash ends a
  libFuzzer run, so the script starts the target again for the time left, up to `--max-crashes` (20) per
  night; a target whose stored corpus crashes while loading is not restarted (every restart would crash on
  the same input).
- `OUT/summary.tsv`: per target, the seconds, runs, executions, highest coverage, corpus size and crashes.
  The exit status is 1 if any target crashed or could not run.
- Each libFuzzer run goes through `scripts/heavy.sh`, which runs heavy jobs one at a time under one lock,
  so a campaign holds that lock for its whole length: run it when nothing else needs the machine.
- Reproduce a crash: `cd fuzz && cargo fuzz run -O <target> <OUT>/<target>/crash-…`.
- **In CI.** `.github/workflows/fuzz-nightly.yml` runs `fuzz_nightly.sh` each night on a GitHub-hosted
  `ubuntu-24.04` runner: every target for 0.25 hours (20 targets fit the 6-hour job; `hours` when run by
  hand), the corpus restored from and saved to the Actions cache, and crashes, logs and `summary.tsv` kept
  as an artifact for 30 days.

### Open: long campaigns
Ticket T-6 stays open until fuzzing runs for hours per target, every night, with the corpus kept. What
exists: the 30-minute campaign above, and the nightly CI run of 15 minutes per target. Campaigns of hours
per target need a machine to spare for them (or a longer CI budget); until they run, the depth of fuzzing
is the one measured on this page.

## Tests of the harness
`scripts/fuzz_test.sh` (run by `check.sh`) checks, without building anything, that a missing pinned
nightly (an empty `RUSTUP_HOME`) or a missing `cargo-fuzz` (a `HOME` whose `.cargo/bin` lacks it) makes
`fuzz.sh --replay` and `fuzz_nightly.sh` fail, that `LTR_SKIP_FUZZ=1` skips with the banner, and that
nonsense durations are refused. It drops an `LTR_SKIP_FUZZ` it inherits (`LTR_SKIP_FUZZ=1 scripts/check.sh`
exports it), and runs its fast cases once more with the variable exported to prove that path passes. `scripts/fuzz_test.sh --crash` also builds a throwaway cargo-fuzz workspace
in a temporary directory (one target, `crash_probe`, that panics on a marker input, built with the pinned
nightly) and requires: the replay passes over a clean corpus; it **fails** once a crashing input is added
to a temporary copy of the corpus; `fuzz_nightly.sh` finds a crash by fuzzing, keeps the input, starts
the target again and stops at `--max-crashes`; and it does not loop on a crashing corpus input. Nothing
under `fuzz/` changes.

What the harness tests show when run: `scripts/fuzz_test.sh --crash` makes 12 checks: the
missing-toolchain cases fail, the replay passes on a clean corpus and fails with the injected crashing input
(`Fuzz target exited with exit status: 77`, the panic in the log), and the nightly script keeps its two
crashes and stops. A smoke run of the nightly script, `scripts/fuzz_nightly.sh --seconds 60 asert addrman`:
`asert` 8.78 M executions, 401 edges, corpus 104; `addrman` 18,887 executions, 1,212 edges, corpus 710; no
crashes.
