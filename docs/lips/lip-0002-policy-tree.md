# LIP-2: policy-tree outputs (version 0x05)
- **Number:** LIP-2
- **Title:** Policy-tree outputs: several spending branches, each keys, timelocks and an optional hash lock, one revealed per spend
- **Type:** consensus (soft fork), with policy, address, PSLT and signer parts
- **Status:** `Final`. Active from genesis on every network: main, the public testnet (devnet) and regtest
  (ADR 0019, accepted). Complete, with vectors and a reference
  implementation.
- **Created:** 2026-12-07 (ADR 0019; leaf version 1 and the rule text of SPEC §4 on 2026-12-11; active from genesis on every network on 2026-12-12)
- **Activation:** genesis (height 0) on main, devnet and regtest

## Motivation
Three uses need "these keys, but only after a while, or only with a secret":
- **Inheritance**: the holder spends at any time, an heir only after the coins have not moved for a long time.
- **A simple vault**: a day-to-day key only after a delay, a cancel key at once.
- **Cross-chain swaps** (hash time-locked contracts with Bitcoin and Ethereum): the buyer claims with a
  secret whose SHA-256 hash is in the lock; the seller takes the coins back after a time if the buyer
  never claims; both can agree to end early.

Lataris outputs today are one ML-DSA-65 key (P2PQH, 0x01) or an M-of-N policy (P2PQMS, 0x02), with no
timelock or hash lock of their own. [LOCK-5] reserved version 0x05 for a policy tree. ADR 0019 sets out
the design, its consensus risks and the alternatives; this LIP is the rule text.

## Specification
The normative text is SPEC §4, rules [PT-TREE], [PT-LEAF], [PT-HASH], [PT-TIME] and [PT-SIG], with the
edits to [LOCK-5], [HASH-2], [BLK-12], §6.1 (`policy_tree_activation`), [ADDR-1], [POL-2], [POL-3],
[POL-10] and [WAL-4]. `policy_tree_activation` is 0 on every network. In short (all integers little-endian):
```
leaf_v0   = 0x00 ‖ m u8 ‖ n u8 ‖ n × (0x01 ‖ pk[1952]) ‖ relative u32 ‖ absolute u64
leaf_v1   = 0x01 ‖ (the same body) ‖ hash_lock[32]
leaf_hash = TaggedHash("LTR/ptleaf", leaf)     B(a, b) = TaggedHash("LTR/ptbranch", min(a,b) ‖ max(a,b))
witness   v0: [leaf, path, s_1 … s_n]          v1: [leaf, path, preimage, s_1 … s_n]
m_tree(i) = TaggedHash("LTR/ptsig", sighash(i) ‖ leaf_hash), ML-DSA-65, context "LATARIS/tree/v1"
```
- **[PT-TREE]** From `policy_tree_activation` (genesis on every network), a 0x05 output with a 32-byte program is a tree: folding
  `h ← B(h, s)` from the leaf hash over the path (0 to 8 hashes) MUST give the program. Other program
  lengths, and every 0x05 output below the activation, stay [LOCK-5]. The checks run in the order decode,
  fold, time, hash, slots, signatures, and a spend fails with the rule of the first that fails.
- **[PT-LEAF]** A leaf is invalid when its length is not exact, its version is not 0 or 1, a key type is
  not 0x01, `1 ≤ m ≤ n ≤ 16` fails, a key repeats, or `relative` has a bit outside 0–15 and 22 or bit 22
  with a zero value. Zero means no lock. A witness has `n` slots, exactly `m` filled, each 3,309 bytes.
- **[PT-HASH]** Version 1: the preimage is exactly 32 bytes and `SHA256(preimage) = hash_lock` (plain
  SHA-256, as `OP_SHA256` and the Ethereum precompile 0x02; an exception to ADR 0003).
- **[PT-TIME]** With `relative ≠ 0`: version ≥ 2, the input's sequence with bit 31 clear, the same bit 22,
  and low 16 bits at least the lock's ([TX-9] enforces it). With `absolute ≠ 0`: `lock_time` of the same
  kind and at least `absolute`, and the input's sequence not `0xFFFF_FFFF` ([TX-8] enforces it). One
  `lock_time` serves every input: the largest absolute wins, and leaves with absolutes of different kinds
  cannot be spent together.
- **[PT-SIG]** Every filled slot verifies under its key over `m_tree(i)`.

Policy: standard where active, dust 6,000 units (provisional, at least 3× a one-key version 1 claim).
Address: version 5 (`lt19…` on main) only where active and only when the caller says so. PSLT: input record 3 is
the leaf, 4 the path; a signer rebuilds the root, signs only a leaf holding its key, and a preimage never
travels in a PSLT.

## Rationale
See ADR 0019 for the alternatives: (A) 2-of-3 with the heir as a cosigner, (B) pre-signed timelocked
transactions, (D) one timelock on P2PQMS, (E) a script language, rejected by ADR 0004, and (F) covenants
for real vaults, left out. Specific choices:
- *Sorted branch hashing* needs no left/right bits in the path.
- *The leaf hash in the signed message* stops a signature made for one branch from being replayed in another
  branch that contains the same key with a different lock.
- *Plain SHA-256 for the hash lock* lets one secret open the same swap on Bitcoin and Ethereum.
- *One `lock_time` per transaction* rather than per input: per-input lock times would change [TX-8] for every
  transaction. The hazard (a claim and a refund in one transaction) is handled by "largest wins", vectors,
  and wallets spending one swap input per transaction.
- *ML-DSA-only leaves* keep the first version small; SLH-DSA or hybrid keys can come in a later leaf version.
- *Unknown leaf versions are refused*, not anyone-can-spend: a later leaf version is a new soft fork with its
  own activation.
- *A fixed check order* makes two implementations name the same rule for the same failure.

## Compatibility
A soft fork, active from genesis on every network, so no chain has a block where version 0x05 outputs with a
32-byte program are anyone-can-spend. Where a network activated it by height instead, 0x05 outputs would be
anyone-can-spend below that height, so **wallets MUST NOT create them before activation** ([LOCK-5]): a wallet
builds one only when its node reports the rule active for the next block. Nodes that do not enforce the rules
accept spends that enforcing nodes refuse, and follow the enforcing majority's chain while it has the most
work. The signature-cache key
([POL-10]) commits to the rules of the block's height, so a cache entry made under one rule set never
answers under another.

## Test vectors
- `testdata/consensus/rules.json` (scenario `main`, policy-tree steps): valid claim, refund (parent MTP =
  T + 1), joint, one-leaf tree, depth 8, `m < n`, every lock at its threshold, a 16-key leaf, two swap inputs
  with different leaves at one `lock_time`, two refunds with different absolutes at the larger one, two
  inputs one of which has no absolute; invalid: every [PT-LEAF] malformation, bad paths, preimages of 31 and
  33 bytes, wrong or absent, `m ± 1` signatures, a signature over the bare sighash, under the transaction
  context or with another leaf's hash, parent MTP = T, the wrong lock kind, a final sequence, a lock time
  below the larger absolute, mixed height and time absolutes; and a 0x05 output with a 31-byte program
  spent with no witness ([LOCK-5]). Generated by `crates/ltr-chain/examples/rule_vectors.rs`, replayed by
  `crates/ltr-chain/tests/rule_vectors.rs`, decided again by `scripts/vectors/rules_check.py`.
- `testdata/consensus/rules.json` (`tree_spends`): on main, devnet and regtest, a swap claim signed for the
  network's genesis, valid at heights 0, 1 and 1,000,000; the same claim signed for another network's genesis
  ([PT-SIG]) and with a wrong preimage ([PT-HASH]), invalid at height 0. Replayed by
  `crates/ltr-chain/tests/rule_vectors.rs` and decided again by `scripts/vectors/rules_check.py`.
- `testdata/consensus/ptree.json`: leaf encodings and verdicts, branch and path hashes, signature messages,
  [PT-TIME] and [PT-HASH] cases, written by `scripts/vectors/ptree_ref.py` from the SPEC alone and replayed
  by `crates/ltr-consensus/tests/ptree_vectors.rs`.
- Unit tests: every network enforces the rules from genesis and keeps 0x05 standard; the base rules (no
  activation) treat every 0x05 spend as anyone-can-spend; a reorganisation that lowers the median time past
  drops a refund from the mempool ([POL-9]).
- Fuzzing: `fuzz/fuzz_targets/ptree_leaf.rs` (canonical re-encoding, [SER-6]) and `ptree_witness.rs`.

## Security considerations
ADR 0019, "Consensus risks", in full. In short: new verification code that two implementations must agree on
bit for bit; outputs created before activation are anyone-can-spend; timestamps within [BLK-7] and [BLK-8]
let a miner move a time-based lock's opening by about two hours (a swap's margins carry one hour of it); a
refund at `T` mines once the parent block's median time past exceeds `T`, about 5 blocks behind the tip;
and the delay of a vault leaf counts from the coin's confirmation. A spend costs at most 16 ML-DSA
verifications and 9 tagged hashes, paid for by witness weight like a 16-key P2PQMS spend; the ADR 0016-style
benchmark is still to be run. The rescue rule (ADR 0015) does not cover tree keys yet: until it does, tree
coins would be frozen, not rescued, after an ML-DSA break.

## Reference implementation
`crates/ltr-primitives/src/ptree.rs` (leaves, hashes, the path fold), `crates/ltr-consensus/src/validation.rs`
(the rules) and `params.rs` (activation, height-aware witness rules), `crates/ltr-mempool/src/policy.rs`
(standardness and dust), `crates/ltr-wallet/src/pslt.rs` (records 3 and 4, signing and finalizing).

## Deployment
At genesis: `policy_tree_activation` is 0 on main, the public testnet (devnet) and regtest (SPEC §6.1). Main
launches with it; the testnet starts a new chain with it.
