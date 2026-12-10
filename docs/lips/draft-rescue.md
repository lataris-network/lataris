# LIP draft: hash-preimage rescue of standard coins
- **Number:** none yet (LIP numbers start at mainnet, docs/LIP.md)
- **Title:** Hash-preimage rescue of standard coins after an ML-DSA break
- **Type:** consensus (soft fork), with wallet and policy parts
- **Status:** `Draft`. Not reviewed by an external cryptographer. Two parameters are decided (ADR 0015):
  `D` = 1,440 blocks, and coins whose ξ cannot be shown are frozen after activation. `W` and the rest are
  proposals. Nothing here is a rule of Lataris.
- **Created:** 2026-12-06 (review finding R-04; ADR 0015)

## Motivation
All coins are locked by ML-DSA-65 ([LOCK-2], [LOCK-3]). If ML-DSA signatures can ever be forged for a known
public key, every output whose key is known (reused addresses, and every output at the moment it is spent) can
be taken. Forbidding ML-DSA spends would freeze every coin. Holders need a second proof of ownership that a
signature break does not give the attacker. [WAL-2] (normative since ADR 0015) gives one: each key is
`ML-DSA-65.KeyGen_internal(ξ)` for a 32-byte ξ derived from the holder's seed, and the output commits to
`TaggedHash("LTR/p2pqh", pk)`. ξ is not part of the public key or the signature, and `KeyGen` expands it through
SHAKE-256, so forging signatures, or even recovering the secret key, does not reveal it.

## Specification (draft text for SPEC §6; not active)
Let `H` be the activation height, `D` the commitment depth (1,440 blocks, decided) and `W` the commitment
window (proposal: 525,600 blocks, about a year). From height `H`, for inputs spending version 1 (P2PQH) and
version 2 (P2PQMS) outputs:
- **[RESCUE-1] Commitment.** A *rescue commitment* is a data-carrier output ([LOCK-1]) whose program is
  `"LTRR" ‖ C` (36 bytes). Nodes keep an index from `C` to the height of the first block that contains it.
- **[RESCUE-2] Reveal.** The spending transaction carries, for each such input `i` and each key `j` that
  signs it (`j = 0` for P2PQH; the policy slot for P2PQMS), a *reveal* data-carrier output whose program is
  `"LTRX" ‖ u32le(i) ‖ u8(j) ‖ ξ` (41 bytes, within the 80-byte program limit). The witness is unchanged.
- **[RESCUE-3] Validity.** Each such input is valid only if, in addition to [LOCK-2] or [LOCK-3]:
  1. for every key that signs it there is exactly one reveal output for `(i, j)`, and `KeyGen(ξ).pk` is that
     key (P2PQH: the witness `pk`, whose hash is already checked against the program; P2PQMS: `pk_j` of the
     policy, whose `s_j` is non-empty);
  2. `C = TaggedHash("LTR/rescue", ξ ‖ outpoint ‖ txid)`, where `outpoint` is the spent output's 36-byte
     encoding and `txid` is the spending transaction's id ([TX-1]), is in the index at height `h_C` with
     `D ≤ height − h_C ≤ W` (for P2PQMS, one commitment per signing key).
  The txid covers the reveal outputs, so a commitment binds the exact spend, ξ included; the holder computes
  the txid first, then `C`.
- **[RESCUE-4] Soft fork.** Reveal and commitment outputs are ordinary data carriers ([LOCK-1]) and the
  witness is unchanged, so every transaction valid under these rules is valid to nodes that do not know them.

## Rationale
- **Commit, wait, reveal** (a known pattern for proving knowledge of a hash preimage without a signature, and later work on
  rescuing hash-derived keys): a reveal
  alone would let anyone who reads ξ from the mempool spend first; a commitment bound to one txid, buried `D`
  blocks before the reveal, means an attacker who learns ξ from a reveal is `D` blocks too late.
- **ξ, not the secret key:** the secret key is what a break may give away; ξ sits a hash function earlier.
- **txid, not wtxid,** in the commitment: the witness that carries ξ cannot be committed to in advance.
- **Alternatives rejected:** freezing all ML-DSA outputs (confiscatory in effect); a trusted list of holders
  (an admin key); requiring migration before a deadline only (coins of the inattentive are lost to the
  attacker). Migration to hybrid outputs (planned versions 0x03 and 0x04) remains the first defence.

## Compatibility
A soft fork ([RESCUE-4]): it only adds conditions to spends of version 1 and 2 outputs. Old nodes see the
commitments and reveals as data carriers, which they already accept, and keep following the chain. Before
activation, nodes would relay reveal and commitment outputs as standard (today one data carrier per
transaction may be the policy limit; that policy would change with the release that carries the rule).
An earlier draft put ξ in an extra witness item; [LOCK-2] requires exactly two items, so that would have been
a hard fork, and it was dropped.

## Test vectors
`testdata/wallet/rescue.json` (ξ, `pk`, program, `C` and the carrier program for five keys of the BIP39 test
mnemonic), produced by `scripts/vectors/rescue_ref.py` from the plain-Python references (ML-DSA key
generation checked against the 25 NIST ACVP keyGen cases) and checked by the Rust wallet. Valid and invalid
spends (wrong ξ, commitment too young or too old, commitment for another txid, a multisig with a ξ missing)
are to be added with the reference implementation.

## Security considerations
- **Size:** a rescued P2PQH input adds a 41-byte reveal output and needs a 36-byte commitment output
  earlier, small beside its 5,261-byte witness.
- **Censorship:** miners who withhold the holder's reveal for `D` blocks while mining an attacker's own
  commit-and-reveal win the race; `D` trades this against the holder's wait.
- **Commitment spam:** commitments are ordinary outputs paying the fee rate; the index costs 32 bytes plus a
  height per commitment for at most `W` blocks.
- **Revealing ξ** reveals that one key (its secret key follows from ξ); hardened derivation keeps sibling keys
  and the seed hidden.
- **Lost ξ:** coins whose holder cannot show ξ (lost seed, or a key made outside [WAL-2]) cannot be spent after
  activation: they are frozen, not confiscated or reassigned (decided in ADR 0015, published in
  `LAUNCH.md`). The alternative, leaving them spendable by signature alone, would hand them to the attacker.
- **Funding the commitment:** the commitment transaction's own inputs need rescuing too; see ADR 0015,
  open question 3.

## Reference implementation
None yet. The vectors (`testdata/wallet/rescue.json`) and the key-generation reference
(`scripts/vectors/rescue_ref.py`) exist.

## Deployment
Only on public evidence of a break (for example a forgery under a key chosen by someone else), at a height
announced with node software released well before, after review by external cryptographers. The draft exists
now so that wallets keep every key derivable and the decision is never made under pressure.
