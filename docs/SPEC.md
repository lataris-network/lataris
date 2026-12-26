# Lataris Protocol Specification

Status: **draft v0.1** (consensus sections §1–§6 are normative; §7–§9 describe node behaviour that is not consensus).
Every consensus rule has an identifier like `[TX-3]`. Code that enforces a rule cites the identifier, and
every rule has at least one valid and one invalid test vector, as JSON data in `testdata/consensus/`, for a
second implementation to use:
- `primitives.json` and `consensus.json`: the rules that are pure functions of bytes or numbers (hashing,
  encodings, compact targets, ASERT, subsidy, MTP), produced by the Python references in `scripts/vectors/`.
- `rules.json`: blocks for every rule of §3–§6, each with its expected result (accepted as the tip, stored on a
  side branch, rejected for a named rule, or not decodable) and the tip after it, plus address vectors and
  policy-tree spends on every network (`tree_spends`: a transaction, the outputs it spends, a network and a
  height, checked with that network's rules and genesis hash). A
  test (`crates/ltr-chain/tests/rule_vectors.rs`) requires a valid and an invalid vector for every rule of
  §3–§6. The one exception is the invalid case of [BLK-13], which needs a txid collision; a unit test plants
  the coin instead. `scripts/vectors/rules_check.py`, written from this document alone, checks every vector a
  second time (all but signature verification).
- `savings_heights.json`: spends of version 0x03 and 0x04 outputs below, at and above an activation height, and
  without one ([LOCK-5]–[LOCK-7]), with every network's genesis hash. The heights are the vectors' own: §6.1 has
  each network's. `rules_check.py` checks them too, signatures included.
- `testdata/randomx/vectors.json`: RandomX-LTR known answers ([POW-4]), and `pow_oracle.json`: the RandomX-LTR
  output for every block of `rules.json`. Both come from go-randomx (`scripts/randomx_cross.sh`), an
  implementation independent of the node's; `rules_check.py` computes the key schedule ([POW-2]) itself and
  reads RandomX outputs only from the oracle.

Rust tests also name the rules they cover in a `// covers: [ID]` comment, and
`crates/ltr-consensus/tests/rule_coverage.rs` fails if any identifier is not covered.

Change process: the spec changes first (with the ADR, if the decision is new), then the code, in the same commit.

The keywords MUST, MUST NOT, SHOULD and MAY are used as in RFC 2119.

---

## §0 Conventions

- **[CONV-1]** All fixed-width integers are encoded **little-endian**.
- **[CONV-2]** A `Hash256` is 32 bytes. It is displayed as lowercase hex of the bytes **in their natural order**
  (the display is never byte-reversed).
- **[CONV-3]** When a hash is compared against a proof-of-work target, it is read as a **big-endian** unsigned
  256-bit integer. (The hash compared is the proof-of-work hash of [POW-3]; the block id of [HASH-3] is not a
  proof of work and looks random.)
- `‖` is byte concatenation. `SHA256` is FIPS 180-4 SHA-256. `SHA256d(x) = SHA256(SHA256(x))`.
- 1 coin = 10^8 base units. `MAX_MONEY = 21_000_000 × 10^8` base units.

## §1 Hashing

- **[HASH-1]** Tagged hash: `TaggedHash(tag, x) = SHA256(SHA256(tag) ‖ SHA256(tag) ‖ x)` where
  `tag` is the UTF-8 bytes of the tag name. Implementations MAY precompute the 64-byte tag prefix.
- **[HASH-2]** The tags in use. A tag MUST NOT be reused for a different purpose.

  | Tag | Used for |
  |---|---|
  | `LTR/txid` | transaction id (§3) |
  | `LTR/wtxid` | witness transaction id (§3) |
  | `LTR/merkle` | merkle inner node (§1) |
  | `LTR/sighash` | signature message (§5) |
  | `LTR/p2pqh` | single-key output program (§4) |
  | `LTR/p2pqms` | multisig output program (§4) |
  | `LTR/addrman` | address-manager bucket placement ([P2P-9], not consensus) |
  | `LTR/sigcache` | signature-cache entries ([POL-10], not consensus) |
  | `LTR/p2pid` | a node's identity fingerprint ([P2P-16], not consensus) |
  | `LTR/p2pauth` | an authentication request ([P2P-16], not consensus) |
  | `LTR/cmpct` | a transaction's short id in a compact block ([P2P-17], not consensus) |
  | `LTR/presync` | a header pre-sync commitment ([P2P-19], not consensus) |
  | `LTR/cfilter` | a compact block filter's hash ([P2P-20], not consensus) |
  | `LTR/cfheader` | a compact block filter header ([P2P-20], not consensus) |
  | `LTR/p2slh` | SLH-DSA output program ([LOCK-6]) |
  | `LTR/p2hyb` | hybrid output program ([LOCK-7]) |
  | `LTR/ptleaf` | a policy-tree leaf ([PT-TREE]) |
  | `LTR/ptbranch` | a policy-tree inner node ([PT-TREE]) |
  | `LTR/ptsig` | a policy-tree signature message ([PT-SIG]) |
  | `LTR/swappre` | a swap secret from its wallet key (wallet, not consensus) |
  | `LTR/swapmemo` | a swap memo's keystream (wallet, not consensus) |
  | `LTR/swapterms` | a swap maker's signed terms (wallet, not consensus) |

  The string `LTR/RandomX/1` is reserved too: it is the Argon2 salt of RandomX-LTR ([POW-4]), not a tag, and no tag
  may take it.

- **[HASH-3]** Block hash (the block id): `SHA256d(header_bytes)` over the 120-byte header encoding of §6. It
  names blocks everywhere (`prev_hash`, locators, inventories, merkle proofs, filters). It is not the proof of
  work: that is RandomX-LTR ([POW-3]), keyed by an earlier block's id ([POW-2]).
- **[HASH-4]** Merkle root of a non-empty list of 32-byte leaves `L`:
  - If `|L| = 1` the root is `L[0]`.
  - Otherwise pair leaves left to right; each pair becomes `TaggedHash("LTR/merkle", left ‖ right)`. An
    **odd last element is carried up unchanged** (never duplicated). Repeat until one element remains.
  - Rationale: with no duplication, two different transaction lists can never share a root by repeating a
    last element (a mutated-merkle attack); leaves are always tagged txids/wtxids and inner nodes use a
    different tag, so a leaf can never be passed off as an inner node (nor can a 64-byte transaction be read
    as an inner node's two child hashes).
- **[HASH-5]** The merkle root of an empty list is undefined; a block with no transactions is invalid ([BLK-2]).

## §2 Serialization

- **[SER-1]** `CompactSize` encodes an unsigned integer `n` as:
  `n < 0xFD` → 1 byte; `n ≤ 0xFFFF` → `0xFD` + u16; `n ≤ 0xFFFF_FFFF` → `0xFE` + u32; else `0xFF` + u64.
- **[SER-2]** A decoder MUST reject a non-minimal CompactSize (e.g. `0xFD 0x10 0x00`).
- **[SER-3]** `Bytes` = `CompactSize(len) ‖ len bytes`. `Vec<T>` = `CompactSize(count) ‖ count × T`.
- **[SER-4]** Every length and count has a cap, checked **before** any allocation. Caps are listed per type;
  exceeding one is a decode error.
- **[SER-5]** Decoding a consensus object MUST consume the input exactly. Trailing bytes are a decode error.
- **[SER-6]** Encoding is canonical: for every valid object, `encode(decode(b)) = b`, and there is exactly one
  encoding per object.

## §3 Transactions

```
OutPoint   = txid: Hash256 ‖ vout: u32                              (36 bytes)
TxIn       = prevout: OutPoint ‖ sequence: u32                      (40 bytes)
OutputLock = version: u8 ‖ program: Bytes        (program ≤ 80 bytes)
TxOut      = value: u64 ‖ lock: OutputLock
Witness    = Vec<Bytes>                          (≤ 20 items, each ≤ 40_000 bytes)
Transaction (wire) =
    version: u32
  ‖ inputs:  Vec<TxIn>       (count ≤ 100_000; [TX-3] requires at least 1)
  ‖ outputs: Vec<TxOut>      (count ≤ 100_000; [TX-3] requires at least 1)
  ‖ lock_time: u64
  ‖ witnesses: one Witness per input, no count prefix (the count equals the input count)
```

- **[TX-1]** The **base encoding** is the wire encoding without the witnesses.
  `txid = TaggedHash("LTR/txid", base)`; `wtxid = TaggedHash("LTR/wtxid", wire)`.
  Witness data can never change a txid.
- **[TX-2]** `weight = 4 × len(base) + (len(wire) − len(base))`. Witness bytes are discounted 4×.
- **[TX-3]** A transaction has at least one input and at least one output.
- **[TX-4]** Each output value ≤ `MAX_MONEY`, and the sum of output values ≤ `MAX_MONEY`, computed with
  checked arithmetic.
- **[TX-5]** No two inputs of one transaction spend the same outpoint.
- **[TX-6]** A **coinbase** has exactly one input whose prevout is `txid = 0³², vout = 0xFFFF_FFFF`
  ("null prevout") and sequence `0xFFFF_FFFF`. Its witness is exactly one item of 0–100 bytes (miner data /
  extranonce). A non-coinbase transaction MUST NOT have a null prevout.
- **[TX-7]** A coinbase's `lock_time` MUST equal the height of its block. (This makes every coinbase txid
  unique, so no rule about duplicate coinbase txids is needed.) Coinbases are exempt from [TX-8].
- **[TX-8]** Finality (absolute lock time). A transaction is final at block height `h` with median-time-past
  `mtp` if any of:
  `lock_time = 0`; `lock_time < 500_000_000 ∧ lock_time < h`; `lock_time ≥ 500_000_000 ∧ lock_time < mtp`;
  every input has `sequence = 0xFFFF_FFFF`.
- **[TX-9]** Relative lock time applies when `version ≥ 2`, per input, when bit 31 of
  `sequence` is clear: bit 22 selects time (units of 512 s, measured against the MTP of the block before the
  one that created the spent output) or height; the low 16 bits are the value. The input is spendable only once
  the required depth or time has passed.
- **[TX-10]** Versions other than 1 and 2 are valid by consensus but non-standard (not relayed).

## §4 Output locks, witnesses and addresses

| version | name | program | spend witness |
|---|---|---|---|
| 0x00 | data carrier | 0–80 bytes, arbitrary | unspendable |
| 0x01 | P2PQH | 32 bytes: `TaggedHash("LTR/p2pqh", pk)` | `[pk (1952 B), sig (3309 B)]` |
| 0x02 | P2PQMS (M-of-N) | 32 bytes: `TaggedHash("LTR/p2pqms", policy)` | `[policy, s_1 … s_N]` |
| 0x03 | P2SLH, where active ([LOCK-6]) | 32 bytes: `TaggedHash("LTR/p2slh", pk)` | `[pk (32 B), sig (7856 B)]` |
| 0x04 | hybrid, where active ([LOCK-7]) | 32 bytes: `TaggedHash("LTR/p2hyb", pk_ml ‖ pk_slh)` | `[pk_ml (1952 B), pk_slh (32 B), sig_ml (3309 B), sig_slh (7856 B)]` |
| 0x05 | policy tree, where active ([PT-TREE]) | 32 bytes: the root of a tree of leaves | `[leaf, path, s_1 … s_n]`, or `[leaf, path, preimage, s_1 … s_n]` for a version 1 leaf |
| 0x06–0xFF (and 0x03, 0x04, 0x05 where not active) | reserved | 0–80 bytes | any (see [LOCK-5]) |

- **[LOCK-1]** Data-carrier outputs are provably unspendable; they MUST have `value = 0` and are never
  added to the UTXO set.
- **[LOCK-2]** P2PQH spend: the witness has exactly two items: `pk` of exactly 1,952 bytes (ML-DSA-65 public
  key encoding, FIPS 204) and `sig` of exactly 3,309 bytes. `TaggedHash("LTR/p2pqh", pk)` MUST equal the
  program, and `ML-DSA-65.Verify(pk, sighash(i), sig, ctx = "LATARIS/tx/v1")` MUST succeed (§5).
- **[LOCK-3]** P2PQMS policy encoding: `m: u8 ‖ n: u8 ‖ pk_1 ‖ … ‖ pk_n` with `1 ≤ m ≤ n ≤ 16`, each `pk_j`
  1,952 bytes, and no two `pk_j` equal (compared byte for byte, adjacent or not): a policy that lists a key
  twice is invalid whatever its signatures, since one key would count as two signers. The witness is
  `[policy, s_1, …, s_n]`: each `s_j` is either empty or a 3,309-byte signature that verifies under `pk_j`;
  exactly `m` of them are non-empty. The hash of `policy` MUST equal the program. The distinct-key condition
  applies on every network at every height, genesis included: it was added before any main network
  existed, so it has no activation height. An output committing to such a policy can still be created, but
  never spent.
- **[LOCK-4]** A version 0x01 or 0x02 program MUST be exactly 32 bytes, otherwise the output is invalid.
- **[LOCK-5]** Reserved versions are **valid and anyone-can-spend by consensus** (with any witness),
  and **non-standard**: nodes do not relay transactions that create or spend them. This is the soft-fork path
  for new signature schemes. Wallets MUST NOT create them. The reserved versions are 0x06–0xFF; 0x03 and
  0x04 in every block below the network's `slh_dsa_activation` height (§6.1): on main and devnet that is
  every block (no activation height is set: genesis or a later soft fork is not decided, ADR 0016),
  on regtest none; and 0x05 in every block below the network's `policy_tree_activation` height (§6.1), and
  at every height when its program is not 32 bytes: every network activates 0x05 at genesis (ADR 0019), so
  on main, devnet and regtest only the programs that are not 32 bytes. No proposal may give 0x03, 0x04 or
  0x05 another meaning than [LOCK-6], [LOCK-7] and [PT-TREE].
- **[LOCK-6]** P2SLH spend, in a block at or above `slh_dsa_activation`: the spent output has version 0x03, and
  the witness has exactly two items: `pk` of exactly 32 bytes (an SLH-DSA-SHA2-128s public key,
  `PK.seed ‖ PK.root`, FIPS 205) and `sig` of exactly 7,856 bytes. `TaggedHash("LTR/p2slh", pk)` MUST equal the
  program, and `SLH-DSA.Verify(pk, sighash(i), sig, ctx = "LATARIS/tx/v1")` MUST succeed ([SIG-5]). [LOCK-4]
  does not apply to versions 0x03 and 0x04: an output of either version with a program of any length up to
  80 bytes is valid to create at every height, before and after activation (standard only with a 32-byte
  program and where active, [POL-2]). A version 0x03 program that is not 32 bytes can never equal that hash: such
  an output is unspendable while this rule is active.
- **[LOCK-7]** Hybrid spend, in a block at or above `slh_dsa_activation`: the spent output has version 0x04, and
  the witness has exactly four items `[pk_ml, pk_slh, sig_ml, sig_slh]` of exactly 1,952, 32, 3,309 and 7,856
  bytes. `TaggedHash("LTR/p2hyb", pk_ml ‖ pk_slh)` MUST equal the program; **both**
  `ML-DSA-65.Verify(pk_ml, sighash(i), sig_ml, ctx)` ([SIG-2]) and `SLH-DSA.Verify(pk_slh, sighash(i), sig_slh,
  ctx)` ([SIG-5]) MUST succeed, over the same `sighash(i)` and `ctx = "LATARIS/tx/v1"`. A hybrid coin stays safe
  while either scheme holds. As for [LOCK-6], [LOCK-4] does not apply: a version 0x04 output whose program is
  not 32 bytes is valid to create at every height (non-standard, [POL-2]) and unspendable while this rule is
  active.
  Implementations check the ML-DSA signature first; when both fail, the failure is reported as [SIG-2].
- **[PT-TREE]** Policy-tree spend (ADR 0019), in a block at or above the network's `policy_tree_activation`
  (§6.1; 0, genesis, on every network): the spent output has version 0x05 and a 32-byte program, the root of a tree of *leaves*
  ([PT-LEAF]). The witness is `[leaf, path, s_1, …, s_n]` for a leaf of version 0, and
  `[leaf, path, preimage, s_1, …, s_n]` for a leaf of version 1. With
  `leaf_hash = TaggedHash("LTR/ptleaf", leaf)` and an inner node of children `a`, `b` written
  `B(a, b) = TaggedHash("LTR/ptbranch", min(a, b) ‖ max(a, b))` (the two 32-byte strings compared byte by
  byte, so a path needs no left or right bits): `path` is 0 to 8 sibling hashes, from the leaf up, so its
  length is a multiple of 32 and at most 256 bytes; starting from `h = leaf_hash`, `h ← B(h, s)` for each
  32-byte `s` of `path` in order MUST end at the program. A tree of one leaf has the leaf hash as its root.
  A version 0x05 output whose program is not 32 bytes, and every version 0x05 output in a block below the
  activation, stays [LOCK-5]: valid to create and anyone-can-spend. This is a soft fork: every spend valid
  under [PT-TREE]–[PT-SIG] is valid under [LOCK-5].
  A spend is checked in this order, and fails with the rule of the first check that fails: (1) the witness
  has an item 0 that is a valid leaf ([PT-LEAF]); (2) it has an item 1, the path, which folds to the program
  as above ([PT-TREE]); (3) the leaf's locks ([PT-TIME]); (4) for a version 1 leaf, item 2 ([PT-HASH]);
  (5) the remaining items are the signature slots ([PT-LEAF]); (6) every filled slot verifies ([PT-SIG]).
- **[PT-LEAF]** A leaf is, with all integers little-endian:
  ```
  leaf_v0 = 0x00 ‖ m u8 ‖ n u8 ‖ n × (key_type u8 = 0x01 ‖ pk (1,952 bytes, ML-DSA-65)) ‖ relative u32 ‖ absolute u64
  leaf_v1 = 0x01 ‖ m u8 ‖ n u8 ‖ n × (0x01 ‖ pk) ‖ relative u32 ‖ absolute u64 ‖ hash_lock (32 bytes)
  ```
  so a version 0 leaf is exactly `15 + 1,953·n` bytes and a version 1 leaf `47 + 1,953·n` (at most 31,295).
  A leaf is invalid when: its first byte (the leaf version) is not 0 or 1; `1 ≤ m ≤ n ≤ 16` does not hold;
  its length is not exactly the one its version and `n` give; a `key_type` is not 0x01; two of its keys are
  equal (byte for byte, as in [LOCK-3]); or `relative` has a bit set outside bits 0–15 and bit 22, or has
  bit 22 set and its low 16 bits zero. **Zero means no lock:** `relative = 0` and `absolute = 0` impose
  nothing (never "wait zero"). A time-based `relative` is written `0x0040_0000 | v` with `1 ≤ v ≤ 0xFFFF`,
  units of 512 s as in [TX-9]; a height-based one is `v` with `1 ≤ v ≤ 0xFFFF`. An `absolute` below
  500,000,000 is a height, one at or above it a Unix time, as in [TX-8]. The signature slots are the
  witness items after the path (version 0) or after the preimage (version 1): there MUST be exactly `n` of
  them, each empty or exactly 3,309 bytes, and exactly `m` non-empty; slot `j` belongs to the leaf's key `j`.
- **[PT-HASH]** For a version 1 leaf, item 2 of the witness, the preimage, MUST exist, be exactly 32 bytes,
  and satisfy `SHA256(preimage) = hash_lock`: plain SHA-256, not a tagged hash (an explicit exception to
  ADR 0003, so that the same secret opens a Bitcoin `OP_SHA256` lock and the Ethereum precompile 0x02).
  A version 0 leaf has no preimage item.
- **[PT-TIME]** The leaf's locks are checked against the spending transaction `tx` and this input; with
  `lt = tx.lock_time`:
  - if `relative ≠ 0`: `tx.version ≥ 2`; the input's `sequence` has bit 31 clear, bit 22 equal to bit 22 of
    `relative`, and low 16 bits at least those of `relative`. [TX-9] then enforces the wait.
  - if `absolute ≠ 0`: `lt` is of the same kind as `absolute` (both below 500,000,000 or both at or above
    it), `lt ≥ absolute`, and the input's `sequence` is not `0xFFFF_FFFF`. [TX-8] then enforces it.

  A transaction has one `lock_time`, so every policy-tree input is checked against the same `lt`: the
  largest `absolute` among the inputs decides how late the transaction can be mined; leaves whose
  absolutes are of different kinds can never be spent in one transaction (each is valid, they are only
  unspendable together); a leaf with `absolute = 0` constrains nothing. A wallet spends one swap input per
  transaction (policy, not consensus).
- **[PT-SIG]** Every filled slot `s_j` MUST satisfy `ML-DSA-65.Verify(pk_j, m_tree(i), s_j, ctx)` (pure mode,
  [SIG-4]'s strict decoding) with `m_tree(i) = TaggedHash("LTR/ptsig", sighash(i) ‖ leaf_hash)` (§5's
  `sighash`) and the context `ctx = "LATARIS/tree/v1"` (15 bytes). The leaf hash binds a signature to its
  branch, so a key that sits in two leaves cannot have a signature made for one used in the other; the
  context keeps tree signatures apart from transaction signatures ([SIG-2]) and message signatures
  ([WAL-11]). A spend verifies at most 16 signatures and computes at most 9 tagged hashes for its path.
- **[ADDR-1]** Addresses are Bech32m (the checksummed base-32 address format of BIP350). Human-readable part: `lt` (main), `tlt` (devnet), `rlt` (regtest).
  Data = `[version as one 5-bit value] ‖ convertbits(program, 8→5, pad)`. Versions 0x01 (P2PQH, `lt1p…`) and
  0x02 (P2PQMS, `lt1z…`) have addresses on every network. Versions 0x03 (P2SLH, `lt1r…`) and 0x04 (hybrid,
  `lt1y…`) have addresses, under the same HRPs, only on a network whose `slh_dsa_activation` is set and reached
  by the next block ([LOCK-6], [LOCK-7]; ADR 0020, option A); wallets wait some blocks more ([WAL-12]). A decoder that has no chain state takes that
  state from its caller and rejects versions 0x03 and 0x04 unless the caller says they are active; a static
  per-network table is allowed only for an activation at genesis (for 0x03 and 0x04, regtest). Version 0x05
  (policy tree, `lt19…` on main, `tlt19…` on devnet, `rlt19…` on regtest) has an address in the same way,
  only on a network whose `policy_tree_activation` is set and reached by the next block (every network, from
  genesis), and only when the caller says so; a decoder that has not been told rejects it as an unsupported
  version, as before. Decoders MUST reject: every
  other version (0x00 and 0x06 to 0x10, which generic Bech32m address decoders accept by default), versions
  0x03, 0x04 and 0x05 where they are not active, the wrong checksum constant (plain Bech32), mixed case, the wrong
  HRP for the network, a program length other than 32, and non-zero padding. Vectors:
  `packages/sdk/vectors/wal8.json` (`address_vectors`; each case's `active_versions` names the savings
  versions its caller says are active), checked by `scripts/vectors/bech32m_ref.py --check`.

## §5 Signature hash

The message signed for input `i` of transaction `tx`, spending outputs `spent[0..n]`:

```
sighash(i) = TaggedHash("LTR/sighash",
      genesis_hash                       32  (network replay protection)
    ‖ sighash_type: u8                    1  (0x01 = ALL; the only type defined)
    ‖ tx.version: u32                     4
    ‖ tx.lock_time: u64                   8
    ‖ SHA256(‖ over inputs: prevout)      32
    ‖ SHA256(‖ over spent: value u64)     32
    ‖ SHA256(‖ over spent: OutputLock)    32  (as encoded in §3)
    ‖ SHA256(‖ over inputs: sequence u32) 32
    ‖ SHA256(‖ over outputs: TxOut)       32
    ‖ i: u32                              4 )
```

- **[SIG-1]** Every input commits to the amounts and locks of **all** spent outputs, so an
  offline signer can verify the fee without the previous transactions.
- **[SIG-2]** Signatures are ML-DSA-65 (FIPS 204, pure mode, not HashML-DSA) over the 32-byte `sighash(i)`, with the
  context string `"LATARIS/tx/v1"` (13 bytes). Signers SHOULD use the hedged (randomized) variant.
- **[SIG-3]** A signature is exactly 3,309 bytes and means `SIGHASH_ALL`. Other lengths are invalid. New sighash
  types arrive only with new output versions ([LOCK-5]).
- **[SIG-4]** Public keys and signatures MUST be decoded strictly per FIPS 204; any encoding FIPS 204 verification
  rejects is invalid. Implementations MUST agree bit-for-bit (differential tests across two implementations).
- **[SIG-5]** SLH-DSA signatures ([LOCK-6], [LOCK-7]) are SLH-DSA-SHA2-128s (FIPS 205, Table 2: n = 16,
  h = 63, d = 7, h′ = 9, a = 12, k = 14, lg w = 4, m = 30), pure mode (`SLH-DSA.Verify`, Algorithm 24, not
  HashSLH-DSA) over the 32-byte `sighash(i)` with the context string `"LATARIS/tx/v1"`: the message verified is
  `0x00 ‖ 0x0D ‖ "LATARIS/tx/v1" ‖ sighash(i)`. A public key is exactly 32 bytes and a signature exactly 7,856
  bytes; every byte string of those lengths is a valid encoding, and verification decides. A signature means
  `SIGHASH_ALL`. Signers SHOULD use the hedged variant (fresh `opt_rand`).

## §6 Blocks and consensus

```
BlockHeader (120 bytes) =
    version: u32 ‖ prev_hash: Hash256 ‖ merkle_root: Hash256 ‖ witness_root: Hash256
  ‖ time: u64 ‖ bits: u32 ‖ nonce: u64
Block = header ‖ txs: Vec<Transaction>   (count ≤ 100_000, a decoding cap that [BLK-4] makes unreachable;
                                          [BLK-2] requires at least 1)
```

- [BLK-1] *Withdrawn* (ADR 0022): proof of work by `SHA256d(header)`. Replaced by [POW-1]–[POW-4]; the
  identifier is never reused.
- **[POW-1]** `bits` is a valid compact target and `target(bits)` ≤ the network's `pow_limit` (§6.1). `bits` is a
  compact target: the top byte is a size `s` in bytes, bit 23 a sign bit and the low 23 bits a mantissa `m`;
  `target(bits) = m × 256^(s − 3)`, or `floor(m / 256^(3 − s))` when `s < 3`. An encoding with the sign bit set
  and `m ≠ 0` (negative), one whose target does not fit in 256 bits (overflowing), and one whose target is zero
  are invalid. An encoding can be more than one of these (`0x01800001` is negative and its target is zero); which
  one a node names is not specified.
- **[POW-2]** The key of a block at height `h` is the id ([HASH-3]) of its own ancestor at height
  `seed_height(h) = 0 if h ≤ E + G, else ⌊(h − G − 1) / E⌋ · E`, with the network's epoch `E` and lag `G` (§6.1).
  So the key changes every `E` blocks, `G` blocks after the block that gives it, and a block on any branch is keyed
  by its own chain: a reorganisation needs no rule of its own.
- **[POW-3]** `pow_hash = RandomX-LTR(key = K(h), input = the 120 header bytes)`, read as a big-endian integer
  ([CONV-3]), is ≤ `target(bits)`. The input includes the nonce (a u64 at byte 112).
- **[POW-4]** RandomX-LTR is RandomX as specified in `doc/specs.md` of the reference implementation at release
  v2.0.1 (commit `aaafe71322df6602c21a5c72937ac284724ae561`), version 2 (`RANDOMX_FLAG_V2`: 384-instruction
  programs), with every parameter at its default except the Argon2 salt, which is the 13 ASCII bytes
  `LTR/RandomX/1`. The key is the 32 bytes of the block id; the output is 32 bytes. Known answers are in
  `testdata/randomx/vectors.json`.
- **[BLK-2]** At least one transaction; the first is a coinbase ([TX-6]) and no other is.
- **[BLK-3]** `merkle_root` = merkle root ([HASH-4]) of the txids; `witness_root` = merkle root of the wtxids
  (coinbase included).
- **[BLK-4]** Block weight = sum of transaction weights + 4 × (120 + len(CompactSize(tx count))), that is
  4 × (header and count bytes); it must be ≤ the network's `max_block_weight` (§6.1).
- **[BLK-5]** No duplicate txids in a block.
- **[BLK-6]** `bits` equals the value given by the difficulty algorithm ([DIFF-1]) for this height.
- **[BLK-7]** `time` > MTP(parent). `MTP(b)` is the median of the times of `b` and its up to 10 ancestors
  (sorted; with `n` values the median is element `n / 2`).
- **[BLK-8]** `time` ≤ local adjusted time + 7,200 s. Failing this is **temporary**: the block is not marked
  permanently invalid and may be accepted later.
- **[BLK-9]** All transactions are final ([TX-8], [TX-9]) at this block's height and the previous block's MTP.
- **[BLK-10]** Transactions apply to the UTXO set one after another, in block order. Every non-coinbase input
  spends an output that is unspent at that point: one from an earlier block, or one created by an earlier
  transaction in the same block (never a later one, and never one an earlier transaction already spent).
  An output of a coinbase created at height `c` may be spent only in a block at height
  `≥ c + coinbase_maturity` (the network's, §6.1).
- **[BLK-11]** For each non-coinbase transaction, sum(inputs) ≥ sum(outputs); fee = difference.
  The coinbase output sum ≤ `subsidy(height) + Σ fees`.
- **[BLK-12]** All witnesses are valid ([LOCK-2], [LOCK-3], and where active [LOCK-6], [LOCK-7] and
  [PT-TREE]–[PT-SIG]).
- **[BLK-13]** No transaction creates an outpoint that already exists unspent in the UTXO set.
- **[SUBSIDY-1]** `subsidy(h) = 0` for `1 ≤ h ≤ launch_free_blocks` (the launch's free period, ADR 0013);
  otherwise `subsidy(h) = initial_subsidy >> (h / halving_interval)`, and 0 once the shift reaches 64, with all
  three values the network's (§6.1). The function is for `h ≥ 1`: the genesis block, height 0, is not checked by
  [BLK-11] and issues nothing ([GEN-1]), whatever an implementation's function returns for 0. In total at most
  2,097,839,472,700,000 units are issued on main (20,978,394.727 LTR: the 4,320 free blocks and the genesis block
  issue nothing), 2,099,999,472,700,000 on devnet and 2,099,994,997,690,000 on regtest, all below `MAX_MONEY`
  (ADR 0011, ADR 0013). These are ceilings: a coinbase may claim less ([BLK-11]).
- **[CHAIN-1]** The active chain is the valid chain with the most cumulative work, where the work of a block is
  `floor(2^256 / (target + 1))`. Ties go to the chain seen first.
  A node keeps each block's chain work in its index as the work of its parent plus its own, for a block on an
  invalid chain too, and computes it again from the headers at every start and when the operator reconsiders a
  block.
- **[DIFF-1]** Difficulty is **ASERT** (the aserti3-2d algorithm: absolutely scheduled, exponentially rising targets), evaluated for
  every block and **anchored at block 1**, the first block mined after genesis. Block 1 has `bits = genesis.bits`.
  A network with a launch period (`launch_until = R > 0`, §6.1, ADR 0013) **re-anchors at block R**.
  For a block at height `h ≥ 2` whose parent `P` is at height `h − 1`, target spacing `T`, and:
  - if `R = 0` or `P.height < R`: `A` the height-1 ancestor of `P`, `anchor_target = target(genesis.bits)`, and
    `L = launch_half_life` when `R > 0`, else the network's ASERT half-life;
  - if `P.height ≥ R > 0`: `A` the height-`R` ancestor of `P` (`P` itself when `P.height = R`),
    `anchor_target = target(A.bits)`, and `L` the network's ASERT half-life;
  ```
  time_delta   = P.time − A.time                              (signed, exact: the times are u64)
  height_delta = P.height − A.height
  exponent     = ((time_delta − T × height_delta) × 65536) / L         (signed, truncated toward zero)
  shifts       = exponent >> 16                               (arithmetic shift: floor)
  frac         = exponent & 0xFFFF
  factor       = 65536 + ((195766423245049·frac + 971821376·frac² + 5127·frac³ + 2^47) >> 48)
  t            = anchor_target × factor, shifted left by shifts (right by −shifts if negative), then >> 16
  next_target  = 1 if t = 0; pow_limit if t > pow_limit; else t
  bits         = compact(next_target)
  ```
  Intermediate values are exact (at least 512-bit). A network with `no_retarget` uses `bits = pow_limit` always.
  On schedule (`P.time = A.time + T·(P.height − A.height)`) the exponent is 0 and the target equals the anchor target;
  every `L` seconds behind schedule doubles the target (halves the difficulty). Anchoring at block 1 rather than
  at genesis means a network starts at its genesis difficulty whenever mining begins. With a genesis anchor, a
  network started long after its genesis timestamp would first mine one minimum-difficulty block for every `T`
  seconds since genesis. The miner of block 1 can move the anchor by at most the [BLK-8] limit of 2 hours,
  which shifts every later target by at most `2^(7200/L)`. The re-anchor at block R carries block R's difficulty
  over unchanged (a child of R takes R's bits), so the switch from the short launch half-life to the long one is
  continuous.
- **[GEN-1]** The genesis block of each network is fixed in code (§6.1). Its coinbase has one data-carrier output
  of value 0 with the genesis message; **there is no premine**.

### §6.1 Network parameters

The public test network, named testnet in every user interface, has the identifier devnet.

| | main | devnet | regtest |
|---|---|---|---|
| target block time | 60 s (ADR 0011) | 30 s | 600 s (mined on demand) |
| ASERT half-life | 172,800 s | 1,800 s | — (`no_retarget`) |
| launch: free blocks / half-life / until | 4,320 / 3,600 s / 43,200 (ADR 0013) | none | none |
| pow_limit (compact), [POW-1] | `0x1f00ffff` | `0x1f3fffff` | `0x207fffff` |
| genesis bits (ASERT anchor) | `0x1f00ffff` | `0x1f00ffff` | `0x207fffff` |
| genesis nonce | 0 | 0 | 0 |
| RandomX epoch `E` / lag `G` ([POW-2]) | 4,096 / 128 | 2,048 / 64 | 64 / 8 |
| address HRP | `lt` | `tlt` | `rlt` |
| P2P / RPC port | 47333 / 47332 | 47433 / 47432 | 47533 / 47532 |
| P2P magic | `A7 4D 41 49` | `A7 44 45 56` | `A7 52 45 47` |
| initial subsidy | 5 × 10^8 (5 LTR) | 5 × 10^8 | 50 × 10^8 |
| halving interval | 2,100,000 (about 4 years) | 2,100,000 | 210,000 |
| coinbase maturity | 1,000 (about 16.7 h) | 100 | 100 |
| max block weight | 800,000 | 800,000 | 16,000,000 |
| `slh_dsa_activation` ([LOCK-6], [LOCK-7]) | none (not decided, ADR 0016) | none | 0 (from genesis) |
| wait after it before wallets offer savings ([WAL-12], not consensus) | 1,440 blocks | 2,880 blocks | 0 |
| `policy_tree_activation` ([PT-TREE]) | 0 (from genesis, ADR 0019) | 0 (from genesis) | 0 (from genesis) |

Shared: MTP window 11. Main's maturity (1,000 blocks, about 16.7 hours) and halving interval (2,100,000
blocks, about four years) were chosen for the time they take (ADR 0011). Its weight per hour is 48,000,000
WU, 800,000 WU a minute (ADR 0011 amendment 1). Regtest pays 50 LTR a block, halving every 210,000 blocks,
with a maturity of 100 blocks, so tests reach spendable coins after 101 blocks of 50 LTR.

Proof of work is RandomX-LTR ([POW-3], ADR 0022), so the limits count RandomX hashes. Main's `pow_limit` and
genesis bits (about 2^16 hashes per block) are a minute or so of one laptop mining in fast mode, low enough that
the launch period (ADR 0013) finds the real hash rate from below. The devnet's genesis bits (also about 2^16)
give 30-second blocks at about 2,000 hashes a second, a few desktops, which is what the test network expects at
opening (docs/BENCHMARKS.md). ASERT needs at least `(L / T) × log2(r)` = 60·log2(r) blocks to absorb a hash rate
`r` times off, so a starting difficulty near the real hash rate is what lets it settle in a couple of hundred
blocks rather than a thousand. The devnet's `pow_limit` is 64× easier (about 2^10 hashes), so slower machines can
still mine it.
Genesis block (every network): version 1, `prev_hash = 0³²`, the network's genesis time below, the `bits` above,
and nonce 0: genesis is not mined (it is exempt from proof of work, and its id is the key of the blocks after it,
[POW-2]). Its only transaction is a coinbase with `lock_time = 0`, witness `[network name]` (one item: the ASCII
bytes `main`, `devnet` or `regtest`, which makes every network's genesis hash, and so its sighash domain,
distinct), and one output: value 0, data carrier with the network's genesis message.
- **Main, the launch block:** `time = 1797261270` (2026-12-14T15:14:30Z, the launch), the 80-byte message
  `"Lataris genesis 2026-12-14: Bitcoin block 980153 100d9058aeed6072aea824c0514ba8d"`; hash
  `75f5b57a0d93c2923dcaae0871db05f7d66de283978a38fb13a77ddd51df3278`. Block 1 must be later than genesis
  ([BLK-7]) and at most 7,200 s ahead of a node's clock ([BLK-8]), so no node accepts a main block while its
  clock is more than 7,199 s before the genesis time.
- **The test networks (devnet and regtest):** `time = 1796428800` (2026-12-05T00:00:00Z), the 73-byte message
  `"Lataris genesis 2026-12-06: post-quantum sound money, ML-DSA-65 + SHA-256"`;
  hashes devnet `dbcd246cb4b8a7b5b1858684ec328938f49e3db4377e05397bdfd246aaeb9f66`,
  regtest `24107f65bbeb4b48ff63e2fa9de66a4d393722b70468d82b9b02244611bc332e`.

The genesis block is valid by definition and is not checked against [POW-1]–[POW-3] or [BLK-2]–[BLK-13]; its
output adds nothing to the UTXO set.

## §7 Peer-to-peer protocol

Nodes speak over TCP. Nothing here is consensus: nodes that differ only in §7 behaviour still agree on the
chain. Integers are little-endian ([CONV-1]); `Vec`, `Bytes` and `CompactSize` are as in §2, with the caps below
checked before allocation ([SER-4]).

- **[P2P-1]** Framing (v1). On a v1 connection every message is `magic(4) ‖ command(12) ‖ length: u32 ‖ checksum(4) ‖ payload`.
  On a v2 connection ([P2P-12]–[P2P-14]) messages travel in encrypted packets instead; the command rules,
  the caps and the payload encodings below apply to them unchanged.
  `magic` is the network's (§6.1). `command` is 1–12 lowercase ASCII letters, NUL-padded, with nothing but NULs
  after the first NUL. `checksum` is the first 4 bytes of `SHA256d(payload)`. `length` must not exceed the
  command's cap (table), checked before the payload is read. *B* in the table is the network's maximum block
  weight plus 4 KiB (804,096 bytes on main and devnet, 16,004,096 on regtest): a block's serialized size never
  exceeds its weight. A wrong magic, a bad command, an oversized length or a checksum mismatch closes the
  connection. A well-framed message with an unknown command (at most **4 KiB**) is read, checked and ignored. A
  payload must decode exactly ([SER-5]), except that bytes after `relay` in `version` are ignored (a later
  protocol version may append fields); one that does not decode is malformed ([P2P-10]).

  | Command | Payload | Cap |
  |---|---|---|
  | `version` | `protocol: u32 ‖ services: u64 ‖ time: u64 ‖ receiver: NetAddr ‖ listen_port: u16 ‖ nonce: u64 ‖ user_agent: UTF-8 Bytes (≤ 256) ‖ start_height: u32 ‖ relay: u8 (0 or 1)` | 1 KiB |
  | `verack`, `getaddr` | empty | 0 |
  | `ping`, `pong` | `nonce: u64` | 8 |
  | `addr` | `Vec<TimedAddr>` (≤ 1,000) | 64 KiB |
  | `sendaddrnet` | empty ([P2P-22]) | 0 |
  | `addrnet` | `Vec<time: u64 ‖ services: u64 ‖ NetAddr2>` (≤ 1,000) ([P2P-22]) | 64 KiB |
  | `inv`, `getdata`, `notfound` | `Vec<Inv>` (≤ 1,000) | 64 KiB |
  | `getheaders` | `locator: Vec<Hash256>` (≤ 101) ‖ `stop: Hash256` | 4 KiB |
  | `headers` | `Vec<BlockHeader>` (≤ 2,000) | 256 KiB |
  | `block` | `Block` | *B* |
  | `tx` | `Transaction` | the smaller of *B* and 4 MiB |
  | `authreq` | `Hash256` ([P2P-16]) | 32 |
  | `auth` | empty, or `pk (1,952) ‖ signature (3,309)` ([P2P-16]) | 5,261 |
  | `sendcmpct` | `high_bandwidth: u8 (0 or 1) ‖ version: u64` ([P2P-17]) | 9 |
  | `cmpctblock` | `CompactBlock` ([P2P-17]) | 1.25 × *B* |
  | `getblocktxn` | `block: Hash256 ‖ indexes` ([P2P-17]) | 1 MiB |
  | `blocktxn` | `block: Hash256 ‖ Vec<Transaction>` (≤ 100,000) ([P2P-17]) | *B* |
  | `getcfilters`, `getcfheaders` | `type: u8 ‖ start: u32 ‖ stop: Hash256` ([P2P-20]) | 37 |
  | `getcfcheckpt` | `type: u8 ‖ stop: Hash256` ([P2P-20]) | 33 |
  | `cfilter` | `type: u8 ‖ block: Hash256 ‖ filter: Bytes` ([P2P-20]) | 4 MiB |
  | `cfheaders` | `type: u8 ‖ stop: Hash256 ‖ previous: Hash256 ‖ Vec<Hash256>` (≤ 2,000) ([P2P-20]) | 64 KiB |
  | `cfcheckpt` | `type: u8 ‖ stop: Hash256 ‖ Vec<Hash256>` ([P2P-20]) | 4 MiB |

  `NetAddr = ip: 16 bytes (IPv4 as ::ffff:a.b.c.d) ‖ port: u16`; `TimedAddr = time: u64 ‖ services: u64 ‖ NetAddr`;
  `Inv = kind: u8 ‖ hash: Hash256` with kind 1 = transaction by wtxid, 2 = block, 3 = transaction by txid
  (only for fetching the missing parents of an orphan, [P2P-7]), 4 = block in compact form (only in
  `getdata`, [P2P-17]); other kinds are malformed. Service bit 0 (`NETWORK`) means the node serves full
  blocks; bit 6 (`FILTERS`) that it serves compact block filters ([P2P-20]); bit 10 (`NETWORK_LIMITED`) that
  it serves recent blocks only ([P2P-25]). Protocol version: **2** (2 adds [P2P-17]; peers speaking 1 are still accepted).
- **[P2P-2]** Handshake. The connecting side sends `version`; the accepting side answers with its own `version`.
  Each side sends `verack` after receiving the other's `version`. Before a side has received `version` and
  `verack`, any other message is a protocol violation (except `authreq` and `auth`, [P2P-16], `sendaddrnet`,
  [P2P-22], and unknown commands, which are ignored so that a later version can negotiate with them), and so is
  a second `version`. Until the peer's `verack` (after its `version`) a node decodes nothing else: another known
  command is read only up to 4 KiB, not decoded, and scored; no frame larger than 5,261 bytes is read (on v2,
  checked from the length before the packet body is read). A `version` with protocol
  below 1 closes the connection. A `version` whose nonce equals the nonce of one of the node's own outgoing
  `version`s is a connection to itself and is closed. The handshake must finish within **30 s**.
  *Simultaneous dials.* Two nodes may dial each other at the same moment. When an inbound `version` arrives
  whose sender's address (the connection's IP and the `version`'s non-zero listening port) is the address of one of
  the node's outbound connections opened less than 30 s ago, the node keeps the connection whose dialer sent the
  larger `version` nonce and closes the other. Both ends know both nonces and so close the same connection.
  Equal nonces close both. An older outbound connection is never closed this way. In that case the inbound one is
  closed, so another connection from the same IP cannot push out an established peer. A pinned dial ([P2P-16])
  is never closed this way either, whatever the nonces: a node whose outbound connection is its own pinned dial
  closes the inbound one, which proved nothing; a node whose inbound peer asked it for its proof (dialled it as
  a pinned peer) closes neither, and that peer closes the other connection by the same rule. When both are
  pinned dials (each node pinned the other), both stay.
- **[P2P-3]** Liveness. After the handshake each side sends `ping` every **60 s** and answers every `ping` with a
  `pong` carrying the same nonce. A peer that has not answered a `ping` within **120 s**, or sent nothing for
  **20 min**, is disconnected.
- **[P2P-4]** Headers first. After the handshake each side sends `getheaders` with a locator for the parent of its
  best header (genesis itself at height 0), so that a peer on the same best header still answers with it and the
  node learns which chain the peer has ([P2P-5]). The locator is the hashes of that header's chain at heights
  `h, h−1, …, h−9`, then with the step doubling each time, and
  always ending with genesis. The answer is a `headers` message with the active-chain headers after the first
  locator hash found in the active chain (after genesis if none is), up to and including `stop` (zero: no stop),
  at most 2,000. A full answer (2,000) is followed by another `getheaders` from its last header. Each header in a
  `headers` message must be the parent of the next. Headers are validated ([POW-1]–[POW-3], [BLK-6], [BLK-7],
  [BLK-8]; the cheap checks before RandomX) and stored before their blocks, unless they form a low-work chain ([P2P-19]). The node's best header is the
  valid header with the most work ([CHAIN-1]). If
  the first header's parent is unknown, the receiver answers with `getheaders` as above.
- **[P2P-5]** Block download. A node fetches, in height order, the blocks it lacks on the header chains its peers
  have announced, with `getdata`, from a peer that announced the chain, at most **16** blocks in flight per peer.
  A requested block not delivered within **120 s** disconnects the peer, and the block is requested elsewhere.
  A block the peer answers with `notfound` is requested elsewhere too, but the peer stays connected. The block
  that extends the tip, in flight from one peer (in full or as a compact block waiting for `blocktxn`,
  [P2P-17]) for more than **10 s** while another peer has announced it, is requested from that other peer; the
  first stays connected but is not asked for it again until the tip moves.
  Blocks are connected when all ancestors are present ([CHAIN-1]). A block that was not requested from the peer
  sending it is stored only if the chain it ends has more work than the active tip and at least the network's
  `minimum_chain_work` ([P2P-19]), counting the work its header claims (checked when the block is validated).
  Otherwise it is dropped: one whose parent is unknown is answered as in [P2P-4], one whose chain has exactly
  the active tip's work is dropped without a score (an honest miner that found a block at the tip's height a
  moment after another sends just that), any other scores 10 ([P2P-10]), and one already stored is ignored.
- **[P2P-6]** Block announcement. When the active tip changes, a node sends every peer a `headers` message with
  the newly active headers the peer is not known to have, at most 8 (ending at the tip). A peer that misses more
  catches up through [P2P-4].
- **[P2P-7]** Transaction relay, by wtxid. A transaction accepted to the mempool is announced with
  `inv(kind 1, wtxid)` to every peer not known to have it and that asked for relay (`version.relay = 1`), in
  batches at most every 250 ms. A node requests an announced transaction with `getdata` unless it is in its
  mempool, already requested, or was rejected since the tip last changed; it is answered with `tx` or
  `notfound`. At most **5,000** requested transactions are outstanding per peer; what a peer announces beyond
  that is not requested from it. A rejected transaction is remembered by wtxid, and also by txid unless its witness failed (another
  witness could make the same txid valid); an orphan whose parent is remembered by txid is dropped. A transaction whose inputs are missing is held as an orphan (at most **100**, each at most
  400,000 WU, for at most **20 min**) and its missing parents are requested with `inv` kind 3. Orphans are held
  by wtxid: up to **4** with the same txid and different witnesses, at most one of them from each peer, and each
  is tried when a parent arrives. When 100 are held, a new one takes the place of the oldest from the peer that
  holds the most. When a
  transaction is accepted, orphans that spend it are tried again. Transactions that return to the mempool after
  a reorganisation ([POL-9]) are announced again.
- **[P2P-8]** Address gossip. After the handshake, a peer with `listen_port ≠ 0` is recorded as reachable at
  its connection's IP and that port; if that address was new, it is forwarded as below. The connecting side
  sends `getaddr`. `getaddr` is answered once per connection with up to 1,000 random known
  addresses; a second `getaddr` is ignored before the table is looked at. Received addresses are accepted at
  most at **0.1 per second** per peer (burst 1,000); excess ones are ignored. Unspecified and multicast IPs and
  port 0 are dropped. Loopback addresses are accepted only from loopback peers. Private and reserved addresses
  (IPv4 10/8, 172.16/12, 192.168/16, 100.64/10, 169.254/16, 0/8, 192.0.0/24, the documentation ranges,
  198.18/15 and 240/4; IPv6 fc00::/7, fe80::/10, fec0::/10, 2001:db8::/32, 100::/64 and ::/16 other than ::1)
  are accepted only when they are the sending peer's own IP or an address the operator named (`--addnode`,
  `--connect`); networks run on one machine use loopback addresses, which the rule above covers. From an `addr` message of at most 10 addresses, each address that was new to the address
  manager and whose time is within 10 minutes of now (either way) is forwarded to up to 2 other random peers.
  Addresses are forwarded only to peers that have sent `getaddr` or `addr` on that connection, so a peer that
  never asks (a block-relay-only connection, [P2P-18]) is sent none.
- **[P2P-9]** Address manager. Known addresses are kept in a **new** table (256 buckets × 64 slots) and a **tried**
  table (64 × 64, for addresses the node has completed a handshake with). An address's group is its /16 for IPv4,
  its /32 for IPv6; each loopback address is a group of its own (loopback addresses come only from loopback
  peers, [P2P-8], so this matters only for networks run on one machine). Bucket and slot come from a keyed hash
  (`TaggedHash("LTR/addrman", key ‖ …)`, the key random per node) of the address's group and the group of the
  peer that sent it. So addresses from one group can fill only a few buckets, and an attacker cannot predict
  where an address lands. Outbound connections pick tried or new with equal chance, then a random occupied slot.
  A node makes **at most one automatic outbound connection per group** (connections being dialled count), so one
  network range cannot hold several of its outbound slots. Connections the operator asks for (`addnode`,
  `--connect`) are neither counted nor limited. An address the node never connected to is given up after **3**
  failures, one it last connected to more than 7 days ago after **10**: neither dialled nor told to peers, and its
  slot is free for another. A failure (no connection, or one that ends before the handshake) counts only when it says
  something about the address: while another peer reached the same way (directly, or through the same proxy) was
  heard from within the last two ping intervals, and since the last failure counted for this address. It never counts
  when the proxy itself did not answer. So a start without a network, a proxy that is off or a long outage uses up no
  address. After any failure the address also waits before the node dials it by itself again: half a second, then twice
  as long after each failure in a row, at most **60 s**; other addresses are dialled meanwhile. The wait ends with a
  connection to it, when a seed list names it again ([P2P-23]), and for every address when the node completes a
  handshake after it had no outbound peer. There is none when the proxy did not answer or this computer has no way to
  the address's network. The tables are saved to `peers.dat` with these counts, without the waits; a file from before
  this rule is read with the counts at zero. The name of an onion or I2P address ([P2P-22]) is kept as long as an entry with its IP, on any port, is in either table: also when an
  entry moves from one table to the other, and across a save and a load.
- **[P2P-10]** Misbehaviour. Each peer has a score; reaching **100** disconnects it and **discourages** its IP for
  24 hours (inbound connections from it are refused, none are made to it). An IPv6 address is discouraged or
  banned with its whole /64, which one host usually holds. At most **10,000** discouragements are kept (past
  that, the one ending soonest is dropped) and at most **100,000** bans and discouragements in all, the most
  `banlist.dat` holds; a longer or damaged file loads the entries before the excess or the damage.
  A peer whose IP address the node dialled through a proxy ([P2P-21]) and that proved no pinned identity
  ([P2P-16]) is only disconnected, and its address dialled again after 60 s at the earliest: the proxy's exit may
  have answered in its place, and could otherwise have any address refused for a day. An onion or I2P address is
  its peer's own key, so it is discouraged as any other. When a node without an outbound peer tries its fixed seeds
  ([P2P-23]), a discouragement of a seed's address ends, not a ban the operator set.

  | Offence | Score |
  |---|---|
  | invalid block or header (permanent consensus failure, a known-invalid block, an invalid ancestor) | 100 |
  | malformed message after the handshake; a `headers` message that is not a chain; more entries than a cap | 100 |
  | a `blocktxn` the node did not ask the peer for ([P2P-17]) | 20 |
  | a send queue past its limit although the peer's messages wait for it to drain ([P2P-11]) | 20 |
  | a transaction that fails a consensus rule at any tip (not one that is only early: non-final, sequence-locked, or spending an immature coinbase, which an honest peer ahead of us relays) | 10 |
  | a message before the handshake completes, or a second `version` | 10 |
  | a block not requested from the peer, with less work than the tip ([P2P-5]; exactly the tip's work: dropped, no score) | 10 |
  | every 10th `headers` message in a row that does not connect | 20 |

  A message that does not decode during the handshake disconnects the peer without a score: the peer is
  incompatible, and discouraging its IP for a day would gain nothing. So does staying at its receive limit
  for 60 s with nothing processed, or accepting nothing for 60 s ([P2P-11]): a slow peer is not necessarily a
  hostile one.

  A block or header that is invalid only because the node's operator invalidated it or one of its ancestors
  (RPC `invalidateblock`) is ignored without a score: the peer broke no rule, and banning it would split the
  network over a local decision. A header that breaks a rule itself is an offence on such a chain as well, and
  stays invalid when the operator reconsiders the chain (RPC `reconsiderblock`).
  A block whose merkle commitments do not match its transactions (mutated in transit, [BLK-3]) disconnects the
  peer without a score and does not mark the block invalid; a request for that block from another peer stands,
  so the real block still comes from it. A block too far in the future ([BLK-8]) scores nothing.
- **[P2P-11]** Limits. At most **125** automatic connections, of which up to **8** are full-relay outbound and **2**
  block-relay-only outbound by default ([P2P-18]); feelers and connections the operator asks for (`addnode`,
  `--connect`) come on top. An inbound connection
  beyond the limit (the total less both kinds of outbound slot) takes the place of an inbound peer evicted for it
  ([P2P-29]), or is refused when none can be; all connections are refused while networking is
  switched off. Inbound sockets are counted from the moment they are accepted until they are closed, a departed
  peer's included; one arriving while the limit plus **16** are open is closed at once.
  Closing a connection stops reading and writing together and drops what was queued for it.
  A node processes a peer's messages, in order, only while the peer has no `getdata` items or filters
  ([P2P-20]) waiting to be sent, its queue of unsent data is below **8 MiB**, and it is within **1,000
  messages per second** (burst 5,000); the rest wait, so no reply is queued while the queue is full. A message
  waiting is kept as it came and decoded only when processed, so it holds no more memory than its size on the
  wire. Those waiting count as unprocessed, each message counting at least **1 KiB**. The node stops reading
  from an outbound or manual peer while its unprocessed messages exceed **8 MiB**. Inbound peers share a budget
  of **64 MiB**: each inbound socket the node may keep open (the inbound limit plus 16) is guaranteed an equal
  *floor* of it (about 500 KiB by default), which it may always fill whatever the others hold, and may hold up
  to its *share*, an eighth of the budget or **4 MiB**, whichever is lower, while the budget lasts. Each counts
  at the larger of what it holds and its floor, so together they never hold more than the budget (and the
  message each read last). The node stops reading from an inbound peer at its share, or past its floor while
  the budget is spent: only the peers holding the most pause, never one holding less than its floor, and a
  block (one message) is always read whole. A peer paused at its limit for **60 s** with none of its
  messages processed is disconnected (no score). `getdata` items and filters are sent one by one while the
  send queue is below 8 MiB. A peer whose send queue
  exceeds 8 MiB plus twice *B* ([P2P-1]; about 9.6 MiB on main and devnet) is disconnected and scored, and one
  that accepts none of what is sent to it for **60 s** is disconnected. Transaction announcements are accepted
  at most at **100 per second** per peer (burst 5,000); excess ones are ignored.
- **[P2P-12]** Encrypted transport (v2): handshake (ADR 0009). The connecting side is the initiator *I*, the
  other the responder *R*. Every secret below is fresh per connection, drawn from the operating system, and
  erased once used.
  1. *I* sends `hello = magic(4) ‖ "v2transport" 0x00 ‖ X_I (32) ‖ ek (1,184)` (1,232 bytes): `X_I` is an
     X25519 public key (RFC 7748) and `ek` an ML-KEM-768 encapsulation key (FIPS 203) from a 64-byte seed.
  2. *R* closes the connection if `magic` is not its network's or `ek` fails the FIPS 203 §7.2 input check.
     Otherwise it computes `(ct, ss_K) = ML-KEM.Encaps(ek)` and `ss_X = X25519(x_R, X_I)`, closes if `ss_X` is
     all zeros, and sends `reply = X_R (32) ‖ ct (1,088)` (1,120 bytes).
  3. *I* computes `ss_X = X25519(x_I, X_R)` (closing if it is all zeros) and `ss_K = ML-KEM.Decaps(dk, ct)`.
  4. Both derive, with HKDF-SHA256 (RFC 5869):
     `th = SHA256(hello ‖ reply)`; `PRK = HKDF-Extract(salt = "LATARIS/p2p/v2", IKM = ss_K ‖ ss_X ‖ th)`;
     `k_I = HKDF-Expand(PRK, "initiator", 32)` (keys *I*→*R*), `k_R = HKDF-Expand(PRK, "responder", 32)`
     (keys *R*→*I*), `session_id = HKDF-Expand(PRK, "session id", 32)`.

  The keys are secret while **either** X25519 or ML-KEM-768 holds, so a quantum computer that breaks X25519
  learns nothing. The handshake is not authenticated: an attacker in the middle can run one handshake with
  each side. Each side shows `session_id` for every peer (RPC `getpeerinfo`); two operators who compare it
  out of band detect such an attacker. Both handshake messages must arrive within the 30 s of [P2P-2]; the
  `version`/`verack` exchange then runs inside the encrypted channel.
- **[P2P-13]** Encrypted transport (v2): packets. After the handshake each direction carries only packets,
  under its own key `k` (`k_I` from *I*, `k_R` from *R*). Packet `i` of the current epoch is
  ```
  len_block = AEAD(k, nonce(0, i), aad = empty,     u32 len(contents))      20 bytes
  body      = AEAD(k, nonce(1, i), aad = len_block, contents)               len(contents) + 16 bytes
  contents  = command (12 bytes, as in [P2P-1]) ‖ payload
  nonce(t, i) = u32 t ‖ u64 i        AEAD = ChaCha20-Poly1305 (RFC 8439)
  ```
  The receiver decrypts `len_block` first and closes the connection if it fails to authenticate or if
  `len(contents)` is below 12 or above 12 + 32 MiB, all before reading the body. A body that fails to
  authenticate, a bad command or a payload over the command's cap ([P2P-1]) also closes it. There is no
  checksum: the AEAD tag authenticates. **Rekeying:** after 224 packets in an epoch (`i` = 0…223), each
  direction replaces its key by `HKDF-Expand(PRK = k, "rekey", 32)`, erases the old one and restarts `i` at 0,
  so a key taken from memory does not decrypt the packets sent before it.
- **[P2P-14]** Encrypted transport (v2): negotiation. A node with v2 enabled (the default) sends `hello` on
  every outbound connection. If the connection closes before any byte of `reply` arrives (a v1-only node
  closes at the unknown command, [P2P-1]), it connects once more and speaks v1, except to a pinned peer
  ([P2P-16]), which gets no fallback. On an inbound connection it
  reads the first 16 bytes: `magic ‖ "v2transport" 0x00` starts a v2 handshake; the network's `magic`
  followed by anything else is v1, and those bytes begin the first v1 message; any other bytes close the
  connection. A node with v2 disabled speaks only v1. An active attacker can force v1 by cutting the first
  connection; `getpeerinfo` shows each connection's transport. Pinning a peer ([P2P-16]) closes
  this gap for that peer.
- **[P2P-15]** Anchors. On a clean shutdown a node writes to `anchors.dat` the addresses of up to **2** of its
  block-relay-only peers ([P2P-18]) that finished the handshake, oldest connection first: magic `LTRANCH1`, then a
  `Vec<TimedAddr>` of at most 2 ([P2P-1] encodings; time and services zero). On start it
  reads the file, deletes it, and dials those addresses as block-relay-only connections before choosing any from
  the address manager (still one per group, never a banned address). Anchors are block-relay-only because those
  links are the hardest for an attacker to learn. An attacker who floods the address manager while the node is down
  therefore does not pick all of its first connections. The file is deleted before use, so after a crash the node
  never trusts anchors from an older run. With `--connect` no anchors are written or used.
- **[P2P-16]** Peer authentication (optional, v2 only). Every node has a long-term identity: an ML-DSA-65 key
  pair from a 32-byte seed kept in `<datadir>/<network>/p2pidentity.key` (created at first start, mode 0600).
  Its **fingerprint** is `TaggedHash("LTR/p2pid", pk)` (32 bytes, shown by `getnetworkinfo`). An operator may pin
  a peer: `--addnode <addr>#<fingerprint>` (or `--connect`). Unpinned connections never use this rule.
  1. Dialling a pinned peer, a node uses v2 only (no v1 fallback, [P2P-14]). Once the transport is up, its first
     message is `authreq` (payload: `TaggedHash("LTR/p2pauth", session_id ‖ fingerprint)`, 32 bytes), then
     `version`.
  2. A node receiving `authreq` as the first message of an inbound v2 connection computes the same hash with its
     own fingerprint. If they match it answers `auth` = `pk (1,952) ‖ ML-DSA-65 signature (3,309)` over
     `session_id`, with context string `"LATARIS/p2p/auth/v1"`; otherwise it answers an empty `auth`. Either
     way it then continues the handshake ([P2P-2]). Whoever does not already know the fingerprint learns nothing
     from the answer: the request hides it, and a mismatch reveals only that it was wrong. Signing costs the
     answering node about 1.3 ms for anyone who knows its fingerprint, so a node may limit how often it answers
     (node policy, not a protocol rule; this node's limits are in `crates/ltr-p2p/src/authbudget.rs`). A request
     over the limit gets no answer and the connection is closed, which the dialler treats as a failed dial;
     it is never answered with an empty `auth`, which would say that this is not the pinned node.
  3. The dialler requires `auth` before the peer's `version`: an empty `auth`, a public key whose fingerprint is
     not the pinned one, or a signature that fails closes the connection, and so does a `version` first.
  4. `authreq` anywhere else (on v1, not first, or twice) and `auth` unrequested are protocol violations.
  5. A pinned address counts as connected, for redialling it and for `getaddednodeinfo`, only through the
     node's own connection to it once that connection has proved the identity. An inbound connection from the
     pinned peer's IP that claims its listening port proves nothing and never stands in for it.
  An attacker in the middle runs a separate key exchange with each side, so the two session ids differ: the
  pinned node signs its own session id, which does not verify against the dialler's.
- **[P2P-17]** Compact block relay (protocol version 2, ADR 0012). A one-minute block is up to
  about 1.5 MB, almost all ML-DSA witnesses, and a peer has usually seen nearly every one of its transactions
  already. A compact block names them by 6-byte short ids instead.

  `CompactBlock = header (120) ‖ nonce: u64 ‖ short_ids: CompactSize count ‖ count × 6 bytes ‖ prefilled:
  Vec<PrefilledTx>`, with `PrefilledTx = index ‖ Transaction`. The two counts together are the block's
  transaction count, at most 100,000. `indexes` in `getblocktxn` are a `CompactSize` count (1 to 100,000)
  followed by that many indexes.

  1. **Short ids.** A transaction's short id is the first 6 bytes of
     `TaggedHash("LTR/cmpct", header ‖ nonce ‖ wtxid)`.
     - The sender picks `nonce` at random for each block it sends. An attacker therefore cannot make two of
       its transactions collide for every peer.
     - `header ‖ nonce` is 128 bytes, so each short id costs one SHA-256 compression after a shared state.
  2. **Indexes.** Indexes in `prefilled` and in `getblocktxn` are differentially encoded as `CompactSize`.
     - The first is absolute. Each next one is its distance from the previous one, minus one, so the decoded
       indexes are strictly increasing.
     - Every index must be below the block's transaction count (for `getblocktxn`, below 100,000).
     - The coinbase is always prefilled, at index 0. Positions not prefilled take the short ids in order.

     A message breaking any of this is malformed ([P2P-10]), and so is an empty `getblocktxn`.
  3. **Negotiation.**
     - After the handshake, a node whose peer's protocol is at least 2 sends `sendcmpct(high_bandwidth,
       1)`. It sets `high_bandwidth = 1` for up to **3** of its outbound and manual connections, and 0 for
       the others.
     - A `sendcmpct` with another version is ignored, and that peer gets headers and full blocks.
     - When the node's tip moves by exactly one block that a peer is not known to have, and that peer sent
       `sendcmpct(1, 1)`, the node sends it `cmpctblock` instead of the [P2P-6] `headers` announcement. It
       does so after the block has fully connected.
     - The node fetches the block that extends its tip with `getdata(kind 4)` from a peer that sent
       `sendcmpct`, when that block is the newest the peer has announced. While catching up on more blocks
       it fetches them in full ([P2P-5]), since its mempool cannot have their transactions. It is answered with `cmpctblock`, or with `block` if the asker never sent `sendcmpct`.
  4. **Reconstruction.** On `cmpctblock` the receiver first handles the header as in [P2P-4], pre-sync
     included ([P2P-19]): the header of a low-work chain is not stored, and the block is not rebuilt.
     - It rebuilds only a block that extends its tip; any other block it downloads in full ([P2P-5]).
     - It fills each position from the prefilled list or by matching short ids against its mempool and its
       orphans. Two candidates with the same short id, or two positions with the same short id, leave those
       positions empty.
     - If any position is empty, it sends `getblocktxn` with the empty positions, and the block counts as
       in flight from that peer ([P2P-5]).
     - The sender answers with `blocktxn` holding exactly those transactions in order. If the block is not on
       its active chain within **10** blocks of its tip, it answers with the whole block (`block`) instead,
       and `notfound(kind 2)` only if it does not have the block.
     - A `blocktxn` with the wrong count is misbehaviour (100). A `blocktxn` the node did not ask that peer for
       scores 20 ([P2P-10]); a late answer to a request it gave up on is ignored.
     - A rebuilt block whose merkle or witness root does not match its header was hit by a short-id collision,
       not by a fault of the sender. The receiver fetches it in full with `getdata(kind 2)`.
     - A `getblocktxn` index past the end of the block is misbehaviour (100).
  5. **Limits.** A node keeps at most **3** compact blocks waiting for `blocktxn`. A further one, or one already
     being fetched from another peer, is downloaded in full instead. A compact block from another peer for a
     block already waiting for `blocktxn` completes it if it needs no `getblocktxn`; a block waiting longer than
     **10 s** is requested from another peer that has it ([P2P-5]).
- **[P2P-18]** Connection kinds. Besides its full-relay outbound connections ([P2P-11]), a node makes two other kinds
  of automatic outbound connection. With `--connect` it makes neither.
  1. **Block-relay-only (2 by default).** Chosen from the address manager like full-relay ones, after them,
     and sharing their one-per-group rule ([P2P-9]); anchors ([P2P-15]) are dialled as this kind. The node sends
     `version.relay = 0`, never sends `getaddr`, `addr`, `tx` or a transaction `inv` on the connection, and
     ignores `addr` and `getaddr` received on it. The far end therefore sends it no addresses ([P2P-8]) and
     announces it no transactions ([P2P-7]). Blocks, headers and compact blocks ([P2P-17]) flow as on any
     connection. An observer of transaction and address traffic cannot see these links, and an attacker who
     controls a node's view of transactions or addresses does not learn them.
  2. **No transactions where none were asked for.** A peer that sends `tx` or a transaction `inv` on a connection
     where the node sent `version.relay = 0` is disconnected, without a score.
  3. **Feelers.** When every full-relay outbound slot is filled, the node dials one address from the address
     manager's *new* table at random intervals averaging **120 s** (exponentially distributed), one at a time and
     on the same one-per-group rule. Its `version.relay` is 0. Once the handshake completes it marks the address
     good (it moves to *tried*, [P2P-9]) and disconnects, having sent nothing else. Feelers count against no
     limit. They keep the *tried* table full of addresses known to work, which an attacker who floods the *new*
     table does not displace.
  4. **Stale tip.** If the tip has not changed for **30 × the target spacing** (30 min on main) and no block is in
     flight ([P2P-5]), the node allows one more full-relay outbound connection than its limit. Once the tip
     changes and it has more full-relay outbound peers than the limit, it disconnects the one that least
     recently delivered a block that became its tip (one that never did goes first; among equals, the
     newest connection).
- **[P2P-19]** Header pre-sync (anti-DoS). ASERT lets a forger space timestamps widely, which
  lowers the difficulty, so a long header chain forking far below the tip can be cheap to make. Storing every
  such header would let anyone fill a node's memory and disk. A header chain is therefore stored only once it is
  shown to carry enough work.
  1. **Threshold.** Each network has its own `minimum_chain_work` (§6.1 parameters, not consensus). It was 0 on
     every network at launch, a new chain having no work to require; a release raises a network's value to
     the work of a recent block once its chain has some (main: the work of block 2,500). Then
     `threshold = max(minimum_chain_work, work of the tip − 6 × work of the tip's block)`.
  2. **Pre-sync.** When a `headers` message (or a compact block's header, [P2P-17]) connects to a stored header
     (the *fork point*; headers already stored are skipped) and the chain it forms has less work than
     `threshold`, the node checks every header as [P2P-4] does but stores none, with one difference: RandomX
     ([POW-3]) is computed for a sample, the headers whose id gives 0 in the low 5 bits of
     `TaggedHash("LTR/presync", salt ‖ id ‖ 0x01)` (one in 32, which a peer cannot predict), and for the last
     header of each message; every other check ([POW-1], the expected `bits`, the time rules) covers every
     header. The work is counted only for headers that passed those checks, so a forged chain is caught at its
     first sampled header or at the end of its first message; a header that fails them is treated as in
     [P2P-10] and nothing of the message is stored. A chain that reaches `threshold` within the message it
     arrives in is handed to [P2P-4], which checks every header's proof of work before storing it, once the
     headers after the one that reaches `threshold` have passed every check but RandomX too; one of those that is
     only too far ahead in time ([BLK-8]) is left out with the headers after it. Whether the peer has more to
     send is told by the length of its message as it came (2,000 headers), headers already stored included. The keys of
     [POW-2] come from the chain being checked: the node keeps the ids at the two latest multiples of `E` it has
     passed, so a chain crossing an epoch boundary after the fork point is checked under its own keys.
     For that peer it keeps only the last header, the work so far, the last 11 times, the ids at the two latest
     multiples of `E` passed (the keys of [POW-2]), and a **commitment**
     bit for every header whose height is `offset` modulo **600**. The bit is the low bit of
     `TaggedHash("LTR/presync", salt ‖ header hash)`, where `salt` (32 bytes) and `offset` (below 600) are
     random per node. It asks the peer for more with a locator that starts at the last header checked. A peer
     whose pre-sync passes `6 × (now + 7,200 − median time past of the fork point)` headers, the most the time rules
     ([BLK-7], [BLK-8]) allow, is disconnected (no score).
  3. **Redownload.** Once the work reaches `threshold`, the node asks the same peer again from the fork point
     and checks every header once more, its RandomX proof of work included, and every committed bit against the
     one it kept. Headers are held
     until the redownloaded chain reaches `threshold`; then they and every later one are stored as in
     [P2P-4]. At most **14,400** headers are held (24 commitments); past that, the oldest are stored. A
     header that differs from its commitment, or a chain that stops short of `threshold`, means the peer
     served a different chain: a mismatch disconnects it with a score of 100. A redownload that stops short
     ends the pre-sync with nothing stored and no score, as does a pre-sync that stops short of `threshold`.
  4. An invalid header in either phase is treated as in [P2P-10]. A peer in pre-sync costs only the state
     above, dropped when it disconnects or the pre-sync ends; `headers` from it that do not continue the
     pre-sync are ignored meanwhile. Only one pre-sync runs per peer, and each runs independently.
- **[P2P-20]** Compact block filters. A light client asks for a small filter per block
  and downloads only the blocks whose filter matches its own locks, without telling anyone which locks those
  are. A node serves filters when started with `--blockfilterindex`, and then sets service bit **`1 << 6`**
  (`FILTERS`) in its `version`.
  1. **Contents.** The basic filter (type 0) of block *B* holds the `lock` encodings (§3 `OutputLock`:
     `version ‖ program` as `Bytes`) of every output of *B*'s transactions except data carriers (version 0x00),
     and of every output spent by *B*'s non-coinbase inputs; each distinct encoding once.
  2. **Encoding: a Golomb-coded set.** With `N` the number of elements, `M = 784,931` and `F = N × M`: the key `k`
     is the first 16 bytes of *B*'s hash, and each element `e` maps to `(SipHash-2-4(k, e) × F) >> 64` (a
     64 × 64 → 128-bit product). The values are sorted, each replaced by its difference from the one before (the
     first from 0), and each difference `d` is written with Golomb-Rice parameter **`P = 19`**: `d >> 19` one
     bits, a zero bit, then the low 19 bits of `d`, most significant first. Bits fill bytes from the most
     significant bit, and the last byte is padded with zeros. The filter is `CompactSize N ‖ those bytes`; an
     empty set is the single byte `0x00`. A false match happens about once in `M` lookups per element.
  3. **Headers.** `filter_hash = TaggedHash("LTR/cfilter", filter)` and
     `filter_header(B) = TaggedHash("LTR/cfheader", filter_hash(B) ‖ filter_header(parent of B))`, with 32 zero
     bytes as the parent's header for genesis. A client that has the filter headers from several peers learns
     whether they agree on every filter without downloading the filters.
  4. **Messages** (the type is always 0; `stop` is a block hash; heights are `u32`):
     - `getcfilters(type, start, stop)` → one `cfilter(type, block, filter)` for each block of the active chain
       from height `start` to `stop`, in height order; at most **1,000**. They are sent as the peer's send queue
       allows ([P2P-11]), and its later messages wait for them, so a client may send several requests at once.
     - `getcfheaders(type, start, stop)` → one `cfheaders(type, stop, previous, filter_hashes)`, where `previous`
       is the filter header at height `start − 1` (zero for `start` 0) and `filter_hashes` covers `start` to
       `stop`; at most **2,000**.
     - `getcfcheckpt(type, stop)` → one `cfcheckpt(type, stop, headers)`: the filter headers at heights 1,000,
       2,000, … up to `stop`.

     A request to a node that does not serve filters, with another type, with `start` above `stop`'s height,
     or spanning more than the limit, disconnects the peer (no score). A request whose `stop` is unknown, off
     the active chain, or not yet indexed is ignored.

     Each peer may have **50,000** blocks of the filter index read for its `getcfheaders` and `getcfcheckpt`
     requests at once and **5,000** per second after: a `getcfheaders` counts every block of its range, a
     `getcfcheckpt` every checkpoint. A request is always answered; past the rate, the peer's next messages wait
     (no score), so a light client that syncs from genesis gets the filter headers of 50,000 blocks at once and
     5,000 a second after. All peers together may have **200,000** read at once and **20,000** per second after.
     Past that, a request waits until what was read is paid for, **10 seconds** at most, and is then answered; the later
     messages of its peer wait with it. That holds for the first request of a new connection too, and no more than 10
     seconds are ever owed. A peer that asks for no filter headers is not held up.
  5. The index follows the active chain on its own, as the transaction index does, continues after a restart,
     and keeps the filters of blocks that left the active chain (a filter depends only on its block). RPC
     `getblockfilter <blockhash>` returns a block's filter and header.
- **[P2P-21]** Proxies (for Tor and I2P). With `--proxy <ip:port>` every outbound connection, automatic or added,
  is made through that SOCKS5 proxy (RFC 1928), never directly. Each connection authenticates with a fresh random
  username and password (RFC 1929, 32 hex characters each), so Tor's default stream isolation puts every peer on
  its own circuit. A proxy that refuses or fails leaves the connection unmade, exactly as a failed direct dial.
  A proxy is down when nothing answers at its address, when it does not choose the offered method within a third of
  the time a dial has, or when another program answers there; that is logged once, and once that it answers again.
  Inbound connections would reveal the node's own address, so with a proxy the node does not listen unless
  started with `--listen`. The node makes no DNS queries of its own: peers are addresses.
- **[P2P-22]** Overlay addresses: Tor v3 onion services and I2P.
  1. **Encoding.** `NetAddr2 = network: u8 ‖ address: Bytes ‖ port: u16`, with network 1 = IPv4 (4 bytes),
     2 = IPv6 (16), 4 = Tor v3 (the 32-byte service key), 5 = I2P (the 32-byte destination hash). An address of a
     known network with another length makes the message malformed; an entry of an unknown network is skipped.
  2. **Messages.** `sendaddrnet` (empty), sent after `version` and before `verack`, asks for `addrnet`:
     `Vec<time: u64 ‖ services: u64 ‖ NetAddr2>` (≤ 1,000), handled and relayed as `addr` is ([P2P-8]). A peer
     that sent `sendaddrnet` gets addresses in `addrnet`; any other gets `addr` with IPv4 and IPv6 addresses
     only. `sendaddrnet` after the handshake is ignored.
  3. **Names.** A Tor v3 address is `base32(key ‖ checksum ‖ 0x03).onion`, where `checksum` is the first two
     bytes of `SHA3-256(".onion checksum" ‖ key ‖ 0x03)`; an I2P address is `base32(hash).b32.i2p` (RFC 4648,
     lower case, no padding). `--addnode`, `--connect` and the `addnode` RPC accept these names.
  4. **Reaching them.** Onion addresses are dialled by name through the SOCKS5 proxy given by `--onion`, or by
     `--proxy` if only that is set; I2P addresses through `--i2pproxy` (such as i2pd's SOCKS proxy). An address
     whose network has no proxy is kept and relayed but never dialled. `--externalip <name>` advertises this
     node's own onion or I2P address: after each handshake with a peer that reads `addrnet` and relays
     addresses, the node sends it each of its names the peer may hear: a peer on the onion listener
     ([P2P-27]) hears the onion name only; any other peer hears the names on the overlay network its address
     belongs to, or every name if its address is loopback (IPv4-mapped included). A clearnet peer hears none, so
     connecting to the node's IP does not reveal its onion service or I2P destination; the name still spreads
     through overlay peers' relay ([P2P-8]). The onion service itself is configured in Tor or I2P. A node meant
     to be reached only through Tor still accepts clearnet connections unless the clearnet listener is closed
     (`--proxy`, which keeps the `--onionbind` listener of [P2P-27]) or bound to loopback (`--p2pbind
     127.0.0.1`); `--nolisten` closes both listeners, and neither `--onion` nor `--onlynet` closes either. A
     clearnet listener shows any scanner that the IP runs a node.
  5. **Inside the node** each overlay address is known by an internal IPv6 address: the six bytes
     `fd87:d87e:eb43`, the network id, then the first 9 bytes of `SHA256(network id ‖ address)`. Peer bookkeeping
     (tables, groups, bans) uses that address, and an `addr` entry that claims one is ignored. Its group
     ([P2P-9]) is the network and the high four bits of the first hash byte: sixteen groups per network.
     `peers.dat` saves the names of the overlay addresses it holds.
- **[P2P-23]** Bootstrapping: how a node with nothing in its address manager finds its first peers. Each
  network has a list of **DNS seeds** (host names whose A and AAAA answers are reachable nodes) and of
  **fixed seeds** (addresses in the code). Neither applies with `--connect`.
  1. At start, when the address manager holds fewer than **100** addresses, the node looks up every DNS seed
     once and adds each answer (on the network's default port unless the seed names one) as its own source.
  2. With `--proxy` set no name is looked up: the lookup would leave the machine outside the proxy and tell
     the resolver that this node runs Lataris. DNS seeds are skipped, and `--addnode`/`--connect` take only
     IPs and onion or I2P names.
  3. When **60 s** after start the node still has no outbound connection that completed the handshake, it
     adds the fixed seeds. For as long as it has none, at any later time too, it looks the DNS seeds up and adds
     the fixed seeds again, first after 60 s, then after waits that double up to **10 minutes**. A seed address
     already known is then worth another try, whatever its failures ([P2P-9]).
  4. Seed addresses go into the address manager's new table like any other, bucketed by their own group, so
     a seed that lies fills only its share of buckets ([P2P-9]); the node then learns the rest by `getaddr`.
  `--dnsseed <host[:port]>` (repeatable) replaces the network's DNS seeds; `--noseeds` turns both lists off.
  Main and the devnet (the public testnet) have the same three DNS seeds, `seed1.lataris.com`,
  `seed2.lataris.com` and `seed3.lataris.com`: each seed server runs a node of both networks, and a node
  dials an answer on its own network's default port. Each has the seed server's own address as a fixed seed, on its own network's port, from
  `contrib/deploy/fixed-seeds.sh --network main|testnet`; a release carries the current ones. Regtest has none.
  Each network also has a list of **onion seeds**, onion services of seed nodes: a node that can reach onion
  addresses (a proxy for them, and no `--onlynet` that leaves out `onion`) adds them to its fixed seeds and
  dials them by name through the proxy ([P2P-22] 4), so a `--tor-only` node ([OPS-2]) looks up no name to
  find them. The list is empty on every network: no seed server runs an onion service yet. Until one does,
  a Tor-only node needs `--addnode <name>.onion` for its first peer.
- **[P2P-24]** Rebroadcast of a node's own transactions. A transaction submitted through the node's RPC
  (`sendrawtransaction`, which wallets use) joins the node's **unbroadcast set**. At random intervals of **5 to
  15 minutes** the node announces every transaction in the set again to each transaction-relaying peer. A
  transaction leaves the set when a peer fetches it (`getdata`), when a peer announces it (`inv`), or when it
  leaves the mempool. Transactions that arrived from peers are announced once only, as before ([P2P-7]), so
  the repetition marks nothing but what this node's user sent, which every peer could already learn from the
  first announcement. The set is not saved: after a restart a wallet's next submission puts a transaction back.
  A node in its initial block download ([OPS-1]), or below the height a peer gave in its `version`, does not
  ask that peer for announced transactions and does not count them as delivered: it could not accept them
  yet, and a fetch would end the sender's rebroadcast.
- **[P2P-25]** Pruned nodes. Service bit 10 (`NETWORK_LIMITED`) means the node serves at
  least the blocks up to **2,880** below its tip, and maybe no older ones. A node that prunes or has pruned
  ([CHAIN-5]) sends `NETWORK_LIMITED` instead of `NETWORK` in its `version`. It answers `getdata` for a block
  it no longer stores with `notfound`; the asking node then fetches the block from another peer ([P2P-5]). A
  node does not ask a peer that sets `NETWORK_LIMITED` without `NETWORK` for a block more than 2,870 below
  that peer's tip, taken as the higher of the best block the peer announced and its `version` start height.
  The 10 blocks less than 2,880 allow for the peer's tip having moved on since it last told the node.
  Outbound peers are chosen without looking at service bits, so a node that is far behind syncs old blocks
  only while it has a peer that serves full blocks.
- **[P2P-26]** Network restriction (`--onlynet <net>`, repeatable). An address belongs to one
  network: `onion` or `i2p` for an internal overlay address ([P2P-22] 5), `ipv4` for an IPv4 or IPv4-mapped IPv6
  address, `ipv6` for any other. With a list given, the node dials only addresses of the listed networks:
  automatic full-relay and block-relay-only connections, feelers ([P2P-18]) and anchors ([P2P-15]) are chosen among
  them; DNS and fixed seed answers ([P2P-23]) of other networks are not added to the address manager;
  `--addnode` or `--connect` naming another network stops the node at start, and the `addnode` RPC refuses it. When
  the list names neither `ipv4` nor `ipv6`, no DNS seed and no host name is looked up (the query would be the
  node's only clearnet traffic). Addresses of other networks learned from peers are still kept and relayed
  ([P2P-8]), never dialled. The v1 reconnect of [P2P-14] passes the same check and takes the same route as the
  first connection (through the same proxy, with fresh credentials), never a direct one. Inbound connections are
  not affected. A list naming `onion` needs a proxy for onion
  addresses (`--onion` or `--proxy`), and one naming `i2p` needs `--i2pproxy`; otherwise the node does not start.
  A host name given to `--addnode` or `--connect` is looked up once at start and stands for its first answer on a
  listed network (the resolver's order of A and AAAA answers does not matter); only if no answer is on one does
  the node refuse to start. `--onlynet` does not close the clearnet listener: a node that should not be reachable
  on the clearnet also needs `--proxy`, `--p2pbind 127.0.0.1` or `--nolisten` ([P2P-21], [P2P-22] 4).
  Without `--onlynet` every network is dialled.
- **[P2P-27]** Onion listener. `--onionbind <ip:port>`, a loopback address, opens a second P2P listener for the
  node's onion service (Tor's `HiddenServicePort` points at it). Tor connects from its own local address and hides
  the peer's, so every connection accepted there is an **onion peer**: `getpeerinfo` shows network `onion`; the
  connection's address is not recorded as reachable ([P2P-8]) and is not used to detect simultaneous dials
  ([P2P-2]); all onion peers share one address group, the two bytes `09 04` ([P2P-9], [P2P-29]). Addresses an
  onion peer sends are placed with that group as their source group, and their source counts as not loopback, so
  an onion peer's loopback addresses are not kept ([P2P-8]). Bans apply to
  them separately: a ban or discouragement of an IP neither refuses nor drops connections on the onion listener, and
  an onion peer whose score reaches 100 ([P2P-10]) is disconnected without any address being discouraged
  (discouraging the Tor daemon's address would shut out every onion peer and every local one; the cost is that a
  misbehaving onion peer can come straight back). Onion peers count against the inbound limit ([P2P-11]). A
  listener address that is not loopback stops the node at start: clearnet peers arriving on it would escape IP bans.
- **[P2P-28]** AS map (`--asmap <file>`). The file maps IP prefixes to autonomous system
  (AS) numbers. It is UTF-8 text; blank lines and lines starting with `#` are ignored. Every other line but the
  last is an entry `prefix/length AS`, one space between: the address in its canonical text form (IPv4 dotted
  decimal; IPv6 as RFC 5952 writes it, and never IPv4-mapped), host bits after the length zero, the length at most
  32 or 128, the AS number 1 to 4,294,967,295 in decimal without sign or leading zeros. Entries are in strictly
  increasing order of (IPv4 before IPv6, address, length), so none repeats. The last line is `sha256 ` and the
  64 lowercase hex digits of the SHA-256 of every entry line followed by a line feed; no entry follows it. A file
  breaking any of this, with no entry, or over 64 MiB stops the node at start. An address takes the AS of the
  longest prefix covering it (an IPv4-mapped IPv6 address is looked up as IPv4). With a map loaded, an address it
  covers, other than an internal overlay address, has the group `0a ‖ AS` (u32, big-endian) in place of its
  [P2P-9] group, wherever groups are used: address-manager placement (the address's and its source's groups),
  the one-automatic-outbound-per-group rule, and eviction ([P2P-29]). Other addresses keep their [P2P-9] groups.
  Placement stays keyed by the node's secret key: with the same key and map the same addresses land in the same
  slots, and other nodes cannot predict them. At start the saved addresses are placed once, with the map already
  in force, so a restart with the same map puts every address back in its slot and loses none; with another map
  (or none) they are placed under the new groups, and one whose new slot is taken by a good address is dropped.
  Source groups recorded before keep the form they were recorded in. `getpeerinfo` shows each peer's
  `mapped_as`, `getnetworkinfo` the map's checksum. No map ships with the node, and whether one will is not
  decided; an operator makes one from public routing data.
- **[P2P-29]** Inbound eviction. When a connection arrives with every inbound slot taken
  ([P2P-11]), the node looks for an inbound peer, not already being disconnected, to drop in its place. From the
  candidates it protects, in turn: the **4** whose groups ([P2P-9], [P2P-27], [P2P-28]; an IPv4-mapped IPv6
  address, as an IPv4 peer on a dual-stack listener has, takes its IPv4 address's group) hash highest under the
  address manager's secret key (an attacker cannot tell which groups these are); the **8** with the lowest
  ping (one never measured counts as slowest); the **4** that most recently sent a transaction the mempool accepted, and the **4** that most
  recently delivered a block that became the tip (among peers that ever did); then half of those left: first up to
  a quarter of them that are onion peers, overlay peers or on a loopback address (IPv4-mapped included, as a
  local peer on a dual-stack listener has), oldest connection first, then the
  oldest connections. If no candidate is left, the new connection is refused. Otherwise the group with the most
  candidates left (a tie: the group whose youngest member connected last) loses its youngest member, and the new
  connection is accepted. An attacker holding many connections from one network range or AS therefore loses its
  own connections first, and cannot push out the peers that serve the node best.
- **[P2P-31]** Onion service through Tor's control port. `--torcontrol <ip:port>` has the node ask a Tor that is
  already running to publish its onion service, so no `torrc` is edited. The node connects to the control port,
  sends `PROTOCOLINFO 1` and authenticates: `HASHEDPASSWORD` when given `--torpassword` or `--torpasswordfile`
  and Tor accepts one; otherwise `SAFECOOKIE`, with the 32-byte cookie file Tor names (or `--torcookiefile`),
  sending its own hash only after Tor's server hash has proved that the port knows the cookie; `NULL` only when it
  is the one method Tor offers and the control port is on a loopback address. Plain `COOKIE` is never used (a
  hostile port could name any file as its cookie). The cookie file must be a regular file; it is opened without
  waiting and read within the reply deadline, and one that Tor names must be a full path on this computer, not a
  network share or a device (Tor writes bytes that are not printable ASCII as `\ooo`, in octal). The node then sends `ADD_ONION` with `Port=<p2p port>,<onion
  listener>` and no `Detach` flag, so Tor removes the service when the connection ends. The onion listener
  ([P2P-27]) is `--onionbind` or, without it, a loopback port the system chooses; its peers are onion peers. The
  first time, the node asks for a new `ED25519-V3` key and writes the key Tor returns to `onion_v3_private_key`
  in its data directory, readable by its owner only, before anything is advertised; later it sends that key, so
  the address stays the same. The key is never logged, and an answer that refuses the key or the password is
  reported by its code alone. The service id Tor returns is used only if it is a valid
  v3 onion name ([P2P-22] 3), and after a reconnect only if it is the one published before; it is then advertised
  as the node's own name, as `--externalip` names are ([P2P-22] 4), until the connection ends. Without `--proxy`
  or `--onion`, Tor's SOCKS port from `GETINFO net/listeners/socks` reaches onion addresses. Every reply line is
  at most 4,096 bytes, every reply at most 64 lines and due within 30 s; anything else ends the connection.
  While the service is up Tor is asked `GETINFO version` every 2 minutes, and no answer ends the connection too.
  A connection that fails or ends is tried again after 1 s, doubling to at most 60 s, and from 1 s again only after
  a service that stayed up for 60 s; the node runs on without the service meanwhile and logs that
  once. With `--tor-only` ([OPS-2]) the control port must answer and authenticate before the node starts, and its SOCKS port replaces the 127.0.0.1:9050 default unless `--proxy`
  or `--onion` is given; otherwise the node does not start. `--torcontrol` is refused with `--nolisten` and
  with `--i2p-only`.

### §7.1 Proofs served over RPC

- **[P2P-30]** Proof-of-work budgets. Checking a header's RandomX proof of work ([POW-3]) costs milliseconds, and a
  forged header costs nothing to make, so the hashes peers can make a node compute are metered. A `headers`
  message, a compact block's header and a block whose header is not stored cost one hash per new header (a
  pre-sync's first pass, [P2P-19]: the new headers ÷ 32, plus one; its redownload, earned by the work the samples
  showed, is charged to the global ceiling alone). The cost is taken from token buckets:
  - one per network group ([P2P-9]: the /16 of IPv4, the /32 of IPv6, the AS with an AS map) and direction:
    peers the node connected to (**400** hashes a second, burst **4,000**) and peers that connected to it
    (**50** a second, burst **2,000**, one full `headers` message), so many connections from one range share one
    budget;
  - under two global ceilings, one for all groups of peers the node connected to (**60** a second per CPU core,
    at least 200; burst **8,000**) and one for all groups of inbound peers (**15** a second per core, at least
    50; burst **8,000**), so inbound peers, from however many ranges, cannot spend what the node's own sync
    needs;
  - a reserved lane (**50** a second, burst **500**) for at most 8 new headers whose parent is the node's active
    tip or best header: such work draws on it first and nothing else can spend it, so the next block is checked
    whatever else peers send. It is not open to a group, or a direction, that owes hashes (below).
  A header that misses its target costs more than the one hash charged before it was checked: the fast hash, then
  the reference path's hash, which decides ([POW-3]; 14.71 ms and 163.39 ms on the reference machine,
  docs/BENCHMARKS.md). After each message, every reference hash it caused is charged **11** more hashes to the
  peer's group and to the global ceiling of its direction, even beyond what they hold: the difference is owed, and
  they give nothing until it is paid off. The verdict on a header that failed under a key is remembered (at most
  4,096), so the same header is not hashed again. When the engine reports that it verifies with the interpreter (no
  executable memory allowed), every rate above is divided by **11**, the bursts kept, and a reference hash is
  charged **1** more hash.
  A message whose cost is not available is set aside, with no score, and the peer is asked again for its headers
  after 2 seconds (from the pre-sync's last header in a pre-sync). The proof-of-work engine keeps at most two
  256 MiB caches (one with `--randomxcaches 1`); keys the active chain and the best header need next are pinned,
  ids of headers of the stored chain. A `headers` message that crosses an epoch is
  therefore checked and stored in parts, one for each key, and within a part the checks that cost no hash come
  first. A cache for any other key is built at most once every 10 seconds, and where the pinned keys have no place to
  spare (a node with one cache following a heavier chain across a change of key) at most once every 60 seconds: a
  header under such a key waits (not scored) until one can be, and the peer is asked again for its headers after 10
  seconds (from the pre-sync's last header in a pre-sync).
- **[RPC-1]** Transaction inclusion proofs (`gettxoutproof` and `verifytxoutproof`): a partial merkle tree,
  shaped as the [HASH-4] tree. A proof is `header (120 bytes, §6) ‖ tx_count: u32 ‖
  Vec<Hash256> ‖ flags: Bytes`. The tree has `tx_count` leaves, the block's txids in order; level `h` has
  `ceil(tx_count / 2^h)` nodes; node `i` of level `h` has the children `2i` and, if it exists, `2i + 1` of level
  `h − 1`, and its hash is `TaggedHash("LTR/merkle", left ‖ right)`, or the left child's hash unchanged when there
  is no right child ([HASH-4]: never duplicated). **Writing**: from the root, depth first, left before right, each
  node visited adds one flag bit, 1 when a proven txid is below it (or is it); a leaf, or a node with bit 0, adds
  its hash and is not descended. Flag bits are packed least significant bit first; unused bits of the last byte are
  zero. **Checking**: `tx_count` is 1 to 100,000, there are at most `tx_count` hashes, and the same walk must use
  every hash and every flag byte, with zero padding bits, and an inner node with bit 1 must have a proven txid
  below it (the writer gives any other node bit 0 and its hash), so a proof has one encoding. A node whose two
  children come out equal makes the proof invalid: equal subtrees would be the same transactions twice in one
  block, the shape of a mutated-merkle forgery. The walk's root must be the header's `merkle_root`; the header's block must be in the active
  chain and hold exactly `tx_count` transactions (two inner nodes offered as a two-leaf tree reach the same root,
  and the count gives them away). The proven txids are then the leaves with bit 1, in block order.
  `gettxoutproof [txids] blockhash?` proves distinct txids that are all in one block, the given one or, without
  it, the block the transaction index (`--txindex`) names for the first txid; a block deleted by pruning
  ([CHAIN-5]) gives the error "block not available (pruned data)". `verifytxoutproof <proof>` returns the proven
  txids, or an error for a proof that fails a check or names a block outside the active chain. Verifying needs only
  the header, so a pruned node verifies proofs of blocks it no longer stores.

## §8 Policy (non-consensus)

Policy decides what a node relays and puts in its mempool. Nodes may differ here without splitting the chain.
Identifiers are `[POL-n]`; they are tested like consensus rules.

- **[POL-1]** Fee rates are in base units per virtual byte, `vsize = ceil(weight / 4)`. Minimum relay fee rate:
  **1 unit/vB**. A transaction paying less is not accepted.
- **[POL-2]** Standard transactions: version 1 or 2; weight ≤ **400,000 WU**; every output is P2PQH, P2PQMS or a
  data carrier; at most one data carrier; every input spends a P2PQH or P2PQMS output. Where [LOCK-6] and
  [LOCK-7] are active for the next block (regtest only, §6.1), P2SLH and hybrid outputs with a 32-byte program
  are standard too, as outputs and as inputs; everywhere else versions 0x03 and 0x04 stay non-standard
  ([LOCK-5]). Where [PT-TREE] is active for the next block (every network, from genesis, §6.1), policy-tree
  outputs (version 0x05) with a 32-byte program are standard too, as outputs and as inputs; with any other
  program length, and wherever [PT-TREE] is not active, version 0x05 stays non-standard.
  No separate limit on SLH-DSA verifications is set: the weight limits bound them. Per weight unit
  a P2SLH input costs less verification time than a P2PQH input on a CPU with SHA-256 instructions, and about
  1.4× as much with software SHA-256 (one machine, an AMD Ryzen 5 5600H, ADR 0016): there an 800,000-WU block
  full of P2SLH inputs took about 47 ms to verify against 34 ms for one full of P2PQH inputs. Before activation
  on main this is to be measured again on a CPU without SHA-256 instructions (ADR 0016).
- **[POL-3]** Dust: every spendable output carries at least **5,000 units**; where they are standard
  ([POL-2]), a P2SLH output at least **6,000** and a hybrid output at least **10,000**. Each is about 3× the
  cost of spending a single-key output of that kind at the minimum relay fee rate (P2PQH 1,357 vB, P2SLH
  2,014 vB, hybrid 3,330 vB). A P2PQMS spend is at least as large as a P2PQH one and its size is not known
  when the output is created, so for multisig outputs 5,000 units can be less than 3× the spend cost.
  Where they are standard, a policy-tree output carries at least **6,000** units (provisional): at least 3×
  the cost of a one-key version 1 claim through a path of one hash, the cheapest spend a swap makes (a
  test measures it, `crates/ltr-mempool/src/policy.rs`); a spend by a leaf of more keys costs more.
- **[POL-4]** Mempool transactions must be valid in the next block: final at height `tip + 1` against
  `MTP(tip)`, sequence locks satisfied, and coinbase outputs mature at `tip + 1`. Outputs of unconfirmed
  transactions count as created at height `tip + 1`.
- **[POL-5]** Package limits: a transaction together with its unconfirmed ancestors is at most **25**
  transactions and **101,000 vB**; no transaction may get more than **25** unconfirmed descendants (itself included).
- **[POL-6]** Replacement (full RBF, no signalling needed). A transaction that conflicts with mempool
  transactions replaces them, together with all their descendants, when: (a) its fee rate is higher than
  each directly conflicting transaction's, and than that of everything it evicts taken together; (b) its fee is at least the total fee of everything it evicts plus
  `1 unit/vB × its own vsize`; (c) it evicts at most **100** transactions; (d) it spends no unconfirmed
  output that the transactions it conflicts with did not spend.
- **[POL-7]** Size limit: the mempool holds at most **100,000,000 vB** by default (about 360 MiB of ML-DSA
  transactions, whose witnesses count a quarter toward vsize; 500 blocks of 800,000 WU). When over the limit, the
  transaction with the lowest descendant-package fee rate is evicted (with its descendants) until it fits.
  A new transaction that would itself be evicted is refused and changes nothing: what it would have replaced
  ([POL-6]) or evicted stays.
- **[POL-8]** Block templates select by **ancestor fee rate** (a transaction's fee plus its unconfirmed
  ancestors' fees, over their combined vsize), adding each pick together with its missing ancestors, until the
  block is full. Low-fee parents with high-fee children are therefore mined (CPFP).
- **[POL-9]** After a reorg, transactions from disconnected blocks are offered back to the mempool, and every
  mempool transaction is re-checked against the new tip. After one that disconnects more than **100** blocks the
  node only re-checks its mempool: offering back what so many blocks held would keep it from everything else.
- **[POL-10]** Signature cache. A node may remember transactions whose witnesses verified ([BLK-12]),
  keyed by `TaggedHash("LTR/sigcache", genesis_hash ‖ rules ‖ wtxid ‖ the spent outputs as TxOut encodings,
  in input order)`, where `rules` is one byte saying which witness rules applied (bit 0: [LOCK-6] and
  [LOCK-7]; bit 1: [PT-TREE]), from the height of the block (or of the next block, for the mempool). A
  node skips verifying them again when they arrive in a block, or when the mempool offers them again after a
  reorganisation ([POL-9]; the entry then stays for the block). The key covers every input of the
  verification (the wtxid commits to the witnesses, `rules` to which meanings the spent versions had), so a hit gives the same answer as verifying, and only
  successes are stored. So a node may verify a new transaction's witnesses before it takes the lock under which it
  adds the transaction: every other check is made again under the lock, against the chain and the mempool as they
  are then. The cache is bounded (100,000 entries by default, oldest evicted first) and an entry is
  dropped once its block connects.
- **[POL-11]** Expiry: a transaction that has waited in the mempool for more than **14 days** by default
  (from its arrival) is dropped with its descendants, when a block connects or the saved mempool is loaded.
  A wallet that still wants it can broadcast it again. The limits of [POL-1], [POL-7] and this rule are node
  settings (`--minrelayfee`, `--maxmempool`, `--mempoolexpiry`); the numbers above are the defaults.
- **[POL-12]** Fee estimation from confirmation history. For each transaction that leaves the mempool, the
  node records by fee rate (buckets 25% apart) how many blocks it waited before a block included it, or that
  it failed (evicted by [POL-7] or expired by [POL-11]; replaced ones are not counted). Counts decay by 0.05%
  per block. The estimate for `target` blocks walks the buckets from the highest rate down, grouping them until
  a group holds at least 10 transactions; a group passes when at least **85%** confirmed within `target`
  (transactions now in the mempool that have already waited `target` blocks count as failures). The answer is
  the average recorded rate of the lowest passing group, before the first failing one, and never below the
  minimum relay fee rate. Without enough history the node falls back to the mempool as it is now (the rate at
  which `target` blocks of its best-paying transactions are filled). The history is saved with the mempool
  (`fee_estimates.dat`).
- **[POL-13]** A transaction that spends a P2PQMS output whose policy lists the same key twice is refused
  before any of its signatures is checked. Consensus forbids it too ([LOCK-3]): no block may include it.
- **[CHAIN-5]** Pruning. This is local storage policy, not consensus: a pruning node checks every block as any
  node does, and keeps the whole UTXO set. With `--prune <MiB>` (0, the default, is off; at least 3,072 MiB on
  main and devnet, any size on regtest) the node deletes old block and undo files once together they take more
  than the target. It deletes whole files, oldest first, never the file it is writing to, and stops once the
  rest fits the target. A file is deleted only when every block in it, on any branch, is more than 2,880
  blocks (two days) below the tip, and no block in it is waiting for the node to read it after a connect or
  disconnect. Before any file is deleted, the block index is written with the block's file positions cleared
  and status bit 32 (`PRUNED`) set; the bit "block data stored" stays set, so the chain above stays linked and
  the block is not downloaded again. If that index write fails, no block is marked pruned and no file is
  deleted. A crash between the two steps leaves files that nothing points to, which later pruning deletes
  like any other old file. A file that cannot be deleted is left the same way, with a warning in the log;
  the node goes on. A reorganisation, or `invalidateblock`, that would disconnect or connect a pruned
  block is refused before the chain changes. A chain with more work than the active one that can only be
  reached that way stops the node with an error, also at its next start; following it needs a new sync from
  an empty data directory. `--txindex` and `--blockfilterindex` read old blocks, so they are refused
  together with `--prune`, and on a data directory that was pruned. `getblock` answers "block not
  available (pruned data)" for a pruned block. Peers are told through [P2P-25].
- **[CHAIN-6]** UTXO snapshots (assumeutxo). This is local policy, not consensus: it changes how soon a new
  node is usable, never which chain is valid. `dumptxoutset <path>` writes the active chain's UTXO set at the
  tip to a file: `"LTRUTXO\0"` ‖ version u16 (1) ‖ network magic (4) ‖ base block hash ‖ base height u32 ‖
  coin count u64 ‖ every coin as `outpoint ‖ coin` (the UTXO set's own key and value encodings) in
  strictly increasing order of the outpoint bytes ‖ the SHA-256 of those coin records, integers
  little-endian. The trailer equals `gettxoutsetinfo`'s `hash_serialized` at the base, and a UTXO set has
  exactly one file. It is written to `<path>.incomplete`, synced and renamed; an existing file is never
  overwritten. Each release carries a table of trusted snapshots per network (base height, base hash,
  UTXO hash, coin count); it is empty on every network until a release adds an entry for a UTXO set that
  independent fully validating nodes agree on. `loadtxoutset <path>` refuses a file whose network, base,
  height or coin count is not in the table, a snapshot this data directory rejected before, a second
  snapshot while one is being validated, a base whose header is unknown or invalid, and a node whose
  active chain is not an ancestor of the base below it. It reads the coins into a staging table that
  nothing uses, checking order, canonical encoding, heights and the trailer, and compares their hash
  with the table before anything is used; only then does one database transaction make them the
  *snapshot chainstate*. A crash before that leaves the node as it was (the staged coins are removed at the
  next start). The snapshot chainstate's chain runs through the base and connects blocks above it with the
  usual checks; it never moves to a chain that forks below the base (such a chain with more work stops
  the node, as in [CHAIN-5]), and `invalidateblock` at or below the base is refused. Meanwhile the
  *validated chainstate* keeps its own UTXO set and connects the base's ancestors from genesis in the
  background, with undo data, as their blocks arrive. When it reaches the base it compares its UTXO
  set with the snapshot's hash and count. Equal: in one transaction the snapshot's UTXO set becomes the
  only one and the node is an ordinary fully validated node. Different, or a block below the base fails
  validation: the snapshot chainstate is discarded, the snapshot is recorded as rejected in this data
  directory, the validated chainstate becomes the active one (reconnecting the stored blocks above the
  old base), and the node stops with an error saying the trusted table is wrong. Every step is one
  transaction or is redone after a crash. While the snapshot is not validated the node reports both
  chainstates (`getchainstates`, `getblockchaininfo`), counts as pruned below the base (`NETWORK_LIMITED`,
  [P2P-25]), keeps every block background validation has not reached when it prunes, and refuses
  `--txindex` and `--blockfilterindex` (they need every block; they can be turned on after the switch).
- **[CHAIN-7]** Storage integrity. This is local policy, not consensus: it decides when a node stops trusting
  its own data directory, never which chain is valid. (1) Every value of the chain database (`chain.redb`:
  block index, both UTXO sets, metadata other than the format version) is stored as `value ‖ CRC32C(tag ‖
  key length u32 ‖ key ‖ value)` (Castagnoli, little-endian; the tag names the table: `ltr/block_index`,
  `ltr/coin`, `ltr/meta`) and the checksum is verified on every read; a block-index entry must also be
  stored under its own hash. A coin absent (or present) in the database is not taken on a lookup alone where
  it decides for good: before a block is marked invalid for a missing input or an output overwrite read
  from the database, or a snapshot rejected for one, the whole UTXO set is read back (every value against
  its key, keys in order, as many as the table counts, the coin found by the read exactly when the lookup
  finds it), and a mismatch is damage, not a verdict. Block and undo records keep their record header
  (magic, length, checksum). This is storage format 2; a format 1 database is migrated when it opens, in
  one transaction; a format value of 3 to 16 is refused as a newer release's or damaged, and any other
  unknown value is damage. (2) When the database opens, redb's own page checksums are verified over the
  whole file; if redb repairs it (back to its previous commit), the node goes on from that state and
  connects or downloads the later blocks again. Every block and undo file the block index points into must
  exist (a repair can undo a pruning's index write after its files were deleted); a missing one is damage.
  (3) At start the node reads back the newest 6 blocks of the
  active chain and the blocks of the newest 6 records of the block files and of the undo files: each must
  decode, carry its index entry's header, match the header's merkle roots, and its undo data must decode and
  hold one coin per input the block spends; a file that cannot be read for another reason (its permissions)
  is an error naming it, not damage. The UTXO set must match the newest 6 blocks below its best block: every
  output they created and did not spend is in it as they created it, and no output they spent is (both sets,
  while a snapshot is validated). (4) Any damage found, at start or by any later read (a checksum or
  record mismatch, a record cut short, an error of redb saying its file is corrupt, or a panic inside redb,
  which is caught at the storage boundary), stops the node with an error that says a reindex is needed
  ("start once with --reindex"); from then on nothing is written to the chain database or the block
  files, by any thread, and the chainstate is not written on the way out. A start on damaged data exits
  with status 1 and that error. A write that fails (a full disk, an I/O error) stops the node too: the UTXO
  changes and the best block they belong to are written in one transaction, the pending changes are kept until
  that write has succeeded, and after a failed one nothing more is written, so the data directory holds a
  complete earlier state and the next start connects the stored blocks above it. (5) The remedy is a reindex (`--reindex`, one start, command line only):
  `chain.redb` (block index, UTXO set, undo data) is built again from the block files alone, beside the
  old state in `reindex/` (the block files hard-linked there, the newest copied; a file that cannot be
  hard-linked, or a `blocks/` that is a symbolic link, refuses the reindex before the rebuild rather than
  copying every block file). Every record is read in file order and checked against its header; a
  damaged record is skipped when its header still frames it (a good record or the end of the file
  follows); otherwise the bytes up to the next good record (a header whose length frames a payload
  matching its checksum), or to the end of the file, are passed over and counted as damage, so records
  appended after a torn write are still read.
  Every block is validated again as a peer's block (nothing of the old database is trusted), blocks
  wait for a parent stored later, and the valid chain with the most work is connected (on equal work,
  the branch whose block comes first in the files). If the old block index can be read and holds a block
  it validated (connected once, not failed) with more work than the rebuilt tip, the rebuild is deleted
  and the reindex refused with both heights and the damage found, the old state unchanged; the operator
  either syncs from peers or accepts the shorter chain by moving `chain.redb` out of the data directory
  and running `--reindex` again. Only then is a marker written and synced, and the
  new `chain.redb` and `blocks/` renamed into place (the old ones and `indexes/` deleted; the indexes are
  built again from genesis). A crash before the marker leaves the old state untouched, and a rebuild
  the next `--reindex` deletes and starts again; a crash after it is finished by the next start, with
  or without the flag. Blocks the operator invalidated (`invalidateblock`) are considered again.
  Refused, before anything is written, with `--prune`, on a data directory whose block files show
  pruning (a file missing below the newest) or whose old block index marks a block pruned, and on one
  whose old database holds a UTXO snapshot not yet validated ([CHAIN-6]), read read-only: their block
  files lack blocks, and the remedy is a new sync from an empty `chain.redb`, `blocks/` and `indexes/`.
  An old `chain.redb` too damaged to be read is not needed: the block files then decide alone (a
  snapshot node then keeps the part of the chain whose blocks are all on disk and syncs the rest).
  An index whose last block the chain does not know is built again from genesis; damage
  in an index's own file stops the node with a message to delete that index only. A panic anywhere on the
  P2P message-handler thread also stops the node, so RPC never keeps answering with P2P dead.
- **[CHAIN-8]** Upgrading past a rule's height. This is local policy, not consensus: it puts a node whose operator
  installs a release after the height from which that release applies a new witness rule (§6.1) on the chain the
  node would have followed had it been upgraded in time. (1) The chain database records those heights
  (metadata `rule_heights`: for each rule that starts above genesis, `rule u8 ‖ height u32`, little-endian; rule 1
  is `slh_dsa_activation`), and the index entry of a block connected at or above one of them carries status bit 64
  (`JUDGED`), which releases from before the record do not set. (2) When the database opens, after the checks of
  [CHAIN-7] and before any block is connected or any peer or RPC caller served, the blocks of the active chain at
  or above such a height that lack the bit, and those at or above a height the record lacks or has only later, are
  judged again: the witnesses of each ([BLK-12], the only check that depends on such a height) are verified under
  the rules of its height against the outputs in its undo data. (3) The first block that fails is marked invalid
  and the chain moved back to its parent, in one transaction, as `invalidateblock` does, and the node goes on to
  the best chain ([CHAIN-1]). (4) The record is written last: a start that stopped on the way begins again.
  (5) If a block to judge is pruned ([CHAIN-5]), the node judges none, changes nothing and does not start; the
  error names the block and the remedy, a new sync from an empty `chain.redb`, `blocks/` and `indexes/`. (6) While
  a UTXO snapshot is being validated ([CHAIN-6]), the blocks between the validated tip and the base are left to
  background validation, which applies the present rules; an invalid block at or below the base is marked, and
  background validation then rejects the snapshot. (7) A release without such a height reads and writes nothing of
  this; no network has one today. A block marked invalid stays so under a later release that moves the height up,
  until `reconsiderblock`.

## §9 Wallet (non-consensus)

Wallets that follow this section can restore each other's keys and exchange unsigned transactions.
Identifiers are `[WAL-n]`; they are tested like consensus rules.

- **[WAL-1]** Mnemonic: BIP39 with the English wordlist (SHA-256 of the list
  `2f5eed53a4727b4bf8880d8f3f199efc90e58503646d9ff8eff3a2ed3b24dbda`), **24 words** (256-bit entropy, 8-bit
  checksum). Wallets create only 24-word mnemonics and reject any other length or a bad checksum.
  `seed = PBKDF2-HMAC-SHA512(NFKD(mnemonic), "mnemonic" ‖ NFKD(passphrase), 2048 iterations, 64 bytes)`.
- **[WAL-2]** Key derivation is hardened-only (ADR 0008), in the style of SLIP-0010:
  - master: `I = HMAC-SHA512(key = "Lataris ML-DSA seed", seed)`; `k = I[0..32]`, `c = I[32..64]`;
  - child `i` (`0 ≤ i < 2^31`): `I = HMAC-SHA512(key = c, 0x00 ‖ k ‖ ser32be(i + 2^31))`; the child is
    `(I[0..32], I[32..64])`;
  - path `m/204'/coin'/account'/change'/index'`, with `coin = 0` on main and `1` on devnet and regtest,
    `change = 0` for receive addresses and `1` for change addresses;
  - the leaf `k` is the FIPS 204 key-generation seed ξ: `(pk, sk) = ML-DSA-65.KeyGen_internal(ξ)`. The address is
    the P2PQH address of `pk` (§4).
  - **normative (ADR 0015, review finding R-04):** every key a Lataris wallet creates, single-signature or
    multisig, MUST be derived this way, and a wallet MUST NOT import or make a key from anything else
    (raw secret keys included). A wallet that ever does must label the coins of such keys "cannot be
    rescued". So the holder of every standard coin knows a ξ with `TaggedHash("LTR/p2pqh", KeyGen(ξ).pk)`
    equal to its program: a hash-based proof of ownership that a dormant rescue rule (a draft, not part
    of consensus) can require if ML-DSA ever fails. Vectors: `testdata/wallet/rescue.json`.
- **[WAL-3]** Wallet file (secrets only: mnemonic and passphrase):
  ```
  "LTWALLET" ‖ version u8 = 1 ‖ kdf u8 = 1 (Argon2id, v0x13) ‖ m_kib u32 ‖ t u32 ‖ p u32
  ‖ salt (16) ‖ nonce (24) ‖ ciphertext
  key        = Argon2id(password, salt, m_kib, t, p) → 32 bytes
  ciphertext = XChaCha20-Poly1305(key, nonce, plaintext, aad = every byte before the ciphertext)
  ```
  Integers are little-endian. The plaintext is UTF-8 JSON `{"version":1,"network":…,"mnemonic":…,
  "passphrase":…,"created":…}`. Every save uses a fresh random salt and nonce. Writers use at least
  `m = 65,536 KiB, t = 3, p = 1`; readers refuse `m` above 4 GiB, `t` above 64 or `p` above 64 (denial of
  service), and any file whose tag does not verify. The header is authenticated, so parameters can't be
  downgraded unnoticed.
- **[WAL-4]** Unsigned or partly signed transactions travel as **PSLT**:
  ```
  pslt     = "pslt" 0xFF ‖ version u8 = 2 ‖ genesis_hash (32) ‖ tx (§3, witnesses empty or filled)
           ‖ for each input:  spent TxOut (§3) ‖ key_hint
           ‖ for each output: role u8 (0 = payment, 1 = change)
           ‖ records (global) ‖ for each input: records ‖ for each output: records
  key_hint = 0x00 (none) | 0x01 ‖ path as 5 × u32 (indexes without the hardened bit)
  records  = CompactSize count (≤ 1,000) ‖ count × (CompactSize type ‖ CompactSize length ‖ value)
  ```
  Version 1 is version 2 without the records, and is still read. Records are in strictly increasing type
  order. Input record type **1** is the P2PQMS policy the input spends ([LOCK-3]); it MUST hash to the spent
  program. Input record type **2** is the [WAL-12] savings path of the input's keys, 5 × u32 LE
  (`205, coin, account, chain, index`, indexes without the hardened bit); it is allowed only on an input
  that spends a P2SLH (`0x03`) or hybrid (`0x04`) lock of the account's kind (3 or 2), and any other value
  makes the PSLT malformed. Like a key hint it only says where to look: a signer derives the keys at that
  path, signs only if the lock they make equals the spent lock, and signs such an input only where
  [LOCK-5]'s `slh_dsa_activation` is set and reached. Input record type **3** is the [PT-LEAF] leaf the
  input spends, and type **4** its [PT-TREE] path (0 to 8 hashes, possibly empty); they are allowed only
  together, only on an input that spends a version 0x05 output with a 32-byte program, and the leaf folded
  with the path MUST give that program; anything else makes the PSLT malformed. A policy-tree input's partial
  signatures travel in its witness, `[leaf, path, s_1, …, s_n]` or, for a version 1 leaf,
  `[leaf, path, empty, s_1, …, s_n]`: **a preimage never travels in a PSLT** (a non-empty item 2 of a
  version 1 leaf's witness makes it malformed); the signer that holds it adds it when finalizing. A signer
  rebuilds the root from the records, signs only a leaf that holds one of its keys, only where
  `policy_tree_activation` is set and reached, and only when the transaction meets the leaf's [PT-TIME]
  conditions. Records of a type a reader does not know are kept, combined and written back unchanged, so a later
  revision can add fields without breaking earlier signers. A multisig input's partial signatures travel in
  its witness, `[policy, s_1, …, s_n]` with empty items for the keys that have not signed; combining two copies
  of one PSLT fills each empty slot from the other, and finalizing keeps the first `m` signatures.
  A path hint must be a [WAL-2] path: purpose 204, change 0 or 1, every index below 2^31. Any other hint makes
  the PSLT malformed; a wallet that has no path to give writes `0x00`.
  Encoding is canonical and trailing bytes are rejected. A signer MUST: refuse an PSLT for another genesis hash;
  show outputs and the fee, computed from the spent values (sound because of [SIG-1]: a wrong value makes every
  signature invalid); sign only inputs whose spent lock is the P2PQH program of a key it holds. An PSLT is final
  when every input has a valid witness; the network transaction is then its `tx`.
  The roles and key hints are written by whoever built the PSLT, possibly a compromised online machine, so a
  signer never believes them. It decides which outputs are its own from its own keys: an output is the
  wallet's when its lock is the P2PQH program of a key the wallet holds; every other output leaves the wallet.
  A signer MUST refuse an PSLT that labels as change an output that does not pay it (no override), and SHOULD
  show the amount leaving the wallet, ask for confirmation, and refuse unless explicitly overridden a fee rate
  above **1,000** units/vB or a fee larger than the amount leaving the wallet. A key hint only says where to
  look: a key derived from it signs only if its program equals the spent lock's. In a multisig wallet ([WAL-7])
  the wallet's outputs are the P2PQMS programs of its own setup's policies.
- **[WAL-5]** Address discovery: a wallet keeps at least **20** derived, unused addresses beyond the highest used
  index on each chain (receive and change), and extends the window whenever one of them is used. A restore
  scans with this window, so it finds every output sent to addresses within the gap. A rescan (with the
  same or a wider window) hands out no address until it reaches the node's tip: the next address may be
  one the scan is yet to find paid. A new watch-only ([WAL-6]) or multisig ([WAL-7]) wallet waits for its
  first scan in the same way: its keys may have been used before it was made.
  Change goes to the **first change index after the highest used one**: building a transaction that is
  never broadcast (a cancelled review, an abandoned PSLT) must not move later change beyond the gap. Two
  transactions built before either is seen share that change address. A receive address shown again is
  reused until something pays it; only an explicit request hands out a new one.
- **[WAL-6]** Watch-key bundles (review finding R-15). ML-DSA keys cannot be derived from public data
  (ADR 0008), so a watch-only wallet holds a list of public keys exported by the signing wallet:
  `{"format": "lataris-watch-keys", "version": 1, "network": <name>, "keys": [{"path", "public_key"}…]}`.
  A wallet refuses a bundle of another format, version or network, or a key whose path names another
  network's coin type. By default an export covers indices 0 to 1,000 beyond the highest used or handed
  out on each chain; an export from `start` gives `start..start + count`, to add to a wallet that already
  has the keys below. A watch-only wallet hands out only keys it holds, reports the unused keys left per
  chain, and warns once fewer than **100** remain on a chain.
- **[WAL-7]** Multisig wallets (review finding R-12). Each cosigner derives its multisig keys in **account 1**
  (`m/204'/coin'/1'/chain'/index'`, apart from its single-key addresses) and exports them as a [WAL-6] bundle.
  A setup is the threshold `m` and the `n` bundles (2 ≤ n ≤ 16) in one order, the same for every cosigner (the order
  of the cosigners' key IDs, below, needs no agreement); the address
  at (chain, index) is the P2PQMS lock of the policy `m` of the cosigners' keys at that index, in setup order.
  A wallet refuses a setup in which any key appears twice (a cosigner given twice would let one person meet a
  2-of-3), keys outside account 1 or for another network. A cosigner's wallet holds its own mnemonic; its
  multisig keys at index 0 of both chains must be one of the bundles, which gives its slot. It signs an input
  only when the spent program is one of its setup's policies (whatever the PSLT's policy record claims), and
  judges change as in [WAL-4] from its own setup. A wallet without a mnemonic watches and builds. More keys
  come from later exports of every cosigner, in setup order; a cosigner's wallet exports its own later keys
  from its mnemonic. A bundle that names a path twice is refused. A wallet watches **every** address its setup holds, not
  a window of them ([WAL-5]): each cosigner's device hands out addresses on its own count, and each must see a payment to
  any of them. When a later batch adds addresses, blocks already scanned are scanned again.
  A setup's fingerprint is the first 20 bytes, in hex, of SHA-256 over the ASCII string
  `lataris multisig setup v2`, the threshold and the number of cosigners (one byte each) and, for each
  cosigner in setup order and each chain (receive, then change), the number of its keys (u32 LE) and every key
  in index order: two wallets show the same fingerprint only when they hold the same keys of the same cosigners
  in the same order, and every later batch changes it. All 40 digits are compared; a shorter one names no setup.
  A cosigner's keys are named by the first 20 bytes, in hex, of SHA-256 over `lataris multisig cosigner v2` and,
  for every key in order of chain (receive, then change) and index, its chain (one byte, 0 or 1), its index (u32
  LE) and the key. A wallet restored from its words and a setup file is checked against the file's fingerprint, all
  40 digits, and hands out addresses as a restored wallet does ([WAL-8]). A
  wallet reviewing a PSLT counts a multisig input's signatures only where they verify against the policy's
  key in their place, and combining or finalizing a PSLT keeps only those.
- **[WAL-8]** Payment requests. A payment URI is
  `lataris:<address>[?<key>=<value>[&<key>=<value>]…]`. The scheme is compared
  without regard to case; the address is a §4 address valid for the wallet's network (another network's
  is refused). Known keys, each at most once: `amount`, a decimal number of LTR with 1 to 9 integer digits
  and at most 8 decimals (no sign, exponent or bare point), read into integer units, greater than zero and
  at most 21,000,000 LTR; `label` and `message`, percent-encoded UTF-8 (RFC 3986: `%XX` escapes; `+` is a
  plus sign), at most 256 characters, without control characters (Unicode Cc) or the text-direction controls
  (Unicode Bidi_Control) U+061C, U+200E, U+200F, U+202A–U+202E and U+2066–U+2069. A key starting with `req-` (any case) makes the URI
  invalid; other unknown keys are ignored. Every parameter needs an `=`. A URI longer than 4,096 bytes is
  refused. Writers put the address in lowercase, `amount` in its shortest decimal form, and percent-encode
  every byte of text except `A–Z a–z 0–9 - . _ ~`.
  An invoice is a payment request the wallet keeps: an amount (at least the [POL-3] dust limit), optional
  label and message, a creation time and an expiry; one whose URI would be longer than 4,096 bytes is
  refused. It pays a receive address handed out for it alone, shared with no other invoice of the wallet and
  never shown as the general receive address, and only payments to that address count towards it. A multisig wallet
  makes no invoices: each cosigner's wallet counts the addresses it handed out on its own.
  Invoices are not recovered from the mnemonic, so a wallet restored from it hands out no address until its
  first scan has reached the node's tip while the node is out of its initial block download ([OPS-1]), and
  then none from before the restore: none that any transaction
  it knows of pays, and none of the 19 unused receive addresses after the highest used receive index (the
  old wallet may have handed them out), so its first is the 20th after that index, within the [WAL-5]
  window. A payment to an address from before the restore is an ordinary receipt and never counts towards
  an invoice; an old invoice more than 19 addresses past the highest used index is not protected, and
  neither is an unpaid invoice of a wallet that was itself restored (its first address is that 20th one,
  so a later restore of the same words, finding it unpaid, hands it out again). Its status is computed from the
  wallet's transactions that are confirmed in the active chain or pending in the mempool, never stored:
  `unpaid` (none, not expired), `expired` (none, and the wallet's clock is at or past the expiry); `paid` or `overpaid` when the payments in
  blocks sum to exactly or more than the amount; else `pending` when any payment is unconfirmed; else
  `underpaid`. A payment not in a block never makes an invoice paid, and one more such payment does not
  take a paid invoice back to pending. Confirmations: for `paid` and `overpaid` the fewest among the
  deepest payments in blocks that make up the amount, for `underpaid` the fewest of all, otherwise 0.
  Beside the status: `late` (some payment, and every payment first seen at or after the expiry, the same boundary as
  `expired`) and the unconfirmed
  part of what was received. No status is called final.
- **[WAL-9]** Recovery card. A wallet's self-test address is its receive address at index 0, the [WAL-2]
  path `m/204'/coin'/0'/0'/0'`; a restore of the right words and passphrase derives it (it hands it out
  only while nothing has paid it, [WAL-5]). A recovery card
  carries the network, the mnemonic scheme ([WAL-1], 24 words), the derivation path pattern, the wallet file
  version ([WAL-3]), the software that made it, the creation date when known, and the self-test address. It
  never carries the words in print from a wallet that does not show them again (the web wallet, review finding
  R-11): it has numbered blank spaces for them to be written by hand. A restore test derives the self-test
  address from typed words and passphrase, imports and keeps nothing, and reports the address and whether it
  equals the wallet's; words that fail [WAL-1] are refused, and so is a test in a wallet without a
  self-test address (multisig, watch-only). It takes every word, so a wallet that does not show the words
  again to a browser (R-11) does not offer it to one either.
- **[WAL-10]** Animated-QR transport of a PSLT ([WAL-4]). The PSLT bytes are cut into consecutive slices of
  at most 2,500 bytes (the last may be shorter), each sent as one frame
  `LTRP/<seq>/<total>/<checksum8>/<payload>`: `seq` 1 to `total` and `total` 1 to 4,096, in decimal without
  sign or leading zeros; `checksum8` the first 4 bytes of SHA-256 over the whole PSLT as 8 uppercase hex
  digits; `payload` that slice in RFC 4648 base32, uppercase, without padding, its unused trailing bits zero.
  Every character is in the QR alphanumeric set. A reader takes frames in any order and ignores a copy of
  one it has; it refuses a malformed frame, a frame whose `total` or `checksum8` differs from the first one
  read (another PSLT), and a frame whose `seq` it has with other data. The PSLT is the slices joined in
  `seq` order once all `total` are read, refused unless its checksum matches; it then goes through the
  [WAL-4] checks like any PSLT. A reader holds at most 1 MiB of payload.

- **[WAL-11]** Message signatures. A message is any UTF-8 text of at most 65,536 bytes, signed byte for byte
  (no trimming, no line-end or Unicode normalisation). Only a P2PQH address (`0x01`, [LOCK-2]) can sign:
  ```
  digest    = TaggedHash("LTR/message", magic ‖ message)        magic: the network's P2P magic (§6.1)
  signature = ML-DSA-65.Sign(sk, digest, ctx = "LATARIS/msg/v1")  hedged or deterministic, FIPS 204
  proof     = 0x01 (version) ‖ pk (1952) ‖ signature (3309)      5,262 bytes
  text      = base64 of proof (RFC 4648, standard alphabet, with padding; none at this length)
  ```
  The context is never `"LATARIS/tx/v1"` ([SIG-2]), so neither kind of signature is valid as the other. A
  verifier, given an address, a message and a text: refuses (an error, not "invalid") an address that is not
  P2PQH or not of its network, a message over the limit, and a text that is not base64 (surrounding
  whitespace ignored), not 5,262 bytes or not version 1; then answers **valid** exactly when
  `TaggedHash("LTR/p2pqh", pk)` equals the address's program and the signature verifies under that context
  over that digest. A valid proof shows that the key of the address signed the message on that network; it
  says nothing of who holds the key or when it signed. The proof contains the public key, which [LOCK-2]
  otherwise keeps hidden until the address's coins are spent. Readers refuse, on main, a wallet file
  ([WAL-3]) whose parameters are below `m = 19,456 KiB, t = 2` unless the operator allows weak parameters
  for that run. Vector: `testdata/wallet/message.json`, checked by `scripts/vectors/message_ref.py`.
- **[WAL-12]** Savings keys: P2SLH (`0x03`) and hybrid (`0x04`) locks (ADR 0016). SLH-DSA-SHA2-128s keys are
  derived from the [WAL-1] seed with the [WAL-2] tree (the same master key and hardened children) at purpose
  **205**:
  - path `m/205'/coin'/account'/chain'/index'`, `account = 3` for P2SLH and `2` for hybrid, `chain` and
    `coin` as in [WAL-2];
  - with `(k, c)` the 64-byte node at that path, the key is
    `SLH-DSA-SHA2-128s.KeyGen_internal(SK.seed = k[0..16], SK.prf = k[16..32], PK.seed = c[0..16])`
    (FIPS 205 §10.1); the rest of `k` and `c` is not used;
  - a hybrid lock pairs it with the ML-DSA-65 key of the [WAL-2] path `m/204'/coin'/2'/chain'/index'` (the same
    account, chain and index): program `TaggedHash("LTR/p2hyb", pk_ml ‖ pk_slh)`; a P2SLH program is
    `TaggedHash("LTR/p2slh", pk_slh)` ([LOCK-6], [LOCK-7]). Accounts 2 and 3 are apart from single-key
    addresses (account 0) and multisig (account 1, [WAL-7]).
  A wallet derives, watches and hands out savings keys only where `slh_dsa_activation` is set (regtest today;
  devnet and main refuse, saying why), and only from a mnemonic (a watch-only wallet has none). It keeps at
  least **5** unused savings keys per kind and chain beyond the highest used one, as [WAL-5] does with 20 (SLH
  key generation is slow), and finds savings coins on restore within that gap. Savings coins are kept out of
  the ordinary balance and out of automatic coin selection; they are spent when named, and the change of a
  spend that includes one goes to a hybrid change lock. Where savings are active, a savings lock has an
  address ([ADDR-1], ADR 0020: `rlt1y…` hybrid, `rlt1r…` P2SLH on regtest), and a wallet shows it with the
  lock's version, program and encoding; it pays another wallet's savings address with that kind's dust limit
  ([POL-3]: 6,000 units P2SLH, 10,000 hybrid). Where savings are not active, a wallet hands out no savings
  address and refuses to pay or label one, saying why. After an activation height above genesis it goes on
  refusing for a further wait (not consensus: 1,440 blocks on main, 2,880 on devnet), so that a savings output can
  fall below the height, where anyone may spend it, only in a reorganisation deeper than that; a savings coin it
  holds already is spendable from the height, its change going to an ordinary address during the wait. A PSLT's
  savings inputs are sized and signed by the rules of the next block ([LOCK-5]); a signer that follows no chain
  goes by the strictest rules its release schedules. The
  SLH-DSA half uses a new implementation (RustCrypto `slh-dsa` 0.2.0). Vectors: `testdata/wallet/slh_derivation.json`, written and checked (`--check`) by
  `scripts/vectors/slh_wallet_ref.py`, which recomputes every key with the pure-Python references
  (`wallet_ref.py`, `slhdsa_ref.py`, `mldsa_ref.py`) and no Rust code: an independent-implementation check,
  not a check of Rust output against itself.
- **[WAL-13]** Encrypted wallet database (optional, local; off unless asked for at creation or by
  `encryptwalletdb`). Only a wallet with a [WAL-3] file can have one; its key comes from the same password:
  ```
  header (meta "dbcrypt") = version u8 = 1 ‖ m_kib u32 ‖ t u32 ‖ p u32 ‖ salt (16) ‖ nonce (24) ‖ check (48)
  master = Argon2id(password, salt, m_kib, t, p) → 32 bytes        (a salt of its own, not the [WAL-3] one)
  k_seal = HMAC-SHA256(master, "lataris wallet.redb seal v1")
  k_id   = HMAC-SHA256(master, "lataris wallet.redb row id v1")
  check  = XChaCha20-Poly1305(k_seal, nonce, "lataris wallet.redb key check v1", aad = the header's first 29 bytes)
  row id = HMAC-SHA256(k_id, kind u8 ‖ key)                         kind: 1 meta, 2 key, 3 tx, 4 label, 5 savings,
                                                                    8 swap
  row    = nonce (24) ‖ XChaCha20-Poly1305(k_seal, nonce, kind u8 ‖ len u32 ‖ key ‖ len u32 ‖ value ‖ zeros,
                                           aad = "lataris wallet.redb row v1" ‖ row id)
  ```
  The plaintext of a row is padded with zeros to a multiple of 256 bytes; every row has a fresh random nonce.
  The database stores the header, never a key. Only these stay in plaintext: the meta records `version` (2 for
  an encrypted database, so a reader that does not know this rule refuses it), `network`, `kind` and `dbcrypt`;
  the SHA-256 of the `wallet.ltw` a new wallet was made with (table `creation`, read only to finish a creation
  that stopped); the synced block hashes by height (public chain data, which show the wallet's birth height and
  how far it synced); the number of rows and each row's padded size. Every address, public key, transaction, label,
  invoice, cursor, event and swap is a sealed row. A swap row (kind 8, docs/SWAPS.md) holds one swap's record
  under its 16-byte id, or the swap counter `n` (u32) under the key `counter`; a browser vault ([WAL-14])
  holds none, and 6 and 7 are its own kinds. A reader refuses a header whose check does not open (wrong
  password), the same cost limits and, on main, the same floor as [WAL-3], and a row that does not open
  under its id or whose id is not that of its kind and key. While the wallet is locked nothing of the database
  is in memory and nothing is written to it: the wallet does not sync, and catches up from its last recorded
  block after an unlock. A change of encryption or password writes a complete new database
  (`wallet.redb.new`) and renames it over the old one.
- **[WAL-14]** Browser vault (local; ADR 0021). A wallet with no file system keeps a [WAL-3] file and its
  database as rows its host stores (in a browser, IndexedDB), always sealed as in [WAL-13] but under a key
  kept inside the [WAL-3] file, so that one Argon2id run per unlock opens both:
  ```
  secrets.db_key = 32 random bytes, 64 hex digits in the [WAL-3] JSON   (absent from every native wallet file)
  k_seal = HMAC-SHA256(db_key, "lataris vault seal v1");  k_id = HMAC-SHA256(db_key, "lataris vault row id v1")
  plain "dbcrypt" = nonce (24) ‖ XChaCha20-Poly1305(k_seal, nonce, "lataris wallet.redb key check v1",
                                                    aad = "lataris vault key check v1" ‖ vault id (16))
  row id = HMAC-SHA256(k_id, kind u8 ‖ key)         kinds of [WAL-13], plus 6 block hash (key: height u32), 7 epoch
  row    = write epoch u64 ‖ nonce (24) ‖ XChaCha20-Poly1305(k_seal, nonce, the [WAL-13] padded plaintext,
                              aad = "lataris vault row v1" ‖ vault id ‖ row id ‖ write epoch u64)
  epoch row (kind 7, key "epoch") = epoch u64 ‖ acc (32), written by the commit it names
  acc    = Σ SHA-256(row id ‖ write epoch u64) mod 2^256 over every row but the epoch row (u64 limbs, little-endian)
  ```
  Only `version` (3), `network`, `kind` and `dbcrypt` stay in plaintext, under the host keys `plain/<name>`;
  block hashes are sealed rows too. Every commit is one epoch: its rows carry it, `acc` is updated for each
  row written or deleted, and the epoch row is rewritten in the same host transaction. A reader refuses a
  vault whose key check does not open under the file's key, a row that does not open under its id, vault
  and write epoch, a row written after the epoch the epoch row states, an epoch row not written by the
  epoch it states, a missing epoch row in a vault with rows, and any `acc` that differs from the one it
  recomputes: an older copy of a row, a deleted row or an injected row is refused. A copy of the whole vault
  from one moment is consistent and not detectable by the vault itself. A new password rewrites only the
  [WAL-3] file. While the wallet is locked nothing read from the rows is in memory.
- **[WAL-15]** Vaults (local; policy-tree outputs, `0x05`, [PT-TREE], LIP-2). A vault is a policy-tree
  output whose leaves ([PT-LEAF] version 0, one key each, `m = n = 1`) hold ML-DSA-65 keys derived from the
  [WAL-1] seed with the [WAL-2] tree at `m/204'/coin'/5'/chain'/index'`: chain **0** the owner's key, chain
  **1** a recovery key handed to someone else, chain **2** index 0 the memo key node ξ. Two kinds:
  ```
  locked    root = H_leaf(owner leaf: key_owner, relative 0, absolute = unlock height h)     1 ≤ h < 500,000,000
  recovery  root = B(H_leaf(owner leaf: key_owner, relative 0, absolute 0),
                     H_leaf(recovery leaf: key_recovery, relative = N blocks, absolute 0))   1 ≤ N ≤ 65,535
  ```
  The owner of a locked vault spends from the block after `h` ([TX-8], lock time ≥ `h`); the holder of the
  recovery key spends a coin confirmed at height `c` in block `c + N` or later ([TX-9], a height-based
  relative lock), and the owner at any time. Renewing pays the coins back to the same root, which restarts
  `N`. The funding transaction carries, in its one data-carrier output ([POL-2]), a 54-byte memo:
  ```
  k    = SHA-256("LTR/vaultmemokey" ‖ ξ)
  memo = 0x10 ‖ nonce (4) ‖ (index u32 ‖ kind u8 ‖ lock u32 ‖ recovery leaf hash (32)) ⊕ ks ‖ mac (8)
  ks   = SHA-256("LTR/vaultmemo" ‖ k ‖ nonce ‖ 0x00) ‖ SHA-256("LTR/vaultmemo" ‖ k ‖ nonce ‖ 0x01), first 41 bytes
  mac  = first 8 bytes of SHA-256("LTR/vaultmac" ‖ k ‖ memo[0..46] ‖ root)
  ```
  (integers little-endian; `kind` 0 locked, 1 recovery; the recovery leaf hash is zero for a locked vault).
  A wallet reads the memo of every transaction that spends one of its own coins, keeps the memo key so it can
  do so while locked, and accepts a memo only when its mac binds the root of a `0x05` output of the same
  transaction; a restore from the words therefore finds every vault this wallet funded, and the owner's key.
  A recovery key's public key does not fit in a memo, so for a recovery vault the wallet writes a **recovery
  sheet**: JSON with `format = "lataris-vault-sheet"`, `version = 1`, `network`, `kind`, `address`, `root`,
  `created_height`, `unlock_height` or `delay_blocks`, both leaves (base64 of their [PT-LEAF] bytes) and
  `checksum` = the first 20 bytes, hex, of SHA-256 over `format ‖ 0x00 ‖ version u64 ‖ network ‖ 0x00 ‖ kind ‖
  0x00 ‖ lock u32 ‖ created_height u32 ‖ owner leaf ‖ recovery leaf`. A reader refuses a sheet whose
  checksum, root, address, network or leaf shape does not match; it takes the first 8 bytes of the checksum alone,
  which earlier versions wrote, but never writes them, and says that the sheet has only those. The fingerprint of a
  recovery key, or of the owner's, is the first 20 bytes, hex, of the SHA-256 of the public key; people compare all 40
  digits of it, and of a checksum. A recovery key is given as text
  `ltrkey1.<network>.<index>.<base64url public key>.<check>`, the check the first 4 bytes of SHA-256 of the
  text before it, hex. A wallet makes a locked vault with `h` at most 15,779,520 blocks above its tip (30
  years of 1,440 blocks a day, 8 leap days included), never while it or its node is behind the chain, and no
  recovery vault with a recovery key of its own; it follows any vault whose memo or sheet it
  reads. Importing a sheet scans again from 1,440 blocks below its `created_height`, because the funding can
  confirm below that height when the blocks up to it are replaced; it is refused, with nothing undone, when the
  node no longer has that block, and when it reads more than 43,200 blocks again without the caller having named that
  first block. While blocks are read again, a vault's transaction that was in a block counts as confirmed at its old
  height until that height is read; the wallet keeps those under the meta key `treevault/reread` (the tip it had reached,
  u32 LE, then for each its id (32) and height, u32 LE), dropped once the tip is reached again. While it reads blocks
  again, or for the first time after a restore, it looks for spends of its vaults' coins in the mempool. Vault coins are kept out of the balances
  and out of coin selection. A spend of a vault leaves out coinbase outputs that have not matured ([BLK-10]),
  which anyone who mines a block can pay to a vault's address. The owner can replace ([POL-6]) every
  unconfirmed spend of the vault's confirmed coins, whatever else it spends and whatever is built on it, the holder of
  the recovery key only its own claims; what one replacement may not evict, or what would raise the price of the rest,
  waits for the next: claims are answered by the value of their coins, the largest first, and those that share a
  transaction built on them are weighed together, because a replacement pays for it once. A signer refuses
  ([WAL-4], no override) an output labelled change that pays a vault, its own included. Vaults are open on
  regtest and the testnet; on main every vault method is refused while the wallet's one switch
  (`treevault::VAULTS_ON_MAIN`) is off, and a wallet there neither derives the memo key nor reads memos (the
  key is derived at the first unlock after the switch is on). Once it holds the key, an HD wallet on main
  that had synced blocks without it scans for its vaults **once**, at a sync: it reads the memos of the
  transactions it keeps that spend its coins and, only if that finds a vault, reads again its synced blocks
  from `max(first synced height, 4,321)` (the first main block whose outputs can hold value) up to its tip,
  the blocks it syncs during the scan included (one can spend a vault coin the scan had not reached yet),
  keeping transactions that pay or spend a vault coin. The scan is recorded under the meta key `treevault/scan` (13
  bytes: state 0 under way or 1 done, then `from`, `next`, `end` as u32 LE, `next` and `end` 0 when done), committed
  with each block it reads so it resumes after a crash; a rollback to below `next` ends it; a wallet that holds the key
  before syncing any block records it done at once. A wallet never runs it twice, and never with the switch off.
- **[WAL-16]** Split recovery words (local). A wallet's [WAL-1] recovery words may be kept as sheets of
  SLIP-39 words (SatoshiLabs SLIP-0039, "Shamir's Secret-Sharing for Mnemonic Codes", with its English list
  of 1,024 words, SHA-256 `bcc4555340332d169718aed8bf31dd9d5248cb7da6e5d355140ef4f1e601eec3`). The shared
  master secret is the 32 bytes of BIP39 entropy of the words; combining the sheets gives them back, and so the
  same 24 words. A wallet makes one group (group threshold 1, group count 1) of `T` of `N` member shares,
  `2 ≤ T ≤ N ≤ 16`, with the extendable backup flag 1, iteration exponent 1 and an empty SLIP-39 passphrase:
  33 words a sheet. Random bytes are drawn from the generator of the words, in this order: the identifier (2
  bytes, big-endian, top bit cleared), the digest's random part, the `T − 2` random share values. A reader
  follows the whole specification (every check of "Combining the shares", any group layout, either flag
  value), restores a wallet only from a set whose secret is 32 bytes and whose iteration exponent is at most 4
  (any, by the command line's explicit `--allow-slow-sheets`), both checked before the encryption is undone,
  and refuses a set with fewer or more sheets than it needs, two sheets of one index, sheets of different
  sets, or a digest that does not match.
  The [WAL-1] passphrase is never part of a sheet. Sheets are as secret as the words: a wallet makes
  sheets for a browser only where it would show that browser the words (R-11); a browser may check sheets at
  any time, with the wallet password, and learns only whether they restore the wallet. Vectors: the official
  SLIP-39 vectors (`testdata/wallet/slip39_vectors.json`) and `testdata/wallet/split.json`.

## Node operations (non-consensus, local)

These rules describe what one node does for its own operator. Peers never see them, and nodes that differ
here still agree on every block.

- **[OPS-1]** Health summary (`gethealth`, `docs/RPC.md`). A node is in its **initial block download** while
  its tip's timestamp is more than 24 hours behind the node's clock, or its tip has less chain work than the
  network's minimum (`minimum_chain_work`); once it has left, it stays out until restart. It
  leaves when, at start or after any change of its tip, the tip is recent and has enough work, whether or not
  anything asked at that moment.
  `getblockchaininfo` reports the same. **Verification progress** is the tip's height divided by the best
  header's height (1 when both are 0), written with 4 decimals. A peer's **clock offset** is the time in its
  `version` ([P2P-2]) minus the node's clock when that message arrived; the node's offset is the median over
  outbound peers that finished the handshake (the upper middle value for an even count), none without such
  peers; inbound peers are left out because whoever connects chooses them. **Warnings**, each a stable code
  and a message, in this order: `fatal_error` (the node stopped on a failure it cannot go on from);
  `low_disk` (less than 1 GiB free for the node on the fullest of the filesystems its files are on: the data
  directory's, and that of every symbolic link inside it, such as `blocks/` moved to another disk); `network_inactive`
  (networking switched off) or else `no_peers` (no connection finished its handshake), only while the P2P
  service runs; `stale_tip` (the tip is more than 30 target spacings older than the node's clock);
  `clock_offset` (the node's clock offset is more than 10 minutes either way). Status: `error` with
  `fatal_error`, else `warning` with any warning, else `ok`. The metrics page carries the same facts.
- **[OPS-2]** Overlay-only presets. `--tor-only` stands for `--onlynet=onion` ([P2P-26]) with every
  connection made through the Tor SOCKS5 proxy: `--proxy`, else `--onion`, else `127.0.0.1:9050` ([P2P-21],
  [P2P-22]). `--i2p-only` stands for `--onlynet=i2p` with the I2P proxy: `--proxy`, else `--i2pproxy`, else
  `127.0.0.1:4447`. With either, the node opens no clearnet listener: it is outbound only unless given
  `--listen`, which opens the P2P listener on `--p2pbind` only when that is a loopback address (the default),
  for the Tor onion service or the I2P server tunnel to point at; with `--tor-only`, `--onionbind`'s loopback
  listener of [P2P-27] is also opened when given. `--externalip` with neither listener is refused at start: the
  name would lead nowhere. With either preset the node looks up no DNS seed and no host name ([P2P-23]
  answers would leave the machine outside the proxy), keeps only fixed seeds on the allowed network, and
  refuses to start when `--addnode` or `--connect` names a clearnet (IPv4 or IPv6) address; the `addnode`
  RPC refuses one ([P2P-26]). Each refuses to start with flags it would contradict: the other preset,
  `--onlynet`, `--dnsseed`, a `--p2pbind` that is not loopback; `--tor-only` also `--i2pproxy`; `--i2p-only`
  also `--onion` and `--onionbind`.
- **[OPS-3]** `--profile small`, for machines with 4–8 GB of memory (such as a Raspberry Pi 5). Each of these
  applies only where the operator did not give the setting (command line, environment or configuration
  file): `--maxconnections` 40 (default 125), `--maxmempool` 50 MvB (default 100), `--prune` 4,096 MiB
  (default off; not when `--txindex` or `--blockfilterindex` is on, whose indexes need every block) and a
  signature cache ([POL-10]) of 25,000 entries (default 100,000). Outbound connection counts are unchanged:
  fewer outbound peers would make the node easier to isolate. Measured peak memory: `docs/BENCHMARKS.md`.
- **[OPS-4]** Clock shift for tests. `--mocktime-offset <seconds>` (negative: back) adds the offset to every
  reading of the node's clock: block timestamps checked against it ([BLK-8]'s two-hour limit among them),
  templates, `version` messages, mempool times, `gethealth`. It is refused on main and devnet: the node does
  not start. For regtest clock-skew tests (`scripts/chaos.py` style); it is not a way to fix a wrong system
  clock.
