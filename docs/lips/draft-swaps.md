# LIP draft: atomic swaps between Lataris and Bitcoin
- **Number:** none yet (LIP numbers start at mainnet, `docs/LIP.md`)
- **Title:** Atomic swaps between Lataris and Bitcoin: hash time-locked contracts on both chains, signed terms, keys and memos that restore from the recovery words
- **Type:** wallet (no consensus change: it uses the policy-tree output of LIP-2, `lip-0002-policy-tree.md`)
- **Status:** `Draft`. Implemented in `crates/ltr-swap` and `bins/ltr-maker`; the Ethereum revision (ETH, USDC, USDT) in `contracts/evm`, `crates/ltr-swap/src/eth` and the same kit.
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

## Ethereum revision: LTR ↔ ETH, USDC, USDT
Everything above applies, with Ethereum in place of Bitcoin, except as follows.

**The lock.** `SwapLock` (`contracts/evm/src/SwapLock.sol`, Solidity 0.8.28): no owner, upgrade, fee or
pause; an immutable allowlist of at most three tokens (`address(0)` is ETH) with immutable per-lock and
total caps; state `status[id]` (None, Locked, Claimed, Refunded), `owed[recipient][token]`,
`locked[token]`.
```
id = keccak256(abi.encode(block.chainid, address(this), token, amount, recipient, refundTo,
                          hashlock, timelock, keccak256(memo)))
lock(token, amount, recipient, refundTo, hashlock, timelock, memo)        payable
claim(token, amount, recipient, refundTo, hashlock, timelock, memoHash, preimage)
refund(token, amount, recipient, refundTo, hashlock, timelock, memoHash)  from block.timestamp ≥ timelock
release(…)  recipient only: back to refundTo        withdraw(token, to): what a failed payment credited
event Locked(id indexed, hashlock indexed, recipient indexed, token, amount, refundTo, timelock, memo)
event Claimed(id indexed, preimage)   Refunded(id indexed)   Released(id indexed)
```
`lock` refuses a token not on the list, a zero amount or address, a memo above 128 bytes, a timelock
before `now + 1 h` or after `now + 30 days`, an amount above the caps, an existing id, a wrong
`msg.value`, and a token whose balance does not grow by exactly `amount` (fee on transfer). `claim` needs
`sha256(preimage) = hashlock` and pays the recipient; `refund` pays `refundTo`. Payments carry at most
50,000 gas (ETH) or 100,000 (tokens); one that fails is credited to `owed` and withdrawn later. A
wallet pins the chain id, the address and the runtime code hash of the deployment; new caps mean a new
deployment and a new pin.

**Pairs and timeouts.** Directions `sell_ltr` (C1 = Lataris, C2 = Ethereum) and `buy_ltr` (C1 =
Ethereum, C2 = Lataris), each with ETH, USDC (testnet: Circle's Sepolia token) or USDT (main only). The
Lataris lock is the same three-leaf tree. When the taker locks on Ethereum: `recipient` = the maker's
address, `refundTo` = the taker's swap address, `timelock = T1`, `memo` = the memo below. When the maker
locks: `recipient` = the taker's swap address, `refundTo` = the maker's address, `timelock = T2`, an empty
memo. D1 7 h, M 4 h, D2 3 h, R 1 h in both directions. Ethereum's time is the latest block's timestamp:
`T_c = timestamp(tip) + D_c`, and its refund opens when the lesser source's latest timestamp passes it.
Freshness X: 5 minutes. K: the `finalized` block on main, 6 blocks on Sepolia, 2 on a local chain.

**Keys.** `m/44'/60'/7'/0/n` (BIP32 from the [WAL-1] seed, BIP44 coin 60) is swap `n`'s key and its
Ethereum address; claims and refunds pay there, and it pays its own gas. A maker uses index 0 of its own
seed as its inventory address. `n` is one counter for every chain.

**Memo.** Version `0x02`, the same keystream as above:
`0x02 ‖ nonce[4] ‖ (T1 u32 ‖ T2 u32 ‖ sibling[32] ‖ asset u8 ‖ maker_eth[20] ‖ 0[12]) ⊕ ks`, asset 0 ETH,
1 USDC, 2 USDT. A Bitcoin-pair restore reads only version `0x01`.

**Messages.** `GET /v1/evm/info`, `POST /v1/evm/quote {pair, amount_c1}`, `POST /v1/evm/accept {quote,
hash_lock, taker_ltr_pk, taker_eth}`, `GET /v1/evm/swap/{id}`; amounts are decimal strings. A quote has
type byte `q` and terms `t` (version 1, little-endian, amounts as 16 bytes): id, Lataris network, chain id,
contract, direction, asset, then (terms) token, both amounts, `H`, `T1`, `T2`, `fund_by`, `lock_by`, both
confirmation counts, both Lataris keys, both Ethereum addresses, the Lataris root. Signatures as above.

**Gas.** Before funding C1, the taker's swap address must hold what its later transactions need: the
claim's gas (estimate × 3) when it buys ETH or a token; the amount and the gas of approval, lock and refund
(× 3) when it sells them.

**Chain access.** At least two independent JSON-RPC operators. Every operator must be on the chain and
serve the pinned code. A lock is a fact when two operators show the identical `Locked` event, its id
rebuilds from its fields and memo, its block is canonical on both and they agree on its status; decisions
read at the decisive height with the same block hash on every operator; tips differ by at most 2 blocks and
30 minutes. Every claim is simulated on every operator first. One operator showing `x` in a `Claimed` event
with `sha256(x) = H` is enough to claim.

**Restore.** For each `n`: the wallet's Lataris carriers of version `0x02` whose taker refund leaf and
sibling rebuild a tree output (the taker sold LTR; the maker's lock is then the one of `H_n` paying swap
address `n` from the memo's maker address at T2 with an empty memo); and every `Locked` event of `H_n` whose
`refundTo` is swap address `n` and whose memo opens with matching T1, asset and maker (the taker sold ETH
or a token). A copied lock with a bogus memo is ignored.

**Main.** Refused in code until a legal opinion is recorded in the build.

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
Ethereum revision: anvil's mnemonic at `m/44'/60'/7'/0/0` is `0xAF4311d557fBC876059e39306ec1f3343753df29`;
an EIP-1559 transaction equal to `cast mktx`'s bytes; a lock id equal to `cast keccak` of the encoding
above; the function selectors and event topics. BIP32 vectors 1 and 2 and BIP84's first addresses; BIP143's native P2WPKH sighash; the HTLC byte layout; the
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
- Ethereum: a dollar token's issuer can freeze or blacklist the contract or a party, or upgrade the token;
  the immutable caps bound what that can strand, and a credited payment can be withdrawn to another
  address. A bug in `SwapLock` would hit every lock: the contract stays minimal and is tested with fuzz and
  invariants.

## Reference implementation
`crates/ltr-swap` (engine, Bitcoin side, quorum, restore), `crates/ltr-swap/src/eth` and
`contracts/evm` (the Ethereum revision), `bins/ltr-maker` (maker kit), `docs/SWAPS.md`, `docs/MAKER.md`.

## Deployment
Wallet software only. It runs where the policy tree is active: every network, from genesis. On main the
swap engine also needs a legal-opinion reference recorded in the build (`LTR_SWAP_LEGAL_OPINION_REF`,
`docs/SWAPS.md`).
