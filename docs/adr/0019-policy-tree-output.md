# ADR 0019: A policy-tree output (version 0x05) for inheritance, delayed spending and swaps
Status: **accepted, active from genesis on every network** (main and the public testnet, `devnet` in
code, decided 2026-12-12; regtest 2026-12-11); proposed 2026-12-07. The rules are in SPEC §4 ([PT-TREE],
[PT-LEAF], [PT-HASH], [PT-TIME], [PT-SIG]), implemented, with vectors; the LIP is
`docs/lips/lip-0002-policy-tree.md` (LIP-2, `Final`). `policy_tree_activation` is 0 on main, devnet and
regtest (SPEC §6.1), so swaps, inheritance and vault delays work from the first block.

## Decision (2026-12-11)
The design below is adopted with these changes, made for cross-chain swaps (hash time-locked contracts
with Bitcoin and Ethereum) as well as inheritance:
- **Leaf version 1** adds a 32-byte SHA-256 hash lock: `leaf_v1 = 0x01 ‖ (version 0 body) ‖ hash_lock`, and
  the witness carries the preimage after the path ([PT-HASH]). The hash is plain SHA-256, not a tagged hash,
  so the same secret opens Bitcoin's `OP_SHA256` and Ethereum's precompile 0x02: an explicit exception to
  ADR 0003. The preimage is exactly 32 bytes.
- **ML-DSA-65 keys only** (key type 0x01). The SLH-DSA (0x03) and hybrid (0x04) key types of the proposal
  are left out; a later leaf version can add them.
- **Zero means no lock**, and a time-based relative lock with a zero value is invalid.
- **One `lock_time` per transaction:** every tree input is checked against the same `lock_time`, so the
  largest absolute lock wins and leaves with height and time absolutes cannot be spent together (each is
  still valid). Per-input lock times were rejected: they would change [TX-8] for every transaction. A
  wallet spends one swap input per transaction.
- **Activation by height**, with the height passed through block connection, the mempool, PSLT signing,
  the explorer and the signature-cache key ([POL-10]), so a later testnet height is sound.
- **The checks run in a fixed order** (decode, fold, time, hash, slots, signatures) and a failure names the
  rule of the first that fails, so two implementations report the same rule.
- Standardness where active ([POL-2]), dust 6,000 units, provisional ([POL-3]); version 5 addresses only
  where active ([ADDR-1]); PSLT input records 3 (leaf) and 4 (path), never a preimage ([WAL-4]).

The text below is the proposal of 2026-12-07, kept for its reasoning; where it differs, the SPEC and the
list above apply.

**Problem.** A Lataris output is one ML-DSA-65 key (P2PQH, 0x01) or an M-of-N policy (P2PQMS, 0x02), and
since ADR 0016 an SLH-DSA key or a hybrid key on regtest. None of them can say "this key, but only after a
while". Two uses keep coming up:
- **Inheritance.** The holder spends at any time; an heir can spend only after the coins have not moved for
  a long period. Today the only ways are to give the heir a key share (a 2-of-3 with a lawyer, say), or to
  hand over pre-signed transactions (alternative B below).
- **A delay with a cancel key** (a simple vault). A day-to-day key can spend only after a delay; a
  separately kept cancel key can spend at once, so a stolen day-to-day key gives the thief a race it can
  lose.

[LOCK-5] already reserves 0x05 for "a policy tree (timelocked recovery paths), if one is ever specified".
ADR 0004 chose typed outputs over a script language; this ADR stays inside that choice.

## Design (proposed)

**A tree of policies, one revealed per spend.** The output's 32-byte program is the root of a Merkle tree
whose leaves are *policies*. A spend reveals one leaf, the sibling hashes up to the root, and the
signatures that leaf asks for. The other leaves, and their public keys, stay hidden.

A **leaf** (all integers little-endian):
```
leaf = leaf_version u8 (0)
     ‖ m u8 ‖ n u8                      1 ≤ m ≤ n ≤ 16
     ‖ n × (key_type u8 ‖ key)          key_type 0x01: ML-DSA-65 pk (1,952 bytes); 0x03 SLH-DSA pk (32);
                                        0x04 hybrid pk_ml ‖ pk_slh (1,984), each only where active
     ‖ relative u32                     0: none; else [TX-9] form: bit 22 = time (512 s units), low 16 bits
     ‖ absolute u64                     0: none; else a height (< 500,000,000) or a time, as [TX-8]
```
- `leaf_hash = TaggedHash("LTR/ptleaf", leaf)`; an inner node is
  `TaggedHash("LTR/ptbranch", min(a, b) ‖ max(a, b))` (sorted, so a path needs no left/right bits);
  the program is the root. Depth at most 8 (256 leaves).
- **Witness:** `[leaf, path, s_1, …, s_n]`, `path` the sibling hashes from the leaf up (0 to 8 × 32 bytes),
  each `s_j` empty or a signature under `key_j`, exactly `m` non-empty. At 16 keys this is 18 items, within
  the 20-item witness cap of §3; a 16-key leaf of ML-DSA keys is 31,263 bytes, within the 40,000-byte item
  cap.
- **Timelocks, checked against the spending transaction:** with `relative ≠ 0`, the transaction is version 2 or more
  and the input's `sequence` has bit 31 clear, the same bit 22 as `relative`, and a low 16-bit value at
  least `relative`'s; [TX-9] then enforces the wait. With `absolute ≠ 0`, `lock_time` is of the same kind
  (height or time) and at least `absolute`, and the input's `sequence` is not `0xFFFFFFFF`, so [TX-8]
  enforces it.
- **What a signature signs:** `TaggedHash("LTR/ptsig", sighash(i) ‖ leaf_hash)` under the context
  `"LATARIS/tree/v1"`. The leaf hash binds a signature to one branch (a key in two leaves cannot have its
  "no delay" signature reused in a branch it did not choose), and the new context keeps a tree signature
  from ever being valid as a [SIG-2] signature or a [WAL-11] message signature, or the reverse.

**Inheritance with it.** Leaf A: the holder's key, no lock. Leaf B: the heir's key with
`relative` = 65,535 × 512 s (about 388 days, the most [TX-9]'s 16 bits allow; ADR 0011 kept them). The
heir's branch opens only once the coin has stood unspent that long, so the holder proves being alive by
moving the coins to a fresh tree output now and then. In blocks, 16 bits are 65,535 one-minute blocks,
about 45 days: for longer waits the time form, or `absolute` with a date, is needed.

**A delay with a cancel key, and its limit.** Leaf H: the day-to-day key with `relative` = D; leaf C: the
cancel key, no lock. **The delay counts from the coin's confirmation, not from the moment someone tries to
spend.** A coin older than D can be spent by the day-to-day key at once. So the delay protects a coin for
D after each deposit, not for ever. A real vault needs the spend to go through a waiting output first:
- *Today's tools plus 0x05:* deposit to an output of a throw-away key E, pre-sign with E one transaction
  that moves it to a tree output U = {cancel key now; day-to-day key after D}, then delete E. The coin can
  only leave through U. The fee is fixed when the transaction is signed (sign several, at several fee
  rates), and deleting E cannot be proven to anyone else.
- *A later, separate step:* a leaf that also commits to the outputs of the spending transaction (a
  template), so a vault output can only pay into U without a deleted key. That is a
  covenant, with its own risks; it is **not** part of this draft.

## Consensus risks
1. **New verification code is a new way to split the chain.** Leaf decoding, the tree walk, the timelock
   checks and the new signature message all have to agree bit for bit between implementations. Before any
   activation: SPEC rules with valid and invalid vectors in `testdata/consensus/`, a Python reference
   (`scripts/vectors/`) that decides every vector independently, fuzzing of the leaf decoder with a
   canonical re-encoding oracle ([SER-6]). All are in place.
2. **Anyone can spend 0x05 before activation ([LOCK-5]).** An output of version 0x05 created before
   activation, or mined while too few miners enforce the rule, can be taken by anyone. Every network
   activates at genesis, so no 0x05 output with a 32-byte program is ever in that window there; a later
   leaf version or network activated by height would be. Wallets MUST NOT create 0x05 outputs before
   activation (as [LOCK-5] already says), and nodes keep them non-standard until then ([LOCK-5],
   docs/LIP.md).
3. **Cost per weight unit.** A spend verifies at most `m ≤ 16` signatures and at most 9 hashes for the
   path, all paid for by witness weight; a leaf of 16 keys costs as much witness as a P2PQMS policy of 16.
   No separate limit seems needed, but it must be measured as ADR 0016 measured SLH-DSA
   (`docs/BENCHMARKS.md`'s worst-case blocks), with software SHA-256 too.
4. **Timelocks and reorganisations.** A timelocked branch can be valid in one block and invalid one block
   earlier. After a reorganisation, [POL-9] re-checks the mempool, as for any relative lock. Time-based
   relative locks are measured against the MTP of the block before the coin's ([TX-9]): a miner who moves
   timestamps within [BLK-7] and [BLK-8] can shift the opening of an heir's branch by up to about two
   hours. Acceptable for inheritance; it must be stated.
5. **Signature domains.** Handled by the leaf hash in the message and the new context; any change to §5 or
   the contexts must keep the three signature kinds (transaction, tree, message) apart.
6. **The rescue rule (ADR 0015) covers versions 1 and 2 only.** Tree keys must be [WAL-2] keys (a new
   account, proposal: account 2), and the draft rescue must be extended to tree leaves before 0x05 holds
   value, or tree coins would be frozen, not rescued, after an ML-DSA break ([WAL-2], ADR 0015's decision).
7. **New output kind, new places to get wrong:** an address version ([ADDR-1] gives addresses only to 1
   and 2), dust ([POL-3]), standardness ([POL-2]), the signature cache key ([POL-10] already covers it: the
   wtxid commits to the witness), PSLT records ([WAL-4]: the leaf, the path), and what a signer shows
   (`docs/SIGNER.md`): which branch is spent and its lock.

## Alternatives
| | What | For | Against |
|---|---|---|---|
| **A. Nothing** | 2-of-3 P2PQMS with the heir or a trustee as a cosigner | Works today | The cosigner can collude now; no delay; no vault |
| **B. Pre-signed timelocked transactions** | The holder signs, with a far `lock_time` ([TX-8]), a payment of every coin to the heir, and gives it to the heir; spending the coins earlier voids it | No consensus change: works today, with P2PQH or P2PQMS | Must be signed again after every coin movement; the fee is fixed at signing; the heir holds a transaction that becomes valid by itself, so the holder must keep moving coins before the date |
| **C. This ADR: a tree of policies** | One output with several branches, each keys and locks | Inheritance without re-signing; unused branches stay hidden; fits ADR 0004 | A soft fork with new consensus code; a new backup (the tree, not only the words) |
| **D. One extra field on P2PQMS** | A new version = P2PQMS plus one relative lock, no tree | Smaller | Two outputs for two branches; every branch's keys are public on spend; less useful |
| **E. A script language** | A general stack-based script, with a policy language compiled to it | Most general | Rejected by ADR 0004 (consensus surface, analysis cost) |
| **F. Covenants for real vaults** | Output templates that commit to the spending transaction, or a dedicated vault rule | Real vaults without deleted keys | A separate, harder decision; can come after C |

## What changes for users if this is ever adopted
- **Backups:** the 24 words no longer suffice. An heir needs the tree (every leaf, or at least their leaf
  and its path) and the holder's coins' outpoints. A tree record would join the recovery card ([WAL-9]).
- **Signers:** must show the branch, its keys and its lock before signing, and refuse a branch that is not
  theirs (`docs/SIGNER.md`, proposed records).

## Open questions
1. Whether to pursue this at all, or B (no consensus change) for inheritance only.
2. The limits: depth 8, `n ≤ 16`, which key types a leaf may hold.
3. Whether time-based relative locks are allowed (needed for waits over about 45 days with one-minute
   blocks), or only absolute ones for long waits.
4. Whether templates or covenants (F) are ever considered, and if so as a separate ADR.
5. Activation: at genesis, or a later soft fork by height (docs/LIP.md), and the order relative to the
   ADR 0016 decision.

**Answers (2026-12-11).** 1: pursued, for swaps as much as inheritance. 2: depth 8, `n ≤ 16`, ML-DSA-65
keys only. 3: time-based relative locks are allowed. 4: templates and covenants stay out (a separate ADR
if ever). 5: by height; regtest at genesis, the testnet later, main later still. Amended 2026-12-12: at
genesis on every network, main and the testnet included (the testnet starts a new chain).

**Consequences now.** SPEC §4 has the rules; `ltr-primitives` (`ptree`), `ltr-consensus` (validation,
height-aware witness rules, the signature-cache key), the mempool policy, PSLT records and the explorer
implement them; `testdata/consensus/rules.json` and `ptree.json` hold the vectors, decided again by the
Python reference (`scripts/vectors/rules_check.py`, `ptree_ref.py`), and `fuzz/` has a leaf-decoder target.
On every network 0x05 is a policy tree from genesis; `testdata/consensus/rules.json` (`tree_spends`) holds a
valid and two invalid spends per network at height 0. Still to do: the rescue rule for tree keys (risk 6) and
the verification benchmark (risk 3).
