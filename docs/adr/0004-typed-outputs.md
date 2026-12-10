# ADR 0004: Typed, versioned outputs instead of a script language
Status: accepted (2026-12-05)

**Decision.** An output lock is `(version, program)`. Defined: data carrier (0), single-key P2PQH (1), M-of-N
multisig (2). Versions 3–255 are reserved: valid by consensus and anyone-can-spend, non-standard for relay.
Timelocks are transaction fields (absolute lock time [TX-8], relative lock time in each input's sequence [TX-9]).

**Why.** A general script language is a large consensus surface: every opcode is a place for consensus bugs,
malleability and parsing edge cases. The use cases in scope (payments, multisig custody, timelocks) need no
interpreter. The reserved versions keep a soft-fork upgrade path: a later output version can add a signature
algorithm or a script language, and nodes that predate it accept its outputs as anyone-can-spend.

**Consequences.** No hash-time-locked contracts or payment channels without a later soft fork that adds an output
version. That is out of scope for this build.
