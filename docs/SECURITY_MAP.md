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

Not read in depth: the Ethereum swap contract and engine, the parsing of Bitcoin data, the RandomX C++ code,
reindexing and snapshot loading, and the generated Android code of the wallet app. The encrypted transport and
webhook delivery were read on 2026-12-20 (below). Reading code does not prove that it is secure.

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
