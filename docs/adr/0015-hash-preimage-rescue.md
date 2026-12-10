# ADR 0015: A hash-preimage rescue path for coins if ML-DSA fails
Status: **proposed** (2026-12-06); open questions 1 and 2 decided the same day (frozen; D = 1,440).
Review finding R-04. The rule stays **dormant**: nothing in
consensus changes now. What changes now is what makes the rule possible later (key derivation becomes
normative, vectors and an independent reference exist) and the decisions it needs are written down before
anyone is under pressure.

**Problem.** Every Lataris coin is locked by ML-DSA-65 ([LOCK-2], [LOCK-3]). If lattice cryptanalysis or an
implementation flaw ever lets an attacker forge ML-DSA signatures, the attacker can spend every output whose
public key is known: any address that was ever spent from or reused, and every address at the moment its
holder spends (the key is in the mempool, and full RBF lets the attacker outbid). A soft fork that simply
forbids ML-DSA spends would freeze everyone's coins. A soft fork that requires a new signature scheme would
need a way to prove who owns an old output without the broken signature.

**The fact this design uses.** A standard wallet's key is `ML-DSA-65.KeyGen_internal(ξ)`, and ξ is the 32-byte
leaf of hardened HMAC-SHA512 derivation from a BIP39 seed ([WAL-2]). The output commits to
`TaggedHash("LTR/p2pqh", pk)`. So the holder of a coin knows a value ξ with
`TaggedHash("LTR/p2pqh", KeyGen(ξ).pk) = program`, and producing such a ξ for a given program means finding a
preimage through SHAKE-256 (KeyGen) and SHA-256. A forger who can make ML-DSA signatures, or even recover
`sk` from `pk`, still does not learn ξ: `KeyGen` expands ξ through SHAKE-256 before any lattice arithmetic, and
`sk` contains only the expanded values. Knowledge of ξ is therefore a second, hash-based proof of ownership,
**for keys already revealed as well**, and it costs nothing until it is needed.

**Decision (proposed).** The full draft rule, in LIP form, is `docs/lips/draft-rescue.md`.
1. **Now, normative:** a Lataris key is defined by its ξ. Wallets MUST derive keys as [WAL-2] says and MUST NOT
   import or create keys from anything else (no raw secret-key import); a wallet that ever does must label
   those coins "cannot be rescued". The Lataris wallet already has no such import. Every cosigner key of a
   multisig ([WAL-7]) is derived the same way.
2. **Now, evidence (done):** `testdata/wallet/rescue.json` holds, for five keys of the BIP39 test mnemonic
   (receive and change, main and devnet, multisig account 1), ξ, `pk`, the program and the draft commitment.
   It is produced by the independent Python references alone (`scripts/vectors/rescue_ref.py`, using a
   plain-Python ML-DSA key generation, `mldsa_ref.public_key`, that agrees with all 25 NIST ACVP keyGen
   cases) and checked by the Rust wallet (`rescue_vectors_match_the_python_reference`) and by `check.sh`.
3. **Later, only by LIP and only on public evidence of a break** (for example a published forgery under a key
   chosen by someone else): the rescue rule of the draft below activates by height. Wallets would be updated
   long before; the draft fixes the format so that they can prepare.

**Draft rescue rule (not active; for the LIP).** Parameters are proposals.
- *Commit.* To spend output `o` (outpoint, 36 bytes) with the transaction whose txid is `t` (txids exclude
  witnesses, so `t` fixes inputs, outputs and amounts), the coin's holder first publishes
  `C = TaggedHash("LTR/rescue", ξ ‖ o ‖ t)` in a data-carrier output ([LOCK-1]) whose program is
  `"LTRR" ‖ C` (36 bytes), in any transaction (see open question 3 on who pays for it); one commitment per
  signing key of a multisig input.
- *Reveal.* After the commitment is at least **D** blocks deep (proposal: 1,440, one day of one-minute blocks),
  the spend of `o` carries ξ in a data-carrier output `"LTRX" ‖ input index ‖ key slot ‖ ξ` (41 bytes); the
  witness is unchanged, so the rule is a soft fork (an extra witness item would break [LOCK-2] for old nodes).
  It is valid only if `KeyGen(ξ).pk` is the signing key, which the existing rules already tie to the program,
  and `C` computed from `ξ`, `o` and the spend's own txid is in a block at least D deep.
- *Why it holds.* An attacker who sees ξ in the reveal can build its own `C'` for its own spend, but `C'` is D
  blocks younger than the holder's `C`; the holder's spend is eligible at once. Nodes relay, among conflicting
  reveal-spends of one output, the one whose commitment is older (a priority replacement rule, policy).
- *Residual risk.* Miners who censor the holder's reveal-spend for D blocks while mining the attacker's would
  win. D trades this against the holder's wait. Revealing ξ reveals that key's `sk` (it is single-use and
  hardened derivation hides its siblings); the coin's other keys are untouched.

**Open questions (to be decided before mainnet).**
1. **Coins whose ξ cannot be shown** (lost seed, or a key made outside [WAL-2]) after activation: frozen
   (recommended: no one, including an attacker, can move them; nothing is confiscated or reassigned), or still
   spendable by signature alone (the attacker takes them). This must be decided and published in `LAUNCH.md`
   before launch, so that it is never decided under pressure.
   **Decided (2026-12-06): frozen.** After activation, a version 1 or 2 output can be spent only
   with a valid rescue proof; nothing is confiscated or reassigned. Published in `LAUNCH.md`.
2. **D**, and whether the commitment window should also have an upper bound (a commitment older than some
   limit no longer counts), to keep the commitment index small.
   **Decided (2026-12-06): D = 1,440 blocks** (one day of one-minute blocks). The upper bound W
   stays a proposal (525,600 blocks in the LIP draft).
3. **Who pays for the commitment transaction.** Its inputs would themselves need rescuing. Options: post-quantum
   outputs of another kind (SLH-DSA, version 0x03, planned), a fee-sponsoring service, or miners including
   commitments in the coinbase for an out-of-band fee. The draft allows a commitment in any transaction.
4. **Migration before a break.** The better outcome is that coins move to hybrid ML-DSA ∧ SLH-DSA outputs
   (version 0x04, planned) while ML-DSA still holds; the rescue rule is for coins that did not move in time.

**Consequences.** No consensus code changes now. The derivation rule gains a MUST. A future rescue soft fork
needs no new wallet backups: the 24 words already hold every ξ. The rescue rule is documented as a proposal
only; the project must not describe Lataris coins as "rescuable" until the LIP is reviewed by an external
cryptographer and activated.
