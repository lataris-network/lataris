# LIP draft: atomic swaps between Lataris and Bitcoin
- **Number:** none yet (LIP numbers start at mainnet, `docs/LIP.md`)
- **Title:** Atomic swaps between Lataris and Bitcoin: hash time-locked contracts on both chains, signed terms, keys and memos that restore from the recovery words
- **Type:** wallet (no consensus change: it uses the policy-tree output of `draft-policy-tree.md`)
- **Status:** `Draft`. Implemented in `crates/ltr-swap` and `bins/ltr-maker`; Ethereum, USDC and USDT follow in a later revision. Not reviewed by anyone outside the project.
- **Created:** 2026-12-11

## Motivation
People want to move between LTR and BTC without an exchange holding either coin. A hash time-locked swap does
that: both coins are locked to the same SHA-256 hash; whoever reveals the preimage to take one coin gives the
other side what it needs to take the other; if anything stalls, each side takes its own coins back after a
timeout. Lataris has the lock it needs since the policy-tree output (version 0x05, leaf version 1 with a hash
lock). This LIP fixes everything else two independent implementations must agree on: the locks, the
messages, the timeouts, the keys, the memo, and how a wallet restores a swap from its 24 words.

## Specification
All integers are little-endian unless said otherwise. `TaggedHash(t, d) = SHA256(SHA256(t) ‖ SHA256(t) ‖ d)`.
The tags used: `LTR/swappre`, `LTR/swapmemo`, `LTR/swapterms` (and the policy tree's `LTR/ptleaf`,
`LTR/ptbranch`, `LTR/ptsig`).

### Roles and chains
The **taker** starts a swap and holds the secret `x`; `H = SHA256(x)`. The **maker** quotes and signs the terms.
C1 is the chain the taker locks on, C2 the maker's. Direction `sell_ltr_for_btc`: C1 = Lataris, C2 = Bitcoin.
Direction `sell_btc_for_ltr`: C1 = Bitcoin, C2 = Lataris.

### The locks
**Lataris:** a policy-tree output whose root is built from exactly three leaves. A lock is accepted only if its
root is rebuilt from all three; a hidden fourth leaf would be theft.
- Taker sells LTR: `B(L_T_refund[T1], B(L_M_claim[H], L_joint))`.
- Taker buys LTR: `B(L_T_claim[H], B(L_M_refund[T2], L_joint))`.

A refund leaf is version 0, one key, `absolute = T` (a Unix time), `relative = 0`. A claim leaf is version 1,
one key, no timelock, `hash_lock = H`. `L_joint` is version 0, 2-of-2, keys in the order taker, maker, no lock:
both sign it to end a swap early. The spending transaction carries one swap input.

**Bitcoin:** a P2WSH output of
```
OP_IF OP_SIZE 32 OP_EQUALVERIFY OP_SHA256 <H> OP_EQUALVERIFY <claim_pk>
OP_ELSE <T> OP_CHECKLOCKTIMEVERIFY OP_DROP <refund_pk>
OP_ENDIF OP_CHECKSIG
```
`32` is pushed as `0x01 0x20`; `T` as a minimal script number (a Unix time). Claim witness
`<sig> <x> <0x01> <script>`; refund witness `<sig> <> <script>` with `nLockTime = T` and `nSequence =
0xFFFFFFFD`. Signatures are DER, low S, `SIGHASH_ALL`, over the BIP143 hash. When the maker locks Bitcoin,
`claim_pk` is the taker's key and `refund_pk` the maker's, `T = T2`; when the taker locks Bitcoin, the reverse
and `T = T1`.

### Keys and secrets (from the [WAL-1] seed)
- Bitcoin: BIP32 with HMAC key `"Bitcoin seed"`, BIP84 account 7': deposit `m/84'/c'/7'/0/n` (P2WPKH),
  HTLC key `m/84'/c'/7'/1/n`; `c` = 0 on main, 1 on every test network.
- Lataris leaf key: `m/204'/coin'/4'/0'/n'` ([WAL-2]).
- Secrets: `ξ_j = m/206'/coin'/n'/j'` ([WAL-2] derivation); `x = TaggedHash("LTR/swappre", ξ_2)`,
  `k_memo = ξ_3`. `x` is never a key-generation seed.
- A maker's identity key: ML-DSA-65 from `ξ(m/207'/coin'/0')`.
- `n` is one counter for both chains. Before using `n` the wallet checks that its deposit address has no
  history and no memo of its own rebuilds a lock with `H_n`.

The engine never spends a deposit address that has no swap record or decryptable memo. A restore counts only
indices that are funded or named by a memo toward the gap limit, and stops after 20 in a row with neither.

### The memo (78 bytes)
```
memo = 0x01 ‖ nonce[4] ‖ (T1 u32 ‖ T2 u32 ‖ sibling[32] ‖ maker_btc_pk[33]) ⊕ ks
ks   = first 73 bytes of TaggedHash("LTR/swapmemo", k_memo ‖ H ‖ nonce ‖ ctr) for ctr = 0, 1, 2 (one byte)
```
`sibling` is the hash the taker's leaf needs to reach the Lataris root. The taker writes the memo next to its
own lock: a Lataris data carrier, or a Bitcoin `OP_RETURN OP_PUSHDATA1 78 <memo>` (81 script bytes). The nonce
is random. A memo counts only if its fields rebuild the lock beside it.

### Messages (HTTPS, JSON, to the maker directly)
`GET /v1/info`, `POST /v1/quote {direction, amount_c1}`, `POST /v1/accept {quote, hash_lock, taker_ltr_pk,
taker_btc_pk}`, `GET /v1/swap/{id}`, `POST /v1/abort {swap_id, prepared}`. A quote (type byte `Q`) and terms
(type byte `T`) have a canonical binary encoding (version 1, fixed-width little-endian fields, keys raw, the
Bitcoin script length-prefixed by one byte) and are signed with ML-DSA-65 over
`TaggedHash("LTR/swapterms", genesis ‖ bytes)`, context `"LATARIS/swap/v1"`, where `genesis` is the Lataris
network's genesis hash. A quote is valid 60 seconds. Terms carry the swap id, both networks, the direction,
both amounts, `H`, `T1`, `T2`, `fund_by`, `lock_by`, the confirmations each side waits for, all four keys, the
Lataris root and the Bitcoin `script_pubkey`. The taker rebuilds both locks before storing the terms.

The maker co-signs the joint leaf (`/v1/abort`) only while it has not locked, and stores that it never will
before the signature leaves.

### Timeouts
`T_c = MTP_c(tip) + D_c` for chain c, taken by the maker at acceptance from its view of each chain. A refund on
chain c opens when the chain's own median time past exceeds `T_c`.

| Taker sells → buys | D1 (C1) | M | D2 (C2) | R |
|---|---|---|---|---|
| LTR → BTC | 12 h | 6 h | 6 h | 3 h |
| BTC → LTR | 12 h | 8 h | 4 h | 1 h |

Confirmations: Lataris testnet 10, Bitcoin signet 2, regtest 1 each; main (refused until a legal opinion):
Lataris 60, Bitcoin 6. Freshness X: a Lataris tip older than 20 blocks of wall-clock time, a Bitcoin tip
older than 2 hours, is stale.

Each check reads every chain through its sources; a time-left check uses the greater MTP, "is the refund
open" the lesser.
- **I1**, before the taker funds: both tips fresh, `fund_by` not passed, `T_c − MTP_c ≥ D_c − 15 min` on both.
- **I2**, before the maker locks: both tips fresh, `lock_by` not passed, `(T1 − MTP1,max) − (T2 − MTP2,min)
  ≥ M − 30 min`, `T2 − MTP2,max ≥ R + 30 min`.
- **I3**, before the taker reveals: C2's tip fresh and agreed, `T2 − MTP2,max ≥ R`. Otherwise it never
  reveals and refunds at T1.
- **I4**: the maker claims C1 as soon as `x` appears (mempool or chain), Bitcoin at the 1-block estimate × 1.5.

### Chain access
Bitcoin through the user's own `bitcoind`, or at least two independent Esplora operators. A lock is a fact
when two sources show the same outpoint, amount and script, each with a Merkle proof to a header whose hash
meets its own `bits` within the network's proof-of-work limit; tips may differ by at most 2 blocks and
30 minutes. A preimage proves itself (`SHA256(x) = H`): one source showing it is enough to claim.

### Refunds and fee bumping (Bitcoin)
At funding the locker pre-signs a refund ladder at 1×, 2×, 4× and 8× the fee estimate, each capped at 20 % of
the swap value. Once the refund opens, a wallet that can sign sends a refund at the current estimate and
replaces it at twice the fee after two blocks unconfirmed (BIP125), up to the cap; then a child spends the
refund's output (CPFP). A locked wallet sends the highest pre-signed rung.

### Restore
For each `n`: decrypt every memo of the wallet's Lataris transactions and of the transactions of deposit
address `n`; a memo counts if the taker's leaf and `sibling` rebuild a tree output of that transaction, or the
HTLC built from `H_n`, `T1` and `maker_btc_pk` is a P2WSH output of it. The restored swap continues from what
the chains show: claimed, refunded, or still open (a maker lock not seen at restore is not looked for, so
that swap refunds at T1).

## Rationale
- The taker holds the secret, so the party that moves first cannot be robbed by a maker that never locks:
  without the maker's lock the taker never reveals and refunds at T1, or earlier through the joint leaf.
- Timeouts come from each chain's own median time past, so device clocks never decide a refund, and the
  Bitcoin block-interval lag cancels out of M (design review, 2026-12-11).
- Separate swap accounts keep swap coins out of the everyday wallet and its gap limit.
- No relay: the app talks to makers directly; makers are found through a signed static list.

## Compatibility
No consensus change. Older wallets do not see swap addresses (account 7' is not scanned by default).

## Test vectors
BIP32 vectors 1 and 2 and BIP84's first addresses; BIP143's native P2WPKH sighash; the HTLC byte layout; the
memo keystream; the canonical terms encoding round trip. The engine is tested against in-memory chains for
every failure case, and end to end against `bitcoind` 32.1 regtest and `latarisd` regtest.

## Security considerations
- A lying chain source: two independent sources and proofs reduce it; the user's own node removes it.
- The free option: the taker can wait from the maker's lock to `T2 − R`; bounded by the 60-second quote,
  `fund_by`, per-swap maximums and spreads. Griefing a maker ties up the attacker's capital for D1; makers cap
  concurrency, reservations and daily volume.
- A claim stuck in the mempool past `T2` lets the maker refund and still claim C1 with `x`: claims are bumped
  (RBF), the app keeps a "keep open" notice while claiming.
- Each maker sees the app's IP address, amounts and hashes.
- Main networks are refused in code until a legal opinion is recorded in the build.

## Reference implementation
`crates/ltr-swap` (engine, Bitcoin side, quorum, restore), `bins/ltr-maker` (maker kit), `docs/SWAPS.md`,
`docs/MAKER.md`.

## Deployment
Wallet software only. It runs where the policy tree is active: regtest now, the public testnet at its
activation height. Main waits for the legal opinion and the audit.
