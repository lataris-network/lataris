# ADR 0003: SHA-256 with domain-separated tagged hashes
Status: accepted (2026-12-05)

**Decision.** Proof of work is `SHA256d(header)`. Every other hash is a tagged SHA-256,
`SHA256(SHA256(tag) ‖ SHA256(tag) ‖ x)` ([HASH-1]), with its own tag (SPEC §1). The merkle tree carries odd
nodes up instead of duplicating them.

**Why.** Grover's algorithm gives a quadratic speed-up at best, which leaves SHA-256 with about 128-bit preimage
security. That is enough. Tagging makes the hash for one purpose useless as
the hash for another: a txid can't be an inner merkle node or a sighash. Together the two rules remove two
known weaknesses of merkle trees over transactions: a mutated block that repeats its last transactions yet has
the same merkle root (odd nodes are never duplicated), and a 64-byte transaction read as an inner merkle node
(leaves and inner nodes use different tags). SHA-384 was considered and rejected: larger IDs everywhere, and
no meaningful gain at this security level.

**Amendment (2026-12-11, ADR 0019).** One exception: a policy-tree hash lock ([PT-HASH]) is plain
`SHA256(preimage)` of a 32-byte preimage, so the same secret opens a Bitcoin `OP_SHA256` lock and the
Ethereum precompile 0x02 in a cross-chain swap. It hashes only a secret, never chain data, so tagging would
protect nothing here. Every other hash stays tagged.
