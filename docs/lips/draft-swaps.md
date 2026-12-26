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
- Secrets: `ξ_j = m/206'/coin'/n'/j'` ([WAL-2] derivation); `x = TaggedHash("LTR/swappre", ξ_2)` for a Bitcoin
  pair and `TaggedHash("LTR/swappre", ξ_4)` for an Ethereum pair, `k_memo = ξ_3`. `x` is never a key-generation
  seed. (The first Ethereum-pair swaps, on test networks only, used `ξ_2`: a restore there tries both.)
- A maker's identity key: ML-DSA-65 from `ξ(m/207'/coin'/0')`.
- `n` is one counter for both chains, and a start reads only its own chain. A wallet restored from its words can
  so use an `n` on Bitcoin that it used on Ethereum before, or the reverse; as each chain has its own `ξ_j`, the
  two swaps still have different secrets, whether a restore has ended or not. Before using `n` the wallet checks
  that its deposit address has no history and no memo of its own rebuilds a lock with `H_n`. A transaction counts
  as history when two sources list it, or when the one that lists it proves it: it pays the address and has a
  Merkle proof to a header. If the sources do not share the proof's block, `n` is passed over too. What proves
  nothing does not keep `n` from use for ever ("Chain reading": three indices are passed over).

The engine never spends a deposit address that has no swap record or decryptable memo. A restore counts only
indices that are funded or named by a memo toward the gap limit, and stops after 100 in a row with neither. A
transaction only one source lists, without a proof to a block the sources share, is read (its memo may be the
wallet's) but does not hold the gap open. So that a restore gets to every swap, a wallet leaves at most 50 indices in
a row without a trace on the chain of the swap it starts: those of starts that failed or were never paid, those
passed over, and those the other chain's swaps took. A start further on is refused. It names the wallet's own swap
address at the last index in reach: once that has received a payment, of any amount, the count begins again there.
The coins stay at that address, whose key comes from the words. A restore of a wallet without swaps asks each
Bitcoin server for 100 address histories, and each Ethereum operator for the nonce and balance of 100 addresses; the
contract's logs are searched only for an address that sent something, or an index a Lataris memo names.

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
network's genesis hash. A quote is valid 60 seconds, which the maker checks when it is accepted and again just before it signs the terms. Terms carry the swap id, both networks, the direction,
both amounts, `H`, `T1`, `T2`, `fund_by`, `lock_by`, the confirmations each side waits for, all four keys, the
Lataris root and the Bitcoin `script_pubkey`. The taker rebuilds both locks before storing the terms.

The maker co-signs the joint leaf (`/v1/abort`) only while it has not locked, and stores that it never will
before the signature leaves. For a swap accepted before a gap in its running (below) its record does not say whether it
has locked. It never locks before C1 has the agreed confirmations, so it co-signs only if blocks of after the gap showed
C1 with fewer, or not at all; it looks as soon as it runs again and stores what it saw. Otherwise it refuses, and the
taker refunds at T1.

A maker's record that names no lock proves nothing: the records may be an older copy. So a maker locks only if its
lock's address was never paid (on Ethereum: no operator knows the lock's id), and co-signs the joint leaf only then.
What no chain shows, a lock not yet seen or a joint leaf that it co-signed, only time tells: with its records the maker
keeps when its service last ran, and after a gap of more than 5 minutes it never locks for a swap accepted before the
gap. It takes the later one of its clock and Lataris' median time past (which is 5 to 10 minutes behind, so with a slow
clock a gap of up to 15 minutes can look like none), and tells what was accepted before by the order of its swaps, not
by a time. It accepts nothing while a gap is not noted yet.

It ends a swap without a lock of its own at once only if the taker's lock was never paid either. Otherwise it goes
on reading both locks without locking: it claims C1 with an `x` shown at its own lock, takes
back after T2 what is unspent there, and ends once C1 is claimed, or after T1 when C1 is settled and nothing of its own
is left. It funds its lock only after the taker's, so a swap whose C1 was never paid holds nothing of the maker's. A
source that fails, disagrees or is behind is never read as "never paid", nor, for a swap from before a gap, is a chain
whose median time past is not later than the end of the gap: a node put back together with the records shows an old view
as its tip (docs/MAKER.md, "Keys and backups"). Two makers never run on copies of the same records: neither knows what
the other does. To the taker such a swap is `abandoned`.

### Timeouts
`T_c = MTP_c(tip) + D_c` for chain c, taken by the maker at acceptance from its view of each chain. A refund on
chain c opens when the chain's own median time past exceeds `T_c`.

| Taker sells → buys | D1 (C1) | M | D2 (C2) | R |
|---|---|---|---|---|
| LTR → BTC | 12 h | 6 h | 6 h | 3 h |
| BTC → LTR | 12 h | 8 h | 4 h | 1 h |

These hold with `fund_by` 10 minutes and `lock_by` 30 minutes after acceptance, the test networks' deadlines. On main
the maker waits for K confirmations of the taker's lock for `W = 4 · K1 · θ1` after `fund_by` (θ the chain's block
interval: Lataris 60 s, Bitcoin 600 s, Ethereum's `finalized` 64 × 12 s), `fund_by` is 10 minutes (2 hours when the
taker sells BTC, whose deposit must confirm first), `lock_by = fund_by + W`, and D1 and D2 both grow by
`lock_by − 30 min`; M and R are unchanged. With Bitcoin on either side D1 grows by 1 h 30 min more, and I1's
drift allowance is 1 h 30 min (Bitcoin's median time past lags its tip by an amount that differs at each read).
LTR → BTC: `lock_by` 4 h 10 min, D1 17 h 10 min, D2 9 h 40 min; BTC → LTR: `lock_by` 6 h, D1 19 h, D2 9 h 30 min. The taker refuses `lock_by − fund_by < W`, and later `fund_by` or
`lock_by` than these.

Confirmations: Lataris testnet 10, Bitcoin signet 2, regtest 1 each; main: Lataris 60, Bitcoin 6. Freshness X: a Lataris tip older than 20 blocks of wall-clock time, a Bitcoin tip
older than 2 hours, is stale.

Each check reads every chain through its sources; a time-left check uses the greater MTP, "is the refund
open" the lesser.
- **I1**, before the taker funds: both tips fresh, `fund_by` not passed, `T_c − MTP_c ≥ D_c − (F + δ)` on both,
  F the time to fund and δ the drift allowed (5 min; 1 h 30 min on main with Bitcoin): 15 min on the test networks.
- **I2**, before the maker locks: both tips fresh, `lock_by` not passed, `(T1 − MTP1,max) − (T2 − MTP2,min)
  ≥ M − 30 min`, `T2 − MTP2,max ≥ R + 30 min`.
- **I3**, before the taker reveals: C2's tip fresh and agreed, `T2 − MTP2,max ≥ R`. Otherwise it never
  reveals and refunds at T1.
- **I4**: the maker claims C1 as soon as `x` appears (mempool or chain), Bitcoin at the 1-block estimate × 1.5.

### Chain access
Bitcoin through the user's own `bitcoind`, or at least two independent Esplora operators. A lock is a fact
when two sources show the same outpoint, amount and script, each with a Merkle proof to a header whose hash
meets its own `bits`, no easier than the network's work floor; tips may differ by at most 2 blocks and
30 minutes. A confirmed lock is also a fact on one source's proof when two sources show the proof's block, and
each block counted above it, at the same heights (Security considerations, "Chain reading"). A branch through a
node that reads as a 64-byte transaction is no proof: a transaction made that way could stand in a block for the
branch to one that is in none. Its confirmations count only through linked headers: from the proof's block up to K blocks (or
the source's tip), each header naming the one below and meeting its own `bits` and the floor. The floor on
main is a target 16 times easier than block 840,000's (2024-04-20, difficulty about 86.39 × 10¹²), so a fake
confirmation costs a sixteenth of a real block of that time (about 2.3 × 10²² hashes) instead of the 2³² hashes
the network's limit allowed: faking a lock K = 6 deep costs about 1.4 × 10²³ hashes, the work behind about
1.2 BTC of block subsidy at 2024 rates, instead of 6 × 2³². What remains is trust that the two servers do not
spend that, and that they show the chain the network follows (they could still hide a lock or a spend: that
stops a swap, which then refunds). On testnet and signet the floor is the network's own limit (testnet allows
difficulty-1 blocks, signet blocks carry almost no work and their signatures are not checked), so there the
header chain proves only that the servers linked K headers at minimum work: trust rests on the servers. The
user's own `bitcoind` validates every header itself, and it must answer for the swap's network before
anything is read from it. Blocks are read from it raw (`getblock <hash> 0`) and decoded by the wallet: a block
weighs at most 4,000,000 units, so it is at most 4 MB, 8 MB as hex. Whatever a valid block may hold is read: counts and
lengths have no limits of their own, and witnesses are passed over but for the spend that is looked for. A transaction
that could not be read, such as one with a hundred thousand witness items, would hide a claim in the same block. Its
mempool is read in batches of 64 transactions, each once, of at most 400,000 units; answers of up to 64 MiB are read. If
the chain is reorganised while its blocks are read or since the mempool was listed, the answer is an error, not
"nothing there".
A tip's time and median time past are computed from its last 11 headers, checked the same way, and the sources
must have the same block two under the lowest tip.
A preimage proves itself (`SHA256(x) = H`): one source showing it is enough to claim, whatever spend of the
lock the other sources show.

A claim and a refund are final at the same depth, the one a lock needs on that chain before it is claimed (K, or what
the terms ask for if that is more; on Ethereum, the decisive block): a shallower reorganisation could put the other
side's spend in its place, a refund in that of a claim, or a late claim, which reveals `x`, in that of a refund. The
spend of the lock decides, with `x` or without, not the id of the version sent last: an earlier version may be the one
that is mined. Until then the swap stays in `Claiming` or `Refunding`, and the maker keeps looking for `x`. A spend that
a source names and does not show, or that is known to exist and is not found, is an error, never "unspent".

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
that swap refunds at T1). The memo does not hold the agreed amounts, so a taker's restored swap reveals `x` only
for an amount the user confirmed (Security considerations, "Chain reading").

### Once `x` is public
A taker's swap does not end because the maker claimed C1 with `x`. Once any source shows `x` in a spend of C1 or C2
(`SHA256(x) = H` proves it), the taker claims C2 at once: I3, the confirmations and the user's word on the amount only
keep `x` from being revealed for too little, and there is nothing left to reveal. This holds after T2, against a refund
that is not mined, for any amount that pays for its own claim, and for an output that a single source shows (a claim
of one that is not there fails).

`x` counts as public, too, from the moment the taker's own first claim may have reached a server, in a mempool or not:
the maker can have `x` from there. The claim is stored before its first byte leaves, and a stored claim counts as sent.
It is taken back only if each server that it was given to failed, for certain, before a byte of it left: no address for
the server's name, no connection, no TLS. A timeout is not that, nor is any answer, a refusal included. Then `x` is as
private as before, and the next claim goes out only after all checks once more; if they fail for good, because less
than R is left before T2, the taker never reveals and refunds at T1.

### How a swap goes on and ends
Each side reads where its own lock and the other side's stand: open; spent with `x` or without, in the mempool, in a
block or final; not found; or not to be told, because a source fails, is behind or disagrees. One rule makes the next
step of that, the same for the taker and the maker and on every pair (`crates/ltr-swap/src/course.rs`):

1. The other side's lock is spent with `x`, final: the swap is done.
2. The own lock is spent without `x`, final: it is refunded.
3. The own lock is spent with `x` and the other side's without, both final: it is lost.
4. Nothing of this side was locked, and there is nothing to claim: it is abandoned. (A maker needs the proof that neither
   lock was ever paid; without it the swap is watched.)
5. A spend as in 1 or 2 that is in a block is waited for until it is final.
6. Otherwise, once `x` is public, the other side's lock is claimed, and while `x` is not, only the taker claims it, once
   its checks hold (I3, the confirmations, the amount). A first claim that certainly reached no server leaves `x`
   private.
7. The own lock is refunded once its time has come. It waits for the claim only while the other side cannot refund yet:
   from then on both are sent, and one of the two is mined.

"Final" is the depth at which a lock may be claimed (K), agreed by the sources. A spend that is in no block decides
nothing: it can be replaced, so the claim and the refund go on against it at rising fees. What is not found, or cannot be
told, ends nothing.

A swap that a maker only watches (its record may be an older copy) follows the same steps for every output at the address
of its own lock, and ends later: only once nothing is left there and the taker's lock is claimed, or T1 has passed and
the taker's lock is back or was never paid.

## Ethereum revision: LTR ↔ ETH, USDC, USDT
Everything above applies, with Ethereum in place of Bitcoin, except as follows.

**The lock.** `SwapLock` (`contracts/evm/src/SwapLock.sol`, Solidity 0.8.28): no owner, upgrade, fee or
pause; an immutable allowlist of at most three tokens (`address(0)` is ETH) with immutable per-lock
caps (no total cap: anyone could fill it and block every swap); state `status[id]` (None, Locked, Claimed, Refunded), `owed[recipient][token]`,
`locked[token]`.
```
id = keccak256(abi.encode(block.chainid, address(this), token, amount, recipient, refundTo,
                          hashlock, timelock, keccak256(memo)))
lock(token, amount, recipient, refundTo, hashlock, timelock, memo)        payable
claim(token, amount, recipient, refundTo, hashlock, timelock, memoHash, preimage)
refund(token, amount, recipient, refundTo, hashlock, timelock, memoHash)  from block.timestamp ≥ timelock
release(…)  recipient only: back to refundTo        withdraw(token): what a failed payment credited, to the caller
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
memo. D1 7 h, M 4 h, D2 3 h, R 1 h in both directions (on main lengthened as above). Ethereum's time is the latest block's timestamp:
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

**Chain access.** At least two independent JSON-RPC operators. Every operator must be on the chain and serve
the pinned code. A lock is a fact when two operators show the identical `Locked` event, its id rebuilds from
its fields and memo, its block is canonical on both and they agree on its status; decisions read at the
decisive height with the same block hash on every operator; tips differ by at most 2 blocks and 30 minutes.
Before a claim that would show `x` for the first time, every operator simulates the recipient's `release` of the
lock: the contract's checks and its way of paying are the claim's, and it holds no `x`, so an operator that says it
would fail has learned nothing. One operator showing
`x` in a `Claimed` event with `sha256(x) = H`, up to its own latest block, is enough to claim, whatever the
others answer about the lock's status or their tips. The taker never sends its first claim while fewer than
two operators answer or one of them says that this call fails, since even a failed claim would publish `x`; it
carries at least the fixed claim gas (180,000) while the address pays that. Once `x` is public (the maker's
claim always, the taker's after its first) the claim waits for no agreement: each operator that answers is
sent a version built from its own answers, and so is the refund of an open lock past its time (Security
considerations, "Chain reading"). A refund seen before the claim was mined ends the claim only in the decisive
block; until then a reorganisation can open the lock again. Only the status all
operators show ends the swap.

**Once `x` is public.** As for Bitcoin: the maker's use of `x` ends nothing for the taker. It claims the maker's lock,
also after T1 and in a wallet restored from its words, which is not asked for the amount any more. The swap is done when
that lock is claimed, and lost when it is refunded and the taker's own lock is claimed, each in the decisive block (LTR:
K deep) by the word of all operators that answer. A lock that is not found, or a claim or refund that is not final, is
looked at again. A restored wallet does not know the amount of an Ethereum lock, so several can fit, and an operator can
make one up: what all operators agree on is claimed as usual; a larger one that only some show open is claimed through
those, and the swap does not end while there is one. An operator is given claims of one such lock only, at three nonces
at most, so what it can spend is the gas of three calls that revert. The claims share the swap's address: at one nonce
the larger lock's goes over the smaller's, and a nonce that a larger one may have taken does not count towards the three
of a smaller. What stays possible: an operator that also decides what is in three blocks can spend the three nonces of
the real lock with a smaller made-up one.

**Restore.** For each `n`: the wallet's Lataris carriers of version `0x02` whose taker refund leaf and
sibling rebuild a tree output (the taker sold LTR; the maker's lock is then the one of `H_n` paying swap
address `n` from the memo's maker address at T2 with an empty memo); and every `Locked` event of `H_n` whose
`refundTo` is swap address `n` and whose memo opens with matching T1, asset and maker (the taker sold ETH
or a token). A copied lock with a bogus memo is ignored.
A swap restored like that knows its own Ethereum lock from the chain alone. While no operator shows it, it counts as
missing and is looked for again, never as one that was not made.

**Main.** The same protocol, with main's confirmations and timeouts above.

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
  `fund_by`, per-swap maximums and spreads. On main the longer waits lengthen it (D2 grows with `lock_by`), and a
  taker selling BTC has up to 2 hours to fund; a maker may give less (`fund_by`). Griefing a maker ties up the
  attacker's capital for D1; makers cap concurrency, reservations, unpaid orders per client (an IPv4 address or an
  IPv6 /64) and daily volume, and drop an order with no lock of the taker visible anywhere 15 minutes after `fund_by`.
- Deadlines that do not fit confirmations: a maker that must lock before K confirmations of the taker's lock can
  arrive never locks, and every swap ends in a refund at T1. The deadlines therefore come from one table per pair of
  networks (Timeouts), the taker refuses a shorter time to lock, and a test runs real main timings end to end.
- Hash rate on Lataris when C2 is Lataris (BTC, ETH or a token → LTR): the taker reveals `x` in its Lataris claim
  with at least R (1 h) left before T2 by the median time past. A miner, or the maker with a miner, holding most of
  Lataris's hash rate can leave the claim out of its blocks and stamp about 6 blocks in a row up to 2 hours ahead
  ([BLK-8] allows 7,200 s past a node's clock): the median of the last 11 timestamps then passes T2 within minutes,
  the maker's refund leaf opens, its refund takes the LTR back, and `x`, read from the unmined claim, claims the
  taker's BTC before T1. With a share p of the hash rate the chance of the 6 blocks in a row is about p⁶ (53 % at
  90 %). Raising R above 2 hours stops the timestamp shortcut but not a majority that censors the claim until T2
  comes. LTR → BTC is not exposed this way (C2 is Bitcoin).
- **Before swaps open on main** (refused until then, both engines, `check_main_open`): (1) no party controls most
  of Lataris's hash rate, shown by the share of the largest miner over weeks, or R against C2 = Lataris raised above
  the timestamp limit with a margin and the censoring risk accepted in writing; (2) `sweepswapdeposit` shipped in the
  apps with its screen; (3) the share of honest swaps that end in a refund measured below 1 % with main's timings
  (simulated today: under 1 % per check); (4) for the Ethereum pairs, a pinned main `SwapLock` deployment;
  (5) the chain-reading conditions below.
- **Chain reading, also before main.** Each point was a liveness limit or a trust in the user's servers. All are
  closed; each says how it works now and what stays refused:
  - *Closed:* one hostile Esplora of two no longer stops a lock read. A source caught with a bad proof or another
    transaction is left out of that read, and the others decide as before when at least two are left. With one left,
    or when the other source hides the lock, calls it unconfirmed or counts fewer blocks above it than it serves
    itself, a confirmed lock counts on that one source's proof, because the proof
    needs no trust in it: the transaction has the id asked for and pays the exact script and amount, its Merkle branch
    ends in a header with work above the floor, and two sources show that block, and each block counted above it, at
    the same heights. If one of those two is honest the blocks are the chain's and the lock is in them, whoever gave
    the proof; two sightings rest on the same assumption, so nothing is trusted that was not before. A source lying
    alone can neither make a lock nor add a confirmation to one. Still refused with two sources: a lock only one of
    them shows unconfirmed; any lock while they show different blocks (one of them follows another chain and nothing
    in the read says which; headers at the floor cost a sixteenth of real ones, so their work alone does not
    decide); blocks one of them does not serve, which are not counted; and tips outside the spread (leaving one out could hide that T2 is near). A swap stopped that way
    refunds at T1.
  - *Closed:* the median time past is computed, not read from an Esplora's JSON. Each source's tip must be the end of
    11 headers, each with the hash the one above names and with work above the floor; their timestamps give the
    tip's time and the median. The block two under the lowest tip must be the same for every source, so a source's own
    headers can only be the ones above it (at most four, each at the cost of its work), too few to carry the median
    out of the times of the real blocks around it. A source without such headers is left out of the read, and at
    least two must be left; with two, one that serves none still stops the swap's Bitcoin reads as one that is down
    does (a third operator removes that).
  - *Closed:* a restored taker does not know the agreed amounts (the memo carries T1, T2, the sibling and the maker's
    key, not the amounts; its format is unchanged), so it no longer decides on them. It shows the amount found in the
    maker's lock and reveals `x` only once the user confirmed that amount, whatever the direction (`confirmswap`; the
    record holds the amount, not a yes, so another lock or another amount asks again). The small floor (33,000 sats;
    600,000 LTR base units; 0.01 ETH; 10 USDC or USDT) still applies: a lock under it is never claimed. The deadline
    still rules: without a confirmation in time (I3: less than R left before T2) `x` is never revealed and the taker's
    own lock comes back at T1. A swap whose `x` is on a chain already asks nothing: waiting would hide nothing any
    more. The user has to remember the amount or have it written down; a user who confirms less than was agreed gets
    what was confirmed.
  - *Closed:* the script history is still every source's list, but a transaction in it counts as a trace of the
    address only when two sources list it or when it proves itself: it has the id listed, pays the address, and has a
    Merkle proof to a header two sources show. A made-up id, a real transaction that has nothing to do with the
    address, or an unconfirmed one that a single source shows neither holds a restore's gap open nor refuses the next
    index. Hiding does no more than before: a restore reads every transaction any source lists, and a memo that opens
    and rebuilds its lock counts whoever listed it; an index is taken as unused only when at least two sources
    answered, and a proof in a block they do not share counts as used. An index whose `H_n` was ever shown on Bitcoin
    has such a proof, because a lock only spends a confirmed deposit. What a long list costs is bounded: of each
    source's list a start looks at the eight oldest transactions (an honest list, however long, begins with a payment
    to the address, so one whose eight oldest prove none is made up and frees the index), for at most 30 seconds; a
    source that needs longer is read as one that is down, and so is one that does not finish its list in that time.
    A transaction its own source cannot give, while it answers as it should for one that does not
    exist, proves nothing: a start passes over three such indices, in case an honest source failed for a moment,
    and takes the next. A source that fails for that question too is down or turns the wallet away, and the start
    is refused for now: with two sources, one that does not answer always stops a new swap.
    The index is found before the lock that steps the open swaps is taken, and a restore does not hold that lock, so
    both can run beside the open swaps. A swap that starts meanwhile is stored before its lock is sent, and a restore
    that finds a lock looks for its record again then: such a swap keeps its one record. A restore reads each list
    from the oldest, for up to 30 seconds per address, and gives up on a source after 200 transactions, or 10 minutes, that
    have nothing to do with the address asked for. It may then not find a swap that only that source shows, or, at an
    address someone flooded with payments before the swap, one that comes later than was read; it names the source
    (`note` in `restoreswaps`, shown in the app). The search a restored wallet makes by itself is made again if it
    failed or left something out: after a minute, then after twice as long each time, at most 6 hours. Until one was
    complete for each chain that is set up, `getswapinfo` says so (`restore_note`), and the app shows it beside the
    swaps. On Ethereum the same holds when a single operator shows a lock that only this wallet can have made: it is not
    rebuilt on that one word, the note names the operator, and the search is made again. (A maker's lock that only one
    operator shows is not reported: anyone could make that up. The swap is found by the wallet's own lock.) Still possible: on Ethereum one operator naming a used nonce for every swap address can refuse new indices
    (nothing is locked or lost).
  - *Closed:* one source's answers no longer decide how long a step lasts. Each source has a number of requests and a
    time in each step of a swap, a part of its own for sending claims and refunds, and another for what it is asked
    only because of one other source: 600 requests and 115 seconds in all next to one other source. One that has used
    them up is read as one that is down until the step is over, and the others are asked as ever, so `x` that an
    honest one shows is read in the same step, whatever the one before it did. The search for a lock's events goes up
    to the newest block that the searched operator itself has, and back by time, never by another operator's height: a
    height that is too high would make it endless, and one that is too low would hide `x`. A restore reads each index
    in such steps too, with a turn of the open swaps between them. What is asked outside of a step (a quote, the start
    of a swap) holds up no open swap. Still possible: whoever pays for some hundred real locks with the same hash lock
    in the contract makes an honest operator use up its part for one step after another; that swap can then wait for
    its refund, and nobody else gets its coins.
  - *Closed:* one Bitcoin server of two holds no refund of the taker back. At T1 the refund goes out by the median
    time past that the servers agree on, or, while they agree on none, by the device's clock: a refund that is sent
    too early is not final, every node refuses it, and nothing is lost by the try. Its fee is raised only once the
    agreed time has come. Whether a spend shows `x` that the servers do not agree about is open, for the witness is
    not covered by the transaction's id; and a lock whose output was seen is missing only when every server says so.
  - *Closed:* a claim whose `x` is public needs no two operators to answer, or to agree, and neither does the refund
    of the own lock once it is open. The contract lets anyone send either and pays the lock's recipient, or its owner;
    so a maker sends them from **one address per operator**, `m/44'/60'/7'/1/o` with `o` the first 31 bits of
    `keccak256` of the operator's host name (stable over restarts, the order of the settings and a restore from the
    words), apart from the inventory address that locks. An operator is given only what is signed for its own address,
    built on its own answers and the wallet's records, and only while it shows that lock open itself: a lock that
    another one makes up costs nothing there. What is guaranteed, and what the tests state: *with at least one
    operator that is honest, reachable and quick enough, and gas at its address, each claim and refund of the maker is
    mined through it, whatever the other operators answer, collect or broadcast, for any number of swaps, after any
    history, also with lost records.* What the others can still do is take time, within these limits. Slow answers: an
    honest operator that answers within a second is held up by minutes at most, one that takes 3 seconds by up to
    an hour with 24 other swaps open. Gas: its address is filled ahead for four swaps; if more is needed at once, a
    transfer from the inventory address can be delayed by about 10 minutes, and it needs ETH to be there and
    `gas_top_up_per_day` not to be used up. Not guaranteed: a claim through an operator that takes more than 20 seconds
    for each answer (fewer with many swaps open: 12 seconds are too slow with 24), or while no honest one is reachable;
    it goes out when that is over, and has until T1 for it.
    An operator that lies can spend the gas at its own address, which is bounded per day (docs/MAKER.md), and nothing
    else. Whether an operator's address needs gas is decided by that operator's own answers, so another one can neither
    hold a transfer back nor bring one about; one that an open claim or refund needs goes before the maker's locks. A maker asks its operators in turn, for one swap after another; so that slow answers do not hold up a round,
    one that took 2 minutes within 10 beyond a second per answer is read as one that is down until the 10 are over.
    Only the waiting of these rounds counts, not that of quotes and orders. When it is asked again, the round starts with
    the swap at which it was left out, so an honest operator that is slow gets to every swap, a few in each 10 minutes
    (docs/MAKER.md has the numbers). With several honest ones the call of each can reach a block: the first does the
    job, the others revert and cost their gas (about 30,000 each).
    One transaction can still stand before a claim at the honest operator's own address: one of the wallet's own that
    its lost records no longer explain. The claim goes behind it, and takes its nonce if it is not mined in 10 minutes.
    A version the operator refused to take does not wait anywhere: it holds no nonce, and is offered again only when there
    is no other.
    The base fee an operator names sets only the fee cap, at most 1,000 gwei; the chain charges its real one. The tip
    is really paid: it starts at 5 gwei at most, rises by a quarter per replacement (every 36 seconds of the device's
    clock) and never passes 100 gwei or, for ETH, a tenth of the amount at the claim's gas limit of 180,000. Under
    0.0054 ETH a tenth is less than 3 gwei; there the bound is 3 gwei (0.00054 ETH).
    Where an address does not pay the full gas limit at the current fees, the call goes out with 110,000, enough for a
    payment to a plain address, never with what one operator estimates.
    A taker has one address per swap, which all operators share, and needs no more: whatever one of them spreads is a
    claim of that same lock, so whichever version is mined does the job. The claimed coins lie at that address, so an
    operator that keeps saying the nonce was used gets the claim at 3 nonces at most, each of which can cost the gas
    of a call that reverts (all three together about 4 % of a swap of 0.01 ETH). An honest operator needs one, or two if a
    call of its own was mined and reverted.
    While the wallet is locked after a restart, the versions made before are sent again as they are, if the records
    are not sealed with an encrypted database; a higher fee needs the wallet unlocked. The refund goes to every
    operator that itself shows the lock open and a block at or past T, once the device's clock is there too, before
    anything is asked of two: one that is down, or says the lock was claimed, holds up no refund. Still asked of two
    operators: the taker's first claim, which shows `x`, every lock, and how a swap ended. With exactly two, one that
    is down delays those until it answers.
- A deposit the taker sells is used only once confirmed: a lock and its pre-signed refunds never spend a coin that
  can still be replaced or renamed. BTC left at a deposit address (late, short, change, a refund) is moved by the
  wallet only with its swap record (`sweepswapdeposit`).
- A claim stuck in the mempool past `T2` lets the maker refund and still claim C1 with `x`: claims are bumped
  (RBF), the app keeps a "keep open" notice while claiming.
- Each maker sees the app's IP address, amounts and hashes.
- Ethereum: a dollar token's issuer can freeze or blacklist the contract or a party, or upgrade the token;
  the immutable per-lock caps bound each lock, and a credited payment is withdrawn by the credited
  address. A bug in `SwapLock` would hit every lock: the contract stays minimal and is tested with fuzz and
  invariants.

## Reference implementation
`crates/ltr-swap` (engine, Bitcoin side, quorum, restore), `crates/ltr-swap/src/eth` and
`contracts/evm` (the Ethereum revision), `bins/ltr-maker` (maker kit), `docs/SWAPS.md`, `docs/MAKER.md`.

## Deployment
Wallet software only. It runs where the policy tree is active, from genesis; on the main network new swaps are
refused until what "Before swaps open on main" lists holds.
