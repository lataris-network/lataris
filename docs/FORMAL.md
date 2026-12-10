# Formal methods

Lataris is pre-launch and unaudited. This page records what has been **proved with tools**, under
which bounds and assumptions, and what has not. A proof here covers exactly the property and the
bounds it states, and nothing else. It does not replace the tests, the fuzzing (docs/FUZZING.md)
or an audit.

Two tools are used:

- **Kani** (bounded model checking of the Rust code itself, via CBMC): harnesses in
  `crates/ltr-primitives/src/kani_proofs.rs` and `crates/ltr-consensus/src/kani_proofs.rs`.
  A Kani harness checks *every* input within its stated bounds, not a sample. It also checks
  that no panic, arithmetic overflow, out-of-bounds index or unwinding-bound violation is
  reachable on those inputs.
- **TLA+ / TLC** (exhaustive model checking of a design model): `formal/tla/ChainSelect.tla`
  models chain selection, the UTXO flush and crash/restart. This is a model *of* the code in
  `crates/ltr-chain/src/chainstate.rs` and `crates/ltr-storage`, written by hand. TLC checks the
  model, not the Rust code.

## How to run

```sh
scripts/formal.sh          # the verified Kani harnesses, then TLC on the model and its negative controls
scripts/formal.sh kani     # Kani only (LTR_FORMAL_ALL=1: every harness, including the postponed ones)
scripts/formal.sh tla      # TLC only
```

Each job runs under `scripts/heavy.sh`, so do not start `formal.sh` itself under `heavy.sh`.
Logs go to `target/formal/`. A missing tool is an error (exit 1), never a silent skip. The tools:

- Kani 0.68.0 (CBMC 6.11.0): `cargo install --locked kani-verifier --version 0.68.0 && cargo kani setup`.
- TLC from `tla2tools.jar`, with Java (the results below used Java 25). Put the jar at
  `~/.cache/ltr-formal/tla2tools.jar`, or point `LTR_TLA2TOOLS` at it.

`formal.sh` is **not** part of `scripts/check.sh` or of CI: it is run by hand.

### Normal builds are unaffected

The harness modules are declared `#[cfg(kani)] mod kani_proofs;` in each crate's `lib.rs`. Only
`cargo kani` sets `cfg(kani)`, so `cargo build`, `cargo test` and `cargo clippy` never compile
them. Each of the two crates has a one-line `build.rs` that declares the `kani` cfg
(`cargo::rustc-check-cfg=cfg(kani)`), so the `unexpected_cfgs` lint stays quiet in normal builds.
The alternative is one entry in the workspace lint table
(`unexpected_cfgs = { level = "warn", check-cfg = ['cfg(kani)'] }`), which would replace both
build scripts; either works.

## What the Kani harnesses prove

"Bounds: none" means every value of the argument types. The proofs run on the real functions,
with the real per-network parameter table.

### Subsidy and supply (`ltr-consensus`, [SUBSIDY-1], [TX-4])

| Harness | Property | Bounds |
|---|---|---|
| `subsidy_fn_is_bounded_and_non_increasing` | `subsidy(h, initial, interval)` ≤ `initial`, and non-increasing in `h` | none: every `u32` height pair, `u64` initial, `u32` interval (0 included) |
| `subsidy_main`, `subsidy_devnet`, `subsidy_regtest` | `Params::subsidy(h)` equals the SPEC formula, written independently in the harness (0 for `1 ≤ h ≤ launch_free_blocks`, else `initial >> (h / interval)`, 0 from the 64th halving); never exceeds the initial subsidy; is 0 in the launch free period; is non-increasing after the free period | every pair of `u32` heights, on each network's real parameters |
| `total_supply_main`, `…_devnet`, `…_regtest` | `total_supply()` equals the sum over all heights `1..=u32::MAX` of what the schedule pays, counted era by era in `u128` independently of `total_supply`'s formula. It also equals the total SPEC [SUBSIDY-1] states for that network, and is ≤ `MAX_MONEY` | every era of the real parameters (see below) |

How the supply proof covers every height: the harness counts each of the 64 paying eras exactly,
removing height 0 and the free period. It checks that all 64 eras end below `u32::MAX` and that
`Params::subsidy(64 × interval) = 0`. The `subsidy_*` harnesses prove the schedule
non-increasing after the free period, so every later height also pays 0. The value used for an era
is the code's own `Params::subsidy` at the era's first paid height. The `subsidy_*` harnesses prove
that one value holds for the whole era.

Not covered: the non-increasing property across the free period. That is false by design, because
the subsidy is 0 during the free period and then full (ADR 0013). Height 0 is the genesis block,
which claims nothing ([GEN-1]).

**Stubs.** `params(net)` also builds and hashes the genesis block. SHA-256 (`sha2`) picks its
implementation with CPU-feature detection in inline assembly, which Kani cannot execute. So the
harnesses that call `params` replace `build_genesis` and `Block::hash` with stubs
(`#[kani::stub]`, `-Z stubbing`). Only `Params::genesis` and `Params::genesis_hash` differ;
every number the subsidy and supply harnesses read comes from the real table, through the real
`params` → `build` path. The genesis block is checked by the ordinary tests, not here.

### Compact targets (`ltr-consensus`, [BLK-1])

| Harness | Property | Bounds |
|---|---|---|
| `compact_decode_matches_model` | `target_from_compact` never panics, and on every `bits` equals an independent model: the exact integer `mantissa × 256^(size−3)`, `Overflow` when that needs more than 256 bits, then `Negative` when non-zero with the sign bit set, then `Zero`. So every negative and every overflowing encoding is rejected, and `Ok` is never zero | none: all 2^32 values |
| `compact_round_trip` | for every `bits` that decodes to `t`, `compact_from_target(t)` decodes to `t` again and re-encodes to itself: a decoded target has exactly one canonical encoding, and re-encoding is lossless | none: all 2^32 values |
| `compact_encode_any_target` | `compact_from_target` never panics on a non-zero target, and its encoding decodes to a non-zero `t' ≤ t` that keeps at least the top 16 bits of `t` (exact for targets of at most 16 bits) | every non-zero 256-bit target |

### Amounts (`ltr-primitives`, [TX-4])

| Harness | Property | Bounds |
|---|---|---|
| `amount_checked_add_is_exact` | `checked_add` returns the true sum, or `None` exactly when it exceeds `u64` | none |
| `amount_checked_add_of_valid_money_never_overflows` | two amounts ≤ `MAX_MONEY` always add, to their true sum | none |
| `amount_checked_sub_is_exact` | `checked_sub` returns `r` with `r + b = a` (so `r ≤ a`, valid when `a` is), or `None` exactly when `b > a` | none |
| `amount_checked_sum_is_capped_and_exact` | `checked_sum` returns the true total when it is ≤ `MAX_MONEY`, and `None` exactly when it is not | lists of 0 to 4 amounts, each any `u64` |
| `amount_from_coins_is_exact` | `from_coins` is exact or `None` on overflow | none |
| `amount_display_parse_round_trip` | `Display` never panics, and parsing its output returns the same amount | every amount ≤ `MAX_MONEY` |
| `amount_parse_never_panics_and_is_valid` | `FromStr` never panics, and every `Ok` is ≤ `MAX_MONEY` and survives Display → parse | every byte string of 0 to 11 bytes that is valid UTF-8 |
| `amount_parse_matches_decimal_model` | `FromStr` agrees with an independent decimal model (1 to 9 whole digits, an optional point with 1 to 8 digits, value ≤ `MAX_MONEY`) | every string of 0 to 11 characters over `0-9` and `.` |

`checked_add` and `checked_sub` do not cap at `MAX_MONEY` by design. The cap belongs to
`checked_sum` and `is_valid_money`, and the harnesses above state exactly that.

### CompactSize (`ltr-primitives`, [SER-1], [SER-2], [SER-4])

| Harness | Property | Bounds |
|---|---|---|
| `compact_size_decode_is_canonical` | decoding never panics, and whatever it accepts is canonical: it consumed exactly `compact_size_len(v)` bytes, and those bytes are what the encoder writes for `v` (so every non-minimal encoding is rejected) | every input of 0 to 10 bytes |
| `compact_size_rejects_non_minimal` | every `0xFD`/`0xFE`/`0xFF` prefix followed by a value that fits a shorter form is rejected with `NonMinimalCompactSize` | every value of each width |
| `compact_size_round_trip` | encode then decode returns the value and consumes exactly the encoding | none: every `u64` |
| `length_respects_cap` | `Reader::length` never panics and never returns more than its cap | every input of 0 to 10 bytes, every cap |

Ten bytes cover every `CompactSize` encoding (at most 9 bytes) plus one trailing byte.

## The TLA+ model: chain selection, flush and restart

`formal/tla/ChainSelect.tla` models:

- a world of `N` blocks above genesis. **Init picks every tree** (each block's parent is a
  lower-numbered block), **every validity assignment** and **every per-block work** in
  `1..MaxWork`, so one TLC run covers all of them;
- headers arriving (headers-first), and blocks arriving in any order, including a child before
  its parent. An invalid block is either caught on arrival (`check_block` or contextual checks:
  `store_failed`, FAILED, with descendants FAILED_CHILD) or stored and caught only when connected;
- `activate_best_chain` one step at a time: select the best candidate by most work, ties to the
  lowest `seq` (first seen); disconnect to the fork; connect toward the target; on an invalid
  block, `mark_failed` it and its known descendants, then select again; at the end, drop the
  candidates with less work than the tip and flush when `flush_every_blocks` changes are pending.
  The candidate set is maintained incrementally, as the code does: `link` on arrival, re-insertion
  on disconnect, removal on failure, `retain` at the end. It is not recomputed;
- the flush (`write_coins_in`): the UTXO changes and the best-block marker in **one** redb
  transaction; also a flush at any idle point (`utxo_snapshot`, `utxo_set_info`, shutdown);
- flat-file appends (blocks, undo data) that fsync before returning, before the index entry or
  marker that depends on them is written;
- a crash at **any** step (memory and OS cache lost), and a restart that runs `Chainstate::open`:
  the active chain from the marker back to genesis, the UTXO set on disk, the candidates rebuilt,
  then `activate_best_chain`.

The UTXO set is modelled as the set of blocks whose effects it holds. A block's effects are a
function of the block, so two UTXO sets built from genesis are equal exactly when they hold the
same blocks. That `connect_block` and `disconnect_tip` compute those effects correctly is not part
of this model. The tests and the `chain_reorg` fuzz target cover it.

Checked invariants (every reachable state):

| Invariant | Meaning |
|---|---|
| `UtxoMatchesMarker` | the UTXO set on disk is exactly the state of the chain the best-block marker names |
| `MemoryMatchesActive` | while running, the in-memory UTXO view is the state of the active chain, and the active chain is a chain from genesis |
| `NoInvalidActive` | no invalid block is ever in the active chain or in the marker's chain |
| `MarkerRecoverable` | every block of the marker's chain has its block and undo data on disk (a restart can read and undo it) |
| `FailedIsSound` | a block is marked failed only if it or an ancestor is invalid |
| `IdleIsBest` | whenever the node is idle (after every block, and after every restart's activation), its tip is the most-work fully stored valid chain, ties to the block seen first ([CHAIN-1]) |

Checked temporal properties, under weak fairness of the node's own steps and of restart:
`ActivationEnds` (`activate_best_chain` ends unless the node crashes) and `RestartHappens`. With
`IdleIsBest`, they give the restart property: after the last crash, the node comes back, its
activation ends, and it is then on the most-work valid chain.

**Negative controls.** Two broken variants must fail, which shows the invariants can fail and that
the passing run is not vacuous:

- `ChainSelect_nonatomic.cfg`: the coins and the marker in two commits (`AtomicFlush = FALSE`).
  TLC must report a violation of `UtxoMatchesMarker`: a crash between the commits leaves a UTXO
  set that no marker describes.
- `ChainSelect_nosync.cfg`: appends without fsync (`SyncedAppend = FALSE`). TLC must report a
  violation of `MarkerRecoverable`: the marker commits a chain whose bytes a crash can still lose.

### Not modelled

Pruning ([CHAIN-5]), assumeutxo snapshots and background validation ([CHAIN-6]), operator
`invalidateblock`/`reconsiderblock`, the header-chain PoW and anti-DoS presync, peers and
download scheduling, mempool, I/O errors other than a crash (a failed write is an error return in
the code, not a crash), torn writes inside redb (redb's own ACID guarantee is assumed), and the
`seq` of entries that are only headers. Chainwork is a small integer per block, not
`floor(2^256 / (target + 1))`.

## Results

**Status: partly run.** Nine Kani harnesses are verified. The others are written but have not been
run to a verdict: they are postponed, neither failed nor passed. Kani 0.68.0, CBMC 6.11.0, on an
x86-64 machine with 13 GB of memory, one job at a time (`scripts/heavy.sh`) under a memory watchdog
that stops a job below 1.5 GB free.

### Kani: verified (9 harnesses, all in `ltr-primitives`)

| Harness | Result |
|---|---|
| `amount_checked_add_is_exact` | SUCCESSFUL |
| `amount_checked_add_of_valid_money_never_overflows` | SUCCESSFUL |
| `amount_checked_sub_is_exact` | SUCCESSFUL |
| `amount_checked_sum_is_capped_and_exact` | SUCCESSFUL |
| `amount_from_coins_is_exact` | SUCCESSFUL |
| `compact_size_decode_is_canonical` | SUCCESSFUL (3.8 s) |
| `compact_size_rejects_non_minimal` | SUCCESSFUL (2.7 s) |
| `compact_size_round_trip` | SUCCESSFUL (2.9 s) |
| `length_respects_cap` | SUCCESSFUL (1.4 s) |

`scripts/formal.sh kani` runs exactly these nine by default.

### Kani: postponed

- **Amount parsing** (`amount_parse_never_panics_and_is_valid`, `amount_parse_matches_decimal_model`
  and their length-split variants `amount_parse_model_lenNN` / `amount_parse_any_lenNN`): not
  proved. `amount_parse_model_len02`, `amount_parse_model_len06` and `amount_parse_any_len06` hit
  CBMC's timeout ("CBMC timed out"); `amount_parse_model_len04` was killed for memory (exit 137,
  the watchdog); the undivided `amount_parse_matches_decimal_model` ran past 10 minutes at about
  2.9 GB before it was stopped. The parser stays covered by its unit tests, the property tests and
  the `address` fuzz target (which parses amounts), not by a proof. A possible next step: stub
  `str::from_utf8` and the digit loop, or prove the model per field width.
- **`amount_display_shape`, `amount_display_parse_round_trip_below_100`**: written, not run to a
  verdict.
- **All `ltr-consensus` harnesses** (`subsidy_*`, `total_supply_*`, `compact_decode_matches_model`,
  `compact_round_trip`, `compact_encode_any_target`): written, not run. `LTR_FORMAL_ALL=1
  scripts/formal.sh kani` runs them.

### TLA+ (TLC)

`ChainSelect.tla` with its default configuration (`ChainSelect.cfg`, which TLC reads when no other is named; the log does not print the file name): **no error found**. 326,255 states generated, 154,369
distinct states, search depth exhausted (0 left on the queue), in 17 s. The four-block
configuration, the two negative controls and the reachability witnesses are wired into
`scripts/formal.sh tla`, which runs them; their results are not recorded on this page.

## Assumptions, in one place

- Kani: the CBMC model of Rust semantics, the stated bounds, and the two genesis stubs. The
  proofs say nothing about inputs outside their bounds, though several have no bounds at all.
- TLA+: the model is a hand abstraction of `chainstate.rs` and `ltr-storage` at the time of
  writing. A change to the code does not change the model: the model must be kept in step by hand.
  redb's transactions are assumed atomic and durable (`Durability::Immediate`, which
  `write_coins_in` sets; `put_index` uses redb's default, which is also immediate), and `fsync`
  (`sync_data`) is assumed to make the bytes durable.
- Small constants: TLC checks every behaviour of the model for the constants given, not for
  larger trees.
