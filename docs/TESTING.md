# Testing

What gives confidence that the code does what `docs/SPEC.md` says, how to run each check, and which of them
run in continuous integration. Fuzzing (`docs/FUZZING.md`), the formal checks (`docs/FORMAL.md`), the timing
assessment (`docs/SIDE_CHANNELS.md`), the benchmarks (`docs/BENCHMARKS.md`) and releases (`docs/RELEASE.md`)
have pages of their own.

Heavy commands go through `scripts/heavy.sh`, which runs them one at a time (see `docs/developer-notes.md`).

| Check | Run with | In `check.sh` | Finds |
|---|---|---|---|
| Unit and integration tests | `cargo test --workspace --locked` | yes | Code that does not do what its tests say |
| Consensus vectors and the Python reference | `python3 -I scripts/vectors/rules_check.py` and the other `scripts/vectors/*_ref.py --check` | yes | Rust and an independent implementation written from the SPEC disagreeing on a vector |
| Traceability | `python3 -I scripts/trace.py` | yes | A SPEC rule with no Rust test, or a consensus rule with no Python check |
| Differential walk | `scripts/diff.sh [FIRST LAST STEPS]` | 3 seeds × 300 steps | Rust and the Python reference disagreeing on a block's verdict or on the tip after it |
| Chaos devnet | `python3 -I scripts/chaos.py --minutes 20` | 4 nodes, 3 minutes or until every fault ran once | Nodes that stop agreeing, ban each other, crash or stall under kills, partitions, churn, full disks, damaged files and hostile peers |
| Fuzzing | `scripts/fuzz.sh`, `scripts/fuzz_nightly.sh` | every corpus input replayed once | Decoders and P2P handlers that crash, hang or disagree with their oracle |
| Web apps and SDKs | `pnpm -r run typecheck`, `pnpm -r run test`, `pnpm -r --if-present run e2e` | yes | Broken pages, flows and SDK behaviour, in a real browser against real services |
| Coverage | `scripts/coverage.sh` | no (a separate instrumented build) | Consensus code no test runs; fails under the floors |
| Mutation testing | `scripts/mutants.sh [CRATE…]` | no (hours) | Code whose behaviour no test pins down |
| Formal methods | `scripts/formal.sh` | no | Arithmetic and decoding properties (Kani), chain selection across restarts (TLA+) |
| Reproducible builds | `scripts/repro.sh`, `scripts/repro_containers.sh`, `scripts/repro_release.sh` | no (release builds) | Anything of the build machine or build system in the release |
| Release verification | `scripts/release.sh --verify DIR` | its tests (`scripts/release_test.sh`) | A release whose files or signatures do not hold |
| Pool rehearsal | `python3 -I scripts/p2pool_rehearsal.py` | no (release build, minutes) | A pool without an operator that does not agree again after a split, a restart or a kill, stays idle, or pays a unit too much or too little |
| Block propagation | `python3 -I scripts/propagation.py` | no (release build, minutes) | Slow block relay; stale rate by hash share, under latency and loss |
| Tooling tests | `scripts/fuzz_test.sh`, `scripts/release_test.sh`, `python3 -I scripts/assurance_test.py` | yes | The harnesses themselves passing when they should fail |

## The quality gate
`scripts/check.sh` is what a change must pass before it is merged:

```sh
scripts/check.sh            # everything below that is marked "in check.sh"
scripts/check.sh --quick    # rustfmt and clippy -D warnings only
```

It runs, in order: rustfmt; clippy with `-D warnings`; the workspace tests; the consensus vectors and the Python
reference; traceability; the differential walk; the chaos devnet; the web apps (typecheck, unit tests, builds,
Playwright) and the SDKs; the desktop app (its own Cargo workspace: rustfmt, clippy, tests); the devnet scripts
(syntax, shellcheck, the compose file); the fuzz corpus replay; the tooling tests; the LIP index, the status
probe tests and the address vectors; cargo-deny and cargo-audit for every `Cargo.lock`; and `pnpm audit` of the
production dependencies. It ends with `check.sh: ALL GREEN`.

It needs the toolchains of `docs/build-linux.md`, Playwright's Chromium, the pinned nightly and `cargo-fuzz` for
the replay (`LTR_SKIP_FUZZ=1` skips it, and the last line then says so), and `cargo-deny` and `cargo-audit`.

## Continuous integration
`.github/workflows/check.yml` runs on every push and pull request, on GitHub-hosted runners. Every action is
pinned by commit SHA, and the workflows read the repository only (`permissions: contents: read`).

| Job | Runner | What |
|---|---|---|
| `rust` | ubuntu-24.04 | `scripts/check.sh --quick` (rustfmt, clippy `-D warnings`), `cargo test --workspace --locked`, the browser wallet core on `wasm32-unknown-unknown` and `ltr-p2p` without the node (`scripts/wasm_check.sh`, ADR 0021), the consensus vectors and traceability, the differential walk, the tooling tests, the LIP index, status probe and address vectors, the devnet scripts |
| `web` | ubuntu-24.04 | `pnpm install --frozen-lockfile`, the TypeScript SDK built, typecheck and unit tests of every app and package, the builds, then the Playwright suites of the wallet, the explorer, the point of sale and the website against debug builds of `latarisd`, `ltr-walletd` and `ltr-explorer` |
| `sdk` | ubuntu-24.04 | the TypeScript SDK's tests, the Python SDK's tests in a virtual environment, the Rust SDK's tests |
| `desktop` | ubuntu-24.04 | the desktop app (`apps/desktop/src-tauri`): its screen built, rustfmt, clippy `-D warnings`, tests |
| `android` | ubuntu-24.04 | the Android app (`apps/mobile/src-tauri`, its own Cargo workspace) on the pinned toolchain (Temurin 21.0.13, Android command-line tools with the download's SHA-256 checked, platform `android-37.0`, build-tools 36.0.0, NDK 27.1.12297006, the Rust targets `aarch64-linux-android` and `x86_64-linux-android`): the web wallet's dist built (the app embeds it), rustfmt, clippy `-D warnings` on the host (the swap end-to-end test, which does not run here, included) and on both Android targets, the crate's tests, both APKs built and debug-signed (`apps/mobile/scripts/build-apk.sh`), each checked by `apps/mobile/scripts/check-apk.sh` (signature, 16 KB zip and ELF alignment, permissions, `allowBackup`, not debuggable, no smoke override or local-network permission in a release build); the APKs and their `SHA256SUMS` kept as the `android-apks` artifact |
| `supply-chain` | ubuntu-24.04 | cargo-deny for the workspace and the desktop app, cargo-audit for every `Cargo.lock`, `pnpm audit --prod --audit-level high` |
| `macos` | macos-15 | build of every target of the workspace and its tests; the desktop app's build and clippy `-D warnings` |
| `macos-smoke` | macos-15 | the desktop app built as an `.app` (its `Info.plist` declaring `lataris:` links, the CPU miner in it), opened on regtest; its node and wallet service checked, one payment with the bundled `ltr-wallet-cli`, then quit (`apps/desktop/scripts/smoke.mjs`) |
| `windows` | windows-2025 | the workspace with MSVC, in four jobs side by side, each the build of every target of its packages and their tests: consensus, chain, node and mining (it also times RandomX, JIT in light mode); P2P, RPC, the light client and `latarisd`; the wallet; swaps and services. Every workspace member is in exactly one of the four lists (`scripts/assurance_test.py` fails otherwise) |
| `windows-desktop` | windows-2025 | the desktop app (`apps/desktop/src-tauri`): its screen built, clippy `-D warnings`, tests |
| `windows-package` | ubuntu-24.04 | the Windows program zip and the desktop app's installer, cross-built with MinGW-w64 and NSIS by the release's own scripts (`release_build_windows`, `release_windows_zip`, `bundle-windows.sh`), with the DLL gate and the installed-files check; Ubuntu's tools, not the pinned image's, so a test of the packaging, not a release |
| `windows-smoke` | windows-2025 | that installer installed silently (`/S`) per user, `lataris:` links registered under HKCU and no miner in the installation; the app opened on its first-run screen with no settings and taken through it twice (the default data folder as it is, with the node and the wallet service checked in it, then a typed `C:\...` path), on regtest; the miner's zip given to the app through the same path as "Choose ltr-miner.exe", a wrong file refused, and a regtest block mined with the accepted copy; one payment with the installed `ltr-wallet-cli`, the wallet window driven by Playwright over WebView2's debugging port (`connectOverCDP`); then closed and uninstalled (`apps/desktop/scripts/smoke.mjs`, which refuses to run unless `CI` is set: it deletes the app's real settings and data folder) |

Other workflows:

| Workflow | When | What |
|---|---|---|
| `repro.yml` | weekly, on `v*` tags, by hand | the reproducible-build checks below; reports kept as artifacts |
| `rehearsal.yml` | weekly, on `v*` tags, by hand | jobs kept off every push for their length: `staging` (`contrib/deploy/staging/staging.sh up`, the smoke test `scripts/staging_smoke.sh` with every step, `down`, then `seed-memory.sh`: 200 peers and 30,000 blocks against a seed under a 4 GB limit); `devnet` (`devnet/up.sh --build`, `devnet/devnet.py check`, `devnet/down.sh`, with the miner in fast mode on four threads: the genesis difficulty expects about 2,000 hashes a second, and light mode would take most of the check's three hours to reach maturity); `pool` (the pool rehearsal below); `browsers` (the website's and the wallet's Playwright suites on Firefox, then WebKit); `browser-wallet` (the browser wallet's Playwright suite on Chromium, on a regtest build of its WebAssembly core); `android-smoke` (the Android app's emulator smoke, `apps/mobile/scripts/smoke.mjs`: KVM enabled on the runner, the pinned Android toolchain of the `android` job, debug builds of `latarisd` and `ltr-walletd`, the release code's and the smoke build's x86_64 APKs, the x86_64 emulator on the 16 KB-page Android 17 image, 60 minutes at most). The logs of a failed run are kept as artifacts (`staging-logs`, `devnet-logs`, `pool-rehearsal`, `playwright-browsers`, `playwright-browser-wallet`, `android-smoke`) |
| `fuzz-nightly.yml` | each night, by hand | `scripts/fuzz_nightly.sh`, the corpus carried between nights in the Actions cache, crashes and logs kept as artifacts |
| `release-desktop.yml` | on `v*` tags, by hand on a `v*` tag | the desktop app's macOS installers (`.dmg` and zipped `.app`, Apple silicon and Intel) with `SHA256SUMS.macos`, unsigned unless the Apple secrets are configured (`docs/RELEASE.md`, "macOS"); the Linux and Windows files come from `scripts/release.sh --in-image` |

### Not in CI
Run by `scripts/check.sh` on a contributor's machine but not on every push: the chaos devnet (several nodes for
several minutes, too slow and too timing-dependent for a shared runner) and the fuzz targets replay (it needs
the pinned nightly and cargo-fuzz; `fuzz-nightly.yml` fuzzes every target each night instead). Coverage,
mutation testing and the formal checks are not part of `check.sh` and run by hand.

The Android emulator smoke (`apps/mobile/scripts/smoke.mjs`, docs/ANDROID.md) is not in `check.yml`: it needs the main
workspace's debug binaries, a second, smoke-feature build of the app and a KVM emulator on the 16 KB-page
Android 17 image (a system-image download of about a gigabyte), which do not fit the `android` job's budget. It runs in
`rehearsal.yml` (the `android-smoke` job, above), weekly, on `v*` tags and by hand; that job is new and its first runs
on a hosted runner are still to be seen. On a contributor's machine it stays a local, one-at-a-time job
(`scripts/heavy.sh node apps/mobile/scripts/smoke.mjs`), which needs about 7 GB free.

`scripts/assurance_test.py` fails when a step of `check.sh` is neither named in `check.yml` nor in the paragraph
above, so this list cannot fall behind.
It also fails when a workspace member is in none, or in two, of the `windows` job's package
lists, so a new crate cannot go untested on Windows.

### Other browsers
`check.yml` runs the Playwright suites on Chromium. `rehearsal.yml`'s `browsers` job runs the website's and the
desktop-mode wallet's on Firefox and on WebKit, one engine per run (each starts a chain of its own), by setting
`LTR_E2E_ENGINE=firefox` or `webkit` for `playwright.config.ts`; unset, nothing changes. On those two engines a
failed test is tried again, twice at most (`retries: 2`; Playwright reports one that then passes as flaky), and the
first retry is traced; on Chromium nothing is retried. What does not run on
an engine is left out in the configs, with its reason: the PWA install checks (`pwa.spec.ts` in both apps) run
on Chromium only, as they test Chromium's installability through its own profile and DevTools protocol, and
Playwright's Firefox has no mobile emulation (`isMobile`), so the phone projects run on Chromium and WebKit
(an iPhone 15) only. The browser wallet's suite (`apps/wallet-web/e2e-browser`, the wasm core) runs
on Chromium in a job of its own, `browser-wallet`, in the same workflow (alone by hand: `only=browser-wallet`).

On Firefox the wallet suite makes its browser contexts through the harness (`newContext`, or `guardContext` for
the `page` fixture's), and each website spec that runs axe guards its context (`e2e/aria-guard.ts`): Firefox's
content process crashes (SIGSEGV in `Element::GetAttrAssociatedElementsForBindings`; stock Firefox 153 ESR and 162
and Playwright's Firefox 159) once an element's `ariaLabelledByElements` has been read from two script worlds, here
Playwright's isolated world and then axe or Playwright in the page's own world. Neither app reads that getter. The
guard hides the `aria…Elements` getters from the page's world on Firefox, and the axe helpers fail with a message on
a Firefox context that lacks it.

```sh
pnpm --filter @ltr/wallet-web exec playwright install --with-deps firefox webkit   # once
LTR_E2E_ENGINE=firefox pnpm --filter @ltr/website run e2e                          # or webkit; the wallet the same
```

## Unit and integration tests
Unit tests sit beside the code they test (`#[cfg(test)] mod tests`, or a `*_tests.rs` file next to a large
module). Integration tests are in each crate's `tests/` directory: `crates/ltr-chain/tests` (chainstate and the
rule vectors), `crates/ltr-p2p/tests`, `crates/ltr-wallet/tests`, and the programs' own (`bins/*/tests`), which
start real processes on regtest through the harness in `tests/functional`. Tests that cover a SPEC rule say so
with a `// covers: [RULE-N]` comment, which `scripts/trace.py` reads.

## Consensus vectors and the Python reference
`testdata/consensus/rules.json` holds valid and invalid blocks and addresses for every consensus rule;
`crates/ltr-chain/tests/rule_vectors.rs` replays them and requires both a valid and an invalid vector per rule.
`savings_heights.json` holds spends of savings outputs below, at and above an activation height (a test's number,
not a proposal) on every network's genesis; `crates/ltr-chain/tests/savings_height_vectors.rs` replays it.
`testdata/` also holds the primitive encodings, ASERT and subsidy schedules, the ACVP cases of ML-DSA-65,
ML-KEM-768 and SLH-DSA, the P2P handshake, compact-block and filter vectors, and the wallet's derivation,
message and rescue vectors.

`scripts/vectors/` is a second implementation in plain Python, written from the SPEC alone and sharing no code
with the node: `rules_check.py` judges every block of `rules.json`, and every spend of `savings_heights.json`, and must reach the
Rust verdict and tip;
`mldsa_ref.py` is an ML-DSA-65 verifier written from FIPS 204, checked against the ACVP cases; the other
`*_ref.py` files check the encodings, addresses, transport, filters, compact blocks and wallet formats.

## Traceability
`scripts/trace.py` matches every `**[RULE-N]**` of the SPEC with the Rust tests that name it, the Python
reference's checks and the negative vectors, and writes the table to `docs/TRACEABILITY.md`
(`python3 -I scripts/trace.py --write`). It fails when a rule has no Rust test, when a consensus rule has no
Python check and is not listed as a known gap, or when the table is out of date. The one consensus rule checked
by Rust alone is [SER-6] (canonical re-encoding), covered by round-trip tests.

## Differential walk
`crates/ltr-chain/examples/diff_vectors.rs` walks a seeded random chain on regtest. Each step is a valid block on
the tip with payments between four keys (some outputs are reserved lock versions, and some are policy-tree
roots, version 5, that the walk holds no leaf of); the same block with one of 27 mutations (a coinbase claiming one unit
too much, a wrong height or witness, a time at the median or in the future, wrong bits, a bad merkle or witness
root, an overspend, a double spend, a missing, immature or spent input, an empty, wrong-key or flipped
signature, a duplicate or reordered transaction, lock times, odd lock versions and programs, a flipped, cut or
extended byte, a policy-tree output spent with an empty witness, [PT-LEAF]); or a block of a side branch from 1 to 4 blocks back, which overtakes the active chain when it
is longer and may carry a bad block found only when the branch is connected.

The Rust chainstate's verdict is recorded for every step, and `rules_check.py` must reach the same verdict (the
same rule, for a refused block) and the same tip after it.

```sh
scripts/diff.sh              # seeds 1 to 3, 300 steps each (what check.sh and CI run)
scripts/diff.sh 1 200 2000   # seeds 1 to 200, 2,000 steps each
```

## Chaos devnet
`scripts/chaos.py` runs N regtest nodes (each connected to the two before it) and a wallet service on the first,
and in each round injects one fault while the nodes mine and the wallet pays:

| Fault | What |
|---|---|
| isolate | 1 to N−2 nodes drop off the network; both sides mine |
| kill | `kill -9` of a node, restarted later |
| restart | a clean stop and start |
| churn | every node drops one connection |
| diskfull | a node restarted with its file size capped just above its biggest file (`RLIMIT_FSIZE`), so its writes soon fail as on a full disk |
| corrupt | a node stopped cleanly, 1 to 8 bytes flipped in one of its block or undo files or in `chain.redb`, then started |
| tornwrite | a node stopped cleanly, the last record of its newest block or undo file cut inside it, then started |
| byzantine | a peer driven by the harness sends one of: a header with bad proof of work, one with the wrong difficulty, headers that are not a chain, too many headers, a block that does not decode, a block that breaks a consensus rule |

After each round the harness heals the network and requires, within 120 s: one tip on every node; the same UTXO
set (`gettxoutsetinfo` `hash_serialized`); no bans other than the hostile peers'; no process that died except
those it killed, nodes that stopped cleanly on their failed write, and damaged nodes that refused cleanly; no
panic in any log. A damaged node must either **refuse** (stop with an error and no panic, or return an error
for the damaged block; it is then wiped and syncs again) or **recover** (the same tip, the same UTXO set, and
every block of its chain byte for byte the one node 0 has). Anything else, such as a block served with other
bytes, a hang, a stop on a signal or a node on its own tip, is a violation. A hostile peer must be disconnected
and banned within 10 s ([P2P-10]), and its next connection closed before the handshake.

`--network devnet` runs the devnet's rules instead: 30-second blocks at real difficulty mined by `ltr-miner`
processes, with every block's `bits` checked against an ASERT implementation written from the SPEC
(`assurance_test.py` checks it against the devnet vectors of `testdata/consensus/consensus.json`).

```sh
python3 -I scripts/chaos.py --minutes 20                    # 5 nodes, every fault
python3 -I scripts/chaos.py --minutes 3 --nodes 4 --seed 1 --each-fault-once --corrupt-files flat   # as check.sh
python3 -I scripts/chaos.py --network devnet --miner-bin target/release/ltr-miner --minutes 10
```

`check.sh` passes `--each-fault-once`, so every fault runs at least once whatever the seed, and
`--corrupt-files flat`, which damages block and undo files only. A run without it also flips bytes in
`chain.redb`, which the storage integrity checks of [CHAIN-7] detect. The report is `target/chaos/report.json`.

## Fuzzing
Coverage-guided fuzzing with cargo-fuzz (libFuzzer and AddressSanitizer) of every decoder and P2P message, each
target with an oracle (a round trip, or agreement with a second implementation). `docs/FUZZING.md` lists the
targets.

```sh
scripts/fuzz.sh                    # 60 s per target
scripts/fuzz.sh --replay           # every input of every corpus once (check.sh)
scripts/fuzz_nightly.sh --hours 1  # long runs, corpus kept between nights
```

## Web apps and SDKs
Every app under `apps/` and the TypeScript SDK have a typecheck (`tsc --noEmit`) and unit tests (Vitest). The
wallet, the explorer, the point of sale and the website have Playwright suites in their `e2e/` directories:
the wallet's, explorer's and point of sale's start a regtest node and the services they need from
`target/debug`, so build those first.

```sh
pnpm install --frozen-lockfile
pnpm -r --filter "./packages/*" --if-present run build     # the apps import the SDK's dist
pnpm -r run typecheck
pnpm -r run test
scripts/heavy.sh cargo build --locked -p latarisd -p ltr-walletd -p ltr-explorer
pnpm -r --filter "./apps/*" --if-present run build
pnpm --filter @ltr/wallet-web exec playwright install chromium   # once
pnpm -r --filter "./apps/*" --if-present run e2e
```

The Python SDK uses the standard library only:
`(cd packages/sdk-python && python3 -I -m unittest discover -s tests -t . -q)`. The Rust SDK is a member of the
Cargo workspace (`cargo test -p lataris-sdk`).

## Coverage
`scripts/coverage.sh` runs the workspace's tests under `cargo llvm-cov` (it needs `cargo-llvm-cov` and the
`llvm-tools` component) and writes `target/coverage/html`. `scripts/coverage_floor.py` then requires a minimum
line coverage of the crates that decide consensus (`ltr-crypto`, `ltr-primitives`, `ltr-consensus`,
`ltr-chain`), set a little under the measured value so that new untested consensus code fails.

## Mutation testing
`scripts/mutants.sh [CRATE…]` runs `cargo-mutants` on one crate at a time (default `ltr-primitives`,
`ltr-consensus` and `ltr-chain`): each mutant is a small change to the code (an operator, a constant, a function
returning a default), and the crate's tests must fail on it. A mutant they miss is behaviour no test pins down;
each is either killed with a new test or explained as a change of no behaviour (for example an equivalent
operator) or one that makes a loop never end. Tests added this way sit in `crates/ltr-consensus` under the
heading "boundaries found by mutation testing". Results are in `target/mutants/<crate>/mutants.out/`. A crate
takes hours.

## Formal methods
`scripts/formal.sh` runs the Kani proof harnesses (checked arithmetic on amounts, CompactSize decoding, the
subsidy and supply schedule, compact targets) and model-checks the TLA+ specification of chain selection, flush
and restart (`formal/tla/`) with TLC, including negative controls that must fail. What each proves, what is
assumed and how to install the tools: `docs/FORMAL.md`.

## Reproducible builds
`scripts/repro.sh [COMMIT]` builds one commit twice, in two directories with different paths, from
`git archive`, and compares the SHA-256 of every release binary. It shows that nothing of the build directory
reaches the binaries on one machine. As in a release, the pay page that `ltr-walletd` embeds is built first
(`docs/PAY.md`, "The page's files"), in each directory, so Node.js and pnpm are needed; a program without the page
fails the check. How releases are built and signed: `docs/RELEASE.md`.

### Two distributions
`scripts/repro_containers.sh [COMMIT]` builds the same commit in two containers with different base images
(default `debian:bookworm` and `ubuntu:24.04`), each with its distribution's glibc, binutils and linker, the Rust
toolchain of `rust-toolchain.toml`, and the same C and C++ compiler: Debian 12's GCC 12.2.0-14+deb12u1, unpacked
from its packages (by SHA-256, from `snapshot.debian.org`) into both. It compiles RandomX's C++ and `ring`'s C and
links the programs, so only the distribution differs. The pay page is built once, on this machine (Node.js and pnpm are
needed), and embedded by both. The two sets of binaries are **not byte for byte the
same**: each distribution's glibc brings its own start-up objects (Ubuntu's carry `endbr64` and a longer `.init`),
which move everything after them, so the offset tables in `.rodata`, the addresses in `.text` and `.symtab` and
the build ID differ. What the job requires of every binary that differs is that it is the same build laid out
differently: the same sections; the same compilers in `.comment`, the same symbol names and interpreter, byte for
byte; and `.text`, `.rodata`, `.data`, `.data.rel.ro`, `.gcc_except_table` and `.tdata` of the same size. A
different compiler or different flags (as with each distribution's own g++ before the compiler was pinned, which
differed in `.comment` and in size) fail it. It does not show that the bytes of `.text` are the same: that is
what the pinned image, below, shows, and the release is reproducible together with its build image. For a binary
that fails, the report lists the ELF sections that differ, each side's `.comment`, the newest glibc symbol each
needs, and diffoscope's output when diffoscope is installed. The report is `target/repro-containers/report.txt`.

### One pinned image
`contrib/build-image/Dockerfile` is the build system that independent builders share. It pins the base image by
digest, the Debian packages from `snapshot.debian.org` at exact versions (the C toolchain included),
`rustup-init` by its SHA-256 and the toolchain of `rust-toolchain.toml`, Node.js and pnpm, the desktop app's
build dependencies and installer tools, `SOURCE_DATE_EPOCH`, the locale and the time zone
(`contrib/build-image/README.md`).

`scripts/repro_containers.sh --pinned [COMMIT]` builds the image of the commit's own Dockerfile, then builds the
commit, the pay page first, in two containers of it that differ in user ID, source and work paths and host name, each
with the network off after `cargo fetch --locked` and `pnpm fetch --frozen-lockfile`, and requires every binary to be
identical. The report is
`target/repro-pinned/report.txt`.

### The whole release in the pinned image
`scripts/repro_release.sh [COMMIT]` builds the whole release twice with `scripts/release.sh --in-image`, from empty
work directories mounted at different paths and with different host names (the Windows files are built from one
fixed directory, `/lataris-windows`, in both: docs/RELEASE.md, "What makes the bytes repeatable"), and compares every file: the program
tarball, the point of sale, the Windows program zip, the `.deb`, the AppImage, the Windows installer, the SBOM,
`latest.json` and `SHA256SUMS`. The report is `target/repro-release/report.txt`. What it cannot show on its own is
that another machine gets the same bytes: that takes two builders comparing their `SHA256SUMS`
(`contrib/build-image/README.md`). The macOS installers are built by `release-desktop.yml` on GitHub's runners
and are not covered; `SHA256SUMS.macos` and its signatures vouch for them.

### RandomX in the pinned toolchain (targeted, 2026-12-11)
The vendored RandomX (`crates/ltr-randomx`, ADR 0022) brings C++ into the release. A targeted check, short of a whole
release built twice: the pinned image of this commit's base with the C++ compilers `contrib/build-image/Dockerfile`
now adds (Debian g++ 12.2.0-14+deb12u1, MinGW-w64 g++ 12-win32, from the same snapshot), building `ltr-randomx`'s
static library and its `rx_bench` program for `x86_64-unknown-linux-gnu` and `x86_64-pc-windows-gnu` twice, from
source mounted at two different paths, with no network. All four files were byte for byte the same in both builds,
and the Windows program imports only Windows' own DLLs (`ADVAPI32`, `KERNEL32`, `msvcrt`, `ntdll`,
`api-ms-win-core-synch`): the C++ runtime is linked statically. The whole release has not yet been rebuilt twice
with RandomX in it (`scripts/repro_release.sh`), and the image itself must be rebuilt for the new packages.

## Block propagation
`scripts/propagation.py` measures block relay with real ML-DSA payments: regtest nodes linked in pairs through
proxies that add continental latency and pace each direction to a bandwidth (ADR 0011). Options: `--nodes N`
(2 to 12, spread over EU, US and AS), `--loss P` (each TCP segment delayed as a lost one would be, by fast
retransmit or the retransmission timeout), `--shares 40,30,20,10` (hash-rate shares per node, for a stale rate
weighted by work). It reports the delay to each node and the stale rate at 60, 150 and 600 s blocks. It does not
model TCP's congestion window after a loss, so throughput under loss is overstated.

## Pool rehearsal
`scripts/p2pool_rehearsal.py` runs the pool without an operator (`docs/P2POOL.md`) on regtest with the programs
themselves: three sites, each a node and `ltr-miner --p2pool` in light mode with one thread, linked for both chains
through proxies that delay every byte by 10 to 60 ms and can be cut, and a wallet service with the keys of all payouts.
On regtest two hashes find a block, so a proxy between each miner and its node gives it no work for a random time after
every new block, 3 seconds on average (`--pace`); the programs are the released ones and know nothing of it.

| Step | What has to hold |
|---|---|
| together | Two miners join the first one's share chain; every coinbase of the last ten blocks pays all three |
| payments | Somebody else finds 100 blocks at once; payouts older than those are spent, and the pool's next blocks pay the fees out |
| split | One site is cut off for 12 blocks; both sides go on, and after the link heals there is one main chain and one share chain |
| restarts | A miner goes on from the share its file ends at; it stops working when its node goes and starts when it is back |
| kills | The same after `kill -9` at any moment, four times, the last time with the share file cut inside its last record; then the node |
| anew | A miner without its share chain loads it from the others |
| the end | Every miner ends within its time. 100 blocks later the three nodes hold the same coins, and the wallet holds exactly what the coinbases paid and it did not spend |

After every step the script adds up the main chain itself: each coinbase pays 50 LTR and its block's fees to the unit, and
nobody but the pool's miners. Beside the steps runs a site whose network stands still, with a share in its file from a time
when its clock was a day ahead: its miner has to leave that share out after two minutes, keep the file and mine.

```sh
cargo build --release --locked -p latarisd -p ltr-miner -p ltr-walletd
python3 -I scripts/p2pool_rehearsal.py                                  # 4 to 6 minutes, 2 GB of memory
python3 -I scripts/p2pool_rehearsal.py --sites 4 --rounds 3 --seed 7    # 11 minutes: the steps from split to anew three times
```

The report with the times, `report.json`, and the logs of all programs are in `target/p2pool-rehearsal/` (`--dir`).
`rehearsal.yml` runs the first line weekly.

## Tooling tests
The harnesses have tests of their own, so a harness that passes when it should fail is caught:
`scripts/fuzz_test.sh` (the fuzz scripts), `scripts/release_test.sh` (release packing and `--verify` with
throwaway keys) and `scripts/assurance_test.py` (the SBOM merge, the chaos harness's faults and judgements, the
propagation model, the pool rehearsal's sums, links and pace, the reproducible-build scripts against a fake docker, and the gate configuration above).
