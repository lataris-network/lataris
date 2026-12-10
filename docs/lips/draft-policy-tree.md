# LIP draft: policy-tree outputs (version 0x05)
- **Number:** none yet (LIP numbers start at mainnet, `docs/LIP.md`)
- **Title:** Policy-tree outputs: several spending branches, each keys and timelocks, one revealed per spend
- **Type:** consensus (soft fork), with policy, address, PSLT and signer parts
- **Status:** `Draft`. **Draft only** (ADR 0019): nothing here is decided, in SPEC, or
  implemented, and no network activates it. Every number is a proposal. Not reviewed by anyone outside the
  project.
- **Created:** 2026-12-07 (ADR 0019)

## Motivation
Inheritance (the holder spends at any time; an heir only after the coins have not moved for a long time) and a
simple vault (a day-to-day key only after a delay; a cancel key at once) need "this key, but only after a
while". Lataris outputs today are one ML-DSA-65 key (P2PQH, 0x01) or an M-of-N policy (P2PQMS, 0x02), with no
timelock of their own. [LOCK-5] reserves version 0x05 for "a policy tree (timelocked recovery paths), if one
is ever specified". ADR 0019 sets out the design, its consensus risks and the alternatives; this draft is the
rule text.

## Specification (draft text for SPEC §4; not active)
Let `H` be the activation height (not chosen). Identifiers `[TREE-n]` are provisional.

- **[TREE-1] Program.** From height `H`, an output of version 0x05 with a 32-byte program is a *policy-tree
  output*; the program is the root of a Merkle tree of *leaves*. (Before `H`, and for any other program
  length, version 0x05 stays as [LOCK-5] says: valid, anyone-can-spend, non-standard.)
- **[TREE-2] Leaf.** All integers little-endian:
  ```
  leaf = leaf_version u8 (0x00)
       ‖ m u8 ‖ n u8                         1 ≤ m ≤ n ≤ 16
       ‖ n × (key_type u8 ‖ key)              0x01: ML-DSA-65 pk, 1,952 bytes
                                              0x03: SLH-DSA-SHA2-128s pk, 32 bytes   (only where [LOCK-6] is active)
                                              0x04: pk_ml ‖ pk_slh, 1,984 bytes      (only where [LOCK-7] is active)
       ‖ relative u32                         0, or a [TX-9] value: bit 22 = time (512 s units), low 16 bits = value
       ‖ absolute u64                         0, or a height (< 500,000,000) or a time (≥ 500,000,000), as [TX-8]
  ```
  A leaf is invalid if: it has trailing bytes or is cut short; `leaf_version` is not 0; `m` or `n` is out of
  range; a `key_type` is unknown or not active at the block's height; two keys are equal (byte for byte, as in
  [LOCK-3]); `relative` has any bit set other than bit 22 and bits 0–15, or has bit 22 set with a zero value
  (a zero value is written as `relative = 0`).
- **[TREE-3] Hashes.** `leaf_hash = TaggedHash("LTR/ptleaf", leaf)`. An inner node of children `a` and `b` is
  `TaggedHash("LTR/ptbranch", min(a, b) ‖ max(a, b))`, comparing the 32-byte strings byte by byte. The
  program is the root; a tree of one leaf has the leaf hash as its root. The two tags join [HASH-2].
- **[TREE-4] Witness.** `[leaf, path, s_1, …, s_n]`: `path` is 0 to 8 sibling hashes (0 to 256 bytes, a
  multiple of 32), from the leaf up; folding `leaf_hash` with each sibling by [TREE-3] MUST give the program.
  Each `s_j` is empty or a signature under `key_j` (3,309 bytes for type 0x01, 7,856 for 0x03,
  `sig_ml ‖ sig_slh` of 11,165 for 0x04); exactly `m` are non-empty and each MUST verify (below). The witness
  has `2 + n` items (at most 18, within §3's 20) and each item is within §3's 40,000 bytes: a leaf of 16
  type-0x01 keys is 31,263 bytes, of 16 type-0x04 keys 31,775.
- **[TREE-5] Signature message.** For input `i`, every key of the leaf signs
  `m_tree(i) = TaggedHash("LTR/ptsig", sighash(i) ‖ leaf_hash)` (§5's `sighash`), in pure mode, with the
  context `"LATARIS/tree/v1"`: ML-DSA-65 ([SIG-2], [SIG-4]) for type 0x01, SLH-DSA-SHA2-128s ([SIG-5]) for
  0x03, and both, over the same message, for 0x04. The leaf hash binds a signature to its branch; the
  context keeps tree signatures apart from transaction ([SIG-2]) and message ([WAL-11]) signatures.
- **[TREE-6] Relative lock.** If `relative ≠ 0`: the transaction's version is at least 2; the input's
  `sequence` has bit 31 clear, bit 22 equal to `relative`'s bit 22, and a low 16-bit value at least
  `relative`'s. [TX-9] then enforces the wait.
- **[TREE-7] Absolute lock.** If `absolute ≠ 0`: the transaction's `lock_time` is of the same kind (both
  below 500,000,000, or both at or above it) and at least `absolute`, and the input's `sequence` is not
  `0xFFFFFFFF`. [TX-8] then enforces it.
- **[TREE-8] Soft fork.** Every spend valid under [TREE-1]–[TREE-7] is valid under [LOCK-5] (any witness),
  so nodes without these rules accept every block that nodes with them accept.

### Policy (draft text for SPEC §8)
- From `H`, outputs of version 0x05 with a 32-byte program, and spends of them that meet [TREE-1]–[TREE-7],
  are standard ([POL-2]); before `H` they stay non-standard. Dust ([POL-3]): proposal 10,000 units, at least
  3× the cost of a one-key spend at 1 unit/vB, to be fixed with the measured sizes.
- [POL-10] (signature cache) needs no change: the wtxid commits to the witness.

### Addresses (draft text for [ADDR-1])
Version 5 gets an address with the same encoding as versions 1 and 2 (proposal). Decoders keep refusing
every other version.

### Wallet and PSLT (draft text for SPEC §9)
- Tree keys are [WAL-2] keys in their own account (proposal: account 2), so that the rescue rule can cover
  them (ADR 0015). The draft rescue (`docs/lips/draft-rescue.md`) must be extended to tree leaves before any
  activation.
- PSLT input records (proposal, numbers to be assigned): the leaf being spent, and its path. Today's readers
  keep unknown records ([WAL-4]).
- A signer shows the branch: its keys (which are its own), `m`-of-`n`, and its locks as a date or height;
  it signs only a branch that contains one of its keys, and judges change as [WAL-4] does
  (`docs/SIGNER.md`).
- Backup: the 24 words are not enough. A tree record (every leaf, or at least each holder's leaf and path)
  joins the recovery card ([WAL-9]).

## Rationale
See ADR 0019 for the alternatives: (A) 2-of-3 with the heir as a cosigner, (B) pre-signed timelocked
transactions, which need no consensus change, (D) one timelock on P2PQMS, (E) a script language, rejected by
ADR 0004, and (F) covenants for real vaults, which this draft leaves out. Specific choices here:
- *Sorted branch hashing* needs no left/right bits in the path.
- *One leaf version, refused if unknown* keeps the first version small. The alternative, letting unknown leaf
  versions succeed as an upgrade path, is an open question (below).
- *The leaf hash in the signed message* stops a signature made for one branch from being replayed in another
  branch that contains the same key with a different lock.
- *Depth 8* (256 leaves) bounds the path to 9 hashes per spend.

## Compatibility
A soft fork. Before `H`, version 0x05 outputs are anyone-can-spend, so **wallets MUST NOT create them
before activation** ([LOCK-5]); after `H`, nodes that do not enforce the rules accept spends that enforcing
nodes refuse, and follow the enforcing majority's chain only while it has the most work.

## Test vectors
None yet. Needed, each produced by the reference implementation and decided again by an independent
Python reference (`scripts/vectors/`):
- valid: one leaf; deepest tree (8 levels); each key type where active; `m < n` with empty slots; relative
  height and time locks exactly at their thresholds; absolute height and time locks at their thresholds;
- invalid: every leaf malformation of [TREE-2]; a wrong path (one bit flipped, one hash missing, 9 hashes);
  a signature over `sighash(i)` alone, under `"LATARIS/tx/v1"`, or under another leaf's hash; one block or
  one 512-second unit too early; a sequence with bit 31 set; a version 1 transaction with a relative lock;
  a `lock_time` of the other kind; `sequence = 0xFFFFFFFF` with an absolute lock; a key type not yet active;
- [SER-6]-style canonical re-encoding of leaves, with a fuzz target.

## Security considerations
ADR 0019, "Consensus risks", in full. In short: new verification code that two implementations must agree on
bit for bit; outputs created before activation are anyone-can-spend; timestamps within [BLK-7] and [BLK-8]
let a miner move a time-based lock's opening by about two hours; and the delay of a vault leaf counts from
the coin's confirmation, so it protects a coin only for the delay after each deposit unless the coin can
leave only through a waiting output (ADR 0019 describes the deleted-key construction and its limits).
Verification cost per weight unit is to be measured as ADR 0016 measured SLH-DSA, with software SHA-256
too.

## Reference implementation
None.

## Deployment
By height, after enforcing software has been released and adopted (`docs/LIP.md`). Open: the height, and
the order relative to ADR 0016's activation decision.

## Open questions
1. Whether to pursue this at all, or alternative B for inheritance only (ADR 0019).
2. Limits: depth 8, `n ≤ 16`, key types.
3. Whether time-based relative locks are allowed (needed for waits beyond about 45 days of one-minute
   blocks) or long waits use only absolute locks.
4. Unknown leaf versions: refused (this draft) or anyone-can-spend as an upgrade path.
5. Activation: at genesis or a later soft fork.
