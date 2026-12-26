# Security map

This is the starting point for anyone reading Lataris for security problems: contributors, reviewers and
researchers. It names the areas that matter most, the questions we most want answered, and where untrusted
input enters. Lataris is open source and anyone is welcome to read it and report what they find
([SECURITY.md](../SECURITY.md)). The main network has been live since 2026-12-14, and its coins may have
value to people. The testnet's coins have none.

## 1. What this covers
Lataris is a UTXO chain written from scratch in Rust. Blocks carry proof of work (RandomX-LTR; the block id is
SHA-256d of the header), nodes follow the chain with the most work, and witnesses are kept out of the transaction id ([TX-1]). Signatures
are ML-DSA-65 (FIPS 204), and the encrypted peer-to-peer transport uses a hybrid ML-KEM-768 and X25519 key
exchange.
`docs/ARCHITECTURE.md` describes the components. `docs/SPEC.md` is the normative protocol, with every
rule numbered (`[TX-3]`, `[BLK-10]`, …), and the code cites those numbers.

Read a fixed commit: note `git rev-parse HEAD` first. Every crate and binary of the workspace forbids
unsafe code except two crates that deny it and allow it per module by name, otherwise with the workspace's
lints: `crates/ltr-windows`, a small Windows-only crate that calls the operating system, and
`crates/ltr-randomx` (its module `sys`, the FFI to the RandomX C++ code). The desktop app
(`apps/desktop/src-tauri`, a Cargo workspace of its own) makes `libc` calls: signals to the programs it
runs, the parent-death signal, and the effective user and group ids.

## 2. Scope and priorities

| Priority | Area | Code | What a flaw would cost |
|---|---|---|---|
| 1 | Consensus | `crates/ltr-primitives` (encodings, ids, sighash, addresses), `crates/ltr-consensus` (validation, ASERT, proof of work), `crates/ltr-chain` (chainstate, UTXO cache, undo data, reorgs, crash recovery), `crates/ltr-storage` | Chain splits between implementations, inflation, theft through a validation gap |
| 1 | Proof of work: RandomX-LTR (ADR 0022) | `crates/ltr-randomx` (the C shim `src/shim.cpp`, the FFI and owning handles in `src/sys.rs`, the only `unsafe` outside `ltr-windows`; `build.rs` flags; the engine's cache manager), the one-line vendor diff (`VENDOR.md`), version 2's changes from version 1 in the vendored reference code, the key schedule and reorganisations across epochs ([POW-2]; `crates/ltr-consensus/src/seed.rs`, `crates/ltr-chain/src/chainstate/seeds.rs`), the DoS paths ([P2P-19] sampling, [P2P-30] budgets), the light client's sampling (`crates/ltr-light/src/powcheck.rs`), static linking with W^X | A JIT or FFI fault that splits the chain or corrupts memory; a schedule ambiguity; a node or light client tricked or stalled by forged headers. |
| 1 | Cryptography and its use | `crates/ltr-crypto` (ML-DSA and ML-KEM wrappers, strict decoding, context strings, tagged hashes, merkle tree), `crates/ltr-p2p/src/transport.rs` (handshake, HKDF, AEAD framing, rekeying), `crates/ltr-p2p/src/identity.rs` (pinned-peer authentication, [P2P-16]) | Forged spends, a readable or forgeable P2P session |
| 2 | Wallet | `crates/ltr-wallet` (BIP39 seed, hardened derivation into ML-DSA seeds, Argon2id + XChaCha20-Poly1305 wallet file, PSLT offline signing, coin selection), `bins/ltr-walletd` (local service, web sessions, CSRF, Host and Origin checks), `apps/wallet-web` | Loss of keys or coins, a web page on another origin spending the wallet |
| 2 | Denial of service and eclipse | `crates/ltr-p2p` (wire decoding, `handler.rs`, address manager, bans, anchors, read budget), `crates/ltr-mempool` (policy, package limits, RBF, eviction) | Nodes crashed, stalled or cut off from honest peers |
| 2 | Public services | `bins/ltr-explorer` (internet-facing behind Caddy and Cloudflare; with `--wallet-api` it also serves the browser wallet and broadcasts transactions with a node login of role `wallet`), `apps/explorer-web` | Wrong chain data shown to many users; a transaction relay or a node login abused; the service stalled by requests |
| 3 | Local interfaces | `crates/ltr-rpc` (JSON-RPC, REST, SSE; cookie authentication; loopback by default, another address needs `--allow-nonloopback-rpc`), `bins/latarisd`, `bins/ltr-miner` | Local privilege problems |

Out of scope, but please record what you rely on:
- The internals of third-party crates. The cryptographic ones are `ml-dsa` 0.1.x (RustCrypto, pre-1.0),
  `ml-kem` 0.3, `chacha20poly1305` 0.11, `x25519-dalek` 3, `hkdf` 0.13, `argon2` 0.6, `sha2` 0.11 and `hmac`
  0.13. `fips204` 0.5 is used only in differential tests. Storage is `redb` 5. Exact versions are in
  `Cargo.lock`.
- The devnet scripts and Docker files (`devnet/`), and the benchmarks.

Size, in lines of Rust under `src/`:

| Crate | Lines | Crate | Lines |
|---|---|---|---|
| ltr-wallet | 17,954 | ltr-light | 11,767 |
| ltr-p2p | 12,230 | ltr-explorer | 8,793 |
| ltr-walletd | 7,662 | ltr-rpc | 7,269 |
| ltr-consensus | 6,103 | ltr-chain | 4,492 |
| ltr-primitives | 3,554 | ltr-mempool | 3,066 |
| ltr-storage | 2,939 | ltr-node | 2,891 |
| ltr-miner | 2,782 | latarisd | 2,663 |
| ltr-crypto | 1,830 | ltr-randomx | 1,004 |

The web apps `apps/wallet-web` and `apps/explorer-web` add about 22,500 lines of TypeScript, without tests and
translations.

## 3. Questions we most want answered
1. **Can two implementations that follow SPEC disagree on whether a block is valid?** Look for ambiguous
   wording, and for code that is stricter or looser than the text. `testdata/consensus/rules.json` and
   `scripts/vectors/` show how we read the spec. A second reading of it is the most valuable thing a
   reader can give.
2. **Does any decoder accept two encodings of one value**, or anything that re-encodes differently? Look at
   transactions, blocks, P2P messages and on-disk records (SPEC [SER-1]–[SER-6]).
3. **Is the sighash ([SIG-1]–[SIG-4]) complete?** Can a signature be replayed on another input, another
   transaction or another network? And is the ML-DSA usage right: pure mode, the context strings, strict
   decoding, hedged signing?
4. **Are the chainstate's reorgs and crash recovery correct** in every order: undo data, the flush marker,
   invalid-block marking and reconsideration?
5. **Can a peer cost a node much more than it costs the peer?** Look at memory per peer ([P2P-11]), orphans,
   headers spam, signature verification (`ltr_consensus::sigcache`), the address manager, and the v2 handshake.
6. **Is the v2 transport sound?** Look at the transcript binding, nonce and rekey handling, the v1 fallback
   ([P2P-14]), and the claims of pinned-peer authentication ([P2P-16]): an attacker in the middle is
   refused, and the node reveals its identity only to someone who already knows its fingerprint.
7. **Wallet:** are hardened-only derivation (ADR 0008), the Argon2id parameters, the wallet-file format, the
   PSLT format and the web session model (sign-in link, CSRF token, Origin and Host checks) right?

## 4. Where untrusted input enters
| Input | Entry point | Then |
|---|---|---|
| P2P socket | `ltr-p2p/src/io.rs` (`negotiate`, read loop) | `transport.rs` (v2 handshake and packets) → `wire.rs` (`parse_header`, `Message::decode`) → `handler.rs` (`on_message`) |
| Blocks and transactions | `ltr-primitives` `decode` (`encode.rs`) | `ltr-consensus/src/validation.rs` (`check_block`, `check_transaction`, `check_tx_inputs`, `verify_input`) → `ltr-chain` `Chainstate::process_block` → `ltr-mempool` for transactions |
| JSON-RPC, REST, SSE | `ltr-rpc/src/web.rs` (HTTP server), `ltr-rpc/src/auth.rs` (cookie check) | `ltr-rpc/src/methods/*` |
| Wallet service | `ltr-walletd/src/web.rs` (sessions, CSRF, Host and Origin) | `ltr-walletd/src/methods.rs` → `ltr-wallet` |
| Explorer (public) | `ltr-explorer` HTTP handlers; with `--wallet-api` also `/api/wallet/v1/` (queries and broadcasting for browser wallets) | the node's RPC, with a login of role `read`, and of role `wallet` for broadcasting |
| Files a node reads back | `peers.dat`, `anchors.dat`, `banlist.dat`, `mempool.dat`, the wallet file, `p2pidentity.key`, the block files and the redb databases | each has its own decoder; the `disk` fuzz target covers block index entries, coins, undo data, wallet records, `peers.dat`, `banlist.dat`, `mempool.dat` and `anchors.dat` |

## 5. Building and testing
On Linux x86-64, with the toolchain from `rust-toolchain.toml` (rustup), Node.js and pnpm for the web apps,
and Playwright's Chromium for their end-to-end tests:

```sh
scripts/check.sh                # fmt, clippy -D warnings, every test, the Python vector check,
                                # web apps, chaos devnet, fuzz replay, cargo-deny, cargo-audit
scripts/heavy.sh cargo test -p ltr-chain --test rule_vectors   # the consensus vectors alone
python3 -I scripts/vectors/rules_check.py                     # the independent check of them
scripts/fuzz.sh [seconds per target] [target…]              # needs nightly + cargo-fuzz (docs/FUZZING.md)
scripts/heavy.sh cargo run --release -p ltr-benches --example dudect   # timing test (docs/SIDE_CHANNELS.md)
devnet/up.sh                    # three nodes, a miner, the explorer and a wallet (docs/DEVNET.md)
```
Heavy jobs (builds, test suites) go through `scripts/heavy.sh`, which runs them one at a time under a lock
(`${XDG_RUNTIME_DIR:-/tmp}/lataris-heavy.lock`); a machine can add a memory watchdog through an untracked
`.heavy.local` at the repository root. GitHub Actions runs most of `check.sh` on every push and pull
request (`.github/workflows/check.yml`); `docs/TESTING.md` ("Continuous integration") lists what runs where.

## 6. Assurance that exists, and its limits
- **Specification:** `docs/SPEC.md`, the ADRs in `docs/adr/`, and every rule cited in the code.
- **Vectors:**
  - NIST ACVP vectors for ML-DSA-65 and ML-KEM-768 (`testdata/acvp/`), and differential tests against
    `fips204`.
  - Python references written from the spec (`scripts/vectors/`).
  - `testdata/consensus/rules.json`, with a valid and an invalid vector for every rule of §3–§6 except one,
    the invalid case of [BLK-13].
- **Tests:** unit, property, multi-process functional (P2P sync, relay, reorgs, bans, crash recovery,
  authentication), and Playwright end to end.
- **Fuzzing:** 22 targets (`docs/FUZZING.md`): a 30-minute campaign for the first twelve, shorter runs for
  the newer ones, and 15 minutes per target each night in CI. Long campaigns are ticket T-6.
- **Findings fixed with regression tests:** a rule-by-rule check against the SPEC; the documents cite its
  findings as R-n where they apply.
- **Threat model:** `docs/THREAT_MODEL.md`.
- **Side channels:** `docs/SIDE_CHANNELS.md`, a statistical timing test on one machine only (no leak found,
  largest |t| 1.84). It covers no power or electromagnetic analysis.
- **Open gaps:** listed in `docs/THREAT_MODEL.md` ("Gaps and accepted risks") and in `docs/KNOWN_ISSUES.md`.

## 7. What to send back
Findings with the SPEC rule or file concerned, severity, and a reproduction (a test, a vector or a script).
We will fix each finding or record it in `docs/KNOWN_ISSUES.md`, and add a test that fails on the old code,
as for the earlier findings.

## 8. Checklist of safeguards
An item is ticked only where the linked evidence exists in this repository; a ticked
item says the thing exists, not that it is right. Unticked items are open.

**Specification and vectors**
- [x] A normative specification with every rule numbered and cited in the code: [`docs/SPEC.md`](SPEC.md).
- [x] Every SPEC rule named by at least one Rust test, checked by a script in the gate:
  [`scripts/trace.py`](../scripts/trace.py), table in [`docs/TRACEABILITY.md`](TRACEABILITY.md).
- [x] Valid and invalid JSON vectors for every rule of §3–§6, except the invalid case of [BLK-13] (needs a
  txid collision): [`testdata/consensus/rules.json`](../testdata/consensus/rules.json), replayed by
  `crates/ltr-chain/tests/rule_vectors.rs`.
- [x] An independent reference, written from SPEC, that decides every vector, signatures included:
  [`scripts/vectors/rules_check.py`](../scripts/vectors/rules_check.py) with
  [`mldsa_ref.py`](../scripts/vectors/mldsa_ref.py) and [`slhdsa_ref.py`](../scripts/vectors/slhdsa_ref.py).
- [x] NIST ACVP vectors for ML-DSA-65, ML-KEM-768 and SLH-DSA-SHA2-128s: [`testdata/acvp/`](../testdata/acvp).
- [x] A differential walk of random chains, Rust against the Python reference:
  [`scripts/diff.sh`](../scripts/diff.sh), described in [`docs/TESTING.md`](TESTING.md) ("Differential walk").
- [ ] [SER-6] (canonical re-encoding) checked by the Python reference (Rust round-trip tests only today).

**Code rules**
- [x] `unsafe_code = "forbid"` for the workspace ([`Cargo.toml`](../Cargo.toml), `[workspace.lints.rust]`),
  and `#![forbid(unsafe_code)]` in every crate root and binary under `crates/` and `bins/`, except
  `crates/ltr-windows` (Windows only, calls the operating system) and `crates/ltr-randomx` (the FFI to
  RandomX): their `Cargo.toml` copies the workspace's lints with `unsafe_code = "deny"`, and `src/lib.rs`
  allows unsafe code on its modules by name; every unsafe block there says why it is sound.
- [x] The desktop app (`apps/desktop/src-tauri`, its own workspace) uses `libc` in functions marked
  `#[allow(unsafe_code)]` (`src/process.rs`, `src/config.rs`).
- [x] Clippy pedantic with `unwrap_used`, `expect_used` and `panic` warned (`Cargo.toml`,
  `[workspace.lints.clippy]`), run with `-D warnings` by [`scripts/check.sh`](../scripts/check.sh).
- [x] Dependency policy and advisories in the gate: [`deny.toml`](../deny.toml), `cargo deny` and
  `cargo audit` in `scripts/check.sh`.
- [x] The third-party cryptographic crates and their versions are named (§2 above; exact versions in
  `Cargo.lock`).

**Testing beyond unit tests**
- [x] Fuzz targets with properties beyond "no crash", and a first campaign: [`docs/FUZZING.md`](FUZZING.md).
- [ ] Long fuzzing campaigns with a kept corpus (ticket T-6).
- [x] Mutation testing of `ltr-consensus`, every survivor killed or justified: [`docs/TESTING.md`](TESTING.md)
  ("Mutation testing").
- [ ] Mutation testing of `ltr-primitives` and `ltr-chain`.
- [x] Coverage measured, with floors on the consensus crates: [`scripts/coverage.sh`](../scripts/coverage.sh),
  table in [`docs/TESTING.md`](TESTING.md) ("Coverage").
- [x] A chaos devnet (kills, partitions, damaged files, byzantine peers): `scripts/chaos.py`,
  [`docs/TESTING.md`](TESTING.md) ("Chaos devnet").
- [x] A statistical timing test of ML-DSA signing and ML-KEM decapsulation:
  [`docs/SIDE_CHANNELS.md`](SIDE_CHANNELS.md).
- [ ] Power and electromagnetic analysis (ticket T-5).
- [x] The storage findings of the chaos devnet fixed (a flipped byte in `chain.redb` undetected, redb panics,
  torn block records found late): SPEC [CHAIN-7], `docs/ARCHITECTURE.md` ("Storage integrity").
- [ ] The chaos run with damaged `chain.redb` files passed on a second seed, so that `check.sh` damages them
  too: [`docs/KNOWN_ISSUES.md`](KNOWN_ISSUES.md).

**Threat model and known issues**
- [x] A threat model with accepted risks: [`docs/THREAT_MODEL.md`](THREAT_MODEL.md).
- [x] The findings of a rule-by-rule check against SPEC fixed with regression tests (cited as R-n).
- [x] Known issues gathered in one place, each with its source: [`docs/KNOWN_ISSUES.md`](KNOWN_ISSUES.md).
- [x] Scope, priorities, questions and untrusted entry points for readers: §2–§4 above.

**Building, releasing and responding**
- [x] Build and test instructions for any Linux x86-64 machine: §5 above.
- [x] Reproducible-build scripts, one machine and two distributions: [`scripts/repro.sh`](../scripts/repro.sh),
  [`scripts/repro_containers.sh`](../scripts/repro_containers.sh), [`docs/RELEASE.md`](RELEASE.md).
- [x] One pinned build image for releases (`contrib/build-image/`), in which two builds of the whole
  release on one machine came out byte for byte the same; outside it, two distributions give different
  bytes for every binary (the C toolchain): [`docs/TESTING.md`](TESTING.md) ("Two distributions", "The
  whole release in the pinned image").
- [x] A software bill of materials for every release: [`scripts/sbom_merge.py`](../scripts/sbom_merge.py).
- [x] Release signing keys listed: [`contrib/release-signers`](../contrib/release-signers) holds two, and
  `release.sh --verify` needs both. One maintainer holds both: two signatures protect against one leaked key
  file, not against that maintainer's computer. The keys have passphrases, and `scripts/release.sh --sign`
  refuses one without.
- [x] Continuous integration on GitHub Actions: `check.yml` on every push and pull request, `repro.yml`
  weekly and on release tags, `fuzz-nightly.yml` each night ([`docs/TESTING.md`](TESTING.md),
  "Continuous integration").
- [x] An incident-response plan, **as a proposal** not yet adopted:
  [`docs/INCIDENT_RESPONSE.md`](INCIDENT_RESPONSE.md).
- [x] A private channel for security reports: GitHub private vulnerability reporting
  ([`SECURITY.md`](../SECURITY.md)).
- [ ] The maintainers' keys for encrypted security reports published.
- [ ] More than one maintainer (bus factor 1: [`GOVERNANCE.md`](../GOVERNANCE.md), a proposal).

**Decisions that are still open**
- [ ] ADR 0011 (one-minute blocks), 0014 (borrowed hash power), 0015 (rescue, dormant), 0016 (SLH-DSA and
  hybrid: active on regtest only), 0018 (v1 transport sunset) and 0019 (policy tree, draft) are proposed, not
  accepted ([`docs/adr/`](adr)).
- [x] The main network's genesis is final: made by the ceremony on 2026-12-14
  ([`docs/GENESIS.md`](GENESIS.md), `contrib/genesis/main-result.json`).

## 9. The review of 2026-12-17
The whole code was read for security problems in eight parts (consensus, network and node API, wallet, swaps, public
services, web apps, desktop and Android, release and deployment), by tracing each finding from an attacker's entry
to its effect. None was critical and none needed a change of the consensus rules. Each fix was read again by a reviewer
who had not written it. What was found, where the fix is tested, and what remains:

| Finding | Severity | Test of the fix | What remains |
|---|---|---|---|
| Both release keys without a passphrase on one computer | high | `scripts/release_test.sh` (a key without one is refused) | one maintainer holds both keys |
| A browser session could sign with an unlock made elsewhere at the same moment | medium | `w1_*` in `bins/ltr-walletd/src/service.rs` | – |
| Failed logins kept the node's own services out | medium | `generated_rpcauth_passwords_get_in_during_a_local_flood`, `crates/ltr-rpc` | a chosen password stays limited |
| A second header at height 1 slowed a new node's synchronisation for ever | medium | `the_asert_anchor_takes_constant_steps_…`, `kept_anchors_equal_the_walk_…` in `crates/ltr-chain` | – |
| Large blocks could fill the explorer's memory | medium | `bins/ltr-explorer/tests/reads.rs`, `load.rs` (by hand) | estimates are rough; the unit has a memory limit |
| Bitcoin swaps on main could not finish in time | medium | `main_timings_*`, `the_table_agrees_with_bounded_i1_i2_i3` in `crates/ltr-swap` | new swaps stay closed on main (`docs/lips/draft-swaps.md` says what must hold first) |
| Bitcoin at a swap's deposit address could not be moved | medium | the sweep tests in `crates/ltr-swap/src/engine/tests.rs` | – |
| Unpaid orders blocked a maker for free | medium | `unpaid_orders_from_one_client_never_block_another` | many addresses cost an attacker little |
| A maker quoted from an old rate file | medium | `an_old_rate_file_gives_no_rate` | – |
| Fixes inside one version were never announced | medium | `apps/desktop/src-tauri/src/update.rs` | apps installed before 2026-12-17 do not know of it |
| The browser wallet called an unchecked update signed | medium | `apps/wallet-web/e2e-browser/release.spec.ts` | the first visit trusts the server |
| A Windows data folder made by another account was accepted | medium | `windows_tests` in `crates/ltr-windows` and the desktop app | folders above it are not checked; owners on network drives are not judged |
| Alerts reached nobody; a restart after a kernel update was nobody's task; no memory limits | medium | `contrib/deploy/check.sh` | `.github/workflows/uptime.yml` may start late |
| Two wallets created at once could mix their files | low | `two_creates_at_once_keep_exactly_the_winners_words` | – |
| A payout repeated after a timeout could pay twice | low | `x1_*`, `a_payment_repeated_under_its_request_id_pays_once` | only with a `request_id`; a restore from words forgets the ids |
| Late blocks counted against an honest miner; a reorganisation verified every waiting signature again; the faucet's challenge slots; a Windows install folder open to others; signed lists of two dates mixed; GitHub settings; the website's language menu | low | `ltr-p2p` and `ltr-light`, `sigcache.rs`, `bins/ltr-faucet/tests/faucet.rs`, `windows-smoke`, `scripts/release_test.sh`, `scripts/github_settings_check.sh`, `apps/website/src/i18n.test.ts` | – |

Not read in depth: the vendored RandomX C++ code itself, the swaps' Lataris-side tree code, and the generated
Android code of the wallet app. The encrypted transport, webhook delivery, snapshot loading, reindexing, the RandomX
integration (build script, shim, engine), the swap engines with their Bitcoin and Ethereum reading (the parsing of
Bitcoin data included) and the `SwapLock` contract were read on 2026-12-20 (below). Reading code does not prove
that it is secure.

### The second reading of 2026-12-20
Parts of the code were read again by reviewers who had not read them before, each finding traced from an
attacker's entry to its effect. A row is added for each finding as its fix is made, in the same columns as above.

| Finding | Severity | Test of the fix | What remains |
|---|---|---|---|
| Anyone who knew a node's fingerprint (public for a seed) could make it sign an authentication answer (1.3 ms) on its one message thread for every connection: about 770 a second kept that thread busy and stalled blocks and light clients | medium | `authentication_answers_are_limited_and_a_refused_dialler_is_closed_not_denied` in `crates/ltr-p2p/tests/net.rs`, `authbudget.rs` | an attacker in 20 or more network groups can keep honest authentication refused, not stall the node (`docs/KNOWN_ISSUES.md`) |
| An `authreq` was answered after other messages, not only as the first ([P2P-16] 4) | note | `authreq_is_answered_only_as_the_first_message` | – |
| An inbound connection from a pinned peer's IP that claimed its port counted as the pinned peer: the node never dialled the real one, `getaddednodeinfo` said connected, and the largest nonce closed a young authenticated pinned connection | low | `an_inbound_connection_from_a_pinned_peers_ip_never_stands_in_for_it`, `a_young_pinned_connection_is_never_closed_as_a_duplicate`, `a_simultaneous_dial_keeps_the_pinned_connection` | when two nodes pin each other, a simultaneous dial leaves both connections up |
| An identity file readable by other users was used as it was | note | `a_copied_identity_file_readable_by_others_is_made_private` in `crates/ltr-p2p/src/identity.rs` | a file of another user is only warned about |
| With an encrypted wallet database, the webhook folder keeps whole invoices (address, label, message, txids) in plain text; the docs said only amounts and states | low | none: documentation (`docs/WALLET.md`) | the files stay in plain text, so that retries send the same signed body (`docs/KNOWN_ISSUES.md`) |
| A webhook over plain `http://` to a public host sends invoice data unencrypted, without a word | note | `plain_http_to_a_host_that_may_be_public_is_warned_about` in `bins/ltr-walletd/src/webhook/target.rs` | warned about in the log and `getwebhookinfo`, not refused (a receiver on the LAN is a fair use) |
| A header whose fast RandomX hash missed its target was hashed again by the reference path (163 ms against 15) but charged as one hash, and hashed again each time it came back: forged headers cost the node about 12 times what the [P2P-30] budgets allowed | medium | `a_header_the_reference_path_found_short_is_not_hashed_again_under_the_same_key` in `crates/ltr-consensus/src/validation_tests.rs`; `a_miss_is_charged_its_reference_hash_and_the_peer_waits_without_a_penalty` and `an_engine_without_its_jit_divides_every_rate` in `crates/ltr-p2p/src/powbudget.rs`; `the_engine_reports_what_its_fast_path_turned_out_to_be` in `crates/ltr-randomx/tests/engine.rs` | within the budgets forged headers still cost up to about a quarter of the cores (`docs/KNOWN_ISSUES.md`); the failure memo holds 4,096 keys, and an evicted one costs what it cost before |
| A block that arrived another way (from this node's own miner, or from a peer that had first sent a wrong compact block of it) left the request to a first peer open: that honest peer was dropped after the 120-s block timeout | low | `a_block_that_came_from_the_miner_leaves_nothing_in_flight`, `a_wrong_compact_block_gets_no_other_peer_dropped` in `crates/ltr-p2p/tests/net.rs` | none: a block that is there ends every request for it |
| The start log and `mode_summary()` said "jit" whenever the JIT looked usable, though a machine made under the macOS hardened runtime without the JIT entitlement falls back to the interpreter: an operator could not see that the node verified ten times slower | low | `the_mode_says_jit_only_when_a_machine_made_with_the_jit_asked_for_runs_it` in `crates/ltr-randomx/tests/mode.rs` | the macOS app very likely runs the interpreter (`docs/KNOWN_ISSUES.md`); entitlements unchanged |
| `recommended()` kept the AVX2 and SSSE3 Argon2 flags from upstream's CPUID test even where the system does not save the AVX registers, which could select a cache builder that faults | note | `an_argon2_variant_the_system_cannot_run_is_never_chosen` in `crates/ltr-randomx/src/sys.rs` | – (hashes are the same with any variant: upstream's vectors pass) |
| The RandomX C and C++ files were built without the compilers' hardening flags | note | none: `scripts/randomx_upstream_vectors.sh` builds upstream's test program with the same flags and passes (interpreter and JIT vectors) | `-fstack-protector-strong` and `-D_FORTIFY_SOURCE=2` on Linux, Android and macOS (interpreter +3%); `-fcf-protection` left out (interpreter +10%, and the Rust code around it is not built for CET); none on Windows (`MinGW` needs `libssp`) |
| A block file's record length was trusted up to 4 GiB: a crafted file (or a damaged index position) made the node allocate that much, and a file of many headers claiming long records made a reindex scan check far past each one, quadratic in the file | note | `a_crafted_file_is_scanned_in_linear_time_and_no_length_beyond_the_limit_is_read` in `crates/ltr-storage/src/lib.rs` | – |
| Rejecting a snapshot wrote its record and the block index in two transactions, and kept the failure marks the snapshot chainstate had set: a valid block that spent a coin the trusted set lacked stayed marked failed, with every block after it, against the validated coin set too | note | `a_rejected_snapshot_leaves_no_block_marked_failed_for_a_coin_it_lacked` in `crates/ltr-chain/tests/snapshot.rs`; the index check in `a_snapshot_set_is_staged_then_promoted_or_rejected_in_one_step` | a mark a user set by hand (`invalidateblock`) is kept, with everything above it |
| Swaps: the maker's own `bitcoind` read each block of the spend scan with verbosity 2 under the 8 MiB limit of every answer; a block near the weight limit is larger than that as decoded JSON, so a taker whose claim was mined without passing the maker's mempool kept both coins (the maker never read `x` and the taker refunded at T1) | high (main only; swaps are closed there) | `a_spend_in_a_block_larger_than_any_other_answer_is_found` in `crates/ltr-swap/src/btc/rpc.rs` | – |
| Swaps: a taker's own `bitcoind` was never checked to be on the swap's network | note | `a_node_on_another_network_is_refused` in `crates/ltr-swap/src/btc/rpc.rs` | – |
| Swaps: the preimage was read from the spend the first Bitcoin source showed; a hostile source listed first could show another spend of the lock and hide `x` from the maker | note | `a_source_listed_first_cannot_hide_the_preimage_behind_another_spend` in `crates/ltr-swap/src/btc/quorum.rs` | – |
| Swaps: a refund was final at one confirmation and `Refunded` ends the swap: a reorganisation that put the taker's late claim in place of the maker's refund (one Lataris block, for a taker with hash power) left the maker without `x` | medium | `main_timings_a_refund_is_final_only_at_the_claims_depth` in `crates/ltr-swap/src/engine/tests.rs`; `an_eth_refund_is_final_only_at_the_decisive_block` in `crates/ltr-swap/src/eth/engine/tests.rs` | the in-memory chains cannot reorganise, so the tests show the refund staying open until K and `x` taken while it is (the step that reads `x` in `Refunding` is unchanged); no new state, records unchanged |
| Swaps: a maker with several Ethereum RPC operators needed them all to agree on the lock's status (and every simulation to succeed) before reading `x` or claiming: one lying operator, or one down of two, kept the maker from its claim until the taker refunded at T1 | medium | `one_operator_hiding_the_claim_does_not_keep_x_from_the_maker`, `one_operators_failed_simulation_does_not_hold_the_makers_claim`, `a_claim_log_with_a_wrong_x_is_not_taken` in `crates/ltr-swap/src/eth/engine/tests.rs` | the claim is now built from each operator's own answers (`one_operator_down_does_not_stop_the_makers_claim`, `one_operators_false_answers_spoil_only_its_own_claim`, same file), and so is the refund of an open lock; a maker sends them from one address per operator, so nothing one operator collected stands before what goes through another (`crates/ltr-swap/src/eth/engine/tests/operators.rs`, among them `whatever_the_other_operator_does_each_claim_is_in_the_next_block`); a refund goes to each operator that itself shows the lock open past its time (`a_refund_waits_for_no_other_operator`, same file); the taker's first claim, locks and how a swap ended still need two operators (`docs/lips/draft-swaps.md`) |
| Swaps: a Bitcoin lock seen through Esplora servers needed one header meeting the network's limit (2^32 hashes on main), and its confirmations were the servers' own tips: two colluding servers could fake a maker's lock and take the taker's LTR | medium | `a_lock_is_confirmed_only_through_linked_headers_above_its_block`, `a_header_with_less_work_than_the_floor_proves_no_confirmation_on_main` in `crates/ltr-swap/src/btc/quorum.rs`; `the_work_floor_on_main_is_a_sixteenth_of_block_840000s_difficulty` in `btc/proof.rs` | a fake K = 6 deep costs about 1.4 × 10^23 hashes on main; on testnet and signet the floor is the network's limit, so trust rests on the servers (`docs/lips/draft-swaps.md`) |
| Swaps: one hostile Esplora of two makes every lock read "sources disagree" | low | `one_hostile_source_of_two_does_not_stop_a_proven_lock`, `a_source_that_counts_too_few_confirmations_does_not_hold_a_lock_back`, `one_sources_proof_counts_only_blocks_both_sources_show` in `crates/ltr-swap/src/btc/quorum.rs`; `one_hostile_bitcoin_server_does_not_stop_the_takers_claim` in `crates/ltr-swap/src/engine/tests.rs` | two sources that show different blocks, or tips too far apart, still stop the read and the swap refunds (`docs/lips/draft-swaps.md`) |
| Swaps: the median time past is the one each Esplora reports, its spread unbounded: one source can delay the taker's refund | low | `a_reported_median_time_past_moves_nothing`, `a_branch_of_ones_own_cannot_carry_the_median_away` in `crates/ltr-swap/src/btc/quorum.rs`; `one_servers_median_time_neither_delays_nor_opens_the_takers_refund` in `crates/ltr-swap/src/engine/tests.rs` | with two sources, one that serves no headers stops the reads as one that is down (`docs/lips/draft-swaps.md`) |
| Swaps: a restored taker does not know the agreed amounts and reveals `x` for any counterparty lock above a small floor | low | `a_restored_swap_claims_only_an_amount_the_user_confirmed`, `an_unconfirmed_restored_swap_refunds_at_t1_and_never_reveals_x` in `crates/ltr-swap/src/engine/tests.rs`; `a_restored_swap_claims_eth_only_once_its_amount_is_confirmed`, `a_restored_swap_claims_ltr_only_once_its_amount_is_confirmed` in `crates/ltr-swap/src/eth/engine/tests.rs` | the user has to know the amount agreed on (`docs/lips/draft-swaps.md`) |
| Swaps: a taker's swap ended as done once the maker used `x`, also with the maker's lock still open and the taker's own claim lost from the mempool or unknown after a restore: the maker could then refund its lock after T2 and keep both | medium | `a_restored_taker_gets_the_open_lock_of_a_maker_that_was_paid`, `a_maker_that_took_both_locks_ends_the_swap_as_lost`, `a_server_that_is_down_or_makes_locks_up_does_not_hide_the_open_one` in `crates/ltr-swap/src/engine/tests/taken.rs`; `one_operator_alone_ends_nothing_and_hides_no_open_lock`, `a_maker_that_took_both_ends_a_purchase_as_lost`, `a_claim_that_is_mined_ends_the_swap_only_in_the_decisive_block` in `crates/ltr-swap/src/eth/engine/tests/taken.rs` | a claim that is made late can still lose against the maker's refund once T2 has passed: the swap then ends as lost |
| Swaps: a side whose claim lost to the other side's refund went on claiming for ever, without taking its own lock back or saying that both are gone; a refund that was only in the mempool ended a restored swap; and an unconfirmed spend stopped the bidding on either side, also in a swap that the maker only watches | medium | `course::tests` (the one rule for every ending), the walks through all combinations in `crates/ltr-swap/src/engine/tests/table.rs` and `crates/ltr-swap/src/eth/engine/tests/table.rs`, `a_locked_wallet_whose_claim_lost_takes_its_own_lock_back`, `at_t1_the_claim_and_the_refund_are_both_out` in `crates/ltr-swap/src/engine/tests/taken.rs`, `a_refund_that_lost_to_the_makers_claim_turns_to_the_eth` in `crates/ltr-swap/src/eth/engine/tests/taken.rs` | – |
| Swaps: the maker's kit did not read a block with a transaction of more than 100,000 witness items, which is valid: a taker with a miner's help could put one beside its claim, so that the kit never saw `x`, and take its own lock back at T1 | high | `the_largest_transactions_of_a_block_are_read`, `a_count_without_its_bytes_is_refused` in `crates/ltr-swap/src/btc/tx.rs`; `nothing_beside_a_claim_hides_it` in `crates/ltr-swap/src/btc/rpc/scan/tests.rs`; `a_claim_beside_the_largest_witnesses_shows_x` in `bins/ltr-maker/tests/mempool_e2e.rs` (a real node) | none |
| Swaps: a reorganisation between two questions to the maker's own node left the blocks or the mempool that held a payment unread, and the answer was "nothing there" | low | `a_chain_that_changes_after_the_look_at_its_filters_is_read_again`, `a_payment_that_returns_to_the_mempool_is_not_missed` in `crates/ltr-swap/src/btc/rpc/scan/tests.rs` | none |
| Swaps: the script history is the union of every source's txids, so one source can keep a restore's gap open | low | `one_servers_listing_holds_no_restore_open_and_refuses_no_index`, `one_server_hiding_a_history_frees_no_index_and_loses_no_swap` in `crates/ltr-swap/src/engine/tests.rs` | what one source's list costs is bounded (`a_long_listing_costs_a_bounded_number_of_requests`, `a_long_listing_does_not_hold_up_an_open_swap`, same file), and a restore says when it left something out; an entry its own server cannot give stops no new swap (`a_transaction_its_lister_cannot_serve_stops_no_start`), a server that does not answer at all still does with only two; on Ethereum one operator can still refuse new indices (`docs/lips/draft-swaps.md`) |
| Swaps: before its first claim on Ethereum the taker had every operator simulate the claim itself, with `x` in it: an operator working with the maker could answer that it would fail, so that the taker held its claim back, and give the maker `x`, which took both locks after T2 | high (testnets only; swaps are closed on main) | `what_is_simulated_before_the_first_claim_has_no_x`, `a_claim_gets_more_gas_than_the_call_that_was_simulated` in `crates/ltr-swap/src/eth/engine/tests/first.rs` | what is simulated now is the recipient's `release` of the same lock: the contract's checks and payment are the claim's, and it holds no `x` |
| Swaps: one Ethereum operator that named a height far above the real one kept the search for a lock's events going without an end, each answer at once: the maker's kit (or a wallet) stepped no open swap any more, and a taker could claim with `x` and take its own lock back at T1 | high (testnets only; swaps are closed on main) | `a_height_that_is_made_up_holds_nothing_up`, `no_operator_costs_more_than_its_part`, `a_restore_gives_the_open_swaps_their_turn` in `crates/ltr-swap/src/eth/engine/tests/anything.rs`; `a_search_goes_back_no_further_than_the_swap`, `a_long_search_ends_after_some_steps` in `crates/ltr-swap/src/eth/quorum.rs`; the tests of `crates/ltr-swap/src/allowance.rs` | an operator that answers as late as it can still costs its part of each step (`docs/MAKER.md`, "What one operator can cost") |
| Swaps: one Bitcoin server that listed a made-up transaction with very many outputs to a lock's address had each of them proven on its own, for hours: a wallet stepped no open swap meanwhile | medium | `no_server_costs_more_than_its_part`, `a_node_that_hangs_costs_no_more_than_its_part` in `crates/ltr-swap/src/engine/tests/anything.rs`; `a_transaction_with_very_many_outputs_costs_one_proof`, `made_up_outputs_take_no_place_of_real_ones` in `crates/ltr-swap/src/btc/quorum.rs` | as above |
| Swaps: a purchase with ETH that was rebuilt from the recovery words was given up after one look in which no operator showed its lock (a reorganisation, servers one block behind): the wallet did not send the refund at T1 any more | low | `a_look_without_the_own_lock_ends_no_restored_swap` in `crates/ltr-swap/src/eth/engine/tests/taken.rs` | anyone can still send that refund (the contract pays the lock's owner) |
| Swaps: with two Bitcoin servers, one could hold the taker's refund at T1 back: by a copy of the maker's refund with `x` put into its witness (the id does not cover it), by not knowing the own lock's transaction, or by not answering | low | `an_x_that_a_server_puts_into_the_refund_holds_nothing_up`, `one_bitcoin_server_does_not_hold_the_refund_back`, `a_refund_that_is_sent_too_early_costs_nothing` in `crates/ltr-swap/src/engine/tests/taken.rs` | the refund's fee is raised only by the servers' agreed height |
| Swaps: one stored swap that the program could not read (written by a newer version, or damaged) made the list of all of them fail: no open swap was stepped, refunded or shown any more | low | `a_record_that_cannot_be_read_stops_no_other` in `crates/ltr-swap/src/store.rs`, `crates/ltr-swap/src/eth/store.rs` and `bins/ltr-maker/src/store.rs`; `a_swap_that_cannot_be_read_is_reported` in `crates/ltr-swap/src/engine/tests.rs`; `a_record_that_cannot_be_read_stops_new_swaps` in `bins/ltr-maker/tests/server.rs` | versions before this one still stop at such a record (`docs/MAKER.md`) |
| Swaps: a taker's first claim that was stored, but reached no server, counted as sent. After T2 it went out without the checks, against the maker's refund: `x` could become public while the refund was mined, and the maker had both locks | high (testnets only; swaps are closed on main) | `a_first_claim_that_reached_nobody_has_shown_nothing`, `a_claim_that_one_server_may_have_goes_on`, `a_claim_that_is_stored_counts_as_sent` in `crates/ltr-swap/src/engine/tests/first.rs`, and with the operators in `crates/ltr-swap/src/eth/engine/tests/first.rs`; the start "after a claim that reached nobody" in both `table.rs`; `a_request_that_never_left_says_so`, `a_request_that_may_have_left_never_says_that_it_did_not`, `every_source_says_whether_a_transaction_left` in `crates/ltr-swap/src/http.rs`; `a_request_that_never_left_says_so` in `crates/ltr-rpc/src/client.rs`; `a_swaps_claim_that_the_node_cannot_have_got_never_left` in `bins/ltr-walletd/src/service.rs` | where nobody can tell whether a claim left (a timeout; the end of the app between storing and sending; the phone's light client, which keeps a transaction for its next peer), it still counts as sent and goes on after T2: the maker may have `x` |
