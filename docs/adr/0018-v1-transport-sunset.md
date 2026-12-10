# ADR 0018: Sunset plan for the unencrypted v1 P2P transport
Status: **proposed** (2026-12-07). Nothing here is decided or implemented. It follows
ADR 0009, which kept v1 "for peers that don't support v2", and changes SPEC [P2P-14] once a stage is taken.

**Context.**
- Today a node offers v2 on every outbound connection and falls back to v1 when the peer closes before
  answering `hello`; inbound it accepts both ([P2P-14]). `--v2transport=false` speaks v1 only.
- v1 traffic is plain: an observer learns which transactions a node originates, can tamper undetected, and a
  recording stays readable forever. An active attacker can force any unpinned connection to v1 by cutting the
  first attempt ([P2P-14]); `getpeerinfo` shows it, nothing stops it.
- Pinned peers ([P2P-16]) already never use v1: the dialler gets no fallback and a node with v2 off refuses
  pins. Nothing below changes that.
- Lataris has not launched. Every release so far has v2 on by default, and no other implementation is known.
  So there may be no installed base of v1-only nodes to wait for.
- The v2 code is unaudited (the independent audit, `docs/AUDIT.md`, has not been done, and the `ml-kem` and
  `x25519-dalek` crates have not been audited for Lataris).

**Proposal: three stages, each a release of its own, each entered only when its criteria hold.**

| Stage | Outbound (unpinned) | Inbound | Operator override |
|---|---|---|---|
| 0, today | v2 first, v1 fallback | v1 and v2 | `--v2transport=false`: v1 only |
| 1, v1 off by default | v2 only: a closed `hello` is a failed dial, the address is tried later like any failed one | v1 and v2 | `--v1transport` turns the fallback back on |
| 2, refuse inbound v1 | v2 only | v2 only: the 16 bytes read first ([P2P-14]) must start a v2 `hello`; a v1 header closes the connection without a misbehaviour score | `--v1transport` accepts v1 inbound again |
| 3, remove | v2 only | v2 only | none: the v1 framing, its checksum and the negotiation code are deleted; `--v2transport` and `--v1transport` are refused as unknown |

Pinned peers: v2 only at every stage, as now. Unpinned peers: at stage 1 a downgrade attack stops being a
downgrade and becomes a failed connection (an attacker who can cut connections could deny them anyway); at
stage 2 a v1-only peer can no longer reach the node at all; at stage 3 the choice is gone.

**Criteria to enter each stage** (all must hold; each is checked and written down in the release notes):
1. *Stage 1.* (a) A count of v1 and v2 connections is exported (proposed: `ltr_peers{transport="v1"|"v2"}`
   on the metrics page, from what `getpeerinfo` already knows), so operators and seed operators can report
   it. (b) Every known implementation, crawler and DNS-seed crawler speaks v2. (c) No open finding against
   the v2 handshake or packet code, and the v2 decoders have been under continuous fuzzing (`docs/FUZZING.md`)
   for at least one release cycle. (d) The functional-test harness (`RawPeer`) and the fuzz targets cover v2,
   so v1 is not the only path tests exercise.
2. *Stage 2.* (a) Stage 1 has shipped for at least two releases. (b) Seed operators and willing node
   operators report under 1 % of inbound connections on v1 for a month (a reported figure, not measured by
   the project: there is no telemetry and none is proposed). (c) The independent audit (`docs/AUDIT.md`) has
   reported, or the maintainers accept going ahead without it, in writing.
3. *Stage 3.* (a) Stage 2 has shipped for at least two releases. (b) No operator has needed `--v1transport`
   in that time (asked on the release announcement), or those who did have a v2 path.

**Option for launch (undecided).** Because no v1-only node is known to exist, mainnet could launch at stage 2
(v1 refused both ways, with `--v1transport` as an escape hatch for one or two releases) and reach stage 3
soon after. This skips the waiting that protects an installed base that may not exist, but it puts the whole
network on unaudited v2 code from the first block, with no plain fallback if a v2 bug stops connections.
The staged path keeps that fallback longer. Not decided.

**Risks.**
- *A bug in v2 with no fallback.* From stage 1, a crash or interop bug in the v2 code stops connections
  instead of degrading to v1. Mitigation: the override flags of stages 1 and 2; the fuzzing and audit
  criteria; a release process that can ship a fix quickly (`docs/RELEASE.md`).
- *Fewer peers for some nodes.* A node behind middleboxes that break the v2 handshake, or one talking to
  old software, loses those peers. Fewer peers make eclipse attacks easier. Mitigation: the reported v1
  share must be small before stage 2; the override exists until stage 3.
- *Old releases split off.* Nodes that never upgrade keep speaking v1 to each other. They follow the same
  chain (the transport is not consensus) but relay to and from upgraded nodes stops at stage 2. Release notes
  must say so in the release that enters stage 2.
- *Handshake cost as a DoS lever.* Every inbound connection costs an ML-KEM encapsulation (about 0.16 ms
  for the responder, `docs/BENCHMARKS.md`); v1 cost nothing. Refusing v1 does not add cost per connection,
  but it removes the cheap path; the existing connection limits ([P2P-11]) and inbound eviction ([P2P-29])
  bound it.
- *Fingerprinting is unchanged.* v2 starts with a fixed 16-byte prefix (ADR 0009), so an observer can
  tell Lataris v2 traffic from other traffic at every stage; removing v1 does not hide the protocol.
- *Tests and tools.* The functional tests' `RawPeer` and the `p2p_message` fuzz target frame v1 messages
  today; they must move to v2 (or a test-only v1) before stage 3 deletes it.

**Not in this plan.** Making v2 authenticated by default (pinning is per peer, by the operator's choice), and
hiding the handshake (not possible with ML-KEM keys, ADR 0009).
