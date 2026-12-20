# Incident response

How the project responds to a security incident, and what node operators, exchanges and wallet users can do
themselves. Reporting a vulnerability is covered by `SECURITY.md`: privately, through GitHub private
vulnerability reporting, never as a public issue. This page is what happens next.

## Severity
| Class | Examples | Response |
|---|---|---|
| **S1, critical** | consensus failure (two implementations or releases disagree on a block), inflation, theft or forged spends, a remote crash or stall of nodes, a release-key compromise, a cryptographic break of ML-DSA-65 or ML-KEM-768 | the S1 path below; `SECURITY.md`'s "as fast as it can be done safely" |
| **S2, high** | denial of service that needs sustained effort, eclipse or privacy attacks, a wallet bug that can lose coins in an unusual setup, a web-wallet session or CSRF bypass | fix in the next patch release; advisory |
| **S3, other** | local-only problems (another user on the same machine), wrong data shown, hardening | normal release |

`SECURITY.md`'s clock applies to all: acknowledge within 48 hours, first assessment within 7 days,
disclosure normally within 90 days, after a fix is released and nodes have had time to upgrade.

## Roles
| Role | Does |
|---|---|
| Incident lead | owns the incident from report to postmortem; decides the class; keeps the timeline |
| Fixer and reviewer | at least two people: one writes the fix and the test that fails without it, the other reviews it |
| Release signers | build reproducibly and sign the patch release (`docs/RELEASE.md`); two distinct keys are required |
| Communications | writes the advisory and the notices to operators and integrators |

One person can hold more than one role, but the fix is always reviewed by someone other than its author, and
the release is signed by two distinct release signers (`GOVERNANCE.md`). Having enough people for this is a
condition for the main network's launch (`GOVERNANCE.md`, "Before the main network").

## The S1 path
1. **Confirm privately.** Reproduce the report with a test, a vector or a script (the form `SECURITY.md`
   asks for). Record the affected releases and SPEC rules.
2. **Contain without a switch.** Lataris has no alert key and no remote kill switch (`docs/LAUNCH.md`): the
   project cannot stop or change a running node. Containment is advice to operators, who act on their own
   nodes (below).
3. **Fix** in private, with a regression test, on every supported release line (`docs/STABILITY.md`).
   For a consensus bug, the SPEC is corrected in the same change ("the spec changes first", SPEC preamble);
   if the fix changes which blocks are valid, it is a soft or hard fork and needs a LIP with an activation
   height (`docs/LIP.md`), however urgent.
4. **Release** reproducibly, signed by two keys. Builders compare `SHA256SUMS`.
5. **Disclose in stages:** first that a fix exists and should be installed (without details), then the full
   advisory once enough nodes have upgraded, at the latest when the 90 days of `SECURITY.md` end, unless the
   reporter agrees to wait.
6. **Postmortem** within 14 days of disclosure, published: timeline, cause, why tests and review missed it,
   the regression test, and what changes. Until the fixed release is out, the issue is listed in
   `docs/KNOWN_ISSUES.md` in general terms.

## What operators can do themselves
These use only existing node and wallet methods (`docs/RPC.md`, `docs/WALLET.md`).

| Situation | Look at | Act |
|---|---|---|
| Is my node healthy? | `gethealth`: `status` and the stable `warnings` codes (`fatal_error`, `low_disk`, `no_peers`, `stale_tip`, `clock_offset`); the same on `/metrics` as `ltr_health_warning{code="…"}` | alert on the code, never on the message |
| Am I on the same chain as others? | `getbestblockhash` and `getblockchaininfo` (`chainwork`) against nodes you run elsewhere and against an explorer you trust; `/api/reorgs` on an explorer for deep reorganisations | if tips differ for more than a few blocks, stop accepting incoming payments until it is understood |
| Is my UTXO set the same as others'? | `gettxoutsetinfo`: `hash_serialized` at the same tip on two nodes (slow on a large chain) | a node whose hash differs is taken out of service and synced again from scratch from a fresh data directory |
| Is the supply right? | an explorer's `/api/supply` (`check.ok`, `difference`); `gettxoutsetinfo`'s `total_amount` against [SUBSIDY-1]'s schedule | report a difference privately (`SECURITY.md`) |
| A block every honest node should refuse, or should accept, during a bug | `getblockheader` | `invalidateblock <hash>` and later `reconsiderblock <hash>`: a decision for your own node only, never a network action; undo it once a fixed release is installed |
| A peer is attacking | `getpeerinfo` (`misbehavior`, `addr`, `network`) | `setban <ip> add`, `disconnectnode`; in an emergency, `setnetworkactive false` (the node stops all P2P; RPC keeps answering) |
| Pinned peers you rely on | `getpeerinfo`'s `authenticated` and `session_id` ([P2P-16]) | keep pinned peers for the connections that matter |
| A wallet transaction removed by a reorganisation | `listwalletevents` (`ltr-wallet-cli events`), `getwallethealth` | treat the payment as not received until it is back in a block with enough work on top (`docs/EXCHANGES.md`) |

## Playbooks
**Chain split between releases or implementations.** Find the first block the two sides judge differently
(`getblockhash` by height on each side) and the rule each cites (`submitblock` and `sendrawtransaction`
answers name the SPEC rule, `docs/RPC.md`). The SPEC decides; the vectors (`testdata/consensus/`) and the
independent Python check (`scripts/vectors/rules_check.py`) are the first tools to say which side follows
it. Exchanges and pools suspend deposits and payouts until the fixed release is out (`docs/EXCHANGES.md`).

**Inflation.** Stop-the-line for integrators: suspend deposits. Measure the excess from `gettxoutsetinfo`
and the explorer's supply check. A fix that makes the offending blocks invalid is a soft fork, and a reorg
back below them is a decision node operators make by running the release; it is announced with its height
and its cost in reorganised blocks.

**Hash-power attack or deep reorganisation** (ADR 0014). Publish the reorganisation's depth and work. Ask
integrators to raise the work they require on top of a payment (`docs/EXCHANGES.md`). No checkpoint can
be pushed to nodes; a release that adds one would be a consensus change under `docs/LIP.md`.

**Cryptographic break of ML-DSA-65.** Coins whose public key is known (addresses that were spent from, reused,
or used for message signatures, [WAL-11]) are exposed first. Advice: move coins to fresh addresses once,
then do not spend again until a fix exists. The fixes are prepared but not active: the rescue rule (ADR 0015,
dormant draft) and SLH-DSA or hybrid outputs (ADR 0016, regtest only). Activating either on main is a soft
fork by LIP. If ML-KEM-768 or X25519 alone breaks, the P2P transport stays secret while the other holds (it is
hybrid, ADR 0009); if both break, P2P traffic becomes readable, which exposes privacy, not coins.

**Release key compromise.** Revoke the key (`GOVERNANCE.md`, "Release signers"), announce it with the
releases it signed, re-sign or withdraw releases signed by it and only one other key. Users who verified
with `scripts/release.sh --verify` and two keys were protected unless a second key was also compromised.

**Compromised dependency.** `cargo deny` and `cargo audit` run in `scripts/check.sh`; the SBOM
(`docs/RELEASE.md`) lists every shipped crate and npm package with its checksum, so affected releases can be
found. Fix by pinning or replacing, rebuild reproducibly, advisory as S1 or S2.

**Lost seed identity key.** The light client in the Android app authenticates the seed by its node's identity
key ([P2P-16]; docs/LIGHT.md, "Who it trusts"): the fingerprints are pinned in the release
(`crates/ltr-light/src/pins.rs`). If a seed's `p2pidentity.key` (`/var/lib/lataris/main/`, the testnet's under
`/var/lib/lataris-testnet/devnet/`) is lost, the node makes a new one at its next start and every installed app
refuses that node as authenticated: the apps show "Not verified" and received payments as "Not yet verified",
and after a minute without any peer they still use the seed as an ordinary unauthenticated peer, so they keep
syncing and sending. First restore the key from the weekly identity snapshot (for main the only copy; the
testnet's key is also in its secrets archive; contrib/deploy/README.md, "Restoring"): the node is authenticated again at once, no release needed. Without a
backup, a release must pin the new fingerprint (`getnetworkinfo`'s `p2p_fingerprint`): announce that apps stay
"Not verified" until users update. If the key may have been copied by someone else, it is compromised, not
lost: whoever holds it can pass as the seed and is shown as verified; treat it like a key compromise (new key,
a release that pins the new fingerprint, an announcement asking users to update).

**Wallet loss bug.** Tell users to stop sending, keep their 24 words, and not delete `wallet.redb` or
`webhooks/` before the cause is known (`docs/WALLET.md`, "Files"). Balances are computed from
transactions and can be rebuilt by a restore, which rescans from block 0.

## Communication
- Channels: the repository's GitHub security advisories, the release notes and the website. No in-software
  alerts: there is no alert key, by design.
- An advisory names: affected releases, class, what an attacker can do, what operators and users should do
  now, the fixed releases with their `SHA256SUMS`, credit to the reporter (unless they decline).
- Integrators who want early notice of S1 fixes (exchanges, pools, seed-node operators) can register a
  security contact through GitHub private vulnerability reporting. The list holds only security contacts and is shared
  with no one, and an early notice carries no details until the release.

## Before the main network
1. At least two people can review a fix and two hold release keys (`GOVERNANCE.md`).
2. A rehearsal: a planted bug on the public testnet taken through the S1 path, with its timeline published.
