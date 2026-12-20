# Design: a mining pool with no operator (P2Pool style)

Status: **design proposal, not implemented.** Nothing in this document is a rule of Lataris until the owner
approves an activation height; for this design that is the start (genesis) of the main share chain. It proposes
**no consensus change** (§12). Every statement is marked by what it rests on:

- **Decided**: fixed by the chain's rules (`docs/SPEC.md`) or by code and measurements in this repository.
- **Proposed**: this design's choice, to be confirmed or changed on the test network.
- **Unknown**: to be measured before the choice is final.

Related: the operator pool and its protocol (`docs/POOL.md`, `bins/ltr-pool`), mining (`docs/MINING.md`,
`bins/ltr-miner`), the phone miner (`crates/ltr-light-miner`, `apps/miner`), the swap conditions
(`docs/lips/draft-swaps.md`, "Before swaps open on main").

## 1. Problem and goal

**Problem (decided, from the chain).** One operator has found most of main's blocks since the launch (about
96 % of them in the first days, counted by coinbase address on 2026-12-16). The swap draft keeps swaps that pay out on Lataris closed on main until no party controls most of
the hash rate. A CPU miner with a share `q` of the network's hash rate finds a block, solo, once every `60/q`
seconds on average, with the spread of a Poisson process: a laptop at 0.1 % of the network waits about 17 hours on
average and often days. The operator pool (`ltr-pool`) smooths this, but the operator holds every coin until it
pays (`docs/POOL.md` §10).

**Goal (proposed).** A pool with no operator and no fee, built into `ltr-miner`, the desktop app and the Android
Lataris Miner, that pays each miner directly in the coinbase of every block the pool finds, in proportion to the
work the miner did in a recent window.

**Not the goal.** It does not reduce a majority miner's share of the hash rate and does not by itself meet the
swap condition (§15).

## 2. Facts the design is built on

| Fact | Value | Source |
|---|---|---|
| Block interval, main / testnet | 60 s / 30 s | SPEC §6.1 |
| Difficulty | ASERT per block, half-life 172,800 s on main | [DIFF-1] |
| Header | 120 bytes, 64-bit time and nonce | SPEC §6 |
| Proof of work | RandomX-LTR, key changes every 4,096 blocks on main | [POW-2]–[POW-4] |
| Verifying one header (light mode, desktop JIT) | 14.7 ms; cache build 324 ms | `docs/BENCHMARKS.md` |
| Light mode on a phone | "some tens of hashes a second per thread" | `crates/ltr-light-miner` |
| Coinbase witness | exactly one item of 0–100 bytes; it changes the wtxid, never the txid | [TX-1], [TX-6] |
| Coinbase lock time | equals the height | [TX-7] |
| Coinbase maturity, main / testnet | 1,000 blocks (about 16.7 h) / 100 | [BLK-10], §6.1 |
| Block weight limit | 800,000 WU | [BLK-4], §6.1 |
| One P2PQH output | 42 bytes, 168 WU (the address is a 32-byte hash, not the 1,952-byte key) | SPEC §3, §4 |
| Spending one P2PQH output | about 1,357 vB (ML-DSA-65 key 1,952 B and signature 3,309 B in the witness) | [POL-3] |
| Dust limit | 5,000 units per output (relay policy; a coinbase is not relayed) | [POL-3] |
| Subsidy | 5 LTR = 500,000,000 units per block since block 4,321 | [SUBSIDY-1] |
| Weight a node's template leaves for the coinbase | 8,000 WU | `crates/ltr-node/src/mining.rs` |
| Unrequested blocks with more work are accepted from any peer | yes | [P2P-5] |
| P2P transport | hybrid ML-KEM-768 + X25519, ChaCha20-Poly1305 | [P2P-12]–[P2P-14] |
| Proof-of-work budgets per network group | yes | [P2P-30], `crates/ltr-p2p/src/powbudget.rs` |

## 3. How it works, in one page

1. Every participant runs a **share-chain node** inside its miner. Share-chain nodes talk to each other on their
   own P2P network (§8).
2. A **share** is a Lataris block header that meets an easier target (the share target, about one share every
   10 s for the whole pool) and whose coinbase commits to a small record, the *share data*: the parent share, the
   miner's payout address, uncles. The shares form a chain of their own, with its own difficulty.
3. Every share's coinbase pays the **PPLNS split** of the last 4,320 shares (about 12 hours) as computed from the
   share chain, which every node can recompute. A share whose coinbase pays anything else is invalid.
4. A share that also meets the **main target** is a valid Lataris block. Every share-chain node that sees it
   sends it to the Lataris network, so the block pays everyone in the window directly, at once, as immature
   coinbase outputs.
5. Small amounts are not paid as dust: below a threshold, payouts go through a lottery whose expected value is
   the exact PPLNS amount (§6.4).

Nobody holds coins, nobody can change the split, and there is no fee. The Lataris network sees ordinary blocks
with a coinbase of up to 130 outputs.

## 4. What carries over from earlier P2Pools

**Monero's P2Pool** (as we understand its current design: 10-second shares, a PPLNS window of 2,160 shares,
uncles up to 3 deep with a 20 % penalty, every node submitting found blocks, a separate "mini" chain for small
miners, RandomX verification of each share, payouts in the coinbase, no fee).

| Part | Carries over? | Why |
|---|---|---|
| Share chain of main-format headers, commitment in the coinbase | Yes | Monero uses the coinbase's extra field; Lataris has the coinbase witness item (100 bytes, in the wtxid, committed by `witness_root`) |
| 10-second shares | Yes | Same RandomX verification cost; 6 shares per Lataris block instead of 12 per Monero block |
| Uncles with a penalty | Yes | Keeps latency from costing slow connections their shares |
| Every node submits a found block | Yes, strengthened | Here a main-target share is accepted only with its full block (§7.3), which closes block withholding by the finder |
| PPLNS by share count | Yes, longer | 4,320 shares (12 h) instead of 2,160: still shorter than the 16.7 h maturity, and twice the presence in the window for small miners |
| One output per miner, no threshold | **No** | Spending an output costs about 1,357 vB here (ML-DSA), far more than on Monero; outputs are capped at 130 and small amounts go through a lottery (§6.4) |
| One-time output keys and view keys | **No** | Lataris outputs are transparent hashes of a key: the payout is simply the miner's address. The price is privacy: payout addresses are public (§15) |
| Maturity of 60 blocks | **No** | 1,000 blocks here: payouts are spendable about 16.7 h after the block |
| A "mini" chain | Later, if measured | Only when the median miner's expected time per share exceeds half the window (§13) |

**Bitcoin's original p2pool** (30-second shares, a window of about three days, no uncles, one coinbase output
per miner in the window; it required a full `bitcoind` next to every miner). What it teaches: without uncles,
stale shares were simply lost, which penalised miners on slow links; as its hash rate grew, the fixed share
interval priced small miners out of the window; large coinbases cost block space and left small outputs. This
design answers with uncles, a share-count window, a cap on outputs with a lottery below it, and a phone mode that
needs only the light client.

## 5. The share chain

### 5.1 A share (proposed)

All integers little-endian, encodings as SPEC §2.

```
ShareData =
    version: u8 (1)
  ‖ parent: Hash256            the parent share's id (the share chain's genesis: the chain id)
  ‖ height: u64                share-chain height
  ‖ uncles: Vec<Hash256>       at most 4
  ‖ payout: OutputLock         version 0x01, 0x02 or 0x05 with a 32-byte program
  ‖ coinbase_value: u64        what this share's coinbase pays in total
  ‖ share_bits: u32            the share target, compact form ([POW-1] encoding)

Share (wire) =
    header: 120 bytes          a Lataris header (SPEC §6)
  ‖ data: ShareData
  ‖ cb_witness: Bytes          the coinbase's witness item (≤ 100 bytes)
  ‖ txid_branch: Vec<Hash256>  siblings of the coinbase txid up to merkle_root (≤ 17)
  ‖ wtxid_branch: Vec<Hash256> siblings of the coinbase wtxid up to witness_root (≤ 17)
  ‖ wtxids: Vec<Hash256>       the block's other transactions (≤ 4,096); omitted in the pruned form
```

- **Share id** = the header's block id, `SHA256d(header)` ([HASH-3]). When the share is a block, both ids agree.
- **Chain id** = `TaggedHash("LTR/p2pchain", network genesis hash ‖ the parameter encoding of §17)`. Two share
  chains (main and a later "mini") never accept each other's shares.
- Size: about 0.4 KB for an empty block (today's main blocks are a coinbase alone), plus 32 bytes per transaction
  in the full form.

### 5.2 The commitment in the coinbase (proposed)

The coinbase witness item is `"LTRP" ‖ 0x01 ‖ c ‖ extranonce`, with
`c = TaggedHash("LTR/p2pshare", chain id ‖ ShareData)` (32 bytes) and up to 63 bytes of extranonce (8 used): at
most 100 bytes, as [TX-6] allows. The witness changes only the wtxid, so the commitment reaches the header
through `witness_root` ([BLK-3]); the payouts reach it through the txid and `merkle_root`. Hashing the header
therefore proves work on exactly this share data and exactly this payout list. This is the same layout as the
operator pool's `tag ‖ salt ‖ extranonce1 ‖ extranonce2` (`docs/POOL.md` §4), so `ltr-miner`'s header building
is reused.

### 5.3 Share target and interval (proposed)

- **Interval: 10 s.** Verification costs one light-mode hash per share (15 ms on a desktop, tens of ms on a
  phone): at one share per 10 s, plus uncles, that is about 0.2 % of one desktop core. A shorter interval doubles
  both the verification load and the uncle rate, which depends on propagation time over the interval; a longer
  one makes the window cover more hours for the same number of shares. A small miner's expected number of shares
  in the window is `4,320 × h / R` (own rate `h`, pool rate `R`) whatever the interval, so the interval does not
  change fairness, only load and the window's length in time.
- **Difficulty: ASERT** ([DIFF-1]'s algorithm and code) on the share chain, target spacing 10 s, half-life
  1,800 s, anchored at the share chain's genesis. It reuses tested code and vectors; a doubling of the pool's
  hash rate is absorbed in about 30 minutes. Uncles do not enter it.
- **Floor:** a share needs at least 2^16 hashes of work (about main's `pow_limit`), so a pool idle for a long time
  does not restart at a share rate that floods its nodes. At the floor a phone at 30 H/s finds a share in about
  36 minutes on average.
- **Ceiling:** the share target is never harder than the main target of the same block, so every block is also a
  share.
- **Weight of a share** = its work, `floor(2^256 / (share target + 1))` ([CHAIN-1]'s formula).

### 5.4 Uncles (proposed)

A share may name up to 4 uncles: shares whose parent is an ancestor of the new share at most 3 generations back,
that are not its ancestors and not already named by an ancestor. An uncle's weight counts in the window at 80 %
for its own miner; the other 20 % goes to the share that names it. This keeps an orphaned share's work paid,
gives every share a reason to name uncles, and leaves a small cost to being late.

### 5.5 Fork choice (proposed)

The share chain with the most cumulative work, uncles' work included, wins; ties go to the first seen. A
reorganisation deeper than the stored window (two windows, §10) makes a node sync the share chain again.

### 5.6 Time rules (proposed)

The header time is the share's time and, if the share is a block, the block's time, so it must satisfy both
chains:

- main: `time > MTP(main parent)` ([BLK-7]);
- share chain: `time >` the median of the last 11 shares' times, and `time ≤` the node's adjusted clock + **60 s**
  (a temporary failure, as [BLK-8]: the share is held and tried again, not marked invalid).

The 60-second limit is much stricter than main's 7,200 s, so a share-chain node never helps build the run of
far-future timestamps the swap draft describes.

### 5.7 The main parent (proposed)

`header.prev_hash` must be a main block the verifier knows whose height is at least the best main header's
height minus 10, and `header.bits` must be the main target that block's child requires ([BLK-6]). A share on a
parent that is no longer the tip is still a valid share: the work was done. After a new main block, miners switch
parents at once (as the operator pool's `clean` jobs do).

## 6. Payouts in the coinbase

### 6.1 The window (proposed)

The window of a share is the share itself and its 4,319 nearest ancestors (4,320 main-line shares, about 12 h,
about 720 main blocks), with the uncles they name. A window by count bounds what a node must store and verify; a
window by work (as `ltr-pool`'s `window_factor`) was considered and rejected for that reason. The share itself is
in its own window: its weight is known before hashing, since its target is.

### 6.2 The split (proposed)

With `V` = `coinbase_value`, `K` = **128**, and every weight `w` as in §5.3 (uncles adjusted as in §5.4):

1. Sum the weights per payout lock: `w_i`, total `W`.
2. **Direct set:** every lock with `w_i ≥ W / K`, and always the share's own lock (the finder). Each is paid
   `a_i = floor(V × w_i / W)`.
3. **Pot:** every other lock, total weight `W_p`, ordered by their lock encoding. The pot's amount is
   `P = V − Σ a_i` (which includes every flooring remainder).
4. If `P < 50,000` units, it is added to the finder's output and the split ends. Otherwise the pot is paid by
   the lottery of §6.4.
5. Outputs are one per lock (a lock that wins twice gets one output), ordered by amount, largest first, then by
   lock encoding. Their sum is exactly `V`.

The coinbase is then: version 1, the null input with sequence `0xFFFFFFFF`, these outputs, `lock_time` = the
block's height ([TX-6], [TX-7]), and the witness item of §5.2. Every node rebuilds it from the share chain and
checks it against `header.merkle_root` with `txid_branch`.

### 6.3 How many outputs fit

**Count (arithmetic on the proposed split).** At most `K + 2` = 130 outputs. Every direct lock other than the
finder holds at least `W / K` of the weight and the lottery has `k ≤ W_p × K / W + 1` points, so together they
number at most `K + 1`; the finder adds one.

| Coinbase with `n` outputs | Weight |
|---|---|
| fixed part: version, input count, null input, output count (3 bytes above 252), lock time | 56 B × 4 = 224 WU |
| witness item (45 bytes) with its count and length | 47 WU |
| `n` P2PQH outputs | 168 × `n` WU |
| **130 outputs** | **22,111 WU, 2.8 % of a block** |

**By policy (proposed).** 130 outputs and the header need about 14,600 WU more than the 8,000 WU that
`getblocktemplate` leaves for the coinbase. The share-chain node drops transactions from the end of the
template until the coinbase fits; the template is ordered by ancestor fee rate ([POL-8]) and a child always
follows its parent, so dropping a tail never leaves a child without its parent. With main's blocks nearly empty
today this costs nothing; with full blocks it costs the pool the fees of about 2.5 ordinary payments (one is
5,820 WU, `docs/ECONOMICS.md`) per block. An optional `getblocktemplate` parameter for the coinbase's weight
would avoid the trimming (§12, RPC only).

**Why `K` = 128 (proposed).** At `V` = 5 LTR the threshold `W / K` corresponds to about 0.039 LTR. Spending such
an output later costs about 1,357 units at 1 unit/vB (0.035 %) and 135,700 units at 100 units/vB (3.5 %). A
larger `K` pays more miners directly but makes smaller outputs, more block space and more coins in every
wallet and in the UTXO set: if the pool found every block, 130 outputs a block would add about 187,000 coins a
day until spent. `K` is a parameter of the share chain (§17), fixed at its genesis.

### 6.4 Small miners: the lottery (proposed)

The pot is paid to `k = ceil(W_p × K / W)` points (at least 1). With
`u = TaggedHash("LTR/p2plottery", chain id ‖ parent share id)` read as an integer modulo
`W_p`, point `j` (0 ≤ j < k) falls at weight position `floor((j × W_p + u) / k)` along the pot's locks in
their order, and pays `floor(P × (j+1) / k) − floor(P × j / k)` units to the lock it falls on.

- **Expected value is exact.** A lock of weight `w` in the pot receives on average `w × k / W_p` points worth
  `P / k` each, that is `P × w / W_p ≈ V × w / W`: its PPLNS amount, up to rounding.
- **No dust.** Each point pays at least 50,000 units or about `V / (2K)` (0.019 LTR at 5 LTR), whichever is
  smaller: the pot is paid at all only when it is at least 50,000 units, and with two points or more each gets
  more than `V / (2K)`. A direct output gets at least `V / K`; the finder's own output, about `V / 4,320`
  (0.0012 LTR at 5 LTR), is the smallest, and stays above 25,000 units while `V` is at least about 1.1 LTR.
- **Grinding.** The lottery is computed in weight, not in amounts, so the miner cannot move the points by
  claiming a few units less in `coinbase_value`. The seed depends on the parent share alone: a miner builds on
  the best tip, and building on another parent puts its share on a losing branch (the main parent, which a miner
  can pick among recent blocks, is left out of the seed). The pot's locks come from earlier shares, whose
  addresses were fixed before the seed existed. The new share's own lock, the one thing its miner chooses
  freely, is always in the direct set, so it cannot be placed onto a point. What remains is the choice of which
  eligible uncles to name (usually none or one); its effect is to be measured in the simulator (§14, stage 0).
- **What it means for a phone (illustration, not a forecast).** In a pool of 20 kH/s, a phone at 30 H/s holds
  about 6.5 shares of the 4,320 (0.15 % of the weight, below 1/128): in each pool block it wins about 0.039 LTR
  with a probability of about 19 %. Mining solo it would wait for whole blocks of 5 LTR, 128 times rarer.

### 6.5 What maturity means (decided)

Every payout is a coinbase output: it appears in the miner's wallet in the block, as immature, and can be spent
1,000 blocks later (about 16.7 h; 100 on testnet). A main reorganisation that replaces the block removes its
payouts, as for a solo block. A miner who stops still receives payouts for up to 12 h (the window) and can spend
the last about 29 h after stopping. The wallet already counts immature coinbase outputs apart
(`crates/ltr-wallet`), and light wallets find them, since filters cover coinbase outputs ([P2P-20]).

### 6.6 Transactions and fees (proposed)

Each miner chooses the transactions of its own shares (its own node's template; a phone mines empty blocks, as
the Lataris Miner does today). Share-chain nodes do not validate a share's transactions unless the share is a
block (§7.3): an overclaimed `coinbase_value` only makes the block invalid, which costs its miner as much as
everyone, and weight in the window depends on work, never on value.

## 7. Verification cost and denial of service

### 7.1 Order of checks (proposed)

Cheap checks first; the RandomX hash only when everything else holds.

1. Size caps (a share is at most 140 KiB), decoding exactly ([SER-5]).
2. Not already known (by id); not known invalid.
3. Chain id; parent known (otherwise fetch it; at most 64 waiting orphans, 20 minutes each).
4. `share_bits` equals the share chain's ASERT for the parent; time rules (§5.6); main parent and `bits` (§5.7).
5. Uncles valid (§5.4).
6. The coinbase rebuilt from the window (§6.2, kept incrementally: microseconds) and checked against
   `merkle_root`; the witness item carries this share data's commitment and is checked against `witness_root`.
7. **Within budget**, RandomX-LTR of the header under the main key of its parent ([POW-2]) is at most the share
   target.
8. If it also meets the main target: §7.3.

### 7.2 Budgets (proposed)

A forged share costs nothing to make and 15 ms (desktop) to tens of ms (phone) to reject, so step 7 is metered
as the node meters headers ([P2P-30], reusing `powbudget.rs`): token buckets per network group, separate
buckets for peers this node connected to (sync) and peers that connected to it, two global ceilings, and a
reserved lane for shares that extend the node's own share-chain tip. Out of budget means "later", never a
penalty. An invalid proof of work scores 100 and discourages the address for 24 hours ([P2P-10] semantics).

| Bucket | Rate | Burst |
|---|---|---|
| per group, inbound | 1 hash/s | 20 |
| per group, outbound (sync) | 20 hashes/s | 4,400 (a window) |
| all inbound | 4 hashes/s desktop, 1 phone | 100 |
| all outbound | 60 × cores desktop, 15 phone | 8,800 |
| tip lane | 2 hashes/s | 20 |

The honest load is about 0.12 shares a second (one main-line share per 10 s plus uncles), so these buckets leave
room for catching up and bound what an attacker can make the node compute: on a desktop, at most a few percent
of one core from inbound peers.

### 7.3 A share that is a block (proposed)

A share that meets the main target is accepted into the share chain **only together with its full block**. A
node that receives such a share without its transactions asks the sender for the block (`getfullblock`) and
accepts the share only once it has it, then relays block and share together and submits the block to Lataris
(`submitblock` on a desktop, a P2P `block` message on a phone, as `ltr-light-miner` already does). A node with a
full node also checks the block (the node's answer); one the node refuses as invalid makes the share invalid.

This closes the classic withholding attack: a miner cannot be credited for a share and keep the block, because
the share *is* the block, and a share that meets the main target gets no weight until the block is public.
Phones cannot check a block's transactions; they rely on the main chain (the block appears there or it does not)
and on full-node peers.

## 8. The network

### 8.1 Separate network, shared code (proposed)

A separate P2P network, not new messages in `latarisd`: the node stays as it is, a share-chain bug cannot reach
it, and nothing in SPEC §7 changes. The code is shared: `ltr-p2p`'s v2 transport ([P2P-12]–[P2P-14], with the
first four bytes of the chain id as its magic, so a share-chain node and a Lataris node never mistake each other),
its address manager ([P2P-9]) and anchors ([P2P-15]), its PoW budgets ([P2P-30]) and its token buckets. Only v2
is spoken; there is no v1 fallback.

### 8.2 Messages (proposed)

`version`/`verack`, `ping`/`pong`, `getaddr`/`addr` as in SPEC §7, and:

| Message | Payload |
|---|---|
| `shareinv` | up to 256 share ids |
| `getshares` | a locator (as [P2P-4]) and a stop id; answered with up to 500 shares |
| `share` | a share, full or pruned (a flag in `version` says which the peer wants) |
| `getfullblock`, `fullblock` | a share id; the share and its whole Lataris block |

New shares are pushed to peers that want them (they are small); a peer that has the share already ignores it
after step 2 of §7.1.

### 8.3 Discovery (proposed)

A list of share-chain seed addresses in each release, address gossip inside the share network, and addresses the
user names. Phones and laptops connect out only (4 and 8 outbound peers); a desktop may accept inbound peers when
the user enables it (up to 64). Who runs the seed share nodes is an owner decision (§16); any participant can run
one, and the protocol does not depend on any one of them once a node has peers.

### 8.4 Ports (proposed)

| | main | testnet (devnet) | regtest |
|---|---|---|---|
| Share network | 47360 | 47460 | 47560 |
| Local miner endpoint (loopback by default) | 47361 | 47461 | 47561 |

### 8.5 The local miner endpoint (proposed)

The share-chain node serves the Lataris pool protocol v2 (`docs/POOL.md`) on the loopback address, so other
`ltr-miner` instances, on the same machine or (when the user binds it to the LAN) on other rigs, mine through it
unchanged. Each connection's `authorize` address becomes the payout lock of the shares it finds; its jobs carry
the share target, plus easier local pseudo-shares for the hash-rate display only (never broadcast).

## 9. Attacks and what the design does

| Attack | What the design does | What remains |
|---|---|---|
| **Block withholding** (submit shares, hide blocks) | A share is a block when it meets the main target, and it gets weight only with its full block public (§7.3) | Nothing beyond not mining for the pool at all |
| **Share withholding / selfish share mining** | Uncles pay orphaned honest shares 80 %; the window is long (4,320 shares) so a short private run moves little weight | The gain of a large selfish share miner is **unknown**: to be measured in the simulator before testnet |
| **Sybil** (many identities) | Payouts follow work, never identities; peer slots are limited per network group, with anchors | Eclipse, next row |
| **Eclipse** (feed a miner a private share chain, so its blocks pay the attacker's window) | Outbound peers in distinct groups ([P2P-9]), anchors, optional pinned peers ([P2P-16] style); the app warns when the share chain's apparent hash rate falls far below its recent level or when peers disagree | An attacker who controls every peer of a node and mines at the share target can do this until the user notices |
| **Time-warp on the share chain** | ASERT is absolutely scheduled; timestamps are bounded by the median of 11 below and the clock + 60 s above, so a warp gains at most a factor of 2^(60/1,800) in difficulty | None found |
| **Invalid-share flood** | Cheap checks first, RandomX budgeted per group and globally, a score of 100 for a bad proof of work (§7) | A flood spread over many network groups slows catching up, within the global ceilings |
| **A majority miner joins** | It is paid its share of the work, like everyone; small miners keep their expected income with far less variance. Each miner still picks its own transactions | With more than half of the share chain's work it can orphan others' shares and take the window (§15) |
| **A majority miner ignores the pool** | Nothing to do: the pool finds its share of main's blocks and splits those | The pool's income is its share of the hash rate |
| **A majority miner orphans pool blocks on main** | Not a share-chain question: the same as against a solo miner | §15 |
| **Grinding the lottery** | Weight-based, seeded by the parent, the finder always direct (§6.4) | The choice of uncles, to be measured |

## 10. What a phone or a laptop stores and downloads

| | Laptop or desktop (with its node) | Phone (light client) |
|---|---|---|
| Main chain | its full node | headers, as the Lataris Miner already keeps them (`docs/LIGHT.md`) |
| Share chain kept | two windows, about 10,000 shares with uncles: up to about 50 MB with transaction lists, about 4 MB pruned | two windows, pruned: about 4–10 MB |
| First sync | about 4,320–5,000 shares, 2–20 MB | the same, pruned: about 2–5 MB |
| Verifying the first sync | about 5,000 × 14.7 ms = 74 s on one thread in light mode, about 8 s in fast mode (1.6 ms a hash), split over threads | about 2–4 minutes on one thread (**unknown**: to be measured on phones) |
| Ongoing | about 10,000 shares a day: 4–50 MB a day received, verification about 0.2 % of a core | 4–10 MB a day pruned; a "Wi-Fi only" setting |
| Memory | RandomX as for mining (the dataset can verify too) | the 256 MiB cache the light client already shares |

Every node verifies every share's proof of work, phones included: a phone fed unchecked shares would mine
blocks that pay whoever forged them. The share chain is kept on disk, so a restart verifies only what is new.

## 11. Where it lives

- **`crates/ltr-p2pool`** (proposed name): the share chain, validation, split and lottery, coinbase builder,
  template trimming, network. No dependency on `latarisd`; it talks to a node by RPC (`getblocktemplate`,
  `submitblock`) or to the light client.
- **`ltr-miner --p2pool`**: desktop and server mining through the node, with the local endpoint of §8.5.
- **`ltr-light-miner`** (Android, Linux): a p2pool mode beside solo, using the light client's header chain for
  the main parent and its P2P `block` relay for found blocks.
- **Desktop app and Lataris Miner**: a choice between solo and "mine with others (no operator, no fee)", showing
  the miner's shares in the window, its expected payout per pool block, immature and spendable payouts, the
  pool's hash rate and blocks, and the share chain's health (peers, uncle rate, warnings of §9). The strings go
  through the 13 languages.
- **Explorer** (optional): recognises the `"LTRP"` tag and shows a pool block's payouts. This also lets the
  measurement of "the largest miner's share" in the swap draft count a pool block as many miners, using the
  share chain's record of who did the work.

## 12. What this needs from the rules

**Consensus: nothing.** Checked rule by rule:

| Rule | Why it does not block |
|---|---|
| [TX-6] one witness item of 0–100 bytes | The item is 45 bytes (at most 100) |
| [TX-7] coinbase lock time = height | The coinbase is built so |
| [BLK-2], [BLK-3] coinbase first, merkle and witness roots | Built as every miner builds them |
| [BLK-4] weight ≤ 800,000 | A 130-output coinbase is 22,111 WU; the template is trimmed to fit |
| [BLK-11] coinbase outputs ≤ subsidy + fees | The split sums to exactly `coinbase_value` |
| [LOCK-4], [POL-2] 32-byte programs, standard versions | Payout locks are restricted to 0x01, 0x02, 0x05 with 32-byte programs |
| [POL-3] dust | Relay policy, not applied to a coinbase; the split still makes no output below 25,000 units while the coinbase pays at least about 1.1 LTR (§6.4) |
| [BLK-10] maturity | Applies to these outputs as to any coinbase; nothing to change |
| [BLK-7], [BLK-8] time | The share chain's time rules are stricter than main's |
| [POW-2], [POW-3] | A share is hashed exactly as a block |
| [P2P-5] | A phone's found block reaches nodes as an unrequested block with more work, as today |

No consensus rule limits a coinbase's number of outputs, its values (beyond their sum) or the content of its
witness item beyond its length, and the node applies no relay policy to a block's coinbase.

**Outside consensus** (none of them a rule nodes enforce):

1. The tags `LTR/p2pchain`, `LTR/p2pshare` and `LTR/p2plottery`, listed in [HASH-2]'s table as the other
   non-consensus tags are, so no future rule reuses them.
2. The share-chain protocol written up as a LIP of type P2P once it has run on testnet, so that a second
   implementation can join the same share chain. It does not change SPEC §7: Lataris nodes do not speak it.
3. Optionally, a `getblocktemplate` parameter for the coinbase's weight (RPC, `docs/RPC.md`).
4. The owner's approval of the main share chain's genesis.

## 13. Rollout and testing

- **Regtest first, private.** In-process clusters of share-chain nodes over a regtest node; latency and loss
  injected; adversarial peers scripted.
- **A share chain on the test network** (devnet), with its own chain id, the same parameters as main (10-second
  shares; the 30-second blocks only make stale main parents more frequent, which is a harder test), run for
  weeks with the desktop app's and Lataris Miner's testnet modes. The maturity there is 100 blocks, so payouts
  become spendable within an hour.
- **No experimental share chain on main** before the owner approves the main genesis.
- **Metrics** (Prometheus text on loopback, as `ltr-pool`): shares accepted and refused by reason; uncles and
  orphans; propagation time (arrival minus header time); verification time per share; budget deferrals by
  bucket; peers by kind; share-chain height and work; window payees, direct and by lottery; blocks found,
  accepted and orphaned, against the number expected from the pool's work (luck); the miner's own shares in the
  window and expected payout.
- **When a mini chain is needed** (proposed criterion): when the median participating miner's expected time per
  share exceeds half the window (6 h), measured on testnet and later on main.

## 14. Build plan

Each stage ends with what it proves; a stage does not start until the one before has proved it.

| Stage | Work | What it proves |
|---|---|---|
| 0. Simulator | A discrete-event model of the share chain: latency, uncles, ASERT, PPLNS and lottery, selfish share mining, uncle choice against the lottery, budgets | The interval, window, `K`, uncle depth and penalty hold up; the gain of selfish share mining and of uncle grinding is small, or the parameters change here |
| 1. Core library | `ltr-p2pool` without network: encodings, validation, ASERT share target, split and lottery, coinbase builder, template trimming; vectors and an independent Python reference (as `scripts/vectors/`) | Exact sums on generated windows; at most 130 outputs; a 130-output block built from a share chain is accepted as the tip by a regtest node and checked under main's parameters: **no consensus change** |
| 2. Network | Transport and address manager reuse, messages, sync, relay, budgets, full-block rule; multi-node tests with latency and hostile peers | Nodes converge; withheld main-target shares get no weight; an invalid-share flood stays within budget while honest shares still arrive |
| 3. Desktop and testnet | `ltr-miner --p2pool`, the local endpoint, metrics; the testnet share chain | Real uncle rates and verification times match the simulator; payouts arrive and mature on a public chain |
| 4. Phones and apps | `ltr-light-miner` p2pool mode, the desktop and Android screens, translations | First-sync time, battery and data use on real phones (the unknowns of §10) |
| 5. Main | The main share chain's genesis and seeds, after the owner's approval | — |

## 15. Honest limits

- **It does not remove a majority miner.** It gives small miners a fair alternative to both solo mining and an
  operator pool. The hash rate of the largest party is unchanged unless more independent hash rate arrives; the
  swap condition (1) is met by that, not by this design.
- **A majority of the share chain controls the pool.** A party with more than half of the pool's work can orphan
  everyone else's shares and take the window. The app shows when one payout lock holds more than half the
  window; miners can then move to another share chain (a new chain id), as Monero's miners did with "mini".
- **Same expected income as solo**, less variance: the pool is paid only for the blocks it finds. Miners whose
  share of the pool is below 1/4,320 still see lumpy payouts, and the lottery adds variance by design in exchange
  for no dust.
- **Block space and coins.** Up to 2.8 % of each pool block goes to payouts; payouts add coins to wallets and to
  the UTXO set, and spending them costs about 1,357 vB each (ML-DSA).
- **Privacy.** Payout addresses and their work are public in the share chain and in every pool block. Miners
  should mine to an address used for nothing else.
- **Phones trust full-node peers** for the validity of a block's transactions (§7.3).
- **Liveness needs participants**: seed nodes to find peers, and enough miners for the share chain to be worth
  attacking less than it is worth using.

## 16. Open questions

1. A phone's light-mode hash time and the first sync's time, battery and data use (**unknown**, stage 4).
2. Real propagation time and uncle rate at 10-second shares (**unknown**, stages 0 and 3).
3. `K` = 128 against 64 or 256, and the window of 4,320 against 2,160 shares (**proposed**, stage 0 and testnet).
4. The gain of selfish share mining and of uncle choice against the lottery (**unknown**, stage 0).
5. Who runs the seed share nodes on testnet and main (owner decision).
6. Whether to add the `getblocktemplate` coinbase-weight parameter, or keep trimming (proposed: trim first).
7. Whether a mini chain is needed at the main genesis (proposed: no, decided by the criterion of §13).
8. Whether the UTXO growth of §6.3 is acceptable at a high pool share, or `K` should fall with the pool's share
   of main's blocks.

## 17. Parameters (all proposed)

These values, encoded in this order, form the parameter encoding of the chain id (§5.1).

| Parameter | Main share chain | Testnet share chain |
|---|---|---|
| Share interval (ASERT spacing) | 10 s | 10 s |
| ASERT half-life | 1,800 s | 1,800 s |
| Minimum share work | 2^16 hashes | 2^16 hashes |
| Window | 4,320 shares | 4,320 shares |
| Uncles per share / depth / penalty | 4 / 3 / 20 % | 4 / 3 / 20 % |
| `K` (outputs at most `K` + 2) | 128 | 128 |
| Pot floor | 50,000 units | 50,000 units |
| Future time limit | 60 s | 60 s |
| Main parent depth | 10 | 10 |
| Payout lock versions | 0x01, 0x02, 0x05 (32-byte program) | the same |
| Ports (share network / local endpoint) | 47360 / 47361 | 47460 / 47461 |
